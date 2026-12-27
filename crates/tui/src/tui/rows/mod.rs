//! Rows of the tool screens (downloads, Live TV, activity, server tools,
//! settings): what each shows and what enter, `x` and the menu do with it.

use patina_core::config::{ACCENTS, QUALITIES, Settings};
use patina_core::downloads::{Download, State};
use patina_core::livetv::{Channel, Program, Recordings};
use patina_core::ops::server::{Maintenance, Overview, Pref, PrefGroup, Stats, Tasks, UsersDevices};
use patina_core::smart::{self, PolicyView};
use patina_core::state::{ServerActivity, SessionView};
use patina_plex::Directory;

use crate::tui::auto::{AutoField, AutoPrefs, FIELDS, describe};
use crate::tui::source::{Link, Source};
use crate::format;
use crate::item::Item;

mod live;
mod screen;
mod server;

pub use live::*;
pub use screen::*;
pub use server::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tone {
    #[default]
    Normal,
    Accent,
    Dim,
    Error,
    Good,
}

#[derive(Debug, Clone)]
pub struct Row {
    /// Stable identity, so the cursor stays put across reloads.
    pub id: String,
    pub glyph: &'static str,
    pub tone: Tone,
    /// Right-aligned note.
    pub note: String,
    /// Label/value pairs for the details panel.
    pub detail: Vec<(String, String)>,
    pub text: Option<String>,
    pub act: Act,
}

#[derive(Debug, Clone)]
pub enum Act {
    /// What the core offers for a row of one of its screens; enter does the first.
    Do(Vec<patina_core::screens::Action>),
    /// A setting every front end shows the same way.
    Field(Box<patina_core::form::Field>),
    Info,
    Heading,
    Download(Box<Download>),
    Channel(Box<Channel>),
    Program { program: Box<Program> },
    Rule(String),
    Activity { uuid: String, cancellable: bool },
    Transcode(String),
    /// Load older history.
    MoreHistory,
    /// A scheduled task, with the setting that switches its scheduled runs.
    Butler { name: String, pref: Option<Box<Pref>> },
    Server(ServerOp),
    OpenUrl(String),
    Library(Box<Directory>),
    Pref { pref: Box<Pref>, section: Option<String> },
    Setting(SettingKey),
    Account(AccountOp),
    /// A rule of the profile's automatic playback preferences.
    Auto(AutoField),
    /// A show with automatic playback preferences of its own.
    AutoShow { rating_key: String, title: String },
    /// Clear every automatic playback rule of the profile.
    AutoClear,
    /// A smart download policy.
    Policy(Box<PolicyView>),
    /// The storage budget for downloads.
    Budget,
    /// Bring downloads in line with the smart download policies now.
    SmartRun,
    /// A criterion (or the pick button) of the "Pick something to watch" screen.
    Pick(PickField),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickField {
    Roll,
    Kind,
    Unwatched,
    Length,
    Genres,
    Ratings,
    Years,
    MinRating,
    Library,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerOp {
    CheckUpdates,
    InstallUpdate,
    UpdateTonight,
    ScanAll,
    ReloadSections,
    AddLibrary,
    CleanBundles,
    OptimizeDatabase,
    SaveLogs,
    SaveDatabase,
    ButlerStartAll,
    ButlerStopAll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountOp {
    SwitchServer,
    SwitchUser,
    SignOut,
    /// Leave a direct connection for the plex.tv sign-in.
    SignIn,
    Reconnect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKey {
    MpvPath,
    MpvConfig,
    ExtraArgs,
    Quality,
    Continuous,
    SyncStreams,
    SkipIntro,
    SkipCredits,
    SkipKey,
    WatchedThreshold,
    MediaControls,
    Discord,
    DiscordAppId,
    DownloadsDir,
    Inspector,
    WatchStatus,
    LibraryCounts,
    HideWatched,
    Accent,
}

pub const THRESHOLDS: [f64; 4] = [0.8, 0.85, 0.9, 0.95];

impl SettingKey {
    /// Choices of a setting with a fixed list, as (value, label).
    pub fn choices(self) -> Vec<(String, String)> {
        match self {
            SettingKey::Quality => QUALITIES.iter().map(|q| (q.id.to_string(), q.label.to_string())).collect(),
            SettingKey::WatchedThreshold => THRESHOLDS.iter().map(|t| (t.to_string(), format!("{:.0}%", t * 100.0))).collect(),
            SettingKey::Accent => std::iter::once((String::new(), "Terminal default".to_string()))
                .chain(ACCENTS.iter().map(|a| (a.id.to_string(), a.label.to_string())))
                .collect(),
            _ => Vec::new(),
        }
    }

    pub fn is_text(self) -> bool {
        matches!(self, SettingKey::MpvPath | SettingKey::ExtraArgs | SettingKey::SkipKey | SettingKey::DiscordAppId | SettingKey::DownloadsDir)
    }

    /// The setting's value as edited (text or choice value).
    pub fn value(self, s: &Settings) -> String {
        let p = &s.player;
        match self {
            SettingKey::MpvPath => p.mpv_path.clone(),
            SettingKey::ExtraArgs => p.extra_args.clone(),
            SettingKey::Quality => p.quality.clone(),
            SettingKey::SkipKey => p.skip_key.clone(),
            SettingKey::WatchedThreshold => p.watched_threshold.to_string(),
            SettingKey::DiscordAppId => p.discord_app_id.clone(),
            SettingKey::DownloadsDir => p.downloads_dir.clone(),
            SettingKey::Accent => s.tui.accent.clone(),
            _ => String::new(),
        }
    }

    /// Store a text or choice value.
    pub fn set(self, s: &mut Settings, v: &str) {
        let p = &mut s.player;
        match self {
            SettingKey::MpvPath => p.mpv_path = v.trim().into(),
            SettingKey::ExtraArgs => p.extra_args = v.trim().into(),
            SettingKey::Quality => p.quality = v.into(),
            SettingKey::SkipKey => p.skip_key = if v.trim().is_empty() { "TAB".into() } else { v.trim().into() },
            SettingKey::WatchedThreshold => p.watched_threshold = v.parse().unwrap_or(p.watched_threshold),
            SettingKey::DiscordAppId => p.discord_app_id = v.trim().into(),
            SettingKey::DownloadsDir => p.downloads_dir = v.trim().into(),
            SettingKey::Accent => s.tui.accent = v.into(),
            _ => {}
        }
    }

    /// Flip a switch; `None` for settings that aren't one.
    pub fn toggle(self, s: &mut Settings) -> Option<bool> {
        let flag = match self {
            SettingKey::Continuous => &mut s.player.continuous,
            SettingKey::SyncStreams => &mut s.player.sync_streams,
            SettingKey::SkipIntro => &mut s.player.auto_skip_intro,
            SettingKey::SkipCredits => &mut s.player.auto_skip_credits,
            SettingKey::MediaControls => &mut s.player.media_controls,
            SettingKey::Discord => &mut s.player.discord,
            SettingKey::Inspector => &mut s.tui.show_inspector,
            SettingKey::WatchStatus => &mut s.tui.show_watch_status,
            SettingKey::LibraryCounts => &mut s.tui.show_library_counts,
            SettingKey::HideWatched => &mut s.tui.hide_watched,
            _ => return None,
        };
        *flag = !*flag;
        Some(*flag)
    }
}

impl Row {
    pub fn new(id: impl Into<String>, act: Act) -> Self {
        Self { id: id.into(), glyph: "·", tone: Tone::Dim, note: String::new(), detail: Vec::new(), text: None, act }
    }

    pub fn glyph(mut self, glyph: &'static str, tone: Tone) -> Self {
        self.glyph = glyph;
        self.tone = tone;
        self
    }

    pub fn note(mut self, note: impl Into<String>) -> Self {
        self.note = note.into();
        self
    }

    pub fn kv(mut self, k: &str, v: impl Into<String>) -> Self {
        let v = v.into();
        if !v.is_empty() {
            self.detail.push((k.into(), v));
        }
        self
    }

    pub fn text(mut self, t: impl Into<String>) -> Self {
        let t = t.into();
        self.text = Some(t).filter(|t| !t.is_empty());
        self
    }

    pub fn item(self, title: impl Into<String>) -> Item {
        Item::row(&title.into(), self)
    }
}

pub fn heading(title: &str) -> Item {
    Row::new(format!("heading:{title}"), Act::Heading).glyph(" ", Tone::Dim).item(title)
}

fn info(label: &str, value: impl Into<String>) -> Item {
    let value = value.into();
    Row::new(format!("info:{label}"), Act::Info).note(value.clone()).kv(label, value).item(label)
}

fn switch(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

fn pct(n: f64) -> String {
    format!("{n:.0}%")
}

// ---- downloads -------------------------------------------------------------

/// The group a download is listed under, as the GUI's Downloads page groups them.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub struct DownloadGroup {
    rank: u8,
    title: String,
    kind: String,
    server: String,
    account: String,
}

/// A playback group never crosses a media kind, server or profile boundary.
pub fn download_group(d: &Download) -> DownloadGroup {
    let (rank, title) = match d.item.kind() {
        "episode" | "track" => (1, d.item.grandparent_title.clone().unwrap_or_else(|| "Unknown".into())),
        "movie" => (0, "Movies".into()),
        _ => (2, "Other".into()),
    };
    DownloadGroup { rank, title, kind: d.item.kind().into(), server: d.server_id.clone(), account: d.account.clone() }
}

fn download_order(d: &Download) -> (DownloadGroup, String, i64, i64) {
    let group = download_group(d);
    let m = &d.item;
    let title = m.title_sort.clone().unwrap_or_else(|| m.title().to_string());
    match m.kind() {
        "episode" => (group, String::new(), m.parent_index.unwrap_or(0), m.index.unwrap_or(0)),
        "track" => (group, m.parent_title.clone().unwrap_or_default(), m.parent_index.unwrap_or(0), m.index.unwrap_or(0)),
        _ => (group, title, 0, 0),
    }
}

/// Downloads grouped (movies, then shows and artists by name, then the rest), each with its state.
pub fn downloads(list: &[Download]) -> Vec<Item> {
    let mut list: Vec<&Download> = list.iter().collect();
    list.sort_by_key(|d| download_order(d));
    let mut out = Vec::new();
    let mut last = None;
    for d in list {
        let group = download_group(d);
        if last.as_ref() != Some(&group) {
            out.push(heading(&group.title));
            last = Some(group);
        }
        let m = &d.item;
        let title = match m.kind() {
            "episode" => format!("{} · {}", m.episode_code(), m.title()),
            "track" => format!("{} · {}", m.parent_title.as_deref().unwrap_or(""), m.title()),
            _ => Item::from(m.clone()).full_title(),
        };
        let pct = if d.size > 0 { (d.received * 100 / d.size).min(100) } else { 0 };
        let (glyph, tone, note) = match d.state {
            State::Done => ("✓", Tone::Dim, format::bytes(d.size)),
            State::Downloading => ("↓", Tone::Accent, format!("{pct}%")),
            State::Queued => ("…", Tone::Dim, "queued".into()),
            State::Paused => ("Ⅱ", Tone::Dim, "paused".into()),
            State::Failed => ("!", Tone::Error, "failed".into()),
        };
        let size = match d.state {
            State::Downloading => format!("{} of {}", format::bytes(d.received), format::bytes(d.size)),
            _ if d.size > 0 => format::bytes(d.size),
            _ => String::new(),
        };
        let state = match d.state {
            State::Done => "Downloaded".to_string(),
            State::Downloading => format!("Downloading · {pct}%"),
            State::Queued => "Waiting".into(),
            State::Paused => "Paused".into(),
            State::Failed => "Failed".into(),
        };
        let row = Row::new(d.id.clone(), Act::Download(Box::new(d.clone())))
            .glyph(glyph, tone)
            .note(note)
            .kv("State", state)
            .kv("Size", size)
            .kv("Server", d.server_name.clone())
            .kv("Added", format::date(d.added_at))
            .kv("File", d.file.clone().unwrap_or_default())
            .text(d.error.clone().unwrap_or_default());
        out.push(row.item(title));
    }
    out
}

/// The smart download policies and the storage budget, above the downloads.
pub fn smart_downloads(o: &smart::Overview) -> Vec<Item> {
    let mut out = vec![heading("Smart downloads")];
    if o.policies.is_empty() {
        out.push(
            Row::new("smart:none", Act::Info)
                .text("Choose “Keep next unwatched downloaded…” in the menu of a show, season or playlist.")
                .item("No policies yet"),
        );
    }
    for p in &o.policies {
        let policy = &p.policy;
        let on = p.active && policy.enabled;
        let note = match (policy.enabled, p.active) {
            (false, _) => "paused".to_string(),
            (_, false) => "other server".to_string(),
            _ => format!("keep {} · {} on disk", policy.keep, p.downloads),
        };
        let row = Row::new(format!("smart:{}", policy.id), Act::Policy(Box::new(p.clone())))
            .glyph(if on { "⟳" } else { "Ⅱ" }, if on { Tone::Accent } else { Tone::Dim })
            .note(note)
            .kv("Keeps", format!("the next {} unwatched", policy.keep))
            .kv("Kind", policy.target.label())
            .kv("Server", policy.server_name.clone())
            .kv("Remove watched", if policy.delete_watched { "yes" } else { "no" })
            .kv("Downloaded", if p.downloads > 0 { format!("{} · {}", p.downloads, format::bytes(p.bytes)) } else { String::new() })
            .text(if p.active { "" } else { "Belongs to another account or server; it works again when you switch to it." });
        out.push(row.item(policy.title.clone()));
    }
    let budget = o.budget.map_or("no limit".to_string(), |b| format::bytes(b as i64));
    out.push(
        Row::new("smart:budget", Act::Budget)
            .glyph("•", Tone::Dim)
            .note(budget.clone())
            .kv("Budget", budget)
            .kv("Used", format::bytes(o.used as i64))
            .text("Smart downloads stop adding when all downloads together would use more than this.")
            .item("Storage budget"),
    );
    if o.policies.iter().any(|p| p.active) {
        out.push(Row::new("smart:run", Act::SmartRun).glyph("›", Tone::Accent).text("Fetch and remove downloads to match the policies now.").item("Check now"));
    }
    out
}

// ---- settings ---------------------------------------------------------------------

/// One rule of automatic playback preferences; `unset` says what no value means.
pub fn auto_row(f: AutoField, rules: &patina_core::prefs::Rules, unset: &str) -> Item {
    let label = f.label(rules, unset);
    let tone = if f.value(rules).is_empty() { Tone::Dim } else { Tone::Accent };
    Row::new(format!("auto:{}", f.id()), Act::Auto(f)).glyph("•", tone).note(label.clone()).kv("Value", label).text(f.help()).item(f.title())
}

/// The Settings screen: player settings (shared with the GUI), the terminal
/// client's own, the account and where things are saved.
pub fn settings(s: &Settings, probe: Option<&Result<String, String>>, session: Option<&SessionView>, offline: bool, auto: Option<&AutoPrefs>, shared: Vec<patina_core::form::Group>) -> Vec<Item> {
    let p = &s.player;
    let set = |key: SettingKey, title: &str, value: String, text: &str| {
        let tone = if value == "on" { Tone::Accent } else { Tone::Dim };
        Row::new(format!("set:{key:?}"), Act::Setting(key)).glyph("•", tone).note(value.clone()).kv("Value", value).text(text).item(title)
    };
    let flag = |key: SettingKey, title: &str, on: bool, text: &str| set(key, title, switch(on).into(), text);
    let or = |v: &str, empty: &str| if v.trim().is_empty() { empty.to_string() } else { v.to_string() };
    let probe_text = match probe {
        None => "Checking…".to_string(),
        Some(Ok(t)) => t.clone(),
        Some(Err(e)) => e.clone(),
    };
    let mut mpv = set(SettingKey::MpvPath, "mpv executable", or(&p.mpv_path, "auto-detect"), "Everything plays in mpv, with your mpv configuration, scripts and key bindings. Enter a path, or leave it empty to auto-detect.");
    if let Some(r) = mpv.row.as_mut() {
        r.detail.push(("mpv".into(), probe_text));
        if let Some(Err(_)) = probe {
            r.tone = Tone::Error;
        }
    }
    let mpv_dir = patina_core::config::mpv_config_dir();
    let conf = if mpv_dir.join("mpv.conf").exists() { " (mpv.conf found)" } else { "" };
    let quality = p.quality().label.to_string();
    let accent = ACCENTS.iter().find(|a| a.id == s.tui.accent).map_or("terminal default".to_string(), |a| a.label.to_string());
    let mut out = vec![
        heading("Player"),
        mpv,
        Row::new("set:mpvconfig", Act::Setting(SettingKey::MpvConfig)).glyph("›", Tone::Accent).kv("Folder", format!("{}{conf}", mpv_dir.display())).text("Enter opens mpv's configuration folder.").item("mpv configuration"),
        set(SettingKey::ExtraArgs, "Extra mpv arguments", or(&p.extra_args, "none"), "Appended to the command line, e.g. --fs --profile=hq. Your mpv.conf is always loaded."),
        set(SettingKey::Quality, "Streaming quality", quality, "Original plays the file directly. Lower qualities ask the server to transcode, which helps on slow connections."),
        flag(SettingKey::Continuous, "Autoplay next episode", p.continuous, "Queue the following episodes when you play one."),
        flag(SettingKey::SyncStreams, "Sync audio & subtitle tracks", p.sync_streams, "Start with the tracks selected in Plex, and remember tracks you switch to in mpv."),
        flag(SettingKey::SkipIntro, "Skip intros automatically", p.auto_skip_intro, "Uses Plex intro markers. Otherwise press the skip key when prompted."),
        flag(SettingKey::SkipCredits, "Skip credits automatically", p.auto_skip_credits, "Jumps past credits, or straight to the next episode."),
        set(SettingKey::SkipKey, "Skip key", p.skip_key.clone(), "mpv key name that skips an intro or credits. It is bound only while Patina controls mpv."),
        set(SettingKey::WatchedThreshold, "Mark as watched after", format!("{:.0}%", p.watched_threshold * 100.0), "How much of an item must play before it counts as watched."),
        flag(
            SettingKey::MediaControls,
            "System media controls",
            p.media_controls,
            "Let mpv show what's playing in the OS media controls (Now Playing, MPRIS) and answer media keys and headphone buttons.",
        ),
        flag(SettingKey::Discord, "Discord Rich Presence", p.discord, "Show what you're watching or listening to on your Discord profile."),
    ];
    if p.discord {
        out.push(set(
            SettingKey::DiscordAppId,
            "Discord application ID",
            or(&p.discord_app_id, "not set"),
            "Create an application at discord.com/developers and paste its ID here. Its name is what Discord shows, e.g. “Patina”.",
        ));
    }
    out.push(set(
        SettingKey::DownloadsDir,
        "Downloads folder",
        or(&p.downloads_dir, "default"),
        &format!("Where movies, episodes and music you download for offline viewing are saved. Now: {}", p.downloads_dir().display()),
    ));
    if let Some(auto) = auto {
        out.push(heading("Automatic playback"));
        for f in FIELDS {
            out.push(auto_row(f, &auto.profile, "not set"));
        }
        if !auto.profile.is_empty() {
            out.push(Row::new("auto:clear", Act::AutoClear).glyph("›", Tone::Accent).text("Remove every rule of this profile. Shows keep their own.").item("Clear all rules…"));
        }
        if !auto.shows.is_empty() {
            out.push(heading("Shows with their own preferences"));
            for s in &auto.shows {
                let row = Row::new(format!("auto:show:{}", s.rating_key), Act::AutoShow { rating_key: s.rating_key.clone(), title: s.title.clone() })
                    .glyph("›", Tone::Accent)
                    .note(describe(&s.rules))
                    .text("Enter edits; x clears this show's preferences.");
                out.push(row.item(s.title.clone()));
            }
        }
    }
    for g in shared {
        out.push(heading(&g.title));
        out.extend(g.fields.into_iter().map(field));
    }
    out.extend([
        heading("Terminal"),
        flag(SettingKey::Inspector, "Details panel", s.tui.show_inspector, "Show the details panel next to the columns (i toggles it for now)."),
        flag(SettingKey::WatchStatus, "Watch status marks", s.tui.show_watch_status, "● unwatched, ◐ in progress, and dimmed watched titles."),
        flag(SettingKey::LibraryCounts, "Library sizes", s.tui.show_library_counts, "Item counts next to each library."),
        flag(SettingKey::HideWatched, "Hide watched items", s.tui.hide_watched, "New columns start with watched items hidden (H toggles a column)."),
        set(SettingKey::Accent, "Accent", accent, "Used sparingly: focus, progress and watched marks."),
        heading("Account"),
    ]);
    let account = |op: AccountOp, id: &str, title: &str, text: &str| Row::new(id, Act::Account(op)).glyph("›", Tone::Accent).text(text).item(title);
    match session {
        Some(sv) => {
            let user = sv.user.as_ref();
            let who = user.map_or("Direct server connection".to_string(), |u| u.name.clone());
            let mut row = Row::new("acct:user", Act::Info).glyph("☺", Tone::Accent);
            if let Some(u) = user {
                row = row.note(if u.plex_pass { "Plex Pass" } else { "" }).kv("Email", u.email.clone().unwrap_or_default());
            } else {
                row = row.text("Not signed in to plex.tv.");
            }
            out.push(row.item(who));
            let server_note = if sv.owned { "owner" } else { "shared" };
            let servers = sv.servers.len();
            let srv = Row::new("acct:server", Act::Account(AccountOp::SwitchServer))
                .glyph("▣", Tone::Accent)
                .note(if servers > 1 { format!("{servers} servers") } else { server_note.to_string() })
                .kv("Address", sv.base_url.clone())
                .kv("Access", server_note)
                .text(if servers > 1 { "Enter switches to another server of this account." } else { "" });
            out.push(srv.item(format!("Server: {}", sv.server_name)));
            if sv.has_tv {
                out.push(account(AccountOp::SwitchUser, "acct:switch-user", "Switch Plex Home user…", "Switch to another member of your Plex Home."));
                out.push(account(AccountOp::SignOut, "acct:signout", "Sign out", "Sign out of Patina on this device (the desktop app shares the sign-in)."));
            } else {
                out.push(account(AccountOp::SignIn, "acct:signin", "Sign in with Plex", "Leave this direct connection and sign in with a plex.tv account."));
            }
        }
        None => {
            out.push(Row::new("acct:none", Act::Info).glyph("!", Tone::Error).item(if offline { "Offline" } else { "Not connected" }));
            out.push(account(AccountOp::Reconnect, "acct:reconnect", "Connect again", "Try the saved server again."));
            out.push(account(AccountOp::SignOut, "acct:signout", "Sign out", ""));
        }
    }
    out.extend([
        heading("About"),
        info("Version", format!("Patina {}", patina_core::config::VERSION)),
        info("Settings file", patina_core::config::config_dir().join("config.toml").display().to_string()),
    ]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use patina_plex::Metadata;

    fn dl(id: &str, kind: &str, show: &str, s: i64, e: i64, state: State) -> Download {
        Download {
            id: id.into(),
            server_id: "srv".into(),
            server_name: "Mock".into(),
            item: Metadata {
                kind: Some(kind.into()),
                title: Some(id.into()),
                grandparent_title: Some(show.into()).filter(|s: &String| !s.is_empty()),
                parent_index: Some(s),
                index: Some(e),
                ..Default::default()
            },
            file: None,
            poster: None,
            size: 100,
            received: 40,
            state,
            error: None,
            added_at: 0,
            account: String::new(), validator: None, source_key: None, policy: None,
            ..Default::default()
        }
    }

    #[test]
    fn downloads_group_like_the_gui() {
        let list = [
            dl("e2", "episode", "Show", 1, 2, State::Done),
            dl("m", "movie", "", 0, 0, State::Downloading),
            dl("e1", "episode", "Show", 1, 1, State::Failed),
        ];
        let rows = downloads(&list);
        let titles: Vec<&str> = rows.iter().map(|i| i.title()).collect();
        assert_eq!(titles, ["Movies", "m", "Show", "S01E01 · e1", "S01E02 · e2"]);
        assert_eq!(rows[1].row.as_ref().unwrap().note, "40%");
        assert_eq!(rows[3].row.as_ref().unwrap().note, "failed");
    }

    #[test]
    fn playback_groups_separate_accounts_servers_and_media_kinds() {
        let mut alice = dl("e1", "episode", "Show", 1, 1, State::Done);
        alice.account = "alice".into();
        let mut bob = alice.clone();
        bob.account = "bob".into();
        let mut other_server = alice.clone();
        other_server.server_id = "other".into();
        let mut music = alice.clone();
        music.item.kind = Some("track".into());
        for other in [&bob, &other_server, &music] {
            assert!(download_group(&alice) != download_group(other));
        }
        let rows = downloads(&[alice, bob]);
        assert_eq!(rows.iter().filter(|i| i.title() == "Show").count(), 2);
    }

    #[test]
    fn guide_shows_now_and_lists_later() {
        let p = |t: &str, b: i64, e: i64| Program { title: t.into(), subtitle: None, guid: Some(t.into()), summary: None, thumb: None, begins_at: b, ends_at: e };
        let ch = Channel { dvr: "1".into(), id: "5".into(), number: Some("5".into()), title: "Five".into(), thumb: None, programs: vec![p("old", 0, 50), p("now", 50, 150), p("next", 150, 200)] };
        let rows = guide(&[ch], 100);
        let r = rows[0].row.as_ref().unwrap();
        assert_eq!(r.note, "now");
        assert_eq!(rows[0].link.as_ref().unwrap().items.len(), 2);
    }

    #[test]
    fn settings_edit_the_shared_config() {
        let mut s = Settings::default();
        assert_eq!(SettingKey::Continuous.toggle(&mut s), Some(false));
        SettingKey::WatchedThreshold.set(&mut s, "0.85");
        assert_eq!(s.player.watched_threshold, 0.85);
        SettingKey::SkipKey.set(&mut s, " ");
        assert_eq!(s.player.skip_key, "TAB");
        assert!(SettingKey::Quality.toggle(&mut s).is_none());
        assert_eq!(SettingKey::Accent.choices()[0].1, "Terminal default");
    }

    #[test]
    fn smart_downloads_list_policies_scope_and_budget() {
        let policy = |id: &str, active: bool, enabled: bool| PolicyView {
            policy: smart::Policy {
                id: id.into(),
                account: "a".into(),
                server_id: "s".into(),
                server_name: "S".into(),
                rating_key: "1".into(),
                target: smart::Target::Show,
                title: format!("Show {id}"),
                keep: 3,
                delete_watched: true,
                enabled,
            },
            active,
            downloads: 2,
            bytes: 2048,
        };
        let overview = smart::Overview { policies: vec![policy("a", true, true), policy("b", false, true), policy("c", true, false)], budget: Some(10 << 30), used: 1 << 30 };
        let rows = smart_downloads(&overview);
        let notes: Vec<(&str, &str)> = rows.iter().map(|i| (i.title(), i.row.as_ref().unwrap().note.as_str())).collect();
        assert_eq!(
            notes,
            [("Smart downloads", ""), ("Show a", "keep 3 · 2 on disk"), ("Show b", "other server"), ("Show c", "paused"), ("Storage budget", "10.0 GB"), ("Check now", "")]
        );
        // Another account's or server's policy is dimmed, an active one is accented.
        assert_eq!(rows[1].row.as_ref().unwrap().tone, Tone::Accent);
        assert_eq!(rows[2].row.as_ref().unwrap().tone, Tone::Dim);
        // Nothing to check without a policy of this connection.
        let none = smart_downloads(&smart::Overview { policies: Vec::new(), budget: None, used: 0 });
        let titles: Vec<&str> = none.iter().map(|i| i.title()).collect();
        assert_eq!(titles, ["Smart downloads", "No policies yet", "Storage budget"]);
    }

    #[test]
    fn settings_list_automatic_playback_rules_and_shows_with_their_own() {
        let mut profile = patina_core::prefs::Rules::default();
        AutoField::Audio.set(&mut profile, "eng");
        let mut show = patina_core::prefs::Rules::default();
        AutoField::Subtitles.set(&mut show, "off");
        let auto = AutoPrefs { profile, shows: vec![patina_core::prefs::ShowRules { rating_key: "9".into(), title: "Dark".into(), rules: show }] };
        let rows = settings(&Settings::default(), None, None, false, Some(&auto), Vec::new());
        let titles: Vec<&str> = rows.iter().map(|i| i.title()).collect();
        let at = titles.iter().position(|t| *t == "Automatic playback").unwrap();
        assert_eq!(titles[at + 1], "Audio languages");
        assert_eq!(rows[at + 1].row.as_ref().unwrap().note, "eng");
        assert_eq!(rows[at + 2].row.as_ref().unwrap().note, "not set");
        assert!(titles.contains(&"Clear all rules…") && titles.contains(&"Dark"));
        let dark = rows.iter().find(|i| i.title() == "Dark").unwrap();
        assert_eq!(dark.row.as_ref().unwrap().note, "subtitles off");
        // Signed out: no section.
        let signed_out = settings(&Settings::default(), None, None, false, None, Vec::new());
        assert!(!signed_out.iter().any(|i| i.title() == "Automatic playback"));
    }
}
