//! The now-playing bar along the bottom of the window.

#[allow(unused_imports)]
use super::*;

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

/// Plex thumbnail offsets are relative to one part of the selected version.
fn preview_location(parts: &[patina_plex::Part], mut ms: i64) -> Option<(i64, i64)> {
    for (index, part) in parts.iter().enumerate() {
        if index + 1 == parts.len() || ms < part.duration? {
            return Some((part.id?, ms));
        }
        ms -= part.duration?.max(0);
    }
    None
}

pub(super) struct Bar {
    /// The fraction under the pointer while scrubbing, held after release until playback catches up.
    preview: Option<std::sync::Arc<RenderImage>>,
    preview_time: Option<(u64, i64)>,
    preview_task: Option<Task<()>>,
    frame_uid: Option<u64>,
    frame: Option<std::sync::Arc<RenderImage>>,
    mini: bool,
    pub(super) scrub: Option<f32>,
    pub(super) scrubbing: bool,
    /// Bumped with each seek so an older timer doesn't drop a newer target.
    pub(super) seek_gen: u64,
    pub(super) seek_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(super) bar_bounds: Rc<Cell<Bounds<Pixels>>>,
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
            preview: None,
            preview_time: None,
            preview_task: None,
            frame_uid: store(cx).read(cx).now_playing.as_ref().map(|np| np.uid),
            frame: None,
            mini: false,
            scrub: None,
            scrubbing: false,
            seek_gen: 0,
            seek_bounds: Rc::new(Cell::new(Bounds::default())),
            bar_bounds: Rc::new(Cell::new(Bounds::default())),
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
        let uid = s.now_playing.as_ref().map(|np| np.uid);
        if self.frame_uid != uid {
            self.frame_uid = uid;
            self.scrubbing = false;
            self.scrub = None;
            self.preview_task = None;
            self.preview_time = None;
            for old in [self.frame.take(), self.preview.take()].into_iter().flatten() {
                cx.defer(move |cx| cx.drop_image(old, None));
            }
        }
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
        self.preview_task = None;
        self.preview_time = None;
        if let Some(old) = self.preview.take() {
            cx.defer(move |cx| cx.drop_image(old, None));
        }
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

    pub(super) fn seek_line(&mut self, np: &NowPlaying, position: i64, tint: Hsla, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let pct = if np.duration_ms > 0 { (position as f32 / np.duration_ms as f32).clamp(0., 1.) } else { 0. };
        let scrubbing = self.scrub.is_some();
        let ms = (position / 2000) * 2000;
        if self.scrubbing
            && !np.local
            && self.preview_time != Some((np.uid, ms))
            && let Some(media) = np.item.media.get(np.preview_media)
            && let Some((id, offset)) = preview_location(&media.parts, ms)
        {
            let app = core(cx);
            let item = np.item.clone();
            self.preview_time = Some((np.uid, ms));
            self.preview_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(90)).await;
                let image = bg(async move {
                    let server = patina_core::servers::server_of(&app, &item).await.ok()?;
                    let (bytes, _) = server.bytes(&format!("/library/parts/{id}/indexes/sd/{offset}"), &Default::default()).await.ok()?;
                    crate::art::decode(&bytes)
                })
                .await;
                let _ = this.update(cx, |b, cx| {
                    if let Some(old) = std::mem::replace(&mut b.preview, image) {
                        cx.drop_image(old, None);
                    }
                    cx.notify();
                });
            }));
        }
        let focused = self.focus.is_focused(window);
        let line2 = cx.theme().input;
        let (seek_bounds, weak) = (self.seek_bounds.clone(), cx.entity().downgrade());
        div()
            .id("seek")
            .when_some(self.preview.clone(), |d, image| {
                d.child(
                    div()
                        .absolute()
                        .bottom(px(14.))
                        .left(relative(pct.clamp(0., 0.8)))
                        .w(px(160.))
                        .h(px(90.))
                        .child(img(image).size_full().object_fit(ObjectFit::Contain)),
                )
            })
            .group("seek")
            .absolute()
            .top(px(-5.))
            .left_0()
            .right_0()
            .h(px(9.))
            .cursor_pointer()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::seek_key))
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
        let integrated = player::integrated(&core(cx));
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
        let ghost = |id: &'static str, icon: IconName, tip: &'static str| Button::new(id).ghost().icon(icon).tooltip(tip).text_color(muted);
        let toggle_button = |id: &'static str, icon: IconName, tip: &'static str, p: Panel| {
            Button::new(id).ghost().icon(icon).tooltip(tip).text_color(if panel == Some(p) { tint } else { muted }).on_click(move |_, _, cx| toggle(p, cx))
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
                    .tooltip(if np.paused { "Play" } else { "Pause" })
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
            None => match &next {
                Some(next) if np.ending && !np.stop_after => Some(self.up_next(next, cx)),
                _ => None,
            },
        };

        let mut container = v_flex().flex_none();
        if integrated && !is_track {
            window.request_animation_frame();
            if let Some((w, h, data)) = player::frame(&core(cx))
                && let Some(buffer) = image::RgbaImage::from_raw(w, h, data)
            {
                let next = std::sync::Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(buffer)]));
                if let Some(old) = self.frame.replace(next) {
                    let _ = window.drop_image(old);
                }
            }
            if let Some(frame) = self.frame.clone() {
                let height = if self.mini { px(162.) } else { window.viewport_size().height * 0.62 };
                container = container.child(
                    div()
                        .relative()
                        .h(height)
                        .w_full()
                        .bg(black())
                        .when(self.mini, |d| d.absolute().bottom(px(66.)).right(px(10.)).w(px(288.)))
                        .child(img(frame).size_full().object_fit(ObjectFit::Contain))
                        .child(
                            Button::new("mini-player")
                                .absolute()
                                .top_2()
                                .right_2()
                                .label(if self.mini { "Expand" } else { "Mini player" })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.mini = !this.mini;
                                    cx.notify();
                                })),
                        ),
                );
            }
        }
        container
            .child(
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
                    .children(floating),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::preview_location;
    use patina_plex::Part;

    #[test]
    fn previews_use_part_relative_offsets() {
        let mut parts = [
            Part { id: Some(41), duration: Some(2500), ..Default::default() },
            Part { id: Some(42), ..Default::default() },
        ];
        assert_eq!(preview_location(&parts, 2499), Some((41, 2499)));
        assert_eq!(preview_location(&parts, 2500), Some((42, 0)));
        assert_eq!(preview_location(&parts, 4000), Some((42, 1500)));
        parts[0].duration = None;
        assert_eq!(preview_location(&parts, 4000), None);
    }
}
