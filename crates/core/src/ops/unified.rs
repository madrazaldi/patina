//! Account-scoped, bounded fan-out for Home, the CLI and the copy picker.
use super::{
    lists, views,
    xsearch::{self, Group, Results, ServerState},
};
use crate::{AppState, config, controls, offline, prefs, servers, storage};
use anyhow::{Context, Result, ensure};
use futures::StreamExt;
use patina_plex::{Hub, LibraryQuery, Metadata, MetadataOptions};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feed {
    Continue,
    Recent,
    Library,
    Watchlist,
    Episodes,
    Backlog,
    Calendar,
}

#[derive(Serialize)]
pub struct Page {
    #[serde(skip)]
    account: String,
    pub results: Results,
    pub latency_ms: BTreeMap<String, u128>,
    pub routes: BTreeMap<String, String>,
}

pub async fn page(app: &AppState, feed: Feed, start: u32, limit: u32) -> Result<Page> {
    let session = app.session().context("Connect to a server first")?;
    let scope = prefs::Scope::of(&session);
    let targets = xsearch::targets(app);
    let mut results = Results::new(&format!("{feed:?}"), &targets);
    let limit = limit.clamp(1, 200);
    let watch = if feed == Feed::Watchlist { lists::watchlist(app).await? } else { vec![] };
    let watch = &watch;
    let mut stream = futures::stream::iter(targets.into_iter().filter(|t| t.online))
        .map(|t| async move {
            let began = Instant::now();
            let fetch = async {
                let server = servers::server_for(app, Some(&t.id)).await?;
                let items = match feed {
                    Feed::Continue => server.continue_watching(limit).await?,
                    Feed::Recent => server.recently_added(limit).await?,
                    Feed::Watchlist => {
                        let mut items = Vec::new();
                        for m in watch.iter().skip(start as usize).take(limit as usize) {
                            if let Some(guid) = &m.guid {
                                items.extend(server.find_by_guid(guid).await?);
                            }
                        }
                        items
                    }
                    _ => {
                        let mut out = vec![];
                        for dir in server.sections().await?.into_iter().filter(|d| !d.hidden) {
                            let Some(id) = dir.key else { continue };
                            let show = dir.kind.as_deref() == Some("show");
                            if matches!(feed, Feed::Episodes | Feed::Backlog) && !show {
                                continue;
                            }
                            let mut query = LibraryQuery::page(start, limit);
                            if show && matches!(feed, Feed::Episodes | Feed::Calendar) {
                                query.kind = Some(4);
                            }
                            query.sort = Some(
                                match feed {
                                    Feed::Episodes | Feed::Calendar => "originallyAvailableAt:desc",
                                    Feed::Backlog => "lastViewedAt:desc",
                                    _ => "titleSort",
                                }
                                .into(),
                            );
                            let page = server.section_items(&id, &query).await?;
                            out.extend(page.metadata.into_iter().filter(|m| {
                                match feed {
                                    Feed::Backlog => m.viewed_leaf_count.unwrap_or(0) > 0 && m.viewed_leaf_count < m.leaf_count,
                                    Feed::Calendar => m
                                        .originally_available_at
                                        .as_ref()
                                        .is_some_and(|date| date >= &chrono::Utc::now().date_naive().to_string()),
                                    Feed::Episodes => m.kind() == "episode",
                                    _ => true,
                                }
                            }));
                        }
                        out
                    }
                };
                Ok::<_, anyhow::Error>((items, server))
            };
            let response = tokio::time::timeout(xsearch::PER_SERVER, fetch).await;
            (t, response, began.elapsed().as_millis())
        })
        .buffer_unordered(xsearch::CONCURRENCY);
    let mut latency_ms = BTreeMap::new();
    let mut routes = BTreeMap::new();
    while let Some((target, result, elapsed)) = stream.next().await {
        ensure!(prefs::current_scope(app).as_ref() == Some(&scope), "Profile changed");
        latency_ms.insert(target.id.clone(), elapsed);
        match result {
            Ok(Ok((items, server))) => {
                routes.insert(target.id.clone(), controls::connection_info_of(&session, &server, &target.id).kind);
                results.add(&target, items);
            }
            Ok(Err(_)) => results.fail(&target, ServerState::Failed, "Could not load this server".into()),
            Err(_) => results.fail(&target, ServerState::TimedOut, "Timed out".into()),
        }
    }
    results.done = true;
    let order = app.settings().player.server_order;
    for g in &mut results.groups {
        g.copies.sort_by_key(|c| {
            (
                if feed == Feed::Continue { std::cmp::Reverse(c.item.last_viewed_at) } else { std::cmp::Reverse(None) },
                order.iter().position(|id| id == &c.server_id || id == &c.server_name).unwrap_or(usize::MAX),
            )
        });
    }
    results.groups.sort_by(|a, b| {
        let (m, n) = (&a.copies[0].item, &b.copies[0].item);
        match feed {
            Feed::Continue | Feed::Backlog => n.last_viewed_at.cmp(&m.last_viewed_at),
            Feed::Recent => n.added_at.cmp(&m.added_at),
            Feed::Episodes => n.originally_available_at.cmp(&m.originally_available_at),
            Feed::Calendar => m.originally_available_at.cmp(&n.originally_available_at),
            _ => a.title.cmp(&b.title),
        }
        .then_with(|| a.key.cmp(&b.key))
    });
    Ok(Page { account: scope.account, results, latency_ms, routes })
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Catalogue {
    pub schema: u32,
    pub entries: BTreeMap<String, String>,
}

fn cache_path(app: &AppState) -> Result<std::path::PathBuf> {
    let s = app.settings();
    let account = s.auth.account_id.context("No saved account")?;
    ensure!(s.auth.token.is_some() || s.server.manual_token.is_some(), "Sign in before browsing cached titles");
    Ok(catalogue_path(&account))
}

fn catalogue_path(account: &str) -> std::path::PathBuf {
    config::cache_dir().join(format!("catalogue-{}.json", offline::digest(account)))
}
pub fn cached(app: &AppState) -> Result<Catalogue> {
    storage::read_json(&cache_path(app)?)
}
pub fn cache(page: &Page) -> Result<()> {
    // Keep a late response bound to the account that started the request.
    let path = catalogue_path(&page.account);
    storage::update_json::<Catalogue, _>(&path, |c| {
        c.schema = 1;
        for g in &page.results.groups {
            c.entries.insert(
                g.key.clone(),
                format!(
                    "{} ({}) · {}",
                    g.title,
                    g.year.map(|y| y.to_string()).unwrap_or_default(),
                    g.copies.iter().map(|s| s.server_name.as_str()).collect::<Vec<_>>().join(", ")
                ),
            );
        }
    })
}

#[derive(Clone, Serialize)]
pub struct Recommendation {
    pub copy: usize,
    pub version: usize,
    pub reason: String,
    pub quality: String,
}

pub async fn recommend(app: &AppState, g: &Group) -> Result<Recommendation> {
    let session = app.session().context("Sign in first")?;
    let settings = app.settings().player;
    let mut choices = Vec::new();
    let mut stream = futures::stream::iter(g.copies.iter().cloned().enumerate())
        .map(|(i, c)| async move {
            tokio::time::timeout(xsearch::PER_SERVER, async {
                let server = servers::server_for(app, Some(&c.server_id)).await.ok()?;
                let mut item = server.metadata(c.item.rating_key(), MetadataOptions::default()).await.ok().flatten()?;
                item.set_server_id(c.item.server_id());
                Some((i, c, item, server))
            })
            .await
            .ok()
            .flatten()
        })
        .buffer_unordered(xsearch::CONCURRENCY);
    // Give the remaining servers one short grace period once a choice exists.
    let mut deadline = None;
    loop {
        let result =
            if let Some(at) = deadline { tokio::time::timeout_at(at, stream.next()).await.ok().flatten() } else { stream.next().await };
        let Some(result) = result else { break };
        let Some((i, c, item, server)) = result else { continue };
        let route = controls::connection_info_of(&session, &server, &c.server_id).kind;
        let cap = match route.as_str() {
            "relay" => 2000,
            "local" => 0,
            _ => settings.remote_kbps,
        };
        let order = settings.server_order.iter().position(|id| id == &c.server_name || id == &c.server_id).unwrap_or(usize::MAX);
        let rules = prefs::for_item(app, &item);
        for (v, m) in item.media.iter().enumerate() {
            let too_large = cap > 0 && m.bitrate.is_some_and(|rate| rate > i64::from(cap));
            let (score, audio, sub) = prefs::compatibility(&rules, m);
            let quality = if too_large {
                config::QUALITIES.iter().find(|q| q.kbps.is_some_and(|n| n <= cap)).map(|q| q.id).unwrap_or("original")
            } else {
                "original"
            };
            let mut reason = vec![
                c.server_name.clone(),
                route.clone(),
                xsearch::version(m).label,
                if quality == "original" { "Direct play".into() } else { format!("Transcode · {quality}") },
            ];
            if audio {
                reason.push("Preferred audio".into());
            }
            if sub {
                reason.push("Preferred subtitles".into());
            }
            deadline.get_or_insert_with(|| tokio::time::Instant::now() + std::time::Duration::from_millis(800));
            choices.push((
                (too_large, order, score, route != "local", route == "relay", !c.current, i, v),
                Recommendation { copy: i, version: v, reason: reason.join(" · "), quality: quality.into() },
            ));
        }
    }
    ensure!(prefs::current_scope(app) == Some(prefs::Scope::of(&session)), "Profile changed");
    choices.into_iter().min_by_key(|(key, _)| *key).map(|(_, r)| r).context("No available version")
}

fn hub(id: &str, title: &str, items: Vec<Metadata>) -> Hub {
    Hub { hub_identifier: Some(format!("patina.{id}")), title: Some(title.into()), metadata: items, ..Default::default() }
}

pub async fn home(app: &AppState, layout: config::HomeLayout) -> Result<Vec<Hub>> {
    let server = app.server()?;
    let scope = prefs::current_scope(app);
    let mut hubs = server.home_hubs(20).await?;
    let mut extra = Vec::new();
    if layout.unified {
        let feeds = [
            (Feed::Continue, "Continue Watching · All servers"),
            (Feed::Recent, "Recently Added · All servers"),
            (Feed::Episodes, "Latest episodes"),
            (Feed::Backlog, "Unfinished shows"),
            (Feed::Calendar, "Upcoming releases"),
        ];
        let mut seen = HashSet::new();
        let mut random = Vec::new();
        let pages =
            futures::future::join_all(feeds.into_iter().map(|(feed, title)| async move { (feed, title, page(app, feed, 0, 20).await) }))
                .await;
        for (feed, title, response) in pages {
            if let Ok(p) = response {
                let items = p.results.groups.into_iter().filter_map(|g| g.copies.into_iter().next().map(|c| c.item)).collect::<Vec<_>>();
                if feed == Feed::Episodes {
                    random.extend(items.iter().filter(|m| !m.is_watched() && seen.insert(xsearch::group_key(m))).cloned());
                }
                if !items.is_empty() {
                    extra.push(hub(&format!("{feed:?}"), title, items));
                }
            }
        }
        fastrand::shuffle(&mut random);
        if !random.is_empty() {
            extra.push(hub("random", "Random unwatched episodes", random));
        }
    }
    if layout.discovery {
        if let Ok(items) = super::insights::tonight(app, 120, None).await {
            extra.push(hub("tonight", "Tonight · Under two hours", items));
        }
        let scope = views::scope(app).context("Sign in first")?;
        for value in app.settings().ui.saved_views {
            let Ok(v) = serde_json::from_value::<views::SavedView>(value) else { continue };
            if v.scope != scope {
                continue;
            }
            let mut query = LibraryQuery::page(0, 20);
            query.kind = u32::try_from(v.media_type).ok().filter(|v| *v > 0);
            query.unwatched = v.unwatched;
            if !v.sort.is_empty() {
                query.sort = Some(format!("{}{}", v.sort, if v.desc { ":desc" } else { "" }));
            }
            for k in v.toggles {
                query.filters.push(k, 1);
            }
            for x in v.picked {
                query.filters.push(x.filter, x.value);
            }
            if let Ok(page) = server.section_items(&v.library, &query).await {
                extra.push(hub(&v.id, &v.name, page.metadata));
            }
        }
    }
    ensure!(scope == prefs::current_scope(app), "Profile changed");
    extra.append(&mut hubs);
    Ok(extra)
}
