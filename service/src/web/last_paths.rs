//! The way each device's input last took, for the map to show while the
//! device is asleep (docs/gui-plan.md §3.2).
//!
//! Every server notes it for itself of all the cluster's devices, as its
//! window lists them, and keeps it over a restart. One that was off meanwhile
//! knows an older way.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use log::warn;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::batteries::{save_private, seconds};
use super::{plays, Shared};

// =============================================================================
// Constants
// =============================================================================

const FILE: &str = "device-paths.toml";

// =============================================================================
// Types
// =============================================================================

/// How a device was connected, and where it played.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct LastPath {
    /// The node's serial.
    node: String,
    /// The server that held the node, by id.
    server: String,
    /// A computer's id, or another place as the device setting has it.
    plays_on: String,
    /// `classic` or `le`.
    transport: String,
    /// When it was last seen connected, in seconds since 1970.
    at: u64,
}

#[derive(Debug, Default)]
struct Known {
    paths: BTreeMap<String, LastPath>,
    /// Who was connected at the last look.
    here: BTreeSet<String>,
}

/// The last ways known, by the device's address.
#[derive(Debug, Default)]
pub struct LastPaths(Mutex<Known>);

// =============================================================================
// Helpers
// =============================================================================

impl LastPaths {
    fn known(&self) -> MutexGuard<'_, Known> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The way of the connected `device`, as `state` lists both; `None` without
/// a node, as a phone.
fn path_of(state: &Value, device: &Value, own_id: &str, at: u64) -> Option<LastPath> {
    let node = device["via"]["node"]
        .as_str()
        .or_else(|| device["node"].as_str())?;
    let holder = plays::list(&state["nodes"])
        .iter()
        .find(|n| n["serial"] == node && n["computer"] != true)?;
    Some(LastPath {
        node: node.to_owned(),
        server: holder["held_by"]["id"]
            .as_str()
            .unwrap_or(own_id)
            .to_owned(),
        plays_on: match device["console_node"].as_str() {
            Some(node) => format!("node:{node}"),
            None => plays::plays_at(device, own_id)?,
        },
        transport: device["transport"].as_str()?.to_owned(),
        at,
    })
}

impl Known {
    /// Takes in who is connected in `state`. Returns whether there's
    /// something to save: a new way, or a device that went.
    fn look(&mut self, state: &Value, own_id: &str, at: u64) -> bool {
        let connected = plays::list(&state["devices"]).iter().filter_map(|d| {
            let address = d["address"].as_str()?;
            let on = d["connected"] == true;
            on.then(|| Some((address.to_owned(), path_of(state, d, own_id, at)?)))?
        });
        let now: BTreeMap<String, LastPath> = connected.collect();
        let here: BTreeSet<String> = now.keys().cloned().collect();
        let mut save = self.here.iter().any(|address| !here.contains(address));
        for (address, path) in now {
            let same = |k: &LastPath| {
                (&k.node, &k.server, &k.plays_on, &k.transport)
                    == (&path.node, &path.server, &path.plays_on, &path.transport)
            };
            save |= !self.paths.get(&address).is_some_and(same);
            self.paths.insert(address, path);
        }
        self.here = here;
        save
    }
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    fn paths_file(&self) -> Option<PathBuf> {
        self.config_path.as_ref().map(|p| p.with_file_name(FILE))
    }

    /// Reads what was known before the restart.
    pub(super) fn load_last_paths(&self) {
        let Some(path) = self.paths_file() else {
            return;
        };
        let Ok(text) = crate::private_files::read_to_string(&path) else {
            return; // none yet
        };
        match toml::from_str(&text) {
            Ok(paths) => self.last_paths.known().paths = paths,
            Err(e) => warn!("ignoring {}: {e}", path.display()),
        }
    }

    /// Notes the ways in the whole `state`; saves them if there's news. Only
    /// those of the devices in `known` are kept, if it's given.
    pub(super) fn note_last_paths(
        &self,
        state: &Value,
        known: Option<&BTreeSet<&str>>,
        now: SystemTime,
    ) {
        let own = self.computers().own_id();
        let paths = {
            let mut all = self.last_paths.known();
            let mut save = all.look(state, &own, seconds(now));
            if let Some(known) = known {
                let before = all.paths.len();
                all.paths.retain(|a, _| known.contains(a.as_str()));
                save |= all.paths.len() != before;
            }
            save.then(|| all.paths.clone())
        };
        if let (Some(paths), Some(file)) = (paths, self.paths_file()) {
            save_private(&file, &paths);
        }
    }

    /// Gives each of the state's devices that isn't connected its
    /// `last_path`, if it's known.
    pub(super) fn add_last_paths(&self, state: &mut Value, now: SystemTime) {
        let all = self.last_paths.known();
        for device in plays::list_mut(&mut state["devices"]) {
            if device["connected"] == true {
                continue;
            }
            let path = device["address"].as_str().and_then(|a| all.paths.get(a));
            device["last_path"] = json!(path.map(|p| json!({
                "node": p.node, "server": p.server, "plays_on": p.plays_on,
                "transport": p.transport, "ago_s": seconds(now).saturating_sub(p.at),
            })));
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;
    use crate::web::settings::Config;

    const PAD: &str = "28:CD:C1:00:00:A1";

    fn state(connected: bool, plays_on: Value) -> Value {
        json!({
            "nodes": [
                { "serial": "A", "held_by": { "id": "RC02", "name": "DESK" } },
                { "serial": "RC02", "computer": true },
            ],
            // Plays here, through another server's node.
            "devices": [
                { "address": PAD, "connected": connected, "node": "RC02", "via": { "node": "A" },
                  "transport": "le", "plays_on": plays_on },
                { "address": "phone", "connected": true, "node": "RC01", "transport": "le" },
            ],
        })
    }

    #[test]
    fn a_way_is_known_while_its_device_is_asleep_and_after_a_restart() {
        let dir = std::env::temp_dir().join(format!("blueteeth-paths-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("settings.toml");
        let start = || {
            let shared = Shared::new(Config::default(), Some(config.clone()), Arc::default());
            shared.load_last_paths();
            shared
        };
        let at = |s| UNIX_EPOCH + Duration::from_secs(s);

        let shared = start();
        shared.note_last_paths(&state(true, json!("tv:0a0b0c0d")), None, at(1000));
        shared.note_last_paths(&state(true, json!("tv:0a0b0c0d")), None, at(1005));
        shared.note_last_paths(&state(false, Value::Null), None, at(1010));
        let shared = start();
        let mut asleep = state(false, Value::Null);
        shared.add_last_paths(&mut asleep, at(1065));
        assert_eq!(
            asleep["devices"][0]["last_path"],
            json!({ "node": "A", "server": "RC02", "plays_on": "tv:0a0b0c0d",
                    "transport": "le", "ago_s": 60 })
        );
        assert_eq!(asleep["devices"][1]["last_path"], Value::Null, "no node");
        shared.note_last_paths(&asleep, Some(&BTreeSet::new()), at(1070));
        let shared = start();
        shared.add_last_paths(&mut asleep, at(1070));
        assert_eq!(asleep["devices"][0]["last_path"], Value::Null, "forgotten");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn it_is_saved_only_for_another_way_or_when_a_device_goes() {
        let (mut known, own) = (Known::default(), "RC01");
        assert!(known.look(&state(true, Value::Null), own, 1));
        assert!(!known.look(&state(true, Value::Null), own, 2));
        assert!(known.look(&state(true, json!("RC03")), own, 3));
        assert!(known.look(&state(false, Value::Null), own, 4));
        assert!(!known.look(&state(false, Value::Null), own, 5));
        assert_eq!(known.paths[PAD].at, 3);
    }
}
