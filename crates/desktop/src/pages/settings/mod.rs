//! Settings: the player, automatic playback, appearance, Seerr and the account.

use crate::prelude::*;
use std::time::Duration;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::switch::Switch;
use patina_core::config::{self, PlayerSettings};
use patina_core::ops::setup;
use patina_core::prefs::{self, ForcedMode, HdrMode, Resolution, Rules, ShowRules, SubtitleMode};
use patina_core::seerr::{self, SeerrStatus};
use patina_core::seerr::client::SeerrAuthKind;
use patina_core::session;
use patina_plex::HomeUser;

use crate::art::art_of;
use crate::dialogs::show_prefs::RulesForm;
use crate::core::{bg, blocking, core, message};
use crate::format;
use crate::nav::{self, Route};
use crate::store::{self, store};
use crate::theme;
use crate::widgets;

mod cards;
mod shared;

// Automatic playback rules ---------------------------------------------------------

/// Writes one player setting.
type SetText = fn(&mut PlayerSettings, String);
type SetFlag = fn(&mut PlayerSettings, bool);

const THRESHOLDS: [f64; 4] = [0.8, 0.85, 0.9, 0.95];

/// "English audio · subtitles for foreign dialogue · 1080p"
fn summary(r: &Rules) -> String {
    let mut bits = Vec::new();
    if let Some(a) = r.audio_languages.as_ref().filter(|a| !a.is_empty()) {
        bits.push(format!("{} audio", a.join(", ")));
    }
    match r.subtitles {
        None | Some(SubtitleMode::Keep) => {}
        Some(SubtitleMode::Off) => bits.push("no subtitles".into()),
        Some(SubtitleMode::Always) => bits.push(match r.subtitle_languages.as_ref().filter(|l| !l.is_empty()) {
            Some(l) => format!("subtitles ({})", l.join(", ")),
            None => "subtitles".into(),
        }),
        Some(SubtitleMode::Foreign) => bits.push("subtitles for foreign dialogue".into()),
    }
    if let Some(f) = r.forced.filter(|f| *f != ForcedMode::Auto) {
        bits.push(format!("{} forced", serde_plain(&f)));
    }
    if let Some(c) = r.avoid_commentary {
        bits.push(if c { "skip commentary" } else { "allow commentary" }.into());
    }
    if let Some(res) = r.resolution.filter(|r| *r != Resolution::Any) {
        bits.push(res.label().into());
    }
    if let Some(c) = r.codec.as_ref().filter(|c| !c.is_empty()) {
        bits.push(c.clone());
    }
    match r.hdr {
        Some(HdrMode::Prefer) => bits.push("HDR".into()),
        Some(HdrMode::Avoid) => bits.push("SDR".into()),
        _ => {}
    }
    if bits.is_empty() { "No rules".into() } else { bits.join(" · ") }
}

/// The serde name of a rule value ("prefer", "only").
fn serde_plain<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

/// A select-like button: `(value, label)` choices, `None` for "Not set".
fn select<T: Clone + PartialEq + 'static>(
    id: impl Into<ElementId>,
    width: Pixels,
    current: Option<T>,
    unset: Option<&'static str>,
    choices: Vec<(T, String)>,
    pick: impl Fn(Option<T>, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let options = unset.map(|u| (None, SharedString::from(u))).into_iter().chain(choices.into_iter().map(|(v, l)| (Some(v), l.into()))).collect();
    crate::pages::browse::ui::select(id, Some(width), options, &current, false, pick)
}

/// A label with an optional description, and a control on the right.
fn row(first: bool, title: impl Into<SharedString>, desc: Option<SharedString>, desc_color: Option<Hsla>, control: Option<AnyElement>, cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .flex_none()
        .items_center()
        .justify_between()
        .gap_6()
        .px_4()
        .py_3p5()
        .when(!first, |d| d.border_t_1().border_color(theme.border))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(div().text_sm().font_medium().child(title.into()))
                .when_some(desc, |d, s| d.child(div().text_size(px(13.)).text_color(desc_color.unwrap_or(theme.muted_foreground)).child(s))),
        )
        .when_some(control, |d, c| d.child(h_flex().flex_none().items_center().gap_2().child(c)))
}

/// A card with a title, an optional description and action, and divided rows.
fn card(title: &str, desc: Option<&str>, action: Option<AnyElement>, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex().flex_none().rounded(px(12.)).border_1().border_color(theme.border).bg(theme.colors.group_box).overflow_hidden().child(
        h_flex()
            .items_start()
            .justify_between()
            .gap_4()
            .px_6()
            .py_5()
            .border_b_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .child(div().text_base().font_semibold().child(title.to_string()))
                    .when_some(desc, |d, t| d.child(div().text_sm().text_color(theme.muted_foreground).child(t.to_string()))),
            )
            .children(action),
    )
}

fn alert(text: String, cx: &App) -> Div {
    let theme = cx.theme();
    div().p_4().child(div().px_4().py_3().rounded(px(8.)).border_1().border_color(theme.danger).text_sm().text_color(theme.danger).child(text))
}

// The page ---------------------------------------------------------------------------

pub struct Settings {
    probe: Option<Result<String, String>>,
    probe_task: Option<Task<()>>,
    mpv_path: Entity<InputState>,
    extra_args: Entity<InputState>,
    skip_key: Entity<InputState>,
    discord_id: Entity<InputState>,
    downloads_dir: Entity<InputState>,
    poster: Entity<SliderState>,
    profile: Option<Rules>,
    shows: Vec<ShowRules>,
    prefs_error: Option<String>,
    /// The profile's rules, the same form a show's preferences use.
    rules: Entity<RulesForm>,
    seerr: Option<SeerrStatus>,
    seerr_error: Option<String>,
    seerr_url: Entity<InputState>,
    seerr_key: Entity<InputState>,
    connecting: bool,
    home: Vec<HomeUser>,
    pin: Entity<InputState>,
    pin_for: Option<HomeUser>,
    scope: String,
    seerr_seen: Option<String>,
    _subs: Vec<Subscription>,
}

impl Settings {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let p = store(cx).read(cx).settings.player.clone();
        let poster_size = store(cx).read(cx).settings.ui.poster_size;
        let input = |placeholder: &str, value: &str, window: &mut Window, cx: &mut Context<Self>| {
            let (placeholder, value) = (placeholder.to_string(), value.to_string());
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value))
        };
        let mpv_path = input("Auto-detect", &p.mpv_path, window, cx);
        let extra_args = input("--fs", &p.extra_args, window, cx);
        let skip_key = input("", &p.skip_key, window, cx);
        let discord_id = input("Application ID", &p.discord_app_id, window, cx);
        let downloads_dir = input("Default (Movies/Patina)", &p.downloads_dir, window, cx);
        let weak = cx.entity().downgrade();
        let rules = cx.new(|cx| {
            RulesForm::new(
                Rules::default(),
                "Not set",
                move |rules, window, cx| {
                    weak.update(cx, |s, cx| s.save_profile(rules, window, cx)).ok();
                },
                window,
                cx,
            )
        });
        let seerr_url = input("http://seerr.local:5055", "", window, cx);
        let seerr_key = cx.new(|cx| InputState::new(window, cx).placeholder("Optional").masked(true));
        let pin = cx.new(|cx| InputState::new(window, cx).masked(true));
        let poster = cx.new(|_| SliderState::new().max(240.).min(120.).step(4.).default_value(poster_size as f32));

        // Each text setting is saved as it is typed.
        let mut subs = Vec::new();
        let fields: [(&Entity<InputState>, SetText); 5] = [
            (&mpv_path, |p, v| p.mpv_path = v),
            (&extra_args, |p, v| p.extra_args = v),
            (&skip_key, |p, v| p.skip_key = v),
            (&discord_id, |p, v| p.discord_app_id = v.trim().to_string()),
            (&downloads_dir, |p, v| p.downloads_dir = v),
        ];
        for (input, set) in fields {
            subs.push(cx.subscribe_in(input, window, move |_, state, e: &InputEvent, _, cx| {
                if matches!(e, InputEvent::Change) {
                    let v = state.read(cx).value().to_string();
                    store(cx).update(cx, |s, cx| s.update_player(cx, move |p| set(p, v)));
                }
            }));
        }
        for input in [&seerr_url, &seerr_key] {
            subs.push(cx.subscribe_in(input, window, |_, _, e: &InputEvent, _, cx| {
                if matches!(e, InputEvent::Change) {
                    cx.notify();
                }
            }));
        }
        subs.push(cx.subscribe_in(&pin, window, |_: &mut Self, _, e: &InputEvent, window, cx| {
            if matches!(e, InputEvent::PressEnter { .. }) {
                let me = cx.entity().downgrade();
                window.close_dialog(cx);
                cx.defer(move |cx| {
                    Self::submit_pin(&me, cx);
                });
            }
        }));
        subs.push(cx.subscribe(&poster, |_, _, e: &SliderEvent, cx| {
            let SliderEvent::Change(v) = e else { return };
            let size = v.start().round() as u32;
            store(cx).update(cx, |s, cx| {
                if s.settings.ui.poster_size != size {
                    s.update_ui(cx, move |u| u.poster_size = size);
                }
            });
        }));
        // Another account or server has its own rules, home users and Seerr session.
        subs.push(cx.observe_in(&store(cx), window, |this: &mut Self, store, window, cx| {
            let s = store.read(cx);
            let (scope, seerr_url) = (s.scope(), seerr::config(&core(cx)).map(|c| c.url));
            if scope != this.scope {
                this.scope = scope;
                this.load_prefs(window, cx);
                this.load_home(cx);
                this.load_seerr(window, cx);
            } else if seerr_url != this.seerr_seen {
                this.load_seerr(window, cx);
            }
        }));

        let mut this = Self {
            probe: None,
            probe_task: None,
            mpv_path,
            extra_args,
            skip_key,
            discord_id,
            downloads_dir,
            poster,
            profile: None,
            shows: Vec::new(),
            prefs_error: None,
            rules,
            seerr: None,
            seerr_error: None,
            seerr_url,
            seerr_key,
            connecting: false,
            home: Vec::new(),
            pin,
            pin_for: None,
            scope: store(cx).read(cx).scope(),
            seerr_seen: None,
            _subs: subs,
        };
        this.test(Duration::ZERO, cx);
        this.load_prefs(window, cx);
        this.load_home(cx);
        this.load_seerr(window, cx);
        this
    }

    fn test(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.probe = None;
        cx.notify();
        let app = core(cx);
        self.probe_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let result = bg(async move { setup::probe_mpv(&app).await }).await;
            this.update(cx, |s, cx| {
                s.probe = Some(result.map_err(|e| message(&e)));
                cx.notify();
            })
            .ok();
        }));
    }

    // Automatic playback -----------------------------------------------------------

    fn load_prefs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let app = core(cx);
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = blocking(move || Ok::<_, anyhow::Error>((prefs::view(&app, None)?.profile, prefs::shows(&app)?))).await;
            handle
                .update(cx, |_, window, cx| {
                    this.update(cx, |s, cx| {
                        match result {
                            Ok((profile, shows)) => {
                                s.rules.update(cx, |f, cx| f.set_rules(profile.clone(), window, cx));
                                s.profile = Some(profile);
                                s.shows = shows;
                                s.prefs_error = None;
                            }
                            Err(e) => s.prefs_error = Some(message(&e)),
                        }
                        cx.notify();
                    })
                    .ok();
                })
                .ok();
        })
        .detach();
    }

    fn save_profile(&mut self, rules: Rules, window: &mut Window, cx: &mut Context<Self>) {
        let app = core(cx);
        let (weak, handle) = (cx.entity().downgrade(), window.window_handle());
        cx.spawn(async move |_, cx| {
            let result = blocking(move || prefs::save(&app, None, None, rules)).await;
            match result {
                Ok(()) => {
                    handle.update(cx, |_, window, cx| weak.update(cx, |s, cx| s.load_prefs(window, cx)).ok()).ok();
                }
                Err(e) => {
                    cx.update(|cx| store::error(cx, message(&e)));
                }
            }
        })
        .detach();
    }

    fn set_rule(&self, cx: &mut Context<Self>, f: impl FnOnce(&mut Rules) + 'static) -> impl Fn(&mut Window, &mut App) + 'static {
        let weak = cx.entity().downgrade();
        let f = std::cell::RefCell::new(Some(f));
        move |window, cx| {
            let Some(f) = f.borrow_mut().take() else { return };
            weak.update(cx, |s, cx| {
                let mut rules = s.profile.clone().unwrap_or_default();
                f(&mut rules);
                s.save_profile(rules, window, cx);
            })
            .ok();
        }
    }

    fn clear_show(&mut self, show: &ShowRules, window: &mut Window, cx: &mut Context<Self>) {
        let (app, rk, title) = (core(cx), show.rating_key.clone(), show.title.clone());
        let (weak, handle) = (cx.entity().downgrade(), window.window_handle());
        store::act_then(cx, blocking(move || prefs::save(&app, Some(&rk), Some(&title), Rules::default())), move |_, cx| {
            store::toast(cx, "Cleared");
            handle.update(cx, |_, window, cx| weak.update(cx, |s, cx| s.load_prefs(window, cx)).ok()).ok();
        });
    }

    // Seerr --------------------------------------------------------------------

    /// The saved instance is checked on open; the form connects a new one.
    fn load_seerr(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let app = core(cx);
        let config = seerr::config(&app);
        self.seerr = None;
        self.seerr_error = None;
        self.seerr_seen = config.as_ref().map(|c| c.url.clone());
        let placeholder = if config.as_ref().is_some_and(|c| c.auth == SeerrAuthKind::ApiKey) { "Saved (enter to replace)" } else { "Optional" };
        self.seerr_key.update(cx, |i, cx| i.set_placeholder(placeholder, window, cx));
        cx.notify();
        let Some(config) = config else { return };
        let url = config.url.clone();
        self.seerr_url.update(cx, |i, cx| i.set_value(url, window, cx));
        cx.spawn(async move |this, cx| {
            let result = bg(async move { seerr::status(&app).await }).await;
            this.update(cx, |s, cx| {
                if s.seerr_seen.as_deref() != Some(config.url.as_str()) {
                    return;
                }
                match result {
                    Ok(st) => s.seerr = Some(st),
                    Err(e) => s.seerr_error = Some(e.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn connect_seerr(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let app = core(cx);
        let url = self.seerr_url.read(cx).value().to_string();
        let typed = self.seerr_key.read(cx).value().to_string();
        // An empty field keeps a saved key; disconnect first to switch to the Plex sign-in.
        let keep = typed.trim().is_empty() && seerr::config(&app).is_some_and(|c| c.auth == SeerrAuthKind::ApiKey);
        let key = (!keep).then_some(typed);
        self.connecting = true;
        self.seerr_error = None;
        cx.notify();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = bg(async move { seerr::connect(&app, &url, key.as_deref()).await }).await;
            handle
                .update(cx, |_, window, cx| {
                    this.update(cx, |s, cx| {
                        s.connecting = false;
                        match result {
                            Ok(st) => {
                                crate::pages::requests::seerr::forget_status(cx);
                                s.seerr_key.update(cx, |i, cx| i.set_value("", window, cx));
                                store::toast(cx, format!("Connected to Seerr as {}", st.user.name));
                                reload_settings(cx);
                                s.load_seerr(window, cx);
                                s.seerr = Some(st);
                            }
                            Err(e) => s.seerr_error = Some(e.to_string()),
                        }
                        cx.notify();
                    })
                    .ok();
                })
                .ok();
        })
        .detach();
    }

    fn disconnect_seerr(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let app = core(cx);
        let (weak, handle) = (cx.entity().downgrade(), window.window_handle());
        store::act_then(cx, blocking(move || seerr::disconnect(&app).map_err(|e| anyhow::anyhow!(e.to_string()))), move |_, cx| {
            crate::pages::requests::seerr::forget_status(cx);
            store::toast(cx, "Seerr disconnected");
            reload_settings(cx);
            handle
                .update(cx, |_, window, cx| {
                    weak.update(cx, |s, cx| {
                        s.seerr_url.update(cx, |i, cx| i.set_value("", window, cx));
                        s.load_seerr(window, cx);
                    })
                    .ok()
                })
                .ok();
        });
    }

    // Account --------------------------------------------------------------------

    fn load_home(&mut self, cx: &mut Context<Self>) {
        self.home.clear();
        if !store(cx).read(cx).has_tv() {
            return;
        }
        let app = core(cx);
        cx.spawn(async move |this, cx| {
            let result = bg(async move {
                match app.tv() {
                    Some(tv) => tv.home_users().await.map_err(anyhow::Error::from),
                    None => Ok(Vec::new()),
                }
            })
            .await;
            this.update(cx, |s, cx| {
                s.home = result.unwrap_or_default();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn switch_to(user: &HomeUser, pin: Option<String>, cx: &mut App) {
        let Some(uuid) = user.uuid.clone() else { return };
        // Pages go once the switch succeeds (the store announces the new scope);
        // a wrong PIN or a failed switch leaves the user where they were.
        let app = core(cx);
        store::act(cx, async move { session::switch_user(&app, &uuid, pin.as_deref()).await }, None, false);
    }

    /// Switch to the user waiting for a PIN, once: Enter, OK and the Switch button
    /// all end here, and only the first of them does anything.
    fn submit_pin(this: &WeakEntity<Self>, cx: &mut App) -> bool {
        let Some((user, code)) = this.update(cx, |s, cx| s.pin_for.take().map(|u| (u, s.pin.read(cx).value().to_string()))).ok().flatten() else {
            return false;
        };
        Self::switch_to(&user, Some(code), cx);
        true
    }

    fn ask_pin(&mut self, user: HomeUser, window: &mut Window, cx: &mut Context<Self>) {
        let pin = self.pin.clone();
        pin.update(cx, |i, cx| i.set_value("", window, cx));
        let name = user.title.clone().or_else(|| user.username.clone()).unwrap_or_default();
        self.pin_for = Some(user);
        let me = cx.entity().downgrade();
        let input = pin.clone();
        window.open_dialog(cx, move |dialog, _, cx| {
            let (ok, switch, cancel) = (me.clone(), me.clone(), me.clone());
            dialog
                .title("Enter PIN")
                .w(px(360.))
                .on_ok(move |_, _, cx| {
                    Self::submit_pin(&ok, cx);
                    true
                })
                .child(
                    v_flex()
                        .gap_4()
                        .child(div().text_sm().text_color(cx.theme().muted_foreground).child(format!("{name}'s profile is protected.")))
                        .child(Input::new(&input).large().text_center()),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(Button::new("pin-cancel").ghost().label("Cancel").on_click(move |_, window, cx| {
                            cancel.update(cx, |s, _| s.pin_for = None).ok();
                            window.close_dialog(cx);
                        }))
                        .child(Button::new("pin-switch").primary().label("Switch").on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            Self::submit_pin(&switch, cx);
                        })),
                )
        });
        // Focus once the dialog is up, so its focus handling does not take it back.
        pin.update(cx, |i, cx| i.focus(window, cx));
    }
}

/// Pick up settings changed outside the store (Seerr connect and disconnect).
fn reload_settings(cx: &mut App) {
    let settings = core(cx).settings();
    store(cx).update(cx, |s, cx| {
        s.settings = settings;
        s.refresh_seerr(cx);
        cx.notify();
    });
}

fn sign_out(cx: &mut App) {
    let app = core(cx);
    store::act(cx, blocking(move || {
        session::sign_out(&app);
        Ok::<_, anyhow::Error>(())
    }), None, false);
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = store(cx).read(cx).settings.player.clone();
        let path = store(cx).read(cx).info.config_path.clone();
        widgets::page("settings").child(
            v_flex()
                .w_full()
                .max_w(px(960.))
                .child(widgets::page_head("Settings", Some(format!("Saved to {path}").into()), Some(shared::links().into_any_element()), cx))
                .child(
                    v_flex()
                        .gap_6()
                        .child(self.player_card(&p, cx))
                        .child(self.rules_card(cx))
                        .children(shared::cards(window, cx))
                        .child(self.appearance_card(cx))
                        .child(self.seerr_card(cx))
                        .child(self.account_card(cx)),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn rule_summaries() {
        assert_eq!(summary(&Rules::default()), "No rules");
        let r = Rules {
            audio_languages: Some(vec!["eng".into()]),
            subtitles: Some(SubtitleMode::Always),
            subtitle_languages: Some(vec!["ja".into()]),
            forced: Some(ForcedMode::Prefer),
            avoid_commentary: Some(true),
            resolution: Some(Resolution::Fhd),
            codec: Some("hevc".into()),
            hdr: Some(HdrMode::Avoid),
            speed: None,
        };
        assert_eq!(summary(&r), "eng audio · subtitles (ja) · prefer forced · skip commentary · 1080p · hevc · SDR");
        let r = Rules { subtitles: Some(SubtitleMode::Foreign), resolution: Some(Resolution::Uhd), ..Rules::default() };
        assert_eq!(summary(&r), "subtitles for foreign dialogue · 4K");
    }
}
