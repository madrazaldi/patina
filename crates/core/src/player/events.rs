//! Following mpv: its events, progress reports, markers and checkpoints.

#[allow(unused_imports)]
use super::*;

impl Player {
    pub(super) fn reports(&self) -> bool {
        self.kind != "photo" && !self.live
    }

    pub(super) fn index_of(&self, uid: u64) -> Option<usize> {
        self.entries.iter().position(|e| e.uid == uid)
    }

    pub(super) fn cur_index(&self) -> Option<usize> {
        self.cur.as_ref().and_then(|c| self.index_of(c.uid))
    }

    pub(super) fn has_next(&self) -> bool {
        self.cur_index().is_some_and(|i| i + 1 < self.entries.len())
    }

    /// Load an item into mpv at `index` (the end when `None`) and track it.
    pub(super) async fn insert(&mut self, mut item: Metadata, media_index: usize, index: Option<usize>, opts: &[(&str, String)]) -> Result<u64> {
        item.set_server_id(self.server_tag.as_deref());
        let loaded = media_url(&self.server, &item, media_index, self.quality, self.live)?;
        let mut opts = opts.to_vec();
        if !opts.iter().any(|(k, _)| *k == "force-media-title") {
            opts.push(("force-media-title", item.full_title()));
        }
        if crate::platform::embedded() {
            let hint = engine_hint(Some(&self.server), &item, media_index, self.kind == "audio", self.live, loaded.transcode_sessions.is_empty(), &loaded.parts);
            opts.push((ENGINE_HINT, hint));
        }
        match index {
            Some(i) if i < self.entries.len() => self.mpv.loadfile_at(&loaded.url, i, &opts).await?,
            _ => self.mpv.loadfile(&loaded.url, "append", &opts).await?,
        };
        if !crate::platform::embedded() {
            let at = index.unwrap_or(usize::MAX).min(self.entries.len());
            // Only cosmetic, and mpv before 0.42 cannot do it.
            let _ = self.mpv.set_playlist_title(at, &item.full_title()).await;
        }
        let entry = Entry { uid: uid(&self.app), item, media_index, transcode_sessions: loaded.transcode_sessions };
        let uid = entry.uid;
        match index {
            Some(i) if i < self.entries.len() => self.entries.insert(i, entry),
            _ => self.entries.push(entry),
        }
        Ok(uid)
    }

    /// Save the automatic track choice of queued items that will be transcoded, in the background:
    /// mpv opens (and so starts transcoding) them only when it gets there.
    pub(super) fn save_tracks_later(&self, items: Vec<(Metadata, usize)>) {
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

    pub(super) fn emit_queue(&self) {
        self.app.set_queue(Some(QueueView {
            items: self.entries.iter().map(|e| QueueItem { uid: e.uid, item: e.item.clone() }).collect(),
            current: self.cur.as_ref().map(|c| c.uid),
            shuffled: self.unshuffled.is_some(),
            stop_after: self.stop_after,
        }));
    }

    pub(super) fn publish(&mut self) {
        let pos = self.cur_index().unwrap_or(0);
        let len = self.entries.len();
        let skips_to_next = self.has_next() || self.stop_after;
        let Some(c) = self.cur.as_mut() else { return };
        c.last_ui = Instant::now();
        let marker = c.active_marker.as_ref().and_then(|m| {
            let kind = m.kind.clone().unwrap_or_else(|| "intro".into());
            Some(SkipMarker {
                skips_to_next: kind == "credits" && m.is_final && skips_to_next,
                kind,
                start_ms: m.start_time_offset?,
                end_ms: m.end_time_offset?,
            })
        });
        self.app.set_now_playing(Some(NowPlaying {
            item: c.item.clone(),
            position_ms: c.time_ms,
            duration_ms: c.duration_ms,
            paused: c.paused,
            transcoding: !c.transcode_sessions.is_empty(),
            queue_len: len,
            queue_pos: pos,
            uid: c.uid,
            ending: c.ending,
            stop_after: self.stop_after,
            live: self.live,
            local: false,
            marker,
        }));
    }

    /// Tell Plex about the current state of an item. Never waits for the answer.
    pub(super) fn report(&self, c: &Current, state: TimelineState) {
        if let Some(op) = timeline_op(c, state) {
            reporter(&self.app).send(self.server.clone(), op);
        }
    }

    /// Views refetch watch state once Plex has the last reports.
    pub(super) fn refresh_after_reports(&self) {
        let app = self.app.clone();
        self.app.runtime().spawn(async move {
            crate::report::flush(&app, Duration::from_secs(20)).await;
            app.bump();
        });
    }

    /// Save the local position of the playing item and the queue around it. The locked,
    /// synced write runs on a blocking thread; waiting for it keeps saves in order.
    pub(super) async fn checkpoint(&mut self) {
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

    pub(super) async fn persist_queue(&self) {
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
    pub(super) async fn on_event(&mut self, ev: Event) -> bool {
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
                    if !paused && self.tracker.pause.is_some() {
                        // Someone pressed play: the wait is over.
                        self.end_wait(false).await;
                    }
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
                        && c.transcode_sessions.is_empty()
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
                self.apply_speed().await;
                self.wait_before_playing().await;
                if let Some(c) = self.cur.as_mut() {
                    c.loaded = true;
                    if self.settings.sync_streams && c.transcode_sessions.is_empty() {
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
                    self.flowed = completed;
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
            Event::ClientMessage { args } if args.first().map(String::as_str) == Some("patina-skip") => {
                self.skip_active_marker().await;
            }
            _ => {}
        }
        true
    }

    pub(super) fn has_next_after(&self, uid: u64) -> bool {
        self.index_of(uid).is_some_and(|i| i + 1 < self.entries.len())
    }

    /// The playing item's per-file state for the front ends: chapters from Plex and a recovered position.
    pub(super) fn begin_item_state(&mut self) {
        self.tracker.new_item(self.cur.as_ref().map(|c| c.item.chapters.as_slice()).unwrap_or(&[]));
        let recovered = self.cur.as_ref().and_then(|c| self.recovered.as_ref().filter(|(key, _)| key == c.item.rating_key()).map(|(_, ms)| *ms));
        self.tracker.recovered_from(recovered);
        self.tracker.publish(&self.app, true);
    }

    /// mpv gave up on an item: tell the front end why, and what can be done.
    pub(super) async fn on_failure(&mut self, c: &Current, error: Option<&str>) {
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

    pub(super) async fn on_position(&mut self, pos: i64) {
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
        let mut c = begin(&e.item, e.uid, e.media_index, e.transcode_sessions.clone());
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

    pub(super) async fn on_time(&mut self, t: i64) {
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
        if (t - c.time_ms).abs() > 5000 {
            self.tracker.unsettle();
        }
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

    pub(super) async fn tick(&mut self) {
        let Some(c) = self.cur.as_ref() else { return };
        if self.reports() {
            self.report(c, if c.paused { TimelineState::Paused } else { TimelineState::Playing });
        }
        for session in &c.transcode_sessions {
            reporter(&self.app).send(self.server.clone(), Op::PingTranscode(session.clone()));
        }
        self.persist_queue().await;
    }

    /// An item ended (or was left). Never waits for Plex: the reports go to the worker.
    pub(super) fn finish(&self, c: &Current, completed: bool) {
        if !self.reports() {
            return;
        }
        let progress = if c.duration_ms > 0 { c.time_ms as f64 / c.duration_ms as f64 } else { 0.0 };
        let watched = completed || c.reached_end || progress >= self.settings.watched_threshold;
        let time_ms = if watched && c.duration_ms > 0 { c.duration_ms } else { c.time_ms };
        if let Some(update) = timeline_at(c, TimelineState::Stopped, time_ms) {
            // On disk before it is sent: an outage, a crash or quitting can't lose it.
            let receipt = self.scope.as_ref().and_then(|scope| {
                crate::offline::record_online(scope, &c.item, c.time_ms, c.duration_ms, watched).unwrap_or_else(|e| {
                    tracing::warn!("could not save the watch before reporting it: {e:#}");
                    None
                })
            });
            reporter(&self.app).send(self.server.clone(), Op::Final { update, watched, receipt });
        }
        if let (Some(scope), Some(rk)) = (&self.scope, c.item.rating_key.as_deref()) {
            let saved = if watched { recovery::clear_checkpoint(scope, rk) } else { recovery::save_checkpoint(scope, rk, c.time_ms, c.duration_ms) };
            if let Err(e) = saved {
                tracing::debug!("could not update the playback position: {e:#}");
            }
        }
        self.refresh_after_reports();
    }

    pub(super) async fn handle_markers(&mut self) {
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

    /// Skip the intro or credits being played, if any.
    pub(super) async fn skip_active_marker(&mut self) {
        if let Some(m) = self.cur.as_ref().and_then(|c| c.active_marker.clone()) {
            self.skip_marker(&m).await;
        }
    }

    pub(super) async fn skip_marker(&mut self, m: &Marker) {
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

    pub(super) async fn set_stop_after(&mut self, on: bool) {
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

    /// Start a show at the speed its rules name, and go back to normal after one that had its own.
    async fn apply_speed(&mut self) {
        let wanted = self.cur.as_ref().and_then(|c| crate::prefs::speed_for(self.scope.as_ref(), &c.item));
        if wanted.is_some() || self.ruled_speed {
            let _ = self.mpv.set_property("speed", wanted.unwrap_or(1.0)).await;
        }
        self.ruled_speed = wanted.is_some();
    }

    /// Hold the next episode for a countdown, or for an intermission after several in a row.
    async fn wait_before_playing(&mut self) {
        let flowed = std::mem::take(&mut self.flowed);
        let settings = self.app.settings().player;
        let Some(c) = self.cur.as_ref().filter(|c| c.item.kind() == "episode" && !self.live) else { return };
        if !flowed {
            self.in_a_row = 0;
            return;
        }
        self.in_a_row += 1;
        let title = c.item.full_title();
        let intermission = settings.intermission_every > 0 && self.in_a_row >= settings.intermission_every;
        let seconds = if intermission { settings.intermission_minutes * 60 } else { settings.up_next_seconds };
        if !intermission && seconds == 0 {
            return;
        }
        self.wait += 1;
        let _ = self.mpv.set_pause(true).await;
        if intermission {
            self.in_a_row = 0;
        }
        let until = (seconds > 0).then(|| controls::now_ms() + i64::from(seconds) * 1000);
        let text = match (intermission, seconds) {
            (true, 0) => format!("Intermission. Press play for {title}"),
            (true, s) => format!("Intermission: {title} starts in {} min", s / 60),
            (false, s) => format!("{title} starts in {s} s. Press play to start now"),
        };
        let _ = self.mpv.show_text(&text, if seconds == 0 { 60_000 } else { (seconds * 1000).min(60_000) }).await;
        self.tracker.pause = Some(controls::Pause { kind: if intermission { "intermission" } else { "upNext" }.into(), title, until_ms: until });
        self.tracker.publish(&self.app, true);
        if seconds > 0 {
            let (tx, wait) = (self.internal.clone(), self.wait);
            self.app.runtime().spawn(async move {
                tokio::time::sleep(Duration::from_secs(seconds.into())).await;
                let _ = tx.send(Internal::WaitOver { wait });
            });
        }
    }

    /// The wait before an episode ended; `play` unless mpv is already playing.
    pub(super) async fn end_wait(&mut self, play: bool) {
        if self.tracker.pause.take().is_none() {
            return;
        }
        self.wait += 1;
        if play {
            let _ = self.mpv.set_pause(false).await;
        }
        let _ = self.mpv.show_text("", 1).await;
        self.tracker.publish(&self.app, true);
    }

    /// When this copy keeps stopping to buffer, remember that and look for a better one.
    pub(super) fn look_for_better(&mut self) {
        if !self.tracker.struggling() || self.live || self.kind != "video" {
            return;
        }
        let Some(c) = self.cur.as_ref() else { return };
        let current = crate::recommend::Playing {
            server: self.scope.as_ref().map(|s| s.server.clone()).unwrap_or_default(),
            media_index: c.media_index,
            quality: self.quality,
        };
        let suggest = self.app.settings().player.suggest_on_buffering;
        let (app, item, tx, uid) = (self.app.clone(), c.item.clone(), self.internal.clone(), c.uid);
        self.app.runtime().spawn(async move {
            crate::recommend::note_stall(&app, &item, &current);
            let choice = if suggest { crate::recommend::instead_of(&app, &item, &current).await } else { None };
            let _ = tx.send(Internal::Advice { uid, choice });
        });
    }

    /// Big and endless queues (radio) arrive in windows; fetch what follows.
    pub(super) fn extend_from_plex(&mut self) {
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
}
