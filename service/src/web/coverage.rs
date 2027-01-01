//! The coverage map (docs/coverage.md): at each spot of the home, how strong
//! each node heard a controller there. The window measures and sends a spot
//! (`POST /api/v1/coverage`); this keeps them, in `coverage.toml` beside the
//! settings, and `state.coverage` lists them. Kept by the server they were
//! measured with.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use log::{info, warn};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::pairing::{refused, Refused};
use super::quick::new_id;
use super::Shared;
use crate::floor_plan::is_on_plan;
use crate::private_files;

// =============================================================================
// Constants
// =============================================================================

const FILE: &str = "coverage.toml";
const MAX_SPOTS: usize = 64;
const MAX_NODES: usize = 64;
/// The longest name of a spot or a device, in characters.
const MAX_NAME: usize = 48;
/// What a node's reading can be.
const DBM: std::ops::RangeInclusive<i8> = -120..=20;

// =============================================================================
// Types
// =============================================================================

/// One spot, as measured the last time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Spot {
    id: String,
    name: String,
    /// What was held there.
    device: String,
    /// Seconds since 1970.
    at: u64,
    /// Every node was asked, so one without a reading didn't hear it. Else
    /// only the node in use could say.
    all_nodes: bool,
    /// The nodes that could have heard it. Empty in spots of before 0.9.8,
    /// which don't say.
    #[serde(default)]
    asked: BTreeSet<String>,
    /// By node serial, dBm.
    readings: BTreeMap<String, i8>,
    /// Where it is on the floor plan, if the owner said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    place: Option<Place>,
}

/// A place on the floor plan ([`crate::floor_plan`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Place {
    /// The floor's id.
    floor: String,
    x: i32,
    y: i32,
}

impl Place {
    fn checked(self) -> Result<Self, Refused> {
        let named = (1..=MAX_NAME).contains(&self.floor.chars().count());
        if named && is_on_plan(self.x, self.y) {
            return Ok(self);
        }
        Err(refused(400, "That place isn't on the floor plan"))
    }
}

/// What the window sends.
#[derive(Debug, Deserialize)]
struct Measured {
    name: String,
    device: String,
    all_nodes: bool,
    #[serde(default)]
    asked: BTreeSet<String>,
    readings: BTreeMap<String, i8>,
    /// Without one, a spot measured again stays where it is.
    #[serde(default)]
    place: Option<Place>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Kept {
    #[serde(default)]
    spots: Vec<Spot>,
}

/// The spots, read from the file on first use.
#[derive(Debug, Default)]
pub struct Coverage {
    kept: Mutex<Option<Kept>>,
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// The spots, as the state lists them: in the order they were added.
    pub(super) fn coverage_json(&self) -> Value {
        self.with_spots(|spots| json!(spots))
    }

    /// `POST /api/v1/coverage`: a spot, in place of the one of that name.
    ///
    /// # Errors
    /// [`Refused`]: 400 for one that isn't valid, 409 when there are too
    /// many, 500 if it can't be saved.
    pub(super) fn add_spot(&self, body: &Value) -> Result<Value, Refused> {
        let measured: Measured = serde_json::from_value(body.clone())
            .map_err(|_| refused(400, "send the spot's name, device and readings"))?;
        let name = measured.name.trim().to_owned();
        let named = |text: &str| (1..=MAX_NAME).contains(&text.chars().count());
        if !named(&name) {
            return Err(refused(400, "A spot's name has 1 to 48 characters"));
        }
        let readings = measured.readings;
        // A label can be longer than a spot's name: it's only shown.
        let device: String = measured.device.chars().take(MAX_NAME).collect();
        if !named(&device)
            || readings.len() > MAX_NODES
            || measured.asked.len() > MAX_NODES
            || !measured.asked.iter().all(|node| named(node))
            || readings
                .iter()
                .any(|(node, dbm)| !named(node) || !DBM.contains(dbm))
        {
            return Err(refused(400, "Those readings can't be right"));
        }
        if readings.is_empty() && !measured.all_nodes {
            return Err(refused(400, "There are no readings to keep"));
        }
        let place = measured.place.map(Place::checked).transpose()?;
        let new = new_id()?;
        let id = self.with_spots(|spots| {
            let same = spots
                .iter()
                .position(|s| s.name.to_lowercase() == name.to_lowercase());
            if same.is_none() && spots.len() >= MAX_SPOTS {
                return Err(refused(409, "There are 64 spots. Remove one first."));
            }
            let spot = Spot {
                id: same.map_or(new, |at| spots[at].id.clone()),
                name,
                device,
                at: seconds(SystemTime::now()),
                all_nodes: measured.all_nodes,
                asked: measured.asked,
                readings,
                place: place.or_else(|| same.and_then(|at| spots[at].place.clone())),
            };
            let id = spot.id.clone();
            match same {
                Some(at) => spots[at] = spot,
                None => spots.push(spot),
            }
            Ok(id)
        })?;
        self.save_spots()?;
        info!("window: coverage: spot {id} measured");
        Ok(json!({ "id": id }))
    }

    /// `PATCH /api/v1/coverage/<id>` `{"place": {"floor", "x", "y"}}`, or null
    /// to take it off the floor plan.
    ///
    /// # Errors
    /// [`Refused`]: 400, 404, or 500 if it can't be saved.
    pub(super) fn place_spot(&self, id: &str, body: &Value) -> Result<Value, Refused> {
        let place = match &body["place"] {
            Value::Null => None,
            place => Some(
                Place::deserialize(place)
                    .map_err(|_| refused(400, "send the spot's place"))?
                    .checked()?,
            ),
        };
        let found = self.with_spots(|spots| {
            let spot = spots.iter_mut().find(|s| s.id == id);
            spot.map(|spot| spot.place = place).is_some()
        });
        if !found {
            return Err(refused(404, "There's no such spot"));
        }
        self.save_spots()?;
        Ok(json!({}))
    }

    /// `DELETE /api/v1/coverage/<id>`, or all of them without an id.
    ///
    /// # Errors
    /// [`Refused`]: 404, or 500 if it can't be saved.
    pub(super) fn remove_spot(&self, id: Option<&str>) -> Result<Value, Refused> {
        let found = self.with_spots(|spots| {
            let before = spots.len();
            spots.retain(|s| id.is_some_and(|id| s.id != id));
            spots.len() < before
        });
        if !found && id.is_some() {
            return Err(refused(404, "There's no such spot"));
        }
        self.save_spots()?;
        Ok(json!({}))
    }
}

// =============================================================================
// Helpers
// =============================================================================

impl Coverage {
    fn kept(&self) -> MutexGuard<'_, Option<Kept>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Shared {
    fn coverage_path(&self) -> Option<PathBuf> {
        self.config_path.as_ref().map(|p| p.with_file_name(FILE))
    }

    fn with_spots<T>(&self, then: impl FnOnce(&mut Vec<Spot>) -> T) -> T {
        let mut kept = self.coverage.kept();
        then(&mut kept.get_or_insert_with(|| self.read_spots()).spots)
    }

    fn read_spots(&self) -> Kept {
        let path = self.coverage_path();
        let Some((path, text)) =
            path.and_then(|p| private_files::read_to_string(&p).ok().map(|text| (p, text)))
        else {
            return Kept::default(); // none yet
        };
        toml::from_str(&text).unwrap_or_else(|e| {
            warn!("ignoring {}: {e}", path.display());
            Kept::default()
        })
    }

    fn save_spots(&self) -> Result<(), Refused> {
        let Some(path) = self.coverage_path() else {
            return Ok(());
        };
        let kept = self.coverage.kept();
        let text = toml::to_string_pretty(kept.as_ref().unwrap_or(&Kept::default()))
            .map_err(|e| e.to_string());
        text.and_then(|text| {
            private_files::write_private(&path, text.as_bytes()).map_err(|e| e.to_string())
        })
        .map_err(|e| {
            warn!("can't save {}: {e}", path.display());
            refused(500, "The spots couldn't be saved")
        })
    }
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::web::settings::Config;

    #[test]
    fn spots_are_kept_replaced_by_name_and_removed() {
        let dir = std::env::temp_dir().join(format!("blueteeth-coverage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let open = || {
            let path = Some(dir.join("config.toml"));
            Shared::new(Config::default(), path, std::sync::Arc::default())
        };
        let shared = open();
        let spot = |name: &str, dbm: i32| json!({"name": name, "device": "Pad", "all_nodes": true, "readings": {"N1": dbm}});
        let sofa = shared.add_spot(&spot("Sofa", -60)).unwrap();
        shared.add_spot(&spot("Garden", -88)).unwrap();
        assert_eq!(shared.add_spot(&spot(" sofa ", -55)).unwrap(), sofa);
        for bad in [spot("", -60), spot("Attic", 300), json!({"name": "Attic"})] {
            assert_eq!(shared.add_spot(&bad).unwrap_err().status, 400);
        }
        let mut silent = spot("Shed", -60);
        silent["readings"] = json!({});
        assert!(shared.add_spot(&silent).is_ok(), "no node hears it there");
        silent["all_nodes"] = json!(false);
        assert_eq!(shared.add_spot(&silent).unwrap_err().status, 400);

        let id = sofa["id"].as_str().unwrap();
        let place = json!({"place": {"floor": "g", "x": 40, "y": -80}});
        shared.place_spot(id, &place).unwrap();
        shared.add_spot(&spot("Sofa", -55)).unwrap(); // it stays there
        assert_eq!(shared.place_spot("x", &place).unwrap_err().status, 404);
        let far = json!({"place": {"floor": "g", "x": 40, "y": 90_000}});
        assert_eq!(shared.place_spot(id, &far).unwrap_err().status, 400);

        let again = open();
        let spots = again.coverage_json();
        assert_eq!(spots.as_array().unwrap().len(), 3);
        assert_eq!(spots[0]["readings"]["N1"], -55);
        assert_eq!(spots[0]["place"], place["place"]);
        again.remove_spot(sofa["id"].as_str()).unwrap();
        assert_eq!(
            again.remove_spot(sofa["id"].as_str()).unwrap_err().status,
            404
        );
        again.remove_spot(None).unwrap();
        assert_eq!(open().coverage_json(), json!([]));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
