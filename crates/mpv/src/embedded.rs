//! Optional libmpv 2 software output. Only the render thread touches C handles.
//! Playback and event delivery use the same private socket as the executable.
use super::*;
use std::ffi::{CString, c_char, c_int, c_void};
use std::ptr::null_mut;
use std::sync::{Mutex as SyncMutex, Weak};

type Handle = *mut c_void;
#[repr(C)]
struct Param {
    kind: c_int,
    data: Handle,
}
impl Param {
    fn end() -> Self {
        Self { kind: 0, data: null_mut() }
    }
}

pub const WIDTH: u32 = 960;
pub const HEIGHT: u32 = 540;
#[derive(Default)]
pub struct Surface(SyncMutex<Option<Vec<u8>>>);
impl Surface {
    pub fn take(&self) -> Option<Vec<u8>> {
        self.0.lock().ok()?.take()
    }
}

fn load() -> Result<libloading::Library> {
    let paths = if cfg!(windows) {
        vec![std::env::current_exe()?.with_file_name("mpv-2.dll")]
    } else if cfg!(target_os = "macos") {
        vec!["/opt/homebrew/lib/libmpv.2.dylib".into(), "/usr/local/lib/libmpv.2.dylib".into()]
    } else {
        vec![PathBuf::from("libmpv.so.2")]
    };
    // SAFETY: load only the libmpv v2 soname from the system loader or a known installation.
    paths
        .iter()
        .find_map(|path| unsafe { libloading::Library::new(path).ok() })
        .ok_or_else(|| Error::Command("Install libmpv 2 or turn off the integrated player".into()))
}

fn render(socket: &std::path::Path, surface: Weak<Surface>) -> Result<()> {
    let lib = load()?;
    let path = CString::new(socket.to_string_lossy().as_bytes()).map_err(|_| Error::NoSocket)?;
    // SAFETY: signatures and parameter numbers follow libmpv/client.h and render.h.
    // All symbols are resolved before allocating either handle. The library,
    // frame buffer and parameter storage outlive all calls that refer to them.
    unsafe {
        macro_rules! symbol {
            ($name:literal,$ty:ty) => {
                *lib.get::<$ty>($name).map_err(|e| Error::Command(e.to_string()))?
            };
        }
        let create = symbol!(b"mpv_create", unsafe extern "C" fn() -> Handle);
        let init = symbol!(b"mpv_initialize", unsafe extern "C" fn(Handle) -> c_int);
        let destroy = symbol!(b"mpv_terminate_destroy", unsafe extern "C" fn(Handle));
        let set = symbol!(b"mpv_set_option_string", unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int);
        let wait = symbol!(b"mpv_wait_event", unsafe extern "C" fn(Handle, f64) -> *const c_int);
        let open = symbol!(b"mpv_render_context_create", unsafe extern "C" fn(*mut Handle, Handle, *mut Param) -> c_int);
        let update = symbol!(b"mpv_render_context_update", unsafe extern "C" fn(Handle) -> u64);
        let draw = symbol!(b"mpv_render_context_render", unsafe extern "C" fn(Handle, *mut Param) -> c_int);
        let free = symbol!(b"mpv_render_context_free", unsafe extern "C" fn(Handle));
        let player = create();
        if player.is_null() {
            return Err(Error::Closed);
        }
        for (k, v) in [(c"vo", c"libmpv"), (c"idle", c"yes"), (c"input-ipc-server", path.as_c_str())] {
            if set(player, k.as_ptr(), v.as_ptr()) < 0 {
                destroy(player);
                return Err(Error::Command("libmpv option rejected".into()));
            }
        }
        let mut ctx = null_mut();
        let mut params = [Param { kind: 1, data: c"sw".as_ptr().cast_mut().cast() }, Param::end()];
        if init(player) < 0 || open(&mut ctx, player, params.as_mut_ptr()) < 0 {
            destroy(player);
            return Err(Error::Command("libmpv software renderer unavailable".into()));
        }
        let size = [WIDTH as i32, HEIGHT as i32];
        let stride = WIDTH as usize * 4;
        let mut pixels = vec![0u32; (WIDTH * HEIGHT) as usize];
        let mut frame = [
            Param { kind: 17, data: size.as_ptr().cast_mut().cast() },
            Param { kind: 18, data: c"bgr0".as_ptr().cast_mut().cast() },
            Param { kind: 19, data: std::ptr::from_ref(&stride).cast_mut().cast() },
            Param { kind: 20, data: pixels.as_mut_ptr().cast() },
            Param::end(),
        ];
        while surface.strong_count() > 0 {
            // The first member of mpv_event is the event ID. 1 denotes shutdown.
            if *wait(player, 0.008) == 1 {
                break;
            }
            if update(ctx) & 1 == 0 || draw(ctx, frame.as_mut_ptr()) < 0 {
                continue;
            }
            let Some(s) = surface.upgrade() else { break };
            let mut bytes = std::slice::from_raw_parts(pixels.as_ptr().cast::<u8>(), pixels.len() * 4).to_vec();
            for a in bytes.iter_mut().skip(3).step_by(4) {
                *a = 255;
            }
            if let Ok(mut slot) = s.0.lock() {
                *slot = Some(bytes);
            }
        }
        free(ctx);
        destroy(player);
    }
    Ok(())
}

impl Mpv {
    pub async fn integrated(headers: Vec<(String, String)>) -> Result<(Arc<Self>, mpsc::UnboundedReceiver<Event>)> {
        let socket = socket_path();
        let surface = Arc::new(Surface::default());
        let weak = Arc::downgrade(&surface);
        let path = socket.clone();
        let (tx, rx) = oneshot::channel();
        std::thread::Builder::new().name("patina-video".into()).spawn(move || {
            let _ = tx.send(render(&path, weak));
            remove_socket(&path);
        })?;
        let (reader, writer) = tokio::select! {
            io=connect(&socket,None)=>io?,
            result=rx=>return Err(result.ok().and_then(|r|r.err()).unwrap_or(Error::Closed))
        };
        let (mut mpv, events) = Self::connected(reader, writer, None, Some(socket));
        Arc::get_mut(&mut mpv).expect("new client").surface = Some(surface);
        let fields: Vec<_> = headers.into_iter().map(|(k, v)| format!("{k}: {v}")).collect();
        mpv.set_property("http-header-fields", json!(fields)).await?;
        Ok((mpv, events))
    }
}

#[tokio::test]
#[ignore = "requires libmpv 2 and ffmpeg"]
async fn renders_clip() {
    let path = std::env::temp_dir().join(format!("patina-{}.mkv", std::process::id()));
    assert!(
        Command::new("ffmpeg")
            .args(["-loglevel", "error", "-f", "lavfi", "-i", "color=c=red:s=320x180:d=3", "-y"])
            .arg(&path)
            .status()
            .await
            .unwrap()
            .success()
    );
    let (mpv, _rx) = Mpv::integrated(vec![]).await.unwrap();
    mpv.loadfile(path.to_str().unwrap(), "replace", &[]).await.unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if mpv.surface.as_ref().unwrap().take().is_some_and(|b| b[b.len() / 2 + 2] > 180) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let _ = mpv.quit().await;
    mpv.wait(Duration::from_secs(2)).await;
    let _ = std::fs::remove_file(path);
}
