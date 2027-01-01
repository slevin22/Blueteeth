//! The floor plan ([`crate::floor_plan`]): `POST /api/v1/floor-plan`
//! `{"floors": [[id, {"name", "parts", "at"}], …]}`, the lowest first, puts a
//! new one in place of the old. The state has it as `floor_plan`, the same
//! list. Every server of the cluster has the same.

use serde_json::{json, Value};

use super::pairing::Refused;
use super::settings::Config;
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
    /// [`Refused`]: 400 for one that isn't valid, 500 if it can't be saved.
    pub fn set_floor_plan(&self, body: &Value) -> Result<Value, Refused> {
        self.edit_settings(|c| c.set_floor_plan(&body["floors"]))?;
        Ok(json!({}))
    }
}
