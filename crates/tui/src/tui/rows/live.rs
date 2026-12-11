//! Rows for live TV (guide, recordings) and server activity.

#[allow(unused_imports)]
use super::*;

// ---- live tv ------------------------------------------------------------------

pub fn clock(ts: i64) -> String {
    use chrono::{Local, TimeZone};
    Local.timestamp_opt(ts, 0).single().map(|d| d.format("%H:%M").to_string()).unwrap_or_default()
}

pub(super) fn when(ts: i64) -> String {
    use chrono::{Local, TimeZone};
    Local.timestamp_opt(ts, 0).single().map(|d| d.format("%a %b %-d, %H:%M").to_string()).unwrap_or_default()
}

pub(super) fn range(p: &Program) -> String {
    format!("{}–{}", clock(p.begins_at), clock(p.ends_at))
}

pub(super) fn program_row(p: &Program, id: String) -> Item {
    let row = Row::new(id, Act::Program { program: Box::new(p.clone()) })
        .glyph(if p.guid.is_some() { "○" } else { " " }, Tone::Dim)
        .note(p.subtitle.clone().unwrap_or_default())
        .kv("Time", range(p))
        .kv("Episode", p.subtitle.clone().unwrap_or_default())
        .text(p.summary.clone().unwrap_or_default());
    row.item(format!("{}  {}", range(p), p.title))
}

/// One row per channel with what's on now; its later listings open as a column.
pub fn guide(channels: &[Channel], now: i64) -> Vec<Item> {
    channels
        .iter()
        .map(|ch| {
            let list: Vec<&Program> = ch.programs.iter().filter(|p| p.ends_at > now).collect();
            let cur = list.first().filter(|p| p.begins_at <= now).copied();
            let next = if cur.is_some() { list.get(1) } else { list.first() }.copied();
            let mut row = Row::new(format!("{}:{}", ch.dvr, ch.id), Act::Channel(Box::new(ch.clone())))
                .glyph(if cur.is_some() { "▶" } else { " " }, Tone::Accent)
                .note(cur.map(|p| p.title.clone()).unwrap_or_else(|| if list.is_empty() { "No guide data".into() } else { "Off air".into() }));
            if let Some(p) = cur {
                let done = ((now - p.begins_at) as f64 / (p.ends_at - p.begins_at).max(1) as f64 * 100.0).clamp(0.0, 100.0);
                row = row.kv("Now", format!("{} · {}", p.title, range(p))).kv("", format!("{}{:.0}% in", p.subtitle.as_ref().map(|s| format!("{s} · ")).unwrap_or_default(), done));
            }
            if let Some(p) = next {
                row = row.kv("Next", format!("{} {}", clock(p.begins_at), p.title));
            }
            row = row.text(cur.and_then(|p| p.summary.clone()).unwrap_or_default());
            let programs = list.iter().enumerate().map(|(i, p)| program_row(p, format!("{}:{}:{i}", ch.dvr, ch.id))).collect();
            let title = match &ch.number {
                Some(n) => format!("{n:>5}  {}", ch.title),
                None => ch.title.clone(),
            };
            let mut it = row.item(title);
            it.link = Some(Box::new(Link { source: Source::Static, items: programs }));
            it
        })
        .collect()
}

pub fn upcoming(r: &Recordings) -> Vec<Item> {
    r.upcoming
        .iter()
        .map(|u| {
            let row = Row::new(format!("rec:{}", u.id), Act::Info)
                .glyph("●", Tone::Accent)
                .note(u.begins_at.map(when).unwrap_or_default())
                .kv("Episode", u.subtitle.clone().unwrap_or_default())
                .kv("When", u.begins_at.map(when).unwrap_or_default())
                .kv("Channel", u.channel.clone().unwrap_or_default())
                .kv("Status", u.status.clone().unwrap_or_default());
            row.item(&u.title)
        })
        .collect()
}

pub fn rules(r: &Recordings) -> Vec<Item> {
    r.rules
        .iter()
        .map(|rule| {
            let row = Row::new(format!("rule:{}", rule.id), Act::Rule(rule.id.clone()))
                .glyph("↻", Tone::Dim)
                .note(rule.kind.clone().unwrap_or_default())
                .kv("Type", rule.kind.clone().unwrap_or_default())
                .text("Deleting a rule stops future recordings; existing recordings are kept.");
            row.item(if rule.title.is_empty() { "Untitled rule" } else { &rule.title })
        })
        .collect()
}

// ---- activity -----------------------------------------------------------------

pub(super) fn up(s: &Option<String>) -> String {
    s.as_deref().unwrap_or("").to_uppercase()
}

/// Background activities (live from the core) and transcoder sessions.
pub fn tasks(activities: &[ServerActivity], t: &Tasks) -> Vec<Item> {
    let mut out = vec![heading("Background activity")];
    if activities.is_empty() {
        out.push(Row::new("idle", Act::Info).item("The server is idle"));
    }
    for a in activities {
        let row = Row::new(format!("act:{}", a.uuid), Act::Activity { uuid: a.uuid.clone(), cancellable: a.cancellable })
            .glyph("⟳", Tone::Accent)
            .note(if a.progress >= 0 { format!("{}%", a.progress) } else { String::new() })
            .kv("Task", a.subtitle.clone().unwrap_or_default())
            .kv("Type", a.kind.clone())
            .kv("Cancel", if a.cancellable { "x" } else { "not cancellable" });
        out.push(row.item(&a.title));
    }
    out.push(heading("Transcoder sessions"));
    if t.transcodes.is_empty() {
        out.push(Row::new("no-transcodes", Act::Info).item("No transcodes running"));
    }
    for (i, tr) in t.transcodes.iter().enumerate() {
        let title = format!("{} → {} · {}", up(&tr.source_video_codec), up(&tr.video_codec), up(&tr.audio_codec));
        let row = Row::new(format!("tr:{}", tr.key.clone().unwrap_or_else(|| i.to_string())), Act::Transcode(tr.key.clone().unwrap_or_default()))
            .glyph("⚙", Tone::Accent)
            .note(tr.progress.map(|p| format!("{p:.0}%")).unwrap_or_default())
            .kv("Context", tr.context.clone().unwrap_or_default())
            .kv("Protocol", tr.protocol.clone().unwrap_or_default())
            .kv("Video", tr.video_decision.clone().unwrap_or_default())
            .kv("Audio", tr.audio_decision.clone().unwrap_or_default())
            .kv("Speed", format!("{:.1}×{}", tr.speed.unwrap_or(0.0), if tr.throttled { " (throttled)" } else { "" }))
            .kv("HW", if tr.transcode_hw_requested { "requested" } else { "" });
        out.push(row.item(title));
    }
    out
}
