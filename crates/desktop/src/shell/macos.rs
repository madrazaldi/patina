//! Native menus. GPUI validates each command against the focused view, so
//! only application and window actions are registered globally.
use super::*;
use crate::store::Panel;
use gpui_kit::component::input::{Copy, Cut, Paste, Redo, SelectAll};
use patina_core::{controls::Tune, player::Control};

actions!(patina, [
    About, Settings, Hide, HideOthers, ShowAll, Quit, CloseWindow, Minimize, Zoom, SignOut, Help, ReportIssue,
    Home, Pick, Playlists, Watchlist, LiveTv, Downloads, Requests, Activity, Server, Libraries, SavedViews, Servers, Refresh, Spoilers,
    PlayPause, Stop, Previous, Next, Rewind, Skip, VolumeUp, VolumeDown, Mute, PlayerControls, Queue, Lyrics,
]);

// A shortcut can arrive while GPUI is already updating the window.
fn with_window(cx: &mut App, run: impl FnOnce(&mut Window, &mut App) + 'static) {
    if let Some(handle) = cx.active_window() {
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| run(window, cx));
        });
    }
}

pub(super) fn init(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| cx.quit())
        .on_action(|_: &Hide, cx| cx.hide())
        .on_action(|_: &HideOthers, cx| cx.hide_other_apps())
        .on_action(|_: &ShowAll, cx| cx.unhide_other_apps())
        .on_action(|_: &CloseWindow, cx| with_window(cx, |w, _| w.remove_window()))
        .on_action(|_: &Minimize, cx| with_window(cx, |w, _| w.minimize_window()))
        .on_action(|_: &Zoom, cx| with_window(cx, |w, _| w.zoom_window()))
        .on_action(|_: &About, cx| with_window(cx, |w, cx| {
            if w.has_active_dialog(cx) {
                return;
            }
            w.open_dialog(cx, |dialog, _, _| dialog.title("About Patina").child(concat!("Patina ", env!("CARGO_PKG_VERSION"), " · A desktop client for Plex")));
        }))
        .on_action(|_: &Help, cx| cx.open_url("https://github.com/madrazaldi/patina#readme"))
        .on_action(|_: &ReportIssue, cx| cx.open_url("https://github.com/madrazaldi/patina/issues/new"));

    cx.bind_keys([
        KeyBinding::new(cmd!("q"), Quit, None),
        KeyBinding::new(cmd!("h"), Hide, None),
        KeyBinding::new(cmd!("alt-h"), HideOthers, None),
        KeyBinding::new(cmd!("w"), CloseWindow, None),
        KeyBinding::new(cmd!("m"), Minimize, None),
        KeyBinding::new(cmd!(","), Settings, Some(CONTEXT)),
        KeyBinding::new(cmd!("r"), Refresh, Some(CONTEXT)),
        KeyBinding::new(cmd!("1"), Home, Some(CONTEXT)),
        KeyBinding::new(cmd!("l"), Libraries, Some(CONTEXT)),
        KeyBinding::new(cmd!("shift-p"), PlayPause, None),
    ]);

    use MenuItem as Item;
    cx.set_menus([
        Menu::new("Patina").items([
            Item::action("About Patina", About),
            Item::separator(),
            Item::action("Settings…", Settings),
            Item::separator(),
            Item::os_submenu("Services", SystemMenuType::Services),
            Item::separator(),
            Item::action("Hide Patina", Hide),
            Item::action("Hide Others", HideOthers),
            Item::action("Show All", ShowAll),
            Item::separator(),
            Item::action("Quit Patina", Quit),
        ]),
        Menu::new("File").items([
            Item::action("Open Library…", Libraries),
            Item::action("Open Saved View…", SavedViews),
            Item::action("Switch Server…", Servers),
            Item::action("Sign Out…", SignOut),
            Item::separator(),
            Item::action("Close Window", CloseWindow),
        ]),
        Menu::new("Edit").items([
            Item::os_action("Undo", Undo, OsAction::Undo),
            Item::os_action("Redo", Redo, OsAction::Redo),
            Item::separator(),
            Item::os_action("Cut", Cut, OsAction::Cut),
            Item::os_action("Copy", Copy, OsAction::Copy),
            Item::os_action("Paste", Paste, OsAction::Paste),
            Item::os_action("Select All", SelectAll, OsAction::SelectAll),
            Item::separator(),
            Item::action("Search", FocusSearch),
        ]),
        Menu::new("View").items([
            Item::action("Command Palette…", CommandPalette),
            Item::action("Toggle Sidebar", ToggleSidebar),
            Item::action("Toggle Spoilers", Spoilers),
            Item::action("Refresh Libraries", Refresh),
        ]),
        Menu::new("Go").items([
            Item::action("Back", Back),
            Item::action("Forward", Forward),
            Item::separator(),
            Item::action("Home", Home),
            Item::action("Pick Something to Watch", Pick),
            Item::action("Playlists", Playlists),
            Item::action("Watchlist", Watchlist),
            Item::action("Live TV", LiveTv),
            Item::action("Downloads", Downloads),
            Item::action("Requests", Requests),
            Item::action("Activity", Activity),
            Item::action("Server", Server),
        ]),
        Menu::new("Playback").items([
            Item::action("Play/Pause", PlayPause),
            Item::action("Stop", Stop),
            Item::action("Previous", Previous),
            Item::action("Next", Next),
            Item::action("Back 10 Seconds", Rewind),
            Item::action("Forward 30 Seconds", Skip),
            Item::separator(),
            Item::action("Volume Up", VolumeUp),
            Item::action("Volume Down", VolumeDown),
            Item::action("Mute/Unmute", Mute),
            Item::separator(),
            Item::action("Toggle Player Controls", PlayerControls),
            Item::action("Toggle Queue", Queue),
            Item::action("Toggle Lyrics", Lyrics),
        ]),
        Menu::new("Window").items([Item::action("Minimize", Minimize), Item::action("Zoom", Zoom)]),
        Menu::new("Help").items([Item::action("Patina Help", Help), Item::action("Report an Issue…", ReportIssue)]),
    ]);
}

pub(super) fn commands(shell: Div, cx: &App) -> Div {
    let s = store(cx).read(cx);
    let shell = shell
        .on_action(|_: &Settings, _, cx| nav::push(Route::Settings, cx))
        .on_action(|_: &Home, _, cx| nav::push(Route::Home, cx))
        .on_action(|_: &Pick, _, cx| nav::push(Route::Pick, cx))
        .on_action(|_: &Playlists, _, cx| nav::push(Route::Playlists, cx))
        .on_action(|_: &Downloads, _, cx| nav::push(Route::Downloads, cx))
        .on_action(|_: &Activity, _, cx| nav::push(Route::Activity, cx))
        .when(s.has_tv(), |d| d.on_action(|_: &Watchlist, _, cx| nav::push(Route::Watchlist, cx)))
        .when(s.live_tv, |d| d.on_action(|_: &LiveTv, _, cx| nav::push(Route::LiveTv, cx)))
        .when(s.seerr, |d| d.on_action(|_: &Requests, _, cx| nav::push(Route::Requests, cx)))
        .when(s.owned(), |d| d.on_action(|_: &Server, _, cx| nav::push(Route::Server, cx)))
        .when(!s.sections.is_empty(), |d| d.on_action(|_: &Libraries, w, cx| palette::open_group(Some("Libraries"), w, cx)))
        .when(palette::saved_views(s).next().is_some(), |d| d.on_action(|_: &SavedViews, w, cx| palette::open_group(Some("Saved views"), w, cx)))
        .when(s.session.as_ref().is_some_and(|session| session.servers.len() > 1), |d| {
            d.on_action(|_: &Servers, w, cx| palette::open_group(Some("Servers"), w, cx))
        })
        .on_action(|_: &SignOut, w, cx| {
            crate::widgets::confirm("Sign out of Patina?", None, "Sign Out", true, w, cx, |_, cx| session::sign_out(&core(cx)));
        })
        .on_action(|_: &Refresh, _, cx| refresh(cx))
        .on_action(|_: &Spoilers, _, cx| store(cx).update(cx, |s, cx| {
            let hide = !s.spoilers();
            s.update_ui(cx, move |ui| ui.hide_spoilers = hide);
        }));

    playback(shell, cx)
}

/// The sign-in gate can play downloads while the server is unreachable.
pub(super) fn playback(shell: Div, cx: &App) -> Div {
    let s = store(cx).read(cx);
    let Some(np) = &s.now_playing else { return shell };
    // A queue edit can arrive without a new now-playing snapshot.
    let (pos, len) = s.queue.as_ref()
        .and_then(|q| q.items.iter().position(|item| item.uid == np.uid).map(|pos| (pos, q.items.len())))
        .unwrap_or((np.queue_pos, np.queue_len));
    shell
        .on_action(|_: &PlayPause, _, cx| player::send(Control::TogglePause, cx))
        .on_action(|_: &Stop, _, cx| player::send(Control::Stop, cx))
        .when(pos > 0, |d| d.on_action(|_: &Previous, _, cx| player::send(Control::Previous, cx)))
        .when(pos + 1 < len, |d| d.on_action(|_: &Next, _, cx| player::send(Control::Next, cx)))
        .when(!np.live, |d| {
            d.on_action(|_: &Rewind, _, cx| player::send(Control::SeekRelative(-10.), cx))
                .on_action(|_: &Skip, _, cx| player::send(Control::SeekRelative(30.), cx))
        })
        .when(s.playback.is_some(), |d| {
            d.on_action(|_: &VolumeUp, _, cx| player::tune(Tune::VolumeBy { delta: 5. }, cx))
                .on_action(|_: &VolumeDown, _, cx| player::tune(Tune::VolumeBy { delta: -5. }, cx))
                .on_action(|_: &Mute, _, cx| player::tune(Tune::Mute { on: None }, cx))
                .on_action(|_: &PlayerControls, _, cx| player::toggle(Panel::Player, cx))
        })
        .when(s.queue.is_some(), |d| d.on_action(|_: &Queue, _, cx| player::toggle(Panel::Queue, cx)))
        .when(np.item.kind() == "track", |d| d.on_action(|_: &Lyrics, _, cx| player::toggle(Panel::Lyrics, cx)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::core::prelude::v1::test;
    use gpui_kit as gpui;

    #[gpui::test]
    fn quit_is_available_without_the_signed_in_shell(cx: &mut TestAppContext) {
        cx.update(|cx| {
            bind_keys(cx);
            let bindings = cx.all_bindings_for_input(&[Keystroke::parse("cmd-q").unwrap()]);
            assert!(bindings.iter().any(|b| b.predicate().is_none() && b.action().partial_eq(&Quit)));
            assert!(cx.is_action_available(&Quit));
            assert!(!cx.is_action_available(&Settings));
            assert!(cx.get_menus().unwrap()[0].items.iter().any(|item| {
                matches!(item, OwnedMenuItem::Action { action, .. } if action.partial_eq(&Quit))
            }));
        });
    }
}
