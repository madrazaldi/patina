//! Which copy of a title to play.
//!
//! A title can be on several servers, in several versions each. [`choices`] gathers every copy,
//! [`rank`] orders them: a file this connection can carry as it is comes first, then the ones
//! that fit the playback preferences (languages, resolution, HDR), then the closer server and
//! the better picture. Each choice says why in words ([`Choice::reasons`]). Playing a particular
//! version or quality by hand always wins over the recommendation.

use std::time::Duration;

use anyhow::Result;
use patina_plex::{Metadata, MetadataOptions};
use serde::Serialize;

use crate::config::{QUALITIES, Quality};
use crate::controls;
use crate::network;
use crate::ops::xsearch::{self, Target};
use crate::player::PlayRequest;
use crate::prefs::{self, Fit, Scope};
use crate::servers;
use crate::state::AppState;

/// How long another server may take to say whether it has the title.
const PER_SERVER: Duration = Duration::from_secs(4);

/// One way to play a title.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Choice {
    pub server_id: String,
    pub server_name: String,
    /// The item on that server, tagged with it unless it is the connected one.
    pub item: Metadata,
    pub media_index: usize,
    /// The preset to convert to when the file is too much for the connection.
    pub quality: Option<String>,
    /// "Home Server · 1080p · HEVC · 8.2 Mbps".
    pub title: String,
    /// Why it is where it is in the list: "Local connection", "Direct play", ...
    pub reasons: Vec<String>,
    pub direct: bool,
    /// `local`, `remote` or `relay`.
    pub connection: String,
    pub score: i64,
}

impl Choice {
    pub fn request(&self) -> PlayRequest {
        PlayRequest { item: self.item.clone(), media_index: Some(self.media_index), quality: Some(self.quality.clone().unwrap_or_else(|| "original".into())), ..Default::default() }
    }

    /// [`Self::request`] for someone who asked for `asked`, going on where they were.
    pub fn request_for(&self, asked: &Metadata) -> PlayRequest {
        let mut request = self.request();
        // The same server knows the position, and a local checkpoint may know better.
        if self.item.server_id() != asked.server_id() {
            request.start_offset_ms = asked.view_offset.max(self.item.view_offset);
        }
        request
    }

    pub(crate) fn advice(&self) -> controls::Advice {
        controls::Advice { title: self.title.clone(), detail: self.reasons.join(" · ") }
    }
}

/// A copy before it is judged.
#[derive(Clone, Debug, Default)]
pub struct Candidate {
    pub server_id: String,
    pub server_name: String,
    pub item: Metadata,
    pub media_index: usize,
    pub connection: String,
    /// Kilobits per second the server has managed lately; `None` when unknown.
    pub speed: Option<u32>,
    pub fit: Fit,
    /// Place in the preferred server order.
    pub order: usize,
}

/// What a connection is assumed to carry until it has been measured.
fn assumed(connection: &str) -> u32 {
    match connection {
        "local" => 200_000,
        // Plex limits relayed streams to 2 Mbps.
        "relay" => 2_000,
        _ => 25_000,
    }
}

/// A file needs some room above its average bitrate for its peaks.
fn carries(speed: u32, kbps: i64) -> bool {
    i64::from(speed) * 10 >= kbps * 13
}

/// The best preset below `kbps` that `speed` carries.
fn preset(speed: u32, kbps: i64) -> Option<&'static Quality> {
    let fits = QUALITIES.iter().filter(|q| q.kbps.is_some_and(|k| carries(speed, i64::from(k)) && i64::from(k) < kbps));
    fits.max_by_key(|q| q.kbps).or_else(|| QUALITIES.iter().filter(|q| q.kbps.is_some()).min_by_key(|q| q.kbps))
}

pub fn judge(c: Candidate) -> Option<Choice> {
    let media = c.item.media.get(c.media_index)?;
    let speed = c.speed.map_or_else(|| assumed(&c.connection), |s| if c.connection == "relay" { s.min(assumed("relay")) } else { s });
    let kbps = media.bitrate.unwrap_or(0);
    let direct = kbps <= 0 || carries(speed, kbps);
    let quality = if direct { None } else { preset(speed, kbps) };
    let version = xsearch::version(media);

    let mut score: i64 = 0;
    let mut reasons = Vec::new();
    match c.connection.as_str() {
        "local" => {
            score += 150;
            reasons.push("Local connection".to_string());
        }
        "relay" => {
            score -= 150;
            reasons.push("Relayed connection".to_string());
        }
        _ => reasons.push("Remote connection".to_string()),
    }
    if direct {
        score += 1000;
        reasons.push("Direct play".to_string());
    } else if let Some(q) = quality {
        // What arrives is the converted picture.
        score += i64::from(q.kbps.unwrap_or(0)) / 200;
        reasons.push(format!("Converted to {} to fit the connection", q.label));
    }
    if c.fit.audio_missing {
        score -= 400;
        reasons.push("No preferred audio".to_string());
    } else if let Some(language) = &c.fit.audio {
        reasons.push(format!("Preferred {language} audio"));
    }
    if c.fit.subtitles_missing {
        score -= 200;
        reasons.push("No preferred subtitles".to_string());
    }
    score -= i64::from(c.fit.distance) * 2;
    if c.fit.quality_asked {
        reasons.push("Preferred quality".to_string());
    }
    // A better picture, but never enough to beat a preference.
    let height = match version.resolution.as_deref() {
        Some("4K") => 60,
        Some("1080p") => 45,
        Some("720p") => 25,
        _ => 0,
    };
    score += height + (kbps / 1000).clamp(0, 30);
    if c.order == 0 {
        score += 40;
    } else {
        score -= 5 * c.order.min(6) as i64;
    }

    let mut bits = vec![c.server_name.clone()];
    bits.extend(version.resolution);
    bits.extend(version.video_codec);
    bits.extend(version.hdr);
    if kbps > 0 {
        bits.push(if kbps >= 1000 { format!("{:.1} Mbps", kbps as f64 / 1000.0) } else { format!("{kbps} kbps") });
    }
    Some(Choice {
        server_id: c.server_id,
        server_name: c.server_name,
        media_index: c.media_index,
        quality: quality.map(|q| q.id.to_string()),
        title: bits.join(" · "),
        reasons,
        direct,
        connection: c.connection,
        score,
        item: c.item,
    })
}

/// Judge every candidate and put the best first.
pub fn rank(candidates: Vec<Candidate>) -> Vec<Choice> {
    let mut out: Vec<Choice> = candidates.into_iter().filter_map(judge).collect();
    out.sort_by_key(|c| std::cmp::Reverse(c.score));
    out
}

/// The versions of `item` on one server.
async fn on_server(app: &AppState, target: &Target, order: usize, item: &Metadata) -> Result<Vec<Candidate>> {
    let session = app.session().ok_or_else(|| anyhow::anyhow!("Not connected to a server."))?;
    let server = servers::server_for(app, Some(&target.id)).await?;
    let here = servers::is_current(app, item.server_id()) && target.current || item.server_id() == Some(target.id.as_str());
    let key = if here {
        item.rating_key.clone()
    } else {
        let Some(guid) = item.guid.as_deref().filter(|g| g.contains("://") && !g.starts_with("local://")) else { return Ok(Vec::new()) };
        let found = server.find_by_guid(guid).await?;
        found.into_iter().find(|m| m.guid.as_deref() == Some(guid) && m.kind() == item.kind()).and_then(|m| m.rating_key)
    };
    let Some(key) = key else { return Ok(Vec::new()) };
    let Some(mut full) = server.metadata(&key, MetadataOptions::default()).await? else { return Ok(Vec::new()) };
    full.set_server_id((!target.current).then_some(target.id.as_str()));
    let connection = controls::connection_info_of(&session, &server, &target.id).kind;
    let speed = network::speed(&target.id, &connection).map(|s| s.kbps);
    let scope = Scope { account: crate::offline::account(&session), server: target.id.clone() };
    Ok((0..full.media.len())
        .map(|i| Candidate {
            server_id: target.id.clone(),
            server_name: target.name.clone(),
            media_index: i,
            connection: connection.clone(),
            speed,
            fit: fit_of(app, &scope, item, &full, i),
            order,
            item: full.clone(),
        })
        .collect())
}

/// The profile's rules live per server; a copy on another server is judged by the rules of the
/// server the title was opened on, unless its own server has some.
fn fit_of(app: &AppState, scope: &Scope, asked: &Metadata, item: &Metadata, index: usize) -> Fit {
    let own = prefs::fit(Some(scope), item, item, index);
    if own != Fit::default() {
        return own;
    }
    prefs::fit(prefs::scope_for(app, asked).as_ref(), asked, item, index)
}

/// Every copy of a movie or episode on the account's servers, best first.
pub async fn choices(app: &AppState, item: &Metadata) -> Vec<Choice> {
    use futures::StreamExt;
    if !matches!(item.kind(), "movie" | "episode") {
        return Vec::new();
    }
    let targets: Vec<(usize, Target)> = crate::unified::members(app).into_iter().filter(|t| t.online).enumerate().collect();
    let found = futures::stream::iter(targets)
        .map(|(order, target)| async move {
            match tokio::time::timeout(PER_SERVER, on_server(app, &target, order, item)).await {
                Ok(Ok(list)) => list,
                Ok(Err(e)) => {
                    tracing::debug!("looking for “{}” on {}: {e:#}", item.title(), target.name);
                    Vec::new()
                }
                Err(_) => Vec::new(),
            }
        })
        .buffer_unordered(xsearch::CONCURRENCY)
        .collect::<Vec<_>>()
        .await;
    rank(found.into_iter().flatten().collect())
}

/// With "play the recommended version" on, turn a plain request to play a title into its best
/// copy. An explicit version, quality or selection is left as it was asked for.
pub async fn apply(app: &AppState, req: PlayRequest) -> PlayRequest {
    let plain = req.media_index.is_none() && req.quality.is_none() && req.selection.is_empty() && !req.live && !req.radio && !req.shuffle;
    if !plain || !app.settings().player.smart_play || !matches!(req.item.kind(), "movie" | "episode") {
        return req;
    }
    let Some(best) = choices(app, &req.item).await.into_iter().next() else { return req };
    let mut chosen = best.request_for(&req.item);
    chosen.resume = req.resume;
    if req.start_offset_ms.is_some() || !req.resume {
        chosen.start_offset_ms = req.start_offset_ms;
    }
    let converted = best.quality.as_deref().and_then(crate::config::quality).and_then(|q| q.kbps);
    if converted.is_none_or(|kbps| app.settings().player.quality().kbps.is_some_and(|cap| cap < kbps)) {
        // The settings' quality still caps what plays by default.
        chosen.quality = None;
    }
    tracing::info!("playing the recommended copy: {}", best.reasons.join(", "));
    chosen
}

/// The copy that is playing.
#[derive(Clone, Copy)]
pub(crate) struct PlayingRef<'a> {
    server: &'a str,
    media_index: usize,
}

pub(crate) struct Playing {
    pub server: String,
    pub media_index: usize,
    pub quality: &'static Quality,
}

fn needed(item: &Metadata, playing: &Playing) -> u32 {
    let file = item.media.get(playing.media_index).and_then(|m| m.bitrate).unwrap_or(0).max(0) as u32;
    playing.quality.kbps.map_or(file, |k| if file > 0 { k.min(file) } else { k })
}

/// Playback could not keep up: this connection is slower than what was asked of it.
pub(crate) fn note_stall(app: &AppState, item: &Metadata, playing: &Playing) {
    let Some(session) = app.session() else { return };
    let tag = item.server_id().map(str::to_string);
    let app = app.clone();
    let kbps = needed(item, playing);
    let id = playing.server.clone();
    app.clone().runtime().spawn(async move {
        if let Ok(server) = servers::server_for(&app, tag.as_deref()).await {
            network::record_stall(&id, &controls::connection_info_of(&session, &server, &id).kind, kbps);
        }
    });
}

/// Something lighter or closer than what is playing, or `None` when nothing would help.
pub(crate) async fn instead_of(app: &AppState, item: &Metadata, playing: &Playing) -> Option<Choice> {
    // Let the stall be written down first: it lowers what this server is trusted with.
    tokio::time::sleep(Duration::from_millis(200)).await;
    lighter(choices(app, item).await, PlayingRef { server: &playing.server, media_index: playing.media_index }, needed(item, playing))
}

fn lighter(choices: Vec<Choice>, playing: PlayingRef, kbps: u32) -> Option<Choice> {
    choices.into_iter().find(|c| {
        let same = c.server_id == playing.server && c.media_index == playing.media_index;
        let takes = c.quality.as_deref().and_then(crate::config::quality).and_then(|q| q.kbps);
        let bitrate = takes.map(i64::from).or_else(|| c.item.media.get(c.media_index).and_then(|m| m.bitrate)).unwrap_or(0);
        if c.server_id == playing.server {
            // From the same server only something smaller helps.
            (!same || takes.is_some()) && (kbps == 0 || bitrate > 0 && bitrate < i64::from(kbps))
        } else {
            true
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn copy(server: &str, order: usize, connection: &str, speed: Option<u32>, resolution: &str, kbps: i64) -> Candidate {
        let item = serde_json::from_value(json!({
            "ratingKey": "1", "type": "movie", "title": "Film",
            "Media": [{ "videoResolution": resolution, "videoCodec": "hevc", "bitrate": kbps, "Part": [{ "id": 1 }] }]
        }))
        .unwrap();
        Candidate { server_id: server.into(), server_name: server.into(), item, connection: connection.into(), speed, order, ..Default::default() }
    }

    fn first(list: Vec<Candidate>) -> Choice {
        rank(list).remove(0)
    }

    #[test]
    fn says_what_it_is_and_why() {
        let mut c = copy("Home Server", 0, "local", None, "1080", 8200);
        c.fit.audio = Some("English".into());
        let c = first(vec![c]);
        assert_eq!(c.title, "Home Server · 1080p · HEVC · 8.2 Mbps");
        assert_eq!(c.reasons, ["Local connection", "Direct play", "Preferred English audio"]);
        assert!(c.quality.is_none());
    }

    #[test]
    fn a_file_the_connection_carries_beats_a_bigger_one() {
        let c = first(vec![copy("far", 0, "remote", Some(10_000), "4k", 60_000), copy("near", 1, "remote", Some(10_000), "1080", 6_000)]);
        assert_eq!((c.server_id.as_str(), c.direct), ("near", true));
        // On a fast connection the better picture wins.
        let c = first(vec![copy("far", 0, "remote", Some(200_000), "4k", 60_000), copy("near", 1, "remote", Some(200_000), "1080", 6_000)]);
        assert_eq!(c.server_id, "far");
    }

    #[test]
    fn too_big_everywhere_is_converted_to_what_fits() {
        let c = first(vec![copy("far", 0, "remote", Some(6_000), "4k", 60_000)]);
        assert!(!c.direct);
        let q = crate::config::quality(c.quality.as_deref().unwrap()).unwrap();
        assert!(q.kbps.unwrap() <= 4_700, "{q:?}");
        assert!(c.reasons.iter().any(|r| r.starts_with("Converted to")));
    }

    #[test]
    fn a_relay_is_the_last_resort() {
        let list = vec![copy("relayed", 0, "relay", Some(90_000), "1080", 8_000), copy("remote", 1, "remote", None, "720", 4_000)];
        assert_eq!(first(list).server_id, "remote");
    }

    #[test]
    fn languages_and_quality_rules_outweigh_the_picture_and_the_order() {
        let (mut a, b) = (copy("a", 0, "local", None, "4k", 40_000), copy("b", 1, "local", None, "1080", 8_000));
        a.fit.audio_missing = true;
        assert_eq!(first(vec![a.clone(), b.clone()]).server_id, "b");
        a.fit = Fit { distance: 100, ..Default::default() };
        assert_eq!(first(vec![a, b]).server_id, "b");
    }

    #[test]
    fn the_preferred_server_breaks_a_tie() {
        assert_eq!(first(vec![copy("b", 1, "remote", None, "1080", 8_000), copy("a", 0, "remote", None, "1080", 8_000)]).server_id, "a");
    }

    #[test]
    fn advice_never_offers_the_copy_that_stalls() {
        let playing = PlayingRef { server: "a", media_index: 0 };
        let list = |speed| rank(vec![copy("a", 0, "remote", Some(speed), "1080", 20_000)]);
        assert_eq!(lighter(list(200_000), playing, 20_000), None);
        // Known to be slow by now, the same file is offered converted.
        assert!(lighter(list(8_000), playing, 20_000).unwrap().quality.is_some());
        let mut two = list(200_000);
        two.extend(rank(vec![copy("b", 1, "local", None, "1080", 20_000)]));
        assert_eq!(lighter(two, playing, 20_000).unwrap().server_id, "b");
    }
}
