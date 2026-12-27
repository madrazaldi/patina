//! Offline playback of downloaded files, with local checkpoints.

#[allow(unused_imports)]
use super::*;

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

pub(super) async fn run_files(app: AppState, files: Vec<crate::downloads::Download>, generation: u64) -> Result<()> {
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
        let path = download.playback_path()?;
        let mut opts = vec![
            ("force-media-title", download.item.full_title()),
            ("start", format!("{:.3}", crate::offline::position(download) as f64 / 1000.0)),
        ];
        if crate::platform::embedded() {
            let audio_only = queue_kind(&download.item) == "audio";
            let mut hint: Value = serde_json::from_str(&engine_hint(None, &download.item, 0, audio_only, false, false))?;
            if let Some(path) = download.subtitle_path()
                && let Ok(url) = url::Url::from_file_path(path)
            {
                let sub = download
                    .item
                    .media
                    .first()
                    .and_then(|m| m.parts.first())
                    .and_then(|p| p.subtitle_streams().find(|s| s.selected && s.is_external()));
                hint["externalSubtitles"] = json!([{"url":url.as_str(),"format":sub.and_then(|s|s.codec.as_deref()),"language":sub.and_then(|s|s.language_code.as_deref())}]);
            }
            opts.push((ENGINE_HINT, hint.to_string()));
        }
        if let Some(sub) = download.subtitle_path() {
            opts.push(("sub-file", sub));
        }
        mpv.loadfile(&path, "append", &opts).await?;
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
                            preview_media: 0,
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
                            marker: None,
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
