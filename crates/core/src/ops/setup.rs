//! About the install: versions, paths, choices and the mpv check.

use anyhow::{Result, anyhow};
use serde::Serialize;

use crate::config;
use crate::state::AppState;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Choice {
    pub id: &'static str,
    pub label: &'static str,
    pub color: Option<&'static str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    pub version: &'static str,
    pub config_path: String,
    pub mpv_config_dir: String,
    pub mpv_conf_exists: bool,
    pub qualities: Vec<Choice>,
    pub accents: Vec<Choice>,
    /// Debug builds: `PATINA_ROUTE=/item/100` opens a page on startup.
    pub debug_route: Option<String>,
    /// Debug builds: `PATINA_PLAY=<ratingKey>` starts playback on startup.
    pub debug_play: Option<String>,
}

pub fn info() -> Info {
    let mpv_dir = config::mpv_config_dir();
    let debug = |k: &str| if cfg!(debug_assertions) { std::env::var(k).ok() } else { None };
    Info {
        version: config::VERSION,
        config_path: config::config_dir().join("config.toml").display().to_string(),
        mpv_config_dir: mpv_dir.display().to_string(),
        mpv_conf_exists: mpv_dir.join("mpv.conf").exists(),
        qualities: config::QUALITIES.iter().map(|q| Choice { id: q.id, label: q.label, color: None }).collect(),
        accents: config::ACCENTS.iter().map(|a| Choice { id: a.id, label: a.label, color: Some(a.color) }).collect(),
        debug_route: debug("PATINA_ROUTE"),
        debug_play: debug("PATINA_PLAY"),
    }
}

/// "mpv v0.41.0 — mpv" for the configured (or auto-detected) mpv.
pub async fn probe_mpv(app: &AppState) -> Result<String> {
    let program = app.settings().player.mpv_program();
    let version = patina_mpv::probe(&program).await.map_err(|e| anyhow!("Could not run {program}: {e}"))?;
    // "mpv v0.41.0 Copyright © …" → "mpv v0.41.0"
    let short: String = version.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
    Ok(format!("{short} — {program}"))
}

/// Only allow-listed fields are exported. No URLs, user names, paths, server
/// responses, command lines or raw errors belong in a support report.
pub async fn doctor(app: &AppState, network: bool) -> serde_json::Value {
    use std::time::{Duration, Instant};
    let program = app.settings().player.mpv_program();
    let version = patina_mpv::probe(&program).await.ok();
    let ipc = if version.is_some() {
        tokio::time::timeout(Duration::from_secs(8), async {
            let (mpv, _events) = patina_mpv::Mpv::spawn(patina_mpv::SpawnOptions {
                program,
                extra_args: vec!["--no-config".into(), "--vo=null".into(), "--ao=null".into()],
                http_headers: vec![],
            })
            .await?;
            let result = mpv.get_property("mpv-version").await;
            let _ = mpv.quit().await;
            result
        })
        .await
        .is_ok_and(|r| r.is_ok())
    } else {
        false
    };
    let mut report = serde_json::json!({
        "patina": config::VERSION, "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH, "mpvCompatible": version.is_some(),
        "mpvIpc": ipc, "configWritable": tempfile::NamedTempFile::new_in(config::config_dir()).is_ok(),
        "help": if ipc { "Player ready" } else { "Install mpv 0.38+ from https://mpv.io/installation/ and select it in Settings → Player" }
    });
    if network && let Some(session) = app.session() {
        let start = Instant::now();
        let ok = tokio::time::timeout(Duration::from_secs(5), session.server.sections()).await.is_ok_and(|r| r.is_ok());
        report["connection"] =
            serde_json::json!({"kind": crate::controls::connection_info(&session).kind, "ok":ok, "elapsedMs":start.elapsed().as_millis()});
    }
    report
}

pub async fn latest_release() -> Result<String> {
    let res = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(6))
        .build()?
        .get("https://api.github.com/repos/madrazaldi/patina/releases/latest")
        .header("User-Agent", "patina")
        .send()
        .await?
        .error_for_status()?
        .json::<serde_json::Value>()
        .await?;
    let tag = res["tag_name"].as_str().ok_or_else(|| anyhow!("Missing release tag"))?;
    let parse = |s: &str| s.trim_start_matches('v').split('.').map(str::parse::<u32>).collect::<Result<Vec<_>, _>>();
    if parse(tag)? > parse(config::VERSION)? {
        Ok(format!("{tag} is available at https://github.com/madrazaldi/patina/releases/latest"))
    } else {
        Ok("Up to date".into())
    }
}
