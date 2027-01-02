//! The consoles, TVs and PCs that nodes play on as controllers: the owner's
//! name for each, what it is, and its nodes. Several nodes connected to one
//! console over Bluetooth, each a player, are one console this way.
//!
//! A device still plays on a node (`node:<serial>`, `crate::console`); this
//! only says what is at its other end. A node in none of these is a console
//! of its own, named after the node.
//!
//! One console can be reached both ways: a Switch has a node in its dock by
//! USB, and others by Bluetooth for when it's out of it. Then `nodes` are the
//! Bluetooth ones, each a player, and `usb` those plugged in. A device's
//! setting names its player; which node it plays through is chosen as it goes
//! (`crate::web::console_ways`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::settings::{few, merged, problem, Config, SettingsError};

/// The most there can be.
pub const MAX_CONSOLES: usize = 32;
/// The most nodes of one: a Switch takes 8 controllers.
const MAX_NODES: usize = 8;
/// The most that are plugged into one that is reached by Bluetooth too.
const MAX_USB: usize = 4;
/// The longest name, in characters.
const MAX_NAME: usize = 40;
/// What [`ConsoleName::kind`] can be.
const KINDS: [&str; 5] = ["switch", "switch2", "tv", "pc", "other"];

/// One of them, keyed by its id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConsoleName {
    /// The owner's name for it.
    pub name: String,
    /// What it is, as the owner says: one of [`KINDS`].
    pub kind: String,
    /// The serials of its nodes, first player first.
    pub nodes: Vec<String>,
    /// The serials of those plugged into it, if `nodes` reach it by Bluetooth.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub usb: Vec<String>,
    /// Of the two ways, Bluetooth goes first.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub bluetooth_first: bool,
}

impl Default for ConsoleName {
    fn default() -> Self {
        Self {
            name: String::new(),
            kind: "other".into(),
            nodes: Vec::new(),
            usb: Vec::new(),
            bluetooth_first: false,
        }
    }
}

impl ConsoleName {
    fn checked(mut self) -> Result<Self, SettingsError> {
        self.name = self.name.trim().to_owned();
        let length = self.name.chars().count();
        if length == 0 || length > MAX_NAME || self.name.chars().any(char::is_control) {
            return Err(problem("name", "must be 1 to 40 characters"));
        }
        if !KINDS.contains(&self.kind.as_str()) {
            return Err(problem("kind", "isn't a kind of console"));
        }
        few("nodes", &self.nodes, 1, MAX_NODES)?;
        few("usb", &self.usb, 0, MAX_USB)?;
        let all: Vec<&String> = self.all().collect();
        if (1..all.len()).any(|i| all[..i].contains(&all[i])) {
            return Err(problem("nodes", "has a node twice"));
        }
        Ok(self)
    }

    /// All its nodes, however they reach it.
    pub fn all(&self) -> impl Iterator<Item = &String> {
        self.nodes.iter().chain(&self.usb)
    }
}

impl Config {
    /// Changes the console with this `id`, or adds it. Its nodes leave any
    /// other, which goes once it has none.
    ///
    /// # Errors
    /// [`SettingsError`]: the first thing in it that isn't allowed.
    pub fn patch_console_name(&mut self, id: &str, patch: &Value) -> Result<(), SettingsError> {
        let current = self.console_names.get(id).cloned().unwrap_or_default();
        let next: ConsoleName = merged(&current, patch)?;
        let next = next.checked()?;
        self.console_names.remove(id);
        for serial in next.all() {
            self.leave_console(serial);
        }
        self.deal_players(&next);
        // Players whose Bluetooth node is taken off go on by the other way.
        if !current.usb.is_empty() {
            let gone = current
                .nodes
                .iter()
                .filter(|n| !next.all().any(|m| m == *n));
            let gone: Vec<String> = gone.map(|n| format!("node:{n}")).collect();
            for device in self.devices.values_mut() {
                if gone.contains(&device.computer) {
                    device.computer = format!("node:{}", next.nodes[0]);
                }
            }
        }
        self.console_names.insert(id.to_owned(), next);
        Ok(())
    }

    /// Takes the node out of its console; whether it was in one.
    pub(crate) fn leave_console(&mut self, serial: &str) -> bool {
        let mut left = false;
        self.console_names.retain(|_, console| {
            let before = console.nodes.len();
            console.nodes.retain(|one| one != serial);
            left |= console.nodes.len() != before;
            let before = console.usb.len();
            console.usb.retain(|one| one != serial);
            left |= console.usb.len() != before;
            if console.nodes.is_empty() {
                // By USB only, now.
                console.nodes = std::mem::take(&mut console.usb);
            }
            !console.nodes.is_empty()
        });
        left
    }

    /// Devices set to play through a node plugged into `console` become its
    /// players, and quick switches follow.
    fn deal_players(&mut self, console: &ConsoleName) {
        let places = |serials: &[&String]| -> Vec<String> {
            serials.iter().map(|s| format!("node:{s}")).collect()
        };
        let usb = places(&console.usb.iter().collect::<Vec<_>>());
        // A node that passes one device on takes no other.
        let open = console.nodes.iter();
        let open: Vec<&String> = open.filter(|n| !self.pads.contains_key(*n)).collect();
        let open = places(&open);
        if usb.is_empty() || open.is_empty() {
            return;
        }
        let taken = |place: &String| self.devices.values().any(|d| d.computer == *place);
        let (used, mut next): (Vec<_>, Vec<_>) = open.iter().cloned().partition(taken);
        next.extend(used); // those nobody has first
        let set = self.devices.values_mut();
        let set = set.filter(|d| usb.contains(&d.computer));
        for (device, place) in set.zip(next.iter().cycle()) {
            device.computer.clone_from(place);
        }
        for switch in self.quick_switches.values_mut() {
            let mut to = switch.computers.clone();
            for place in &mut to {
                if usb.contains(place) {
                    place.clone_from(&open[0]);
                }
            }
            let mut seen = Vec::new();
            to.retain(|place| {
                !seen.contains(place) && {
                    seen.push(place.clone());
                    true
                }
            });
            // One between two ways to the same console goes on as it was.
            if switch.computers.is_empty() || to.len() > 1 {
                switch.computers = to;
            }
        }
    }

    /// The console that node `serial` is one of several ways to.
    #[must_use]
    pub fn console_of_ways(&self, serial: &str) -> Option<&ConsoleName> {
        let mut all = self.console_names.values().filter(|c| !c.usb.is_empty());
        all.find(|c| c.all().any(|one| one == serial))
    }

    /// The node a device set to play on `serial` is a player of: itself, or
    /// for one that is another way to a console that console's first.
    #[must_use]
    pub fn player_node<'a>(&'a self, serial: &'a str) -> &'a str {
        let Some(console) = self.console_of_ways(serial) else {
            return serial;
        };
        if !console.usb.iter().any(|one| one == serial) {
            return serial;
        }
        let open = console.nodes.iter().find(|n| !self.pads.contains_key(*n));
        open.or(console.nodes.first())
            .map_or(serial, String::as_str)
    }

    /// What the node `serial` is a controller of, by name, with the player's
    /// number if it has several nodes; `None` if it has no name.
    #[must_use]
    pub fn console_name(&self, serial: &str) -> Option<String> {
        name_in(&self.console_names, serial)
    }
}

/// [`Config::console_name`], from a copy of its consoles.
#[must_use]
pub fn name_in(all: &BTreeMap<String, ConsoleName>, serial: &str) -> Option<String> {
    all.values().find_map(|console| {
        if console.usb.iter().any(|one| one == serial) {
            return Some(console.name.clone());
        }
        let at = console.nodes.iter().position(|one| one == serial)?;
        Some(if console.nodes.len() > 1 {
            format!("{}, player {}", console.name, at + 1)
        } else {
            console.name.clone()
        })
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn nodes_make_one_console_and_are_in_one_only() {
        let mut config = Config::default();
        let two = json!({"name": " Living room Switch ", "kind": "switch2", "nodes": ["E1", "E2"]});
        config.patch_console_name("a", &two).unwrap();
        let name = |config: &Config, serial| config.console_name(serial);
        assert_eq!(name(&config, "E2").unwrap(), "Living room Switch, player 2");
        assert_eq!(name(&config, "E3"), None);

        // It moves to another, and the first goes on with the one left.
        let den = json!({"name": "Den", "kind": "tv", "nodes": ["E1"]});
        config.patch_console_name("b", &den).unwrap();
        assert_eq!(name(&config, "E1").unwrap(), "Den");
        assert_eq!(name(&config, "E2").unwrap(), "Living room Switch");
        // Renamed, it keeps its nodes; with none left, it goes.
        config
            .patch_console_name("b", &json!({"name": "Den TV"}))
            .unwrap();
        assert_eq!(name(&config, "E1").unwrap(), "Den TV");
        assert!(config.forget_node("E1"));
        assert_eq!(config.console_names.len(), 1);

        let mut no = |patch| config.patch_console_name("a", &patch).is_err();
        assert!(no(json!({"name": " "})));
        assert!(no(json!({"kind": "xbox"})));
        assert!(no(json!({"nodes": []})));
        assert!(no(json!({"nodes": ["E1", "E1"]})));
        assert_eq!(name(&config, "E2").unwrap(), "Living room Switch");
    }

    #[test]
    fn a_console_reached_both_ways_is_one() {
        let mut config = Config::default();
        for (address, at) in [("A", "U1"), ("B", "U1"), ("C", "B1"), ("D", "N9")] {
            let set = config.devices.entry(address.into()).or_default();
            set.computer = format!("node:{at}");
        }
        let both = json!({"name": "Switch", "nodes": ["B1", "B2"], "usb": ["U1"]});
        config.patch_console_name("a", &both).unwrap();
        // Those on the cable are players now, the free one's first.
        let at = |config: &Config, device: &str| config.devices[device].computer.clone();
        assert_eq!(at(&config, "A"), "node:B2");
        assert_eq!(at(&config, "B"), "node:B1");
        assert_eq!(at(&config, "C"), "node:B1");
        assert_eq!(at(&config, "D"), "node:N9");
        assert_eq!(config.player_node("U1"), "B1");
        assert_eq!(config.player_node("B2"), "B2");
        assert_eq!(config.player_node("N9"), "N9");
        assert_eq!(config.console_name("U1").unwrap(), "Switch");

        let mut by_usb = config.clone();
        let usb = json!({"nodes": ["U1"], "usb": []});
        by_usb.patch_console_name("a", &usb).unwrap();
        assert_eq!(at(&by_usb, "C"), "node:U1", "its node was taken off");

        let mut no = |patch| config.patch_console_name("a", &patch).is_err();
        assert!(no(json!({"usb": ["B1"]})), "twice");
        // Without its Bluetooth nodes it's one by USB.
        assert!(config.leave_console("B1") && config.leave_console("B2"));
        assert_eq!(config.console_names["a"].nodes, ["U1"]);
        assert!(config.console_of_ways("U1").is_none());
    }
}
