//! Topics and state payloads (docs/mqtt.md), and what has changed since it
//! was last published.
//!
//! | Topic | Retained | Payload |
//! |---|---|---|
//! | `<base>/status` | yes (and the last will) | `online` / `offline` |
//! | `<base>/state` | yes | this computer: looking for devices, pairing, counts |
//! | `<base>/node/<serial>/state` | yes | a node |
//! | `<base>/device/<id>/state` | yes | a device |
//! | `<base>/result` | no | what the last command did |
//!
//! Commands are in [`super::commands`]. A device's signal is rate-limited
//! ([`SIGNAL_STEP_DB`], [`SIGNAL_EVERY`]) so a controller in play doesn't
//! send a message every second.

// =============================================================================
// Imports
// =============================================================================

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::snapshot::{DeviceView, NodeView, Snapshot};
use super::MqttSettings;

// =============================================================================
// Constants
// =============================================================================

/// A signal change at least this big is published at once, dB.
pub const SIGNAL_STEP_DB: i64 = 3;

/// A smaller signal change waits at least this long after the last one
/// published.
pub const SIGNAL_EVERY: Duration = Duration::from_secs(5);

/// `<base>/status` while connected.
pub const ONLINE: &str = "online";

/// `<base>/status` after the service leaves (also the last will).
pub const OFFLINE: &str = "offline";

// =============================================================================
// Types
// =============================================================================

/// The topics under the base topic and the discovery prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Topics {
    base: String,
    prefix: String,
}

/// What has been published, by topic, and each device's last published
/// signal.
#[derive(Debug, Default)]
pub struct Tracker {
    last: HashMap<String, String>,
    signal: HashMap<String, (i64, Instant)>,
}

// =============================================================================
// Public API: topics
// =============================================================================

impl Topics {
    /// The topics for these settings.
    #[must_use]
    pub fn new(settings: &MqttSettings) -> Self {
        Self {
            base: settings.base_topic.clone(),
            prefix: settings.discovery_prefix.clone(),
        }
    }

    /// The base topic.
    #[must_use]
    pub fn base(&self) -> &str {
        &self.base
    }

    /// Home Assistant's discovery prefix.
    #[must_use]
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    /// `<base>/status`: availability, and the last will.
    #[must_use]
    pub fn status(&self) -> String {
        format!("{}/status", self.base)
    }

    /// `<base>/state`: this computer.
    #[must_use]
    pub fn hub_state(&self) -> String {
        format!("{}/state", self.base)
    }

    /// `<base>/result`: what the last command did.
    #[must_use]
    pub fn result(&self) -> String {
        format!("{}/result", self.base)
    }

    /// `<base>/node/<serial>/state`.
    #[must_use]
    pub fn node_state(&self, serial: &str) -> String {
        format!("{}/node/{serial}/state", self.base)
    }

    /// `<base>/node/<serial>/bluetooth/set`: `ON` or `OFF`.
    #[must_use]
    pub fn node_bluetooth(&self, serial: &str) -> String {
        format!("{}/node/{serial}/bluetooth/set", self.base)
    }

    /// `<base>/node/<serial>/command`: `restart`, `identify` or `pair`.
    #[must_use]
    pub fn node_command(&self, serial: &str) -> String {
        format!("{}/node/{serial}/command", self.base)
    }

    /// `<base>/device/<id>/state`.
    #[must_use]
    pub fn device_state(&self, id: &str) -> String {
        format!("{}/device/{id}/state", self.base)
    }

    /// `<base>/device/<id>/command`: `reconnect`, `reconnect_bluetooth` or
    /// `forget`.
    #[must_use]
    pub fn device_command(&self, id: &str) -> String {
        format!("{}/device/{id}/command", self.base)
    }

    /// `<base>/device/<id>/player/set`: `Auto` or `1` to `8`.
    #[must_use]
    pub fn device_player_set(&self, id: &str) -> String {
        format!("{}/device/{id}/player/set", self.base)
    }

    /// `<base>/device/<id>/plays_on/set`: a computer's name, or
    /// `Default (<name>)`.
    #[must_use]
    pub fn device_plays_on_set(&self, id: &str) -> String {
        format!("{}/device/{id}/plays_on/set", self.base)
    }

    /// `<base>/pairing/command`: `start` or `stop`.
    #[must_use]
    pub fn pairing_command(&self) -> String {
        format!("{}/pairing/command", self.base)
    }

    /// The command topics subscribed to.
    #[must_use]
    pub fn command_filters(&self) -> Vec<String> {
        vec![
            format!("{}/node/+/bluetooth/set", self.base),
            format!("{}/node/+/command", self.base),
            format!("{}/device/+/command", self.base),
            format!("{}/device/+/player/set", self.base),
            format!("{}/device/+/plays_on/set", self.base),
            self.pairing_command(),
        ]
    }

    /// Every device's state, subscribed to for a few seconds after
    /// connecting, to clear devices forgotten while the service was away.
    #[must_use]
    pub fn device_states_filter(&self) -> String {
        format!("{}/device/+/state", self.base)
    }

    /// Every node's state, for the same with removed nodes.
    #[must_use]
    pub fn node_states_filter(&self) -> String {
        format!("{}/node/+/state", self.base)
    }

    /// The serial in `<base>/node/<serial>/state`, if `topic` is one.
    #[must_use]
    pub fn node_state_serial<'a>(&self, topic: &'a str) -> Option<&'a str> {
        let rest = topic.strip_prefix(&self.base)?.strip_prefix("/node/")?;
        let serial = rest.strip_suffix("/state")?;
        valid_id(serial).then_some(serial)
    }

    /// The id in `<base>/device/<id>/state`, if `topic` is one.
    #[must_use]
    pub fn device_state_id<'a>(&self, topic: &'a str) -> Option<&'a str> {
        let rest = topic.strip_prefix(&self.base)?.strip_prefix("/device/")?;
        let id = rest.strip_suffix("/state")?;
        valid_id(id).then_some(id)
    }
}

/// Whether `text` can be one level of a topic Blueteeth names: 1 to 32 ASCII
/// letters and digits (node serials and device ids).
#[must_use]
pub fn valid_id(text: &str) -> bool {
    (1..=32).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Whether a topic can be published to: no wildcards, not empty.
#[must_use]
pub fn publishable(topic: &str) -> bool {
    !topic.is_empty() && !topic.contains(['+', '#', '\0'])
}

// =============================================================================
// Public API: payloads
// =============================================================================

/// `<base>/state`.
#[must_use]
pub fn hub_json(snap: &Snapshot) -> Value {
    json!({
        "computer": snap.computer,
        "looking": snap.looking,
        "pairing": snap.pairing,
        "last_automation": snap.last_automation.as_ref().map(|(name, _)| name),
        "last_automation_did": snap.last_automation.as_ref().map(|(_, did)| did),
        "nodes": snap.nodes.len(),
        "nodes_online": snap.nodes.iter().filter(|n| n.online).count(),
        "devices_connected": snap.devices.iter().filter(|d| d.connected).count(),
    })
}

/// `<base>/node/<serial>/state`.
#[must_use]
pub fn node_json(node: &NodeView) -> Value {
    json!({
        "online": node.online,
        "status": node.status(),
        "offline_reason": node.offline_reason(),
        "room": node.room,
        "firmware": node.firmware,
        "link": node.link_text(),
        "devices": node.devices,
        "bluetooth": node.bluetooth,
        "server": node.server,
    })
}

/// `<base>/device/<id>/state`, with `signal` as rate-limited.
#[must_use]
pub fn device_json(device: &DeviceView, signal: Option<i64>) -> Value {
    json!({
        "name": device.name,
        "connected": device.connected,
        "state": if device.connected { "connected" } else { "asleep" },
        "room": device.room,
        "signal": signal,
        "battery": device.battery,
        "player": device.player,
        "plays_on": device.plays_on,
        "player_choice": device.player_choice,
        "icon": device.icon,
        "color": device.color,
        "plays_on_choice": device.plays_on_choice,
        "server": device.server,
        "bluetooth": device.bluetooth,
    })
}

// =============================================================================
// Public API: what changed
// =============================================================================

impl Tracker {
    /// `payload` for `topic` if it differs from what was last published
    /// there (and notes it as published).
    pub fn changed(&mut self, topic: &str, payload: String) -> Option<String> {
        if self.last.get(topic) == Some(&payload) {
            return None;
        }
        self.last.insert(topic.to_owned(), payload.clone());
        Some(payload)
    }

    /// Whether anything was published to `topic`.
    #[must_use]
    pub fn has(&self, topic: &str) -> bool {
        self.last.contains_key(topic)
    }

    /// Forgets `topic` (after clearing it).
    pub fn forget(&mut self, topic: &str) {
        self.last.remove(topic);
    }

    /// Forgets everything, so the next round publishes it all again (after
    /// reconnecting).
    pub fn clear(&mut self) {
        self.last.clear();
        self.signal.clear();
    }

    /// The signal to publish for device `id` now: a change of at least
    /// [`SIGNAL_STEP_DB`] at once, a smaller one only [`SIGNAL_EVERY`] after
    /// the last published; else the last published value.
    pub fn signal(&mut self, id: &str, now_dbm: Option<i64>, now: Instant) -> Option<i64> {
        let Some(value) = now_dbm else {
            self.signal.remove(id);
            return None;
        };
        match self.signal.get(id) {
            Some(&(last, _)) if value == last => Some(last),
            Some(&(last, at))
                if (value - last).abs() < SIGNAL_STEP_DB
                    && now.saturating_duration_since(at) < SIGNAL_EVERY =>
            {
                Some(last)
            }
            _ => {
                self.signal.insert(id.to_owned(), (value, now));
                Some(value)
            }
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::super::snapshot::tests::{key, state};
    use super::*;

    fn topics() -> Topics {
        Topics::new(&MqttSettings {
            base_topic: "home/blueteeth".into(),
            ..MqttSettings::default()
        })
    }

    #[test]
    fn topics_sit_under_the_base() {
        let t = topics();
        assert_eq!(t.status(), "home/blueteeth/status");
        assert_eq!(t.hub_state(), "home/blueteeth/state");
        assert_eq!(t.node_state("N1"), "home/blueteeth/node/N1/state");
        assert_eq!(
            t.node_bluetooth("N1"),
            "home/blueteeth/node/N1/bluetooth/set"
        );
        assert_eq!(t.node_command("N1"), "home/blueteeth/node/N1/command");
        assert_eq!(t.device_state("ab12"), "home/blueteeth/device/ab12/state");
        assert_eq!(
            t.device_command("ab12"),
            "home/blueteeth/device/ab12/command"
        );
        assert_eq!(t.pairing_command(), "home/blueteeth/pairing/command");
        assert_eq!(t.prefix(), "homeassistant");
        assert_eq!(t.command_filters().len(), 6);
        assert_eq!(
            t.device_player_set("ab12"),
            "home/blueteeth/device/ab12/player/set"
        );
        assert_eq!(
            t.device_plays_on_set("ab12"),
            "home/blueteeth/device/ab12/plays_on/set"
        );
        assert_eq!(
            t.device_state_id("home/blueteeth/device/ab12/state"),
            Some("ab12")
        );
        assert_eq!(t.device_state_id("home/blueteeth/device/a+b/state"), None);
        assert_eq!(t.device_state_id("other/device/ab12/state"), None);
        assert!(publishable("a/b") && !publishable("a/+") && !publishable(""));
        assert!(valid_id("N1") && !valid_id("a/b") && !valid_id(""));
    }

    #[test]
    fn payloads_use_the_window_words_and_nothing_secret() {
        let snap = Snapshot::from_state(&state(), &key());
        let hub = hub_json(&snap);
        assert_eq!(hub["computer"], "GAMING-PC");
        assert_eq!(
            (hub["nodes"].as_u64(), hub["nodes_online"].as_u64()),
            (Some(2), Some(1))
        );
        assert_eq!(hub["devices_connected"], 1);
        let bedroom = node_json(snap.node("N2").unwrap());
        assert_eq!(bedroom["status"], "Offline: no Wi-Fi");
        assert_eq!(bedroom["offline_reason"], "no Wi-Fi");
        assert_eq!(bedroom["link"], "Wi-Fi");
        assert!(bedroom["bluetooth"].is_null());
        let living = node_json(snap.node("N1").unwrap());
        assert_eq!(
            (living["online"].as_bool(), living["bluetooth"].as_bool()),
            (Some(true), Some(true))
        );
        assert_eq!(living["room"], "Living room");
        assert_eq!(living["firmware"], "0.11.1");
        let pad = device_json(&snap.devices[0], Some(-52));
        assert_eq!(pad["state"], "connected");
        assert_eq!(pad["room"], "Living room");
        // The computer's own name, never "This PC".
        assert_eq!(pad["plays_on"], "GAMING-PC");
        assert_eq!(pad["plays_on_choice"], "Default (GAMING-PC)");
        assert_eq!(pad["player_choice"], "Auto");
        assert_eq!(pad["bluetooth"], "Classic Bluetooth");
        let asleep = device_json(&snap.devices[1], None);
        assert_eq!(asleep["state"], "asleep");
        let all = format!("{hub}{bedroom}{living}{pad}{asleep}");
        for secret in ["HomeNet", "SECRET-JOIN", "4C:B9:9B", "AA:BB:CC"] {
            assert!(!all.contains(secret), "{secret} published");
        }
    }

    #[test]
    fn only_changes_are_published() {
        let mut t = Tracker::default();
        assert_eq!(t.changed("a", "1".into()), Some("1".into()));
        assert_eq!(t.changed("a", "1".into()), None);
        assert_eq!(t.changed("a", "2".into()), Some("2".into()));
        assert!(t.has("a"));
        t.forget("a");
        assert!(!t.has("a"));
        assert_eq!(t.changed("a", "2".into()), Some("2".into()));
        t.clear();
        assert_eq!(t.changed("a", "2".into()), Some("2".into()));
    }

    #[test]
    fn signal_is_rate_limited() {
        let mut t = Tracker::default();
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        assert_eq!(t.signal("d", Some(-60), at(0)), Some(-60));
        // Small changes wait for 5 s.
        assert_eq!(t.signal("d", Some(-61), at(1)), Some(-60));
        assert_eq!(t.signal("d", Some(-62), at(4)), Some(-60));
        assert_eq!(t.signal("d", Some(-62), at(5)), Some(-62));
        // A big one goes at once.
        assert_eq!(t.signal("d", Some(-70), at(6)), Some(-70));
        assert_eq!(t.signal("d", Some(-67), at(6)), Some(-67));
        // No signal (asleep) clears it.
        assert_eq!(t.signal("d", None, at(7)), None);
        assert_eq!(t.signal("d", Some(-50), at(7)), Some(-50));
        // Devices are limited apart.
        assert_eq!(t.signal("e", Some(-40), at(7)), Some(-40));
    }
}
