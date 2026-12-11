//! The libraries, maintenance, settings and users panes.

#[allow(unused_imports)]
use super::*;

impl Server {
    // Libraries ------------------------------------------------------------------

    pub(super) fn libraries_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let s = store(cx).read(cx);
        let (tint, sections, activities) = (s.tint(), s.sections.clone(), s.activities.clone());
        let muted = theme.muted_foreground;
        let head = h_flex()
            .mb_4()
            .items_center()
            .justify_between()
            .gap_4()
            .child(div().text_color(muted).child("Scan for new files, change folders and settings, or add a library."))
            .child(Button::new("add-library").outline().small().icon(IconName::Plus).label("Add library").on_click(|_, window, cx| server_library::open(None, window, cx)));
        let list = if sections.is_empty() {
            widgets::empty_box(IconName::FolderOpen, Some("No libraries".into()), Some("This server has no libraries yet.".into()), cx).into_any_element()
        } else {
            widgets::rows(cx)
                .flex_none()
                .children(sections.iter().enumerate().map(|(i, d)| self.library_row(d, i, activities.iter().find(|a| a.section_id.as_deref() == d.key.as_deref()).cloned(), tint, cx)))
                .into_any_element()
        };
        v_flex()
            .child(head)
            .child(list)
            .child(
                h_flex()
                    .mt_4()
                    .gap_2()
                    .child(Button::new("scan-all").primary().small().label("Scan all").on_click(|_, _, cx| {
                        let app = core(cx);
                        Self::act(cx, async move { Ok(app.server()?.refresh_all_sections(false).await?) }, "Scanning all libraries…");
                    }))
                    .child(Button::new("reload-list").ghost().small().label("Reload list").on_click(|_, _, cx| {
                        let app = core(cx);
                        store::act(cx, async move { session::reload_sections(&app).await }, None, false);
                    })),
            )
            .into_any_element()
    }

    pub(super) fn library_row(&self, d: &Directory, i: usize, task: Option<patina_core::state::ServerActivity>, tint: Hsla, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let id = d.key.clone().unwrap_or_default();
        let title = d.title.clone().unwrap_or_default();
        let paths = d.location.iter().filter_map(|l| l.path.clone()).collect::<Vec<_>>().join(", ");
        let busy = task.is_some() || d.refreshing;
        let note = |t: String| div().mt_0p5().text_size(px(13.)).text_color(muted).child(t);
        let (id1, id2, d1, d2, d3) = (id.clone(), id.clone(), d.clone(), d.clone(), d.clone());
        h_flex()
            .px_4()
            .py_3p5()
            .gap(px(28.))
            .items_center()
            .justify_between()
            .when(i > 0, |r| r.border_t_1().border_color(theme.border))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().font_medium().child(title.clone()))
                    .child(note(paths))
                    .map(|c| match &task {
                        Some(t) => c
                            .child(note(format!("{} · {}%", t.subtitle.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| t.title.clone()), t.progress)))
                            .child(div().mt_2().max_w(px(360.)).child(Progress::new(("lib-scan", i)).value(t.progress as f32).color(tint))),
                        None if d.refreshing => c.child(note("Scanning…".into())),
                        None => c.when_some(d.scanned_at, |c, at| c.child(note(format!("Last scanned {}", format::ago(at))))),
                    }),
            )
            .child(
                h_flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .child(if busy {
                        Button::new(("lib-cancel", i)).outline().small().label("Cancel").on_click(move |_, _, cx| {
                            let (app, id) = (core(cx), id1.clone());
                            Self::act(cx, async move { Ok(app.server()?.cancel_refresh_section(&id).await?) }, "Scan cancelled");
                        })
                    } else {
                        Button::new(("lib-scan", i)).outline().small().label("Scan").on_click(move |_, _, cx| {
                            let (app, id) = (core(cx), id1.clone());
                            Self::act(cx, async move { Ok(app.server()?.refresh_section(&id, false, None).await?) }, "Scanning…");
                        })
                    })
                    .child(Button::new(("lib-edit", i)).outline().small().label("Edit").on_click(move |_, window, cx| server_library::open(Some(d1.clone()), window, cx)))
                    .child(Button::new(("lib-prefs", i)).outline().small().label("Settings").on_click(move |_, window, cx| server_library::open_prefs(d2.clone(), window, cx)))
                    .child(widgets::icon_button(("lib-more", i), IconName::Ellipsis, "More").dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                        let run = |action: &'static str, ok: &'static str, id: String| {
                            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                                let (app, id) = (core(cx), id.clone());
                                Self::act(
                                    cx,
                                    async move {
                                        let s = app.server()?;
                                        match action {
                                            "refresh" => s.refresh_section(&id, true, None).await?,
                                            "analyze" => s.analyze_section(&id).await?,
                                            _ => s.empty_trash(&id).await?,
                                        }
                                        Ok(())
                                    },
                                    ok,
                                );
                            }
                        };
                        let d = d3.clone();
                        menu.min_w(px(220.))
                            .item(PopupMenuItem::new("Refresh all metadata").icon(IconName::RefreshCw).on_click(run("refresh", "Refreshing all metadata…", id2.clone())))
                            .item(PopupMenuItem::new("Analyze media").icon(IconName::ScanSearch).on_click(run("analyze", "Analyzing…", id2.clone())))
                            .item(PopupMenuItem::new("Empty trash").icon(IconName::Trash).on_click(run("emptyTrash", "Trash emptied", id2.clone())))
                            .separator()
                            .item(PopupMenuItem::new("Delete library…").icon(IconName::Trash).on_click(move |_, window, cx| Self::delete(&d, window, cx)))
                    })),
            )
            .into_any_element()
    }

    pub(super) fn delete(d: &Directory, window: &mut Window, cx: &mut App) {
        let title = d.title.clone().unwrap_or_default();
        let id = d.key.clone().unwrap_or_default();
        widgets::confirm(
            format!("Delete “{title}”?"),
            Some("The library and its metadata are removed from the server. Media files on disk are not touched.".into()),
            "Delete library",
            true,
            window,
            cx,
            move |_, cx| {
                let (app, id) = (core(cx), id.clone());
                Self::act(cx, async move { ops::delete_library(&app, &id).await }, &format!("Deleted “{title}”"));
            },
        );
    }

    // Maintenance ----------------------------------------------------------------

    pub(super) fn maintenance_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let action = |id: &'static str, title: &str, desc: &str, first: bool, ok: &'static str| {
            widgets::setting(
                first,
                title.to_string(),
                Some(desc.to_string().into()),
                Some(
                    Button::new(id)
                        .outline()
                        .small()
                        .label("Run")
                        .on_click(move |_, _, cx| {
                            let app = core(cx);
                            Self::act(
                                cx,
                                async move {
                                    let s = app.server()?;
                                    if id == "clean-bundles" { s.clean_bundles().await? } else { s.optimize_database().await? }
                                    Ok(())
                                },
                                ok,
                            );
                        })
                        .into_any_element(),
                ),
                cx,
            )
        };
        let database = titled_card("Database", cx)
            .child(action("clean-bundles", "Clean bundles", "Delete metadata bundles for media that no longer exists.", true, "Cleaning bundles…"))
            .child(action("optimize-db", "Optimize database", "Compact and re-index the library database.", false, "Optimizing database…"));

        let header = h_flex()
            .px_6()
            .py_4()
            .gap_4()
            .items_start()
            .justify_between()
            .border_b_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .child(div().text_base().font_semibold().child("Scheduled tasks"))
                    .child(div().text_sm().text_color(muted).child("Plex's butler runs these during the maintenance window. Switch off any you don't want, or run one now.")),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .child(Button::new("start-all").ghost().small().label("Start all").on_click(|_, _, cx| {
                        let app = core(cx);
                        Self::act(cx, async move { Ok(app.server()?.start_all_butler_tasks().await?) }, "Started all tasks");
                    }))
                    .child(Button::new("stop-all").ghost().small().label("Stop all").on_click(|_, _, cx| {
                        let app = core(cx);
                        Self::act(cx, async move { Ok(app.server()?.stop_all_butler_tasks().await?) }, "Stopped all tasks");
                    })),
            );
        let tasks_body = match self.maintenance.data.clone() {
            None => self.status(&self.maintenance, cx),
            Some(m) => {
                let mut list = v_flex();
                let mut first = true;
                for p in &m.schedule {
                    list = list.child(self.row(p, false, first, window, cx));
                    first = false;
                }
                for (i, t) in m.tasks.iter().enumerate() {
                    let name = t.task.name.clone().unwrap_or_default();
                    let title = t.task.title.clone().unwrap_or_else(|| name.clone());
                    let ok = format!("Started {title}");
                    let control = h_flex()
                        .gap_2()
                        .items_center()
                        .when(t.task.interval.is_some_and(|d| d > 0), |d| d.child(div().mr_2().text_xs().text_color(muted).child(every(t.task.interval))))
                        .child(Button::new(("run-task", i)).outline().small().label("Run now").on_click(move |_, _, cx| {
                            let (app, name) = (core(cx), name.clone());
                            Self::act(cx, async move { Ok(app.server()?.start_butler_task(&name).await?) }, &ok);
                        }))
                        .map(|d| match &t.pref {
                            Some(p) => {
                                let save = self.saver(&p.id, cx);
                                let on = is_on(&p.value);
                                d.child(
                                    Switch::new(("task-switch", i))
                                        .checked(on)
                                        .tooltip(if on { "Runs on schedule" } else { "Off" })
                                        .on_click(move |on: &bool, _, cx| save(if *on { "true".into() } else { "false".into() }, cx)),
                                )
                            }
                            None if !t.task.enabled => d.child(widgets::badge("Off", cx)),
                            None => d.child(div().w_8()),
                        });
                    list = list.child(widgets::setting(first, title, t.task.description.clone().filter(|s| !s.is_empty()).map(Into::into), Some(control.into_any_element()), cx));
                    first = false;
                }
                list.into_any_element()
            }
        };
        let tasks = v_flex().flex_none().rounded(px(12.)).border_1().border_color(theme.border).bg(theme.colors.group_box).overflow_hidden().child(header).child(tasks_body);

        let saving = self.saving;
        let diagnostics = titled_card("Diagnostics", cx).children(
            [
                ("logs", "Download logs", "Server logs as a zip, for troubleshooting or a support request."),
                ("database", "Download database backup", "A copy of the library database. Large libraries take a while."),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, (what, label, desc))| {
                let control = h_flex()
                    .gap_2()
                    .when(saving == Some(what), |d| d.child(Spinner::new().color(muted)))
                    .child(
                        Button::new(("diagnostics", i))
                            .outline()
                            .small()
                            .label(if saving == Some(what) { "Saving…" } else { "Download" })
                            .disabled(saving.is_some())
                            .on_click(cx.listener(move |this, _, _, cx| this.diagnostics(what, cx))),
                    );
                widgets::setting(i == 0, label, Some(desc.into()), Some(control.into_any_element()), cx)
            }),
        );
        v_flex().gap_6().child(database).child(tasks).child(diagnostics).into_any_element()
    }

    /// Diagnostics can take a while on big servers.
    pub(super) fn diagnostics(&mut self, what: &'static str, cx: &mut Context<Self>) {
        self.saving = Some(what);
        cx.notify();
        let app = core(cx);
        cx.spawn(async move |this, cx| {
            let result = bg(async move { ops::save_diagnostics(&app, what).await }).await;
            this.update(cx, |s, cx| {
                s.saving = None;
                match result {
                    Ok(path) => {
                        if let Some(dir) = path.parent() {
                            cx.open_with_system(dir);
                        }
                        store::toast(cx, format!("Saved to {}", path.display()));
                    }
                    Err(e) => store::error(cx, message(&e)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // Settings -------------------------------------------------------------------

    pub(super) fn settings_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(all) = self.prefs.data.clone() else { return self.status(&self.prefs, cx) };
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let filter = self.filter.read(cx).value().trim().to_lowercase();
        let searching = !filter.is_empty();
        let groups = filter_groups(&all, &filter, self.advanced);
        let bar = h_flex()
            .mb_6()
            .items_center()
            .gap_4()
            .child(div().w_80().child(Input::new(&self.filter).prefix(Icon::new(IconName::Search).size_4().text_color(muted)).cleanable(true)))
            .child(Switch::new("server-advanced").checked(self.advanced).label("Show advanced").on_click(cx.listener(|this, on: &bool, _, cx| {
                this.advanced = *on;
                cx.notify();
            })));
        if groups.is_empty() {
            let text = if searching { format!("No settings match “{}”.", self.filter.read(cx).value().trim()) } else { "No settings.".into() };
            return v_flex().child(bar).child(widgets::empty_box(IconName::SearchX, Some("No results".into()), Some(text.into()), cx)).into_any_element();
        }
        let current = groups.iter().find(|g| Some(&g.id) == self.group.as_ref()).unwrap_or(&groups[0]).id.clone();
        let nav = v_flex().w(px(180.)).flex_none().gap_1().children(groups.iter().enumerate().map(|(i, g)| {
            let active = !searching && g.id == current;
            let id = g.id.clone();
            Button::new(("pref-group", i))
                .when(active, |b| b.with_variant(gpui_kit::component::button::ButtonVariant::Secondary))
                .when(!active, |b| b.ghost())
                .w_full()
                .child(h_flex().w_full().justify_between().child(div().child(g.label.clone())).child(div().text_size(px(11.)).text_color(muted).child(g.prefs.len().to_string())))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.group = Some(id.clone());
                    this.filter.update(cx, |s, cx| s.set_value("", window, cx));
                    cx.notify();
                }))
        }));
        let shown: Vec<PrefGroup> = if searching { groups.clone() } else { groups.iter().filter(|g| g.id == current).cloned().collect() };
        let advanced = self.advanced;
        let mut cards = v_flex().flex_1().min_w_0().gap_6();
        for g in &shown {
            let mut c = titled_card(&g.label, cx);
            for (i, p) in g.prefs.iter().enumerate() {
                c = c.child(self.row(p, advanced, i == 0, window, cx));
            }
            cards = cards.child(c);
        }
        v_flex().child(bar).child(h_flex().items_start().gap_8().child(nav).child(cards)).into_any_element()
    }

    // Users & devices --------------------------------------------------------------

    pub(super) fn users_view(&self, d: &UsersDevices, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let wide = window.viewport_size().width >= px(1024.);
        let line = |first: bool, title: String, sub: String| widgets::setting(first, title, Some(sub.into()), None, cx);
        let accounts = titled_card("Accounts", cx).children(d.accounts.iter().filter(|a| a.id.unwrap_or(0) > 0).enumerate().map(|(i, a)| {
            line(
                i == 0,
                a.name.clone().unwrap_or_default(),
                format!(
                    "Audio: {} · Subtitles: {}",
                    a.default_audio_language.clone().unwrap_or_else(|| "auto".into()),
                    a.default_subtitle_language.clone().unwrap_or_else(|| "auto".into())
                ),
            )
        }));
        let players = titled_card("Players on the network", cx)
            .when(d.clients.is_empty(), |c| c.child(widgets::empty_box(IconName::Users, None, Some("No players are advertising on the local network right now.".into()), cx).border_0()))
            .children(d.clients.iter().enumerate().map(|(i, c)| {
                line(i == 0, c.name.clone().unwrap_or_default(), format!("{} · {}", c.product.clone().unwrap_or_default(), c.address.clone().unwrap_or_default()))
            }));
        let friends = titled_card("Friends & shared users", cx)
            .when(d.friends.is_empty(), |c| c.child(widgets::empty_box(IconName::Users, None, Some("This server isn't shared with anyone.".into()), cx).border_0()))
            .children(d.friends.iter().enumerate().map(|(i, f)| {
                let name = [&f.title, &f.username, &f.email].into_iter().flatten().find(|s| !s.is_empty()).cloned().unwrap_or_else(|| "User".into());
                let detail = [f.username.clone().filter(|u| *u != name), f.email.clone()].into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                h_flex()
                    .px_4()
                    .py_3p5()
                    .gap(px(28.))
                    .items_center()
                    .justify_between()
                    .when(i > 0, |r| r.border_t_1().border_color(theme.border))
                    .child(
                        h_flex()
                            .gap_3()
                            .min_w_0()
                            .child(
                                div()
                                    .relative()
                                    .size_8()
                                    .flex_none()
                                    .rounded_full()
                                    .overflow_hidden()
                                    .bg(theme.muted)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(muted)
                                    .child(format::initials(&name))
                                    .children(art_of(f.thumb.as_deref(), 28., 28., None).map(|i| i.absolute().inset_0().size_full())),
                            )
                            .child(v_flex().min_w_0().child(div().font_medium().child(name.clone())).when(!detail.is_empty(), |d| d.child(div().mt_0p5().text_size(px(13.)).text_color(muted).child(detail)))),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_2()
                            .when(f.home, |d| d.child(widgets::badge("Home", cx)))
                            .when(f.restricted, |d| d.child(widgets::badge("Restricted", cx)))
                            .when_some(f.status.clone().filter(|s| !s.is_empty() && s != "accepted"), |d, s| {
                                let mut chars = s.chars();
                                let s = chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default();
                                d.child(div().px_2().py_0p5().rounded(px(6.)).bg(theme.secondary).text_xs().font_medium().child(s))
                            }),
                    )
            }));
        let devices = titled_card("Devices that have connected", cx).child(widgets::inner_v_scroll("devices", window, cx).flex().flex_col().max_h(px(480.)).children(d.devices.iter().rev().enumerate().map(|(i, dev)| {
            widgets::setting(
                i == 0,
                dev.name.clone().unwrap_or_default(),
                Some(dev.platform.clone().unwrap_or_default().into()),
                Some(div().text_sm().text_color(muted).child(dev.created_at.map(|t| format!("First seen {}", format::date(t))).unwrap_or_default()).into_any_element()),
                cx,
            )
        })));
        v_flex()
            .gap_6()
            .child(div().grid().grid_cols(if wide { 2 } else { 1 }).items_start().gap_6().child(accounts).child(players))
            .child(friends)
            .child(devices)
            .into_any_element()
    }
}
