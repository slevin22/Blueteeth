//! Console presets' side of the window (`crate::console::presets`): `POST
//! /api/v1/console-presets` `{"from", "name", …}` adds one (answers
//! `{"id"}`), `PATCH /api/v1/console-presets/<id>` changes one (a field set
//! to `null` is as in the built-in preset again), `POST …/<id>/reset` puts all
//! of it back, and `DELETE` removes one that was added. `POST
//! /api/v1/nodes/<serial>/settings` `{"console_preset"}` gives a node one, and
//! `{"console_own"}` changes the same fields for that node only (`null`: none).
//!
//! A node gets its preset (`protocol/tunnel.md` §13 key `0x13`) when it lists
//! its settings and whenever they change here.

// =============================================================================
// Imports
// =============================================================================

use log::{debug, info};
use serde_json::{json, Value};

use super::pairing::{refused, Refused};
use super::quick::new_id;
use super::settings::Config;
use super::Shared;
use crate::console::presets::{ConsolePreset, BUILT_IN};

// =============================================================================
// Constants
// =============================================================================

/// The most presets added.
const MAX_ADDED: usize = 32;

// =============================================================================
// Public API
// =============================================================================

/// The presets, as the state lists them: the built-in ones, then those
/// added, by name.
#[must_use]
pub fn presets_json(config: &Config) -> Value {
    let plain = ConsolePreset::default();
    let grips = config.grip_colours();
    let mut all: Vec<Value> = BUILT_IN
        .iter()
        .map(|b| {
            config
                .console_presets
                .get(b.id)
                .unwrap_or(&plain)
                .json(b.id, &grips)
        })
        .collect();
    let mut added: Vec<Value> = config
        .console_presets
        .iter()
        .filter(|(_, preset)| !preset.from.is_empty())
        .map(|(id, preset)| preset.json(id, &grips))
        .collect();
    added.sort_by_key(|preset| preset["name"].as_str().unwrap_or_default().to_lowercase());
    all.append(&mut added);
    all.into()
}

impl Shared {
    /// `POST /api/v1/console-presets`.
    ///
    /// # Errors
    /// [`Refused`]: 400 for one that isn't valid, 409 when there are too
    /// many, 500 if it can't be saved.
    pub fn add_console_preset(&self, body: &Value) -> Result<Value, Refused> {
        let added = |config: &Config| {
            let all = config.console_presets.values();
            all.filter(|preset| !preset.from.is_empty()).count()
        };
        if added(&self.config()) >= MAX_ADDED {
            return Err(refused(
                409,
                "There are 32 presets of your own. Remove one first.",
            ));
        }
        let id = new_id()?;
        self.edit_settings(|c| c.patch_console_preset(&id, body))?;
        info!("window: console preset {id} added");
        Ok(json!({ "id": id }))
    }

    /// `PATCH /api/v1/console-presets/<id>`.
    ///
    /// # Errors
    /// [`Refused`]: 404, or as [`Self::add_console_preset`].
    pub fn patch_console_preset(&self, id: &str, body: &Value) -> Result<Value, Refused> {
        if !self.config().has_console_preset(id) {
            return Err(no_such());
        }
        self.edit_settings(|c| c.patch_console_preset(id, body))?;
        info!("window: console preset {id} changed");
        Ok(json!({ "id": id }))
    }

    /// `POST /api/v1/console-presets/<id>/reset`.
    ///
    /// # Errors
    /// [`Refused`]: 404, or 500 if the settings can't be saved.
    pub fn reset_console_preset(&self, id: &str) -> Result<Value, Refused> {
        if !self.config().has_console_preset(id) {
            return Err(no_such());
        }
        self.edit_settings(|c| {
            c.reset_console_preset(id);
            Ok(())
        })?;
        info!("window: console preset {id} put back as it was");
        Ok(json!({ "id": id }))
    }

    /// `DELETE /api/v1/console-presets/<id>`.
    ///
    /// # Errors
    /// [`Refused`]: 404, 409 for a built-in one, or 500 if the settings can't
    /// be saved.
    pub fn remove_console_preset(&self, id: &str) -> Result<Value, Refused> {
        if crate::console::presets::find(id).is_some() {
            return Err(refused(409, "A built-in preset can't be removed"));
        }
        let removed = self.edit_settings(|c| Ok(c.remove_console_preset(id)))?;
        if !removed.value {
            return Err(no_such());
        }
        info!("window: console preset {id} removed");
        Ok(json!({}))
    }

    /// The settings changed, or a node listed its own: each node connected
    /// gets its preset, if it has another and takes one (firmware 0.20.0).
    /// Takes the settings already locked, as the caller has them.
    pub fn console_presets_listed(&self, config: &Config) {
        let connected: Vec<String> = self.outputs().keys().cloned().collect();
        for serial in connected {
            let options = config.console_options(&serial);
            let pad = self.radio().is_pad(&serial);
            if pad {
                self.pad_listed(&serial, config);
            }
            // One that passes a device on has no place for others.
            let most = if config.pads.contains_key(&serial) {
                0
            } else if pad {
                1
            } else {
                usize::from(options.controllers)
            };
            let send = self.radio().one_setting_for(&serial, &options.setting());
            if let Some(message) = send {
                debug!("node {serial}: sending what its console is shown");
                self.send_to_node(&serial, message);
            }
            self.consoles().set_most(&serial, most);
            self.consoles().set_colours(&serial, options.rgb());
        }
    }
}

// =============================================================================
// Helpers
// =============================================================================

fn no_such() -> Refused {
    refused(404, "There's no such console preset")
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use std::sync::mpsc;

    use super::*;
    use crate::console::presets::Kind;
    use crate::tunnel::message::{setting, Message, NodeSetting};

    const NODE: &str = "28CDC10000A1";
    const PAD: &str = "28:CD:C1:00:00:A1";

    fn shared() -> Shared {
        Shared::new(Config::default(), None, std::sync::Arc::default())
    }

    #[test]
    fn presets_are_changed_added_put_back_and_removed() {
        let shared = shared();
        let names = |shared: &Shared| {
            let all = presets_json(&shared.config());
            let name = |p: &Value| p["name"].as_str().unwrap().to_owned();
            all.as_array().unwrap().iter().map(name).collect::<Vec<_>>()
        };
        assert_eq!(names(&shared).len(), BUILT_IN.len());
        let one = |id: &str| {
            let all = presets_json(&shared.config());
            let mut all = all.as_array().unwrap().iter();
            all.find(|p| p["id"] == id).cloned().unwrap()
        };

        let change = json!({"controllers": 2, "faces": "label"});
        shared.patch_console_preset("switch2", &change).unwrap();
        assert_eq!(one("switch2")["controllers"], 2);
        assert_eq!(one("switch2")["changed"], true);
        let half = json!({"controllers": null});
        shared.patch_console_preset("switch2", &half).unwrap();
        assert_eq!(one("switch2")["controllers"], 4);
        assert_eq!(one("switch2")["faces"], "label");
        shared.reset_console_preset("switch2").unwrap();
        assert_eq!(one("switch2")["changed"], false);
        assert!(shared.config().console_presets.is_empty(), "nothing kept");

        let mine = json!({"name": "Mine", "from": "pc", "controllers": 1});
        let id = shared.add_console_preset(&mine).unwrap()["id"].clone();
        let id = id.as_str().unwrap();
        assert_eq!(one(id)["shows_as"], "xbox360");
        assert_eq!(names(&shared).last().unwrap(), "Mine");
        for bad in [
            json!({"name": "mine", "from": "pc"}), // taken
            json!({"name": "pc", "from": "ps3"}),
            json!({"name": "Other", "from": "ps5"}),
            json!({"name": "Other", "from": "pc", "motion": true}),
        ] {
            assert_eq!(shared.add_console_preset(&bad).unwrap_err().status, 400);
        }
        // Its node goes on with the built-in one it was made from.
        shared.config().set_node_console(NODE, id);
        shared.remove_console_preset(id).unwrap();
        assert_eq!(shared.config().console_options(NODE).kind, Kind::Xbox360);
        assert_eq!(shared.remove_console_preset(id).unwrap_err().status, 404);
        assert_eq!(shared.remove_console_preset("pc").unwrap_err().status, 409);
        assert_eq!(shared.reset_console_preset(id).unwrap_err().status, 404);
    }

    #[test]
    fn a_node_gets_its_preset_if_it_takes_one() {
        let shared = shared();
        shared
            .model()
            .node_found(NODE, crate::web::model::Link::Usb);
        let (outputs, sent) = mpsc::channel();
        shared.node_attached(NODE, outputs);
        let kinds = |sent: &mpsc::Receiver<Message>| {
            sent.try_iter()
                .filter_map(|message| match message {
                    Message::NodeSettings(list) => {
                        list.into_iter().find(|s| s.key == setting::CONSOLE_KINDS)
                    }
                    _ => None,
                })
                .map(|setting| setting.value[..2].to_vec())
                .collect::<Vec<_>>()
        };
        shared
            .edit_settings(|c| {
                c.set_node_console(NODE, "pc");
                Ok(())
            })
            .unwrap();
        assert!(kinds(&sent).is_empty(), "it hasn't listed its settings");
        let older = vec![NodeSetting::byte(setting::USB_PORT, 1)];
        shared.radio_message(NODE, Message::NodeSettings(older));
        assert!(kinds(&sent).is_empty(), "its firmware is too old");

        let listed = Config::default().console_options(NODE).setting();
        shared.radio_message(NODE, Message::NodeSettings(vec![listed.clone()]));
        assert_eq!(kinds(&sent), [[1, 4]]);
        shared.radio_message(NODE, Message::NodeSettings(vec![listed]));
        assert!(kinds(&sent).is_empty(), "it wouldn't take it: once");
        shared
            .patch_console_preset("pc", &json!({"controllers": 2}))
            .unwrap();
        assert_eq!(kinds(&sent), [[1, 2]]);
    }

    #[test]
    fn a_nodes_own_changes_leave_its_preset_alone() {
        const OTHER: &str = "28CDC10000A2";
        let shared = shared();
        let own = |serial: &str, patch: Value| {
            shared.edit_settings(|c| c.patch_console_own(serial, Some(&patch)))
        };
        let options = |serial: &str| shared.config().console_options(serial);
        let presets = presets_json(&shared.config());

        own(NODE, json!({"controllers": 2, "faces": "label"})).unwrap();
        assert_eq!(options(NODE).controllers, 2);
        assert_eq!(options(NODE).faces, "label");
        assert_eq!(options(OTHER), Config::default().console_options(OTHER));
        assert_eq!(presets_json(&shared.config()), presets);

        // What it didn't change follows the preset, and `null` does again.
        let change = json!({"controllers": 3, "faces": "position"});
        shared.patch_console_preset("switch2", &change).unwrap();
        assert_eq!(options(NODE).controllers, 2);
        own(NODE, json!({"controllers": null})).unwrap();
        assert_eq!(options(NODE).controllers, 3);
        assert_eq!(options(NODE).faces, "label");
        // Another kind has its own most; one as in the preset isn't kept.
        own(NODE, json!({"shows_as": "xbox360"})).unwrap();
        assert_eq!(options(NODE).controllers, 4);
        own(NODE, json!({"shows_as": "pro", "faces": "position"})).unwrap();
        assert!(shared.config().console_own.is_empty());

        for bad in [
            json!({"name": "Mine"}),
            json!({"from": "pc"}),
            json!({"controllers": 5}),
            json!({"shows_as": "dualshock3", "controllers": 2}),
            json!({"motion": true}),
        ] {
            assert!(own(NODE, bad).is_err());
        }
        // Another console starts from its preset; the same one again doesn't.
        own(NODE, json!({"controllers": 1})).unwrap();
        shared.config().set_node_console(NODE, "switch2");
        assert_eq!(options(NODE).controllers, 1);
        shared.config().set_node_console(NODE, "pc");
        assert_eq!(options(NODE).controllers, 4);
        // As the window sends it, and all of it put back.
        shared
            .model()
            .node_found(NODE, crate::web::model::Link::Usb);
        let sent = |body: Value| {
            let change = serde_json::from_value(body).unwrap();
            shared.change_node(NODE, &change)
        };
        sent(json!({"console_preset": "wiiu", "console_own": {"controllers": 2}})).unwrap();
        assert_eq!(options(NODE).kind, Kind::GameCube);
        assert_eq!(options(NODE).controllers, 2);
        let bad = json!({"console_own": {"controllers": 9}});
        assert_eq!(sent(bad).unwrap_err().status, 400);
        sent(json!({"console_own": null})).unwrap();
        assert_eq!(options(NODE).controllers, 4);
        assert!(shared.config().console_own.is_empty());
    }

    #[test]
    fn a_devices_buttons_go_by_its_consoles_preset() {
        let shared = shared();
        let there = json!({"computer": format!("node:{NODE}")});
        shared.patch_device(PAD, &there, "test").unwrap();
        let tuning = || shared.config().tuning(PAD, "");
        assert_eq!(tuning().console, Kind::Pro);
        let as_nintendo = shared.config().settings.controllers.nintendo_layout == "label";
        assert_eq!(tuning().console_by_label, as_nintendo);
        for (faces, by_label) in [("position", false), ("label", true)] {
            shared
                .patch_console_preset("switch2", &json!({ "faces": faces }))
                .unwrap();
            assert_eq!(tuning().console_by_label, by_label);
        }
        shared.config().set_node_console(NODE, "wiiu");
        assert_eq!(tuning().console, Kind::GameCube);
    }
}
