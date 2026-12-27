//! The player panel: volume, speed, repeat, sleep timer, versions and tracks.

#[allow(unused_imports)]
use super::*;

// The player panel ---------------------------------------------------------------

/// The README promises 0.25x to 4x, as the terminal client and mpv allow.
pub(super) const SPEEDS: [f64; 9] = [0.25, 0.5, 0.75, 1., 1.25, 1.5, 2., 3., 4.];
pub(super) const SLEEPS: [u32; 5] = [15, 30, 45, 60, 90];

/// "12 min" or "40s" until the sleep timer ends.
pub(super) fn left_label(ms: i64) -> String {
    let s = (ms as f64 / 1000.).ceil() as i64;
    if s >= 60 { format!("{} min", (s as f64 / 60.).ceil() as i64) } else { format!("{s}s") }
}

/// Volume, speed, repeat, sleep timer, chapters and playback diagnostics.
pub(super) struct PlayerPanel {
    pub(super) volume: Entity<SliderState>,
    /// When the slider last changed the volume; the player's value wins again a moment later.
    pub(super) dragged_at: Option<Instant>,
    pub(super) chapters: ScrollHandle,
    pub(super) placed: bool,
    pub(super) _subs: Vec<Subscription>,
    /// Counts the sleep timer down, only while one runs.
    pub(super) tick: Option<Task<()>>,
}

impl PlayerPanel {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let volume = cx.new(|_| SliderState::new().min(0.).max(130.).step(1.).default_value(100.));
        let ticker = store(cx).read(cx).ticker.clone();
        let subs = vec![
            cx.subscribe_in(&volume, window, |this, _, e: &SliderEvent, _, cx| {
                if let SliderEvent::Change(v) = e {
                    this.dragged_at = Some(Instant::now());
                    tune(Tune::Volume { value: v.start() as f64 }, cx);
                }
            }),
            cx.observe_in(&store(cx), window, |this: &mut Self, _, window, cx| this.follow(window, cx)),
            cx.observe_in(&ticker, window, |this: &mut Self, _, window, cx| this.follow(window, cx)),
        ];
        Self { volume, dragged_at: None, chapters: ScrollHandle::new(), placed: false, _subs: subs, tick: None }
    }

    /// Show the player's volume (unless the slider was just moved) and run the sleep countdown.
    pub(super) fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ps) = store(cx).read(cx).playback.clone() else {
            self.tick = None;
            return;
        };
        if self.dragged_at.is_none_or(|t| t.elapsed() > Duration::from_secs(1)) && (self.volume.read(cx).value().start() as f64 - ps.volume).abs() > 0.5 {
            let v = ps.volume as f32;
            self.volume.update(cx, |st, cx| st.set_value(v, window, cx));
        }
        // The sleep timer counts down on its own; tick while it runs.
        let counting = ps.sleep.as_ref().is_some_and(|s| s.ends_at_ms.is_some());
        if !counting {
            self.tick = None;
        } else if self.tick.is_none() {
            self.tick = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }));
        }
        cx.notify();
    }
}

impl Render for PlayerPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let s = store(cx).read(cx);
        let tint = s.tint();
        let track = s.now_playing.as_ref().is_some_and(|n| n.item.kind() == "track");
        let Some(ps) = s.playback.clone() else { return div().into_any_element() };
        if !self.placed && !ps.chapters.is_empty() {
            self.chapters.scroll_to_top_of_item(ps.chapter.unwrap_or(0).saturating_sub(1));
            self.placed = true;
        }
        let muted = theme.muted_foreground;
        let label = |text: &str| div().w_12().flex_none().text_size(px(10.5)).font_semibold().text_color(muted).child(text.to_uppercase());
        let chip = |id: ElementId, on: bool| {
            Button::new(id)
                .outline()
                .xsmall()
                .rounded(px(999.))
                .px_2p5()
                .text_color(if on { tint } else { muted })
                .when(on, |b| b.border_color(tint.opacity(0.55)))
        };

        let speed = h_flex().items_center().gap_2p5().child(label("Speed")).child(h_flex().flex_wrap().gap_1().children(SPEEDS.iter().enumerate().map(|(i, &v)| {
            chip(("speed", i).into(), (ps.speed - v).abs() < 0.001).label(format!("{v}x")).on_click(move |_, _, cx| tune(Tune::Speed { value: v }, cx))
        })));
        let repeats = [(Repeat::Off, "Off", None), (Repeat::All, "All", Some(IconName::Repeat)), (Repeat::One, "One", Some(IconName::Repeat1))];
        let repeat = h_flex().items_center().gap_2p5().child(label("Repeat")).child(h_flex().flex_wrap().gap_1().children(repeats.into_iter().enumerate().map(|(i, (mode, text, icon))| {
            chip(("repeat", i).into(), ps.repeat == mode).when_some(icon, |b, icon| b.icon(icon)).label(text).on_click(move |_, _, cx| tune(Tune::Repeat { mode }, cx))
        })));
        let end_of_item = ps.sleep.as_ref().is_some_and(|s| s.mode == "endOfItem");
        let sleep = h_flex().items_start().gap_2p5().child(label("Sleep").pt_1()).child(
            h_flex()
                .flex_wrap()
                .gap_1()
                .child(chip("sleep-off".into(), ps.sleep.is_none()).label("Off").on_click(|_, _, cx| tune(Tune::SleepOff, cx)))
                .children(SLEEPS.iter().map(|&m| chip(("sleep", m as usize).into(), false).label(format!("{m}m")).on_click(move |_, _, cx| tune(Tune::SleepMinutes { minutes: m }, cx))))
                .child(chip("sleep-end".into(), end_of_item).label("End of item").on_click(|_, _, cx| tune(Tune::SleepEndOfItem, cx))),
        );
        let left = ps.sleep.as_ref().and_then(|s| s.ends_at_ms).map(|end| (end - now_ms()).max(0));
        let sleep_note = match (left, end_of_item) {
            (Some(ms), _) => Some(format!("Playback stops in {}.", left_label(ms))),
            (None, true) => Some("Playback stops when this item ends.".to_string()),
            _ => None,
        };

        let controls = v_flex()
            .gap_3()
            .child(
                h_flex()
                    .items_center()
                    .gap_2p5()
                    .child(
                        Button::new("mute")
                            .ghost()
                            .small()
                            .icon(if ps.muted { IconName::VolumeX } else { IconName::Volume2 })
                            .named(if ps.muted { "Unmute" } else { "Mute" })
                            .text_color(if ps.muted { tint } else { muted })
                            .on_click(|_, _, cx| tune(Tune::Mute { on: None }, cx)),
                    )
                    .child(div().flex_1().child(Slider::new(&self.volume).accessibility_label("Volume")))
                    .child(div().w_10().text_right().text_sm().text_color(muted).child(format!("{}%", ps.volume.round()))),
            )
            .child(speed)
            .child(repeat)
            .child(sleep)
            .when_some(sleep_note, |d, n| d.child(div().text_xs().text_color(muted).child(n)));

        // Tracks, timing and looks.
        let tracks = |kind: &'static str| -> Vec<_> { ps.tracks.iter().filter(|t| t.kind == kind).cloned().collect() };
        let choose = |kind: &'static str, text: &str| {
            let list = tracks(kind);
            let any = list.iter().any(|t| t.selected);
            (!list.is_empty()).then(|| {
                h_flex().items_start().gap_2p5().child(label(text).pt_1()).child(
                    h_flex()
                        .flex_wrap()
                        .gap_1()
                        .when(kind == "sub", |d| d.child(chip("sub-off".into(), !any).label("Off").on_click(|_, _, cx| tune(Tune::Subtitle { id: None }, cx))))
                        .children(list.into_iter().map(|t| {
                            let id = t.id;
                            chip((kind, id as usize).into(), t.selected)
                                .label(t.label)
                                .on_click(move |_, _, cx| tune(if kind == "sub" { Tune::Subtitle { id: Some(id) } } else { Tune::Audio { id } }, cx))
                        })),
                )
            })
        };
        let step = |id: &'static str, text: &str, value: String, less: Tune, more: Tune, reset: Tune| {
            h_flex()
                .items_center()
                .gap_1()
                .child(div().flex_1().text_xs().text_color(muted).child(text.to_string()))
                .child(Button::new((id, 0usize)).ghost().xsmall().icon(IconName::Minus).named(format!("{text}: less")).on_click(move |_, _, cx| tune(less.clone(), cx)))
                .child(Button::new((id, 1usize)).ghost().xsmall().label(value).tooltip(format!("{text}: reset")).on_click(move |_, _, cx| tune(reset.clone(), cx)))
                .child(Button::new((id, 2usize)).ghost().xsmall().icon(IconName::Plus).named(format!("{text}: more")).on_click(move |_, _, cx| tune(more.clone(), cx)))
        };
        let episode = s.now_playing.as_ref().is_some_and(|n| n.item.kind() == "episode");
        let picture = (!track).then(|| {
            let (sub, audio, scale) = (ps.subtitle_delay, ps.audio_delay, ps.subtitle_scale);
            v_flex()
                .gap_2()
                .children(choose("audio", "Audio"))
                .children(choose("sub", "Subs"))
                .child(step("sub-delay", "Subtitle timing", format!("{sub:+.1} s"), Tune::SubtitleDelay { seconds: sub - 0.1 }, Tune::SubtitleDelay { seconds: sub + 0.1 }, Tune::SubtitleDelay { seconds: 0. }))
                .child(step("audio-delay", "Audio timing", format!("{audio:+.1} s"), Tune::AudioDelay { seconds: audio - 0.1 }, Tune::AudioDelay { seconds: audio + 0.1 }, Tune::AudioDelay { seconds: 0. }))
                .child(step("sub-size", "Subtitle size", format!("{scale}%"), Tune::SubtitleScale { percent: scale.saturating_sub(10) }, Tune::SubtitleScale { percent: scale + 10 }, Tune::SubtitleScale { percent: 100 }))
                .child(
                    h_flex()
                        .gap_1()
                        .when(episode, |d| d.child(Button::new("remember-speed").outline().xsmall().label(format!("Always {}x for this show", ps.speed)).on_click(|_, _, cx| tune(Tune::RememberSpeed, cx))))
                        .when(!video::covers(cx), |d| d.child(Button::new("mpv-stats").outline().xsmall().label("Statistics in mpv").on_click(|_, _, cx| tune(Tune::Stats, cx)))),
                )
        });

        let separator = || div().flex_none().h_px().bg(theme.border);
        let chapters = (!ps.chapters.is_empty()).then(|| {
            v_flex().gap_2().child(heading("Chapters", cx)).child(
                crate::widgets::keep_wheel(v_flex().id("chapters").overflow_y_scroll().restrict_scroll_to_axis().track_scroll(&self.chapters), self.chapters.clone())
                    .mx(px(-4.))
                    .max_h(px(144.))
                    .children(ps.chapters.iter().enumerate().map(|(i, c)| {
                        let current = ps.chapter == Some(i);
                        h_flex()
                            .id(("chapter", i))
                            .flex_none()
                            .gap_2p5()
                            .px_2()
                            .py_1p5()
                            .rounded(px(6.))
                            .text_sm()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.secondary))
                            .when(current, |d| d.text_color(tint))
                            .on_click(move |_, _, cx| tune(Tune::Chapter { index: i }, cx))
                            .child(div().flex_1().min_w_0().truncate().child(if c.title.is_empty() { format!("Chapter {}", i + 1) } else { c.title.clone() }))
                            .child(div().text_color(muted).child(format::clock(c.time_ms)))
                    })),
            )
        });

        let d = &ps.diagnostics;
        let connection = match d.connection.as_ref() {
            Some(c) => {
                let kind = match c.kind.as_str() {
                    "local" => "Local network",
                    "remote" => "Remote",
                    "relay" => "Plex relay",
                    "offline" => "Downloaded file",
                    other => other,
                }
                .to_string();
                h_flex().child(kind).when_some(c.address.clone(), |d, a| d.child(div().text_color(muted).child(format!(" · {a}"))))
            }
            None => h_flex().child("Unknown"),
        };
        let buffer = if d.buffering {
            div().child(d.buffer_percent.map_or("Buffering".to_string(), |p| format!("Buffering, {p}% full")))
        } else if let Some(secs) = d.buffered_secs {
            div().child(format!("{secs:.1} s ahead"))
        } else {
            div().text_color(muted).child("n/a")
        };
        let mut facts: Vec<(&str, AnyElement)> = vec![("Connection", connection.into_any_element()), ("Buffer", buffer.into_any_element())];
        if !track {
            let decoder = match d.hwdec.as_deref() {
                None => "Unknown".to_string(),
                Some("no") => "Software".to_string(),
                Some(hw) => format!("Hardware ({hw})"),
            };
            facts.push(("Decoder", div().child(decoder).into_any_element()));
            facts.push(("Dropped frames", div().child(format!("{} output · {} decoder", d.dropped_frames, d.decoder_dropped_frames)).into_any_element()));
        }
        if let Some(ms) = d.recovered_from_ms {
            facts.push(("Recovered", div().child(format!("Resumed from {} after the connection failed", format::clock(ms))).into_any_element()));
        }
        let diagnostics = v_flex().gap_2().child(heading("Diagnostics", cx)).child(v_flex().gap_1p5().text_xs().children(facts.into_iter().map(|(k, v)| {
            h_flex().items_start().gap_4().child(div().w(px(92.)).flex_none().text_color(muted).child(k)).child(div().flex_1().min_w_0().child(v))
        })));

        v_flex()
            .id("player-controls")
            .size_full()
            .min_h_0()
            .overflow_y_scroll().restrict_scroll_to_axis()
            .p_4()
            .gap_4()
            .child(controls)
            .when_some(picture, |d, p| d.child(separator()).child(p))
            .when_some(chapters, |d, c| d.child(separator()).child(c))
            .child(separator())
            .child(diagnostics)
            .into_any_element()
    }
}
