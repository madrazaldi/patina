//! App-wide state the views render from: a mirror of the core's state, kept
//! current by its events, plus UI state shared between views (search text,
//! the open player panel).

use crate::prelude::*;
use std::collections::VecDeque;
use std::future::Future;
use std::time::Duration;

use futures::StreamExt as _;
use futures::channel::mpsc::UnboundedReceiver;
use patina_core::config::{PlayerSettings, Settings, UiSettings};
use patina_core::controls::PlaybackState;
use patina_core::downloads::Download;
use patina_core::failure::PlaybackFailure;
use patina_core::ops::setup::Info;
use patina_core::recovery::SavedQueueView;
use patina_core::state::{Changes, NowPlaying, QueueView, ServerActivity, SessionView, Stage};
use patina_core::{CoreEvent, ops};
use patina_plex::Directory;

use crate::core::{bg, blocking, core, message};

/// The panel above the now-playing bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    Queue,
    Lyrics,
    Player,
}

/// Something views are told about.
#[derive(Clone, Debug)]
pub enum StoreEvent {
    /// Show a toast; `undo` names the undo entry that reverses what it reports.
    Toast { text: String, error: bool, undo: Option<u64> },
    /// The account or server changed: history, editors and pages of the old one go.
    ScopeChanged,
    /// An undo entry was used: its toast goes.
    Undone(u64),
}

/// Notified on every playback tick (position, volume, buffering). Only the player's views
/// follow it, so the pages, which observe the [`Store`], are not woken once a second.
pub struct Ticker;

pub struct Store {
    pub connected: bool,
    pub stage: Stage,
    pub session: Option<SessionView>,
    pub sections: Vec<Directory>,
    pub now_playing: Option<NowPlaying>,
    pub queue: Option<QueueView>,
    /// Volume, speed, repeat, sleep timer, chapters and diagnostics of the running player.
    pub playback: Option<PlaybackState>,
    /// Why playback last failed, until it is retried or dismissed.
    pub failure: Option<PlaybackFailure>,
    /// The queue that was playing when Patina last stopped, offered as a Resume (never auto-played).
    pub saved_queue: Option<SavedQueueView>,
    /// Server background tasks, live.
    pub activities: Vec<ServerActivity>,
    pub downloads: Vec<Download>,
    /// Watch progress the servers have not been told yet.
    pub waiting: Vec<patina_core::offline::Waiting>,
    /// Whether the server has a DVR (Live TV page).
    pub live_tv: bool,
    /// Whether a Seerr instance is set up (Requests page).
    pub seerr: bool,
    /// Bumped whenever watch state may have changed; views refetch.
    pub revision: u64,
    /// Bumped when playback sessions on the server change (Activity page refetches).
    pub sessions_tick: u64,
    /// Bumped on every downloads event (smart-download policies and the budget come with them).
    pub downloads_tick: u64,
    /// Bumped when an action changed what a screen of the core shows.
    pub screens_tick: u64,
    /// A newer release, until it is dismissed.
    pub update: Option<patina_core::updates::Update>,
    pub settings: Settings,
    pub info: Info,
    /// The top bar's search text.
    pub search: SharedString,
    /// Search every server of the account instead of the connected one.
    pub search_all: bool,
    pub panel: Option<Panel>,
    /// Bumped on every reconnect so artwork that failed meanwhile is fetched again.
    pub art_epoch: u64,
    /// Notified instead of the store when only the playing item's progress changed.
    pub ticker: Entity<Ticker>,
    /// Settings edits not yet written, and whether a write is under way.
    unsaved: Vec<Edit>,
    flushing: bool,
    pending: Option<Changes>,
    log: VecDeque<(u64, Changes)>,
}

impl EventEmitter<StoreEvent> for Store {}

/// The store, reachable from anywhere with an `App`.
pub struct StoreHandle(pub Entity<Store>);

impl Global for StoreHandle {}

/// The app's store.
pub fn store(cx: &App) -> Entity<Store> {
    cx.global::<StoreHandle>().0.clone()
}

/// Create the store and apply core events to it as they arrive.
pub fn init(mut events: UnboundedReceiver<CoreEvent>, cx: &mut App) {
    let app = core(cx);
    let snap = app.snapshot();
    let ticker = cx.new(|_| Ticker);
    let entity = cx.new(|_| Store {
        connected: snap.connected,
        stage: snap.stage,
        session: snap.session,
        sections: snap.sections,
        now_playing: snap.now_playing,
        queue: snap.queue,
        playback: patina_core::controls::playback_state(&app),
        failure: patina_core::failure::current(&app),
        saved_queue: None,
        activities: snap.activities,
        downloads: patina_core::downloads::list(&app),
        waiting: patina_core::offline::queue(&app),
        live_tv: false,
        seerr: false,
        revision: snap.revision,
        sessions_tick: 0,
        downloads_tick: 0,
        screens_tick: 0,
        update: None,
        settings: app.settings(),
        info: ops::setup::info(),
        search: SharedString::default(),
        search_all: false,
        panel: None,
        art_epoch: 0,
        ticker,
        unsaved: Vec::new(),
        flushing: false,
        pending: None,
        log: VecDeque::new(),
    });
    cx.set_global(StoreHandle(entity.clone()));
    entity.update(cx, |s, cx| {
        s.refresh_seerr(cx);
        // Signed in before the store existed: its session event came and went.
        if s.session.is_some() {
            s.load_saved_queue(cx);
            s.check_live_tv(cx);
        }
    });
    cx.spawn(async move |cx| {
        while let Some(event) = events.next().await {
            entity.update(cx, |s, cx| s.apply(event, cx));
        }
    })
    .detach();
}

impl Store {
    /// The account and server, so late results for another one can be dropped.
    pub fn scope(&self) -> String {
        self.session.as_ref().map(|s| format!("{}:{}", s.account_id, s.server_id)).unwrap_or_default()
    }

    pub fn owned(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.owned)
    }

    pub fn has_tv(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.has_tv)
    }

    pub fn spoilers(&self) -> bool {
        self.settings.ui.hide_spoilers
    }

    /// The accent colour the user picked.
    pub fn tint(&self) -> Hsla {
        let id = self.settings.ui.accent.as_str();
        let hex = patina_core::config::ACCENTS.iter().find(|a| a.id == id).map_or("#e6e1d6", |a| a.color);
        crate::theme::hex(hex)
    }

    pub fn poster_width(&self) -> f32 {
        self.settings.ui.poster_size.clamp(100, 320) as f32
    }

    fn apply(&mut self, event: CoreEvent, cx: &mut Context<Self>) {
        match event {
            CoreEvent::Connection(on) => {
                if on && !self.connected {
                    self.art_epoch += 1;
                }
                self.connected = on;
            }
            CoreEvent::SettingsChanged => {
                let motion = std::mem::replace(&mut self.settings, core(cx).settings()).app.reduce_motion;
                if motion != self.settings.app.reduce_motion {
                    cx.set_reduce_motion(ops::setup::reduce_motion(&self.settings.app.reduce_motion));
                }
                self.refresh_seerr(cx);
            }
            CoreEvent::Stage(stage) => self.stage = stage,
            CoreEvent::Session { session, sections } => {
                let before = self.scope();
                self.session = session;
                self.sections = sections;
                if before != self.scope() {
                    self.search = SharedString::default();
                    self.search_all = false;
                    self.saved_queue = None;
                    self.live_tv = false;
                    cx.emit(StoreEvent::ScopeChanged);
                    self.load_saved_queue(cx);
                    self.check_live_tv(cx);
                }
            }
            CoreEvent::NowPlaying(np) => {
                let np = np.map(|b| *b);
                let same_item = match (&self.now_playing, &np) {
                    (Some(a), Some(b)) => a.uid == b.uid,
                    (None, None) => true,
                    _ => false,
                };
                self.now_playing = np;
                // Once something plays the offer is moot (resuming, or the user chose otherwise).
                if self.now_playing.is_some() {
                    self.saved_queue = None;
                }
                if same_item {
                    return self.tick(cx);
                }
            }
            CoreEvent::Queue(q) => {
                // The queue only goes away when playback ends, unlike now-playing between tracks.
                if q.is_none() {
                    self.panel = None;
                }
                self.queue = q;
            }
            CoreEvent::Activities(list) => self.activities = list,
            CoreEvent::Revision(_) => self.bump(),
            CoreEvent::Changes(c) => {
                let p = self.pending.get_or_insert_with(Changes::default);
                p.all |= c.all;
                for s in c.sections {
                    if !p.sections.contains(&s) {
                        p.sections.push(s);
                    }
                }
                for i in c.items {
                    if !p.items.contains(&i) {
                        p.items.push(i);
                    }
                }
            }
            CoreEvent::Toast(t) => cx.emit(StoreEvent::Toast { text: t.text, error: t.error, undo: t.undo }),
            CoreEvent::Downloads(list) => {
                self.downloads = list;
                self.downloads_tick += 1;
            }
            CoreEvent::SyncQueue(list) => {
                self.waiting = list;
                self.screens_tick += 1;
            }
            CoreEvent::SessionsChanged => self.sessions_tick += 1,
            CoreEvent::PlaybackState(s) => {
                let had = self.playback.is_some();
                self.playback = s.map(|b| *b);
                if had == self.playback.is_some() {
                    return self.tick(cx);
                }
            }
            CoreEvent::PlaybackFailure(f) => self.failure = f.map(|b| *b),
        }
        cx.notify();
    }

    /// Progress of the same item: wake the player's views, not every page.
    fn tick(&self, cx: &mut Context<Self>) {
        self.ticker.update(cx, |_, cx| cx.notify());
    }

    /// A revision without a preceding `Changes` could affect anything.
    fn bump(&mut self) {
        let c = self.pending.take().unwrap_or_else(Changes::everything);
        self.revision += 1;
        self.log.push_back((self.revision, c));
        if self.log.len() > 64 {
            self.log.pop_front();
        }
    }

    /// Refetch everything that depends on watch state.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.pending = None;
        self.bump();
        cx.notify();
    }

    /// Whether anything in library section `section` may have changed since `revision`.
    pub fn affects(&self, section: &str, since: u64) -> bool {
        if since >= self.revision {
            return false;
        }
        let Some((first, _)) = self.log.front() else { return true };
        if *first > since + 1 {
            return true;
        }
        self.log.iter().any(|(r, c)| *r > since && (c.all || c.sections.iter().any(|s| s == section)))
    }

    /// Whether an item may have changed since `revision`.
    pub fn affects_item(&self, rating_key: &str, since: u64) -> bool {
        if since >= self.revision {
            return false;
        }
        let Some((first, _)) = self.log.front() else { return true };
        if *first > since + 1 {
            return true;
        }
        self.log.iter().any(|(r, c)| *r > since && (c.all || !c.sections.is_empty() || c.items.iter().any(|i| i == rating_key)))
    }

    pub fn toast(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        cx.emit(StoreEvent::Toast { text: text.into(), error: false, undo: None });
    }

    pub fn error(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        cx.emit(StoreEvent::Toast { text: text.into(), error: true, undo: None });
    }

    /// Look for a saved queue to offer, unless something is already playing.
    pub fn load_saved_queue(&mut self, cx: &mut Context<Self>) {
        if self.now_playing.is_some() || self.session.is_none() {
            self.saved_queue = None;
            return;
        }
        let scope = self.scope();
        let app = core(cx);
        cx.spawn(async move |this, cx| {
            let saved = blocking(move || ops::playback::saved_queue(&app)).await;
            this.update(cx, |s, cx| {
                if s.scope() == scope && s.now_playing.is_none() {
                    s.saved_queue = saved;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Live TV shows in the sidebar when the server has a DVR.
    pub fn check_live_tv(&mut self, cx: &mut Context<Self>) {
        let scope = self.scope();
        let app = core(cx);
        if self.session.is_none() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let on = bg(async move {
                match app.server() {
                    Ok(server) => patina_core::livetv::available(&server).await,
                    Err(_) => false,
                }
            })
            .await;
            this.update(cx, |s, cx| {
                if s.scope() == scope {
                    s.live_tv = on;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Whether a Seerr instance is set up (no network).
    pub fn refresh_seerr(&mut self, _cx: &mut Context<Self>) {
        self.seerr = !self.settings.seerr.url.trim().is_empty();
    }

    /// Change player settings now and save them in the background.
    pub fn update_player(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut PlayerSettings) + Send + Clone + 'static) {
        f.clone()(&mut self.settings.player);
        cx.notify();
        self.save(cx, move |s| f(&mut s.player));
    }

    /// Change interface settings now and save them in the background.
    pub fn update_ui(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut UiSettings) + Send + Clone + 'static) {
        f.clone()(&mut self.settings.ui);
        cx.notify();
        self.save(cx, move |s| f(&mut s.ui));
    }

    /// Queue a settings edit. Edits are written together a moment after the last
    /// one, one write at a time and in order, so typing or dragging a slider
    /// does not rewrite `config.toml` per keystroke or let an older write land last.
    fn save(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Settings) + Send + 'static) {
        self.unsaved.push(Box::new(f));
        if !self.flushing {
            self.flushing = true;
            self.flush(cx);
        }
    }

    fn flush(&mut self, cx: &mut Context<Self>) {
        let app = core(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            let Ok(edits) = this.update(cx, |s, _| std::mem::take(&mut s.unsaved)) else { return };
            let result = blocking(move || {
                app.try_update_settings(|s| {
                    for edit in edits {
                        edit(s);
                    }
                    Ok(())
                })
            })
            .await;
            this.update(cx, |s, cx| {
                if let Err(e) = result {
                    // Show what is really on disk again, not the edit that failed.
                    s.settings = core(cx).settings();
                    s.error(format!("Could not save settings: {}", message(&e)), cx);
                }
                if s.unsaved.is_empty() {
                    s.flushing = false;
                } else {
                    s.flush(cx);
                }
            })
            .ok();
        })
        .detach();
    }
}

/// How long settings edits gather before they are written.
const SAVE_DELAY: Duration = Duration::from_millis(300);

/// A settings change waiting to be written.
type Edit = Box<dyn FnOnce(&mut Settings) + Send>;

/// Toast an error from anywhere.
pub fn error(cx: &mut App, text: impl Into<String>) {
    let text = text.into();
    store(cx).update(cx, |s, cx| s.error(text, cx));
}

/// Toast a message from anywhere.
pub fn toast(cx: &mut App, text: impl Into<String>) {
    let text = text.into();
    store(cx).update(cx, |s, cx| s.toast(text, cx));
}

/// Run a core operation in the background: toast `ok` when it succeeds (and
/// refresh the views if asked), or the error.
pub fn act<T: Send + 'static>(cx: &mut App, fut: impl Future<Output = anyhow::Result<T>> + Send + 'static, ok: Option<String>, refresh: bool) {
    let store = store(cx);
    cx.spawn(async move |cx| {
        let result = bg(fut).await;
        store
            .update(cx, |s, cx| match result {
                Ok(_) => {
                    if let Some(ok) = ok {
                        s.toast(ok, cx);
                    }
                    if refresh {
                        s.refresh(cx);
                    }
                }
                Err(e) => s.error(message(&e), cx),
            });
    })
    .detach();
}

/// Like [`act_then`], but a failure is only logged: for things the person did not ask for.
pub fn quietly<T: Send + 'static>(cx: &mut App, fut: impl Future<Output = anyhow::Result<T>> + Send + 'static, then: impl FnOnce(T, &mut App) + 'static) {
    cx.spawn(async move |cx| match bg(fut).await {
        Ok(v) => cx.update(|cx| then(v, cx)),
        Err(e) => tracing::info!("{e:#}"),
    })
    .detach();
}

/// Run a core operation in the background and hand its result to `then` on the UI thread
/// (errors are toasted instead).
pub fn act_then<T: Send + 'static>(
    cx: &mut App,
    fut: impl Future<Output = anyhow::Result<T>> + Send + 'static,
    then: impl FnOnce(T, &mut App) + 'static,
) {
    let store = store(cx);
    cx.spawn(async move |cx| {
        let result = bg(fut).await;
        cx.update(|cx| match result {
            Ok(v) => then(v, cx),
            Err(e) => store.update(cx, |s, cx| s.error(message(&e), cx)),
        });
    })
    .detach();
}
