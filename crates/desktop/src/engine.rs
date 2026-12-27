//! The integrated player: mpv's library (libmpv), loaded when it is installed, drawing into
//! images the window shows ([`crate::player::video`]).
//!
//! The core drives it over mpv's own JSON IPC, exactly as it drives an external mpv, so
//! everything it does (queues, tracks, reports, subtitles) works the same in both. Only the
//! picture is different: libmpv's software renderer converts each frame for the window, which
//! needs no graphics-API sharing with GPUI. mpv still decodes in hardware where it can.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui_kit::RenderImage;
use patina_core::AppState;
use patina_core::platform::Engine;
use tokio::io::{AsyncRead, AsyncWrite};

/// Larger pictures are scaled up by the graphics card instead of being converted at full size.
const MOST_PIXELS: u64 = 2560 * 1440;

/// What the window is told.
pub enum Notice {
    /// A new picture is in [`Shared::take`].
    Frame,
    Ended,
}

// libmpv's C interface --------------------------------------------------------------

type Handle = *mut c_void;

#[repr(C)]
struct Param {
    kind: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct MpvEvent {
    id: c_int,
    error: c_int,
    userdata: u64,
    data: *mut c_void,
}

const EVENT_SHUTDOWN: c_int = 1;
const RENDER_API_TYPE: c_int = 1;
const SW_SIZE: c_int = 17;
const SW_FORMAT: c_int = 18;
const SW_STRIDE: c_int = 19;
const SW_POINTER: c_int = 20;
const UPDATE_FRAME: u64 = 1;

/// The functions used, copied out of the library, which stays loaded.
struct Api {
    create: unsafe extern "C" fn() -> Handle,
    initialize: unsafe extern "C" fn(Handle) -> c_int,
    destroy: unsafe extern "C" fn(Handle),
    set_option: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    command: unsafe extern "C" fn(Handle, *const *const c_char) -> c_int,
    wait_event: unsafe extern "C" fn(Handle, f64) -> *const MpvEvent,
    error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    render_create: unsafe extern "C" fn(*mut Handle, Handle, *mut Param) -> c_int,
    render_callback: unsafe extern "C" fn(Handle, extern "C" fn(*mut c_void), *mut c_void),
    render_update: unsafe extern "C" fn(Handle) -> u64,
    render: unsafe extern "C" fn(Handle, *mut Param) -> c_int,
    render_free: unsafe extern "C" fn(Handle),
    _library: libloading::Library,
}

/// Where the library may be, most specific first.
fn candidates() -> Vec<std::path::PathBuf> {
    let mut out: Vec<std::path::PathBuf> = std::env::var_os("PATINA_LIBMPV").map(Into::into).into_iter().collect();
    let names: &[&str] = if cfg!(target_os = "macos") {
        &["libmpv.2.dylib", "libmpv.dylib"]
    } else if cfg!(windows) {
        &["libmpv-2.dll", "mpv-2.dll"]
    } else {
        &["libmpv.so.2", "libmpv.so"]
    };
    // Next to Patina (bundled or dropped there), then where package managers put it.
    let mut folders: Vec<std::path::PathBuf> = Vec::new();
    if let Some(dir) = std::env::current_exe().ok().as_deref().and_then(|p| p.parent()) {
        folders.extend([dir.to_path_buf(), dir.join("../Frameworks")]);
    }
    if cfg!(target_os = "macos") {
        folders.extend(["/opt/homebrew/lib", "/usr/local/lib", "/opt/local/lib"].map(Into::into));
    }
    out.extend(folders.iter().flat_map(|d| names.iter().map(|n| d.join(n))).filter(|p| p.exists()));
    // The system's own search path.
    out.extend(names.iter().map(Into::into));
    out
}

impl Api {
    fn load() -> Result<Self> {
        let mut last = anyhow!("not found");
        for path in candidates() {
            // SAFETY: libmpv has no load-time side effects beyond its dependencies'.
            match unsafe { libloading::Library::new(&path) } {
                Ok(library) => match Self::bind(library).with_context(|| path.display().to_string()) {
                    Ok(api) => return Ok(api),
                    Err(e) => last = e,
                },
                Err(e) => last = e.into(),
            }
        }
        Err(last.context("mpv's library (libmpv) can't be loaded"))
    }

    fn bind(library: libloading::Library) -> Result<Self> {
        // SAFETY: the signatures are those of mpv/client.h and mpv/render.h, API version 2.
        unsafe {
            let version: unsafe extern "C" fn() -> std::ffi::c_ulong = *library.get(b"mpv_client_api_version")?;
            let version = version();
            // 2.3 came with mpv 0.38, the oldest the core works with.
            ensure!(version >> 16 == 2 && version & 0xffff >= 3, "this libmpv is from an mpv older than {}", patina_core::ops::setup::MIN_MPV);
            Ok(Self {
                create: *library.get(b"mpv_create")?,
                initialize: *library.get(b"mpv_initialize")?,
                destroy: *library.get(b"mpv_terminate_destroy")?,
                set_option: *library.get(b"mpv_set_option_string")?,
                command: *library.get(b"mpv_command")?,
                wait_event: *library.get(b"mpv_wait_event")?,
                error_string: *library.get(b"mpv_error_string")?,
                render_create: *library.get(b"mpv_render_context_create")?,
                render_callback: *library.get(b"mpv_render_context_set_update_callback")?,
                render_update: *library.get(b"mpv_render_context_update")?,
                render: *library.get(b"mpv_render_context_render")?,
                render_free: *library.get(b"mpv_render_context_free")?,
                _library: library,
            })
        }
    }

    fn check(&self, code: c_int) -> Result<()> {
        if code >= 0 {
            return Ok(());
        }
        // SAFETY: mpv returns a static string for every code.
        let text = unsafe { CStr::from_ptr((self.error_string)(code)) };
        bail!("libmpv: {}", text.to_string_lossy())
    }
}

/// A raw pointer that moves to the thread that owns it from then on.
struct Owned(Handle);
// SAFETY: libmpv's handles may be used from any thread; each has one owner here.
unsafe impl Send for Owned {}

// What the window and the picture thread share ----------------------------------------

#[derive(Default)]
struct Wake {
    pending: Mutex<bool>,
    signal: Condvar,
}

impl Wake {
    fn now(&self) {
        *self.pending.lock().unwrap() = true;
        self.signal.notify_one();
    }

    fn wait(&self) {
        let guard = self.pending.lock().unwrap();
        let (mut guard, _) = self.signal.wait_timeout_while(guard, Duration::from_millis(500), |p| !*p).unwrap();
        *guard = false;
    }
}

extern "C" fn on_update(wake: *mut c_void) {
    // SAFETY: the Wake outlives the render context, which is freed before it.
    unsafe { &*(wake as *const Wake) }.now();
}

pub struct Shared {
    latest: Mutex<Option<Arc<RenderImage>>>,
    /// The size to draw at, width in the high half.
    size: AtomicU64,
    wake: Arc<Wake>,
    notices: UnboundedSender<Notice>,
    /// The player that is running, to send key presses to.
    current: Mutex<Option<Owned>>,
}

impl Shared {
    /// The newest picture, once.
    pub fn take(&self) -> Option<Arc<RenderImage>> {
        self.latest.lock().unwrap().take()
    }

    /// Draw at this size (device pixels) from now on.
    pub fn resize(&self, width: u32, height: u32) {
        let packed = fit(width, height);
        if self.size.swap(packed, Ordering::Relaxed) != packed {
            self.wake.now();
        }
    }
}

/// A size no larger than [`MOST_PIXELS`] with the same shape, packed.
fn fit(width: u32, height: u32) -> u64 {
    let (w, h) = (u64::from(width.max(16)), u64::from(height.max(16)));
    let scale = (MOST_PIXELS as f64 / (w * h) as f64).sqrt().min(1.0);
    // Rows are a multiple of 16 pixels, which keeps mpv on its fast path.
    let w = ((w as f64 * scale) as u64).div_ceil(16) * 16;
    (w << 32) | ((h as f64 * scale) as u64).max(16)
}

/// The engine the core opens a player through.
pub struct Libmpv {
    api: Arc<Api>,
    app: AppState,
    pub shared: Arc<Shared>,
}

impl Libmpv {
    /// Load libmpv; an error says why it can't be used.
    pub fn new(app: AppState) -> Result<(Self, UnboundedReceiver<Notice>)> {
        let api = Arc::new(Api::load()?);
        let (notices, rx) = unbounded();
        let shared = Arc::new(Shared { latest: Mutex::default(), size: AtomicU64::new(fit(1280, 720)), wake: Arc::default(), notices, current: Mutex::default() });
        Ok((Self { api, app, shared }, rx))
    }

    /// Press a key as if in mpv's own window, so its key bindings and the user's work.
    pub fn key(&self, name: &str) {
        let Ok(name) = CString::new(name) else { return };
        let current = self.shared.current.lock().unwrap();
        let Some(Owned(mpv)) = &*current else { return };
        let args = [c"keypress".as_ptr(), name.as_ptr(), std::ptr::null()];
        // SAFETY: `current` holds the handle only while it is alive, and the lock keeps it so.
        unsafe { (self.api.command)(*mpv, args.as_ptr()) };
    }

    /// Start a player and its two threads; returns the address it listens on.
    fn start(&self) -> Result<std::path::PathBuf> {
        let socket = patina_core::player::socket_path();
        let api = self.api.clone();
        // SAFETY: plain calls into libmpv as its documentation describes; the handle is
        // destroyed on every path out.
        unsafe {
            let mpv = (api.create)();
            ensure!(!mpv.is_null(), "libmpv could not start");
            let set = |name: &str, value: &str| -> Result<()> {
                let (n, v) = (CString::new(name)?, CString::new(value)?);
                api.check((api.set_option)(mpv, n.as_ptr(), v.as_ptr())).with_context(|| format!("--{name}={value}"))
            };
            let ready = (|| {
                // The user's mpv.conf, input.conf and scripts, as in mpv itself.
                for (name, value) in [("config", "yes"), ("load-scripts", "yes"), ("input-default-bindings", "yes"), ("idle", "yes"), ("osc", "no"), ("hwdec", "auto-copy")] {
                    set(name, value)?;
                }
                for (name, value) in options(&self.app.settings().player.extra_args) {
                    if let Err(e) = set(&name, &value) {
                        tracing::warn!("skipping an mpv argument: {e:#}");
                    }
                }
                // Last, so that nothing above replaces them.
                set("vo", "libmpv")?;
                set("input-ipc-server", &socket.to_string_lossy())?;
                api.check((api.initialize)(mpv))
            })();
            if let Err(e) = ready {
                (api.destroy)(mpv);
                return Err(e);
            }
            let mut render: Handle = std::ptr::null_mut();
            let mut params = [Param { kind: RENDER_API_TYPE, data: c"sw".as_ptr() as *mut c_void }, Param { kind: 0, data: std::ptr::null_mut() }];
            if let Err(e) = api.check((api.render_create)(&mut render, mpv, params.as_mut_ptr())) {
                (api.destroy)(mpv);
                return Err(e);
            }
            (api.render_callback)(render, on_update, Arc::as_ptr(&self.shared.wake) as *mut c_void);
            *self.shared.current.lock().unwrap() = Some(Owned(mpv));

            let over = Arc::new(AtomicBool::new(false));
            let (events, wake) = (Owned(mpv), self.shared.wake.clone());
            let waiting = std::thread::Builder::new().name("patina-mpv-events".into()).spawn({
                let (api, over) = (api.clone(), over.clone());
                move || {
                    let events = events;
                    while (*(api.wait_event)(events.0, -1.0)).id != EVENT_SHUTDOWN {}
                    over.store(true, Ordering::Release);
                    wake.now();
                }
            })?;
            let (mpv, render, shared) = (Owned(mpv), Owned(render), self.shared.clone());
            std::thread::Builder::new().name("patina-picture".into()).spawn(move || {
                let (mpv, render) = (mpv, render);
                draw(&api, &render, &shared, &over);
                let _ = waiting.join();
                let mut current = shared.current.lock().unwrap();
                if current.as_ref().is_some_and(|c| c.0 == mpv.0) {
                    *current = None;
                }
                drop(current);
                (api.render_free)(render.0);
                (api.destroy)(mpv.0);
                let _ = shared.notices.unbounded_send(Notice::Ended);
            })?;
        }
        Ok(socket)
    }
}

/// Convert frames until the player is over.
fn draw(api: &Api, render: &Owned, shared: &Shared, over: &AtomicBool) {
    let mut drawn = 0;
    let mut any = false;
    while !over.load(Ordering::Acquire) {
        shared.wake.wait();
        // SAFETY: the render context belongs to this thread.
        let fresh = unsafe { (api.render_update)(render.0) } & UPDATE_FRAME != 0;
        any |= fresh;
        let size = shared.size.load(Ordering::Relaxed);
        if !fresh && (size == drawn || !any) {
            continue;
        }
        drawn = size;
        let (w, h) = ((size >> 32) as usize, (size & 0xffff_ffff) as usize);
        let mut pixels = vec![0u8; w * h * 4];
        let (mut dimensions, mut stride) = ([w as c_int, h as c_int], w * 4);
        let mut params = [
            Param { kind: SW_SIZE, data: dimensions.as_mut_ptr().cast() },
            Param { kind: SW_FORMAT, data: c"bgr0".as_ptr() as *mut c_void },
            Param { kind: SW_STRIDE, data: (&raw mut stride).cast() },
            Param { kind: SW_POINTER, data: pixels.as_mut_ptr().cast() },
            Param { kind: 0, data: std::ptr::null_mut() },
        ];
        // SAFETY: the buffer holds `h` rows of `stride` bytes.
        if unsafe { (api.render)(render.0, params.as_mut_ptr()) } < 0 {
            continue;
        }
        // mpv leaves the fourth byte undefined; for the window it is the opacity.
        pixels.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255);
        let Some(buffer) = image::RgbaImage::from_raw(w as u32, h as u32, pixels) else { continue };
        *shared.latest.lock().unwrap() = Some(Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(buffer)])));
        let _ = shared.notices.unbounded_send(Notice::Frame);
    }
}

/// "--fs --volume=80 --no-cache" as option names and values.
fn options(args: &str) -> Vec<(String, String)> {
    patina_core::player::split_args(args)
        .iter()
        .filter_map(|a| a.strip_prefix("--"))
        .map(|a| match (a.split_once('='), a.strip_prefix("no-")) {
            (Some((name, value)), _) => (name.to_string(), value.to_string()),
            (None, Some(name)) => (name.to_string(), "no".to_string()),
            (None, None) => (a.to_string(), "yes".to_string()),
        })
        .collect()
}

impl Engine for Libmpv {
    fn open(&self) -> Result<(Box<dyn AsyncRead + Send + Unpin>, Box<dyn AsyncWrite + Send + Unpin>)> {
        let socket = self.start()?;
        // mpv opens the socket on a thread of its own, a moment after it starts.
        for _ in 0..200 {
            #[cfg(unix)]
            if let Ok(stream) = std::os::unix::net::UnixStream::connect(&socket) {
                stream.set_nonblocking(true)?;
                let _ = std::fs::remove_file(&socket);
                let (r, w) = tokio::net::UnixStream::from_std(stream)?.into_split();
                return Ok((Box::new(r), Box::new(w)));
            }
            #[cfg(windows)]
            if let Ok(pipe) = tokio::net::windows::named_pipe::ClientOptions::new().open(&socket) {
                let (r, w) = tokio::io::split(pipe);
                return Ok((Box::new(r), Box::new(w)));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.key("CLOSE_WIN");
        bail!("the integrated player did not answer")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_become_options() {
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(options("--fs --volume=80 --no-cache stray"), [pair("fs", "yes"), pair("volume", "80"), pair("cache", "no")]);
    }

    #[test]
    fn pictures_keep_their_shape_and_have_a_limit() {
        let unpack = |v: u64| ((v >> 32) as u32, v as u32);
        assert_eq!(unpack(fit(1920, 1080)), (1920, 1080));
        let (w, h) = unpack(fit(3840, 2160));
        assert!(u64::from(w) * u64::from(h) <= MOST_PIXELS + 16 * 1440, "{w}x{h}");
        assert!((f64::from(w) / f64::from(h) - 16.0 / 9.0).abs() < 0.02);
    }
}
