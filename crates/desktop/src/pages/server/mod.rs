//! Server tools for the owner: overview and streaming stats, libraries,
//! maintenance, server settings, and users & devices.

use crate::prelude::*;
use std::collections::HashMap;
use std::rc::Rc;

use chrono::{Local, TimeZone};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tab::{Tab, TabBar};
use patina_core::ops::server::{self as ops, Bucket, Maintenance, Overview, Pref, PrefGroup, Stats, Usage, UsersDevices};
use patina_core::session;
use patina_plex::Directory;

use crate::art::art_of;
use crate::core::{bg, core, message};
use crate::dialogs::server_library;
use crate::format;
use crate::store::{self, store};
use crate::theme;
use crate::widgets;

mod panes;
mod stats;

#[allow(unused_imports)]
use stats::*;

// Shared pieces (also used by the library settings dialog) ------------------------

/// Something a page fetches: the last good data, the last error, and whether a fetch is running.
pub(crate) struct Res<T> {
    pub data: Option<T>,
    pub error: Option<String>,
    pub loading: bool,
}

impl<T> Default for Res<T> {
    fn default() -> Self {
        Self { data: None, error: None, loading: false }
    }
}

impl<T> Res<T> {
    pub fn set(&mut self, result: anyhow::Result<T>) {
        self.loading = false;
        match result {
            Ok(v) => {
                self.data = Some(v);
                self.error = None;
            }
            Err(e) => self.error = Some(message(&e)),
        }
    }
}

/// Saves a setting's new value.
pub(crate) type Save = Rc<dyn Fn(String, &mut App)>;

pub(crate) fn is_on(v: &str) -> bool {
    v == "true" || v == "1"
}

/// The text inputs of text settings, one per setting, kept across renders.
#[derive(Default)]
pub(crate) struct TextPrefs {
    inputs: HashMap<String, Entity<InputState>>,
    subs: Vec<Subscription>,
}

impl TextPrefs {
    /// The input for `pref`; Enter calls `save` with the typed value.
    pub fn input<V: 'static>(
        &mut self,
        pref: &Pref,
        window: &mut Window,
        cx: &mut Context<V>,
        save: impl Fn(&mut V, String, String, &mut Context<V>) + 'static,
    ) -> Entity<InputState> {
        if let Some(i) = self.inputs.get(&pref.id) {
            return i.clone();
        }
        let input = cx.new(|cx| InputState::new(window, cx).default_value(pref.value.clone()));
        let id = pref.id.clone();
        self.subs.push(cx.subscribe_in(&input, window, move |this, state, e: &InputEvent, _, cx| match e {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => save(this, id.clone(), state.read(cx).value().to_string(), cx),
            _ => {}
        }));
        self.inputs.insert(pref.id.clone(), input.clone());
        input
    }
}

/// One server or library setting: a switch, a menu of choices, or text with Save.
pub(crate) fn pref_row(pref: &Pref, show_id: bool, first: bool, input: Option<Entity<InputState>>, save: Save, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let id = SharedString::from(format!("pref-{}", pref.id));
    let control: AnyElement = if pref.kind == "bool" {
        let save = save.clone();
        Switch::new(id).checked(is_on(&pref.value)).on_click(move |on: &bool, _, cx| save(if *on { "true".into() } else { "false".into() }, cx)).into_any_element()
    } else if !pref.options.is_empty() {
        let current = pref.options.iter().find(|(v, _)| *v == pref.value).map_or(pref.value.clone(), |(_, l)| l.clone());
        let (options, value) = (pref.options.clone(), pref.value.clone());
        Button::new(id)
            .outline()
            .small()
            .w_full()
            .justify_between()
            .child(div().flex_1().min_w_0().truncate().text_left().child(current))
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for (v, l) in &options {
                    let (v, save) = (v.clone(), save.clone());
                    menu = menu.item(PopupMenuItem::new(l.clone()).checked(v == value).on_click(move |_, _, cx| save(v.clone(), cx)));
                }
                menu
            })
            .into_any_element()
    } else {
        match input {
            Some(input) => {
                let typed = input.read(cx).value().to_string();
                let dirty = typed != pref.value;
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(Input::new(&input).small()))
                    .when(dirty, |d| d.child(Button::new(id).primary().small().label("Save").on_click(move |_, _, cx| save(typed.clone(), cx))))
                    .into_any_element()
            }
            None => div().into_any_element(),
        }
    };
    h_flex()
        .flex_none()
        .px_4()
        .py_3p5()
        .gap_6()
        .items_center()
        .when(!first, |d| d.border_t_1().border_color(theme.border))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    h_flex()
                        .gap_2()
                        .items_baseline()
                        .text_sm()
                        .font_medium()
                        .child(pref.label.clone())
                        .when(show_id, |d| d.child(div().text_size(px(11.)).font_normal().text_color(muted).child(pref.id.clone()))),
                )
                .when_some(pref.summary.clone().filter(|s| !s.is_empty()), |d, s| d.child(div().mt_0p5().text_size(px(13.)).text_color(muted).child(s))),
        )
        .child(h_flex().w(px(260.)).flex_none().justify_end().child(control))
        .into_any_element()
}

/// A card with a bordered title row, holding divided rows.
fn titled_card(title: &str, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .flex_none()
        .rounded(px(12.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.colors.group_box)
        .overflow_hidden()
        .child(div().px_6().py_4().border_b_1().border_color(theme.border).text_base().font_semibold().child(title.to_string()))
}

/// A padded card.
fn card(cx: &App) -> Div {
    let theme = cx.theme();
    v_flex().p_6().gap_6().rounded(px(12.)).border_1().border_color(theme.border).bg(theme.colors.group_box)
}

fn card_title(text: &str) -> Div {
    div().text_base().font_semibold().child(text.to_string())
}

// The page -------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pane {
    Overview,
    Libraries,
    Maintenance,
    Settings,
    Users,
}

const PANES: [(Pane, &str); 5] = [
    (Pane::Overview, "Overview"),
    (Pane::Libraries, "Libraries"),
    (Pane::Maintenance, "Maintenance"),
    (Pane::Settings, "Settings"),
    (Pane::Users, "Users & devices"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Period {
    Day,
    Month,
}

struct StatsView {
    stats: Stats,
    since: i64,
    step: i64,
}

pub struct Server {
    pane: Pane,
    period: Period,
    overview: Res<Rc<Overview>>,
    stats: Res<Rc<StatsView>>,
    maintenance: Res<Maintenance>,
    prefs: Res<Vec<PrefGroup>>,
    people: Res<Rc<UsersDevices>>,
    filter: Entity<InputState>,
    advanced: bool,
    group: Option<String>,
    saving: Option<&'static str>,
    table: bool,
    hover: Option<usize>,
    text_prefs: TextPrefs,
    _subs: Vec<Subscription>,
}

impl Server {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Search all settings"));
        let subs = vec![
            cx.subscribe_in(&filter, window, |_, _, e: &InputEvent, _, cx| {
                if matches!(e, InputEvent::Change) {
                    cx.notify();
                }
            }),
            // Live scans and section edits arrive through the store.
            cx.observe(&store(cx), |_, _, cx| cx.notify()),
        ];
        let mut this = Self {
            pane: Pane::Overview,
            period: Period::Day,
            overview: Res::default(),
            stats: Res::default(),
            maintenance: Res::default(),
            prefs: Res::default(),
            people: Res::default(),
            filter,
            advanced: false,
            group: None,
            saving: None,
            table: false,
            hover: None,
            text_prefs: TextPrefs::default(),
            _subs: subs,
        };
        this.load(cx);
        this
    }

    /// Fetch what the open tab shows.
    fn load(&mut self, cx: &mut Context<Self>) {
        let app = core(cx);
        match self.pane {
            Pane::Overview => {
                self.overview.loading = true;
                let a = app.clone();
                cx.spawn(async move |this, cx| {
                    let result = bg(async move { ops::server_overview(&a).await }).await;
                    this.update(cx, |s, cx| {
                        s.overview.set(result.map(Rc::new));
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
                self.load_stats(cx);
            }
            Pane::Libraries => {}
            Pane::Maintenance => {
                self.maintenance.loading = true;
                cx.spawn(async move |this, cx| {
                    let result = bg(async move { ops::maintenance(&app).await }).await;
                    this.update(cx, |s, cx| {
                        s.maintenance.set(result);
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }
            Pane::Settings => {
                self.prefs.loading = true;
                cx.spawn(async move |this, cx| {
                    let result = bg(async move { ops::settings(&app).await }).await;
                    this.update(cx, |s, cx| {
                        s.prefs.set(result);
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }
            Pane::Users => {
                self.people.loading = true;
                cx.spawn(async move |this, cx| {
                    let result = bg(async move { ops::users_devices(&app).await }).await;
                    this.update(cx, |s, cx| {
                        s.people.set(result.map(Rc::new));
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }
        }
    }

    fn load_stats(&mut self, cx: &mut Context<Self>) {
        self.stats.loading = true;
        let app = core(cx);
        let now = format::now();
        // Hourly buckets for a day, daily ones for a month.
        let (timespan, step, since) = match self.period {
            Period::Day => (6, 3600, now - 86_400),
            Period::Month => (4, 86_400, now - 30 * 86_400),
        };
        let period = self.period;
        cx.spawn(async move |this, cx| {
            let result = bg(async move { ops::server_stats(&app, timespan, since).await }).await;
            this.update(cx, |s, cx| {
                if s.period == period {
                    s.stats.set(result.map(|stats| Rc::new(StatsView { stats, since, step })));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn set_pane(&mut self, pane: Pane, cx: &mut Context<Self>) {
        if self.pane != pane {
            self.pane = pane;
            self.load(cx);
            cx.notify();
        }
    }

    /// Save a server setting and keep the shown value in step.
    fn save(&mut self, id: String, value: String, cx: &mut Context<Self>) {
        let app = core(cx);
        let weak = cx.entity().downgrade();
        let (i, v) = (id.clone(), value.clone());
        store::act_then(cx, async move { Ok::<_, anyhow::Error>(app.server()?.set_pref(&i, &v).await?) }, move |_, cx| {
            store::toast(cx, "Setting saved");
            weak.update(cx, |s, cx| {
                s.saved(&id, &value);
                cx.notify();
            })
            .ok();
        });
    }

    fn saved(&mut self, id: &str, value: &str) {
        let set = |p: &mut Pref| {
            if p.id == id {
                p.value = value.to_string();
            }
        };
        if let Some(groups) = &mut self.prefs.data {
            groups.iter_mut().flat_map(|g| g.prefs.iter_mut()).for_each(set);
        }
        if let Some(m) = &mut self.maintenance.data {
            m.schedule.iter_mut().for_each(set);
            for t in &mut m.tasks {
                if let Some(p) = &mut t.pref
                    && p.id == id
                {
                    p.value = value.to_string();
                    t.task.enabled = is_on(value);
                }
            }
        }
    }

    fn saver(&self, id: &str, cx: &mut Context<Self>) -> Save {
        let (id, weak) = (id.to_string(), cx.entity().downgrade());
        Rc::new(move |value, cx| {
            weak.update(cx, |s, cx| s.save(id.clone(), value, cx)).ok();
        })
    }

    fn row(&mut self, pref: &Pref, show_id: bool, first: bool, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let input = (pref.kind != "bool" && pref.options.is_empty()).then(|| self.text_prefs.input(pref, window, cx, |s, id, value, cx| s.save(id, value, cx)));
        let save = self.saver(&pref.id, cx);
        pref_row(pref, show_id, first, input, save, cx)
    }

    /// Loading, or the error with a way to try again.
    fn status<T>(&self, res: &Res<T>, cx: &mut Context<Self>) -> AnyElement {
        match &res.error {
            Some(e) => widgets::failed(e.clone(), cx).child(Button::new("retry").outline().small().mt_3().label("Try again").on_click(cx.listener(|this, _, _, cx| this.load(cx)))).into_any_element(),
            None => widgets::loading().into_any_element(),
        }
    }

    fn act(cx: &mut App, fut: impl Future<Output = anyhow::Result<()>> + Send + 'static, ok: &str) {
        store::act(cx, fut, Some(ok.to_string()), false);
    }
}

/// Groups with the settings that pass the advanced switch and the filter.
fn filter_groups(all: &[PrefGroup], filter: &str, advanced: bool) -> Vec<PrefGroup> {
    all.iter()
        .map(|g| PrefGroup {
            prefs: g
                .prefs
                .iter()
                .filter(|p| (advanced || !p.advanced) && (filter.is_empty() || [&p.label, &p.id, p.summary.as_ref().unwrap_or(&String::new())].iter().any(|s| s.to_lowercase().contains(filter))))
                .cloned()
                .collect(),
            ..g.clone()
        })
        .filter(|g| !g.prefs.is_empty())
        .collect()
}


impl Render for Server {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let s = store(cx).read(cx);
        if !s.owned() {
            return widgets::page("server").child(widgets::empty("Server tools need owner access", Some("This server is shared with you.".into()), cx)).into_any_element();
        }
        let name = s.session.as_ref().map(|x| x.server_name.clone()).unwrap_or_default();
        let selected = PANES.iter().position(|(p, _)| *p == self.pane).unwrap_or(0);
        let tabs = TabBar::new("server-tabs")
            .segmented()
            .small()
            .selected_index(selected)
            .on_click(cx.listener(|this, ix: &usize, _, cx| this.set_pane(PANES[*ix].0, cx)))
            .children(PANES.iter().map(|(_, label)| Tab::new().label(*label)));
        let head = h_flex()
            .mb_6()
            .flex_wrap()
            .items_end()
            .justify_between()
            .gap_6()
            .child(
                v_flex()
                    .min_w_0()
                    .child(div().text_3xl().font_semibold().line_height(rems(2.25)).child(name))
                    .child(div().mt_1().text_color(theme.muted_foreground).child("Manage your Plex Media Server.")),
            )
            .child(tabs);
        let error = match self.pane {
            Pane::Overview => self.overview.error.clone().filter(|_| self.overview.data.is_some()).or_else(|| self.stats.error.clone().filter(|_| self.stats.data.is_some())),
            Pane::Maintenance => self.maintenance.error.clone().filter(|_| self.maintenance.data.is_some()),
            Pane::Settings => self.prefs.error.clone().filter(|_| self.prefs.data.is_some()),
            Pane::Users => self.people.error.clone().filter(|_| self.people.data.is_some()),
            Pane::Libraries => None,
        };
        let body = match self.pane {
            Pane::Overview => match self.overview.data.clone() {
                Some(o) => self.overview_view(&o, window, cx),
                None => self.status(&self.overview, cx),
            },
            Pane::Libraries => self.libraries_view(cx),
            Pane::Maintenance => self.maintenance_view(window, cx),
            Pane::Settings => self.settings_view(window, cx),
            Pane::Users => match self.people.data.clone() {
                Some(d) => self.users_view(&d, window, cx),
                None => self.status(&self.people, cx),
            },
        };
        widgets::page("server")
            .child(head)
            .when_some(error, |d, e| d.child(div().mb_3().text_sm().text_color(theme.danger).child(format!("Could not refresh: {e}"))))
            .child(body)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn slots_fill_gaps_on_the_server_grid() {
        let b = |at, lan, wan| Bucket { at, lan, wan };
        let s = slots(&[b(7200, 1, 2), b(14_400, 3, 0)], 100, 3600, 14_500);
        assert_eq!(s.first().map(|s| s.at), Some(3600));
        assert_eq!(s.len(), 4);
        assert_eq!(s[1], Slot { at: 7200, lan: 1, wan: 2 });
        assert_eq!(s[2], Slot { at: 10_800, lan: 0, wan: 0 });
        assert_eq!(s[3].lan, 3);
    }

    #[test]
    fn a_corrupt_timestamp_does_not_explode_the_chart() {
        let b = |at, lan, wan| Bucket { at, lan, wan };
        let s = slots(&[b(0, 1, 0), b(i64::MAX / 2, 1, 0)], 0, 3600, 7200);
        assert_eq!(s.len(), MAX_SLOTS as usize);
    }

    #[test]
    fn scale_picks_units_and_steps() {
        let (top, ticks) = scale(3 * 1024 * 1024);
        assert_eq!(top, 3. * 1024. * 1024.);
        let labels: Vec<&str> = ticks.iter().map(|(_, l)| l.as_str()).collect();
        assert_eq!(labels, ["0", "1 MB", "2 MB", "3 MB"]);
        let (_, ticks) = scale(700);
        assert_eq!(ticks.last().map(|(_, l)| l.as_str()), Some("750 B"));
    }

    #[test]
    fn hours_and_intervals() {
        assert_eq!(hours(45_000), "13");
        assert_eq!(hours(9000), "2.5");
        assert_eq!(every(Some(1)), "Daily");
        assert_eq!(every(Some(7)), "Every 7 days");
        assert_eq!(every(None), "");
    }

    #[test]
    fn settings_filter() {
        let pref = |id: &str, advanced: bool| Pref { id: id.into(), label: format!("{id} label"), summary: None, kind: "text".into(), value: String::new(), options: vec![], advanced, group: "g".into() };
        let groups = vec![PrefGroup { id: "g".into(), label: "G".into(), prefs: vec![pref("FriendlyName", false), pref("LogVerbose", true)] }];
        assert_eq!(filter_groups(&groups, "", false)[0].prefs.len(), 1);
        assert_eq!(filter_groups(&groups, "", true)[0].prefs.len(), 2);
        assert!(filter_groups(&groups, "verbose", false).is_empty());
        assert_eq!(filter_groups(&groups, "friendly", true)[0].prefs[0].id, "FriendlyName");
    }
}
