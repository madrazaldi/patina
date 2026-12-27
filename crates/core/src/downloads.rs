//! Durable downloads shared by both front ends. A process lease owns the worker;
//! manifest transactions coordinate pause, remove and progress across processes.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, ensure};
use futures::StreamExt;
use patina_plex::{Metadata, MetadataOptions, PlexServer};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

use crate::state::{AppState, CoreEvent, Session};
use crate::{config, storage};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Queued,
    Downloading,
    Paused,
    Done,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Download {
    pub id: String,
    pub server_id: String,
    pub server_name: String,
    pub item: Metadata,
    pub file: Option<String>,
    pub poster: Option<String>,
    pub size: i64,
    pub received: i64,
    pub state: State,
    pub error: Option<String>,
    pub added_at: i64,
    /// Account that queued this file. Legacy downloads remain playable but never sync to an inferred user.
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub validator: Option<String>,
    #[serde(default)]
    pub source_key: Option<String>,
    #[serde(default)]
    pub bundle: Bundle,
    /// Smart-download policy that fetched this file and may remove it again
    /// (see [`crate::smart`]); `None` for downloads someone asked for by hand.
    #[serde(default)]
    pub policy: Option<String>,
}

/// Old manifests load as a single file. Suffixes are derived locally, never from Plex paths.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Bundle {
    pub version: Option<i64>,
    pub key: Option<String>,
    pub parts: usize,
    /// One-based part being transferred, zero before the worker starts.
    #[serde(default)]
    pub current_part: usize,
    pub subtitles: Vec<usize>,
    pub height: Option<u32>,
}

pub fn bytes(media: &patina_plex::Media) -> i64 {
    media.parts.iter().try_fold(0i64, |n, p| n.checked_add(p.size.filter(|v| *v > 0)?)).unwrap_or(0)
}

fn sibling(path: &Path, index: usize, sub: bool) -> PathBuf {
    let suffix = if sub { "sub" } else { "media" };
    PathBuf::from(format!("{}.patina-{suffix}-{index}", path.display()))
}

impl Download {
    pub fn playback_path(&self) -> Result<String> {
        let path = self.file.as_deref().context("Downloaded file is missing")?;
        let mut paths = vec![path.to_string()];
        for i in 1..self.bundle.parts {
            paths.push(sibling(Path::new(path), i, false).display().to_string());
        }
        Ok(crate::player::join_parts(&paths))
    }
    pub fn subtitle_path(&self) -> Option<String> {
        let file = Path::new(self.file.as_deref()?);
        let paths: Vec<_> = self.bundle.subtitles.iter().map(|&i| sibling(file, i, true).display().to_string()).collect();
        if paths.is_empty() {
            return None;
        }
        if self.bundle.parts <= 1 {
            return Some(paths[0].clone());
        }
        let mut segments = Vec::new();
        for (i, part) in self.item.media.first()?.parts.iter().enumerate() {
            let duration = part.duration? as f64 / 1000.;
            let path = sibling(file, i, true).display().to_string();
            if self.bundle.subtitles.contains(&i) {
                segments.push(format!("%{}%{},0,{duration}", path.len(), path));
            } else {
                // mpv 0.38–0.40 cannot parse !gap. An empty in-memory WebVTT
                // track keeps the next subtitle aligned without a temporary file.
                let blank = "memory://WEBVTT\n\n";
                segments.push(format!("%{}%{},0,{duration}", blank.len(), blank));
            }
        }
        Some(format!("edl://{}", segments.join(";")))
    }
}

/// This module's share of [`AppState`].
#[derive(Default)]
pub(crate) struct Service {
    /// Whether this process's worker runs.
    running: Arc<AtomicBool>,
    /// Bytes received by this process's transfers since their last save to the manifest. Shown
    /// at once, saved every few seconds, so a transfer doesn't rewrite and sync the file twice
    /// a second.
    progress: Mutex<HashMap<String, i64>>,
}
/// How often a running transfer saves its byte count for other processes.
const SAVE_PROGRESS_EVERY: Duration = Duration::from_secs(5);

fn set_progress(app: &AppState, id: &str, received: Option<i64>) {
    let mut map = app.downloads.progress.lock().unwrap();
    match received {
        Some(n) => {
            map.insert(id.to_string(), n);
        }
        None => {
            map.remove(id);
        }
    }
}

/// Clears a busy flag when dropped, also when the task holding it panics.
struct Busy(Arc<AtomicBool>);

impl Busy {
    /// The flag, unless it was already set.
    fn claim(flag: &Arc<AtomicBool>) -> Option<Self> {
        (!flag.swap(true, Ordering::SeqCst)).then(|| Busy(flag.clone()))
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}
fn manifest() -> PathBuf {
    config::config_dir().join("downloads.json")
}
fn artwork_dir() -> PathBuf {
    config::data_dir().join("artwork")
}
fn update<R>(f: impl FnOnce(&mut Vec<Download>) -> R) -> Result<R> {
    storage::update_json(&manifest(), |list: &mut Vec<Download>| {
        relocate_all(list);
        f(list)
    })
}

/// A stored absolute path, moved under `dir` when it points into an older copy of `dir`:
/// iOS moves an app's container (and so every folder in it) when the app is updated.
fn relocate(stored: &str, dir: &Path) -> Option<String> {
    let base = dir.to_string_lossy();
    if stored.starts_with(&format!("{base}/")) {
        return None;
    }
    let parent = dir.parent()?.file_name()?.to_string_lossy();
    let name = dir.file_name()?.to_string_lossy();
    let anchor = format!("/{parent}/{name}/");
    let at = stored.find(&anchor)?;
    Some(format!("{base}/{}", &stored[at + anchor.len()..]))
}

/// Re-anchor the files of an embedded app's downloads under its current folders.
fn relocate_all(list: &mut [Download]) {
    let Some(p) = crate::platform::get() else { return };
    for d in list.iter_mut() {
        if let Some(moved) = d.file.as_deref().and_then(|f| relocate(f, &p.downloads_dir)) {
            d.file = Some(moved);
        }
        if let Some(moved) = d.poster.as_deref().and_then(|f| relocate(f, &config::data_dir())) {
            d.poster = Some(moved);
        }
    }
}

pub fn list(app: &AppState) -> Vec<Download> {
    let mut list: Vec<Download> = storage::read_json(&manifest()).unwrap_or_else(|e| {
        tracing::error!("downloads: {e:#}");
        Vec::new()
    });
    relocate_all(&mut list);
    let progress = app.downloads.progress.lock().unwrap();
    for d in list.iter_mut().filter(|d| d.state == State::Downloading) {
        if let Some(&n) = progress.get(&d.id) {
            d.received = d.received.max(n);
        }
    }
    drop(progress);
    list
}
fn entry(app: &AppState, id: &str) -> Option<Download> {
    list(app).into_iter().find(|d| d.id == id)
}
fn emit(app: &AppState) {
    app.emit(CoreEvent::Downloads(list(app)));
}
fn change(app: &AppState, f: impl FnOnce(&mut Vec<Download>)) {
    if let Err(e) = update(f) {
        app.error(format!("Could not save downloads: {e:#}"));
    }
    emit(app);
}
pub fn poster(app: &AppState, id: &str) -> Option<PathBuf> {
    entry(app, id)?.poster.map(PathBuf::from)
}

/// Identity of a download: one file per server, account and item.
pub fn id_for(server_id: &str, account: &str, rating_key: &str) -> String {
    format!("{server_id}:{account}:{rating_key}")
}

pub async fn enqueue(app: &AppState, rating_key: &str) -> Result<usize> {
    enqueue_version(app, rating_key, None, None).await
}

pub async fn enqueue_version(app: &AppState, rating_key: &str, version: Option<usize>, height: Option<u32>) -> Result<usize> {
    let session = app.session().ok_or_else(|| anyhow!("Not connected."))?;
    let server = &session.server;
    let item = server.metadata(rating_key, MetadataOptions::default()).await?.ok_or_else(|| anyhow!("Item not found."))?;
    let items = if item.is_playable() { vec![item] } else { server.all_leaves(rating_key).await?.metadata };
    ensure!(version.is_none_or(|v| items.len() == 1 && v < items[0].media.len()), "No such version");
    ensure!(height.is_none_or(|h| matches!(h, 360 | 480 | 720 | 1080)), "Choose 360, 480, 720 or 1080");
    plan(app, &session, items, None, version, height)
}

/// Queue the playable items for the session's server and account; those
/// already downloaded are skipped. `policy` marks them as managed by a smart
/// download policy.
pub(crate) fn add(app: &AppState, session: &Session, items: Vec<Metadata>, policy: Option<&str>) -> Result<usize> {
    plan(app, session, items, policy, None, None)
}

fn plan(
    app: &AppState,
    session: &Session,
    items: Vec<Metadata>,
    policy: Option<&str>,
    version: Option<usize>,
    height: Option<u32>,
) -> Result<usize> {
    let scope = crate::prefs::Scope::of(session);
    let account = crate::offline::account(session);
    let added = update(|list| {
        let mut added = 0;
        for item in items.into_iter().filter(|m| m.is_playable() && !m.media.is_empty()) {
            let id = id_for(&session.server_id, &account, item.rating_key());
            if list.iter().any(|d| d.id == id) {
                continue;
            }
            let index = crate::prefs::media_index(Some(&scope), &item, version);
            let media = &item.media[index];
            let bundle = Bundle {
                version: media.id,
                key: media.parts.first().and_then(|p| p.key.clone()),
                parts: media.parts.len(),
                height,
                ..Default::default()
            };
            list.push(Download {
                id,
                server_id: session.server_id.clone(),
                server_name: session.server_name.clone(),
                size: bytes(media),
                item,
                file: None,
                poster: None,
                received: 0,
                state: State::Queued,
                error: None,
                added_at: crate::offline::now(),
                account: account.clone(),
                validator: None,
                source_key: None,
                bundle,
                policy: policy.map(str::to_string),
            });
            added += 1;
        }
        added
    })?;
    emit(app);
    resume(app);
    Ok(added)
}

/// Change which policy owns downloads: `(download id, policy id or none)`.
pub(crate) fn assign(changes: &[(String, Option<String>)]) -> Result<()> {
    update(|list| {
        for (id, policy) in changes {
            if let Some(d) = list.iter_mut().find(|d| &d.id == id) {
                d.policy = policy.clone();
            }
        }
    })
}

/// Remove several downloads with one manifest write.
pub fn remove_many(app: &AppState, ids: &[String]) -> usize {
    if ids.is_empty() {
        return 0;
    }
    let result = update(|list| {
        let mut gone = Vec::new();
        list.retain(|d| {
            let drop = ids.contains(&d.id);
            if drop {
                gone.push(d.clone());
            }
            !drop
        });
        gone
    });
    let removed = match result {
        Ok(gone) => {
            gone.iter().for_each(cleanup);
            gone.len()
        }
        Err(e) => {
            app.error(format!("Could not remove downloads: {e:#}"));
            0
        }
    };
    emit(app);
    removed
}

pub fn remove(app: &AppState, id: &str) {
    let result = update(|list| list.iter().position(|d| d.id == id).map(|i| list.remove(i)));
    match result {
        Ok(Some(d)) => cleanup(&d),
        Ok(None) => {}
        Err(e) => app.error(format!("Could not remove download: {e:#}")),
    }
    emit(app);
}
fn cleanup(d: &Download) {
    if let Some(path) = d.file.as_deref() {
        if d.bundle.height.is_some() {
            let _ = std::fs::remove_file(format!("{path}.conversion.mkv"));
        }
        for i in 0..d.bundle.parts {
            for sub in [false, true] {
                let p = sibling(Path::new(path), i, sub);
                let _ = std::fs::remove_file(&p);
                let _ = std::fs::remove_file(p.with_extension(format!("partial-{i}-{sub}")));
            }
        }
    }
    for f in [d.file.as_deref(), d.poster.as_deref()].into_iter().flatten() {
        let _ = std::fs::remove_file(f);
        let _ = std::fs::remove_file(format!("{f}.part"));
    }
}
pub fn pause(app: &AppState, id: &str) {
    change(app, |list| {
        if let Some(d) = list.iter_mut().find(|d| d.id == id && matches!(d.state, State::Queued | State::Downloading)) {
            d.state = State::Paused;
        }
    });
}
pub fn retry(app: &AppState, id: &str) {
    change(app, |list| {
        if let Some(d) = list.iter_mut().find(|d| d.id == id && matches!(d.state, State::Failed | State::Paused)) {
            d.state = State::Queued;
            d.error = None;
        }
    });
    resume(app);
}

/// Preserve server/account identity all the way into offline playback.
pub fn files(app: &AppState, ids: &[String]) -> Vec<Download> {
    let list = list(app);
    ids.iter()
        .filter_map(|id| list.iter().find(|d| &d.id == id && d.state == State::Done))
        .filter(|d| d.file.as_ref().is_some_and(|p| Path::new(p).exists()))
        .cloned()
        .collect()
}

pub fn resume(app: &AppState) {
    let Some(busy) = Busy::claim(&app.downloads.running) else { return };
    let app = app.clone();
    app.clone().spawn(async move {
        let _busy = busy;
        if let Err(e) = worker(&app).await {
            app.error(format!("Downloads: {e:#}"));
        }
    });
}

async fn worker(app: &AppState) -> Result<()> {
    // This lease is held across awaits; another GUI/TUI process cannot start a second writer.
    let Some(_lease) = storage::try_lock(&config::config_dir().join("download-worker"))? else { return Ok(()) };
    // With the lease held, any downloading entries were interrupted by a previous process.
    update(|list| {
        for d in list {
            if d.state == State::Downloading {
                d.state = State::Queued;
            }
        }
    })?;
    loop {
        let Some(session) = app.session() else { break };
        if !allowed(&app.settings().player).await {
            break;
        }
        let account = crate::offline::account(&session);
        let next = update(|list| {
            let d = list
                .iter_mut()
                .find(|d| d.state == State::Queued && d.server_id == session.server_id && (d.account.is_empty() || d.account == account))?;
            d.state = State::Downloading;
            d.error = None;
            Some(d.clone())
        })?;
        let Some(d) = next else { break };
        emit(app);
        let mut result = Ok(false);
        for attempt in 0..3 {
            result = fetch(app, &session.server, &d.id).await;
            set_progress(app, &d.id, None);
            if result.is_ok() || !is_active(app, &d.id) || !result.as_ref().err().is_some_and(retryable) {
                break;
            }
            if attempt < 2 {
                tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
            }
        }
        update(|list| {
            if let Some(current) = list.iter_mut().find(|x| x.id == d.id && x.state == State::Downloading) {
                match &result {
                    Ok(true) => {
                        current.state = State::Done;
                        current.error = None;
                    }
                    Ok(false) => current.state = State::Paused,
                    Err(e) => {
                        current.state = State::Failed;
                        current.error = Some(format!("{e:#}"));
                    }
                }
            }
        })?;
        if entry(app, &d.id).is_none() {
            cleanup(&d);
        }
        emit(app);
    }
    Ok(())
}
fn retryable(error: &anyhow::Error) -> bool {
    error.chain().any(|e| e.downcast_ref::<reqwest::Error>().is_some_and(|e| e.is_timeout() || e.is_connect() || e.is_body()))
        || error.chain().any(|e| {
            matches!(e.downcast_ref::<patina_plex::Error>(), Some(patina_plex::Error::Status { status: 429 | 500 | 502 | 503 | 504, .. }))
        })
}
fn is_active(app: &AppState, id: &str) -> bool {
    entry(app, id).is_some_and(|d| d.state == State::Downloading)
}

fn clean(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() { ' ' } else { c })
        .collect();
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let s = s.trim_matches('.').trim().to_string();
    if s.is_empty() {
        return "Untitled".into();
    }
    // Windows reserves these device names, with or without an extension, in any folder.
    let stem = s.split('.').next().unwrap_or("").trim().to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0');
    if reserved { format!("{s}_") } else { s }
}

fn target(dir: &Path, item: &Metadata, ext: &str) -> PathBuf {
    let (folder, name) = match item.kind() {
        "episode" => (
            dir.join(clean(item.grandparent_title.as_deref().unwrap_or("Shows")))
                .join(clean(item.parent_title.as_deref().unwrap_or("Season"))),
            format!("{} {}", item.episode_code(), item.title()),
        ),
        "track" => (
            dir.join(clean(item.grandparent_title.as_deref().unwrap_or("Music")))
                .join(clean(item.parent_title.as_deref().unwrap_or("Album"))),
            format!("{:02} {}", item.index.unwrap_or(0), item.title()),
        ),
        _ => (dir.to_path_buf(), item.full_title()),
    };
    folder.join(format!("{} [{}].{ext}", clean(&name), clean(item.rating_key())))
}

/// Validate a resumed response before appending even one byte.
fn response_offset(status: u16, range: Option<&str>, requested: u64) -> Result<(u64, Option<u64>)> {
    if status == 200 {
        return Ok((0, None));
    }
    ensure!(status == 206, "Unexpected download response: {status}");
    let range = range.and_then(|s| s.strip_prefix("bytes ")).ok_or_else(|| anyhow!("Missing Content-Range"))?;
    let (span, total) = range.split_once('/').ok_or_else(|| anyhow!("Invalid Content-Range"))?;
    let (start, end) = span.split_once('-').ok_or_else(|| anyhow!("Invalid byte range"))?;
    let (start, end, total) = (start.parse::<u64>()?, end.parse::<u64>()?, total.parse::<u64>()?);
    ensure!(start == requested && end >= start && end < total, "Server returned the wrong byte range");
    Ok((start, Some(total)))
}

/// Only a strong ETag or modification date can identify bytes in a saved partial file.
fn response_validator(resp: &reqwest::Response) -> Option<String> {
    resp.headers().get("ETag").and_then(|v| v.to_str().ok()).filter(|v| !v.starts_with("W/"))
        .or_else(|| resp.headers().get("Last-Modified").and_then(|v| v.to_str().ok()))
        .map(str::to_string)
}

async fn throttle(rate: u32, start: Instant, bytes: u64) {
    if rate > 0 {
        let due = Duration::from_secs_f64(bytes as f64 / (1024. * rate as f64));
        if let Some(delay) = due.checked_sub(start.elapsed()) {
            tokio::time::sleep(delay).await;
        }
    }
}

async fn fetch(app: &AppState, server: &PlexServer, id: &str) -> Result<bool> {
    let Some(d) = entry(app, id) else { return Ok(false) };
    let mut item = server
        .metadata(d.item.rating_key(), MetadataOptions::default())
        .await?
        .ok_or_else(|| anyhow!("The item no longer exists on the server."))?;
    let index = item
        .media
        .iter()
        .position(|m| {
            if let Some(v) = d.bundle.version {
                return m.id == Some(v);
            }
            d.bundle.key.as_ref().or(d.source_key.as_ref()).is_none_or(|key| m.parts.first().and_then(|p| p.key.as_ref()) == Some(key))
        })
        .context("Selected version no longer exists. Remove and queue the download again.")?;
    item.media = vec![item.media.remove(index)];
    let rules = crate::prefs::for_item(app, &item);
    for p in &mut item.media[0].parts {
        let choice = crate::prefs::choose_streams(&rules, p);
        crate::prefs::apply_choice(p, &choice);
    }
    let media = &item.media[0];
    ensure!(!crate::platform::embedded() || media.parts.len() == 1, "Split downloads require desktop mpv");
    ensure!(d.bundle.height.is_none() || media.parts.len() == 1, "Offline conversion requires a single file");
    let part = media.parts.first().context("No file to download.")?;
    let key = part.key.as_deref().ok_or_else(|| anyhow!("No file to download."))?;
    let ext = part.container.as_deref().filter(|ext| ext.len() <= 12 && ext.chars().all(|c| c.is_ascii_alphanumeric())).unwrap_or("mkv");
    // Account/server ids separate files with identical titles and versions.
    let scope = crate::offline::digest(&format!("{}:{}", d.server_id, d.account));
    let dir = app.settings().player.downloads_dir().join(format!("{} - {}", clean(&d.server_name), &scope[..8]));
    let ext = if d.bundle.height.is_some() { "mkv" } else { ext };
    ensure!(server.url(key)?.origin() == server.base_url().origin(), "Unexpected download host");
    let path = d.file.as_ref().map(PathBuf::from).unwrap_or_else(|| target(&dir, &item, ext));
    let parent = path.parent().ok_or_else(|| anyhow!("No download directory"))?;
    tokio::fs::create_dir_all(parent).await?;
    let partial = PathBuf::from(format!("{}.part", path.display()));
    let existing = tokio::fs::metadata(&partial).await.map(|m| m.len()).unwrap_or(0);
    // Without a validator a partial file cannot safely be matched to a changed source.
    let mut requested = if d.source_key.as_deref() == Some(key) && d.validator.is_some() { existing } else { 0 };
    let mut resp = match server.download_range(key, requested, d.validator.as_deref()).await {
        Err(patina_plex::Error::Status { status: 416, .. }) => {
            requested = 0;
            server.download_range(key, 0, None).await?
        }
        other => other?,
    };
    // A correctly aligned range alone cannot prove that the source is unchanged.
    if requested > 0 && resp.status().as_u16() == 206 && response_validator(&resp) != d.validator {
        drop(resp);
        requested = 0;
        resp = server.download_range(key, 0, None).await?;
    }
    let (offset, range_total) =
        response_offset(resp.status().as_u16(), resp.headers().get("Content-Range").and_then(|v| v.to_str().ok()), requested)?;
    let total = range_total.or_else(|| resp.content_length().map(|n| offset + n)).or(part.size.and_then(|n| u64::try_from(n).ok()));
    let validator = response_validator(&resp);
    let estimate = media.parts.iter().skip(1).try_fold(total.unwrap_or(0), |n, p| n.checked_add(u64::try_from(p.size?).ok()?)).unwrap_or(0);
    let available = if d.policy.is_some() {
        crate::smart::overview(app).budget.map(|limit| {
            let others: u64 = list(app).iter().filter(|other| other.id != id).map(|other| other.size.max(0) as u64).sum();
            limit.saturating_sub(others)
        })
    } else {
        None
    };
    if let Some(limit) = available {
        ensure!(total.is_some() && estimate > 0 && estimate <= limit, "Smart download exceeds the budget or its size is unknown");
    }
    if let Some(total) = total {
        ensure!(
            fs2::available_space(parent)? >= estimate.max(total).saturating_sub(offset),
            "Not enough free disk space for this download."
        );
    }
    let thumb = item.thumb.as_ref().or(item.parent_thumb.as_ref()).or(item.grandparent_thumb.as_ref());
    let mut poster = d.poster.clone();
    if poster.is_none()
        && let Some(thumb) = thumb
        && let Some(cached) = crate::images::cached_file(app, thumb, 480, 720).await
    {
        let art = artwork_dir();
        tokio::fs::create_dir_all(&art).await?;
        let dest = art.join(format!("{}.img", crate::offline::digest(id)));
        if tokio::fs::copy(cached, &dest).await.is_ok() {
            poster = Some(dest.display().to_string());
        }
    }
    update(|list| {
        if let Some(d) = list.iter_mut().find(|d| d.id == id) {
            d.item = item.clone();
            d.file = Some(path.display().to_string());
            d.poster = poster;
            d.size = estimate as i64;
            d.bundle.parts = media.parts.len();
            d.bundle.current_part = 1;
            d.received = offset as i64;
            d.validator = validator;
            d.source_key = Some(key.to_string());
        }
    })?;
    if !is_active(app, id) {
        return Ok(false);
    }
    let mut file = tokio::fs::OpenOptions::new().create(true).write(true).truncate(offset == 0).append(offset > 0).open(&partial).await?;
    let mut stream = resp.bytes_stream();
    let mut received = offset;
    let rate = app.settings().player.download_kib_s;
    let started = Instant::now();
    let mut last = Instant::now();
    let mut last_saved = Instant::now();
    let mut last_chunk = Instant::now();
    let mut last_control = Instant::now() - Duration::from_secs(1);
    loop {
        ensure!(last_chunk.elapsed() < Duration::from_secs(60), "The download stalled. Resume to try again.");
        // Pause and remove can come from another process, so the manifest is the signal.
        let check_control = last_control.elapsed() >= Duration::from_secs(1);
        if check_control {
            last_control = Instant::now();
            if !allowed(&app.settings().player).await {
                file.flush().await?;
                update(|list| {
                    if let Some(d) = list.iter_mut().find(|d| d.id == id && d.state == State::Downloading) {
                        d.state = State::Queued;
                    }
                })?;
                return Ok(false);
            }
        }
        if check_control && !is_active(app, id) {
            file.flush().await?;
            drop(file);
            if entry(app, id).is_none() {
                let _ = tokio::fs::remove_file(&partial).await;
                let _ = tokio::fs::remove_file(&path).await;
            }
            return Ok(false);
        }
        let chunk = tokio::select! {
            chunk = stream.next() => chunk,
            _ = tokio::time::sleep(Duration::from_millis(250)) => continue,
        };
        let Some(chunk) = chunk else { break };
        let chunk = chunk.context("downloading")?;
        if let Some(limit) = available {
            ensure!(received + chunk.len() as u64 <= limit, "Storage budget reached");
        }
        throttle(rate, started, received - offset + chunk.len() as u64).await;
        last_chunk = Instant::now();
        file.write_all(&chunk).await.context("writing the file")?;
        received += chunk.len() as u64;
        if last.elapsed() >= Duration::from_millis(500) {
            last = Instant::now();
            set_progress(app, id, Some(received as i64));
            if last_saved.elapsed() >= SAVE_PROGRESS_EVERY {
                last_saved = Instant::now();
                update(|list| {
                    if let Some(d) = list.iter_mut().find(|d| d.id == id) {
                        d.received = received as i64;
                    }
                })?;
            }
            emit(app);
        }
    }
    ensure!(total.is_none_or(|n| n == received), "Download ended before the complete file arrived.");
    file.flush().await?;
    file.sync_all().await?;
    drop(file);
    let mut subtitles = Vec::new();
    let mut last_check = Instant::now() - Duration::from_secs(2);
    for (i, segment) in media.parts.iter().enumerate() {
        let mut sources = Vec::new();
        if i > 0 {
            update(|list| {
                if let Some(d) = list.iter_mut().find(|d| d.id == id) {
                    d.bundle.current_part = i + 1;
                    d.received = received as i64;
                }
            })?;
            emit(app);
            sources.push((false, segment.key.as_deref().context("Missing segment")?));
        }
        if let Some(key) = segment.subtitle_streams().find(|s| s.selected && s.is_external()).and_then(|s| s.key.as_deref()) {
            sources.push((true, key));
        }
        for (sub, source) in sources {
            ensure!(server.url(source)?.origin() == server.base_url().origin(), "Unexpected download host");
            let target = sibling(&path, i, sub);
            let tmp = target.with_extension(format!("partial-{i}-{sub}"));
            let response = server.download_range(source, 0, None).await?;
            let size = response.content_length();
            let mut stream = response.bytes_stream();
            let mut extra = tokio::fs::File::create(&tmp).await?;
            let before = received;
            let start = Instant::now();
            let mut last_chunk = start;
            loop {
                ensure!(last_chunk.elapsed() < Duration::from_secs(60), "The download stalled. Resume to try again.");
                if last_check.elapsed() >= Duration::from_secs(1) {
                    last_check = Instant::now();
                    if !is_active(app, id) {
                        return Ok(false);
                    }
                    if !allowed(&app.settings().player).await {
                        update(|list| {
                            if let Some(d) = list.iter_mut().find(|d| d.id == id && d.state == State::Downloading) {
                                d.state = State::Queued;
                            }
                        })?;
                        return Ok(false);
                    }
                }
                let chunk = tokio::select! {
                    chunk = stream.next() => chunk,
                    _ = tokio::time::sleep(Duration::from_millis(250)) => continue,
                };
                let Some(chunk) = chunk else { break };
                let chunk = chunk?;
                received += chunk.len() as u64;
                ensure!(available.is_none_or(|limit| received <= limit), "Storage budget reached");
                throttle(rate, start, received - before).await;
                extra.write_all(&chunk).await?;
                last_chunk = Instant::now();
                if last.elapsed() >= Duration::from_millis(500) {
                    last = Instant::now();
                    set_progress(app, id, Some(received as i64));
                    emit(app);
                }
            }
            ensure!(size.is_none_or(|n| received - before == n), "Incomplete segment");
            extra.sync_all().await?;
            drop(extra);
            tokio::fs::rename(tmp, target).await?;
            if sub {
                subtitles.push(i);
            }
        }
    }
    let converted = partial.with_extension("conversion.mkv");
    let output = if let Some(height) = d.bundle.height {
        let status = tokio::process::Command::new("ffmpeg")
            .args(["-nostdin", "-loglevel", "error", "-y", "-protocol_whitelist", "file", "-i"])
            .arg(&partial)
            .args([
                "-map",
                "0:v:0",
                "-map",
                "0:a?",
                "-map",
                "0:s?",
                "-vf",
                &format!("scale=-2:min(ih\\,{height})"),
                "-c:v",
                "libx264",
                "-crf",
                "23",
                "-c:a",
                "aac",
                "-c:s",
                "copy",
            ])
            .arg(&converted)
            .kill_on_drop(true)
            .status()
            .await
            .context("Install ffmpeg for offline conversion")?;
        ensure!(status.success(), "Offline conversion failed");
        received = received - total.unwrap_or(tokio::fs::metadata(&partial).await?.len()) + tokio::fs::metadata(&converted).await?.len();
        &converted
    } else {
        &partial
    };
    let _lock = storage::lock(&manifest())?;
    if !is_active(app, id) {
        return Ok(false);
    }
    // A plain rename while the manifest lock is held: no await with the lock taken.
    std::fs::rename(output, &path)?;
    if d.bundle.height.is_some() {
        let _ = std::fs::remove_file(&partial);
    }
    let mut list: Vec<Download> = storage::read_json(&manifest())?;
    if let Some(d) = list.iter_mut().find(|d| d.id == id) {
        d.received = received as i64;
        d.size = received as i64;
        d.bundle.subtitles = subtitles;
        d.state = State::Done;
    }
    storage::write(&manifest(), &serde_json::to_vec_pretty(&list)?)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_names_avoid_windows_device_names() {
        assert_eq!(clean("CON"), "CON_");
        assert_eq!(clean("nul.txt"), "nul.txt_");
        assert_eq!(clean("COM1"), "COM1_");
        assert_eq!(clean("COM0"), "COM0");
        assert_eq!(clean("Console"), "Console");
        assert_eq!(clean("a/b: c?"), "a b c");
        assert_eq!(clean(" ... "), "Untitled");
    }

    #[test]
    fn busy_flag_is_released_on_drop_and_on_panic() {
        let flag = Arc::new(AtomicBool::new(false));
        let busy = Busy::claim(&flag).unwrap();
        assert!(Busy::claim(&flag).is_none());
        drop(busy);
        let caught = std::panic::catch_unwind(|| {
            let _busy = Busy::claim(&flag).unwrap();
            panic!("worker failed");
        });
        assert!(caught.is_err());
        assert!(Busy::claim(&flag).is_some());
    }

    #[test]
    fn ranges_never_append_a_full_or_misaligned_response() {
        assert_eq!(response_offset(200, None, 500).unwrap(), (0, None));
        assert_eq!(response_offset(206, Some("bytes 500-999/1000"), 500).unwrap(), (500, Some(1000)));
        assert!(response_offset(206, Some("bytes 0-499/1000"), 500).is_err());
        assert!(response_offset(206, None, 500).is_err());
        assert!(response_offset(206, Some("bytes 500-1000/1000"), 500).is_err());
    }
}

#[cfg(test)]
mod relocate_tests {
    use super::relocate;
    use std::path::Path;

    #[test]
    fn moves_paths_from_an_older_container() {
        let dir = Path::new("/var/mobile/Containers/Data/Application/NEW/Documents/Downloads");
        let old = "/var/mobile/Containers/Data/Application/OLD/Documents/Downloads/Server - abc/Film.mkv";
        assert_eq!(
            relocate(old, dir).as_deref(),
            Some("/var/mobile/Containers/Data/Application/NEW/Documents/Downloads/Server - abc/Film.mkv")
        );
        assert_eq!(relocate("/var/mobile/Containers/Data/Application/NEW/Documents/Downloads/x.mkv", dir), None);
        assert_eq!(relocate("/elsewhere/x.mkv", dir), None);
    }
}

fn in_window(hour: u8, [start, end]: [u8; 2]) -> bool {
    if start > end { hour >= start || hour < end } else { (start..end).contains(&hour) }
}

async fn wifi() -> bool {
    #[cfg(target_os = "linux")]
    {
        let routes = tokio::fs::read_to_string("/proc/net/route").await.unwrap_or_default();
        routes
            .lines()
            .filter_map(|line| {
                let mut fields = line.split_whitespace();
                let dev = fields.next()?;
                (fields.next()? == "00000000").then_some((fields.nth(4)?.parse::<u32>().ok()?, dev))
            })
            .min()
            .is_some_and(|(_, dev)| Path::new("/sys/class/net").join(dev).join("wireless").exists())
    }
    #[cfg(target_os = "macos")]
    {
        let Ok(route) = tokio::process::Command::new("/sbin/route").args(["get", "default"]).output().await else { return false };
        let Ok(ports) = tokio::process::Command::new("/usr/sbin/networksetup").arg("-listallhardwareports").output().await else {
            return false;
        };
        String::from_utf8_lossy(&ports.stdout)
            .split("\n\n")
            .filter(|port| port.contains("Wi-Fi"))
            .filter_map(|port| port.lines().find_map(|line| line.strip_prefix("Device: ")))
            .any(|dev| String::from_utf8_lossy(&route.stdout).lines().any(|line| line.trim() == format!("interface: {dev}")))
    }
    #[cfg(windows)]
    {
        tokio::process::Command::new("powershell.exe").args(["-NoProfile","-Command",
            "(Get-NetAdapter -InterfaceIndex (Get-NetRoute -DestinationPrefix 0.0.0.0/0 | Sort-Object RouteMetric | Select-Object -First 1).InterfaceIndex).NdisPhysicalMedium -eq 9"])
            .output().await.is_ok_and(|o|String::from_utf8_lossy(&o.stdout).trim()=="True")
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    false
}

pub async fn allowed(settings: &config::PlayerSettings) -> bool {
    let hour = ((crate::offline::now() / 3600) % 24) as u8;
    settings.download_hours_utc.is_none_or(|window| in_window(hour, window)) && (!settings.wifi_only || wifi().await)
}

#[test]
fn midnight_schedule_and_legacy_manifests() {
    assert!(in_window(0, [22, 6]) && !in_window(6, [22, 6]) && in_window(22, [22, 6]));
    let d: Download = serde_json::from_value(serde_json::json!({"id":"old","serverId":"s","serverName":"S",
        "item":{},"file":"one.mkv","size":10,"received":10,"state":"done","addedAt":1}))
    .unwrap();
    assert_eq!(d.playback_path().unwrap(), "one.mkv");
    assert!(d.account.is_empty());
}
