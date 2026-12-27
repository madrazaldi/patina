//! The picture of the integrated player: filling the window, as a small player while browsing,
//! or in a window of its own above the others.

use super::*;
use std::sync::Arc;

use futures::StreamExt as _;
use patina_core::screens;

use crate::engine::{Libmpv, Notice};

/// Where the picture is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// The whole window.
    Full,
    /// A corner of the window, with the pages behind it.
    Mini,
    /// Its own window.
    Apart,
}

/// How long the controls stay after the pointer stops.
const LINGER: Duration = Duration::from_millis(2600);

struct Video {
    engine: Arc<Libmpv>,
    frame: Option<Arc<RenderImage>>,
    /// Pictures drawn before, to be freed once the next one is on screen.
    old: Vec<Arc<RenderImage>>,
    mode: Mode,
    stats: bool,
    moved: Instant,
    hide: Option<Task<()>>,
    focus: FocusHandle,
    /// The bar is under the pointer: it must not go away.
    window: Option<AnyWindowHandle>,
    _subs: Vec<Subscription>,
}

struct Handle(Option<Entity<Video>>, Option<String>);

impl Global for Handle {}

/// Offer the integrated player when mpv's library is installed.
pub fn init(cx: &mut App) {
    let app = core(cx);
    let (engine, mut notices) = match Libmpv::new(app.clone()) {
        Ok((engine, notices)) => (Arc::new(engine), notices),
        Err(e) => {
            tracing::info!("no integrated player: {e:#}");
            cx.set_global(Handle(None, Some(message(&e))));
            return;
        }
    };
    player::set_engine(&app, Some(engine.clone()));
    let ticker = store(cx).read(cx).ticker.clone();
    let video = cx.new(|cx| Video {
        engine,
        frame: None,
        old: Vec::new(),
        mode: Mode::Full,
        stats: false,
        moved: Instant::now(),
        hide: None,
        focus: cx.focus_handle(),
        window: None,
        _subs: vec![cx.observe(&ticker, |v: &mut Video, _, cx| {
            if v.stats {
                cx.notify();
            }
        })],
    });
    cx.set_global(Handle(Some(video.clone()), None));
    cx.spawn(async move |cx| {
        while let Some(notice) = notices.next().await {
            video.update(cx, |v, cx| v.on_notice(notice, cx));
        }
    })
    .detach();
}

/// Why there is no integrated player, when there is none.
pub fn missing(cx: &App) -> Option<String> {
    cx.try_global::<Handle>().and_then(|h| h.1.clone())
}

fn current(cx: &App) -> Option<Entity<Video>> {
    let video = cx.try_global::<Handle>()?.0.clone()?;
    let shows = store(cx).read(cx).now_playing.as_ref().is_some_and(|n| n.item.kind() != "track");
    (shows && video.read(cx).frame.is_some()).then_some(video)
}

/// Whether the picture covers the window, with the playback bar as part of it.
pub fn covers(cx: &App) -> bool {
    current(cx).is_some_and(|v| v.read(cx).mode == Mode::Full)
}

/// The picture above the pages, when it is in this window.
pub fn overlay(_: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let video = current(cx)?;
    (video.read(cx).mode != Mode::Apart).then(|| video.into_any_element())
}

/// Whether the only window left is the small one, so closing the main window ends the app.
pub fn alone(cx: &App) -> bool {
    let apart = cx.try_global::<Handle>().and_then(|h| h.0.as_ref()).and_then(|v| v.read(cx).window);
    let windows = cx.windows();
    windows.len() == 1 && apart.is_some_and(|w| w == windows[0])
}

/// mpv's name for a key, with its modifiers.
fn key_name(k: &Keystroke) -> Option<String> {
    let upper = k.key.to_uppercase();
    let name = match k.key.as_str() {
        "space" => "SPACE",
        "enter" => "ENTER",
        "tab" => "TAB",
        "backspace" => "BS",
        "delete" => "DEL",
        "left" => "LEFT",
        "right" => "RIGHT",
        "up" => "UP",
        "down" => "DOWN",
        "pageup" => "PGUP",
        "pagedown" => "PGDWN",
        "home" => "HOME",
        "end" => "END",
        "#" => "SHARP",
        key if key.len() > 1 && key.starts_with('f') => &upper,
        key if key.chars().count() == 1 => k.key_char.as_deref().unwrap_or(key),
        _ => return None,
    }
    .to_string();
    let m = &k.modifiers;
    // Shift is already in a typed character ("H").
    let shift = m.shift && name.chars().count() > 1;
    let prefix: String = [(m.control, "Ctrl+"), (m.alt, "Alt+"), (m.platform, "Meta+"), (shift, "Shift+")].iter().filter(|(on, _)| *on).map(|(_, p)| *p).collect();
    Some(prefix + &name)
}

impl Video {
    fn on_notice(&mut self, notice: Notice, cx: &mut Context<Self>) {
        match notice {
            Notice::Frame => {
                let Some(frame) = self.engine.shared.take() else { return };
                let first = self.frame.is_none();
                self.old.extend(self.frame.replace(frame));
                // A hidden window draws nothing, so nothing would free these.
                while self.old.len() > 4 {
                    let image = self.old.remove(0);
                    cx.drop_image(image, None);
                }
                if first {
                    self.stir(cx);
                    // The pages make room for it.
                    store(cx).update(cx, |_, cx| cx.notify());
                }
            }
            Notice::Ended => {
                self.old.extend(self.frame.take());
                for image in std::mem::take(&mut self.old) {
                    cx.drop_image(image, None);
                }
                self.close_apart(cx);
                self.mode = Mode::Full;
                store(cx).update(cx, |_, cx| cx.notify());
            }
        }
        cx.notify();
    }

    /// The pointer moved: show the controls, and hide them again a moment later.
    fn stir(&mut self, cx: &mut Context<Self>) {
        self.moved = Instant::now();
        self.hide = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LINGER + Duration::from_millis(50)).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        }));
        cx.notify();
    }

    fn set_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if mode != Mode::Full && window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        if mode != Mode::Apart {
            self.close_apart(cx);
        }
        self.mode = mode;
        store(cx).update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    fn close_apart(&mut self, cx: &mut Context<Self>) {
        if let Some(window) = self.window.take() {
            // Not while that window is handling the click that asked for this.
            cx.defer(move |cx| {
                window.update(cx, |_, window, _| window.remove_window()).ok();
            });
        }
    }

    /// Put the picture in a window above the others.
    fn take_apart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_mode(Mode::Apart, window, cx);
        let video = cx.entity();
        let screen = window.display(cx).map(|d| d.bounds()).unwrap_or(window.bounds());
        let extent = size(px(480.), px(270.));
        let bounds = Bounds::new(point(screen.right() - extent.width - px(24.), screen.bottom() - extent.height - px(64.)), extent);
        cx.defer(move |cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: None,
                kind: WindowKind::PopUp,
                focus: false,
                is_movable: true,
                window_min_size: Some(size(px(240.), px(135.))),
                app_id: Some("patina".into()),
                ..Default::default()
            };
            let opened = gpui_kit::open_window(options, cx, {
                let video = video.clone();
                move |_, cx| {
                    cx.new(|cx| {
                        let sub = cx.observe(&video, |_, _, cx| cx.notify());
                        Apart { video, _sub: sub }
                    })
                }
            });
            video.update(cx, |v, cx| match opened {
                Ok((w, _)) => v.window = Some(w),
                Err(e) => {
                    v.mode = Mode::Mini;
                    crate::store::error(cx, format!("The small window could not open: {e:#}"));
                }
            });
        });
    }

    /// The picture itself, telling the engine how large to draw it.
    fn picture(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (frame, shared, this) = (self.frame.clone(), self.engine.shared.clone(), cx.entity().downgrade());
        canvas(
            move |bounds, window, _| {
                let scale = window.scale_factor();
                shared.resize((bounds.size.width / px(1.) * scale) as u32, (bounds.size.height / px(1.) * scale) as u32);
            },
            move |bounds, _, window, cx| {
                window.paint_quad(fill(bounds, black()));
                let Some(frame) = frame else { return };
                if let Err(e) = window.paint_image(bounds, bounds, Corners::default(), frame, 0, false) {
                    tracing::warn!("drawing a frame: {e:#}");
                }
                // The new picture is drawn: the ones before it can go.
                let old = this.update(cx, |v, _| std::mem::take(&mut v.old)).unwrap_or_default();
                for image in old {
                    cx.drop_image(image, Some(window));
                }
            },
        )
        .size_full()
    }

    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        let plain = !k.modifiers.control && !k.modifiers.alt && !k.modifiers.platform;
        match k.key.as_str() {
            // Commands of the app (⌘K, Ctrl+F, …) stay the app's.
            _ if k.modifiers.secondary(cx) => return,
            "f" if plain => window.toggle_fullscreen(),
            "i" if plain => {
                self.stats = !self.stats;
                cx.notify();
            }
            _ => match key_name(k) {
                Some(name) => self.engine.key(&name),
                None => return,
            },
        }
        cx.stop_propagation();
    }

    fn full(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let s = store(cx).read(cx);
        let Some(np) = s.now_playing.clone() else { return div().into_any_element() };
        let playback = s.playback.clone();
        let busy = np.paused || s.panel.is_some() || playback.as_ref().is_some_and(|p| p.pause.is_some() || p.advice.is_some());
        let shown = busy || self.moved.elapsed() < LINGER;
        let (title, sub) = format::playing_lines(&np.item);
        let white = hsla(0., 0., 1., 1.);
        let button = |id: &'static str, icon: IconName, tip: &'static str| Button::new(id).ghost().icon(icon).named(tip).text_color(white);
        if self.focus.contains_focused(window, cx) || !window.has_active_dialog(cx) && !busy {
            self.focus.focus(window, cx);
        }
        div()
            .id("video")
            .absolute()
            .inset_0()
            .occlude()
            .bg(black())
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            // Escape is the app's "close what is open": here, full screen and then this view.
            .on_action(cx.listener(|v, _: &crate::shell::CloseOverlays, window, cx| {
                if store(cx).read(cx).panel.is_some() {
                    close_panel(cx);
                } else if window.is_fullscreen() {
                    window.toggle_fullscreen();
                } else {
                    v.set_mode(Mode::Mini, window, cx);
                }
            }))
            .on_mouse_move(cx.listener(|v, _, _, cx| v.stir(cx)))
            .child(
                div()
                    .id("picture")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .role(Role::Video)
                    .aria_label(title.clone())
                    .on_click(|e: &ClickEvent, window, _| {
                        if e.click_count() == 2 {
                            window.toggle_fullscreen();
                        }
                    })
                    .child(self.picture(cx))
                    .when(shown, |d| {
                        d.child(
                            h_flex()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .gap_2()
                                .items_center()
                                .px_4()
                                .pb_8()
                                .pt(if cfg!(target_os = "macos") && !window.is_fullscreen() { px(40.) } else { px(12.) })
                                .text_color(white)
                                .bg(linear_gradient(180., linear_color_stop(black().opacity(0.75), 0.), linear_color_stop(black().opacity(0.), 1.)))
                                .child(button("video-browse", IconName::ChevronDown, "Keep watching in a corner while browsing (Esc)").on_click(cx.listener(|v, _, window, cx| v.set_mode(Mode::Mini, window, cx))))
                                .child(v_flex().flex_1().min_w_0().child(div().font_medium().truncate().child(title)).when(!sub.is_empty(), |d| d.child(div().text_xs().text_color(white.opacity(0.75)).truncate().child(sub))))
                                .child(button("video-stats", IconName::Activity, "Statistics (I)").on_click(cx.listener(|v, _, _, cx| {
                                    v.stats = !v.stats;
                                    cx.notify();
                                })))
                                .child(button("video-apart", IconName::PictureInPicture2, "Picture in picture").on_click(cx.listener(|v, _, window, cx| v.take_apart(window, cx))))
                                .child(button("video-full", IconName::Maximize, "Full screen (F)").on_click(|_, window, _| window.toggle_fullscreen())),
                        )
                    })
                    .when_some(playback.filter(|_| self.stats), |d, p| {
                        d.child(
                            v_flex().absolute().top(px(76.)).left_4().p_3().gap_1().rounded(px(8.)).bg(black().opacity(0.7)).text_xs().text_color(white).children(
                                screens::statistics_of(&p).into_iter().map(|(k, v)| h_flex().gap_3().child(div().w(px(120.)).text_color(white.opacity(0.65)).child(k)).child(v)),
                            ),
                        )
                    }),
            )
            .when(shown, |d| d.child(now_playing_bar(window, cx)))
            .into_any_element()
    }

    fn mini(&mut self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("video-mini")
            .group("video-mini")
            .absolute()
            .right_4()
            .bottom(px(76.))
            .w(px(352.))
            .h(px(198.))
            .occlude()
            .rounded(px(10.))
            .overflow_hidden()
            .border_1()
            .border_color(cx.theme().border)
            .shadow_lg()
            .cursor_pointer()
            .role(Role::Button)
            .aria_label("Playing video. Open it in the whole window.")
            .on_click(cx.listener(|v, _, window, cx| v.set_mode(Mode::Full, window, cx)))
            .child(self.picture(cx))
            .child(corner_buttons(cx).child(corner("mini-apart", IconName::PictureInPicture2, "Picture in picture").on_click(cx.listener(|v, _, window, cx| {
                cx.stop_propagation();
                v.take_apart(window, cx);
            }))).child(corner("mini-stop", IconName::X, "Stop").on_click(|_, _, cx| {
                cx.stop_propagation();
                send(Control::Stop, cx);
            })))
            .into_any_element()
    }
}

/// Buttons in the corner of a small picture, while the pointer is over it.
fn corner_buttons(_: &App) -> Div {
    h_flex().absolute().top_1().right_1().gap_1().invisible().group_hover("video-mini", |s| s.visible())
}

fn corner(id: &'static str, icon: IconName, tip: &'static str) -> Button {
    Button::new(id).ghost().small().icon(icon).named(tip).bg(black().opacity(0.6)).text_color(hsla(0., 0., 1., 1.))
}

impl Render for Video {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.mode {
            Mode::Full => self.full(window, cx),
            Mode::Mini => self.mini(cx),
            Mode::Apart => div().into_any_element(),
        }
    }
}

/// The content of the small window.
struct Apart {
    video: Entity<Video>,
    _sub: Subscription,
}

impl Render for Apart {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let picture = self.video.update(cx, |v, cx| v.picture(cx));
        let paused = store(cx).read(cx).now_playing.as_ref().is_some_and(|n| n.paused);
        let (back, full) = (self.video.clone(), self.video.clone());
        div()
            .id("video-window")
            .group("video-mini")
            .relative()
            .size_full()
            .bg(black())
            .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
            .on_click(move |e: &ClickEvent, window, cx| {
                if e.click_count() == 2 {
                    full.update(cx, |v, cx| v.set_mode(Mode::Full, window, cx));
                }
            })
            .child(picture)
            .child(
                corner_buttons(cx)
                    .child(
                        corner("apart-pause", if paused { IconName::Play } else { IconName::Pause }, if paused { "Play" } else { "Pause" })
                            .on_click(|_, _, cx| send(Control::TogglePause, cx)),
                    )
                    .child(corner("apart-back", IconName::Maximize2, "Back to Patina").on_click(move |_, window, cx| back.update(cx, |v, cx| v.set_mode(Mode::Full, window, cx))))
                    .child(corner("apart-stop", IconName::X, "Stop").on_click(|_, _, cx| send(Control::Stop, cx))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn keys_have_mpvs_names() {
        let name = |s: &'static str| key_name(&Keystroke::parse(s).unwrap());
        assert_eq!(name("space").as_deref(), Some("SPACE"));
        assert_eq!(name("ctrl-left").as_deref(), Some("Ctrl+LEFT"));
        assert_eq!(name("shift-right").as_deref(), Some("Shift+RIGHT"));
        assert_eq!(name("f5").as_deref(), Some("F5"));
        assert_eq!(name("j").as_deref(), Some("j"));
    }
}
