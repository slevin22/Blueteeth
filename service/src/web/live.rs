//! The live state, built once for everyone who shows it: the window's event
//! streams, MQTT and the cluster's other servers each want it about once a
//! second, and most of it is the same for all.
//!
//! - What a reader gets on its own time may be up to [`KEEP`] old
//!   ([`Shared::recent_state`]). Whoever asks for the state now
//!   ([`Shared::state_now`]) gets a new one, which the others then share.
//! - After a change the owner makes ([`Shared::state_changed`]), what was
//!   built before isn't given out any more, so nobody is shown the state from
//!   before it.
//! - **Only what every signed-in reader may see is kept here.** Sign-ins and
//!   sessions differ by who asks: `http::Window` adds them to each reader's own
//!   copy.
//! - What takes reading files ([`Files`]) is looked at before anything is
//!   locked.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::serial_flash::esp32_boards;
use super::Shared;
use crate::firmware;
use crate::traits::Traits;

// =============================================================================
// Constants
// =============================================================================

/// How long a state is given out: a little under the second its readers wait,
/// so each sees it move every time.
const KEEP: Duration = Duration::from_millis(900);

// =============================================================================
// Types
// =============================================================================

/// What the state says of files on this PC.
#[derive(Debug, Default)]
pub struct Files {
    /// The firmware offered as an update.
    pub offered: Option<String>,
    /// The firmware there is for each board in use, by its SDK name.
    pub boards: BTreeMap<&'static str, String>,
    /// The fingerprint of the key updates are signed with.
    pub signing: Option<String>,
}

/// The state as last built.
#[derive(Debug, Default)]
pub struct Live {
    /// When, and at which count of changes; `None` before the first.
    built: Option<(Instant, u64)>,
    /// This server's own nodes, devices and pairing.
    own: Arc<Value>,
    /// The same with everything the window shows of the PC and the cluster,
    /// once somebody has asked for it.
    whole: Option<Arc<Value>>,
    /// How often `own` was built.
    #[cfg(test)]
    pub(super) builds: usize,
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// The owner changed something: the state from before isn't shown again.
    pub fn state_changed(&self) {
        self.state_changes.fetch_add(1, Ordering::AcqRel);
    }

    /// The state as it is now, for somebody who has just asked.
    #[must_use]
    pub fn state_now(&self) -> Arc<Value> {
        self.live(true, Self::whole_of)
    }

    /// The state for a reader that looks about once a second.
    #[must_use]
    pub fn recent_state(&self) -> Arc<Value> {
        self.live(false, Self::whole_of)
    }

    /// This server's own part of [`Self::recent_state`], without what other
    /// servers of the cluster hold.
    #[must_use]
    pub fn recent_own_state(&self) -> Arc<Value> {
        self.live(false, |_, live| live.own.clone())
    }

    /// What the state says of files. Call it with nothing locked.
    #[must_use]
    pub fn files(&self) -> Files {
        let configured = self.firmware_path();
        let mut wanted: BTreeSet<String> = {
            let model = self.model();
            let said = model.nodes.iter().filter_map(|n| n.board.as_ref());
            said.map(|b| b.sdk.clone()).collect()
        };
        wanted.insert(firmware::default_board().sdk.to_owned());
        wanted.extend(esp32_boards().map(|b| b.sdk.to_owned()));
        let boards = wanted
            .iter()
            .filter_map(|sdk| firmware::board(sdk))
            .filter_map(|board| {
                let image = self.firmware_for_from(board, configured.clone()).ok()?;
                Some((board.sdk, image.version_text()))
            })
            .collect();
        Files {
            offered: self
                .firmware_at(configured)
                .ok()
                .map(|image| image.version_text()),
            boards,
            signing: self.signing_fingerprint(),
        }
    }
}

// =============================================================================
// Helpers
// =============================================================================

impl Shared {
    /// `part` of the state, built again if `now` or if it has had its time.
    ///
    /// The state stays locked while it's built, so readers that come together
    /// build one. That lock comes before every other: don't ask for the state
    /// with anything locked.
    fn live(&self, now: bool, part: impl Fn(&Self, &mut Live) -> Arc<Value>) -> Arc<Value> {
        let lock = || self.live.lock().unwrap_or_else(PoisonError::into_inner);
        if !now {
            let mut live = lock();
            if self.still_good(&live) {
                return part(self, &mut live);
            }
        }
        let files = self.files();
        let mut live = lock();
        // Somebody else may have built it meanwhile.
        if now || !self.still_good(&live) {
            // Counted first: a change while it's built makes it out of date.
            let changes = self.state_changes.load(Ordering::Acquire);
            let at = Instant::now();
            live.own = Arc::new(self.build_own(&files, at));
            live.whole = None;
            live.built = Some((at, changes));
            #[cfg(test)]
            {
                live.builds += 1;
            }
        }
        part(self, &mut live)
    }

    fn still_good(&self, live: &Live) -> bool {
        live.built.is_some_and(|(at, changes)| {
            at.elapsed() < KEEP && changes == self.state_changes.load(Ordering::Acquire)
        })
    }

    fn build_own(&self, files: &Files, now: Instant) -> Value {
        let config = self.config();
        let mut state = self.model().state_json(&config, &json!({}), now);
        self.decorate_state(&mut state, &config, files, now);
        drop(config); // `console_for` reads it
        self.consoles
            .decorate(&mut state, |address| self.console_for(address));
        self.name_players(&mut state);
        self.decorate_tv_players(&mut state);
        state["firmware_available"] = json!(files.offered);
        state
    }

    fn whole_of(&self, live: &mut Live) -> Arc<Value> {
        if let Some(whole) = &live.whole {
            return whole.clone();
        }
        let now = Instant::now();
        let mut state = (*live.own).clone();
        self.decorate_reconnects(&mut state, self.grace_period(), now);
        state["boot_boards"] = self.boards().json(now);
        state["security"] = json!({ "folder_protected": crate::private_files::folder_protected() });
        let port = self.config().settings.network.port;
        // The settings unlocked first (see decorate_computers).
        self.decorate_computers(&mut state, port, now);
        state["tvs"] = self.tvs_json(&state);
        state["quick_switches"] = self.quick_json();
        state["sent_keys"] = self.sent_keys_json();
        state["button_profiles"] = self.button_profiles_json();
        state["console_names"] = super::console_names::names_json(&self.config());
        state["floor_plan"] = super::floor_plan::plan_json(&self.config());
        state["console_presets"] = super::console_presets::presets_json(&self.config());
        state["looks"] = super::looks::looks_json(&self.config());
        super::places::add_rooms(&mut state, &self.config());
        self.add_moved_away(&mut state);
        self.add_automations(&mut state);
        self.add_batteries(&mut state, std::time::SystemTime::now());
        self.add_last_paths(&mut state, std::time::SystemTime::now());
        for device in state["devices"].as_array_mut().into_iter().flatten() {
            device["traits"] = Traits::of_state(device).json();
        }
        let whole = Arc::new(state);
        live.whole = Some(whole.clone());
        whole
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::model::Link;
    use crate::web::settings::Config;

    fn shared() -> Shared {
        let shared = Shared::new(Config::default(), None, Arc::default());
        shared.model().node_found("N1", Link::Usb);
        shared
    }

    fn builds(shared: &Shared) -> usize {
        let live = shared.live.lock().unwrap_or_else(PoisonError::into_inner);
        live.builds
    }

    #[test]
    fn readers_in_the_same_second_share_one_state() {
        let shared = shared();
        for _ in 0..8 {
            assert_eq!(shared.recent_state()["nodes"][0]["serial"], "N1");
        }
        let _ = shared.recent_own_state();
        let _ = shared.local_status();
        let _ = crate::mqtt::snapshot::read_state(&shared);
        assert_eq!(builds(&shared), 1);
        std::thread::sleep(KEEP);
        let _ = shared.recent_state();
        assert_eq!(builds(&shared), 2, "it moves on");
    }

    #[test]
    fn a_change_shows_at_once_to_everyone() {
        let shared = shared();
        let name = |state: Arc<Value>| state["nodes"][0]["name"].clone();
        assert_eq!(name(shared.recent_state()), "Node N1");
        let edited = shared.edit_settings(|c| {
            c.set_node_name("N1", Some("Den"));
            Ok(())
        });
        assert!(edited.is_ok());
        assert_eq!(name(shared.recent_state()), "Den");
        assert_eq!(shared.local_status()["nodes"][0]["name"], "Den");
        // What isn't a setting shows to whoever asks for it now.
        shared.model().node_found("N2", Link::Usb);
        assert_eq!(shared.state_now()["nodes"][1]["serial"], "N2");
        assert_eq!(shared.recent_state()["nodes"][1]["serial"], "N2");
    }
}
