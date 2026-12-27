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
use crate::state::{AppState, NowPlaying, QueueItem, QueueView, SkipMarker};

mod edit;
mod events;
mod files;
static VIDEO_VIEW: std::sync::OnceLock<()> = std::sync::OnceLock::new();
pub fn enable_video_view() {
    let _ = VIDEO_VIEW.set(());
}
fn has_surface() -> bool {
    VIDEO_VIEW.get().is_some()
}
pub fn integrated(app: &AppState) -> bool {
    app.player.active.lock().unwrap().as_ref().is_some_and(|m| m.surface.is_some())
}
pub fn frame(app: &AppState) -> Option<(u32, u32, Vec<u8>)> {
    let active = app.player.active.lock().ok()?;
    let frame = active.as_ref()?.surface.as_ref()?.take()?;
    Some((patina_mpv::embedded::WIDTH, patina_mpv::embedded::HEIGHT, frame))
}

/// mpv EDL lengths are in UTF-8 bytes. Escape separators even in local filenames.
pub fn join_parts(paths: &[String]) -> String {
    if let [only] = paths {
        return only.clone();
    }
    format!("edl://{}", paths.iter().map(|s| format!("%{}%{}", s.len(), s)).collect::<Vec<_>>().join(";"))
}
mod media;
mod queue;
mod run;

use media::*;
use queue::*;
use run::*;

pub use files::play_files;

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
    SkipMarker,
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

/// Skip the intro or credits being played (see [`NowPlaying::marker`]).
pub fn skip_marker(app: &AppState) {
    let sender = app.player.commands.lock().unwrap().clone().filter(|tx| !tx.is_closed());
    if let Some(tx) = sender {
        let _ = tx.send(Cmd::SkipMarker);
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

/// Fixed commands shared by the integrated and external players.
#[derive(Clone, Copy)]
pub enum Adjustment {
    Audio,
    Subtitle,
    Delay(f64),
    Scale(f64),
    Contrast,
    Stats,
    Floating,
}

pub fn adjust(app: &AppState, action: Adjustment) {
    let Some(mpv) = app.player.active.lock().unwrap().clone() else { return };
    let host = app.clone();
    app.spawn(async move {
        let args = match action {
            Adjustment::Audio => vec![json!("cycle"), json!("aid")],
            Adjustment::Subtitle => vec![json!("cycle"), json!("sid")],
            Adjustment::Delay(n) => vec![json!("add"), json!("sub-delay"), json!(n)],
            Adjustment::Scale(n) => vec![json!("add"), json!("sub-scale"), json!(n)],
            Adjustment::Contrast => vec![json!("cycle-values"), json!("sub-color"), json!("#FFFF00"), json!("#FFFFFF")],
            Adjustment::Stats => vec![json!("script-binding"), json!("stats/display-stats-toggle")],
            Adjustment::Floating => {
                let on = mpv.get_property("ontop").await.ok().and_then(|v| v.as_bool()).unwrap_or(false);
                let _ = mpv.set_property("border", on).await;
                let _ = mpv.set_property("window-scale", if on { 1.0 } else { 0.35 }).await;
                vec![json!("cycle"), json!("ontop")]
            }
        };
        if let Err(e) = mpv.command(args).await {
            host.error(e);
        }
    });
}

pub fn speed_key(scope: &Scope, item: &Metadata) -> Option<String> {
    Some(crate::offline::digest(&format!("{}:{}:{}", scope.account, scope.server, item.grandparent_rating_key.as_ref()?)))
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
