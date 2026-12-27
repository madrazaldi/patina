//! Screens every front end shows the same way: the core says what is on them, the front ends
//! draw them natively. A [`Screen`] has sections of posters, rows, bars or days, and
//! [`Action`]s that [`act`] carries out.
//!
//! Screens are addressed by name, with parameters as in a URL: `tonight?minutes=90`,
//! `library?kind=movie&sort=added`, `year?year=2025`.

use anyhow::{Result, anyhow, bail};
use patina_plex::{MediaType, Metadata, MetadataOptions};
use serde::Serialize;

use crate::controls::{self, PlaybackState, Tune};
use crate::diagnostics::{self, Verdict, size};
use crate::discovery::{self, Suggestion};
use crate::ops::setup;
use crate::player::{self, PlayRequest};
use crate::state::AppState;
use crate::stats::{self, Bar, Rank};
use crate::unified::{self, Sort, Title};
use crate::{cache, config, downloads, offline, recommend, servers, updates};

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Screen {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub actions: Vec<Action>,
    pub sections: Vec<Section>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Section {
    pub title: String,
    pub note: Option<String>,
    /// Choices for this section; the current one is `selected`.
    pub actions: Vec<Action>,
    pub body: Body,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "content")]
pub enum Body {
    /// Posters; `more` is the screen that holds the next ones.
    Shelf { cards: Vec<Card>, more: Option<String> },
    Rows(Vec<Row>),
    /// A bar chart; values are hours.
    Bars(Vec<Bar>),
    /// One value per day, whole weeks from a Monday (a heatmap).
    Days(Vec<Bar>),
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    pub item: Metadata,
    /// Why it is here, or which servers have it.
    pub note: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Tone {
    #[default]
    Plain,
    Good,
    Warning,
    Bad,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub label: String,
    pub detail: String,
    pub value: String,
    /// 0 to 1, drawn as a bar behind or under the row.
    pub fraction: Option<f64>,
    pub tone: Tone,
    /// Opens this title.
    pub item: Option<Box<Metadata>>,
    /// The first is what choosing the row does.
    pub actions: Vec<Action>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Action {
    /// What [`act`] takes.
    pub id: String,
    pub label: String,
    pub selected: bool,
    /// Ask this first.
    pub confirm: Option<String>,
}

/// What a front end does after an action.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub toast: Option<String>,
    /// Open this screen.
    pub screen: Option<String>,
    /// Open this address in the browser.
    pub url: Option<String>,
    /// The screen shows something else now.
    pub reload: bool,
}

/// The screens to offer in navigation: name, title and what it is for.
pub const MENU: &[(&str, &str, &str)] = &[
    ("everywhere", "All servers", "Continue watching and new titles from every server"),
    ("tonight", "Tonight", "Something to watch in the time you have"),
    ("backlog", "Unfinished shows", "Shows you started, closest to done first"),
    ("calendar", "Calendar", "What comes out in the next weeks"),
    ("library?kind=movie", "All movies", "The movies of every server as one library"),
    ("library?kind=show", "All shows", "The shows of every server as one library"),
    ("watchlist", "Where to watch", "Which servers have what is on your watchlist"),
    ("stats", "Statistics", "What and how much you watch"),
    ("servers", "Servers", "Which servers are used together, and how they are doing"),
    ("sync", "Watch progress to sync", "Watches a server has not been told about yet"),
    ("storage", "Storage", "What downloads take up"),
    ("hidden", "Not interested", "Titles left out of suggestions"),
    ("diagnostics", "Diagnostics", "Check mpv, folders and connections"),
    ("setup", "Setup guide", "Get everything ready to play"),
];

pub(crate) fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

pub fn action(id: impl Into<String>, label: impl Into<String>) -> Action {
    Action { id: id.into(), label: label.into(), ..Default::default() }
}

fn open(screen: impl std::fmt::Display, label: impl Into<String>) -> Action {
    action(format!("open:{screen}"), label)
}

impl Action {
    fn confirm(mut self, text: impl Into<String>) -> Self {
        self.confirm = Some(text.into());
        self
    }

    fn selected(mut self, on: bool) -> Self {
        self.selected = on;
        self
    }
}

fn section(title: impl Into<String>, body: Body) -> Section {
    Section { title: title.into(), note: None, actions: Vec::new(), body }
}

fn empty(text: impl Into<String>) -> Section {
    section("", Body::Rows(vec![Row { label: text.into(), ..Default::default() }]))
}

fn shelf(title: &str, cards: Vec<Card>) -> Section {
    section(title, Body::Shelf { cards, more: None })
}

fn cards(titles: Vec<Title>) -> Vec<Card> {
    titles.into_iter().map(|t| Card { note: t.servers.join(", "), item: t.item }).collect()
}

fn suggestions(list: Vec<Suggestion>) -> Vec<Card> {
    list.into_iter().map(|s| Card { note: s.reason, item: s.item }).collect()
}

fn ranks(title: &str, list: &[Rank], by_plays: bool) -> Option<Section> {
    let value = |r: &Rank| if by_plays { f64::from(r.plays) } else { r.hours };
    let most = list.iter().map(value).fold(0.0, f64::max);
    (!list.is_empty()).then(|| {
        let rows = list
            .iter()
            .map(|r| Row {
                label: r.name.clone(),
                detail: if by_plays { format!("{} h", r.hours) } else { count(r.plays as usize, "play", "plays") },
                value: if by_plays { format!("{}×", r.plays) } else { format!("{} h", r.hours) },
                fraction: (most > 0.0).then(|| value(r) / most),
                ..Default::default()
            })
            .collect();
        section(title, Body::Rows(rows))
    })
}

fn fact(label: &str, value: impl Into<String>) -> Row {
    Row { label: label.into(), value: value.into(), ..Default::default() }
}

/// A screen's name and its parameters.
struct Address<'a>(&'a str, url::Url);

impl<'a> Address<'a> {
    fn parse(id: &'a str) -> Result<Self> {
        let (name, _) = id.split_once('?').unwrap_or((id, ""));
        Ok(Self(name, url::Url::parse("patina://screen/")?.join(id)?))
    }

    fn get(&self, key: &str) -> Option<String> {
        self.1.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.into_owned()).filter(|v| !v.is_empty())
    }

    fn number<T: std::str::FromStr>(&self, key: &str) -> Option<T> {
        self.get(key)?.parse().ok()
    }
}

fn address(name: &str, params: &[(&str, &str)]) -> String {
    let mut q = url::form_urlencoded::Serializer::new(String::new());
    q.extend_pairs(params.iter().filter(|(_, v)| !v.is_empty()));
    let q = q.finish();
    if q.is_empty() { name.to_string() } else { format!("{name}?{q}") }
}

/// Build a screen.
pub async fn load(app: &AppState, id: &str) -> Result<Screen> {
    let a = Address::parse(id)?;
    let mut screen = match a.0 {
        "everywhere" => everywhere(app).await?,
        "library" => library(app, &a).await?,
        "tonight" => tonight(app, &a).await?,
        "backlog" => backlog(app).await?,
        "calendar" => calendar(app, &a).await?,
        "watchlist" => watchlist(app).await?,
        "stats" => statistics(app).await?,
        "year" => year(app, &a).await?,
        "servers" => server_list(app).await,
        "sync" => sync(app),
        "storage" => storage(app),
        "hidden" => hidden(app),
        "diagnostics" => checks(app).await,
        "setup" => guide(app).await,
        "versions" => versions(app, &a).await?,
        "playing" => playing(app),
        other => bail!("There is no screen called {other}."),
    };
    screen.id = id.to_string();
    if screen.title.is_empty() {
        screen.title = MENU.iter().find(|(n, ..)| *n == a.0).map(|(_, t, _)| t.to_string()).unwrap_or_default();
    }
    Ok(screen)
}

async fn everywhere(app: &AppState) -> Result<Screen> {
    let (going, added, episodes) = tokio::join!(unified::continue_watching(app, 24), unified::recently_added(app, 30), unified::recent_episodes(app, 24));
    if let (Err(_), Err(_), Err(e)) = (&going, &added, &episodes) {
        bail!("{e:#}");
    }
    let sections = [("Continue watching", going), ("Recently added", added), ("Recently released episodes", episodes)]
        .into_iter()
        .filter_map(|(title, list)| list.ok().filter(|l| !l.is_empty()).map(|l| shelf(title, cards(l))))
        .collect::<Vec<_>>();
    let names: Vec<String> = unified::members(app).into_iter().filter(|t| t.online).map(|t| t.name).collect();
    Ok(Screen {
        subtitle: Some(names.join(" · ")),
        actions: vec![open("library?kind=movie", "All movies"), open("library?kind=show", "All shows"), open("servers", "Servers")],
        sections: if sections.is_empty() { vec![empty("Nothing here yet.")] } else { sections },
        ..Default::default()
    })
}

const LIBRARY_PAGE: usize = 60;

async fn library(app: &AppState, a: &Address<'_>) -> Result<Screen> {
    let kind = a.get("kind").unwrap_or_else(|| "movie".into());
    let media = if kind == "show" { MediaType::Show } else { MediaType::Movie };
    let named = |s: Sort| format!("{s:?}").to_lowercase();
    let sort = Sort::ALL.into_iter().find(|s| Some(named(*s)) == a.get("sort")).unwrap_or(Sort::Title);
    let unwatched = a.get("unwatched").is_some();
    let start = a.number("start").unwrap_or(0);
    let page = unified::library(app, media, sort, unwatched, start, LIBRARY_PAGE).await?;
    let link = |sort: Sort, unwatched: bool, start: usize| {
        let start = if start == 0 { String::new() } else { start.to_string() };
        address("library", &[("kind", &kind), ("sort", &named(sort)), ("unwatched", if unwatched { "1" } else { "" }), ("start", &start)])
    };
    let next = start + page.titles.len();
    let mut actions: Vec<Action> = Sort::ALL.into_iter().map(|s| open(link(s, unwatched, 0), s.label()).selected(s == sort)).collect();
    actions.push(open(link(sort, !unwatched, 0), "Unwatched only").selected(unwatched));
    let mut subtitle = count(page.total, "title", "titles");
    if !page.missing.is_empty() {
        subtitle.push_str(&format!(" · without {}, which can't be reached", page.missing.join(", ")));
    }
    let more = (page.titles.len() == LIBRARY_PAGE && next < page.total).then(|| link(sort, unwatched, next));
    Ok(Screen {
        title: if kind == "show" { "All shows" } else { "All movies" }.into(),
        subtitle: Some(subtitle),
        actions,
        sections: if page.titles.is_empty() && start == 0 { vec![empty("Nothing here yet.")] } else { vec![section("", Body::Shelf { cards: cards(page.titles), more })] },
        ..Default::default()
    })
}

async fn tonight(app: &AppState, a: &Address<'_>) -> Result<Screen> {
    let minutes: Option<u32> = a.number("minutes");
    let theme = a.get("theme");
    let chosen = minutes.map(|m| m.to_string()).unwrap_or_default();
    let evening = minutes.unwrap_or(240).max(180);
    let (picks, night, films, shows) = tokio::join!(
        discovery::tonight(app, minutes, 12),
        discovery::movie_night(app, theme.as_deref(), evening),
        discovery::recommended(app, MediaType::Movie, 18),
        discovery::recommended(app, MediaType::Show, 18)
    );
    let mut sections = vec![match picks {
        Ok(p) if !p.is_empty() => shelf("Tonight's picks", suggestions(p)),
        Ok(_) => empty("Nothing fits that time. Try a longer one."),
        Err(e) => return Err(e),
    }];
    match night {
        Ok(n) => {
            let cards = n.items.into_iter().map(|item| Card { note: item.duration.map(|d| format!("{} min", d / 60_000)).unwrap_or_default(), item }).collect();
            let themes = discovery::THEMES.iter().map(|t| open(address("tonight", &[("minutes", &chosen), ("theme", t.0)]), t.0).selected(theme.as_deref() == Some(t.0)));
            sections.push(Section { note: Some(format!("{} h {} min in all", n.minutes / 60, n.minutes % 60)), actions: themes.collect(), ..shelf(&format!("Movie night: {}", n.theme), cards) });
        }
        Err(e) if theme.is_some() => sections.push(empty(format!("{e:#}"))),
        Err(_) => {}
    }
    for (title, list) in [("Movies for you", films), ("Shows for you", shows)] {
        if let Ok(list) = list
            && !list.is_empty()
        {
            sections.push(shelf(title, suggestions(list)));
        }
    }
    let theme = theme.unwrap_or_default();
    let mut actions: Vec<Action> = [("30", "30 min"), ("60", "1 hour"), ("90", "1½ hours"), ("120", "2 hours"), ("", "Any length")]
        .into_iter()
        .map(|(m, label)| open(address("tonight", &[("minutes", m), ("theme", &theme)]), label).selected(m == chosen))
        .collect();
    actions.push(action("random-episode", "Play a random episode"));
    Ok(Screen { subtitle: Some("Worked out on this device from what you watched before.".into()), actions, sections, ..Default::default() })
}

async fn backlog(app: &AppState) -> Result<Screen> {
    let list = discovery::backlog(app).await?;
    let hours: f64 = list.iter().map(|u| u.hours).sum();
    let subtitle = format!("{} with {} h left to watch", count(list.len(), "show", "shows"), hours.round());
    let rows: Vec<Row> = list
        .into_iter()
        .map(|u| {
            let all = u.item.leaf_count.unwrap_or(0).max(1);
            Row {
                label: u.item.title().to_string(),
                detail: format!("{} left · {} h · {}", count(u.left as usize, "episode", "episodes"), u.hours, u.servers.join(", ")),
                value: format!("{} %", (all - u.left) * 100 / all),
                fraction: Some((all - u.left) as f64 / all as f64),
                item: Some(Box::new(u.item)),
                ..Default::default()
            }
        })
        .collect();
    Ok(Screen { subtitle: Some(subtitle), sections: vec![if rows.is_empty() { empty("No unfinished shows.") } else { section("", Body::Rows(rows)) }], ..Default::default() })
}

async fn calendar(app: &AppState, a: &Address<'_>) -> Result<Screen> {
    let days: u32 = a.number("days").unwrap_or(30);
    let list = discovery::calendar(app, days).await?;
    let mut sections: Vec<Section> = Vec::new();
    for r in list {
        let title = r.date.parse::<chrono::NaiveDate>().map(|d| d.format("%A %-d %B").to_string()).unwrap_or(r.date);
        let row = Row {
            label: r.item.grandparent_title.clone().unwrap_or_else(|| r.item.title().to_string()),
            detail: if r.item.kind() == "episode" { format!("{} · {}", r.item.episode_code(), r.item.title()) } else { "Movie".into() },
            value: r.source,
            ..Default::default()
        };
        match sections.last_mut() {
            Some(Section { title: t, body: Body::Rows(rows), .. }) if *t == title => rows.push(row),
            _ => sections.push(section(title, Body::Rows(vec![row]))),
        }
    }
    let actions = [14, 30, 90].map(|d| open(format!("calendar?days={d}"), format!("{d} days")).selected(d == days)).to_vec();
    Ok(Screen { actions, sections: if sections.is_empty() { vec![empty("Nothing you follow comes out in this time.")] } else { sections }, ..Default::default() })
}

async fn watchlist(app: &AppState) -> Result<Screen> {
    let wanted = crate::ops::lists::watchlist(app).await?;
    let guids: Vec<String> = wanted.iter().filter_map(|m| m.guid.clone()).collect();
    let found = unified::availability(app, &guids).await?;
    let (mut here, mut missing) = (Vec::new(), Vec::new());
    for m in wanted {
        match m.guid.as_ref().and_then(|g| found.get(g)) {
            Some(copies) => here.push(Card { note: copies.iter().flat_map(|c| c.servers.clone()).collect::<Vec<_>>().join(", "), item: copies[0].item.clone() }),
            None => missing.push(Row { label: m.title().to_string(), detail: m.year.map(|y| y.to_string()).unwrap_or_default(), value: "Not on your servers".into(), ..Default::default() }),
        }
    }
    let mut sections = Vec::new();
    if !here.is_empty() {
        sections.push(shelf("On your servers", here));
    }
    if !missing.is_empty() {
        sections.push(section("Not available", Body::Rows(missing)));
    }
    Ok(Screen { sections: if sections.is_empty() { vec![empty("Your watchlist is empty.")] } else { sections }, ..Default::default() })
}

async fn statistics(app: &AppState) -> Result<Screen> {
    let s = stats::stats(app).await?;
    if s.plays == 0 {
        return Ok(Screen { sections: vec![empty("Nothing watched yet. Statistics appear once you finish something.")], ..Default::default() });
    }
    let mut facts = vec![fact("Watched in all", format!("{} h", s.hours)), fact("Movies and episodes", s.plays.to_string()), fact("Longest streak", count(s.longest_streak as usize, "day", "days"))];
    facts.extend(s.movies_completed.map(|p| Row { fraction: Some(f64::from(p) / 100.0), ..fact("Movies finished, of those started", format!("{p} %")) }));
    facts.extend(s.shows_completed.map(|p| Row { fraction: Some(f64::from(p) / 100.0), ..fact("Episodes watched, of shows started", format!("{p} %")) }));
    let week: Vec<Bar> = s.days.iter().rev().take(30).rev().cloned().collect();
    let mut sections = vec![
        section("Overview", Body::Rows(facts)),
        section("The last year, day by day", Body::Days(s.days)),
        section("Hours by day, last 30 days", Body::Bars(week)),
        section("Hours by month", Body::Bars(s.months)),
        section("Hours by year", Body::Bars(s.years)),
    ];
    sections.extend(ranks("Most watched movies", &s.movies, true));
    sections.extend(ranks("Most watched shows", &s.shows, false));
    sections.extend(ranks("Genres", &s.genres, false));
    sections.extend(ranks("Watched again", &s.rewatched, true));
    let actions = s.reviews.iter().map(|y| open(format!("year?year={y}"), format!("{y} in review"))).collect();
    Ok(Screen { actions, sections, ..Default::default() })
}

async fn year(app: &AppState, a: &Address<'_>) -> Result<Screen> {
    let year: i32 = a.number("year").ok_or_else(|| anyhow!("Which year?"))?;
    let y = stats::year(app, year).await?;
    let mut facts = vec![fact("Hours watched", y.hours.to_string()), fact("Movies", y.movies.to_string()), fact("Episodes", y.episodes.to_string()), fact("Different titles", y.titles.to_string())];
    facts.extend(y.busiest_month.map(|m| fact("Busiest month", m)));
    facts.extend(y.busiest_day.map(|(d, h)| fact("Biggest day", format!("{d}, {h} h"))));
    facts.extend(y.favourite_weekday.map(|d| fact("Favourite day of the week", d)));
    facts.push(fact("Longest streak", count(y.longest_streak as usize, "day", "days")));
    facts.extend(y.first.map(|t| fact("First of the year", t)));
    facts.extend(y.last.map(|t| fact("Latest", t)));
    let mut sections = vec![section("The year in numbers", Body::Rows(facts)), section("Hours by month", Body::Bars(y.months))];
    sections.extend(ranks("Movies of the year", &y.top_movies, true));
    sections.extend(ranks("Shows of the year", &y.top_shows, false));
    sections.extend(ranks("Genres of the year", &y.top_genres, false));
    Ok(Screen { title: format!("{year} in review"), actions: vec![open("stats", "All statistics")], sections, ..Default::default() })
}

async fn server_list(app: &AppState) -> Screen {
    let list = unified::health(app).await;
    let n = list.len();
    let rows = list
        .into_iter()
        .enumerate()
        .map(|(i, h)| {
            let mut actions = vec![action(format!("server-{}:{}", if h.included { "exclude" } else { "include" }, h.id), if h.included { "Leave out" } else { "Use with the others" })];
            if i > 0 {
                actions.push(action(format!("server-up:{}", h.id), "Prefer more"));
            }
            if i + 1 < n {
                actions.push(action(format!("server-down:{}", h.id), "Prefer less"));
            }
            Row {
                label: h.name.clone(),
                detail: h.detail(),
                value: match (h.current, h.included) {
                    (true, _) => "Connected".into(),
                    (_, true) => String::new(),
                    (_, false) => "Left out".into(),
                },
                tone: if h.reachable { if h.latency_ms.is_some_and(|ms| ms > 800) { Tone::Warning } else { Tone::Good } } else { Tone::Bad },
                actions,
                ..Default::default()
            }
        })
        .collect::<Vec<_>>();
    Screen {
        subtitle: Some("Most preferred first. A title on several servers is shown and played from the first that has it.".into()),
        sections: vec![if rows.is_empty() { empty("Not connected to a server.") } else { section("", Body::Rows(rows)) }],
        ..Default::default()
    }
}

fn sync(app: &AppState) -> Screen {
    let list = offline::queue(app);
    let rows: Vec<Row> = list
        .into_iter()
        .map(|w| Row {
            label: if w.title.is_empty() { "A title watched earlier".into() } else { w.title.clone() },
            detail: match (&w.error, w.mine) {
                (_, false) => "Waits until the account that watched it signs in".into(),
                (Some(e), _) => format!("{} · tried {}", e, count(w.attempts as usize, "time", "times")),
                (None, _) => format!("Waiting for {}", w.server_name),
            },
            value: if w.watched { "Watched".into() } else { clock(w.position_ms) },
            tone: if w.error.is_some() { Tone::Warning } else { Tone::Plain },
            actions: vec![action("sync-retry", "Try now"), action(format!("sync-discard:{}", w.id), "Forget").confirm("Forget this watch? The server will never be told about it.")],
            ..Default::default()
        })
        .collect();
    Screen {
        actions: if rows.is_empty() { Vec::new() } else { vec![action("sync-retry", "Try all now")] },
        sections: vec![if rows.is_empty() { empty("Everything you watched is on the server.") } else { section("", Body::Rows(rows)) }],
        ..Default::default()
    }
}

fn clock(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

fn storage(app: &AppState) -> Screen {
    let s = downloads::storage_use(app);
    let list = |title: &str, all: &[downloads::Usage], remove: bool| {
        let most = all.iter().map(|u| u.bytes).max().unwrap_or(0).max(1);
        let rows = all
            .iter()
            .map(|u| Row {
                label: u.name.clone(),
                detail: count(u.count, "download", "downloads"),
                value: size(u.bytes),
                fraction: Some(u.bytes as f64 / most as f64),
                actions: if remove { vec![action(format!("remove-downloads:{}", u.ids.join(",")), "Remove").confirm(format!("Remove {} of “{}” from this device?", count(u.count, "download", "downloads"), u.name))] } else { Vec::new() },
                ..Default::default()
            })
            .collect::<Vec<_>>();
        (!rows.is_empty()).then(|| section(title, Body::Rows(rows)))
    };
    let sections: Vec<Section> = [list("By title", &s.titles, true), list("By server", &s.servers, false), list("By account", &s.accounts, false)].into_iter().flatten().collect();
    Screen {
        subtitle: Some(format!("{} used{}", size(s.used), s.free.map(|f| format!(", {} free", size(f))).unwrap_or_default())),
        sections: if sections.is_empty() { vec![empty("Nothing is downloaded.")] } else { sections },
        ..Default::default()
    }
}

fn hidden(app: &AppState) -> Screen {
    let rows: Vec<Row> =
        discovery::hidden(app).into_iter().map(|h| Row { label: h.title, actions: vec![action(format!("unhide:{}", h.key), "Suggest again")], ..Default::default() }).collect();
    Screen { sections: vec![if rows.is_empty() { empty("Nothing is hidden. “Not interested” in a title's menu leaves it out of suggestions.") } else { section("", Body::Rows(rows)) }], ..Default::default() }
}

fn check_rows(list: Vec<diagnostics::Check>) -> Vec<Row> {
    list.into_iter()
        .map(|c| Row {
            label: c.name,
            detail: std::iter::once(c.detail).chain(c.steps).collect::<Vec<_>>().join("\n"),
            tone: match c.verdict {
                Verdict::Good => Tone::Good,
                Verdict::Warning => Tone::Warning,
                Verdict::Bad => Tone::Bad,
            },
            ..Default::default()
        })
        .collect()
}

async fn checks(app: &AppState) -> Screen {
    let rows = check_rows(diagnostics::doctor(app).await);
    let mut screen = Screen {
        actions: vec![action("reload", "Check again"), action("export-report", "Save a report"), action("check-update", "Look for an update")],
        sections: vec![Section { note: Some("A report holds these results, your settings and the latest log, without tokens, names or addresses.".into()), ..section("", Body::Rows(rows)) }],
        ..Default::default()
    };
    if let Some(u) = updates::known(app) {
        screen.sections.insert(0, update_section(&u));
    }
    screen
}

fn update_section(u: &updates::Update) -> Section {
    let row = Row {
        label: format!("Patina {} is available", u.version),
        detail: format!("You have {}.", config::VERSION),
        tone: Tone::Warning,
        actions: vec![action(format!("url:{}", u.url), "See what's new"), action(format!("skip-update:{}", u.version), "Skip this version")],
        ..Default::default()
    };
    section("Update", Body::Rows(vec![row]))
}

/// The first-run guide: what is ready and what is left to do.
async fn guide(app: &AppState) -> Screen {
    let settings = app.settings();
    let mut rows = Vec::new();
    let session = app.session();
    rows.push(match &session {
        Some(s) => Row { label: "Signed in".into(), detail: format!("Connected to {}.", s.server_name), tone: Tone::Good, ..Default::default() },
        None => Row { label: "Sign in to Plex".into(), detail: "Sign in first; the rest of the guide follows.".into(), tone: Tone::Bad, ..Default::default() },
    });
    if !crate::platform::embedded() {
        let mpv = setup::mpv_status(app).await;
        rows.push(Row {
            label: if mpv.usable() { "Player ready".into() } else { "Set up mpv".into() },
            detail: std::iter::once(mpv.summary.clone()).chain(mpv.steps.clone()).collect::<Vec<_>>().join("\n"),
            tone: if mpv.usable() { Tone::Good } else { Tone::Bad },
            actions: if mpv.usable() { Vec::new() } else { vec![action("reload", "Check again")] },
            ..Default::default()
        });
    }
    if session.as_ref().is_some_and(|s| s.servers.len() > 1) {
        rows.push(Row { label: "Choose which servers to use together".into(), detail: "Titles on several servers are shown once and play from the best copy.".into(), actions: vec![open("servers", "Choose")], ..Default::default() });
        let on = settings.unified.home;
        rows.push(Row {
            label: "Show every server on Home".into(),
            detail: "One Continue Watching and one Recently Added for all your servers.".into(),
            value: if on { "On".into() } else { "Off".into() },
            actions: vec![action(format!("set:unified.home:{}", !on), if on { "Turn off" } else { "Turn on" })],
            ..Default::default()
        });
    }
    let on = settings.player.smart_play;
    rows.push(Row {
        label: "Play the recommended version".into(),
        detail: "Picks the copy that plays directly, fits your connection and has your languages. You can always choose another by hand.".into(),
        value: if on { "On".into() } else { "Off".into() },
        actions: vec![action(format!("set:player.smart_play:{}", !on), if on { "Turn off" } else { "Turn on" })],
        ..Default::default()
    });
    rows.push(Row { label: "Downloads".into(), detail: format!("Go to {}. Quality, schedule and limits are in Settings.", settings.player.downloads_dir().display()), ..Default::default() });
    Screen { actions: vec![action("setup-done", "Done")], sections: vec![section("", Body::Rows(rows))], ..Default::default() }
}

/// Whether to open the guide: a new installation, or an mpv that can't play.
pub fn wants_setup(app: &AppState) -> bool {
    !app.settings().app.setup_done
}

async fn versions(app: &AppState, a: &Address<'_>) -> Result<Screen> {
    let key = a.get("key").ok_or_else(|| anyhow!("Which title?"))?;
    let server = a.get("server");
    let item = title(app, server.as_deref(), &key).await?;
    let list = recommend::choices(app, &item).await;
    let rows: Vec<Row> = list
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let copy = format!("{}|{}|{}|{}", c.server_id, c.item.rating_key(), c.media_index, c.quality.as_deref().unwrap_or("original"));
            let mut actions = vec![action(format!("play-copy:{copy}"), if i == 0 { "Play recommended version" } else { "Play this version" }), action(format!("download-copy:{copy}"), "Download")];
            actions.push(open(address("versions", &[("server", server.as_deref().unwrap_or("")), ("key", &key), ("quality", &format!("{}|{}", c.server_id, c.media_index))]), "Other quality…"));
            Row { label: c.title.clone(), detail: c.reasons.join(" · "), value: if i == 0 { "Recommended".into() } else { String::new() }, tone: if i == 0 { Tone::Good } else { Tone::Plain }, actions, ..Default::default() }
        })
        .collect();
    let mut sections = vec![if rows.is_empty() { empty("No server has a playable copy of this.") } else { section("", Body::Rows(rows)) }];
    // Converting one copy to a chosen quality, to play or to download.
    if let Some((id, index)) = a.get("quality").and_then(|q| q.split_once('|').map(|(a, b)| (a.to_string(), b.to_string())))
        && let Some(c) = list.iter().find(|c| c.server_id == id && c.media_index.to_string() == index)
    {
        let file = c.item.media.get(c.media_index).and_then(|m| m.bitrate).unwrap_or(i64::MAX);
        let rows = config::QUALITIES
            .iter()
            .filter(|q| q.kbps.is_none_or(|k| i64::from(k) < file))
            .map(|q| {
                let copy = format!("{}|{}|{}|{}", c.server_id, c.item.rating_key(), c.media_index, q.id);
                let bytes = downloads::expected_size(&c.item, c.media_index, Some(q.id)).max(0) as u64;
                let value = if bytes > 0 { format!("{}{}", if q.kbps.is_some() { "about " } else { "" }, size(bytes)) } else { String::new() };
                Row { label: q.label.into(), value, actions: vec![action(format!("play-copy:{copy}"), "Play"), action(format!("download-copy:{copy}"), "Download")], ..Default::default() }
            })
            .collect();
        sections.push(section(format!("{} in another quality", c.title), Body::Rows(rows)));
    }
    Ok(Screen { title: item.full_title(), subtitle: Some("Best first, for this connection and your preferences.".into()), sections, ..Default::default() })
}

fn tune(label: impl Into<String>, tune: Tune) -> Action {
    action(format!("tune:{}", serde_json::to_string(&tune).unwrap_or_default()), label)
}

/// Tracks, timing, looks and statistics of what plays now.
fn playing(app: &AppState) -> Screen {
    let title = "Playback".to_string();
    let Some(p) = controls::playback_state(app) else { return Screen { title, sections: vec![empty("Nothing is playing.")], ..Default::default() } };
    let mut sections = Vec::new();
    if let Some(w) = &p.pause {
        let label = if w.kind == "intermission" { "Intermission".into() } else { format!("Up next: {}", w.title) };
        sections.push(section("", Body::Rows(vec![Row { label, actions: vec![tune("Continue now", Tune::Continue)], ..Default::default() }])));
    }
    if let Some(a) = &p.advice {
        let actions = vec![tune("Switch", Tune::AcceptAdvice), tune("Keep this one", Tune::DismissAdvice)];
        sections.push(section("Playback keeps stopping", Body::Rows(vec![Row { label: a.title.clone(), detail: a.detail.clone(), tone: Tone::Warning, actions, ..Default::default() }])));
    }
    let tracks = |kind: &str| -> Vec<Row> {
        let set = |id: i64| if kind == "audio" { Tune::Audio { id } } else { Tune::Subtitle { id: Some(id) } };
        p.tracks.iter().filter(|t| t.kind == kind).map(|t| Row { label: t.label.clone(), value: if t.selected { "Playing".into() } else { String::new() }, actions: vec![tune("Use", set(t.id)).selected(t.selected)], ..Default::default() }).collect()
    };
    let audio = tracks("audio");
    if !audio.is_empty() {
        sections.push(section("Audio", Body::Rows(audio)));
    }
    let mut subtitles = tracks("sub");
    if !subtitles.is_empty() {
        let none = !p.tracks.iter().any(|t| t.kind == "sub" && t.selected);
        subtitles.insert(0, Row { label: "Off".into(), value: if none { "Playing".into() } else { String::new() }, actions: vec![tune("Use", Tune::Subtitle { id: None }).selected(none)], ..Default::default() });
        sections.push(section("Subtitles", Body::Rows(subtitles)));
    }
    let delay = |label: &str, now: f64, set: fn(f64) -> Tune| Row {
        label: label.into(),
        value: format!("{now:+.1} s"),
        actions: vec![tune("Later", set(now + 0.1)), tune("Earlier", set(now - 0.1)), tune("Reset", set(0.0))],
        ..Default::default()
    };
    let scale = p.subtitle_scale;
    let mut timing = vec![delay("Subtitle timing", p.subtitle_delay, |seconds| Tune::SubtitleDelay { seconds })];
    // The iOS engine keeps sound and picture on one clock and has no offset for it.
    if !crate::platform::embedded() {
        timing.push(delay("Audio timing", p.audio_delay, |seconds| Tune::AudioDelay { seconds }));
    }
    timing.extend([
        Row {
            label: "Subtitle size".into(),
            value: format!("{scale} %"),
            actions: vec![tune("Larger", Tune::SubtitleScale { percent: scale + 10 }), tune("Smaller", Tune::SubtitleScale { percent: scale.saturating_sub(10) }), tune("Reset", Tune::SubtitleScale { percent: 100 })],
            ..Default::default()
        },
        Row {
            label: "Speed".into(),
            value: format!("{}x", p.speed),
            actions: vec![tune("Faster", Tune::SpeedBy { delta: 0.25 }), tune("Slower", Tune::SpeedBy { delta: -0.25 }), tune("Remember for this show", Tune::RememberSpeed)],
            ..Default::default()
        },
    ]);
    sections.push(section("Timing and size", Body::Rows(timing)));
    sections.push(section("Statistics", Body::Rows(statistics_of(&p).into_iter().map(|(k, v)| fact(k, v)).collect())));
    Screen { title, sections, ..Default::default() }
}

/// The figures of the statistics overlay.
pub fn statistics_of(p: &PlaybackState) -> Vec<(&'static str, String)> {
    let d = &p.diagnostics;
    let rate = |k: Option<i64>| k.map(|k| if k >= 1000 { format!("{:.1} Mbps", k as f64 / 1000.0) } else { format!("{k} kbps") });
    let join = |parts: [Option<String>; 4]| parts.into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let connection = d.connection.as_ref().map(|c| match &c.address {
        Some(a) => format!("{} · {a}", c.kind),
        None => c.kind.clone(),
    });
    [
        ("Picture", join([d.video_size.clone(), d.video_codec.clone(), d.fps.map(|f| format!("{f:.3} fps")), d.hdr.as_ref().map(|h| format!("HDR ({h})"))])),
        ("Picture bitrate", rate(d.video_kbps).unwrap_or_default()),
        ("Sound", join([d.audio_codec.clone(), rate(d.audio_kbps), None, None])),
        ("Decoding", d.hwdec.as_deref().map(|h| if h == "no" { "Software".to_string() } else { format!("Hardware ({h})") }).unwrap_or_default()),
        ("Buffer", if d.buffering { format!("Waiting for data{}", d.buffer_percent.map(|n| format!(", {n} %")).unwrap_or_default()) } else { d.buffered_secs.map(|s| format!("{s:.1} s ahead")).unwrap_or_default() }),
        ("Stopped to buffer", count(d.stalls as usize, "time", "times")),
        ("Dropped frames", format!("{} shown late · {} not decoded", d.dropped_frames, d.decoder_dropped_frames)),
        ("Connection", connection.unwrap_or_default()),
    ]
    .into_iter()
    .filter(|(_, v)| !v.is_empty())
    .collect()
}

async fn title(app: &AppState, server: Option<&str>, key: &str) -> Result<Metadata> {
    let mut item = servers::server_for(app, server).await?.metadata(key, MetadataOptions::default()).await?.ok_or_else(|| anyhow!("That title is gone."))?;
    servers::tag(app, std::slice::from_mut(&mut item), server);
    Ok(item)
}

/// What a title's menu offers beyond the front end's own entries.
pub fn item_actions(app: &AppState, item: &Metadata) -> Vec<Action> {
    let mut out = Vec::new();
    let server = item.server_id().unwrap_or("");
    let key = item.rating_key();
    if matches!(item.kind(), "movie" | "episode") {
        out.push(action(format!("play-best:{server}|{key}"), "Play recommended version"));
        out.push(open(address("versions", &[("server", server), ("key", key)]), "Versions on all servers…"));
    }
    if item.kind() == "show" {
        out.push(action(format!("random-episode:{server}|{key}"), "Play a random unwatched episode"));
    }
    if matches!(item.kind(), "movie" | "show" | "episode") {
        let hidden = discovery::is_hidden(app, item);
        out.push(action(format!("{}:{server}|{key}", if hidden { "show-again" } else { "hide" }), if hidden { "Suggest again" } else { "Not interested" }));
    }
    out
}

fn toast(text: impl Into<String>) -> Result<Outcome> {
    Ok(Outcome { toast: Some(text.into()), ..Default::default() })
}

fn changed(text: impl Into<String>) -> Result<Outcome> {
    Ok(Outcome { toast: Some(text.into()).filter(|t: &String| !t.is_empty()), reload: true, ..Default::default() })
}

/// Carry out an action.
pub async fn act(app: &AppState, id: &str) -> Result<Outcome> {
    let (name, arg) = id.split_once(':').unwrap_or((id, ""));
    let split = |arg: &str| -> (Option<String>, String) {
        let (server, key) = arg.split_once('|').unwrap_or(("", arg));
        (Some(server.to_string()).filter(|s| !s.is_empty()), key.to_string())
    };
    match name {
        "open" => Ok(Outcome { screen: Some(arg.into()), ..Default::default() }),
        "url" => Ok(Outcome { url: Some(arg.into()), ..Default::default() }),
        "reload" => changed(""),
        "play-best" => {
            let (server, key) = split(arg);
            let item = title(app, server.as_deref(), &key).await?;
            let best = recommend::choices(app, &item).await.into_iter().next().ok_or_else(|| anyhow!("No server has a playable copy of this."))?;
            let text = format!("{} ({})", best.title, best.reasons.join(", "));
            player::play(app.clone(), best.request_for(&item));
            toast(text)
        }
        "play-copy" | "download-copy" => {
            let parts: Vec<&str> = arg.split('|').collect();
            let [server, key, index, quality] = parts[..] else { bail!("That copy can't be read.") };
            let index: usize = index.parse()?;
            if name == "play-copy" {
                let item = title(app, Some(server), key).await?;
                player::play(app.clone(), PlayRequest { item, media_index: Some(index), quality: Some(quality.into()), ..Default::default() });
                return Ok(Outcome::default());
            }
            let options = downloads::Options { media_index: Some(index), quality: Some(quality.into()), ..Default::default() };
            let n = downloads::enqueue_with(app, Some(server), key, options).await?;
            toast(if n == 0 { "Already downloaded".to_string() } else { "Download queued".into() })
        }
        "random-episode" => {
            let (server, show) = split(arg);
            let item = discovery::random_episode(app, server.as_deref(), Some(show.as_str()).filter(|s| !s.is_empty())).await?;
            let text = item.full_title();
            player::play(app.clone(), PlayRequest { item, resume: false, ..Default::default() });
            toast(text)
        }
        "hide" | "show-again" => {
            let (server, key) = split(arg);
            let item = title(app, server.as_deref(), &key).await?;
            if name == "hide" {
                let title = discovery::hide(app, &item)?;
                return changed(format!("“{title}” won't be suggested again"));
            }
            let keys: Vec<String> = discovery::hidden(app).into_iter().map(|h| h.key).collect();
            for key in keys.iter().filter(|_| discovery::is_hidden(app, &item)) {
                if Some(key.as_str()) == item.grandparent_guid.as_deref() || *key == crate::ops::xsearch::group_key(&item) {
                    discovery::unhide(app, key)?;
                }
            }
            changed(format!("“{}” may be suggested again", item.title()))
        }
        "unhide" => {
            discovery::unhide(app, arg)?;
            changed("")
        }
        "server-include" | "server-exclude" => {
            unified::include(app, arg, name == "server-include")?;
            changed("")
        }
        "server-up" | "server-down" => {
            unified::prefer(app, arg, if name == "server-up" { -1 } else { 1 })?;
            changed("")
        }
        "sync-retry" => {
            offline::retry(app).await?;
            let left = offline::waiting(app);
            changed(if left == 0 { "Everything is synced".to_string() } else { format!("{} still waiting", count(left, "watch is", "watches are")) })
        }
        "sync-discard" => {
            offline::discard(arg)?;
            changed("")
        }
        "remove-downloads" => {
            let ids: Vec<String> = arg.split(',').map(str::to_string).collect();
            let n = downloads::remove_many(app, &ids);
            changed(format!("Removed {}", count(n, "download", "downloads")))
        }
        "export-report" => toast(format!("Report saved to {}", diagnostics::export(app).await?.display())),
        "check-update" => match updates::check(app, true).await? {
            Some(u) => changed(format!("Patina {} is available", u.version)),
            None => toast("You have the latest version"),
        },
        "skip-update" => {
            updates::skip(arg)?;
            changed("")
        }
        "setup-done" => {
            app.try_update_settings(|s| {
                s.app.setup_done = true;
                Ok(())
            })?;
            Ok(Outcome { screen: Some("home".into()), ..Default::default() })
        }
        "browse-offline" => {
            cache::browse(app).await?;
            Ok(Outcome::default())
        }
        "home-row" => {
            let on = !discovery::on_home(app, arg);
            discovery::set_home_row(app, arg, on)?;
            changed(if on { "Added to Home" } else { "Removed from Home" })
        }
        "tune" => {
            player::tune(app, serde_json::from_str(arg)?);
            // The player publishes its new state shortly after.
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            changed("")
        }
        "set" => {
            let (key, value) = arg.split_once(':').ok_or_else(|| anyhow!("What should it be set to?"))?;
            crate::form::set(app, key, serde_json::from_str(value).unwrap_or_else(|_| value.into()))?;
            changed("")
        }
        other => bail!("There is no action called {other}."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_carry_parameters() {
        let id = address("tonight", &[("minutes", "90"), ("theme", "Heists and crooks"), ("empty", "")]);
        assert_eq!(id, "tonight?minutes=90&theme=Heists+and+crooks");
        let a = Address::parse(&id).unwrap();
        assert_eq!((a.0, a.number::<u32>("minutes"), a.get("theme").as_deref()), ("tonight", Some(90), Some("Heists and crooks")));
        assert_eq!(a.get("empty"), None);
        assert_eq!(address("stats", &[]), "stats");
    }

    #[test]
    fn positions_read_like_a_clock() {
        assert_eq!((clock(61_000), clock(3_723_000)), ("1:01".to_string(), "1:02:03".to_string()));
    }

    /// Front ends run these on their own threads; it is enough that this compiles.
    #[allow(dead_code)]
    fn sendable(app: &AppState) {
        fn check(_: impl Send) {}
        check(load(app, ""));
        check(act(app, ""));
        check(crate::unified::continue_watching(app, 1));
        check(crate::unified::recently_added(app, 1));
        check(discovery::home_rows(app, 1));
    }
}
