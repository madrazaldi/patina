mod cli;
mod fetch;
mod format;
mod item;
mod search;
mod tui;

use std::process::ExitCode;
use std::sync::Mutex;

use anyhow::Result;
use clap::Parser;
use tracing_subscriber::EnvFilter;

use cli::Cli;
use patina_core::state::AppState;

/// Every core this run made, so mpv is closed and reports are flushed on exit.
static APPS: Mutex<Vec<AppState>> = Mutex::new(Vec::new());

/// Remember `app` for the shutdown at exit.
pub(crate) fn keep(app: &AppState) {
    APPS.lock().unwrap().push(app.clone());
}

/// Past this size the log is moved to `patina-tui.log.1` (replacing the older one) at startup.
const LOG_LIMIT: u64 = 5 * 1024 * 1024;

fn rotate_log(path: &std::path::Path) {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > LOG_LIMIT) {
        let _ = std::fs::rename(path, path.with_extension("log.1"));
    }
}

fn init_logging() -> Option<tracing_appender::non_blocking::WorkerGuard> {
    let dir = patina_core::config::data_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("patina-tui.log");
    rotate_log(&path);
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&path).ok()?;
    let filter = EnvFilter::try_from_env("PATINA_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    let (writer, guard) = tracing_appender::non_blocking(file);
    tracing_subscriber::fmt().with_writer(writer).with_ansi(false).with_env_filter(filter).init();
    Some(guard)
}

async fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Some(cmd) => cli::run(cmd).await,
        None => tui::run().await,
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let _guard = init_logging();
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "patina-tui starting");
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("patina-tui: {e}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(run(cli));
    // Closes mpv if it is still open; must run outside the runtime.
    for app in std::mem::take(&mut *APPS.lock().unwrap()) {
        patina_core::player::shutdown(&app);
    }
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("patina-tui: {e:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_a_large_log() {
        let dir = std::env::temp_dir().join(format!("patina-tui-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("patina-tui.log");
        std::fs::write(&log, b"small").unwrap();
        rotate_log(&log);
        assert!(log.exists());
        std::fs::File::create(&log).unwrap().set_len(LOG_LIMIT + 1).unwrap();
        rotate_log(&log);
        assert!(!log.exists());
        assert!(dir.join("patina-tui.log.1").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
