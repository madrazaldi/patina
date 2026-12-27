//! A settings folder written by Patina 0.3 opens in this version with everything still there.
mod common;

use common::*;
use patina_core::{downloads, migrate, offline, prefs, smart};

fn fixture(dir: &std::path::Path) -> std::path::PathBuf {
    let to = dir.join("config/patina");
    std::fs::create_dir_all(&to).unwrap();
    std::fs::create_dir_all(dir.join("old")).unwrap();
    std::fs::write(dir.join("old/Kept.mkv"), "0123456789").unwrap();
    let from = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v0.3");
    for f in std::fs::read_dir(from).unwrap().flatten() {
        let text = std::fs::read_to_string(f.path()).unwrap().replace("FILES", &dir.join("old").display().to_string().replace('\\', "/"));
        std::fs::write(to.join(f.file_name()), text).unwrap();
    }
    to
}

#[test]
fn state_from_0_3_is_upgraded_once_and_backed_up() {
    let temp = tempfile::tempdir().unwrap();
    let dir = fixture(temp.path());
    worker(temp.path(), "upgrade_worker", &[]);
    for f in ["config.toml", "downloads.json", "offline-progress.json", "smart-downloads.json", "playback-prefs.json"] {
        assert!(dir.join("backup-v1").join(f).exists(), "{f} was not backed up");
    }
    let schema = std::fs::read_to_string(dir.join("schema.json")).unwrap();
    assert!(schema.contains(&format!("\"version\": {}", migrate::VERSION)), "{schema}");
    // Opening it again changes nothing.
    let before = std::fs::read(dir.join("downloads.json")).unwrap();
    assert_eq!(migrate::upgrade(&dir).unwrap(), None);
    assert_eq!(std::fs::read(dir.join("downloads.json")).unwrap(), before);
}

#[tokio::test]
async fn upgrade_worker() {
    if dir().is_none() {
        return;
    }
    let app = patina_core::AppState::new(std::sync::Arc::new(Sink::default()), tokio::runtime::Handle::current());
    let s = app.settings();
    assert_eq!((s.auth.token.as_deref(), s.auth.account_id.as_deref()), (Some("fixture-token"), Some("alice")));
    assert_eq!((s.client_id.as_str(), s.seerr.api_key.as_str()), ("fixture-client", "fixture-key"));
    assert_eq!((s.player.quality.as_str(), s.player.watched_threshold, s.player.continuous), ("8m-1080", 0.85, false));
    assert_eq!((s.ui.accent.as_str(), s.ui.poster_size, s.ui.saved_views.len()), ("teal", 200, 1));
    assert!(!s.player.integrated && !s.player.smart_play, "new behaviour stays off for an existing setup");
    app.set_session(Some(session("http://127.0.0.1:1", "alice")), vec![]);

    let list = downloads::list(&app);
    assert_eq!(list.len(), 2);
    let kept = list.iter().find(|d| d.id == "done-1").unwrap();
    assert!(kept.on_disk(), "the finished file is still playable: {kept:?}");
    assert_eq!(kept.parts.len(), 1);
    assert_eq!(list.iter().find(|d| d.id == "paused-1").unwrap().received, 40);

    let queue = offline::queue(&app);
    assert_eq!(queue.len(), 1, "progress from before the upgrade still waits to be sent");
    assert_eq!(queue[0].title, "Kept (2020)");
    assert_eq!(offline::position(kept), 1_200_000);
    assert_eq!(smart::overview(&app).budget, Some(5_000_000_000));
    // Settings keep saving after the upgrade, and keep what they held.
    app.update_settings(|s| s.ui.poster_size = 180);
    assert_eq!(app.settings().auth.token.as_deref(), Some("fixture-token"));
    let scope = prefs::Scope { account: "alice".into(), server: "mock-machine-0001".into() };
    let film: patina_plex::Metadata =
        serde_json::from_value(serde_json::json!({ "type": "movie", "Media": [{ "videoResolution": "4k" }, { "videoResolution": "1080" }] })).unwrap();
    assert_eq!(prefs::media_index(Some(&scope), &film, None), 1, "the saved version rule still applies");
}

#[test]
fn trying_again_keeps_the_first_backup() {
    let temp = tempfile::tempdir().unwrap();
    let dir = fixture(temp.path());
    let original = std::fs::read(dir.join("downloads.json")).unwrap();
    std::fs::write(dir.join("offline-progress.json"), "not json").unwrap();
    assert!(migrate::upgrade(&dir).is_err());
    assert!(migrate::upgrade(&dir).is_err());
    assert_ne!(std::fs::read(dir.join("downloads.json")).unwrap(), original, "the first attempt got this far");
    assert_eq!(std::fs::read(dir.join("backup-v1/downloads.json")).unwrap(), original);
}

#[test]
fn a_new_or_newer_folder_is_left_alone() {
    let temp = tempfile::tempdir().unwrap();
    assert_eq!(migrate::upgrade(temp.path()).unwrap(), None);
    assert!(temp.path().join("schema.json").exists() && !temp.path().join("backup-v1").exists());
    std::fs::write(temp.path().join("schema.json"), r#"{ "version": 99 }"#).unwrap();
    std::fs::write(temp.path().join("downloads.json"), "[]").unwrap();
    assert_eq!(migrate::upgrade(temp.path()).unwrap(), None);
    assert!(std::fs::read_to_string(temp.path().join("schema.json")).unwrap().contains("99"));
}
