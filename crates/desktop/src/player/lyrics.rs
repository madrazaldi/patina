//! The lyrics panel, following the playing line.

#[allow(unused_imports)]
use super::*;

// The lyrics panel ---------------------------------------------------------------

/// The line playing at `pos`: the last timed line that has started.
pub(super) fn active_line(lyrics: &Lyrics, pos: i64) -> Option<usize> {
    if !lyrics.synced {
        return None;
    }
    lyrics.lines.iter().enumerate().filter(|(_, l)| l.time_ms.is_some_and(|t| t <= pos)).map(|(i, _)| i).next_back()
}

/// Lyrics for the playing track. Synced lines follow playback.
pub(super) struct LyricsPanel {
    pub(super) key: Option<String>,
    pub(super) lyrics: Load<Option<Lyrics>>,
    /// The last position tick and when it came, to interpolate between ticks.
    pub(super) anchor: (i64, Instant, bool),
    /// The reader's own scrolling holds auto-scroll off until then.
    pub(super) held_until: Option<Instant>,
    /// The line last scrolled to, once the lyrics loaded.
    pub(super) placed: Option<usize>,
    pub(super) rendered_at: Instant,
    pub(super) scroll: ScrollHandle,
    /// Redraws between position ticks, only while synced lyrics play.
    pub(super) tick: Option<Task<()>>,
    pub(super) _subs: Vec<Subscription>,
}

impl LyricsPanel {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let ticker = store(cx).read(cx).ticker.clone();
        let subs = vec![cx.observe(&store(cx), |this: &mut Self, _, cx| this.follow(cx)), cx.observe(&ticker, |this: &mut Self, _, cx| this.follow(cx))];
        let mut this = Self {
            key: None,
            lyrics: Load::Loading,
            anchor: (0, Instant::now(), true),
            held_until: None,
            placed: None,
            rendered_at: Instant::now(),
            scroll: ScrollHandle::new(),
            tick: None,
            _subs: subs,
        };
        this.follow(cx);
        this
    }

    /// Load the playing track's lyrics when it changes, and keep the interpolation anchor current.
    pub(super) fn follow(&mut self, cx: &mut Context<Self>) {
        let Some(np) = store(cx).read(cx).now_playing.clone() else {
            self.tick = None;
            return;
        };
        let server = np.item.server_id().map(str::to_string);
        let key = format!("{}@{}", np.item.rating_key(), server.as_deref().unwrap_or(""));
        if self.key.as_deref() != Some(key.as_str()) {
            self.load(key, np.item.rating_key().to_string(), server, cx);
        }
        if self.anchor.0 != np.position_ms || self.anchor.2 != np.paused {
            self.anchor = (np.position_ms, Instant::now(), np.paused);
        }
        self.retick(cx);
        cx.notify();
    }

    /// Run the in-between redraws only while synced lyrics play; nothing moves otherwise.
    pub(super) fn retick(&mut self, cx: &mut Context<Self>) {
        let synced = self.lyrics.ready().and_then(|x| x.as_ref()).is_some_and(|x| x.synced);
        if !synced || self.anchor.2 {
            self.tick = None;
            return;
        }
        if self.tick.is_some() {
            return;
        }
        self.tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                let alive = this.update(cx, |l, cx| {
                    // Hidden panels are not drawn; skip them.
                    if l.rendered_at.elapsed() < Duration::from_secs(1) {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        }));
    }

    /// Load the lyrics of `rating_key` on `server` (`None` for the connected one);
    /// `key` names both, so a track from another server is never mixed up.
    pub(super) fn load(&mut self, key: String, rating_key: String, server: Option<String>, cx: &mut Context<Self>) {
        self.key = Some(key.clone());
        self.lyrics = Load::Loading;
        self.placed = None;
        let app = core(cx);
        cx.spawn(async move |this, cx| {
            let result = bg(async move {
                let server = patina_core::servers::server_for(&app, server.as_deref()).await?;
                patina_core::lyrics::load(&server, &rating_key).await
            })
            .await;
            this.update(cx, |l, cx| {
                if l.key.as_deref() == Some(key.as_str()) {
                    l.lyrics = Load::from_result(result);
                    l.retick(cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Centre line `i` in the list, using the last layout.
    pub(super) fn centre(&mut self, i: usize) -> bool {
        let (Some(line), view) = (self.scroll.bounds_for_item(i), self.scroll.bounds()) else { return false };
        if view.size.height <= px(0.) {
            return false;
        }
        let max = self.scroll.max_offset().y;
        let y = (view.top() + view.size.height / 2. - (line.top() + line.size.height / 2.)).clamp(-max, px(0.));
        self.scroll.set_offset(point(px(0.), y));
        true
    }
}

impl Render for LyricsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        self.rendered_at = Instant::now();
        let Some(np) = store(cx).read(cx).now_playing.clone() else { return div().into_any_element() };
        let pos = if self.anchor.2 { self.anchor.0 } else { self.anchor.0 + self.anchor.1.elapsed().as_millis().min(1500) as i64 };

        let header = h_flex()
            .flex_none()
            .h(px(44.))
            .min_w_0()
            .items_center()
            .gap_1p5()
            .px_4()
            .border_b_1()
            .border_color(theme.border)
            .text_xs()
            .child(div().flex_none().font_semibold().child("LYRICS"))
            .child(div().min_w_0().truncate().text_color(theme.muted_foreground).child(format!("· {}", np.item.title())));

        let body = match &self.lyrics {
            Load::Loading => crate::widgets::loading().py_7().into_any_element(),
            Load::Failed(e) => div()
                .p_4()
                .child(div().p_3().rounded(px(8.)).border_1().border_color(theme.border).text_sm().text_color(theme.danger).child(e.clone()))
                .into_any_element(),
            Load::Ready(None) => div().p_8().text_sm().text_center().text_color(theme.muted_foreground).child("No lyrics for this track").into_any_element(),
            Load::Ready(Some(l)) if l.lines.is_empty() => div().p_8().text_sm().text_center().text_color(theme.muted_foreground).child("No lyrics for this track").into_any_element(),
            Load::Ready(Some(l)) => {
                let l = l.clone();
                let active = active_line(&l, pos);
                let held = self.held_until.is_some_and(|t| Instant::now() < t);
                if let Some(i) = active
                    && !held
                    && self.placed != Some(i)
                    && self.centre(i)
                {
                    self.placed = Some(i);
                }
                let pad = window.viewport_size().height * 0.22;
                let (text2, text3) = (theme.muted_foreground, theme::faint());
                v_flex()
                    .id("lyrics")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll().restrict_scroll_to_axis()
                    .track_scroll(&self.scroll)
                    .px(px(22.))
                    .when(l.synced, |d| d.py(pad))
                    .when(!l.synced, |d| d.pt(px(18.)).pb_6())
                    .text_base()
                    .line_height(relative(1.55))
                    .on_scroll(cx.listener(|this, _: &ScrollEvent, _, _| this.held_until = Some(Instant::now() + Duration::from_secs(4))))
                    .children(l.lines.iter().enumerate().map(|(i, line)| {
                        let text = if line.text.is_empty() { " ".to_string() } else { line.text.clone() };
                        let row = div().id(("lyric", i)).w_full().py(px(3.)).child(text);
                        if !l.synced {
                            return row.text_color(text2);
                        }
                        let on = Some(i) == active;
                        match line.time_ms {
                            Some(ms) => row
                                .text_color(if on { theme.foreground } else { text3 })
                                .cursor_pointer()
                                .hover(|s| if on { s } else { s.text_color(text2) })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.held_until = None;
                                    send(Control::SeekTo(ms as f64 / 1000.), cx);
                                })),
                            None => row.text_color(text3),
                        }
                    }))
                    .into_any_element()
            }
        };
        v_flex().size_full().min_h_0().child(header).child(body).into_any_element()
    }
}
