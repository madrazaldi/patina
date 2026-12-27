//! The account's servers as one library: what every server has, with a title that is on
//! several of them shown once.
//!
//! The copy that stands for a title is the one on the most preferred server
//! (`unified.order` in the settings, the connected server first by default), except in Continue
//! Watching, where the most recently watched copy knows the position.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use futures::StreamExt;
use patina_plex::{Hub, LibraryQuery, MediaType, Metadata, Params, PlexServer};
use serde::Serialize;

use crate::ops::xsearch::{self, Target, group_key};
use crate::state::AppState;
use crate::{controls, discovery, network, servers};

/// How long a server gets before the others are shown without it.
pub const PER_SERVER: Duration = Duration::from_secs(8);

/// This module's share of [`AppState`]: the combined libraries being paged through.
#[derive(Default)]
pub(crate) struct Service {
    listings: Mutex<HashMap<String, std::sync::Arc<tokio::sync::Mutex<Merged>>>>,
}

pub(crate) fn clear(app: &AppState) {
    app.unified.listings.lock().unwrap().clear();
}

/// The servers used together, most preferred first: the ones in `unified.order`, then the
/// connected one, then the others by name. Excluded servers are left out.
pub fn members(app: &AppState) -> Vec<Target> {
    let settings = app.settings().unified;
    let mut list: Vec<Target> = xsearch::targets(app).into_iter().filter(|t| !settings.excluded.contains(&t.id)).collect();
    sort_servers(&mut list, &settings.order);
    list
}

fn sort_servers(list: &mut [Target], order: &[String]) {
    list.sort_by_key(|t| (order.iter().position(|id| *id == t.id).unwrap_or(usize::MAX), !t.current, t.name.to_lowercase()));
}

/// Move a server up (`-1`) or down (`1`) in the preferred order.
pub fn prefer(app: &AppState, server: &str, by: i32) -> Result<()> {
    let mut all = xsearch::targets(app);
    sort_servers(&mut all, &app.settings().unified.order);
    let mut ids: Vec<String> = all.into_iter().map(|t| t.id).collect();
    let at = ids.iter().position(|id| id == server).ok_or_else(|| anyhow!("That server is no longer on this account."))?;
    let to = (at as i64 + i64::from(by)).clamp(0, ids.len() as i64 - 1) as usize;
    let id = ids.remove(at);
    ids.insert(to, id);
    clear(app);
    app.try_update_settings(|s| {
        s.unified.order = ids;
        Ok(())
    })
}

/// Use a server together with the others, or leave it out.
pub fn include(app: &AppState, server: &str, on: bool) -> Result<()> {
    clear(app);
    app.try_update_settings(|s| {
        s.unified.excluded.retain(|id| id != server);
        if !on {
            s.unified.excluded.push(server.to_string());
        }
        Ok(())
    })
}

/// A title and where it is.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Title {
    pub item: Metadata,
    /// Names of the servers that have it, the shown copy's first.
    pub servers: Vec<String>,
}

/// Ask every member at once. A server that fails or is slow is skipped; an error only when
/// none answered.
pub async fn each<T, F, Fut>(app: &AppState, op: F) -> Result<Vec<(Target, T)>>
where
    F: Fn(PlexServer, Target) -> Fut + Copy,
    Fut: Future<Output = Result<T>>,
{
    let targets: Vec<(usize, Target)> = members(app).into_iter().filter(|t| t.online).enumerate().collect();
    anyhow::ensure!(!targets.is_empty(), "No server is in use.");
    let mut answers: Vec<(usize, Target, Result<T>)> = futures::stream::iter(targets)
        .map(|(i, target)| async move {
            let ask = async { op(servers::server_for(app, Some(&target.id)).await?, target.clone()).await };
            let answer = tokio::time::timeout(PER_SERVER, ask).await.unwrap_or_else(|_| Err(anyhow!("{} took too long to answer.", target.name)));
            if answer.is_err() && !target.current {
                servers::forget(app, &target.id);
            }
            (i, target, answer)
        })
        .buffer_unordered(xsearch::CONCURRENCY)
        .collect()
        .await;
    answers.sort_by_key(|(i, ..)| *i);
    let (mut out, mut failure) = (Vec::new(), None);
    for (_, target, answer) in answers {
        match answer {
            Ok(v) => out.push((target, v)),
            Err(e) => {
                tracing::debug!("{}: {e:#}", target.name);
                failure = Some(e);
            }
        }
    }
    match (out.is_empty(), failure) {
        (true, Some(e)) => Err(e),
        _ => Ok(out),
    }
}

/// Fold every server's items into titles. `lists` is in preferred order; `newer` says whether
/// another copy should stand for the title instead.
fn merge(lists: Vec<(Target, Vec<Metadata>)>, newer: impl Fn(&Metadata, &Metadata) -> bool) -> Vec<Title> {
    let mut out: Vec<Title> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for (target, items) in lists {
        for mut item in items {
            item.set_server_id((!target.current).then_some(target.id.as_str()));
            match at.get(&group_key(&item)) {
                Some(&i) => {
                    let t = &mut out[i];
                    if newer(&item, &t.item) {
                        t.item = item;
                        t.servers.retain(|s| *s != target.name);
                        t.servers.insert(0, target.name.clone());
                    } else if !t.servers.contains(&target.name) {
                        t.servers.push(target.name.clone());
                    }
                }
                None => {
                    at.insert(group_key(&item), out.len());
                    out.push(Title { item, servers: vec![target.name.clone()] });
                }
            }
        }
    }
    out
}

fn show_key(m: &Metadata) -> String {
    m.grandparent_guid.clone().or_else(|| m.grandparent_title.clone()).unwrap_or_else(|| group_key(m))
}

/// What is being watched on any server, latest first; one entry per show.
pub async fn continue_watching(app: &AppState, count: u32) -> Result<Vec<Title>> {
    let lists = each(app, |s, _| async move { Ok(s.continue_watching(count).await?) }).await?;
    let mut titles = merge(lists, |a, b| a.last_viewed_at > b.last_viewed_at);
    titles.sort_by_key(|t| std::cmp::Reverse(t.item.last_viewed_at.or(t.item.added_at).unwrap_or(0)));
    let mut shows = HashSet::new();
    titles.retain(|t| t.item.kind() != "episode" || shows.insert(show_key(&t.item)));
    discovery::drop_hidden(app, &mut titles);
    titles.truncate(count as usize);
    Ok(titles)
}

/// What was added to any server, newest first.
pub async fn recently_added(app: &AppState, count: u32) -> Result<Vec<Title>> {
    let lists = each(app, |s, _| async move {
        let mut all = Vec::new();
        for d in s.sections().await?.iter().filter(|d| matches!(d.kind.as_deref(), Some("movie" | "show"))) {
            let q = LibraryQuery { sort: Some("addedAt:desc".into()), size: count, ..Default::default() };
            all.extend(s.section_items(d.key.as_deref().unwrap_or_default(), &q).await.map(|p| p.metadata).unwrap_or_default());
        }
        Ok(all)
    })
    .await?;
    let mut titles = merge(lists, |_, _| false);
    titles.sort_by_key(|t| std::cmp::Reverse(t.item.added_at.unwrap_or(0)));
    discovery::drop_hidden(app, &mut titles);
    titles.truncate(count as usize);
    Ok(titles)
}

/// The newest episodes by air date on any server.
pub async fn recent_episodes(app: &AppState, count: u32) -> Result<Vec<Title>> {
    let lists = each(app, |s, _| async move {
        let query = Params::new()
            .set("type", MediaType::Episode.id())
            .set("sort", "originallyAvailableAt:desc")
            .set("X-Plex-Container-Start", 0)
            .set("X-Plex-Container-Size", count);
        Ok(s.library_all(&query).await?.metadata)
    })
    .await?;
    let mut titles = merge(lists, |_, _| false);
    titles.retain(|t| t.item.originally_available_at.is_some() && t.item.kind() == "episode");
    titles.sort_by(|a, b| b.item.originally_available_at.cmp(&a.item.originally_available_at));
    discovery::drop_hidden(app, &mut titles);
    titles.truncate(count as usize);
    Ok(titles)
}

/// The names of the servers that have each of `guids`.
pub async fn availability(app: &AppState, guids: &[String]) -> Result<HashMap<String, Vec<Title>>> {
    let mut out: HashMap<String, Vec<Title>> = HashMap::new();
    let found = each(app, |s, _| async move {
        // A few at a time per server: there is no way to ask for several guids at once.
        Ok(futures::stream::iter(guids.to_vec())
            .map(|g| {
                let s = s.clone();
                async move {
                    let items = s.find_by_guid(&g).await.unwrap_or_default();
                    (g, items)
                }
            })
            .buffer_unordered(6)
            .collect::<Vec<_>>()
            .await)
    })
    .await?;
    for (target, list) in found {
        for (guid, items) in list {
            if let Some(mut item) = items.into_iter().find(|m| m.guid.as_deref() == Some(guid.as_str())) {
                item.set_server_id((!target.current).then_some(target.id.as_str()));
                out.entry(guid).or_default().push(Title { item, servers: vec![target.name.clone()] });
            }
        }
    }
    Ok(out)
}

// Home ----------------------------------------------------------------------------------

/// The rows of Home: the server's own, with every server's Continue Watching and Recently Added
/// in place of its own when that is turned on, and rows made from saved views at the end.
/// Titles marked as not interesting are left out.
pub async fn home(app: &AppState) -> Result<Vec<Hub>> {
    let server = app.server()?;
    let row = |id: String, title: &str, items: Vec<Metadata>| Hub { hub_identifier: Some(id), title: Some(title.into()), size: Some(items.len() as i64), metadata: items, ..Default::default() };
    let several = app.settings().unified.home && app.session().is_some_and(|s| s.servers.len() > 1);
    let merged = async {
        if !several {
            return Vec::new();
        }
        let (going, added) = tokio::join!(continue_watching(app, 24), recently_added(app, 30));
        [("patina.continue", "Continue Watching", going), ("patina.recentlyadded", "Recently Added", added)]
            .into_iter()
            .filter_map(|(id, title, list)| {
                let items: Vec<Metadata> = list.ok()?.into_iter().map(|t| t.item).collect();
                Some(row(id.into(), title, items))
            })
            .collect()
    };
    let (own, merged, made) = tokio::join!(server.home_hubs(20), merged, discovery::home_rows(app, 20));
    // What one server says replaces nothing when the merged rows could not be made.
    let own = own?.into_iter().filter(|h| merged.len() < 2 || !is_common(h));
    let mut out: Vec<Hub> = merged.iter().cloned().chain(own).chain(made.into_iter().map(|r| row(format!("patina.view.{}", r.id), &r.title, r.items))).collect();
    for hub in &mut out {
        discovery::drop_hidden_items(app, &mut hub.metadata);
    }
    out.retain(|h| !h.metadata.is_empty() || !h.directory.is_empty());
    Ok(out)
}

/// The rows of one server that the merged ones stand for.
fn is_common(h: &Hub) -> bool {
    let id = h.hub_identifier.as_deref().unwrap_or("").to_ascii_lowercase();
    ["continue", "ondeck", "recentlyadded"].iter().any(|s| id.contains(s))
}

// Combined libraries ------------------------------------------------------------------

/// How a combined library is listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Sort {
    Title,
    Added,
    Released,
    Rating,
}

impl Sort {
    pub const ALL: [Sort; 4] = [Sort::Title, Sort::Added, Sort::Released, Sort::Rating];

    pub fn label(self) -> &'static str {
        match self {
            Sort::Title => "Title",
            Sort::Added => "Recently added",
            Sort::Released => "Release date",
            Sort::Rating => "Rating",
        }
    }

    fn plex(self) -> &'static str {
        match self {
            Sort::Title => "titleSort",
            Sort::Added => "addedAt:desc",
            Sort::Released => "originallyAvailableAt:desc",
            Sort::Rating => "audienceRating:desc",
        }
    }

    /// Whether `a` is listed before `b`.
    fn before(self, a: &Metadata, b: &Metadata) -> bool {
        match self {
            Sort::Title => sort_title(a) < sort_title(b),
            Sort::Added => a.added_at > b.added_at,
            Sort::Released => a.originally_available_at > b.originally_available_at,
            Sort::Rating => a.audience_rating.unwrap_or(0.0) > b.audience_rating.unwrap_or(0.0),
        }
    }
}

fn sort_title(m: &Metadata) -> String {
    let title = m.title_sort.as_deref().unwrap_or(m.title()).to_lowercase();
    match m.title_sort {
        Some(_) => title,
        None => ["the ", "a ", "an "].iter().find_map(|p| title.strip_prefix(p)).map(str::to_string).unwrap_or(title),
    }
}

/// One library being read page by page.
struct Feed {
    server: Option<PlexServer>,
    target: Target,
    section: String,
    ahead: VecDeque<Metadata>,
    next: u32,
    done: bool,
}

const FEED_PAGE: u32 = 200;

/// Several libraries merged in order, read only as far as someone has scrolled.
struct Merged {
    feeds: Vec<Feed>,
    kind: u32,
    sort: Sort,
    unwatched: bool,
    titles: Vec<Title>,
    /// Where each title already listed is.
    seen: HashMap<String, usize>,
    /// The libraries' own totals, counting duplicates.
    total: usize,
    /// Ids of the servers that answered so far.
    answered: HashSet<String>,
    made: Instant,
}

impl Merged {
    /// Read until `want` titles are known or the libraries are exhausted.
    async fn fill(&mut self, want: usize) -> Result<()> {
        while self.titles.len() < want {
            let (kind, sort, unwatched) = (self.kind, self.sort, self.unwatched);
            let pages = futures::future::join_all(self.feeds.iter_mut().filter(|f| f.ahead.is_empty() && !f.done).map(|f| async move {
                let read = async {
                    let Some(server) = &f.server else { return Ok(0) };
                    let q = LibraryQuery { kind: Some(kind), sort: Some(sort.plex().into()), unwatched, filters: Params::new(), start: f.next, size: FEED_PAGE };
                    let page = tokio::time::timeout(PER_SERVER * 2, server.section_items(&f.section, &q)).await.map_err(|_| anyhow!("{} took too long to answer.", f.target.name))??;
                    let got = page.metadata.len() as u32;
                    let first = f.next == 0;
                    f.next += got;
                    f.done = got == 0 || page.total_size.map_or(got < FEED_PAGE, |t| i64::from(f.next) >= t);
                    f.ahead.extend(page.metadata);
                    Ok::<usize, anyhow::Error>(if first { page.total_size.unwrap_or(i64::from(got)).max(0) as usize } else { 0 })
                };
                let result = read.await;
                // The others go on without a library that can't be read.
                f.done |= result.is_err();
                result.map_err(|e| (f.target.id.clone(), e))
            }))
            .await;
            for page in pages {
                match page {
                    Ok(n) => self.total += n,
                    Err((id, e)) => {
                        tracing::debug!("a combined library goes on without a server: {e:#}");
                        self.answered.remove(&id);
                        if self.answered.is_empty() && self.titles.is_empty() && self.feeds.iter().all(|f| f.ahead.is_empty()) {
                            return Err(e);
                        }
                    }
                }
            }
            if !self.step() {
                break;
            }
        }
        Ok(())
    }

    /// Move heads into the list until a feed runs dry; false when nothing is left.
    fn step(&mut self) -> bool {
        loop {
            let mut best: Option<usize> = None;
            for (i, f) in self.feeds.iter().enumerate() {
                let Some(head) = f.ahead.front() else {
                    if f.done {
                        continue;
                    }
                    return true;
                };
                if best.is_none_or(|b| self.sort.before(head, &self.feeds[b].ahead[0])) {
                    best = Some(i);
                }
            }
            let Some(i) = best else { return false };
            let f = &mut self.feeds[i];
            let Some(mut item) = f.ahead.pop_front() else { return false };
            item.set_server_id((!f.target.current).then_some(f.target.id.as_str()));
            let name = f.target.name.clone();
            match self.seen.entry(group_key(&item)) {
                std::collections::hash_map::Entry::Occupied(e) => {
                    let t = &mut self.titles[*e.get()];
                    if !t.servers.contains(&name) {
                        t.servers.push(name);
                    }
                    self.total = self.total.saturating_sub(1);
                }
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(self.titles.len());
                    self.titles.push(Title { item, servers: vec![name] });
                }
            }
        }
    }
}

/// Part of a combined library.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub titles: Vec<Title>,
    /// How many titles there are, as far as is known: exact once everything was read.
    pub total: usize,
    /// Servers that did not answer and are missing from the list.
    pub missing: Vec<String>,
}

/// `size` titles from `start` of every server's movies or shows as one library.
pub async fn library(app: &AppState, kind: MediaType, sort: Sort, unwatched: bool, start: usize, size: usize) -> Result<Page> {
    let name = if kind == MediaType::Show { "show" } else { "movie" };
    // Items of the connected server are untagged, so a listing is only good while it is connected.
    let session = app.session().ok_or_else(|| anyhow!("Not connected to a server."))?;
    let key = format!("{}:{}:{name}:{sort:?}:{unwatched}", crate::offline::account(&session), session.server_id);
    let cell = app.unified.listings.lock().unwrap().get(&key).cloned();
    let cell = match cell {
        // Starting over after a while reads the servers again.
        Some(cell) if start > 0 || cell.lock().await.made.elapsed() < Duration::from_secs(60) => cell,
        _ => {
            let found = each(app, |s, t| async move {
                let sections = s.sections().await?;
                let mine = sections.into_iter().filter(|d| d.kind.as_deref() == Some(name)).filter_map(|d| d.key);
                Ok(mine.map(|section| Feed { server: Some(s.clone()), target: t.clone(), section, ahead: VecDeque::new(), next: 0, done: false }).collect::<Vec<_>>())
            })
            .await?;
            let answered = found.iter().map(|(t, _)| t.id.clone()).collect();
            let feeds = found.into_iter().flat_map(|(_, f)| f).collect();
            let merged = Merged { feeds, kind: kind.id(), sort, unwatched, titles: Vec::new(), seen: HashMap::new(), total: 0, answered, made: Instant::now() };
            let cell = std::sync::Arc::new(tokio::sync::Mutex::new(merged));
            app.unified.listings.lock().unwrap().insert(key.clone(), cell.clone());
            cell
        }
    };
    let mut merged = cell.lock().await;
    if let Err(e) = merged.fill(start + size).await {
        // Ask again next time.
        app.unified.listings.lock().unwrap().remove(&key);
        return Err(e);
    }
    let missing = members(app).into_iter().filter(|t| !merged.answered.contains(&t.id)).map(|t| t.name).collect();
    let finished = merged.feeds.iter().all(|f| f.done && f.ahead.is_empty());
    Ok(Page {
        titles: merged.titles.iter().skip(start).take(size).cloned().collect(),
        total: if finished { merged.titles.len() } else { merged.total.max(merged.titles.len()) },
        missing,
    })
}

// Servers -------------------------------------------------------------------------------

/// How a server is doing right now.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    pub id: String,
    pub name: String,
    pub current: bool,
    /// Used together with the others.
    pub included: bool,
    pub reachable: bool,
    /// How long it took to answer.
    pub latency_ms: Option<u64>,
    /// `local`, `remote` or `relay`.
    pub connection: Option<String>,
    /// Measured speed, in kilobits per second.
    pub kbps: Option<u32>,
    pub version: Option<String>,
    pub error: Option<String>,
}

impl Health {
    /// "12 ms · local · 94 Mbps".
    pub fn detail(&self) -> String {
        if !self.reachable {
            return self.error.clone().unwrap_or_else(|| "Not reachable".into());
        }
        let mut bits = Vec::new();
        bits.extend(self.latency_ms.map(|ms| format!("{ms} ms")));
        bits.extend(self.connection.clone());
        bits.extend(self.kbps.map(|k| if k >= 1000 { format!("{:.0} Mbps", f64::from(k) / 1000.0) } else { format!("{k} kbps") }));
        bits.join(" · ")
    }
}

/// Ask every server of the account how it is, in the preferred order.
pub async fn health(app: &AppState) -> Vec<Health> {
    let Some(session) = app.session() else { return Vec::new() };
    let settings = app.settings().unified;
    let mut all = xsearch::targets(app);
    sort_servers(&mut all, &settings.order);
    let session = &session;
    let excluded = &settings.excluded;
    futures::stream::iter(all)
        .map(|t| async move {
            let mut h = Health {
                included: !excluded.contains(&t.id),
                id: t.id.clone(),
                name: t.name.clone(),
                current: t.current,
                reachable: false,
                latency_ms: None,
                connection: None,
                kbps: None,
                version: None,
                error: None,
            };
            let ask = async {
                let server = servers::server_for(app, Some(&t.id)).await?;
                let began = Instant::now();
                let identity = server.identity().await?;
                Ok::<_, anyhow::Error>((server, began.elapsed(), identity))
            };
            match tokio::time::timeout(PER_SERVER, ask).await {
                Ok(Ok((server, took, identity))) => {
                    let kind = controls::connection_info_of(session, &server, &t.id).kind;
                    h.reachable = true;
                    h.latency_ms = Some(took.as_millis() as u64);
                    h.kbps = network::speed(&t.id, &kind).map(|s| s.kbps);
                    h.connection = Some(kind);
                    h.version = identity.version;
                }
                Ok(Err(e)) => h.error = Some(if t.online { crate::failure::explain_error(&e).1 } else { "Not running".into() }),
                Err(_) => h.error = Some("Took too long to answer".into()),
            }
            h
        })
        .buffered(xsearch::CONCURRENCY)
        .collect()
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn target(id: &str, current: bool) -> Target {
        Target { id: id.into(), name: id.to_uppercase(), current, online: true }
    }

    fn item(key: &str, title: &str, extra: serde_json::Value) -> Metadata {
        let mut v = json!({ "ratingKey": key, "type": "movie", "title": title, "guid": format!("plex://movie/{title}") });
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn preferred_order_then_current_then_name() {
        let mut list = vec![target("a", false), target("b", true), target("c", false), target("d", false)];
        sort_servers(&mut list, &["d".into()]);
        assert_eq!(list.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["d", "b", "a", "c"]);
    }

    #[test]
    fn a_title_on_two_servers_is_listed_once_with_the_copy_watched_last() {
        let lists = || {
            vec![
                (target("a", true), vec![item("1", "Film", json!({ "lastViewedAt": 5 })), item("2", "Other", json!({}))]),
                (target("b", false), vec![item("9", "Film", json!({ "lastViewedAt": 8 }))]),
            ]
        };
        let plain = merge(lists(), |_, _| false);
        assert_eq!(plain.len(), 2);
        assert_eq!((plain[0].item.rating_key(), plain[0].item.server_id()), ("1", None));
        assert_eq!(plain[0].servers, ["A", "B"]);
        let newest = merge(lists(), |a, b| a.last_viewed_at > b.last_viewed_at);
        assert_eq!((newest[0].item.rating_key(), newest[0].item.server_id()), ("9", Some("b")));
        assert_eq!(newest[0].servers, ["B", "A"]);
    }

    #[test]
    fn libraries_merge_in_order_and_wait_for_a_feed_that_ran_dry() {
        let feed = |t: Target, titles: &[&str], done| Feed {
            server: None,
            target: t,
            section: "1".into(),
            ahead: titles.iter().map(|x| item(x, x, json!({}))).collect(),
            next: 0,
            done,
        };
        let mut m = Merged {
            feeds: vec![feed(target("a", true), &["Alien", "The Birds", "Dune"], true), feed(target("b", false), &["Alien", "Coco"], false)],
            kind: 1,
            sort: Sort::Title,
            unwatched: false,
            titles: vec![],
            seen: HashMap::new(),
            total: 5,
            answered: HashSet::new(),
            made: Instant::now(),
        };
        assert!(m.step(), "the second library has more to read");
        assert_eq!(m.titles.iter().map(|t| t.item.title()).collect::<Vec<_>>(), ["Alien", "The Birds", "Coco"]);
        assert_eq!(m.titles[0].servers, ["A", "B"]);
        m.feeds[1].done = true;
        assert!(!m.step());
        assert_eq!(m.titles.last().unwrap().item.title(), "Dune");
        assert_eq!(m.total, 4);
    }

    #[tokio::test]
    async fn a_library_that_cannot_be_read_does_not_take_the_others_along() {
        let gone = PlexServer::new(patina_plex::ClientInfo::new("t", "Patina", "t"), "http://127.0.0.1:1", "t").unwrap();
        let feed = |t: Target, server, ahead: Vec<Metadata>| Feed { server, target: t, section: "1".into(), done: !ahead.is_empty(), ahead: ahead.into(), next: 0 };
        let merged = |feeds: Vec<Feed>| Merged {
            answered: feeds.iter().map(|f| f.target.id.clone()).collect(),
            feeds,
            kind: 1,
            sort: Sort::Title,
            unwatched: false,
            titles: vec![],
            seen: HashMap::new(),
            total: 0,
            made: Instant::now(),
        };
        let mut m = merged(vec![feed(target("a", true), None, vec![item("1", "Alien", json!({}))]), feed(target("b", false), Some(gone.clone()), vec![])]);
        m.fill(10).await.unwrap();
        assert_eq!(m.titles.len(), 1);
        assert_eq!(m.answered, HashSet::from(["a".to_string()]));
        // Nor another library of the same server.
        let mut m = merged(vec![feed(target("a", true), None, vec![item("1", "Alien", json!({}))]), feed(target("a", true), Some(gone.clone()), vec![])]);
        m.fill(10).await.unwrap();
        assert_eq!(m.titles.len(), 1);
        assert!(merged(vec![feed(target("b", false), Some(gone), vec![])]).fill(10).await.is_err(), "nothing answered at all");
    }
}
