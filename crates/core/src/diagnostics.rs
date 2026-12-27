//! Checking that everything Patina needs works, and a report to attach to an issue.
//!
//! Reports are redacted: tokens, API keys, e-mail addresses, account names, public addresses
//! and the home folder are masked, both in the settings and in the log lines.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use futures::StreamExt;
use patina_plex::PlexServer;
use serde::Serialize;

use crate::ops::setup::{MpvState, mpv_status};
use crate::state::AppState;
use crate::{cache, config, downloads, network, offline, secrets, servers, unified};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Verdict {
    Good,
    /// Works, but not as well as it could.
    Warning,
    Bad,
}

/// One thing that was checked.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub name: String,
    pub verdict: Verdict,
    pub detail: String,
    /// What to do about it.
    pub steps: Vec<String>,
}

fn check(name: &str, verdict: Verdict, detail: impl Into<String>) -> Check {
    Check { name: name.into(), verdict, detail: detail.into(), steps: Vec::new() }
}

/// One address of a server.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Address {
    pub address: String,
    /// `local`, `remote` or `relay`.
    pub kind: String,
    pub in_use: bool,
    /// How long it took to answer; `None` when it didn't.
    pub latency_ms: Option<u64>,
    pub error: Option<String>,
}

/// Try every address the connected server advertises.
pub async fn connections(app: &AppState) -> Vec<Address> {
    let Some(session) = app.session() else { return Vec::new() };
    let used = session.server.base_url().as_str().trim_end_matches('/').to_string();
    let mut list: Vec<(String, String, String)> = session
        .servers
        .iter()
        .filter(|r| r.id() == session.server_id)
        .flat_map(|r| r.connections.iter().map(|c| (c, r.access_token.clone())))
        .filter_map(|(c, token)| {
            let kind = if c.relay { "relay" } else if c.local { "local" } else { "remote" };
            Some((c.uri.clone()?, kind.to_string(), token.unwrap_or_default()))
        })
        .collect();
    if !list.iter().any(|(uri, ..)| uri.trim_end_matches('/') == used) {
        let kind = crate::controls::connection_info(&session).kind;
        list.insert(0, (used.clone(), kind, session.server.token().to_string()));
    }
    let info = app.client_info();
    futures::stream::iter(list)
        .map(|(uri, kind, token)| {
            let info = info.clone();
            let in_use = uri.trim_end_matches('/') == used;
            async move {
                let began = Instant::now();
                let ask = async { Ok::<_, anyhow::Error>(PlexServer::new(info, &uri, &token)?.identity().await?) };
                let error = match tokio::time::timeout(Duration::from_secs(6), ask).await {
                    Ok(Ok(_)) => None,
                    Ok(Err(e)) => Some(crate::failure::explain_error(&e).1),
                    Err(_) => Some("No answer within 6 seconds".to_string()),
                };
                Address { address: uri, kind, in_use, latency_ms: error.is_none().then(|| began.elapsed().as_millis() as u64), error }
            }
        })
        .buffered(6)
        .collect()
        .await
}

/// Everything `patina-tui doctor` and the desktop's Diagnostics page show.
pub async fn doctor(app: &AppState) -> Vec<Check> {
    let mut out = Vec::new();
    let settings = app.settings();

    if !crate::platform::embedded() {
        let mpv = mpv_status(app).await;
        let verdict = match mpv.state {
            MpvState::Ready => Verdict::Good,
            MpvState::Unverified => Verdict::Warning,
            MpvState::TooOld | MpvState::Missing => Verdict::Bad,
        };
        out.push(Check { steps: mpv.steps, ..check("mpv", verdict, mpv.summary) });
    }

    let writable = |dir: &Path| std::fs::create_dir_all(dir).and_then(|()| tempfile::tempfile_in(dir).map(|_| ()));
    match writable(&config::config_dir()) {
        Ok(()) => out.push(check("Settings folder", Verdict::Good, config::config_dir().display().to_string())),
        Err(e) => out.push(check("Settings folder", Verdict::Bad, format!("{} can't be written: {e}", config::config_dir().display()))),
    }
    let place = secrets::place(&settings.app.credentials);
    let mut keep = check("Sign-in tokens", Verdict::Good, format!("Kept in {place}."));
    if !secrets::outside(&settings.app.credentials) && settings.app.credentials != "file" {
        keep.verdict = Verdict::Warning;
        keep.detail = "This system has no credential store Patina can use, so tokens are kept in the settings file, readable only by you.".into();
        if cfg!(target_os = "linux") {
            keep.steps.push("Install and unlock GNOME Keyring or KWallet to keep them there.".into());
        }
    }
    out.push(keep);

    let folder = settings.player.downloads_dir();
    match writable(&folder) {
        Ok(()) => {
            let free = downloads::storage_use(app).free;
            let low = free.is_some_and(|f| f < 2 << 30);
            let detail = format!("{}{}", folder.display(), free.map(|f| format!(" ({} free)", size(f))).unwrap_or_default());
            out.push(check("Downloads folder", if low { Verdict::Warning } else { Verdict::Good }, detail));
        }
        Err(e) => out.push(check("Downloads folder", Verdict::Bad, format!("{} can't be written: {e}", folder.display()))),
    }

    let link = {
        let app = app.clone();
        tokio::task::spawn_blocking(move || network::link(&app)).await.unwrap_or_default()
    };
    out.push(check("Network", if link == network::Link::Offline { Verdict::Bad } else { Verdict::Good }, format!("Connected by {}.", link.label())));

    let waiting = offline::queue(app);
    if !waiting.is_empty() {
        out.push(check("Watch progress", Verdict::Warning, format!("{} waiting to be sent to a server.", crate::screens::count(waiting.len(), "watch", "watches"))));
    }

    if app.session().is_none() {
        out.push(Check { steps: vec!["Sign in first: patina-tui login, or start Patina.".into()], ..check("Plex", Verdict::Bad, "Not signed in.") });
        return out;
    }
    if cache::browsing_offline(app) {
        out.push(check("Plex", Verdict::Bad, "The server can't be reached; showing what was kept."));
        return out;
    }
    for h in unified::health(app).await {
        let slow = h.latency_ms.is_some_and(|ms| ms > 800) || h.connection.as_deref() == Some("relay");
        let verdict = match (h.reachable, slow) {
            (true, false) => Verdict::Good,
            (true, true) => Verdict::Warning,
            (false, _) if h.current => Verdict::Bad,
            (false, _) => Verdict::Warning,
        };
        let mut c = check(&format!("Server {}", h.name), verdict, h.detail());
        if h.connection.as_deref() == Some("relay") {
            c.steps.push("The connection goes through Plex's relay, which is limited to 2 Mbps. Turn on Remote Access on the server.".into());
        }
        out.push(c);
    }
    for a in connections(app).await {
        let detail = match (&a.error, a.latency_ms) {
            (Some(e), _) => e.clone(),
            (None, ms) => format!("Answers in {} ms{}", ms.unwrap_or(0), if a.in_use { ", in use" } else { "" }),
        };
        // An address that doesn't work is normal, as long as the one in use does.
        let verdict = if a.error.is_none() { Verdict::Good } else if a.in_use { Verdict::Bad } else { Verdict::Warning };
        out.push(check(&format!("Address ({})", a.kind), verdict, format!("{}: {detail}", a.address)));
    }
    out
}

pub(crate) fn size(bytes: u64) -> String {
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB { format!("{:.1} GB", b / GB) } else { format!("{:.0} MB", b / (1024.0 * 1024.0)) }
}

// Redaction --------------------------------------------------------------------------------

/// Everything that must not leave this computer, longest first so no part of one is left over.
fn secrets_of(app: &AppState) -> Vec<(String, &'static str)> {
    let s = app.settings();
    let mut out: Vec<(String, &'static str)> = Vec::new();
    let mut hide = |v: Option<String>, as_: &'static str| {
        if let Some(v) = v.filter(|v| v.len() >= 3) {
            out.push((v, as_));
        }
    };
    hide(s.auth.token, "[token]");
    hide(s.server.manual_token, "[token]");
    hide(Some(s.seerr.api_key), "[api key]");
    hide(s.auth.account_id, "[account]");
    hide(Some(s.client_id), "[client id]");
    for url in [s.server.manual_url, Some(s.seerr.url)].into_iter().flatten() {
        hide(url::Url::parse(&url).ok().and_then(|u| u.host_str().map(str::to_string)).filter(|h| !crate::controls::is_local_host(h)), "[address]");
    }
    for d in downloads::list(app) {
        hide(Some(d.server_name), "[server]");
    }
    if let Some(session) = app.session() {
        hide(Some(session.server.token().to_string()), "[token]");
        hide(Some(session.server_name), "[server]");
        for r in &session.servers {
            hide(r.access_token.clone(), "[token]");
            hide(r.public_address.clone(), "[address]");
            hide(r.name.clone(), "[server]");
            hide(r.source_title.clone(), "[account]");
            for c in &r.connections {
                public_hosts(c).into_iter().for_each(|h| hide(Some(h), "[address]"));
            }
        }
        if let Some(u) = session.user {
            for v in [u.auth_token, u.uuid, u.email, u.username, u.friendly_name, u.title] {
                hide(v, "[account]");
            }
        }
    }
    hide(directories::BaseDirs::new().map(|d| d.home_dir().display().to_string()), "~");
    out.sort_by_key(|(v, _)| std::cmp::Reverse(v.len()));
    out
}

/// Where a connection leads outside the home. plex.direct names are left to `mask`.
fn public_hosts(c: &patina_plex::models::Connection) -> Vec<String> {
    let host = c.uri.as_deref().and_then(|u| url::Url::parse(u).ok()).and_then(|u| u.host_str().map(|h| h.trim_matches(['[', ']']).to_string()));
    // Both, as an IPv6 address can be written in more than one way.
    host.into_iter().chain(c.address.clone()).filter(|h| !h.ends_with(".plex.direct") && !crate::controls::is_local_host(h)).collect()
}

/// Mask `known` values, tokens in URLs and headers, e-mail addresses and public IP addresses.
pub fn redact(text: &str, known: &[(String, &'static str)]) -> String {
    let mut text = text.to_string();
    for (value, as_) in known {
        text = text.replace(value.as_str(), as_);
    }
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let line = patina_mpv::redact(line);
        let mut word = String::new();
        for c in line.chars() {
            if c.is_alphanumeric() || matches!(c, '.' | '@' | '_' | '-' | '+' | '%') {
                word.push(c);
            } else {
                out.push_str(&mask(&word));
                word.clear();
                out.push(c);
            }
        }
        out.push_str(&mask(&word));
    }
    out
}

fn mask(word: &str) -> String {
    let core = word.trim_end_matches('.');
    if core.split_once('@').is_some_and(|(a, b)| !a.is_empty() && b.contains('.')) {
        return format!("[e-mail]{}", &word[core.len()..]);
    }
    if let Some(name) = core.strip_suffix(".plex.direct") {
        // `203-0-113-5.<server hash>`: only a home address says nothing about where someone is.
        let first = name.split('.').next().unwrap_or("").replace('-', ".");
        return if crate::controls::is_local_host(&first) { format!("{first} (plex.direct)") } else { "[address]".into() };
    }
    if core.parse::<std::net::Ipv4Addr>().is_ok() && !crate::controls::is_local_host(core) {
        return format!("[address]{}", &word[core.len()..]);
    }
    word.to_string()
}

/// The end of a log file, whole lines.
fn tail(path: &Path, most: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(most))).ok()?;
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    Some(if len > most { text.split_once('\n').map(|(_, rest)| rest.to_string()).unwrap_or_default() } else { text })
}

/// The text of a report: versions, checks, settings and the end of the logs, redacted.
pub async fn report(app: &AppState) -> Result<String> {
    let mut out = String::new();
    writeln!(out, "Patina {} on {} {}", config::VERSION, std::env::consts::OS, std::env::consts::ARCH)?;
    writeln!(out, "Written {}\n", chrono::Local::now().format("%Y-%m-%d %H:%M"))?;
    writeln!(out, "== Checks ==")?;
    for c in doctor(app).await {
        let mark = match c.verdict {
            Verdict::Good => "ok",
            Verdict::Warning => "warning",
            Verdict::Bad => "PROBLEM",
        };
        writeln!(out, "[{mark}] {}: {}", c.name, c.detail)?;
        for s in c.steps {
            writeln!(out, "    {s}")?;
        }
    }
    writeln!(out, "\n== Learned speeds ==")?;
    for s in network::speeds() {
        writeln!(out, "{} ({}): {} kbps from {} transfers", servers::name_of(app, Some(&s.server)), s.connection, s.kbps, s.samples)?;
    }
    let mut settings = app.settings();
    // Not only masked: left out, so a value that looks like nothing can't slip through.
    settings.auth = Default::default();
    settings.server = Default::default();
    settings.seerr = Default::default();
    settings.ui.saved_views.clear();
    settings.ui.home_rows.clear();
    settings.ui.home_layouts.clear();
    settings.client_id.clear();
    writeln!(out, "\n== Settings ==\n{}", toml::to_string_pretty(&settings)?)?;
    let list = downloads::list(app);
    let failed: Vec<String> = list.iter().filter_map(|d| d.error.clone()).collect();
    writeln!(out, "== Downloads ==\n{} in all, {} failed", list.len(), failed.len())?;
    for e in failed.iter().take(10) {
        writeln!(out, "  {e}")?;
    }
    for name in ["patina.log", "patina-tui.log"] {
        if let Some(text) = tail(&config::data_dir().join(name), 64 * 1024) {
            writeln!(out, "\n== {name} (end) ==\n{text}")?;
        }
    }
    Ok(redact(&out, &secrets_of(app)))
}

/// Write a report where the person can find it, and say where.
pub async fn export(app: &AppState) -> Result<PathBuf> {
    let text = report(app).await?;
    let dir = match crate::platform::get() {
        Some(_) => config::cache_dir(),
        None => directories::UserDirs::new().and_then(|d| d.download_dir().map(Path::to_path_buf)).unwrap_or_else(config::data_dir),
    };
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("patina-report-{}.txt", chrono::Local::now().format("%Y%m%d-%H%M%S")));
    std::fs::write(&path, text)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_personal_is_left() {
        let known = vec![("s3cr3t-token".to_string(), "[token]"), ("/home/ada".to_string(), "~")];
        let log = "GET https://203-0-113-9.abc123.plex.direct:32400/library?X-Plex-Token=zzz9 for ada@example.com\n\
                   token s3cr3t-token from 198.51.100.7 saved in /home/ada/.config; local 192.168.1.5 and 192-168-1-5.ff.plex.direct\n";
        let out = redact(log, &known);
        for gone in ["203-0-113-9", "abc123", "zzz9", "ada@example.com", "s3cr3t", "198.51.100.7", "/home/ada"] {
            assert!(!out.contains(gone), "{gone} is still in {out}");
        }
        assert!(out.contains("192.168.1.5") && out.contains("~/.config") && out.contains("/library"), "{out}");
        // Version numbers and words are not addresses.
        assert_eq!(redact("Patina 0.4.0 on linux, mpv 0.39.0.", &[]), "Patina 0.4.0 on linux, mpv 0.39.0.");
    }

    #[test]
    fn server_addresses_of_every_kind_are_hidden() {
        let hide = |uri: &str, address: &str| {
            let c = serde_json::from_value(serde_json::json!({ "uri": uri, "address": address })).unwrap();
            let known: Vec<_> = public_hosts(&c).into_iter().map(|h| (h, "[address]")).collect();
            redact(&format!("{uri}: No answer"), &known)
        };
        assert!(!hide("https://[2001:db8::1234]:32400", "2001:db8::1234").contains("db8"));
        assert!(!hide("https://[2001:db8:0:0::1234]:32400", "2001:db8:0:0::1234").contains("db8"));
        assert!(!hide("https://plex.example.com:443", "plex.example.com").contains("example"));
        assert!(hide("http://192.168.1.5:32400", "192.168.1.5").contains("192.168.1.5"));
        assert!(hide("http://[fd12::1]:32400", "fd12::1").contains("fd12::1"));
    }

    #[test]
    fn a_long_log_is_cut_at_a_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.log");
        std::fs::write(&path, "first line\nsecond line\nthird\n").unwrap();
        assert_eq!(tail(&path, 14).unwrap(), "third\n");
        assert_eq!(tail(&path, 1000).unwrap().lines().count(), 3);
    }
}
