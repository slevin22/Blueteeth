//! The home as its owner drew it: floors with rooms, and where each thing
//! stands. The window draws it and works it out; this keeps and checks it.
//!
//! A unit is an eightieth of a metre. A room's part is a rectangle; parts of
//! one room that touch are one shape. A room or a thing that is gone since
//! does no harm: the window leaves it out.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::settings::{problem, Config, SettingsError};

/// The most floors, parts of rooms on one and things on one.
const MAX_FLOORS: usize = 12;
const MAX_PARTS: usize = 120;
const MAX_THINGS: usize = 400;
/// The longest name of a floor, in characters.
const MAX_NAME: usize = 40;
/// The longest id and the longest key of a thing.
const MAX_KEY: usize = 64;
/// How far from the middle anything can be, and the sides of a room's part.
const FAR: i32 = 40_000;
const SIDE: std::ops::RangeInclusive<i32> = 20..=FAR;

/// One floor, keyed by its id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Floor {
    /// The owner's name for it.
    pub name: String,
    /// The lowest first in the window's list.
    pub order: u16,
    /// The rooms' parts.
    pub parts: Vec<Part>,
    /// Where each thing stands, by what the window calls it: `n:<node>`,
    /// `d:<device>`, `s:<server or client>`, `p:<TV or console>`, `h:net`.
    pub at: BTreeMap<String, [i32; 2]>,
}

/// A rectangle of a room.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Part {
    /// The room's id ([`Config::rooms`]); empty: not said yet.
    pub room: String,
    /// Its left side.
    pub x: i32,
    /// Its upper side.
    pub y: i32,
    /// Its width.
    pub w: i32,
    /// Its height.
    pub h: i32,
}

/// Whether `text` can be an id or a key here: it's a part of a shared item's
/// name too, so it has no `/`.
fn plain(text: &str) -> bool {
    (1..=MAX_KEY).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b":._-".contains(&b))
}

/// Whether both are places on the plan.
#[must_use]
pub fn is_on_plan(x: i32, y: i32) -> bool {
    (-FAR..=FAR).contains(&x) && (-FAR..=FAR).contains(&y)
}

impl Floor {
    fn check(&self) -> Result<(), SettingsError> {
        let length = self.name.chars().count();
        if length == 0 || length > MAX_NAME || self.name.chars().any(char::is_control) {
            return Err(problem("name", "must be 1 to 40 characters"));
        }
        if self.parts.len() > MAX_PARTS {
            return Err(problem("parts", "has too many rooms on one floor"));
        }
        let fits = |p: &Part| {
            is_on_plan(p.x, p.y)
                && SIDE.contains(&p.w)
                && SIDE.contains(&p.h)
                && (p.room.is_empty() || plain(&p.room))
        };
        if !self.parts.iter().all(fits) {
            return Err(problem("parts", "has a room that can't be right"));
        }
        if self.at.len() > MAX_THINGS
            || !self
                .at
                .iter()
                .all(|(k, [x, y])| plain(k) && is_on_plan(*x, *y))
        {
            return Err(problem("at", "has a place that can't be right"));
        }
        Ok(())
    }
}

impl Config {
    /// Puts `floors`, `{"<id>": {"name", "parts", "at"}, …}` in an array of
    /// `[id, floor]` pairs from the lowest up, in place of the plan.
    ///
    /// # Errors
    /// [`SettingsError`]: the first thing in it that isn't allowed.
    pub fn set_floor_plan(&mut self, floors: &Value) -> Result<(), SettingsError> {
        let floors: Vec<(String, Floor)> = serde_json::from_value(floors.clone())
            .map_err(|e| SettingsError::Shape(e.to_string()))?;
        if floors.len() > MAX_FLOORS {
            return Err(problem("floors", "has more than 12"));
        }
        let mut plan = BTreeMap::new();
        let mut placed = BTreeSet::new();
        for (order, (id, mut floor)) in floors.into_iter().enumerate() {
            floor.name = floor.name.trim().to_owned();
            floor.order = u16::try_from(order).unwrap_or(u16::MAX);
            floor.check()?;
            // A thing stands in one place.
            floor.at.retain(|key, _| placed.insert(key.clone()));
            if !plain(&id) || plan.insert(id, floor).is_some() {
                return Err(problem("floors", "has an id that can't be right"));
            }
        }
        self.floor_plan = plan;
        Ok(())
    }

    /// Takes a thing that is gone off the plan; whether it was on it.
    pub(crate) fn take_off_plan(&mut self, key: &str) -> bool {
        let floors = self.floor_plan.values_mut();
        floors.fold(false, |was, floor| floor.at.remove(key).is_some() | was)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_plan_is_kept_checked_and_has_each_thing_once() {
        let mut config = Config::default();
        let plan = json!([
            ["g", {"name": " Ground ", "parts": [{"room": "r1", "x": 0, "y": 0, "w": 400, "h": 300}],
                   "at": {"n:E1": [20, 30], "d:AA:BB": [1, 2]}}],
            ["u", {"name": "Up", "at": {"n:E1": [5, 5]}}],
        ]);
        config.set_floor_plan(&plan).unwrap();
        assert_eq!(config.floor_plan["g"].name, "Ground");
        assert_eq!(config.floor_plan["u"].order, 1);
        assert!(config.floor_plan["u"].at.is_empty(), "it's downstairs");
        assert!(config.forget_node("E1"));
        assert_eq!(config.floor_plan["g"].at.len(), 1);

        let before = config.floor_plan.clone();
        for bad in [
            json!([["g", {"name": ""}]]),
            json!([["a/b", {"name": "G"}]]),
            json!([["g", {"name": "G"}], ["g", {"name": "H"}]]),
            json!([["g", {"name": "G", "at": {"n/1": [0, 0]}}]]),
            json!([["g", {"name": "G", "at": {"n:1": [0, 50_000]}}]]),
            json!([["g", {"name": "G", "parts": [{"w": 0, "h": 40}]}]]),
            json!({"g": {"name": "G"}}),
        ] {
            assert!(config.set_floor_plan(&bad).is_err(), "{bad}");
        }
        assert_eq!(config.floor_plan, before);
        config.set_floor_plan(&json!([])).unwrap();
        assert!(config.floor_plan.is_empty());
    }
}
