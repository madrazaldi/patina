//! The overview pane: server statistics and the bandwidth chart.

#[allow(unused_imports)]
use super::*;

pub(super) const H: f32 = 168.;
pub(super) const TOP: f32 = 8.;
pub(super) const LEFT: f32 = 60.;
pub(super) const RIGHT: f32 = 12.;
pub(super) const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Slot {
    pub(super) at: i64,
    pub(super) lan: i64,
    pub(super) wan: i64,
}

/// Most bars a bandwidth chart draws.
pub(super) const MAX_SLOTS: i64 = 2_000;

/// Buckets on a continuous axis aligned to the server's own boundaries, so quiet periods show as gaps.
pub(super) fn slots(buckets: &[Bucket], since: i64, step: i64, now: i64) -> Vec<Slot> {
    let end = now.max(buckets.last().map_or(0, |b| b.at));
    let base = buckets.first().map_or(since, |b| b.at);
    let start = base - ((base - since) / step).max(0) * step;
    // A corrupt timestamp must not ask for millions of bars.
    let n = (((end - start) / step) + 1).clamp(1, MAX_SLOTS) as usize;
    let mut out: Vec<Slot> = (0..n).map(|i| Slot { at: start + i as i64 * step, lan: 0, wan: 0 }).collect();
    for b in buckets {
        let i = (b.at - start).div_euclid(step);
        if i >= 0 && (i as usize) < n {
            out[i as usize].lan += b.lan;
            out[i as usize].wan += b.wan;
        }
    }
    out
}

/// The y axis in the largest binary unit that fits, with 1/2/2.5/5 steps: the top value and the ticks.
pub(super) fn scale(max: i64) -> (f64, Vec<(f64, String)>) {
    let max = max.max(1) as f64;
    let mut k = 0;
    while k < UNITS.len() - 1 && max / 1024f64.powi(k as i32 + 1) >= 1. {
        k += 1;
    }
    let unit = 1024f64.powi(k as i32);
    let raw = max / unit / 3.;
    let mag = 10f64.powf(raw.log10().floor());
    let inc = [1., 2., 2.5, 5., 10.].iter().map(|m| m * mag).find(|s| *s >= raw).unwrap_or(10. * mag);
    let count = ((max / unit / inc - 1e-9).ceil() as usize).max(1);
    let ticks = (0..=count)
        .map(|i| {
            let v = ((i as f64 * inc) * 1000.).round() / 1000.;
            (v * unit, if v == 0. { "0".to_string() } else { format!("{v} {}", UNITS[k]) })
        })
        .collect();
    (count as f64 * inc * unit, ticks)
}

/// "12.5" hours below ten, whole hours above.
pub(super) fn hours(secs: i64) -> String {
    let h = secs as f64 / 3600.;
    if h < 10. { format!("{h:.1}") } else { format::count(h.round() as i64) }
}

pub(super) fn local(ts: i64, fmt: &str) -> String {
    Local.timestamp_opt(ts, 0).single().map(|d| d.format(fmt).to_string()).unwrap_or_default()
}

pub(super) fn every(days: Option<i64>) -> String {
    match days {
        None | Some(0) => String::new(),
        Some(1) => "Daily".into(),
        Some(n) => format!("Every {n} days"),
    }
}

impl Server {
    // Overview -------------------------------------------------------------------

    pub(super) fn overview_view(&self, o: &Overview, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let tint = store(cx).read(cx).tint();
        let muted = theme.muted_foreground;
        let wide = window.viewport_size().width >= px(1024.);
        let gauges = [("Host CPU", o.host_cpu), ("Plex CPU", o.plex_cpu), ("Host memory", o.host_memory), ("Plex memory", o.plex_memory)];
        let gauges = div().grid().grid_cols(if wide { 4 } else { 2 }).gap_4().children(gauges.into_iter().enumerate().map(|(i, (label, value))| {
            v_flex()
                .gap_1()
                .p_4()
                .rounded(px(12.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.colors.group_box)
                .child(div().text_sm().text_color(muted).child(label))
                .child(div().text_2xl().font_semibold().child(format!("{value:.0}%")))
                .child(div().mt_3().child(Progress::new(("gauge", i)).value(value as f32).color(tint)))
        }));
        let dash = |v: &Option<String>| v.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| "—".into());
        let facts = [
            ("Version", dash(&o.version)),
            ("Platform", dash(&o.platform)),
            ("Owner", dash(&o.owner)),
            ("Plex Pass", if o.plex_pass { "Active".into() } else { "No".into() }),
            ("Connected via", o.connected_via.clone()),
            ("Machine ID", dash(&o.machine_identifier)),
            ("Transcoder", if o.transcoder { "Available".into() } else { "—".into() }),
        ];
        let server = card(cx).child(card_title("Server")).child(v_flex().gap_2().text_sm().children(facts.into_iter().map(|(k, v)| {
            h_flex().items_start().gap_5().child(div().w(px(140.)).flex_none().text_color(muted).child(k)).child(div().flex_1().min_w_0().child(v))
        })));
        let release = o.release.clone();
        let can_install = o.can_install;
        let updates = v_flex()
            .rounded(px(12.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.colors.group_box)
            .child(
                v_flex().flex_1().p_6().gap_6().child(card_title("Updates")).child(match release {
                    Some(r) => v_flex()
                        .text_sm()
                        .child(format!("Version {} is available.", r.version.clone().unwrap_or_default()))
                        .when_some(r.added.clone().filter(|s| !s.is_empty()), |d, added| {
                            d.child(widgets::inner_v_scroll("release-notes", window, cx).mt_2p5().max_h(px(160.)).text_xs().text_color(muted).child(added))
                        })
                        .child(
                            h_flex()
                                .mt_4()
                                .gap_2()
                                .when(can_install, |d| {
                                    d.child(Button::new("install").primary().small().label("Install now").on_click(|_, _, cx| {
                                        let app = core(cx);
                                        Self::act(cx, async move { Ok(app.server()?.apply_update(false, false).await?) }, "Installing update…");
                                    }))
                                    .child(Button::new("tonight").outline().small().label("Tonight").on_click(|_, _, cx| {
                                        let app = core(cx);
                                        Self::act(cx, async move { Ok(app.server()?.apply_update(true, false).await?) }, "Update scheduled for tonight");
                                    }))
                                })
                                .when_some(r.download_url.clone().filter(|_| !can_install), |d, url| {
                                    d.child(Button::new("download-update").outline().small().icon(IconName::ExternalLink).label("Download").on_click(move |_, _, cx| cx.open_url(&url)))
                                }),
                        )
                        .into_any_element(),
                    None => div().text_sm().text_color(muted).child("The server is up to date.").into_any_element(),
                }),
            )
            .child(
                h_flex().px_6().py_4().border_t_1().border_color(theme.border).child(Button::new("check-updates").outline().small().label("Check now").on_click(cx.listener(|_, _, _, cx| {
                    let (app, weak) = (core(cx), cx.entity().downgrade());
                    store::act_then(cx, async move { Ok::<_, anyhow::Error>(app.server()?.check_for_updates(true).await?) }, move |_, cx| {
                        store::toast(cx, "Checked for updates");
                        weak.update(cx, |s, cx| s.load(cx)).ok();
                    });
                }))),
            );
        let period = self.period;
        let toggle = h_flex().child(
            h_flex()
                .child(Button::new("period-day").outline().small().label("Last 24 hours").selected(period == Period::Day).on_click(cx.listener(|this, _, _, cx| this.set_period(Period::Day, cx))))
                .child(Button::new("period-month").outline().small().label("Last 30 days").selected(period == Period::Month).on_click(cx.listener(|this, _, _, cx| this.set_period(Period::Month, cx)))),
        );
        let streaming_body = match &self.stats.data {
            None => self.status(&self.stats, cx),
            Some(sv) => {
                let s = &sv.stats;
                let body = if s.bandwidth.is_empty() && s.plays == 0 {
                    widgets::empty_box(
                        IconName::SearchX,
                        Some("No streaming".into()),
                        Some(format!("Nothing was streamed from this server {}.", if period == Period::Day { "in the last 24 hours" } else { "in the last 30 days" }).into()),
                        cx,
                    )
                    .into_any_element()
                } else {
                    let sent: i64 = s.bandwidth.iter().map(|b| b.lan + b.wan).sum();
                    let boxes = [(format::bytes(sent), "Data sent"), (format::count(s.plays), "Plays"), (hours(s.play_seconds), "Hours played")];
                    v_flex()
                        .gap_6()
                        .child(div().grid().grid_cols(3).gap_4().children(boxes.into_iter().map(|(value, label)| {
                            v_flex()
                                .px_4()
                                .py_3()
                                .rounded(px(8.))
                                .border_1()
                                .border_color(theme.border)
                                .child(div().text_xs().font_medium().text_color(muted).child(label))
                                .child(div().mt_1().text_2xl().font_semibold().child(value))
                        })))
                        .when(!s.bandwidth.is_empty(), |d| d.child(self.bandwidth(&s.bandwidth, sv.since, sv.step, window, cx)))
                        .into_any_element()
                };
                div().when(self.stats.loading, |d| d.opacity(0.5)).child(body).into_any_element()
            }
        };
        let streaming = card(cx).child(h_flex().justify_between().items_center().child(card_title("Streaming")).child(toggle)).child(streaming_body);
        let rankings = self.stats.data.as_ref().filter(|sv| !sv.stats.bandwidth.is_empty() || sv.stats.plays > 0).map(|sv| {
            div()
                .grid()
                .grid_cols(if wide { 2 } else { 1 })
                .gap_6()
                .when(self.stats.loading, |d| d.opacity(0.5))
                .child(card(cx).child(card_title("Top users")).child(ranking(&sv.stats.accounts, "No data sent to users.", tint, cx)))
                .child(card(cx).child(card_title("Top devices")).child(ranking(&sv.stats.devices, "No data sent to devices.", tint, cx)))
        });
        v_flex()
            .gap_6()
            .child(gauges)
            .child(div().grid().grid_cols(if wide { 2 } else { 1 }).gap_6().child(server).child(updates))
            .child(streaming)
            .children(rankings)
            .into_any_element()
    }

    pub(super) fn set_period(&mut self, period: Period, cx: &mut Context<Self>) {
        if self.period != period {
            self.period = period;
            self.hover = None;
            self.load_stats(cx);
            cx.notify();
        }
    }

    /// Data sent per time bucket as stacked columns: remote (accent) on the baseline,
    /// local network (neutral) above it. Hover a column for its values; the same
    /// numbers are available as a table.
    pub(super) fn bandwidth(&self, buckets: &[Bucket], since: i64, step: i64, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let tint = store(cx).read(cx).tint();
        let muted = theme.muted_foreground;
        let lan_color = theme::faint();
        let slots = slots(buckets, since, step, format::now());
        let hourly = step < 86_400;
        let (lan, wan) = slots.iter().fold((0, 0), |(l, w), s| (l + s.lan, w + s.wan));
        let key = |c: Hsla| div().size_2().flex_none().rounded(px(2.)).bg(c);
        let full = |ts: i64| local(ts, if hourly { "%a %-I:%M %p" } else { "%a, %b %-d" });
        let legend = h_flex()
            .mb_4()
            .items_center()
            .gap_5()
            .text_xs()
            .text_color(muted)
            .child(h_flex().gap_2().child(key(tint)).child("Remote").child(div().font_medium().text_color(theme.foreground).child(format::bytes(wan))))
            .child(h_flex().gap_2().child(key(lan_color)).child("Local network").child(div().font_medium().text_color(theme.foreground).child(format::bytes(lan))))
            .child(div().flex_1())
            .child(Button::new("chart-table").ghost().xsmall().text_color(muted).label(if self.table { "Show chart" } else { "Show as table" }).on_click(cx.listener(|this, _, _, cx| {
                this.table = !this.table;
                cx.notify();
            })));
        if self.table {
            let cell = |t: String, first: bool| div().flex_1().px_3().py_2().when(!first, |d| d.text_right()).child(t);
            let head = h_flex()
                .text_xs()
                .font_medium()
                .text_color(muted)
                .border_b_1()
                .border_color(theme.border)
                .bg(theme.colors.group_box)
                .child(cell(if hourly { "Hour" } else { "Day" }.into(), true))
                .child(cell("Remote".into(), false))
                .child(cell("Local network".into(), false))
                .child(cell("Total".into(), false));
            let rows = slots.iter().rev().filter(|s| s.lan + s.wan > 0).enumerate().map(|(i, s)| {
                h_flex()
                    .text_sm()
                    .text_color(muted)
                    .when(i > 0, |d| d.border_t_1().border_color(theme.border))
                    .child(cell(full(s.at), true))
                    .child(cell(format::bytes(s.wan), false))
                    .child(cell(format::bytes(s.lan), false))
                    .child(cell(format::bytes(s.lan + s.wan), false))
            });
            return v_flex()
                .child(legend)
                .child(v_flex().rounded(px(8.)).border_1().border_color(theme.border).overflow_hidden().child(head).child(widgets::inner_v_scroll("chart-rows", window, cx).flex().flex_col().max_h(px(260.)).children(rows)))
                .into_any_element();
        }

        let (top, ticks) = scale(slots.iter().map(|s| s.lan + s.wan).max().unwrap_or(0));
        let n = slots.len();
        let every = if hourly { 6 } else { 7 };
        let y = |v: f64| TOP + H - (v / top) as f32 * H;
        let grid = ticks.iter().map(|(v, label)| {
            let top = y(*v);
            div()
                .absolute()
                .top(px(top))
                .left_0()
                .right(px(RIGHT))
                .h_px()
                .child(div().absolute().left(px(LEFT)).right_0().h_px().bg(theme.border))
                .child(div().absolute().left_0().w(px(LEFT - 10.)).top(px(-7.)).text_right().text_size(px(10.5)).text_color(muted).child(label.clone()))
        });
        let hover = self.hover;
        let columns = slots.iter().enumerate().map(|(i, s)| {
            let total = (s.lan + s.wan) as f64;
            let frac = |v: i64| (v as f64 / top) as f32;
            let tip = (hover == Some(i)).then(|| {
                let right = i > n / 2;
                deferred(
                    v_flex()
                        .absolute()
                        .top(px(-TOP))
                        .when(right, |d| d.right(relative(0.5)).mr(px(14.)))
                        .when(!right, |d| d.left(relative(0.5)).ml(px(14.)))
                        .min_w(px(150.))
                        .px_2p5()
                        .py_2()
                        .gap_0p5()
                        .rounded(px(8.))
                        .bg(theme.popover)
                        .border_1()
                        .border_color(hsla(0., 0., 1., 0.1))
                        .shadow_md()
                        .text_xs()
                        .whitespace_nowrap()
                        .child(div().mb_1().text_color(muted).child(full(s.at)))
                        .map(|d| {
                            if total == 0. {
                                d.child(div().text_color(muted).child("Nothing streamed"))
                            } else {
                                d.child(h_flex().gap_2().child(key(tint)).child(div().font_medium().child(format::bytes(s.wan))).child("remote"))
                                    .child(h_flex().gap_2().child(key(lan_color)).child(div().font_medium().child(format::bytes(s.lan))).child("local network"))
                            }
                        }),
                )
                .with_priority(1)
            });
            div()
                .id(("bw-col", i))
                .relative()
                .flex_1()
                .h_full()
                .flex()
                .items_end()
                .justify_center()
                .on_hover(cx.listener(move |this, on: &bool, _, cx| {
                    if *on {
                        this.hover = Some(i);
                    } else if this.hover == Some(i) {
                        this.hover = None;
                    }
                    cx.notify();
                }))
                .child(
                    v_flex()
                        .w(relative(0.62))
                        .max_w(px(24.))
                        .min_w(px(2.))
                        .h_full()
                        .justify_end()
                        .when(hover.is_some_and(|h| h != i), |d| d.opacity(0.45))
                        .when(s.lan > 0, |d| {
                            d.child(div().w_full().h(relative(frac(s.lan))).min_h(px(1.)).bg(lan_color).rounded_t(px(4.)).when(s.wan > 0, |d| d.mb(px(2.))))
                        })
                        .when(s.wan > 0, |d| d.child(div().w_full().h(relative(frac(s.wan))).min_h(px(1.)).bg(tint).when(s.lan == 0, |d| d.rounded_t(px(4.))))),
                )
                .children(tip)
        });
        let labels = slots.iter().enumerate().map(|(i, s)| {
            let show = (n - 1 - i).is_multiple_of(every);
            div()
                .flex_1()
                .flex()
                .justify_center()
                .whitespace_nowrap()
                .text_size(px(10.5))
                .text_color(muted)
                .when(show, |d| d.child(local(s.at, if hourly { "%-I %p" } else { "%b %-d" })))
        });
        v_flex()
            .child(legend)
            .child(
                div()
                    .relative()
                    .h(px(TOP + H + 24.))
                    .children(grid)
                    .child(h_flex().absolute().top(px(TOP)).left(px(LEFT)).right(px(RIGHT)).h(px(H)).children(columns))
                    .child(h_flex().absolute().top(px(TOP + H + 6.)).left(px(LEFT)).right(px(RIGHT)).children(labels)),
            )
            .id("bandwidth")
            .on_hover(cx.listener(|this, on: &bool, _, cx| {
                if !*on && this.hover.is_some() {
                    this.hover = None;
                    cx.notify();
                }
            }))
            .into_any_element()
    }
}

/// A ranked list with a thin bar per row, scaled to the largest entry.
pub(super) fn ranking(rows: &[Usage], empty: &str, tint: Hsla, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let mut top: Vec<&Usage> = rows.iter().collect();
    top.sort_by_key(|r| std::cmp::Reverse(r.bytes));
    top.truncate(5);
    if top.is_empty() {
        return widgets::empty_box(IconName::ChartNoAxesColumn, None, Some(empty.to_string().into()), cx).border_0().p_4().into_any_element();
    }
    let max = top.iter().map(|r| r.bytes).max().unwrap_or(1).max(1) as f32;
    v_flex()
        .gap_3p5()
        .children(top.into_iter().map(|r| {
            v_flex()
                .child(
                    h_flex()
                        .mb_1p5()
                        .justify_between()
                        .gap_3()
                        .text_sm()
                        .child(div().min_w_0().truncate().font_medium().child(r.name.clone()))
                        .child(div().flex_none().text_xs().text_color(theme.muted_foreground).child(format::bytes(r.bytes))),
                )
                .child(div().h_1p5().rounded_full().overflow_hidden().bg(theme.muted).child(div().h_full().min_w(px(2.)).rounded_full().bg(tint).w(relative(r.bytes as f32 / max))))
        }))
        .into_any_element()
}
