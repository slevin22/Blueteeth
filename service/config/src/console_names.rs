//! The consoles, TVs and PCs that nodes play on as controllers: the owner's
//! name for each, what it is, and its nodes. Several nodes connected to one
//! console over Bluetooth, each a player, are one console this way.
//!
//! A device still plays on a node (`node:<serial>`, `crate::console`); this
//! only says what is at its other end. A node in none of these is a console
//! of its own, named after the node.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::settings::{few, merged, problem, Config, SettingsError};

/// The most there can be.
pub const MAX_CONSOLES: usize = 32;
/// The most nodes of one: a Switch takes 8 controllers.
const MAX_NODES: usize = 8;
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
}

impl Default for ConsoleName {
    fn default() -> Self {
        Self {
            name: String::new(),
            kind: "other".into(),
            nodes: Vec::new(),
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
        let twice = |(i, serial): (usize, &String)| self.nodes[..i].contains(serial);
        if self.nodes.iter().enumerate().any(twice) {
            return Err(problem("nodes", "has a node twice"));
        }
        Ok(self)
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
        for serial in &next.nodes {
            self.leave_console(serial);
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
            !console.nodes.is_empty()
        });
        left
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
}
