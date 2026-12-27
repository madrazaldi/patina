//! What is known about the network: how this machine is connected (for "Wi-Fi only"
//! downloads) and how fast each server has turned out to be (for choosing a copy).
//!
//! Speeds are learned from real transfers: downloads, playback that had to stop and wait, and
//! a short test ([`measure`]) when nothing is known yet. They are kept per server and kind of
//! connection in `network.json` in the data directory, so a server reached over the internet
//! doesn't inherit the speed it has at home.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::Result;
use futures::StreamExt;
use patina_plex::{Metadata, PlexServer};
use serde::{Deserialize, Serialize};

use crate::state::AppState;
use crate::{config, storage};

/// How this machine reaches the network.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Link {
    Wifi,
    /// A cable; as good as Wi-Fi for "Wi-Fi only".
    Wired,
    Cellular,
    Offline,
    #[default]
    Unknown,
}

impl Link {
    /// Whether "Wi-Fi only" lets a transfer run. An unknown link is allowed: a desktop that
    /// can't tell should not silently never download.
    pub fn unmetered(self) -> bool {
        matches!(self, Link::Wifi | Link::Wired | Link::Unknown)
    }

    pub fn label(self) -> &'static str {
        match self {
            Link::Wifi => "Wi-Fi",
            Link::Wired => "wired",
            Link::Cellular => "cellular",
            Link::Offline => "offline",
            Link::Unknown => "unknown",
        }
    }
}

/// This module's share of [`AppState`].
#[derive(Default)]
pub(crate) struct Service {
    /// What the front end reported (iOS knows; the desktop looks for itself).
    told: Mutex<Option<Link>>,
    looked: Mutex<Option<(Instant, Link)>>,
}

/// The front end knows the link (iOS's path monitor).
pub fn set_link(app: &AppState, link: Link) {
    *app.network.told.lock().unwrap() = Some(link);
    crate::downloads::resume(app);
}

/// How this machine is connected, looked up at most every 20 seconds. May run a system tool:
/// call it off the UI thread.
pub fn link(app: &AppState) -> Link {
    if let Some(link) = *app.network.told.lock().unwrap() {
        return link;
    }
    let mut looked = app.network.looked.lock().unwrap();
    if let Some((at, link)) = *looked
        && at.elapsed() < Duration::from_secs(20)
    {
        return link;
    }
    let link = detect();
    *looked = Some((Instant::now(), link));
    link
}

#[cfg(target_os = "linux")]
fn detect() -> Link {
    let Ok(routes) = std::fs::read_to_string("/proc/net/route") else { return Link::Unknown };
    let Some(name) = default_route(&routes) else { return Link::Offline };
    let sys = std::path::Path::new("/sys/class/net").join(&name);
    interface_kind(&name, sys.join("wireless").exists() || sys.join("phy80211").exists())
}

/// The interface of the default route with the lowest metric, from `/proc/net/route`.
#[cfg(any(target_os = "linux", test))]
fn default_route(table: &str) -> Option<String> {
    table
        .lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            (f.len() > 7 && f[1] == "00000000" && f[7] == "00000000").then(|| (f[6].parse::<u32>().unwrap_or(u32::MAX), f[0].to_string()))
        })
        .min()
        .map(|(_, name)| name)
}

#[cfg(any(target_os = "linux", test))]
fn interface_kind(name: &str, wireless: bool) -> Link {
    if wireless || name.starts_with("wl") {
        Link::Wifi
    } else if name.starts_with("ww") || name.starts_with("ppp") || name.starts_with("rmnet") {
        Link::Cellular
    } else if name.starts_with("en") || name.starts_with("eth") {
        Link::Wired
    } else {
        // A VPN or bridge hides what is underneath.
        Link::Unknown
    }
}

#[cfg(target_os = "macos")]
fn detect() -> Link {
    let run = |program: &str, args: &[&str]| {
        std::process::Command::new(program).args(args).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    };
    let Some(route) = run("/sbin/route", &["-n", "get", "default"]) else { return Link::Unknown };
    let Some(device) = route.lines().find_map(|l| l.trim().strip_prefix("interface:")).map(str::trim) else { return Link::Offline };
    run("/usr/sbin/networksetup", &["-listallhardwareports"]).map_or(Link::Unknown, |ports| hardware_port(&ports, device))
}

/// What `networksetup -listallhardwareports` calls the device of the default route.
#[cfg(any(target_os = "macos", test))]
fn hardware_port(ports: &str, device: &str) -> Link {
    let mut port = "";
    for line in ports.lines() {
        if let Some(name) = line.strip_prefix("Hardware Port:") {
            port = name.trim();
        } else if line.strip_prefix("Device:").map(str::trim) == Some(device) {
            let port = port.to_lowercase();
            return if port.contains("wi-fi") || port.contains("airport") {
                Link::Wifi
            } else if port.contains("iphone") || port.contains("bluetooth") || port.contains("modem") {
                Link::Cellular
            } else {
                Link::Wired
            };
        }
    }
    Link::Unknown
}

#[cfg(windows)]
fn detect() -> Link {
    use std::os::windows::process::CommandExt;
    const NO_WINDOW: u32 = 0x0800_0000;
    // The media type of the adapter that carries the default route.
    const SCRIPT: &str = "$r = Get-NetRoute -DestinationPrefix '0.0.0.0/0' | Sort-Object RouteMetric | Select-Object -First 1; \
                          if ($r) { (Get-NetAdapter -InterfaceIndex $r.ifIndex).PhysicalMediaType } else { 'none' }";
    let out = std::process::Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT]).creation_flags(NO_WINDOW).output();
    out.map_or(Link::Unknown, |o| media_type(&String::from_utf8_lossy(&o.stdout)))
}

#[cfg(any(windows, test))]
fn media_type(text: &str) -> Link {
    let t = text.trim().to_lowercase();
    if t.contains("802.11") {
        Link::Wifi
    } else if t.contains("802.3") {
        Link::Wired
    } else if t.contains("wan") {
        Link::Cellular
    } else if t == "none" {
        Link::Offline
    } else {
        Link::Unknown
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn detect() -> Link {
    Link::Unknown
}

// Speeds ---------------------------------------------------------------------------

/// What transfers from one server over one kind of connection have shown.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Speed {
    pub server: String,
    /// `local`, `remote` or `relay`.
    pub connection: String,
    /// Kilobits per second, smoothed over the last transfers.
    pub kbps: u32,
    pub samples: u32,
    /// When last measured (unix seconds).
    pub at: i64,
}

fn path() -> PathBuf {
    config::data_dir().join("network.json")
}

/// A speed older than this says little about today.
const STALE: i64 = 14 * 24 * 3600;
/// Transfers shorter than this measure the connection's start-up, not its speed.
const MIN_BYTES: u64 = 512 * 1024;

/// Fold a transfer into a speed. New samples count for a third, and a slow one for half:
/// expecting too much makes playback stop, expecting too little only costs some quality.
fn fold(old: &Speed, kbps: u32, now: i64) -> (u32, u32) {
    if old.samples == 0 || now - old.at > STALE {
        return (kbps, 1);
    }
    let weight = if kbps < old.kbps { 0.5 } else { 1.0 / 3.0 };
    (((f64::from(old.kbps) * (1.0 - weight)) + f64::from(kbps) * weight).round() as u32, old.samples.saturating_add(1))
}

/// Remember a transfer of `bytes` from `server` that took `took`.
pub fn record(server: &str, connection: &str, bytes: u64, took: Duration) {
    if bytes < MIN_BYTES || took.is_zero() {
        return;
    }
    let kbps = (bytes as f64 * 8.0 / 1000.0 / took.as_secs_f64()).min(f64::from(u32::MAX)) as u32;
    note(server, connection, kbps, false);
}

/// Playback at `kbps` could not keep up, so the server is slower than that.
pub fn record_stall(server: &str, connection: &str, kbps: u32) {
    if kbps > 0 {
        note(server, connection, kbps * 4 / 5, true);
    }
}

fn note(server: &str, connection: &str, kbps: u32, ceiling: bool) {
    let now = crate::offline::now();
    let result = storage::update_json::<Vec<Speed>, _>(&path(), |list| {
        let found = list.iter().position(|s| s.server == server && s.connection == connection);
        let old = found.map(|i| list.remove(i)).unwrap_or_default();
        let (kbps, samples) = if ceiling && old.samples > 0 { (old.kbps.min(kbps), old.samples + 1) } else { fold(&old, kbps, now) };
        list.push(Speed { server: server.into(), connection: connection.into(), kbps, samples, at: now });
        list.retain(|s| now - s.at < 6 * STALE);
    });
    if let Err(e) = result {
        tracing::debug!("could not save a network speed: {e:#}");
    }
}

/// What is known about a server's speed, if it was measured recently.
pub fn speed(server: &str, connection: &str) -> Option<Speed> {
    let now = crate::offline::now();
    speeds().into_iter().find(|s| s.server == server && s.connection == connection && s.samples > 0 && now - s.at < STALE)
}

pub fn speeds() -> Vec<Speed> {
    storage::read_json(&path()).unwrap_or_default()
}

/// Read a few seconds of a file to see how fast a server is. Stops at 24 MB or `limit`.
pub async fn measure(server: &PlexServer, id: &str, connection: &str, item: &Metadata, limit: Duration) -> Result<Option<Speed>> {
    let Some(key) = item.media.first().and_then(|m| m.parts.first()).and_then(|p| p.key.clone()) else { return Ok(None) };
    let resp = server.download_range(&key, 0, None).await?;
    let mut stream = resp.bytes_stream();
    let (mut bytes, began) = (0u64, Instant::now());
    // The first bytes come at the pace of the server's disk and TCP's slow start.
    let mut counted = None;
    while bytes < 24 * 1024 * 1024 {
        let left = limit.saturating_sub(began.elapsed());
        match tokio::time::timeout(left, stream.next()).await {
            Ok(Some(chunk)) => {
                bytes += chunk?.len() as u64;
                if counted.is_none() && bytes >= 256 * 1024 {
                    counted = Some((Instant::now(), bytes));
                }
            }
            Ok(None) | Err(_) => break,
        }
    }
    if let Some((from, skipped)) = counted {
        record(id, connection, bytes - skipped, from.elapsed());
    }
    Ok(speed(id, connection))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_route_prefers_the_lowest_metric() {
        let table = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\n\
                     wlan0\t00000000\t0100A8C0\t0003\t0\t0\t600\t00000000\n\
                     enp3s0\t00000000\t0100A8C0\t0003\t0\t0\t100\t00000000\n\
                     enp3s0\t0000A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\n";
        assert_eq!(default_route(table).as_deref(), Some("enp3s0"));
        assert_eq!(default_route("Iface\tDestination\n"), None);
    }

    #[test]
    fn links_are_told_apart_on_every_system() {
        assert_eq!(interface_kind("wlp2s0", false), Link::Wifi);
        assert_eq!(interface_kind("eth0", false), Link::Wired);
        assert_eq!(interface_kind("wwan0", false), Link::Cellular);
        assert_eq!(interface_kind("tun0", false), Link::Unknown);
        let ports = "Hardware Port: Ethernet\nDevice: en5\n\nHardware Port: Wi-Fi\nDevice: en0\n\nHardware Port: iPhone USB\nDevice: en8\n";
        assert_eq!(hardware_port(ports, "en0"), Link::Wifi);
        assert_eq!(hardware_port(ports, "en5"), Link::Wired);
        assert_eq!(hardware_port(ports, "en8"), Link::Cellular);
        assert_eq!(hardware_port(ports, "utun3"), Link::Unknown);
        assert_eq!(media_type("Native 802.11\r\n"), Link::Wifi);
        assert_eq!(media_type("802.3"), Link::Wired);
        assert_eq!(media_type("Wireless WAN"), Link::Cellular);
    }

    #[test]
    fn only_cellular_and_offline_hold_back_wifi_only_transfers() {
        assert!(Link::Wifi.unmetered() && Link::Wired.unmetered() && Link::Unknown.unmetered());
        assert!(!Link::Cellular.unmetered() && !Link::Offline.unmetered());
    }

    #[test]
    fn a_slow_transfer_counts_for_more_than_a_fast_one() {
        let old = Speed { kbps: 30_000, samples: 3, at: 1000, ..Default::default() };
        assert_eq!(fold(&old, 60_000, 1100), (40_000, 4));
        assert_eq!(fold(&old, 10_000, 1100), (20_000, 4));
        assert_eq!(fold(&old, 10_000, 1000 + STALE + 1), (10_000, 1), "stale speeds start over");
        assert_eq!(fold(&Speed::default(), 5_000, 1), (5_000, 1));
    }
}
