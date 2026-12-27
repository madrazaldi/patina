//! What the end-to-end tests share: the mock server, and running a test's body in a process of
//! its own, because the config directory and the player are per process.
#![allow(dead_code)]

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use patina_core::state::Session;
use patina_core::{AppState, CoreEvent, EventSink};
use patina_plex::{ClientInfo, PlexServer};

/// The Python interpreter for the mock servers: `python3`, or `python` where only that exists (Windows).
pub fn python() -> &'static str {
    static FOUND: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    FOUND.get_or_init(|| {
        let works = |name: &str| Command::new(name).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
        if works("python3") { "python3" } else { "python" }
    })
}

/// A running `tools/mock_pms.py`, stopped when dropped.
pub struct Mock {
    child: Child,
    pub url: String,
    pub events: PathBuf,
}

impl Mock {
    /// `dir` must have a `media` folder with a `movie.mkv` (see [`media`]).
    pub fn start(dir: &Path, name: &str, args: &[&str]) -> Self {
        let events = dir.join(format!("{name}.events"));
        let mut child = Command::new(python())
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/mock_pms.py"))
            .args(["--port", "0"])
            .args(args)
            .arg("--media")
            .arg(dir.join("media"))
            .stderr(Stdio::piped())
            .stdout(std::fs::File::create(&events).unwrap())
            .spawn()
            .unwrap();
        let mut log = std::io::BufReader::new(child.stderr.take().unwrap());
        let mut first = String::new();
        log.read_line(&mut first).unwrap();
        let url = first.trim().strip_prefix("mock PMS on ").unwrap_or_else(|| panic!("mock server startup: {first}")).to_owned();
        std::thread::spawn(move || std::io::Read::read_to_string(&mut log, &mut String::new()));
        Self { child, url, events }
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(&self.events).unwrap()
    }
}

impl Drop for Mock {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Make `media/movie.mkv`: `bytes` of filler, or with `None` a `seconds` long tone mpv can play.
pub fn media(dir: &Path, bytes: Option<usize>, seconds: u32) {
    let media = dir.join("media");
    std::fs::create_dir_all(&media).unwrap();
    match bytes {
        Some(n) => std::fs::write(media.join("movie.mkv"), (0..n).map(|i| (i % 251) as u8).collect::<Vec<_>>()).unwrap(),
        None => assert!(
            Command::new("ffmpeg")
                .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", &format!("sine=frequency=440:duration={seconds}")])
                .arg(media.join("movie.mkv"))
                .status()
                .unwrap()
                .success()
        ),
    }
}

/// Run the test called `worker` of this binary in its own process, with its files under `dir`.
pub fn worker(dir: &Path, worker: &str, env: &[(&str, &str)]) {
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", worker, "--nocapture"])
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("PATINA_DATA_DIR", dir.join("data"))
        .env("PATINA_SECRETS", "file")
        .env("PATINA_TEST_DIR", dir)
        .envs(env.iter().copied())
        .status()
        .unwrap();
    assert!(status.success(), "{worker} failed");
}

/// In a worker: the folder it runs in, or `None` when the test runner calls it directly.
pub fn dir() -> Option<PathBuf> {
    std::env::var_os("PATINA_TEST_DIR").map(PathBuf::from)
}

/// Keeps the toasts, so a test can see what people were told.
#[derive(Clone, Default)]
pub struct Sink(pub Arc<Mutex<Vec<String>>>);

impl EventSink for Sink {
    fn emit(&self, event: CoreEvent) {
        if let CoreEvent::Toast(t) = event {
            self.0.lock().unwrap().push(t.text);
        }
    }
}

pub fn app() -> (AppState, Sink) {
    let sink = Sink::default();
    let app = AppState::new(Arc::new(sink.clone()), tokio::runtime::Handle::current());
    let files = dir().unwrap().join("files").display().to_string();
    app.update_settings(|s| {
        s.player.downloads_dir = files;
        s.player.extra_args = "--no-config --vo=null --ao=null".into();
    });
    (app, sink)
}

/// A session on the mock server at `url`, as the account that `token` stands for.
pub fn session(url: &str, token: &str) -> Session {
    Session {
        tv: None,
        server: PlexServer::new(ClientInfo::new("test", "Patina", "test"), url, token).unwrap(),
        server_id: "mock-machine-0001".into(),
        server_name: "Mock".into(),
        user: None,
        owned: true,
        servers: vec![],
    }
}

pub async fn until(what: &str, limit: Duration, mut done: impl FnMut() -> bool) {
    let began = Instant::now();
    while !done() {
        assert!(began.elapsed() < limit, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
