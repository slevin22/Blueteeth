//! TV boxes devices can play on, in the settings (`docs/tv-plan.md`).

use std::net::IpAddr;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::id::valid_id;
use crate::settings::{Config, SettingsError};

/// Before a box's id in the device setting `computer`.
const TV_PREFIX: &str = "tv:";
/// The longest name, in characters.
const MAX_NAME: usize = 40;

/// One TV box. It may be reached both ways.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TvBox {
    /// What it's called.
    pub name: String,
    /// The node that is its Bluetooth remote, by serial; empty: none.
    pub node: String,
    /// Its address on the home network; empty: not used.
    pub host: String,
    /// The SHA-256 of the certificate it had when it was paired, hex.
    pub cert: String,
    /// The server paired with it over the network, which has the key.
    pub server: String,
    /// Controllers are game controllers there, not remotes.
    pub game: bool,
    /// Over the home network while that works, rather than by Bluetooth.
    pub network_first: bool,
}

/// The id of the TV box the `computer` setting `choice` names, if it does.
#[must_use]
pub fn tv_of(choice: &str) -> Option<&str> {
    choice.strip_prefix(TV_PREFIX).filter(|id| valid_id(id))
}

/// The `computer` setting of a device that plays on box `id`.
#[must_use]
pub fn tv_choice(id: &str) -> String {
    format!("{TV_PREFIX}{id}")
}

fn problem(field: &str, problem: &str) -> SettingsError {
    SettingsError::Value {
        field: field.into(),
        problem: problem.into(),
    }
}

impl Config {
    /// The box whose remote node `serial` is.
    #[must_use]
    pub fn tv_of_node(&self, serial: &str) -> Option<&str> {
        let mut all = self.tvs.iter();
        all.find(|(_, tv)| tv.node == serial)
            .map(|(id, _)| id.as_str())
    }

    /// Changes box `id`: `{"name", "game", "host", "network_first"}`, each if it's there.
    /// `host` only if it's paired over the home network.
    ///
    /// # Errors
    /// No such box, or a value that isn't one.
    pub fn patch_tv(&mut self, id: &str, patch: &Value) -> Result<(), SettingsError> {
        let fields = patch
            .as_object()
            .ok_or_else(|| problem("tvs", "send an object"))?;
        let tv = self.tvs.get_mut(id);
        let tv = tv.ok_or_else(|| problem("tvs", "there's no such TV box"))?;
        let mut next = tv.clone();
        for (field, value) in fields {
            match (field.as_str(), value) {
                ("name", Value::String(name)) => {
                    let name = name.trim();
                    let long = name.chars().count() > MAX_NAME;
                    if name.is_empty() || long || name.chars().any(char::is_control) {
                        return Err(problem("name", "must be 1 to 40 characters"));
                    }
                    next.name = name.to_owned();
                }
                ("game", Value::Bool(game)) => next.game = *game,
                ("network_first", Value::Bool(first)) => next.network_first = *first,
                ("host", Value::String(host)) => {
                    if next.cert.is_empty() {
                        return Err(problem("host", "isn't used: pair it over the network"));
                    }
                    let host: Result<IpAddr, _> = host.trim().parse();
                    let host = host.map_err(|_| problem("host", "must be an IP address"))?;
                    next.host = host.to_string();
                }
                _ => return Err(problem(field, "isn't a TV box's setting")),
            }
        }
        *tv = next;
        Ok(())
    }

    /// Removes box `id`: what played there follows the default again.
    /// Whether there was one.
    pub fn remove_tv(&mut self, id: &str) -> bool {
        let choice = tv_choice(id);
        for device in self.devices.values_mut() {
            if device.computer == choice {
                device.computer = crate::computer_id::DEFAULT.into();
            }
        }
        for switch in self.quick_switches.values_mut() {
            switch.computers.retain(|computer| *computer != choice);
        }
        self.tvs.remove(id).is_some()
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "0123abcd";

    fn config() -> Config {
        let mut config = Config::default();
        let tv = TvBox {
            name: "Den".into(),
            node: "N1".into(),
            ..TvBox::default()
        };
        config.tvs.insert(ID.into(), tv);
        config
    }

    #[test]
    fn a_choice_names_a_box() {
        assert_eq!(tv_of(&tv_choice(ID)), Some(ID));
        for other in ["tv:", "tv:nonsense", "node:N1", "this", ID] {
            assert_eq!(tv_of(other), None, "{other}");
        }
        assert_eq!(config().tv_of_node("N1"), Some(ID));
        assert_eq!(config().tv_of_node("N2"), None);
    }

    #[test]
    fn a_box_is_changed_whole_or_not_at_all() {
        let mut config = config();
        let bad = json!({"name": "Den 2", "host": "x"});
        assert!(config.patch_tv(ID, &bad).is_err());
        assert!(config.patch_tv(ID, &json!({"name": " "})).is_err());
        assert!(config.patch_tv("ffffffff", &json!({})).is_err());
        assert_eq!(config.tvs[ID].name, "Den");
        let host = json!({"host": " 192.0.2.7 "});
        assert!(config.patch_tv(ID, &host).is_err(), "not paired that way");
        config.tvs.get_mut(ID).unwrap().cert = "aa".into();
        config.patch_tv(ID, &host).unwrap();
        assert_eq!(config.tvs[ID].host, "192.0.2.7");
        assert!(config.patch_tv(ID, &json!({"host": ""})).is_err());
        let good = json!({"name": " Lounge ", "game": true});
        config.patch_tv(ID, &good).unwrap();
        assert_eq!(
            (config.tvs[ID].name.as_str(), config.tvs[ID].game),
            ("Lounge", true)
        );
    }

    #[test]
    fn what_played_on_a_removed_box_goes_by_the_default() {
        let mut config = config();
        let on_it = json!({"computer": tv_choice(ID)});
        config.patch_device("AA:BB:CC:DD:EE:01", &on_it).unwrap();
        assert!(config.remove_tv(ID));
        assert_eq!(config.device("AA:BB:CC:DD:EE:01").computer, "default");
        assert!(!config.remove_tv(ID));
    }
}
