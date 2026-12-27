//! Patina's desktop app: a native GPUI front end on `patina-core`.
//!
//! The core runs on a tokio runtime and reports every state change as a
//! [`CoreEvent`](patina_core::CoreEvent); [`store::Store`] mirrors those for the
//! views, which call the core directly (see [`core::bg`]) for everything else.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod actions;
mod art;
#[cfg(debug_assertions)]
mod automation;
mod core;
mod dialogs;
mod engine;
mod format;
mod gate;
mod menu;
mod nav;
mod pages;
mod palette;
mod player;
mod prelude;
mod shell;
mod store;
mod theme;
mod widgets;

use std::sync::Arc;

use gpui_kit::*;
use patina_core::AppState;

/// Past this size the log is moved to `patina.log.1` at startup.
const LOG_LIMIT: u64 = 5 * 1024 * 1024;

/// Log to `patina.log` in the data folder, which diagnostic reports quote, and warnings to the terminal.
fn init_logging() {
    use tracing_subscriber::{EnvFilter, Layer as _, layer::SubscriberExt as _, util::SubscriberInitExt as _};
    let filter = |default: &str| EnvFilter::new(std::env::var("PATINA_LOG").unwrap_or_else(|_| default.into()));
    let dir = patina_core::config::data_dir();
    let path = dir.join("patina.log");
    let _ = std::fs::create_dir_all(&dir);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > LOG_LIMIT) {
        let _ = std::fs::rename(&path, path.with_extension("log.1"));
    }
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&path).ok();
    let file = file.map(|f| tracing_subscriber::fmt::layer().with_ansi(false).with_writer(std::sync::Mutex::new(f)).with_filter(filter("warn,patina=info,patina_core=info,mpv=info")));
    tracing_subscriber::registry().with(file).with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr).with_filter(filter("warn"))).init();
}

fn main() {
    init_logging();

    // Background work (network, mpv, downloads) runs on tokio; the UI on GPUI's own executor.
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().thread_name("patina-core").build().expect("tokio runtime");
    let handle = runtime.handle().clone();
    // Kept alive for the life of the process.
    std::mem::forget(runtime);

    let (sink, events) = core::GuiSink::new();
    core::set_runtime(handle.clone());
    let app = AppState::new(Arc::new(sink), handle.clone());
    handle.spawn(patina_core::session::restore(app.clone()));

    gpui_kit::application().with_assets(gpui_kit::assets::AllAssets).run(move |cx| {
        gpui_kit::init(cx);
        theme::init(cx);
        cx.set_reduce_motion(patina_core::ops::setup::reduce_motion(&app.settings().app.reduce_motion));
        cx.set_global(core::Core(app.clone()));
        store::init(events, cx);
        nav::init(cx);
        shell::bind_keys(cx);
        player::video::init(cx);
        #[cfg(debug_assertions)]
        automation::init(cx);

        // Close mpv and let the last playback reports reach Plex. GPUI gives quit futures
        // only a moment, so this blocks here, as the TUI does on exit.
        let quitting = app.clone();
        cx.on_app_quit(move |_| {
            patina_core::player::shutdown(&quitting);
            async {}
        })
        .detach();

        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() || player::video::alone(cx) {
                cx.quit();
            }
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(1440.), px(900.)), cx);
        // `PATINA_BACKGROUND=1` (debug builds) opens the window without taking focus, for
        // scripted runs and screenshots while you work in another app.
        let background = cfg!(debug_assertions) && std::env::var_os("PATINA_BACKGROUND").is_some_and(|v| v == "1");
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Patina".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(16.), px(18.))),
            }),
            window_min_size: Some(size(px(900.), px(560.))),
            app_id: Some("patina".into()),
            focus: !background,
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| shell::Main::new(window, cx))).expect("open the window");
        if !background {
            cx.activate(true);
        }
    });
}
