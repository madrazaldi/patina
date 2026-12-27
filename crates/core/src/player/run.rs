//! The playback loop: mpv's playlist, the item that plays, and the loop that drives them.

#[allow(unused_imports)]
use super::*;

/// One entry of mpv's playlist, in playlist order.
pub(super) struct Entry {
    pub(super) uid: u64,
    pub(super) item: Metadata,
    pub(super) media_index: usize,
    pub(super) transcode_sessions: Vec<String>,
}

/// Per-item playback state.
pub(super) struct Current {
    pub(super) uid: u64,
    pub(super) item: Metadata,
    pub(super) media_index: usize,
    pub(super) time_ms: i64,
    pub(super) duration_ms: i64,
    pub(super) paused: bool,
    pub(super) reached_end: bool,
    pub(super) transcode_sessions: Vec<String>,
    /// Ignore track changes until this instant (we are applying Plex's choice).
    pub(super) applying_until: Instant,
    /// Sidecar subtitle URL -> Plex stream id.
    pub(super) sidecars: HashMap<String, i64>,
    pub(super) active_marker: Option<Marker>,
    /// The marker already offered or skipped, so it is handled once (markers may lack an id).
    pub(super) prompted_marker: Option<MarkerKey>,
    /// In the closing credits or last seconds, with something queued after.
    pub(super) ending: bool,
    pub(super) last_ui: Instant,
    /// mpv's playlist entry id for this item, to match its `end-file`.
    pub(super) mpv_id: Option<i64>,
    /// mpv finished loading the file.
    pub(super) loaded: bool,
    /// The full item (markers, streams, chapters) is still being fetched.
    pub(super) detail_pending: bool,
    /// The file loaded before the full item arrived: apply Plex's streams once it does.
    pub(super) streams_pending: bool,
    /// When the position was last saved locally.
    pub(super) checkpoint_at: Instant,
}

impl Current {
    pub(super) fn part(&self) -> Option<&Part> {
        part_of(&self.item, self.media_index)
    }
}

pub(super) struct Player {
    pub(super) app: AppState,
    pub(super) server: PlexServer,
    /// Machine id of `server` when it is not the session's own; queue items are tagged with it.
    pub(super) server_tag: Option<String>,
    pub(super) scope: Option<Scope>,
    /// The account and connected server when playback started (`scope` is the item's server).
    pub(super) origin: Option<Scope>,
    pub(super) settings: PlayerSettings,
    pub(super) quality: &'static Quality,
    pub(super) mpv: Arc<Mpv>,
    pub(super) kind: &'static str,
    pub(super) live: bool,
    pub(super) play_queue_id: Option<i64>,
    pub(super) entries: Vec<Entry>,
    pub(super) cur: Option<Current>,
    /// Entry order before shuffling, to restore it.
    pub(super) unshuffled: Option<Vec<u64>>,
    pub(super) stop_after: bool,
    /// "Stop after this" was turned on by the sleep timer's "end of item".
    pub(super) sleep_item: bool,
    /// mpv's own `keep-open`, restored when "stop after this" is turned off.
    pub(super) keep_open: Value,
    pub(super) played_any: bool,
    /// Volume, speed, chapters and diagnostics, published as they change.
    pub(super) tracker: Tracker,
    /// Answers to background requests, back into the loop.
    pub(super) internal: mpsc::UnboundedSender<Internal>,
    /// The last item ended with nothing after it.
    pub(super) finished_queue: bool,
    /// Items that failed one after the other.
    pub(super) failures_in_a_row: usize,
    /// Playback of this rating key restarted from a local checkpoint at this position.
    pub(super) recovered: Option<(String, i64)>,
    /// Where the first item was told to start, for a failure before it loaded.
    pub(super) initial_start: Option<(String, i64)>,
    /// More of the Plex queue is being fetched.
    pub(super) extending: bool,
    /// The last item played to its end, so what starts now follows by itself.
    pub(super) flowed: bool,
    /// Episodes in a row that followed by themselves.
    pub(super) in_a_row: u32,
    /// Counts the waits between episodes, so an old timer can't end a newer one.
    pub(super) wait: u64,
    /// What [`Tune::AcceptAdvice`] switches to.
    pub(super) advice: Option<crate::recommend::Choice>,
    /// The speed came from a show's rules, not from the viewer.
    pub(super) ruled_speed: bool,
}

/// Results of requests made off the loop, so slow answers never hold up mpv's events.
pub(super) enum Internal {
    /// The full item (markers, streams, chapters) of a queue entry.
    Detail { uid: u64, item: Option<Metadata> },
    /// The playable items behind something added to the queue.
    Leaves { source: Metadata, next: bool, result: Result<Vec<Metadata>, String> },
    /// Plex's play queue after items were added to it.
    Added { uids: Vec<u64>, queue: Option<MediaContainer> },
    /// The items of the Plex play queue, to find what follows the end of the local one.
    Upcoming { items: Vec<Metadata> },
    /// The countdown or intermission with this number is over.
    WaitOver { wait: u64 },
    /// A copy that suits the connection better than the one that keeps stopping.
    Advice { uid: u64, choice: Option<crate::recommend::Choice> },
}

pub(super) async fn spawn_mpv(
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
    let integrated = settings.integrated.then(|| app.player.engine.lock().unwrap().clone()).flatten();
    let (mpv, events) = match crate::platform::engine().or(integrated) {
        // The app's own engine, which speaks mpv's IPC.
        Some(engine) => {
            let (reader, writer) = engine.open().context("starting the player")?;
            let (mpv, events) = Mpv::attach(reader, writer);
            let headers: Vec<Value> = headers.iter().map(|(k, v)| json!(format!("{k}: {v}"))).collect();
            mpv.set_property("http-header-fields", Value::Array(headers)).await.context("starting the player")?;
            (mpv, events)
        }
        None => {
            let program = settings.mpv_program();
            check_mpv(app, &program).await?;
            Mpv::spawn(SpawnOptions { program, extra_args: split_args(&settings.extra_args), http_headers: headers }).await.context("starting mpv")?
        }
    };
    if !is_current(app, generation) {
        // A newer request arrived while this mpv started: it is not wanted.
        let _ = mpv.quit().await;
        return Err(Superseded.into());
    }
    controls::apply_style(&mpv, &settings.subtitle_style, false).await;
    if !settings.media_controls {
        // mpv publishes Now Playing and answers media keys itself unless told not to
        // (older mpv lacks the property).
        let _ = mpv.set_property("media-controls", "no").await;
    }
    *app.player.active.lock().unwrap() = Some(mpv.clone());
    Ok((mpv, events))
}

/// Refuse an mpv that is missing or too old before it fails in ways nobody can read. An mpv
/// that passed is not asked again while it stays the same file.
async fn check_mpv(app: &AppState, program: &str) -> Result<()> {
    let stamp = (program.to_string(), std::fs::metadata(program).ok().and_then(|m| m.modified().ok()));
    if app.player.checked.lock().unwrap().as_ref() == Some(&stamp) {
        return Ok(());
    }
    let status = crate::ops::setup::mpv_status_of(program).await;
    if !status.usable() {
        return Err(anyhow!("{} {}", status.summary, status.steps.join(" · ")));
    }
    *app.player.checked.lock().unwrap() = Some(stamp);
    Ok(())
}

/// Forget the player if it is still the active one; true when it was.
pub(super) fn release(app: &AppState, mpv: &Arc<Mpv>) -> bool {
    let mut active = app.player.active.lock().unwrap();
    if active.as_ref().is_some_and(|a| Arc::ptr_eq(a, mpv)) {
        *active = None;
        true
    } else {
        false
    }
}

pub(super) async fn run(app: AppState, req: PlayRequest, origin: Option<Scope>, generation: u64) -> Result<()> {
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
        flowed: false,
        in_a_row: 0,
        wait: 0,
        advice: None,
        ruled_speed: false,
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
            _ = state_ticker.tick() => {
                p.look_for_better();
                p.tracker.publish(&p.app, false);
            }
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
    for session in p.entries.iter().flat_map(|e| &e.transcode_sessions) {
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
