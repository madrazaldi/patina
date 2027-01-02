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
    for (i, download) in files.iter().enumerate() {
        let files: Vec<(String, i64)> = download.files().into_iter().map(|(f, ms)| (f.to_string(), ms)).collect();
        let first = files.first().map(|(f, _)| f.clone()).ok_or_else(|| anyhow!("Downloaded file is missing"))?;
        let path = if crate::platform::embedded() { first } else { joined(&files) };
        let mut opts = vec![
            ("force-media-title", download.item.full_title()),
            ("start", format!("{:.3}", crate::offline::position(download) as f64 / 1000.0)),
        ];
        if crate::platform::embedded() {
            let audio_only = queue_kind(&download.item) == "audio";
            let hint = engine_hint(None, &download.item, 0, audio_only, false, false, if files.len() > 1 { &files } else { &[] });
            opts.push((ENGINE_HINT, with_sidecars(&hint, download)));
        }
        mpv.loadfile(&path, "append", &opts).await?;
        if !crate::platform::embedded() {
            // Only cosmetic, and mpv before 0.42 cannot do it.
            let _ = mpv.set_playlist_title(i, &download.item.full_title()).await;
        }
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
            Event::FileLoaded => {
                played_any = true;
                if let Some(d) = np.as_ref().and_then(|n| files.get(n.queue_pos)) {
                    add_sidecars(&mpv, d).await;
                }
            }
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

/// Give mpv the subtitle files bundled with a download, starting with the one that was chosen.
async fn add_sidecars(mpv: &Mpv, d: &crate::downloads::Download) {
    if d.subtitles.is_empty() {
        return;
    }
    let present: Vec<String> = mpv
        .get_property("track-list")
        .await
        .map(|list| tracks(&list).iter().filter_map(|t| t["external-filename"].as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    for (label, language, selected, files) in sidecar_tracks(d) {
        let url = if crate::platform::embedded() { files[0].0.clone() } else { joined(&files) };
        // mpv finds files named like the video by itself; adding them again would list them twice.
        if files.len() == 1 && present.contains(&url) && !selected {
            continue;
        }
        // `cached` is mpv's: select it, and don't add it twice.
        let flag = match (selected, crate::platform::embedded()) {
            (true, true) => "select",
            (true, false) => "cached",
            _ => "auto",
        };
        if let Err(e) = mpv.sub_add(&url, flag, &label, &language).await {
            tracing::debug!("could not add downloaded subtitles: {e}");
        }
    }
}

/// `hint` with the bundled subtitle files, which an embedded engine has to know from the start.
fn with_sidecars(hint: &str, d: &crate::downloads::Download) -> String {
    let mut hint: Value = serde_json::from_str(hint).unwrap_or_default();
    hint["externalSubtitles"] = sidecar_tracks(d)
        .into_iter()
        .map(|(label, language, _, files)| {
            let files: Vec<String> = files.into_iter().map(|(f, _)| f).collect();
            let format = std::path::Path::new(&files[0]).extension().map(|e| e.to_string_lossy().into_owned());
            json!({ "url": files[0], "title": label, "language": language, "format": format, "files": files })
        })
        .collect();
    hint.to_string()
}

type SidecarTrack = (String, String, bool, Vec<(String, i64)>);

/// The bundled subtitle files as tracks: a track of a film in several files has one per file.
fn sidecar_tracks(d: &crate::downloads::Download) -> Vec<SidecarTrack> {
    let durations: Vec<i64> = match &d.quality {
        // Converted into one file, but its subtitles are still per original file.
        Some(_) => d.item.media.get(d.media_index.unwrap_or(0)).map(|m| m.parts.iter().map(|p| p.duration.unwrap_or(0)).collect()).unwrap_or_default(),
        None => d.parts.iter().map(|p| p.duration_ms).collect(),
    };
    let length = |part: usize| durations.get(part).copied().unwrap_or(0);
    let parts = durations.len().max(1);
    let mut out: Vec<SidecarTrack> = Vec::new();
    let mut used = std::collections::HashSet::new();
    for (i, s) in d.subtitles.iter().enumerate().filter(|(_, s)| s.part == 0) {
        used.insert(i);
        let mut files = vec![(Some(s.file.clone()), length(0))];
        for part in 1..parts {
            let twin = d.subtitles.iter().enumerate().find(|(j, t)| t.part == part && t.label == s.label && t.language == s.language && !used.contains(j));
            used.extend(twin.map(|(j, _)| j));
            files.push((twin.map(|(_, t)| t.file.clone()), length(part)));
        }
        out.push((s.label.clone(), s.language.clone(), s.selected, fill_gaps(files)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::downloads::{Download, Part, Sidecar};

    #[test]
    fn bundled_subtitles_of_every_part_become_one_track() {
        let sub = |file: &str, label: &str, part: usize, selected: bool| Sidecar { file: file.into(), label: label.into(), part, selected, ..Default::default() };
        let part = |ms: i64| Part { duration_ms: ms, ..Default::default() };
        let d = Download {
            parts: vec![part(6000), part(5000)],
            subtitles: vec![sub("1.en.srt", "English", 0, true), sub("1.fr.srt", "French", 0, false), sub("2.en.srt", "English", 1, true)],
            ..Default::default()
        };
        let tracks = sidecar_tracks(&d);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].3, [("1.en.srt".to_string(), 6000), ("2.en.srt".to_string(), 5000)]);
        assert!(tracks[0].2);
        assert_eq!(tracks[1].3.len(), 1, "French has no second file; the first still serves");
        let hint: Value = serde_json::from_str(&with_sidecars("{}", &d)).unwrap();
        assert_eq!(hint["externalSubtitles"][0]["url"], "1.en.srt");
        assert_eq!(hint["externalSubtitles"][0]["files"], json!(["1.en.srt", "2.en.srt"]));
    }

    #[test]
    fn a_part_without_subtitles_keeps_those_after_it() {
        let sub = |file: &str, part: usize| Sidecar { file: file.into(), label: "English".into(), part, ..Default::default() };
        let part = |ms: i64| Part { duration_ms: ms, ..Default::default() };
        let mut d =
            Download { parts: vec![part(6000), part(5000), part(4000)], subtitles: vec![sub("1.srt", 0), sub("3.srt", 2)], ..Default::default() };
        let files = |d: &Download| sidecar_tracks(d).remove(0).3;
        assert_eq!(files(&d), [("1.srt".to_string(), 6000), (patina_mpv::NO_SUBTITLES.to_string(), 5000), ("3.srt".to_string(), 4000)]);
        d.parts[1].duration_ms = 0;
        assert_eq!(files(&d), [("1.srt".to_string(), 0)], "nothing says where the third part starts");
    }
}
