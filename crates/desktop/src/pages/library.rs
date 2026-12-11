//! A library section: the browsable, filterable grid of its titles, plus its
//! recommended hubs, collections and folders.

mod cache;
mod picker;
mod view;

use crate::prelude::*;
use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use patina_core::ops::library::{self as lib, FilterView, FolderView};
use patina_plex::{Directory, Hub, LibraryQuery, Metadata, Params};
use serde::{Deserialize, Serialize};

use self::cache::{Fetch, PAGE, Pages};
use self::picker::FilterPicker;
#[allow(unused_imports)]
use self::view::*;
use crate::core::{Load, bg, core, message};
use crate::format::{self, Shape};
use crate::store::{self, store};
use crate::theme::GUTTER;
use crate::widgets::{self, Card, hub::HubRow};

const LETTERS: &str = "#ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const GAP: f32 = 20.;

/// The media types a section lists, for sections with more than one.
fn types_of(kind: &str) -> &'static [(u32, &'static str)] {
    match kind {
        "show" => &[(2, "Shows"), (3, "Seasons"), (4, "Episodes")],
        "artist" => &[(8, "Artists"), (9, "Albums"), (10, "Tracks")],
        _ => &[],
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tab_ {
    Browse,
    Recommended,
    Collections,
    Folders,
}

/// A value filter that is on ("Genre: Drama").
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Picked {
    pub filter: String,
    pub title: String,
    pub value: String,
    pub label: String,
}

/// A saved filter/sort combination, stored in `ui.saved_views` (shared with the TUI).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedView {
    pub id: String,
    pub name: String,
    pub scope: String,
    pub library: String,
    #[serde(default)]
    pub media_type: u32,
    #[serde(default)]
    pub sort: String,
    #[serde(default)]
    pub desc: bool,
    #[serde(default)]
    pub unwatched: bool,
    #[serde(default)]
    pub toggles: Vec<String>,
    #[serde(default)]
    pub picked: Vec<Picked>,
}

/// The saved views of one library.
pub fn saved_views(values: &[serde_json::Value], scope: &str, library: &str) -> Vec<SavedView> {
    values
        .iter()
        .filter_map(|v| serde_json::from_value::<SavedView>(v.clone()).ok())
        .filter(|v| v.scope == scope && v.library == library)
        .collect()
}

/// The sort key to send: the sort's descending key when descending.
fn sort_value(sort: &str, desc: bool, sorts: &[Directory]) -> String {
    if !desc {
        return sort.to_string();
    }
    sorts.iter().find(|d| d.key.as_deref() == Some(sort)).and_then(|d| d.desc_key.clone()).unwrap_or_else(|| format!("{sort}:desc"))
}

/// Index of the first item under each letter present, from the section's first characters.
fn letter_starts(chars: &[Directory]) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    let mut n = 0usize;
    for c in chars {
        let letter = c.title.clone().or_else(|| c.key.clone()).unwrap_or_default().to_uppercase();
        if !out.iter().any(|(l, _)| *l == letter) {
            out.push((letter, n));
        }
        n += c.size.unwrap_or(0).max(0) as usize;
    }
    out
}

/// Grid columns and row height for a width.
fn grid_metrics(width: f32, poster: f32, shape: Shape) -> (usize, f32) {
    let card = if shape == Shape::Landscape { poster * 1.75 } else { poster };
    let columns = (((width + GAP) / (card + GAP)).floor() as usize).max(1);
    let cell = (width - (columns as f32 - 1.) * GAP) / columns as f32;
    let factor = match shape {
        Shape::Poster => 1.5,
        Shape::Landscape => 9. / 16.,
        Shape::Square => 1.,
    };
    (columns, cell * factor + 64.)
}

pub struct Library {
    id: String,
    scope: String,
    tab: Tab_,
    media_type: Option<u32>,
    sort: String,
    desc: bool,
    unwatched: bool,
    toggles: Vec<String>,
    picked: Vec<Picked>,
    sorts: Vec<Directory>,
    filters: Vec<FilterView>,
    pages: Pages,
    chars: Vec<Directory>,
    hubs: Load<Vec<Hub>>,
    collections: Load<Vec<Metadata>>,
    trail: Vec<(Option<String>, String)>,
    folders: Load<FolderView>,
    revision: u64,
    selecting: bool,
    selection: Vec<Metadata>,
    bulk: Bulk,
    view_name: Entity<InputState>,
    picker: Option<Entity<FilterPicker>>,
    scroll: UniformListScrollHandle,
    width: Rc<Cell<f32>>,
    _subs: Vec<Subscription>,
}

#[derive(Default)]
struct Bulk {
    busy: bool,
    done: usize,
    failures: Vec<String>,
}

impl Library {
    pub fn new(id: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let shared = store(cx);
        let (scope, kind, revision) = {
            let s = shared.read(cx);
            (s.scope(), s.sections.iter().find(|d| d.key.as_deref() == Some(id.as_str())).and_then(|d| d.kind.clone()).unwrap_or_default(), s.revision)
        };
        let view_name = cx.new(|cx| InputState::new(window, cx).placeholder("Name this view"));
        let subs = vec![
            cx.observe(&shared, |this: &mut Self, store, cx| {
                let s = store.read(cx);
                if s.revision != this.revision {
                    let since = this.revision;
                    let affected = s.affects(&this.id, since);
                    this.revision = s.revision;
                    if affected {
                        this.reload(cx);
                    }
                }
                cx.notify();
            }),
            cx.subscribe_in(&view_name, window, |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => this.save_view(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }),
        ];
        let mut this = Self {
            media_type: types_of(&kind).first().map(|t| t.0),
            id,
            scope,
            tab: Tab_::Browse,
            sort: "titleSort".into(),
            desc: false,
            unwatched: false,
            toggles: Vec::new(),
            picked: Vec::new(),
            sorts: Vec::new(),
            filters: Vec::new(),
            pages: Pages::default(),
            chars: Vec::new(),
            hubs: Load::Loading,
            collections: Load::Loading,
            trail: Vec::new(),
            folders: Load::Loading,
            revision,
            selecting: false,
            selection: Vec::new(),
            bulk: Bulk::default(),
            view_name,
            picker: None,
            scroll: UniformListScrollHandle::new(),
            width: Rc::new(Cell::new(0.)),
            _subs: subs,
        };
        this.load_sorts(cx);
        this.query_changed(cx);
        this
    }

    fn section<'a>(&self, cx: &'a App) -> Option<&'a Directory> {
        store(cx).read(cx).sections.iter().find(|d| d.key.as_deref() == Some(self.id.as_str()))
    }

    fn kind(&self, cx: &App) -> String {
        self.section(cx).and_then(|d| d.kind.clone()).unwrap_or_default()
    }

    fn filtered(&self) -> bool {
        self.unwatched || !self.toggles.is_empty() || !self.picked.is_empty()
    }

    fn rail_on(&self) -> bool {
        self.sort.starts_with("titleSort") && !self.desc && !self.filtered()
    }

    fn shape(&self) -> Option<Shape> {
        match self.media_type {
            Some(4) => Some(Shape::Landscape),
            Some(t) if t >= 8 => Some(Shape::Square),
            _ => None,
        }
    }

    fn query(&self) -> LibraryQuery {
        let mut filters = Params::new();
        for t in &self.toggles {
            filters.push(t.clone(), "1");
        }
        for p in &self.picked {
            filters.push(p.filter.clone(), p.value.clone());
        }
        LibraryQuery {
            kind: self.media_type,
            sort: Some(sort_value(&self.sort, self.desc, &self.sorts)),
            unwatched: self.unwatched,
            filters,
            start: 0,
            size: 0,
        }
    }

    fn query_key(&self) -> String {
        let q = self.query();
        format!("{:?}|{:?}|{}|{}", q.kind, q.sort, q.unwatched, q.filters.to_query_string())
    }

    /// The listing's query changed: start over, and refetch what depends on it.
    fn query_changed(&mut self, cx: &mut Context<Self>) {
        let key = self.query_key();
        if self.pages.key != key {
            if !self.pages.key.is_empty() {
                self.selection.clear();
            }
            self.pages.reset(key);
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            let first = self.pages.ensure(0, PAGE);
            self.fetch(first, cx);
        }
        self.load_filters(cx);
        self.load_chars(cx);
        cx.notify();
    }

    /// Something on the server changed: refresh the open tab.
    fn reload(&mut self, cx: &mut Context<Self>) {
        match self.tab {
            Tab_::Browse => {
                let again = self.pages.refresh();
                self.fetch(again, cx);
            }
            Tab_::Recommended => self.load_hubs(cx),
            Tab_::Collections => self.load_collections(cx),
            Tab_::Folders => self.load_folders(cx),
        }
    }

    fn fetch(&mut self, list: Vec<Fetch>, cx: &mut Context<Self>) {
        for f in list {
            let app = core(cx);
            let id = self.id.clone();
            let mut q = self.query();
            q.start = f.offset as u32;
            q.size = PAGE as u32;
            cx.spawn(async move |this, cx| {
                let result = bg(async move { Ok::<_, anyhow::Error>(app.server()?.section_items(&id, &q).await?) }).await;
                this.update(cx, |l, cx| {
                    match result {
                        Ok(mc) => l.pages.loaded(f, mc.metadata, mc.total_size.map(|n| n.max(0) as usize)),
                        Err(e) => l.pages.failed(f, message(&e)),
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    fn load_sorts(&mut self, cx: &mut Context<Self>) {
        let (app, id) = (core(cx), self.id.clone());
        cx.spawn(async move |this, cx| {
            let result = bg(async move { Ok::<_, anyhow::Error>(app.server()?.section_sorts(&id).await?) }).await;
            if let Ok(sorts) = result {
                this.update(cx, |l, cx| {
                    l.sorts = sorts;
                    // A descending sort's key may differ from `<sort>:desc`.
                    if l.desc {
                        l.query_changed(cx);
                    }
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn load_filters(&mut self, cx: &mut Context<Self>) {
        let (app, id, kind) = (core(cx), self.id.clone(), self.media_type);
        cx.spawn(async move |this, cx| {
            if let Ok(filters) = bg(async move { lib::section_filters(&app, &id, kind).await }).await {
                this.update(cx, |l, cx| {
                    if l.media_type == kind {
                        l.filters = filters;
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    fn load_chars(&mut self, cx: &mut Context<Self>) {
        if !self.rail_on() {
            self.chars.clear();
            return;
        }
        let (app, id, kind) = (core(cx), self.id.clone(), self.media_type);
        cx.spawn(async move |this, cx| {
            if let Ok(chars) = bg(async move { Ok::<_, anyhow::Error>(app.server()?.section_first_characters(&id, kind).await?) }).await {
                this.update(cx, |l, cx| {
                    if l.media_type == kind && l.rail_on() {
                        l.chars = chars;
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    fn load_hubs(&mut self, cx: &mut Context<Self>) {
        let (app, id) = (core(cx), self.id.clone());
        cx.spawn(async move |this, cx| {
            let result = bg(async move { Ok::<_, anyhow::Error>(app.server()?.section_hubs(&id, 18).await?) }).await;
            this.update(cx, |l, cx| {
                l.hubs = keep_stale(std::mem::take(&mut l.hubs), result);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_collections(&mut self, cx: &mut Context<Self>) {
        let (app, id) = (core(cx), self.id.clone());
        cx.spawn(async move |this, cx| {
            let result = bg(async move { Ok::<_, anyhow::Error>(app.server()?.collections(&id).await?) }).await;
            this.update(cx, |l, cx| {
                l.collections = keep_stale(std::mem::take(&mut l.collections), result);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_folders(&mut self, cx: &mut Context<Self>) {
        let (app, id) = (core(cx), self.id.clone());
        let key = self.trail.last().and_then(|(k, _)| k.clone());
        let depth = self.trail.len();
        cx.spawn(async move |this, cx| {
            let result = bg(async move { lib::section_folders(&app, &id, key.as_deref()).await }).await;
            this.update(cx, |l, cx| {
                if l.trail.len() == depth {
                    l.folders = Load::from_result(result);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn set_tab(&mut self, tab: Tab_, cx: &mut Context<Self>) {
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        match tab {
            Tab_::Browse => {}
            Tab_::Recommended => self.load_hubs(cx),
            Tab_::Collections => self.load_collections(cx),
            Tab_::Folders => {
                self.folders = Load::Loading;
                self.load_folders(cx);
            }
        }
        cx.notify();
    }

    fn set_type(&mut self, t: u32, cx: &mut Context<Self>) {
        self.media_type = Some(t);
        self.toggles.clear();
        self.picked.clear();
        self.filters.clear();
        self.query_changed(cx);
    }

    fn save_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.view_name.read(cx).value().trim().to_string();
        if name.is_empty() {
            return;
        }
        let view = SavedView {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            scope: self.scope.clone(),
            library: self.id.clone(),
            media_type: self.media_type.unwrap_or(0),
            sort: self.sort.clone(),
            desc: self.desc,
            unwatched: self.unwatched,
            toggles: self.toggles.clone(),
            picked: self.picked.clone(),
        };
        let Ok(value) = serde_json::to_value(&view) else { return };
        store(cx).update(cx, |s, cx| s.update_ui(cx, move |ui| ui.saved_views.push(value)));
        self.view_name.update(cx, |v, cx| v.set_value("", window, cx));
    }

    /// Show a saved view.
    pub fn use_view(&mut self, view: &SavedView, cx: &mut Context<Self>) {
        self.tab = Tab_::Browse;
        self.media_type = if view.media_type == 0 { types_of(&self.kind(cx)).first().map(|t| t.0) } else { Some(view.media_type) };
        self.sort = if view.sort.is_empty() { "titleSort".into() } else { view.sort.clone() };
        self.desc = view.desc;
        self.unwatched = view.unwatched;
        self.toggles = view.toggles.clone();
        self.picked = view.picked.clone();
        self.selection.clear();
        self.query_changed(cx);
    }

    fn remove_view(id: String, cx: &mut App) {
        store(cx).update(cx, |s, cx| {
            s.update_ui(cx, move |ui| ui.saved_views.retain(|v| v.get("id").and_then(|i| i.as_str()) != Some(id.as_str())))
        });
    }

    fn toggle_item(&mut self, item: &Metadata, cx: &mut Context<Self>) {
        let key = item.rating_key();
        if let Some(i) = self.selection.iter().position(|m| m.rating_key() == key) {
            self.selection.remove(i);
        } else {
            self.selection.push(item.clone());
        }
        cx.notify();
    }

    fn open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let values: Vec<FilterView> = self.filters.iter().filter(|f| f.kind != "boolean").cloned().collect();
        let picked = self.picked.iter().map(|p| (p.filter.clone(), p.value.clone())).collect();
        let me = cx.entity().downgrade();
        let on_pick: picker::OnPick = Rc::new(move |f: &FilterView, value: String, label: String, _: &mut Window, cx: &mut App| {
            let f = f.clone();
            me.update(cx, |l, cx| {
                l.picker = None;
                if !l.picked.iter().any(|p| p.filter == f.filter && p.value == value) {
                    l.picked.push(Picked { filter: f.filter, title: f.title, value, label });
                    l.query_changed(cx);
                }
                cx.notify();
            })
            .ok();
        });
        let (id, kind) = (self.id.clone(), self.media_type);
        self.picker = Some(cx.new(|cx| FilterPicker::new(id, kind, values, picked, on_pick, window, cx)));
        cx.notify();
    }

    /// Queue, download or mark watched everything selected.
    fn run_bulk(&mut self, action: &'static str, cx: &mut Context<Self>) {
        let list = self.selection.clone();
        if list.is_empty() {
            return;
        }
        self.bulk = Bulk { busy: true, done: 0, failures: Vec::new() };
        cx.notify();
        let app = core(cx);
        let scope = self.scope.clone();
        cx.spawn(async move |this, cx| {
            match action {
                "watched" => {
                    let keys: Vec<String> = list.iter().map(|m| m.rating_key().to_string()).collect();
                    let result = bg(async move { patina_core::undo::set_watched(&app, None, &keys, true).await }).await;
                    this.update(cx, |l, cx| {
                        l.bulk.busy = false;
                        match result {
                            Ok(_) => l.selection.clear(),
                            Err(e) => l.bulk.failures.push(message(&e)),
                        }
                        cx.notify();
                    })
                    .ok();
                    return;
                }
                "queue" => {
                    let n = list.len();
                    let result = {
                        let _guard = crate::core::runtime().enter();
                        patina_core::player::queue_items(app.clone(), list.clone())
                    };
                    this.update(cx, |l, _| match result {
                        Ok(()) => l.bulk.done = n,
                        Err(e) => l.bulk.failures.push(message(&e)),
                    })
                    .ok();
                }
                _ => {
                    for item in list {
                        let current = this.update(cx, |_, cx| store(cx).read(cx).scope()).unwrap_or_default();
                        if current != scope {
                            this.update(cx, |l, _| l.bulk.failures.push("Stopped because the account or server changed.".into())).ok();
                            break;
                        }
                        let (app, key) = (app.clone(), item.rating_key().to_string());
                        let result = bg(async move { patina_core::downloads::enqueue(&app, &key).await }).await;
                        this.update(cx, |l, cx| {
                            match result {
                                Ok(_) => l.bulk.done += 1,
                                Err(e) => l.bulk.failures.push(format!("{}: {}", item.title(), message(&e))),
                            }
                            cx.notify();
                        })
                        .ok();
                    }
                }
            }
            this.update(cx, |l, cx| {
                l.bulk.busy = false;
                if l.bulk.failures.is_empty() {
                    store::toast(cx, format!("{} titles updated", l.bulk.done));
                    l.selection.clear();
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn add_to_collection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.selection.clone();
        if items.iter().any(|m| !matches!(m.kind(), "movie" | "show" | "artist" | "album")) {
            store::error(cx, "Only movies, shows, artists and albums can go in a collection.");
            return;
        }
        crate::dialogs::collection::open_many(items, window, cx);
    }

    fn add_to_playlist(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.selection.clone();
        if items.is_empty() {
            return;
        }
        let first = format::playlist_kind(&items[0]);
        if items.iter().any(|m| format::playlist_kind(m) != first) {
            store::error(cx, "Select only video or only music for a playlist.");
            return;
        }
        crate::dialogs::playlist::open(items, window, cx);
    }
}

/// Keep the previous data when a reload fails, so the page shows it with the error.
fn keep_stale<T>(old: Load<T>, result: anyhow::Result<T>) -> Load<T> {
    match (old, result) {
        (_, Ok(v)) => Load::Ready(v),
        (Load::Ready(v), Err(_)) => Load::Ready(v),
        (_, Err(e)) => Load::Failed(message(&e)),
    }
}


impl Render for Library {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(section) = self.section(cx).cloned() else {
            return widgets::page("library").child(widgets::empty("Library not found", None, cx)).into_any_element();
        };
        let title = section.title.clone().unwrap_or_default();
        let kind = section.kind.clone().unwrap_or_default();
        if self.tab == Tab_::Browse {
            let head = self.head(title, cx);
            let browse = self.browse(&kind, window, cx);
            return v_flex().size_full().child(div().flex_none().px(GUTTER).pt(px(28.)).child(head)).child(div().flex_1().min_h_0().child(browse)).into_any_element();
        }
        let head = self.head(title.clone(), cx);
        let body: AnyElement = match self.tab {
            Tab_::Recommended => match &self.hubs {
                Load::Loading => widgets::loading().into_any_element(),
                Load::Failed(e) => widgets::failed(e.clone(), cx).into_any_element(),
                Load::Ready(hubs) if !hubs.iter().any(|h| !h.metadata.is_empty()) => widgets::empty("No recommendations yet", None, cx).into_any_element(),
                Load::Ready(hubs) => v_flex()
                    .children(hubs.iter().filter(|h| !h.metadata.is_empty()).enumerate().map(|(i, h)| {
                        HubRow::new(ElementId::Name(format!("{}:{i}", h.hub_identifier.as_deref().unwrap_or("")).into()), h.clone())
                    }))
                    .into_any_element(),
            },
            Tab_::Collections => match &self.collections {
                Load::Loading => widgets::loading().into_any_element(),
                Load::Failed(e) => widgets::failed(e.clone(), cx).into_any_element(),
                Load::Ready(list) if list.is_empty() => widgets::empty("No collections", Some("Collections you create in Plex show up here.".into()), cx).into_any_element(),
                Load::Ready(list) => poster_grid("collection", list.clone(), cx).into_any_element(),
            },
            _ => self.folders_view(title, cx),
        };
        widgets::page("library").child(head).child(body).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn dir(key: &str, title: &str, size: i64) -> Directory {
        Directory { key: Some(key.into()), title: Some(title.into()), size: Some(size), ..Default::default() }
    }

    #[test]
    fn descending_sort_uses_the_server_key() {
        let sorts = vec![Directory { key: Some("titleSort".into()), desc_key: Some("titleSort:desc".into()), ..Default::default() }, dir("addedAt", "Date added", 0)];
        assert_eq!(sort_value("titleSort", false, &sorts), "titleSort");
        assert_eq!(sort_value("titleSort", true, &sorts), "titleSort:desc");
        assert_eq!(sort_value("year", true, &sorts), "year:desc");
    }

    #[test]
    fn letters_start_where_the_previous_ones_end() {
        let chars = vec![dir("#", "#", 3), dir("A", "A", 10), dir("C", "c", 2)];
        assert_eq!(letter_starts(&chars), vec![("#".into(), 0), ("A".into(), 3), ("C".into(), 13)]);
    }

    #[test]
    fn grid_fits_columns_to_the_width() {
        let (cols, h) = grid_metrics(900., 160., Shape::Poster);
        assert_eq!(cols, 5);
        assert!((h - ((900. - 80.) / 5. * 1.5 + 64.)).abs() < 0.01);
        assert_eq!(grid_metrics(100., 160., Shape::Poster).0, 1);
        assert_eq!(grid_metrics(900., 160., Shape::Landscape).0, 3);
    }

    #[test]
    fn saved_views_round_trip_and_filter_by_library() {
        let raw: serde_json::Value = serde_json::from_str(
            r#"{"id": "view-1", "name": "Unwatched drama", "scope": "alice:home", "library": "1",
                "mediaType": 0, "sort": "titleSort", "desc": false, "unwatched": true,
                "toggles": [], "picked": [{"filter": "genre", "title": "Genre", "value": "10", "label": "Drama"}]}"#,
        )
        .unwrap();
        let other = serde_json::json!({ "id": "v2", "name": "x", "scope": "alice:home", "library": "2" });
        let views = saved_views(&[raw.clone(), other, serde_json::json!("junk")], "alice:home", "1");
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].picked[0].label, "Drama");
        assert_eq!(serde_json::to_value(&views[0]).unwrap(), raw);
    }
}
