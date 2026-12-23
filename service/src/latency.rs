//! Report latency, Bluetooth to host (plan §7, M3b).
//!
//! The node stamps each `INPUT_REPORT` with its own microsecond clock when the
//! report arrived over Bluetooth (protocol/tunnel.md §2.2). [`ClockSync`]
//! maps node time to host time using `PING`/`PONG`: the `PONG` is stamped
//! when the node answered, which is taken to be halfway through the round
//! trip. Of recent round trips, the shortest gives the best estimate, since
//! its halfway point is the least uncertain (by at most half its length).
//!
//! The crystals drift apart by some tens of parts per million, so only recent
//! samples are used: at 5 `PING`s a second and [`SYNC_SAMPLES`] samples the
//! estimate is at most 5 s old, a drift of well under 0.5 ms.
//!
//! [`LatencyStats`] collects per-report latencies and summarises them.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{HashMap, VecDeque};

// =============================================================================
// Constants
// =============================================================================

/// Round trips kept for the clock estimate.
pub const SYNC_SAMPLES: usize = 25;

/// `PING`s waiting for their `PONG`; older ones are forgotten.
const MAX_PENDING: usize = 16;

// =============================================================================
// Types
// =============================================================================

/// One round trip: when it was sent and answered (host µs), and the node's
/// clock when it answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sample {
    sent: u64,
    received: u64,
    node: u32,
}

/// Maps the node's clock to the host's. Host times are microseconds on any
/// monotonic host clock.
#[derive(Debug, Default)]
pub struct ClockSync {
    pending: HashMap<u32, u64>,
    samples: VecDeque<Sample>,
}

/// A summary of latencies, in microseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    /// Reports measured.
    pub count: usize,
    /// Fastest.
    pub min: i64,
    /// Median.
    pub median: i64,
    /// 95th percentile.
    pub p95: i64,
    /// 99th percentile.
    pub p99: i64,
    /// Slowest.
    pub max: i64,
}

/// Latencies collected since the last [`take`](LatencyStats::take).
#[derive(Debug, Default)]
pub struct LatencyStats {
    samples: Vec<i64>,
}

// =============================================================================
// Public API
// =============================================================================

impl ClockSync {
    /// A `PING` with `cookie` was sent at host time `sent`.
    pub fn ping_sent(&mut self, cookie: u32, sent: u64) {
        if self.pending.len() >= MAX_PENDING {
            self.pending.clear(); // lost PONGs; start again
        }
        self.pending.insert(cookie, sent);
    }

    /// The `PONG` for `cookie` arrived at host time `received`, stamped
    /// `node` by the node.
    pub fn pong_received(&mut self, cookie: u32, node: u32, received: u64) {
        let Some(sent) = self.pending.remove(&cookie) else {
            return;
        };
        if received < sent {
            return;
        }
        self.samples.push_back(Sample {
            sent,
            received,
            node,
        });
        while self.samples.len() > SYNC_SAMPLES {
            self.samples.pop_front();
        }
    }

    /// The host time of node time `node`, once a round trip has been seen.
    /// Node times wrap every 71.6 minutes; this works for times within
    /// ±35 minutes of the latest round trip.
    pub fn to_host(&self, node: u32) -> Option<i64> {
        let best = self.samples.iter().min_by_key(|s| s.received - s.sent)?;
        // Midpoint of the round trip, when the node read its clock.
        let midpoint = (best.sent + best.received) / 2;
        // Signed distance on the wrapping 32-bit clock (two's complement).
        let delta = i64::from(node.wrapping_sub(best.node) as i32);
        i64::try_from(midpoint).ok().map(|m| m + delta)
    }

    /// The latest round trip, in µs: what the last `PING` took, for the
    /// delay shown to a person (not the shortest, which is right for the
    /// clock estimate and hides stalls).
    pub fn last_round_trip(&self) -> Option<u64> {
        self.samples.back().map(|s| s.received - s.sent)
    }

    /// The shortest recent round trip, in µs: the estimate's uncertainty is
    /// at most half of it.
    pub fn best_round_trip(&self) -> Option<u64> {
        self.samples.iter().map(|s| s.received - s.sent).min()
    }
}

impl LatencyStats {
    /// Records one latency.
    pub fn add(&mut self, micros: i64) {
        self.samples.push(micros);
    }

    /// Summarises and clears the latencies so far; `None` if there were none.
    pub fn take(&mut self) -> Option<Summary> {
        if self.samples.is_empty() {
            return None;
        }
        let mut sorted = std::mem::take(&mut self.samples);
        sorted.sort_unstable();
        let at = |fraction: f64| {
            // Index into a non-empty list; rounding keeps it in range.
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss
            )]
            let index = ((sorted.len() - 1) as f64 * fraction).round() as usize;
            sorted[index.min(sorted.len() - 1)]
        };
        Some(Summary {
            count: sorted.len(),
            min: sorted[0],
            median: at(0.5),
            p95: at(0.95),
            p99: at(0.99),
            max: sorted[sorted.len() - 1],
        })
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_node_time_through_the_shortest_round_trip() {
        let mut sync = ClockSync::default();
        assert_eq!(sync.to_host(0), None);
        // Node clock = host clock - 1_000_000 (node booted later).
        sync.ping_sent(1, 5_000_000);
        sync.pong_received(1, 4_000_400, 5_000_900); // slow: midpoint 450 µs in
        sync.ping_sent(2, 6_000_000);
        sync.pong_received(2, 5_000_100, 6_000_200); // fast: midpoint 100 µs in
        assert_eq!(sync.best_round_trip(), Some(200));
        // Estimated from the fast one: node 5_000_100 ↔ host 6_000_100.
        assert_eq!(sync.to_host(5_000_100), Some(6_000_100));
        assert_eq!(sync.to_host(5_000_000), Some(6_000_000));
    }

    #[test]
    fn the_last_round_trip_is_not_the_best() {
        let mut sync = ClockSync::default();
        assert_eq!(sync.last_round_trip(), None);
        sync.ping_sent(1, 1000);
        sync.pong_received(1, 0, 1200);
        sync.ping_sent(2, 2000);
        sync.pong_received(2, 0, 2900);
        assert_eq!(sync.last_round_trip(), Some(900));
        assert_eq!(sync.best_round_trip(), Some(200));
    }

    #[test]
    fn node_clock_wrap_is_handled() {
        let mut sync = ClockSync::default();
        sync.ping_sent(7, 1_000_000);
        sync.pong_received(7, u32::MAX - 99, 1_000_000); // node about to wrap
                                                         // 200 µs later on the node, after it wrapped to 100.
        assert_eq!(sync.to_host(100), Some(1_000_200));
    }

    #[test]
    fn unknown_pongs_are_ignored_and_old_samples_dropped() {
        let mut sync = ClockSync::default();
        sync.pong_received(9, 0, 10);
        assert_eq!(sync.best_round_trip(), None);
        for cookie in 0..30 {
            let t = u64::from(cookie) * 1000;
            sync.ping_sent(cookie, t);
            sync.pong_received(cookie, 0, t + 50 + u64::from(cookie));
        }
        // Only the last SYNC_SAMPLES (cookies 5 to 29) are kept: the best
        // left is cookie 5's.
        assert_eq!(sync.best_round_trip(), Some(55));
    }

    #[test]
    fn summary_percentiles() {
        let mut stats = LatencyStats::default();
        assert_eq!(stats.take(), None);
        for value in 1..=100 {
            stats.add(value);
        }
        let summary = stats.take().unwrap_or_else(|| unreachable!());
        assert_eq!(
            (
                summary.count,
                summary.min,
                summary.median,
                summary.p99,
                summary.max
            ),
            (100, 1, 51, 99, 100)
        );
        assert_eq!(stats.take(), None, "take clears");
    }
}
