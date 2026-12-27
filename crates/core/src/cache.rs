//! What the libraries looked like last time, for browsing while no server can be reached.
//!
//! Answers to browsing requests are kept as the server gave them, compressed by nothing and
//! pruned by age and size, in a folder per server under the cache directory. A server that can't
//! be reached is then answered from here. [`browse`] opens the app that way when there is no
//! connection at all, and goes online again by itself.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use anyhow::{Result, anyhow};
use patina_plex::{PlexServer, PlexTv, Resource, ResponseCache, User};
use serde::{Deserialize, Serialize};

use crate::state::{AppState, Session, Stage};
use crate::{config, offline, session, storage};

const KEEP: Duration = Duration::from_secs(60 * 24 * 3600);
/// Most bytes kept, for all servers together.
const LIMIT: u64 = 200 * 1024 * 1024;
/// Prune after this many answers were kept.
const PRUNE_EVERY: u64 = 200;

struct Disk {
    dir: PathBuf,
    offline: AtomicBool,
    puts: AtomicU64,
}

fn root() -> PathBuf {
    config::cache_dir().join("library")
}

impl Disk {
    fn file(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{}.json", offline::digest(key)))
    }
}

/// Paths that list what is on the server. Everything that changes by the minute (sessions,
/// activities, play queues, server settings) is left out.
fn browsing(path: &str) -> bool {
    let p = path.trim_start_matches('/');
    (p.starts_with("library/") || p.starts_with("hubs") || p.starts_with("playlists")) && !p.contains("/search") && !p.contains("/prefs")
}

impl ResponseCache for Disk {
    fn offline(&self) -> bool {
        self.offline.load(Ordering::Relaxed)
    }

    fn wants(&self, path: &str) -> bool {
        browsing(path)
    }

    fn put(&self, key: &str, body: &[u8]) {
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(&self.dir)?;
            let file = self.file(key);
            // Another process may be reading it: replace it in one step.
            let temp = file.with_extension(format!("{}.tmp", std::process::id()));
            std::fs::write(&temp, body)?;
            std::fs::rename(&temp, &file)
        };
        if let Err(e) = write() {
            tracing::debug!("could not keep an answer for offline browsing: {e}");
        }
        if self.puts.fetch_add(1, Ordering::Relaxed) % PRUNE_EVERY == PRUNE_EVERY - 1 {
            std::thread::spawn(|| prune(LIMIT));
        }
    }

    fn get(&self, key: &str) -> Option<Vec<u8>> {
        std::fs::read(self.file(key)).ok()
    }
}

/// Drop answers that are old, then the oldest until `limit` bytes are left.
pub fn prune(limit: u64) {
    let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    for dir in std::fs::read_dir(root()).into_iter().flatten().flatten() {
        for f in std::fs::read_dir(dir.path()).into_iter().flatten().flatten() {
            if let Ok(m) = f.metadata() {
                files.push((m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len(), f.path()));
            }
        }
    }
    files.sort_by_key(|(at, ..)| std::cmp::Reverse(*at));
    let mut used = 0;
    for (at, size, path) in files {
        used += size;
        if used > limit || at.elapsed().is_ok_and(|age| age > KEEP) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Forget everything (sign-out: the next account must not see it).
pub fn clear() {
    let _ = std::fs::remove_dir_all(root());
    let _ = std::fs::remove_file(last_path());
}

/// `server` with its answers kept on disk, for the account that uses it.
pub(crate) fn attach(server: PlexServer, account: &str, id: &str, offline: bool) -> PlexServer {
    let dir = root().join(offline::digest(&format!("{account}:{id}")));
    server.with_cache(Some(Arc::new(Disk { dir, offline: AtomicBool::new(offline), puts: AtomicU64::new(0) })))
}

/// Enough of the last session to open the app without a connection. No tokens.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Last {
    account: String,
    server_id: String,
    server_name: String,
    base_url: String,
    owned: bool,
    user: Option<User>,
    servers: Vec<Resource>,
}

fn last_path() -> PathBuf {
    config::data_dir().join("last-session.json")
}

/// Remember the session that was just connected.
pub(crate) fn remember(session: &Session) {
    let mut last = Last {
        account: offline::account(session),
        server_id: session.server_id.clone(),
        server_name: session.server_name.clone(),
        base_url: session.server.base_url().to_string(),
        owned: session.owned,
        user: session.user.clone(),
        servers: session.servers.clone(),
    };
    if let Some(u) = last.user.as_mut() {
        u.auth_token = None;
        u.extra.clear();
    }
    for r in &mut last.servers {
        r.access_token = None;
    }
    match serde_json::to_vec_pretty(&last) {
        Ok(bytes) => {
            if let Err(e) = storage::write(&last_path(), &bytes) {
                tracing::debug!("could not remember the session: {e:#}");
            }
        }
        Err(e) => tracing::debug!("could not remember the session: {e}"),
    }
}

fn last(app: &AppState) -> Option<Last> {
    let last: Last = storage::read_json(&last_path()).ok()?;
    let mine = app.settings().auth.account_id.as_deref() == Some(last.account.as_str());
    (mine && !last.server_id.is_empty()).then_some(last)
}

/// Whether the libraries of the last session can be browsed without a connection.
pub fn available(app: &AppState) -> bool {
    last(app).is_some_and(|l| root().join(offline::digest(&format!("{}:{}", l.account, l.server_id))).exists())
}

/// Whether what is shown comes from the cache alone.
pub fn browsing_offline(app: &AppState) -> bool {
    app.browsing_offline.load(Ordering::Relaxed)
}

/// Open the last session from the cache, and connect as soon as the server is back.
pub async fn browse(app: &AppState) -> Result<()> {
    let last = last(app).filter(|_| available(app)).ok_or_else(|| anyhow!("Nothing was kept for browsing offline yet."))?;
    let settings = app.settings();
    let manual = settings.server.manual_url.as_ref().and(settings.server.manual_token.clone());
    let mut user = last.user;
    if manual.is_none() {
        // Without the token, only the account's id says whose progress and downloads these are.
        user.get_or_insert_default().uuid.get_or_insert(last.account.clone());
    }
    // The account's plex.tv token is not this server's (it may be a friend's): send none.
    let token = manual.unwrap_or_default();
    let server = PlexServer::new(app.client_info(), &last.base_url, &token)?.with_machine_identifier(Some(last.server_id.clone()));
    let server = attach(server, &last.account, &last.server_id, true);
    let sections = server.sections().await.map_err(|_| anyhow!("Nothing was kept for browsing offline yet."))?;
    app.browsing_offline.store(true, Ordering::Relaxed);
    app.set_connected(false);
    app.set_session(
        Some(Session {
            tv: settings.auth.token.and_then(|token| PlexTv::new(app.client_info(), Some(token)).ok()),
            server,
            server_name: last.server_name,
            server_id: last.server_id,
            user,
            owned: last.owned,
            servers: last.servers,
        }),
        sections.into_iter().filter(|d| !d.hidden).collect(),
    );
    app.set_stage(Stage::Ready);
    app.bump();
    let app = app.clone();
    app.clone().spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(20)).await;
            if !browsing_offline(&app) {
                return;
            }
            if reachable(&app).await && browsing_offline(&app) {
                app.browsing_offline.store(false, Ordering::Relaxed);
                session::restore(app).await;
                return;
            }
        }
    });
    Ok(())
}

/// Whether the last server answers again, asked without disturbing what is on screen.
async fn reachable(app: &AppState) -> bool {
    let settings = app.settings();
    if let (Some(url), Some(token)) = (&settings.server.manual_url, &settings.server.manual_token) {
        return match PlexServer::new(app.client_info(), url, token) {
            Ok(server) => server.identity().await.is_ok(),
            Err(_) => false,
        };
    }
    let Some(token) = settings.auth.token else { return false };
    let Ok(tv) = PlexTv::new(app.client_info(), Some(token)) else { return false };
    let Ok(servers) = tv.servers().await else { return false };
    match servers.iter().find(|r| Some(r.id()) == settings.server.id.as_deref()) {
        Some(resource) => patina_plex::connect_resource(&tv, resource).await.is_ok(),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_browsing_is_kept() {
        for p in ["/library/sections/1/all", "/library/metadata/5/children", "/hubs/home", "/playlists/3/items"] {
            assert!(browsing(p), "{p}");
        }
        for p in ["/status/sessions", "/activities", "/playQueues/1", "/:/prefs", "/hubs/search", "/library/sections/1/prefs"] {
            assert!(!browsing(p), "{p}");
        }
    }

    #[test]
    fn answers_come_back_as_they_were() {
        let dir = tempfile::tempdir().unwrap();
        let disk = Disk { dir: dir.path().join("s"), offline: AtomicBool::new(true), puts: AtomicU64::new(0) };
        assert!(disk.get("/library/sections").is_none());
        disk.put("/library/sections", b"{}");
        assert_eq!(disk.get("/library/sections").unwrap(), b"{}");
        assert!(disk.get("/library/sections?x=1").is_none());
    }
}
