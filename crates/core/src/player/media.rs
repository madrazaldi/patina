//! Media URLs and streams: the part to play, transcoding, and mirroring track choices between mpv and Plex.

#[allow(unused_imports)]
use super::*;

/// Split arguments as a shell does, with quotes.
pub fn split_args(s: &str) -> Vec<String> {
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

pub(super) fn part_of(item: &Metadata, media_index: usize) -> Option<&Part> {
    item.media.get(media_index).or(item.media.first())?.parts.first()
}

/// Every file of a version, in playing order.
pub(super) fn parts_of(item: &Metadata, media_index: usize) -> &[Part] {
    item.media.get(media_index).or(item.media.first()).map(|m| m.parts.as_slice()).unwrap_or(&[])
}

pub(super) struct Loaded {
    /// What the player opens: one address, also for a film split over several files.
    pub(super) url: String,
    /// The files behind it when there are several, with their length in ms, for an engine that
    /// joins them itself.
    pub(super) parts: Vec<(String, i64)>,
    /// One per file when the server converts them.
    pub(super) transcode_sessions: Vec<String>,
}

impl Loaded {
    fn new(files: Vec<(String, i64)>, transcode_sessions: Vec<String>) -> Self {
        let several = files.len() > 1;
        let url = match crate::platform::embedded() {
            // Its engine reads `parts` from the hint.
            true => files.first().map(|(url, _)| url.clone()).unwrap_or_default(),
            false => joined(&files),
        };
        Self { url, parts: if several { files } else { Vec::new() }, transcode_sessions }
    }
}

/// mpv's address for files played as one.
pub(super) fn joined(files: &[(String, i64)]) -> String {
    let files: Vec<(String, Option<f64>)> = files.iter().map(|(f, ms)| (f.clone(), (*ms > 0).then_some(*ms as f64 / 1000.0))).collect();
    patina_mpv::joined(&files)
}

/// Whether `item` plays through the transcoder rather than from its file.
pub(super) fn transcoded(item: &Metadata, quality: &Quality, live: bool) -> bool {
    live || (quality.kbps.is_some() && matches!(item.kind(), "movie" | "episode" | "clip" | "trailer"))
}

pub(super) fn media_url(server: &PlexServer, item: &Metadata, media_index: usize, quality: &Quality, live: bool) -> Result<Loaded> {
    let parts = parts_of(item, media_index);
    if transcoded(item, quality, live) {
        let key = item.key.as_deref().ok_or_else(|| anyhow!("item has no key"))?;
        let (mut files, mut sessions) = (Vec::new(), Vec::new());
        for part_index in 0..parts.len().max(1) {
            let session = uuid::Uuid::new_v4().to_string();
            let opts = TranscodeOptions {
                session: session.clone(),
                media_index,
                part_index,
                max_video_bitrate: quality.kbps,
                video_resolution: quality.kbps.map(|_| quality.resolution.to_string()),
                subtitles: "burn".into(),
                ..Default::default()
            };
            files.push((server.transcode_url(key, &opts)?.to_string(), parts.get(part_index).and_then(|p| p.duration).unwrap_or(0)));
            sessions.push(session);
        }
        return Ok(Loaded::new(files, sessions));
    }
    let files = parts
        .iter()
        .map(|p| {
            let key = p.key.as_deref().ok_or_else(|| anyhow!("media part has no key"))?;
            Ok((server.url(key)?.to_string(), p.duration.unwrap_or(0)))
        })
        .collect::<Result<Vec<_>>>()?;
    anyhow::ensure!(!files.is_empty(), "\"{}\" has no playable file", item.title());
    Ok(Loaded::new(files, Vec::new()))
}

/// One subtitle track's file for each part, with the parts' lengths in ms. mpv gets empty
/// subtitles where a part has none; when that can't work, the first file still serves its part.
pub(super) fn fill_gaps(files: Vec<(Option<String>, i64)>) -> Vec<(String, i64)> {
    let gaps = files.iter().any(|(f, _)| f.is_none());
    // An embedded engine opens the files itself, and empty ones need every length to line up.
    let fillable = !crate::platform::embedded() && files.iter().all(|(_, ms)| *ms > 0) && files.iter().skip(1).any(|(f, _)| f.is_some());
    if gaps && !fillable {
        return files.into_iter().next().and_then(|(f, _)| Some((f?, 0))).into_iter().collect();
    }
    files.into_iter().map(|(f, ms)| (f.unwrap_or_else(|| patina_mpv::NO_SUBTITLES.into()), ms)).collect()
}

/// The addresses of `first` (a subtitle stream of the first part) and its counterparts in the
/// other parts: the same language and kind, in the same order.
pub(super) fn sidecar_files(server: &PlexServer, parts: &[Part], first: &patina_plex::Stream) -> Vec<(String, i64)> {
    let same = |s: &patina_plex::Stream| {
        s.is_external() && s.language_code == first.language_code && s.forced == first.forced && s.hearing_impaired == first.hearing_impaired
    };
    let nth = parts.first().map_or(0, |p| p.subtitle_streams().filter(|s| same(s)).position(|s| s.id == first.id).unwrap_or(0));
    let url = |p: &Part| server.url(p.subtitle_streams().filter(|s| same(s)).nth(nth)?.key.as_deref()?).ok().map(|u| u.to_string());
    fill_gaps(parts.iter().map(|p| (url(p), p.duration.unwrap_or(0))).collect())
}

/// The loadfile option an embedded engine reads (see [`crate::platform::Engine`]): what mpv would
/// find out by itself, or show in its own window. JSON with `title`, `subtitle`, `artwork`,
/// `durationMs`, `audioOnly`, `live` and `externalSubtitles` (`url`, `title`, `language`,
/// `forced`, `hearingImpaired`, `format`), the sidecars that `sub-add` will name by URL. A film
/// in several files adds `parts` (`url`, `durationMs`), to be played as one, and `files` to each
/// sidecar: its counterpart for every part.
pub(super) const ENGINE_HINT: &str = "x-patina-item";

pub(super) fn engine_hint(server: Option<&PlexServer>, item: &Metadata, media_index: usize, audio_only: bool, live: bool, sidecars: bool, parts: &[(String, i64)]) -> String {
    let subtitle = match item.kind() {
        "episode" => Some(format!("{} · {}", item.grandparent_title.as_deref().unwrap_or(""), item.episode_code())),
        "track" => Some([item.grandparent_title.as_deref(), item.parent_title.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(" — ")),
        _ => item.year.map(|y| y.to_string()),
    };
    let artwork = server.zip(item.poster()).and_then(|(s, p)| s.image_url(p, 600, 600).ok()).map(|u| u.to_string());
    let externals: Vec<Value> = match (server, sidecars) {
        (Some(server), true) => part_of(item, media_index)
            .map(|p| {
                p.subtitle_streams()
                    .filter(|s| s.is_external())
                    .filter_map(|s| {
                        let url = server.url(s.key.as_deref()?).ok()?;
                        Some(json!({
                            "url": url.to_string(),
                            "title": s.short_label(),
                            "language": s.language_code,
                            "forced": s.forced,
                            "hearingImpaired": s.hearing_impaired,
                            "format": s.codec.clone().or_else(|| s.format.clone()),
                            "files": if parts.len() > 1 {
                                sidecar_files(server, parts_of(item, media_index), s).into_iter().map(|(url, _)| url).collect()
                            } else {
                                Vec::new()
                            },
                        }))
                    })
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    json!({
        "title": item.title(),
        "subtitle": subtitle,
        "artwork": artwork,
        "durationMs": item.duration,
        "audioOnly": audio_only,
        "live": live,
        "externalSubtitles": externals,
        "parts": parts.iter().map(|(url, ms)| json!({ "url": url, "durationMs": ms })).collect::<Vec<_>>(),
    })
    .to_string()
}

/// The state of an item as it starts: from the queue entry alone, since the full item is fetched afterwards.
pub(super) fn begin(item: &Metadata, uid: u64, media_index: usize, transcode_sessions: Vec<String>) -> Current {
    Current {
        uid,
        duration_ms: item.duration.unwrap_or(0),
        detail_pending: item.rating_key.is_some() && item.kind() != "photo",
        item: item.clone(),
        media_index,
        time_ms: 0,
        paused: false,
        reached_end: false,
        transcode_sessions,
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

pub(super) fn timeline_op(c: &Current, state: TimelineState) -> Option<Op> {
    timeline_at(c, state, c.time_ms).map(Op::Timeline)
}

pub(super) fn timeline_at(c: &Current, state: TimelineState, time_ms: i64) -> Option<TimelineUpdate> {
    let (rk, key) = (c.item.rating_key.clone()?, c.item.key.clone()?);
    Some(TimelineUpdate {
        rating_key: rk,
        key,
        state,
        time_ms,
        duration_ms: c.duration_ms,
        play_queue_item_id: c.item.play_queue_item_id,
        session: c.transcode_sessions.first().cloned(),
    })
}

pub(super) fn tracks(list: &Value) -> Vec<&Value> {
    list.as_array().map(|a| a.iter().collect()).unwrap_or_default()
}

/// Select mpv tracks matching the streams chosen in Plex, and add sidecar subtitles.
pub(super) async fn apply_plex_streams(server: &PlexServer, mpv: &Mpv, c: &mut Current) {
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
        let Some(id) = s.id else { continue };
        let files = sidecar_files(server, parts_of(&c.item, c.media_index), s);
        if files.is_empty() {
            continue;
        }
        let url = if crate::platform::embedded() { files[0].0.clone() } else { joined(&files) };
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
pub(super) async fn sync_stream_choice(app: &AppState, server: &PlexServer, mpv: &Mpv, c: &Current, prop: &str, data: &Value) {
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
