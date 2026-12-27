//! Local resume points and an account/server-scoped outbox for offline watches.
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use patina_plex::{MetadataOptions, TimelineState, TimelineUpdate};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    config,
    downloads::Download,
    state::{AppState, Session},
    storage,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Progress {
    pub id: String,
    pub account: String,
    pub server: String,
    pub rating_key: String,
    pub position: i64,
    pub duration: i64,
    pub watched: bool,
    pub updated: i64,
    pub revision: String,
    pub pending: bool,
    /// What it was, to name it in the sync queue ("Harbor Lights — S01E02 · Undertow").
    #[serde(default)]
    pub title: String,
    /// The resume point of a downloaded file, kept after it was sent. Playback from the server
    /// (`false`) only waits here until the server has it. Files from before 0.4 hold only downloads.
    #[serde(default = "yes")]
    pub local: bool,
    /// Times sending it was given up on, and why the last time.
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub error: Option<String>,
}

fn yes() -> bool {
    true
}

/// How long the player's own reporter has to deliver what [`record_online`] wrote before the
/// sync takes over (it retries for just under a minute).
const REPORTER_GRACE: i64 = 90;

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64
}
pub fn digest(value: &str) -> String {
    Sha256::digest(value.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}
pub fn account(session: &Session) -> String {
    session.user.as_ref().and_then(|u| u.uuid.clone()).unwrap_or_else(|| digest(session.server.token()))
}
fn path() -> PathBuf {
    config::config_dir().join("offline-progress.json")
}

pub fn position(download: &Download) -> i64 {
    storage::read_json::<Vec<Progress>>(&path())
        .unwrap_or_default()
        .iter()
        .find(|p| p.id == download.id)
        .map(|p| if p.watched { 0 } else { p.position })
        .unwrap_or(download.item.view_offset.unwrap_or(0))
}

/// Downloads finished offline whose watch isn't on the server yet.
pub fn watched_offline() -> std::collections::HashSet<String> {
    storage::read_json::<Vec<Progress>>(&path()).unwrap_or_default().into_iter().filter(|p| p.watched && p.pending).map(|p| p.id).collect()
}

pub fn record(download: &Download, position: i64, duration: i64, completed: bool, threshold: f64) -> Result<()> {
    if duration <= 0 {
        return Ok(());
    }
    let watched = completed || position as f64 / duration as f64 >= threshold;
    let progress = Progress {
        id: download.id.clone(),
        account: download.account.clone(),
        server: download.server_id.clone(),
        rating_key: download.item.rating_key().to_string(),
        position: if watched { 0 } else { position.max(0) },
        duration,
        watched,
        updated: now(),
        revision: uuid::Uuid::new_v4().to_string(),
        pending: !download.account.is_empty(),
        title: download.item.full_title(),
        local: true,
        attempts: 0,
        error: None,
    };
    storage::update_json::<Vec<Progress>, _>(&path(), |list| {
        list.retain(|p| p.id != progress.id);
        list.push(progress);
    })
}

/// Playback from the server ended: write down how before telling the server, so an outage, a
/// crash or quitting can't lose it. Returns the receipt that [`delivered`] and [`undelivered`] take.
pub fn record_online(scope: &crate::recovery::Scope, item: &patina_plex::Metadata, position: i64, duration: i64, watched: bool) -> Result<Option<String>> {
    let Some(rating_key) = item.rating_key.clone().filter(|_| duration > 0 && (watched || position > 0)) else { return Ok(None) };
    let id = crate::downloads::id_for(&scope.server, &scope.account, &rating_key);
    let revision = uuid::Uuid::new_v4().to_string();
    let progress = Progress {
        id: id.clone(),
        account: scope.account.clone(),
        server: scope.server.clone(),
        rating_key,
        position: if watched { 0 } else { position.max(0) },
        duration,
        watched,
        updated: now(),
        revision: revision.clone(),
        pending: true,
        title: item.full_title(),
        local: false,
        attempts: 0,
        error: None,
    };
    let downloaded = crate::downloads::is_downloaded(&id);
    storage::update_json::<Vec<Progress>, _>(&path(), |list| {
        // A downloaded copy keeps its resume point after the server has it, wherever it was played.
        let local = downloaded || list.iter().any(|p| p.id == id && p.local);
        list.retain(|p| p.id != id);
        list.push(Progress { local, ..progress });
    })?;
    Ok(Some(revision))
}

/// The server has what `receipt` (from [`record_online`]) stands for.
pub fn delivered(receipt: &str) -> Result<()> {
    storage::update_json::<Vec<Progress>, _>(&path(), |list| {
        if let Some(sent) = list.iter().find(|p| p.revision == receipt).cloned() {
            acknowledge(list, &sent);
        }
    })
}

/// The player gave up sending it: it stays in the queue for [`sync`].
pub fn undelivered(receipt: &str, error: &str) -> Result<()> {
    storage::update_json::<Vec<Progress>, _>(&path(), |list| {
        if let Some(p) = list.iter_mut().find(|p| p.revision == receipt) {
            p.attempts += 1;
            p.error = Some(error.to_string());
        }
    })
}

fn belongs(p: &Progress, account: &str) -> bool {
    p.pending && p.account == account
}

/// Whether the player's reporter may still be delivering this one.
fn in_flight(p: &Progress, now: i64) -> bool {
    !p.local && p.attempts == 0 && now - p.updated < REPORTER_GRACE
}

fn acknowledge(list: &mut Vec<Progress>, sent: &Progress) {
    // A playback checkpoint written while the request was in flight stays pending.
    if let Some(i) = list.iter().position(|p| p.id == sent.id && p.revision == sent.revision) {
        if list[i].local {
            list[i].pending = false;
            list[i].error = None;
        } else {
            list.remove(i);
        }
    }
}

// The sync queue ----------------------------------------------------------------------

/// Something watched that a server has not been told yet.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Waiting {
    pub id: String,
    pub title: String,
    pub server_id: String,
    pub server_name: String,
    pub watched: bool,
    pub position_ms: i64,
    pub duration_ms: i64,
    /// When it was watched (unix seconds).
    pub at: i64,
    pub attempts: u32,
    pub error: Option<String>,
    /// Watched by the signed-in account; others wait until that account signs in.
    pub mine: bool,
}

/// Everything waiting to be synced, oldest first.
pub fn queue(app: &AppState) -> Vec<Waiting> {
    let session = app.session();
    let me = session.as_ref().map(account).or_else(|| app.settings().auth.account_id);
    let downloads = crate::downloads::list(app);
    let mut list: Vec<Waiting> = storage::read_json::<Vec<Progress>>(&path())
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.pending)
        .map(|p| {
            let download = downloads.iter().find(|d| d.id == p.id);
            let resource = session.as_ref().and_then(|s| s.servers.iter().find(|r| r.id() == p.server)).map(|r| r.name().to_string());
            let current = session.as_ref().filter(|s| s.server_id == p.server).map(|s| s.server_name.clone());
            Waiting {
                title: Some(p.title).filter(|t| !t.is_empty()).or_else(|| download.map(|d| d.item.full_title())).unwrap_or_else(|| "Unknown title".into()),
                server_name: current.or(resource).or_else(|| download.map(|d| d.server_name.clone())).unwrap_or_default(),
                mine: me.as_deref() == Some(p.account.as_str()),
                id: p.id,
                server_id: p.server,
                watched: p.watched,
                position_ms: p.position,
                duration_ms: p.duration,
                at: p.updated,
                attempts: p.attempts,
                error: p.error,
            }
        })
        .collect();
    list.sort_by_key(|w| w.at);
    list
}

/// How many of the signed-in account's watches still wait (for a badge).
pub fn waiting(app: &AppState) -> usize {
    queue(app).iter().filter(|w| w.mine).count()
}

/// Sync now, also what the player's reporter may still be working on.
pub async fn retry(app: &AppState) -> Result<usize> {
    storage::update_json::<Vec<Progress>, _>(&path(), |list| {
        for p in list.iter_mut().filter(|p| p.pending) {
            p.attempts = p.attempts.max(1);
        }
    })?;
    let before = waiting(app);
    let result = sync(app).await;
    let after = waiting(app);
    if after == before {
        result?;
    }
    Ok(before.saturating_sub(after))
}

/// Give up on one entry: the server is never told, and a downloaded file keeps its resume point.
pub fn discard(id: &str) -> Result<()> {
    storage::update_json::<Vec<Progress>, _>(&path(), |list| {
        if let Some(sent) = list.iter().find(|p| p.id == id).cloned() {
            acknowledge(list, &sent);
        }
    })
}

/// A cheap fingerprint of the queue, to notice changes made by the reporter or another process.
pub fn stamp() -> u64 {
    let meta = std::fs::metadata(path()).ok();
    let modified = meta.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(UNIX_EPOCH).ok());
    modified.map_or(0, |d| d.as_nanos() as u64) ^ meta.map_or(0, |m| m.len())
}

/// [`sync`] in the background; what can't be sent stays queued.
pub fn sync_soon(app: &AppState) {
    let app = app.clone();
    app.clone().spawn(async move {
        if let Err(e) = sync(&app).await {
            tracing::debug!("watch progress remains queued: {e:#}");
        }
    });
}

/// Send everything the signed-in account watched that its servers don't know yet.
pub async fn sync(app: &AppState) -> Result<()> {
    let Some(session) = app.session() else {
        return Ok(());
    };
    anyhow::ensure!(!crate::cache::browsing_offline(app), "The server can't be reached yet.");
    // Wait until local playback ends so partial checkpoints don't race its final watch state.
    if app.now_playing().is_some_and(|n| n.local) {
        return Ok(());
    }
    let Some(_lease) = storage::try_lock(&config::config_dir().join("offline-sync"))? else {
        return Ok(());
    };
    let account = account(&session);
    let list: Vec<Progress> = storage::read_json(&path())?;
    let playing = app.now_playing().and_then(|n| n.item.rating_key);
    let due = now();
    let mut unreachable: std::collections::HashSet<String> = Default::default();
    let mut first_error = None;
    for p in list.into_iter().filter(|p| belongs(p, &account) && !in_flight(p, due)) {
        // What is playing right now will report itself again.
        if playing.as_deref() == Some(p.rating_key.as_str()) || unreachable.contains(&p.server) {
            continue;
        }
        if !app.session().is_some_and(|s| s.server == session.server) {
            break;
        }
        // Watched on another server of the account: that server is told, never the connected one.
        let server = if p.server == session.server_id {
            session.server.clone()
        } else if session.servers.iter().any(|r| r.id() == p.server) {
            match crate::servers::server_for(app, Some(&p.server)).await {
                Ok(server) => server,
                Err(e) => {
                    unreachable.insert(p.server.clone());
                    first_error.get_or_insert(e);
                    continue;
                }
            }
        } else {
            continue;
        };
        // An answer kept from earlier can't tell whether another device watched since.
        match replay(&server.with_cache(None), &p).await {
            Ok(outcome) => storage::update_json::<Vec<Progress>, _>(&path(), |list| {
                if let Some((position, watched)) = outcome
                    && let Some(local) = list.iter_mut().find(|local| local.id == p.id && local.revision == p.revision)
                {
                    local.position = position;
                    local.watched = watched;
                }
                acknowledge(list, &p);
            })?,
            Err(e) => {
                let text = e.to_string();
                storage::update_json::<Vec<Progress>, _>(&path(), |list| {
                    if let Some(p) = list.iter_mut().find(|x| x.id == p.id && x.revision == p.revision) {
                        p.attempts += 1;
                        p.error = Some(text);
                    }
                })?;
                // The rest of an unreachable server's entries would only wait for the same timeout.
                if !matches!(e, patina_plex::Error::Status { .. }) {
                    unreachable.insert(p.server.clone());
                }
                first_error.get_or_insert(e.into());
                continue;
            }
        }
        app.bump();
    }
    match first_error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Tell the server about one entry. `Some((position, watched))` when it already knew better.
async fn replay(server: &patina_plex::PlexServer, p: &Progress) -> Result<Option<(i64, bool)>, patina_plex::Error> {
    let item = match server.metadata(&p.rating_key, MetadataOptions::default()).await {
        Ok(Some(item)) => item,
        // Deleted titles keep their local resume point, but must not block the outbox.
        Ok(None) | Err(patina_plex::Error::Status { status: 404 | 410, .. }) => return Ok(None),
        Err(e) => return Err(e),
    };
    // A newer online watch wins; replay must never rewind another device's newer progress. The
    // same second is our own report whose answer got lost, so a watch is never counted twice.
    let seen = item.last_viewed_at.unwrap_or(0);
    if seen > p.updated || (p.watched && item.is_watched() && seen == p.updated) {
        return Ok(Some((item.view_offset.unwrap_or(0), item.is_watched())));
    }
    if p.watched {
        server.scrobble(&p.rating_key).await?;
    } else {
        server
            .timeline(&TimelineUpdate {
                rating_key: p.rating_key.clone(),
                key: item.key.unwrap_or_else(|| format!("/library/metadata/{}", p.rating_key)),
                state: TimelineState::Stopped,
                time_ms: p.position,
                duration_ms: p.duration,
                play_queue_item_id: None,
                session: None,
            })
            .await?;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn progress() -> Progress {
        Progress {
            id: "one".into(),
            account: "alice".into(),
            server: "home".into(),
            rating_key: "1".into(),
            position: 10,
            duration: 100,
            watched: false,
            updated: 1,
            revision: "old".into(),
            pending: true,
            title: "Film".into(),
            local: true,
            attempts: 0,
            error: None,
        }
    }
    #[test]
    fn never_replays_for_a_different_user() {
        let p = progress();
        assert!(belongs(&p, "alice"));
        assert!(!belongs(&p, "bob"));
        assert!(!belongs(&Progress { pending: false, ..p }, "alice"));
    }
    #[test]
    fn entries_from_older_versions_are_downloads() {
        let old = r#"{"id":"a","account":"x","server":"s","rating_key":"1","position":5,"duration":10,"watched":false,"updated":1,"revision":"r","pending":true}"#;
        let p: Progress = serde_json::from_str(old).unwrap();
        assert!(p.local && p.title.is_empty() && p.attempts == 0);
        assert!(!in_flight(&p, 2), "an offline watch is synced right away");
    }
    #[test]
    fn online_reports_are_left_to_the_player_first() {
        let p = Progress { local: false, updated: 1000, ..progress() };
        assert!(in_flight(&p, 1030));
        assert!(!in_flight(&p, 1000 + REPORTER_GRACE));
        assert!(!in_flight(&Progress { attempts: 1, ..p }, 1030), "given up on: sync takes over at once");
    }
    #[test]
    fn delivered_online_watches_leave_nothing_behind() {
        let sent = Progress { local: false, ..progress() };
        let mut list = vec![sent.clone()];
        acknowledge(&mut list, &sent);
        assert!(list.is_empty());
    }
    #[test]
    fn acknowledging_a_request_does_not_erase_newer_progress() {
        let sent = progress();
        let mut list = vec![sent.clone()];
        list[0].revision = "new".into();
        acknowledge(&mut list, &sent);
        assert!(list[0].pending);
        let newest = list[0].clone();
        acknowledge(&mut list, &newest);
        assert!(!list[0].pending);
    }
}
