//! What the service reports, as the tray sees it.
//!
//! The JSON shape is the service's `GET /api/v1/status` reply (draft; see the
//! tray README). Unknown fields are ignored, so the service can add more.

// =============================================================================
// Imports
// =============================================================================

use serde::Deserialize;

use crate::programs::Watch;

// =============================================================================
// Constants
// =============================================================================

/// Port of the service's local web page and API, on 127.0.0.1.
pub const DEFAULT_PORT: u16 = 47_800;

/// Path of the status API.
pub const STATUS_PATH: &str = "/api/v1/status";

// =============================================================================
// Types
// =============================================================================

/// One node (Pico) the service knows about.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Node {
    /// The board's unique ID, as on its USB serial number.
    pub serial: String,
    /// The name the owner gave it, such as a room.
    pub name: String,
    /// Whether it is connected now (USB or Wi-Fi).
    pub plugged_in: bool,
}

/// One paired Bluetooth device.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Device {
    /// Its Bluetooth address (none from a service up to 0.5.0).
    #[serde(default)]
    pub address: String,
    /// The device's name.
    pub name: String,
    /// Serial of the node it is connected through, or none when it isn't
    /// connected.
    pub node: Option<String>,
    /// The other computer it plays on, or none when it plays on this one.
    #[serde(default)]
    pub plays_on: Option<String>,
    /// Whether this computer may have it play here instead.
    #[serde(default)]
    pub can_steal: bool,
}

/// Whether devices play on this PC, and whether that can be changed here.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Playing {
    /// This PC's id in the cluster.
    pub server: String,
    /// Whether it is set to play no devices.
    pub disabled: bool,
    /// Why it can't be changed here, if it can't.
    pub fixed: Option<String>,
}

/// A quick switch: it moves its devices to the next computer.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Quick {
    /// Its id.
    pub id: String,
    /// The owner's name for it.
    pub name: String,
}

/// A question an automation asks on this PC.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Ask {
    /// Its id, for the answer.
    pub id: String,
    /// The automation's name.
    pub title: String,
    /// What happened, and what it would do.
    pub text: String,
    /// How many seconds are left to answer.
    pub left_s: u32,
    /// Whether it's done when nobody answers.
    #[serde(default)]
    pub does_it: bool,
}

/// Something an automation tells on this PC.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Tell {
    /// Its id: shown once.
    pub id: String,
    /// The first line.
    pub title: String,
    /// The second.
    pub text: String,
}

/// The service's status reply.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Status {
    /// Every node the service knows, in the service's order.
    pub nodes: Vec<Node>,
    /// Every paired device, in the service's order.
    pub devices: Vec<Device>,
    /// This PC's role in the cluster, as the full state's `service.role`
    /// has it (`client`, …; none from a service that doesn't say).
    #[serde(default)]
    pub role: Option<String>,
    /// Whether this account only sees and moves devices, as it isn't an
    /// administrator's (never from a service up to 0.9.4).
    #[serde(default)]
    pub limited: bool,
    /// Whether devices play here (none from a service up to 0.8.0).
    #[serde(default)]
    pub playing: Option<Playing>,
    /// The quick switches that can be run from here (none from a service up
    /// to 0.8.0).
    #[serde(default)]
    pub quick: Vec<Quick>,
    /// What to look for among the programs here (none from a service up to
    /// 0.8.0).
    #[serde(default)]
    pub watch: Option<Watch>,
    /// The automations' questions for this PC now.
    #[serde(default)]
    pub asks: Vec<Ask>,
    /// What they tell on this PC now.
    #[serde(default)]
    pub tells: Vec<Tell>,
}

/// What the tray knows about the service.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)] // there is only ever one
pub enum ServiceState {
    /// Not asked yet (the first moments after the tray starts).
    Checking,
    /// The service didn't answer.
    Unreachable,
    /// The service answered with this status.
    Running(Status),
}

// =============================================================================
// Public API
// =============================================================================

impl Status {
    /// Whether this PC is a client of a cluster, which changes nothing.
    #[must_use]
    pub fn is_client(&self) -> bool {
        self.role.as_deref() == Some("client")
    }

    /// How many devices are connected through a node.
    #[must_use]
    pub fn connected_count(&self) -> usize {
        self.devices.iter().filter(|d| d.node.is_some()).count()
    }

    /// How many nodes are connected (USB or Wi-Fi).
    #[must_use]
    pub fn plugged_in_count(&self) -> usize {
        self.nodes.iter().filter(|n| n.plugged_in).count()
    }

    /// How many devices are connected through the node with this serial.
    #[must_use]
    pub fn devices_on(&self, serial: &str) -> usize {
        self.devices
            .iter()
            .filter(|d| d.node.as_deref() == Some(serial))
            .count()
    }

    /// The name of the node with this serial, if the service listed it.
    #[must_use]
    pub fn node_name(&self, serial: &str) -> Option<&str> {
        self.nodes
            .iter()
            .find(|n| n.serial == serial)
            .map(|n| n.name.as_str())
    }

    /// Made-up status for trying the tray before the service exists
    /// (`--demo`). The tray labels it as demo data wherever it shows.
    #[must_use]
    pub fn demo() -> Self {
        let node = |serial: &str, name: &str, plugged_in| Node {
            serial: serial.to_owned(),
            name: name.to_owned(),
            plugged_in,
        };
        let device = |name: &str, node: Option<&str>, plays_on: Option<&str>| Device {
            address: "28:CD:C1:00:00:A1".to_owned(),
            name: name.to_owned(),
            node: node.map(str::to_owned),
            plays_on: plays_on.map(str::to_owned),
            can_steal: plays_on.is_some(),
        };
        Self {
            nodes: vec![
                node("2307530000006681", "Node A", true),
                node("D04C810000004002", "Node B", false),
            ],
            devices: vec![
                device(
                    "Xbox Wireless Controller",
                    Some("2307530000006681"),
                    Some("DESK-PC"),
                ),
                device("MX Master 3", Some("2307530000006681"), None),
                device("TH80 keyboard", None, None),
            ],
            role: None,
            limited: false,
            quick: Vec::new(),
            watch: None,
            asks: Vec::new(),
            tells: Vec::new(),
            playing: Some(Playing {
                server: "RC00000000000000".to_owned(),
                disabled: false,
                fixed: None,
            }),
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    #[test]
    fn parses_service_json_and_ignores_unknown_fields() {
        let json = r#"{
            "nodes": [{"serial": "S1", "name": "Den", "plugged_in": true, "firmware": "0.4"}],
            "devices": [{"name": "Pad", "node": "S1"}, {"name": "Keys", "node": null}],
            "version": 1
        }"#;
        let status: Status = serde_json::from_str(json).unwrap();
        assert_eq!(status.nodes.len(), 1);
        assert_eq!(status.connected_count(), 1);
        assert_eq!(status.devices_on("S1"), 1);
        assert_eq!(status.node_name("S1"), Some("Den"));
        assert_eq!(status.node_name("S2"), None);
        // An older service says nothing of where a device plays.
        assert!(!status.devices[0].can_steal);
        assert_eq!(status.devices[0].plays_on, None);
    }

    #[test]
    fn demo_has_a_mix_of_states() {
        let demo = Status::demo();
        assert_eq!(demo.plugged_in_count(), 1);
        assert_eq!(demo.connected_count(), 2);
    }
}
