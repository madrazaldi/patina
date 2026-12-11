//! Playback through an external mpv process.
//!
//! A play request becomes a Plex play queue. Every queue item is appended to
//! mpv's playlist so mpv's own next/previous bindings work, while we follow
//! along over IPC: reporting timeline progress, marking items watched,
//! mirroring audio/subtitle choices between mpv and Plex, and offering
//! intro/credits skipping from Plex markers.
//!
//! The queue can be edited while it plays (play next, remove, reorder,
//! shuffle). Edits are applied to mpv's playlist and mirrored to the Plex
//! play queue where it has the items.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use patina_mpv::{Event, Mpv, SpawnOptions};
use patina_plex::{
    Marker, MediaContainer, Metadata, MetadataOptions, Part, PlayQueueRequest, PlexServer, TimelineState, TimelineUpdate,
    TranscodeOptions, stream_type,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::config::{self, PlayerSettings, Quality};
use crate::controls::{self, ConnectionInfo, Tracker, Tune};
use crate::failure::{self, Phase};
use crate::recovery::{self, Scope, SavedQueue};
use crate::report::{Op, QueueOp, reporter};
use crate::state::{AppState, NowPlaying, QueueItem, QueueView};

/// This module's share of [`AppState`]: the running mpv and the loop that drives it.
pub(crate) struct Service {
    active: Mutex<Option<Arc<Mpv>>>,
    commands: Mutex<Option<mpsc::UnboundedSender<Cmd>>>,
    next_uid: AtomicU64,
    /// Playbacks being driven right now, so quitting can wait for their last reports.
    runs: AtomicUsize,
    /// Bumped by every play request; a launch that is no longer the newest gives up instead of
    /// starting a second mpv or clearing the newer playback's state.
    generation: AtomicU64,
    /// Serializes starting mpv, so two quick play requests can never both start one.
    spawning: tokio::sync::Mutex<()>,
}

impl Default for Service {
    fn default() -> Self {
        Self {
            active: Mutex::new(None),
            commands: Mutex::new(None),
            next_uid: AtomicU64::new(1),
            runs: AtomicUsize::new(0),
            generation: AtomicU64::new(0),
            spawning: tokio::sync::Mutex::const_new(()),
        }
    }
}

fn next_generation(app: &AppState) -> u64 {
    app.player.generation.fetch_add(1, Ordering::SeqCst) + 1
}

fn is_current(app: &AppState, generation: u64) -> bool {
    app.player.generation.load(Ordering::SeqCst) == generation
}

/// The launch was superseded by a newer play request; not an error to show.
#[derive(Debug)]
struct Superseded;

impl std::fmt::Display for Superseded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a newer playback started")
    }
}

impl std::error::Error for Superseded {}

fn superseded(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Superseded>().is_some()
}

/// Commands for the playback loop, which owns the queue and the player's state.
enum Cmd {
    Queue(QueueCommand),
    Tune(Tune),
}

struct RunGuard(AppState);

impl RunGuard {
    fn new(app: &AppState) -> Self {
        app.player.runs.fetch_add(1, Ordering::SeqCst);
        RunGuard(app.clone())
    }
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        self.0.player.runs.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Whether a player is running.
pub fn is_active(app: &AppState) -> bool {
    app.player.active.lock().unwrap().is_some()
}

/// Identifies a marker within an item, whether or not the server gave it an id.
type MarkerKey = (Option<i64>, i64, String);

fn marker_key(m: &Marker) -> MarkerKey {
    (m.id, m.start_time_offset.unwrap_or(0), m.kind.clone().unwrap_or_default())
}

fn uid(app: &AppState) -> u64 {
    app.player.next_uid.fetch_add(1, Ordering::Relaxed)
}

/// What to play.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlayRequest {
    pub item: Metadata,
    /// Explicit bulk selection; disables automatic episode expansion.
    pub selection: Vec<Metadata>,
    /// Resume from the saved position (otherwise start from the beginning).
    pub resume: bool,
    pub shuffle: bool,
    /// Which version (media) of the starting item to play; `None` lets the
    /// playback preferences pick.
    pub media_index: Option<usize>,
    /// Play the item's radio station instead of the item (music).
    pub radio: bool,
    /// A tuned Live TV session; always transcoded, never scrobbled.
    #[serde(skip)]
    pub live: bool,
    /// Quality preset id or label for this playback; the settings' otherwise.
    pub quality: Option<String>,
    /// Start the first item here (ms) instead of the position the server remembers
    /// (trying again after a failure, resuming a saved queue).
    pub start_offset_ms: Option<i64>,
}

impl Default for PlayRequest {
    fn default() -> Self {
        Self {
            item: Metadata::default(),
            selection: Vec::new(),
            resume: true,
            shuffle: false,
            media_index: None,
            radio: false,
            live: false,
            quality: None,
            start_offset_ms: None,
        }
    }
}

/// Remote-control commands for the running player.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(tag = "kind", content = "seconds", rename_all = "camelCase")]
pub enum Control {
    TogglePause,
    Play,
    Pause,
    Next,
    Previous,
    Stop,
    SeekRelative(f64),
    SeekTo(f64),
}

/// Edits to the running queue. Entries are addressed by the `uid` sent in
/// [`QueueView`], which stays stable while the queue is reordered.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum QueueCommand {
    /// Queue an item (or every item of a container) next or at the end.
    Add { item: Box<Metadata>, next: bool },
    Remove { uid: u64 },
    /// Move an entry before another one, or to the end.
    Move { uid: u64, before: Option<u64> },
    Jump { uid: u64 },
    /// Shuffle what comes after the current item, or restore its order.
    Shuffle { on: bool },
    /// Quit when the current item ends instead of moving on.
    StopAfter { on: bool },
}

pub fn play(app: AppState, req: PlayRequest) {
    failure::clear(&app);
    let generation = next_generation(&app);
    // The account and server this playback belongs to, for a failure reported after a switch.
    let origin = app.session().as_ref().map(Scope::of);
    app.clone().spawn(async move {
        let retry = req.clone();
        if let Err(e) = run(app.clone(), req, origin.clone(), generation).await {
            if superseded(&e) || !is_current(&app, generation) {
                // A newer request owns the player and its state now.
                tracing::debug!("playback launch abandoned: {e:#}");
                return;
            }
            tracing::error!("playback failed: {e:#}");
            app.set_now_playing(None);
            app.set_queue(None);
            controls::finished(&app);
            // Nothing was playing yet (no server, no queue, mpv would not start): offer to try again.
            let (kind, text) = failure::explain_error(&e);
            failure::record(
                &app,
                failure::Report {
                    item: retry.item.clone(),
                    error: Some(text),
                    kind: Some(kind),
                    phase: Phase::Start,
                    position_ms: 0,
                    media_index: retry.media_index.unwrap_or(0),
                    quality: retry.quality.clone().unwrap_or_else(|| app.settings().player.quality().id.to_string()),
                    remaining: retry.selection.len().saturating_sub(1),
                    request: retry,
                    scope: origin,
                },
            );
        }
    });
}

/// Play, starting the first item at `offset_ms` instead of the position the server remembers.
pub fn play_from(app: AppState, mut req: PlayRequest, offset_ms: i64) {
    req.start_offset_ms = (offset_ms > 0).then_some(offset_ms);
    play(app, req);
}

pub fn control(app: &AppState, cmd: Control) {
    let Some(mpv) = app.player.active.lock().unwrap().clone() else { return };
    app.runtime().spawn(async move {
        let _ = match cmd {
            Control::TogglePause => mpv.command(vec![json!("cycle"), json!("pause")]).await.map(|_| ()),
            Control::Play => mpv.set_pause(false).await,
            Control::Pause => mpv.set_pause(true).await,
            Control::Next => mpv.playlist_next().await,
            Control::Previous => mpv.playlist_prev().await,
            Control::Stop => mpv.quit().await,
            Control::SeekRelative(s) => mpv.command(vec![json!("seek"), json!(s), json!("relative")]).await.map(|_| ()),
            Control::SeekTo(s) => mpv.seek_absolute(s).await,
        };
    });
}

/// Enqueue a selection together, including when no player is running yet.
pub fn queue_items(app: AppState, items: Vec<Metadata>) -> Result<()> {
    let Some(first) = items.first().cloned() else { return Ok(()); };
    anyhow::ensure!(items.iter().all(|m| queue_kind(m) == queue_kind(&first)), "Select only video or only music for a queue.");
    let sender = app.player.commands.lock().unwrap().clone().filter(|tx| !tx.is_closed());
    if let Some(tx) = sender {
        for item in items { tx.send(Cmd::Queue(QueueCommand::Add { item: Box::new(item), next: false })).map_err(|_| anyhow!("Playback ended; try again."))?; }
    } else {
        play(app, PlayRequest { item: first, selection: items, ..Default::default() });
    }
    Ok(())
}

/// Edit the running queue. Adding with nothing playing starts playback.
pub fn queue(app: AppState, cmd: QueueCommand) {
    let tx = app.player.commands.lock().unwrap().clone();
    match (tx, cmd) {
        (Some(tx), cmd) if !tx.is_closed() => {
            let _ = tx.send(Cmd::Queue(cmd));
        }
        (_, QueueCommand::Add { item, .. }) => play(app, PlayRequest { item: *item, ..Default::default() }),
        _ => {}
    }
}

/// Change volume, speed, chapter, repeat or the sleep timer of the running player.
pub fn tune(app: &AppState, cmd: Tune) {
    let sender = app.player.commands.lock().unwrap().clone().filter(|tx| !tx.is_closed());
    if let Some(tx) = sender {
        let _ = tx.send(Cmd::Tune(cmd));
    } else if let Some(mpv) = app.player.active.lock().unwrap().clone() {
        // Playing downloads: no loop to ask, mpv can be changed directly.
        let app = app.clone();
        app.clone().runtime().spawn(async move {
            if let Err(e) = controls::apply(&app, &mpv, cmd).await {
                app.error(format!("{e:#}"));
            }
        });
    }
}

/// Close mpv when Patina quits. The app exits without running destructors,
/// so `kill_on_drop` alone would leave the player window behind. Call from
/// outside the runtime.
pub fn shutdown(app: &AppState) {
    let mpv = app.player.active.lock().unwrap().take();
    let runs = &app.player.runs;
    app.runtime().block_on(async move {
        if let Some(mpv) = mpv {
            let _ = mpv.quit().await;
            mpv.wait(Duration::from_secs(2)).await;
        }
        // Let the playback loop send its final report, then wait for Plex to take it.
        let deadline = Instant::now() + Duration::from_secs(3);
        while runs.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        crate::report::flush(app, Duration::from_secs(5)).await;
    });
}

struct Queue {
    items: Vec<Metadata>,
    start: usize,
    kind: &'static str,
    id: Option<i64>,
}

fn queue_kind(item: &Metadata) -> &'static str {
    match item.kind() {
        "track" | "album" | "artist" => "audio",
        "photo" | "photoalbum" => "photo",
        "playlist" => match item.playlist_type.as_deref() {
            Some("audio") => "audio",
            Some("photo") => "photo",
            _ => "video",
        },
        _ => "video",
    }
}

async fn build_queue(server: &PlexServer, req: &PlayRequest, settings: &PlayerSettings) -> Result<Queue> {
    let item = &req.item;
    if req.live {
        return Ok(Queue { items: vec![item.clone()], start: 0, kind: "video", id: None });
    }
    let rk = item.rating_key().to_string();
    let kind = queue_kind(item);
    let mut pq = PlayQueueRequest { kind: kind.into(), shuffle: req.shuffle, ..Default::default() };
    if !req.selection.is_empty() {
        let keys: Vec<&str> = req.selection.iter().map(|m| m.rating_key()).collect();
        pq.uri = Some(server.item_uri(&keys));
    } else if req.radio {
        let station = server.station(&rk).await.ok().flatten().and_then(|s| s.key);
        match station {
            Some(key) => pq.uri = Some(server.library_uri(&key)),
            None => {
                // No sonic analysis: shuffle the artist instead.
                let artist = match item.kind() {
                    "track" => item.grandparent_rating_key.clone(),
                    "album" => item.parent_rating_key.clone(),
                    _ => Some(rk.clone()),
                };
                pq.uri = Some(server.item_uri(&[artist.as_deref().unwrap_or(&rk)]));
                pq.shuffle = true;
            }
        }
        pq.kind = "audio".into();
    } else {
        match item.kind() {
            "playlist" => pq.playlist_id = Some(rk.clone()),
            "collection" => {
                let children = server.collection_items(&rk).await?.metadata;
                let keys: Vec<&str> = children.iter().map(|m| m.rating_key()).collect();
                pq.uri = Some(server.item_uri(&keys));
            }
            "show" | "season" | "artist" | "album" => {
                pq.uri = Some(server.item_uri(&[&rk]));
                if !req.shuffle {
                    pq.key = item.on_deck_item().and_then(|m| m.key.clone());
                }
            }
            _ => {
                pq.uri = Some(server.item_uri(&[&rk]));
                pq.key = item.key.clone();
                pq.continuous = item.kind() == "episode" && settings.continuous;
            }
        }
    }

    match server.create_play_queue(&pq).await {
        Ok(mc) if !mc.metadata.is_empty() => {
            // An explicit selection starts at the requested item; otherwise Plex says where.
            let requested = (!req.selection.is_empty() && item.rating_key.is_some())
                .then(|| mc.metadata.iter().position(|m| m.rating_key == item.rating_key))
                .flatten();
            let start = requested
                .or_else(|| {
                    mc.metadata
                        .iter()
                        .position(|m| m.play_queue_item_id.is_some() && m.play_queue_item_id == mc.play_queue_selected_item_id)
                })
                .unwrap_or(0);
            Ok(Queue { items: mc.metadata, start, kind, id: mc.play_queue_id })
        }
        Ok(_) | Err(_) if !req.selection.is_empty() => {
            let mut items = Vec::new();
            for item in &req.selection { items.extend(leaves(server, item).await?); }
            if items.is_empty() { return Err(anyhow!("nothing to play")); }
            Ok(Queue { items, start: 0, kind, id: None })
        },
        Ok(_) | Err(_) if item.is_playable() => Ok(Queue { items: vec![item.clone()], start: 0, kind, id: None }),
        Ok(_) => Err(anyhow!("nothing to play")),
        Err(e) => Err(e).context("creating play queue"),
    }
}

/// The playable items of an item: itself, or everything below a container.
async fn leaves(server: &PlexServer, item: &Metadata) -> Result<Vec<Metadata>> {
    if item.is_playable() {
        return Ok(vec![item.clone()]);
    }
    let rk = item.rating_key();
    let children = match item.kind() {
        "playlist" => server.playlist_items(rk, 0, 5000).await?.metadata,
        "collection" => server.collection_items(rk).await?.metadata,
        _ => return Ok(server.all_leaves(rk).await?.metadata),
    };
    let mut out = Vec::new();
    for child in children {
        if child.is_playable() {
            out.push(child);
        } else {
            out.extend(server.all_leaves(child.rating_key()).await?.metadata);
        }
    }
    Ok(out)
}

fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut has = false;
    for c in s.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                has = true
            }
            (None, c) if c.is_whitespace() => {
                if has || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if has || !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn part_of(item: &Metadata, media_index: usize) -> Option<&Part> {
    item.media.get(media_index).or(item.media.first())?.parts.first()
}

struct Loaded {
    url: String,
    transcode_session: Option<String>,
}

/// Whether `item` plays through the transcoder rather than from its file.
fn transcoded(item: &Metadata, quality: &Quality, live: bool) -> bool {
    live || (quality.kbps.is_some() && matches!(item.kind(), "movie" | "episode" | "clip" | "trailer"))
}

fn media_url(server: &PlexServer, item: &Metadata, media_index: usize, quality: &Quality, live: bool) -> Result<Loaded> {
    if transcoded(item, quality, live) {
        let session = uuid::Uuid::new_v4().to_string();
        let opts = TranscodeOptions {
            session: session.clone(),
            media_index,
            max_video_bitrate: quality.kbps,
            video_resolution: quality.kbps.map(|_| quality.resolution.to_string()),
            subtitles: "burn".into(),
            ..Default::default()
        };
        let key = item.key.as_deref().ok_or_else(|| anyhow!("item has no key"))?;
        let url = server.transcode_url(key, &opts)?;
        return Ok(Loaded { url: url.to_string(), transcode_session: Some(session) });
    }
    let part = part_of(item, media_index).ok_or_else(|| anyhow!("\"{}\" has no playable file", item.title()))?;
    let key = part.key.as_deref().ok_or_else(|| anyhow!("media part has no key"))?;
    Ok(Loaded { url: server.url(key)?.to_string(), transcode_session: None })
}

/// One entry of mpv's playlist, in playlist order.
struct Entry {
    uid: u64,
    item: Metadata,
    media_index: usize,
    transcode_session: Option<String>,
}

/// Per-item playback state.
struct Current {
    uid: u64,
    item: Metadata,
    media_index: usize,
    time_ms: i64,
    duration_ms: i64,
    paused: bool,
    reached_end: bool,
    transcode_session: Option<String>,
    /// Ignore track changes until this instant (we are applying Plex's choice).
    applying_until: Instant,
    /// Sidecar subtitle URL -> Plex stream id.
    sidecars: HashMap<String, i64>,
    active_marker: Option<Marker>,
    /// The marker already offered or skipped, so it is handled once (markers may lack an id).
    prompted_marker: Option<MarkerKey>,
    /// In the closing credits or last seconds, with something queued after.
    ending: bool,
    last_ui: Instant,
    /// mpv's playlist entry id for this item, to match its `end-file`.
    mpv_id: Option<i64>,
    /// mpv finished loading the file.
    loaded: bool,
    /// The full item (markers, streams, chapters) is still being fetched.
    detail_pending: bool,
    /// The file loaded before the full item arrived: apply Plex's streams once it does.
    streams_pending: bool,
    /// When the position was last saved locally.
    checkpoint_at: Instant,
}

impl Current {
    fn part(&self) -> Option<&Part> {
        part_of(&self.item, self.media_index)
    }
}

struct Player {
    app: AppState,
    server: PlexServer,
    /// Machine id of `server` when it is not the session's own; queue items are tagged with it.
    server_tag: Option<String>,
    scope: Option<Scope>,
    /// The account and connected server when playback started (`scope` is the item's server).
    origin: Option<Scope>,
    settings: PlayerSettings,
    quality: &'static Quality,
    mpv: Arc<Mpv>,
    kind: &'static str,
    live: bool,
    play_queue_id: Option<i64>,
    entries: Vec<Entry>,
    cur: Option<Current>,
    /// Entry order before shuffling, to restore it.
    unshuffled: Option<Vec<u64>>,
    stop_after: bool,
    /// "Stop after this" was turned on by the sleep timer's "end of item".
    sleep_item: bool,
    /// mpv's own `keep-open`, restored when "stop after this" is turned off.
    keep_open: Value,
    played_any: bool,
    /// Volume, speed, chapters and diagnostics, published as they change.
    tracker: Tracker,
    /// Answers to background requests, back into the loop.
    internal: mpsc::UnboundedSender<Internal>,
    /// The last item ended with nothing after it.
    finished_queue: bool,
    /// Items that failed one after the other.
    failures_in_a_row: usize,
    /// Playback of this rating key restarted from a local checkpoint at this position.
    recovered: Option<(String, i64)>,
    /// Where the first item was told to start, for a failure before it loaded.
    initial_start: Option<(String, i64)>,
    /// More of the Plex queue is being fetched.
    extending: bool,
}

/// Results of requests made off the loop, so slow answers never hold up mpv's events.
enum Internal {
    /// The full item (markers, streams, chapters) of a queue entry.
    Detail { uid: u64, item: Option<Metadata> },
    /// The playable items behind something added to the queue.
    Leaves { source: Metadata, next: bool, result: Result<Vec<Metadata>, String> },
    /// Plex's play queue after items were added to it.
    Added { uids: Vec<u64>, queue: Option<MediaContainer> },
    /// The items of the Plex play queue, to find what follows the end of the local one.
    Upcoming { items: Vec<Metadata> },
}

async fn spawn_mpv(
    app: &AppState,
    settings: &PlayerSettings,
    headers: Vec<(String, String)>,
    generation: u64,
) -> Result<(Arc<Mpv>, mpsc::UnboundedReceiver<Event>)> {
    let _spawning = app.player.spawning.lock().await;
    if !is_current(app, generation) {
        return Err(Superseded.into());
    }
    let previous = app.player.active.lock().unwrap().take();
    if let Some(old) = previous {
        let _ = old.quit().await;
        old.wait(Duration::from_secs(3)).await;
    }
    let (mpv, events) = Mpv::spawn(SpawnOptions {
        program: settings.mpv_program(),
        extra_args: split_args(&settings.extra_args),
        http_headers: headers,
    })
    .await
    .context("starting mpv (set its path in Settings → Player if it is not on PATH)")?;
    if !is_current(app, generation) {
        // A newer request arrived while this mpv started: it is not wanted.
        let _ = mpv.quit().await;
        return Err(Superseded.into());
    }
    if !settings.media_controls {
        // mpv publishes Now Playing and answers media keys itself unless told not to
        // (older mpv lacks the property).
        let _ = mpv.set_property("media-controls", "no").await;
    }
    *app.player.active.lock().unwrap() = Some(mpv.clone());
    Ok((mpv, events))
}

/// Forget the player if it is still the active one; true when it was.
fn release(app: &AppState, mpv: &Arc<Mpv>) -> bool {
    let mut active = app.player.active.lock().unwrap();
    if active.as_ref().is_some_and(|a| Arc::ptr_eq(a, mpv)) {
        *active = None;
        true
    } else {
        false
    }
}

async fn run(app: AppState, req: PlayRequest, origin: Option<Scope>, generation: u64) -> Result<()> {
    let _run = RunGuard::new(&app);
    let session = app.session().ok_or_else(|| anyhow!("Not connected to a server."))?;
    // An item found on another server of the account plays, and reports, through that server.
    let server = crate::servers::server_of(&app, &req.item).await?;
    let server_tag = req.item.server_id().filter(|id| !crate::servers::is_current(&app, Some(id))).map(str::to_string);
    // Checkpoints and saved queues are kept per server, so the other server's rating keys never mix with ours.
    let mut scope = Scope::of(&session);
    if let Some(id) = &server_tag {
        scope.server = id.clone();
    }
    let settings = app.settings().player;
    let forced = req.start_offset_ms.filter(|ms| *ms > 0).map(|ms| (req.item.rating_key().to_string(), ms));
    let queue = build_queue(&server, &req, &settings).await?;
    if !is_current(&app, generation) {
        return Err(Superseded.into());
    }

    let info = server.client_info().clone();
    let (mpv, mut events) = spawn_mpv(
        &app,
        &settings,
        vec![
            ("X-Plex-Token".into(), server.token().to_string()),
            ("X-Plex-Client-Identifier".into(), info.identifier.clone()),
            ("X-Plex-Product".into(), info.product.clone()),
        ],
        generation,
    )
    .await?;
    let (tx, mut commands) = mpsc::unbounded_channel();
    *app.player.commands.lock().unwrap() = Some(tx);

    for (i, name) in ["playlist-pos", "time-pos", "pause", "duration", "aid", "sid", "idle-active", "eof-reached"]
        .iter()
        .enumerate()
    {
        mpv.observe_property(i as u64 + 1, name).await?;
    }
    Tracker::observe(&mpv).await;
    controls::apply_saved(&app, &mpv).await;
    if !settings.skip_key.trim().is_empty() {
        let _ = mpv.bind_message(settings.skip_key.trim(), "patina-skip").await;
    }
    let keep_open = mpv.get_property("keep-open").await.unwrap_or(json!("no"));
    let (internal_tx, mut internal) = mpsc::unbounded_channel();
    let mut p = Player {
        app: app.clone(),
        server: server.clone(),
        server_tag,
        scope: Some(scope.clone()),
        origin,
        settings: settings.clone(),
        quality: req.quality.as_deref().and_then(config::quality).unwrap_or_else(|| settings.quality()),
        mpv: mpv.clone(),
        kind: queue.kind,
        live: req.live,
        play_queue_id: queue.id,
        entries: Vec::new(),
        cur: None,
        unshuffled: None,
        stop_after: false,
        sleep_item: false,
        keep_open,
        played_any: false,
        tracker: Tracker::new(controls::connection_info_of(&session, &server, &scope.server)),
        internal: internal_tx,
        finished_queue: false,
        failures_in_a_row: 0,
        recovered: None,
        initial_start: None,
        extending: false,
    };

    // Resolve stream URLs up front; items that cannot be played are dropped so
    // mpv playlist positions line up with `entries`.
    let mut start = 0;
    let mut later = Vec::new();
    for (i, item) in queue.items.iter().enumerate() {
        let media_index = crate::prefs::media_index(Some(&scope), item, if i == queue.start { req.media_index } else { None });
        if !p.live && transcoded(item, p.quality, false) {
            if i == queue.start {
                // The transcoder starts as soon as mpv opens the file.
                if let Err(e) = crate::prefs::save_auto(Some(&scope), &server, item, media_index).await {
                    tracing::debug!("could not save automatic track choice: {e:#}");
                }
            } else {
                later.push((item.clone(), media_index));
            }
        }
        let mut opts = vec![("force-media-title", item.full_title())];
        if i == queue.start {
            p.initial_start = Some((item.rating_key().to_string(), 0));
        }
        if i == queue.start
            && req.resume
        {
            // A position asked for, else a local checkpoint newer than what the server knows (a
            // connection that dropped before it was told), else the server's.
            let asked = forced.as_ref().filter(|(key, _)| key == item.rating_key()).map(|(_, ms)| *ms);
            let local = recovery::resume_position(&scope, item);
            let offset = asked.or(local).or(item.view_offset).filter(|o| *o > 0);
            if let Some(offset) = offset {
                p.initial_start = Some((item.rating_key().to_string(), offset));
                opts.push(("start", format!("{:.3}", offset as f64 / 1000.0)));
                if asked.or(local).is_some_and(|ms| item.view_offset.is_none_or(|v| (ms - v).abs() > 2000)) {
                    p.recovered = Some((item.rating_key().to_string(), offset));
                }
            }
        }
        if i == queue.start {
            start = p.entries.len();
        }
        if let Err(e) = p.insert(item.clone(), media_index, None, &opts).await {
            tracing::warn!("skipping queue item: {e}");
        }
    }
    if p.entries.is_empty() {
        let _ = mpv.quit().await;
        return Err(anyhow!("nothing in the queue could be played"));
    }
    p.save_tracks_later(later);
    mpv.set_property("playlist-pos", start as i64).await?;
    p.emit_queue();

    let mut ticker = tokio::time::interval(Duration::from_secs(10));
    ticker.tick().await;
    let mut state_ticker = tokio::time::interval(Duration::from_secs(1));

    loop {
        tokio::select! {
            ev = events.recv() => {
                let Some(ev) = ev else { break };
                if !p.on_event(ev).await {
                    break;
                }
            }
            Some(cmd) = commands.recv() => {
                p.on_command(cmd).await;
                p.emit_queue();
                p.persist_queue().await;
            }
            Some(msg) = internal.recv() => p.on_internal(msg).await,
            _ = ticker.tick() => p.tick().await,
            _ = state_ticker.tick() => p.tracker.publish(&p.app, false),
        }
    }

    // A queue played to its end is done; anything else can be offered again after a restart.
    let at_end = p.finished_queue || p.cur.as_ref().is_some_and(|c| c.reached_end) && !p.has_next();
    if at_end && controls::repeat(&app) == controls::Repeat::Off {
        let _ = recovery::clear_queue(&scope);
    } else {
        p.persist_queue().await;
    }
    if let Some(c) = p.cur.take() {
        let completed = c.reached_end;
        p.finish(&c, completed);
    }
    for session in p.entries.iter().filter_map(|e| e.transcode_session.as_ref()) {
        reporter(&app).send(server.clone(), Op::StopTranscode(session.clone()));
    }
    let ours = release(&app, &mpv);
    mpv.wait(Duration::from_secs(2)).await;
    if ours && app.player.active.lock().unwrap().is_none() {
        *app.player.commands.lock().unwrap() = None;
        app.set_now_playing(None);
        app.set_queue(None);
        controls::finished(&app);
    }
    p.refresh_after_reports();
    Ok(())
}

impl Player {
    fn reports(&self) -> bool {
        self.kind != "photo" && !self.live
    }

    fn index_of(&self, uid: u64) -> Option<usize> {
        self.entries.iter().position(|e| e.uid == uid)
    }

    fn cur_index(&self) -> Option<usize> {
        self.cur.as_ref().and_then(|c| self.index_of(c.uid))
    }

    fn has_next(&self) -> bool {
        self.cur_index().is_some_and(|i| i + 1 < self.entries.len())
    }

    /// Load an item into mpv at `index` (the end when `None`) and track it.
    async fn insert(&mut self, mut item: Metadata, media_index: usize, index: Option<usize>, opts: &[(&str, String)]) -> Result<u64> {
        item.set_server_id(self.server_tag.as_deref());
        let loaded = media_url(&self.server, &item, media_index, self.quality, self.live)?;
        let mut opts = opts.to_vec();
        if !opts.iter().any(|(k, _)| *k == "force-media-title") {
            opts.push(("force-media-title", item.full_title()));
        }
        match index {
            Some(i) if i < self.entries.len() => self.mpv.loadfile_at(&loaded.url, i, &opts).await?,
            _ => self.mpv.loadfile(&loaded.url, "append", &opts).await?,
        };
        let entry = Entry { uid: uid(&self.app), item, media_index, transcode_session: loaded.transcode_session };
        let uid = entry.uid;
        match index {
            Some(i) if i < self.entries.len() => self.entries.insert(i, entry),
            _ => self.entries.push(entry),
        }
        Ok(uid)
    }

    /// Save the automatic track choice of queued items that will be transcoded, in the background:
    /// mpv opens (and so starts transcoding) them only when it gets there.
    fn save_tracks_later(&self, items: Vec<(Metadata, usize)>) {
        let items: Vec<_> = items.into_iter().filter(|(item, _)| !self.live && transcoded(item, self.quality, false)).collect();
        if items.is_empty() {
            return;
        }
        let (scope, server) = (self.scope.clone(), self.server.clone());
        self.app.runtime().spawn(async move {
            use futures::StreamExt;
            futures::stream::iter(items)
                .for_each_concurrent(4, |(item, media_index)| {
                    let (scope, server) = (scope.clone(), server.clone());
                    async move {
                        if let Err(e) = crate::prefs::save_auto(scope.as_ref(), &server, &item, media_index).await {
                            tracing::debug!("could not save automatic track choice: {e:#}");
                        }
                    }
                })
                .await;
        });
    }

    fn emit_queue(&self) {
        self.app.set_queue(Some(QueueView {
            items: self.entries.iter().map(|e| QueueItem { uid: e.uid, item: e.item.clone() }).collect(),
            current: self.cur.as_ref().map(|c| c.uid),
            shuffled: self.unshuffled.is_some(),
            stop_after: self.stop_after,
        }));
    }

    fn publish(&mut self) {
        let pos = self.cur_index().unwrap_or(0);
        let len = self.entries.len();
        let Some(c) = self.cur.as_mut() else { return };
        c.last_ui = Instant::now();
        self.app.set_now_playing(Some(NowPlaying {
            item: c.item.clone(),
            position_ms: c.time_ms,
            duration_ms: c.duration_ms,
            paused: c.paused,
            transcoding: c.transcode_session.is_some(),
            queue_len: len,
            queue_pos: pos,
            uid: c.uid,
            ending: c.ending,
            stop_after: self.stop_after,
            live: self.live,
            local: false,
        }));
    }

    /// Tell Plex about the current state of an item. Never waits for the answer.
    fn report(&self, c: &Current, state: TimelineState) {
        if let Some(op) = timeline_op(c, state) {
            reporter(&self.app).send(self.server.clone(), op);
        }
    }

    /// Views refetch watch state once Plex has the last reports.
    fn refresh_after_reports(&self) {
        let app = self.app.clone();
        self.app.runtime().spawn(async move {
            crate::report::flush(&app, Duration::from_secs(20)).await;
            app.bump();
        });
    }

    /// Save the local position of the playing item and the queue around it. The locked,
    /// synced write runs on a blocking thread; waiting for it keeps saves in order.
    async fn checkpoint(&mut self) {
        if !self.reports() {
            return;
        }
        let (Some(scope), Some(c)) = (&self.scope, self.cur.as_mut()) else { return };
        c.checkpoint_at = Instant::now();
        if c.time_ms > 0
            && let Some(rk) = c.item.rating_key.clone()
        {
            let (scope, time, duration) = (scope.clone(), c.time_ms, c.duration_ms);
            let saved = tokio::task::spawn_blocking(move || recovery::save_checkpoint(&scope, &rk, time, duration)).await;
            if let Ok(Err(e)) = saved {
                tracing::debug!("could not save the playback position: {e:#}");
            }
        }
    }

    async fn persist_queue(&self) {
        if !self.reports() {
            return;
        }
        let (Some(scope), Some(index)) = (&self.scope, self.cur_index()) else { return };
        let Some(c) = self.cur.as_ref() else { return };
        let (range, current) = recovery::window(self.entries.len(), index);
        let queue = SavedQueue {
            account: scope.account.clone(),
            server: scope.server.clone(),
            saved_at: crate::offline::now(),
            kind: self.kind.to_string(),
            items: self.entries[range].iter().map(|e| recovery::slim(&e.item)).collect(),
            current,
            position_ms: c.time_ms,
            quality: Some(self.quality.id.to_string()),
        };
        let scope = scope.clone();
        if let Ok(Err(e)) = tokio::task::spawn_blocking(move || recovery::save_queue(&scope, queue)).await {
            tracing::debug!("could not save the queue: {e:#}");
        }
    }

    /// Handle one mpv event; false when playback is over.
    async fn on_event(&mut self, ev: Event) -> bool {
        match ev {
            Event::Shutdown => return false,
            Event::PropertyChange { name, data, .. } => match name.as_str() {
                "playlist-pos" => self.on_position(data.as_i64().unwrap_or(-1)).await,
                "time-pos" => {
                    if let Some(t) = data.as_f64() {
                        self.on_time((t * 1000.0) as i64).await;
                    }
                }
                "duration" => {
                    if let (Some(c), Some(d)) = (self.cur.as_mut(), data.as_f64()) {
                        c.duration_ms = (d * 1000.0) as i64;
                    }
                }
                "pause" => {
                    let paused = data.as_bool().unwrap_or(false);
                    if let Some(c) = self.cur.as_mut()
                        && paused != c.paused
                    {
                        c.paused = paused;
                        self.publish();
                        if self.reports()
                            && let Some(c) = self.cur.as_ref()
                        {
                            self.report(c, if paused { TimelineState::Paused } else { TimelineState::Playing });
                        }
                        self.checkpoint().await;
                        self.persist_queue().await;
                    }
                }
                "eof-reached" => {
                    // With keep-open mpv parks on the last frame instead of ending the file.
                    if data.as_bool() == Some(true)
                        && let Some(c) = self.cur.as_mut()
                    {
                        c.reached_end = true;
                        if self.stop_after {
                            let _ = self.mpv.quit().await;
                        }
                    }
                }
                "aid" | "sid" => {
                    if let Some(c) = self.cur.as_ref()
                        && self.settings.sync_streams
                        && c.transcode_session.is_none()
                        && Instant::now() > c.applying_until
                    {
                        sync_stream_choice(&self.app, &self.server, &self.mpv, c, &name, &data).await;
                    }
                }
                // Playback is over once mpv has gone idle after playing, or after every item failed.
                "idle-active" if data.as_bool() == Some(true) && (self.played_any || self.failures_in_a_row > 0) => {
                    let _ = self.mpv.quit().await;
                }
                other if Tracker::observes(other) => {
                    let urgent = self.tracker.on_property(other, &data);
                    self.tracker.publish(&self.app, urgent);
                }
                _ => {}
            },
            Event::StartFile { .. } => {
                // A new file: start its diagnostics over. Repeating one item starts a file without
                // changing the playlist position, so pick the item up here as well.
                if self.cur.is_none()
                    && let Ok(pos) = self.mpv.get_property("playlist-pos").await
                {
                    self.on_position(pos.as_i64().unwrap_or(-1)).await;
                }
                self.begin_item_state();
            }
            Event::FileLoaded => {
                self.played_any = true;
                self.failures_in_a_row = 0;
                let loaded_key = self.cur.as_ref().and_then(|c| c.item.rating_key.clone());
                if failure::current(&self.app).is_some_and(|f| f.item.rating_key != loaded_key) {
                    // Playback moved on to something else that works.
                    failure::clear(&self.app);
                }
                if let Some(c) = self.cur.as_mut() {
                    c.loaded = true;
                    if self.settings.sync_streams && c.transcode_session.is_none() {
                        if c.detail_pending {
                            c.streams_pending = true;
                        } else {
                            crate::prefs::apply_auto(&self.app, self.scope.as_ref(), &self.server, &mut c.item, c.media_index);
                            apply_plex_streams(&self.server, &self.mpv, c).await;
                        }
                    }
                }
            }
            Event::EndFile { reason, playlist_entry_id, error } => {
                // Jumping or skipping moves `playlist-pos` before the old file's
                // end-file arrives; that one ended already, not the new item.
                let other = matches!((playlist_entry_id, self.cur.as_ref().and_then(|c| c.mpv_id)), (Some(e), Some(c)) if e != c);
                if !other && let Some(mut c) = self.cur.take() {
                    let completed = reason == "eof";
                    c.reached_end |= completed;
                    if completed && !self.has_next_after(c.uid) && controls::repeat(&self.app) == controls::Repeat::Off {
                        self.finished_queue = true;
                    }
                    if reason == "error" {
                        self.on_failure(&c, error.as_deref()).await;
                    }
                    self.finish(&c, completed);
                    if completed && controls::sleep_at_item_end(&self.app) {
                        let _ = self.mpv.quit().await;
                    }
                }
            }
            Event::ClientMessage { args } => {
                if args.first().map(String::as_str) == Some("patina-skip")
                    && let Some(m) = self.cur.as_ref().and_then(|c| c.active_marker.clone())
                {
                    self.skip_marker(&m).await;
                }
            }
            _ => {}
        }
        true
    }

    fn has_next_after(&self, uid: u64) -> bool {
        self.index_of(uid).is_some_and(|i| i + 1 < self.entries.len())
    }

    /// The playing item's per-file state for the front ends: chapters from Plex and a recovered position.
    fn begin_item_state(&mut self) {
        self.tracker.new_item(self.cur.as_ref().map(|c| c.item.chapters.as_slice()).unwrap_or(&[]));
        let recovered = self.cur.as_ref().and_then(|c| self.recovered.as_ref().filter(|(key, _)| key == c.item.rating_key()).map(|(_, ms)| *ms));
        self.tracker.recovered_from(recovered);
        self.tracker.publish(&self.app, true);
    }

    /// mpv gave up on an item: tell the front end why, and what can be done.
    async fn on_failure(&mut self, c: &Current, error: Option<&str>) {
        self.failures_in_a_row += 1;
        let index = self.index_of(c.uid);
        let upcoming: Vec<Metadata> = index.map(|i| self.entries[i..].iter().map(|e| e.item.clone()).collect()).unwrap_or_default();
        let remaining = upcoming.len().saturating_sub(1);
        // Where trying again picks up: the playhead, or for a file that never started, where it was meant to start.
        let position = if c.time_ms > 0 {
            c.time_ms
        } else {
            self.initial_start.as_ref().filter(|(key, _)| key == c.item.rating_key()).map_or(0, |(_, ms)| *ms)
        };
        let request = PlayRequest {
            item: upcoming.first().cloned().unwrap_or_else(|| c.item.clone()),
            selection: if upcoming.len() > 1 { upcoming } else { Vec::new() },
            resume: true,
            media_index: Some(c.media_index),
            live: self.live,
            quality: Some(self.quality.id.to_string()),
            ..Default::default()
        };
        failure::record(
            &self.app,
            failure::Report {
                item: c.item.clone(),
                error: error.map(str::to_string),
                kind: None,
                phase: if c.loaded { Phase::Playing } else { Phase::Start },
                position_ms: position,
                media_index: c.media_index,
                quality: self.quality.id.to_string(),
                remaining,
                request,
                scope: self.origin.clone(),
            },
        );
        // Everything failing in turn (or one item failing over and over under repeat-all) ends playback.
        if self.failures_in_a_row >= self.entries.len().max(1) {
            let _ = self.mpv.quit().await;
        }
    }

    async fn on_position(&mut self, pos: i64) {
        let uid = (pos >= 0).then(|| self.entries.get(pos as usize).map(|e| e.uid)).flatten();
        if self.cur.as_ref().map(|c| c.uid) == uid {
            return;
        }
        if let Some(c) = self.cur.take() {
            self.finish(&c, false);
        }
        if self.stop_after {
            self.set_stop_after(false).await;
        }
        let Some(index) = uid.and_then(|u| self.index_of(u)) else { return };
        let e = &self.entries[index];
        let mut c = begin(&e.item, e.uid, e.media_index, e.transcode_session.clone());
        c.mpv_id = self.mpv.get_property(&format!("playlist/{pos}/id")).await.ok().and_then(|v| v.as_i64());
        if c.detail_pending {
            // Queue entries lack markers and sometimes streams; fetch the full item without holding up playback.
            let (server, tx, key, uid) = (self.server.clone(), self.internal.clone(), c.item.rating_key().to_string(), c.uid);
            self.app.runtime().spawn(async move {
                let item = server.metadata(&key, MetadataOptions::playback()).await.ok().flatten();
                let _ = tx.send(Internal::Detail { uid, item });
            });
        }
        self.cur = Some(c);
        self.begin_item_state();
        self.publish();
        self.emit_queue();
        if self.reports()
            && let Some(c) = self.cur.as_ref()
        {
            self.report(c, TimelineState::Playing);
        }
        self.persist_queue().await;
        if index + 1 == self.entries.len() {
            self.extend_from_plex();
        }
    }

    async fn on_time(&mut self, t: i64) {
        let next_title = self.cur_index().and_then(|i| self.entries.get(i + 1)).map(|e| e.item.full_title());
        let video = self.kind == "video" && !self.live;
        self.tracker.on_time(t);
        // Repeating one item restarts the file without ending it: when the position jumps from
        // near the end back to the start, the pass that just finished counts as watched.
        let wrapped = controls::repeat(&self.app) == controls::Repeat::One
            && !self.stop_after
            && self.cur.as_ref().is_some_and(|c| c.duration_ms > 0 && c.time_ms >= c.duration_ms - 10_000 && t < 15_000);
        if wrapped && let Some(c) = self.cur.take() {
            self.finish(&c, true);
            self.cur = Some(Current { time_ms: 0, reached_end: false, prompted_marker: None, active_marker: None, ending: false, ..c });
            if let Some(c) = self.cur.as_ref() {
                self.report(c, TimelineState::Playing);
            }
        }
        let Some(c) = self.cur.as_mut() else { return };
        c.time_ms = t;
        let in_credits = c
            .item
            .markers
            .iter()
            .any(|m| m.kind.as_deref() == Some("credits") && m.is_final && m.start_time_offset.is_some_and(|s| s <= t));
        let near_end = c.duration_ms > 0 && c.duration_ms - t < 30_000;
        let ending = next_title.is_some() && video && (in_credits || near_end);
        let changed = ending != c.ending;
        c.ending = ending;
        let checkpoint_due = c.checkpoint_at.elapsed() >= Duration::from_secs(5);
        if changed
            && !self.stop_after
            && let Some(title) = next_title.filter(|_| ending)
        {
            let _ = self.mpv.show_text(&format!("Up next: {title}"), 4000).await;
        }
        self.handle_markers().await;
        let stale = self.cur.as_ref().is_some_and(|c| c.last_ui.elapsed() >= Duration::from_millis(900));
        if changed || stale {
            self.publish();
        }
        if checkpoint_due {
            self.checkpoint().await;
        }
    }

    async fn tick(&mut self) {
        let Some(c) = self.cur.as_ref() else { return };
        if self.reports() {
            self.report(c, if c.paused { TimelineState::Paused } else { TimelineState::Playing });
        }
        if let Some(session) = &c.transcode_session {
            reporter(&self.app).send(self.server.clone(), Op::PingTranscode(session.clone()));
        }
        self.persist_queue().await;
    }

    /// An item ended (or was left). Never waits for Plex: the reports go to the worker.
    fn finish(&self, c: &Current, completed: bool) {
        if !self.reports() {
            return;
        }
        let progress = if c.duration_ms > 0 { c.time_ms as f64 / c.duration_ms as f64 } else { 0.0 };
        let watched = completed || c.reached_end || progress >= self.settings.watched_threshold;
        let time_ms = if watched && c.duration_ms > 0 { c.duration_ms } else { c.time_ms };
        if let Some(op) = timeline_at(c, TimelineState::Stopped, time_ms) {
            reporter(&self.app).send(self.server.clone(), op);
        }
        if watched && let Some(rk) = c.item.rating_key.as_deref() {
            reporter(&self.app).send(self.server.clone(), Op::Scrobble { rating_key: rk.to_string() });
        }
        if let (Some(scope), Some(rk)) = (&self.scope, c.item.rating_key.as_deref()) {
            let saved = if watched { recovery::clear_checkpoint(scope, rk) } else { recovery::save_checkpoint(scope, rk, c.time_ms, c.duration_ms) };
            if let Err(e) = saved {
                tracing::debug!("could not update the playback position: {e:#}");
            }
        }
        self.refresh_after_reports();
    }

    async fn handle_markers(&mut self) {
        let settings = &self.settings;
        let Some(c) = self.cur.as_mut() else { return };
        let t = c.time_ms;
        let marker = c
            .item
            .markers
            .iter()
            .find(|m| {
                matches!(m.kind.as_deref(), Some("intro" | "credits"))
                    && m.start_time_offset.unwrap_or(i64::MAX) <= t
                    && t < m.end_time_offset.unwrap_or(0) - 1000
            })
            .cloned();
        c.active_marker = marker.clone();
        let Some(m) = marker else { return };
        let key = marker_key(&m);
        if c.prompted_marker.as_ref() == Some(&key) {
            return;
        }
        c.prompted_marker = Some(key);
        let is_intro = m.kind.as_deref() == Some("intro");
        let auto = if is_intro { settings.auto_skip_intro } else { settings.auto_skip_credits };
        if auto {
            self.skip_marker(&m).await;
        } else {
            let what = if is_intro { "intro" } else { "credits" };
            let key = settings.skip_key.trim().to_string();
            let _ = self.mpv.show_text(&format!("Press {key} to skip {what}"), 5000).await;
        }
    }

    async fn skip_marker(&mut self, m: &Marker) {
        let is_credits = m.kind.as_deref() == Some("credits");
        let has_next = self.has_next();
        let Some(c) = self.cur.as_mut() else { return };
        c.active_marker = None;
        if is_credits && m.is_final && (has_next || self.stop_after) {
            c.reached_end = true;
            if self.stop_after {
                let _ = self.mpv.quit().await;
            } else {
                let _ = self.mpv.show_text("Next episode", 1500).await;
                let _ = self.mpv.playlist_next().await;
            }
            return;
        }
        if let Some(end) = m.end_time_offset {
            let _ = self.mpv.seek_absolute(end as f64 / 1000.0).await;
            let _ = self.mpv.show_text(if is_credits { "Skipped credits" } else { "Skipped intro" }, 1500).await;
        }
    }

    async fn set_stop_after(&mut self, on: bool) {
        self.stop_after = on;
        controls::set_stop_after(&self.app, on);
        if !on {
            self.sleep_item = false;
        }
        let value = if on { json!("always") } else { self.keep_open.clone() };
        let _ = self.mpv.set_property("keep-open", value).await;
        // Stopping after this item beats repeating it.
        controls::apply_repeat(&self.mpv, controls::repeat(&self.app), on).await;
        if on {
            let _ = self.mpv.show_text("Stopping after this", 1500).await;
        }
        self.publish();
        self.tracker.publish(&self.app, true);
    }

    /// Big and endless queues (radio) arrive in windows; fetch what follows.
    fn extend_from_plex(&mut self) {
        let Some(id) = self.play_queue_id else { return };
        if self.extending {
            return;
        }
        self.extending = true;
        let (server, tx) = (self.server.clone(), self.internal.clone());
        self.app.runtime().spawn(async move {
            let items = server.play_queue(id, Some(50)).await.map(|mc| mc.metadata).unwrap_or_default();
            let _ = tx.send(Internal::Upcoming { items });
        });
    }

    async fn on_internal(&mut self, msg: Internal) {
        match msg {
            Internal::Detail { uid, item } => {
                let Some(c) = self.cur.as_mut().filter(|c| c.uid == uid) else { return };
                c.detail_pending = false;
                if let Some(mut full) = item {
                    full.play_queue_item_id = c.item.play_queue_item_id;
                    // The server's answer carries no Patina server tag; keep the one the entry had.
                    full.set_server_id(self.server_tag.as_deref());
                    if c.duration_ms == 0 {
                        c.duration_ms = full.duration.unwrap_or(0);
                    }
                    self.tracker.set_plex_chapters(&full.chapters);
                    c.item = full;
                }
                if c.streams_pending && c.loaded {
                    c.streams_pending = false;
                    crate::prefs::apply_auto(&self.app, self.scope.as_ref(), &self.server, &mut c.item, c.media_index);
                    apply_plex_streams(&self.server, &self.mpv, c).await;
                }
                self.publish();
            }
            Internal::Leaves { source, next, result } => {
                let added = match result {
                    Ok(items) => self.add_items(source, items, next).await,
                    Err(e) => Err(anyhow!(e)),
                };
                if let Err(e) = added {
                    self.app.error(format!("Could not change the queue: {e:#}"));
                }
                self.emit_queue();
                self.persist_queue().await;
            }
            Internal::Added { uids, queue } => {
                let Some(mc) = queue else { return };
                let mut known: Vec<i64> = self.entries.iter().filter_map(|e| e.item.play_queue_item_id).collect();
                for uid in &uids {
                    let Some(i) = self.index_of(*uid) else { continue };
                    let rk = self.entries[i].item.rating_key.clone();
                    let found = mc.metadata.iter().find(|m| m.rating_key == rk && m.play_queue_item_id.is_some_and(|pid| !known.contains(&pid)));
                    if let Some(pid) = found.and_then(|m| m.play_queue_item_id) {
                        self.entries[i].item.play_queue_item_id = Some(pid);
                        known.push(pid);
                    }
                }
            }
            Internal::Upcoming { items } => {
                self.extending = false;
                let known: Vec<i64> = self.entries.iter().filter_map(|e| e.item.play_queue_item_id).collect();
                let Some(last) = known.last().copied() else { return };
                let Some(after) = items.iter().position(|m| m.play_queue_item_id == Some(last)) else { return };
                let fresh: Vec<Metadata> =
                    items[after + 1..].iter().filter(|m| m.play_queue_item_id.is_some_and(|id| !known.contains(&id))).cloned().collect();
                let mut later = Vec::new();
                for item in fresh {
                    let media_index = crate::prefs::media_index(self.scope.as_ref(), &item, None);
                    later.push((item.clone(), media_index));
                    if let Err(e) = self.insert(item, media_index, None, &[]).await {
                        tracing::debug!("could not extend queue: {e}");
                    }
                }
                self.save_tracks_later(later);
                self.emit_queue();
            }
        }
    }

    async fn on_command(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Queue(cmd) => {
                if let Err(e) = self.on_queue_command(cmd).await {
                    self.app.error(format!("Could not change the queue: {e:#}"));
                }
            }
            Cmd::Tune(cmd) => {
                if let Err(e) = controls::apply(&self.app, &self.mpv, cmd).await {
                    self.app.error(format!("{e:#}"));
                }
                // The sleep timer's "end of item" is "stop after this".
                let at_end = controls::sleep_at_item_end(&self.app);
                if at_end && !self.stop_after {
                    self.set_stop_after(true).await;
                } else if !at_end && self.sleep_item && self.stop_after {
                    self.set_stop_after(false).await;
                }
                self.sleep_item = at_end;
            }
        }
        self.tracker.publish(&self.app, true);
    }

    async fn on_queue_command(&mut self, cmd: QueueCommand) -> Result<()> {
        match cmd {
            QueueCommand::Add { item, next } => {
                // Tags are relative to the connected server, which may have changed since the
                // player started: compare where the item and the player actually are.
                if crate::prefs::scope_for(&self.app, &item) != self.scope {
                    return Err(anyhow!("A queue plays from one server; “{}” is on another.", item.title()));
                }
                if item.is_playable() {
                    let items = vec![(*item).clone()];
                    self.add_items(*item, items, next).await?;
                } else {
                    // A container's items come from the server; wait for them off the loop.
                    let (server, tx) = (self.server.clone(), self.internal.clone());
                    self.app.runtime().spawn(async move {
                        let result = leaves(&server, &item).await.map_err(|e| format!("{e:#}"));
                        let _ = tx.send(Internal::Leaves { source: *item, next, result });
                    });
                }
            }
            QueueCommand::Remove { uid } => {
                let Some(i) = self.index_of(uid) else { return Ok(()) };
                self.mpv.playlist_remove(i).await?;
                let e = self.entries.remove(i);
                if let Some(s) = &e.transcode_session {
                    reporter(&self.app).send(self.server.clone(), Op::StopTranscode(s.clone()));
                }
                if let (Some(queue), Some(item)) = (self.play_queue_id, e.item.play_queue_item_id) {
                    reporter(&self.app).send(self.server.clone(), Op::PlayQueue(QueueOp::Remove { queue, item }));
                }
                if let Some(order) = self.unshuffled.as_mut() {
                    order.retain(|u| *u != uid);
                }
            }
            QueueCommand::Move { uid, before } => {
                let Some(from) = self.index_of(uid) else { return Ok(()) };
                let to = before.and_then(|b| self.index_of(b)).unwrap_or(self.entries.len());
                self.move_entry(from, to).await?;
                let now = self.index_of(uid).unwrap_or(0);
                let after = now.checked_sub(1).and_then(|i| self.entries[i].item.play_queue_item_id);
                if let (Some(queue), Some(item)) = (self.play_queue_id, self.entries[now].item.play_queue_item_id) {
                    reporter(&self.app).send(self.server.clone(), Op::PlayQueue(QueueOp::Move { queue, item, after }));
                }
            }
            QueueCommand::Jump { uid } => {
                if let Some(i) = self.index_of(uid) {
                    self.mpv.set_property("playlist-pos", i as i64).await?;
                }
            }
            QueueCommand::Shuffle { on } => self.shuffle(on).await?,
            QueueCommand::StopAfter { on } => self.set_stop_after(on).await,
        }
        Ok(())
    }

    /// Queue `items` (what `source` stands for) in mpv, and mirror them to the Plex queue in the background.
    async fn add_items(&mut self, source: Metadata, items: Vec<Metadata>, next: bool) -> Result<()> {
        if items.is_empty() {
            return Err(anyhow!("nothing playable in “{}”", source.title()));
        }
        let first = if next { self.cur_index().map(|i| i + 1) } else { None };
        let mut added = Vec::new();
        let mut later = Vec::new();
        for it in items {
            let media_index = crate::prefs::media_index(self.scope.as_ref(), &it, None);
            later.push((it.clone(), media_index));
            // Count only items that went in, so one failure doesn't leave a gap in the order.
            match self.insert(it, media_index, first.map(|i| i + added.len()), &[]).await {
                Ok(uid) => added.push(uid),
                Err(e) => tracing::warn!("could not queue item: {e}"),
            }
        }
        self.save_tracks_later(later);
        // Keep the Plex queue in step so other apps (and later edits) agree; its answer
        // tells us the new entries' ids, which arrives as `Internal::Added`.
        if let Some(id) = self.play_queue_id {
            let uri = match source.kind() {
                "playlist" => self.server.library_uri(&format!("/playlists/{}/items", source.rating_key())),
                _ => self.server.item_uri(&[source.rating_key()]),
            };
            let (server, tx, uids) = (self.server.clone(), self.internal.clone(), added.clone());
            self.app.runtime().spawn(async move {
                let queue = server.add_to_play_queue(id, &uri, next).await.ok();
                let _ = tx.send(Internal::Added { uids, queue });
            });
        }
        if let Some(order) = self.unshuffled.as_mut() {
            order.extend(&added);
        }
        let what = if added.len() == 1 { "1 item".to_string() } else { format!("{} items", added.len()) };
        self.app.toast(if next { format!("Playing {what} next") } else { format!("Added {what} to the queue") });
        Ok(())
    }

    /// Move entry `from` before entry `to` (or to the end), in mpv and locally.
    async fn move_entry(&mut self, from: usize, to: usize) -> Result<()> {
        if from == to || from + 1 == to {
            return Ok(());
        }
        self.mpv.playlist_move(from, to).await?;
        let e = self.entries.remove(from);
        let dest = if from < to { to - 1 } else { to };
        self.entries.insert(dest.min(self.entries.len()), e);
        Ok(())
    }

    /// Put the entries after the current one into `order`.
    async fn reorder_upcoming(&mut self, order: &[u64]) -> Result<()> {
        let base = self.cur_index().map(|i| i + 1).unwrap_or(0);
        for (k, uid) in order.iter().enumerate() {
            let Some(i) = self.index_of(*uid) else { continue };
            if i >= base && i != base + k {
                self.move_entry(i, base + k).await?;
            }
        }
        Ok(())
    }

    async fn shuffle(&mut self, on: bool) -> Result<()> {
        let base = self.cur_index().map(|i| i + 1).unwrap_or(0);
        if on {
            if self.unshuffled.is_none() {
                self.unshuffled = Some(self.entries.iter().map(|e| e.uid).collect());
            }
            let mut upcoming: Vec<u64> = self.entries[base.min(self.entries.len())..].iter().map(|e| e.uid).collect();
            fastrand::shuffle(&mut upcoming);
            self.reorder_upcoming(&upcoming).await?;
            if let Some(queue) = self.play_queue_id {
                reporter(&self.app).send(self.server.clone(), Op::PlayQueue(QueueOp::Shuffle { queue }));
            }
        } else if let Some(order) = self.unshuffled.take() {
            let upcoming: Vec<u64> = self.entries[base.min(self.entries.len())..].iter().map(|e| e.uid).collect();
            let restored: Vec<u64> = order.into_iter().filter(|u| upcoming.contains(u)).collect();
            self.reorder_upcoming(&restored).await?;
            if let Some(queue) = self.play_queue_id {
                reporter(&self.app).send(self.server.clone(), Op::PlayQueue(QueueOp::Unshuffle { queue }));
            }
        }
        Ok(())
    }
}

/// The state of an item as it starts: from the queue entry alone, since the full item is fetched afterwards.
fn begin(item: &Metadata, uid: u64, media_index: usize, transcode_session: Option<String>) -> Current {
    Current {
        uid,
        duration_ms: item.duration.unwrap_or(0),
        detail_pending: item.rating_key.is_some() && item.kind() != "photo",
        item: item.clone(),
        media_index,
        time_ms: 0,
        paused: false,
        reached_end: false,
        transcode_session,
        applying_until: Instant::now() + Duration::from_secs(3),
        sidecars: HashMap::new(),
        active_marker: None,
        prompted_marker: None,
        ending: false,
        last_ui: Instant::now() - Duration::from_secs(5),
        mpv_id: None,
        loaded: false,
        streams_pending: false,
        checkpoint_at: Instant::now(),
    }
}

fn timeline_op(c: &Current, state: TimelineState) -> Option<Op> {
    timeline_at(c, state, c.time_ms)
}

fn timeline_at(c: &Current, state: TimelineState, time_ms: i64) -> Option<Op> {
    let (rk, key) = (c.item.rating_key.clone()?, c.item.key.clone()?);
    Some(Op::Timeline(TimelineUpdate {
        rating_key: rk,
        key,
        state,
        time_ms,
        duration_ms: c.duration_ms,
        play_queue_item_id: c.item.play_queue_item_id,
        session: c.transcode_session.clone(),
    }))
}

fn tracks(list: &Value) -> Vec<&Value> {
    list.as_array().map(|a| a.iter().collect()).unwrap_or_default()
}

/// Select mpv tracks matching the streams chosen in Plex, and add sidecar subtitles.
async fn apply_plex_streams(server: &PlexServer, mpv: &Mpv, c: &mut Current) {
    c.applying_until = Instant::now() + Duration::from_secs(3);
    let Some(part) = c.part().cloned() else { return };
    let Ok(list) = mpv.get_property("track-list").await else { return };
    let find = |kind: &str, ff_index: i64| {
        tracks(&list)
            .into_iter()
            .find(|t| t["type"] == kind && t["ff-index"].as_i64() == Some(ff_index) && t["external"] != true)
            .and_then(|t| t["id"].as_i64())
    };

    if let Some(audio) = part.audio_streams().find(|s| s.selected)
        && let Some(id) = audio.index.and_then(|i| find("audio", i))
    {
        let _ = mpv.set_property("aid", id).await;
    }

    let selected_sub = part.subtitle_streams().find(|s| s.selected).cloned();
    for s in part.subtitle_streams().filter(|s| s.is_external()) {
        let (Some(key), Some(id)) = (s.key.as_deref(), s.id) else { continue };
        let Ok(url) = server.url(key) else { continue };
        let url = url.to_string();
        let flag = if selected_sub.as_ref().and_then(|x| x.id) == Some(id) { "select" } else { "auto" };
        let lang = s.language_code.clone().unwrap_or_default();
        if mpv.sub_add(&url, flag, &s.short_label(), &lang).await.is_ok() {
            c.sidecars.insert(url, id);
        }
    }
    match &selected_sub {
        Some(s) if !s.is_external() => {
            if let Some(id) = s.index.and_then(|i| find("sub", i)) {
                let _ = mpv.set_property("sid", id).await;
            }
        }
        Some(_) => {}
        None => {
            let _ = mpv.set_property("sid", "no").await;
        }
    }
    c.applying_until = Instant::now() + Duration::from_millis(1500);
}

/// Save a track choice made in mpv back to Plex so other apps agree.
async fn sync_stream_choice(app: &AppState, server: &PlexServer, mpv: &Mpv, c: &Current, prop: &str, data: &Value) {
    let Some(part) = c.part() else { return };
    let Some(part_id) = part.id else { return };
    let disabled = data == &Value::Bool(false) || data.as_str() == Some("no");
    let stream_id = if disabled {
        (prop == "sid").then_some(0)
    } else {
        let Some(track_id) = data.as_i64() else { return };
        let Ok(list) = mpv.get_property("track-list").await else { return };
        let kind = if prop == "aid" { "audio" } else { "sub" };
        let Some(track) = tracks(&list).into_iter().find(|t| t["type"] == kind && t["id"].as_i64() == Some(track_id)) else {
            return;
        };
        if track["external"] == true {
            track["external-filename"].as_str().and_then(|f| c.sidecars.get(f).copied())
        } else {
            let wanted = if prop == "aid" { stream_type::AUDIO } else { stream_type::SUBTITLE };
            let ff = track["ff-index"].as_i64();
            part.streams.iter().find(|s| s.stream_type == Some(wanted) && s.index == ff && ff.is_some()).and_then(|s| s.id)
        }
    };
    let Some(stream_id) = stream_id else { return };
    let (audio, subtitle) = if prop == "aid" { (Some(stream_id), None) } else { (None, Some(stream_id)) };
    reporter(app).send(server.clone(), Op::Streams { part_id, audio, subtitle });
}

// Offline playback -----------------------------------------------------------

/// Play downloaded files with local checkpoints; the outbox reconciles them when connected.
pub fn play_files(app: AppState, files: Vec<crate::downloads::Download>) {
    failure::clear(&app);
    let generation = next_generation(&app);
    app.clone().spawn(async move {
        if let Err(e) = run_files(app.clone(), files, generation).await {
            if superseded(&e) || !is_current(&app, generation) {
                tracing::debug!("offline playback launch abandoned: {e:#}");
                return;
            }
            app.error(format!("Playback failed: {e:#}"));
            app.set_now_playing(None);
        }
    });
}

async fn run_files(app: AppState, files: Vec<crate::downloads::Download>, generation: u64) -> Result<()> {
    let _run = RunGuard::new(&app);
    let settings = app.settings().player;
    let (mpv, mut events) = spawn_mpv(&app, &settings, Vec::new(), generation).await?;
    *app.player.commands.lock().unwrap() = None;
    for (i, name) in ["playlist-pos", "time-pos", "pause", "duration", "idle-active"].iter().enumerate() {
        mpv.observe_property(i as u64 + 1, name).await?;
    }
    Tracker::observe(&mpv).await;
    controls::apply_saved(&app, &mpv).await;
    let mut tracker = Tracker::new(ConnectionInfo::offline());
    for download in &files {
        let path = download.file.as_deref().ok_or_else(|| anyhow!("Downloaded file is missing"))?;
        mpv.loadfile(path, "append", &[("force-media-title", download.item.full_title()),
            ("start", format!("{:.3}", crate::offline::position(download) as f64 / 1000.0))]).await?;
    }
    mpv.set_property("playlist-pos", 0).await?;

    let mut np: Option<NowPlaying> = None;
    let mut last_ui = Instant::now();
    let mut played_any = false;
    let mut checkpoint = Instant::now();
    let mut current_entry_id = None;
    let save = |np: &Option<NowPlaying>, completed: bool| {
        if let Some(n) = np && let Some(d) = files.get(n.queue_pos)
            && let Err(e) = crate::offline::record(d, n.position_ms, n.duration_ms, completed, settings.watched_threshold) {
            app.error(format!("Could not save offline progress: {e:#}"));
        }
    };
    while let Some(ev) = events.recv().await {
        match ev {
            Event::Shutdown => { save(&np, false); break; },
            Event::FileLoaded => played_any = true,
            Event::StartFile { .. } => {
                tracker.new_item(&[]);
                tracker.publish(&app, true);
            }
            Event::EndFile { reason, playlist_entry_id, .. } => {
                // A skip can publish the new playlist position before the old entry ends.
                let stale = matches!((playlist_entry_id, current_entry_id), (Some(ended), Some(current)) if ended != current);
                if !stale {
                    save(&np, reason == "eof");
                    np = None;
                    current_entry_id = None;
                    if reason == "eof" && controls::sleep_at_item_end(&app) {
                        let _ = mpv.quit().await;
                    }
                }
            },
            Event::PropertyChange { name, data, .. } => {
                match name.as_str() {
                    "playlist-pos" => {
                        save(&np, false);
                        let pos = data.as_i64().unwrap_or(-1);
                        current_entry_id = if pos >= 0 {
                            mpv.get_property(&format!("playlist/{pos}/id")).await.ok().and_then(|v| v.as_i64())
                        } else { None };
                        np = (pos >= 0).then(|| files.get(pos as usize)).flatten().map(|d| NowPlaying {
                            item: d.item.clone(),
                            position_ms: crate::offline::position(d),
                            duration_ms: d.item.duration.unwrap_or(0),
                            paused: false,
                            transcoding: false,
                            queue_len: files.len(),
                            queue_pos: pos as usize,
                            uid: 0,
                            ending: false,
                            stop_after: false,
                            live: false,
                            local: true,
                        });
                    }
                    "time-pos" => {
                        if let (Some(n), Some(t)) = (np.as_mut(), data.as_f64()) {
                            n.position_ms = (t * 1000.0) as i64;
                            tracker.on_time(n.position_ms);
                        }
                        tracker.publish(&app, false);
                        if last_ui.elapsed() < Duration::from_millis(900) {
                            continue;
                        }
                    }
                    "duration" => {
                        if let (Some(n), Some(d)) = (np.as_mut(), data.as_f64()) {
                            n.duration_ms = (d * 1000.0) as i64;
                        }
                    }
                    "pause" => {
                        if let Some(n) = np.as_mut() {
                            n.paused = data.as_bool().unwrap_or(false);
                        }
                    }
                    "idle-active" if data.as_bool() == Some(true) && played_any => {
                        let _ = mpv.quit().await;
                    }
                    other if Tracker::observes(other) => {
                        let urgent = tracker.on_property(other, &data);
                        tracker.publish(&app, urgent);
                        continue;
                    }
                    _ => continue,
                }
                if checkpoint.elapsed() >= Duration::from_secs(5) || name == "pause" {
                    save(&np, false);
                    checkpoint = Instant::now();
                }
                last_ui = Instant::now();
                app.set_now_playing(np.clone());
            }
            _ => {}
        }
    }
    save(&np, false);
    let ours = release(&app, &mpv);
    mpv.wait(Duration::from_secs(2)).await;
    if ours && app.player.active.lock().unwrap().is_none() {
        app.set_now_playing(None);
        controls::finished(&app);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::split_args;

    #[test]
    fn splits_quoted_args() {
        assert_eq!(split_args(r#"--fs --title="a b" 'x y'"#), vec!["--fs", "--title=a b", "x y"]);
        assert!(split_args("  ").is_empty());
    }
}
