//! The now-playing bar along the bottom of the window.

#[allow(unused_imports)]
use super::*;
use std::sync::Arc;

// The bar ------------------------------------------------------------------------

pub(super) struct Views {
    pub(super) bar: Entity<Bar>,
}

impl Global for Views {}

/// The bar at the bottom of the window while something plays.
pub fn now_playing_bar(window: &mut Window, cx: &mut App) -> AnyElement {
    if store(cx).read(cx).now_playing.is_none() {
        return div().into_any_element();
    }
    let bar = match cx.try_global::<Views>() {
        Some(v) => v.bar.clone(),
        None => {
            let bar = cx.new(|cx| Bar::new(window, cx));
            cx.set_global(Views { bar: bar.clone() });
            bar
        }
    };
    bar.into_any_element()
}

pub(super) struct Bar {
    /// The fraction under the pointer while scrubbing, held after release until playback catches up.
    pub(super) scrub: Option<f32>,
    pub(super) scrubbing: bool,
    /// Bumped with each seek so an older timer doesn't drop a newer target.
    pub(super) seek_gen: u64,
    pub(super) seek_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(super) bar_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// The fraction under the pointer while it rests on the seek line.
    pub(super) hover: Option<f32>,
    /// Preview pictures of what is playing (`None` inside while the server has none), by item.
    pub(super) previews: Option<(u64, Option<Arc<patina_core::bif::Bif>>)>,
    /// The picture shown last: its number, and it decoded.
    pub(super) preview: Option<(usize, Arc<Image>)>,
    pub(super) focus: FocusHandle,
    pub(super) queue: Entity<QueuePanel>,
    pub(super) lyrics: Entity<LyricsPanel>,
    pub(super) player: Entity<PlayerPanel>,
    pub(super) _subs: Vec<Subscription>,
}

impl Bar {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let ticker = store(cx).read(cx).ticker.clone();
        let subs = vec![cx.observe(&store(cx), |this: &mut Self, _, cx| this.follow(cx)), cx.observe(&ticker, |this: &mut Self, _, cx| this.follow(cx))];
        Self {
            scrub: None,
            scrubbing: false,
            seek_gen: 0,
            seek_bounds: Rc::new(Cell::new(Bounds::default())),
            bar_bounds: Rc::new(Cell::new(Bounds::default())),
            hover: None,
            previews: None,
            preview: None,
            focus: cx.focus_handle().tab_stop(true),
            queue: cx.new(|_| QueuePanel::new()),
            lyrics: cx.new(LyricsPanel::new),
            player: cx.new(|cx| PlayerPanel::new(window, cx)),
            _subs: subs,
        }
    }

    /// Follow the store and the playback ticks.
    pub(super) fn follow(&mut self, cx: &mut Context<Self>) {
        let s = store(cx).read(cx);
        // Drop the held scrub target once playback has caught up with it.
        if let (Some(f), false) = (self.scrub, self.scrubbing)
            && let Some(np) = s.now_playing.as_ref()
            && (np.position_ms - (f as f64 * np.duration_ms as f64) as i64).abs() < 2500
        {
            self.scrub = None;
        }
        // A closed panel opens at the playing entry next time.
        let panel = s.panel;
        if panel != Some(Panel::Queue) {
            self.queue.update(cx, |q, _| q.placed = false);
        }
        if panel != Some(Panel::Player) {
            self.player.update(cx, |p, _| p.placed = false);
        }
        cx.notify();
    }

    pub(super) fn fraction(&self, x: Pixels) -> f32 {
        let b = self.seek_bounds.get();
        if b.size.width <= px(0.) {
            return 0.;
        }
        ((x - b.left()) / b.size.width).clamp(0., 1.)
    }

    /// Fetch the preview pictures once the pointer shows interest in seeking.
    fn want_previews(&mut self, cx: &mut Context<Self>) {
        let Some(uid) = store(cx).read(cx).now_playing.as_ref().map(|n| n.uid) else { return };
        if self.previews.as_ref().is_some_and(|(u, _)| *u == uid) {
            return;
        }
        self.previews = Some((uid, None));
        self.preview = None;
        let app = core(cx);
        cx.spawn(async move |this, cx| {
            let found = bg(async move { patina_core::bif::current(&app).await }).await;
            this.update(cx, |b, cx| {
                b.previews = Some((uid, found));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The time under the pointer, with its preview picture when there is one.
    fn seek_preview(&mut self, np: &NowPlaying, cx: &mut Context<Self>) -> Option<AnyElement> {
        let f = self.scrub.filter(|_| self.scrubbing).or(self.hover)?;
        let ms = (f as f64 * np.duration_ms as f64) as i64;
        if let Some((uid, Some(bif))) = &self.previews
            && *uid == np.uid
        {
            let (n, jpeg) = bif.at(ms);
            if self.preview.as_ref().is_none_or(|(shown, _)| *shown != n) {
                self.preview = Some((n, Arc::new(Image::from_bytes(ImageFormat::Jpeg, jpeg.to_vec()))));
            }
        }
        let chapter = store(cx).read(cx).playback.as_ref().and_then(|p| p.chapters.iter().rev().find(|c| c.time_ms <= ms)).map(|c| c.title.clone()).filter(|t| !t.is_empty());
        let width = px(if self.preview.is_some() { 200. } else { 64. });
        let bounds = self.seek_bounds.get();
        let left = (bounds.size.width * f - width / 2.).clamp(px(4.), (bounds.size.width - width - px(4.)).max(px(4.)));
        Some(
            v_flex()
                .absolute()
                .left(left)
                .bottom(px(66.))
                .w(width)
                .items_center()
                .gap_1()
                .p_1()
                .rounded(px(8.))
                .border_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().popover)
                .shadow_lg()
                .children(self.preview.as_ref().map(|(_, image)| img(image.clone()).w_full().h(px(108.)).rounded(px(5.)).object_fit(ObjectFit::Contain)))
                .when_some(chapter.filter(|_| self.preview.is_some()), |d, t| d.child(div().max_w_full().truncate().text_xs().text_color(cx.theme().muted_foreground).child(t)))
                .child(div().text_xs().child(format::clock(ms)))
                .into_any_element(),
        )
    }

    /// Seek to `ms`, holding the target on the line for a moment so it doesn't jump back.
    pub(super) fn seek_to(&mut self, ms: i64, duration: i64, cx: &mut Context<Self>) {
        if duration > 0 {
            self.scrub = Some(ms as f32 / duration as f32);
        }
        send(Control::SeekTo(ms as f64 / 1000.), cx);
        self.seek_gen += 1;
        let generation = self.seek_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            this.update(cx, |b, cx| {
                if b.seek_gen == generation && !b.scrubbing {
                    b.scrub = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn release(&mut self, cx: &mut Context<Self>) {
        if !self.scrubbing {
            return;
        }
        self.scrubbing = false;
        let Some(np) = store(cx).read(cx).now_playing.clone() else { return };
        if let Some(f) = self.scrub {
            self.seek_to((f as f64 * np.duration_ms as f64) as i64, np.duration_ms, cx);
        }
    }

    /// Arrows seek 5 s, PageUp/PageDown 60 s, Home/End jump to the ends; repeated presses build on the pending target.
    pub(super) fn seek_key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(np) = store(cx).read(cx).now_playing.clone() else { return };
        let m = &e.keystroke.modifiers;
        if np.duration_ms <= 0 || m.alt || m.control || m.platform {
            return;
        }
        let now = self.scrub.map_or(np.position_ms, |f| (f as f64 * np.duration_ms as f64) as i64);
        let to = match e.keystroke.key.as_str() {
            "left" | "down" => now - 5000,
            "right" | "up" => now + 5000,
            "pagedown" => now - 60_000,
            "pageup" => now + 60_000,
            "home" => 0,
            // Stop just short of the end so End never skips to the next item by itself.
            "end" => np.duration_ms - 1000,
            _ => return,
        };
        cx.stop_propagation();
        self.seek_to(to.clamp(0, (np.duration_ms - 1000).max(0)), np.duration_ms, cx);
    }

    pub(super) fn seek_line(&self, np: &NowPlaying, position: i64, tint: Hsla, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let pct = if np.duration_ms > 0 { (position as f32 / np.duration_ms as f32).clamp(0., 1.) } else { 0. };
        let scrubbing = self.scrub.is_some();
        let focused = self.focus.is_focused(window);
        let line2 = cx.theme().input;
        let (seek_bounds, weak) = (self.seek_bounds.clone(), cx.entity().downgrade());
        div()
            .id("seek")
            .group("seek")
            .absolute()
            .top(px(-5.))
            .left_0()
            .right_0()
            .h(px(9.))
            .cursor_pointer()
            .track_focus(&self.focus)
            .role(Role::Slider)
            .aria_label("Position")
            .aria_value(format!("{} of {}", format::clock(position), format::clock(np.duration_ms)))
            .on_key_down(cx.listener(Self::seek_key))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                this.hover = Some(this.fraction(e.position.x));
                this.want_previews(cx);
                cx.notify();
            }))
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                if !over {
                    this.hover = None;
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.scrubbing = true;
                    this.scrub = Some(this.fraction(e.position.x));
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(if focused { 3. } else { 4. }))
                    .h(px(if focused { 3. } else { 1. }))
                    .when(scrubbing || focused, |d| d.bg(line2))
                    .group_hover("seek", |s| s.bg(line2))
                    .child(div().h_full().w(relative(pct)).bg(tint)),
            )
            .child(
                canvas(
                    move |bounds, _, _| seek_bounds.set(bounds),
                    move |_, _, window, _| {
                        // While scrubbing, follow the pointer anywhere in the window.
                        let w = weak.clone();
                        window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                w.update(cx, |b, cx| {
                                    if b.scrubbing {
                                        b.scrub = Some(b.fraction(e.position.x));
                                        cx.notify();
                                    }
                                })
                                .ok();
                            }
                        });
                        let w = weak.clone();
                        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                w.update(cx, |b, cx| b.release(cx)).ok();
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }

    /// An intermission, the countdown to the next episode, or a copy that would play better.
    fn waiting(&mut self, ps: &PlaybackState, cx: &mut Context<Self>) -> Option<AnyElement> {
        let muted = cx.theme().muted_foreground;
        let card = |head: String, title: String, detail: String, yes: (&'static str, Tune), no: Option<(&'static str, Tune)>, cx: &mut Context<Self>| {
            surface(cx)
                .id("waiting")
                .occlude()
                .w(px(440.))
                .p_3()
                .gap_2()
                .child(heading(&head, cx))
                .child(div().text_sm().font_medium().child(title))
                .when(!detail.is_empty(), |d| d.child(div().text_xs().text_color(muted).child(detail)))
                .child(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .when_some(no, |d, (label, t)| d.child(Button::new("wait-no").ghost().small().label(label).on_click(move |_, _, cx| tune(t.clone(), cx))))
                        .child(Button::new("wait-yes").primary().small().label(yes.0).on_click(move |_, _, cx| tune(yes.1.clone(), cx))),
                )
                .into_any_element()
        };
        if let Some(a) = &ps.advice {
            return Some(card("Playback keeps stopping".into(), a.title.clone(), a.detail.clone(), ("Switch", Tune::AcceptAdvice), Some(("Keep this one", Tune::DismissAdvice)), cx));
        }
        let w = ps.pause.as_ref()?;
        let left = w.until_ms.map(|t| (t - now_ms()).max(0));
        if left.is_some() {
            // The countdown moves on its own.
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
            .detach();
        }
        let when = left.map(|ms| format!("Starts in {}", left_label(ms))).unwrap_or_default();
        let head = if w.kind == "intermission" { "Intermission" } else { "Up next" };
        Some(card(head.into(), w.title.clone(), when, ("Continue now", Tune::Continue), None, cx))
    }

    pub(super) fn up_next(&self, next: &Metadata, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let (title, sub) = format::playing_lines(next);
        let bar = self.bar_bounds.clone();
        surface(cx)
            .id("up-next")
            .occlude()
            .w(px(440.))
            .flex_row()
            .items_center()
            .gap_3()
            .py_2p5()
            .pr_2p5()
            .pl_3()
            .on_mouse_down_out(move |e, _, cx| {
                if !bar.get().contains(&e.position) {
                    close_panel(cx);
                }
            })
            .child(
                div()
                    .size_8()
                    .flex_none()
                    .rounded(px(4.))
                    .overflow_hidden()
                    .bg(theme.muted)
                    .children(art_of(next.poster().or(next.thumb.as_deref()), 32., 32., next.server_id()).map(|i| i.size_full().object_fit(ObjectFit::Cover))),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(heading("Up next", cx))
                    .child(
                        div()
                            .text_sm()
                            .truncate()
                            .child(title)
                            .when(!sub.is_empty(), |d| d.child(div().text_color(theme.muted_foreground).child(format!(" · {sub}")))),
                    ),
            )
            .child(Button::new("play-next").outline().small().label("Play now").on_click(|_, _, cx| send(Control::Next, cx)))
            .child(Button::new("stop-after").ghost().small().label("Stop after this").on_click(|_, _, cx| edit(QueueCommand::StopAfter { on: true }, cx)))
            .into_any_element()
    }
}

impl Render for Bar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let s = store(cx).read(cx);
        let Some(np) = s.now_playing.clone() else { return div().into_any_element() };
        let queue = s.queue.clone();
        let playback = s.playback.clone();
        let tint = s.tint();
        let signed_in = s.session.is_some();
        let is_track = np.item.kind() == "track";
        let panel = match s.panel {
            Some(Panel::Queue) if queue.is_some() => Some(Panel::Queue),
            Some(Panel::Lyrics) if is_track => Some(Panel::Lyrics),
            Some(Panel::Player) if playback.is_some() => Some(Panel::Player),
            _ => None,
        };
        // Offline there is no server to ask for artwork; use what the download saved.
        let cover = if np.local {
            s.downloads.iter().find(|d| d.item.rating_key == np.item.rating_key && d.poster.is_some()).map(|d| art(ArtKey::download(d.id.clone())))
        } else {
            let src = if np.item.kind() == "episode" { np.item.thumb.as_deref() } else { np.item.poster() };
            art_of(src, 60., 60., np.item.server_id())
        };
        let next = queue.as_ref().and_then(|q| {
            let i = q.items.iter().position(|e| e.uid == np.uid)?;
            q.items.get(i + 1).map(|e| e.item.clone())
        });
        let (title, sub) = format::playing_lines(&np.item);
        let position = self.scrub.map_or(np.position_ms, |f| (f as f64 * np.duration_ms as f64) as i64);
        let status = if np.live {
            "Live"
        } else if np.local {
            "Offline"
        } else if np.transcoding {
            "Transcode"
        } else {
            "Direct play"
        };
        let item = np.item.clone();
        let muted = theme.muted_foreground;
        let ghost = |id: &'static str, icon: IconName, tip: &'static str| Button::new(id).ghost().icon(icon).named(tip).text_color(muted);
        let toggle_button = |id: &'static str, icon: IconName, tip: &'static str, p: Panel| {
            Button::new(id).ghost().icon(icon).named(tip).text_color(if panel == Some(p) { tint } else { muted }).on_click(move |_, _, cx| toggle(p, cx))
        };

        let left = h_flex()
            .id("np-item")
            .flex_1()
            .flex_basis(relative(0.))
            .min_w_0()
            .gap_3()
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                if signed_in {
                    nav::push(Route::for_item(&item), cx);
                }
            })
            .child(
                div()
                    .size_10()
                    .flex_none()
                    .rounded(px(6.))
                    .overflow_hidden()
                    .bg(theme.muted)
                    .border_1()
                    .border_color(hsla(0., 0., 1., 0.1))
                    .children(cover.map(|i| i.size_full().object_fit(ObjectFit::Cover))),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().font_medium().truncate().child(title))
                    .child(div().text_xs().text_color(muted).truncate().child(sub)),
            );

        let center = h_flex()
            .flex_none()
            .items_center()
            .gap_1()
            .child(ghost("np-prev", IconName::SkipBack, "Previous").disabled(np.queue_pos == 0).on_click(|_, _, cx| send(Control::Previous, cx)))
            .child(ghost("np-back", IconName::RotateCcw, "Back 10 seconds").on_click(|_, _, cx| send(Control::SeekRelative(-10.), cx)))
            .child(
                Button::new("np-play")
                    .primary()
                    .large()
                    .mx_1()
                    .rounded(px(999.))
                    .icon(if np.paused { IconName::Play } else { IconName::Pause })
                    .named(if np.paused { "Play" } else { "Pause" })
                    .on_click(|_, _, cx| send(Control::TogglePause, cx)),
            )
            .child(ghost("np-stop", IconName::Square, "Stop").on_click(|_, _, cx| send(Control::Stop, cx)))
            .child(ghost("np-next", IconName::SkipForward, "Next").disabled(np.queue_pos + 1 >= np.queue_len).on_click(|_, _, cx| send(Control::Next, cx)));

        let chips = playback.as_ref().map(|ps| chips(ps, now_ms())).unwrap_or_default();
        let live_badge = badge(status, cx).when(np.live, |d| d.border_color(tint.opacity(0.4)).bg(tint.opacity(0.1)).text_color(tint));
        let right = h_flex()
            .flex_1()
            .flex_basis(relative(0.))
            .map(|mut d| {
                d.style().flex_grow = Some(1.5);
                d
            })
            .min_w_0()
            .overflow_hidden()
            .justify_end()
            .items_center()
            .gap_2p5()
            .text_xs()
            .text_color(muted)
            .when(np.stop_after, |d| {
                d.child(
                    h_flex()
                        .flex_none()
                        .gap_2()
                        .child(badge("Stops after this", cx))
                        .child(div().id("undo-stop").cursor_pointer().underline().text_color(theme.foreground).child("Undo").on_click(|_, _, cx| edit(QueueCommand::StopAfter { on: false }, cx))),
                )
            })
            .children(chips.into_iter().map(|c| badge(c, cx)))
            .child(live_badge)
            .when(np.queue_len > 1, |d| d.child(div().flex_none().child(format!("{} of {}", np.queue_pos + 1, np.queue_len))))
            .child(div().flex_none().child(if np.live { format::clock(position) } else { format!("{} / {}", format::clock(position), format::clock(np.duration_ms)) }))
            .when(queue.is_some() || is_track || playback.is_some(), |d| {
                d.child(
                    h_flex()
                        .flex_none()
                        .ml_1()
                        .mr(px(-6.))
                        .gap_0p5()
                        .when(playback.is_some(), |d| d.child(toggle_button("np-player", IconName::SlidersHorizontal, "Player controls and diagnostics", Panel::Player)))
                        .when(is_track, |d| d.child(toggle_button("np-lyrics", IconName::MicVocal, "Lyrics", Panel::Lyrics)))
                        .when(queue.is_some(), |d| d.child(toggle_button("np-queue", IconName::ListMusic, "Queue", Panel::Queue))),
                )
            });

        let bar_bounds = self.bar_bounds.clone();
        let max_h = window.viewport_size().height * 0.6;
        let floating = match panel {
            Some(p) => {
                let bar = self.bar_bounds.clone();
                let content: AnyElement = match p {
                    Panel::Queue => self.queue.clone().into_any_element(),
                    Panel::Lyrics => self.lyrics.clone().into_any_element(),
                    Panel::Player => self.player.clone().into_any_element(),
                };
                Some(
                    surface(cx)
                        .id("player-panel")
                        .occlude()
                        .w(px(380.))
                        .max_h(max_h)
                        .when(p == Panel::Lyrics, |d| d.h(max_h))
                        .on_mouse_down_out(move |e, _, cx| {
                            if !bar.get().contains(&e.position) {
                                close_panel(cx);
                            }
                        })
                        .child(content)
                        .into_any_element(),
                )
            }
            None if playback.as_ref().is_some_and(|p| p.pause.is_some() || p.advice.is_some()) => playback.as_ref().and_then(|p| self.waiting(p, cx)),
            None => match &next {
                Some(next) if np.ending && !np.stop_after => Some(self.up_next(next, cx)),
                _ => None,
            },
        };

        let preview = if np.live || np.duration_ms <= 0 || panel.is_some() { None } else { self.seek_preview(&np, cx) };
        div()
            .id("now-playing")
            .relative()
            .flex_none()
            .h(px(60.))
            .px_4()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(canvas(move |bounds, _, _| bar_bounds.set(bounds), |_, _, _, _| {}).absolute().inset_0())
            .child(h_flex().size_full().items_center().gap_6().child(left).child(center).child(right))
            .when(!np.live && np.duration_ms > 0, |d| d.child(self.seek_line(&np, position, tint, window, cx)))
            .children(floating)
            .children(preview)
            .into_any_element()
    }
}
