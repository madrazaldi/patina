//! Terminal UI: Miller columns, a details panel, search and dialogs.

mod app;
mod auto;
mod column;
mod marks;
mod modal;
mod pager;
pub mod rows;
mod saved;
pub mod source;
mod task;
mod ui;

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste, EventStream};
use crossterm::execute;
use futures::StreamExt;
use patina_core::{AppState, CoreEvent, EventSink, session};
use tokio::sync::mpsc::UnboundedSender;

use app::{App, Msg};

/// How often an idle screen is redrawn anyway.
const IDLE_REDRAW: Duration = Duration::from_secs(1);

/// Forwards core events into the UI loop.
struct TuiSink(UnboundedSender<Msg>);

impl EventSink for TuiSink {
    fn emit(&self, event: CoreEvent) {
        let _ = self.0.send(Msg::Core(event));
    }
}

/// Run the interactive UI until the user quits.
pub async fn run() -> Result<()> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let core = AppState::new(Arc::new(TuiSink(tx.clone())), tokio::runtime::Handle::current());
    crate::keep(&core);
    let mut accent = core.settings().tui.accent;
    let mut theme = ui::Theme::new(&accent);
    let mut app = App::new(core.clone(), tx);
    tokio::spawn(session::restore(core));

    let mut terminal = ratatui::init();
    let _ = execute!(std::io::stdout(), EnableBracketedPaste);
    // ratatui's hook restores raw mode and the screen; bracketed paste is ours to undo.
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(std::io::stdout(), DisableBracketedPaste);
        previous(info);
    }));
    let mut events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // Redraw after input or news; on a bare tick only while something animates,
    // or once a second for clocks and expiring notices.
    let mut dirty = true;
    let mut drawn = Instant::now();
    let result: Result<()> = loop {
        if app.tui.accent != accent {
            accent = app.tui.accent.clone();
            theme = ui::Theme::new(&accent);
            dirty = true;
        }
        if dirty {
            if let Err(e) = terminal.draw(|f| ui::draw(f, &mut app, &theme)) {
                break Err(e.into());
            }
            dirty = false;
            drawn = Instant::now();
        }
        tokio::select! {
            ev = events.next() => match ev {
                Some(Ok(ev)) => {
                    app.on_event(ev);
                    dirty = true;
                }
                Some(Err(e)) => break Err(e.into()),
                None => break Ok(()),
            },
            Some(msg) = rx.recv() => {
                app.on_msg(msg);
                dirty = true;
            }
            _ = tick.tick() => {
                app.on_tick();
                dirty |= app.is_busy() || drawn.elapsed() >= IDLE_REDRAW;
            }
        }
        // Apply everything else that is already queued before redrawing.
        while let Ok(msg) = rx.try_recv() {
            app.on_msg(msg);
            dirty = true;
        }
        if app.quit {
            break Ok(());
        }
    };
    let _ = execute!(std::io::stdout(), DisableBracketedPaste);
    ratatui::restore();
    result
}
