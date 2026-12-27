//! Durable downloads shared by both front ends. A process lease owns the worker;
//! manifest transactions coordinate pause, remove and progress across processes.
//!
//! A download is one version of an item: every file of it (a film split over two files has two
//! [`Part`]s), or one file the server converted to a smaller size first ([`Download::quality`]),
//! with the subtitle files that go along.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, ensure};
use futures::StreamExt;
use patina_plex::{Media, Metadata, MetadataOptions, PlexServer};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

use crate::state::{AppState, CoreEvent, Session};
use crate::{config, storage};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    #[default]
    Queued,
    Downloading,
    Paused,
    Done,
    Failed,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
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
    /// Smart-download policy that fetched this file and may remove it again
    /// (see [`crate::smart`]); `None` for downloads someone asked for by hand.
    #[serde(default)]
    pub policy: Option<String>,
    /// Plex id of the version (media) this is, so a resumed transfer never mixes versions.
    #[serde(default)]
    pub media_id: Option<i64>,
    /// Its place among the item's versions, asked for by hand or chosen by the playback
    /// preferences. `None` in downloads from before 0.4, which are the first version.
    #[serde(default)]
    pub media_index: Option<usize>,
    /// Quality preset the server converts to; `None` is the original file.
    #[serde(default)]
    pub quality: Option<String>,
    /// The files of the version in playing order; filled in when the transfer starts. Empty in
    /// downloads from before 0.4, whose only file is `file`.
    #[serde(default)]
    pub parts: Vec<Part>,
    /// Subtitle files bundled with it.
    #[serde(default)]
    pub subtitles: Vec<Sidecar>,
    /// Which subtitle files to bundle; the settings' choice when unset.
    #[serde(default)]
    pub bundle: Option<String>,
    /// Transfer now, whatever the schedule and "Wi-Fi only" say.
    #[serde(default)]
    pub force: bool,
}

/// One file of a downloaded version.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Part {
    pub file: String,
    /// Plex key it came from, and what identifies its bytes for resuming.
    pub key: Option<String>,
    pub validator: Option<String>,
    pub size: i64,
    pub received: i64,
    pub duration_ms: i64,
    pub done: bool,
}

/// A subtitle file next to the media.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Sidecar {
    pub file: String,
    pub label: String,
    pub language: String,
    /// The one playback starts with.
    pub selected: bool,
    /// Index of the part it belongs to.
    pub part: usize,
    /// Plex stream id, to tell the same track of several parts apart from others.
    pub stream: Option<i64>,
}

impl Download {
    /// The media files in playing order with their length in ms (0 when not known).
    pub fn files(&self) -> Vec<(&str, i64)> {
        if self.parts.is_empty() {
            return self.file.as_deref().map(|f| (f, 0)).into_iter().collect();
        }
        self.parts.iter().map(|p| (p.file.as_str(), p.duration_ms)).collect()
    }

    /// Whether every file is still there.
    pub fn on_disk(&self) -> bool {
        let files = self.files();
        !files.is_empty() && files.iter().all(|(f, _)| Path::new(f).exists())
    }
}

/// What to download, when not simply what the settings and preferences say.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Options {
    /// Version (media) to download. `None` lets the playback preferences pick.
    pub media_index: Option<usize>,
    /// Quality preset id or label; the download settings' when unset.
    pub quality: Option<String>,
    /// `preferred`, `all` or `none`; the download settings' when unset.
    pub subtitles: Option<String>,
    /// Start now, whatever the schedule and "Wi-Fi only" say.
    pub now: bool,
}

impl Options {
    /// Whether a particular file was asked for, which replaces a different one already there.
    fn is_explicit(&self) -> bool {
        self.media_index.is_some() || self.quality.is_some()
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
        for file in d.parts.iter_mut().map(|f| &mut f.file).chain(d.subtitles.iter_mut().map(|s| &mut s.file)) {
            if let Some(moved) = relocate(file, &p.downloads_dir) {
                *file = moved;
            }
        }
    }
}

/// Whether `id` is a finished download.
pub(crate) fn is_downloaded(id: &str) -> bool {
    storage::read_json::<Vec<Download>>(&manifest()).is_ok_and(|list| list.iter().any(|d| d.id == id && d.state == State::Done))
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
    enqueue_with(app, None, rating_key, Options::default()).await
}

/// Queue an item (every playable item of a container) from `server` (`None` is the connected
/// one). Asking for a version or quality replaces a download of another one.
pub async fn enqueue_with(app: &AppState, server: Option<&str>, rating_key: &str, options: Options) -> Result<usize> {
    Ok(enqueue_ids(app, server, rating_key, options).await?.len())
}

/// `enqueue_with`, returning the ids of the downloads it queued.
pub async fn enqueue_ids(app: &AppState, server: Option<&str>, rating_key: &str, options: Options) -> Result<Vec<String>> {
    let session = app.session().ok_or_else(|| anyhow!("Not connected."))?;
    let source = Source::of(app, &session, server).await?;
    let item = source.server.metadata(rating_key, MetadataOptions::default()).await?.ok_or_else(|| anyhow!("Item not found."))?;
    let mut items = if item.is_playable() { vec![item] } else { source.server.all_leaves(rating_key).await?.metadata };
    // What can't be downloaded now must not cost the copy already here.
    items.retain(|m| m.is_playable() && !m.media.is_empty());
    if let Some(q) = &options.quality {
        ensure!(config::quality(q).is_some(), "Unknown quality: {q}");
    }
    if let Some(i) = options.media_index {
        ensure!(items.iter().all(|m| i < m.media.len()), "There is no version {i} to download.");
    }
    if options.is_explicit() {
        replace_others(app, &source, &items, &options)?;
    }
    add_from(app, &source, items, None, &options)
}

/// A server files come from, and the account that downloads them.
pub(crate) struct Source {
    server: PlexServer,
    id: String,
    name: String,
    account: String,
}

impl Source {
    async fn of(app: &AppState, session: &Session, server: Option<&str>) -> Result<Self> {
        let account = crate::offline::account(session);
        if crate::servers::is_current(app, server) {
            return Ok(Self::current(session));
        }
        Ok(Self {
            server: crate::servers::server_for(app, server).await?,
            id: server.unwrap_or_default().to_string(),
            name: crate::servers::name_of(app, server),
            account,
        })
    }

    fn current(session: &Session) -> Self {
        Self {
            server: session.server.clone(),
            id: session.server_id.clone(),
            name: session.server_name.clone(),
            account: crate::offline::account(session),
        }
    }

    fn scope(&self) -> crate::recovery::Scope {
        crate::recovery::Scope { account: self.account.clone(), server: self.id.clone() }
    }
}

/// The preset to convert to, or `None` for the original file.
fn converted(item: &Metadata, options: &Options, settings: &config::DownloadSettings) -> Option<String> {
    let quality = options.quality.as_deref().and_then(config::quality).unwrap_or_else(|| settings.quality());
    let video = matches!(item.kind(), "movie" | "episode" | "clip" | "trailer");
    (video && quality.kbps.is_some()).then(|| quality.id.to_string())
}

/// Drop downloads of these items that are another version or quality than what is asked for.
fn replace_others(app: &AppState, source: &Source, items: &[Metadata], options: &Options) -> Result<()> {
    let settings = app.settings().downloads;
    let list = list(app);
    let other: Vec<String> = items
        .iter()
        .filter_map(|item| {
            let id = id_for(&source.id, &source.account, item.rating_key());
            let d = list.iter().find(|d| d.id == id)?;
            let index = crate::prefs::media_index(Some(&source.scope()), item, options.media_index);
            let same_version = match (d.media_id, item.media.get(index).and_then(|m| m.id)) {
                (Some(have), Some(want)) => have == want,
                _ => d.media_index.unwrap_or(0) == index,
            };
            (!same_version || d.quality != converted(item, options, &settings)).then_some(id)
        })
        .collect();
    remove_many(app, &other);
    Ok(())
}

/// Bytes a version takes: all its files, or what converting it comes to. 0 when unknown.
pub(crate) fn expected_size(item: &Metadata, media_index: usize, quality: Option<&str>) -> i64 {
    let Some(media) = item.media.get(media_index).or(item.media.first()) else { return 0 };
    let duration = media.duration.or(item.duration).unwrap_or(0);
    if let Some(kbps) = quality.and_then(config::quality).and_then(|q| q.kbps) {
        // The server never converts a file to more than it has.
        let kbps = media.bitrate.filter(|b| *b > 0).map_or(i64::from(kbps), |b| b.min(i64::from(kbps)));
        return kbps * duration / 8;
    }
    let sizes: Option<i64> = media.parts.iter().map(|p| p.size.filter(|s| *s > 0)).sum();
    // Some servers leave the size out; the bitrate says roughly how big it is.
    sizes.filter(|s| *s > 0).unwrap_or(media.bitrate.unwrap_or(0) * duration / 8)
}

/// Queue the playable items for the session's server and account; those
/// already downloaded are skipped. `policy` marks them as managed by a smart
/// download policy.
pub(crate) fn add(app: &AppState, session: &Session, items: Vec<Metadata>, policy: Option<&str>) -> Result<usize> {
    Ok(add_from(app, &Source::current(session), items, policy, &Options::default())?.len())
}

fn add_from(app: &AppState, source: &Source, items: Vec<Metadata>, policy: Option<&str>, options: &Options) -> Result<Vec<String>> {
    let settings = app.settings().downloads;
    let scope = source.scope();
    let added = update(|list| {
        let mut added = Vec::new();
        for item in items.into_iter().filter(|m| m.is_playable() && !m.media.is_empty()) {
            let id = id_for(&source.id, &source.account, item.rating_key());
            if list.iter().any(|d| d.id == id) {
                continue;
            }
            let media_index = crate::prefs::media_index(Some(&scope), &item, options.media_index);
            let quality = converted(&item, options, &settings);
            added.push(id.clone());
            list.push(Download {
                id,
                server_id: source.id.clone(),
                server_name: source.name.clone(),
                size: expected_size(&item, media_index, quality.as_deref()),
                media_id: item.media.get(media_index).and_then(|m| m.id),
                media_index: Some(media_index),
                item,
                file: None,
                poster: None,
                received: 0,
                state: State::Queued,
                error: None,
                added_at: crate::offline::now(),
                account: source.account.clone(),
                validator: None,
                source_key: None,
                policy: policy.map(str::to_string),
                quality,
                parts: Vec::new(),
                subtitles: Vec::new(),
                bundle: options.subtitles.clone(),
                force: options.now,
            });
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
    let files = d.parts.iter().map(|p| p.file.as_str()).chain(d.subtitles.iter().map(|s| s.file.as_str()));
    for f in files.chain([d.file.as_deref(), d.poster.as_deref()].into_iter().flatten()) {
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

/// Transfer a queued download now, whatever the schedule and "Wi-Fi only" say.
pub fn start_now(app: &AppState, id: &str) {
    change(app, |list| {
        if let Some(d) = list.iter_mut().find(|d| d.id == id && d.state != State::Done) {
            d.force = true;
            if matches!(d.state, State::Failed | State::Paused) {
                d.state = State::Queued;
                d.error = None;
            }
        }
    });
    resume(app);
}

/// Preserve server/account identity all the way into offline playback.
pub fn files(app: &AppState, ids: &[String]) -> Vec<Download> {
    let list = list(app);
    ids.iter()
        .filter_map(|id| list.iter().find(|d| &d.id == id && d.state == State::Done))
        .filter(|d| d.on_disk())
        .cloned()
        .collect()
}

// When transfers may run -------------------------------------------------------------

/// Whether hour `now` is between `from` and `to`, which may cross midnight. Equal hours mean all day.
fn within(from: u32, to: u32, now: u32) -> bool {
    if from == to {
        true
    } else if from < to {
        (from..to).contains(&now)
    } else {
        now >= from || now < to
    }
}

/// Why queued downloads wait, if the schedule or the network holds them back.
pub fn waiting_for(app: &AppState) -> Option<String> {
    let s = app.settings().downloads;
    if s.scheduled {
        use chrono::Timelike;
        if !within(s.from_hour, s.to_hour, chrono::Local::now().hour()) {
            return Some(format!("Waiting until {:02}:00, when downloads are scheduled", s.from_hour));
        }
    }
    if s.wifi_only {
        let link = crate::network::link(app);
        if !link.unmetered() {
            return Some("Waiting for Wi-Fi".into());
        }
    }
    None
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

/// [`waiting_for`], which may ask the system about the network, off the async threads.
async fn held_back(app: &AppState) -> bool {
    let app = app.clone();
    tokio::task::spawn_blocking(move || waiting_for(&app).is_some()).await.unwrap_or(false)
}

/// How a transfer ended, when it did not fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Done,
    /// Paused or removed.
    Stopped,
    /// The schedule ended or Wi-Fi went away: it goes back into the queue.
    Held,
    /// Its real size doesn't fit the storage budget of smart downloads.
    OverBudget(u64),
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
    // Servers that can't be reached now; their downloads wait for the next round.
    let mut unreachable: Vec<String> = Vec::new();
    loop {
        // Browsing from the cache has a session but no server: everything stays queued.
        if crate::cache::browsing_offline(app) {
            break;
        }
        let Some(session) = app.session() else { break };
        let account = crate::offline::account(&session);
        let reachable = |id: &str| id == session.server_id || session.servers.iter().any(|r| r.id() == id);
        let held = held_back(app).await;
        let next = update(|list| {
            let d = list.iter_mut().find(|d| {
                d.state == State::Queued
                    && (d.force || !held)
                    && reachable(&d.server_id)
                    && !unreachable.contains(&d.server_id)
                    && (d.account.is_empty() || d.account == account)
            })?;
            d.state = State::Downloading;
            d.error = None;
            Some(d.clone())
        })?;
        let Some(d) = next else { break };
        emit(app);
        let server = match crate::servers::server_for(app, Some(&d.server_id)).await {
            Ok(server) => server,
            Err(e) => {
                tracing::debug!("downloads from {} wait: {e:#}", d.server_name);
                unreachable.push(d.server_id.clone());
                requeue(&d.id)?;
                emit(app);
                continue;
            }
        };
        let mut result = Ok(Outcome::Stopped);
        for attempt in 0..3 {
            result = fetch(app, &server, &d.id).await;
            set_progress(app, &d.id, None);
            if result.is_ok() || !is_active(app, &d.id) || !result.as_ref().err().is_some_and(retryable) {
                break;
            }
            if attempt < 2 {
                tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
            }
        }
        if let Ok(Outcome::OverBudget(size)) = result {
            // Smart downloads take it up again when there is room for its real size.
            crate::smart::over_budget(&d, size);
            remove(app, &d.id);
            continue;
        }
        update(|list| {
            if let Some(current) = list.iter_mut().find(|x| x.id == d.id && x.state == State::Downloading) {
                match &result {
                    Ok(Outcome::Done) => {
                        current.state = State::Done;
                        current.error = None;
                    }
                    Ok(Outcome::Held) => current.state = State::Queued,
                    Ok(_) => current.state = State::Paused,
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

fn requeue(id: &str) -> Result<()> {
    update(|list| {
        if let Some(d) = list.iter_mut().find(|d| d.id == id && d.state == State::Downloading) {
            d.state = State::Queued;
        }
    })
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

/// Where a file of a download goes. `part` is `(number, of)` for a version in several files.
fn target(dir: &Path, item: &Metadata, part: Option<(usize, usize)>, ext: &str) -> PathBuf {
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
    let part = part.filter(|(_, of)| *of > 1).map(|(n, _)| format!(" - part{n}")).unwrap_or_default();
    folder.join(format!("{} [{}]{part}.{ext}", clean(&name), clean(item.rating_key())))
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

/// The version of `item` a download is: by id, since versions can be added or reordered.
fn version_of<'a>(d: &Download, item: &'a Metadata) -> Option<(usize, &'a Media)> {
    let by_id = d.media_id.and_then(|id| item.media.iter().position(|m| m.id == Some(id)));
    let index = by_id.or(d.media_index).unwrap_or(0);
    let index = if index < item.media.len() { index } else { 0 };
    item.media.get(index).map(|m| (index, m))
}

fn extension(container: Option<&str>, fallback: &str) -> String {
    container.filter(|ext| ext.len() <= 12 && ext.chars().all(|c| c.is_ascii_alphanumeric())).unwrap_or(fallback).to_string()
}

async fn fetch(app: &AppState, server: &PlexServer, id: &str) -> Result<Outcome> {
    let Some(mut d) = entry(app, id) else { return Ok(Outcome::Stopped) };
    let item = server
        .metadata(d.item.rating_key(), MetadataOptions::default())
        .await?
        .ok_or_else(|| anyhow!("The item no longer exists on the server."))?;
    let (media_index, media) = version_of(&d, &item).ok_or_else(|| anyhow!("No file to download."))?;
    // Account/server ids separate files with identical titles and versions.
    let scope = crate::offline::digest(&format!("{}:{}", d.server_id, d.account));
    let dir = app.settings().player.downloads_dir().join(format!("{} - {}", clean(&d.server_name), &scope[..8]));

    let source: Vec<Part> = match d.quality {
        // The server joins the files of a version it converts into one.
        Some(_) => vec![Part {
            file: target(&dir, &item, None, "ts").display().to_string(),
            size: expected_size(&item, media_index, d.quality.as_deref()),
            duration_ms: media.duration.or(item.duration).unwrap_or(0),
            ..Default::default()
        }],
        None => media
            .parts
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                let ext = extension(p.container.as_deref(), "mkv");
                Some(Part {
                    key: Some(p.key.clone()?),
                    file: target(&dir, &item, Some((i + 1, media.parts.len())), &ext).display().to_string(),
                    size: p.size.unwrap_or(0),
                    duration_ms: p.duration.unwrap_or(0),
                    ..Default::default()
                })
            })
            .collect(),
    };
    ensure!(!source.is_empty(), "No file to download.");
    d.parts = merge_parts(&d, source);
    let parent = Path::new(&d.parts[0].file).parent().ok_or_else(|| anyhow!("No download directory"))?.to_path_buf();
    tokio::fs::create_dir_all(&parent).await?;
    let poster = match d.poster.clone() {
        Some(p) => Some(p),
        None => save_poster(app, &d, &item).await,
    };
    let (media_id, parts) = (media.id, d.parts.clone());
    let size = parts.iter().map(|p| p.size).sum::<i64>();
    update(|list| {
        // Queued again means it was replaced by another version meanwhile.
        if let Some(d) = list.iter_mut().find(|d| d.id == id && d.state == State::Downloading) {
            d.item = item.clone();
            d.file = parts.first().map(|p| p.file.clone());
            d.poster = poster;
            d.size = size.max(d.received);
            d.media_id = media_id;
            d.media_index = Some(media_index);
            d.received = parts.iter().map(|p| p.received).sum();
            d.parts = parts;
        }
    })?;
    if !is_active(app, id) {
        return Ok(Outcome::Stopped);
    }
    let connection = connection_of(app, server, &d.server_id);
    for index in 0..d.parts.len() {
        if d.parts[index].done && Path::new(&d.parts[index].file).exists() {
            continue;
        }
        let mut transfer = Transfer::new(app, &d, index);
        let outcome = match d.quality.as_deref().and_then(config::quality) {
            Some(quality) => transfer.convert(server, &item, media_index, quality).await?,
            None => transfer.file(server, &connection).await?,
        };
        d.parts[index] = transfer.part;
        if outcome != Outcome::Done {
            return Ok(outcome);
        }
    }
    // Bundled subtitles are a bonus: a failure here never fails the film.
    let subtitles = save_subtitles(app, server, &d, &item, media_index).await;
    let _lock = storage::lock(&manifest())?;
    let mut list: Vec<Download> = storage::read_json(&manifest())?;
    let Some(saved) = list.iter_mut().find(|x| x.id == id && x.state == State::Downloading) else { return Ok(Outcome::Stopped) };
    saved.received = d.parts.iter().map(|p| p.received).sum();
    saved.size = saved.received;
    saved.state = State::Done;
    saved.force = false;
    saved.parts = d.parts;
    saved.subtitles = subtitles;
    storage::write(&manifest(), &serde_json::to_vec_pretty(&list)?)?;
    Ok(Outcome::Done)
}

/// What the server lists now, with the progress already made on the same files.
fn merge_parts(d: &Download, source: Vec<Part>) -> Vec<Part> {
    let mut old = d.parts.clone();
    if old.is_empty()
        && let Some(file) = d.file.clone()
    {
        // Started before 0.4: its one file carries on under the name it has.
        old.push(Part { file, key: d.source_key.clone(), validator: d.validator.clone(), size: d.size, received: d.received, ..Default::default() });
    }
    source
        .into_iter()
        .map(|new| match old.iter().find(|o| o.key == new.key && (o.key.is_some() || o.done)) {
            Some(o) => Part { size: if new.size > 0 { new.size } else { o.size }, duration_ms: new.duration_ms, ..o.clone() },
            None => new,
        })
        .collect()
}

async fn save_poster(app: &AppState, d: &Download, item: &Metadata) -> Option<String> {
    let thumb = item.thumb.as_ref().or(item.parent_thumb.as_ref()).or(item.grandparent_thumb.as_ref())?;
    let art = artwork_dir();
    tokio::fs::create_dir_all(&art).await.ok()?;
    let dest = art.join(format!("{}.img", crate::offline::digest(&d.id)));
    if crate::servers::is_current(app, Some(&d.server_id)) {
        let cached = crate::images::cached_file(app, thumb, 480, 720).await?;
        tokio::fs::copy(cached, &dest).await.ok()?;
    } else {
        let (bytes, _) = crate::servers::image(app, &d.server_id, thumb, 480, 720).await?;
        tokio::fs::write(&dest, bytes).await.ok()?;
    }
    Some(dest.display().to_string())
}

fn connection_of(app: &AppState, server: &PlexServer, id: &str) -> String {
    app.session().map(|s| crate::controls::connection_info_of(&s, server, id).kind).unwrap_or_else(|| "remote".into())
}

/// The subtitle files `d` wants from `part`.
fn wanted_subtitles<'a>(part: &'a patina_plex::Part, bundle: &str) -> Vec<&'a patina_plex::Stream> {
    let external = part.subtitle_streams().filter(|s| s.is_external());
    match bundle {
        "none" => Vec::new(),
        "all" => external.collect(),
        // The rules already chose: `item` went through `prefs::select_auto`. The other tracks in
        // the same language come along, for switching between forced, full and SDH.
        _ => {
            let chosen = part.selected_subtitle();
            let language = chosen.and_then(crate::prefs::stream_language);
            external.filter(|s| chosen.is_some_and(|c| c.id == s.id) || (language.is_some() && crate::prefs::stream_language(s) == language)).collect()
        }
    }
}

/// Fetch the subtitle files that go with a finished download, next to its media.
async fn save_subtitles(app: &AppState, server: &PlexServer, d: &Download, item: &Metadata, media_index: usize) -> Vec<Sidecar> {
    let bundle = d.bundle.clone().unwrap_or_else(|| app.settings().downloads.subtitles);
    let mut item = item.clone();
    let scope = crate::recovery::Scope { account: d.account.clone(), server: d.server_id.clone() };
    crate::prefs::select_auto(Some(&scope), &mut item, media_index);
    let Some(media) = item.media.get(media_index) else { return Vec::new() };
    let mut out: Vec<Sidecar> = Vec::new();
    for (i, part) in media.parts.iter().enumerate() {
        // A converted download is one file, whatever it was made from; mpv lines up its parts.
        let Some(base) = d.parts.get(if d.quality.is_some() { 0 } else { i }) else { continue };
        let stem = Path::new(&base.file).with_extension("");
        for s in wanted_subtitles(part, &bundle) {
            let Some(key) = s.key.as_deref() else { continue };
            let bytes = match server.bytes(key, &patina_plex::Params::new()).await {
                Ok((bytes, _)) if !bytes.is_empty() => bytes,
                Ok(_) => continue,
                Err(e) => {
                    tracing::warn!("could not download the subtitles “{}”: {e}", s.short_label());
                    continue;
                }
            };
            let language = s.language_code.clone().unwrap_or_default();
            let ext = extension(s.codec.as_deref().or(s.format.as_deref()), "srt");
            let mut tags = String::new();
            for tag in [Some(language.as_str()).filter(|l| !l.is_empty()), crate::prefs::is_forced(s).then_some("forced"), s.hearing_impaired.then_some("sdh")].into_iter().flatten() {
                tags.push('.');
                tags.push_str(&clean(tag));
            }
            let name = |n: usize| {
                let n = if n == 0 { String::new() } else { format!(".{}", n + 1) };
                PathBuf::from(format!("{}{tags}{n}.{ext}", stem.display()))
            };
            // Two tracks may share a language and kind.
            let path = (0..).map(name).find(|p| !out.iter().any(|o| Path::new(&o.file) == p)).unwrap_or_else(|| name(0));
            if let Err(e) = tokio::fs::write(&path, &bytes).await {
                tracing::warn!("could not save {}: {e}", path.display());
                continue;
            }
            out.push(Sidecar { file: path.display().to_string(), label: s.short_label(), language, selected: s.selected, part: i, stream: s.id });
        }
    }
    out
}

/// Moves the bytes of one file, watching for pauses, the schedule, the bandwidth limit and the
/// storage budget.
struct Transfer<'a> {
    app: &'a AppState,
    id: &'a str,
    policy: bool,
    force: bool,
    index: usize,
    /// Bytes of the download's other files: already here, and expected in all.
    others_received: i64,
    others_size: i64,
    part: Part,
    received: u64,
    last_shown: Instant,
    last_saved: Instant,
    last_control: Instant,
    last_gate: Instant,
    limit: Limiter,
}

/// Keeps a transfer at or under a rate by waiting after each chunk.
struct Limiter {
    kbs: u32,
    since: Instant,
    bytes: u64,
}

impl Limiter {
    fn new(kbs: u32) -> Self {
        Self { kbs, since: Instant::now(), bytes: 0 }
    }

    fn set(&mut self, kbs: u32) {
        if kbs != self.kbs {
            *self = Self::new(kbs);
        }
    }

    /// At most a second's worth of bytes, so each wait stays short.
    fn step(&self) -> usize {
        if self.kbs == 0 { usize::MAX } else { self.kbs as usize * 1000 }
    }

    /// How long to wait after `bytes` more at `now`.
    fn wait(&mut self, bytes: u64, now: Instant) -> Duration {
        if self.kbs == 0 {
            return Duration::ZERO;
        }
        self.bytes += bytes;
        let due = Duration::from_secs_f64(self.bytes as f64 / (f64::from(self.kbs) * 1000.0));
        let elapsed = now.duration_since(self.since);
        if elapsed > Duration::from_secs(10) {
            // Start over now and then, so a stall doesn't earn a burst afterwards.
            self.since = now;
            self.bytes = 0;
        }
        due.saturating_sub(elapsed)
    }
}

impl<'a> Transfer<'a> {
    fn new(app: &'a AppState, d: &'a Download, index: usize) -> Self {
        let others = d.parts.iter().enumerate().filter(|(i, _)| *i != index).map(|(_, p)| p);
        let now = Instant::now();
        Self {
            app,
            id: &d.id,
            policy: d.policy.is_some(),
            force: d.force,
            index,
            others_received: others.clone().map(|p| p.received).sum(),
            others_size: others.map(|p| p.size).sum(),
            part: d.parts[index].clone(),
            received: 0,
            last_shown: now,
            last_saved: now,
            last_control: now - Duration::from_secs(1),
            last_gate: now,
            limit: Limiter::new(app.settings().downloads.limit_kbs),
        }
    }

    fn save(&mut self) -> Result<()> {
        self.part.received = self.received as i64;
        let (index, part, received) = (self.index, self.part.clone(), self.others_received + self.received as i64);
        let size = (self.others_size + part.size).max(received);
        update(|list| {
            if let Some(d) = list.iter_mut().find(|d| d.id == self.id) {
                d.received = received;
                d.size = size;
                if let Some(saved) = d.parts.get_mut(index) {
                    *saved = part;
                }
            }
        })
    }

    /// Whether to stop here: paused, removed, or not allowed to run now.
    async fn interrupted(&mut self) -> Option<Outcome> {
        // Pause and remove can come from another process, so the manifest is the signal.
        if self.last_control.elapsed() < Duration::from_secs(1) {
            return None;
        }
        self.last_control = Instant::now();
        let current = entry(self.app, self.id);
        if !current.as_ref().is_some_and(|d| d.state == State::Downloading) {
            return Some(Outcome::Stopped);
        }
        self.force |= current.is_some_and(|d| d.force);
        self.limit.set(self.app.settings().downloads.limit_kbs);
        if !self.force && self.last_gate.elapsed() >= Duration::from_secs(5) {
            self.last_gate = Instant::now();
            if held_back(self.app).await {
                return Some(Outcome::Held);
            }
        }
        None
    }

    /// Whether the size now known breaks the budget of the smart download that asked for it.
    fn over_budget(&self, size: u64) -> Option<Outcome> {
        let total = size + self.others_size.max(0) as u64;
        (self.policy && !crate::smart::fits(self.app, self.id, total)).then_some(Outcome::OverBudget(total))
    }

    /// Write one chunk and account for it.
    async fn write(&mut self, file: &mut tokio::fs::File, chunk: &[u8]) -> Result<()> {
        for piece in chunk.chunks(self.limit.step()) {
            file.write_all(piece).await.context("writing the file")?;
            self.received += piece.len() as u64;
            let wait = self.limit.wait(piece.len() as u64, Instant::now());
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
        }
        if self.last_shown.elapsed() >= Duration::from_millis(500) {
            self.last_shown = Instant::now();
            set_progress(self.app, self.id, Some(self.others_received + self.received as i64));
            if self.last_saved.elapsed() >= SAVE_PROGRESS_EVERY {
                self.last_saved = Instant::now();
                self.save()?;
            }
            emit(self.app);
        }
        Ok(())
    }

    /// Put the finished file in place.
    async fn finish(&mut self, file: tokio::fs::File, partial: &Path) -> Result<Outcome> {
        file.sync_all().await?;
        drop(file);
        let _lock = storage::lock(&manifest())?;
        if !is_active(self.app, self.id) {
            return Ok(Outcome::Stopped);
        }
        // A plain rename while the manifest lock is held: no await with the lock taken.
        std::fs::rename(partial, &self.part.file)?;
        self.part.received = self.received as i64;
        self.part.size = self.received as i64;
        self.part.done = true;
        let (index, part, received) = (self.index, self.part.clone(), self.others_received + self.received as i64);
        let mut list: Vec<Download> = storage::read_json(&manifest())?;
        if let Some(d) = list.iter_mut().find(|d| d.id == self.id) {
            d.received = received;
            if let Some(saved) = d.parts.get_mut(index) {
                *saved = part;
            }
        }
        storage::write(&manifest(), &serde_json::to_vec_pretty(&list)?)?;
        Ok(Outcome::Done)
    }

    async fn stop(&self, outcome: Outcome, mut file: tokio::fs::File, partial: &Path) -> Result<Outcome> {
        file.flush().await?;
        drop(file);
        if entry(self.app, self.id).is_none() {
            let _ = tokio::fs::remove_file(partial).await;
            let _ = tokio::fs::remove_file(&self.part.file).await;
        }
        Ok(outcome)
    }

    /// Copy the original file, carrying on where an earlier transfer stopped when the server
    /// can prove it is still the same file.
    async fn file(&mut self, server: &PlexServer, connection: &str) -> Result<Outcome> {
        let key = self.part.key.clone().ok_or_else(|| anyhow!("No file to download."))?;
        let partial = PathBuf::from(format!("{}.part", self.part.file));
        let parent = partial.parent().ok_or_else(|| anyhow!("No download directory"))?;
        let existing = tokio::fs::metadata(&partial).await.map(|m| m.len()).unwrap_or(0);
        // Without a validator a partial file cannot safely be matched to a changed source.
        let mut requested = if self.part.validator.is_some() { existing } else { 0 };
        let mut resp = match server.download_range(&key, requested, self.part.validator.as_deref()).await {
            Err(patina_plex::Error::Status { status: 416, .. }) => {
                requested = 0;
                server.download_range(&key, 0, None).await?
            }
            other => other?,
        };
        // A correctly aligned range alone cannot prove that the source is unchanged.
        if requested > 0 && resp.status().as_u16() == 206 && response_validator(&resp) != self.part.validator {
            drop(resp);
            requested = 0;
            resp = server.download_range(&key, 0, None).await?;
        }
        let (offset, range_total) =
            response_offset(resp.status().as_u16(), resp.headers().get("Content-Range").and_then(|v| v.to_str().ok()), requested)?;
        let total = range_total.or_else(|| resp.content_length().map(|n| offset + n)).or(u64::try_from(self.part.size).ok().filter(|n| *n > 0));
        self.part.validator = response_validator(&resp);
        self.received = offset;
        if let Some(total) = total {
            self.part.size = total as i64;
            // The listing may have had no size, or an old one: this is the real one.
            if let Some(over) = self.over_budget(total) {
                return Ok(over);
            }
            ensure!(fs2::available_space(parent)? >= total.saturating_sub(offset), "Not enough free disk space for this download.");
        }
        self.save()?;
        if !is_active(self.app, self.id) {
            return Ok(Outcome::Stopped);
        }
        let mut file = tokio::fs::OpenOptions::new().create(true).write(true).truncate(offset == 0).append(offset > 0).open(&partial).await?;
        let mut stream = resp.bytes_stream();
        let (mut last_chunk, began) = (Instant::now(), Instant::now());
        loop {
            ensure!(last_chunk.elapsed() < Duration::from_secs(60), "The download stalled. Resume to try again.");
            if let Some(outcome) = self.interrupted().await {
                self.save()?;
                return self.stop(outcome, file, &partial).await;
            }
            let chunk = tokio::select! {
                chunk = stream.next() => chunk,
                _ = tokio::time::sleep(Duration::from_millis(250)) => continue,
            };
            let Some(chunk) = chunk else { break };
            let chunk = chunk.context("downloading")?;
            self.write(&mut file, &chunk).await?;
            last_chunk = Instant::now();
        }
        ensure!(total.is_none_or(|n| n == self.received), "Download ended before the complete file arrived.");
        if self.limit.kbs == 0 {
            crate::network::record(self.server_id(), connection, self.received - offset, began.elapsed());
        }
        file.flush().await?;
        self.finish(file, &partial).await
    }

    fn server_id(&self) -> &str {
        // Ids are `server:account:item` (see `id_for`).
        self.id.split(':').next().unwrap_or_default()
    }

    /// Have the server convert the version to `quality` and keep the result. The converted
    /// stream has no fixed size and can't be resumed, so an interruption starts over.
    async fn convert(&mut self, server: &PlexServer, item: &Metadata, media_index: usize, quality: &config::Quality) -> Result<Outcome> {
        let partial = PathBuf::from(format!("{}.part", self.part.file));
        let parent = partial.parent().ok_or_else(|| anyhow!("No download directory"))?.to_path_buf();
        if let Some(over) = self.over_budget(self.part.size.max(0) as u64) {
            return Ok(over);
        }
        ensure!(fs2::available_space(&parent)? >= self.part.size.max(0) as u64, "Not enough free disk space for this download.");
        self.received = 0;
        self.save()?;
        let key = item.key.as_deref().ok_or_else(|| anyhow!("item has no key"))?;
        let parts = item.media.get(media_index).map_or(1, |m| m.parts.len().max(1));
        let mut file = tokio::fs::File::create(&partial).await?;
        for part_index in 0..parts {
            let part = item.media.get(media_index).and_then(|m| m.parts.get(part_index));
            // Tracks inside the file would be lost in the conversion, so the chosen one is drawn
            // into the picture; subtitle files are bundled as files instead.
            let burn = part.and_then(|p| p.selected_subtitle()).is_some_and(|s| !s.is_external());
            let opts = patina_plex::TranscodeOptions {
                media_index,
                part_index,
                max_video_bitrate: quality.kbps,
                video_resolution: Some(quality.resolution.to_string()),
                subtitles: if burn { "burn" } else { "none" }.into(),
                ..Default::default()
            };
            let result = self.segments(server, key, &opts, &mut file).await;
            let _ = server.stop_transcode(&opts.session).await;
            match result {
                Ok(Outcome::Done) => {}
                Ok(outcome) => return self.stop(outcome, file, &partial).await,
                Err(e) => return Err(e),
            }
        }
        ensure!(self.received > 0, "The server sent nothing. It may not be allowed to convert videos.");
        file.flush().await?;
        self.finish(file, &partial).await
    }

    /// Append every segment of a converted stream to `file` as the server produces them.
    async fn segments(&mut self, server: &PlexServer, key: &str, opts: &patina_plex::TranscodeOptions, file: &mut tokio::fs::File) -> Result<Outcome> {
        let mut stream = server.transcode_segments(key, opts).await.context("starting the conversion")?;
        let mut last_ping = Instant::now();
        let mut idle = Instant::now();
        loop {
            if let Some(outcome) = self.interrupted().await {
                return Ok(outcome);
            }
            keep_alive(server, &opts.session, &mut last_ping).await;
            match stream.next(server).await? {
                patina_plex::Segment::Data(bytes) => {
                    // Under a bandwidth limit one segment can take minutes.
                    for chunk in bytes.chunks(self.limit.step().min(256 * 1024)) {
                        self.write(file, chunk).await?;
                        if let Some(outcome) = self.interrupted().await {
                            return Ok(outcome);
                        }
                        keep_alive(server, &opts.session, &mut last_ping).await;
                    }
                    idle = Instant::now();
                    if let Some(over) = self.over_budget(self.received) {
                        return Ok(over);
                    }
                }
                patina_plex::Segment::NotYet => {
                    ensure!(idle.elapsed() < Duration::from_secs(120), "The server stopped converting. Resume to try again.");
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                patina_plex::Segment::End => return Ok(Outcome::Done),
            }
        }
    }
}

/// Tell the server now and then that a conversion is still wanted.
async fn keep_alive(server: &PlexServer, session: &str, last_ping: &mut Instant) {
    if last_ping.elapsed() >= Duration::from_secs(20) {
        *last_ping = Instant::now();
        let _ = server.ping_transcode(session).await;
    }
}

// Storage ---------------------------------------------------------------------------

/// Space taken by downloads that belong together.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub name: String,
    pub bytes: u64,
    pub count: usize,
    /// The downloads counted, to remove them together.
    pub ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageUse {
    pub used: u64,
    /// Free space where downloads go, when it can be read.
    pub free: Option<u64>,
    /// Films by title, episodes by show, tracks by artist; the biggest first.
    pub titles: Vec<Usage>,
    pub servers: Vec<Usage>,
    pub accounts: Vec<Usage>,
}

/// What downloads take up, by show, server and account.
pub fn storage_use(app: &AppState) -> StorageUse {
    let list = list(app);
    let session = app.session();
    let me = session.as_ref().map(crate::offline::account);
    let name = session.as_ref().and_then(|s| s.user.as_ref()).map(|u| u.display_name().to_string()).unwrap_or_else(|| "This account".into());
    let dir = app.settings().player.downloads_dir();
    let existing = dir.ancestors().find(|p| p.exists()).map(Path::to_path_buf);
    let mut other_accounts: Vec<String> = Vec::new();
    StorageUse {
        used: list.iter().map(bytes_of).sum(),
        free: existing.and_then(|d| fs2::available_space(d).ok()),
        titles: grouped(&list, |d| match d.item.kind() {
            "episode" | "track" => d.item.grandparent_title.clone().unwrap_or_else(|| "Unknown".into()),
            _ => d.item.full_title(),
        }),
        servers: grouped(&list, |d| d.server_name.clone()),
        accounts: grouped(&list, |d| {
            if d.account.is_empty() {
                return "Before accounts were tracked".into();
            }
            if Some(&d.account) == me.as_ref() {
                return name.clone();
            }
            // Other profiles are only known by id here.
            let n = other_accounts.iter().position(|a| a == &d.account).unwrap_or_else(|| {
                other_accounts.push(d.account.clone());
                other_accounts.len() - 1
            });
            if n == 0 { "Another profile".into() } else { format!("Another profile ({})", n + 1) }
        }),
    }
}

/// Bytes on disk now: what has arrived, not what is still to come.
fn bytes_of(d: &Download) -> u64 {
    if d.state == State::Done { d.size.max(d.received) } else { d.received }.max(0) as u64
}

fn grouped(list: &[Download], mut name: impl FnMut(&Download) -> String) -> Vec<Usage> {
    let mut out: Vec<Usage> = Vec::new();
    for d in list {
        let name = name(d);
        let at = out.iter().position(|u| u.name == name).unwrap_or_else(|| {
            out.push(Usage { name, bytes: 0, count: 0, ids: Vec::new() });
            out.len() - 1
        });
        out[at].bytes += bytes_of(d);
        out[at].count += 1;
        out[at].ids.push(d.id.clone());
    }
    out.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    out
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

    fn movie(media: serde_json::Value) -> Metadata {
        serde_json::from_value(serde_json::json!({ "ratingKey": "1", "type": "movie", "title": "Film", "duration": 7_200_000, "Media": media })).unwrap()
    }

    fn download(item: Metadata) -> Download {
        serde_json::from_value(serde_json::json!({
            "id": "home:alice:1", "serverId": "home", "serverName": "Home", "item": item, "file": null, "poster": null,
            "size": 0, "received": 0, "state": "queued", "error": null, "addedAt": 0
        }))
        .unwrap()
    }

    #[test]
    fn sizes_cover_every_file_of_the_chosen_version() {
        let item = movie(serde_json::json!([
            { "id": 1, "bitrate": 8000, "Part": [{ "size": 700 }] },
            { "id": 2, "bitrate": 4000, "Part": [{ "size": 300 }, { "size": 400 }] },
            { "id": 3, "bitrate": 4000, "duration": 1000, "Part": [{}] },
        ]));
        assert_eq!(expected_size(&item, 0, None), 700);
        assert_eq!(expected_size(&item, 1, None), 700, "both files count");
        assert_eq!(expected_size(&item, 2, None), 500_000, "an unknown size is estimated, never zero");
        assert_eq!(expected_size(&item, 0, Some("2m-720")), 2000 * 7_200_000 / 8);
        assert_eq!(expected_size(&item, 1, Some("20m-1080")), 4000 * 7_200_000 / 8, "converting never adds bitrate");
    }

    #[test]
    fn a_resumed_download_keeps_its_version_when_the_order_changes() {
        let item = movie(serde_json::json!([{ "id": 7, "Part": [{}] }, { "id": 5, "Part": [{}] }]));
        let mut d = download(item.clone());
        assert_eq!(version_of(&d, &item).unwrap().0, 0, "old downloads are the first version");
        d.media_id = Some(5);
        d.media_index = Some(0);
        assert_eq!(version_of(&d, &item).unwrap().0, 1);
        d.media_id = Some(99);
        assert_eq!(version_of(&d, &item).unwrap().0, 0);
    }

    #[test]
    fn progress_from_before_parts_carries_on() {
        let mut d = download(movie(serde_json::json!([])));
        d.file = Some("/d/Film [1].mkv".into());
        d.source_key = Some("/library/parts/1/file.mkv".into());
        d.validator = Some("\"etag\"".into());
        d.received = 40;
        let new = |key: &str, file: &str| Part { key: Some(key.into()), file: file.into(), size: 100, ..Default::default() };
        let parts = merge_parts(&d, vec![new("/library/parts/1/file.mkv", "/d/Film [1] - part1.mkv"), new("/library/parts/2/file.mkv", "/d/Film [1] - part2.mkv")]);
        assert_eq!((parts[0].file.as_str(), parts[0].received, parts[0].validator.as_deref()), ("/d/Film [1].mkv", 40, Some("\"etag\"")));
        assert_eq!((parts[1].file.as_str(), parts[1].received), ("/d/Film [1] - part2.mkv", 0));
        // The file was replaced on the server: nothing carries over.
        assert_eq!(merge_parts(&d, vec![new("/library/parts/9/file.mkv", "/d/x.mkv")])[0].validator, None);
    }

    #[test]
    fn part_files_are_numbered_only_when_there_are_several() {
        let item = movie(serde_json::json!([]));
        let file = |part| target(Path::new("/d"), &item, part, "mkv");
        assert_eq!(file(Some((1, 1))), Path::new("/d/Film [1].mkv"));
        assert_eq!(file(Some((2, 2))), Path::new("/d/Film [1] - part2.mkv"));
    }

    #[test]
    fn schedules_may_cross_midnight() {
        assert!(within(1, 7, 1) && within(1, 7, 6) && !within(1, 7, 7) && !within(1, 7, 0));
        assert!(within(22, 6, 23) && within(22, 6, 0) && !within(22, 6, 6) && !within(22, 6, 12));
        assert!(within(5, 5, 14), "equal hours are all day");
    }

    #[test]
    fn the_limiter_waits_for_the_rate() {
        let mut l = Limiter::new(1000);
        let start = l.since;
        assert_eq!(l.wait(500_000, start), Duration::from_millis(500));
        assert_eq!(l.wait(500_000, start + Duration::from_millis(600)), Duration::from_millis(400));
        assert_eq!(Limiter::new(0).wait(u64::MAX / 2, start), Duration::ZERO);
    }

    #[test]
    fn subtitles_to_bundle_follow_the_choice() {
        let part: patina_plex::Part = serde_json::from_value(serde_json::json!({ "Stream": [
            { "id": 1, "streamType": 3, "index": 2, "languageCode": "eng" },
            { "id": 2, "streamType": 3, "key": "/s/2", "languageCode": "eng", "selected": true },
            { "id": 3, "streamType": 3, "key": "/s/3", "languageCode": "eng", "forced": true },
            { "id": 4, "streamType": 3, "key": "/s/4", "languageCode": "fra" },
        ]}))
        .unwrap();
        let ids = |bundle| wanted_subtitles(&part, bundle).iter().filter_map(|s| s.id).collect::<Vec<_>>();
        assert_eq!(ids("preferred"), [2, 3]);
        assert_eq!(ids("all"), [2, 3, 4]);
        assert!(ids("none").is_empty());
    }

    #[test]
    fn storage_is_grouped_biggest_first() {
        let mk = |show: &str, size: i64| {
            let mut d = download(serde_json::from_value(serde_json::json!({ "type": "episode", "grandparentTitle": show })).unwrap());
            (d.size, d.state) = (size, State::Done);
            d
        };
        let usage = grouped(&[mk("A", 10), mk("B", 50), mk("A", 20)], |d| d.item.grandparent_title.clone().unwrap());
        assert_eq!(usage.iter().map(|u| (u.name.as_str(), u.bytes, u.count)).collect::<Vec<_>>(), [("B", 50, 1), ("A", 30, 2)]);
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
