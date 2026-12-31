//! How nodes and devices look in the window: a node's icon and colour, and a
//! colour gradient for a device.
//!
//! - `PATCH /api/v1/nodes/<serial>/look` `{"icon", "color"}`: for a node; a
//!   field left out stays, an empty one is as it was at first.
//! - `gradient` in `PATCH /api/v1/devices/<address>`: `{"angle", "stops":
//!   [{"at", "color"}]}`, or `null` for none.
//! - The state's `looks`: `{"nodes": {serial: {"icon", "color"}}, "gradients":
//!   {address: {"angle", "stops"}}}`, for those of other servers too.
//!
//! Both are sections of the settings of their own, not fields of a node's or
//! a device's: an older version couldn't read those then. It keeps showing
//! the device's plain colour, which is the gradient's first; once that is
//! changed without the gradient, the gradient is over.

// =============================================================================
// Imports
// =============================================================================

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::pairing::{refused, Refused};
use super::settings::{merged, Config, SettingsError};
use super::Shared;

// =============================================================================
// Constants
// =============================================================================

/// The fewest and the most colours in a gradient.
const STOPS: std::ops::RangeInclusive<usize> = 2..=8;

/// The longest id of an icon.
const MAX_ICON: usize = 24;

// =============================================================================
// Types
// =============================================================================

/// How a node looks.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NodeLook {
    /// The id of one of the window's icons (`web/icons.js`); empty: by what
    /// it is. The window shows that too for one it doesn't know.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub icon: String,
    /// `#rrggbb`, or empty for none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub color: String,
}

/// A device's colours, one into the next along a line.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Gradient {
    /// Where it goes, in degrees: 0 up, 90 to the right (as CSS).
    pub angle: u16,
    /// Its colours, in order.
    pub stops: Vec<Stop>,
}

/// One colour of a [`Gradient`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stop {
    /// How far along, %.
    pub at: u8,
    /// `#rrggbb`.
    pub color: String,
}

// =============================================================================
// Helpers
// =============================================================================

fn wrong(field: &str, problem: &str) -> SettingsError {
    SettingsError::Value {
        field: field.into(),
        problem: problem.into(),
    }
}

// =============================================================================
// Public API
// =============================================================================

/// Whether `text` is a colour as `#rrggbb`.
#[must_use]
pub fn is_color(text: &str) -> bool {
    text.strip_prefix('#')
        .is_some_and(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

impl Gradient {
    /// The gradient in a patch: in order, in small letters.
    ///
    /// # Errors
    /// [`SettingsError`] if it isn't one.
    pub fn read(value: &Value) -> Result<Self, SettingsError> {
        let mut read: Self = serde_json::from_value(value.clone())
            .map_err(|e| SettingsError::Shape(format!("gradient: {e}")))?;
        for stop in &mut read.stops {
            stop.color.make_ascii_lowercase();
        }
        read.stops.sort_by_key(|stop| stop.at);
        if read.valid() {
            return Ok(read);
        }
        Err(wrong(
            "gradient",
            "must have 2 to 8 colours such as #3b82f6, each at 0 to 100 %, and an angle of 0 to 359",
        ))
    }

    fn valid(&self) -> bool {
        self.angle < 360
            && STOPS.contains(&self.stops.len())
            && self.stops.iter().all(|s| s.at <= 100 && is_color(&s.color))
    }
}

impl Config {
    /// Device `address`'s gradient, if it has one and still has its colour.
    #[must_use]
    pub fn gradient(&self, address: &str) -> Option<&Gradient> {
        let gradient = self.gradients.get(address).filter(|g| g.valid())?;
        let settings = self
            .devices
            .get(address)
            .or_else(|| self.forgotten.get(address))?;
        (gradient.stops.first()?.color == settings.color).then_some(gradient)
    }

    /// Applies a patch to node `serial`'s look.
    ///
    /// # Errors
    /// [`SettingsError`] if it's invalid; nothing changes then.
    pub fn patch_node_look(&mut self, serial: &str, patch: &Value) -> Result<(), SettingsError> {
        let current = self.node_looks.get(serial).cloned().unwrap_or_default();
        let mut next: NodeLook = merged(&current, patch)?;
        next.color.make_ascii_lowercase();
        let letters = |c: u8| c.is_ascii_lowercase() || c == b'-';
        if next.icon.len() > MAX_ICON || !next.icon.bytes().all(letters) {
            return Err(wrong("icon", "must be one of the icons the window offers"));
        }
        if !next.color.is_empty() && !is_color(&next.color) {
            return Err(wrong("color", "must be empty or a colour such as #3b82f6"));
        }
        if next == NodeLook::default() {
            self.node_looks.remove(serial);
        } else {
            self.node_looks.insert(serial.to_owned(), next);
        }
        Ok(())
    }
}

/// The state's `looks`.
#[must_use]
pub fn looks_json(config: &Config) -> Value {
    let gradients: Map<String, Value> = config
        .gradients
        .keys()
        .filter_map(|address| Some((address.clone(), json!(config.gradient(address)?))))
        .collect();
    json!({ "nodes": config.node_looks, "gradients": gradients })
}

impl Shared {
    /// `PATCH /api/v1/nodes/<serial>/look`.
    ///
    /// # Errors
    /// [`Refused`]: 400 for what isn't valid, 404 for no such node.
    pub fn set_node_look(&self, serial: &str, body: &[u8]) -> Result<Value, Refused> {
        let patch: Value =
            serde_json::from_slice(body).map_err(|_| refused(400, "send an icon or a color"))?;
        let nodes = &self.recent_state()["nodes"];
        if !super::plays::list(nodes)
            .iter()
            .any(|n| n["serial"] == serial)
        {
            return Err(refused(404, "There's no such node"));
        }
        self.edit_settings(|c| c.patch_node_look(serial, &patch))?;
        log::info!("window: node {serial}: icon or colour changed");
        Ok(json!({ "applies": "now" }))
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    const PAD: &str = "28:CD:C1:00:00:A1";

    fn two(first: &str, last: &str) -> Value {
        json!({"angle": 90, "stops": [{"at": 100, "color": last}, {"at": 0, "color": first}]})
    }

    #[test]
    fn a_device_has_a_gradient_until_its_colour_is_changed() {
        let mut config = Config::default();
        let set = |config: &mut Config, patch: Value| {
            config.patch_device(PAD, &patch).map(|(pad, _)| pad.color)
        };
        let color = set(&mut config, json!({"gradient": two("#FF0000", "#0000ff")})).unwrap();
        assert_eq!(color, "#ff0000", "what older versions show");
        let stops = &config.gradient(PAD).unwrap().stops;
        assert_eq!((stops[0].at, stops[1].at), (0, 100), "in order");
        let read = Config::from_toml(&toml::to_string(&config).unwrap()).unwrap();
        assert_eq!(read, config);

        set(&mut config, json!({"name": "Den pad"})).unwrap();
        assert!(config.gradient(PAD).is_some());
        // Forgotten and paired again, it has it still.
        config.forget_device(PAD, false, None);
        assert_eq!(looks_json(&config)["gradients"][PAD]["angle"], 90);
        config.restore_device(PAD);
        assert!(config.gradient(PAD).is_some());
        // Another colour from an older version, which leaves the gradient.
        let mut older = config.clone();
        older.devices.get_mut(PAD).unwrap().color = "#00ff00".into();
        assert_eq!(older.gradient(PAD), None);

        set(&mut config, json!({"color": "#ff0000"})).unwrap();
        assert!(config.gradients.is_empty(), "a plain colour, even the same");
        set(&mut config, json!({"gradient": two("#ff0000", "#0000ff")})).unwrap();
        set(&mut config, json!({"gradient": null})).unwrap();
        assert!(config.gradients.is_empty());
        set(&mut config, json!({"gradient": two("#ff0000", "#0000ff")})).unwrap();
        config.forget_device(PAD, true, None);
        assert!(config.gradients.is_empty());

        let before = config.clone();
        for bad in [
            json!({"angle": 0, "stops": [{"at": 0, "color": "#ff0000"}]}),
            json!({"angle": 360, "stops": two("#ff0000", "#0000ff")["stops"]}),
            two("red", "#0000ff"),
            two("#ff0000", "url(x)"),
            json!({"angle": 0, "stops": [{"at": 0, "color": "#ff0000"}, {"at": 101, "color": "#ff0000"}]}),
            json!("red"),
        ] {
            assert!(set(&mut config, json!({"gradient": bad})).is_err());
        }
        assert_eq!(config, before);
    }

    #[test]
    fn a_node_has_an_icon_and_a_colour_until_its_removed() {
        let mut config = Config::default();
        config
            .patch_node_look("N1", &json!({"icon": "sofa", "color": "#3B82F6"}))
            .unwrap();
        config
            .patch_node_look("N1", &json!({"icon": "bed"}))
            .unwrap();
        assert_eq!(
            looks_json(&config)["nodes"],
            json!({"N1": {"icon": "bed", "color": "#3b82f6"}})
        );
        for bad in [
            json!({"color": "blue"}),
            json!({"icon": "<b>"}),
            json!({"size": 4}),
        ] {
            assert!(config.patch_node_look("N1", &bad).is_err());
        }
        config
            .patch_node_look("N2", &json!({"color": "#112233"}))
            .unwrap();
        config.patch_node_look("N2", &json!({"color": ""})).unwrap();
        assert_eq!(config.node_looks.len(), 1);
        config.forget_node("N1");
        assert!(config.node_looks.is_empty());
    }
}
