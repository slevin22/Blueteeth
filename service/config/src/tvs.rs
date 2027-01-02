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

/// What a TV box is, which says how it can be reached.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "&'static str")]
pub enum TvKind {
    /// Google TV or Android TV.
    #[default]
    Google,
    /// An Apple TV.
    Apple,
    /// A Samsung TV of 2016 or later.
    Samsung,
    /// An LG TV with webOS.
    Lg,
    /// A Hisense TV with VIDAA.
    Hisense,
    /// A Roku player or TV.
    Roku,
    /// A Fire TV box, stick or TV.
    FireTv,
}

/// Each kind, as the settings have it, and what one is called until somebody
/// names it.
const KINDS: [(TvKind, &str, &str); 7] = [
    (TvKind::Google, "google", "Google TV"),
    (TvKind::Apple, "apple", "Apple TV"),
    (TvKind::Samsung, "samsung", "Samsung TV"),
    (TvKind::Lg, "lg", "LG TV"),
    (TvKind::Hisense, "hisense", "Hisense TV"),
    (TvKind::Roku, "roku", "Roku"),
    (TvKind::FireTv, "firetv", "Fire TV"),
];

impl TvKind {
    /// The kind called `word` in the settings.
    #[must_use]
    pub fn read(word: &str) -> Option<Self> {
        let mut all = KINDS.iter();
        all.find(|(_, name, _)| *name == word)
            .map(|(kind, ..)| *kind)
    }

    fn row(self) -> (&'static str, &'static str) {
        let mut all = KINDS.iter();
        all.find(|(kind, ..)| *kind == self)
            .map_or(("", ""), |(_, word, name)| (word, name))
    }

    /// What it's called in the settings.
    #[must_use]
    pub fn word(self) -> &'static str {
        self.row().0
    }

    /// What a new one is called.
    #[must_use]
    pub fn usual_name(self) -> &'static str {
        self.row().1
    }

    /// Whether it takes a node as its Bluetooth remote.
    #[must_use]
    pub fn by_bluetooth(self) -> bool {
        matches!(self, Self::Google | Self::Apple | Self::FireTv)
    }

    /// Whether Blueteeth can reach it over the home network.
    #[must_use]
    pub fn by_network(self) -> bool {
        self != Self::FireTv
    }

    /// Whether a node can be a game controller there.
    #[must_use]
    pub fn has_games(self) -> bool {
        matches!(self, Self::Google | Self::FireTv)
    }
}

impl From<String> for TvKind {
    /// One that a newer Blueteeth knows doesn't spoil all the settings.
    fn from(word: String) -> Self {
        Self::read(&word).unwrap_or_default()
    }
}

impl From<TvKind> for &'static str {
    fn from(kind: TvKind) -> Self {
        kind.word()
    }
}

/// One TV box. It may be reached both ways.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TvBox {
    /// What it's called.
    pub name: String,
    /// What it is.
    pub kind: TvKind,
    /// The node that is its Bluetooth remote, by serial; empty: none.
    pub node: String,
    /// Its address on the home network; empty: not used.
    pub host: String,
    /// What it's known by since it was paired over the network: the SHA-256 of
    /// its certificate or an Apple TV's key, in hex, or the id it says.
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

    /// Changes box `id`: `{"name", "kind", "game", "host", "network_first"}`,
    /// each if it's there. `host` only if it's paired over the home network,
    /// `kind` only if it isn't, and to one that takes a node.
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
                ("kind", Value::String(kind)) => {
                    let kind = TvKind::read(kind).filter(|kind| kind.by_bluetooth());
                    let kind = kind.ok_or_else(|| problem("kind", "isn't one it can be"))?;
                    if !next.cert.is_empty() && kind != next.kind {
                        return Err(problem("kind", "is known: it's paired over the network"));
                    }
                    next.kind = kind;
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
        next.game &= next.kind.has_games();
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
    fn a_kind_is_changed_while_only_bluetooth_knows_it() {
        let mut config = config();
        config.patch_tv(ID, &json!({"game": true})).unwrap();
        config.patch_tv(ID, &json!({"kind": "apple"})).unwrap();
        let tv = &config.tvs[ID];
        assert_eq!((tv.kind, tv.game), (TvKind::Apple, false), "no games there");
        for no in ["roku", "toaster"] {
            assert!(config.patch_tv(ID, &json!({"kind": no})).is_err(), "{no}");
        }
        config.tvs.get_mut(ID).unwrap().cert = "aa".into();
        assert!(config.patch_tv(ID, &json!({"kind": "firetv"})).is_err());
        for (kind, word, _) in KINDS {
            let kept = serde_json::to_value(kind).unwrap();
            assert_eq!(kept, word);
            assert_eq!(serde_json::from_value::<TvKind>(kept).unwrap(), kind);
        }
        let newer = json!({"name": "Den", "kind": "hologram"});
        let newer: TvBox = serde_json::from_value(newer).unwrap();
        assert_eq!(newer.kind, TvKind::Google);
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
