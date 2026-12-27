//! About the install: versions, paths, choices and the mpv check.

use anyhow::{Result, anyhow};
use serde::Serialize;

use crate::config;
use crate::state::AppState;
pub use patina_mpv::MIN_VERSION as MIN_MPV;

/// Whether to skip animations: `on`, `off`, or `system` to do as the system's own setting says.
pub fn reduce_motion(setting: &str) -> bool {
    let ask = |program: &str, args: &[&str]| -> String {
        let mut command = std::process::Command::new(program);
        command.args(args).stderr(std::process::Stdio::null());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // no console window
        command.output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
    };
    match setting {
        "on" => true,
        "off" => false,
        _ if cfg!(target_os = "macos") => ask("defaults", &["read", "com.apple.universalaccess", "reduceMotion"]) == "1",
        // "Show animations in Windows" is off.
        _ if cfg!(windows) => ask("reg", &["query", r"HKCU\Control Panel\Desktop\WindowMetrics", "/v", "MinAnimate"]).ends_with('0'),
        _ => ask("gsettings", &["get", "org.gnome.desktop.interface", "enable-animations"]) == "false",
    }
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MpvState {
    Ready,
    /// Runs, but is a build without a release number, so it can't be judged.
    Unverified,
    TooOld,
    Missing,
}

/// Whether mpv is there and new enough, and what to do when it isn't.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MpvStatus {
    pub state: MpvState,
    pub program: String,
    pub version: Option<String>,
    /// The oldest version that works.
    pub needs: String,
    /// One sentence for people.
    pub summary: String,
    /// Commands or steps that fix it, for this system; empty when nothing is wrong.
    pub steps: Vec<String>,
}

impl MpvStatus {
    pub fn usable(&self) -> bool {
        matches!(self.state, MpvState::Ready | MpvState::Unverified)
    }
}

/// How to install or update mpv on this system.
fn mpv_steps(state: MpvState) -> Vec<String> {
    let custom = "Or point Settings → Player at another mpv.".to_string();
    let update = state == MpvState::TooOld;
    let mut steps: Vec<String> = if cfg!(target_os = "macos") {
        vec![if update { "brew upgrade mpv" } else { "brew install mpv" }.into(), "Without Homebrew: get it from https://mpv.io/installation/ and put mpv.app in Applications.".into()]
    } else if cfg!(windows) {
        vec![if update { "winget upgrade shinchiro.mpv" } else { "winget install shinchiro.mpv" }.into(), "Then start Patina again, so it sees the new PATH.".into()]
    } else {
        linux_mpv_steps(&std::fs::read_to_string("/etc/os-release").unwrap_or_default(), update)
    };
    steps.push(custom);
    steps
}

/// Steps for the distribution `os_release` describes. Its stable releases can lag behind.
fn linux_mpv_steps(os_release: &str, update: bool) -> Vec<String> {
    let ids: String = os_release
        .lines()
        .filter_map(|l| l.strip_prefix("ID=").or_else(|| l.strip_prefix("ID_LIKE=")))
        .map(|v| v.trim_matches('"').to_lowercase() + " ")
        .collect();
    let has = |id: &str| ids.split_whitespace().any(|x| x == id);
    if has("arch") {
        vec!["sudo pacman -Syu mpv".into()]
    } else if has("fedora") || has("rhel") {
        vec![if update { "sudo dnf upgrade mpv" } else { "sudo dnf install mpv" }.into()]
    } else if has("debian") || has("ubuntu") {
        vec!["sudo apt update && sudo apt install mpv".into(), "Debian 13 and Ubuntu 25.04 or later have 0.38+. On an older one use https://fruit.je/apt (named on mpv.io) or build it.".into()]
    } else if has("suse") || has("opensuse") {
        vec!["sudo zypper install mpv".into()]
    } else {
        vec!["Install mpv with your package manager (https://mpv.io/installation/), or build it if yours only has an older one.".into()]
    }
}

fn judge(program: &str, probed: Result<String, String>) -> MpvStatus {
    let needs = patina_mpv::MIN_VERSION.to_string();
    let (state, version, summary) = match probed {
        Err(e) => (MpvState::Missing, None, format!("Patina plays everything in mpv, and it could not be started: {e}")),
        Ok(line) => {
            let name = line.split_whitespace().nth(1).unwrap_or("").trim_start_matches('v').to_string();
            match patina_mpv::parse_version(&line) {
                Some(v) if v < patina_mpv::MIN_VERSION => {
                    (MpvState::TooOld, Some(name), format!("mpv {v} is too old: Patina needs {needs} or later."))
                }
                Some(v) => (MpvState::Ready, Some(name), format!("mpv {v} is ready.")),
                None => (MpvState::Unverified, Some(name), "mpv is a development build; its version can't be checked.".to_string()),
            }
        }
    };
    let steps = if matches!(state, MpvState::Missing | MpvState::TooOld) { mpv_steps(state) } else { Vec::new() };
    MpvStatus { state, program: program.into(), version, needs, summary, steps }
}

/// Check the configured (or auto-detected) mpv.
pub async fn mpv_status(app: &AppState) -> MpvStatus {
    mpv_status_of(&app.settings().player.mpv_program()).await
}

pub(crate) async fn mpv_status_of(program: &str) -> MpvStatus {
    judge(program, patina_mpv::probe(program).await.map_err(|e| e.to_string()))
}

/// "mpv v0.41.0 — mpv" for the configured (or auto-detected) mpv.
pub async fn probe_mpv(app: &AppState) -> Result<String> {
    let program = app.settings().player.mpv_program();
    let version = patina_mpv::probe(&program).await.map_err(|e| anyhow!("Could not run {program}: {e}"))?;
    // "mpv v0.41.0 Copyright © …" → "mpv v0.41.0"
    let short: String = version.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
    Ok(format!("{short} — {program}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_and_missing_mpv_come_with_steps() {
        let old = judge("/usr/bin/mpv", Ok("mpv 0.37.0 Copyright".into()));
        assert_eq!((old.state, old.version.as_deref()), (MpvState::TooOld, Some("0.37.0")));
        assert!(!old.usable() && !old.steps.is_empty() && old.summary.contains("0.38.0"), "{old:?}");
        let gone = judge("mpv", Err("No such file".into()));
        assert!(gone.state == MpvState::Missing && !gone.steps.is_empty());
        let good = judge("mpv", Ok("mpv v0.41.0 Copyright".into()));
        assert!(good.usable() && good.steps.is_empty());
        assert!(judge("mpv", Ok("mpv git-abcdef".into())).usable(), "a development build is given the benefit of the doubt");
    }

    #[test]
    fn linux_steps_fit_the_distribution() {
        assert!(linux_mpv_steps("ID=manjaro\nID_LIKE=arch\n", false)[0].contains("pacman"));
        assert!(linux_mpv_steps("ID=ubuntu\nID_LIKE=debian\n", false)[0].contains("apt"));
        assert!(linux_mpv_steps("ID=\"fedora\"\n", true)[0].contains("dnf upgrade"));
        assert!(linux_mpv_steps("", false)[0].contains("package manager"));
    }
}
