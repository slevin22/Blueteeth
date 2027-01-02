//! What the nodes that are controllers play on, by name
//! ([`crate::console_names`]): `POST /api/v1/console-names` `{"name", "kind",
//! "nodes", "usb", "bluetooth_first"}` adds one (answers `{"id"}`), `PATCH` and `DELETE
//! /api/v1/console-names/<id>` change and remove it. Removing one only takes
//! its name away: its nodes stay what they are.

use log::info;
use serde_json::{json, Value};

use super::pairing::{refused, Refused};
use super::quick::new_id;
use super::settings::Config;
use super::Shared;
use crate::console_names::MAX_CONSOLES;

fn no_such() -> Refused {
    refused(404, "There's no such console")
}

/// The consoles, as the state lists them.
pub(super) fn names_json(config: &Config) -> Value {
    let all = config.console_names.iter();
    all.map(|(id, one)| {
        json!({"id": id, "name": one.name, "kind": one.kind, "nodes": one.nodes,
        "usb": one.usb, "bluetooth_first": one.bluetooth_first})
    })
    .collect()
}

impl Shared {
    /// `POST /api/v1/console-names`.
    ///
    /// # Errors
    /// [`Refused`]: 400 for one that isn't valid, 409 when there are
    /// [`MAX_CONSOLES`], 500 if it can't be saved.
    pub fn add_console_name(&self, body: &Value) -> Result<Value, Refused> {
        if self.config().console_names.len() >= MAX_CONSOLES {
            let why = format!("There can be {MAX_CONSOLES} of these. Remove one first.");
            return Err(refused(409, why));
        }
        let id = new_id()?;
        self.edit_settings(|c| c.patch_console_name(&id, body))?;
        info!("window: console {id} added");
        Ok(json!({ "id": id }))
    }

    /// `PATCH /api/v1/console-names/<id>`.
    ///
    /// # Errors
    /// [`Refused`]: 404, or as [`Self::add_console_name`].
    pub fn patch_console_name(&self, id: &str, body: &Value) -> Result<Value, Refused> {
        if !self.config().console_names.contains_key(id) {
            return Err(no_such());
        }
        self.edit_settings(|c| c.patch_console_name(id, body))?;
        info!("window: console {id} changed");
        Ok(json!({ "id": id }))
    }

    /// `DELETE /api/v1/console-names/<id>`.
    ///
    /// # Errors
    /// [`Refused`]: 404, or 500 if the settings can't be saved.
    pub fn remove_console_name(&self, id: &str) -> Result<Value, Refused> {
        let removed = self.edit_settings(|c| Ok(c.console_names.remove(id).is_some()))?;
        if !removed.value {
            return Err(no_such());
        }
        info!("window: console {id} removed");
        Ok(json!({}))
    }
}
