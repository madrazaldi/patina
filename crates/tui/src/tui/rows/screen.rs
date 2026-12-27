//! The screens and settings the core describes, as rows.

use patina_core::form::{Field, Kind};
use patina_core::screens::{self, Action, Body, Screen};
use patina_core::stats::Bar;

use super::{Act, Row, Tone, heading, switch};
use crate::item::Item;
use crate::tui::source::Source;

const BAR: usize = 24;

fn bar(fraction: f64, width: usize) -> String {
    let n = (fraction.clamp(0.0, 1.0) * width as f64).round() as usize;
    format!("{}{}", "█".repeat(n), "░".repeat(width - n))
}

/// Choices as rows: the current one is marked, and enter takes one.
fn choices(actions: Vec<Action>, id: &str) -> impl Iterator<Item = Item> {
    actions.into_iter().map(move |a| {
        let (glyph, tone) = if a.selected { ("●", Tone::Accent) } else { ("›", Tone::Accent) };
        let label = a.label.clone();
        Row::new(format!("{id}:{label}"), Act::Do(vec![a])).glyph(glyph, tone).item(label)
    })
}

/// Weeks as columns, the latest first so a narrow column cuts off the oldest, and weekdays as
/// rows, darker for more hours.
fn heatmap(days: &[Bar]) -> Vec<Item> {
    let most = days.iter().map(|d| d.hours).fold(0.0, f64::max).max(0.01);
    let shade = |h: f64| match (h / most * 4.0).ceil() as u8 {
        0 => '·',
        1 => '░',
        2 => '▒',
        3 => '▓',
        _ => '█',
    };
    ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let line: String = days.iter().skip(i).step_by(7).rev().map(|d| shade(d.hours)).collect();
            let hours: f64 = days.iter().skip(i).step_by(7).map(|d| d.hours).sum();
            Row::new(format!("day:{i}"), Act::Info).note(format!("{hours:.1} h")).text("Each column is a week, the latest at the left.").item(format!("{name} {line}"))
        })
        .collect()
}

pub fn screen(s: Screen) -> Vec<Item> {
    let mut out = Vec::new();
    if let Some(text) = s.subtitle.filter(|t| !t.is_empty()) {
        out.push(Row::new("subtitle", Act::Info).glyph(" ", Tone::Dim).text(text.clone()).item(text));
    }
    out.extend(choices(s.actions, "action"));
    for (n, section) in s.sections.into_iter().enumerate() {
        if !section.title.is_empty() {
            out.push(heading(&section.title));
        }
        if let Some(note) = section.note {
            out.push(Row::new(format!("note:{n}"), Act::Info).glyph(" ", Tone::Dim).text(note.clone()).item(note));
        }
        match section.body {
            Body::Shelf { cards, more } => {
                out.extend(cards.into_iter().map(|c| {
                    let mut item = Item::from(c.item);
                    if !c.note.is_empty() {
                        item.meta.extra.insert("patinaNote".into(), c.note.into());
                    }
                    item
                }));
                if let Some(id) = more {
                    out.push(Item::link("More…", "tag", Source::Screen(id), Vec::new()));
                }
            }
            Body::Rows(rows) => out.extend(rows.into_iter().enumerate().map(|(i, r)| {
                let (glyph, tone) = match r.tone {
                    screens::Tone::Plain => ("·", Tone::Dim),
                    screens::Tone::Good => ("✓", Tone::Good),
                    screens::Tone::Warning => ("!", Tone::Accent),
                    screens::Tone::Bad => ("✗", Tone::Error),
                };
                if let Some(item) = r.item.filter(|_| r.actions.is_empty()) {
                    let mut item = Item::from(*item);
                    item.meta.extra.insert("patinaNote".into(), format!("{} · {}", r.detail, r.value).into());
                    return item;
                }
                let selected = r.actions.first().is_some_and(|a| a.selected);
                let act = if r.actions.is_empty() { Act::Info } else { Act::Do(r.actions) };
                let note = [r.fraction.map(|f| bar(f, 10)), Some(r.value.clone()).filter(|v| !v.is_empty())].into_iter().flatten().collect::<Vec<_>>().join(" ");
                let mut row = Row::new(format!("{n}:{i}:{}", r.label), act).glyph(glyph, tone).note(note).kv("Value", r.value);
                if selected {
                    row = row.glyph("●", Tone::Accent);
                }
                if !r.detail.is_empty() {
                    row = row.text(r.detail);
                }
                row.item(r.label)
            })),
            Body::Bars(bars) => {
                let most = bars.iter().map(|b| b.hours).fold(0.0, f64::max).max(0.01);
                out.extend(bars.into_iter().map(|b| {
                    let hours = format!("{} h", b.hours);
                    Row::new(format!("{n}:{}", b.label), Act::Info).note(hours.clone()).kv(&b.label, hours).item(format!("{:<8} {}", b.label, bar(b.hours / most, BAR).trim_end_matches('░')))
                }));
            }
            Body::Days(days) => out.extend(heatmap(&days)),
        }
        out.extend(choices(section.actions, &format!("choice:{n}")));
    }
    out
}

/// A setting and its value now.
pub fn field(f: Field) -> Item {
    let text = value_text(&f);
    let tone = if text == "on" { Tone::Accent } else { Tone::Dim };
    let (label, help) = (f.label.clone(), f.help.clone());
    Row::new(format!("field:{}", f.key), Act::Field(Box::new(f))).glyph("•", tone).note(text.clone()).kv("Value", text).text(help).item(label)
}

/// A value as text a person can edit; empty when unset.
pub fn plain(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Null => String::new(),
        v => v.to_string(),
    }
}

fn value_text(f: &Field) -> String {
    let now = plain(&f.value);
    match &f.control {
        Kind::Toggle => switch(now == "true").into(),
        Kind::Choice { options } => options.iter().find(|(id, _)| *id == now).map_or(now, |(_, l)| l.clone()),
        _ if now.is_empty() => "default".into(),
        Kind::Number { unit, .. } => format!("{now} {unit}"),
        Kind::Text { .. } => now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heatmap_rows_are_weekdays() {
        let days: Vec<Bar> = (0..21).map(|i| Bar { label: i.to_string(), hours: if i == 7 { 4.0 } else { 0.0 } }).collect();
        let rows = heatmap(&days);
        assert_eq!(rows.len(), 7);
        assert_eq!(rows[0].title(), "Mon ·█·");
        assert_eq!(rows[1].title(), "Tue ···");
    }

    #[test]
    fn rows_offer_their_actions() {
        let row = screens::Row { label: "Home".into(), actions: vec![screens::action("server-exclude:a", "Leave out")], ..Default::default() };
        let s = Screen { sections: vec![screens::Section { title: "Servers".into(), note: None, actions: vec![], body: Body::Rows(vec![row]) }], ..Default::default() };
        let items = screen(s);
        assert!(items[0].is_heading());
        assert!(matches!(&items[1].row.as_ref().unwrap().act, Act::Do(a) if a[0].id == "server-exclude:a"));
    }
}
