//! Commands from the front end and edits to the running queue.

#[allow(unused_imports)]
use super::*;

impl Player {
    pub(super) async fn on_internal(&mut self, msg: Internal) {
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
            Internal::WaitOver { wait } if wait == self.wait => self.end_wait(true).await,
            Internal::WaitOver { .. } => {}
            Internal::Advice { uid, choice } => {
                if self.cur.as_ref().is_some_and(|c| c.uid == uid)
                    && let Some(choice) = choice
                {
                    self.tracker.advice = Some(choice.advice());
                    let _ = self.mpv.show_text(&format!("Playback keeps stopping. Patina found something better: {}", choice.title), 6000).await;
                    self.advice = Some(choice);
                    self.tracker.publish(&self.app, true);
                }
            }
        }
    }

    pub(super) async fn on_command(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Queue(cmd) => {
                if let Err(e) = self.on_queue_command(cmd).await {
                    self.app.error(format!("Could not change the queue: {e:#}"));
                }
            }
            Cmd::Tune(Tune::Continue) => self.end_wait(true).await,
            Cmd::Tune(Tune::DismissAdvice) => {
                self.advice = None;
                self.tracker.advice = None;
            }
            Cmd::Tune(Tune::AcceptAdvice) => {
                if let (Some(choice), Some(c)) = (self.advice.take(), self.cur.as_ref()) {
                    self.tracker.advice = None;
                    play_from(self.app.clone(), choice.request(), c.time_ms);
                }
            }
            Cmd::Tune(Tune::RememberSpeed) => {
                let speed = self.mpv.get_property("speed").await.ok().and_then(|v| v.as_f64()).unwrap_or(1.0);
                let saved = match (&self.scope, &self.cur) {
                    (Some(scope), Some(c)) => crate::prefs::remember_speed(scope, &c.item, speed),
                    _ => Err(anyhow!("Nothing is playing")),
                };
                match saved {
                    Ok(title) if (speed - 1.0).abs() < 0.001 => self.app.toast(format!("{title} plays at normal speed again")),
                    Ok(title) => self.app.toast(format!("{title} will play at {speed}×")),
                    Err(e) => self.app.error(format!("{e:#}")),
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
            Cmd::SkipMarker => self.skip_active_marker().await,
        }
        self.tracker.publish(&self.app, true);
    }

    pub(super) async fn on_queue_command(&mut self, cmd: QueueCommand) -> Result<()> {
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
                for s in &e.transcode_sessions {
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
    pub(super) async fn add_items(&mut self, source: Metadata, items: Vec<Metadata>, next: bool) -> Result<()> {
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
    pub(super) async fn move_entry(&mut self, from: usize, to: usize) -> Result<()> {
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
    pub(super) async fn reorder_upcoming(&mut self, order: &[u64]) -> Result<()> {
        let base = self.cur_index().map(|i| i + 1).unwrap_or(0);
        for (k, uid) in order.iter().enumerate() {
            let Some(i) = self.index_of(*uid) else { continue };
            if i >= base && i != base + k {
                self.move_entry(i, base + k).await?;
            }
        }
        Ok(())
    }

    pub(super) async fn shuffle(&mut self, on: bool) -> Result<()> {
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
