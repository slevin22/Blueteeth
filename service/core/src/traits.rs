//! What a device has in common with others, for quick switches that hold for
//! every device of a kind (docs/quick-switching.md): its type, model,
//! console and maker, and the [`Rule`] that names one of them.
//!
//! Known from what a node says of a device (its name, vendor ID and what its
//! descriptor makes it), so the server it plays on and the window's state
//! judge it alike. Before a device has connected only its name is known;
//! that is enough for the consoles' own controllers.

// =============================================================================
// Imports
// =============================================================================

use std::fmt;
use std::str::FromStr;

use serde_json::{json, Value};

use crate::hid_kind::{self, Kind};
use crate::tunnel::message::{DevConnected, IdSource};

// =============================================================================
// Constants
// =============================================================================

/// Vendor IDs whose devices are all, or among them, a console's controllers.
const MICROSOFT: u16 = 0x045E;
const SONY: u16 = 0x054C;
const NINTENDO: u16 = 0x057E;
const VALVE: u16 = 0x28DE;

/// The consoles a rule can name.
const CONSOLES: [&str; 5] = ["playstation", "xbox", "switch", "wii", "steam"];

/// Makers by name, with their vendor IDs: the USB-IF's, and the Bluetooth
/// SIG's where devices use it and it's nobody else's among these.
const MAKERS: &[(&str, &str, &[u16])] = &[
    ("8bitdo", "8BitDo", &[0x2DC8]),
    ("apple", "Apple", &[0x05AC, 0x004C]),
    ("google", "Google", &[0x18D1, 0x00E0]),
    ("keychron", "Keychron", &[0x3434]),
    ("logitech", "Logitech", &[0x046D, 0x01DA]),
    ("microsoft", "Microsoft", &[MICROSOFT, 0x0006]),
    ("nintendo", "Nintendo", &[NINTENDO]),
    ("razer", "Razer", &[0x1532]),
    ("sony", "Sony", &[SONY, 0x012D]),
    ("valve", "Valve", &[VALVE]),
];

/// The most characters of a model's name in a rule.
const MAX_MODEL: usize = 248; // a Bluetooth name's bytes

// =============================================================================
// Types
// =============================================================================

/// A device's type, model, console and maker, as far as they're known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Traits {
    kind: Kind,
    /// The name it gives itself.
    model: String,
    console: Option<&'static str>,
    /// Its key in [`MAKERS`], or its vendor ID in hex.
    maker: Option<String>,
}

/// What the devices of a rule have in common, as the settings write it:
/// `type:controller`, `model:DualSense Wireless Controller`,
/// `console:playstation`, `maker:sony` or `maker:2DC8`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rule {
    /// `controller`, `keyboard` or `mouse`.
    Type(Kind),
    /// The name devices of a model give themselves.
    Model(String),
    /// One of [`CONSOLES`].
    Console(String),
    /// A maker's key, or a vendor ID in hex.
    Maker(String),
}

// =============================================================================
// Helpers
// =============================================================================

/// The console a controller called `name` belongs to.
fn console_by_name(name: &str) -> Option<&'static str> {
    let name = name.trim().to_ascii_lowercase();
    let has = |parts: &[&str]| parts.iter().any(|part| name.contains(part));
    if name.starts_with("nintendo rvl-") {
        Some("wii")
    } else if has(&["xbox"]) {
        Some("xbox")
    } else if has(&["dualsense", "dualshock"]) || name == "wireless controller" {
        Some("playstation")
    } else if has(&["joy-con"]) || name == "pro controller" {
        Some("switch")
    } else if has(&["steam controller", "steamcontroller"]) {
        Some("steam")
    } else {
        None
    }
}

fn console_by_vendor(vendor_id: u16) -> Option<&'static str> {
    match vendor_id {
        MICROSOFT => Some("xbox"),
        SONY => Some("playstation"),
        NINTENDO => Some("switch"),
        VALVE => Some("steam"),
        _ => None,
    }
}

fn maker_of(vendor_id: u16) -> Option<String> {
    let known = MAKERS.iter().find(|(_, _, ids)| ids.contains(&vendor_id));
    match known {
        Some((key, _, _)) => Some((*key).to_owned()),
        None => (vendor_id != 0).then(|| format!("{vendor_id:04X}")),
    }
}

// =============================================================================
// Public API
// =============================================================================

impl Traits {
    /// From the `name` a device gives, what its descriptor makes it, and its
    /// vendor ID (0 if unknown).
    #[must_use]
    pub fn new(name: &str, kind: Kind, vendor_id: u16) -> Self {
        let by_name = console_by_name(name);
        let console = match kind {
            // A name says more than the ID: controllers that pass for a
            // console's own, and Wii ones, which share Nintendo's.
            Kind::Controller => by_name.or_else(|| console_by_vendor(vendor_id)),
            Kind::Unknown => by_name,
            Kind::Mouse | Kind::Keyboard | Kind::Other | Kind::Audio => None,
        };
        Self {
            kind: if kind == Kind::Unknown && console.is_some() {
                Kind::Controller
            } else {
                kind
            },
            model: name.trim().to_owned(),
            console,
            maker: maker_of(vendor_id),
        }
    }

    /// Of a device a node announced.
    #[must_use]
    pub fn of_announced(dev: &DevConnected) -> Self {
        let kind = hid_kind::classify(&dev.descriptor, dev.id_source, dev.vendor_id);
        let known = dev.id_source != IdSource::Unknown;
        Self::new(&dev.name, kind, if known { dev.vendor_id } else { 0 })
    }

    /// Of a device as the state lists it, from any server.
    #[must_use]
    pub fn of_state(device: &Value) -> Self {
        let vendor = device["vendor_id"].as_u64().unwrap_or(0);
        Self::new(
            device["name"].as_str().unwrap_or_default(),
            Kind::from_word(device["kind"].as_str().unwrap_or_default()),
            u16::try_from(vendor).unwrap_or(0),
        )
    }

    /// What the window needs to offer rules: the values they'd have.
    #[must_use]
    pub fn json(&self) -> Value {
        let named = |key: &str| {
            let known = MAKERS.iter().find(|(k, _, _)| *k == key);
            known.map_or_else(|| format!("Vendor ID {key}"), |(_, n, _)| (*n).to_owned())
        };
        let typed = matches!(self.kind, Kind::Controller | Kind::Keyboard | Kind::Mouse);
        json!({
            "type": typed.then(|| self.kind.as_str()),
            "model": (!self.model.is_empty()).then_some(&self.model),
            "console": self.console,
            "maker": self.maker,
            "maker_name": self.maker.as_deref().map(named),
        })
    }
}

impl Rule {
    /// Whether a device with these `traits` is one it means.
    #[must_use]
    pub fn matches(&self, traits: &Traits) -> bool {
        match self {
            Self::Type(kind) => traits.kind == *kind,
            Self::Model(name) => traits.model.to_lowercase() == name.to_lowercase(),
            Self::Console(console) => traits.console == Some(console.as_str()),
            Self::Maker(maker) => traits.maker.as_ref() == Some(maker),
        }
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Type(kind) => write!(f, "type:{}", kind.as_str()),
            Self::Model(name) => write!(f, "model:{name}"),
            Self::Console(console) => write!(f, "console:{console}"),
            Self::Maker(maker) => write!(f, "maker:{maker}"),
        }
    }
}

impl FromStr for Rule {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let (what, value) = text.split_once(':').ok_or(())?;
        let value = value.trim();
        match what {
            "type" => match Kind::from_word(value) {
                kind @ (Kind::Controller | Kind::Keyboard | Kind::Mouse) => Ok(Self::Type(kind)),
                Kind::Other | Kind::Unknown | Kind::Audio => Err(()),
            },
            "model" => {
                let fits = (1..=MAX_MODEL).contains(&value.chars().count())
                    && !value.chars().any(char::is_control);
                fits.then(|| Self::Model(value.to_owned())).ok_or(())
            }
            "console" => CONSOLES
                .contains(&value)
                .then(|| Self::Console(value.to_owned()))
                .ok_or(()),
            "maker" if MAKERS.iter().any(|(key, _, _)| *key == value) => {
                Ok(Self::Maker(value.to_owned()))
            }
            "maker" if value.len() == 4 => {
                if !value.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(());
                }
                let id = u16::from_str_radix(value, 16).map_err(|_| ())?;
                // One with a name goes by it, as a device's does.
                maker_of(id).map(Self::Maker).ok_or(())
            }
            _ => Err(()),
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

    fn rule(text: &str) -> Rule {
        text.parse().unwrap()
    }

    #[test]
    fn a_devices_console_and_maker_come_from_its_name_and_vendor() {
        let of = |name: &str, kind, vendor| {
            let json = Traits::new(name, kind, vendor).json();
            let text = |key: &str| json[key].as_str().unwrap_or("-").to_owned();
            [text("type"), text("console"), text("maker")].join(" ")
        };
        let pad = Kind::Controller;
        assert_eq!(
            of("DualSense Wireless Controller", pad, SONY),
            "controller playstation sony"
        );
        assert_eq!(
            of("Xbox Wireless Controller", pad, MICROSOFT),
            "controller xbox microsoft"
        );
        assert_eq!(
            of("Joy-Con (R)", pad, NINTENDO),
            "controller switch nintendo"
        );
        assert_eq!(
            of("Nintendo RVL-CNT-01-UC", pad, NINTENDO),
            "controller wii nintendo"
        );
        assert_eq!(of("Renamed", pad, VALVE), "controller steam valve");
        // Passes for a console's own; its maker is still its own.
        assert_eq!(
            of("Pro Controller", pad, 0x2DC8),
            "controller switch 8bitdo"
        );
        assert_eq!(of("Gamepad", pad, 0x1234), "controller - 1234");
        // A keyboard of a console's maker isn't the console's.
        assert_eq!(
            of("Designer Keyboard", Kind::Keyboard, MICROSOFT),
            "keyboard - microsoft"
        );
        // Not connected since the service started: only its name is known.
        assert_eq!(
            of("Wireless Controller", Kind::Unknown, 0),
            "controller playstation -"
        );
        assert_eq!(of("Something", Kind::Unknown, 0), "- - -");
    }

    #[test]
    fn a_rule_means_the_devices_that_share_it() {
        let pad = Traits::new("DualSense Wireless Controller", Kind::Controller, SONY);
        for fits in [
            "type:controller",
            "model:dualsense wireless controller",
            "console:playstation",
            "maker:sony",
            "maker:054c",
        ] {
            assert!(rule(fits).matches(&pad), "{fits}");
        }
        for other in [
            "type:mouse",
            "model:DualSense",
            "console:xbox",
            "maker:2DC8",
        ] {
            assert!(!rule(other).matches(&pad), "{other}");
        }
    }

    #[test]
    fn rules_are_written_one_way_and_nonsense_is_refused() {
        assert_eq!(rule("maker:054c").to_string(), "maker:sony");
        assert_eq!(rule("maker:12ab").to_string(), "maker:12AB");
        assert_eq!(rule("model: A: b ").to_string(), "model:A: b");
        for wrong in [
            "",
            "type",
            "type:",
            "type:other",
            "type:unknown",
            "model: ",
            "model:a\u{7}",
            "console:dreamcast",
            "maker:0000",
            "maker:+123",
            "maker:nobody",
            "colour:red",
        ] {
            assert_eq!(wrong.parse::<Rule>(), Err(()), "{wrong}");
        }
    }

    #[test]
    fn a_device_is_judged_alike_from_the_state() {
        let state = json!({"name": "Xbox Wireless Controller", "kind": "controller",
                           "vendor_id": 0x045E});
        assert_eq!(
            Traits::of_state(&state),
            Traits::new("Xbox Wireless Controller", Kind::Controller, MICROSOFT)
        );
        assert_eq!(Traits::of_state(&json!({})).json()["type"], Value::Null);
    }
}
