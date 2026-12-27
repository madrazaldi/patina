//! Whether there is a newer Patina on GitHub. Asked at most once a day, and only when
//! `app.check_updates` is on; nothing about this installation is sent.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::state::AppState;
use crate::{config, offline, storage};

const LATEST: &str = "https://api.github.com/repos/madrazaldi/patina/releases/latest";
const DAY: i64 = 24 * 3600;

/// A release newer than this one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Update {
    pub version: String,
    pub url: String,
    pub notes: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Saved {
    checked_at: i64,
    latest: Option<Update>,
    /// A version not to mention again.
    skipped: String,
}

fn path() -> PathBuf {
    config::data_dir().join("updates.json")
}

/// `1.2.3` or `v1.2.3-rc.1`: the numbers, and whether it is a finished release.
fn parse(version: &str) -> Option<([u64; 3], bool)> {
    let v = version.trim().trim_start_matches(['v', 'V']);
    let (numbers, pre) = v.split_once('-').map_or((v, false), |(n, _)| (n, true));
    let mut out = [0; 3];
    let mut parts = numbers.split('.');
    for slot in &mut out {
        *slot = parts.next().unwrap_or("0").parse().ok()?;
    }
    Some((out, !pre))
}

pub fn newer(candidate: &str, than: &str) -> bool {
    matches!((parse(candidate), parse(than)), (Some(a), Some(b)) if a > b)
}

/// The newer release found last, unless it was skipped.
pub fn known(app: &AppState) -> Option<Update> {
    if !app.settings().app.check_updates {
        return None;
    }
    let saved: Saved = storage::read_json(&path()).unwrap_or_default();
    saved.latest.filter(|u| newer(&u.version, config::VERSION) && u.version != saved.skipped)
}

/// Look when it was not done today (or `now`), and return a newer release if there is one.
pub async fn check(app: &AppState, now: bool) -> Result<Option<Update>> {
    let saved: Saved = storage::read_json(&path()).unwrap_or_default();
    if !now && (!app.settings().app.check_updates || offline::now() - saved.checked_at < DAY) {
        return Ok(known(app));
    }
    let latest = latest(LATEST).await?;
    storage::update_json::<Saved, _>(&path(), |s| {
        s.checked_at = offline::now();
        s.latest = latest.clone();
        if now {
            s.skipped.clear();
        }
    })?;
    Ok(latest.filter(|u| newer(&u.version, config::VERSION) && (now || u.version != saved.skipped)))
}

/// Don't mention this version again.
pub fn skip(version: &str) -> Result<()> {
    storage::update_json::<Saved, _>(&path(), |s| s.skipped = version.to_string())
}

async fn latest(url: &str) -> Result<Option<Update>> {
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
        html_url: String,
        #[serde(default)]
        body: Option<String>,
    }
    let http = reqwest::Client::builder().timeout(Duration::from_secs(15)).user_agent(concat!("patina/", env!("CARGO_PKG_VERSION"))).build()?;
    let resp = http.get(url).header("Accept", "application/vnd.github+json").send().await.context("asking GitHub for the latest release")?;
    if resp.status().as_u16() == 404 {
        // Nothing has been released yet.
        return Ok(None);
    }
    let r: Release = resp.error_for_status()?.json().await?;
    // The link is opened in a browser: only ever one of this project's pages.
    let url = if r.html_url.starts_with("https://github.com/madrazaldi/patina/") { r.html_url } else { "https://github.com/madrazaldi/patina/releases".into() };
    Ok(Some(Update { version: r.tag_name.trim_start_matches('v').to_string(), url, notes: r.body.unwrap_or_default() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number_and_a_release_beats_its_candidate() {
        assert!(newer("v0.10.0", "0.9.9"));
        assert!(newer("1.0.0", "1.0.0-rc.1"));
        assert!(!newer("1.0.0-rc.1", "1.0.0"));
        assert!(!newer("0.4.0", "0.4.0"));
        assert!(!newer("nonsense", "0.4.0"));
    }
}
