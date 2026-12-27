//! Drawing the library page: header, toolbar, grid, letter rail and folders.

#[allow(unused_imports)]
use super::*;

/// A chip-style toggle button (Unwatched, boolean filters).
pub(super) fn chip(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool) -> Button {
    let b = Button::new(id).small().rounded_full().label(label);
    if on { b.primary() } else { b.outline() }
}

pub(super) fn divider(cx: &App) -> Div {
    div().w_px().h_5().mx_1().bg(cx.theme().border)
}

/// A wrapping grid of cards (collections, folder items).
pub(super) fn poster_grid(id: &str, items: Vec<Metadata>, cx: &App) -> Div {
    let w = store(cx).read(cx).poster_width();
    h_flex().flex_wrap().items_start().gap_5().children(items.into_iter().enumerate().map(|(i, item)| {
        Card::new(ElementId::Name(format!("{id}:{}:{i}", item.rating_key()).into()), item).width(w)
    }))
}

impl Library {
    pub(super) fn head(&self, title: String, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let scan = store(cx).read(cx).activities.iter().find(|a| a.section_id.as_deref() == Some(self.id.as_str())).cloned();
        let owned = store(cx).read(cx).owned();
        let id = self.id.clone();
        let tabs = [Tab_::Browse, Tab_::Recommended, Tab_::Collections, Tab_::Folders];
        let selected = tabs.iter().position(|t| *t == self.tab).unwrap_or(0);
        h_flex()
            .mb_6()
            .items_end()
            .justify_between()
            .gap_6()
            .child(
                h_flex()
                    .min_w_0()
                    .items_center()
                    .gap_3p5()
                    .child(div().text_3xl().font_semibold().truncate().child(title))
                    .when_some(scan, |d, scan| {
                        d.child(
                            h_flex()
                                .gap_1p5()
                                .px_2()
                                .py_0p5()
                                .rounded(px(6.))
                                .border_1()
                                .border_color(theme.border)
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(Spinner::new().xsmall())
                                .child(format!("Scanning… {}%", scan.progress)),
                        )
                    }),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        TabBar::new("library-tabs")
                            .segmented()
                            .small()
                            .selected_index(selected)
                            .on_click(cx.listener(move |this, ix: &usize, _, cx| this.set_tab(tabs[*ix], cx)))
                            .child(Tab::new().label("Library"))
                            .child(Tab::new().label("Recommended"))
                            .child(Tab::new().label("Collections"))
                            .child(Tab::new().label("Folders")),
                    )
                    .when(owned, |d| {
                        d.child(Button::new("scan").outline().small().icon(IconName::RefreshCw).named("Scan library files").on_click(move |_, _, cx| {
                            let (app, id) = (core(cx), id.clone());
                            store::act(cx, async move { Ok::<_, anyhow::Error>(app.server()?.refresh_section(&id, false, None).await?) }, Some("Scanning library…".into()), false);
                        }))
                    }),
            ).into_any_element()
    }

    pub(super) fn toolbar(&self, kind: &str, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let types = types_of(kind);
        let watchable = kind != "artist" && kind != "photo";
        let booleans: Vec<FilterView> = self.filters.iter().filter(|f| f.kind == "boolean" && f.filter != "unwatched").cloned().collect();
        let has_values = self.filters.iter().any(|f| f.kind != "boolean");
        let noun = types.iter().find(|t| Some(t.0) == self.media_type).map(|t| t.1.to_lowercase().trim_end_matches('s').to_string()).unwrap_or_else(|| "item".into());
        let sorts: Vec<(String, String)> = if self.sorts.is_empty() {
            [("titleSort", "Title"), ("addedAt", "Date added"), ("originallyAvailableAt", "Release date"), ("rating", "Rating")].iter().map(|(k, t)| (k.to_string(), t.to_string())).collect()
        } else {
            self.sorts.iter().filter_map(|d| Some((d.key.clone()?, d.title.clone().unwrap_or_default()))).collect()
        };
        let sort_label = sorts.iter().find(|(k, _)| *k == self.sort).map(|(_, t)| t.clone()).unwrap_or_else(|| "Title".into());
        let me = cx.entity().downgrade();
        let saved = saved_views(&store(cx).read(cx).settings.ui.saved_views, &self.scope, &self.id);
        let name_empty = self.view_name.read(cx).value().trim().is_empty();

        let mut first = h_flex().flex_wrap().items_center().gap_2();
        if types.len() > 1 {
            let selected = types.iter().position(|t| Some(t.0) == self.media_type).unwrap_or(0);
            first = first
                .child(
                    TabBar::new("types")
                        .segmented()
                        .small()
                        .selected_index(selected)
                        .on_click(cx.listener(move |this, ix: &usize, _, cx| this.set_type(types[*ix].0, cx)))
                        .children(types.iter().map(|(_, label)| Tab::new().label(*label))),
                )
                .child(divider(cx));
        }
        first = first
            .child(
                Button::new("sort")
                    .outline()
                    .small()
                    .min_w(px(144.))
                    .label(sort_label)
                    .icon(Icon::new(IconName::ChevronDown).size_3())
                    .dropdown_menu(move |mut menu, _, _| {
                        for (key, title) in sorts.clone() {
                            let me = me.clone();
                            menu = menu.item(PopupMenuItem::new(title).on_click(move |_, _, cx| {
                                let key = key.clone();
                                me.update(cx, |l, cx| {
                                    l.sort = key;
                                    l.query_changed(cx);
                                })
                                .ok();
                            }));
                        }
                        menu
                    }),
            )
            .child(
                Button::new("direction")
                    .outline()
                    .small()
                    .icon(if self.desc { IconName::ArrowDownWideNarrow } else { IconName::ArrowUpNarrowWide })
                    .named(if self.desc { "Descending" } else { "Ascending" })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.desc = !this.desc;
                        this.query_changed(cx);
                    })),
            );
        if has_values {
            let picker = self.picker.clone();
            first = first.child(
                Popover::new("filter-picker")
                    .anchor(Anchor::TopLeft)
                    .open(picker.is_some())
                    .on_open_change(cx.listener(|this, open: &bool, window, cx| {
                        if *open {
                            this.open_picker(window, cx);
                        } else {
                            this.picker = None;
                            cx.notify();
                        }
                    }))
                    .trigger(Button::new("filter").outline().small().icon(IconName::ListFilter).label("Filter"))
                    .content(move |_, _, _| match &picker {
                        Some(p) => p.clone().into_any_element(),
                        None => div().into_any_element(),
                    }),
            );
        }
        if watchable || !booleans.is_empty() {
            first = first.child(divider(cx));
        }
        if watchable {
            first = first.child(chip("unwatched", "Unwatched", self.unwatched).on_click(cx.listener(|this, _, _, cx| {
                this.unwatched = !this.unwatched;
                this.query_changed(cx);
            })));
        }
        for (i, f) in booleans.into_iter().enumerate() {
            let on = self.toggles.contains(&f.filter);
            first = first.child(chip(("bool", i), f.title.clone(), on).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(at) = this.toggles.iter().position(|t| *t == f.filter) {
                    this.toggles.remove(at);
                } else {
                    this.toggles.push(f.filter.clone());
                }
                this.query_changed(cx);
            })));
        }
        let selecting = self.selecting;
        first = first
            .child(
                Button::new("select")
                    .outline()
                    .small()
                    .label("Select titles")
                    .when(selecting, |b| b.text_color(store(cx).read(cx).tint()).border_color(store(cx).read(cx).tint().opacity(0.5)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.selecting = !this.selecting;
                        if !this.selecting {
                            this.selection.clear();
                        }
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
            .when_some(self.pages.total, |d, total| d.child(div().text_sm().text_color(theme.muted_foreground).child(format::plural(total as i64, &noun))));

        let picked = (!self.picked.is_empty()).then(|| {
            h_flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .children(self.picked.iter().enumerate().map(|(i, p)| {
                    Button::new(("picked", i))
                        .secondary()
                        .small()
                        .rounded_full()
                        .tooltip("Remove filter")
                        .child(h_flex().gap_1().child(div().text_color(theme.muted_foreground).child(format!("{}:", p.title))).child(p.label.clone()).child(Icon::new(IconName::X).size_3().text_color(theme.muted_foreground)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if i < this.picked.len() {
                                this.picked.remove(i);
                            }
                            this.query_changed(cx);
                        }))
                }))
                .child(Button::new("clear-picked").ghost().small().label("Clear").on_click(cx.listener(|this, _, _, cx| {
                    this.picked.clear();
                    this.query_changed(cx);
                })))
        });

        let views = h_flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(div().w(px(208.)).child(Input::new(&self.view_name).small()))
            .child(Button::new("save-view").outline().small().label("Save view").disabled(name_empty).on_click(cx.listener(|this, _, window, cx| this.save_view(window, cx))))
            .children(saved.into_iter().enumerate().map(|(i, view)| {
                let (v, id, name) = (view.clone(), view.id.clone(), view.name.clone());
                let on_home = patina_core::discovery::on_home(&core(cx), &id);
                let home_id = id.clone();
                h_flex()
                    .child(
                        Button::new(("view-home", i))
                            .secondary()
                            .small()
                            .icon(IconName::House)
                            .when(on_home, |b| b.text_color(store(cx).read(cx).tint()))
                            .named(if on_home { format!("Take {name} off Home") } else { format!("Show {name} on Home") })
                            .on_click(move |_, _, cx| crate::pages::screen::act(format!("home-row:{home_id}"), cx)),
                    )
                    .child(Button::new(("view", i)).secondary().small().label(view.name.clone()).on_click(cx.listener(move |this, _, _, cx| this.use_view(&v, cx))))
                    .child(Button::new(("view-x", i)).secondary().small().icon(IconName::X).named(format!("Remove saved view {name}")).on_click(move |_, _, cx| Self::remove_view(id.clone(), cx)))
            }));
        let _ = window;
        v_flex().flex_none().mb_6().gap_3().pb_4().border_b_1().border_color(theme.border).child(first).children(picked).child(views).into_any_element()
    }

    pub(super) fn bulk_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let (busy, n) = (self.bulk.busy, self.selection.len());
        let off = busy || n == 0;
        let owned = store(cx).read(cx).owned();
        v_flex()
            .flex_none()
            .child(
                h_flex()
                    .mb_4()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.colors.group_box)
                    .px_3()
                    .py_2()
                    .when(busy, |d| d.child(Spinner::new().small()))
                    .child(div().mr_2().text_sm().font_medium().child(if busy { format!("{n} selected · {} complete", self.bulk.done) } else { format!("{n} selected") }))
                    .child(Button::new("bulk-queue").outline().small().label("Add to queue").disabled(off).on_click(cx.listener(|this, _, _, cx| this.run_bulk("queue", cx))))
                    .child(Button::new("bulk-download").outline().small().label("Download").disabled(off).on_click(cx.listener(|this, _, _, cx| this.run_bulk("download", cx))))
                    .child(Button::new("bulk-watched").outline().small().label("Mark watched").disabled(off).on_click(cx.listener(|this, _, _, cx| this.run_bulk("watched", cx))))
                    .child(Button::new("bulk-playlist").outline().small().label("Add to playlist").disabled(off).on_click(cx.listener(|this, _, window, cx| this.add_to_playlist(window, cx))))
                    .when(owned, |d| {
                        d.child(Button::new("bulk-collection").outline().small().label("Add to collection").disabled(off).on_click(cx.listener(|this, _, window, cx| this.add_to_collection(window, cx))))
                    })
                    .child(div().flex_1())
                    .child(Button::new("bulk-clear").ghost().small().label("Clear selection").disabled(off).on_click(cx.listener(|this, _, _, cx| {
                        this.selection.clear();
                        cx.notify();
                    }))),
            )
            .when(!self.bulk.failures.is_empty(), |d| {
                d.child(gpui_kit::component::alert::Alert::error("bulk-failures", format!("{} completed. {}", self.bulk.done, self.bulk.failures.join("\n"))).mb_4())
            }).into_any_element()
    }

    pub(super) fn grid(&self, cx: &mut Context<Self>) -> AnyElement {
        let total = self.pages.total.unwrap_or(0);
        let shape = self.shape().unwrap_or(Shape::Poster);
        let poster = store(cx).read(cx).poster_width();
        let width = self.width.get();
        let (columns, row_h) = grid_metrics(width.max(1.), poster, shape);
        let rows = if width > 0. { total.div_ceil(columns) } else { 0 };
        let me = cx.entity();
        let measured = self.width.clone();
        let view = cx.entity_id();
        let list = uniform_list("library-grid", rows, move |range, _, cx| {
            me.update(cx, |l, cx| {
                let (start, end) = (range.start * columns, (range.end * columns).min(total));
                let need = l.pages.ensure(start, end);
                l.fetch(need, cx);
                let selecting = l.selecting;
                range
                    .map(|r| {
                        h_flex()
                            .w_full()
                            .h(px(row_h))
                            .gap(px(GAP))
                            .items_start()
                            .children((0..columns).map(|c| {
                                let index = r * columns + c;
                                let cell = div().flex_1().min_w_0().h_full();
                                if index >= total {
                                    return cell.into_any_element();
                                }
                                match l.pages.at(index).cloned() {
                                    Some(item) => {
                                        let selected = l.selection.iter().any(|m| m.rating_key() == item.rating_key());
                                        let me = cx.entity().downgrade();
                                        let toggle = item.clone();
                                        let mut card = Card::new(ElementId::Name(format!("grid:{index}:{}", item.rating_key()).into()), item).selecting(selecting, selected, move |_, cx| {
                                            me.update(cx, |l, cx| l.toggle_item(&toggle, cx)).ok();
                                        });
                                        if let Some(s) = l.shape() {
                                            card = card.shape(s);
                                        }
                                        cell.child(card).into_any_element()
                                    }
                                    None => cell.child(Skeleton::new().w_full().h(px(row_h - 64.)).rounded(px(10.))).into_any_element(),
                                }
                            }))
                            .into_any_element()
                    })
                    .collect::<Vec<_>>()
            })
        })
        .track_scroll(&self.scroll)
        .size_full();
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let w: f32 = bounds.size.width.into();
                        if (measured.get() - w).abs() > 0.5 {
                            measured.set(w);
                            // Rows need the width: render again once this frame is done (a notify
                            // in the middle of drawing can be dropped, leaving the grid empty).
                            window.defer(cx, move |_, cx| cx.notify(view));
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(list)
            .into_any_element()
    }

    pub(super) fn rail(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let starts = letter_starts(&self.chars);
        let columns = grid_metrics(self.width.get().max(1.), store(cx).read(cx).poster_width(), self.shape().unwrap_or(Shape::Poster)).0;
        v_flex().flex_none().ml_3p5().children(LETTERS.chars().map(|l| {
            let at = starts.iter().find(|(s, _)| s.as_str() == l.to_string()).map(|(_, i)| *i);
            div()
                .id(SharedString::from(format!("letter-{l}")))
                .h(px(17.))
                .w(px(18.))
                .text_center()
                .text_size(px(10.5))
                .line_height(px(17.))
                .font_family(if cfg!(target_os = "macos") { "Menlo" } else if cfg!(target_os = "windows") { "Consolas" } else { "monospace" })
                .text_color(theme.muted_foreground)
                .when(at.is_none(), |d| d.opacity(0.3))
                .when_some(at, |d, at| {
                    d.cursor_pointer().hover(|s| s.text_color(theme.foreground)).on_click(cx.listener(move |this, _, _, cx| {
                        this.scroll.scroll_to_item(at / columns.max(1), ScrollStrategy::Top);
                        cx.notify();
                    }))
                })
                .child(l.to_string())
        })).into_any_element()
    }

    pub(super) fn browse(&mut self, kind: &str, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let mut top = v_flex().flex_none().child(self.toolbar(kind, window, cx));
        if self.selecting {
            top = top.child(self.bulk_bar(cx));
        }
        if let Some(e) = self.pages.error.clone() {
            let stale = self.pages.total.unwrap_or(0) > 0;
            top = top.child(status_error(e, stale, cx).child(Button::new("retry").outline().small().mt_2().label("Retry").on_click(cx.listener(|this, _, _, cx| {
                let again = this.pages.refresh();
                this.fetch(again, cx);
                cx.notify();
            }))));
        }
        let body: AnyElement = match self.pages.total {
            Some(0) if !self.pages.loading() => widgets::empty("No matches", Some("Try a different filter.".into()), cx).into_any_element(),
            None if self.pages.error.is_none() => widgets::loading().into_any_element(),
            None => div().into_any_element(),
            Some(_) => {
                let rail = if self.rail_on() && !self.chars.is_empty() { Some(self.rail(cx)) } else { None };
                h_flex().flex_1().min_h_0().items_start().child(self.grid(cx)).children(rail).into_any_element()
            }
        };
        v_flex().size_full().px(GUTTER).child(top).child(div().flex_1().min_h_0().flex().child(body))
    }

    pub(super) fn folders_view(&self, title: String, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut nav = h_flex().ml(px(-10.)).mb_5().flex_wrap().items_center().gap_1().child(
            Button::new("trail-root").ghost().small().label(title).text_color(if self.trail.is_empty() { theme.foreground } else { theme.muted_foreground }).on_click(cx.listener(|this, _, _, cx| {
                this.trail.clear();
                this.folders = Load::Loading;
                this.load_folders(cx);
                cx.notify();
            })),
        );
        let last = self.trail.len().saturating_sub(1);
        for (i, (_, step)) in self.trail.iter().enumerate() {
            nav = nav.child(Icon::new(IconName::ChevronRight).size_3().text_color(theme.muted_foreground)).child(
                Button::new(("trail", i)).ghost().small().label(step.clone()).text_color(if i == last { theme.foreground } else { theme.muted_foreground }).on_click(cx.listener(move |this, _, _, cx| {
                    this.trail.truncate(i + 1);
                    this.folders = Load::Loading;
                    this.load_folders(cx);
                    cx.notify();
                })),
            );
        }
        let body = match &self.folders {
            Load::Loading => widgets::loading().into_any_element(),
            Load::Failed(e) => widgets::failed(e.clone(), cx).into_any_element(),
            Load::Ready(f) if f.directories.is_empty() && f.items.is_empty() => widgets::empty("Empty folder", None, cx).into_any_element(),
            Load::Ready(f) => v_flex()
                .when(!f.directories.is_empty(), |d| {
                    d.child(widgets::rows(cx).mb_8().children(f.directories.iter().enumerate().map(|(i, dir)| {
                        let step = (dir.key.clone(), dir.title.clone().unwrap_or_else(|| "Folder".into()));
                        widgets::list_row(i == 0, cx)
                            .id(("folder", i))
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.muted.opacity(0.5)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.trail.push(step.clone());
                                this.folders = Load::Loading;
                                this.load_folders(cx);
                                cx.notify();
                            }))
                            .child(Icon::new(IconName::Folder).size_4().text_color(theme.muted_foreground))
                            .child(div().flex_1().text_sm().truncate().child(dir.title.clone().unwrap_or_default()))
                            .child(Icon::new(IconName::ChevronRight).size_3p5().text_color(theme.muted_foreground))
                    })))
                })
                .when(!f.items.is_empty(), |d| d.child(poster_grid("folder", f.items.clone(), cx)))
                .into_any_element(),
        };
        v_flex().child(nav).child(body).into_any_element()
    }
}

/// An error above content: "Showing saved results" when older data stays on screen.
pub(super) fn status_error(error: String, stale: bool, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .mb_4()
        .p_4()
        .rounded(px(8.))
        .border_1()
        .border_color(if stale { theme.border } else { theme.danger.opacity(0.5) })
        .when(stale, |d| d.child(div().text_sm().font_medium().child("Showing saved results")))
        .child(div().text_sm().text_color(if stale { theme.muted_foreground } else { theme.danger }).child(error))
}
