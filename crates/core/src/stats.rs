//! Watching statistics from the servers' own watch history: hours by day, month and year, what
//! was watched most, rewatches, completion and a year in review.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::Result;
use chrono::{Datelike, Local, NaiveDate, TimeZone};
use patina_plex::{HistoryQuery, Metadata, PlexServer};
use serde::Serialize;

use crate::ops::xsearch::group_key;
use crate::state::AppState;
use crate::unified;

const PAGE: u32 = 500;
/// A runaway guard for very old servers.
const MOST_PLAYS: usize = 20_000;

/// One finished watch.
#[derive(Clone, Debug, PartialEq)]
pub struct Play {
    /// Unix seconds.
    pub at: i64,
    pub key: String,
    pub title: String,
    /// The show of an episode.
    pub show: Option<String>,
    pub movie: bool,
    pub minutes: f64,
    pub genres: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Rank {
    pub name: String,
    pub plays: u32,
    pub hours: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bar {
    /// `2026-03-01`, `2026-03` or `2026`.
    pub label: String,
    pub hours: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub plays: u32,
    pub hours: f64,
    /// Every day of the last 53 weeks, oldest first (the heatmap).
    pub days: Vec<Bar>,
    /// The last 12 months.
    pub months: Vec<Bar>,
    pub years: Vec<Bar>,
    pub movies: Vec<Rank>,
    pub shows: Vec<Rank>,
    pub genres: Vec<Rank>,
    /// Titles seen more than once, most first.
    pub rewatched: Vec<Rank>,
    /// Movies finished, of those started, in percent.
    pub movies_completed: Option<u32>,
    /// Episodes watched, of all in the shows started, in percent.
    pub shows_completed: Option<u32>,
    /// Longest run of days in a row with something watched.
    pub longest_streak: u32,
    /// Years there is a review of, newest first.
    pub reviews: Vec<i32>,
}

/// A year in review.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Year {
    pub year: i32,
    pub hours: f64,
    pub movies: u32,
    pub episodes: u32,
    pub titles: u32,
    pub top_movies: Vec<Rank>,
    pub top_shows: Vec<Rank>,
    pub top_genres: Vec<Rank>,
    pub busiest_month: Option<String>,
    /// The day with the most watched, and its hours.
    pub busiest_day: Option<(String, f64)>,
    pub favourite_weekday: Option<String>,
    pub longest_streak: u32,
    pub first: Option<String>,
    pub last: Option<String>,
    pub months: Vec<Bar>,
}

fn day_of(at: i64) -> NaiveDate {
    Local.timestamp_opt(at, 0).single().map(|t| t.date_naive()).unwrap_or_default()
}

fn tenth(h: f64) -> f64 {
    (h * 10.0).round() / 10.0
}

fn ranks<'a>(plays: impl Iterator<Item = (&'a str, f64)>, by_plays: bool, most: usize) -> Vec<Rank> {
    let mut all: HashMap<&str, (u32, f64)> = HashMap::new();
    for (name, minutes) in plays {
        let e = all.entry(name).or_default();
        e.0 += 1;
        e.1 += minutes / 60.0;
    }
    let mut out: Vec<Rank> = all.into_iter().map(|(name, (plays, hours))| Rank { name: name.into(), plays, hours: tenth(hours) }).collect();
    out.sort_by(|a, b| {
        let order = if by_plays { b.plays.cmp(&a.plays).then(b.hours.total_cmp(&a.hours)) } else { b.hours.total_cmp(&a.hours).then(b.plays.cmp(&a.plays)) };
        order.then(a.name.cmp(&b.name))
    });
    out.truncate(most);
    out
}

fn genres<'a>(plays: &[&'a Play]) -> Vec<Rank> {
    ranks(plays.iter().flat_map(|p: &&'a Play| p.genres.iter().map(|g| (g.as_str(), p.minutes)).collect::<Vec<_>>()), false, 8)
}

fn streak(days: &HashSet<NaiveDate>) -> u32 {
    let starts = days.iter().filter(|d| d.pred_opt().is_none_or(|p| !days.contains(&p)));
    starts.map(|d| d.iter_days().take_while(|x| days.contains(x)).count() as u32).max().unwrap_or(0)
}

fn months_back(today: NaiveDate, n: u32) -> Vec<String> {
    let index = today.year() * 12 + today.month0() as i32;
    (0..n as i32).rev().map(|i| index - i).map(|i| format!("{:04}-{:02}", i.div_euclid(12), i.rem_euclid(12) + 1)).collect()
}

/// Work out the statistics as of `today`.
pub fn summarize(plays: &[Play], today: NaiveDate) -> Stats {
    let mut by_day: HashMap<NaiveDate, f64> = HashMap::new();
    let mut by_month: HashMap<String, f64> = HashMap::new();
    let mut by_year: BTreeMap<i32, f64> = BTreeMap::new();
    for p in plays {
        let (d, h) = (day_of(p.at), p.minutes / 60.0);
        *by_day.entry(d).or_default() += h;
        *by_month.entry(d.format("%Y-%m").to_string()).or_default() += h;
        *by_year.entry(d.year()).or_default() += h;
    }
    // Whole weeks, so the heatmap's columns line up.
    let start = today - chrono::Days::new(52 * 7 + u64::from(today.weekday().num_days_from_monday()));
    let movies: Vec<&Play> = plays.iter().filter(|p| p.movie).collect();
    let shows = plays.iter().filter_map(|p| Some((p.show.as_deref()?, p.minutes)));
    Stats {
        plays: plays.len() as u32,
        hours: tenth(plays.iter().map(|p| p.minutes / 60.0).sum()),
        days: start.iter_days().take_while(|d| *d <= today).map(|d| Bar { label: d.to_string(), hours: tenth(by_day.get(&d).copied().unwrap_or(0.0)) }).collect(),
        months: months_back(today, 12).into_iter().map(|m| Bar { hours: tenth(by_month.get(&m).copied().unwrap_or(0.0)), label: m }).collect(),
        years: by_year.iter().map(|(y, h)| Bar { label: y.to_string(), hours: tenth(*h) }).collect(),
        movies: ranks(movies.iter().map(|p| (p.title.as_str(), p.minutes)), true, 10),
        shows: ranks(shows, false, 10),
        genres: genres(&plays.iter().collect::<Vec<_>>()),
        rewatched: rewatched(plays),
        movies_completed: None,
        shows_completed: None,
        longest_streak: streak(&by_day.keys().copied().collect()),
        reviews: by_year.keys().rev().copied().collect(),
    }
}

fn rewatched(plays: &[Play]) -> Vec<Rank> {
    let mut seen: HashMap<&str, (String, u32, f64)> = HashMap::new();
    for p in plays {
        let name = p.show.as_ref().map_or_else(|| p.title.clone(), |s| format!("{s}: {}", p.title));
        let e = seen.entry(p.key.as_str()).or_insert((name, 0, 0.0));
        e.1 += 1;
        e.2 += p.minutes / 60.0;
    }
    let mut out: Vec<Rank> = seen.into_values().filter(|(_, n, _)| *n > 1).map(|(name, plays, hours)| Rank { name, plays, hours: tenth(hours) }).collect();
    out.sort_by(|a, b| b.plays.cmp(&a.plays).then(a.name.cmp(&b.name)));
    out.truncate(10);
    out
}

/// What a year of watching came to.
pub fn review(plays: &[Play], year: i32) -> Year {
    let mut mine: Vec<&Play> = plays.iter().filter(|p| day_of(p.at).year() == year).collect();
    mine.sort_by_key(|p| p.at);
    let mut by_day: BTreeMap<NaiveDate, f64> = BTreeMap::new();
    let mut months = [0.0f64; 12];
    let mut weekdays = [0.0f64; 7];
    for p in &mine {
        let (d, h) = (day_of(p.at), p.minutes / 60.0);
        *by_day.entry(d).or_default() += h;
        months[d.month0() as usize] += h;
        weekdays[d.weekday().num_days_from_monday() as usize] += h;
    }
    let peak = |v: &[f64]| v.iter().enumerate().filter(|(_, h)| **h > 0.0).max_by(|a, b| a.1.total_cmp(b.1)).map(|(i, _)| i);
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
    let name = |p: &&Play| p.show.as_ref().map_or_else(|| p.title.clone(), |s| format!("{s}: {}", p.title));
    Year {
        year,
        hours: tenth(mine.iter().map(|p| p.minutes / 60.0).sum()),
        movies: mine.iter().filter(|p| p.movie).count() as u32,
        episodes: mine.iter().filter(|p| p.show.is_some()).count() as u32,
        titles: mine.iter().map(|p| p.show.as_deref().unwrap_or(&p.title)).collect::<HashSet<_>>().len() as u32,
        top_movies: ranks(mine.iter().filter(|p| p.movie).map(|p| (p.title.as_str(), p.minutes)), true, 5),
        top_shows: ranks(mine.iter().filter_map(|p| Some((p.show.as_deref()?, p.minutes))), false, 5),
        top_genres: genres(&mine).into_iter().take(5).collect(),
        busiest_month: peak(&months).map(|i| MONTHS[i].into()),
        busiest_day: by_day.iter().max_by(|a, b| a.1.total_cmp(b.1)).map(|(d, h)| (d.to_string(), tenth(*h))),
        favourite_weekday: peak(&weekdays).map(|i| DAYS[i].into()),
        longest_streak: streak(&by_day.keys().copied().collect()),
        first: mine.first().map(name),
        last: mine.last().map(name),
        months: months.iter().enumerate().map(|(i, h)| Bar { label: format!("{year:04}-{:02}", i + 1), hours: tenth(*h) }).collect(),
    }
}

/// The id a server files this account's history under: owners are always 1.
fn history_account(app: &AppState, owned: bool) -> Option<i64> {
    let user = app.session().and_then(|s| s.user);
    match user {
        Some(u) if u.restricted || !owned => u.id,
        _ => owned.then_some(1),
    }
}

/// Everything this account finished on one server, newest first, with lengths and genres.
async fn history(server: &PlexServer, account: Option<i64>) -> Result<Vec<Play>> {
    use futures::StreamExt;
    let mut rows: Vec<Metadata> = Vec::new();
    loop {
        let page = server.history(&HistoryQuery { account_id: account, start: rows.len() as u32, size: PAGE, ..Default::default() }).await?;
        let got = page.metadata.len();
        rows.extend(page.metadata);
        if got < PAGE as usize || rows.len() >= MOST_PLAYS {
            break;
        }
    }
    rows.retain(|m| matches!(m.kind(), "movie" | "episode") && m.viewed_at.is_some());
    let mut keys: Vec<String> = rows.iter().filter_map(|m| m.rating_key.clone()).collect();
    keys.extend(rows.iter().filter_map(|m| m.grandparent_rating_key.clone()));
    keys.sort();
    keys.dedup();
    let details: HashMap<String, Metadata> = futures::stream::iter(keys.chunks(50).map(<[String]>::to_vec).collect::<Vec<_>>())
        .map(|chunk| async move { server.metadata_many(&chunk.iter().map(String::as_str).collect::<Vec<_>>()).await.unwrap_or_default() })
        .buffer_unordered(4)
        .flat_map(futures::stream::iter)
        .filter_map(|m| async move { Some((m.rating_key.clone()?, m)) })
        .collect()
        .await;
    Ok(rows.iter().map(|m| play(m, &details)).collect())
}

fn play(m: &Metadata, details: &HashMap<String, Metadata>) -> Play {
    let full = m.rating_key.as_ref().and_then(|k| details.get(k));
    let show = m.grandparent_rating_key.as_ref().and_then(|k| details.get(k));
    let movie = m.kind() == "movie";
    let duration = full.and_then(|f| f.duration).or(m.duration).or(show.and_then(|s| s.duration));
    // A title deleted since has no length any more; assume a usual one.
    let minutes = duration.filter(|d| *d > 0).map_or(if movie { 105.0 } else { 40.0 }, |d| d as f64 / 60_000.0);
    let genres = if movie { full } else { show }.map(|d| d.genres.iter().filter_map(|g| g.tag.clone()).collect()).unwrap_or_default();
    Play { at: m.viewed_at.unwrap_or(0), key: group_key(full.unwrap_or(m)), title: m.title().into(), show: m.grandparent_title.clone().filter(|_| !movie), movie, minutes, genres }
}

/// Everything this account finished on all its servers, oldest first.
pub async fn plays(app: &AppState) -> Result<Vec<Play>> {
    let resources = app.session().map(|s| s.servers).unwrap_or_default();
    let current_owned = app.session().is_some_and(|s| s.owned);
    let lists = unified::each(app, |server, target| {
        let owned = if target.current { current_owned } else { resources.iter().any(|r| r.id() == target.id && r.owned) };
        let account = history_account(app, owned);
        async move { history(&server, account).await }
    })
    .await?;
    let mut all: Vec<Play> = lists.into_iter().flat_map(|(_, l)| l).collect();
    all.sort_by_key(|p| p.at);
    // Several servers can sync the same watch; the same title within a minute is one watch.
    all.dedup_by(|b, a| a.key == b.key && (b.at - a.at).abs() < 60);
    Ok(all)
}

/// The statistics of this account across its servers.
pub async fn stats(app: &AppState) -> Result<Stats> {
    let (plays, completion) = tokio::join!(plays(app), completion(app));
    let mut stats = summarize(&plays?, Local::now().date_naive());
    (stats.movies_completed, stats.shows_completed) = completion.unwrap_or_default();
    Ok(stats)
}

pub async fn year(app: &AppState, year: i32) -> Result<Year> {
    Ok(review(&plays(app).await?, year))
}

/// Of the movies and shows started, how much was finished, in percent.
async fn completion(app: &AppState) -> Result<(Option<u32>, Option<u32>)> {
    let lists = unified::each(app, |s, _| async move {
        let (mut watched, mut started) = (0i64, 0i64);
        let (mut seen, mut leaves) = (0i64, 0i64);
        for d in s.sections().await? {
            let Some(id) = d.key.as_deref() else { continue };
            match d.kind.as_deref() {
                Some("movie") => {
                    let count = |filter: &'static str| {
                        let s = s.clone();
                        async move {
                            let filters = patina_plex::Params::new().set(filter, 1);
                            let q = patina_plex::LibraryQuery { kind: Some(1), filters, size: 1, ..Default::default() };
                            s.section_items(id, &q).await.ok().and_then(|p| p.total_size).unwrap_or(0)
                        }
                    };
                    let (done, going) = tokio::join!(count("unwatched!"), count("inProgress"));
                    watched += done;
                    started += done + going;
                }
                Some("show") => {
                    let filters = patina_plex::Params::new().set("show.viewedLeafCount>>", 0);
                    let q = patina_plex::LibraryQuery { kind: Some(2), sort: Some("lastViewedAt:desc".into()), filters, size: 500, ..Default::default() };
                    for m in s.section_items(id, &q).await.map(|p| p.metadata).unwrap_or_default() {
                        let viewed = m.viewed_leaf_count.unwrap_or(0);
                        if viewed > 0 {
                            seen += viewed;
                            leaves += m.leaf_count.unwrap_or(viewed).max(viewed);
                        }
                    }
                }
                _ => {}
            }
        }
        Ok((watched, started, seen, leaves))
    })
    .await?;
    let sum = lists.into_iter().fold((0, 0, 0, 0), |a, (_, b)| (a.0 + b.0, a.1 + b.1, a.2 + b.2, a.3 + b.3));
    let percent = |part: i64, whole: i64| (whole > 0).then(|| (part * 100 / whole).clamp(0, 100) as u32);
    Ok((percent(sum.0, sum.1), percent(sum.2, sum.3)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, m: u32, d: u32) -> i64 {
        Local.with_ymd_and_hms(y, m, d, 12, 0, 0).unwrap().timestamp()
    }

    fn movie(title: &str, when: i64) -> Play {
        Play { at: when, key: title.into(), title: title.into(), show: None, movie: true, minutes: 120.0, genres: vec!["Drama".into()] }
    }

    fn episode(show: &str, title: &str, when: i64) -> Play {
        Play { at: when, key: format!("{show}{title}"), title: title.into(), show: Some(show.into()), movie: false, minutes: 30.0, genres: vec!["Comedy".into()] }
    }

    fn sample() -> Vec<Play> {
        vec![
            movie("Old", at(2024, 12, 31)),
            movie("Film", at(2025, 3, 1)),
            movie("Film", at(2025, 3, 2)),
            episode("Show", "One", at(2025, 3, 3)),
            episode("Show", "Two", at(2025, 3, 3)),
            episode("Show", "One", at(2025, 5, 9)),
        ]
    }

    #[test]
    fn hours_add_up_by_day_month_and_year() {
        let s = summarize(&sample(), NaiveDate::from_ymd_opt(2025, 5, 10).unwrap());
        assert_eq!((s.plays, s.hours), (6, 7.5));
        assert_eq!(s.years, [Bar { label: "2024".into(), hours: 2.0 }, Bar { label: "2025".into(), hours: 5.5 }]);
        assert_eq!(s.months.len(), 12);
        assert_eq!(s.months.iter().find(|m| m.label == "2025-03").unwrap().hours, 5.0);
        assert_eq!(s.days.last().unwrap().label, "2025-05-10");
        assert!(s.days.len() > 360 && s.days.len() <= 371);
        assert_eq!(s.longest_streak, 3);
        assert_eq!(s.reviews, [2025, 2024]);
    }

    #[test]
    fn rankings_and_rewatches() {
        let s = summarize(&sample(), NaiveDate::from_ymd_opt(2025, 5, 10).unwrap());
        assert_eq!((s.movies[0].name.as_str(), s.movies[0].plays), ("Film", 2));
        assert_eq!((s.shows[0].name.as_str(), s.shows[0].plays, s.shows[0].hours), ("Show", 3, 1.5));
        assert_eq!(s.genres[0].name, "Drama");
        assert_eq!(s.rewatched.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["Film", "Show: One"]);
    }

    #[test]
    fn a_year_in_review() {
        let y = review(&sample(), 2025);
        assert_eq!((y.movies, y.episodes, y.titles), (2, 3, 2));
        assert_eq!(y.busiest_month.as_deref(), Some("March"));
        assert_eq!(y.first.as_deref(), Some("Film"));
        assert_eq!(y.last.as_deref(), Some("Show: One"));
        assert_eq!(review(&sample(), 1999).hours, 0.0);
    }

    #[test]
    fn nothing_watched_is_not_an_error() {
        let s = summarize(&[], NaiveDate::from_ymd_opt(2025, 5, 10).unwrap());
        assert_eq!((s.plays, s.longest_streak), (0, 0));
        assert!(s.movies.is_empty() && s.reviews.is_empty());
    }
}
