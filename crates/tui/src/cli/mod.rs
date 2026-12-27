//! Non-interactive subcommands.

use std::io::Write;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use clap::{Parser, Subcommand, ValueEnum};
use patina_core::ops::pick::{self, PickKind, PickQuery};
use patina_core::ops::{self, lists, xsearch};
use patina_core::player::{self, PlayRequest};
use patina_core::state::{ServerView, Stage};
use patina_core::{AppState, CoreEvent, EventSink, config, downloads, prefs, session, smart};
use patina_plex::{MetadataOptions, Params};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::fetch;
use crate::format;
use crate::item::{Item, Kind, resolve_key};

mod args;

pub use args::*;


/// Prints toasts to stderr and hands every event to the command.
struct CliSink(UnboundedSender<CoreEvent>);

impl EventSink for CliSink {
    fn emit(&self, event: CoreEvent) {
        if let CoreEvent::Toast(t) = &event {
            eprintln!("{}{}", if t.error { "error: " } else { "" }, t.text);
        }
        let _ = self.0.send(event);
    }
}

struct Cx {
    core: AppState,
    rx: UnboundedReceiver<CoreEvent>,
}

impl Cx {
    fn new() -> Self {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let core = AppState::new(Arc::new(CliSink(tx)), tokio::runtime::Handle::current());
        crate::keep(&core);
        Self { core, rx }
    }

    /// Wait for the session to settle on a stage other than booting/connecting.
    async fn settle(&mut self) -> Stage {
        loop {
            match self.rx.recv().await {
                Some(CoreEvent::Stage(Stage::Booting | Stage::Connecting { .. })) => {}
                Some(CoreEvent::Stage(stage)) => return stage,
                Some(_) => {}
                None => return Stage::Failed { message: "the session ended".into() },
            }
        }
    }

    /// Restore the saved session and wait until it is connected.
    async fn ready(&mut self) -> Result<()> {
        tokio::spawn(session::restore(self.core.clone()));
        self.expect_ready().await
    }

    async fn expect_ready(&mut self) -> Result<()> {
        match self.settle().await {
            Stage::Ready => Ok(()),
            Stage::Login => bail!("not signed in; run `patina-tui login`"),
            Stage::PickServer { .. } => bail!("no server chosen; run `patina-tui servers --switch`"),
            Stage::Failed { message } => bail!("{message}"),
            Stage::Booting | Stage::Connecting { .. } => unreachable!(),
        }
    }
}

fn print_items(items: &[Item], out: Output) -> Result<()> {
    if out.json {
        let values: Vec<_> = items.iter().map(Item::json).collect();
        println!("{}", serde_json::to_string_pretty(&values)?);
        return Ok(());
    }
    for item in items {
        println!("{}", row(item));
    }
    Ok(())
}

fn row(item: &Item) -> String {
    let id = item.rating_key.clone().unwrap_or_default();
    let kind = match item.kind() {
        Kind::Section => format!("{} library", item.meta.kind.as_deref().unwrap_or("")),
        _ => item.meta.kind.clone().unwrap_or_else(|| "dir".into()),
    };
    let mut title = if matches!(item.kind(), Kind::Episode | Kind::Track | Kind::Season | Kind::Album) {
        item.full_title()
    } else {
        item.title().to_string()
    };
    if let Some(y) = item.year.filter(|_| matches!(item.kind(), Kind::Movie | Kind::Show)) {
        title.push_str(&format!(" ({y})"));
    }
    let mut extra = Vec::new();
    if let Some(u) = &item.user {
        extra.push(u.title.clone().unwrap_or_default());
    }
    if let Some(p) = &item.player {
        extra.push(format!("{} [{}]", p.title.as_deref().unwrap_or(""), p.state.as_deref().unwrap_or("")));
    }
    if let Some(ts) = item.viewed_at {
        extra.push(format::relative(ts));
    }
    if item.is_watchable() {
        if let Some(p) = item.progress().filter(|_| item.in_progress()) {
            extra.push(format!("{:.0}% watched", p * 100.0));
        } else if let Some(n) = item.unwatched_leaves().filter(|n| *n > 0) {
            extra.push(format!("{n} unwatched"));
        } else if item.is_watched() {
            extra.push("watched".into());
        }
    }
    let extra = if extra.is_empty() { String::new() } else { format!("  — {}", extra.join(", ")) };
    format!("{id:>8}  {kind:<10} {title}{extra}")
}

fn prompt_line(prompt: &str) -> Result<String> {
    eprint!("{prompt}");
    std::io::stderr().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(line.trim().to_string())
}

/// Like [`prompt_line`], but nothing typed is echoed: for tokens and PINs.
fn prompt_secret(prompt: &str) -> Result<String> {
    use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, read};
    use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() {
        return prompt_line(prompt);
    }
    eprint!("{prompt}");
    std::io::stderr().flush()?;
    enable_raw_mode()?;
    let mut line = String::new();
    let result = loop {
        match read() {
            Ok(Event::Key(k)) if k.kind != KeyEventKind::Release => match k.code {
                KeyCode::Enter => break Ok(()),
                KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => break Err(anyhow!("cancelled")),
                KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => line.push(c),
                KeyCode::Backspace => {
                    line.pop();
                }
                KeyCode::Esc => break Err(anyhow!("cancelled")),
                _ => {}
            },
            Ok(Event::Paste(text)) => line.push_str(text.trim_end_matches(['\r', '\n'])),
            Ok(_) => {}
            Err(e) => break Err(e.into()),
        }
    };
    disable_raw_mode()?;
    eprintln!();
    result.map(|()| line.trim().to_string())
}

fn print_servers(servers: &[ServerView], current: Option<&str>) {
    for (i, s) in servers.iter().enumerate() {
        let mark = if Some(s.id.as_str()) == current { "*" } else { " " };
        let mut notes = Vec::new();
        if !s.owned {
            notes.push(format!("shared by {}", s.source_title.as_deref().unwrap_or("someone")));
        }
        if !s.presence {
            notes.push("offline".into());
        }
        let notes = if notes.is_empty() { String::new() } else { format!("  ({})", notes.join(", ")) };
        println!("{mark} {:>2}. {}{notes}", i + 1, s.name);
    }
}

fn choose(servers: &[ServerView]) -> Result<String> {
    if servers.is_empty() {
        bail!("no servers on this account");
    }
    print_servers(servers, None);
    let n: usize = prompt_line("Server number: ")?.parse().map_err(|_| anyhow!("not a number"))?;
    let s = servers.get(n.wrapping_sub(1)).ok_or_else(|| anyhow!("no server {n}"))?;
    Ok(s.id.clone())
}

fn connected(core: &AppState) {
    let snap = core.snapshot();
    if let Some(s) = snap.session {
        let user = s.user.map(|u| format!(" as {}", u.name)).unwrap_or_default();
        println!("✓ Connected to {}{user}", s.server_name);
    }
}

/// Run one subcommand.
pub async fn run(command: Command) -> Result<()> {
    let mut cx = Cx::new();
    let core = cx.core.clone();
    match command {
        Command::Credentials { storage } => {
            core.try_update_settings(|s| {
                s.system_credentials = storage == "system";
                Ok(())
            })?;
            println!("Credential storage · {storage}");
            return Ok(());
        }
        Command::Cached { query } => {
            let filter = query.unwrap_or_default().to_lowercase();
            for title in ops::unified::cached(&core)?.entries.values().filter(|s| s.to_lowercase().contains(&filter)) {
                println!("{title}");
            }
            return Ok(());
        }
        Command::Network { prefer, remote_kbps } => {
            core.try_update_settings(|s| {
                if !prefer.is_empty() {
                    s.player.server_order = prefer;
                }
                if let Some(n) = remote_kbps {
                    s.player.remote_kbps = n;
                }
                Ok(())
            })?;
            let p = core.settings().player;
            println!("Server preference {:?}, remote {} kbps", p.server_order, p.remote_kbps);
            return Ok(());
        }
        Command::Doctor { network, export, json } => {
            let connected = network && cx.ready().await.is_ok();
            let mut r = ops::setup::doctor(&core, connected).await;
            if network && !connected {
                r["connection"] = serde_json::json!({"ok":false});
            }
            let report = serde_json::to_string_pretty(&r)?;
            if let Some(path) = export {
                let mut f = std::fs::File::create_new(path)?;
                f.write_all(report.as_bytes())?;
            }
            if !json {
                println!("Patina diagnostics");
            }
            println!("{report}");
            return Ok(());
        }
        Command::Update => {
            println!("{}", ops::setup::latest_release().await?);
            return Ok(());
        }
        Command::Downloads { action: Some(DownloadsAction::Storage), .. } => {
            let mut bytes = std::collections::BTreeMap::new();
            for d in downloads::list(&core) {
                let name = d.item.grandparent_title.as_deref().unwrap_or_else(|| d.item.title());
                *bytes.entry(format!("{} / {name}", d.server_name)).or_insert(0i64) += d.received;
            }
            println!("{}", serde_json::to_string_pretty(&bytes)?);
            return Ok(());
        }
        Command::Downloads { action: Some(DownloadsAction::Schedule { hours, kib_s, wifi_only }), .. } => {
            core.try_update_settings(|s| {
                if let Some(h) = hours {
                    s.player.download_hours_utc = if h == "any" {
                        None
                    } else {
                        let (a, b) = h.split_once('-').ok_or_else(|| anyhow!("Use 22-06 or any"))?;
                        let (a, b) = (a.parse::<u8>()?, b.parse::<u8>()?);
                        if a >= 24 || b >= 24 || a == b {
                            bail!("Expected distinct hours from 00 to 23");
                        }
                        Some([a, b])
                    };
                }
                if let Some(v) = kib_s {
                    s.player.download_kib_s = v;
                }
                if let Some(v) = wifi_only {
                    s.player.wifi_only = v;
                }
                Ok(())
            })?;
            let p = core.settings().player;
            println!("Hours UTC {:?}, {} KiB/s, Wi-Fi only {}", p.download_hours_utc, p.download_kib_s, p.wifi_only);
            return Ok(());
        }
        Command::ConfigPath => {
            println!("{}", config::config_dir().join("config.toml").display());
            return Ok(());
        }
        // The download list is local, so it works offline and before sign-in.
        Command::Downloads { action: None, out } => {
            let list = downloads::list(&core);
            if out.json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            }
            for d in list.iter().filter(|_| !out.json) {
                let state = format!("{:?}", d.state).to_lowercase();
                println!("{state:<12} {:>9}  {}  [{}]", format::bytes(d.size), Item::from(d.item.clone()).full_title(), d.server_name);
            }
            return Ok(());
        }
        Command::Logout => {
            session::sign_out(&core);
            println!("Signed out.");
            return Ok(());
        }
        Command::Login { url: Some(url), token } => {
            let token = match token {
                Some(t) => t,
                None => prompt_secret("X-Plex-Token: ")?,
            };
            session::sign_in_manual(&core, &url, &token).await?;
            connected(&core);
            return Ok(());
        }
        Command::Login { url: None, token } => {
            match token {
                Some(token) => {
                    tokio::spawn({
                        let core = core.clone();
                        async move { session::run(&core, session::sign_in(&core, token)).await }
                    });
                }
                None => {
                    let pin = session::create_pin(&core, false).await?;
                    println!("Go to {} and enter the code {}", pin.url, pin.code);
                    let _ = open::that_detached(&pin.url);
                    println!("Waiting for you to sign in…");
                    session::complete_pin(&core, pin.id, pin.attempt).await?;
                }
            }
            loop {
                match cx.settle().await {
                    Stage::Ready => break,
                    Stage::PickServer { servers, .. } => {
                        let id = choose(&servers)?;
                        tokio::spawn({
                            let core = core.clone();
                            async move { session::run(&core, session::pick_server(&core, &id)).await }
                        });
                    }
                    Stage::Failed { message } => bail!("{message}"),
                    Stage::Login => bail!("sign-in was not completed"),
                    _ => {}
                }
            }
            connected(&core);
            return Ok(());
        }
        _ => {}
    }

    cx.ready().await?;
    let server = core.server()?;
    match command {
        Command::Unified { feed, start, limit, json } => {
            use ops::unified::{self, Feed};
            let which = match feed {
                FeedArg::Continue => Feed::Continue,
                FeedArg::Recent => Feed::Recent,
                FeedArg::Watchlist => Feed::Watchlist,
                FeedArg::Library => Feed::Library,
                FeedArg::Calendar => Feed::Calendar,
                FeedArg::Backlog => Feed::Backlog,
                FeedArg::Episodes | FeedArg::Random => Feed::Episodes,
            };
            let mut page = unified::page(&core, which, start, limit).await?;
            if matches!(feed, FeedArg::Random) {
                page.results.groups.retain(|g| g.copies.iter().all(|c| !c.item.is_watched()));
                fastrand::shuffle(&mut page.results.groups);
            }
            if which == Feed::Library && !page.results.groups.is_empty() {
                unified::cache(&core, &page.results.groups, false)?;
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&page)?);
            } else {
                for s in &page.results.servers {
                    println!(
                        "{} · {:?} · {} · {} ms",
                        s.name,
                        s.state,
                        page.routes.get(&s.id).map_or("—", String::as_str),
                        page.latency_ms.get(&s.id).unwrap_or(&0)
                    );
                }
                for g in page.results.groups {
                    let m = &g.copies[0].item;
                    let date = if matches!(which, Feed::Episodes | Feed::Calendar) {
                        m.originally_available_at.as_deref().unwrap_or("")
                    } else {
                        ""
                    };
                    println!(
                        "{date} {} · {}",
                        m.full_title(),
                        g.copies.iter().map(|c| format!("{} [{}]", c.server_name, c.item.rating_key())).collect::<Vec<_>>().join(", ")
                    );
                }
            }
        }
        Command::Recommend { query, play, result } => {
            let found = xsearch::search_all(&core, &query, |_| {}).await;
            let g = found.groups.get(result.wrapping_sub(1)).ok_or_else(|| anyhow!("No matching result"))?;
            let choice = ops::unified::recommend(&core, g).await?;
            println!("{} · {}", g.title, choice.reason);
            if play {
                let item = g.copies[choice.copy].item.clone();
                player::play(
                    core.clone(),
                    PlayRequest {
                        item,
                        media_index: Some(choice.version),
                        quality: Some(choice.quality),
                        resume: true,
                        ..Default::default()
                    },
                );
                play_until_stopped(&mut cx).await?;
            }
        }
        Command::Tonight { minutes, theme, out } => {
            let movies = ops::insights::tonight(&core, minutes, theme).await?;
            print_items(&movies.into_iter().map(Item::from).collect::<Vec<_>>(), out)?;
        }
        Command::Stats { year, json } => {
            let s = ops::insights::history(&core, year).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&s)?);
            } else {
                println!(
                    "{} · {} plays · {} rewatches · {:.1} estimated hours",
                    year.map_or("All years".into(), |y| y.to_string()),
                    s.plays,
                    s.rewatches,
                    s.estimated_minutes as f64 / 60.
                );
                if s.known_completion > 0 {
                    println!("Completion {:.0}%", 100. * s.completed as f64 / s.known_completion as f64);
                }
                for (label, map) in [("Movies", &s.movies), ("Shows", &s.shows), ("Genres", &s.genres)] {
                    println!(
                        "{label}  {}",
                        ops::insights::ranked(map).into_iter().take(5).map(|(k, v)| format!("{k} ({v})")).collect::<Vec<_>>().join(" · ")
                    );
                }
                for (month, minutes) in &s.months {
                    let days: String = (1..=31)
                        .map(|d| match s.days.get(&format!("{month}-{d:02}")) {
                            None => '·',
                            Some(0..=30) => '░',
                            Some(31..=90) => '▒',
                            Some(91..=180) => '▓',
                            _ => '█',
                        })
                        .collect();
                    println!("{month}  {days}  {:.1} h", *minutes as f64 / 60.);
                }
            }
        }
        Command::Sync { retry } => {
            if retry {
                patina_core::offline::sync(&core).await?;
            }
            for p in patina_core::offline::pending(&core.session().unwrap())? {
                println!("{}  {}", p.rating_key, if p.watched { "watched".into() } else { format!("{} ms", p.position) });
            }
        }
        Command::Downloads { action: Some(DownloadsAction::Add { rating_key, version, height }), .. } => {
            let n = downloads::enqueue_version(&core, &rating_key, version.map(|v| v.get() - 1), height).await?;
            println!("{n} queued");
            if downloads::allowed(&core.settings().player).await {
                wait_for_downloads(&core).await;
            }
            if let Some(err) = downloads::list(&core).iter().find(|d| d.item.rating_key() == rating_key).and_then(|d| d.error.clone()) {
                bail!("{err}");
            }
        }
        Command::Servers { switch } => {
            let snap = core.snapshot();
            let session = snap.session.ok_or_else(|| anyhow!("not signed in"))?;
            if session.servers.is_empty() {
                bail!("{} was added by URL; there is no account server list", session.server_name);
            }
            if switch {
                let id = choose(&session.servers)?;
                session::switch_server(&core, &id).await?;
                cx.expect_ready().await?;
                connected(&core);
            } else {
                print_servers(&session.servers, Some(&session.server_id));
            }
        }
        Command::Users { action } => {
            let tv = core.plex_tv()?;
            let users = tv.home_users().await?;
            let current = core.snapshot().session.and_then(|s| s.user).map(|u| u.name).unwrap_or_default();
            let Some(UsersAction::Switch { user, pin }) = action else {
                for u in &users {
                    let mut notes = Vec::new();
                    if u.admin {
                        notes.push("admin");
                    } else if u.restricted {
                        notes.push("managed");
                    }
                    if u.protected {
                        notes.push("PIN");
                    }
                    let mark = if u.name() == current { "*" } else { " " };
                    println!("{mark} {}  {}", u.name(), notes.join(", "));
                }
                return Ok(());
            };
            let target = users
                .into_iter()
                .find(|u| u.name().eq_ignore_ascii_case(&user) || u.uuid.as_deref() == Some(user.as_str()))
                .ok_or_else(|| anyhow!("no Home user named {user:?}"))?;
            let pin = match pin {
                Some(p) => Some(p),
                None if target.protected => Some(prompt_secret(&format!("PIN for {}: ", target.name()))?),
                None => None,
            };
            let uuid = target.uuid.clone().ok_or_else(|| anyhow!("{} has no id", target.name()))?;
            session::switch_user(&core, &uuid, pin.as_deref()).await?;
            cx.expect_ready().await?;
            println!("✓ Switched to {}", target.name());
        }
        Command::Info => {
            let caps = server.capabilities().await?;
            let attr = |k: &str| caps.attr(k).unwrap_or_else(|| "?".into());
            println!("{}", caps.attr("friendlyName").unwrap_or_else(|| "Plex Media Server".into()));
            println!("  URL        {}", server.base_url());
            println!("  Version    {}", attr("version"));
            println!("  Platform   {} {}", attr("platform"), caps.attr("platformVersion").unwrap_or_default());
            println!("  Machine ID {}", caps.machine_identifier.as_deref().unwrap_or("?"));
            if let Some(u) = caps.attr("myPlexUsername") {
                println!("  Owner      {u}");
            }
            let pass = matches!(caps.attr("myPlexSubscription").as_deref(), Some("1" | "true"));
            println!("  Plex Pass  {}", if pass { "yes" } else { "no" });
            let sessions = server.sessions().await.map(|s| s.len()).unwrap_or(0);
            println!("  Streaming  {sessions} session(s)");
            for a in server.activities().await.unwrap_or_default() {
                println!(
                    "  Activity   {} {}{}",
                    a.title.unwrap_or_default(),
                    a.subtitle.unwrap_or_default(),
                    a.progress.map(|p| format!(" ({p}%)")).unwrap_or_default()
                );
            }
        }
        Command::Libraries(out) => {
            let sections: Vec<Item> = core.sections().into_iter().map(Item::section).collect();
            if out.json {
                return print_items(&sections, out);
            }
            for s in sections {
                println!("{:>4}  {:<8} {}", s.key.as_deref().unwrap_or(""), s.meta.kind.as_deref().unwrap_or(""), s.title());
            }
        }
        Command::Ls { target, out } => {
            let path = if target.starts_with('/') { target } else { format!("/library/metadata/{target}/children") };
            let items = Item::listing(server.fetch(&path, &Params::new()).await?);
            print_items(&items, out)?;
            if !out.json {
                for i in items.iter().filter(|i| i.rating_key.is_none()) {
                    if let Some(k) = i.children_key() {
                        eprintln!("  {} → {}", i.title(), resolve_key(&path, &k));
                    }
                }
            }
        }
        Command::Search { query, all_servers: true, out } => search_all_servers(&core, &query, out).await?,
        Command::Search { query, all_servers: false, out } => print_items(&fetch::search(&server, &query, 20).await?, out)?,
        Command::Pick(args) => pick_something(&core, args).await?,
        Command::Continue(out) => print_items(&fetch::continue_watching(&server).await?, out)?,
        Command::Recent { limit, out } => {
            let mut items = fetch::recently_added(&server).await?;
            items.truncate(limit);
            print_items(&items, out)?
        }
        Command::Sessions(out) => print_items(&server.sessions().await?.into_iter().map(Item::from).collect::<Vec<_>>(), out)?,
        Command::History { limit, out } => {
            let mut items = Vec::new();
            for page in 0.. {
                let h = lists::history(&core, page).await?;
                items.extend(h.items.into_iter().map(Item::from));
                if !h.has_more || items.len() >= limit {
                    break;
                }
            }
            items.truncate(limit);
            print_items(&items, out)?
        }
        Command::Playlists { id, out } => {
            let items = match id {
                None => server.playlists(None, None).await?,
                Some(id) => lists::playlist_entries(&server, &id).await?.0,
            };
            print_items(&items.into_iter().map(Item::from).collect::<Vec<_>>(), out)?
        }
        Command::Watchlist { action: None, out } => print_items(&fetch::watchlist_items(&core, &server).await?, out)?,
        Command::Watchlist { action: Some(action), .. } => {
            let (rating_key, on) = match action {
                WatchlistAction::Add { rating_key } => (rating_key, true),
                WatchlistAction::Remove { rating_key } => (rating_key, false),
            };
            let item = server.metadata(&rating_key, MetadataOptions::default()).await?.ok_or_else(|| anyhow!("no item {rating_key}"))?;
            let id = item.discover_id().ok_or_else(|| anyhow!("{} isn't matched with the Plex agent", item.title()))?;
            let tv = core.plex_tv()?;
            if on {
                tv.add_to_watchlist(id).await?;
            } else {
                tv.remove_from_watchlist(id).await?;
            }
            println!("✓ {} {} your watchlist", item.title(), if on { "added to" } else { "removed from" });
        }
        Command::Play { rating_key, from_start, shuffle, quality } => {
            let quality = match quality {
                Some(q) => Some(config::quality(&q).ok_or_else(|| anyhow!("unknown quality {q:?}"))?.id.to_string()),
                None => None,
            };
            let opts = MetadataOptions { on_deck: true, ..Default::default() };
            let item = server.metadata(&rating_key, opts).await?.ok_or_else(|| anyhow!("no item {rating_key}"))?;
            player::play(core.clone(), PlayRequest { item, resume: !from_start, shuffle, quality, ..Default::default() });
            play_until_stopped(&mut cx).await?;
        }
        Command::Resume => {
            let saved = ops::playback::saved_queue(&core).ok_or_else(|| anyhow!("there is no saved queue to resume"))?;
            println!("Resuming {} at {}", Item::from(saved.current).full_title(), format::clock_ms(saved.position_ms));
            ops::playback::resume_saved(&core)?;
            play_until_stopped(&mut cx).await?;
        }
        Command::Mark { state, rating_key } => {
            match state {
                MarkState::Watched => server.scrobble(&rating_key).await?,
                MarkState::Unwatched => server.unscrobble(&rating_key).await?,
            }
            println!("✓ done");
        }
        Command::Rate { rating_key, rating } => {
            server.rate(&rating_key, rating).await?;
            println!("✓ done");
        }
        Command::Scan { section, force } => {
            let sections = core.sections();
            let chosen: Vec<_> = match &section {
                None => sections.iter().collect(),
                Some(s) => sections.iter().filter(|d| d.key.as_deref() == Some(s) || d.title().eq_ignore_ascii_case(s)).collect(),
            };
            if chosen.is_empty() {
                bail!("no library matches {:?}", section.unwrap_or_default());
            }
            for s in chosen {
                server.refresh_section(s.key.as_deref().unwrap_or(""), force, None).await?;
                println!("✓ scanning {}", s.title());
            }
        }
        Command::Downloads { action: Some(DownloadsAction::Policy { action, out }), .. } => policy(&core, action, out).await?,
        Command::Prefs { action, show, out } => prefs_command(&core, action, show, out).await?,
        Command::Url { rating_key } => {
            let item = server.metadata(&rating_key, MetadataOptions::default()).await?.ok_or_else(|| anyhow!("no item {rating_key}"))?;
            let part = Item::from(item).primary_part().and_then(|p| p.key.clone()).ok_or_else(|| anyhow!("no media"))?;
            println!("{}", server.part_url(&part, false)?);
        }
        _ => unreachable!("local commands handled before connecting"),
    }
    Ok(())
}

/// A policy of this server and profile by id, id prefix or the rating key of its show, season or playlist.
fn find_policy(core: &AppState, which: &str) -> Result<smart::Policy> {
    let mut matches: Vec<smart::Policy> = smart::overview(core)
        .policies
        .into_iter()
        .filter(|p| p.active && (p.policy.id.starts_with(which) || p.policy.rating_key == which))
        .map(|p| p.policy)
        .collect();
    match matches.len() {
        1 => Ok(matches.remove(0)),
        0 => bail!("no smart download policy {which:?} for this server and profile"),
        _ => bail!("{which:?} matches several policies; use more of the id"),
    }
}

fn enable(core: &AppState, which: &str, enabled: bool) -> Result<()> {
    let p = find_policy(core, which)?;
    smart::update_policy(core, &p.id, smart::Patch { enabled: Some(enabled), ..Default::default() })?;
    println!("✓ {} {}", if enabled { "Resumed" } else { "Paused" }, p.title);
    Ok(())
}

/// Bytes in a GB as sizes are shown (1024-based).
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

fn gigabytes(bytes: u64) -> String {
    format::bytes(bytes as i64)
}

async fn policy(core: &AppState, action: Option<PolicyAction>, out: Output) -> Result<()> {
    match action {
        None => {
            let o = smart::overview(core);
            if out.json {
                println!("{}", serde_json::to_string_pretty(&o)?);
                return Ok(());
            }
            println!("Storage budget: {} ({} used by all downloads)", o.budget.map_or("no limit".to_string(), gigabytes), gigabytes(o.used));
            for p in o.policies.iter().filter(|p| p.active) {
                let state = if p.policy.enabled { "" } else { " (paused)" };
                let rule = if p.policy.delete_watched { "remove when watched" } else { "keep when watched" };
                println!(
                    "{}  {:<8} {}: keep next {}, {rule}; {} downloaded ({}){state}",
                    &p.policy.id[..8.min(p.policy.id.len())],
                    p.policy.target.label(),
                    p.policy.title,
                    p.policy.keep,
                    p.downloads,
                    format::bytes(p.bytes)
                );
            }
            let other = o.policies.iter().filter(|p| !p.active).count();
            if other > 0 {
                println!("{other} more for other servers or profiles");
            }
        }
        Some(PolicyAction::Set { rating_key, keep, keep_watched }) => {
            let p = smart::set_policy(core, &rating_key, keep, !keep_watched).await?;
            if !out.json {
                println!("✓ Keeping the next {} unwatched of {} downloaded", p.keep, p.title);
            }
            report(&smart::reconcile(core).await?, out)?;
        }
        Some(PolicyAction::Pause { policy }) => enable(core, &policy, false)?,
        Some(PolicyAction::Resume { policy }) => enable(core, &policy, true)?,
        Some(PolicyAction::Remove { policy, delete_files }) => {
            let p = find_policy(core, &policy)?;
            smart::remove_policy(core, &p.id, delete_files)?;
            println!("✓ Removed the policy for {}{}", p.title, if delete_files { " and its downloads" } else { "" });
        }
        Some(PolicyAction::Budget { limit }) => {
            let bytes = match limit.trim().to_lowercase().as_str() {
                "off" | "none" | "0" => None,
                gb => {
                    let n = gb.trim_end_matches("gb").trim().parse::<f64>().map_err(|_| anyhow!("not a size in GB: {limit}"))?;
                    if !n.is_finite() || n <= 0.0 || n * GIB >= u64::MAX as f64 {
                        bail!("not a size in GB: {limit}");
                    }
                    Some((n * GIB) as u64)
                }
            };
            smart::set_budget(core, bytes)?;
            println!("✓ Storage budget: {}", bytes.map_or("no limit".to_string(), gigabytes));
        }
        Some(PolicyAction::Run { wait }) => {
            report(&smart::reconcile(core).await?, out)?;
            if wait {
                wait_for_downloads(core).await;
            }
        }
    }
    Ok(())
}

fn report(r: &smart::Report, out: Output) -> Result<()> {
    if out.json {
        println!("{}", serde_json::to_string_pretty(r)?);
        return Ok(());
    }
    let left_out = if r.over_budget > 0 { format!(", {} left out (storage budget)", r.over_budget) } else { String::new() };
    println!("  {} queued, {} removed{left_out}", r.added, r.removed);
    for e in &r.errors {
        eprintln!("error: {e}");
    }
    Ok(())
}

/// Stay while downloads are queued or running.
async fn wait_for_downloads(core: &patina_core::state::AppState) {
    let mut last = String::new();
    loop {
        let Some(session) = core.session() else { return };
        let account = patina_core::offline::account(&session);
        if !downloads::allowed(&core.settings().player).await {
            return;
        }
        let busy = downloads::list(core)
            .iter()
            .filter(|d| {
                d.server_id == session.server_id
                    && (d.account.is_empty() || d.account == account)
                    && matches!(d.state, downloads::State::Queued | downloads::State::Downloading)
            })
            .count();
        if busy == 0 {
            return;
        }
        let line = format!("  {busy} download(s) in progress");
        if line != last {
            println!("{line}");
            last = line;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

fn describe(rules: &prefs::Rules) -> Vec<String> {
    let json = serde_json::to_value(rules).unwrap_or_default();
    let mut out = Vec::new();
    for (key, label) in [
        ("audioLanguages", "audio languages"),
        ("subtitleLanguages", "subtitle languages"),
        ("subtitles", "subtitles"),
        ("forced", "forced subtitles"),
        ("avoidCommentary", "avoid commentary"),
        ("resolution", "resolution"),
        ("codec", "codec"),
        ("hdr", "hdr"),
    ] {
        match &json[key] {
            serde_json::Value::Null => {}
            serde_json::Value::Array(a) => out.push(format!("{label}: {}", a.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>().join(", "))),
            serde_json::Value::String(v) => out.push(format!("{label}: {v}")),
            v => out.push(format!("{label}: {v}")),
        }
    }
    out
}

fn parsed<T: serde::de::DeserializeOwned>(value: Option<String>) -> Result<Option<T>> {
    value.map(|v| Ok(serde_json::from_value(serde_json::Value::String(v))?)).transpose()
}

async fn prefs_command(core: &AppState, action: Option<PrefsAction>, show: Option<String>, out: Output) -> Result<()> {
    let show = show.as_deref();
    match action {
        None => {
            let view = prefs::view(core, show)?;
            if out.json {
                println!("{}", serde_json::to_string_pretty(&view)?);
                return Ok(());
            }
            let own = if show.is_some() { view.show.as_ref().unwrap_or(&view.profile) } else { &view.profile };
            println!("{}", if show.is_some() { "This show's rules" } else { "Profile rules" });
            let mut lines = describe(own);
            if lines.is_empty() {
                lines.push("nothing set".into());
            }
            for l in lines {
                println!("  {l}");
            }
            if show.is_some() {
                println!("In effect (with the profile's)");
                for l in describe(&view.effective) {
                    println!("  {l}");
                }
            }
        }
        Some(PrefsAction::Clear) => {
            prefs::clear(core, show)?;
            println!("✓ Cleared");
        }
        Some(PrefsAction::Set { audio, subtitle_languages, subtitles, forced, commentary, resolution, codec, hdr }) => {
            let view = prefs::view(core, show)?;
            let mut rules = if show.is_some() { view.show.unwrap_or_default() } else { view.profile };
            let languages = |l: Vec<String>| l.into_iter().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>();
            if let Some(l) = audio {
                rules.audio_languages = Some(languages(l));
            }
            if let Some(l) = subtitle_languages {
                rules.subtitle_languages = Some(languages(l));
            }
            rules.subtitles = parsed(subtitles)?.or(rules.subtitles);
            rules.forced = parsed(forced)?.or(rules.forced);
            rules.avoid_commentary = commentary.map(|c| c == "avoid").or(rules.avoid_commentary);
            rules.resolution = parsed(resolution)?.or(rules.resolution);
            rules.hdr = parsed(hdr)?.or(rules.hdr);
            rules.codec = codec.or(rules.codec);
            let title = match show {
                Some(rk) => core.server()?.metadata(rk, MetadataOptions::default()).await?.map(|m| m.title().to_string()),
                None => None,
            };
            prefs::save(core, show, title.as_deref(), rules)?;
            println!("✓ Saved");
        }
    }
    Ok(())
}

/// `search --all-servers`: one line per title, then a line per server that has it.
async fn search_all_servers(core: &AppState, query: &str, out: Output) -> Result<()> {
    let found = xsearch::search_all(core, query, |_| {}).await;
    if out.json {
        println!("{}", serde_json::to_string_pretty(&found)?);
        return Ok(());
    }
    for group in &found.groups {
        let mut title = group.title.clone();
        if let Some(y) = group.year {
            title.push_str(&format!(" ({y})"));
        }
        let subtitle = group.subtitle.as_ref().map(|s| format!("  {s}")).unwrap_or_default();
        println!("{:<8} {title}{subtitle}", group.kind);
        for copy in &group.copies {
            let versions: Vec<_> = copy.versions.iter().map(|v| v.label.clone()).collect();
            let quality = if versions.is_empty() { String::new() } else { format!("  {}", versions.join(", ")) };
            let here = if copy.current { " (this server)" } else { "" };
            println!("    {}{here}  key {}{quality}", copy.server_name, copy.item.rating_key.clone().unwrap_or_default());
        }
    }
    for s in found.servers.iter().filter(|s| !matches!(s.state, xsearch::ServerState::Done)) {
        eprintln!("{}: {:?}{}", s.name, s.state, s.error.as_ref().map(|e| format!(" ({e})")).unwrap_or_default());
    }
    if found.groups.is_empty() {
        eprintln!("No results");
    }
    Ok(())
}

/// `pick`: random candidates that fit, honouring the same criteria as the app.
async fn pick_something(core: &AppState, args: PickArgs) -> Result<()> {
    let kind = PickKind::parse(&args.kind).ok_or_else(|| anyhow!("--kind is movie, show or any"))?;
    let sections = core.sections();
    let mut ids = Vec::new();
    for wanted in &args.libraries {
        let found = sections
            .iter()
            .find(|d| d.key.as_deref() == Some(wanted.as_str()) || d.title().eq_ignore_ascii_case(wanted))
            .and_then(|d| d.key.clone())
            .ok_or_else(|| anyhow!("no library matches {wanted:?}"))?;
        ids.push(found);
    }
    let query = PickQuery {
        kind,
        unwatched: !args.watched,
        max_minutes: args.max_minutes,
        min_minutes: args.min_minutes,
        genres: args.genres,
        content_ratings: args.content_ratings,
        sections: ids,
        year_min: args.year_from,
        year_max: args.year_to,
        min_rating: args.min_rating,
        count: args.count,
        exclude: args.exclude,
    };
    let picked = pick::pick(core, &query).await?;
    if args.out.json {
        println!("{}", serde_json::to_string_pretty(&picked)?);
        return Ok(());
    }
    let items: Vec<Item> = picked.items.iter().cloned().map(Item::from).collect();
    print_items(&items, args.out)?;
    if items.is_empty() {
        eprintln!("Nothing fits; loosen a filter");
    } else {
        eprintln!("{} of {} that fit{}", items.len(), picked.matches, if picked.wrapped { " (started over)" } else { "" });
    }
    Ok(())
}

/// Report playback until the player closes.
async fn play_until_stopped(cx: &mut Cx) -> Result<()> {
    let mut current: Option<String> = None;
    let mut last_pos = 0;
    loop {
        let event = tokio::select! {
            e = cx.rx.recv() => e,
            _ = tokio::signal::ctrl_c() => {
                // Stop mpv too, or it keeps playing after the command exits.
                player::shutdown(&cx.core);
                println!();
                println!("  stopped at {}", format::clock_ms(last_pos));
                return Ok(());
            }
        };
        match event {
            Some(CoreEvent::PlaybackFailure(Some(f))) => {
                if let Some(detail) = &f.detail {
                    eprintln!("  mpv: {detail}");
                }
                bail!("playback failed: {}", f.reason);
            }
            Some(CoreEvent::NowPlaying(Some(np))) => {
                last_pos = np.position_ms;
                let title = Item::from(np.item.clone()).full_title();
                if current.as_deref() != Some(title.as_str()) {
                    println!("▶ {title}");
                    current = Some(title);
                }
            }
            Some(CoreEvent::NowPlaying(None)) => {
                if current.is_none() {
                    bail!("playback did not start");
                }
                println!("  stopped at {}", format::clock_ms(last_pos));
                return Ok(());
            }
            Some(_) => {}
            None => return Ok(()),
        }
    }
}
