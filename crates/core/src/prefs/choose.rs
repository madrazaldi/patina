//! Choosing an audio and subtitle track, and a version, by the rules in force.

#[allow(unused_imports)]
use super::*;

// Languages --------------------------------------------------------------------

/// Names a language goes by; the first is the canonical ISO 639-2 code.
pub(super) const LANGUAGES: &[&[&str]] = &[
    &["eng", "en", "english"],
    &["jpn", "ja", "japanese"],
    &["fra", "fre", "fr", "french"],
    &["deu", "ger", "de", "german"],
    &["spa", "es", "spanish"],
    &["ita", "it", "italian"],
    &["por", "pt", "portuguese"],
    &["rus", "ru", "russian"],
    &["zho", "chi", "zh", "chinese", "mandarin", "cantonese"],
    &["kor", "ko", "korean"],
    &["nld", "dut", "nl", "dutch"],
    &["swe", "sv", "swedish"],
    &["nor", "nob", "nb", "no", "norwegian"],
    &["dan", "da", "danish"],
    &["fin", "fi", "finnish"],
    &["pol", "pl", "polish"],
    &["tur", "tr", "turkish"],
    &["ara", "ar", "arabic"],
    &["heb", "he", "hebrew"],
    &["hin", "hi", "hindi"],
    &["tha", "th", "thai"],
    &["ces", "cze", "cs", "czech"],
    &["hun", "hu", "hungarian"],
    &["ell", "gre", "el", "greek"],
    &["ukr", "uk", "ukrainian"],
    &["ind", "id", "indonesian"],
    &["vie", "vi", "vietnamese"],
    &["ron", "rum", "ro", "romanian"],
    &["bul", "bg", "bulgarian"],
    &["hrv", "hr", "croatian"],
    &["cat", "ca", "catalan"],
    &["fas", "per", "fa", "persian"],
    &["msa", "may", "ms", "malay"],
    &["tam", "ta", "tamil"],
    &["lat", "la", "latin"],
];

/// A language as a comparable key: "en", "eng", "English" and "en-US" are all "eng".
/// Unknown languages are compared by their lowercase name.
pub fn language_key(name: &str) -> String {
    let lower = name.trim().to_ascii_lowercase();
    let base = lower.split([' ', '-', '_', '(']).find(|s| !s.is_empty()).unwrap_or("");
    if matches!(base, "und" | "zxx" | "mis" | "mul" | "unknown") {
        return String::new();
    }
    LANGUAGES.iter().find(|names| names.contains(&base)).map_or_else(|| base.to_string(), |names| names[0].to_string())
}

pub(super) fn stream_lang(s: &Stream) -> Option<String> {
    [&s.language_code, &s.language_tag, &s.language]
        .into_iter()
        .flatten()
        .map(|l| language_key(l))
        .find(|k| !k.is_empty())
}

pub(super) fn titles(s: &Stream) -> String {
    [&s.title, &s.display_title, &s.extended_display_title].into_iter().flatten().map(|t| t.to_lowercase()).collect::<Vec<_>>().join(" | ")
}

/// Commentary and audio-description tracks, spotted by their titles.
pub fn is_commentary(s: &Stream) -> bool {
    let t = titles(s);
    ["commentary", "commentaire", "comentario", "kommentar", "audio description", "audio-description", "described video", "descriptive", "isolated score"]
        .iter()
        .any(|k| t.contains(k))
}

/// Forced-subtitle tracks, by flag or by title.
pub fn is_forced(s: &Stream) -> bool {
    s.forced || titles(s).contains("forced")
}

// Choosing tracks ------------------------------------------------------------

/// The subtitle outcome of a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubPick {
    Off,
    Track(i64),
}

/// The streams rules ask for; `None` leaves Plex's selection alone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Choice {
    pub audio: Option<i64>,
    pub subtitle: Option<SubPick>,
}

/// The stream to keep: the selected one, else the default one, else the first.
pub(super) fn best<'a>(list: &[&'a Stream]) -> Option<&'a Stream> {
    list.iter()
        .copied()
        .min_by_key(|s| (!s.selected, !s.default, s.index.or(s.id).unwrap_or(i64::MAX)))
}

pub(super) fn pick_audio<'a>(r: &Resolved, part: &'a Part) -> Option<&'a Stream> {
    let all: Vec<&Stream> = part.audio_streams().collect();
    let plain: Vec<&Stream> = all.iter().copied().filter(|s| !(r.avoid_commentary && is_commentary(s))).collect();
    let pool = if plain.is_empty() { &all } else { &plain };
    for lang in &r.audio {
        let hits: Vec<&Stream> = pool.iter().copied().filter(|s| stream_lang(s).as_deref() == Some(lang.as_str())).collect();
        if let Some(s) = best(&hits) {
            return Some(s);
        }
    }
    // No preferred language is there; at least step off a commentary track.
    let current = part.audio_streams().find(|s| s.selected);
    if r.avoid_commentary && current.is_some_and(is_commentary) && !plain.is_empty() {
        return best(&plain);
    }
    None
}

/// Best subtitle track of `lang` of the wanted kind, preferring the selected
/// one, then non-SDH tracks.
pub(super) fn pick_kind<'a>(subs: &[&'a Stream], lang: &str, forced: bool) -> Option<&'a Stream> {
    subs.iter()
        .copied()
        .filter(|s| stream_lang(s).as_deref() == Some(lang) && is_forced(s) == forced)
        .min_by_key(|s| (!s.selected, s.hearing_impaired, !s.default, s.index.or(s.id).unwrap_or(i64::MAX)))
}

pub(super) fn pick_full_subtitle<'a>(r: &Resolved, subs: &[&'a Stream]) -> Option<&'a Stream> {
    let plain: Vec<&Stream> = subs.iter().copied().filter(|s| !(r.avoid_commentary && is_commentary(s))).collect();
    let pool = if plain.is_empty() { subs } else { &plain[..] };
    let order: &[bool] = match r.forced {
        ForcedMode::Auto => &[false, true],
        ForcedMode::Prefer => &[true, false],
        ForcedMode::Avoid => &[false],
        ForcedMode::Only => &[true],
    };
    for lang in r.sub_langs() {
        for forced in order {
            if let Some(s) = pick_kind(pool, lang, *forced) {
                return Some(s);
            }
        }
    }
    None
}

pub(super) fn pick_subtitle(r: &Resolved, part: &Part, audio: Option<&Stream>) -> Option<SubPick> {
    let subs: Vec<&Stream> = part.subtitle_streams().collect();
    match r.subtitles {
        SubtitleMode::Keep => None,
        SubtitleMode::Off => Some(SubPick::Off),
        SubtitleMode::Always => pick_full_subtitle(r, &subs).map(|s| SubPick::Track(s.id.unwrap_or_default())),
        SubtitleMode::Foreign => {
            let audio_lang = audio.and_then(stream_lang);
            let native = audio_lang.is_some_and(|l| r.native().contains(&l));
            if native {
                // Only the foreign dialogue: a forced track in a subtitle language, else nothing.
                let forced = if r.forced == ForcedMode::Avoid {
                    None
                } else {
                    r.sub_langs().iter().find_map(|lang| pick_kind(&subs, lang, true))
                };
                Some(forced.map_or(SubPick::Off, |s| SubPick::Track(s.id.unwrap_or_default())))
            } else {
                pick_full_subtitle(r, &subs).map(|s| SubPick::Track(s.id.unwrap_or_default()))
            }
        }
    }
}

/// The audio and subtitle streams `rules` ask for in `part`. The choice may
/// name streams that are already selected.
pub fn choose_streams(r: &Resolved, part: &Part) -> Choice {
    if !r.has_track_rules() {
        return Choice::default();
    }
    let audio = pick_audio(r, part);
    // Subtitles follow the audio that will actually play.
    let playing = audio.or_else(|| part.selected_audio());
    Choice { audio: audio.and_then(|s| s.id), subtitle: pick_subtitle(r, part, playing) }
}

/// Select `choice` in `part`. Returns the stream ids that changed, as Plex
/// takes them (`Some(0)` for subtitles off).
pub fn apply_choice(part: &mut Part, choice: &Choice) -> (Option<i64>, Option<i64>) {
    let mut changed = (None, None);
    if let Some(id) = choice.audio
        && part.audio_streams().any(|s| s.id == Some(id) && !s.selected)
    {
        for s in part.streams.iter_mut().filter(|s| s.stream_type == Some(patina_plex::stream_type::AUDIO)) {
            s.selected = s.id == Some(id);
        }
        changed.0 = Some(id);
    }
    match choice.subtitle {
        Some(SubPick::Off) if part.selected_subtitle().is_some() => {
            for s in part.streams.iter_mut().filter(|s| s.stream_type == Some(patina_plex::stream_type::SUBTITLE)) {
                s.selected = false;
            }
            changed.1 = Some(0);
        }
        Some(SubPick::Track(id)) if part.subtitle_streams().any(|s| s.id == Some(id) && !s.selected) => {
            for s in part.streams.iter_mut().filter(|s| s.stream_type == Some(patina_plex::stream_type::SUBTITLE)) {
                s.selected = s.id == Some(id);
            }
            changed.1 = Some(id);
        }
        _ => {}
    }
    changed
}

// Choosing versions ----------------------------------------------------------

pub(super) fn codec_key(codec: &str) -> String {
    match codec.trim().to_ascii_lowercase().as_str() {
        "hevc" | "h265" | "h.265" | "x265" => "hevc".into(),
        "h264" | "h.264" | "avc" | "x264" | "avc1" => "h264".into(),
        other => other.into(),
    }
}

pub(super) fn media_resolution(m: &Media) -> Option<i32> {
    if let Some(r) = m.video_resolution.as_deref() {
        match r.to_ascii_lowercase().as_str() {
            "4k" | "2160" => return Some(4),
            "1080" => return Some(3),
            "720" => return Some(2),
            "576" | "480" | "sd" => return Some(1),
            _ => {}
        }
    }
    m.height.or_else(|| m.parts.first().and_then(|p| p.video_stream()).and_then(|v| v.height)).map(|h| match h {
        2000.. => 4,
        1000..=1999 => 3,
        700..=999 => 2,
        _ => 1,
    })
}

pub(super) fn media_is_hdr(m: &Media) -> bool {
    if m.parts.first().and_then(|p| p.video_stream()).is_some_and(|v| v.hdr_label().is_some()) {
        return true;
    }
    let name = [&m.title, &m.edition_title].into_iter().flatten().map(|t| t.to_lowercase()).collect::<Vec<_>>().join(" ");
    ["hdr", "dolby vision", "hlg"].iter().any(|k| name.contains(k)) || name.split(|c: char| !c.is_alphanumeric()).any(|w| w == "dv")
}

/// The index of the version of a title that best fits the rules; 0 (Plex's
/// first) when the rules have no version preference or nothing fits better.
pub fn pick_version(r: &Resolved, versions: &[Media]) -> usize {
    if versions.len() < 2 || !r.has_version_rules() {
        return 0;
    }
    versions.iter().enumerate().min_by_key(|(i, m)| (version_cost(r, m), *i)).map_or(0, |(i, _)| i)
}

fn version_cost(r: &Resolved, media: &Media) -> i32 {
    let want = r.resolution.rank();
    let score = |m: &Media| {
        let mut s = 0;
        if let Some(want) = want {
            s += match media_resolution(m) {
                // Closest wins; at equal distance the higher resolution does.
                Some(have) => (have - want).abs() * 100 + i32::from(have < want),
                None => 150,
            };
        }
        if let Some(codec) = &r.codec
            && m.video_codec.as_deref().map(codec_key).as_deref() != Some(codec.as_str())
        {
            s += 20;
        }
        match (r.hdr, media_is_hdr(m)) {
            (HdrMode::Prefer, false) | (HdrMode::Avoid, true) => s += 30,
            _ => {}
        }
        s
    };
    score(media)
}

pub fn for_item(app: &AppState, item: &Metadata) -> Resolved {
    scope_for(app, item).map(|s| effective(&load(), &s, show_of(item)).resolve()).unwrap_or_else(|| Rules::default().resolve())
}

pub fn compatibility(r: &Resolved, m: &Media) -> (i32, bool, bool) {
    let audio = m.parts.iter().any(|p| {
        p.audio_streams().any(|s| stream_lang(s).is_some_and(|l| r.audio.contains(&l)) && !(r.avoid_commentary && is_commentary(s)))
    });
    let sub = m.parts.iter().any(|p| p.subtitle_streams().any(|s| stream_lang(s).is_some_and(|l| r.subtitle_langs.contains(&l))));
    (version_cost(r, m) - i32::from(audio) * 50 - i32::from(sub) * 30, audio, sub)
}
