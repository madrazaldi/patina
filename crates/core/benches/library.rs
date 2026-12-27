//! How the core copes with big libraries, against tools/mock_pms.py. Data and order are the same
//! in every run; each figure is the median of several.
//!
//! ```sh
//! cargo bench -p patina-core --bench library              # 10,000 and 100,000 titles
//! cargo bench -p patina-core --bench library -- --quick   # 10,000, and fail over the limits (CI)
//! ```
//!
//! The limits are generous (about ten times a laptop's figures), so only a change of order trips
//! them. The mock server's own time is part of every request.

#[path = "../tests/common/mod.rs"]
mod common;

use std::time::{Duration, Instant};

use common::{Mock, Sink, media, session};
use patina_core::stats::{Play, summarize};
use patina_core::{AppState, storage, unified};
use patina_plex::{LibraryQuery, MediaType};

struct Bench {
    /// Set by `--quick`: fail when over the limit.
    strict: bool,
    failed: bool,
}

impl Bench {
    fn report(&mut self, name: &str, mut times: Vec<Duration>, limit: Duration) {
        times.sort();
        let median = times[times.len() / 2];
        let over = self.strict && median > limit;
        self.failed |= over;
        println!("{name:<58} {:>9.2} ms{}", median.as_secs_f64() * 1000.0, if over { format!("  OVER THE LIMIT ({} ms)", limit.as_millis()) } else { String::new() });
    }

    fn run(&mut self, name: &str, times: usize, limit: u64, mut f: impl FnMut()) {
        let took = (0..times)
            .map(|_| {
                let at = Instant::now();
                f();
                at.elapsed()
            })
            .collect();
        self.report(name, took, Duration::from_millis(limit));
    }
}

fn plays(n: usize) -> Vec<Play> {
    (0..n)
        .map(|i| Play {
            // Two years, spread evenly.
            at: 1_735_689_600 + (i as i64 * 63_072_000) / n as i64,
            key: format!("title-{}", i * 7919 % (n / 3 + 1)),
            title: format!("Title {}", i * 7919 % (n / 3 + 1)),
            show: (i % 3 != 0).then(|| format!("Show {}", i % 400)),
            movie: i % 3 == 0,
            minutes: 20.0 + (i % 100) as f64,
            genres: vec![format!("Genre {}", i % 23), format!("Genre {}", i % 17)],
        })
        .collect()
}

async fn libraries(b: &mut Bench, n: usize) {
    let dir = tempfile::tempdir().unwrap();
    media(dir.path(), Some(1024), 0);
    let count = n.to_string();
    let mock = Mock::start(dir.path(), "large", &["--large", &count]);
    let app = AppState::new(std::sync::Arc::new(Sink::default()), tokio::runtime::Handle::current());
    app.set_session(Some(session(&mock.url, "x")), Vec::new());
    let server = app.server().unwrap();
    for (what, start) in [("first", 0), ("middle", n / 2), ("last", n - 100)] {
        let mut times = Vec::new();
        for _ in 0..7 {
            let at = Instant::now();
            let page = server.section_items("4", &LibraryQuery::page(start as u32, 100)).await.unwrap();
            times.push(at.elapsed());
            assert_eq!(page.metadata.len(), 100);
        }
        b.report(&format!("{n} titles: {what} page of a library"), times, Duration::from_millis(1500));
    }
    let deep = 3000.min(n);
    let at = Instant::now();
    let page = unified::library(&app, MediaType::Movie, unified::Sort::Title, false, deep - 100, 100).await.unwrap();
    assert_eq!(page.titles.len(), 100);
    b.report(&format!("{n} titles: scroll all servers' movies to {deep}"), vec![at.elapsed()], Duration::from_secs(20));
    let mut again = Vec::new();
    for _ in 0..7 {
        let at = Instant::now();
        unified::library(&app, MediaType::Movie, unified::Sort::Title, false, deep - 100, 100).await.unwrap();
        again.push(at.elapsed());
    }
    b.report(&format!("{n} titles: that page again"), again, Duration::from_millis(100));
}

fn main() {
    let quick = std::env::args().any(|a| a == "--quick");
    let dir = tempfile::tempdir().unwrap();
    // SAFETY: nothing else runs yet.
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", dir.path().join("config"));
        std::env::set_var("PATINA_DATA_DIR", dir.path().join("data"));
        std::env::set_var("PATINA_SECRETS", "file");
    }
    let mut b = Bench { strict: quick, failed: false };
    let sizes: &[usize] = if quick { &[10_000] } else { &[10_000, 100_000] };
    for &n in sizes {
        let list = plays(n);
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
        b.run(&format!("{n} plays: statistics"), 7, n as u64 / 20, || {
            std::hint::black_box(summarize(&list, today));
        });
        let file = dir.path().join("list.json");
        let entries: std::collections::BTreeMap<String, String> = (0..n).map(|i| (format!("title-{i}"), format!("Title {i}"))).collect();
        storage::write(&file, &serde_json::to_vec(&entries).unwrap()).unwrap();
        b.run(&format!("{n} entries: change one in a file on disk"), 7, n as u64 / 10, || {
            storage::update_json(&file, |m: &mut std::collections::BTreeMap<String, String>| m.insert("title-5".into(), "New".into())).unwrap();
        });
        tokio::runtime::Runtime::new().unwrap().block_on(libraries(&mut b, n));
    }
    if b.failed {
        std::process::exit(1);
    }
}
