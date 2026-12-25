//! Each device's signal over the last ten minutes, as heard by each node it
//! was connected to (`LINK_QUALITY`, `protocol/tunnel.md` §11) and by every
//! node that heard it advertise (`ADV_SEEN`, §14), for the window's Signal
//! page.
//!
//! Keyed by the device's Bluetooth address, so one controller's history
//! carries on across nodes and reconnects. Memory is bounded: at most
//! [`MAX_POINTS`] readings per device per node, nothing older than
//! [`WINDOW`], devices with no reading for [`FORGET_AFTER`] forgotten, and at
//! most [`MAX_DEVICES`] devices and [`MAX_NODES`] nodes per device.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

// =============================================================================
// Constants
// =============================================================================

/// The first node firmware that sends `LINK_QUALITY`.
pub const SIGNAL_FIRMWARE: [u8; 3] = [0, 9, 5];

/// How far back the history goes.
pub const WINDOW: Duration = Duration::from_secs(10 * 60);

/// Most readings kept per device per node (one a second for [`WINDOW`]).
pub const MAX_POINTS: usize = 600;

/// A device with no reading for this long is forgotten.
pub const FORGET_AFTER: Duration = Duration::from_secs(60 * 60);

/// Most devices kept; past this the one heard from longest ago goes.
pub const MAX_DEVICES: usize = 64;

/// Most nodes kept per device; past this the one heard from longest ago goes.
pub const MAX_NODES: usize = 8;

/// A device's latest reading counts as its signal now for this long.
pub const FRESH: Duration = Duration::from_secs(5);

/// Advertising readings (up to ten a second) are kept at most this often per
/// node, like `LINK_QUALITY`'s once a second.
pub const ADVERT_EVERY: Duration = Duration::from_millis(900);

/// How often devices are checked for [`FORGET_AFTER`].
const SWEEP_EVERY: Duration = Duration::from_secs(60);

/// Time is kept in tenths of a second since the first reading.
const TICK_MS: u64 = 100;

// =============================================================================
// Types
// =============================================================================

/// One reading: when (ticks since the first reading) and dBm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Point {
    at: u32,
    dbm: i8,
}

/// One device's readings from one node.
#[derive(Debug, Clone, Default)]
struct Trace {
    /// Readings, oldest first.
    points: VecDeque<Point>,
    /// When the node last sent a reading, and what (`None`: it had none).
    last: Option<(u32, Option<i8>)>,
}

/// One device's readings, by node serial.
#[derive(Debug, Clone, Default)]
struct DeviceSignal {
    /// When any node last sent a reading for it.
    last_at: u32,
    nodes: BTreeMap<String, Trace>,
}

/// Every device's signal history.
#[derive(Debug, Clone, Default)]
pub struct SignalHistory {
    /// The time of the first reading; ticks count from here.
    epoch: Option<Instant>,
    /// When devices were last checked for [`FORGET_AFTER`].
    swept_at: u32,
    devices: BTreeMap<String, DeviceSignal>,
}

// =============================================================================
// Public API
// =============================================================================

impl SignalHistory {
    /// A node sent a reading for the device at `address`: `dbm`, or `None`
    /// when it had none (rssi 127).
    pub fn record(&mut self, address: &str, node: &str, dbm: Option<i8>, now: Instant) {
        let at = self.tick(now);
        if !self.devices.contains_key(address) {
            self.sweep(at, true);
        } else if at.saturating_sub(self.swept_at) >= ticks(SWEEP_EVERY) {
            self.sweep(at, false);
        }
        let device = self.devices.entry(address.to_owned()).or_default();
        device.last_at = at;
        if !device.nodes.contains_key(node) && device.nodes.len() >= MAX_NODES {
            let oldest = device
                .nodes
                .iter()
                .min_by_key(|(_, t)| t.last.map_or(0, |(at, _)| at))
                .map(|(serial, _)| serial.clone());
            if let Some(oldest) = oldest {
                device.nodes.remove(&oldest);
            }
        }
        let trace = device.nodes.entry(node.to_owned()).or_default();
        trace.last = Some((at, dbm));
        if let Some(dbm) = dbm {
            if trace.points.len() >= MAX_POINTS {
                trace.points.pop_front();
            }
            trace.points.push_back(Point { at, dbm });
        }
        let cutoff = at.saturating_sub(ticks(WINDOW));
        for trace in device.nodes.values_mut() {
            while trace.points.front().is_some_and(|p| p.at < cutoff) {
                trace.points.pop_front();
            }
        }
        device
            .nodes
            .retain(|_, t| !t.points.is_empty() || t.last.is_some_and(|(last, _)| last >= cutoff));
    }

    /// A node heard the device advertise (`ADV_SEEN`): kept like a reading,
    /// at most one per [`ADVERT_EVERY`] per node.
    pub fn record_advert(&mut self, address: &str, node: &str, dbm: i8, now: Instant) {
        let last = self
            .devices
            .get(address)
            .and_then(|d| d.nodes.get(node))
            .and_then(|t| t.last);
        if let Some((at, _)) = last {
            if self.age(at, now).is_some_and(|age| age < ADVERT_EVERY) {
                return;
            }
        }
        self.record(address, node, Some(dbm), now);
    }

    /// The device's latest reading from `node`, if that node sent one in
    /// the last [`FRESH`] and had a reading.
    #[must_use]
    pub fn latest(&self, address: &str, node: &str, now: Instant) -> Option<i8> {
        let (at, dbm) = self.devices.get(address)?.nodes.get(node)?.last?;
        (self.age(at, now)? <= FRESH).then_some(dbm).flatten()
    }

    /// `GET /api/v1/signal?device=<address>`: the device's readings over
    /// the last [`WINDOW`] by node, each `[unix ms, dBm]`, oldest first.
    /// A device with none has no nodes.
    #[must_use]
    pub fn json(&self, address: &str, now: Instant, wall: SystemTime) -> Value {
        let wall_ms = wall
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let nodes: Vec<Value> = self
            .devices
            .get(address)
            .map(|device| {
                device
                    .nodes
                    .iter()
                    .filter_map(|(serial, trace)| {
                        let points: Vec<Value> = trace
                            .points
                            .iter()
                            .filter_map(|p| {
                                let age = self.age(p.at, now)?;
                                (age <= WINDOW).then(|| {
                                    let age_ms = u64::try_from(age.as_millis()).unwrap_or(0);
                                    json!([wall_ms.saturating_sub(age_ms), p.dbm])
                                })
                            })
                            .collect();
                        (!points.is_empty()).then(|| json!({"node": serial, "points": points}))
                    })
                    .collect()
            })
            .unwrap_or_default();
        json!({
            "device": address,
            "window_s": WINDOW.as_secs(),
            // This computer's clock, which the readings' times are by.
            "now": wall_ms,
            "nodes": nodes,
        })
    }

    /// How many devices have a history.
    #[must_use]
    pub fn device_count(&self) -> usize {
        self.devices.len()
    }
}

/// Adds to `own` ([`SignalHistory::json`]) the readings another server has
/// of the same device, `theirs`: its times are moved to this computer's
/// clock, and a node both know gets one line, oldest reading first.
pub fn add_others(own: &mut Value, theirs: &Value) {
    let shift = match (own["now"].as_i64(), theirs["now"].as_i64()) {
        (Some(own), Some(theirs)) => own.saturating_sub(theirs),
        _ => 0,
    };
    let Some(nodes) = own["nodes"].as_array_mut() else {
        return;
    };
    for node in theirs["nodes"].as_array().into_iter().flatten() {
        let Some(serial) = node["node"].as_str() else {
            continue;
        };
        let points: Vec<Value> = node["points"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| Some((p[0].as_i64()?, p[1].as_i64()?)))
            .take(MAX_POINTS)
            .map(|(at, dbm)| json!([at.saturating_add(shift), dbm]))
            .collect();
        let known = nodes.iter_mut().find(|n| n["node"] == serial);
        if let Some(all) = known.and_then(|n| n["points"].as_array_mut()) {
            all.extend(points);
            all.sort_by_key(|p| p[0].as_i64());
        } else if !points.is_empty() && nodes.len() < 2 * MAX_NODES {
            nodes.push(json!({"node": serial, "points": points}));
        }
    }
}

// =============================================================================
// Helpers
// =============================================================================

impl SignalHistory {
    /// `now` in ticks since the first reading.
    fn tick(&mut self, now: Instant) -> u32 {
        let epoch = *self.epoch.get_or_insert(now);
        let ms = now.saturating_duration_since(epoch).as_millis() / u128::from(TICK_MS);
        u32::try_from(ms).unwrap_or(u32::MAX)
    }

    /// How long before `now` tick `at` was; `None` before any reading.
    fn age(&self, at: u32, now: Instant) -> Option<Duration> {
        let epoch = self.epoch?;
        let then = epoch + Duration::from_millis(u64::from(at) * TICK_MS);
        Some(now.saturating_duration_since(then))
    }

    /// Forgets devices unheard for [`FORGET_AFTER`]; with `adding`, also
    /// makes room for one more under [`MAX_DEVICES`].
    fn sweep(&mut self, at: u32, adding: bool) {
        self.swept_at = at;
        let cutoff = at.saturating_sub(ticks(FORGET_AFTER));
        self.devices.retain(|_, d| d.last_at >= cutoff);
        while adding && self.devices.len() >= MAX_DEVICES {
            let oldest = self
                .devices
                .iter()
                .min_by_key(|(_, d)| d.last_at)
                .map(|(address, _)| address.clone());
            match oldest {
                Some(oldest) => self.devices.remove(&oldest),
                None => break,
            };
        }
    }
}

/// A duration in ticks.
fn ticks(duration: Duration) -> u32 {
    u32::try_from(duration.as_millis() / u128::from(TICK_MS)).unwrap_or(u32::MAX)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    #[test]
    fn adverts_from_every_node_are_kept_once_a_second() {
        let t0 = Instant::now();
        let mut history = SignalHistory::default();
        for i in 0..20u64 {
            let at = t0 + Duration::from_millis(i * 100);
            history.record_advert("AA", "N1", -60, at);
            history.record_advert("AA", "N2", -75, at);
        }
        let json = history.json("AA", t0 + Duration::from_secs(2), SystemTime::now());
        let nodes = json["nodes"].as_array().unwrap();
        assert_eq!(nodes.len(), 2, "every node that heard it");
        // Kept at 0, 0.9 and 1.8 s, not ten a second.
        assert_eq!(nodes[0]["points"].as_array().unwrap().len(), 3);
        assert_eq!(nodes[1]["points"][0][1], -75);
    }

    #[test]
    fn another_server_s_readings_join_by_this_clock() {
        let mut own = json!({"now": 10_000, "nodes": [{"node": "N1", "points": [[9_000, -60]]}]});
        // Its clock is 5 s ahead.
        let theirs = json!({"now": 15_000, "nodes": [
            {"node": "N1", "points": [[13_000, -62], ["bad"]]},
            {"node": "N2", "points": [[14_500, -70]]},
            {"node": "N3", "points": []},
        ]});
        add_others(&mut own, &theirs);
        assert_eq!(
            own["nodes"],
            json!([
                {"node": "N1", "points": [[8_000, -62], [9_000, -60]]},
                {"node": "N2", "points": [[9_500, -70]]},
            ])
        );
        let before = own.clone();
        add_others(&mut own, &Value::Null);
        assert_eq!(own, before);
    }

    const DEV: &str = "AA:BB:CC:DD:EE:01";

    fn points(value: &Value, node: usize) -> Vec<(u64, i64)> {
        value["nodes"][node]["points"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p[0].as_u64().unwrap(), p[1].as_i64().unwrap()))
            .collect()
    }

    #[test]
    fn readings_are_kept_by_node_with_wall_times() {
        let mut h = SignalHistory::default();
        let t0 = Instant::now();
        let wall = UNIX_EPOCH + Duration::from_secs(1_000_000);
        h.record(DEV, "N1", Some(-60), t0);
        h.record(DEV, "N1", Some(-62), t0 + Duration::from_secs(1));
        h.record(DEV, "N2", Some(-70), t0 + Duration::from_secs(2));
        h.record(DEV, "N2", None, t0 + Duration::from_secs(3));
        let now = t0 + Duration::from_secs(3);
        let v = h.json(DEV, now, wall);
        assert_eq!(v["device"], DEV);
        assert_eq!(v["window_s"], 600);
        assert_eq!(v["nodes"][0]["node"], "N1");
        assert_eq!(
            points(&v, 0),
            [(1_000_000_000 - 3000, -60), (1_000_000_000 - 2000, -62)]
        );
        assert_eq!(v["nodes"][1]["node"], "N2");
        assert_eq!(points(&v, 1), [(1_000_000_000 - 1000, -70)]);
        assert_eq!(h.json("11:22:33:44:55:66", now, wall)["nodes"], json!([]));
    }

    #[test]
    fn latest_is_fresh_and_from_that_node() {
        let mut h = SignalHistory::default();
        let t0 = Instant::now();
        h.record(DEV, "N1", Some(-55), t0);
        assert_eq!(h.latest(DEV, "N1", t0), Some(-55));
        assert_eq!(h.latest(DEV, "N2", t0), None);
        assert_eq!(h.latest(DEV, "N1", t0 + FRESH), Some(-55));
        assert_eq!(
            h.latest(DEV, "N1", t0 + FRESH + Duration::from_secs(1)),
            None
        );
        // No reading (127): nothing now, history kept.
        h.record(DEV, "N1", None, t0 + Duration::from_secs(1));
        assert_eq!(h.latest(DEV, "N1", t0 + Duration::from_secs(1)), None);
        let v = h.json(DEV, t0 + Duration::from_secs(1), SystemTime::now());
        assert_eq!(points(&v, 0).len(), 1);
    }

    #[test]
    fn old_readings_and_devices_are_dropped() {
        let mut h = SignalHistory::default();
        let t0 = Instant::now();
        for s in 0..700 {
            h.record(DEV, "N1", Some(-60), t0 + Duration::from_secs(s));
        }
        let now = t0 + Duration::from_secs(699);
        let v = h.json(DEV, now, SystemTime::now());
        let kept = points(&v, 0);
        assert!(
            kept.len() <= MAX_POINTS && kept.len() >= 599,
            "{}",
            kept.len()
        );

        // A node unheard for the window drops out of the device's history.
        h.record(DEV, "N2", Some(-70), now + WINDOW + Duration::from_secs(1));
        let v = h.json(
            DEV,
            now + WINDOW + Duration::from_secs(1),
            SystemTime::now(),
        );
        assert_eq!(v["nodes"].as_array().unwrap().len(), 1);
        assert_eq!(v["nodes"][0]["node"], "N2");

        // A device unheard for an hour is forgotten when another arrives.
        let later = now + WINDOW + FORGET_AFTER + Duration::from_secs(5);
        h.record("11:22:33:44:55:66", "N1", Some(-50), later);
        assert_eq!(h.device_count(), 1);
    }

    #[test]
    fn devices_are_capped() {
        let mut h = SignalHistory::default();
        let t0 = Instant::now();
        for i in 0..(MAX_DEVICES + 10) {
            let address = format!("AA:BB:CC:DD:{:02X}:{:02X}", i / 256, i % 256);
            let at = t0 + Duration::from_millis(u64::try_from(i).unwrap() * 200);
            h.record(&address, "N1", Some(-60), at);
        }
        assert_eq!(h.device_count(), MAX_DEVICES);
        // The first ones went.
        assert!(!h.devices.contains_key("AA:BB:CC:DD:00:00"));
        assert!(h.devices.contains_key("AA:BB:CC:DD:00:49"));
    }
}
