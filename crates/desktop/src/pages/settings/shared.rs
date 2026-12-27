//! The settings the core describes ([`patina_core::form`]), a card per group.

use super::*;
use patina_core::form::{self, Field, Kind};
use serde_json::Value;

fn save(key: String, value: Value, cx: &mut App) {
    let app = core(cx);
    store::act(cx, blocking(move || form::set(&app, &key, value)), None, false);
}

/// A value as text; empty when unset.
fn plain(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    }
}

/// A box that saves what was typed on Enter or when it loses focus.
fn typed(f: &Field, width: f32, placeholder: String, window: &mut Window, cx: &mut App) -> AnyElement {
    let (key, now) = (f.key.clone(), plain(&f.value));
    let id = ElementId::Name(format!("field-{key}").into());
    let state = window.use_keyed_state(id, cx, |window, cx| {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(now.clone()));
        let sub = cx.subscribe(&input, move |_: &mut (Entity<InputState>, Subscription), input, e: &InputEvent, cx| {
            if matches!(e, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let text = input.read(cx).value().to_string();
                save(key.clone(), text.into(), cx);
            }
        });
        (input, sub)
    });
    let input = state.read(cx).0.clone();
    div().w(px(width)).child(Input::new(&input).small()).into_any_element()
}

fn control(f: &Field, window: &mut Window, cx: &mut App) -> AnyElement {
    let key = f.key.clone();
    let id = ElementId::Name(format!("set-{key}").into());
    match &f.control {
        Kind::Toggle => Switch::new(id).checked(f.value == Value::Bool(true)).on_click(move |on: &bool, _, cx| save(key.clone(), (*on).into(), cx)).into_any_element(),
        Kind::Choice { options } => {
            let options: Vec<(String, SharedString)> = options.iter().map(|(v, l)| (v.clone(), l.clone().into())).collect();
            crate::pages::browse::ui::select(id, Some(px(260.)), options, &plain(&f.value), false, move |v, _, cx| save(key.clone(), v.into(), cx))
        }
        Kind::Number { unit, .. } => h_flex()
            .gap_2()
            .child(typed(f, 90., "Default".into(), window, cx))
            .child(div().w(px(64.)).text_sm().text_color(cx.theme().muted_foreground).child(unit.clone()))
            .into_any_element(),
        Kind::Text { placeholder } => typed(f, 260., placeholder.clone(), window, cx),
    }
}

/// The core's screens that belong with settings.
pub(super) fn links() -> Div {
    h_flex().flex_wrap().justify_end().gap_2().children([("diagnostics", "Diagnostics"), ("servers", "Servers"), ("hidden", "Not interested"), ("setup", "Setup guide")].map(|(id, label)| {
        Button::new(id).outline().small().label(label).on_click(move |_, _, cx| crate::pages::screen::open(id, cx))
    }))
}

pub(super) fn cards(window: &mut Window, cx: &mut App) -> Vec<Div> {
    form::groups(&core(cx))
        .into_iter()
        .map(|g| {
            let rows: Vec<Div> = g
                .fields
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    let c = control(f, window, cx);
                    let help = match crate::player::video::missing(cx).filter(|_| f.key == "player.integrated") {
                        Some(why) => format!("{} Not available: {why}. Install mpv's library (Homebrew: mpv; Debian, Ubuntu: libmpv2; Windows: libmpv-2.dll next to Patina) and start Patina again.", f.help),
                        None => f.help.clone(),
                    };
                    row(i == 0, f.label.clone(), Some(help.into()).filter(|h: &SharedString| !h.is_empty()), None, Some(c), cx)
                })
                .collect();
            card(&g.title, None, None, cx).children(rows)
        })
        .collect()
}
