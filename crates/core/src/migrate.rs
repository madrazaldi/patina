//! The version of what Patina keeps on disk, and how older versions become the current one.
//!
//! `schema.json` in the settings folder holds the version. A folder without it was written by
//! Patina 0.3 or older (version 1). Before a migration changes anything, every file it may touch
//! is copied to `backup-v<old>` next to them. Fields added with a default need no migration;
//! bump [`VERSION`] only when an older file would be misread.

use std::path::Path;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::{config, storage};

/// What this build writes.
pub const VERSION: u32 = 2;

const SCHEMA: &str = "schema.json";
/// Everything in the settings folder a migration may change.
const FILES: [&str; 6] = ["config.toml", "downloads.json", "offline-progress.json", "smart-downloads.json", "playback-prefs.json", "hidden.json"];

/// Bring the settings folder up to date. A failure is logged and leaves the files as they were:
/// every format still reads files of the version before.
pub fn run() {
    let dir = config::config_dir();
    match upgrade(&dir) {
        Ok(Some(from)) => tracing::info!("saved state upgraded from version {from} to {VERSION}"),
        Ok(None) => {}
        Err(e) => tracing::error!("could not upgrade the saved state: {e:#}"),
    }
}

fn version(dir: &Path) -> Result<Option<u32>> {
    let v: Value = storage::read_json(&dir.join(SCHEMA))?;
    Ok(v["version"].as_u64().map(|v| v as u32))
}

/// Upgrade `dir`; the version it was at, when it was behind.
pub fn upgrade(dir: &Path) -> Result<Option<u32>> {
    let schema = dir.join(SCHEMA);
    let _lock = storage::lock(&schema)?;
    let known = version(dir)?;
    let used = FILES.iter().any(|f| dir.join(f).exists());
    let from = match known {
        Some(v) if v > VERSION => {
            // Written by a newer Patina: its extra fields are ignored, not removed.
            tracing::warn!("the saved state is from a newer Patina (version {v}); some of it may not show here");
            return Ok(None);
        }
        Some(v) if v == VERSION => return Ok(None),
        Some(v) => v,
        // Nothing saved yet: start at the current version.
        None if !used => {
            storage::write(&schema, &serde_json::to_vec_pretty(&json!({ "version": VERSION }))?)?;
            return Ok(None);
        }
        None => 1,
    };
    let backup = dir.join(format!("backup-v{from}"));
    std::fs::create_dir_all(&backup)?;
    for file in FILES.iter().filter(|f| dir.join(f).exists()) {
        let copy = backup.join(file);
        // One from an attempt that failed halfway is the original; what is here now may not be.
        if !copy.exists() {
            storage::write(&copy, &std::fs::read(dir.join(file))?).with_context(|| format!("backing up {file}"))?;
        }
    }
    if from < 2 {
        to_v2(dir)?;
    }
    storage::write(&schema, &serde_json::to_vec_pretty(&json!({ "version": VERSION }))?)?;
    Ok(Some(from))
}

/// Version 2: watch progress names its title, so the sync queue can list it after the download
/// is gone, and says that it came from a download. Finished downloads list their file as a part.
fn to_v2(dir: &Path) -> Result<()> {
    let path = dir.join("downloads.json");
    let mut downloads: Vec<Value> = {
        let _lock = storage::lock(&path)?;
        let mut list: Vec<Value> = storage::read_json(&path)?;
        let before = list.clone();
        for d in list.iter_mut().filter(|d| d["state"] == "done" && d["file"].is_string() && d["parts"].as_array().is_none_or(Vec::is_empty)) {
            d["parts"] = json!([{ "file": d["file"], "size": d["size"], "received": d["size"], "durationMs": d["item"]["duration"].as_i64().unwrap_or(0), "done": true }]);
        }
        if list != before {
            storage::write(&path, &serde_json::to_vec_pretty(&list)?)?;
        }
        list
    };
    let titles: std::collections::HashMap<String, String> = downloads
        .drain(..)
        .filter_map(|d| {
            let item: patina_plex::Metadata = serde_json::from_value(d["item"].clone()).ok()?;
            Some((d["id"].as_str()?.to_string(), item.full_title()))
        })
        .collect();
    let path = dir.join("offline-progress.json");
    if path.exists() {
        storage::update_json::<Vec<Value>, _>(&path, |list| {
            for p in list {
                let title = p["id"].as_str().and_then(|id| titles.get(id)).cloned();
                if let (Some(title), Some(o)) = (title, p.as_object_mut()) {
                    o.entry("title").or_insert(json!(title));
                    o.entry("local").or_insert(json!(true));
                }
            }
        })?;
    }
    Ok(())
}
