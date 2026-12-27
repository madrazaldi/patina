//! Personal history aggregates. Plex supplies title durations, not viewing time telemetry.
use super::pick::{self, PickQuery};
use crate::AppState;
use anyhow::{Context, Result};
use chrono::{DateTime, Datelike};
use patina_plex::{HistoryQuery, Metadata};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};

#[derive(Serialize, Default, Clone)]
pub struct Summary {
    pub plays: usize,
    pub rewatches: usize,
    pub completed: usize,
    pub known_completion: usize,
    pub estimated_minutes: u64,
    pub days: BTreeMap<String, u64>,
    pub months: BTreeMap<String, u64>,
    pub years: BTreeMap<String, u64>,
    pub movies: BTreeMap<String, usize>,
    pub shows: BTreeMap<String, usize>,
    pub genres: BTreeMap<String, usize>,
}

pub fn summarize(items: &[Metadata], year: Option<i32>) -> Summary {
    let mut s = Summary::default();
    let mut seen = HashSet::new();
    for m in items {
        let Some(date) = m.viewed_at.and_then(|t| DateTime::from_timestamp(t, 0)) else { continue };
        if year.is_some_and(|y| y != date.year()) {
            continue;
        }
        s.plays += 1;
        if !seen.insert(super::xsearch::group_key(m)) {
            s.rewatches += 1;
        }
        if m.view_count.is_some() || m.view_offset.is_some() {
            s.known_completion += 1;
            s.completed += usize::from(m.is_watched());
        }
        let duration = m.duration.unwrap_or(0).max(0);
        let minutes = m.view_offset.filter(|n| *n > 0).unwrap_or(duration).min(duration) as u64 / 60000;
        s.estimated_minutes += minutes;
        for (map, format) in [(&mut s.days, "%F"), (&mut s.months, "%Y-%m"), (&mut s.years, "%Y")] {
            *map.entry(date.format(format).to_string()).or_default() += minutes;
        }
        if m.kind() == "movie" {
            *s.movies.entry(m.title().to_owned()).or_default() += 1;
        }
        if let Some(show) = &m.grandparent_title
            && m.kind() == "episode"
        {
            *s.shows.entry(show.clone()).or_default() += 1;
        }
        for genre in m.genres.iter().filter_map(|g| g.tag.clone()) {
            *s.genres.entry(genre).or_default() += 1;
        }
    }
    s
}

pub async fn history(app: &AppState, year: Option<i32>) -> Result<Summary> {
    history_page_range(app, year, 100_000).await
}

async fn history_page_range(app: &AppState, year: Option<i32>, limit: u32) -> Result<Summary> {
    let session = app.session().context("Sign in first")?;
    // Plex server owners have the local history account 1.
    let account_id = if session.owned { 1 } else { session.user.as_ref().and_then(|u| u.id).context("No personal history identity")? };
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    for start in (0..limit).step_by(200) {
        let mc = session.server.history(&HistoryQuery { account_id: Some(account_id), start, size: 200, ..Default::default() }).await?;
        let more = mc.has_more() || mc.metadata.len() == 200;
        let before = items.len();
        items.extend(
            mc.metadata
                .into_iter()
                .filter(|m| m.account_id.is_none_or(|id| id == account_id))
                .filter(|m| seen.insert((m.history_key.clone(), m.rating_key.clone(), m.viewed_at))),
        );
        if !more || before == items.len() {
            break;
        }
    }
    Ok(summarize(&items, year))
}

pub fn ranked(map: &BTreeMap<String, usize>) -> Vec<(&str, usize)> {
    let mut pairs: Vec<_> = map.iter().map(|(name, &n)| (name.as_str(), n)).collect();
    pairs.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    pairs
}

pub async fn tonight(app: &AppState, minutes: u32, theme: Option<String>) -> Result<Vec<Metadata>> {
    let mut genres = theme.into_iter().collect::<Vec<_>>();
    if genres.is_empty()
        && let Ok(s) = history_page_range(app, None, 200).await
    {
        genres = ranked(&s.genres).into_iter().take(3).map(|(k, _)| k.to_owned()).collect();
    }
    let mut q = PickQuery { max_minutes: Some(minutes), genres, count: 12, ..Default::default() };
    let mut items = pick::pick(app, &q).await?.items;
    if items.is_empty() && q.genres.len() > 1 {
        q.genres.clear();
        items = pick::pick(app, &q).await?.items;
    }
    items.retain(|m| m.user_rating.is_none_or(|rating| rating > 3.0));
    Ok(items)
}

#[test]
fn year_and_rewatches() {
    let m = Metadata {
        title: Some("Title".into()),
        kind: Some("movie".into()),
        duration: Some(600000),
        viewed_at: Some(1),
        ..Default::default()
    };
    let items = [m.clone(), m];
    let s = summarize(&items, Some(1970));
    assert_eq!((s.plays, s.rewatches, s.estimated_minutes), (2, 1, 20));
    assert_eq!(s.days["1970-01-01"], 20);
    assert_eq!(summarize(&items, Some(1971)).plays, 0);
}
