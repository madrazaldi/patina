//! Player controls beyond transport (volume, speed, chapters, repeat, a sleep
//! timer) and the live diagnostics shown beside them (buffering, hardware
//! decoding, dropped frames, connection type).
//!
//! The controls act on mpv directly. What the front ends show arrives as one
//! [`PlaybackState`] event, emitted when something changes (diagnostics at
//! most once a second). The state is also kept here, for front ends that open
//! while something is already playing.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use patina_mpv::Mpv;
use patina_plex::{Chapter, PlexServer};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::state::{AppState, CoreEvent, Session};

/// What happens when the queue or item ends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Repeat {
    #[default]
    Off,
    One,
    All,
}

impl Repeat {
    /// Off, then the whole queue, then the item, then off again.
    pub fn next(self) -> Self {
        match self {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Repeat::Off => "off",
            Repeat::One => "repeat one",
            Repeat::All => "repeat all",
        }
    }
}

/// Sleep timer presets cycled through by [`Tune::CycleSleep`], in minutes.
pub const SLEEP_PRESETS: [u32; 5] = [15, 30, 45, 60, 90];

/// A change to the running player.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Tune {
    /// Volume in percent (0 to 130).
    Volume { value: f64 },
    VolumeBy { delta: f64 },
    /// Mute, unmute, or toggle with `None`.
    Mute { on: Option<bool> },
    /// Playback speed (0.25 to 4).
    Speed { value: f64 },
    SpeedBy { delta: f64 },
    Repeat { mode: Repeat },
    CycleRepeat,
    /// Jump to a chapter by index.
    Chapter { index: usize },
    ChapterBy { delta: i64 },
    SleepOff,
    SleepMinutes { minutes: u32 },
    SleepEndOfItem,
    /// Off, then each of [`SLEEP_PRESETS`], then the end of the item, then off.
    CycleSleep,
    /// Play this audio track, by its id in [`PlaybackState::tracks`].
    Audio { id: i64 },
    /// Show this subtitle track; `None` turns subtitles off.
    Subtitle { id: Option<i64> },
    /// Seconds subtitles are shown later (or, negative, earlier).
    SubtitleDelay { seconds: f64 },
    AudioDelay { seconds: f64 },
    /// Subtitle size in percent of normal, for this playback.
    SubtitleScale { percent: u32 },
    /// Apply the subtitle style in the settings again after it changed.
    SubtitleStyle,
    /// mpv's own statistics overlay (external mpv only).
    Stats,
    /// Start the episodes of this show at the current speed from now on.
    RememberSpeed,
    /// End the intermission or the countdown to the next episode.
    Continue,
    /// Switch to the copy that was suggested because playback kept stopping.
    AcceptAdvice,
    DismissAdvice,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterView {
    pub title: String,
    pub time_ms: i64,
}

/// How the server is reached.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionInfo {
    /// `local`, `remote`, `relay` or `offline` (a downloaded file).
    pub kind: String,
    pub address: Option<String>,
}

impl ConnectionInfo {
    pub fn offline() -> Self {
        Self { kind: "offline".into(), address: None }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostics {
    /// Playback is stalled waiting for data.
    pub buffering: bool,
    /// How full the buffer is while stalled, in percent.
    pub buffer_percent: Option<i64>,
    /// Seconds of media ahead of the playhead that are already buffered.
    pub buffered_secs: Option<f64>,
    /// The hardware decoder in use; `no` is software decoding, `None` is unknown (or audio only).
    pub hwdec: Option<String>,
    /// Frames the video output dropped.
    pub dropped_frames: i64,
    /// Frames the decoder dropped.
    pub decoder_dropped_frames: i64,
    pub connection: Option<ConnectionInfo>,
    /// Where playback restarted from a local checkpoint after the connection failed, if it did.
    pub recovered_from_ms: Option<i64>,
    /// "1920×1080".
    pub video_size: Option<String>,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub fps: Option<f64>,
    /// Kilobits per second right now.
    pub video_kbps: Option<i64>,
    pub audio_kbps: Option<i64>,
    /// HDR transfer function when the picture is HDR ("pq", "hlg").
    pub hdr: Option<String>,
    /// Times playback stopped to buffer in this item.
    pub stalls: u32,
}

/// An audio or subtitle track of the playing file.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackView {
    pub id: i64,
    /// `audio` or `sub`.
    pub kind: String,
    pub label: String,
    pub selected: bool,
}

/// Playback waits before the next episode.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pause {
    /// `upNext` (a countdown) or `intermission`.
    pub kind: String,
    /// What plays next.
    pub title: String,
    /// When it goes on by itself (ms since the epoch); `None` waits for you.
    pub until_ms: Option<i64>,
}

/// Something better to play, offered when this copy keeps stopping to buffer.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Advice {
    pub title: String,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SleepState {
    /// `minutes` or `endOfItem`.
    pub mode: String,
    /// When the timer ends, in milliseconds since the epoch (`minutes` only).
    pub ends_at_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackState {
    /// Percent; mpv allows up to 130.
    pub volume: f64,
    pub muted: bool,
    pub speed: f64,
    pub repeat: Repeat,
    pub sleep: Option<SleepState>,
    pub chapters: Vec<ChapterView>,
    /// Index into `chapters` of the playing chapter.
    pub chapter: Option<usize>,
    pub diagnostics: Diagnostics,
    pub tracks: Vec<TrackView>,
    /// Seconds.
    pub subtitle_delay: f64,
    pub audio_delay: f64,
    /// Percent of normal.
    pub subtitle_scale: u32,
    pub pause: Option<Pause>,
    pub advice: Option<Advice>,
}

// Process-wide settings ---------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Sleep {
    Minutes { id: u64, ends_at_ms: i64 },
    EndOfItem,
}

struct Tuning {
    volume: Option<f64>,
    muted: bool,
    repeat: Repeat,
    sleep: Option<Sleep>,
    /// Mirrors the player, which owns "stop after this".
    stop_after: bool,
}

/// This module's share of [`AppState`]: the choices that outlive one mpv, and the last
/// published state.
pub(crate) struct Service {
    tuning: Mutex<Tuning>,
    state: Mutex<Option<PlaybackState>>,
    next_timer: AtomicU64,
}

impl Default for Service {
    fn default() -> Self {
        Self {
            tuning: Mutex::new(Tuning { volume: None, muted: false, repeat: Repeat::Off, sleep: None, stop_after: false }),
            state: Mutex::new(None),
            next_timer: AtomicU64::new(1),
        }
    }
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or_default()
}

/// The last published state; `None` when nothing is playing.
pub fn playback_state(app: &AppState) -> Option<PlaybackState> {
    app.controls.state.lock().unwrap().clone()
}

pub fn repeat(app: &AppState) -> Repeat {
    app.controls.tuning.lock().unwrap().repeat
}

/// The player toggled "stop after this"; repeat-one must not keep the item from ending.
pub fn set_stop_after(app: &AppState, on: bool) {
    let mut t = app.controls.tuning.lock().unwrap();
    t.stop_after = on;
    if !on && t.sleep == Some(Sleep::EndOfItem) {
        t.sleep = None;
    }
}

/// Whether the sleep timer is "end of this item".
pub fn sleep_at_item_end(app: &AppState) -> bool {
    app.controls.tuning.lock().unwrap().sleep == Some(Sleep::EndOfItem)
}

/// Make a freshly started mpv honour the volume, mute and repeat choices made earlier.
pub async fn apply_saved(app: &AppState, mpv: &Mpv) {
    let (volume, muted, repeat, stop_after) = {
        let t = app.controls.tuning.lock().unwrap();
        (t.volume, t.muted, t.repeat, t.stop_after)
    };
    if let Some(v) = volume {
        let _ = mpv.set_property("volume", v).await;
    }
    if muted {
        let _ = mpv.set_property("mute", true).await;
    }
    apply_repeat(mpv, repeat, stop_after).await;
}

/// mpv's loop properties for a repeat mode. "Stop after this" wins over repeating the item.
pub async fn apply_repeat(mpv: &Mpv, repeat: Repeat, stop_after: bool) {
    let file = if repeat == Repeat::One && !stop_after { json!("inf") } else { json!("no") };
    let list = if repeat == Repeat::All { json!("inf") } else { json!("no") };
    let _ = mpv.set_property("loop-file", file).await;
    let _ = mpv.set_property("loop-playlist", list).await;
}

/// Playback ended: drop what only applies to it.
pub fn finished(app: &AppState) {
    app.controls.tuning.lock().unwrap().sleep = None;
    app.controls.tuning.lock().unwrap().stop_after = false;
    *app.controls.state.lock().unwrap() = None;
    app.emit(CoreEvent::PlaybackState(None));
}

/// Apply a [`Tune`] to the running player.
pub async fn apply(app: &AppState, mpv: &Mpv, cmd: Tune) -> Result<()> {
    match cmd {
        Tune::Volume { value } => set_volume(app, mpv, value).await?,
        Tune::VolumeBy { delta } => {
            let now = mpv.get_property("volume").await.ok().and_then(|v| v.as_f64()).or(app.controls.tuning.lock().unwrap().volume).unwrap_or(100.0);
            set_volume(app, mpv, now + delta).await?;
        }
        Tune::Mute { on } => {
            let now = mpv.get_property("mute").await.ok().and_then(|v| v.as_bool()).unwrap_or(false);
            let muted = on.unwrap_or(!now);
            mpv.set_property("mute", muted).await?;
            app.controls.tuning.lock().unwrap().muted = muted;
        }
        Tune::Speed { value } => set_speed(mpv, value).await?,
        Tune::SpeedBy { delta } => {
            let now = mpv.get_property("speed").await.ok().and_then(|v| v.as_f64()).unwrap_or(1.0);
            set_speed(mpv, now + delta).await?;
        }
        Tune::Repeat { mode } => set_repeat(app, mpv, mode).await,
        Tune::CycleRepeat => set_repeat(app, mpv, repeat(app).next()).await,
        Tune::Chapter { index } => jump_chapter(app, mpv, index as i64).await?,
        Tune::ChapterBy { delta } => {
            let state = playback_state(app).ok_or_else(|| anyhow!("Nothing is playing"))?;
            let current = state.chapter.map(|c| c as i64).unwrap_or(if delta > 0 { -1 } else { state.chapters.len() as i64 });
            jump_chapter(app, mpv, current + delta).await?;
        }
        Tune::SleepOff => set_sleep(app, None),
        Tune::SleepMinutes { minutes } => set_sleep(app, Some(minutes_timer(app, minutes))),
        Tune::SleepEndOfItem => set_sleep(app, Some(Sleep::EndOfItem)),
        Tune::CycleSleep => {
            let next = match app.controls.tuning.lock().unwrap().sleep {
                None => Some(minutes_timer(app, SLEEP_PRESETS[0])),
                Some(Sleep::Minutes { ends_at_ms, .. }) => {
                    // The preset at or above what is left, then the one after it.
                    let left = ((ends_at_ms - now_ms()).max(0) as f64 / 60_000.0).ceil() as u32;
                    match SLEEP_PRESETS.iter().position(|p| *p >= left) {
                        Some(i) if i + 1 < SLEEP_PRESETS.len() => Some(minutes_timer(app, SLEEP_PRESETS[i + 1])),
                        _ => Some(Sleep::EndOfItem),
                    }
                }
                Some(Sleep::EndOfItem) => None,
            };
            set_sleep(app, next);
        }
        Tune::Audio { id } => mpv.set_property("aid", id).await?,
        Tune::Subtitle { id: Some(id) } => mpv.set_property("sid", id).await?,
        Tune::Subtitle { id: None } => mpv.set_property("sid", "no").await?,
        Tune::SubtitleDelay { seconds } => mpv.set_property("sub-delay", tenths(seconds)).await?,
        Tune::AudioDelay { seconds } => mpv.set_property("audio-delay", tenths(seconds)).await?,
        Tune::SubtitleScale { percent } => mpv.set_property("sub-scale", f64::from(percent.clamp(25, 400)) / 100.0).await?,
        Tune::SubtitleStyle => apply_style(mpv, &app.settings().player.subtitle_style, true).await,
        Tune::Stats => {
            mpv.command(vec![json!("script-binding"), json!("stats/display-stats-toggle")]).await?;
        }
        // The playback loop handles these; without one there is nothing to do.
        Tune::RememberSpeed | Tune::Continue | Tune::AcceptAdvice | Tune::DismissAdvice => {}
    }
    refresh(app);
    Ok(())
}

fn minutes_timer(app: &AppState, minutes: u32) -> Sleep {
    Sleep::Minutes { id: app.controls.next_timer.fetch_add(1, Ordering::Relaxed), ends_at_ms: now_ms() + minutes as i64 * 60_000 }
}

fn tenths(seconds: f64) -> f64 {
    (seconds.clamp(-600.0, 600.0) * 100.0).round() / 100.0
}

/// How the settings' subtitle style reads as mpv properties. With `reset`, what is not set goes
/// back to mpv's default (after a change while playing); at start mpv.conf stays in charge.
fn style_properties(style: &crate::config::SubtitleStyle, reset: bool) -> Vec<(&'static str, Value)> {
    let mut out: Vec<(&'static str, Value)> = Vec::new();
    let mut put = |name, value: Option<Value>, normal: Value| match value {
        Some(v) => out.push((name, v)),
        None if reset => out.push((name, normal)),
        None => {}
    };
    put("sub-scale", style.scale.map(|s| json!(f64::from(s.clamp(25, 400)) / 100.0)), json!(1.0));
    put("sub-font", style.font.as_ref().filter(|f| !f.trim().is_empty()).map(|f| json!(f.trim())), json!("sans-serif"));
    put("sub-color", style.color.as_deref().filter(|c| is_color(c)).map(|c| json!(c)), json!("#FFFFFF"));
    put("sub-pos", style.position.map(|p| json!(f64::from(p.min(100)))), json!(100.0));
    let boxed = style.background.map(|on| if on { "background-box" } else { "outline-and-shadow" });
    put("sub-border-style", boxed.map(|b| json!(b)), json!("outline-and-shadow"));
    if style.background == Some(true) {
        put("sub-back-color", Some(json!("#B0000000")), Value::Null);
    }
    put("sub-ass-override", style.override_ass.map(|on| json!(if on { "force" } else { "scale" })), json!("scale"));
    out
}

/// `#rrggbb` or `#aarrggbb`.
pub fn is_color(text: &str) -> bool {
    text.strip_prefix('#').is_some_and(|h| matches!(h.len(), 6 | 8) && h.chars().all(|c| c.is_ascii_hexdigit()))
}

/// Give mpv the subtitle style of the settings.
pub async fn apply_style(mpv: &Mpv, style: &crate::config::SubtitleStyle, reset: bool) {
    for (name, value) in style_properties(style, reset) {
        if let Err(e) = mpv.set_property(name, value).await {
            tracing::debug!("subtitle style {name}: {e:#}");
        }
    }
}

async fn set_volume(app: &AppState, mpv: &Mpv, value: f64) -> Result<()> {
    let v = value.clamp(0.0, 130.0).round();
    mpv.set_property("volume", v).await?;
    app.controls.tuning.lock().unwrap().volume = Some(v);
    Ok(())
}

async fn set_speed(mpv: &Mpv, value: f64) -> Result<()> {
    Ok(mpv.set_property("speed", (value.clamp(0.25, 4.0) * 100.0).round() / 100.0).await?)
}

async fn set_repeat(app: &AppState, mpv: &Mpv, mode: Repeat) {
    let stop_after = {
        let mut t = app.controls.tuning.lock().unwrap();
        t.repeat = mode;
        t.stop_after
    };
    apply_repeat(mpv, mode, stop_after).await;
}

async fn jump_chapter(app: &AppState, mpv: &Mpv, index: i64) -> Result<()> {
    let state = playback_state(app).ok_or_else(|| anyhow!("Nothing is playing"))?;
    let chapter = usize::try_from(index).ok().and_then(|i| state.chapters.get(i)).ok_or_else(|| anyhow!("No such chapter"))?;
    Ok(mpv.seek_absolute(chapter.time_ms as f64 / 1000.0).await?)
}

fn set_sleep(app: &AppState, sleep: Option<Sleep>) {
    app.controls.tuning.lock().unwrap().sleep = sleep;
    if let Some(Sleep::Minutes { id, ends_at_ms }) = sleep {
        let app = app.clone();
        let wait = Duration::from_millis((ends_at_ms - now_ms()).max(0) as u64);
        app.clone().runtime().spawn(async move {
            tokio::time::sleep(wait).await;
            let due = matches!(app.controls.tuning.lock().unwrap().sleep, Some(Sleep::Minutes { id: current, .. }) if current == id);
            if due {
                app.controls.tuning.lock().unwrap().sleep = None;
                app.toast("Sleep timer: playback stopped");
                crate::player::control(&app, crate::player::Control::Stop);
                refresh(&app);
            }
        });
    }
}

/// Publish the shared state again after a control changed the process-wide parts of it.
fn refresh(app: &AppState) {
    let state = {
        let mut guard = app.controls.state.lock().unwrap();
        let Some(state) = guard.as_mut() else { return };
        let (repeat, sleep) = global_parts(app);
        state.repeat = repeat;
        state.sleep = sleep;
        state.clone()
    };
    app.emit(CoreEvent::PlaybackState(Some(Box::new(state))));
}

fn global_parts(app: &AppState) -> (Repeat, Option<SleepState>) {
    let t = app.controls.tuning.lock().unwrap();
    let sleep = t.sleep.map(|s| match s {
        Sleep::Minutes { ends_at_ms, .. } => SleepState { mode: "minutes".into(), ends_at_ms: Some(ends_at_ms) },
        Sleep::EndOfItem => SleepState { mode: "endOfItem".into(), ends_at_ms: None },
    });
    (t.repeat, sleep)
}

// Following mpv -----------------------------------------------------------------

/// One entry of mpv's `track-list`, if it is audio or subtitles.
fn track_view(t: &Value) -> Option<TrackView> {
    let kind = t["type"].as_str().filter(|k| matches!(*k, "audio" | "sub"))?;
    let text = |k: &str| t[k].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let mut bits: Vec<String> = Vec::new();
    bits.extend(text("lang").map(|l| l.to_uppercase()));
    bits.extend(text("title"));
    if let Some(codec) = text("codec").filter(|_| kind == "audio") {
        bits.push(match t["demux-channel-count"].as_i64() {
            Some(n) => format!("{} {}", codec.to_uppercase(), channels(n)),
            None => codec.to_uppercase(),
        });
    }
    if t["forced"].as_bool() == Some(true) {
        bits.push("forced".into());
    }
    if bits.is_empty() {
        bits.push(format!("Track {}", t["id"]));
    }
    Some(TrackView { id: t["id"].as_i64()?, kind: kind.into(), label: bits.join(" · "), selected: t["selected"].as_bool().unwrap_or(false) })
}

fn channels(n: i64) -> String {
    match n {
        1 => "mono".into(),
        2 => "stereo".into(),
        6 => "5.1".into(),
        8 => "7.1".into(),
        n => format!("{n} ch"),
    }
}

/// mpv properties [`Tracker`] follows; observe each with a distinct id.
pub const OBSERVED: &[&str] = &[
    "volume",
    "mute",
    "speed",
    "chapter-list",
    "chapter",
    "paused-for-cache",
    "cache-buffering-state",
    "demuxer-cache-duration",
    "hwdec-current",
    "frame-drop-count",
    "decoder-frame-drop-count",
    "track-list",
    "sub-delay",
    "audio-delay",
    "sub-scale",
    "video-params",
    "video-codec",
    "audio-codec-name",
    "container-fps",
    "video-bitrate",
    "audio-bitrate",
];

/// First id used to observe [`OBSERVED`]; the player's own properties use the ids below it.
pub const OBSERVE_BASE: u64 = 100;

/// Keeps the [`PlaybackState`] of one player up to date from its property changes.
pub struct Tracker {
    volume: f64,
    muted: bool,
    speed: f64,
    mpv_chapters: Vec<ChapterView>,
    plex_chapters: Vec<ChapterView>,
    mpv_chapter: Option<i64>,
    position_ms: i64,
    diag: Diagnostics,
    tracks: Vec<TrackView>,
    subtitle_delay: f64,
    audio_delay: f64,
    subtitle_scale: f64,
    pub(crate) pause: Option<Pause>,
    pub(crate) advice: Option<Advice>,
    /// When playback stopped to buffer lately, and since when it has been stopped now.
    stalls: Vec<Instant>,
    stalled_since: Option<Instant>,
    /// Buffering until then follows a seek or the start, which says nothing about the connection.
    settled_at: Instant,
    emitted: Option<PlaybackState>,
    last_emit: Instant,
}

/// Stops within [`STALL_WINDOW`] that make another copy worth suggesting.
const STALLS: usize = 3;
const STALL_WINDOW: Duration = Duration::from_secs(5 * 60);
/// One stop this long is enough by itself.
const LONG_STALL: Duration = Duration::from_secs(12);
/// Buffering this soon after a seek or a new file is expected.
const SETTLE: Duration = Duration::from_secs(4);

impl Tracker {
    pub fn new(connection: ConnectionInfo) -> Self {
        Self {
            volume: 100.0,
            muted: false,
            speed: 1.0,
            mpv_chapters: Vec::new(),
            plex_chapters: Vec::new(),
            mpv_chapter: None,
            position_ms: 0,
            diag: Diagnostics { connection: Some(connection), ..Default::default() },
            tracks: Vec::new(),
            subtitle_delay: 0.0,
            audio_delay: 0.0,
            subtitle_scale: 1.0,
            pause: None,
            advice: None,
            stalls: Vec::new(),
            stalled_since: None,
            settled_at: Instant::now() + SETTLE,
            emitted: None,
            last_emit: Instant::now() - Duration::from_secs(5),
        }
    }

    pub fn observes(name: &str) -> bool {
        OBSERVED.contains(&name)
    }

    /// Start observing; errors for properties an older mpv lacks are ignored.
    pub async fn observe(mpv: &Mpv) {
        for (i, name) in OBSERVED.iter().enumerate() {
            let _ = mpv.observe_property(OBSERVE_BASE + i as u64, name).await;
        }
    }

    /// Take in a property change; true when it should be published right away.
    pub fn on_property(&mut self, name: &str, data: &Value) -> bool {
        match name {
            "volume" => self.volume = data.as_f64().unwrap_or(self.volume),
            "mute" => self.muted = data.as_bool().unwrap_or(false),
            "speed" => self.speed = data.as_f64().unwrap_or(1.0),
            "chapter-list" => {
                self.mpv_chapters = data
                    .as_array()
                    .map(|list| {
                        list.iter()
                            .enumerate()
                            .map(|(i, c)| ChapterView {
                                title: c["title"].as_str().filter(|t| !t.trim().is_empty()).map(str::to_string).unwrap_or_else(|| format!("Chapter {}", i + 1)),
                                time_ms: (c["time"].as_f64().unwrap_or(0.0) * 1000.0) as i64,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
            }
            "chapter" => self.mpv_chapter = data.as_i64(),
            "paused-for-cache" => {
                self.diag.buffering = data.as_bool().unwrap_or(false);
                self.on_buffering(self.diag.buffering, Instant::now());
            }
            "track-list" => self.tracks = data.as_array().map(|l| l.iter().filter_map(track_view).collect()).unwrap_or_default(),
            "sub-delay" => self.subtitle_delay = data.as_f64().unwrap_or(0.0),
            "audio-delay" => self.audio_delay = data.as_f64().unwrap_or(0.0),
            "sub-scale" => self.subtitle_scale = data.as_f64().unwrap_or(1.0),
            "video-params" => {
                self.diag.video_size = data["w"].as_i64().zip(data["h"].as_i64()).map(|(w, h)| format!("{w}×{h}"));
                self.diag.hdr = data["gamma"].as_str().filter(|g| matches!(*g, "pq" | "hlg")).map(str::to_string);
            }
            "video-codec" => self.diag.video_codec = data.as_str().map(str::to_string),
            "audio-codec-name" => self.diag.audio_codec = data.as_str().map(str::to_string),
            "container-fps" => self.diag.fps = data.as_f64().map(|f| (f * 1000.0).round() / 1000.0),
            "video-bitrate" => self.diag.video_kbps = data.as_f64().map(|b| (b / 1000.0) as i64),
            "audio-bitrate" => self.diag.audio_kbps = data.as_f64().map(|b| (b / 1000.0) as i64),
            "cache-buffering-state" => self.diag.buffer_percent = data.as_i64(),
            "demuxer-cache-duration" => self.diag.buffered_secs = data.as_f64().map(|s| (s * 10.0).round() / 10.0),
            "hwdec-current" => self.diag.hwdec = data.as_str().filter(|s| !s.is_empty()).map(str::to_string),
            "frame-drop-count" => self.diag.dropped_frames = data.as_i64().unwrap_or(0),
            "decoder-frame-drop-count" => self.diag.decoder_dropped_frames = data.as_i64().unwrap_or(0),
            _ => return false,
        }
        !matches!(name, "demuxer-cache-duration" | "cache-buffering-state" | "frame-drop-count" | "decoder-frame-drop-count" | "video-bitrate" | "audio-bitrate")
    }

    fn on_buffering(&mut self, on: bool, now: Instant) {
        if !on {
            self.stalled_since = None;
        } else if self.stalled_since.is_none() && now >= self.settled_at {
            self.stalled_since = Some(now);
            self.stalls.push(now);
            self.stalls.retain(|t| now.duration_since(*t) < STALL_WINDOW);
            self.diag.stalls += 1;
        }
    }

    /// A seek or a new file: the buffering that follows is not the connection's fault.
    pub(crate) fn unsettle(&mut self) {
        self.settled_at = Instant::now() + SETTLE;
    }

    /// Playback keeps stopping: time to look for something this connection can carry. True once
    /// per run of stalls.
    pub(crate) fn struggling(&mut self) -> bool {
        let long = self.stalled_since.is_some_and(|t| t.elapsed() >= LONG_STALL);
        if self.stalls.len() < STALLS && !long {
            return false;
        }
        self.stalls.clear();
        self.stalled_since = None;
        true
    }

    pub fn on_time(&mut self, ms: i64) {
        self.position_ms = ms;
    }

    /// A new file: per-file figures start over.
    pub fn new_item(&mut self, plex: &[Chapter]) {
        self.mpv_chapters.clear();
        self.mpv_chapter = None;
        let connection = self.diag.connection.take();
        self.diag = Diagnostics { connection, ..Default::default() };
        self.tracks.clear();
        self.stalls.clear();
        self.stalled_since = None;
        self.advice = None;
        self.unsettle();
        self.set_plex_chapters(plex);
    }

    /// Chapters Plex knows, for streams (transcodes) that carry none of their own.
    pub fn set_plex_chapters(&mut self, plex: &[Chapter]) {
        self.plex_chapters = plex
            .iter()
            .enumerate()
            .map(|(i, c)| ChapterView {
                title: c.tag.clone().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| format!("Chapter {}", i + 1)),
                time_ms: c.start_time_offset.unwrap_or(0),
            })
            .collect();
    }

    pub fn recovered_from(&mut self, ms: Option<i64>) {
        self.diag.recovered_from_ms = ms;
    }

    fn view(&self, (repeat, sleep): (Repeat, Option<SleepState>)) -> PlaybackState {
        let chapters = if self.mpv_chapters.is_empty() { self.plex_chapters.clone() } else { self.mpv_chapters.clone() };
        let chapter = if !self.mpv_chapters.is_empty() {
            self.mpv_chapter.and_then(|c| usize::try_from(c).ok())
        } else {
            chapters.iter().rposition(|c| c.time_ms <= self.position_ms)
        };
        PlaybackState {
            volume: self.volume,
            muted: self.muted,
            speed: self.speed,
            repeat,
            sleep,
            chapters,
            chapter,
            diagnostics: self.diag.clone(),
            tracks: self.tracks.clone(),
            subtitle_delay: self.subtitle_delay,
            audio_delay: self.audio_delay,
            subtitle_scale: (self.subtitle_scale * 100.0).round() as u32,
            pause: self.pause.clone(),
            advice: self.advice.clone(),
        }
    }

    /// Emit the state if it changed. Quiet changes (buffer levels, frame counts) wait for the
    /// next second; `urgent` ones go out now.
    pub fn publish(&mut self, app: &AppState, urgent: bool) {
        if !urgent && self.last_emit.elapsed() < Duration::from_secs(1) {
            return;
        }
        let state = self.view(global_parts(app));
        if self.emitted.as_ref() == Some(&state) {
            return;
        }
        self.last_emit = Instant::now();
        self.emitted = Some(state.clone());
        *app.controls.state.lock().unwrap() = Some(state.clone());
        app.emit(CoreEvent::PlaybackState(Some(Box::new(state))));
    }
}

// Connection ----------------------------------------------------------------------

/// How the session's server is reached: from Plex's connection list when it names the
/// address in use, else from the address itself.
pub fn connection_info(session: &Session) -> ConnectionInfo {
    connection_info_of(session, &session.server, &session.server_id)
}

/// [`connection_info`] for `server`, one of the account's servers with id `server_id`.
pub fn connection_info_of(session: &Session, server: &PlexServer, server_id: &str) -> ConnectionInfo {
    let base = server.base_url();
    let host = base.host_str().unwrap_or("").to_string();
    let address = Some(match base.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.clone(),
    });
    let target = base.as_str().trim_end_matches('/');
    let connections = session.servers.iter().filter(|r| r.id() == server_id).flat_map(|r| r.connections.iter());
    let known = connections.clone().find(|c| c.uri.as_deref().is_some_and(|u| u.trim_end_matches('/') == target));
    let known = known.or_else(|| connections.into_iter().find(|c| c.address.as_deref() == Some(host.as_str()) && c.port == base.port().map(i64::from)));
    let kind = match known {
        Some(c) if c.relay => "relay",
        Some(c) if c.local => "local",
        Some(_) => "remote",
        None if is_local_host(&host) => "local",
        None => "remote",
    };
    ConnectionInfo { kind: kind.into(), address }
}

/// Whether an address is on this machine or its network.
pub fn is_local_host(host: &str) -> bool {
    use std::net::IpAddr;
    let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    let host = match host.strip_suffix(".plex.direct") {
        // `192-168-1-5.<id>.plex.direct` names the address in its first label.
        Some(name) => name.split('.').next().unwrap_or("").replace('-', "."),
        None => host,
    };
    if host == "localhost" || host.ends_with(".local") {
        return true;
    }
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        Ok(IpAddr::V6(ip)) => ip.is_loopback() || (ip.segments()[0] & 0xfe00) == 0xfc00 || (ip.segments()[0] & 0xffc0) == 0xfe80,
        // A bare machine name only resolves on the local network.
        Err(_) => !host.contains('.'),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_local_addresses() {
        for host in ["localhost", "127.0.0.1", "192.168.1.20", "10.0.0.2", "172.16.5.5", "nas.local", "nas", "[::1]", "192-168-1-20.abc123.plex.direct", "fd12::1"] {
            assert!(is_local_host(host), "{host}");
        }
        for host in ["8.8.8.8", "plex.example.com", "203-0-113-9.abc123.plex.direct", "2001:db8::1"] {
            assert!(!is_local_host(host), "{host}");
        }
    }

    #[test]
    fn repeat_cycles_through_every_mode() {
        assert_eq!(Repeat::Off.next(), Repeat::All);
        assert_eq!(Repeat::All.next(), Repeat::One);
        assert_eq!(Repeat::One.next(), Repeat::Off);
    }

    #[test]
    fn follows_mpv_properties_and_flags_urgent_ones() {
        let mut t = Tracker::new(ConnectionInfo { kind: "local".into(), address: None });
        assert!(t.on_property("volume", &json!(80.0)));
        assert!(t.on_property("mute", &json!(true)));
        assert!(!t.on_property("demuxer-cache-duration", &json!(12.34)));
        assert!(!t.on_property("frame-drop-count", &json!(3)));
        assert!(t.on_property("paused-for-cache", &json!(true)));
        assert!(t.on_property("hwdec-current", &json!("videotoolbox")));
        assert!(!t.on_property("time-pos", &json!(1.0)));
        let v = t.view((Repeat::Off, None));
        assert_eq!((v.volume, v.muted), (80.0, true));
        assert_eq!(v.diagnostics.buffered_secs, Some(12.3));
        assert_eq!(v.diagnostics.dropped_frames, 3);
        assert_eq!(v.diagnostics.hwdec.as_deref(), Some("videotoolbox"));
        assert!(v.diagnostics.buffering);
        t.new_item(&[]);
        assert_eq!(t.view((Repeat::Off, None)).diagnostics.dropped_frames, 0);
        assert_eq!(t.view((Repeat::Off, None)).diagnostics.connection.map(|c| c.kind), Some("local".into()));
    }

    #[test]
    fn chapters_come_from_mpv_or_else_plex() {
        let mut t = Tracker::new(ConnectionInfo::offline());
        let plex = [
            Chapter { tag: Some("Opening".into()), start_time_offset: Some(0), ..Default::default() },
            Chapter { tag: None, start_time_offset: Some(60_000), ..Default::default() },
        ];
        t.new_item(&plex);
        t.on_time(70_000);
        let v = t.view((Repeat::Off, None));
        assert_eq!(v.chapters.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["Opening", "Chapter 2"]);
        assert_eq!(v.chapter, Some(1));
        t.on_property("chapter-list", &json!([{"title": "A", "time": 0.0}, {"title": "", "time": 30.5}, {"title": "C", "time": 90.0}]));
        t.on_property("chapter", &json!(2));
        let v = t.view((Repeat::Off, None));
        assert_eq!(v.chapters.len(), 3);
        assert_eq!(v.chapters[1], ChapterView { title: "Chapter 2".into(), time_ms: 30_500 });
        assert_eq!(v.chapter, Some(2));
    }
}
