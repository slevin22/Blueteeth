//! Commands over MQTT (docs/mqtt.md):
//!
//! | Topic | Payload | Does |
//! |---|---|---|
//! | `<base>/node/<serial>/bluetooth/set` | `ON` / `OFF` | the node's Bluetooth |
//! | `<base>/node/<serial>/command` | `restart` | restarts the node |
//! | | `identify` | blinks its light |
//! | | `pair` | pairs the first device in pairing mode it finds |
//! | `<base>/device/<id>/command` | `reconnect` | unplugs and plugs it in again, in Windows |
//! | | `reconnect_bluetooth` | its node drops the Bluetooth link so it connects again |
//! | | `disconnect_bluetooth` | its node drops the Bluetooth link and lets it sleep |
//! | | `identify` | rumbles it briefly |
//! | | `forget` | unpairs it everywhere |
//! | `<base>/device/<id>/player/set` | `Auto` / `1` … `8` | its Player setting |
//! | `<base>/device/<id>/plays_on/set` | a computer's name / `Default (<name>)` | its Plays on setting |
//! | `<base>/pairing/command` | `start` / `stop` | pairs the first device in pairing mode any room finds / stops |
//!
//! Each runs through the same code and checks as the window's API
//! (`crate::web::http`): the same [`Shared`] methods, the same refusals.
//! Retained messages are never run (a retained "forget" would run again
//! at every connect), and every command is logged with where it came from.
//! Forget and Restart need their own word as payload, which only their
//! Home Assistant buttons send.

// =============================================================================
// Imports
// =============================================================================

use log::{info, warn};
use serde_json::Value;

use super::snapshot::Snapshot;
use super::topics::{valid_id, Topics};
use crate::tunnel::message::setting;
use crate::web::pairing::{self, Refused};
use crate::web::Shared;

// =============================================================================
// Constants
// =============================================================================

/// Longest command payload read.
const MAX_PAYLOAD: usize = 64;

/// Longest Plays on choice read: "Default (" and a computer's name of up to
/// 63 characters (a hostname's longest) and ")", with room to spare.
const MAX_CHOICE: usize = 128;

// =============================================================================
// Types
// =============================================================================

/// A command, parsed from its topic and payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Turn a node's Bluetooth on or off.
    NodeBluetooth {
        /// The node.
        serial: String,
        /// On.
        on: bool,
    },
    /// Restart a node.
    NodeRestart(String),
    /// Blink a node's light.
    NodeIdentify(String),
    /// Pair the first device in pairing mode this node finds.
    NodePair(String),
    /// "Reconnect" a device in Windows.
    Reconnect(String),
    /// "Reconnect Bluetooth".
    ReconnectBluetooth(String),
    /// Drop its Bluetooth link and let it sleep.
    DisconnectBluetooth(String),
    /// Rumble a device briefly.
    IdentifyDevice(String),
    /// Forget a device.
    Forget(String),
    /// Set a device's Player: "Auto" or "1" to "8".
    SetPlayer {
        /// The device.
        id: String,
        /// The choice, as the select sends it.
        choice: String,
    },
    /// Set where a device plays: a computer's name, or "Default (…)".
    SetPlaysOn {
        /// The device.
        id: String,
        /// The choice, as the select sends it.
        choice: String,
    },
    /// Pair the first device in pairing mode any node finds.
    PairStart,
    /// Stop looking for devices.
    PairStop,
}

/// Why a message isn't a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotCommand {
    /// Not a command topic.
    Topic,
    /// Retained: never run.
    Retained,
    /// A command topic with a payload it doesn't take.
    Payload(String),
}

/// What a command did, for the log and `<base>/result`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// Done (or started).
    pub ok: bool,
    /// What happened, in the window's words.
    pub text: String,
    /// Start pairing the first device found: `Some(None)` through any
    /// node, `Some(Some(serial))` through that one.
    pub auto_pair: Option<Option<String>>,
    /// The device forgotten (its address), to clear from Home Assistant.
    pub forgotten: Option<String>,
}

/// What commands act on: the service ([`Shared`]), or a fake in tests.
/// Each returns the window's words for what happened, or its refusal.
pub trait Actions {
    /// `POST /api/v1/nodes/<serial>/bluetooth`.
    ///
    /// # Errors
    /// The window's refusal.
    fn node_bluetooth(&self, serial: &str, on: bool) -> Result<String, String>;
    /// `POST /api/v1/nodes/<serial>/restart` and `/identify`.
    ///
    /// # Errors
    /// The window's refusal.
    fn node_action(&self, serial: &str, action: u8) -> Result<String, String>;
    /// `POST /api/v1/devices/<address>/reconnect`.
    ///
    /// # Errors
    /// The window's refusal.
    fn reconnect(&self, address: &str) -> Result<String, String>;
    /// `POST /api/v1/devices/<address>/reconnect-bluetooth`.
    ///
    /// # Errors
    /// The window's refusal.
    fn reconnect_bluetooth(&self, address: &str) -> Result<String, String>;
    /// `POST /api/v1/devices/<address>/forget`.
    ///
    /// # Errors
    /// The window's refusal.
    fn forget(&self, address: &str) -> Result<String, String>;
    /// `POST /api/v1/devices/<address>/identify`.
    ///
    /// # Errors
    /// The window's refusal.
    fn identify_device(&self, address: &str) -> Result<String, String>;
    /// `POST /api/v1/devices/<address>/disconnect-bluetooth`.
    ///
    /// # Errors
    /// The window's refusal.
    fn disconnect_bluetooth(&self, address: &str) -> Result<String, String>;
    /// `POST /api/v1/scan`, on one node or all.
    ///
    /// # Errors
    /// The window's refusal.
    fn start_scan(&self, node: Option<&str>) -> Result<String, String>;
    /// `DELETE /api/v1/scan`.
    ///
    /// # Errors
    /// The window's refusal.
    fn stop_scan(&self) -> Result<String, String>;
    /// `POST /api/v1/pair`.
    ///
    /// # Errors
    /// The window's refusal.
    fn pair(&self, address: &str, node: Option<&str>) -> Result<String, String>;
    /// `PATCH /api/v1/devices/<address>` with `patch`.
    ///
    /// # Errors
    /// The window's refusal.
    fn patch_device(&self, address: &str, patch: &Value) -> Result<String, String>;
}

// =============================================================================
// Public API
// =============================================================================

/// The command in a message on `topic`.
///
/// # Errors
/// [`NotCommand`] says why it isn't one.
pub fn parse(
    topics: &Topics,
    topic: &str,
    payload: &[u8],
    retained: bool,
) -> Result<Command, NotCommand> {
    let rest = topic
        .strip_prefix(topics.base())
        .and_then(|r| r.strip_prefix('/'))
        .ok_or(NotCommand::Topic)?;
    let levels: Vec<&str> = rest.split('/').collect();
    let kind = match levels.as_slice() {
        ["node", serial, "bluetooth", "set"] if valid_id(serial) => Kind::Bluetooth(serial),
        ["node", serial, "command"] if valid_id(serial) => Kind::Node(serial),
        ["device", id, "command"] if valid_id(id) => Kind::Device(id),
        ["device", id, "player", "set"] if valid_id(id) => Kind::Player(id),
        ["device", id, "plays_on", "set"] if valid_id(id) => Kind::PlaysOn(id),
        ["pairing", "command"] => Kind::Pairing,
        _ => return Err(NotCommand::Topic),
    };
    if retained {
        return Err(NotCommand::Retained);
    }
    // A select sends its choice as it shows it: names keep their case.
    if let Kind::Player(id) | Kind::PlaysOn(id) = kind {
        let choice = std::str::from_utf8(payload)
            .ok()
            .filter(|_| payload.len() <= MAX_CHOICE)
            .map(str::trim)
            .filter(|c| !c.is_empty() && !c.chars().any(char::is_control))
            .ok_or_else(|| {
                NotCommand::Payload(
                    String::from_utf8_lossy(&payload[..payload.len().min(MAX_CHOICE)]).into_owned(),
                )
            })?
            .to_owned();
        let id = id.to_owned();
        return Ok(if matches!(kind, Kind::Player(_)) {
            Command::SetPlayer { id, choice }
        } else {
            Command::SetPlaysOn { id, choice }
        });
    }
    let word = std::str::from_utf8(payload)
        .ok()
        .filter(|_| payload.len() <= MAX_PAYLOAD)
        .map(|w| w.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let bad = || {
        NotCommand::Payload(
            String::from_utf8_lossy(&payload[..payload.len().min(MAX_PAYLOAD)]).into_owned(),
        )
    };
    Ok(match (kind, word.as_str()) {
        (Kind::Bluetooth(serial), "on" | "off") => Command::NodeBluetooth {
            serial: serial.to_owned(),
            on: word == "on",
        },
        (Kind::Node(serial), "restart") => Command::NodeRestart(serial.to_owned()),
        (Kind::Node(serial), "identify") => Command::NodeIdentify(serial.to_owned()),
        (Kind::Node(serial), "pair") => Command::NodePair(serial.to_owned()),
        (Kind::Device(id), "reconnect") => Command::Reconnect(id.to_owned()),
        (Kind::Device(id), "reconnect_bluetooth") => Command::ReconnectBluetooth(id.to_owned()),
        (Kind::Device(id), "disconnect_bluetooth") => Command::DisconnectBluetooth(id.to_owned()),
        (Kind::Device(id), "forget") => Command::Forget(id.to_owned()),
        (Kind::Device(id), "identify") => Command::IdentifyDevice(id.to_owned()),
        (Kind::Pairing, "start") => Command::PairStart,
        (Kind::Pairing, "stop") => Command::PairStop,
        _ => return Err(bad()),
    })
}

/// Runs `command` on `actions`, finding the node or device in `snap`, and
/// logs it with `origin` (the topic and broker it came from).
pub fn run(command: &Command, snap: &Snapshot, actions: &dyn Actions, origin: &str) -> Outcome {
    let node = |serial: &str| {
        snap.node(serial)
            .map(|n| n.room.clone())
            .ok_or_else(|| format!("No node {serial}"))
    };
    let device = |id: &str| {
        snap.device(id)
            .map(|d| (d.address.clone(), d.name.clone()))
            .ok_or_else(|| "No such device".to_owned())
    };
    let mut auto_pair = None;
    let mut forgotten = None;
    let (what, result): (String, Result<String, String>) = match command {
        Command::NodeBluetooth { serial, on } => {
            let state = if *on { "on" } else { "off" };
            match node(serial) {
                Ok(room) => (
                    format!("Bluetooth {state} on the {room} node"),
                    actions.node_bluetooth(serial, *on),
                ),
                Err(e) => (format!("Bluetooth {state} on node {serial}"), Err(e)),
            }
        }
        Command::NodeRestart(serial) | Command::NodeIdentify(serial) => {
            let (verb, action) = if matches!(command, Command::NodeRestart(_)) {
                ("restart", setting::RESTART)
            } else {
                ("identify", setting::IDENTIFY)
            };
            match node(serial) {
                Ok(room) => (
                    format!("{verb} the {room} node"),
                    actions.node_action(serial, action),
                ),
                Err(e) => (format!("{verb} node {serial}"), Err(e)),
            }
        }
        Command::NodePair(serial) => match node(serial) {
            Ok(room) => {
                let result = actions.start_scan(Some(serial));
                if result.is_ok() {
                    auto_pair = Some(Some(serial.clone()));
                }
                (format!("pair a device in the {room} room"), result)
            }
            Err(e) => (format!("pair a device on node {serial}"), Err(e)),
        },
        Command::Reconnect(id)
        | Command::ReconnectBluetooth(id)
        | Command::DisconnectBluetooth(id)
        | Command::IdentifyDevice(id)
        | Command::Forget(id) => {
            let verb = match command {
                Command::Reconnect(_) => "reconnect",
                Command::ReconnectBluetooth(_) => "reconnect Bluetooth of",
                Command::DisconnectBluetooth(_) => "disconnect Bluetooth of",
                Command::IdentifyDevice(_) => "identify",
                _ => "forget",
            };
            match device(id) {
                Ok((address, name)) => {
                    let result = match command {
                        Command::Reconnect(_) => actions.reconnect(&address),
                        Command::ReconnectBluetooth(_) => actions.reconnect_bluetooth(&address),
                        Command::DisconnectBluetooth(_) => actions.disconnect_bluetooth(&address),
                        Command::IdentifyDevice(_) => actions.identify_device(&address),
                        _ => {
                            let result = actions.forget(&address);
                            if result.is_ok() {
                                forgotten = Some(address.clone());
                            }
                            result
                        }
                    };
                    (format!("{verb} {name}"), result)
                }
                Err(e) => (format!("{verb} device {id}"), Err(e)),
            }
        }
        Command::SetPlayer { id, choice } | Command::SetPlaysOn { id, choice } => {
            let player = matches!(command, Command::SetPlayer { .. });
            let what = if player { "Player" } else { "Plays on" };
            match device(id) {
                Ok((address, name)) => {
                    let patch = if player {
                        super::snapshot::PLAYER_CHOICES
                            .iter()
                            .position(|c| c.eq_ignore_ascii_case(choice))
                            .map(|i| {
                                let value = if i == 0 {
                                    "auto"
                                } else {
                                    super::snapshot::PLAYER_CHOICES[i]
                                };
                                serde_json::json!({ "player": value })
                            })
                            .ok_or_else(|| format!("{choice} isn't a player: Auto or 1 to 8"))
                    } else {
                        snap.plays_on_setting(choice)
                            .map(|computer| serde_json::json!({ "computer": computer }))
                            .ok_or_else(|| format!("No computer called {choice}"))
                    };
                    let result = patch.and_then(|p| actions.patch_device(&address, &p));
                    (format!("set {what} of {name} to {choice}"), result)
                }
                Err(e) => (format!("set {what} of device {id}"), Err(e)),
            }
        }
        Command::PairStart => {
            let result = actions.start_scan(None);
            if result.is_ok() {
                auto_pair = Some(None);
            }
            ("pair a device in any room".into(), result)
        }
        Command::PairStop => ("stop pairing".into(), actions.stop_scan()),
    };
    match &result {
        Ok(_) => info!("mqtt: {what}, asked by {origin}"),
        Err(why) => warn!("mqtt: didn't {what}, asked by {origin}: {why}"),
    }
    let ok = result.is_ok();
    Outcome {
        ok,
        text: result.unwrap_or_else(|e| e),
        auto_pair,
        forgotten,
    }
}

// =============================================================================
// The service's actions
// =============================================================================

impl Actions for Shared {
    fn node_bluetooth(&self, serial: &str, on: bool) -> Result<String, String> {
        if let Some(id) = node_elsewhere(self, serial) {
            let body = serde_json::json!({ "enabled": on }).to_string();
            return pass_on(
                self,
                &id,
                &format!("/api/v1/nodes/{serial}/bluetooth"),
                body.as_bytes(),
            )
            .map(|()| format!("Bluetooth {}", if on { "on" } else { "off" }));
        }
        // As `Window::set_node_bluetooth`: refused for a node that can't
        // turn it off; the wish is saved, then sent now or at connect.
        if !on && self.model().bluetooth_supported(serial) == Some(false) {
            return Err("Needs node firmware 0.9.2 — update it from the Firmware page".into());
        }
        {
            let mut config = self.config();
            let mut next = config.clone();
            next.set_node_bluetooth(serial, on);
            if let Some(path) = &self.config_path {
                next.save(path)
                    .map_err(|e| format!("couldn't save the settings: {e}"))?;
            }
            *config = next;
        }
        let sent = self.send_bluetooth(serial, on);
        Ok(format!(
            "Bluetooth {}{}",
            if on { "on" } else { "off" },
            if sent { "" } else { " when the node connects" }
        ))
    }

    fn node_action(&self, serial: &str, action: u8) -> Result<String, String> {
        if let Some(id) = node_elsewhere(self, serial) {
            let what = if action == setting::RESTART {
                "restart"
            } else {
                "identify"
            };
            pass_on(self, &id, &format!("/api/v1/nodes/{serial}/{what}"), b"{}")?;
        } else {
            Shared::node_action(self, serial, action, None).map_err(refusal)?;
        }
        Ok(if action == setting::RESTART {
            "Restarting".into()
        } else {
            "Blinking".into()
        })
    }

    fn reconnect(&self, address: &str) -> Result<String, String> {
        Shared::reconnect(self, address).map_err(refusal)?;
        Ok("Reconnecting".into())
    }

    fn reconnect_bluetooth(&self, address: &str) -> Result<String, String> {
        if let Some(id) = held_elsewhere(self, address) {
            pass_on(
                self,
                &id,
                &format!("/api/v1/devices/{address}/reconnect-bluetooth"),
                b"{}",
            )?;
            return Ok("Reconnecting".into());
        }
        Shared::reconnect_bluetooth(self, address).map_err(refusal)?;
        Ok("Reconnecting".into())
    }

    fn disconnect_bluetooth(&self, address: &str) -> Result<String, String> {
        if let Some(id) = held_elsewhere(self, address) {
            pass_on(
                self,
                &id,
                &format!("/api/v1/devices/{address}/disconnect-bluetooth"),
                b"{}",
            )?;
        } else {
            Shared::disconnect_bluetooth(self, address).map_err(refusal)?;
        }
        Ok("Disconnecting".into())
    }

    fn identify_device(&self, address: &str) -> Result<String, String> {
        // As Reconnect Bluetooth: a device connected through another
        // server's node is identified there.
        if let Some(id) = held_elsewhere(self, address) {
            pass_on(
                self,
                &id,
                &format!("/api/v1/devices/{address}/identify"),
                b"{}",
            )?;
            return Ok("Rumbling".into());
        }
        Shared::identify_device(self, address).map_err(refusal)?;
        Ok("Rumbling".into())
    }

    fn forget(&self, address: &str) -> Result<String, String> {
        let bytes = pairing::parse(Some(address)).ok_or("No such device")?;
        let done = self.forget_device(bytes, false);
        Ok(format!(
            "Forgotten: removed from {} node(s) now, {} when they connect",
            done["nodes_now"], done["nodes_later"]
        ))
    }

    fn start_scan(&self, node: Option<&str>) -> Result<String, String> {
        let nodes = node.map(|n| vec![n.to_owned()]);
        let started = Shared::start_scan(self, nodes, None).map_err(refusal)?;
        Ok(format!(
            "Looking for devices for {} s; the first in pairing mode is paired",
            started["seconds"]
        ))
    }

    fn stop_scan(&self) -> Result<String, String> {
        let stopped: Value = Shared::stop_scan(self);
        let _ = stopped;
        Ok("Stopped looking".into())
    }

    fn patch_device(&self, address: &str, patch: &Value) -> Result<String, String> {
        Shared::patch_device(self, address, patch, "mqtt")
            .map(|_| "Changed".to_owned())
            .map_err(|(_, why)| why)
    }

    fn pair(&self, address: &str, node: Option<&str>) -> Result<String, String> {
        let bytes = pairing::parse(Some(address)).ok_or("Not a Bluetooth address")?;
        let started = Shared::start_pair(self, bytes, node).map_err(refusal)?;
        Ok(format!(
            "Pairing through node {}",
            started["node"].as_str().unwrap_or("?")
        ))
    }
}

// =============================================================================
// Helpers
// =============================================================================

enum Kind<'a> {
    Bluetooth(&'a str),
    Node(&'a str),
    Device(&'a str),
    Player(&'a str),
    PlaysOn(&'a str),
    Pairing,
}

fn refusal(refused: Refused) -> String {
    refused.text
}

/// The other server of the cluster holding node `serial`, when this one
/// doesn't (commands from Home Assistant reach every node, as one server
/// connects for the cluster).
fn node_elsewhere(shared: &Shared, serial: &str) -> Option<String> {
    let here = shared
        .model()
        .nodes
        .iter()
        .any(|n| n.serial == serial && n.plugged_in);
    if here {
        None
    } else {
        shared.computers().holder_of_node(serial)
    }
}

/// The server whose node holds `address`, when it isn't connected through
/// one of this computer's own nodes (a link from another computer isn't).
fn held_elsewhere(shared: &Shared, address: &str) -> Option<String> {
    let here = shared.model().devices.iter().any(|d| {
        d.address == address
            && d.connected
            && !d
                .node
                .as_deref()
                .is_some_and(crate::computers::is_computer_id)
    });
    if here {
        None
    } else {
        shared.computers().holder_of_device(address)
    }
}

/// Passes a command on to server `id` as its window takes it.
fn pass_on(shared: &Shared, id: &str, path: &str, body: &[u8]) -> Result<(), String> {
    let (status, answer) = shared.computers().forward_request(id, "POST", path, body)?;
    if status < 300 {
        return Ok(());
    }
    let why = serde_json::from_slice::<Value>(&answer)
        .ok()
        .and_then(|v| v["error"].as_str().map(str::to_owned))
        .unwrap_or_else(|| format!("the other server answered {status}"));
    Err(why)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
pub(crate) mod tests {
    use std::sync::Mutex;

    use super::super::settings::MqttSettings;
    use super::super::snapshot::tests::{key, state};
    use super::*;
    use serde_json::json;

    /// Records each call; refuses what's in `refuse`.
    #[derive(Default)]
    pub(crate) struct Fake {
        pub calls: Mutex<Vec<String>>,
        pub refuse: Vec<&'static str>,
    }

    impl Fake {
        fn call(&self, what: String) -> Result<String, String> {
            let refused = self.refuse.iter().any(|r| what.starts_with(r));
            self.calls.lock().unwrap().push(what);
            if refused {
                Err("refused".into())
            } else {
                Ok("done".into())
            }
        }

        pub(crate) fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Actions for Fake {
        fn node_bluetooth(&self, serial: &str, on: bool) -> Result<String, String> {
            self.call(format!("bluetooth {serial} {on}"))
        }
        fn node_action(&self, serial: &str, action: u8) -> Result<String, String> {
            self.call(format!("action {serial} {action:#x}"))
        }
        fn reconnect(&self, address: &str) -> Result<String, String> {
            self.call(format!("reconnect {address}"))
        }
        fn reconnect_bluetooth(&self, address: &str) -> Result<String, String> {
            self.call(format!("reconnect_bluetooth {address}"))
        }
        fn disconnect_bluetooth(&self, address: &str) -> Result<String, String> {
            self.call(format!("disconnect_bluetooth {address}"))
        }
        fn forget(&self, address: &str) -> Result<String, String> {
            self.call(format!("forget {address}"))
        }
        fn identify_device(&self, address: &str) -> Result<String, String> {
            self.call(format!("identify {address}"))
        }
        fn start_scan(&self, node: Option<&str>) -> Result<String, String> {
            self.call(format!("scan {node:?}"))
        }
        fn stop_scan(&self) -> Result<String, String> {
            self.call("stop".into())
        }
        fn pair(&self, address: &str, node: Option<&str>) -> Result<String, String> {
            self.call(format!("pair {address} {node:?}"))
        }
        fn patch_device(&self, address: &str, patch: &Value) -> Result<String, String> {
            self.call(format!("patch {address} {patch}"))
        }
    }

    fn topics() -> Topics {
        Topics::new(&MqttSettings::default())
    }

    #[test]
    fn commands_are_parsed_from_topic_and_payload() {
        let t = topics();
        let id = key().device_id("4C:B9:9B:11:2A:01");
        let p = |topic: &str, payload: &str| parse(&t, topic, payload.as_bytes(), false);
        assert_eq!(
            p("blueteeth/node/N1/bluetooth/set", "ON"),
            Ok(Command::NodeBluetooth {
                serial: "N1".into(),
                on: true
            })
        );
        assert_eq!(
            p("blueteeth/node/N1/bluetooth/set", " off\n"),
            Ok(Command::NodeBluetooth {
                serial: "N1".into(),
                on: false
            })
        );
        assert_eq!(
            p("blueteeth/node/N1/command", "restart"),
            Ok(Command::NodeRestart("N1".into()))
        );
        assert_eq!(
            p("blueteeth/node/N1/command", "identify"),
            Ok(Command::NodeIdentify("N1".into()))
        );
        assert_eq!(
            p("blueteeth/node/N1/command", "pair"),
            Ok(Command::NodePair("N1".into()))
        );
        let dev = format!("blueteeth/device/{id}/command");
        assert_eq!(p(&dev, "reconnect"), Ok(Command::Reconnect(id.clone())));
        assert_eq!(
            p(&dev, "reconnect_bluetooth"),
            Ok(Command::ReconnectBluetooth(id.clone()))
        );
        assert_eq!(p(&dev, "FORGET"), Ok(Command::Forget(id.clone())));
        assert_eq!(p(&dev, "identify"), Ok(Command::IdentifyDevice(id.clone())));
        assert_eq!(
            p("blueteeth/pairing/command", "start"),
            Ok(Command::PairStart)
        );
        assert_eq!(
            p("blueteeth/pairing/command", "stop"),
            Ok(Command::PairStop)
        );

        // Not commands.
        assert_eq!(p("blueteeth/node/N1/state", "x"), Err(NotCommand::Topic));
        assert_eq!(p("other/pairing/command", "start"), Err(NotCommand::Topic));
        assert_eq!(
            p("blueteeth/node/../command", "restart"),
            Err(NotCommand::Topic)
        );
        // A switch's ON can't forget or restart: those need their own word.
        assert!(matches!(p(&dev, "ON"), Err(NotCommand::Payload(_))));
        assert!(matches!(
            p("blueteeth/node/N1/command", "ON"),
            Err(NotCommand::Payload(_))
        ));
        assert!(matches!(
            p("blueteeth/node/N1/command", &"restart".repeat(20)),
            Err(NotCommand::Payload(_))
        ));
        // Retained commands never run.
        assert_eq!(parse(&t, &dev, b"forget", true), Err(NotCommand::Retained));
    }

    #[test]
    fn commands_go_to_the_right_handler_with_the_address() {
        let snap = Snapshot::from_state(&state(), &key());
        let id = key().device_id("4C:B9:9B:11:2A:01");
        let fake = Fake::default();
        let go = |c: Command| run(&c, &snap, &fake, "test");
        assert!(
            go(Command::NodeBluetooth {
                serial: "N1".into(),
                on: false
            })
            .ok
        );
        assert!(go(Command::NodeRestart("N1".into())).ok);
        assert!(go(Command::NodeIdentify("N2".into())).ok);
        let pair_here = go(Command::NodePair("N1".into()));
        assert_eq!(pair_here.auto_pair, Some(Some("N1".into())));
        assert!(go(Command::Reconnect(id.clone())).ok);
        assert!(go(Command::ReconnectBluetooth(id.clone())).ok);
        assert!(go(Command::DisconnectBluetooth(id.clone())).ok);
        assert!(go(Command::IdentifyDevice(id.clone())).ok);
        let forgot = go(Command::Forget(id.clone()));
        assert_eq!(forgot.forgotten.as_deref(), Some("4C:B9:9B:11:2A:01"));
        assert_eq!(go(Command::PairStart).auto_pair, Some(None));
        assert!(go(Command::PairStop).ok);
        assert_eq!(
            fake.calls(),
            vec![
                "bluetooth N1 false",
                "action N1 0x81",
                "action N2 0x80",
                "scan Some(\"N1\")",
                "reconnect 4C:B9:9B:11:2A:01",
                "reconnect_bluetooth 4C:B9:9B:11:2A:01",
                "disconnect_bluetooth 4C:B9:9B:11:2A:01",
                "identify 4C:B9:9B:11:2A:01",
                "forget 4C:B9:9B:11:2A:01",
                "scan None",
                "stop",
            ]
        );
        // Unknown nodes and devices reach no handler.
        let unknown = go(Command::NodeRestart("NOPE".into()));
        assert!(!unknown.ok);
        assert_eq!(unknown.text, "No node NOPE");
        assert!(!go(Command::Forget("0000".into())).ok);
        // Another computer's link isn't a node to restart.
        assert!(!go(Command::NodeRestart("RC0011223344556677".into())).ok);
        assert_eq!(fake.calls().len(), 11);
    }

    #[test]
    fn player_and_plays_on_are_set_from_their_selects() {
        let t = topics();
        let id = key().device_id("4C:B9:9B:11:2A:01");
        let p = |topic: String, payload: &str| parse(&t, &topic, payload.as_bytes(), false);
        assert_eq!(
            p(format!("blueteeth/device/{id}/player/set"), "3"),
            Ok(Command::SetPlayer {
                id: id.clone(),
                choice: "3".into()
            })
        );
        assert_eq!(
            p(format!("blueteeth/device/{id}/plays_on/set"), "DESK-PC\n"),
            Ok(Command::SetPlaysOn {
                id: id.clone(),
                choice: "DESK-PC".into()
            })
        );
        assert_eq!(
            parse(&t, &format!("blueteeth/device/{id}/player/set"), b"3", true),
            Err(NotCommand::Retained)
        );

        let mut st = state();
        st["computers"]["joined"] = json!([{ "id": "RC0011223344556677", "name": "DESK-PC" }]);
        let snap = Snapshot::from_state(&st, &key());
        assert_eq!(
            snap.plays_on_choices(),
            ["Default (GAMING-PC)", "GAMING-PC", "DESK-PC"]
        );
        let fake = Fake::default();
        let set = |player: bool, choice: &str| {
            let c = if player {
                Command::SetPlayer {
                    id: id.clone(),
                    choice: choice.into(),
                }
            } else {
                Command::SetPlaysOn {
                    id: id.clone(),
                    choice: choice.into(),
                }
            };
            run(&c, &snap, &fake, "test")
        };
        assert!(set(true, "Auto").ok);
        assert!(set(true, "4").ok);
        assert!(!set(true, "9").ok);
        assert!(set(false, "DESK-PC").ok);
        assert!(set(false, "GAMING-PC").ok);
        assert!(set(false, "Default (GAMING-PC)").ok);
        assert!(!set(false, "NOWHERE").ok);
        assert_eq!(
            fake.calls(),
            vec![
                r#"patch 4C:B9:9B:11:2A:01 {"player":"auto"}"#,
                r#"patch 4C:B9:9B:11:2A:01 {"player":"4"}"#,
                r#"patch 4C:B9:9B:11:2A:01 {"computer":"RC0011223344556677"}"#,
                r#"patch 4C:B9:9B:11:2A:01 {"computer":"this"}"#,
                r#"patch 4C:B9:9B:11:2A:01 {"computer":"default"}"#,
            ]
        );
    }

    #[test]
    fn refusals_are_passed_on_and_start_nothing() {
        let snap = Snapshot::from_state(&state(), &key());
        let fake = Fake {
            refuse: vec!["scan", "forget"],
            ..Fake::default()
        };
        let started = run(&Command::PairStart, &snap, &fake, "test");
        assert!(!started.ok && started.auto_pair.is_none());
        assert_eq!(started.text, "refused");
        let id = key().device_id("4C:B9:9B:11:2A:01");
        let forgot = run(&Command::Forget(id), &snap, &fake, "test");
        assert!(!forgot.ok && forgot.forgotten.is_none());
    }
}
