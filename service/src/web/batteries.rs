//! The battery level each device last said, kept after it goes to sleep, for
//! the Devices page.
//!
//! Only the PC a device plays on reads its battery. Every server tells the
//! others the levels it knows in its status, and each keeps the newest, in
//! `device-batteries.toml` beside the settings. The state's devices have
//! `last_battery`: `{"percent", "ago_s", "left_s"}`, or null; `left_s` is how
//! long that lasts, once [`super::forecast`] has learned it. `charge` says to
//! charge it tonight, or is null.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use log::warn;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::forecast::{self, Charge, Habit};
use super::Shared;
use crate::local_time::LocalClock;

// =============================================================================
// Constants
// =============================================================================

const FILE: &str = "device-batteries.toml";
const HABITS_FILE: &str = "device-habits.toml";

/// How often the habits are saved, if only time has passed.
const SAVE_HABITS: Duration = Duration::from_secs(5 * 60);

/// A device with input in the last while is being played.
const PLAYING: Duration = Duration::from_secs(5 * 60);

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
    /// How long each percent lasts, in seconds, if the server that read it
    /// knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    per_percent: Option<u32>,
}

/// What this server learned of the devices that play on it.
#[derive(Debug, Default)]
struct Habits {
    of: BTreeMap<String, Habit>,
    clock: LocalClock,
    looked: Option<Instant>,
    /// Whose level was read then.
    here: BTreeSet<String>,
    saved: Option<Instant>,
    /// Which to charge tonight.
    charge: BTreeMap<String, Charge>,
}

/// The levels known, by address.
#[derive(Debug, Default)]
pub struct Batteries {
    levels: Mutex<BTreeMap<String, Level>>,
    habits: Mutex<Habits>,
}

impl Batteries {
    fn levels(&self) -> MutexGuard<'_, BTreeMap<String, Level>> {
        self.levels.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn habits(&self) -> MutexGuard<'_, Habits> {
        self.habits.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Takes `level` if it's news. Returns whether it was.
fn note(levels: &mut BTreeMap<String, Level>, address: &str, level: Level) -> bool {
    let known = levels.get(address);
    let news = known.is_none_or(|k| {
        level.at >= k.at + NOTE_AGAIN_S || (level.at > k.at && level.percent != k.percent)
    });
    let level = Level {
        per_percent: level.per_percent.or(known.and_then(|k| k.per_percent)),
        ..level
    };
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
        per_percent: level.per_percent,
        at: level.at.min(now),
    })
}

/// To the nearest second.
fn whole_seconds(passed: Duration) -> u32 {
    u32::try_from((passed + Duration::from_millis(500)).as_secs()).unwrap_or(u32::MAX)
}

pub(super) fn seconds(time: SystemTime) -> u64 {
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
        shared.load_last_paths();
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
        let path = path.with_file_name(HABITS_FILE);
        if let Ok(text) = crate::private_files::read_to_string(&path) {
            match toml::from_str(&text) {
                Ok(habits) => self.batteries.habits().of = habits,
                Err(e) => warn!("ignoring {}: {e}", path.display()),
            }
        }
    }

    /// Learns from the devices that play here, `read` with their levels and
    /// whether they're being played; forgets those not in `known`, if given.
    /// Gives each level how long a percent lasts.
    fn learn_habits(
        &self,
        read: &mut [(String, Level)],
        playing: &BTreeSet<String>,
        known: Option<&BTreeSet<&str>>,
    ) {
        let now = Instant::now();
        let mut habits = self.batteries.habits();
        let habits = &mut *habits;
        let passed = habits.looked.map_or(0, |at| whole_seconds(now - at));
        // The computer slept in between: that's no time played.
        let passed = if passed > 30 { 0 } else { passed };
        habits.looked = Some(now);
        let minutes = habits.clock.minutes();
        let mut save = habits.saved.is_none_or(|at| now - at >= SAVE_HABITS);
        for (address, level) in &mut *read {
            let habit = habits.of.entry(address.clone()).or_default();
            if !habits.here.contains(address) {
                habit.away();
            }
            save |= habit.level(level.percent, passed);
            level.per_percent = habit.per_percent();
            if let (Some(minutes), true) = (minutes, playing.contains(address)) {
                habit.played(forecast::day_of(minutes), passed);
            }
        }
        habits.here = read.iter().map(|(address, _)| address.clone()).collect();
        if let Some(known) = known {
            habits
                .of
                .retain(|address, _| known.contains(address.as_str()));
        }
        if let Some(minutes) = minutes {
            for habit in habits.of.values_mut() {
                habit.played(forecast::day_of(minutes), 0);
            }
            let levels = self.batteries.levels();
            let charge = habits.of.iter().filter_map(|(address, habit)| {
                let level = levels.get(address)?;
                let charge = habit.charge(minutes, level.percent, level.per_percent)?;
                Some((address.clone(), charge))
            });
            habits.charge = charge.collect();
        }
        let Some(path) = self.batteries_path().filter(|_| save) else {
            return;
        };
        habits.saved = Some(now);
        save_private(&path.with_file_name(HABITS_FILE), &habits.of);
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
        self.note_last_paths(&state, all_known.then_some(&known), now);
        let mut read: Vec<(String, Level)> = {
            let model = self.model();
            let connected = model.devices.iter().filter(|d| d.connected);
            connected
                .filter_map(|d| {
                    let percent = d.battery?.min(100);
                    let per_percent = None;
                    let level = Level {
                        percent,
                        at,
                        per_percent,
                    };
                    Some((d.address.clone(), level))
                })
                .collect()
        };
        // What is read here is newer than anything they say of it.
        let playing = self.devices_with_input(PLAYING);
        self.learn_habits(&mut read, &playing, all_known.then_some(&known));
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
        save_private(&path, &levels);
    }

    /// The devices that play here and had input in the last `within`.
    fn devices_with_input(&self, within: Duration) -> BTreeSet<String> {
        let model = self.model();
        let connected = model.devices.iter().filter(|d| d.connected);
        connected
            .filter(|d| d.last_input.is_some_and(|at| at.elapsed() < within))
            .map(|d| d.address.clone())
            .collect()
    }

    /// The devices to charge tonight, for this server's status to the others.
    pub(super) fn charge_status(&self) -> Value {
        json!(self.batteries.habits().charge)
    }

    /// The levels known, for this server's status to the others.
    pub(super) fn batteries_status(&self) -> Value {
        json!(*self.batteries.levels())
    }

    /// Gives each of the state's devices its `last_battery` and `charge`.
    pub(super) fn add_batteries(&self, state: &mut Value, now: SystemTime) {
        let mut charge = BTreeMap::new();
        for (_, _, status) in self.computers().remote_status() {
            if let Ok(theirs) = BTreeMap::<String, Charge>::deserialize(&status["charge"]) {
                charge.extend(theirs);
            }
        }
        charge.extend(self.batteries.habits().charge.clone());
        let levels = self.batteries.levels();
        let now = seconds(now);
        for device in state["devices"].as_array_mut().into_iter().flatten() {
            let level = device["address"].as_str().and_then(|a| levels.get(a));
            device["last_battery"] = json!(level.map(|l| json!({
                "percent": l.percent,
                "ago_s": now.saturating_sub(l.at),
                "left_s": l.per_percent.map(|each| each.saturating_mul(l.percent.into())),
            })));
            let address = device["address"].as_str();
            device["charge"] = json!(address.and_then(|a| charge.get(a)));
        }
    }
}

/// Saves `what` in the file at `path`, for the service alone.
pub(super) fn save_private(path: &Path, what: &impl Serialize) {
    let saved = toml::to_string(what)
        .map_err(|e| e.to_string())
        .and_then(|text| {
            crate::private_files::write_private(path, text.as_bytes()).map_err(|e| e.to_string())
        });
    if let Err(e) = saved {
        warn!("can't save {}: {e}", path.display());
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
        let level = |percent, at| Level {
            percent,
            at,
            per_percent: None,
        };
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
        let level = |percent, at| Level {
            percent,
            at,
            per_percent: None,
        };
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
                per_percent: Some(300),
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
            json!({"percent": 45, "ago_s": 60, "left_s": 45 * 300})
        );
        assert_eq!(state["devices"][1]["last_battery"], Value::Null);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
