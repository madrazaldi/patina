//! The settings that every front end shows the same way: what each is called, what it does and
//! which values it takes. Front ends draw a control per [`Kind`] and save through [`set`].

use anyhow::{Result, anyhow, ensure};
use serde::Serialize;
use serde_json::{Value, json};

use crate::config::{self, Settings};
use crate::state::AppState;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Kind {
    Toggle,
    Choice { options: Vec<(String, String)> },
    Number { min: i64, max: i64, step: i64, unit: String },
    Text { placeholder: String },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Field {
    /// `section.name` in the settings file.
    pub key: String,
    pub label: String,
    pub help: String,
    pub control: Kind,
    pub value: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub title: String,
    pub fields: Vec<Field>,
}

fn choice(options: &[(&str, &str)]) -> Kind {
    Kind::Choice { options: options.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() }
}

fn number(min: i64, max: i64, step: i64, unit: &str) -> Kind {
    Kind::Number { min, max, step, unit: unit.into() }
}

/// The value at `section.name[.name]`, `null` when unset.
fn read(settings: &Value, key: &str) -> Value {
    key.split('.').try_fold(settings, |v, k| v.get(k)).cloned().unwrap_or(Value::Null)
}

/// Every setting of this kind, grouped, with its value now.
pub fn groups(app: &AppState) -> Vec<Group> {
    fields(&app.settings(), crate::platform::embedded())
}

fn fields(settings: &Settings, embedded: bool) -> Vec<Group> {
    let now = serde_json::to_value(settings).unwrap_or_default();
    let f = |key: &str, label: &str, help: &str, control: Kind| Field { key: key.into(), label: label.into(), help: help.into(), value: read(&now, key), control };
    let hours: Vec<(String, String)> = (0..24).map(|h| (h.to_string(), format!("{h:02}:00"))).collect();
    let qualities = Kind::Choice { options: config::QUALITIES.iter().map(|q| (q.id.to_string(), if q.kbps.is_none() { "Original".to_string() } else { q.label.to_string() })).collect() };
    let mut playback = vec![
        f("player.smart_play", "Play the recommended version", "Start the copy that suits this connection and your preferences best, from any of your servers.", Kind::Toggle),
        f("player.suggest_on_buffering", "Suggest another version when playback keeps stopping", "", Kind::Toggle),
        f("player.up_next_seconds", "Countdown before the next episode", "0 starts it at once.", number(0, 60, 5, "s")),
        f("player.intermission_every", "Intermission after", "Pause after this many episodes in a row; 0 never does.", number(0, 12, 1, "episodes")),
        f("player.intermission_minutes", "Length of an intermission", "0 waits until you press play.", number(0, 60, 5, "min")),
    ];
    if !embedded {
        playback.insert(0, f("player.integrated", "Play inside Patina's window", "Uses mpv's library (libmpv) in the desktop app. Off opens mpv in its own window.", Kind::Toggle));
    }
    let mut subtitles = vec![
        f("player.subtitle_style.scale", "Size", "Percent of normal.", number(25, 300, 5, "%")),
        f("player.subtitle_style.color", "Colour", "", choice(&[("", "Default"), ("#FFFFFF", "White"), ("#FFFF66", "Yellow"), ("#66FFFF", "Cyan"), ("#C0C0C0", "Grey")])),
        f("player.subtitle_style.background", "Background box", "", choice(&[("", "Default"), ("true", "On"), ("false", "Off")])),
        f("player.subtitle_style.position", "Height on screen", "100 is the bottom.", number(0, 100, 5, "%")),
        f("player.subtitle_style.font", "Font", "", Kind::Text { placeholder: "Default".into() }),
        f("player.subtitle_style.override_ass", "Restyle subtitles that bring their own look", "", choice(&[("", "Default"), ("true", "On"), ("false", "Off")])),
    ];
    if embedded {
        // Subtitles with their own look are always drawn as made there.
        subtitles.pop();
    }
    let downloads = vec![
        f("downloads.quality", "Quality", "Anything but Original is converted by the server first, to save space.", qualities),
        f("downloads.subtitles", "Subtitle files", "", choice(&[("preferred", "The ones playback would use"), ("all", "All"), ("none", "None")])),
        f("downloads.wifi_only", "Only on Wi-Fi or a cable", "", Kind::Toggle),
        f("downloads.scheduled", "Only at certain hours", "", Kind::Toggle),
        f("downloads.from_hour", "From", "", Kind::Choice { options: hours.clone() }),
        f("downloads.to_hour", "Until", "", Kind::Choice { options: hours }),
        f("downloads.limit_kbs", "Speed limit", "0 is no limit.", number(0, 1_000_000, 500, "KB/s")),
    ];
    let mut general = vec![f("app.reduce_motion", "Reduce motion", "", choice(&[("system", "As the system does"), ("on", "On"), ("off", "Off")]))];
    if !embedded {
        general.push(f("app.check_updates", "Look for updates", "Asks GitHub once a day.", Kind::Toggle));
        general.push(f("app.credentials", "Keep sign-in tokens in", "", choice(&[("auto", "The system's credential store"), ("file", "The settings file")])));
    }
    [("Playback", playback), ("Subtitle style", subtitles), ("Downloads", downloads), ("Home", vec![f("unified.home", "Show every server on Home", "One Continue Watching and one Recently Added for all your servers.", Kind::Toggle)]), ("App", general)]
        .into_iter()
        .map(|(title, fields)| Group { title: title.into(), fields })
        .collect()
}

/// Save one of these settings. Only the keys [`groups`] lists are accepted.
pub fn set(app: &AppState, key: &str, value: Value) -> Result<()> {
    app.try_update_settings(|s| apply(s, key, value))?;
    if key.starts_with("player.subtitle_style") {
        crate::player::tune(app, crate::controls::Tune::SubtitleStyle);
    }
    if key.starts_with("downloads.") {
        crate::downloads::resume(app);
    }
    Ok(())
}

fn apply(settings: &mut Settings, key: &str, value: Value) -> Result<()> {
    let field = fields(settings, false).into_iter().flat_map(|g| g.fields).find(|f| f.key == key).ok_or_else(|| anyhow!("There is no setting called {key}."))?;
    let value = check(&field, value)?;
    let mut all = serde_json::to_value(&*settings)?;
    let mut at = &mut all;
    let mut names = key.split('.').peekable();
    while let Some(name) = names.next() {
        let object = at.as_object_mut().ok_or_else(|| anyhow!("There is no setting called {key}."))?;
        if names.peek().is_none() {
            object.insert(name.into(), value);
            break;
        }
        at = object.entry(name).or_insert(json!({}));
    }
    *settings = serde_json::from_value(all)?;
    Ok(())
}

/// Bring a value into the shape and range its control allows.
fn check(field: &Field, value: Value) -> Result<Value> {
    let optional = field.key.starts_with("player.subtitle_style.");
    let as_text = |v: &Value| match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    };
    match &field.control {
        Kind::Toggle => value.as_bool().map(Value::Bool).ok_or_else(|| anyhow!("{} is on or off.", field.label)),
        Kind::Choice { options } => {
            let text = as_text(&value);
            ensure!(options.iter().any(|(id, _)| *id == text), "“{text}” is not a choice for {}.", field.label);
            Ok(match text.as_str() {
                "" => Value::Null,
                "true" | "false" => json!(text == "true"),
                t if field.key.ends_with("_hour") => json!(t.parse::<u32>()?),
                t => json!(t),
            })
        }
        Kind::Number { min, max, .. } => {
            let n = value.as_i64().or_else(|| value.as_f64().map(|f| f.round() as i64)).or_else(|| as_text(&value).trim().parse().ok());
            match n {
                Some(n) => Ok(json!(n.clamp(*min, *max))),
                None if optional && as_text(&value).trim().is_empty() => Ok(Value::Null),
                None => Err(anyhow!("{} is a number.", field.label)),
            }
        }
        Kind::Text { .. } => {
            let text = as_text(&value).trim().to_string();
            Ok(if text.is_empty() && optional { Value::Null } else { json!(text) })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_field_exists_in_the_settings() {
        let settings = Settings::default();
        for f in fields(&settings, false).into_iter().flat_map(|g| g.fields) {
            let optional = f.key.starts_with("player.subtitle_style.");
            assert!(optional || !f.value.is_null(), "{} is not a setting", f.key);
            if let Kind::Choice { options } = &f.control
                && !optional
            {
                let now = f.value.as_str().map(str::to_string).unwrap_or_else(|| f.value.to_string());
                assert!(options.iter().any(|(id, _)| *id == now), "{} can't show {now}", f.key);
            }
        }
    }

    #[test]
    fn values_are_checked_and_kept_in_range() {
        let mut s = Settings::default();
        apply(&mut s, "downloads.limit_kbs", json!("2500")).unwrap();
        apply(&mut s, "downloads.from_hour", json!("23")).unwrap();
        apply(&mut s, "player.subtitle_style.scale", json!(9000)).unwrap();
        apply(&mut s, "player.subtitle_style.background", json!("true")).unwrap();
        assert_eq!((s.downloads.limit_kbs, s.downloads.from_hour), (2500, 23));
        assert_eq!((s.player.subtitle_style.scale, s.player.subtitle_style.background), (Some(300), Some(true)));
        apply(&mut s, "player.subtitle_style.scale", json!("")).unwrap();
        assert_eq!(s.player.subtitle_style.scale, None);
        assert!(apply(&mut s, "downloads.quality", json!("8k")).is_err());
        assert!(apply(&mut s, "auth.token", json!("x")).is_err(), "only listed settings can be set");
    }
}
