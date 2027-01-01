//! Button profiles' side of the window (docs/button-profiles.md): `POST
//! /api/v1/button-profiles` `{"name", "buttons", "turbo", "macros"}` adds one (answers
//! `{"id"}`), `PATCH` and `DELETE /api/v1/button-profiles/<id>` change and
//! remove it. A device takes one with `buttons` and `buttons_on` in its
//! settings. What they do to a report is in `crate::profile::remap`.

// =============================================================================
// Imports
// =============================================================================

use log::info;
use serde_json::{json, Value};

use super::pairing::{refused, Refused};
use super::quick::new_id;
use super::Shared;

// =============================================================================
// Constants
// =============================================================================

/// The most button profiles.
const MAX_PROFILES: usize = 64;

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// The button profiles, as the state lists them.
    #[must_use]
    pub fn button_profiles_json(&self) -> Value {
        self.config()
            .button_profiles
            .iter()
            .map(|(id, p)| {
                json!({
                    "id": id, "name": p.name, "buttons": p.buttons,
                    "turbo": p.turbo, "macros": p.macros,
                })
            })
            .collect()
    }

    /// `POST /api/v1/button-profiles`.
    ///
    /// # Errors
    /// [`Refused`]: 400 for one that isn't valid, 409 when there are too
    /// many, 500 if it can't be saved.
    pub fn add_button_profile(&self, body: &Value) -> Result<Value, Refused> {
        if self.config().button_profiles.len() >= MAX_PROFILES {
            return Err(refused(
                409,
                "There are 64 button profiles. Remove one first.",
            ));
        }
        let id = new_id()?;
        self.edit_settings(|c| c.patch_button_profile(&id, body))?;
        info!("window: button profile {id} added");
        self.presentation_changed();
        Ok(json!({ "id": id }))
    }

    /// `PATCH /api/v1/button-profiles/<id>`.
    ///
    /// # Errors
    /// [`Refused`]: 404, or as [`Self::add_button_profile`].
    pub fn patch_button_profile(&self, id: &str, body: &Value) -> Result<Value, Refused> {
        if !self.config().button_profiles.contains_key(id) {
            return Err(refused(404, "There's no such button profile"));
        }
        self.edit_settings(|c| c.patch_button_profile(id, body))?;
        info!("window: button profile {id} changed");
        self.presentation_changed();
        Ok(json!({ "id": id }))
    }

    /// `DELETE /api/v1/button-profiles/<id>`.
    ///
    /// # Errors
    /// [`Refused`]: 404, or 500 if the settings can't be saved.
    pub fn remove_button_profile(&self, id: &str) -> Result<Value, Refused> {
        let removed = self.edit_settings(|c| Ok(c.remove_button_profile(id)))?;
        if !removed.value {
            return Err(refused(404, "There's no such button profile"));
        }
        info!("window: button profile {id} removed");
        self.presentation_changed();
        Ok(json!({}))
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::profile::remap::ButtonMap;
    use crate::web::settings::Config;

    const PAD: &str = "28:CD:C1:00:00:A1";
    const DESK: &str = "RC00000000000002";

    #[test]
    fn a_device_takes_its_profile_and_another_one_per_computer() {
        let shared = Shared::new(Config::default(), None, std::sync::Arc::default());
        let add = |body: Value| shared.add_button_profile(&body).unwrap()["id"].clone();
        let swap = add(json!({"name": "Swap", "buttons": {"A": "B", "B": "A", "X": "X"}}));
        let off = add(json!({"name": "No guide", "buttons": {"Guide": "none"}}));
        let kept = &shared.button_profiles_json();
        assert!(kept.to_string().contains(r#"{"A":"B","B":"A"}"#), "{kept}");
        for bad in [
            json!({"name": " ", "buttons": {}}),
            json!({"name": "swap", "buttons": {}}),
            json!({"name": "Odd", "buttons": {"A": "Paddle"}}),
            json!({"name": "Fast", "turbo": {"A": 60}}),
            json!({"name": "Both", "turbo": {"A": 5}, "macros": {"A": [{"buttons": ["B"], "hold": 50}]}}),
            json!({"name": "None", "macros": {"A": [{"buttons": [], "hold": 50}]}}),
        ] {
            assert_eq!(shared.add_button_profile(&bad).unwrap_err().status, 400);
        }

        let wear = |patch: Value| shared.patch_device(PAD, &patch, "test");
        wear(json!({"buttons": swap, "buttons_on": {DESK: off}})).unwrap();
        assert!(wear(json!({"buttons": "0000ffff"})).is_err());
        let map = |id: &str| shared.config().tuning(PAD, id).buttons;
        let wanted = |from: &str, to: &str| ButtonMap::new(&[(from.into(), to.into())].into());
        assert_eq!(map(DESK), wanted("Guide", "none"));
        assert!(!map("RC00000000000009").is_plain());
        wear(json!({"buttons_on": {DESK: "none"}})).unwrap();
        assert!(map(DESK).is_plain());
        wear(json!({"buttons_on": {DESK: ""}})).unwrap();
        assert!(!map(DESK).is_plain());

        // Turbo and macros come with the profile.
        let acts = || !shared.config().actions(PAD, DESK).is_empty();
        assert!(!acts());
        let fast = json!({"turbo": {"RT": 10},
                          "macros": {"Y": [{"buttons": ["A", "B"], "hold": 50, "wait": 30}]}});
        shared
            .patch_button_profile(swap.as_str().unwrap(), &fast)
            .unwrap();
        assert!(acts() && !map(DESK).is_plain(), "the buttons stay");

        // The change replaces the buttons, and removing it lets go of it.
        let id = swap.as_str().unwrap();
        shared
            .patch_button_profile(id, &json!({"buttons": {"Y": "X"}}))
            .unwrap();
        assert_eq!(map(DESK), wanted("Y", "X"));
        shared.remove_button_profile(id).unwrap();
        assert!(map(DESK).is_plain());
        assert_eq!(shared.config().device(PAD).buttons, "");
        assert_eq!(shared.remove_button_profile(id).unwrap_err().status, 404);
    }
}
