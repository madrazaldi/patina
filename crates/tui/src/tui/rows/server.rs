//! Rows for the server tools: overview, statistics, maintenance, libraries, settings and people.

#[allow(unused_imports)]
use super::*;

// ---- server tools ----------------------------------------------------------------

pub(super) fn op(id: &str, title: &str, op: ServerOp, text: &str) -> Item {
    Row::new(id, Act::Server(op)).glyph("›", Tone::Accent).text(text).item(title)
}

pub fn overview(o: &Overview) -> Vec<Item> {
    let mut out = vec![
        heading("Resources"),
        info("Host CPU", pct(o.host_cpu)),
        info("Plex CPU", pct(o.plex_cpu)),
        info("Host memory", pct(o.host_memory)),
        info("Plex memory", pct(o.plex_memory)),
        heading("Server"),
        info("Version", o.version.clone().unwrap_or("—".into())),
        info("Platform", o.platform.clone().unwrap_or("—".into())),
        info("Owner", o.owner.clone().unwrap_or("—".into())),
        info("Plex Pass", if o.plex_pass { "Active" } else { "No" }),
        info("Connected via", o.connected_via.clone()),
        info("Machine ID", o.machine_identifier.clone().unwrap_or("—".into())),
        info("Transcoder", if o.transcoder { "Available" } else { "—" }),
        heading("Updates"),
    ];
    match &o.release {
        Some(r) => {
            let notes = r.added.clone().unwrap_or_default();
            out.push(Row::new("release", Act::Info).glyph("↑", Tone::Accent).text(notes).item(format!("Version {} is available", r.version.as_deref().unwrap_or("?"))));
            if o.can_install {
                out.push(op("install", "Install now", ServerOp::InstallUpdate, "The server restarts to install the update."));
                out.push(op("tonight", "Install tonight", ServerOp::UpdateTonight, "Installs during the maintenance window."));
            } else if let Some(url) = &r.download_url {
                out.push(Row::new("download-update", Act::OpenUrl(url.clone())).glyph("›", Tone::Accent).text(url.clone()).item("Download the update"));
            }
        }
        None => out.push(Row::new("uptodate", Act::Info).glyph("✓", Tone::Good).item("The server is up to date")),
    }
    out.push(op("check", "Check for updates now", ServerOp::CheckUpdates, ""));
    out
}

pub(super) fn hours(secs: i64) -> String {
    let h = secs as f64 / 3600.0;
    if h < 10.0 { format!("{h:.1}") } else { format!("{:.0}", h.round()) }
}

/// Streaming statistics, with bandwidth per time bucket as a bar chart.
pub fn stats(s: &Stats, month: bool) -> Vec<Item> {
    let period = if month { "in the last 30 days" } else { "in the last 24 hours" };
    if s.bandwidth.is_empty() && s.plays == 0 {
        return vec![Row::new("nothing", Act::Info).item(format!("Nothing was streamed {period}"))];
    }
    let total: i64 = s.bandwidth.iter().map(|b| b.lan + b.wan).sum();
    let mut out = vec![
        heading("Totals"),
        info("Data sent", format::bytes(total)),
        info("Plays", s.plays.to_string()),
        info("Hours played", hours(s.play_seconds)),
    ];
    if !s.bandwidth.is_empty() {
        // Stacked like the GUI's chart: remote first, local network after it.
        let (wan, lan): (i64, i64) = s.bandwidth.iter().fold((0, 0), |(w, l), b| (w + b.wan, l + b.lan));
        out.push(heading("Bandwidth"));
        for (glyph, label, v) in [("▇", "Remote", wan), ("░", "Local network", lan)] {
            let row = Row::new(format!("info:{label}"), Act::Info).glyph(glyph, Tone::Dim).note(format::bytes(v)).kv(label, format::bytes(v));
            out.push(row.item(label));
        }
        let max = s.bandwidth.iter().map(|b| b.lan + b.wan).max().unwrap_or(1).max(1);
        // Width in cells of a share of the widest bucket; anything non-zero gets at least one.
        let cells = |v: i64| if v > 0 { ((v * 20 / max) as usize).max(1) } else { 0 };
        for b in &s.bandwidth {
            use chrono::{Local, TimeZone};
            let at = Local.timestamp_opt(b.at, 0).single();
            let label = at.map(|d| d.format(if month { "%b %-d" } else { "%H:%M" }).to_string()).unwrap_or_default();
            let bar = format!("{label:>6}  {}{}", "▇".repeat(cells(b.wan)), "░".repeat(cells(b.lan)));
            let row = Row::new(format!("bw:{}", b.at), Act::Info)
                .note(format::bytes(b.lan + b.wan))
                .kv("Remote", format::bytes(b.wan))
                .kv("Local network", format::bytes(b.lan));
            out.push(row.item(bar));
        }
    }
    for (title, list, empty) in [("Top users", &s.accounts, "No data sent to users"), ("Top devices", &s.devices, "No data sent to devices")] {
        out.push(heading(title));
        if list.is_empty() {
            out.push(Row::new(format!("{title}:none"), Act::Info).item(empty));
        }
        for u in list {
            out.push(Row::new(format!("{title}:{}", u.name), Act::Info).note(format::bytes(u.bytes)).item(&u.name));
        }
    }
    out
}

/// Database jobs to run now, the butler's schedule and tasks, then diagnostics.
pub fn maintenance(m: &Maintenance) -> Vec<Item> {
    let mut out = vec![
        heading("Database"),
        op("bundles", "Clean bundles", ServerOp::CleanBundles, "Delete metadata bundles for media that no longer exists."),
        op("optimize", "Optimize database", ServerOp::OptimizeDatabase, "Compact and re-index the library database."),
        heading("Scheduled tasks"),
    ];
    // The maintenance window and other butler settings.
    out.extend(m.schedule.iter().map(|p| pref(p.clone(), None)));
    for t in &m.tasks {
        let name = t.task.name.clone().unwrap_or_default();
        let on = t.pref.as_ref().map_or(t.task.enabled, |p| p.value == "true" || p.value == "1");
        let every = match t.task.interval {
            Some(1) => "daily".to_string(),
            Some(d) if d > 0 => format!("every {d} days"),
            _ => String::new(),
        };
        let row = Row::new(format!("butler:{name}"), Act::Butler { name: name.clone(), pref: t.pref.clone().map(Box::new) })
            .glyph("◷", if on { Tone::Accent } else { Tone::Dim })
            .note(if on { every.clone() } else { "off".into() })
            .kv("Name", name.clone())
            .kv("Schedule", if on { "on" } else { "off" })
            .kv("Runs", every)
            .text(t.task.description.clone().unwrap_or_default());
        out.push(row.item(t.task.title.clone().unwrap_or(name)));
    }
    out.extend([
        op("start-all", "Start all tasks", ServerOp::ButlerStartAll, "Run every scheduled task now."),
        op("stop-all", "Stop all tasks", ServerOp::ButlerStopAll, ""),
        heading("Diagnostics"),
        op("logs", "Download logs", ServerOp::SaveLogs, "Server logs as a zip, for troubleshooting or a support request. Saved to your Downloads folder."),
        op("database", "Download database backup", ServerOp::SaveDatabase, "A copy of the library database. Large libraries take a while. Saved to your Downloads folder."),
    ]);
    out
}

/// The server's libraries with their scan state, then library-wide actions.
pub fn libraries(sections: &[Item], activities: &[ServerActivity]) -> Vec<Item> {
    let mut out = Vec::new();
    for s in sections {
        let Some(d) = s.dir.clone() else { continue };
        let id = d.key.clone().unwrap_or_default();
        let task = activities.iter().find(|a| a.section_id.as_deref() == Some(id.as_str()));
        let note = match task {
            Some(t) => format!("scanning {}%", t.progress.max(0)),
            None if d.refreshing => "scanning".into(),
            None => d.scanned_at.map(|t| format!("scanned {}", format::relative(t))).unwrap_or_default(),
        };
        let folders: Vec<String> = d.location.iter().filter_map(|l| l.path.clone()).collect();
        let row = Row::new(format!("lib:{id}"), Act::Library(Box::new(d.clone())))
            .glyph("▢", if task.is_some() || d.refreshing { Tone::Accent } else { Tone::Dim })
            .note(note)
            .kv("Type", d.kind.clone().unwrap_or_default())
            .kv("Agent", d.agent.clone().unwrap_or_default())
            .kv("Scanner", d.scanner.clone().unwrap_or_default())
            .kv("Language", d.language.clone().unwrap_or_default())
            .kv("Folders", folders.join(", "))
            .text(task.map(|t| format!("{} · {}%", t.subtitle.clone().unwrap_or(t.title.clone()), t.progress)).unwrap_or_default());
        let mut it = row.item(d.title());
        it.link = Some(Box::new(Link { source: Source::LibraryPrefs(id), items: Vec::new() }));
        out.push(it);
    }
    if out.is_empty() {
        out.push(Row::new("nolibs", Act::Info).item("This server has no libraries yet"));
    }
    out.push(heading("All libraries"));
    out.push(op("add", "Add library…", ServerOp::AddLibrary, "A new library: its type, name, folders, agent and scanner."));
    out.push(op("scan-all", "Scan all libraries", ServerOp::ScanAll, ""));
    out.push(op("reload", "Reload the list", ServerOp::ReloadSections, ""));
    out
}

/// Settings of the server or a library; `/` searches them.
/// A library's settings.
pub fn prefs(list: Vec<Pref>, section: Option<&str>) -> Vec<Item> {
    list.into_iter().map(|p| pref(p, section)).collect()
}

/// The server's settings under a heading per group.
pub fn server_settings(groups: Vec<PrefGroup>) -> Vec<Item> {
    let mut out = Vec::new();
    for g in groups {
        out.push(heading(&g.label));
        out.extend(g.prefs.into_iter().map(|p| pref(p, None)));
    }
    out
}

pub(super) fn pref(p: Pref, section: Option<&str>) -> Item {
    let on = |v: &str| v == "true" || v == "1";
    let shown = if p.kind == "bool" {
        switch(on(&p.value)).to_string()
    } else {
        p.options.iter().find(|(v, _)| *v == p.value).map_or(p.value.clone(), |(_, l)| l.clone())
    };
    let row = Row::new(format!("pref:{}", p.id), Act::Pref { pref: Box::new(p.clone()), section: section.map(str::to_string) })
        .glyph(if p.advanced { "◦" } else { "•" }, Tone::Dim)
        .note(shown.clone())
        .kv("Setting", p.id.clone())
        .kv("Value", shown)
        .kv("Type", p.kind.clone())
        .kv("", if p.advanced { "advanced" } else { "" })
        .text(p.summary.clone().unwrap_or_default());
    let label = if p.label.is_empty() { p.id.clone() } else { p.label.clone() };
    row.item(label)
}

pub fn people(d: &UsersDevices) -> Vec<Item> {
    let mut out = vec![heading("Accounts")];
    for a in d.accounts.iter().filter(|a| a.id.unwrap_or(0) > 0) {
        let row = Row::new(format!("acct:{}", a.id.unwrap_or(0)), Act::Info)
            .glyph("☺", Tone::Dim)
            .kv("Audio", a.default_audio_language.clone().unwrap_or("auto".into()))
            .kv("Subtitles", a.default_subtitle_language.clone().unwrap_or("auto".into()));
        out.push(row.item(a.name.clone().unwrap_or_default()));
    }
    out.push(heading("Friends & shared users"));
    if d.friends.is_empty() {
        out.push(Row::new("nofriends", Act::Info).item("This server isn't shared with anyone"));
    }
    for (i, f) in d.friends.iter().enumerate() {
        let name = f.title.clone().or(f.username.clone()).or(f.email.clone()).unwrap_or("User".into());
        let tags: Vec<&str> = [f.home.then_some("Home"), f.restricted.then_some("Restricted"), f.status.as_deref().filter(|s| *s != "accepted")]
            .into_iter()
            .flatten()
            .collect();
        let row = Row::new(format!("friend:{}", f.id.unwrap_or(i as i64)), Act::Info)
            .glyph("☺", Tone::Dim)
            .note(tags.join(" · "))
            .kv("Username", f.username.clone().filter(|u| *u != name).unwrap_or_default())
            .kv("Email", f.email.clone().unwrap_or_default());
        out.push(row.item(name));
    }
    out.push(heading("Players on the network"));
    if d.clients.is_empty() {
        out.push(Row::new("noclients", Act::Info).item("No players are advertising on the local network"));
    }
    for (i, c) in d.clients.iter().enumerate() {
        let row = Row::new(format!("client:{}", c.machine_identifier.clone().unwrap_or(i.to_string())), Act::Info)
            .glyph("▭", Tone::Dim)
            .note(c.product.clone().unwrap_or_default())
            .kv("Address", c.address.clone().unwrap_or_default())
            .kv("Version", c.version.clone().unwrap_or_default());
        out.push(row.item(c.name.clone().unwrap_or_default()));
    }
    out.push(heading("Devices that have connected"));
    for (i, dev) in d.devices.iter().rev().enumerate() {
        let row = Row::new(format!("dev:{}", dev.id.unwrap_or(i as i64)), Act::Info)
            .glyph("▭", Tone::Dim)
            .note(dev.platform.clone().unwrap_or_default())
            .kv("First seen", dev.created_at.map(format::date).unwrap_or_default());
        out.push(row.item(dev.name.clone().unwrap_or_default()));
    }
    out
}
