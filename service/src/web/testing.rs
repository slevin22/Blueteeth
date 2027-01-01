//! What the window's Test page reads of a device beyond its buttons
//! (`crate::test_data`), and only while the page is open on it: each
//! `GET …/diagnose` keeps it going for [`ASKED_FOR`].
//!
//! **Not a key logger:** a keyboard's keys are the ones held at that moment,
//! for an admin only (as listening for a quick switch's buttons is), the log
//! says when it begins, and nothing is kept or logged.

// =============================================================================
// Imports
// =============================================================================

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use log::info;
use serde_json::{json, Value};

use super::Shared;
use crate::quick_switch::Held;
use crate::test_data::{Motion, Touch};

// =============================================================================
// Constants
// =============================================================================

/// How long after it was last asked for a device is read.
const ASKED_FOR: Duration = Duration::from_secs(3);

// =============================================================================
// Types
// =============================================================================

/// The devices on a Test page now, by address.
#[derive(Debug, Default)]
pub struct Testing {
    /// Whether there may be any, so each report need only look here.
    any: AtomicBool,
    devices: Mutex<HashMap<String, Tested>>,
}

/// What one says.
#[derive(Debug)]
struct Tested {
    until: Instant,
    motion: Option<Motion>,
    /// The right half's, of a Joy-Con pair: `motion` is the left's.
    motion_right: Option<Motion>,
    touches: Option<Vec<Touch>>,
    /// The sticks before the dead zone: left X, Y, right X, Y, -1 to 1.
    sticks: Option<[f32; 4]>,
    held: Vec<String>,
    /// How far a mouse went since the page last asked.
    moved: [i64; 3],
}

impl Testing {
    fn devices(&self) -> MutexGuard<'_, HashMap<String, Tested>> {
        self.devices.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// Whether any device is on a Test page.
    #[must_use]
    pub fn tests_any(&self) -> bool {
        self.testing.any.load(Ordering::Relaxed)
    }

    /// Whether the device at `address` is.
    #[must_use]
    pub fn tests(&self, address: &str) -> bool {
        let mut devices = self.testing.devices();
        let now = Instant::now();
        devices.retain(|_, t| now < t.until);
        self.testing
            .any
            .store(!devices.is_empty(), Ordering::Relaxed);
        devices.contains_key(address)
    }

    /// Where a controller's sticks are, before the dead zone: for the stick
    /// check-up (web/pages/checkup.js).
    pub fn test_sticks(&self, address: &str, sticks: [i16; 4]) {
        if let Some(tested) = self.testing.devices().get_mut(address) {
            tested.sticks = Some(sticks.map(|v| (f32::from(v) / 32767.0).max(-1.0)));
        }
    }

    /// How a controller moves (and the right half of a Joy-Con pair) and is
    /// touched now.
    pub fn test_motion(
        &self,
        address: &str,
        motion: Option<Motion>,
        right: Option<Motion>,
        touches: Option<Vec<Touch>>,
    ) {
        if let Some(tested) = self.testing.devices().get_mut(address) {
            tested.motion = motion;
            tested.motion_right = right;
            tested.touches = touches;
        }
    }

    /// What is held on a keyboard or mouse now, and how far it moved since
    /// the last report.
    pub fn test_keys(&self, address: &str, held: &Held, moved: [i64; 3]) {
        if let Some(tested) = self.testing.devices().get_mut(address) {
            tested.held = held.iter().map(ToString::to_string).collect();
            for (sum, by) in tested.moved.iter_mut().zip(moved) {
                *sum = sum.saturating_add(by);
            }
        }
    }

    /// Adds to `facts`, the device's Diagnose, what the Test page shows
    /// beyond it, and keeps reading the device for a while.
    pub(super) fn add_test_data(&self, address: &str, facts: &mut Value) {
        let now = Instant::now();
        let is_keys = matches!(facts["kind"].as_str(), Some("keyboard" | "mouse"));
        let mut devices = self.testing.devices();
        devices.retain(|_, t| now < t.until);
        let tested = devices.entry(address.to_owned()).or_insert_with(|| {
            info!("window: the Test page reads {address} while it's open");
            Tested {
                until: now,
                motion: None,
                motion_right: None,
                touches: None,
                sticks: None,
                held: Vec::new(),
                moved: [0; 3],
            }
        });
        tested.until = now + ASKED_FOR;
        self.testing.any.store(true, Ordering::Relaxed);
        facts["motion"] = json!(tested.motion);
        facts["motion_right"] = json!(tested.motion_right);
        facts["touches"] = json!(tested.touches);
        facts["sticks"] = json!(tested.sticks);
        if is_keys {
            facts["held"] = json!(tested.held);
            let [x, y, wheel] = std::mem::take(&mut tested.moved);
            facts["moved"] = json!({ "x": x, "y": y, "wheel": wheel });
        }
    }
}

/// `facts` for somebody who may see what is typed, or not.
pub(super) fn shown(mut facts: Value, may_see: bool) -> Value {
    if !may_see {
        without_keys(&mut facts);
    }
    facts
}

/// `facts` of a device with what the server it plays on says of its controls.
pub(super) fn with_controls(mut facts: Value, theirs: &Value) -> Value {
    for field in ["controls", "last_input_s"] {
        facts[field] = theirs[field].clone();
    }
    for field in [
        "motion",
        "motion_right",
        "touches",
        "sticks",
        "held",
        "moved",
        "keys_hidden",
    ] {
        // Only what they sent: one that isn't there means something too.
        match theirs.get(field).filter(|v| !v.is_null()) {
            Some(value) => facts[field] = value.clone(),
            None => {
                facts.as_object_mut().map(|f| f.remove(field));
            }
        }
    }
    facts
}

/// Takes out of a device's facts what is typed on it, for who may not see.
pub(super) fn without_keys(facts: &mut Value) {
    if let Some(facts) = facts.as_object_mut() {
        if facts.remove("held").is_some_and(|held| !held.is_null()) {
            facts.insert("keys_hidden".into(), json!(true));
        }
        facts.remove("moved");
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::web::logs::LogRing;
    use crate::web::settings::Config;

    const KEYS: &str = "28:CD:C1:00:00:A2";

    #[test]
    fn keys_are_read_only_while_asked_for_and_movement_is_told_once() {
        let shared = Shared::new(Config::default(), None, Arc::new(LogRing::default()));
        let held: Held = ["key:04".parse().unwrap()].into();
        shared.test_keys(KEYS, &held, [1, 1, 0]);
        assert!(!shared.tests_any(), "nobody asked");
        let mut facts = json!({"kind": "mouse"});
        shared.add_test_data(KEYS, &mut facts);
        assert_eq!(facts["held"], json!([]));
        assert!(shared.tests_any() && shared.tests(KEYS) && !shared.tests("other"));
        shared.test_keys(KEYS, &held, [2, -1, 0]);
        shared.test_keys(KEYS, &held, [2, -1, 1]);
        shared.add_test_data(KEYS, &mut facts);
        assert_eq!(facts["held"], json!(["key:04"]));
        assert_eq!(facts["moved"], json!({"x": 4, "y": -2, "wheel": 1}));
        shared.add_test_data(KEYS, &mut facts);
        assert_eq!(facts["moved"]["x"], 0);
        without_keys(&mut facts);
        assert_eq!(facts["held"], Value::Null);
        assert_eq!(facts["keys_hidden"], true);
        let mut pad = json!({"held": null, "controls": null});
        without_keys(&mut pad);
        assert_eq!(pad["keys_hidden"], Value::Null, "it has no keys");
        let here = json!({"link": "usb", "held": [], "controls": null});
        let pad = with_controls(here.clone(), &json!({"controls": {"a": 1}}));
        assert_eq!(
            shown(pad, false),
            json!({"link": "usb", "controls": {"a": 1}, "last_input_s": null})
        );
        let keys = with_controls(here, &json!({"held": ["key:04"]}));
        assert_eq!(shown(keys.clone(), true)["held"], json!(["key:04"]));
        assert_eq!(shown(keys, false)["held"], Value::Null);

        shared.testing.devices().get_mut(KEYS).unwrap().until = Instant::now();
        assert!(
            !shared.tests(KEYS) && !shared.tests_any(),
            "the page closed"
        );
        let mut pad = json!({"kind": "gamepad"});
        shared.add_test_data(KEYS, &mut pad);
        assert_eq!(pad["held"], Value::Null, "a controller has controls");
    }
}
