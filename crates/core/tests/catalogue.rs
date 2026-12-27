//! Run with cargo test -p patina-core --test catalogue -- --ignored --nocapture
use patina_core::ops::xsearch::{Results, Target};
use patina_plex::Metadata;
use std::time::Instant;

#[test]
#[ignore = "large catalogue performance check"]
fn large_catalogues() {
    let target = Target { id: "one".into(), name: "One".into(), current: true, online: true };
    let other = Target { id: "two".into(), name: "Two".into(), current: false, online: true };
    for size in [10000, 50000, 100000] {
        let mut results = Results::new("", &[target.clone(), other.clone()]);
        let started = Instant::now();
        for server in [&target, &other] {
            let items = (0..size)
                .map(|i| Metadata {
                    title: Some(format!("Title {i}")),
                    rating_key: Some(i.to_string()),
                    guid: Some(format!("plex://movie/{i}")),
                    kind: Some("movie".into()),
                    ..Default::default()
                })
                .collect();
            results.add(server, items);
        }
        assert_eq!(results.groups.len(), size);
        assert!(results.groups.iter().all(|g| g.copies.len() == 2));
        eprintln!("{size} titles, two copies each · {:?}", started.elapsed());
    }
}
