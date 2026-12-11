//! What an embedding front end supplies in place of the desktop's surroundings. The iOS app
//! keeps its files in its sandbox, its tokens in the Keychain, and plays through its own
//! engine; it installs a [`Platform`] once, before it builds the [`AppState`](crate::AppState).
//! With none installed the core behaves as on the desktop.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use tokio::io::{AsyncRead, AsyncWrite};

/// Where tokens are kept instead of the settings file. Keys are `section.key`
/// (`auth.token`, `server.manual_token`, `seerr.api_key`).
pub trait Secrets: Send + Sync {
    fn get(&self, key: &str) -> Option<String>;
    /// `None` deletes the secret.
    fn set(&self, key: &str, value: Option<&str>) -> anyhow::Result<()>;
}

/// A player that answers mpv's JSON IPC (see `patina_mpv::Mpv::attach`): each call opens a
/// new connection to it, one per playback, as spawning mpv does on the desktop.
pub trait Engine: Send + Sync {
    #[allow(clippy::type_complexity)]
    fn open(&self) -> anyhow::Result<(Box<dyn AsyncRead + Send + Unpin>, Box<dyn AsyncWrite + Send + Unpin>)>;
}

/// How the client describes itself to Plex, when not the desktop's defaults.
#[derive(Debug, Clone, Default)]
pub struct Device {
    /// `X-Plex-Platform` ("iOS").
    pub platform: String,
    /// `X-Plex-Platform-Version`: the OS version.
    pub platform_version: String,
    /// `X-Plex-Device` ("iPhone", "iPad").
    pub device: String,
    /// `X-Plex-Device-Name`: the name the user gave the device.
    pub device_name: String,
}

pub struct Platform {
    /// Settings, `downloads.json`, `offline-progress.json`.
    pub config_dir: PathBuf,
    /// Checkpoints, saved queues and the artwork of downloads.
    pub data_dir: PathBuf,
    /// The artwork cache, which the system may purge.
    pub cache_dir: PathBuf,
    /// Downloaded media.
    pub downloads_dir: PathBuf,
    /// Settings are `config.json` (the same keys as `config.toml`) instead of TOML.
    pub json_settings: bool,
    pub secrets: Option<Arc<dyn Secrets>>,
    pub engine: Option<Arc<dyn Engine>>,
    pub device: Option<Device>,
}

static PLATFORM: OnceLock<Platform> = OnceLock::new();

/// Install the platform for the life of the process. Only the first call counts; false when
/// one was already installed.
pub fn install(platform: Platform) -> bool {
    PLATFORM.set(platform).is_ok()
}

pub fn get() -> Option<&'static Platform> {
    PLATFORM.get()
}

pub(crate) fn engine() -> Option<Arc<dyn Engine>> {
    get().and_then(|p| p.engine.clone())
}

pub(crate) fn secrets() -> Option<Arc<dyn Secrets>> {
    get().and_then(|p| p.secrets.clone())
}

/// Desktop-only features (mpv's own window, Discord, the mpv settings) are off.
pub fn embedded() -> bool {
    get().is_some()
}
