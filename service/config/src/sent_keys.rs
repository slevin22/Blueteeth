//! Keys that always go to one place (docs/quick-switching.md): buttons on a
//! device that press a key on a certain PC or TV box, wherever the device
//! plays.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::quick_switch::{Button, Held};
use crate::settings::{
    few, merged, problem, within, Config, QuickSwitch, SettingsError, MAX_BUTTONS, MAX_HOLD_MS,
};
use crate::traits::Traits;
use crate::tvs::tv_of;

/// The most there can be.
pub const MAX_SENT_KEYS: usize = 32;
/// The last media key that can be pressed, as much as the virtual keyboard
/// and a TV box take.
pub const LAST_MEDIA: u16 = 0x3FF;

/// One of them, keyed by its id.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SentKeys {
    /// The owner's name for it.
    pub name: String,
    /// The device its buttons are on, by address. Empty with `device_match`.
    pub device: String,
    /// Instead: any device of a kind, as in [`QuickSwitch::device_match`].
    pub device_match: String,
    /// The devices of that kind it doesn't hold for.
    pub device_except: Vec<String>,
    /// The buttons that must be down together, sorted.
    pub buttons: Vec<String>,
    /// How long they must be held, ms. 0: at once, and the keys are held as
    /// long as they are; otherwise they're pressed once.
    pub hold_ms: u16,
    /// Where: a computer's id, or `tv:<id>`.
    pub place: String,
    /// The keys pressed there together ([`Button::Key`], [`Button::Media`]);
    /// empty: the one key that `buttons` is.
    pub keys: Vec<String>,
    /// A single key goes to where the device plays as well.
    pub also: bool,
}

fn parsed(list: &[String]) -> Held {
    list.iter().filter_map(|b| b.parse().ok()).collect()
}

fn is_key(button: Button) -> bool {
    match button {
        Button::Key(_) => true,
        Button::Media(usage) => usage <= LAST_MEDIA,
        _ => false,
    }
}

impl SentKeys {
    /// The buttons looked for, as a quick switch has them.
    fn pressing(&self) -> QuickSwitch {
        QuickSwitch {
            name: self.name.clone(),
            device: self.device.clone(),
            device_match: self.device_match.clone(),
            device_except: self.device_except.clone(),
            buttons: self.buttons.clone(),
            hold_ms: self.hold_ms,
            ..QuickSwitch::default()
        }
    }

    fn checked(mut self) -> Result<Self, SettingsError> {
        let mut pressing = self.pressing();
        if pressing.device_match.is_empty() {
            pressing.devices = vec![pressing.device.clone()]; // what a quick switch needs
        }
        let pressing = pressing.checked()?;
        self.name = pressing.name;
        self.device = pressing.device;
        self.device_match = pressing.device_match;
        self.device_except = pressing.device_except;
        self.buttons = pressing.buttons;
        within("hold_ms", self.hold_ms, 0, MAX_HOLD_MS)?;
        if !crate::computer_id::is_computer_id(&self.place) && tv_of(&self.place).is_none() {
            return Err(problem("place", "must be a PC or a TV box"));
        }
        few("keys", &self.keys, 0, MAX_BUTTONS)?;
        let keys = parsed(&self.keys);
        if keys.len() != self.keys.len() || !keys.iter().all(|key| is_key(*key)) {
            return Err(problem("keys", "must be keys or media keys"));
        }
        self.keys = keys.iter().map(ToString::to_string).collect();
        if self.keys.is_empty() && self.single().is_none() {
            return Err(problem(
                "keys",
                "must say what to press, as its buttons aren't a single key",
            ));
        }
        Ok(self)
    }

    /// The one key that its buttons are, if they are.
    fn single(&self) -> Option<Button> {
        let held = self.held();
        let one = held.first().copied().filter(|_| held.len() == 1);
        one.filter(|b| is_key(*b))
    }

    /// Whether it can be used: as [`QuickSwitch::complete`].
    #[must_use]
    pub fn complete(&self) -> bool {
        self.clone().checked().is_ok_and(|checked| checked == *self)
    }

    /// Whether its buttons are looked for on the device at `address`.
    #[must_use]
    pub fn pressed_on(&self, address: &str, traits: &Traits) -> bool {
        self.pressing().pressed_on(address, traits)
    }

    /// Its buttons.
    #[must_use]
    pub fn held(&self) -> Held {
        parsed(&self.buttons)
    }

    /// What is pressed at its place.
    #[must_use]
    pub fn pressed(&self) -> Held {
        if self.keys.is_empty() {
            self.single().into_iter().collect()
        } else {
            parsed(&self.keys)
        }
    }

    /// Whether its key is kept from where the device plays. Not a
    /// combination's, nor one that must be held: until that is clear, each
    /// press would have to wait.
    #[must_use]
    pub fn keeps(&self) -> bool {
        !self.also && self.hold_ms == 0 && self.single().is_some()
    }
}

impl Config {
    /// Changes the one with this `id`, or adds it.
    ///
    /// # Errors
    /// [`SettingsError`]: the first thing in it that isn't allowed.
    pub fn patch_sent_keys(&mut self, id: &str, patch: &Value) -> Result<(), SettingsError> {
        let current = self.sent_keys.get(id).cloned().unwrap_or_default();
        let next = merged(&current, patch)?.checked()?;
        self.sent_keys.insert(id.to_owned(), next);
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn what_is_pressed_and_what_is_kept_back() {
        let mut config = Config::default();
        let knob = json!({ "name": "Volume", "device": "58:2f:40:00:00:d3",
            "buttons": ["media:00E9"], "place": "tv:0a0b0c0d" });
        config.patch_sent_keys("a", &knob).unwrap();
        let one = &config.sent_keys["a"];
        assert!(one.complete() && one.keeps());
        assert_eq!(one.pressed(), Held::from([Button::Media(0xE9)]));
        assert!(one.pressed_on("58:2F:40:00:00:D3", &Traits::of_state(&json!({}))));
        config
            .patch_sent_keys("a", &json!({ "also": true }))
            .unwrap();
        assert!(!config.sent_keys["a"].keeps());

        let mut no = |patch| config.patch_sent_keys("a", &patch).is_err();
        assert!(no(json!({ "buttons": ["pad:LB", "pad:RB"] })), "what?");
        assert!(no(json!({ "keys": ["pad:A"] })));
        assert!(no(json!({ "keys": ["media:0FFF"] })));
        assert!(no(json!({ "place": "node:E1" })), "a console has no keys");
        let combination = json!({ "buttons": ["pad:LB", "pad:RB"], "keys": ["media:00E2"] });
        config.patch_sent_keys("a", &combination).unwrap();
        assert!(!config.sent_keys["a"].keeps());
    }
}
