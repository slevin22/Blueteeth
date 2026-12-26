//! What the window shows and does for those who don't have full control:
//! other accounts of this PC than its administrators'
//! ([`super::lan::Role::Limited`]), and browsers signed in over the network
//! as less than an admin.
//!
//! A limited window shows the devices, the nodes and where all play, and
//! moves, reconnects and identifies devices. Everything here names what is
//! let through: something new in the settings or the state stays an
//! administrator's until it's added.

// =============================================================================
// Imports
// =============================================================================

use serde_json::{json, Map, Value};

use super::lan::{role_allows, Role};

// =============================================================================
// Constants
// =============================================================================

/// The settings for everyone. Not who may sign in (`access`), Home
/// Assistant (`mqtt`), `network` and `advanced`.
const SETTINGS: &[&str] = &[
    "general",
    "controllers",
    "players",
    "pairing",
    "roaming",
    "computers",
    "quick_popup",
];

/// What a limited window has of the state as it is.
const STATE: &[&str] = &[
    "service",
    "features",
    "devices",
    "players",
    "players_on",
    "rooms",
    "quick_switches",
    "button_profiles",
    "firmware_available",
];

/// What it has of a node.
const NODE: &[&str] = &[
    "serial",
    "name",
    "plugged_in",
    "firmware",
    "protocol",
    "devices",
    "max_devices",
    "frames_per_s",
    "dropped",
    "round_trip_ms",
    "delay",
    "stutter",
    "latency_warning",
    "link",
    "board",
    "bluetooth",
    "signal_offset_db",
    "home",
    "computer",
    "held_by",
    "room",
];

/// What it has of a computer of the cluster.
const COMPUTER: &[&str] = &[
    "id",
    "name",
    "host_name",
    "role",
    "this",
    "state",
    "connected",
    "paused",
    "unfit",
    "plays_devices",
    "version",
    "devices",
    "round_trip_ms",
];

// =============================================================================
// Public API
// =============================================================================

/// Whether a limited window may send `method` to `path` with `body`: as
/// [`role_allows`], and of a device's settings only where it plays.
#[must_use]
pub fn allows(method: &str, path: &str, body: &[u8]) -> bool {
    if method == "PATCH" {
        let patch: Value = serde_json::from_slice(body).unwrap_or_default();
        let fields = patch.as_object();
        if !fields.is_some_and(|f| f.len() == 1 && f.contains_key("computer")) {
            return false;
        }
    }
    !path.starts_with("/api/") || role_allows(Role::Limited, method, path)
}

/// `settings` without the sections that are an administrator's.
#[must_use]
pub fn settings(settings: Value) -> Value {
    match settings {
        Value::Object(all) => Value::Object(picked(&all, SETTINGS)),
        _ => json!({}),
    }
}

/// The state without the nodes' Wi-Fi networks and addresses, for a browser
/// signed in as less than an admin.
pub fn without_networks(state: &mut Value) {
    for node in state["nodes"].as_array_mut().into_iter().flatten() {
        if let Some(node) = node.as_object_mut() {
            node.remove("wifi_scan");
            if let Some(wifi) = node.get_mut("wifi").and_then(Value::as_object_mut) {
                wifi.remove("ssid");
                wifi.remove("ip");
            }
            for seen in ["via", "last_seen"] {
                if let Some(seen) = node.get_mut(seen).and_then(Value::as_object_mut) {
                    seen.remove("where");
                }
            }
        }
    }
}

/// `state` for a limited window. What it lacks is there but empty where the
/// page counts on it.
#[must_use]
pub fn state(state: &Value) -> Value {
    let Some(all) = state.as_object() else {
        return json!({});
    };
    let mut shown = picked(all, STATE);
    shown.insert("nodes".into(), each(&state["nodes"], NODE));
    let computers = &state["computers"];
    let cluster = &computers["cluster"];
    shown.insert(
        "computers".into(),
        json!({
            "this": one(&computers["this"], COMPUTER),
            "joined": each(&computers["joined"], COMPUTER),
            "used_by": each(&computers["used_by"], COMPUTER),
            "join": {},
            "cluster": {
                "members": each(&cluster["members"], COMPUTER),
                "slots": [],
                "in_cluster": cluster["in_cluster"],
                "removed": cluster["removed"],
            },
        }),
    );
    // A node's own fields the page reads into without asking first.
    for node in shown["nodes"].as_array_mut().into_iter().flatten() {
        node["settings"] = json!({});
        node["pairing"] = json!(false);
    }
    shown.insert(
        "pairing".into(),
        json!({ "scan": null, "pair": null, "asks": [] }),
    );
    for nothing in [
        "forgotten",
        "boot_boards",
        "serial_boards",
        "esp32_boards",
        "automations",
        "automation_asks",
    ] {
        shown.insert(nothing.into(), json!([]));
    }
    shown.insert("update".into(), json!({}));
    shown.insert(
        "lan".into(),
        json!({ "here": "pc", "role": Role::Limited, "on": false, "running": false, "urls": [] }),
    );
    Value::Object(shown)
}

// =============================================================================
// Helpers
// =============================================================================

fn picked(all: &Map<String, Value>, keys: &[&str]) -> Map<String, Value> {
    keys.iter()
        .filter_map(|key| Some(((*key).to_owned(), all.get(*key)?.clone())))
        .collect()
}

fn one(value: &Value, keys: &[&str]) -> Value {
    value
        .as_object()
        .map_or(Value::Null, |all| Value::Object(picked(all, keys)))
}

fn each(list: &Value, keys: &[&str]) -> Value {
    let all = list.as_array().into_iter().flatten();
    all.map(|value| one(value, keys)).collect()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limited_state_says_nothing_new_by_itself() {
        let shown = state(&json!({
            "devices": [{ "address": "28:CD:C1:00:00:A1" }],
            "nodes": [{ "serial": "N1", "name": "Den",
                "wifi": { "ssid": "secret-net", "ip": "secret-ip" },
                "wifi_scan": { "networks": [{ "ssid": "secret-net" }] },
                "last_seen": { "where": "secret-ip" } }],
            "computers": { "this": { "id": "RC1", "name": "desk" },
                "join": { "address": "secret-ip" },
                "joined": [{ "id": "RC2", "name": "tv", "address": "secret-ip", "host": "secret" }],
                "cluster": { "in_cluster": true, "slots": [{ "fingerprint": "secret" }],
                    "members": [{ "id": "RC2", "name": "tv", "address": "secret-ip" }] } },
            "pairing": { "pair": { "prompt": { "passkey": "secret" } }, "asks": ["secret"] },
            "automations": ["secret"],
            "lan": { "sessions": ["secret"] },
            "something_new": "secret",
        }));
        assert_eq!(shown["devices"][0]["address"], "28:CD:C1:00:00:A1");
        assert_eq!(shown["nodes"][0]["name"], "Den");
        assert_eq!(shown["computers"]["cluster"]["members"][0]["name"], "tv");
        assert_eq!(shown["lan"]["role"], "limited");
        assert!(!shown.to_string().contains("secret"), "{shown}");
    }

    #[test]
    fn others_dont_get_the_administrators_settings() {
        let all = json!(crate::web::settings::Settings::default());
        let shown = settings(all.clone());
        for section in ["access", "mqtt", "network", "advanced"] {
            assert!(all.get(section).is_some(), "{section}");
            assert!(shown.get(section).is_none(), "{section}");
        }
        assert_eq!(shown["general"], all["general"]);
    }

    #[test]
    fn a_limited_window_moves_a_device_and_changes_nothing_else_of_it() {
        let device = "/api/v1/devices/28:CD:C1:00:00:A1";
        assert!(allows("PATCH", device, br#"{"computer":"this"}"#));
        for body in [
            &br#"{"computer":"this","name":"x"}"#[..],
            br#"{"name":"x"}"#,
            b"{}",
            b"not json",
        ] {
            assert!(!allows("PATCH", device, body));
        }
        assert!(!allows("PATCH", "/api/v1/settings", br#"{"computer":1}"#));
        assert!(allows("GET", "/app.js", b""));
        assert!(!allows("GET", "/api/v1/log", b""));
    }
}
