//! What each PC adapter (software node) hears and carries, second by second,
//! over the last five minutes (`RADIO_STATS`, `protocol/tunnel.md` §11), for
//! the window's Radio page. Kept in memory only.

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

/// A node that reported within this long is reporting now.
const FRESH: Duration = Duration::from_secs(5);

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

    /// Whether the node is reporting.
    #[must_use]
    pub fn reporting(&self, now: Instant) -> bool {
        self.points
            .back()
            .is_some_and(|p| now.saturating_duration_since(p.at) < FRESH)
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
        assert!(history.reporting(now));
        assert!(!history.reporting(now + FRESH));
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
