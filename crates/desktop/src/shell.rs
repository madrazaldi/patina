//! The window's content. Signed in: a sidebar that collapses to icons (⌘B),
//! a slim top bar, the page, and the now-playing bar. Otherwise the sign-in
//! gate.

use crate::prelude::*;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState, Undo};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::sidebar::{Sidebar, SidebarCollapsible, SidebarItem, SidebarMenu, SidebarMenuItem, SidebarToggleButton};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Collapsible, Icon, h_flex, v_flex};
use patina_core::session;
use patina_core::state::Stage;

use crate::art::art_of;
use crate::core::core;
use crate::format::initials;
use crate::gate::Gate;
use crate::nav::{self, Nav, Route, nav};
use crate::store::{StoreEvent, store};
use crate::{actions, pages, palette, player, theme};

actions!(patina, [CommandPalette, FocusSearch, Back, Forward, CloseOverlays, ToggleSidebar]);

const CONTEXT: &str = "PatinaShell";

/// A key with the platform's command modifier: ⌘ on macOS, Ctrl elsewhere.
#[cfg(target_os = "macos")]
macro_rules! cmd {
    ($k:literal) => {
        concat!("cmd-", $k)
    };
}
#[cfg(not(target_os = "macos"))]
macro_rules! cmd {
    ($k:literal) => {
        concat!("ctrl-", $k)
    };
}

/// How the command modifier reads in a tooltip: ⌘ on macOS, Ctrl+ elsewhere.
#[cfg(target_os = "macos")]
macro_rules! cmd_label {
    ($k:literal) => {
        concat!("⌘", $k)
    };
}
#[cfg(not(target_os = "macos"))]
macro_rules! cmd_label {
    ($k:literal) => {
        concat!("Ctrl+", $k)
    };
}

#[cfg(target_os = "macos")]
mod macos;

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(cmd!("k"), CommandPalette, Some(CONTEXT)),
        KeyBinding::new(cmd!("z"), Undo, Some(CONTEXT)),
        KeyBinding::new(cmd!("f"), FocusSearch, Some(CONTEXT)),
        KeyBinding::new(cmd!("["), Back, Some(CONTEXT)),
        KeyBinding::new(cmd!("]"), Forward, Some(CONTEXT)),
        KeyBinding::new(cmd!("b"), ToggleSidebar, Some(CONTEXT)),
        KeyBinding::new("escape", CloseOverlays, Some(CONTEXT)),
    ]);
    #[cfg(target_os = "macos")]
    macos::init(cx);
}

pub fn refresh(cx: &mut App) {
    store(cx).update(cx, |s, cx| s.refresh(cx));
    let app = core(cx);
    crate::store::act(cx, async move { session::reload_sections(&app).await }, None, false);
}

/// Identifies the toast of an undo entry.
struct UndoToast;

fn undo_key(id: u64) -> ElementId {
    ElementId::Name(format!("undo-{id}").into())
}

pub struct Main {
    gate: Option<Entity<Gate>>,
    search: Entity<InputState>,
    collapsed: bool,
    focus: FocusHandle,
    /// Set while the search box text is being changed from the store, so it doesn't echo back.
    syncing: bool,
    debug_done: bool,
    _subs: Vec<Subscription>,
}

impl Main {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let shared = store(cx);
        let subs = vec![
            // History and the player retain controls after they leave the focus tree.
            cx.on_focus_lost(window, |this, window, cx| {
                if !window.has_active_dialog(cx) {
                    this.focus.focus(window, cx);
                }
            }),
            cx.observe_in(&shared, window, |this, store, window, cx| {
                // Keep the search box in step when another view clears the query.
                let text = store.read(cx).search.clone();
                if this.search.read(cx).value() != text {
                    this.syncing = true;
                    this.search.update(cx, |s, cx| s.set_value(text, window, cx));
                    this.syncing = false;
                }
                theme::set_tint(store.read(cx).tint(), cx);
                cx.notify();
            }),
            cx.subscribe_in(&shared, window, |_, _, event: &StoreEvent, window, cx| match event {
                StoreEvent::Toast { text, error, undo } => {
                    let mut note = if *error { Notification::error(text.clone()) } else { Notification::new().message(text.clone()) };
                    if let Some(id) = *undo {
                        // Still hides on its own (an action turns that off), and goes once used.
                        note = note
                            .id1::<UndoToast>(undo_key(id))
                            .action(move |_, _, _| {
                                Button::new("undo").outline().small().label("Undo").on_click(move |_, _, cx| actions::undo(Some(id), cx))
                            })
                            .autohide(true);
                    }
                    window.push_notification(note, cx);
                }
                StoreEvent::Undone(id) => window.remove_notification1::<UndoToast>(undo_key(*id), cx),
                StoreEvent::ScopeChanged => {
                    window.close_all_dialogs(cx);
                    nav(cx).update(cx, |n, cx| n.reset(cx));
                }
            }),
            cx.observe(&nav(cx), |_, _, cx| cx.notify()),
            cx.subscribe_in(&search, window, |this, state, e: &InputEvent, window, cx| match e {
                InputEvent::Change if !this.syncing => {
                    let value = state.read(cx).value();
                    store(cx).update(cx, |s, cx| {
                        s.search = value;
                        cx.notify();
                    });
                    if !nav::is(&Route::Search, cx) {
                        nav::push(Route::Search, cx);
                    }
                }
                InputEvent::PressEnter { .. } => {
                    if !nav::is(&Route::Search, cx) {
                        nav::push(Route::Search, cx);
                    }
                    let _ = window;
                }
                _ => {}
            }),
        ];
        theme::set_tint(shared.read(cx).tint(), cx);
        Self { gate: None, search, collapsed: false, focus: cx.focus_handle(), syncing: false, debug_done: false, _subs: subs }
    }

    /// Debug builds: `PATINA_ROUTE=/item/100` opens a page, `PATINA_PLAY=<ratingKey>` starts playback.
    fn debug_start(&mut self, cx: &mut Context<Self>) {
        if self.debug_done {
            return;
        }
        self.debug_done = true;
        let app = core(cx);
        if patina_core::screens::wants_setup(&app) {
            nav::push(Route::Screen("setup".into()), cx);
        }
        // Once a day; a newer version shows as a banner until it is skipped or installed.
        crate::store::quietly(cx, async move { patina_core::updates::check(&app, false).await }, |found, cx| {
            store(cx).update(cx, |s, cx| {
                s.update = found;
                cx.notify();
            })
        });
        let info = &store(cx).read(cx).info;
        let (route, play) = (info.debug_route.clone(), info.debug_play.clone());
        if let Some(text) = route.as_deref().and_then(|r| nav::query(r, "q")) {
            store(cx).update(cx, |s, cx| {
                s.search = text.into();
                cx.notify();
            });
        }
        if let Some(route) = route.as_deref().and_then(Route::parse) {
            nav::push(route, cx);
        }
        if let Some(rk) = play {
            let app = core(cx);
            crate::store::act_then(cx, async move { Ok::<_, anyhow::Error>(app.server()?.metadata(&rk, patina_plex::MetadataOptions::full()).await?) }, |m, cx| {
                if let Some(m) = m {
                    actions::play(&m, cx);
                }
            });
        }
    }

    fn sidebar(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = store(cx).read(cx);
        let route = nav(cx).read(cx).route().clone();
        let collapsed = self.collapsed;
        let link = |label: &str, icon: IconName, target: Route, active: bool| {
            SidebarMenuItem::new(label.to_string()).icon(icon).active(active).on_click(move |_, _, cx| nav::push(target.clone(), cx))
        };
        let is = |r: Route| route == r;
        let active_downloads = s.downloads.iter().filter(|d| matches!(d.state, patina_core::downloads::State::Queued | patina_core::downloads::State::Downloading)).count();
        let tint = s.tint();

        let mut main = SidebarMenu::new()
            .child(link("Home", IconName::House, Route::Home, is(Route::Home)))
            .child(link("Search", IconName::Search, Route::Search, is(Route::Search)))
            .child(link("Pick something", IconName::Dices, Route::Pick, is(Route::Pick)));
        if s.has_tv() {
            main = main.child(link("Watchlist", IconName::Bookmark, Route::Watchlist, is(Route::Watchlist)));
        }
        main = main.child(link("Playlists", IconName::ListMusic, Route::Playlists, is(Route::Playlists)));
        if s.live_tv {
            main = main.child(link("Live TV", IconName::Radio, Route::LiveTv, is(Route::LiveTv)));
        }
        if s.seerr {
            let on = matches!(route, Route::Requests | Route::Seerr { .. });
            main = main.child(link("Requests", IconName::Inbox, Route::Requests, on));
        }
        {
            let mut item = link("Downloads", IconName::Download, Route::Downloads, is(Route::Downloads));
            if active_downloads > 0 {
                item = item.suffix(move |_, _| div().text_xs().text_color(tint).child(active_downloads.to_string()));
            }
            main = main.child(item);
        }

        // The screens the core describes; the ones about several servers only when there are.
        let several = s.session.as_ref().is_some_and(|x| x.servers.len() > 1);
        let discover = SidebarMenu::new().children(patina_core::screens::MENU.iter().filter_map(|(id, title, _)| {
            let icon = match *id {
                "everywhere" if several => IconName::Layers,
                "tonight" => IconName::Sparkles,
                "backlog" => IconName::ListTodo,
                "calendar" => IconName::Calendar,
                "watchlist" if several && s.has_tv() => IconName::MapPin,
                "library?kind=movie" if several => IconName::Clapperboard,
                "library?kind=show" if several => IconName::Tv,
                "stats" => IconName::ChartColumn,
                "servers" if several => IconName::Server,
                "sync" if !s.waiting.is_empty() => IconName::RefreshCw,
                _ => return None,
            };
            let name = id.split('?').next().unwrap_or("");
            let on = matches!(&route, Route::Screen(now) if now == id || (name != "library" && now.split('?').next() == Some(name)) || (name == "library" && now.starts_with(id)));
            let mut item = link(title, icon, Route::Screen((*id).into()), on);
            if *id == "sync" {
                let n = s.waiting.len();
                item = item.suffix(move |_, _| div().text_xs().text_color(tint).child(n.to_string()));
            }
            Some(item)
        }));

        let scanning: Vec<String> = s.activities.iter().filter_map(|a| a.section_id.clone()).collect();
        let libraries = SidebarMenu::new().children(s.sections.iter().map(|d| {
            let key = d.key.clone().unwrap_or_default();
            let icon = match d.kind.as_deref() {
                Some("movie") => IconName::Clapperboard,
                Some("show") => IconName::Tv,
                Some("artist") => IconName::Music,
                Some("photo") => IconName::Image,
                _ => IconName::Folder,
            };
            let active = route == Route::Library { id: key.clone() };
            let mut item = link(d.title.as_deref().unwrap_or(""), icon, Route::Library { id: key.clone() }, active);
            if scanning.contains(&key) {
                item = item.suffix(|_, _| Spinner::new().xsmall());
            }
            item
        }));

        let mut tools = SidebarMenu::new().child(link("Activity", IconName::Activity, Route::Activity, is(Route::Activity)));
        if s.owned() {
            tools = tools.child(link("Server", IconName::Server, Route::Server, is(Route::Server)));
        }
        tools = tools.child(link("Settings", IconName::Settings, Route::Settings, is(Route::Settings)));

        let task = s.activities.first().cloned();
        let session = s.session.clone();
        let version = s.info.version;
        let user_name = session.as_ref().and_then(|x| x.user.as_ref()).map_or("Server owner".to_string(), |u| u.name.clone());
        let thumb = session.as_ref().and_then(|x| x.user.as_ref()).and_then(|u| u.thumb.clone());
        let theme = cx.theme().clone();
        let mac = cfg!(target_os = "macos");

        let mut groups = vec![Section::new(None, main)];
        if !s.sections.is_empty() {
            groups.push(Section::new(Some("Libraries".into()), libraries));
        }
        groups.push(Section::new(Some("Discover".into()), discover));

        let servers = session.as_ref().map(|x| (x.servers.clone(), x.server_id.clone())).unwrap_or_default();
        let user_button = h_flex()
            .id("user")
            .w_full()
            .gap_2()
            // Collapsed, the sidebar leaves just the avatar's width.
            .when(!collapsed, |d| d.p_2())
            .rounded(px(8.))
            .cursor_pointer()
            .hover(|st| st.bg(theme.sidebar_accent))
            .child(
                div()
                    .size_8()
                    .flex_none()
                    .rounded(px(8.))
                    .overflow_hidden()
                    .bg(theme.secondary)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .child(initials(&user_name))
                    .children(art_of(thumb.as_deref(), 32., 32., None).map(|i| i.absolute().inset_0().size_full())),
            )
            .when(!collapsed, |d| {
                d.child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().font_medium().truncate().child(user_name.clone()))
                        .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(session.as_ref().map(|x| x.server_name.clone()).unwrap_or_default())),
                )
                .child(Icon::new(IconName::ChevronsUpDown).size_4().text_color(theme.muted_foreground))
            });
        let user_menu = Button::new("user-menu")
            .ghost()
            .w_full()
            .h_auto()
            .p_0()
            .child(user_button)
            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |mut menu, _, _| {
                menu = menu.min_w(px(224.));
                if servers.0.len() > 1 {
                    menu = menu.label("Switch server");
                    for sv in &servers.0 {
                        let id = sv.id.clone();
                        let current = id == servers.1;
                        menu = menu.item(PopupMenuItem::new(sv.name.clone()).checked(current).on_click(move |_, _, cx| {
                            if current {
                                return;
                            }
                            let app = core(cx);
                            let id = id.clone();
                            crate::store::act(cx, async move { session::switch_server(&app, &id).await }, None, false);
                        }));
                    }
                    menu = menu.separator();
                }
                menu.item(PopupMenuItem::new("Switch user…").icon(IconName::UserRound).on_click(|_, _, cx| nav::push(Route::Settings, cx)))
                    .item(PopupMenuItem::new("Sign out").icon(IconName::LogOut).on_click(|_, _, cx| session::sign_out(&core(cx))))
            });

        let footer = v_flex()
            .w_full()
            .gap_2()
            .when_some(task.filter(|_| !collapsed), |d, task| {
                d.child(
                    v_flex()
                        .id("task")
                        .gap_2()
                        .px_3()
                        .py_2p5()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.sidebar_accent.opacity(0.4))
                        .cursor_pointer()
                        .hover(|st| st.bg(theme.sidebar_accent))
                        .on_click(|_, _, cx| nav::push(Route::Activity, cx))
                        .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(task.title.clone()))
                        .child(Progress::new("task-progress").value(task.progress as f32)),
                )
            })
            .child(SidebarItem::render(tools.gap_1().collapsed(collapsed), "tools", window, cx))
            .child(div().h_px().bg(theme.sidebar_border))
            .child(user_menu);

        Sidebar::new("sidebar")
            .collapsible(SidebarCollapsible::Icon)
            .collapsed(collapsed)
            .w(px(240.))
            // Plain elements, not `SidebarHeader`/`SidebarFooter`: those highlight as a whole on hover.
            .header(
                h_flex()
                    .w_full()
                    .gap_2()
                    .when(!collapsed, |d| d.px_2())
                    .pt(if mac { px(36.) } else { px(12.) })
                    .child(
                        div()
                            .size_8()
                            .flex_none()
                            .rounded(px(8.))
                            .bg(tint)
                            .text_color(theme.primary_foreground)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_sm()
                            .font_semibold()
                            .child("P"),
                    )
                    .when(!collapsed, |d| {
                        d.child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(div().font_semibold().child("Patina"))
                                .child(div().text_xs().text_color(theme.muted_foreground).child(format!("Plex client · {version}"))),
                        )
                    }),
            )
            .children(groups)
            .footer(footer)
    }

    fn topbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let n = nav(cx).read(cx);
        let (can_back, can_forward) = (n.can_back(), n.can_forward());
        let theme = cx.theme().clone();
        let clear_lights = cfg!(target_os = "macos") && self.collapsed;
        h_flex()
            .h(px(52.))
            .flex_none()
            .items_center()
            .gap_0p5()
            .pr_4()
            .pl(if clear_lights { px(84.) } else { px(12.) })
            .border_b_1()
            .border_color(theme.border)
            .child(SidebarToggleButton::new().collapsed(self.collapsed).on_click(cx.listener(|this, _, _, cx| {
                this.collapsed = !this.collapsed;
                cx.notify();
            })))
            .child(div().w_px().h_4().mx_1p5().bg(theme.border))
            .child(Button::new("back").ghost().small().icon(IconName::ChevronLeft).named(concat!("Back (", cmd_label!("["), ")")).disabled(!can_back).on_click(|_, _, cx| nav::back(cx)))
            .child(Button::new("forward").ghost().small().icon(IconName::ChevronRight).named(concat!("Forward (", cmd_label!("]"), ")")).disabled(!can_forward).on_click(|_, _, cx| nav::forward(cx)))
            .child(
                div().ml_2().w(px(320.)).child(
                    Input::new(&self.search)
                        .small()
                        .prefix(Icon::new(IconName::Search).size_4().text_color(theme.muted_foreground))
                        .suffix(Kbd::new(Keystroke::parse(cmd!("f")).unwrap()))
                        .cleanable(true),
                ),
            )
            .child(div().flex_1())
            .child(
                Button::new("commands")
                    .outline()
                    .small()
                    .child(h_flex().gap_2().text_color(theme.muted_foreground).child("Commands").child(Kbd::new(Keystroke::parse(cmd!("k")).unwrap())))
                    .on_click(|_, window, cx| palette::open(window, cx)),
            )
    }

    fn connection_banner(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        h_flex()
            .justify_between()
            .gap_4()
            .py_2()
            .px(theme::GUTTER)
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.danger.opacity(0.08))
            .text_color(theme.muted_foreground)
            .child("Connection lost. Reconnecting… Saved results and downloads remain available.")
            .child(Button::new("retry-connection").outline().small().label("Retry").on_click(|_, _, cx| refresh(cx)))
    }

    fn update_banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let update = store(cx).read(cx).update.clone()?;
        let theme = cx.theme().clone();
        let (url, version) = (update.url.clone(), update.version.clone());
        let hide = |cx: &mut App| {
            store(cx).update(cx, |s, cx| {
                s.update = None;
                cx.notify();
            })
        };
        Some(
            h_flex()
                .gap_3()
                .items_center()
                .py_2()
                .px(theme::GUTTER)
                .border_b_1()
                .border_color(theme.border)
                .bg(theme.secondary.opacity(0.5))
                .text_sm()
                .child(div().flex_1().child(format!("Patina {} is available.", update.version)))
                .child(Button::new("update-see").outline().small().label("See what's new").on_click(move |_, _, cx| actions::open_url(&url, cx)))
                .child(Button::new("update-later").ghost().small().label("Not now").on_click(move |_, _, cx| hide(cx)))
                .child(Button::new("update-skip").ghost().small().label("Skip this version").on_click(move |_, _, cx| {
                    pages::screen::act(format!("skip-update:{version}"), cx);
                    hide(cx);
                })),
        )
    }

    fn content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyView {
        let nav = nav(cx);
        let existing = nav.read(cx).stack_view();
        if let Some(view) = existing {
            return view;
        }
        let route = nav.read(cx).route().clone();
        let view = pages::build(&route, window, cx);
        nav.update(cx, |n: &mut Nav, _| n.current().view = Some(view.clone()));
        view
    }
}

/// A sidebar group: an optional heading over a menu. gpui-kit's `SidebarGroup` draws its
/// 32px heading row even without a label, and its menus space items 8px apart.
#[derive(Clone)]
struct Section {
    label: Option<SharedString>,
    menu: SidebarMenu,
    collapsed: bool,
}

impl Section {
    fn new(label: Option<SharedString>, menu: SidebarMenu) -> Self {
        Self { label, menu, collapsed: false }
    }
}

impl Collapsible for Section {
    fn is_collapsed(&self) -> bool {
        self.collapsed
    }

    fn collapsed(mut self, collapsed: bool) -> Self {
        self.collapsed = collapsed;
        self
    }
}

impl SidebarItem for Section {
    fn render(self, id: impl Into<ElementId>, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let muted = cx.theme().sidebar_foreground.opacity(0.7);
        v_flex()
            .when_some(self.label.filter(|_| !self.collapsed), |d, label| d.pt_2().child(h_flex().h_8().flex_none().px_2().text_xs().text_color(muted).child(label)))
            .child(self.menu.gap_1().collapsed(self.collapsed).render(id, window, cx))
    }
}

impl Nav {
    /// The current page's view, if it is built.
    pub fn stack_view(&self) -> Option<AnyView> {
        self.current_ref().view.clone()
    }
}

impl Render for Main {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (ready, connected) = {
            let s = store(cx).read(cx);
            (matches!(s.stage, Stage::Ready) && s.session.is_some(), s.connected)
        };
        if window.focused(cx).is_none() && !window.has_active_dialog(cx) {
            self.focus.focus(window, cx);
        }
        if !ready {
            let gate = self.gate.get_or_insert_with(|| cx.new(|cx| Gate::new(window, cx))).clone();
            let shell = div().size_full().track_focus(&self.focus).child(gate);
            #[cfg(target_os = "macos")]
            let shell = macos::playback(shell, cx);
            return shell.into_any_element();
        }
        self.gate = None;
        self.debug_start(cx);
        let content = self.content(window, cx);
        let shell = h_flex()
            .relative()
            .size_full()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &CommandPalette, window, cx| palette::open(window, cx)))
            .on_action(cx.listener(|_, _: &Undo, _, cx| actions::undo_latest(cx)))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                this.search.update(cx, |s, cx| {
                    s.focus(window, cx);
                    s.select_all(window, cx);
                })
            }))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                // "/" jumps to search, but only when nothing else (a text field) has focus.
                let k = &e.keystroke;
                let plain = !k.modifiers.platform && !k.modifiers.control && !k.modifiers.alt;
                if k.key == "/" && plain && this.focus.is_focused(window) && !window.has_active_dialog(cx) {
                    cx.stop_propagation();
                    this.search.update(cx, |s, cx| {
                        s.focus(window, cx);
                        s.select_all(window, cx);
                    })
                }
            }))
            .when(nav(cx).read(cx).can_back(), |d| d.on_action(|_: &Back, _, cx| nav::back(cx)))
            .when(nav(cx).read(cx).can_forward(), |d| d.on_action(|_: &Forward, _, cx| nav::forward(cx)))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.collapsed = !this.collapsed;
                cx.notify();
            }))
            .on_action(cx.listener(|_, _: &CloseOverlays, _, cx| {
                store(cx).update(cx, |s, cx| {
                    s.panel = None;
                    cx.notify();
                })
            }))
            .on_mouse_down(MouseButton::Navigate(NavigationDirection::Back), |_, _, cx| nav::back(cx))
            .on_mouse_down(MouseButton::Navigate(NavigationDirection::Forward), |_, _, cx| nav::forward(cx));
        #[cfg(target_os = "macos")]
        let shell = macos::commands(shell, cx);
        shell
            .bg(cx.theme().colors.sidebar)
            .child(self.sidebar(window, cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .bg(cx.theme().background)
                    .child(self.topbar(cx))
                    .when(!connected, |d| d.child(self.connection_banner(cx)))
                    .children(self.update_banner(cx))
                    .child(player::failure_banner(window, cx))
                    .child(player::resume_banner(window, cx))
                    .child(div().flex_1().min_h_0().overflow_hidden().child(content))
                    // While the picture covers the window, the bar is part of it.
                    .when(!player::video::covers(cx), |d| d.child(player::now_playing_bar(window, cx))),
            )
            .children(player::video::overlay(window, cx))
            .into_any_element()
    }
}

