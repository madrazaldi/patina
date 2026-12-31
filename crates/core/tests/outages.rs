//! What must survive a server going away, a restart and a change of account, end to end against
//! `tools/mock_pms.py`. Tests named `mpv_…` also need mpv and ffmpeg and are ignored by default.
mod common;

use std::time::Duration;

use common::*;
use patina_core::downloads::{self, State};
use patina_core::player::{self, Control, PlayRequest};
use patina_core::recovery::Scope;
use patina_core::{offline, prefs, smart};
use patina_plex::MetadataOptions;

fn url() -> String {
    std::env::var("PATINA_TEST_SERVER").unwrap()
}

// Downloads ---------------------------------------------------------------------------

/// Versions, files in parts, their subtitles, conversions and sizes nobody knew beforehand.
#[test]
fn downloads_are_the_right_files() {
    let temp = tempfile::tempdir().unwrap();
    media(temp.path(), Some(900_000), 0);
    let mock = Mock::start(temp.path(), "mock", &["--hide-sizes"]);
    worker(temp.path(), "download_worker", &[("PATINA_TEST_SERVER", &mock.url)]);
    let log = mock.log();
    assert!(log.contains("transcode start") && log.contains("\"what\": \"transcode stop\""), "a conversion is started and ended: {log}");
    assert!(log.contains("\"maxVideoBitrate\": \"2000\""), "{log}");
}

#[tokio::test(flavor = "multi_thread")]
async fn download_worker() {
    let Some(dir) = dir() else { return };
    let (app, _) = app();
    app.set_session(Some(session(&url(), "alice")), vec![]);
    let source = std::fs::read(dir.join("media/movie.mkv")).unwrap();
    let get = |key: &str| downloads::list(&app).into_iter().find(|d| d.item.rating_key() == key);
    let done = |key: &'static str| {
        let app = app.clone();
        async move {
            until(&format!("download {key}"), Duration::from_secs(20), || {
                let d = downloads::list(&app).into_iter().find(|d| d.item.rating_key() == key);
                assert!(d.as_ref().is_none_or(|d| d.state != State::Failed), "{d:?}");
                d.is_some_and(|d| d.state == State::Done)
            })
            .await
        }
    };

    // Without preferences the first version; with them the one playback would pick.
    downloads::enqueue(&app, "108").await.unwrap();
    done("108").await;
    assert_eq!(get("108").unwrap().media_id, Some(1081));
    prefs::save(&app, None, None, prefs::Rules { resolution: Some(prefs::Resolution::Uhd), ..Default::default() }).unwrap();
    downloads::remove(&app, &get("108").unwrap().id);
    downloads::enqueue(&app, "108").await.unwrap();
    done("108").await;
    assert_eq!(get("108").unwrap().media_id, Some(1082));
    // Asking for a version by hand replaces the other one.
    let options = downloads::Options { media_index: Some(0), ..Default::default() };
    let replaced = get("108").unwrap().id;
    assert_eq!(downloads::enqueue_ids(&app, None, "108", options.clone()).await.unwrap(), [replaced]);
    done("108").await;
    assert_eq!(get("108").unwrap().media_id, Some(1081));
    assert_eq!(downloads::enqueue_with(&app, None, "108", options).await.unwrap(), 0, "already there");
    // One that doesn't exist takes nothing away.
    let wrong = downloads::Options { media_index: Some(99), ..Default::default() };
    assert!(downloads::enqueue_with(&app, None, "108", wrong).await.is_err());
    let kept = get("108").unwrap();
    assert!(kept.on_disk());
    // Streamed for the first time since: the downloaded file goes on from there too.
    let receipt = offline::record_online(&Scope::of(&app.session().unwrap()), &kept.item, 61_000, 180_000, false).unwrap().unwrap();
    offline::delivered(&receipt).unwrap();
    assert_eq!(offline::position(&kept), 61_000);

    // A film in two files: both arrive, with the subtitles that go with each.
    downloads::enqueue(&app, "109").await.unwrap();
    done("109").await;
    let d = get("109").unwrap();
    assert_eq!(d.parts.len(), 2);
    assert_eq!(d.size, 2 * source.len() as i64);
    for (file, _) in d.files() {
        assert!(std::fs::read(file).unwrap() == source, "{file}");
    }
    let subtitles: Vec<(usize, &str)> = d.subtitles.iter().map(|s| (s.part, s.language.as_str())).collect();
    assert_eq!(subtitles, [(0, "eng"), (1, "eng")], "the selected language comes along, once per file");
    assert!(std::fs::read_to_string(&d.subtitles[1].file).unwrap().contains("stream 109271"));
    let files: Vec<String> = d.files().iter().map(|(f, _)| f.to_string()).chain(d.subtitles.iter().map(|s| s.file.clone())).collect();
    let usage = downloads::storage_use(&app);
    assert_eq!(usage.titles[0].count, 1);
    assert_eq!(usage.titles[0].bytes, 2 * source.len() as u64);
    downloads::remove(&app, &d.id);
    assert!(files.iter().all(|f| !std::path::Path::new(f).exists()), "removing takes every file");

    // Converted: every segment, once, in order.
    let options = downloads::Options { quality: Some("2m-720".into()), ..Default::default() };
    downloads::enqueue_with(&app, None, "101", options).await.unwrap();
    done("101").await;
    let d = get("101").unwrap();
    assert!(d.files()[0].0.ends_with(".ts"));
    assert!(std::fs::read(d.files()[0].0).unwrap() == source);

    // Waiting for the schedule, unless told to start now.
    use std::ops::Add;
    let hour: u32 = chrono_hour().add(2) % 24;
    app.update_settings(|s| {
        s.downloads.scheduled = true;
        (s.downloads.from_hour, s.downloads.to_hour) = (hour, (hour + 1) % 24);
    });
    downloads::enqueue(&app, "102").await.unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(get("102").unwrap().state, State::Queued);
    assert!(downloads::waiting_for(&app).is_some());
    downloads::start_now(&app, &get("102").unwrap().id);
    done("102").await;
    app.update_settings(|s| s.downloads.scheduled = false);

    // A smart download whose size the listing left out: it is known once the transfer starts.
    for d in downloads::list(&app) {
        downloads::remove(&app, &d.id);
    }
    prefs::save(&app, None, None, prefs::Rules::default()).unwrap();
    smart::set_budget(&app, Some(source.len() as u64 / 2)).unwrap();
    let policy = smart::set_policy(&app, "950", 5, false).await.unwrap();
    // The playlist holds 104, 105 and an episode: each is bigger than the whole budget.
    let report = smart::reconcile(&app).await.unwrap();
    assert_eq!(report.added, 0, "{report:?}");
    assert!(report.over_budget > 0);
    smart::remove_policy(&app, &policy.id, true).unwrap();
}

fn chrono_hour() -> u32 {
    use chrono::Timelike;
    chrono::Local::now().hour()
}

/// The listing hides a file's size, so a policy queues it; the real size then breaks the budget.
#[test]
fn unknown_sizes_are_checked_against_the_budget() {
    let temp = tempfile::tempdir().unwrap();
    media(temp.path(), Some(900_000), 0);
    let mock = Mock::start(temp.path(), "mock", &["--hide-sizes", "--playlist", "108,101"]);
    worker(temp.path(), "budget_worker", &[("PATINA_TEST_SERVER", &mock.url)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn budget_worker() {
    if dir().is_none() {
        return;
    }
    let (app, _) = app();
    app.set_session(Some(session(&url(), "alice")), vec![]);
    app.server().unwrap().unscrobble("108").await.unwrap();
    smart::set_budget(&app, Some(500_000)).unwrap();
    smart::set_policy(&app, "950", 1, false).await.unwrap();
    let _ = smart::reconcile(&app).await.unwrap();
    until("the oversized download to be dropped", Duration::from_secs(10), || {
        downloads::list(&app).is_empty() && smart::known_sizes() > 0
    })
    .await;
    // Now that its size is known it is not queued again until there is room.
    let report = smart::reconcile(&app).await.unwrap();
    assert_eq!((report.added, report.over_budget), (0, 1), "{report:?}");
    smart::set_budget(&app, Some(5_000_000)).unwrap();
    smart::reconcile(&app).await.unwrap();
    until("the download to fit", Duration::from_secs(15), || downloads::list(&app).iter().any(|d| d.state == State::Done)).await;
}


/// Opened from the cache, there is a session but no server: nothing is sent or given up on.
#[test]
fn browsing_offline_leaves_the_queues_alone() {
    let temp = tempfile::tempdir().unwrap();
    media(temp.path(), Some(1000), 0);
    let mock = Mock::start(temp.path(), "mock", &[]);
    let url = mock.url.clone();
    worker(temp.path(), "browse_worker", &[("PATINA_TEST_SERVER", &url), ("PATINA_TEST_STEP", "online")]);
    drop(mock);
    worker(temp.path(), "browse_worker", &[("PATINA_TEST_SERVER", &url), ("PATINA_TEST_STEP", "offline")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn browse_worker() {
    if dir().is_none() {
        return;
    }
    let (app, _) = app();
    if std::env::var("PATINA_TEST_STEP").unwrap() == "online" {
        patina_core::session::sign_in_manual(&app, &url(), "alice").await.unwrap();
        // Held back, so it is still to do when the server is gone.
        app.update_settings(|s| {
            use chrono::Timelike;
            s.downloads.scheduled = true;
            s.downloads.from_hour = (chrono::Local::now().hour() + 2) % 24;
            s.downloads.to_hour = (s.downloads.from_hour + 1) % 24;
        });
        downloads::enqueue(&app, "102").await.unwrap();
        return;
    }
    // As after a plex.tv sign-in: that token is not the server's.
    app.update_settings(|s| {
        s.downloads.scheduled = false;
        s.server = Default::default();
        s.auth.token = Some("account-token".into());
    });
    let account = app.settings().auth.account_id.unwrap();
    patina_core::cache::browse(&app).await.unwrap();
    let session = app.session().unwrap();
    assert_eq!(session.server.token(), "");
    assert_eq!(offline::account(&session), account);
    assert!(offline::retry(&app).await.is_err());
    downloads::resume(&app);
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(downloads::list(&app)[0].state, State::Queued);
}

// Watch progress ----------------------------------------------------------------------

/// Finished while the server was away and Patina was closed since: the server still hears of it,
/// once, and only as the account that watched.
#[test]
fn watches_from_an_outage_reach_the_server_after_a_restart() {
    let temp = tempfile::tempdir().unwrap();
    media(temp.path(), Some(1000), 0);
    let outage = temp.path().join("outage");
    std::fs::write(&outage, "").unwrap();
    let mock = Mock::start(temp.path(), "mock", &["--outage-file", outage.to_str().unwrap()]);
    worker(temp.path(), "outage_worker", &[("PATINA_TEST_SERVER", &mock.url), ("PATINA_TEST_STEP", "outage")]);
    assert!(!mock.log().contains("\"what\": \"scrobble\""));
    std::fs::remove_file(&outage).unwrap();
    worker(temp.path(), "outage_worker", &[("PATINA_TEST_SERVER", &mock.url), ("PATINA_TEST_STEP", "other account")]);
    assert!(!mock.log().contains("\"what\": \"scrobble\""), "another account must not send it");
    worker(temp.path(), "outage_worker", &[("PATINA_TEST_SERVER", &mock.url), ("PATINA_TEST_STEP", "back")]);
    let log = mock.log();
    assert_eq!(log.matches("\"what\": \"scrobble\"").count(), 1, "{log}");
}

#[tokio::test(flavor = "multi_thread")]
async fn outage_worker() {
    if dir().is_none() {
        return;
    }
    let (app, _) = app();
    let alice = session(&url(), "alice");
    let scope = Scope::of(&alice);
    match std::env::var("PATINA_TEST_STEP").unwrap().as_str() {
        "outage" => {
            app.set_session(Some(alice.clone()), vec![]);
            let item = |key: &str, title: &str| patina_plex::Metadata { rating_key: Some(key.into()), title: Some(title.into()), kind: Some("movie".into()), ..Default::default() };
            offline::record_online(&scope, &item("103", "Finished"), 179_000, 180_000, true).unwrap().unwrap();
            offline::record_online(&scope, &item("104", "Half way"), 90_000, 180_000, false).unwrap().unwrap();
            let queue = offline::queue(&app);
            assert_eq!(queue.len(), 2);
            assert!(queue.iter().all(|w| w.mine));
            assert!(offline::retry(&app).await.is_err(), "the server is away");
            let queue = offline::queue(&app);
            assert_eq!(queue.len(), 2, "nothing is lost");
            assert!(queue[0].attempts > 0 && queue[0].error.is_some());
        }
        "other account" => {
            app.set_session(Some(session(&url(), "bob")), vec![]);
            offline::retry(&app).await.unwrap();
            assert_eq!(offline::queue(&app).iter().filter(|w| !w.mine).count(), 2);
        }
        _ => {
            app.set_session(Some(alice.clone()), vec![]);
            assert_eq!(offline::retry(&app).await.unwrap(), 2);
            assert!(offline::queue(&app).is_empty());
            let get = async |key: &str| alice.server.metadata(key, MetadataOptions::default()).await.unwrap().unwrap();
            assert!(get("103").await.is_watched());
            assert_eq!(get("104").await.view_offset, Some(90_000));
            // Again: nothing is sent twice.
            offline::retry(&app).await.unwrap();
        }
    }
}

/// The same through the player: an episode finishes in mpv while the server is away.
#[test]
#[ignore = "requires mpv, ffmpeg and python3"]
fn mpv_finishing_during_an_outage_still_counts() {
    let temp = tempfile::tempdir().unwrap();
    media(temp.path(), None, 12);
    let outage = temp.path().join("outage");
    let mock = Mock::start(temp.path(), "mock", &["--outage-file", outage.to_str().unwrap()]);
    worker(temp.path(), "mpv_outage_worker", &[("PATINA_TEST_SERVER", &mock.url)]);
    let log = mock.log();
    assert!(log.contains("refused /:/timeline"), "the final report hit the outage: {log}");
    assert_eq!(log.matches("\"what\": \"scrobble\"").count(), 1, "{log}");
}

#[tokio::test(flavor = "multi_thread")]
async fn mpv_outage_worker() {
    let Some(dir) = dir() else { return };
    let (app, toasts) = app();
    let alice = session(&url(), "alice");
    app.set_session(Some(alice.clone()), vec![]);
    let item = alice.server.metadata("105", MetadataOptions::default()).await.unwrap().unwrap();
    player::play(app.clone(), PlayRequest { item, resume: false, ..Default::default() });
    until("playback", Duration::from_secs(15), || app.now_playing().is_some_and(|n| n.position_ms > 500)).await;
    // All of a short file is buffered by now; the server goes away and the film ends.
    tokio::time::sleep(Duration::from_secs(1)).await;
    std::fs::write(dir.join("outage"), "").unwrap();
    player::control(&app, Control::SeekTo(11.0));
    until("the end", Duration::from_secs(15), || app.now_playing().is_none()).await;
    assert_eq!(offline::queue(&app).len(), 1, "written down before it was sent");
    until("the retries to run out", Duration::from_secs(40), || toasts.0.lock().unwrap().iter().any(|t| t.contains("will sync"))).await;
    std::fs::remove_file(dir.join("outage")).unwrap();
    assert_eq!(offline::retry(&app).await.unwrap(), 1);
    assert!(alice.server.metadata("105", MetadataOptions::default()).await.unwrap().unwrap().is_watched());
}

/// A film in two files is one entry with one timeline: seeking crosses over, and its position counts from the start.
#[test]
#[ignore = "requires mpv, ffmpeg and python3"]
fn mpv_plays_a_film_in_parts_as_one() {
    let temp = tempfile::tempdir().unwrap();
    media(temp.path(), None, 12);
    // Preview pictures of each file: one at its start, one ten seconds in.
    let mut bif = b"\x89BIF\r\n\x1a\n".to_vec();
    [0u32, 2, 10_000].iter().for_each(|v| bif.extend(v.to_le_bytes()));
    bif.resize(64, 0);
    [0u32, 88, 1, 93, u32::MAX, 97].iter().for_each(|v| bif.extend(v.to_le_bytes()));
    bif.extend(b"startlate");
    std::fs::write(temp.path().join("media/index.bif"), bif).unwrap();
    let mock = Mock::start(temp.path(), "mock", &["--part-ms", "12000"]);
    worker(temp.path(), "mpv_parts_worker", &[("PATINA_TEST_SERVER", &mock.url)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn mpv_parts_worker() {
    if dir().is_none() {
        return;
    }
    let (app, _) = app();
    let alice = session(&url(), "alice");
    app.set_session(Some(alice.clone()), vec![]);
    let item = alice.server.metadata("109", MetadataOptions::default()).await.unwrap().unwrap();
    let through = async |what: &str| {
        until(what, Duration::from_secs(15), || app.now_playing().is_some_and(|n| n.position_ms > 300 && (23_000..25_000).contains(&n.duration_ms))).await;
        assert_eq!(app.now_playing().unwrap().queue_len, 1);
        player::control(&app, Control::SeekTo(14.0));
        until("the second file", Duration::from_secs(10), || app.now_playing().is_some_and(|n| n.position_ms > 14_300)).await;
    };
    player::play(app.clone(), PlayRequest { item, resume: false, ..Default::default() });
    through("the streamed film").await;
    let previews = patina_core::bif::current(&app).await.expect("preview pictures");
    assert_eq!([11_000, 14_000, 23_000].map(|ms| previews.at(ms)), [(1, &b"late"[..]), (2, &b"start"[..]), (3, &b"late"[..])]);
    player::control(&app, Control::Stop);
    until("the player to close", Duration::from_secs(10), || app.now_playing().is_none()).await;
    patina_core::report::flush(&app, Duration::from_secs(5)).await;
    let offset = alice.server.metadata("109", MetadataOptions::default()).await.unwrap().unwrap().view_offset.unwrap();
    assert!((14_000..20_000).contains(&offset), "the position counts from the start of the film: {offset}");

    // And offline, from both downloaded files, with the bundled subtitles.
    downloads::enqueue(&app, "109").await.unwrap();
    until("the download", Duration::from_secs(20), || downloads::list(&app).iter().any(|d| d.state == State::Done)).await;
    let id = downloads::list(&app)[0].id.clone();
    offline::record(&downloads::list(&app)[0], 100, 24_000, false, 0.9).unwrap();
    patina_core::ops::playback::play_downloads(&app, &[id]).unwrap();
    through("the downloaded film").await;
    player::control(&app, Control::Stop);
    until("the player to close", Duration::from_secs(10), || app.now_playing().is_none()).await;
}
