//! The battery level each device last said, kept after it goes to sleep, for
//! the Devices page.
//!
//! Only the PC a device plays on reads its battery. Every server tells the
//! others the levels it knows in its status, and each keeps the newest, in
//! `device-batteries.toml` beside the settings. The state's devices have
//! `last_battery`: `{"percent", "ago_s"}`, or null.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use log::warn;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::Shared;

// =============================================================================
// Constants
// =============================================================================

const FILE: &str = "device-batteries.toml";

/// How often the connected devices are looked at.
const EVERY: Duration = Duration::from_secs(5);

/// A level that stays the same is noted again this often (seconds), so the
/// file isn't written all the time.
const NOTE_AGAIN_S: u64 = 5 * 60;

/// How long after its start the service knows every paired device: a level of
/// one it doesn't know then is of a forgotten one.
const ALL_KNOWN: Duration = Duration::from_secs(120);

/// Another server's clock may be ahead by this much (seconds). A level from
/// further ahead would count as the newest until then.
const AHEAD_S: u64 = 10;

/// How many devices' levels are kept: those read last.
const KEPT: usize = 100;

// =============================================================================
// Types
// =============================================================================

/// A battery level, and when it was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Level {
    percent: u8,
    /// Seconds since 1970.
    at: u64,
}

/// The levels known, by address.
#[derive(Debug, Default)]
pub struct Batteries {
    levels: Mutex<BTreeMap<String, Level>>,
}

impl Batteries {
    fn levels(&self) -> MutexGuard<'_, BTreeMap<String, Level>> {
        self.levels.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Takes `level` if it's news. Returns whether it was.
fn note(levels: &mut BTreeMap<String, Level>, address: &str, level: Level) -> bool {
    let known = levels.get(address);
    let news = known.is_none_or(|k| {
        level.at >= k.at + NOTE_AGAIN_S || (level.at > k.at && level.percent != k.percent)
    });
    if news {
        levels.insert(address.to_owned(), level);
    }
    while levels.len() > KEPT {
        let oldest = levels.iter().min_by_key(|(_, l)| l.at);
        let Some(oldest) = oldest.map(|(a, _)| a.clone()) else {
            break;
        };
        levels.remove(&oldest);
    }
    news
}

/// `level`, as another server said it at `now`, if it can be placed in time.
fn theirs(level: Level, now: u64) -> Option<Level> {
    (level.at <= now + AHEAD_S).then(|| Level {
        percent: level.percent.min(100),
        at: level.at.min(now),
    })
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// Starts noting the levels, for the life of the service.
    pub fn start_batteries(shared: &Arc<Self>) {
        shared.load_batteries();
        let shared = shared.clone();
        let spawned = thread::Builder::new()
            .name("batteries".into())
            .spawn(move || loop {
                thread::sleep(EVERY);
                shared.note_batteries(SystemTime::now());
            });
        if let Err(e) = spawned {
            warn!("batteries: can't start: {e}");
        }
    }

    fn batteries_path(&self) -> Option<PathBuf> {
        self.config_path.as_ref().map(|p| p.with_file_name(FILE))
    }

    fn load_batteries(&self) {
        let Some(path) = self.batteries_path() else {
            return;
        };
        let Ok(text) = crate::private_files::read_to_string(&path) else {
            return; // none yet
        };
        match toml::from_str(&text) {
            Ok(levels) => *self.batteries.levels() = levels,
            Err(e) => warn!("ignoring {}: {e}", path.display()),
        }
    }

    /// Notes the levels of the devices connected here, and what the other
    /// servers know; saves them if any is news. Drops a forgotten device's.
    fn note_batteries(&self, now: SystemTime) {
        let at = seconds(now);
        let state = self.recent_state();
        let devices = state["devices"].as_array().into_iter().flatten();
        let known: BTreeSet<&str> = devices.filter_map(|d| d["address"].as_str()).collect();
        let all_known = !known.is_empty()
            && now
                .duration_since(self.started)
                .is_ok_and(|up| up > ALL_KNOWN);
        let mut read: Vec<(String, Level)> = {
            let model = self.model();
            let connected = model.devices.iter().filter(|d| d.connected);
            connected
                .filter_map(|d| {
                    let percent = d.battery?.min(100);
                    Some((d.address.clone(), Level { percent, at }))
                })
                .collect()
        };
        // What is read here is newer than anything they say of it.
        let here: BTreeSet<String> = read.iter().map(|(address, _)| address.clone()).collect();
        for (_, _, status) in self.computers().remote_status() {
            let said = status["batteries"].as_object().into_iter().flatten();
            read.extend(said.filter_map(|(address, level)| {
                if here.contains(address) || !known.contains(address.as_str()) {
                    return None;
                }
                let level: Level = serde_json::from_value(level.clone()).ok()?;
                Some((address.clone(), theirs(level, at)?))
            }));
        }
        let news = {
            let mut levels = self.batteries.levels();
            let before = levels.len();
            if all_known {
                levels.retain(|address, _| known.contains(address.as_str()));
            }
            let mut news = levels.len() != before;
            for (address, level) in &read {
                news |= note(&mut levels, address, *level);
            }
            news.then(|| levels.clone())
        };
        let (Some(levels), Some(path)) = (news, self.batteries_path()) else {
            return;
        };
        let saved = toml::to_string(&levels)
            .map_err(|e| e.to_string())
            .and_then(|text| {
                crate::private_files::write_private(&path, text.as_bytes())
                    .map_err(|e| e.to_string())
            });
        if let Err(e) = saved {
            warn!("can't save {}: {e}", path.display());
        }
    }

    /// The levels known, for this server's status to the others.
    pub(super) fn batteries_status(&self) -> Value {
        json!(*self.batteries.levels())
    }

    /// Gives each of the state's devices its `last_battery`.
    pub(super) fn add_batteries(&self, state: &mut Value, now: SystemTime) {
        let levels = self.batteries.levels();
        let now = seconds(now);
        for device in state["devices"].as_array_mut().into_iter().flatten() {
            let level = device["address"].as_str().and_then(|a| levels.get(a));
            device["last_battery"] = json!(level
                .map(|l| { json!({ "percent": l.percent, "ago_s": now.saturating_sub(l.at) }) }));
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::web::logs::LogRing;
    use crate::web::settings::Config;

    const PAD: &str = "28:CD:C1:00:00:A1";

    #[test]
    fn the_newest_level_is_kept_and_a_steady_one_noted_now_and_then() {
        let mut levels = BTreeMap::new();
        let level = |percent, at| Level { percent, at };
        assert!(note(&mut levels, PAD, level(80, 1000)));
        assert!(!note(&mut levels, PAD, level(80, 1005)), "the same");
        assert!(note(&mut levels, PAD, level(79, 1010)));
        assert!(!note(&mut levels, PAD, level(90, 900)), "older");
        assert!(note(&mut levels, PAD, level(79, 1010 + NOTE_AGAIN_S)));
        for i in 0..KEPT as u64 {
            note(&mut levels, &i.to_string(), level(50, 5000 + i));
        }
        assert_eq!(levels.len(), KEPT);
        assert!(!levels.contains_key(PAD), "the oldest goes");
    }

    #[test]
    fn a_level_from_a_clock_far_ahead_is_left_out() {
        let level = |percent, at| Level { percent, at };
        assert_eq!(theirs(level(80, 900), 1000), Some(level(80, 900)));
        assert_eq!(theirs(level(120, 1005), 1000), Some(level(100, 1000)));
        assert_eq!(theirs(level(80, 1600), 1000), None);
    }

    #[test]
    fn a_level_outlives_a_restart_and_the_state_says_how_old_it_is() {
        let dir = std::env::temp_dir().join(format!("blueteeth-batteries-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("settings.toml");
        let start = || {
            Shared::new(
                Config::default(),
                Some(config.clone()),
                Arc::new(LogRing::default()),
            )
        };
        let mut levels = BTreeMap::new();
        levels.insert(
            PAD.to_owned(),
            Level {
                percent: 45,
                at: 1000,
            },
        );
        std::fs::write(dir.join(FILE), toml::to_string(&levels).unwrap()).unwrap();

        let shared = start();
        shared.load_batteries();
        assert_eq!(shared.batteries_status()[PAD]["percent"], 45);
        let mut state = json!({"devices": [{"address": PAD}, {"address": "other"}]});
        shared.add_batteries(&mut state, UNIX_EPOCH + Duration::from_secs(1060));
        assert_eq!(
            state["devices"][0]["last_battery"],
            json!({"percent": 45, "ago_s": 60})
        );
        assert_eq!(state["devices"][1]["last_battery"], Value::Null);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
