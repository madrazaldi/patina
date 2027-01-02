//! Spawn and drive an external mpv process over its JSON IPC socket.
//!
//! mpv is started without `--no-config` or `--config-dir`, so it loads the
//! user's normal configuration directory (`~/.config/mpv` on macOS/Linux,
//! `%APPDATA%\mpv` on Windows), including scripts, input.conf and mpv.conf.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, mpsc, oneshot};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not start mpv ({program}): {source}")]
    Spawn {
        program: String,
        #[source]
        source: std::io::Error,
    },
    #[error("mpv IPC socket did not come up")]
    NoSocket,
    #[error("mpv exited")]
    Closed,
    #[error("mpv error: {0}")]
    Command(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

/// How to launch mpv.
#[derive(Debug, Clone)]
pub struct SpawnOptions {
    /// mpv executable (name on PATH or absolute path).
    pub program: String,
    /// Extra command-line arguments appended after ours.
    pub extra_args: Vec<String>,
    /// HTTP headers sent with every request mpv makes.
    pub http_headers: Vec<(String, String)>,
}

impl Default for SpawnOptions {
    fn default() -> Self {
        Self { program: default_program(), extra_args: Vec::new(), http_headers: Vec::new() }
    }
}

/// Best guess at the mpv binary: PATH, then common install locations.
pub fn default_program() -> String {
    let candidates: &[&str] = if cfg!(target_os = "macos") {
        &["/opt/homebrew/bin/mpv", "/usr/local/bin/mpv", "/Applications/mpv.app/Contents/MacOS/mpv"]
    } else if cfg!(windows) {
        &[]
    } else {
        &["/usr/bin/mpv", "/usr/local/bin/mpv"]
    };
    if let Some(found) = which("mpv") {
        return found;
    }
    candidates
        .iter()
        .find(|p| std::path::Path::new(p).exists())
        .map(|p| p.to_string())
        .unwrap_or_else(|| "mpv".into())
}

fn which(name: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    let exe = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    std::env::split_paths(&path).map(|dir| dir.join(&exe)).find(|p| p.is_file()).map(|p| p.display().to_string())
}

/// Check that mpv can be executed and return its version line.
pub async fn probe(program: &str) -> Result<String> {
    let out = Command::new(program)
        .arg("--version")
        .output()
        .await
        .map_err(|source| Error::Spawn { program: program.into(), source })?;
    Ok(String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or("mpv").to_string())
}

/// The oldest mpv Patina can drive: `loadfile` takes an index from 0.38 on.
pub const MIN_VERSION: Version = Version(0, 38, 0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u32, pub u32, pub u32);

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// The release in mpv's version line ("mpv v0.39.0 Copyright …", "mpv 0.35.1", "mpv
/// 0.38.0-412-gabc…"). `None` for builds that only name a commit or a date.
pub fn parse_version(line: &str) -> Option<Version> {
    let word = line.split_whitespace().nth(1)?;
    let mut numbers = word.trim_start_matches('v').split(['-', '+']).next()?.split('.');
    let mut next = || numbers.next()?.parse::<u32>().ok();
    let version = Version(next()?, next()?, next().unwrap_or(0));
    // Date-based builds ("2024.01.02") are not releases.
    (version.0 < 1000).then_some(version)
}

/// Subtitles without a line: stands in [`joined`] for a file that has none, so the ones after it
/// keep their place.
pub const NO_SUBTITLES: &str = "memory://WEBVTT\n\n";

/// One address that plays several files after the other as a single one, with one timeline to
/// seek in (mpv's EDL). `secs` is each file's length; without it mpv finds out by itself.
pub fn joined(files: &[(String, Option<f64>)]) -> String {
    if let [(only, _)] = files {
        return only.clone();
    }
    let parts: Vec<String> = files
        .iter()
        .enumerate()
        .map(|(i, (file, secs))| {
            let length = secs.filter(|s| *s > 0.0).map(|s| format!(",length={s:.3}")).unwrap_or_default();
            // Named, or the chapter list would show the address.
            format!("{}{length},title={}", quote_option(file), quote_option(&format!("Part {}", i + 1)))
        })
        .collect();
    format!("edl://{}", parts.join(";"))
}

/// Events from mpv.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    PropertyChange { id: u64, name: String, data: Value },
    StartFile { playlist_entry_id: Option<i64> },
    FileLoaded,
    EndFile { reason: String, playlist_entry_id: Option<i64>, error: Option<String> },
    Seek,
    PlaybackRestart,
    Idle,
    /// `script-message` broadcasts (including from our own key bindings).
    ClientMessage { args: Vec<String> },
    Shutdown,
    Other { name: String, raw: Value },
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<std::result::Result<Value, String>>>>>;

/// A running mpv instance, or a player that speaks its IPC (see [`Mpv::attach`]).
pub struct Mpv {
    writer: Mutex<Box<dyn tokio::io::AsyncWrite + Send + Unpin>>,
    pending: Pending,
    next_id: AtomicU64,
    /// The mpv process; none for an attached player.
    child: Mutex<Option<Child>>,
    /// Turns true once the IPC stream has ended.
    closed: tokio::sync::watch::Receiver<bool>,
    /// Only unix leaves a socket file to remove on drop; Windows named pipes vanish with mpv.
    #[cfg_attr(windows, allow(dead_code))]
    socket: Option<PathBuf>,
}

impl Mpv {
    /// Launch mpv idle, connect to its IPC socket, and return it with its event stream.
    pub async fn spawn(opts: SpawnOptions) -> Result<(Arc<Mpv>, mpsc::UnboundedReceiver<Event>)> {
        let socket = socket_path();
        let mut cmd = Command::new(&opts.program);
        cmd.arg("--idle=yes")
            .arg(format!("--input-ipc-server={}", socket.display()))
            .arg("--msg-level=all=warn")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // HTTP headers (the Plex token among them) are set over the private IPC socket below,
        // never on the command line, where any local user could read them.
        cmd.args(&opts.extra_args);
        let mut child = cmd.spawn().map_err(|source| Error::Spawn { program: opts.program.clone(), source })?;

        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(async move {
                let mut stderr = BufReader::new(stderr);
                while let Some(line) = read_line(&mut stderr).await {
                    // Stream URLs carry the token in their query string.
                    tracing::info!(target: "mpv", "{}", redact(&line));
                }
            });
        }

        let (reader, writer) = match connect(&socket, &mut child).await {
            Ok(io) => io,
            Err(e) => {
                let _ = child.kill().await;
                remove_socket(&socket);
                return Err(e);
            }
        };
        let (mpv, rx) = Self::connected(reader, writer, Some(child), Some(socket));
        if !opts.http_headers.is_empty() {
            let headers: Vec<Value> = opts.http_headers.iter().map(|(k, v)| json!(format!("{k}: {v}"))).collect();
            if let Err(e) = mpv.set_property("http-header-fields", Value::Array(headers)).await {
                let _ = mpv.quit().await;
                mpv.wait(Duration::from_secs(2)).await;
                return Err(e);
            }
        }
        Ok((mpv, rx))
    }

    /// Drive a player that is not an mpv process but answers mpv's JSON IPC: requests are
    /// written to `writer` one line each, and its replies and events are read from `reader`.
    /// The iOS app's engine is one. It ends when `reader` does.
    pub fn attach<R, W>(reader: R, writer: W) -> (Arc<Mpv>, mpsc::UnboundedReceiver<Event>)
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: tokio::io::AsyncWrite + Send + Unpin + 'static,
    {
        Self::connected(reader, Box::new(writer), None, None)
    }

    fn connected<R: AsyncRead + Send + Unpin + 'static>(
        reader: R,
        writer: Box<dyn tokio::io::AsyncWrite + Send + Unpin>,
        child: Option<Child>,
        socket: Option<PathBuf>,
    ) -> (Arc<Mpv>, mpsc::UnboundedReceiver<Event>) {
        let pending: Pending = Arc::default();
        let (tx, rx) = mpsc::unbounded_channel();
        let (closed_tx, closed) = tokio::sync::watch::channel(false);
        let reading = pending.clone();
        tokio::spawn(async move {
            read_events(BufReader::new(reader), reading, tx).await;
            let _ = closed_tx.send(true);
        });
        let mpv = Arc::new(Mpv {
            writer: Mutex::new(writer),
            pending,
            next_id: AtomicU64::new(1),
            child: Mutex::new(child),
            closed,
            socket,
        });
        (mpv, rx)
    }

    /// Run an mpv command (`["loadfile", url, "replace"]`, ...).
    pub async fn command(&self, args: Vec<Value>) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        let mut line = serde_json::to_string(&json!({ "command": args, "request_id": id })).unwrap();
        line.push('\n');
        {
            let mut w = self.writer.lock().await;
            if w.write_all(line.as_bytes()).await.is_err() || w.flush().await.is_err() {
                self.pending.lock().await.remove(&id);
                return Err(Error::Closed);
            }
        }
        match tokio::time::timeout(Duration::from_secs(15), rx).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => Err(Error::Command(e)),
            Ok(Err(_)) => Err(Error::Closed),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(Error::Command("timeout".into()))
            }
        }
    }

    pub async fn get_property(&self, name: &str) -> Result<Value> {
        self.command(vec![json!("get_property"), json!(name)]).await
    }

    pub async fn set_property(&self, name: &str, value: impl Into<Value>) -> Result<()> {
        self.command(vec![json!("set_property"), json!(name), value.into()]).await.map(|_| ())
    }

    pub async fn observe_property(&self, id: u64, name: &str) -> Result<()> {
        self.command(vec![json!("observe_property"), json!(id), json!(name)]).await.map(|_| ())
    }

    /// `loadfile` with per-file options (`start`, `force-media-title`, ...).
    /// `mode` is `replace`, `append`, `append-play`, `insert-next`, ...
    pub async fn loadfile(&self, url: &str, mode: &str, options: &[(&str, String)]) -> Result<Value> {
        let opts = options
            .iter()
            .map(|(k, v)| format!("{k}={}", quote_option(v)))
            .collect::<Vec<_>>()
            .join(",");
        self.command(vec![json!("loadfile"), json!(url), json!(mode), json!(-1), json!(opts)]).await
    }

    /// Insert a file into the playlist before entry `index` (mpv 0.38+).
    pub async fn loadfile_at(&self, url: &str, index: usize, options: &[(&str, String)]) -> Result<Value> {
        let opts = options
            .iter()
            .map(|(k, v)| format!("{k}={}", quote_option(v)))
            .collect::<Vec<_>>()
            .join(",");
        self.command(vec![json!("loadfile"), json!(url), json!("insert-at"), json!(index), json!(opts)]).await
    }

    /// Name playlist entry `index` in mpv's playlist menu, which otherwise shows the address of
    /// files not opened yet (`force-media-title` only counts once a file opens). Needs mpv 0.42+;
    /// older ones refuse it and keep showing the address.
    pub async fn set_playlist_title(&self, index: usize, title: &str) -> Result<()> {
        self.set_property(&format!("playlist/{index}/title"), title).await
    }

    /// Move playlist entry `from` so it sits before entry `to` (`to` may be the playlist length).
    pub async fn playlist_move(&self, from: usize, to: usize) -> Result<()> {
        self.command(vec![json!("playlist-move"), json!(from), json!(to)]).await.map(|_| ())
    }

    pub async fn playlist_remove(&self, index: usize) -> Result<()> {
        self.command(vec![json!("playlist-remove"), json!(index)]).await.map(|_| ())
    }

    /// Add an external subtitle track. `flags`: `select`, `auto` or `cached`.
    pub async fn sub_add(&self, url: &str, flags: &str, title: &str, lang: &str) -> Result<()> {
        self.command(vec![json!("sub-add"), json!(url), json!(flags), json!(title), json!(lang)]).await.map(|_| ())
    }

    pub async fn seek_absolute(&self, secs: f64) -> Result<()> {
        self.command(vec![json!("seek"), json!(secs), json!("absolute")]).await.map(|_| ())
    }

    pub async fn show_text(&self, text: &str, duration_ms: u32) -> Result<()> {
        self.command(vec![json!("show-text"), json!(text), json!(duration_ms)]).await.map(|_| ())
    }

    /// Bind a key to broadcast `script-message <message>`; arrives as [`Event::ClientMessage`].
    pub async fn bind_message(&self, key: &str, message: &str) -> Result<()> {
        self.command(vec![json!("keybind"), json!(key), json!(format!("script-message {message}"))]).await.map(|_| ())
    }

    pub async fn playlist_next(&self) -> Result<()> {
        self.command(vec![json!("playlist-next"), json!("force")]).await.map(|_| ())
    }

    pub async fn playlist_prev(&self) -> Result<()> {
        self.command(vec![json!("playlist-prev")]).await.map(|_| ())
    }

    pub async fn set_pause(&self, paused: bool) -> Result<()> {
        self.set_property("pause", paused).await
    }

    pub async fn quit(&self) -> Result<()> {
        let r = self.command(vec![json!("quit")]).await;
        match r {
            Ok(_) | Err(Error::Closed) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Wait for the process to exit (killing it after `grace`). An attached player is waited
    /// for until its stream ends, and no longer than `grace`.
    pub async fn wait(&self, grace: Duration) {
        let mut child = self.child.lock().await;
        match child.as_mut() {
            Some(child) => {
                if tokio::time::timeout(grace, child.wait()).await.is_err() {
                    let _ = child.kill().await;
                }
            }
            None => {
                let mut closed = self.closed.clone();
                let _ = tokio::time::timeout(grace, closed.wait_for(|c| *c)).await;
            }
        }
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        if let Some(socket) = &self.socket {
            remove_socket(socket);
        }
    }
}

fn remove_socket(socket: &std::path::Path) {
    #[cfg(unix)]
    let _ = std::fs::remove_file(socket);
    #[cfg(not(unix))]
    let _ = socket;
}

/// One line from mpv, read as bytes so a title or tag that is not valid UTF-8 can't end the
/// stream. `None` at the end of the stream or on a read error.
async fn read_line<R: AsyncBufRead + Unpin>(reader: &mut R) -> Option<String> {
    let mut buf = Vec::new();
    match reader.read_until(b'\n', &mut buf).await {
        Ok(0) | Err(_) => None,
        Ok(_) => {
            while matches!(buf.last(), Some(b'\n' | b'\r')) {
                buf.pop();
            }
            Some(String::from_utf8_lossy(&buf).into_owned())
        }
    }
}

/// Route mpv's IPC replies to their callers and its events to `tx`, then report `Shutdown`.
async fn read_events<R: AsyncRead + Unpin>(mut reader: BufReader<R>, pending: Pending, tx: mpsc::UnboundedSender<Event>) {
    while let Some(line) = read_line(&mut reader).await {
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        if let Some(id) = v.get("request_id").and_then(Value::as_u64) {
            if let Some(sender) = pending.lock().await.remove(&id) {
                let res = match v.get("error").and_then(Value::as_str) {
                    Some("success") | None => Ok(v.get("data").cloned().unwrap_or(Value::Null)),
                    Some(err) => Err(err.to_string()),
                };
                let _ = sender.send(res);
            }
            continue;
        }
        if let Some(event) = parse_event(&v) {
            let _ = tx.send(event);
        }
    }
    let _ = tx.send(Event::Shutdown);
    // Fail anything still waiting.
    pending.lock().await.clear();
}

/// Mask Plex tokens (`X-Plex-Token=...` in a URL, `X-Plex-Token: ...` in a header) in a log line.
pub fn redact(line: &str) -> String {
    const KEY: &str = "x-plex-token";
    let lower = line.to_ascii_lowercase();
    let mut out = String::with_capacity(line.len());
    let mut rest = 0;
    let mut from = 0;
    while let Some(found) = lower[from..].find(KEY) {
        let key_end = from + found + KEY.len();
        let mut value = key_end;
        let bytes = line.as_bytes();
        if bytes.get(value) == Some(&b'=') {
            value += 1;
        } else if bytes.get(value) == Some(&b':') {
            value += 1;
            while bytes.get(value) == Some(&b' ') {
                value += 1;
            }
        } else {
            from = key_end;
            continue;
        }
        let end = line[value..]
            .find(|c: char| c == '&' || c == '"' || c == '\'' || c == ',' || c.is_whitespace())
            .map_or(line.len(), |i| value + i);
        out.push_str(&line[rest..value]);
        if end > value {
            out.push_str("[redacted]");
        }
        rest = end;
        from = end.max(key_end);
    }
    out.push_str(&line[rest..]);
    out
}

/// mpv's `%len%value` quoting for option lists, so commas and quotes are safe.
pub fn quote_option(v: &str) -> String {
    format!("%{}%{}", v.len(), v)
}

fn parse_event(v: &Value) -> Option<Event> {
    let name = v.get("event")?.as_str()?;
    let entry = || v.get("playlist_entry_id").and_then(Value::as_i64);
    Some(match name {
        "property-change" => Event::PropertyChange {
            id: v.get("id").and_then(Value::as_u64).unwrap_or(0),
            name: v.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
            data: v.get("data").cloned().unwrap_or(Value::Null),
        },
        "start-file" => Event::StartFile { playlist_entry_id: entry() },
        "file-loaded" => Event::FileLoaded,
        "end-file" => Event::EndFile {
            reason: v.get("reason").and_then(Value::as_str).unwrap_or("").to_string(),
            playlist_entry_id: entry(),
            error: v.get("file_error").and_then(Value::as_str).map(str::to_string),
        },
        "seek" => Event::Seek,
        "playback-restart" => Event::PlaybackRestart,
        "idle" => Event::Idle,
        "client-message" => Event::ClientMessage {
            args: v
                .get("args")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                .unwrap_or_default(),
        },
        "shutdown" => Event::Shutdown,
        other => Event::Other { name: other.to_string(), raw: v.clone() },
    })
}

/// A new IPC address. Unix sockets live in a directory only this user can open, with short
/// names, because macOS caps socket paths at 104 bytes and its temp dir is already long.
pub fn socket_path() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    if cfg!(windows) {
        PathBuf::from(format!(r"\\.\pipe\patina-mpv-{pid}-{n}"))
    } else {
        static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
        match DIR.get_or_init(|| private_dir(&std::env::temp_dir(), pid)) {
            Some(dir) => dir.join(format!("mpv{n}.sock")),
            // Fall back to the shared temp dir rather than failing playback.
            None => std::env::temp_dir().join(format!("patina-mpv-{pid}-{n}.sock")),
        }
    }
}

/// Make a new directory only this user can open. An existing one (left by an earlier process
/// with the same id, or made by someone else) is never reused.
#[cfg(unix)]
fn private_dir(base: &std::path::Path, pid: u32) -> Option<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    (0..16).find_map(|attempt| {
        let dir = base.join(if attempt == 0 { format!("patina-{pid}") } else { format!("patina-{pid}-{attempt}") });
        std::fs::DirBuilder::new().mode(0o700).create(&dir).ok().map(|()| dir)
    })
}

#[cfg(not(unix))]
fn private_dir(_base: &std::path::Path, _pid: u32) -> Option<PathBuf> {
    None
}

type Reader = Box<dyn tokio::io::AsyncRead + Send + Unpin>;
type Writer = Box<dyn tokio::io::AsyncWrite + Send + Unpin>;

async fn connect(socket: &PathBuf, child: &mut Child) -> Result<(Reader, Writer)> {
    for _ in 0..100 {
        if let Ok(Some(_)) = child.try_wait() {
            return Err(Error::Closed);
        }
        #[cfg(unix)]
        if let Ok(stream) = tokio::net::UnixStream::connect(socket).await {
            let (r, w) = stream.into_split();
            return Ok((Box::new(r), Box::new(w)));
        }
        #[cfg(windows)]
        if let Ok(pipe) = tokio::net::windows::named_pipe::ClientOptions::new().open(socket) {
            let (r, w) = tokio::io::split(pipe);
            return Ok((Box::new(r), Box::new(w)));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(Error::NoSocket)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    /// A player that only speaks the IPC (like the iOS engine) answers commands and sends
    /// events through `attach`, and `wait` returns once its stream ends.
    #[tokio::test]
    async fn attached_player_answers_commands_and_sends_events() {
        use tokio::io::AsyncBufReadExt;
        let (ours, theirs) = tokio::io::duplex(4096);
        let (our_read, our_write) = tokio::io::split(ours);
        let (mpv, mut events) = Mpv::attach(our_read, our_write);
        let player = tokio::spawn(async move {
            let (read, mut write) = tokio::io::split(theirs);
            let mut lines = BufReader::new(read).lines();
            let line = lines.next_line().await.unwrap().unwrap();
            let request: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(request["command"], json!(["get_property", "pause"]));
            let id = request["request_id"].clone();
            let reply = json!({ "request_id": id, "error": "success", "data": true });
            write.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
            let event = json!({ "event": "property-change", "id": 3, "name": "time-pos", "data": 12.5 });
            write.write_all(format!("{event}\n").as_bytes()).await.unwrap();
            write.shutdown().await.unwrap();
        });
        assert_eq!(mpv.get_property("pause").await.unwrap(), json!(true));
        assert_eq!(
            events.recv().await,
            Some(Event::PropertyChange { id: 3, name: "time-pos".into(), data: json!(12.5) })
        );
        player.await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), mpv.wait(Duration::from_secs(5))).await.unwrap();
    }

    #[test]
    fn redacts_tokens_in_urls_and_headers() {
        assert_eq!(
            redact("Opening http://h:32400/video/start.m3u8?path=x&X-Plex-Token=abc123&session=1 failed"),
            "Opening http://h:32400/video/start.m3u8?path=x&X-Plex-Token=[redacted]&session=1 failed"
        );
        assert_eq!(redact("x-plex-token=abc"), "x-plex-token=[redacted]");
        assert_eq!(redact("header X-Plex-Token: secret, next"), "header X-Plex-Token: [redacted], next");
        assert_eq!(redact("a=1&X-Plex-Token=t1&b=2&X-Plex-Token=t2"), "a=1&X-Plex-Token=[redacted]&b=2&X-Plex-Token=[redacted]");
        assert_eq!(redact("nothing secret here"), "nothing secret here");
        assert_eq!(redact("mentions X-Plex-Token without a value"), "mentions X-Plex-Token without a value");
        assert_eq!(redact("X-Plex-Token="), "X-Plex-Token=");
    }

    #[test]
    fn quotes_option_values_by_length() {
        assert_eq!(quote_option("a,b"), "%3%a,b");
        assert_eq!(quote_option("é"), "%2%é");
    }

    #[test]
    fn reads_release_numbers_only() {
        assert_eq!(parse_version("mpv v0.39.0 Copyright © 2000-2024"), Some(Version(0, 39, 0)));
        assert_eq!(parse_version("mpv 0.35.1 Copyright"), Some(Version(0, 35, 1)));
        assert_eq!(parse_version("mpv 0.38.0-412-gabcdef0 Copyright"), Some(Version(0, 38, 0)));
        assert_eq!(parse_version("mpv v0.41 Copyright"), Some(Version(0, 41, 0)));
        assert_eq!(parse_version("mpv git-2024-05-01-abcdef0"), None);
        assert_eq!(parse_version("mpv 2024.05.01"), None);
        assert_eq!(parse_version(""), None);
        assert!(Version(0, 37, 9) < MIN_VERSION && Version(1, 0, 0) > MIN_VERSION);
    }

    #[test]
    fn several_files_become_one_address() {
        let one = [("http://h/a.mkv".to_string(), Some(6.0))];
        assert_eq!(joined(&one), "http://h/a.mkv", "a single file is played as it is");
        let two = [("/a;b.mkv".to_string(), Some(6.0)), ("/c.mkv".to_string(), None)];
        assert_eq!(joined(&two), "edl://%8%/a;b.mkv,length=6.000,title=%6%Part 1;%6%/c.mkv,title=%6%Part 2");
    }

    #[test]
    fn parses_events() {
        assert_eq!(
            parse_event(&json!({"event": "end-file", "reason": "eof", "playlist_entry_id": 3})),
            Some(Event::EndFile { reason: "eof".into(), playlist_entry_id: Some(3), error: None })
        );
        assert_eq!(
            parse_event(&json!({"event": "client-message", "args": ["patina-skip", 1]})),
            Some(Event::ClientMessage { args: vec!["patina-skip".into()] })
        );
        assert_eq!(parse_event(&json!({"request_id": 1})), None);
    }

    #[tokio::test]
    async fn non_utf8_lines_do_not_end_the_event_stream() {
        let (client, mut server) = tokio::io::duplex(1024);
        let pending: Pending = Arc::default();
        let (reply_tx, reply_rx) = oneshot::channel();
        pending.lock().await.insert(7, reply_tx);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let reader = tokio::spawn(read_events(BufReader::new(client), pending.clone(), tx));

        let mut bad = br#"{"event":"property-change","id":1,"name":"media-title","data":"caf"#.to_vec();
        bad.extend_from_slice(b"\xff\xfe\"}\n");
        server.write_all(&bad).await.unwrap();
        server.write_all(b"{\"event\":\"file-loaded\"}\r\n{\"request_id\":7,\"error\":\"success\",\"data\":5}\n").await.unwrap();
        drop(server);

        match rx.recv().await.unwrap() {
            Event::PropertyChange { name, data, .. } => {
                assert_eq!(name, "media-title");
                assert!(data.as_str().unwrap().starts_with("caf"));
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(rx.recv().await.unwrap(), Event::FileLoaded);
        assert_eq!(reply_rx.await.unwrap(), Ok(json!(5)));
        assert_eq!(rx.recv().await.unwrap(), Event::Shutdown);
        reader.await.unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn socket_paths_are_short_and_private() {
        use std::os::unix::fs::PermissionsExt;
        let a = socket_path();
        let b = socket_path();
        assert_ne!(a, b);
        let dir = a.parent().unwrap();
        assert_eq!(std::fs::metadata(dir).unwrap().permissions().mode() & 0o777, 0o700);
        assert!(a.file_name().unwrap().len() < 16);
    }

    #[cfg(unix)]
    #[test]
    fn private_dir_never_reuses_an_existing_directory() {
        let base = std::env::temp_dir().join(format!("patina-mpv-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("patina-42")).unwrap();
        let dir = private_dir(&base, 42).unwrap();
        assert_eq!(dir, base.join("patina-42-1"));
        std::fs::remove_dir_all(&base).unwrap();
    }
}
