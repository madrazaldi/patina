//! The settings page's cards: player, playback rules, appearance, Seerr and account.

#[allow(unused_imports)]
use super::*;

impl Settings {
    pub(super) fn player_card(&self, p: &PlayerSettings, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let info = &store(cx).read(cx).info;
        let (mpv_dir, conf, qualities) = (info.mpv_config_dir.clone(), info.mpv_conf_exists, info.qualities.iter().map(|q| (q.id.to_string(), q.label.to_string())).collect::<Vec<_>>());
        let probe = match &self.probe {
            None => row(true, "mpv executable", Some("Checking…".into()), None, None, cx),
            Some(Ok(t)) => row(true, "mpv executable", Some(t.clone().into()), None, None, cx),
            Some(Err(e)) => row(true, "mpv executable", Some(e.clone().into()), Some(theme.danger), None, cx),
        }
        .child(
            h_flex()
                .flex_none()
                .gap_2()
                .child(div().w(px(240.)).child(Input::new(&self.mpv_path).small()))
                .child(Button::new("mpv-test").outline().small().label("Test").on_click(cx.listener(|this, _, _, cx| this.test(Duration::from_millis(300), cx)))),
        );
        let switch = |key: &'static str, on: bool, set: SetFlag| {
            Switch::new(key)
                .checked(on)
                .on_click(move |on: &bool, _, cx| {
                    let on = *on;
                    store(cx).update(cx, |s, cx| s.update_player(cx, move |p| set(p, on)));
                })
                .into_any_element()
        };
        let toggles: [(&'static str, &str, &str, bool, SetFlag); 7] = [
            (
                "integrated",
                "Integrated player · Experimental",
                "Render video inside Patina using libmpv 2. Applies on next play.",
                p.integrated,
                |p, v| p.integrated = v,
            ),
            ("updates", "Check for updates", "Look for stable releases on GitHub at startup.", p.check_updates, |p, v| p.check_updates = v),
            ("wifi", "Wi-Fi downloads only", "Wait when the default network is not Wi-Fi or cannot be identified.", p.wifi_only, |p, v| {
                p.wifi_only = v
            }),
            ("continuous", "Autoplay next episode", "Queue the following episodes when you play one.", p.continuous, |p, v| {
                p.continuous = v
            }),
            (
                "sync_streams",
                "Sync audio & subtitle tracks",
                "Start with the tracks selected in Plex, and remember tracks you switch to in mpv.",
                p.sync_streams,
                |p, v| p.sync_streams = v,
            ),
            (
                "auto_skip_intro",
                "Skip intros automatically",
                "Uses Plex intro markers. Otherwise press the skip key when prompted.",
                p.auto_skip_intro,
                |p, v| p.auto_skip_intro = v,
            ),
            (
                "auto_skip_credits",
                "Skip credits automatically",
                "Jumps past credits, or straight to the next episode.",
                p.auto_skip_credits,
                |p, v| p.auto_skip_credits = v,
            ),
        ];
        let thresholds = THRESHOLDS.iter().map(|t| ((t * 100.).round() as i64, format!("{}%", (t * 100.).round()))).collect();
        let threshold = (p.watched_threshold * 100.).round() as i64;
        card("Player", Some("Everything plays in mpv, with your normal mpv configuration, scripts and key bindings."), None, cx)
            .child(probe)
            .child(row(
                false,
                "mpv configuration",
                Some(format!("{mpv_dir}{}", if conf { " (mpv.conf found)" } else { "" }).into()),
                None,
                Some(
                    Button::new("mpv-config")
                        .outline()
                        .small()
                        .label("Open folder")
                        .on_click(|_, _, cx| {
                            let dir = config::mpv_config_dir();
                            match std::fs::create_dir_all(&dir) {
                                Ok(()) => cx.open_with_system(&dir),
                                Err(e) => store::error(cx, e.to_string()),
                            }
                        })
                        .into_any_element(),
                ),
                cx,
            ))
            .child(row(
                false,
                "Extra mpv arguments",
                Some("Appended to the command line, e.g. --fs --profile=hq. Your mpv.conf is always loaded.".into()),
                None,
                Some(div().w(px(288.)).child(Input::new(&self.extra_args).small()).into_any_element()),
                cx,
            ))
            .child(row(
                false,
                "Streaming quality",
                Some("Original plays the file directly. Lower qualities ask the server to transcode, which helps on slow connections.".into()),
                None,
                Some(
                    select("quality", px(224.), Some(p.quality.clone()), None, qualities, |v, _, cx| {
                        if let Some(q) = v {
                            store(cx).update(cx, |s, cx| s.update_player(cx, move |p| p.quality = q));
                        }
                    })
                    .into_any_element(),
                ),
                cx,
            ))
            .children(toggles.into_iter().map(|(key, title, desc, on, set)| row(false, title, Some(desc.into()), None, Some(switch(key, on, set)), cx)))
            .child(row(
                false,
                "Skip key",
                Some("mpv key name that skips an intro or credits. It is bound only while Patina controls mpv.".into()),
                None,
                Some(div().w(px(128.)).child(Input::new(&self.skip_key).small()).into_any_element()),
                cx,
            ))
            .child(row(
                false,
                "Mark as watched after",
                Some("How much of an item must play before it counts as watched.".into()),
                None,
                Some(
                    select("watched-threshold", px(112.), Some(threshold), None, thresholds, |v, _, cx| {
                        if let Some(t) = v {
                            store(cx).update(cx, |s, cx| s.update_player(cx, move |p| p.watched_threshold = t as f64 / 100.));
                        }
                    })
                    .into_any_element(),
                ),
                cx,
            ))
            .child(row(false, "System media controls", Some("Let mpv show what's playing in the OS media controls (Now Playing, MPRIS) and answer media keys and headphone buttons.".into()), None, Some(switch("media_controls", p.media_controls, |p, v| p.media_controls = v)), cx))
            .child(row(false, "Discord Rich Presence", Some("Show what you're watching or listening to on your Discord profile.".into()), None, Some(switch("discord", p.discord, |p, v| p.discord = v)), cx))
            .when(p.discord, |c| {
                c.child(row(
                    false,
                    "Discord application ID",
                    Some("Create an application at discord.com/developers and paste its ID here. Its name is what Discord shows, e.g. “Patina”.".into()),
                    None,
                    Some(
                        h_flex()
                            .gap_2()
                            .child(div().w(px(208.)).child(Input::new(&self.discord_id).small()))
                            .child(Button::new("discord-portal").outline().small().icon(IconName::ExternalLink).label("Developer portal").on_click(|_, _, cx| cx.open_url("https://discord.com/developers/applications")))
                            .into_any_element(),
                    ),
                    cx,
                ))
            })
            .child(row(
                false,
                "Downloads folder",
                Some("Where movies, episodes and music you download for offline viewing are saved.".into()),
                None,
                Some(
                    h_flex()
                        .gap_2()
                        .child(div().w(px(240.)).child(Input::new(&self.downloads_dir).small()))
                        .child(Button::new("downloads-open").outline().small().label("Open").on_click(|_, _, cx| {
                            let dir = core(cx).settings().player.downloads_dir();
                            match std::fs::create_dir_all(&dir) {
                                Ok(()) => cx.open_with_system(&dir),
                                Err(e) => store::error(cx, e.to_string()),
                            }
                        }))
                        .into_any_element(),
                ),
                cx,
            ))
    }

    pub(super) fn rules_card(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let set = self.profile.as_ref().is_some_and(|r| !r.is_empty());
        let clear = set.then(|| {
            let clear = self.set_rule(cx, |r| *r = Rules::default());
            Button::new("rules-clear").ghost().small().label("Clear all").on_click(move |_, window, cx| clear(window, cx)).into_any_element()
        });
        let c = card(
            "Automatic playback",
            Some("Audio, subtitle and version choices made for you when something starts playing, for the signed-in profile on this server. Shows can override these from their page. Applies to new episodes too."),
            clear,
            cx,
        );
        if let Some(e) = &self.prefs_error {
            return c.child(alert(e.clone(), cx));
        }
        if self.profile.is_none() {
            return c;
        }
        c.child(self.rules.clone()).when(!self.shows.is_empty(), |c| {
            c.child(div().px_4().py_2().border_t_1().border_color(theme.border).bg(theme.muted.opacity(0.3)).text_xs().font_medium().text_color(theme.muted_foreground).child("SHOWS WITH THEIR OWN PREFERENCES"))
                .children(self.shows.iter().enumerate().map(|(i, s)| {
                    let (rk, show) = (s.rating_key.clone(), s.clone());
                    row(
                        false,
                        s.title.clone(),
                        Some(summary(&s.rules).into()),
                        None,
                        Some(
                            h_flex()
                                .gap_2()
                                .child(Button::new(("show-open", i)).outline().small().label("Open").on_click(move |_, _, cx| nav::push(Route::Item { rating_key: rk.clone(), server: None }, cx)))
                                .child(Button::new(("show-clear", i)).danger().small().label("Clear").on_click(cx.listener(move |this, _, window, cx| this.clear_show(&show, window, cx))))
                                .into_any_element(),
                        ),
                        cx,
                    )
                }))
        })
    }

    pub(super) fn appearance_card(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let s = store(cx).read(cx);
        let (accent, size, spoilers) = (s.settings.ui.accent.clone(), s.settings.ui.poster_size, s.settings.ui.hide_spoilers);
        let accents = s.info.accents.iter().map(|a| (a.id.to_string(), a.label.to_string(), a.color.unwrap_or("#e6e1d6").to_string())).collect::<Vec<_>>();
        let swatches = h_flex().gap_2().children(accents.into_iter().map(|(id, label, color)| {
            let on = id == accent;
            div()
                .id(SharedString::from(format!("accent-{id}")))
                .p(px(2.))
                .rounded_full()
                .border_2()
                .border_color(if on { theme.foreground } else { gpui::transparent_black() })
                .cursor_pointer()
                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(label.clone()).build(window, cx))
                .on_click(move |_, _, cx| {
                    let id = id.clone();
                    store(cx).update(cx, |s, cx| s.update_ui(cx, move |u| u.accent = id));
                })
                .child(div().size_5().rounded_full().bg(theme::hex(&color)))
        }));
        card("Appearance", None, None, cx)
            .child(row(
                true,
                "Accent",
                Some("Used sparingly: progress, watched marks and focus.".into()),
                None,
                Some(swatches.into_any_element()),
                cx,
            ))
            .child(row(
                false,
                "Reduce motion",
                Some("Use static loading indicators.".into()),
                None,
                Some(
                    Switch::new("reduce-motion")
                        .checked(s.settings.ui.reduce_motion)
                        .on_click(|on, _, cx| {
                            let enabled = *on;
                            store(cx).update(cx, |s, cx| s.update_ui(cx, move |ui| ui.reduce_motion = enabled));
                        })
                        .into_any_element(),
                ),
                cx,
            ))
            .child(row(
                false,
                "Poster size",
                Some(format!("{size}px").into()),
                None,
                Some(div().w(px(224.)).child(Slider::new(&self.poster).accessibility_label("Poster size")).into_any_element()),
                cx,
            ))
            .child(row(
                false,
                "Hide spoilers",
                Some("Blur thumbnails and summaries of episodes you haven't watched. Hover a summary to reveal it.".into()),
                None,
                Some(
                    Switch::new("hide-spoilers")
                        .checked(spoilers)
                        .on_click(|on: &bool, _, cx| {
                            let on = *on;
                            store(cx).update(cx, |s, cx| s.update_ui(cx, move |u| u.hide_spoilers = on));
                        })
                        .into_any_element(),
                ),
                cx,
            ))
    }

    pub(super) fn seerr_card(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let config = seerr::config(&core(cx));
        let connected = config.is_some();
        let action = connected.then(|| {
            Button::new("seerr-disconnect").ghost().small().label("Disconnect").disabled(self.connecting).on_click(cx.listener(|this, _, window, cx| this.disconnect_seerr(window, cx))).into_any_element()
        });
        let status = config.map(|c| {
            let open = Button::new("seerr-open").outline().small().label("Open requests").on_click(|_, _, cx| nav::push(Route::Requests, cx)).into_any_element();
            match (&self.seerr, &self.seerr_error) {
                (Some(s), _) => {
                    let sub = format!(
                        "{}{} · {}{}",
                        s.url,
                        s.version.as_ref().map(|v| format!(" · Seerr {v}")).unwrap_or_default(),
                        if s.auth == SeerrAuthKind::Plex { "signed in with Plex" } else { "API key" },
                        if s.can.manage { " · can manage requests" } else { "" }
                    );
                    row(true, format!("Connected as {}", s.user.name), Some(sub.into()), None, Some(open), cx)
                }
                (None, Some(e)) => row(true, "Not connected", Some(e.clone().into()), Some(theme.danger), Some(open), cx),
                (None, None) => row(true, c.url, Some("Checking…".into()), None, Some(open), cx),
            }
        });
        let url_empty = self.seerr_url.read(cx).value().trim().is_empty();
        card(
            "Seerr",
            Some("Request movies and shows the server doesn't have through Seerr, Overseerr or Jellyseerr. Leave the API key empty to sign in with your Plex account."),
            action,
            cx,
        )
        .children(status)
        .child(row(!connected, "Server address", Some("For example http://192.168.1.10:5055".into()), None, Some(div().w(px(288.)).child(Input::new(&self.seerr_url).small()).into_any_element()), cx))
        .child(row(
            false,
            "API key",
            Some("In Seerr under Settings → General. Requests made with it count as the Seerr admin's.".into()),
            None,
            Some(
                h_flex()
                    .gap_2()
                    .child(div().w(px(288.)).child(Input::new(&self.seerr_key).small()))
                    .child(
                        Button::new("seerr-connect")
                            .primary()
                            .small()
                            .label(if self.connecting { "Connecting…" } else if connected { "Reconnect" } else { "Connect" })
                            .disabled(self.connecting || url_empty)
                            .on_click(cx.listener(|this, _, window, cx| this.connect_seerr(window, cx))),
                    )
                    .into_any_element(),
            ),
            cx,
        ))
        .when_some(self.seerr_error.clone().filter(|_| !connected), |c, e| c.child(alert(e, cx)))
    }

    pub(super) fn account_card(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let s = store(cx).read(cx);
        let user = s.session.as_ref().and_then(|x| x.user.clone());
        let version = s.info.version;
        let avatar = |name: &str, thumb: Option<&str>, size: f32| {
            div()
                .relative()
                .size(px(size))
                .flex_none()
                .rounded_full()
                .overflow_hidden()
                .bg(theme.muted)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(size * 0.36))
                .font_medium()
                .child(format::initials(name))
                .children(art_of(thumb, size * 2., size * 2., None).map(|i| i.absolute().inset_0().size_full()))
        };
        let first = match &user {
            Some(u) => h_flex()
                .px_4()
                .py_3p5()
                .gap_6()
                .items_center()
                .justify_between()
                .child(
                    h_flex()
                        .min_w_0()
                        .gap_3()
                        .child(avatar(&u.name, u.thumb.as_deref(), 40.))
                        .child(
                            v_flex()
                                .gap_1()
                                .child(div().text_sm().font_medium().child(u.name.clone()))
                                .child(div().text_sm().text_color(theme.muted_foreground).child(format!("{}{}", u.email.clone().unwrap_or_default(), if u.plex_pass { " · Plex Pass" } else { "" }))),
                        ),
                )
                .child(Button::new("sign-out").danger().small().label("Sign out").on_click(|_, _, cx| sign_out(cx))),
            None => row(
                true,
                "Direct server connection",
                Some("Not signed in to plex.tv.".into()),
                None,
                Some(Button::new("sign-in").outline().small().label("Sign in with Plex").on_click(|_, _, cx| sign_out(cx)).into_any_element()),
                cx,
            ),
        };
        let me = user.as_ref().and_then(|u| u.uuid.clone());
        let home = (self.home.len() > 1).then(|| {
            v_flex()
                .gap_3()
                .px_4()
                .py_3p5()
                .border_t_1()
                .border_color(theme.border)
                .child(v_flex().gap_1().child(div().text_sm().font_medium().child("Plex Home")).child(div().text_size(px(13.)).text_color(theme.muted_foreground).child("Switch to another member of your Plex Home.")))
                .child(h_flex().flex_wrap().gap_2().children(self.home.iter().enumerate().map(|(i, u)| {
                    let active = u.uuid.is_some() && u.uuid == me;
                    let name = u.title.clone().or_else(|| u.username.clone()).unwrap_or_else(|| "User".into());
                    let user = u.clone();
                    Button::new(("home-user", i))
                        .when(active, |b| b.primary())
                        .when(!active, |b| b.outline())
                        .small()
                        .rounded(px(999.))
                        .pl_1()
                        .child(h_flex().gap_1p5().items_center().child(avatar(&name, u.thumb.as_deref(), 20.)).child(format!("{name}{}", if u.protected { " · PIN" } else { "" })))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if active {
                                return;
                            }
                            if user.protected {
                                this.ask_pin(user.clone(), window, cx);
                            } else {
                                Self::switch_to(&user, None, cx);
                            }
                        }))
                })))
        });
        card("Account", None, None, cx).child(first).children(home).child(row(false, "Version", Some(format!("Patina {version}").into()), None, None, cx))
    }
}
