//! The diagnostics file (docs/gui-plan.md §4.9 and §9, "Pairings file,
//! diagnostics and reset"): one plain UTF-8 text file for a bug report,
//! `Blueteeth diagnostics YYYY-MM-DD HHMM.txt` (UTC). The service writes
//! nothing: it answers the name and the text, and the window saves them as a
//! download (the service runs as LocalSystem or a system user, whose
//! folders aren't the owner's). Not a zip: that would need a new crate, and
//! text can be read and checked before it's sent.
//!
//! It holds: the service's version, the system and uptime; each node
//! (serial, firmware, link, Wi-Fi state and network name, round trip,
//! Bluetooth on or off, its settings and identity address); each device
//! (address, name, IDs, family, node, presentation, report rate,
//! latency); `config.toml`; the kept log lines; and the whole state as the
//! window sees it.
//!
//! Everything comes from what the window is already shown, which never
//! holds keys: no Bluetooth or node keys, no Wi-Fi password (the service
//! never keeps one), no window token (the service's state doesn't hold it).
//! The settings have no secret fields; any setting whose name looks like
//! one is removed anyway, with a warning.

// =============================================================================
// Imports
// =============================================================================

use std::fmt::Write as _;
use std::time::SystemTime;

use log::{info, warn};
use serde_json::{json, Value};

use super::http::service_json;
use super::time::rfc3339;
use super::tools::minute_stamp;
use super::Shared;

// =============================================================================
// Constants
// =============================================================================

/// Most log lines written (the service keeps fewer, [`super::logs::CAPACITY`]).
pub const MAX_LOG_LINES: usize = 2000;

/// What a removed setting's value is written as.
pub const REMOVED: &str = "\"(removed)\"";

/// The service's version.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Words that make a setting's name look secret.
const SECRET_WORDS: &[&str] = &[
    "password",
    "passphrase",
    "passwd",
    "secret",
    "token",
    "cards",
    "key",
    "keys",
    "psk",
    "pin",
    "credential",
    "credentials",
];

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// `POST /api/v1/diagnostics`: `{name, text}`, the file for the window
    /// to save.
    #[must_use]
    pub fn diagnostics(&self, now: SystemTime) -> Value {
        let name = format!("Blueteeth diagnostics {}.txt", minute_stamp(now));
        let text = self.diagnostics_text(now);
        info!("window: diagnostics made for download");
        json!({ "name": name, "text": text })
    }

    /// The diagnostics file's text.
    #[must_use]
    pub fn diagnostics_text(&self, now: SystemTime) -> String {
        // As the window gets it. Asked for with nothing locked (live.rs).
        let mut state = (*self.state_now()).clone();
        state["service"] = service_json(self.started);
        let config = self.config().clone();
        let empty = Vec::new();
        let nodes = state["nodes"].as_array().unwrap_or(&empty);
        let devices = state["devices"].as_array().unwrap_or(&empty);

        let mut out = String::new();
        let _ = writeln!(out, "Blueteeth diagnostics");
        let _ = writeln!(out, "Written {} (UTC)", rfc3339(now));
        let _ = writeln!(out, "Service blueteeth-service {VERSION}");
        let _ = writeln!(
            out,
            "System {} {} ({})",
            std::env::consts::OS,
            std::env::consts::ARCH,
            std::env::consts::FAMILY
        );
        let up = now.duration_since(self.started).map_or(0, |d| d.as_secs());
        let _ = writeln!(
            out,
            "Started {}, up {}",
            rfc3339(self.started),
            duration_text(up)
        );
        let _ = writeln!(
            out,
            "Settings file {}",
            self.config_path.as_deref().map_or_else(
                || "(none: in memory only)".into(),
                |p| p.display().to_string()
            )
        );
        let _ = writeln!(
            out,
            "Node firmware offered {}",
            plain(&state["firmware_available"])
        );
        let _ = writeln!(
            out,
            "Shared Bluetooth address {}",
            plain(&state["shared_identity"])
        );

        let _ = writeln!(out, "\n== Nodes ({}) ==", nodes.len());
        for node in nodes {
            node_text(&mut out, node);
        }
        let _ = writeln!(out, "\n== Devices ({}) ==", devices.len());
        for device in devices {
            device_text(&mut out, device);
        }

        let _ = writeln!(out, "\n== Settings (config.toml) ==");
        let toml =
            toml::to_string_pretty(&config).unwrap_or_else(|e| format!("(can't show: {e})\n"));
        let (toml, removed) = redact_settings(&toml);
        if removed > 0 {
            warn!("diagnostics: removed {removed} secret-looking setting(s) from the file");
        }
        out.push_str(&toml);

        let lines = self.logs.after(0);
        let skip = lines.len().saturating_sub(MAX_LOG_LINES);
        let _ = writeln!(out, "\n== Log ({} lines) ==", lines.len() - skip);
        for line in &lines[skip..] {
            let _ = writeln!(out, "{} {:5} {}", line.time, line.level, line.text);
        }

        let _ = writeln!(out, "\n== State (as the window sees it) ==");
        out.push_str(&serde_json::to_string_pretty(&state).unwrap_or_default());
        out.push('\n');
        out
    }
}

/// `toml` with the value of any setting whose name looks secret replaced
/// by [`REMOVED`], and how many were.
#[must_use]
pub fn redact_settings(toml: &str) -> (String, usize) {
    let mut removed = 0;
    let mut out = String::with_capacity(toml.len());
    for line in toml.lines() {
        let name = line
            .split_once('=')
            .map(|(name, _)| name.trim().trim_matches('"'))
            .filter(|_| !line.trim_start().starts_with('['));
        match name {
            Some(name) if looks_secret(name) => {
                removed += 1;
                let _ = writeln!(
                    out,
                    "{} = {REMOVED}",
                    line.split_once('=').map_or("", |(n, _)| n.trim_end())
                );
            }
            _ => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    (out, removed)
}

/// Whether a setting's name has a word such as `password` or `key` in it
/// (words split at `_`, `-`, `.` and spaces).
#[must_use]
pub fn looks_secret(name: &str) -> bool {
    name.to_lowercase()
        .split(['_', '-', '.', ' '])
        .any(|word| SECRET_WORDS.contains(&word))
}

// =============================================================================
// Helpers
// =============================================================================

/// A JSON value as text: strings without quotes, null as `-`.
fn plain(value: &Value) -> String {
    match value {
        Value::Null => "-".into(),
        Value::String(s) => s.clone(),
        Value::Bool(true) => "yes".into(),
        Value::Bool(false) => "no".into(),
        other => other.to_string(),
    }
}

fn on_off(value: &Value) -> &'static str {
    match value.as_bool() {
        Some(true) => "on",
        Some(false) => "off",
        None => "unknown",
    }
}

fn node_text(out: &mut String, n: &Value) {
    let _ = writeln!(out, "{} ({})", plain(&n["name"]), plain(&n["serial"]));
    let _ = writeln!(
        out,
        "  firmware {}, protocol {}, link {}, connected {}",
        plain(&n["firmware"]),
        plain(&n["protocol"]),
        plain(&n["link"]),
        plain(&n["plugged_in"])
    );
    let wifi = &n["wifi"];
    if wifi.is_null() {
        let _ = writeln!(out, "  Wi-Fi: not reported");
    } else {
        let _ = writeln!(
            out,
            "  Wi-Fi: {}, network {}, address {}, signal {} dBm, tunnel {}",
            plain(&wifi["state"]),
            plain(&wifi["ssid"]),
            plain(&wifi["ip"]),
            plain(&wifi["rssi"]),
            plain(&wifi["net"])
        );
    }
    let _ = writeln!(
        out,
        "  round trip {} ms, {} frames/s, {} dropped, devices {} of {}",
        plain(&n["round_trip_ms"]),
        plain(&n["frames_per_s"]),
        plain(&n["dropped"]),
        plain(&n["devices"]),
        plain(&n["max_devices"])
    );
    let bluetooth = &n["bluetooth"];
    let _ = writeln!(
        out,
        "  Bluetooth {} (wanted {}, supported {})",
        on_off(&bluetooth["enabled"]),
        on_off(&bluetooth["wanted"]),
        plain(&bluetooth["supported"])
    );
    let _ = writeln!(
        out,
        "  identity {}, signal correction {} dB",
        plain(&n["identity"]["address"]),
        plain(&n["signal_offset_db"])
    );
    let _ = writeln!(out, "  node settings {}", plain(&n["settings"]));
    if !n["update"].is_null() {
        let _ = writeln!(out, "  update {}", plain(&n["update"]));
    }
}

fn device_text(out: &mut String, d: &Value) {
    let ids = match (d["vendor_id"].as_u64(), d["product_id"].as_u64()) {
        (Some(v), Some(p)) => format!("{v:04X}:{p:04X}"),
        _ => "-".into(),
    };
    let _ = writeln!(
        out,
        "{} {} ({})",
        plain(&d["address"]),
        plain(&d["name"]),
        plain(&d["label"])
    );
    let _ = writeln!(
        out,
        "  IDs {ids}, family {}, {}, connected {} through {}",
        plain(&d["family"]),
        plain(&d["transport"]),
        plain(&d["connected"]),
        plain(&d["node"])
    );
    let settings = &d["settings"];
    let _ = writeln!(
        out,
        "  presentation {}, player {}, Joy-Con {}",
        plain(&settings["presentation"]),
        plain(&settings["player"]),
        plain(&settings["joycon"])
    );
    let _ = writeln!(
        out,
        "  {} reports/s, latency {} ms, signal {} dBm, battery {}, paired {}",
        plain(&d["reports_per_s"]),
        plain(&d["latency_ms"]),
        plain(&d["rssi"]),
        plain(&d["battery"]),
        plain(&d["paired"])
    );
}

/// `3 d 2 h 5 min`, `2 h 5 min`, `5 min 3 s`.
fn duration_text(secs: u64) -> String {
    let (d, h, m, s) = (secs / 86_400, secs / 3600 % 24, secs / 60 % 60, secs % 60);
    if d > 0 {
        format!("{d} d {h} h {m} min")
    } else if h > 0 {
        format!("{h} h {m} min")
    } else {
        format!("{m} min {s} s")
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::tunnel::message::{
        BondRecord, DevConnected, IdSource, Message, SharedIdentity, Transport, WifiStatus,
        IDENTITY_LEN,
    };
    use crate::web::http::{Incoming, Reply, Window};
    use crate::web::logs::LogRing;
    use crate::web::model::{Link, Presented};
    use crate::web::settings::Config;
    use std::net::Ipv4Addr;
    use std::sync::{mpsc, Arc};
    use std::time::Instant;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";
    const PASSWORD: &str = "hunter2-wifi-password";
    const KEY_BYTE: u8 = 0xA5;
    const IDENTITY_BYTE: u8 = 0x5C;

    fn shows_keys(text: &str) -> bool {
        [KEY_BYTE, IDENTITY_BYTE].iter().any(|b| {
            let upper = format!("{b:02X}{b:02X}{b:02X}");
            [
                upper.clone(),
                upper.to_lowercase(),
                format!("{b:02X}:{b:02X}:{b:02X}"),
                format!("{b}, {b}, {b}"),
                format!("{b},{b},{b}"),
            ]
            .iter()
            .any(|p| text.contains(p.as_str()))
        })
    }

    #[test]
    fn no_setting_looks_secret_today() {
        // Every section, a device and a node with all their fields set.
        let mut config = Config::default();
        config
            .patch_device("AA:BB:CC:DD:EE:01", &json!({"player": "2", "name": "Mine"}))
            .unwrap();
        config.set_node_name("AB12", Some("Living room"));
        config.set_node_bluetooth("AB12", false);
        config.set_node_signal_offset("AB12", 4);
        let toml = toml::to_string_pretty(&config).unwrap();
        let (same, removed) = redact_settings(&toml);
        assert_eq!(removed, 0, "a setting looks secret:\n{toml}");
        assert_eq!(same, toml);

        assert!(looks_secret("password"));
        assert!(looks_secret("wifi_password"));
        assert!(looks_secret("api-key"));
        assert!(!looks_secret("keep_logs_days"));
        assert!(!looks_secret("passthrough"));
        let (text, removed) = redact_settings("[network]\nwifi_password = \"x\"\nport = 1\n");
        assert_eq!(removed, 1);
        assert_eq!(
            text,
            format!("[network]\nwifi_password = {REMOVED}\nport = 1\n")
        );
    }

    #[test]
    fn the_file_has_nodes_devices_settings_and_log_but_no_secrets() {
        let logs = Arc::new(LogRing::default());
        let shared = Arc::new(Shared::new(Config::default(), None, logs.clone()));

        // A node on USB with Wi-Fi set up, and a pad through it.
        {
            let mut model = shared.model();
            model.node_found("AB12", Link::Usb);
            model.node_hello("AB12", [0, 11, 0], 1, 5);
            model.node_wifi(
                "AB12",
                WifiStatus {
                    configured: true,
                    link_status: 3,
                    rssi: -58,
                    ipv4: Ipv4Addr::new(192, 168, 1, 41),
                    net: 3,
                    ssid: "HomeNet".into(),
                    channel: 11,
                },
            );
            model.node_round_trip("AB12", 1200);
            let dev = DevConnected {
                dev: 0,
                transport: Transport::Classic,
                address_type: 0,
                address: [0x98, 0xB6, 0xE9, 0x01, 0x02, 0x7C],
                id_source: IdSource::Unknown,
                vendor_id: 0x057E,
                product_id: 0x2009,
                version: 0,
                name: "Pro Controller".into(),
                descriptor: Vec::new(),
            };
            model.device_connected(
                "AB12",
                &Presented {
                    dev: &dev,
                    family: "Switch Pro",
                    busid: "1-1",
                },
            );
        }
        let (tx, rx) = mpsc::channel();
        shared.node_attached("AB12", tx);

        // Its bond and the shared identity, keys and all.
        let mut bytes = vec![0, 0, 0x98, 0xB6, 0xE9, 0x01, 0x02, 0x7C, 4];
        bytes.extend_from_slice(&[KEY_BYTE; 16]);
        let (_, _) = shared
            .bonds()
            .import(BondRecord::new(bytes).unwrap(), "Pad");
        let mut identity = [IDENTITY_BYTE; IDENTITY_LEN];
        identity[..6].copy_from_slice(&[0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1]);
        assert!(shared
            .identity()
            .adopt(SharedIdentity::from_bytes(identity), Instant::now())
            .is_some());

        // The owner sets up Wi-Fi through the window, with the token.
        let window = Window::new(shared.clone(), TOKEN.into(), 47_800);
        let request = Incoming {
            method: "POST".into(),
            url: "/api/v1/nodes/AB12/wifi".into(),
            headers: vec![
                ("Host".into(), "127.0.0.1:47800".into()),
                ("X-Blueteeth-Token".into(), TOKEN.into()),
            ],
            body: json!({"ssid": "HomeNet", "password": PASSWORD})
                .to_string()
                .into_bytes(),
            body_too_large: false,
            passed_on: false,
        };
        let Reply::Answer(answer) = window.handle(&request) else {
            panic!("expected an answer");
        };
        assert_eq!(
            answer.status,
            202,
            "{}",
            String::from_utf8_lossy(&answer.body)
        );
        assert!(rx
            .try_iter()
            .any(|m| matches!(m, Message::WifiSetup { .. })));
        logs.push("info", "node AB12: Wi-Fi joined HomeNet".into());
        logs.push("warn", "something odd".into());

        // Through the window: the name and the text, for a download.
        let request = Incoming {
            method: "POST".into(),
            url: "/api/v1/diagnostics".into(),
            headers: vec![
                ("Host".into(), "127.0.0.1:47800".into()),
                ("X-Blueteeth-Token".into(), TOKEN.into()),
            ],
            ..Incoming::default()
        };
        let Reply::Answer(answer) = window.handle(&request) else {
            panic!("expected an answer");
        };
        assert_eq!(answer.status, 200);
        let body: Value = serde_json::from_slice(&answer.body).unwrap();
        assert_eq!(body.as_object().unwrap().len(), 2, "{body}");
        let name = body["name"].as_str().unwrap();
        assert!(name.starts_with("Blueteeth diagnostics ") && name.ends_with(".txt"));
        let text = body["text"].as_str().unwrap().to_owned();

        // The state is the window's own.
        let (_, state) = text
            .split_once("== State (as the window sees it) ==\n")
            .unwrap();
        let state: Value = serde_json::from_str(state).unwrap();
        assert_eq!(state["service"]["usbip"], crate::attach_driver::ready());
        assert!(state["computers"]["cluster"].is_object(), "{state}");
        assert!(state["rooms"].is_array(), "{state}");
        assert!(state.get("lan").is_none(), "no signed-in devices");
        for field in [
            "password",
            "passphrase",
            "secret",
            "token",
            "link_key",
            "ltk",
            "irk",
        ] {
            assert!(!text.contains(&format!("\"{field}\":")), "{field}");
        }

        for wanted in [
            "Service blueteeth-service",
            "Node AB12 (AB12)",
            "firmware 0.11.0",
            "link usb",
            "network HomeNet",
            "round trip 1.2 ms",
            "Bluetooth",
            "98:B6:E9:01:02:7C Pro Controller",
            "IDs 057E:2009, family Switch Pro",
            "presentation native",
            "[general]",
            "Wi-Fi joined HomeNet",
            "something odd",
            "28:CD:C1:00:00:A1",
        ] {
            assert!(text.contains(wanted), "{wanted:?} missing:\n{text}");
        }
        assert!(!text.contains(TOKEN), "the window token");
        assert!(!text.contains(PASSWORD), "the Wi-Fi password");
        assert!(!shows_keys(&text), "key bytes:\n{text}");
    }
}
