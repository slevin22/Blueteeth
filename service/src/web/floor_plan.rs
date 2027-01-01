//! The floor plan ([`crate::floor_plan`]): `POST /api/v1/floor-plan`
//! `{"floors": [[id, {"name", "parts", "at"}], …]}`, the lowest first, puts a
//! new one in place of the old; with `"from"`, the plan it was made of, only
//! if that is still the plan. The state has it as `floor_plan`, the same
//! list. Every server of the cluster has the same.

use serde_json::{json, Value};

use super::pairing::Refused;
use super::settings::{Config, SettingsError};
use super::Shared;

/// The floors, as the state lists them.
pub(super) fn plan_json(config: &Config) -> Value {
    let mut floors: Vec<_> = config.floor_plan.iter().collect();
    floors.sort_by_key(|(id, floor)| (floor.order, id.as_str()));
    let floor =
        |f: &crate::floor_plan::Floor| json!({"name": f.name, "parts": f.parts, "at": f.at});
    floors
        .into_iter()
        .map(|(id, f)| json!([id, floor(f)]))
        .collect()
}

impl Shared {
    /// `POST /api/v1/floor-plan`.
    ///
    /// # Errors
    /// [`Refused`]: 400 for one that isn't valid, 409 when the plan isn't the
    /// one this was made of any more, 500 if it can't be saved.
    pub fn set_floor_plan(&self, body: &Value) -> Result<Value, Refused> {
        // A window from before 0.9.8 doesn't say what it changed.
        let from = &body["from"];
        let mut other = false;
        let edited = self.edit_settings(|config| {
            other = !from.is_null() && *from != plan_json(config);
            if other {
                return Err(SettingsError::Shape(String::new()));
            }
            config.set_floor_plan(&body["floors"])
        });
        if other {
            return Err(Refused {
                status: 409,
                text: "Somebody else changed the floor plan. This is the plan now; \
                       make your change again."
                    .into(),
            });
        }
        Ok(json!({ "floors": plan_json(&edited?.after) }))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn a_plan_made_of_an_older_one_takes_nothing_away() {
        let shared = Shared::new(Config::default(), None, Arc::default());
        let floor = |name: &str| json!([["g", { "name": name, "parts": [], "at": {} }]]);
        let first = shared
            .set_floor_plan(&json!({ "floors": floor(" Ground "), "from": [] }))
            .unwrap();
        assert_eq!(first["floors"], floor("Ground"), "as it's kept");
        let next = json!({ "floors": floor("Den"), "from": first["floors"] });
        shared.set_floor_plan(&next).unwrap();
        // The second window still has the first plan.
        let refused = shared.set_floor_plan(&next).unwrap_err();
        assert_eq!(refused.status, 409);
        assert_eq!(plan_json(&shared.config()), floor("Den"));
        shared
            .set_floor_plan(&json!({ "floors": floor("Old window") }))
            .unwrap();
    }
}
