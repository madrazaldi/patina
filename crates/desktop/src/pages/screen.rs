//! A page the core describes ([`patina_core::screens`]): posters, rows, bar charts and a
//! heatmap, with actions the core carries out.

use crate::prelude::*;

use gpui_kit::component::tooltip::Tooltip;
use patina_core::screens::{self, Action, Body, Outcome, Row, Screen, Section};
use patina_core::stats::Bar;

use crate::core::{Load, bg, core};
use crate::format::Shape;
use crate::nav::{self, Route, nav};
use crate::pages::browse::ui;
use crate::store::{self, store};
use crate::widgets::{self, Card, CardRow};

pub struct ScreenPage {
    id: String,
    screen: Load<Screen>,
    /// The last good content, shown while it loads again.
    stale: Option<Screen>,
    loading_more: bool,
    tick: u64,
    revision: u64,
    _subs: Vec<Subscription>,
}

impl ScreenPage {
    pub fn new(id: String, cx: &mut Context<Self>) -> Self {
        let subs = vec![cx.observe(&store(cx), |this: &mut Self, store, cx| {
            let s = store.read(cx);
            if s.screens_tick != this.tick || s.revision != this.revision {
                this.load(cx);
            }
            cx.notify();
        })];
        let mut this = Self { id, screen: Load::Loading, stale: None, loading_more: false, tick: 0, revision: 0, _subs: subs };
        this.load(cx);
        this
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let s = store(cx).read(cx);
        (self.tick, self.revision) = (s.screens_tick, s.revision);
        let (app, id) = (core(cx), self.id.clone());
        cx.spawn(async move |this, cx| {
            let result = bg(async move { screens::load(&app, &id).await }).await;
            this.update(cx, |p, cx| {
                p.screen = Load::from_result(result);
                if let Some(s) = p.screen.ready() {
                    p.stale = Some(s.clone());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Append the next page of posters.
    fn load_more(&mut self, id: String, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.loading_more, true) {
            return;
        }
        cx.notify();
        let app = core(cx);
        cx.spawn(async move |this, cx| {
            let result = bg(async move { screens::load(&app, &id).await }).await;
            this.update(cx, |p, cx| {
                p.loading_more = false;
                let next = match result {
                    Ok(s) => s.sections.into_iter().find_map(|s| if let Body::Shelf { cards, more } = s.body { Some((cards, more)) } else { None }),
                    Err(e) => return store::error(cx, crate::core::message(&e)),
                };
                let shown = p.screen.ready_mut().and_then(|s| s.sections.iter_mut().find_map(|s| if let Body::Shelf { cards, more } = &mut s.body { Some((cards, more)) } else { None }));
                if let (Some((cards, more)), Some((new, rest))) = (shown, next) {
                    cards.extend(new);
                    *more = rest;
                }
                p.stale = p.screen.ready().cloned();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn section(&self, n: usize, s: Section, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let actions = (!s.actions.is_empty()).then(|| buttons(&format!("s{n}"), &s.actions, cx).into_any_element());
        let body = match s.body {
            // Without a title it is the page's grid; with one, a row of its own.
            Body::Shelf { cards, more } if s.title.is_empty() => {
                let shape = Shape::Poster;
                let width = ui::card_width(shape, cx);
                let grid = ui::poster_grid(cards.into_iter().enumerate().map(|(i, c)| {
                    Card::new(ElementId::Name(format!("c:{}:{}:{i}", c.item.server_id().unwrap_or(""), c.item.rating_key()).into()), c.item).shape(shape).width(width).note(c.note)
                }));
                let weak = cx.entity().downgrade();
                let loading = self.loading_more;
                v_flex().child(grid).when_some(more, |d, id| {
                    d.child(ui::more_sentinel(loading, move |cx| {
                        weak.update(cx, |p, cx| p.load_more(id.clone(), cx)).ok();
                    }))
                })
            }
            Body::Shelf { cards, .. } => {
                let notes = cards.iter().map(|c| c.note.clone()).collect();
                return CardRow::new(("shelf", n), s.title, cards.into_iter().map(|c| c.item).collect()).notes(notes).head(actions).into_any_element();
            }
            Body::Rows(rows) => rows_card(&format!("r{n}"), rows, cx),
            Body::Bars(bars) => bar_chart(n, &bars, cx),
            Body::Days(days) => heatmap(n, &days, cx),
        };
        v_flex()
            .when(!s.title.is_empty(), |d| d.child(widgets::section_head(s.title, actions)))
            .when_some(s.note, |d, t| d.child(div().mb_3().text_sm().text_color(theme.muted_foreground).child(t)))
            .child(body)
            .into_any_element()
    }
}

impl Render for ScreenPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = widgets::page("screen");
        let Some(s) = self.screen.ready().or(self.stale.as_ref()).cloned() else {
            let weak = cx.entity().downgrade();
            let retry: ui::Handler = std::rc::Rc::new(move |_, cx| {
                weak.update(cx, |p, cx| p.load(cx)).ok();
            });
            let title = screens::MENU.iter().find(|(id, ..)| *id == self.id).map_or("", |(_, t, _)| *t);
            return page.child(widgets::page_head(title, None, None, cx)).child(match &self.screen {
                Load::Failed(e) => ui::status_error("screen-retry", e.clone(), Some(retry), cx),
                _ => ui::status_loading(),
            });
        };
        let error = if let Load::Failed(e) = &self.screen { Some(e.clone()) } else { None };
        page.child(widgets::page_head(s.title, s.subtitle.map(Into::into), None, cx))
            .when_some(error, |d, e| d.child(ui::stale_alert("screen-stale", e, None, cx)))
            .when(!s.actions.is_empty(), |d| d.child(buttons("top", &s.actions, cx).mb_4()))
            .children(s.sections.into_iter().enumerate().map(|(n, s)| self.section(n, s, cx)).collect::<Vec<_>>())
    }
}

/// Do what an action says, after asking when it can't be taken back.
pub fn run(action: &Action, window: &mut Window, cx: &mut App) {
    let id = action.id.clone();
    match &action.confirm {
        Some(text) => widgets::confirm(action.label.clone(), Some(text.clone().into()), action.label.clone(), true, window, cx, move |_, cx| act(id.clone(), cx)),
        None => act(id, cx),
    }
}

/// Carry out an action of the core by its id.
pub fn act(id: String, cx: &mut App) {
    if let Some(screen) = id.strip_prefix("open:") {
        return open(screen, cx);
    }
    let app = core(cx);
    store::act_then(cx, async move { screens::act(&app, &id).await }, finish);
}

fn finish(done: Outcome, cx: &mut App) {
    if let Some(text) = done.toast {
        store::toast(cx, text);
    }
    if let Some(url) = done.url {
        cx.open_url(&url);
    }
    if done.reload {
        store(cx).update(cx, |s, cx| {
            s.settings = core(cx).settings();
            s.screens_tick += 1;
            cx.notify();
        });
    }
    match done.screen.as_deref() {
        Some("home") => nav(cx).update(cx, |n, cx| n.reset(cx)),
        Some(id) => open(id, cx),
        None => {}
    }
}

/// Open a screen; another view of the one that is open (other minutes, another sort) replaces it.
pub fn open(id: &str, cx: &mut App) {
    let name = |id: &str| id.split('?').next().unwrap_or("").to_string();
    let same = matches!(nav(cx).read(cx).route(), Route::Screen(now) if name(now) == name(id));
    let route = Route::Screen(id.to_string());
    if same { nav(cx).update(cx, |n, cx| n.replace(route, cx)) } else { nav::push(route, cx) }
}

/// Actions side by side; the chosen one of several choices is highlighted.
pub fn buttons(id: &str, actions: &[Action], cx: &App) -> Div {
    let tint = store(cx).read(cx).tint();
    h_flex().flex_wrap().gap_1p5().children(actions.iter().enumerate().map(|(i, a)| {
        let action = a.clone();
        Button::new(ElementId::Name(format!("{id}:{i}").into()))
            .outline()
            .small()
            .label(a.label.clone())
            .selected(a.selected)
            .when(a.selected, |b| b.text_color(tint).border_color(tint.opacity(0.55)))
            .on_click(move |_, window, cx| run(&action, window, cx))
    }))
}

/// Rows with their value, bar and actions.
pub fn rows_card(id: &str, rows: Vec<Row>, cx: &App) -> Div {
    let theme = cx.theme().clone();
    let tint = store(cx).read(cx).tint();
    widgets::rows(cx).flex_none().children(rows.into_iter().enumerate().map(|(i, r)| {
        let (icon, color) = match r.tone {
            screens::Tone::Plain => (None, theme.muted_foreground),
            screens::Tone::Good => (Some(IconName::CircleCheck), tint),
            screens::Tone::Warning => (Some(IconName::TriangleAlert), crate::theme::hex("#e0b04c")),
            screens::Tone::Bad => (Some(IconName::CircleAlert), theme.danger),
        };
        let item = r.item.clone();
        let detail: Vec<String> = r.detail.lines().map(str::to_string).collect();
        widgets::list_row(i == 0, cx)
            .id(ElementId::Name(format!("{id}:{i}").into()))
            .when_some(item, |d, item| d.cursor_pointer().hover(|s| s.bg(theme.muted.opacity(0.5))).on_click(move |_, _, cx| nav::push(Route::for_item(&item), cx)))
            .when_some(icon, |d, icon| d.child(Icon::new(icon).size_4().flex_none().text_color(color)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().text_sm().font_medium().child(r.label))
                    .children(detail.into_iter().map(|l| div().text_xs().text_color(theme.muted_foreground).child(l)))
                    .when_some(r.fraction, |d, f| {
                        d.child(div().mt_1().h(px(4.)).w_full().rounded_full().bg(theme.secondary).child(div().h_full().rounded_full().bg(tint).w(relative(f.clamp(0., 1.) as f32))))
                    }),
            )
            .when(!r.value.is_empty(), |d| d.child(div().flex_none().text_sm().text_color(theme.muted_foreground).child(r.value)))
            .when(!r.actions.is_empty(), |d| d.child(buttons(&format!("{id}:{i}"), &r.actions, cx).flex_none().max_w(relative(0.6)).justify_end()))
    }))
}

/// Columns of hours, the highest filling the height.
fn bar_chart(n: usize, bars: &[Bar], cx: &App) -> Div {
    let theme = cx.theme().clone();
    let tint = store(cx).read(cx).tint();
    let most = bars.iter().map(|b| b.hours).fold(0.0, f64::max).max(0.01);
    // Every label fits only while there are few.
    let every = bars.len().div_ceil(14).max(1);
    h_flex().flex_none().w_full().max_w(px(960.)).h(px(150.)).items_end().gap(px(if bars.len() > 20 { 3. } else { 10. })).children(bars.iter().enumerate().map(|(i, b)| {
        let text = format!("{}: {} h", b.label, b.hours);
        let label = b.label.get(5..).filter(|_| b.label.len() == 10).unwrap_or(&b.label).to_string();
        v_flex()
            .id((ElementId::from(("bars", n)), i.to_string()))
            .role(Role::Label)
            .aria_label(text.clone())
            .flex_1()
            .min_w_0()
            .h_full()
            .justify_end()
            .gap_1()
            .tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
            .child(div().w_full().max_w(px(72.)).rounded_t(px(3.)).min_h(px(2.)).h(relative((b.hours / most * 0.82) as f32)).bg(if b.hours > 0. { tint } else { theme.secondary }))
            .child(div().h_4().text_size(px(10.)).whitespace_nowrap().text_color(theme.muted_foreground).when(i % every == 0, |d| d.child(label)))
    }))
}

/// Weeks as columns, weekdays as rows, brighter for more hours.
fn heatmap(n: usize, days: &[Bar], cx: &App) -> Div {
    let theme = cx.theme().clone();
    let tint = store(cx).read(cx).tint();
    let most = days.iter().map(|b| b.hours).fold(0.0, f64::max).max(0.01);
    let names = ["Mon", "", "Wed", "", "Fri", "", "Sun"];
    h_flex()
        .flex_none()
        .items_start()
        .gap(px(3.))
        .child(v_flex().gap(px(3.)).pr_1().children(names.map(|d| div().h(px(12.)).text_size(px(10.)).line_height(px(12.)).text_color(theme.muted_foreground).child(d))))
        .children(days.chunks(7).enumerate().map(|(w, week)| {
            v_flex().gap(px(3.)).children(week.iter().enumerate().map(|(d, b)| {
                let text = format!("{}: {} h", b.label, b.hours);
                div()
                    .id((ElementId::from(("day", n)), format!("{w}-{d}")))
                    .role(Role::Label)
                    .aria_label(text.clone())
                    .size(px(12.))
                    .rounded(px(3.))
                    // Any time at all stays visible against an empty day.
                    .bg(if b.hours > 0. { tint.opacity((0.25 + 0.75 * b.hours / most) as f32) } else { theme.secondary.opacity(0.6) })
                    .tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
            }))
        }))
}
