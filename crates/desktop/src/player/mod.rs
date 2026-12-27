//! Playback chrome: the now-playing bar with its queue, lyrics and player
//! panels, and the playback-failure and resume banners.

use crate::prelude::*;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use patina_core::controls::{PlaybackState, Repeat, Tune};
use patina_core::failure::{self, Recover};
use patina_core::lyrics::Lyrics;
use patina_core::ops;
use patina_core::player::{self, Control, QueueCommand};
use patina_core::state::{NowPlaying, QueueView};
use patina_plex::{Media, Metadata};

use crate::art::{ArtKey, art, art_of};
use crate::core::{Load, bg, blocking, core, message};
use crate::format;
use crate::nav::{self, Route};
use crate::store::{Panel, store};
use crate::theme;

mod bar;
mod lyrics;
mod panel;
mod queue;
pub mod video;

pub use bar::now_playing_bar;
#[allow(unused_imports)]
use {bar::*, lyrics::*, panel::*, queue::*};

/// Send a remote-control command to the running player.
pub fn send(c: Control, cx: &App) {
    let app = core(cx);
    let _guard = crate::core::runtime().enter();
    player::control(&app, c);
}

/// Edit the running queue.
fn edit(c: QueueCommand, cx: &App) {
    let app = core(cx);
    let _guard = crate::core::runtime().enter();
    player::queue(app, c);
}

/// Change volume, speed, repeat, chapter or the sleep timer.
pub fn tune(c: Tune, cx: &App) {
    let app = core(cx);
    let _guard = crate::core::runtime().enter();
    player::tune(&app, c);
}

/// Open the panel `p`, or close it when it is open.
pub fn toggle(p: Panel, cx: &mut App) {
    store(cx).update(cx, |s, cx| {
        s.panel = if s.panel == Some(p) { None } else { Some(p) };
        cx.notify();
    });
}

fn close_panel(cx: &mut App) {
    store(cx).update(cx, |s, cx| {
        if s.panel.is_some() {
            s.panel = None;
            cx.notify();
        }
    });
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Volume, speed, repeat, sleep timer and buffering, when they differ from the defaults.
fn chips(ps: &PlaybackState, now_ms: i64) -> Vec<String> {
    let mut out = Vec::new();
    let d = &ps.diagnostics;
    if d.buffering {
        out.push(d.buffer_percent.map_or("Buffering".to_string(), |p| format!("Buffering {p}%")));
    }
    if ps.muted {
        out.push("Muted".into());
    } else if (ps.volume - 100.).abs() > 0.5 {
        out.push(format!("Vol {}%", ps.volume.round()));
    }
    if (ps.speed - 1.).abs() > 0.001 {
        out.push(format!("{}x", ps.speed));
    }
    match ps.repeat {
        Repeat::Off => {}
        Repeat::One => out.push("Repeat one".into()),
        Repeat::All => out.push("Repeat all".into()),
    }
    if let Some(end) = ps.sleep.as_ref().and_then(|s| s.ends_at_ms) {
        let mins = ((end - now_ms) as f64 / 60_000.).ceil().max(1.);
        out.push(format!("Sleep {mins}m"));
    }
    out
}

/// "1080p H264" for a version of an item.
fn media_label(m: &Media, i: usize) -> String {
    let res = match (&m.video_resolution, m.height) {
        (Some(r), _) if !r.is_empty() && r.chars().all(|c| c.is_ascii_digit()) => format!("{r}p"),
        (Some(r), _) if !r.is_empty() => r.to_uppercase(),
        (_, Some(h)) => format!("{h}p"),
        _ => format!("version {}", i + 1),
    };
    match &m.video_codec {
        Some(c) if !c.is_empty() => format!("{res} {}", c.to_uppercase()),
        _ => res,
    }
}

use crate::widgets::badge;

/// Small uppercase heading used in the panels.
fn heading(text: &str, cx: &App) -> Div {
    div().text_size(px(10.5)).font_semibold().text_color(cx.theme().muted_foreground).child(text.to_uppercase())
}

/// A floating surface anchored to the bar's top-right, styled like a popover.
fn surface(cx: &App) -> Div {
    v_flex()
        .absolute()
        .right_3()
        .bottom(px(68.))
        .bg(cx.theme().popover)
        .text_color(cx.theme().popover_foreground)
        .rounded(px(12.))
        .border_1()
        .border_color(hsla(0., 0., 1., 0.1))
        .shadow_lg()
        .overflow_hidden()
}

// Banners ------------------------------------------------------------------------

/// Why playback failed, with ways to recover.
pub fn failure_banner(_window: &mut Window, cx: &mut App) -> AnyElement {
    let Some(f) = store(cx).read(cx).failure.clone() else { return div().into_any_element() };
    let theme = cx.theme().clone();
    let (title, _) = format::playing_lines(&f.item);
    let recover = |action: Recover| {
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            let app = core(cx);
            let _guard = crate::core::runtime().enter();
            if let Err(e) = failure::recover(&app, action) {
                crate::store::error(cx, message(&e));
            }
        }
    };
    let outline = |id: ElementId, label: String| Button::new(id).outline().small().label(label).text_color(theme.foreground);
    let mut actions = h_flex().mt_2p5().flex_wrap().items_center().gap_1p5();
    if f.can_retry {
        let label = if f.position_ms > 0 { format!("Try again from {}", format::clock(f.position_ms)) } else { "Try again".into() };
        actions = actions.child(outline("fail-retry".into(), label).on_click(recover(Recover::Retry)));
    }
    for (i, m) in f.item.media.iter().enumerate() {
        if i != f.media_index {
            actions = actions.child(outline(("fail-version", i).into(), format!("Try {}", media_label(m, i))).on_click(recover(Recover::Version { index: i })));
        }
    }
    if let Some(q) = &f.lower_quality {
        actions = actions.child(outline("fail-lower".into(), format!("Try {}", q.label)).on_click(recover(Recover::LowerQuality)));
    }
    div()
        .flex_none()
        .px_4()
        .pt_3()
        .child(
            h_flex()
                .items_start()
                .gap_3()
                .py_3()
                .pl_4()
                .pr_2p5()
                .rounded(px(10.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.colors.group_box)
                .text_sm()
                .text_color(theme.danger)
                .child(Icon::new(IconName::TriangleAlert).size_4().mt_0p5().flex_none())
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().font_medium().child(format!("Couldn't play {title}.")))
                        .child(div().truncate().text_color(theme.danger.opacity(0.9)).child(f.reason.clone()))
                        .when_some(f.detail.clone(), |d, detail| d.child(div().mt_0p5().truncate().text_xs().text_color(theme.muted_foreground).child(detail)))
                        .child(actions),
                )
                .child(
                    Button::new("fail-dismiss").ghost().small().icon(IconName::X).named("Dismiss").flex_none().on_click(|_, _, cx| {
                        let app = core(cx);
                        failure::clear(&app);
                    }),
                ),
        )
        .into_any_element()
}

/// The offer to resume the queue that was playing when Patina last stopped.
pub fn resume_banner(_window: &mut Window, cx: &mut App) -> AnyElement {
    let s = store(cx).read(cx);
    let saved = match (&s.saved_queue, &s.now_playing) {
        (Some(saved), None) => saved.clone(),
        _ => return div().into_any_element(),
    };
    let tint = s.tint();
    let theme = cx.theme().clone();
    let (title, sub) = format::playing_lines(&saved.current);
    let muted = theme.muted_foreground;
    let clear = |cx: &mut App| {
        store(cx).update(cx, |s, cx| {
            s.saved_queue = None;
            cx.notify();
        })
    };
    div()
        .flex_none()
        .px_4()
        .pt_3()
        .child(
            h_flex()
                .items_center()
                .gap_3()
                .py_2p5()
                .pl_4()
                .pr_2p5()
                .rounded(px(10.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.colors.group_box)
                .text_sm()
                .child(Icon::new(IconName::Play).size_4().flex_none().text_color(tint))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child("Resume ")
                        .child(div().font_medium().child(title))
                        .when(!sub.is_empty(), |d| d.child(div().text_color(muted).child(format!(" · {sub}"))))
                        .when(saved.position_ms > 0, |d| d.child(div().text_color(muted).child(format!(" at {}", format::clock(saved.position_ms)))))
                        .when(saved.count > 1, |d| d.child(div().text_color(muted).truncate().child(format!(" · {} of {} in the queue", saved.index + 1, saved.count)))),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .items_center()
                        .gap_1p5()
                        .child(Button::new("resume-saved").primary().small().label("Resume").on_click(move |_, _, cx| {
                            let app = core(cx);
                            let _guard = crate::core::runtime().enter();
                            match ops::playback::resume_saved(&app) {
                                Ok(()) => clear(cx),
                                Err(e) => crate::store::error(cx, message(&e)),
                            }
                        }))
                        .child(Button::new("resume-later").ghost().small().label("Not now").on_click(move |_, _, cx| clear(cx)))
                        .child(Button::new("resume-forget").ghost().small().label("Forget").on_click(move |_, _, cx| {
                            clear(cx);
                            let app = core(cx);
                            cx.background_spawn(blocking(move || ops::playback::forget_saved(&app))).detach();
                        })),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    use patina_core::controls::{Diagnostics, SleepState};
    use patina_core::lyrics::Line;

    fn state() -> PlaybackState {
        PlaybackState {
            volume: 100.,
            muted: false,
            speed: 1.,
            repeat: Repeat::Off,
            sleep: None,
            chapters: vec![],
            chapter: None,
            diagnostics: Diagnostics::default(),
            tracks: vec![],
            subtitle_delay: 0.,
            audio_delay: 0.,
            subtitle_scale: 100,
            pause: None,
            advice: None,
        }
    }

    #[test]
    fn chips_only_show_changes() {
        assert!(chips(&state(), 0).is_empty());
        let mut ps = state();
        ps.volume = 80.;
        ps.speed = 1.5;
        ps.repeat = Repeat::One;
        ps.sleep = Some(SleepState { mode: "minutes".into(), ends_at_ms: Some(90_000) });
        assert_eq!(chips(&ps, 0), ["Vol 80%", "1.5x", "Repeat one", "Sleep 2m"]);
        ps.muted = true;
        ps.diagnostics.buffering = true;
        ps.diagnostics.buffer_percent = Some(40);
        assert_eq!(chips(&ps, 89_000)[..2], ["Buffering 40%", "Muted"]);
    }

    #[test]
    fn media_labels() {
        let mut m = Media { video_resolution: Some("1080".into()), video_codec: Some("h264".into()), ..Default::default() };
        assert_eq!(media_label(&m, 0), "1080p H264");
        m.video_resolution = Some("4k".into());
        m.video_codec = None;
        assert_eq!(media_label(&m, 0), "4K");
        let m = Media { height: Some(720), ..Default::default() };
        assert_eq!(media_label(&m, 1), "720p");
        assert_eq!(media_label(&Media::default(), 1), "version 2");
    }

    #[test]
    fn queue_moves() {
        let uids = [1, 2, 3];
        assert!(!moves(&uids, 1, Some(1)));
        assert!(!moves(&uids, 1, Some(2)));
        assert!(moves(&uids, 1, Some(3)));
        assert!(moves(&uids, 1, None));
        assert!(!moves(&uids, 3, None));
        assert!(moves(&uids, 3, Some(1)));
        assert!(!moves(&uids, 9, None));
    }

    #[test]
    fn lyrics_follow_position() {
        let line = |t: Option<i64>| Line { time_ms: t, text: "x".into() };
        let l = Lyrics { synced: true, lines: vec![line(Some(0)), line(None), line(Some(5000)), line(Some(9000))] };
        assert_eq!(active_line(&l, 0), Some(0));
        assert_eq!(active_line(&l, 6000), Some(2));
        assert_eq!(active_line(&l, 20_000), Some(3));
        assert_eq!(active_line(&Lyrics { synced: false, ..l }, 6000), None);
    }

    #[test]
    fn sleep_labels() {
        assert_eq!(left_label(40_000), "40s");
        assert_eq!(left_label(61_000), "2 min");
    }
}
