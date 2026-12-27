//! Finding something to watch: tonight's picks, recommendations from what was watched before,
//! themed movie nights, unfinished shows, a random episode and the release calendar. Titles
//! marked "not interested" are left out of all of it.
//!
//! Recommendations are worked out here, from the account's own servers; nothing about what is
//! watched is sent anywhere else.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use anyhow::{Result, anyhow};
use chrono::{Local, NaiveDate};
use futures::StreamExt;
use patina_plex::{LibraryQuery, MediaType, Metadata, Params};
use serde::{Deserialize, Serialize};

use crate::ops::pick::{self, PickKind, PickQuery};
use crate::ops::xsearch::group_key;
use crate::state::AppState;
use crate::unified::{self, Title};
use crate::{config, offline, storage};

// Not interested --------------------------------------------------------------------

/// A title someone does not want suggested again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hidden {
    pub account: String,
    /// What identifies it on any server ([`group_key`]).
    pub key: String,
    pub title: String,
    pub at: i64,
}

fn path() -> PathBuf {
    config::config_dir().join("hidden.json")
}

fn account(app: &AppState) -> Result<String> {
    app.session().map(|s| offline::account(&s)).ok_or_else(|| anyhow!("Not connected to a server."))
}

/// The key a title is hidden by: an episode or season hides its show.
fn hide_key(m: &Metadata) -> (String, String) {
    let up = |guid: &Option<String>, title: &Option<String>| {
        let title = title.clone().unwrap_or_default();
        (guid.clone().unwrap_or_else(|| group_key(&Metadata { kind: Some("show".into()), title: Some(title.clone()), ..Default::default() })), title)
    };
    match m.kind() {
        "episode" => up(&m.grandparent_guid, &m.grandparent_title),
        "season" => up(&m.parent_guid, &m.parent_title),
        _ => (group_key(m), m.title().to_string()),
    }
}

/// The hidden titles of the signed-in account, latest first.
pub fn hidden(app: &AppState) -> Vec<Hidden> {
    let Ok(account) = account(app) else { return Vec::new() };
    let mut list: Vec<Hidden> = storage::read_json(&path()).unwrap_or_else(|e| {
        tracing::error!("hidden titles: {e:#}");
        Vec::new()
    });
    list.retain(|h| h.account == account);
    list.sort_by_key(|h| std::cmp::Reverse(h.at));
    list
}

/// Leave a title out of suggestions from now on. Returns what was hidden.
pub fn hide(app: &AppState, item: &Metadata) -> Result<String> {
    let account = account(app)?;
    let (key, title) = hide_key(item);
    let entry = Hidden { account: account.clone(), key: key.clone(), title: title.clone(), at: offline::now() };
    storage::update_json::<Vec<Hidden>, _>(&path(), |list| {
        list.retain(|h| !(h.account == account && h.key == key));
        list.push(entry);
    })?;
    app.bump();
    Ok(title)
}

pub fn unhide(app: &AppState, key: &str) -> Result<()> {
    let account = account(app)?;
    storage::update_json::<Vec<Hidden>, _>(&path(), |list| list.retain(|h| !(h.account == account && h.key == key)))?;
    app.bump();
    Ok(())
}

pub fn is_hidden(app: &AppState, item: &Metadata) -> bool {
    let key = hide_key(item).0;
    hidden(app).iter().any(|h| h.key == key)
}

/// Remove hidden titles from a list.
pub fn drop_hidden(app: &AppState, titles: &mut Vec<Title>) {
    let keys: HashSet<String> = hidden(app).into_iter().map(|h| h.key).collect();
    if !keys.is_empty() {
        titles.retain(|t| !keys.contains(&hide_key(&t.item).0));
    }
}

/// Leave hidden titles out of a server's own list.
pub fn drop_hidden_items(app: &AppState, items: &mut Vec<Metadata>) {
    let keys: HashSet<String> = hidden(app).into_iter().map(|h| h.key).collect();
    if !keys.is_empty() {
        items.retain(|m| !keys.contains(&hide_key(m).0));
    }
}

// Taste ---------------------------------------------------------------------------------

/// What someone tends to watch: weights by genre and by the people in it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Taste {
    genres: HashMap<String, f64>,
    people: HashMap<String, f64>,
    /// The titles it was learned from.
    seen: HashSet<String>,
}

impl Taste {
    /// Learn from watched titles, latest first: recent and rewatched ones count for more, and a
    /// bad rating counts against.
    pub fn learn(watched: &[Metadata]) -> Self {
        let mut t = Taste::default();
        for (i, m) in watched.iter().enumerate() {
            let mut w = 1.0 / (1.0 + i as f64 / 25.0);
            w *= 1.0 + (m.view_count.unwrap_or(1).clamp(1, 5) - 1) as f64 * 0.25;
            if let Some(r) = m.user_rating {
                w *= (r - 5.0) / 2.5;
            }
            for g in m.genres.iter().filter_map(|g| g.tag.as_ref()) {
                *t.genres.entry(g.to_lowercase()).or_default() += w / m.genres.len() as f64;
            }
            for p in people(m) {
                *t.people.entry(p).or_default() += w;
            }
            t.seen.insert(group_key(m));
        }
        let most = t.genres.values().cloned().fold(0.0, f64::max);
        if most > 0.0 {
            t.genres.values_mut().for_each(|v| *v /= most);
        }
        t
    }

    /// How well a title suits, from about 0 to 1.5, and the main reason.
    pub fn score(&self, m: &Metadata) -> (f64, Option<String>) {
        let genres: Vec<(f64, &str)> =
            m.genres.iter().filter_map(|g| g.tag.as_deref()).map(|g| (self.genres.get(&g.to_lowercase()).copied().unwrap_or(0.0), g)).collect();
        let mean = if genres.is_empty() { 0.0 } else { genres.iter().map(|(w, _)| w).sum::<f64>() / genres.len() as f64 };
        let known = people(m).into_iter().filter_map(|p| self.people.get(&p).map(|w| (*w, p))).max_by(|a, b| a.0.total_cmp(&b.0));
        let person = known.as_ref().map_or(0.0, |(w, _)| (w / 3.0).clamp(-0.3, 0.3));
        let rating = m.audience_rating.or(m.rating).map_or(0.0, |r| (r - 6.0) / 20.0);
        let reason = match (known, genres.iter().max_by(|a, b| a.0.total_cmp(&b.0))) {
            (Some((w, name)), _) if w > 0.9 => Some(format!("With {name}")),
            (_, Some((w, g))) if *w > 0.4 => Some(format!("You watch a lot of {g}")),
            _ if rating > 0.1 => Some("Highly rated".to_string()),
            _ => None,
        };
        (mean + person + rating, reason)
    }
}

fn people(m: &Metadata) -> Vec<String> {
    let directors = m.directors.iter().filter_map(|t| t.tag.clone());
    directors.chain(m.roles.iter().take(4).filter_map(|t| t.tag.clone())).collect()
}

/// What this account has watched on its servers, latest first.
async fn taste(app: &AppState) -> Result<Taste> {
    let lists = unified::each(app, |s, _| async move {
        let mut all = Vec::new();
        for d in s.sections().await? {
            let kind = match d.kind.as_deref() {
                Some("movie") => MediaType::Movie,
                Some("show") => MediaType::Show,
                _ => continue,
            };
            let q = LibraryQuery { kind: Some(kind.id()), sort: Some("lastViewedAt:desc".into()), size: 100, ..Default::default() };
            all.extend(s.section_items(d.key.as_deref().unwrap_or_default(), &q).await.map(|p| p.metadata).unwrap_or_default());
        }
        Ok(all)
    })
    .await?;
    let mut watched: Vec<Metadata> = lists.into_iter().flat_map(|(_, l)| l).filter(|m| m.last_viewed_at.is_some()).collect();
    watched.sort_by_key(|m| std::cmp::Reverse(m.last_viewed_at));
    Ok(Taste::learn(&watched))
}

/// Unwatched titles of a kind from every server: a random sample with the newest ones in it.
async fn unwatched(app: &AppState, kind: MediaType, filters: Params) -> Result<Vec<Title>> {
    let name = if kind == MediaType::Show { "show" } else { "movie" };
    let filters = &filters;
    let lists = unified::each(app, |s, _| async move {
        let mut all = Vec::new();
        for d in s.sections().await?.iter().filter(|d| d.kind.as_deref() == Some(name)) {
            for (sort, size) in [("random", 150), ("addedAt:desc", 40)] {
                let q = LibraryQuery { kind: Some(kind.id()), sort: Some(sort.into()), unwatched: true, filters: filters.clone(), start: 0, size };
                all.extend(s.section_items(d.key.as_deref().unwrap_or_default(), &q).await.map(|p| p.metadata).unwrap_or_default());
            }
        }
        Ok(all)
    })
    .await?;
    let mut seen = HashSet::new();
    let mut out: Vec<Title> = Vec::new();
    for (target, items) in lists {
        for mut item in items {
            // Servers that ignore the filter are checked here.
            if item.view_count.unwrap_or(0) > 0 || item.viewed_leaf_count.unwrap_or(0) > 0 || !seen.insert(group_key(&item)) {
                continue;
            }
            item.set_server_id((!target.current).then_some(target.id.as_str()));
            out.push(Title { item, servers: vec![target.name.clone()] });
        }
    }
    unified_hidden(app, &mut out);
    Ok(out)
}

fn unified_hidden(app: &AppState, out: &mut Vec<Title>) {
    drop_hidden(app, out);
}

/// A title worth watching, and why.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Suggestion {
    pub item: Metadata,
    pub reason: String,
    pub servers: Vec<String>,
}

fn suggest(mut titles: Vec<Title>, taste: &Taste, count: usize) -> Vec<Suggestion> {
    titles.retain(|t| !taste.seen.contains(&group_key(&t.item)));
    let mut scored: Vec<(f64, Suggestion)> = titles
        .into_iter()
        .map(|t| {
            let (score, reason) = taste.score(&t.item);
            let reason = reason.unwrap_or_else(|| "Something different".into());
            (score, Suggestion { item: t.item, reason, servers: t.servers })
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.truncate(count);
    scored.into_iter().map(|(_, s)| s).collect()
}

/// Unwatched movies or shows that suit what this account has watched.
pub async fn recommended(app: &AppState, kind: MediaType, count: usize) -> Result<Vec<Suggestion>> {
    let (taste, titles) = tokio::join!(taste(app), unwatched(app, kind, Params::new()));
    Ok(suggest(titles?, &taste.unwrap_or_default(), count))
}

// Tonight ---------------------------------------------------------------------------------

/// How long what is left of an item runs, in minutes.
fn minutes_left(m: &Metadata) -> Option<i64> {
    let whole = m.duration.filter(|d| *d > 0)?;
    Some(((whole - m.view_offset.unwrap_or(0)).max(0) + 59_999) / 60_000)
}

/// Up to `count` things to watch in `minutes` (any length when `None`): what is half watched and
/// the next episodes first, then films that suit.
pub async fn tonight(app: &AppState, minutes: Option<u32>, count: usize) -> Result<Vec<Suggestion>> {
    let filters = minutes.map_or_else(Params::new, |m| Params::new().set("duration<<", u64::from(m) * 60_000));
    let (going, taste, films) = tokio::join!(unified::continue_watching(app, 20), taste(app), unwatched(app, MediaType::Movie, filters));
    let going = match (going, &films) {
        (Err(e), Err(_)) => return Err(e),
        (going, _) => going.unwrap_or_default(),
    };
    Ok(tonight_of(going, films.unwrap_or_default(), &taste.unwrap_or_default(), minutes, count))
}

fn tonight_of(going: Vec<Title>, films: Vec<Title>, taste: &Taste, minutes: Option<u32>, count: usize) -> Vec<Suggestion> {
    let fits = |m: &Metadata| match (minutes, minutes_left(m)) {
        (Some(limit), Some(left)) => left <= i64::from(limit),
        (Some(_), None) => false,
        (None, _) => true,
    };
    let mut out: Vec<Suggestion> = going
        .into_iter()
        .filter(|t| fits(&t.item))
        .map(|t| {
            let left = minutes_left(&t.item).unwrap_or(0);
            let reason = match (t.item.view_offset.unwrap_or(0) > 0, t.item.kind()) {
                (true, _) => format!("{left} min left"),
                (false, "episode") => match minutes {
                    // How many of these fit is what decides an evening.
                    Some(m) if left > 0 && i64::from(m) / left > 1 => format!("Next episode · time for {}", i64::from(m) / left),
                    _ => "Next episode".into(),
                },
                _ => "Next up".into(),
            };
            Suggestion { item: t.item, reason, servers: t.servers }
        })
        .take(count.div_ceil(2))
        .collect();
    let begun: HashSet<String> = out.iter().map(|s| hide_key(&s.item).0).collect();
    let films: Vec<Title> = films.into_iter().filter(|t| fits(&t.item) && !begun.contains(&hide_key(&t.item).0)).collect();
    let room = count.saturating_sub(out.len());
    out.extend(suggest(films, taste, room));
    out
}

/// A themed evening of movies.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Night {
    pub theme: String,
    pub items: Vec<Metadata>,
    pub minutes: i64,
}

/// Its name, the genres it takes and the years.
type Theme = (&'static str, &'static [&'static str], Option<(i64, i64)>);

/// The themes a movie night can have.
pub const THEMES: &[Theme] = &[
    ("Laugh out loud", &["Comedy"], None),
    ("Edge of your seat", &["Thriller", "Mystery", "Suspense"], None),
    ("Out of this world", &["Science Fiction", "Sci-Fi", "Fantasy"], None),
    ("Family night", &["Family", "Animation"], None),
    ("Fright night", &["Horror"], None),
    ("Heists and crooks", &["Crime"], None),
    ("Big adventures", &["Adventure", "Action"], None),
    ("Love stories", &["Romance"], None),
    ("True stories", &["Documentary", "Biography", "History"], None),
    ("Back to the 80s", &[], Some((1980, 1989))),
    ("The 90s again", &[], Some((1990, 1999))),
    ("Golden oldies", &[], Some((1900, 1969))),
];

/// Two or three movies on a theme (a random one when `None`) that fit in an evening.
pub async fn movie_night(app: &AppState, theme: Option<&str>, minutes: u32) -> Result<Night> {
    let mut themes: Vec<usize> = (0..THEMES.len()).collect();
    fastrand::shuffle(&mut themes);
    if let Some(name) = theme {
        themes.retain(|i| THEMES[*i].0.eq_ignore_ascii_case(name));
        anyhow::ensure!(!themes.is_empty(), "There is no theme called “{name}”.");
    }
    let hidden: HashSet<String> = hidden(app).into_iter().map(|h| h.key).collect();
    for i in themes {
        let (name, genres, years) = THEMES[i];
        let query = PickQuery {
            kind: PickKind::Movie,
            unwatched: false,
            genres: genres.iter().map(|g| g.to_string()).collect(),
            year_min: years.map(|y| y.0),
            year_max: years.map(|y| y.1),
            count: 12,
            ..Default::default()
        };
        let found = pick::pick(app, &query).await?.items.into_iter().filter(|m| !hidden.contains(&group_key(m))).collect();
        let items = evening(found, i64::from(minutes));
        if items.len() >= 2 || theme.is_some() && !items.is_empty() {
            return Ok(Night { theme: name.into(), minutes: items.iter().filter_map(|m| m.duration).sum::<i64>() / 60_000, items });
        }
    }
    Err(anyhow!("There are not enough movies for a themed night. Try a longer evening."))
}

/// Unwatched movies first, as many as fit, three at most.
fn evening(mut found: Vec<Metadata>, minutes: i64) -> Vec<Metadata> {
    found.sort_by_key(|m| m.view_count.unwrap_or(0) > 0);
    let mut left = minutes;
    let mut out = Vec::new();
    for m in found {
        let Some(length) = m.duration.map(|d| d / 60_000).filter(|d| *d > 0 && *d <= left) else { continue };
        left -= length;
        out.push(m);
        if out.len() == 3 {
            break;
        }
    }
    out
}

/// A random unwatched episode: of `show`, or of any show that is not hidden.
pub async fn random_episode(app: &AppState, on: Option<&str>, show: Option<&str>) -> Result<Metadata> {
    let server = crate::servers::server_for(app, on).await?;
    let mut shows: Vec<String> = match show {
        Some(key) => vec![key.to_string()],
        None => {
            let query = PickQuery { kind: PickKind::Show, count: 8, ..Default::default() };
            let hidden: HashSet<String> = hidden(app).into_iter().map(|h| h.key).collect();
            pick::pick(app, &query).await?.items.into_iter().filter(|m| !hidden.contains(&group_key(m))).filter_map(|m| m.rating_key).collect()
        }
    };
    fastrand::shuffle(&mut shows);
    for key in shows {
        let mut list = server.all_leaves(&key).await?.metadata;
        // Specials are rarely what "any episode" means.
        list.retain(|m| !m.is_watched() && m.parent_index != Some(0));
        if !list.is_empty() {
            let mut episode = list.swap_remove(fastrand::usize(..list.len()));
            crate::servers::tag(app, std::slice::from_mut(&mut episode), on);
            return Ok(episode);
        }
    }
    Err(anyhow!("There is no unwatched episode."))
}

// Unfinished shows --------------------------------------------------------------------------

/// A show someone started and has episodes left of.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unfinished {
    pub item: Metadata,
    pub left: i64,
    /// Hours the rest takes.
    pub hours: f64,
    pub servers: Vec<String>,
}

/// Started shows with episodes left, the ones closest to done first.
pub async fn backlog(app: &AppState) -> Result<Vec<Unfinished>> {
    let lists = unified::each(app, |s, _| async move {
        let mut all = Vec::new();
        for d in s.sections().await?.iter().filter(|d| d.kind.as_deref() == Some("show")) {
            let q = LibraryQuery { kind: Some(MediaType::Show.id()), sort: Some("lastViewedAt:desc".into()), unwatched: true, size: 500, ..Default::default() };
            all.extend(s.section_items(d.key.as_deref().unwrap_or_default(), &q).await?.metadata);
        }
        Ok(all)
    })
    .await?;
    let mut titles: Vec<Title> = Vec::new();
    for (target, items) in lists {
        for mut item in items {
            item.set_server_id((!target.current).then_some(target.id.as_str()));
            titles.push(Title { item, servers: vec![target.name.clone()] });
        }
    }
    drop_hidden(app, &mut titles);
    Ok(unfinished(titles))
}

fn unfinished(titles: Vec<Title>) -> Vec<Unfinished> {
    let mut best: HashMap<String, Unfinished> = HashMap::new();
    for t in titles {
        let (all, seen) = (t.item.leaf_count.unwrap_or(0), t.item.viewed_leaf_count.unwrap_or(0));
        if seen == 0 || seen >= all {
            continue;
        }
        let left = all - seen;
        let hours = (left * t.item.duration.unwrap_or(40 * 60_000)) as f64 / 3_600_000.0;
        let u = Unfinished { item: t.item, left, hours: (hours * 10.0).round() / 10.0, servers: t.servers };
        // The server where more of it was watched is where it is being watched.
        match best.entry(group_key(&u.item)) {
            std::collections::hash_map::Entry::Occupied(mut e) if u.item.viewed_leaf_count > e.get().item.viewed_leaf_count => {
                e.insert(u);
            }
            std::collections::hash_map::Entry::Occupied(_) => {}
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(u);
            }
        }
    }
    let mut out: Vec<Unfinished> = best.into_values().collect();
    out.sort_by_key(|u| (u.left, std::cmp::Reverse(u.item.last_viewed_at)));
    out
}

// Calendar --------------------------------------------------------------------------------------

/// Something that comes out on a day.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Release {
    /// `2026-03-01`.
    pub date: String,
    pub item: Metadata,
    /// Why it is listed: "In your library" or "On your watchlist".
    pub source: String,
}

/// Shows asked about for the calendar.
const CALENDAR_SHOWS: usize = 40;

/// What comes out in the next `days`: episodes of the shows being watched and of shows on the
/// watchlist, and movies on the watchlist. Dates come from Plex's catalogue, so this needs a
/// plex.tv sign-in.
pub async fn calendar(app: &AppState, days: u32) -> Result<Vec<Release>> {
    let tv = app.plex_tv().map_err(|_| anyhow!("The release calendar needs a plex.tv sign-in."))?;
    let (watched, wanted) = tokio::join!(followed(app), crate::ops::lists::watchlist(app));
    let wanted = wanted.unwrap_or_default();
    let today = Local::now().date_naive();
    let until = today + chrono::Days::new(days.into());
    let mut out: Vec<Release> = Vec::new();
    let mut shows: Vec<(String, bool)> = watched.unwrap_or_default().into_iter().map(|id| (id, true)).collect();
    for m in wanted {
        if m.kind() == "movie" {
            out.extend(released(m, today, until, "On your watchlist"));
        } else if let Some(id) = m.rating_key.clone().filter(|id| !shows.iter().any(|(s, _)| s == id)) {
            shows.push((id, false));
        }
    }
    shows.truncate(CALENDAR_SHOWS);
    let tv = &tv;
    let found: Vec<Vec<Release>> = futures::stream::iter(shows)
        .map(|(id, here)| async move {
            let source = if here { "In your library" } else { "On your watchlist" };
            let ask = async {
                let seasons = tv.discover_children(&id).await?;
                // Only the last season can still have episodes coming.
                let Some(last) = seasons.into_iter().filter(|s| s.index.unwrap_or(0) > 0).max_by_key(|s| s.index).and_then(|s| s.rating_key) else {
                    return Ok(Vec::new());
                };
                Ok::<_, anyhow::Error>(tv.discover_children(&last).await?)
            };
            match ask.await {
                Ok(list) => list.into_iter().filter_map(|m| released(m, today, until, source)).collect(),
                Err(e) => {
                    tracing::debug!("release dates of {id}: {e:#}");
                    Vec::new()
                }
            }
        })
        .buffer_unordered(6)
        .collect()
        .await;
    out.extend(found.into_iter().flatten());
    out.sort_by(|a, b| a.date.cmp(&b.date).then_with(|| a.item.full_title().cmp(&b.item.full_title())));
    Ok(out)
}

fn released(item: Metadata, today: NaiveDate, until: NaiveDate, source: &str) -> Option<Release> {
    let date = item.originally_available_at.as_deref()?.get(..10)?.parse::<NaiveDate>().ok()?;
    (date >= today && date <= until).then(|| Release { date: date.to_string(), source: source.into(), item })
}

/// Catalogue ids of the shows watched lately on any server.
async fn followed(app: &AppState) -> Result<Vec<String>> {
    let lists = unified::each(app, |s, _| async move {
        let mut all = Vec::new();
        for d in s.sections().await?.iter().filter(|d| d.kind.as_deref() == Some("show")) {
            let q = LibraryQuery { kind: Some(MediaType::Show.id()), sort: Some("lastViewedAt:desc".into()), size: 40, ..Default::default() };
            all.extend(s.section_items(d.key.as_deref().unwrap_or_default(), &q).await?.metadata);
        }
        Ok(all)
    })
    .await?;
    let mut shows: Vec<Metadata> = lists.into_iter().flat_map(|(_, l)| l).filter(|m| m.last_viewed_at.is_some()).collect();
    shows.sort_by_key(|m| std::cmp::Reverse(m.last_viewed_at));
    let mut ids: Vec<String> = Vec::new();
    for id in shows.iter().filter_map(|m| m.guid.as_deref()?.strip_prefix("plex://show/")) {
        if !ids.iter().any(|x| x == id) {
            ids.push(id.to_string());
        }
    }
    Ok(ids)
}

// Home rows ---------------------------------------------------------------------------------------

/// A Home row made from a saved view, with what it finds now.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub id: String,
    pub title: String,
    pub items: Vec<Metadata>,
}

/// Put a saved view on Home, or take it off.
pub fn set_home_row(app: &AppState, view: &str, on: bool) -> Result<()> {
    let scope = crate::ops::views::scope(app).ok_or_else(|| anyhow!("Not connected to a server."))?;
    app.try_update_settings(|s| {
        s.ui.home_rows.retain(|r| !(r.scope == scope && r.view == view));
        if on {
            s.ui.home_rows.push(config::HomeRow { id: format!("view:{view}"), scope, view: view.into(), title: String::new() });
        }
        Ok(())
    })
}

/// Whether a saved view is on Home.
pub fn on_home(app: &AppState, view: &str) -> bool {
    app.settings().ui.home_rows.iter().any(|r| r.view == view && Some(&r.scope) == crate::ops::views::scope(app).as_ref())
}

/// The rows the person added to Home on this server.
pub async fn home_rows(app: &AppState, count: u32) -> Vec<Row> {
    let Some(scope) = crate::ops::views::scope(app) else { return Vec::new() };
    let Ok(server) = app.server() else { return Vec::new() };
    let settings = app.settings().ui;
    let views: Vec<(config::HomeRow, crate::ops::views::SavedView)> = settings
        .home_rows
        .iter()
        .filter(|r| r.scope == scope)
        .filter_map(|r| crate::ops::views::find(&settings.saved_views, &r.view).map(|v| (r.clone(), v)))
        .collect();
    let server = &server;
    futures::stream::iter(views)
        .map(|(row, view)| async move {
            let items = server.section_items(&view.library, &view.query(count)).await.map(|p| p.metadata).unwrap_or_default();
            Row { id: row.id, title: if row.title.is_empty() { view.name } else { row.title }, items }
        })
        .buffered(4)
        .collect()
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(kind: &str, title: &str, extra: serde_json::Value) -> Metadata {
        let mut v = json!({ "ratingKey": title, "type": kind, "title": title, "guid": format!("plex://{kind}/{title}") });
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        serde_json::from_value(v).unwrap()
    }

    fn title(item: Metadata) -> Title {
        Title { item, servers: vec!["Home".into()] }
    }

    fn film(name: &str, genre: &str, minutes: i64) -> Metadata {
        item("movie", name, json!({ "Genre": [{ "tag": genre }], "duration": minutes * 60_000 }))
    }

    #[test]
    fn taste_follows_genres_people_and_ratings() {
        let mut liked = film("A", "Comedy", 90);
        liked.user_rating = Some(9.0);
        let mut hated = film("B", "Horror", 90);
        hated.user_rating = Some(1.0);
        let taste = Taste::learn(&[liked, hated]);
        let (comedy, reason) = taste.score(&film("C", "Comedy", 90));
        let (horror, _) = taste.score(&film("D", "Horror", 90));
        assert!(comedy > horror, "{comedy} {horror}");
        assert_eq!(reason.as_deref(), Some("You watch a lot of Comedy"));
        let picks = suggest(vec![title(film("D", "Horror", 90)), title(film("C", "Comedy", 90)), title(film("A", "Comedy", 90))], &taste, 5);
        assert_eq!(picks.iter().map(|p| p.item.title()).collect::<Vec<_>>(), ["C", "D"], "what was watched is not suggested");
    }

    #[test]
    fn tonight_fits_the_time_there_is() {
        let going = vec![
            title(item("movie", "Long", json!({ "duration": 180 * 60_000, "viewOffset": 150 * 60_000 }))),
            title(item("episode", "Next", json!({ "duration": 25 * 60_000 }))),
            title(item("episode", "TooLong", json!({ "duration": 95 * 60_000 }))),
        ];
        let films = vec![title(film("Short", "Drama", 80)), title(film("Epic", "Drama", 200))];
        let picks = tonight_of(going, films, &Taste::default(), Some(90), 6);
        assert_eq!(picks.iter().map(|p| p.item.title()).collect::<Vec<_>>(), ["Long", "Next", "Short"]);
        assert_eq!(picks[0].reason, "30 min left");
        assert_eq!(picks[1].reason, "Next episode · time for 3");
    }

    #[test]
    fn an_evening_holds_what_fits_with_the_unseen_first() {
        let mut seen = film("Seen", "Drama", 90);
        seen.view_count = Some(2);
        let night = evening(vec![seen, film("One", "Drama", 100), film("Huge", "Drama", 300), film("Two", "Drama", 80)], 200);
        assert_eq!(night.iter().map(|m| m.title()).collect::<Vec<_>>(), ["One", "Two"]);
    }

    #[test]
    fn unfinished_shows_are_the_started_ones() {
        let show = |name: &str, all: i64, seen: i64| title(item("show", name, json!({ "leafCount": all, "viewedLeafCount": seen, "duration": 30 * 60_000 })));
        let list = unfinished(vec![show("New", 10, 0), show("Done", 10, 10), show("Half", 10, 5), show("Nearly", 10, 9), show("Half", 10, 2)]);
        assert_eq!(list.iter().map(|u| (u.item.title(), u.left)).collect::<Vec<_>>(), [("Nearly", 1), ("Half", 5)]);
        assert_eq!(list[1].hours, 2.5);
    }

    #[test]
    fn an_episode_hides_its_show() {
        let e = item("episode", "E", json!({ "grandparentGuid": "plex://show/s", "grandparentTitle": "Show" }));
        assert_eq!(hide_key(&e), ("plex://show/s".to_string(), "Show".to_string()));
        assert_eq!(hide_key(&item("show", "s", json!({}))).0, "plex://show/s");
    }

    #[test]
    fn only_what_is_still_to_come_is_on_the_calendar() {
        let day = |d: &str| d.parse::<NaiveDate>().unwrap();
        let on = |d: &str| released(item("movie", "M", json!({ "originallyAvailableAt": d })), day("2026-01-10"), day("2026-02-10"), "x");
        assert!(on("2026-01-09").is_none());
        assert_eq!(on("2026-01-10").unwrap().date, "2026-01-10");
        assert!(on("2026-03-01").is_none());
        assert!(on("soon").is_none());
    }
}
