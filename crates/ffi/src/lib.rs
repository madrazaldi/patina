//! The iOS app's core: [`patina_core`] behind a UniFFI interface, so the app runs the same
//! backend as the desktop app and the TUI.
//!
//! The interface is small on purpose. The app calls commands by name with JSON arguments
//! ([`Core::call`], the command table in `commands.rs`) and decodes the JSON results into its
//! `Codable` models; events reach it the same way ([`CoreHost::event`]). What only the app can do
//! comes through [`CoreHost`]: the Keychain, and the video engine, which answers mpv's JSON IPC
//! one line at a time so the core's player drives it as it drives mpv.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use patina_core::platform::{self, Device, Platform};
use patina_core::{AppState, CoreEvent, EventSink};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

mod commands;

uniffi::setup_scaffolding!();

/// A command that failed; `message` is for the user.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum CoreError {
    #[error("{message}")]
    Failed { message: String },
}

impl CoreError {
    fn new(message: impl Into<String>) -> Self {
        Self::Failed { message: message.into() }
    }
}

/// The directories the core writes to.
#[derive(Debug, Clone, uniffi::Record)]
pub struct CorePaths {
    /// `config.json`, `downloads.json`, `offline-progress.json`.
    pub config: String,
    /// Checkpoints, saved queues, artwork of downloads.
    pub data: String,
    /// The artwork cache, which the system may purge.
    pub cache: String,
    /// Downloaded media.
    pub downloads: String,
}

/// How the app describes the device to Plex.
#[derive(Debug, Clone, uniffi::Record)]
pub struct DeviceInfo {
    /// `X-Plex-Platform` ("iOS").
    pub platform: String,
    /// The OS version.
    pub platform_version: String,
    /// The model ("iPhone", "iPad").
    pub device: String,
    /// The name the user gave the device.
    pub device_name: String,
}

/// What the app does for the core. Called from the core's threads.
#[uniffi::export(with_foreign)]
pub trait CoreHost: Send + Sync {
    /// A `CoreEvent`: its name (`now-playing`, ...) and its payload as JSON.
    fn event(&self, name: String, payload: String);
    /// A secret (`auth.token`, `server.manual_token`, `seerr.api_key`) from the Keychain.
    fn secret(&self, key: String) -> Option<String>;
    /// Store a secret; `None` deletes it.
    fn set_secret(&self, key: String, value: Option<String>) -> Result<(), CoreError>;
    /// Playback starts: connection `id` to the engine opens. The core's requests follow as
    /// [`CoreHost::engine_send`]; the engine answers with [`Core::engine_receive`].
    fn engine_open(&self, id: u64);
    /// One line of mpv's JSON IPC for the engine of connection `id`.
    fn engine_send(&self, id: u64, line: String);
}

/// The core. The app makes one, for the life of the process.
#[derive(uniffi::Object)]
pub struct Core {
    app: AppState,
    host: Arc<dyn CoreHost>,
    runtime: tokio::runtime::Runtime,
    engines: Arc<Engines>,
}

#[uniffi::export]
impl Core {
    /// Set the core up with the app's directories and device; nothing runs until [`Core::start`].
    #[uniffi::constructor]
    pub fn new(paths: CorePaths, device: DeviceInfo, host: Arc<dyn CoreHost>) -> Result<Arc<Self>, CoreError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("patina-core")
            .build()
            .map_err(|e| CoreError::new(format!("could not start the core: {e}")))?;
        let engines = Arc::new(Engines { host: host.clone(), next: AtomicU64::new(1), open: Mutex::default(), runtime: runtime.handle().clone() });
        let installed = platform::install(Platform {
            config_dir: PathBuf::from(paths.config),
            data_dir: PathBuf::from(paths.data),
            cache_dir: PathBuf::from(paths.cache),
            downloads_dir: PathBuf::from(paths.downloads),
            json_settings: true,
            secrets: Some(Arc::new(Secrets(host.clone()))),
            engine: Some(engines.clone()),
            device: Some(Device {
                platform: device.platform,
                platform_version: device.platform_version,
                device: device.device,
                device_name: device.device_name,
            }),
        });
        if !installed {
            return Err(CoreError::new("the core is already running"));
        }
        let host_for_core = host.clone();
        let app = {
            let _guard = runtime.enter();
            AppState::new(Arc::new(Sink(host)), runtime.handle().clone())
        };
        Ok(Arc::new(Self { app, host: host_for_core, runtime, engines }))
    }

    /// Restore the saved session and start the background work.
    pub fn start(&self) {
        self.runtime.spawn(patina_core::session::restore(self.app.clone()));
        patina_core::downloads::resume(&self.app);
    }

    /// Run a command: `method` is its name (`home_hubs`), `args` a JSON object of its arguments.
    /// Returns its result as JSON (`null` for none).
    pub async fn call(&self, method: String, args: String) -> Result<String, CoreError> {
        let app = self.app.clone();
        let host = self.host.clone();
        let task = self.runtime.spawn(async move {
            let args: Value = if args.trim().is_empty() { Value::Null } else { serde_json::from_str(&args)? };
            let progress = move |id: u64, value: Value| {
                host.event("progress".into(), serde_json::json!({ "id": id, "value": value }).to_string());
            };
            commands::dispatch(&app, &method, commands::Args::new(args), &progress).await
        });
        match task.await {
            Ok(Ok(v)) => Ok(v.to_string()),
            Ok(Err(e)) => Err(CoreError::new(format!("{e:#}"))),
            Err(e) => Err(CoreError::new(format!("the command stopped: {e}"))),
        }
    }

    /// Run a command and wait for it on this thread: for the reads screens make while they
    /// draw (settings, saved views, the undo stack), which don't touch the network.
    pub fn call_sync(&self, method: String, args: String) -> Result<String, CoreError> {
        let app = self.app.clone();
        let host = self.host.clone();
        let result = self.runtime.block_on(async move {
            let args: Value = if args.trim().is_empty() { Value::Null } else { serde_json::from_str(&args)? };
            let progress = move |id: u64, value: Value| {
                host.event("progress".into(), serde_json::json!({ "id": id, "value": value }).to_string());
            };
            commands::dispatch(&app, &method, commands::Args::new(args), &progress).await
        });
        result.map(|v| v.to_string()).map_err(|e| CoreError::new(format!("{e:#}")))
    }

    /// Artwork resized to fit `width`×`height` (a server path or a URL), through the disk
    /// cache; `server` is the machine id of another server of the account.
    pub async fn image(&self, source: String, width: u32, height: u32, server: Option<String>) -> Option<Vec<u8>> {
        let app = self.app.clone();
        let task = self.runtime.spawn(async move {
            match server.filter(|id| !patina_core::servers::is_current(&app, Some(id))) {
                Some(id) => patina_core::servers::image(&app, &id, &source, width, height).await,
                None => patina_core::images::fetch(&app, &source, width, height).await,
            }
        });
        task.await.ok().flatten().map(|(bytes, _)| bytes)
    }

    /// The saved artwork of a download; works offline.
    pub fn download_poster(&self, id: String) -> Option<Vec<u8>> {
        patina_core::images::download_poster(&self.app, &id).map(|(bytes, _)| bytes)
    }

    /// The preview picture (JPEG) of what plays at `ms`, when the server made some.
    pub async fn seek_preview(&self, ms: i64) -> Option<Vec<u8>> {
        let app = self.app.clone();
        let found = self.runtime.spawn(async move { patina_core::bif::current(&app).await }).await.ok()??;
        Some(found.at(ms).1.to_vec())
    }

    /// The state the screens start from, as JSON.
    pub fn snapshot(&self) -> String {
        serde_json::to_string(&self.app.snapshot()).unwrap_or_else(|_| "{}".into())
    }

    /// One line from the engine of connection `id`: a reply or an event, as mpv sends them.
    pub fn engine_receive(&self, id: u64, line: String) {
        if let Some(tx) = self.engines.open.lock().unwrap().get(&id) {
            let _ = tx.send(line);
        }
    }

    /// The engine of connection `id` stopped (mpv quit).
    pub fn engine_close(&self, id: u64) {
        self.engines.open.lock().unwrap().remove(&id);
    }

    /// Stop playback and let the last reports reach Plex (the app is terminating).
    pub fn shutdown(&self) {
        patina_core::player::shutdown(&self.app);
        let app = self.app.clone();
        let _ = self.runtime.block_on(async move {
            tokio::time::timeout(std::time::Duration::from_secs(3), patina_core::report::flush(&app, std::time::Duration::from_secs(3))).await
        });
    }
}

struct Sink(Arc<dyn CoreHost>);

impl EventSink for Sink {
    fn emit(&self, event: CoreEvent) {
        self.0.event(event.name().to_string(), event.payload().to_string());
    }
}

struct Secrets(Arc<dyn CoreHost>);

impl platform::Secrets for Secrets {
    fn get(&self, key: &str) -> Option<String> {
        self.0.secret(key.to_string())
    }

    fn set(&self, key: &str, value: Option<&str>) -> anyhow::Result<()> {
        self.0.set_secret(key.to_string(), value.map(str::to_string)).map_err(|e| anyhow::anyhow!("{e}"))
    }
}

/// Connections to the app's engine, one per playback.
struct Engines {
    host: Arc<dyn CoreHost>,
    next: AtomicU64,
    /// Lines from the engine, by connection.
    open: Mutex<HashMap<u64, mpsc::UnboundedSender<String>>>,
    runtime: tokio::runtime::Handle,
}

impl platform::Engine for Engines {
    fn open(
        &self,
    ) -> anyhow::Result<(Box<dyn tokio::io::AsyncRead + Send + Unpin>, Box<dyn tokio::io::AsyncWrite + Send + Unpin>)> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (core_side, engine_side) = tokio::io::duplex(1 << 16);
        let (engine_read, mut engine_write) = tokio::io::split(engine_side);
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        self.open.lock().unwrap().insert(id, tx);
        // The core's requests, a line at a time, to the app.
        let host = self.host.clone();
        self.runtime.spawn(async move {
            let mut lines = BufReader::new(engine_read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                host.engine_send(id, line);
            }
        });
        // The engine's replies and events, to the core; the stream ends when the engine closes.
        self.runtime.spawn(async move {
            while let Some(mut line) = rx.recv().await {
                line.push('\n');
                if engine_write.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
            let _ = engine_write.shutdown().await;
        });
        self.host.engine_open(id);
        let (read, write) = tokio::io::split(core_side);
        Ok((Box::new(read), Box::new(write)))
    }
}
