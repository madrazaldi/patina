//! The command table: the app's whole API, one entry per command, named and shaped as the
//! desktop webview's commands were (`set_watched` with `{ ratingKey, watched }`). Arguments
//! are camelCase JSON; results are what the core serializes.

use anyhow::{Context, Result, anyhow, bail};
use patina_core::{cache, form, network, offline, ops, screens, unified};
use patina_core::{AppState, controls, downloads, failure, livetv, lyrics, player, prefs, seerr, servers, session, smart, tracks, undo};
use patina_plex::{LibraryQuery, MetadataOptions, Params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

/// A command's arguments.
pub struct Args(Map<String, Value>);

impl Args {
    pub fn new(v: Value) -> Self {
        match v {
            Value::Object(m) => Self(m),
            _ => Self(Map::new()),
        }
    }

    fn get<T: DeserializeOwned>(&self, key: &str) -> Result<T> {
        let v = self.0.get(key).cloned().ok_or_else(|| anyhow!("missing argument {key}"))?;
        serde_json::from_value(v).with_context(|| format!("argument {key}"))
    }

    /// Missing or null is `None`.
    fn opt<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        match self.0.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => serde_json::from_value(v.clone()).map(Some).with_context(|| format!("argument {key}")),
        }
    }

    fn or<T: DeserializeOwned>(&self, key: &str, default: T) -> Result<T> {
        Ok(self.opt(key)?.unwrap_or(default))
    }

    fn s(&self, key: &str) -> Result<String> {
        self.get(key)
    }

    fn os(&self, key: &str) -> Result<Option<String>> {
        self.opt(key)
    }
}

fn to<T: Serialize>(v: T) -> Result<Value> {
    Ok(serde_json::to_value(v)?)
}

const NONE: Result<Value> = Ok(Value::Null);

fn trimmed(s: Option<String>) -> Option<String> {
    s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// Reports progress to the app: the id the call passed as `progressId`, and the progress so far.
pub type Progress = dyn Fn(u64, Value) + Send + Sync;

pub async fn dispatch(app: &AppState, method: &str, a: Args, progress: &Progress) -> Result<Value> {
    match method {
        // App
        "snapshot" => to(app.snapshot()),
        "info" => to(ops::setup::info()),
        "settings" => {
            let s = app.settings();
            Ok(json!({ "player": s.player, "ui": s.ui, "app": s.app }))
        }
        "set_player_settings" => {
            let patch: Value = a.get("player")?;
            app.try_update_settings(|s| patina_core::config::patch(&mut s.player, patch))?;
            NONE
        }
        "set_ui_settings" => {
            let patch: Value = a.get("ui")?;
            app.try_update_settings(|s| patina_core::config::patch(&mut s.ui, patch))?;
            NONE
        }

        // Session
        "retry" => {
            session::retry(app).await;
            NONE
        }
        "start_pin" => to(session::create_pin(app, a.or("strong", false)?).await?),
        "complete_pin" => {
            session::complete_pin(app, a.get("id")?, a.get("attempt")?).await?;
            NONE
        }
        "cancel_pin" => {
            session::cancel_pin(app);
            NONE
        }
        "password_sign_in" => {
            session::password_sign_in(app, &a.s("login")?, &a.s("password")?, a.os("code")?.as_deref()).await?;
            NONE
        }
        "sign_in_manual" => {
            session::sign_in_manual(app, &a.s("url")?, &a.s("token")?).await?;
            NONE
        }
        "pick_server" => {
            let id = a.s("id")?;
            session::run(app, session::pick_server(app, &id)).await;
            NONE
        }
        "switch_server" => {
            session::switch_server(app, &a.s("id")?).await?;
            NONE
        }
        "switch_user" => {
            session::switch_user(app, &a.s("uuid")?, a.os("pin")?.as_deref()).await?;
            NONE
        }
        "sign_out" => {
            session::sign_out(app);
            NONE
        }
        "reload_sections" => {
            session::reload_sections(app).await?;
            NONE
        }
        "home_users" => match app.tv() {
            Some(tv) => to(tv.home_users().await?),
            None => Ok(json!([])),
        },

        // Browsing
        "home_hubs" => to(unified::home(app).await?),
        "section_hubs" => to(app.server()?.section_hubs(&a.s("id")?, 18).await?),
        "section_sorts" => to(app.server()?.section_sorts(&a.s("id")?).await?),
        "section_filter_values" => {
            to(app.server()?.section_filter_values(&a.s("id")?, &a.s("filter")?, a.opt("kind")?).await?)
        }
        "section_items" => {
            let filters: Vec<(String, String)> = a.or("filters", Vec::new())?;
            let query = LibraryQuery {
                kind: a.opt("kind")?,
                sort: a.os("sort")?,
                unwatched: a.or("unwatched", false)?,
                filters: Params(filters),
                start: a.get("start")?,
                size: a.get("size")?,
            };
            to(app.server()?.section_items(&a.s("id")?, &query).await?)
        }
        "collections" => to(app.server()?.collections(&a.s("id")?).await?),
        "listing" => {
            let params = Params::new()
                .set("X-Plex-Container-Start", a.get::<u32>("start")?)
                .set("X-Plex-Container-Size", a.get::<u32>("size")?);
            to(app.server()?.fetch(&a.s("path")?, &params).await?)
        }
        "search" => to(app.server()?.search_hubs(&a.s("query")?, 24, None).await?),
        "metadata" => {
            let server = a.os("server")?;
            let found = servers::server_for(app, server.as_deref()).await?.metadata(&a.s("ratingKey")?, MetadataOptions::full()).await?;
            let mut items: Vec<_> = found.into_iter().collect();
            servers::tag(app, &mut items, server.as_deref());
            to(items.into_iter().next())
        }
        "children" => {
            let server = a.os("server")?;
            let s = servers::server_for(app, server.as_deref()).await?;
            let key = a.s("ratingKey")?;
            let mc = if a.or("collection", false)? { s.collection_items(&key).await? } else { s.children(&key).await? };
            let mut items = mc.metadata;
            servers::tag(app, &mut items, server.as_deref());
            to(items)
        }
        "find_by_guid" => to(app.server()?.find_by_guid(&a.s("guid")?).await?.into_iter().next().map(|m| m.rating_key().to_string())),

        // Item actions
        "set_watched" => {
            undo::set_watched(app, a.os("server")?.as_deref(), &[a.s("ratingKey")?], a.get("watched")?).await?;
            NONE
        }
        "set_watched_many" => {
            let keys: Vec<String> = a.get("ratingKeys")?;
            undo::set_watched(app, None, &keys, a.get("watched")?).await?;
            NONE
        }
        "rate" => {
            app.server()?.rate(&a.s("ratingKey")?, a.opt("rating")?).await?;
            NONE
        }
        "select_streams" => {
            let s = servers::server_for(app, a.os("server")?.as_deref()).await?;
            s.select_streams(a.get("partId")?, a.opt("audio")?, a.opt("subtitle")?, true).await?;
            NONE
        }
        "refresh_metadata" => {
            app.server()?.refresh_metadata(&a.s("ratingKey")?, true).await?;
            NONE
        }
        "analyze_metadata" => {
            app.server()?.analyze_metadata(&a.s("ratingKey")?).await?;
            NONE
        }
        "remove_from_continue_watching" => {
            undo::remove_from_continue_watching(app, &a.s("ratingKey")?).await?;
            NONE
        }
        "clear_progress" => {
            undo::clear_progress(app, &a.s("ratingKey")?).await?;
            NONE
        }
        "delete_item" => {
            app.server()?.delete_metadata(&a.s("ratingKey")?).await?;
            NONE
        }
        "edit_metadata" => {
            let fields: Vec<(String, String)> = a.or("fields", Vec::new())?;
            let tags: Vec<ops::edit::TagEdit> = a.or("tags", Vec::new())?;
            ops::edit::edit_metadata(app, &a.s("ratingKey")?, &fields, &tags).await?;
            NONE
        }
        "artwork" => {
            let s = app.server()?;
            let key = a.s("ratingKey")?;
            to(if a.s("kind")? == "art" { s.arts(&key).await? } else { s.posters(&key).await? })
        }
        "set_artwork" => {
            let s = app.server()?;
            let (key, url) = (a.s("ratingKey")?, a.s("url")?);
            if a.s("kind")? == "art" { s.set_art(&key, &url).await? } else { s.set_poster(&key, &url).await? }
            NONE
        }
        "matches" => {
            let title = trimmed(a.os("title")?);
            to(app.server()?.matches(&a.s("ratingKey")?, title.as_deref(), a.opt("year")?, None).await?)
        }
        "apply_match" => {
            app.server()?.apply_match(&a.s("ratingKey")?, &a.s("guid")?, a.os("name")?.as_deref()).await?;
            NONE
        }
        "unmatch" => {
            app.server()?.unmatch(&a.s("ratingKey")?).await?;
            NONE
        }
        "search_subtitles" => to(app
            .server()?
            .search_subtitles(&a.s("ratingKey")?, &a.s("language")?, a.or("hearingImpaired", false)?, a.or("forced", false)?)
            .await?),
        "download_subtitle" => {
            app.server()?.download_subtitle(&a.s("ratingKey")?, &a.s("key")?).await?;
            NONE
        }
        "delete_stream" => {
            app.server()?.delete_stream(a.get("id")?).await?;
            NONE
        }

        // Undo
        "undo_last" => to(undo::last(app).map(|(id, label)| json!({ "id": id, "label": label }))),
        "undo_action" => to(undo::undo(app, a.opt("id")?).await?),

        // Watchlist and playlists
        "watchlist" => to(ops::lists::watchlist(app).await?),
        "watchlisted" => to(ops::lists::watchlisted(app, &a.s("discoverId")?).await?),
        "set_watchlisted" => {
            let tv = app.plex_tv()?;
            let id = a.s("discoverId")?;
            if a.get("on")? { tv.add_to_watchlist(&id).await? } else { tv.remove_from_watchlist(&id).await? }
            NONE
        }
        "playlists" => {
            let kind = a.os("kind")?;
            let smart = kind.is_some().then_some(false);
            to(app.server()?.playlists(kind.as_deref(), smart).await?)
        }
        "playlist" => to(ops::lists::playlist(app, &a.s("id")?).await?),
        "add_to_playlist" => {
            let kind = a.os("kind")?.unwrap_or_else(|| "video".into());
            ops::lists::add_to_playlist(app, &a.s("ratingKey")?, a.os("playlist")?.as_deref(), a.os("title")?.as_deref(), &kind).await?;
            NONE
        }
        "remove_from_playlist" => {
            undo::remove_from_playlist(app, &a.s("id")?, a.get("itemId")?).await?;
            NONE
        }
        "delete_playlist" => {
            app.server()?.delete_playlist(&a.s("id")?).await?;
            NONE
        }
        "move_playlist_item" => {
            app.server()?.move_playlist_item(&a.s("id")?, a.get("itemId")?, a.opt("after")?).await?;
            NONE
        }
        "update_playlist" => {
            let (title, summary) = (a.s("title")?, a.s("summary")?);
            app.server()?.update_playlist(&a.s("id")?, Some(title.trim()), Some(summary.trim())).await?;
            NONE
        }
        "clear_playlist" => {
            app.server()?.clear_playlist(&a.s("id")?).await?;
            NONE
        }

        // Playback
        "play" => {
            player::play(app.clone(), a.get("request")?);
            NONE
        }
        "control" => {
            player::control(app, a.get("command")?);
            NONE
        }
        "tune" => {
            player::tune(app, a.get("command")?);
            NONE
        }
        "skip_marker" => {
            player::skip_marker(app);
            NONE
        }
        "playback_state" => to(controls::playback_state(app)),
        "playback_failure" => to(failure::current(app)),
        "recover_playback" => {
            failure::recover(app, a.get("action")?)?;
            NONE
        }
        "dismiss_failure" => {
            failure::clear(app);
            NONE
        }
        "saved_queue" => to(ops::playback::saved_queue(app)),
        "resume_saved" => {
            ops::playback::resume_saved(app)?;
            NONE
        }
        "forget_saved" => {
            ops::playback::forget_saved(app);
            NONE
        }
        "queue" => {
            player::queue(app.clone(), a.get("command")?);
            NONE
        }
        "queue_items" => {
            player::queue_items(app.clone(), a.get("items")?)?;
            NONE
        }
        "lyrics" => to(lyrics::load(&app.server()?, &a.s("ratingKey")?).await?),
        "tracks_load" => {
            tracks::load(app, &a.s("show")?).await?;
            NONE
        }
        "tracks_view" => to(tracks::view(app, &a.get("query")?)?),
        "tracks_apply" => {
            let id = a.opt::<u64>("progressId")?;
            let changes: Vec<tracks::PartChange> = a.get("changes")?;
            tracks::apply(app, changes, |done, total| {
                if let Some(id) = id {
                    progress(id, json!([done, total]));
                }
            })
            .await?;
            NONE
        }

        // Playback preferences
        "playback_prefs" => to(prefs::view(app, a.os("show")?.as_deref())?),
        "set_playback_prefs" => {
            prefs::save(app, a.os("show")?.as_deref(), a.os("title")?.as_deref(), a.get("rules")?)?;
            NONE
        }
        "playback_prefs_shows" => to(prefs::shows(app)?),
        "preferred_version" => to(prefs::preferred_version(app, &a.get("item")?)),
        "tracks_remember" => {
            prefs::remember_tracks(app, &a.get("query")?)?;
            NONE
        }

        // Activity and server administration
        "sessions" => to(app.server()?.sessions().await?),
        "terminate_session" => {
            app.server()?.terminate_session(&a.s("id")?, "Stopped by the server owner.").await?;
            NONE
        }
        "history" => to(ops::lists::history(app, a.get("page")?).await?),
        "delete_history" => {
            ops::lists::delete_history(app, &a.s("key")?).await?;
            NONE
        }
        "tasks" => to(ops::server::tasks(app).await?),
        "cancel_activity" => {
            app.server()?.cancel_activity(&a.s("uuid")?).await?;
            NONE
        }
        "kill_transcode" => {
            ops::server::kill_transcode(app, &a.s("key")?).await?;
            NONE
        }
        "server_overview" => to(ops::server::server_overview(app).await?),
        "check_for_updates" => {
            app.server()?.check_for_updates(true).await?;
            NONE
        }
        "apply_update" => {
            app.server()?.apply_update(a.or("tonight", false)?, false).await?;
            NONE
        }
        "section_action" => {
            let s = app.server()?;
            let id = a.s("id")?;
            match a.s("action")?.as_str() {
                "scan" => s.refresh_section(&id, false, None).await?,
                "refresh" => s.refresh_section(&id, true, None).await?,
                "analyze" => s.analyze_section(&id).await?,
                "emptyTrash" | "empty_trash" => s.empty_trash(&id).await?,
                other => bail!("unknown library action {other}"),
            }
            NONE
        }
        "server_action" => {
            let s = app.server()?;
            match a.s("action")?.as_str() {
                "scanAll" | "scan_all" => s.refresh_all_sections(false).await?,
                "cleanBundles" | "clean_bundles" => s.clean_bundles().await?,
                "optimizeDatabase" | "optimize_database" => s.optimize_database().await?,
                other => bail!("unknown server action {other}"),
            }
            NONE
        }
        "maintenance" => to(ops::server::maintenance(app).await?),
        "butler_task" => {
            let s = app.server()?;
            let name = a.s("name")?;
            if a.get("start")? { s.start_butler_task(&name).await? } else { s.stop_butler_task(&name).await? }
            NONE
        }
        "butler_all" => {
            let s = app.server()?;
            if a.get("start")? { s.start_all_butler_tasks().await? } else { s.stop_all_butler_tasks().await? }
            NONE
        }
        "prefs" => to(ops::server::settings(app).await?),
        "set_pref" => {
            app.server()?.set_pref(&a.s("id")?, &a.s("value")?).await?;
            NONE
        }
        "users_devices" => to(ops::server::users_devices(app).await?),
        "library_choices" => to(ops::server::library_choices(app, &a.s("kind")?).await?),
        "create_library" => {
            ops::server::create_library(app, &a.get("form")?).await?;
            NONE
        }
        "edit_library" => {
            let locations: Vec<String> = a.or("locations", Vec::new())?;
            ops::server::edit_library(app, &a.s("id")?, &a.s("name")?, &locations).await?;
            NONE
        }
        "delete_library" => {
            ops::server::delete_library(app, &a.s("id")?).await?;
            NONE
        }
        "cancel_scan" => {
            app.server()?.cancel_refresh_section(&a.s("id")?).await?;
            NONE
        }
        "library_prefs" => to(ops::server::library_prefs(app, &a.s("id")?).await?),
        "set_library_pref" => {
            app.server()?.set_section_prefs(&a.s("id")?, &Params::new().set(a.s("pref")?, a.s("value")?)).await?;
            NONE
        }
        "server_stats" => to(ops::server::server_stats(app, a.get("timespan")?, a.get("since")?).await?),
        "save_diagnostics" => to(ops::server::save_diagnostics(app, &a.s("what")?).await?.display().to_string()),

        // Library: filters, folders, related, saved views, pick, search across servers, collections
        "section_filters" => to(ops::library::section_filters(app, &a.s("id")?, a.opt("kind")?).await?),
        "first_characters" => to(app.server()?.section_first_characters(&a.s("id")?, a.opt("kind")?).await?),
        "section_folders" => to(ops::library::section_folders(app, &a.s("id")?, a.os("key")?.as_deref()).await?),
        "item_hubs" => {
            let server = a.os("server")?;
            let (key, kind) = (a.s("ratingKey")?, a.s("kind")?);
            if servers::is_current(app, server.as_deref()) {
                return to(ops::library::item_hubs(app, &key, &kind).await?);
            }
            let on = servers::server_for(app, server.as_deref()).await?;
            let mut hubs = ops::library::item_hubs_on(&on, &key, &kind).await?;
            for hub in &mut hubs {
                servers::tag(app, &mut hub.metadata, server.as_deref());
            }
            to(hubs)
        }
        "saved_views" => to(ops::views::list(app, &a.s("library")?)),
        "new_saved_view" => {
            let scope = ops::views::scope(app).ok_or_else(|| anyhow!("Not connected to a server."))?;
            to(ops::views::SavedView::new(&scope, &a.s("library")?, &a.s("name")?))
        }
        "save_view" => {
            ops::views::save(app, a.get("view")?)?;
            NONE
        }
        "delete_view" => {
            ops::views::remove(app, &a.s("id")?)?;
            NONE
        }
        "pick_options" => to(ops::pick::options(app).await?),
        "pick_something" => to(ops::pick::pick(app, &a.or("query", ops::pick::PickQuery::default())?).await?),
        "search_all_servers" => {
            let id = a.opt::<u64>("progressId")?;
            let query = a.s("query")?;
            to(ops::xsearch::search_all(app, &query, |r| {
                if let Some(id) = id {
                    progress(id, serde_json::to_value(r).unwrap_or(Value::Null));
                }
            })
            .await)
        }
        "add_to_collection" => {
            ops::edit::add_to_collection(app, &a.s("ratingKey")?, a.os("collection")?.as_deref(), a.os("title")?.as_deref()).await?;
            NONE
        }
        "remove_from_collection" => {
            app.server()?.remove_from_collection(&a.s("id")?, &a.s("ratingKey")?).await?;
            NONE
        }
        "move_collection_item" => {
            app.server()?.move_collection_item(&a.s("id")?, &a.s("ratingKey")?, a.os("after")?.as_deref()).await?;
            NONE
        }
        "delete_collection" => {
            app.server()?.delete_collection(&a.s("id")?).await?;
            NONE
        }
        "collection_settings" => {
            let s = app.server()?;
            let id = a.s("id")?;
            if let Some(mode) = a.opt("mode")? {
                s.set_collection_mode(&id, mode).await?;
            }
            if let Some(sort) = a.opt("sort")? {
                s.set_collection_sort(&id, sort).await?;
            }
            NONE
        }

        // Screens and settings every front end shares (see `patina_core::screens` and `form`)
        "screen_menu" => to(json!({
            "entries": screens::MENU.iter().map(|(id, title, about)| json!({ "id": id, "title": title, "about": about })).collect::<Vec<_>>(),
            "setup": screens::wants_setup(app),
            "offline": cache::available(app),
        })),
        "screen" => to(screens::load(app, &a.s("id")?).await?),
        "screen_act" => to(screens::act(app, &a.s("id")?).await?),
        "item_actions" => to(screens::item_actions(app, &a.get("item")?)),
        "form" => to(form::groups(app)),
        "set_form" => {
            form::set(app, &a.s("key")?, a.or("value", Value::Null)?)?;
            NONE
        }
        "set_link" => {
            network::set_link(app, a.get("link")?);
            NONE
        }
        "sync_queue" => to(offline::queue(app)),

        // Downloads
        "downloads" => to(downloads::list(app)),
        "download" => to(downloads::enqueue_with(app, a.os("server")?.as_deref(), &a.s("ratingKey")?, a.or("options", downloads::Options::default())?).await?),
        "remove_download" => {
            downloads::remove(app, &a.s("id")?);
            NONE
        }
        "pause_download" => {
            downloads::pause(app, &a.s("id")?);
            NONE
        }
        "retry_download" => {
            downloads::retry(app, &a.s("id")?);
            NONE
        }
        "play_downloads" => {
            let ids: Vec<String> = a.get("ids")?;
            ops::playback::play_downloads(app, &ids)?;
            NONE
        }
        "smart_downloads" => to(smart::overview(app)),
        "set_smart_download" => to(smart::set_policy(app, &a.s("ratingKey")?, a.get("keep")?, a.get("deleteWatched")?).await?),
        "update_smart_download" => {
            smart::update_policy(app, &a.s("id")?, a.get("patch")?)?;
            NONE
        }
        "remove_smart_download" => {
            smart::remove_policy(app, &a.s("id")?, a.or("deleteDownloads", false)?)?;
            NONE
        }
        "set_download_budget" => {
            smart::set_budget(app, a.opt("bytes")?)?;
            NONE
        }
        "run_smart_downloads" => to(smart::reconcile(app).await?),

        // Live TV
        "livetv_available" => to(livetv::available(&app.server()?).await),
        "livetv_guide" => to(livetv::guide(&app.server()?, a.get::<i64>("hours")?.clamp(1, 24)).await?),
        "livetv_watch" => {
            ops::playback::livetv_watch(app, &a.s("dvr")?, &a.s("channel")?, &a.s("title")?).await?;
            NONE
        }
        "recordings" => to(livetv::recordings(&app.server()?).await?),
        "record" => {
            livetv::record(&app.server()?, &a.s("guid")?).await?;
            NONE
        }
        "delete_recording_rule" => {
            livetv::delete_rule(&app.server()?, &a.s("id")?).await?;
            NONE
        }

        // Seerr
        "seerr_config" => to(seerr::config(app)),
        "seerr_status" => to(seerr::status(app).await?),
        "seerr_connect" => to(seerr::connect(app, &a.s("url")?, a.os("apiKey")?.as_deref()).await?),
        "seerr_disconnect" => {
            seerr::disconnect(app)?;
            NONE
        }
        "seerr_discover" => to(seerr::discover(app, a.s("list")?.parse()?, a.or("page", 1)?).await?),
        "seerr_search" => to(seerr::search(app, &a.s("query")?, a.or("page", 1)?).await?),
        "seerr_details" => to(seerr::details(app, a.get("mediaType")?, a.get("tmdbId")?).await?),
        "seerr_request" => to(seerr::request(app, &a.get("request")?).await?),
        "seerr_request_options" => to(seerr::request_options(app, a.get("mediaType")?, a.or("is4k", false)?).await?),
        "seerr_requests" => {
            let filter = a.os("filter")?.unwrap_or_else(|| "all".into());
            to(seerr::requests(app, filter.parse()?, a.or("page", 1)?, a.or("mine", false)?).await?)
        }
        "seerr_request_action" => {
            seerr::request_action(app, a.get("id")?, a.s("action")?.parse()?).await?;
            NONE
        }
        "seerr_page_url" => to(seerr::page_url(app, a.get("mediaType")?, a.get("tmdbId")?)?),

        "prune_image_cache" => {
            tokio::task::spawn_blocking(patina_core::images::prune_cache).await?;
            NONE
        }

        // Let the playback reports reach Plex (the app is moving to the background).
        "flush_reports" => {
            let ms = a.or::<u64>("timeoutMs", 10_000)?;
            to(patina_core::report::flush(app, std::time::Duration::from_millis(ms)).await)
        }

        other => bail!("unknown command {other}"),
    }
}
