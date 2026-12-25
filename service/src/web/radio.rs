//! What each node's radio hears and carries, second by second, over the last
//! five minutes (`RADIO_STATS`, `protocol/tunnel.md` §11), for the window's
//! Radio page. Kept in memory only.
//!
//! A node reports only while the page is open: the page asks for the new
//! seconds once a second, and that keeps the node reporting. When nobody has
//! asked for [`WATCH_SECONDS`] it stops by itself.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::tunnel::message::{RadioLink, RadioStats};

// =============================================================================
// Constants
// =============================================================================

/// Seconds kept: one report a second for five minutes.
const MAX_POINTS: usize = 300;

/// The first node firmware that reports.
pub const RADIO_FIRMWARE: [u8; 3] = [0, 15, 0];

/// How long a node goes on after it was last asked to report.
pub const WATCH_SECONDS: u8 = 10;

/// It's asked again at most this often, however many pages are open.
const ASK_EVERY: Duration = Duration::from_secs(3);

// =============================================================================
// Types
// =============================================================================

/// One second, with the addresses its devices had then.
#[derive(Debug, Clone)]
struct Point {
    number: u64,
    at: Instant,
    stats: RadioStats,
    addresses: Vec<Option<String>>,
}

/// One node's last five minutes.
#[derive(Debug, Clone, Default)]
pub struct RadioHistory {
    count: u64,
    points: VecDeque<Point>,
    /// When the node was last asked to report.
    asked: Option<Instant>,
}

// =============================================================================
// Public API
// =============================================================================

impl RadioHistory {
    /// The node reported a second; `devs` are its devices now.
    pub fn record(&mut self, stats: RadioStats, devs: &BTreeMap<u8, String>, now: Instant) {
        if self.points.len() >= MAX_POINTS {
            self.points.pop_front();
        }
        self.count += 1;
        let addresses = stats
            .links
            .iter()
            .map(|l| devs.get(&l.dev).cloned())
            .collect();
        self.points.push_back(Point {
            number: self.count,
            at: now,
            stats,
            addresses,
        });
    }

    /// A page is looking: whether the node is to be asked to go on now.
    pub fn looked_at(&mut self, now: Instant) -> bool {
        let due = self
            .asked
            .is_none_or(|at| now.saturating_duration_since(at) >= ASK_EVERY);
        if due {
            self.asked = Some(now);
        }
        due
    }

    /// The node connected again: it knows nothing of what it was asked.
    pub fn forget_asking(&mut self) {
        self.asked = None;
    }

    /// The seconds after number `after` (0: all of them), oldest first.
    #[must_use]
    pub fn json(&self, after: u64, now: Instant) -> Value {
        // A number from before a restart is past the end: from the start.
        let after = if after > self.count { 0 } else { after };
        let points: Vec<Value> = self
            .points
            .iter()
            .filter(|p| p.number > after)
            .map(|p| point_json(p, now))
            .collect();
        json!({ "last": self.count, "points": points })
    }
}

// =============================================================================
// Helpers
// =============================================================================

fn point_json(point: &Point, now: Instant) -> Value {
    let s = &point.stats;
    let ago = now.saturating_duration_since(point.at).as_millis();
    let links: Vec<Value> = s
        .links
        .iter()
        .zip(&point.addresses)
        .map(|(link, address)| link_json(link, address.as_deref()))
        .collect();
    json!({
        "number": point.number,
        "ago_ms": u64::try_from(ago).unwrap_or(u64::MAX),
        "period_ms": s.period_ms,
        "listening": s.listening,
        "scan_interval_ms": f64::from(s.scan_interval) * 0.625,
        "scan_window_ms": f64::from(s.scan_window) * 0.625,
        "adverts": s.adverts,
        "senders": s.senders,
        "silence_ms": s.silence_ms,
        "events": s.events,
        "events_behind": s.events_behind,
        "links": links,
    })
}

fn link_json(link: &RadioLink, address: Option<&str>) -> Value {
    json!({
        "address": address,
        "interval_ms": (link.interval > 0).then_some(f64::from(link.interval) * 1.25),
        "packets_in": link.packets_in,
        "packets_out": link.packets_out,
        "bytes_in": link.bytes_in,
        "bytes_out": link.bytes_out,
        "avoided": link.avoided(),
    })
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_node_is_asked_now_and_then_while_a_page_looks() {
        let mut history = RadioHistory::default();
        let start = Instant::now();
        let asked: Vec<u64> = (0..8)
            .filter(|s| history.looked_at(start + Duration::from_secs(*s)))
            .collect();
        assert_eq!(asked, [0, 3, 6]);
        assert!(ASK_EVERY.as_secs() * 2 < u64::from(WATCH_SECONDS));
        // It was unplugged and is back.
        history.forget_asking();
        assert!(history.looked_at(start + Duration::from_secs(8)));
    }

    #[test]
    fn a_page_gets_only_what_is_new_to_it() {
        let mut history = RadioHistory::default();
        let start = Instant::now();
        let link = RadioLink {
            dev: 1,
            interval: 6,
            ..RadioLink::default()
        };
        let devs = BTreeMap::from([(1, "02:00:00:00:00:01".to_owned())]);
        for second in 0..400 {
            let stats = RadioStats {
                adverts: second,
                links: vec![link.clone()],
                ..RadioStats::default()
            };
            history.record(stats, &devs, start + Duration::from_secs(second.into()));
        }
        let now = start + Duration::from_secs(399);
        let all = history.json(0, now);
        assert_eq!(all["points"].as_array().unwrap().len(), MAX_POINTS);
        let new = history.json(398, now);
        assert_eq!(new["last"], 400);
        assert_eq!(new["points"].as_array().unwrap().len(), 2);
        assert_eq!(new["points"][0]["ago_ms"], 1000);
        assert_eq!(new["points"][1]["adverts"], 399);
        assert_eq!(new["points"][1]["links"][0]["address"], "02:00:00:00:00:01");
        assert_eq!(new["points"][1]["links"][0]["interval_ms"], 7.5);
        // The service was restarted: the page's number means nothing here.
        assert_eq!(
            history.json(9000, now)["points"].as_array().unwrap().len(),
            MAX_POINTS
        );
    }
}
