//! What MQTT publishes, read from the same state the window shows
//! (`GET /api/v1/state`), so both always agree. Only the fields below are
//! taken: never Wi-Fi network names, keys, tokens or join codes.
//!
//! Words follow the window's glossary (gui-plan §3.1): a node's room is its
//! name; a node that can't be reached is "Offline: not plugged in" or
//! "Offline: no Wi-Fi"; a paired device that isn't connected is asleep;
//! "Classic Bluetooth" and "Bluetooth LE"; a device plays on a computer
//! named by its own name (its hostname unless it was given another), never
//! "This PC": Home Assistant isn't on any one of them.

// =============================================================================
// Imports
// =============================================================================

use std::time::Instant;

use serde_json::{json, Value};

use super::secrets::IdKey;
use crate::web::pairing::never_bonds;
use crate::web::settings::Config;
use crate::web::Shared;

// =============================================================================
// Constants
// =============================================================================

/// The player choices, as Home Assistant's Player select shows them.
pub const PLAYER_CHOICES: &[&str] = &["Auto", "1", "2", "3", "4", "5", "6", "7", "8"];

/// What "Default" is called in the Plays on select: `Default (<name>)`.
const DEFAULT_WORD: &str = "Default";

/// The device kind a "Pair a device" from MQTT may pair: not a keyboard or
/// mouse, with which a stranger's would type on this PC.
const PAIRABLE: &str = "gamepad";

// =============================================================================
// Types
// =============================================================================

/// One node (a board; not another computer's link).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeView {
    /// Its serial number: its id in topics.
    pub serial: String,
    /// The node's name.
    pub name: String,
    /// The room it is in, or its name if it's in none.
    pub room: String,
    /// Reachable now.
    pub online: bool,
    /// `usb` or `wifi`.
    pub link: String,
    /// Its firmware, such as `0.11.1`.
    pub firmware: Option<String>,
    /// Devices connected through it.
    pub devices: u64,
    /// Its Bluetooth, as it last said (`None`: not known, or it can't say).
    pub bluetooth: Option<bool>,
    /// Whether it can pair (firmware 0.10).
    pub pairing: bool,
    /// The server holding it now (clusters; this one's name otherwise).
    pub server: String,
}

/// One paired or connected device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceView {
    /// Its Bluetooth address: only for running commands, never published.
    pub address: String,
    /// Its id in topics and Home Assistant ([`IdKey::device_id`]).
    pub id: String,
    /// The name the window shows.
    pub name: String,
    /// What it is, such as "DualSense Wireless Controller".
    pub model: String,
    /// "Classic Bluetooth" or "Bluetooth LE".
    pub bluetooth: Option<&'static str>,
    /// Connected now (else asleep).
    pub connected: bool,
    /// The room it's connected in.
    pub room: Option<String>,
    /// Its signal at that node, dBm.
    pub signal: Option<i64>,
    /// Its battery, percent.
    pub battery: Option<u64>,
    /// Its player number.
    pub player: Option<u64>,
    /// The computer it plays on now, by name, while connected.
    pub plays_on: Option<String>,
    /// A Material Design icon for what it is ([`device_icon`]):
    /// `mdi:microsoft-xbox-controller`, `mdi:keyboard` and so on.
    pub icon: &'static str,
    /// Its colour, `#rrggbb`, or empty for none.
    pub color: String,
    /// Its Player setting: "Auto" or "1" to "8" ([`PLAYER_CHOICES`]).
    pub player_choice: String,
    /// Its Plays on setting, as the select shows it: a computer's name, or
    /// "Default (<name>)".
    pub plays_on_choice: String,
    /// The server it connects through: the one holding its node, while
    /// connected.
    pub server: Option<String>,
}

/// Everything published, at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot {
    /// This computer's name.
    pub computer: String,
    /// The computers a device can play on, as (setting value, name): this
    /// one first (`this`), then the joined ones (their ids).
    pub computers: Vec<(String, String)>,
    /// Those of them that play no devices, by setting value: no choice.
    pub idle: Vec<String>,
    /// The Plays on select's "Default (<name>)" choice.
    pub default_choice: String,
    /// The nodes.
    pub nodes: Vec<NodeView>,
    /// The devices.
    pub devices: Vec<DeviceView>,
    /// A scan for devices to pair is running.
    pub looking: bool,
    /// A pairing is under way.
    pub pairing: bool,
    /// Devices the scan found that "Pair a device" may pair: in pairing
    /// mode, not paired yet, controllers; strongest first. Addresses.
    pub candidates: Vec<String>,
    /// The same, of those paired already: paired again if nothing new turns
    /// up.
    pub paired_candidates: Vec<String>,
    /// The automation that ran last: its name, and what became of it.
    pub last_automation: Option<(String, String)>,
}

// =============================================================================
// Public API
// =============================================================================

/// The state as the window has it (`GET /api/v1/state`, less the parts
/// only the window needs), as built within the last second or since the
/// owner's last change.
#[must_use]
pub fn read_state(shared: &Shared) -> Value {
    let mut state = (*shared.recent_state()).clone();
    let config = shared.config();
    add_unbonded(shared, &mut state, &config, Instant::now());
    // Where "Default" plays (`this` or a joined computer's id).
    state["computers"]["default"] = json!(config.settings.computers.default);
    state
}

/// Whether `run`, one of the state's `automation_runs`, did something or
/// tried to: that's the last automation shown.
#[must_use]
pub fn did_something(run: &Value) -> bool {
    matches!(run["outcome"].as_str(), Some("done" | "undone" | "failed"))
}

/// Adds the devices that pair without a bond and haven't connected since the
/// service started: nothing else in the state shows they're still paired.
fn add_unbonded(shared: &Shared, state: &mut Value, config: &Config, now: Instant) {
    let model = shared.model();
    let Some(devices) = state["devices"].as_array_mut() else {
        return;
    };
    for (address, name) in &model.remembered {
        let gone = !never_bonds(name)
            || config.forgotten.contains_key(address)
            || devices.iter().any(|d| d["address"] == address.as_str());
        if gone {
            continue;
        }
        let mut device = model.device_json_by_address(address, config, now);
        if device["label"] == device["name"] {
            device["label"] = json!(name);
        }
        device["name"] = json!(name);
        devices.push(device);
    }
}

impl Snapshot {
    /// The parts of `state` MQTT publishes.
    #[must_use]
    pub fn from_state(state: &Value, ids: &IdKey) -> Self {
        let text = |v: &Value| v.as_str().map(str::to_owned);
        let computer = state["computers"]["this"]["name"]
            .as_str()
            .filter(|n| !n.is_empty())
            .map_or_else(crate::computers::host_name, str::to_owned);
        let mut computers = vec![("this".to_owned(), computer.clone())];
        for c in state["computers"]["joined"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[])
        {
            if let (Some(id), Some(name)) = (c["id"].as_str(), c["name"].as_str()) {
                let name = if name.is_empty() { id } else { name };
                computers.push((id.to_owned(), name.to_owned()));
            }
        }
        // Consoles reached two ways, by their players.
        let mut both = Vec::new();
        for c in state["console_names"].as_array().into_iter().flatten() {
            let serials = |of: &str| {
                let all = c[of].as_array().into_iter().flatten();
                all.filter_map(Value::as_str).collect::<Vec<_>>()
            };
            let (usb, players) = (serials("usb"), serials("nodes"));
            let name = c["name"].as_str().filter(|_| !usb.is_empty());
            let Some(name) = name else { continue };
            for (i, serial) in players.iter().enumerate() {
                let one = players.len() == 1;
                let name = if one {
                    name.to_owned()
                } else {
                    format!("{name}, player {}", i + 1)
                };
                computers.push((format!("node:{serial}"), name));
            }
            both.extend(usb);
            both.extend(players);
        }
        // The others, by the node plugged into each.
        for n in state["nodes"].as_array().into_iter().flatten() {
            let listed = n["serial"].as_str().is_some_and(|s| both.contains(&s));
            if listed || n["settings"]["usb_port"] != "console" {
                continue;
            }
            if let (Some(serial), Some(name)) = (n["serial"].as_str(), n["name"].as_str()) {
                computers.push((format!("node:{serial}"), name.to_owned()));
            }
        }
        for tv in state["tvs"].as_array().into_iter().flatten() {
            if let (Some(id), Some(name)) = (tv["id"].as_str(), tv["name"].as_str()) {
                computers.push((crate::tvs::tv_choice(id), name.to_owned()));
            }
        }
        let idle = state["computers"]["cluster"]["members"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[])
            .iter()
            .filter(|m| m["plays_devices"] == false)
            .filter_map(|m| {
                if m["this"] == true {
                    Some("this".into())
                } else {
                    text(&m["id"])
                }
            })
            .collect();
        let name_of = |id: &str| {
            computers
                .iter()
                .find(|(i, _)| i == id)
                .map_or_else(|| "a removed PC".to_owned(), |(_, n)| n.clone())
        };
        let default_choice = format!(
            "{DEFAULT_WORD} ({})",
            name_of(state["computers"]["default"].as_str().unwrap_or("this"))
        );
        let all_nodes = state["nodes"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        let server_of = |n: &Value| text(&n["held_by"]["name"]).unwrap_or_else(|| computer.clone());
        let room_of = |serial: &str| {
            all_nodes
                .iter()
                .find(|n| n["serial"] == serial)
                .and_then(|n| text(&n["room_name"]).or_else(|| text(&n["name"])))
        };
        let nodes = all_nodes
            .iter()
            .filter(|n| !n["computer"].as_bool().unwrap_or(false))
            .filter_map(|n| {
                let serial = text(&n["serial"])?;
                let name = text(&n["name"]).unwrap_or_else(|| serial.clone());
                Some(NodeView {
                    room: text(&n["room_name"]).unwrap_or_else(|| name.clone()),
                    name,
                    online: n["plugged_in"].as_bool().unwrap_or(false),
                    link: text(&n["link"]).unwrap_or_else(|| "usb".into()),
                    firmware: text(&n["firmware"]),
                    devices: n["devices"].as_u64().unwrap_or(0),
                    bluetooth: n["bluetooth"]["enabled"].as_bool(),
                    pairing: n["pairing"].as_bool().unwrap_or(false),
                    server: server_of(n),
                    serial,
                })
            })
            .collect();
        let devices = state["devices"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[])
            .iter()
            .filter_map(|d| {
                // A guest's phone comes and goes: each would leave a device behind.
                let address = text(&d["address"]).filter(|_| d["phone"] != true)?;
                let connected = d["connected"].as_bool().unwrap_or(false);
                let node = text(&d["node"]).filter(|_| connected);
                // Each half of a Joy-Con pair is a device of its own there,
                // so it has its own name, not the pair's.
                let half = d["pair_with"].is_string();
                let own = text(&d["settings"]["name"]).or_else(|| text(&d["name"]));
                let name = own
                    .filter(|_| half)
                    .or_else(|| text(&d["label"]))
                    .or_else(|| text(&d["name"]))
                    .unwrap_or_else(|| "Device".into());
                let set = d["settings"]["computer"].as_str();
                let console = set.filter(|set| crate::web::plays::is_own_place(set));
                let plays_on = connected.then(|| match d["plays_on"].as_str() {
                    None => console.map_or_else(|| computer.clone(), name_of),
                    Some(_) => text(&d["plays_on_name"]).unwrap_or_else(|| "another PC".into()),
                });
                let settings = &d["settings"];
                let player_choice = match settings["player"].as_str() {
                    Some(p) if PLAYER_CHOICES[1..].contains(&p) => p.to_owned(),
                    _ => PLAYER_CHOICES[0].to_owned(),
                };
                let plays_on_choice = match settings["computer"].as_str() {
                    None | Some("" | "default") => default_choice.clone(),
                    Some(id) => name_of(id),
                };
                Some(DeviceView {
                    id: ids.device_id(&address),
                    model: text(&d["family"])
                        .filter(|f| !f.is_empty())
                        .or_else(|| text(&d["name"]))
                        .unwrap_or_default(),
                    bluetooth: match d["transport"].as_str() {
                        Some("classic") => Some("Classic Bluetooth"),
                        Some("le") => Some("Bluetooth LE"),
                        _ => None,
                    },
                    server: node
                        .as_deref()
                        .and_then(|s| all_nodes.iter().find(|n| n["serial"] == s).map(server_of)),
                    room: node.as_deref().and_then(room_of),
                    signal: d["rssi"].as_i64().filter(|_| connected),
                    battery: d["battery"].as_u64().filter(|_| connected),
                    player: d["player_slot"].as_u64().filter(|&s| s > 0),
                    plays_on,
                    // The owner's choice, else what it is.
                    icon: crate::web::settings::device_icon_mdi(
                        d["settings"]["icon"].as_str().unwrap_or("auto"),
                    )
                    .unwrap_or_else(|| {
                        device_icon(
                            d["vendor_id"]
                                .as_u64()
                                .and_then(|v| u16::try_from(v).ok())
                                .unwrap_or(0),
                            d["kind"].as_str().unwrap_or(""),
                            d["name"].as_str().unwrap_or(""),
                        )
                    }),
                    color: d["settings"]["color"].as_str().unwrap_or("").to_owned(),
                    player_choice,
                    plays_on_choice,
                    connected,
                    name,
                    address,
                })
            })
            .collect();
        let scan = &state["pairing"]["scan"];
        let looking = scan["running"].as_bool().unwrap_or(false);
        let pair = &state["pairing"]["pair"];
        let pairing = !pair.is_null() && pair["result"].is_null();
        let found = |paired: bool| -> Vec<String> {
            scan["results"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|r| {
                    r["pairing_mode"].as_bool().unwrap_or(false)
                        && r["known"].as_bool() == Some(paired)
                        && r["kind"].as_str() == Some(PAIRABLE)
                })
                .filter_map(|r| text(&r["address"]))
                .collect()
        };
        Self {
            computer,
            computers,
            idle,
            default_choice,
            nodes,
            devices,
            looking,
            pairing,
            candidates: found(false),
            paired_candidates: found(true),
            last_automation: state["automation_runs"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|r| did_something(r))
                .and_then(|r| Some((text(&r["name"])?, text(&r["text"]).unwrap_or_default()))),
        }
    }

    /// The node with this serial.
    #[must_use]
    pub fn node(&self, serial: &str) -> Option<&NodeView> {
        self.nodes.iter().find(|n| n.serial == serial)
    }

    /// The device with this id.
    #[must_use]
    pub fn device(&self, id: &str) -> Option<&DeviceView> {
        self.devices.iter().find(|d| d.id == id)
    }

    /// The Plays on select's choices: "Default (<name>)", then each
    /// computer's name.
    #[must_use]
    pub fn plays_on_choices(&self) -> Vec<String> {
        let mut choices = vec![self.default_choice.clone()];
        for (_, name) in self.computers.iter().filter(|(id, _)| self.plays(id)) {
            if !choices.contains(name) {
                choices.push(name.clone());
            }
        }
        choices
    }

    /// The device setting (`computer`) for a Plays on choice, if it's one.
    #[must_use]
    pub fn plays_on_setting(&self, choice: &str) -> Option<String> {
        if choice == self.default_choice || choice == DEFAULT_WORD {
            return Some("default".into());
        }
        self.computers
            .iter()
            .find(|(id, name)| name == choice && self.plays(id))
            .map(|(id, _)| id.clone())
    }

    fn plays(&self, computer: &str) -> bool {
        !self.idle.iter().any(|id| id == computer)
    }
}

/// A Material Design icon for a device: its maker's controller (by USB
/// vendor, else by the name it gives), a keyboard, a mouse, or a gamepad.
#[must_use]
pub fn device_icon(vendor_id: u16, kind: &str, name: &str) -> &'static str {
    const XBOX: &str = "mdi:microsoft-xbox-controller";
    const PLAYSTATION: &str = "mdi:sony-playstation";
    const SWITCH: &str = "mdi:nintendo-switch";
    const STEAM: &str = "mdi:steam";
    match kind {
        "keyboard" => return "mdi:keyboard",
        "mouse" => return "mdi:mouse",
        "audio" => return "mdi:headphones",
        "other" => return "mdi:bluetooth",
        _ => {}
    }
    match vendor_id {
        0x045e => return XBOX,
        0x054c => return PLAYSTATION,
        0x057e => return SWITCH,
        0x28de => return STEAM,
        _ => {}
    }
    let name = name.to_ascii_lowercase();
    if name.contains("xbox") {
        XBOX
    } else if name.contains("dualsense")
        || name.contains("dualshock")
        || name == "wireless controller"
    {
        PLAYSTATION
    } else if name.contains("joy-con") || name.contains("pro controller") {
        SWITCH
    } else if name.contains("steam") {
        STEAM
    } else if name.contains("keyboard") {
        "mdi:keyboard"
    } else if name.contains("mouse") {
        "mdi:mouse"
    } else {
        "mdi:gamepad-variant"
    }
}

impl NodeView {
    /// Why it's offline, as the window says it after "Offline: ".
    #[must_use]
    pub fn offline_reason(&self) -> Option<&'static str> {
        (!self.online).then(|| {
            if self.link == "wifi" {
                "no Wi-Fi"
            } else {
                "not plugged in"
            }
        })
    }

    /// "Online", or "Offline: <reason>".
    #[must_use]
    pub fn status(&self) -> String {
        match self.offline_reason() {
            None => "Online".into(),
            Some(why) => format!("Offline: {why}"),
        }
    }

    /// "USB" or "Wi-Fi".
    #[must_use]
    pub fn link_text(&self) -> &'static str {
        if self.link == "wifi" {
            "Wi-Fi"
        } else {
            "USB"
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
pub(crate) mod tests {
    use super::*;

    /// A state as the window gets it: two nodes (one offline over Wi-Fi),
    /// another computer's link, a connected pad, an asleep keyboard, and a
    /// scan that found a pad in pairing mode.
    pub(crate) fn state() -> Value {
        json!({
            "computers": { "this": { "name": "GAMING-PC" }, "join": { "code": "SECRET-JOIN" } },
            "nodes": [
                { "serial": "N1", "name": "Living room", "plugged_in": true, "link": "usb",
                  "firmware": "0.11.1", "devices": 1, "pairing": true,
                  "wifi": { "ssid": "HomeNet" },
                  "bluetooth": { "enabled": true, "wanted": true, "supported": true } },
                { "serial": "N2", "name": "Bedroom", "plugged_in": false, "link": "wifi",
                  "firmware": "0.9.2", "devices": 0, "pairing": false,
                  "bluetooth": { "enabled": null, "wanted": true, "supported": true } },
                { "serial": "RC0011223344556677", "name": "DESK-PC", "plugged_in": true,
                  "link": "computer", "computer": true, "devices": 0 }
            ],
            "devices": [
                { "address": "4C:B9:9B:11:2A:01", "name": "DualSense Wireless Controller",
                  "label": "Ana's DualSense", "family": "DualSense", "transport": "classic",
                  "connected": true, "node": "N1", "rssi": -52, "battery": 80,
                  "player_slot": 1, "plays_on": null },
                { "address": "AA:BB:CC:DD:EE:02", "name": "Keyboard", "label": "Keyboard",
                  "family": "", "transport": "le", "connected": false, "node": "N1",
                  "rssi": null, "battery": 40, "player_slot": null }
            ],
            "pairing": {
                "scan": { "running": true, "results": [
                    { "address": "11:22:33:44:55:66", "kind": "gamepad", "pairing_mode": true, "known": false },
                    { "address": "11:22:33:44:55:77", "kind": "audio", "pairing_mode": true, "known": false },
                    { "address": "11:22:33:44:55:88", "kind": "gamepad", "pairing_mode": true, "known": true },
                    { "address": "11:22:33:44:55:99", "kind": "gamepad", "pairing_mode": false, "known": false },
                    { "address": "11:22:33:44:55:AA", "kind": "keyboard", "pairing_mode": true, "known": false },
                    { "address": "11:22:33:44:55:BB", "kind": "mouse", "pairing_mode": true, "known": true }
                ] },
                "pair": null
            }
        })
    }

    pub(crate) fn key() -> IdKey {
        IdKey::from_bytes([1; 32])
    }

    #[test]
    fn the_state_becomes_nodes_and_devices_in_the_glossary_words() {
        let snap = Snapshot::from_state(&state(), &key());
        assert_eq!(snap.computer, "GAMING-PC");
        assert_eq!(snap.nodes.len(), 2, "another computer's link isn't a node");
        let living = snap.node("N1").unwrap();
        assert_eq!(
            (living.status(), living.link_text()),
            ("Online".into(), "USB")
        );
        assert_eq!(living.bluetooth, Some(true));
        let bedroom = snap.node("N2").unwrap();
        assert_eq!(bedroom.status(), "Offline: no Wi-Fi");
        assert_eq!(bedroom.bluetooth, None);

        let pad = &snap.devices[0];
        assert_eq!(pad.name, "Ana's DualSense");
        assert_eq!(pad.id, key().device_id("4C:B9:9B:11:2A:01"));
        assert_eq!(pad.room.as_deref(), Some("Living room"));
        assert_eq!(pad.bluetooth, Some("Classic Bluetooth"));
        assert_eq!(
            (pad.signal, pad.battery, pad.player),
            (Some(-52), Some(80), Some(1))
        );
        assert_eq!(pad.plays_on.as_deref(), Some("GAMING-PC"));
        assert_eq!(pad.icon, "mdi:sony-playstation", "by its name");
        assert_eq!(snap.devices[1].icon, "mdi:keyboard");
        assert_eq!(
            device_icon(0x045e, "controller", "Controller"),
            "mdi:microsoft-xbox-controller"
        );
        assert_eq!(device_icon(0x057e, "controller", ""), "mdi:nintendo-switch");
        assert_eq!(device_icon(0x28de, "controller", ""), "mdi:steam");
        assert_eq!(device_icon(0x1234, "mouse", "Pad"), "mdi:mouse");
        assert_eq!(device_icon(0x054c, "other", "Speaker"), "mdi:bluetooth");
        assert_eq!(
            device_icon(0, "unknown", "8BitDo SN30"),
            "mdi:gamepad-variant"
        );

        let keyboard = &snap.devices[1];
        assert!(!keyboard.connected);
        assert_eq!(keyboard.model, "Keyboard");
        assert_eq!(keyboard.bluetooth, Some("Bluetooth LE"));
        assert_eq!((keyboard.room.as_deref(), keyboard.battery), (None, None));
        assert_eq!(keyboard.plays_on, None);

        assert!(snap.looking && !snap.pairing);
        assert_eq!(snap.candidates, vec!["11:22:33:44:55:66".to_owned()]);
        assert_eq!(snap.paired_candidates, vec!["11:22:33:44:55:88".to_owned()]);
        assert_eq!(snap.last_automation, None);
        let mut ran = state();
        ran["automation_runs"] = json!([
            {"name": "Couch mode", "outcome": "no_answer", "text": "Nothing."},
            {"name": "Follow the game", "outcome": "done", "text": "Pad plays on DESK."},
        ]);
        assert_eq!(
            Snapshot::from_state(&ran, &key()).last_automation,
            Some(("Follow the game".into(), "Pad plays on DESK.".into()))
        );
    }

    #[test]
    fn a_device_without_a_bond_stays_listed_after_a_restart_until_forgotten() {
        let shared = Shared::new(Config::default(), None, std::sync::Arc::default());
        let (pad, bonded) = ("28:CD:C1:00:00:A1", "28:CD:C1:00:00:A2");
        // Remembered from before the restart; the second one's bond is gone,
        // so it isn't paired any more.
        shared.remember_device_name(pad, "Joy-Con 2 (R)");
        shared.remember_device_name(bonded, "Wireless Controller");
        let listed = || -> Vec<(String, bool)> {
            Snapshot::from_state(&read_state(&shared), &key())
                .devices
                .into_iter()
                .map(|d| (d.name, d.connected))
                .collect()
        };
        assert_eq!(listed(), [("Joy-Con 2 (R)".to_owned(), false)]);
        let address = crate::hex::address(pad).unwrap();
        shared.forget_device(address, true);
        assert!(listed().is_empty());
    }

    #[test]
    fn a_device_on_another_computer_plays_there() {
        let mut s = state();
        s["devices"][0]["plays_on"] = json!("RC0011223344556677");
        s["devices"][0]["plays_on_name"] = json!("DESK-PC");
        let snap = Snapshot::from_state(&s, &key());
        assert_eq!(snap.devices[0].plays_on.as_deref(), Some("DESK-PC"));
    }

    #[test]
    fn nodes_and_devices_name_the_server_holding_them() {
        let snap = Snapshot::from_state(&state(), &key());
        assert_eq!(snap.nodes[0].server, "GAMING-PC", "held here");
        assert_eq!(snap.devices[0].server.as_deref(), Some("GAMING-PC"));
        assert_eq!(snap.devices[1].server, None, "asleep");
        let mut s = state();
        s["nodes"][0]["held_by"] = json!({ "id": "RC0011223344556677", "name": "DESK-PC" });
        let snap = Snapshot::from_state(&s, &key());
        assert_eq!(snap.nodes[0].server, "DESK-PC");
        assert_eq!(snap.devices[0].server.as_deref(), Some("DESK-PC"));
    }
}
