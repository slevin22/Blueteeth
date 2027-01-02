//! Quick switching's side of the window and the cluster
//! (docs/quick-switching.md, `crate::quick_switch`):
//!
//! - `POST /api/v1/quick-switches` adds one (the body as the settings keep
//!   it, [`QuickSwitch`]; answers `{"id"}`), `PATCH` and `DELETE
//!   /api/v1/quick-switches/<id>` change and remove it, and `POST
//!   …/<id>/run` does what its buttons do.
//! - `POST /api/v1/devices/<address>/buttons` `{"start": true}` listens to a
//!   device for the buttons of a quick switch, and with `{}` says what it
//!   heard: `{"listening", "held", "pressed"}`. The computer the device
//!   plays on listens, so the request is passed on to it.
//! - A node's thread asks [`Shared::quick_wanted`] what to watch a device
//!   for, and calls [`Shared::quick_pressed`] when a combination fires.
//!
//! **Listening is not a key logger:** it hears one combination of at most
//! [`MAX_BUTTONS`] buttons, ends when they're let go or after
//! [`LISTEN_FOR`], says in the log that it began, and nothing it hears is
//! logged or kept.
//!
//! **Clients** change no settings, so one whose device fires asks a server
//! (`{"t": "quick", "id"}`, `Computers::set_quick`). The server takes it only
//! for a quick switch there is, from the computer its device plays on.
//! `device` in it says which was pressed, for a quick switch that holds for
//! any device of a kind (`crate::traits`); before 0.7.0 there was none.

// =============================================================================
// Imports
// =============================================================================

pub use blueteeth_config::id::valid_id;
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use log::{debug, info, warn};
use serde_json::{json, Value};

use super::pairing::{refused, Refused};
use super::plays;
use super::settings::{Config, QuickSwitch, MAX_BUTTONS, MAX_QUICK_SWITCHES, ROOM_HERE};
use super::Shared;
use crate::console::node_of;
use crate::quick_switch::{next_computer, Combination, Held};
use crate::traits::Traits;

// =============================================================================
// Constants
// =============================================================================

/// How long a device is listened to when nothing is pressed.
const LISTEN_FOR: Duration = Duration::from_secs(20);

// =============================================================================
// Types
// =============================================================================

/// A device listened to for the buttons of a quick switch.
#[derive(Debug)]
struct Listening {
    until: Instant,
    held: Held,
    /// The most buttons held together.
    pressed: Held,
}

/// The devices listened to, by address.
#[derive(Debug, Default)]
pub struct QuickTools {
    listening: Mutex<HashMap<String, Listening>>,
    /// Counts what changes which devices are watched.
    epoch: AtomicU64,
}

impl Listening {
    fn new(now: Instant) -> Self {
        Self {
            until: now + LISTEN_FOR,
            held: Held::new(),
            pressed: Held::new(),
        }
    }

    /// Whether it still listens at `now`: not once a combination was
    /// pressed and let go.
    fn on(&self, now: Instant) -> bool {
        now < self.until && (self.pressed.is_empty() || !self.held.is_empty())
    }

    fn hear(&mut self, held: &Held, now: Instant) {
        if !self.on(now) {
            return;
        }
        self.held.clone_from(held);
        if held.len() > self.pressed.len() && held.len() <= MAX_BUTTONS {
            self.pressed.clone_from(held);
        }
    }

    fn json(&self, now: Instant) -> Value {
        let texts = |held: &Held| held.iter().map(ToString::to_string).collect::<Vec<_>>();
        json!({
            "listening": self.on(now),
            "held": texts(&self.held),
            "pressed": texts(&self.pressed),
        })
    }
}

impl QuickTools {
    fn listening(&self) -> MutexGuard<'_, HashMap<String, Listening>> {
        self.listening
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

// =============================================================================
// Helpers
// =============================================================================

fn unknown() -> Refused {
    refused(404, "There's no such quick switch")
}

/// A new quick switch's id: 8 hex digits.
pub(super) fn new_id() -> Result<String, Refused> {
    let mut bytes = [0; 4];
    getrandom::fill(&mut bytes).map_err(|_| refused(500, "No random numbers for an id"))?;
    Ok(crate::hex::encode(&bytes))
}

/// What the state's `devices` say of the device at `address`.
fn traits_of(devices: &[Value], address: &str) -> Option<Traits> {
    let device = devices.iter().find(|d| d["address"] == address)?;
    Some(Traits::of_state(device))
}

/// The computers a quick switch goes through and those online, by id, from
/// the state's cluster `members`. Without its own list: all, by name. Never
/// one that plays no devices. With `rooms`: only those in them.
fn computers(
    switch: &QuickSwitch,
    members: &[Value],
    rooms: Option<&BTreeSet<String>>,
) -> (Vec<String>, BTreeSet<String>) {
    let id = |m: &Value| m["id"].as_str().map(str::to_owned);
    let members = || members.iter().filter(|m| m["plays_devices"] != false);
    let online = members()
        .filter(|m| matches!(m["state"].as_str(), Some("this" | "connected")))
        .filter_map(id)
        .collect();
    if !switch.computers.is_empty() {
        return (switch.computers.clone(), online);
    }
    let mut named: Vec<(String, String)> = members()
        .filter(|m| rooms.is_none_or(|r| m["room_id"].as_str().is_some_and(|m| r.contains(m))))
        .filter_map(|m| Some((m["name"].as_str()?.to_lowercase(), id(m)?)))
        .collect();
    named.sort();
    (named.into_iter().map(|(_, id)| id).collect(), online)
}

/// The rooms whose PCs count for room `id`: it and those in it, or while no
/// PC there plays devices, the nearest one around it that has one.
fn rooms_with_pcs(config: &Config, id: &str, members: &[Value]) -> BTreeSet<String> {
    let all = config.rooms.keys();
    let own: BTreeSet<String> = all.filter(|r| config.room_within(r, id)).cloned().collect();
    let played = |rooms: &BTreeSet<String>| {
        members.iter().any(|m| {
            m["plays_devices"] != false && m["room_id"].as_str().is_some_and(|r| rooms.contains(r))
        })
    };
    if played(&own) {
        return own;
    }
    let around = config.rooms_around(id).into_iter().skip(1);
    let mut around = around.map(|r| BTreeSet::from([r.to_owned()]));
    around.find(|r| played(r)).unwrap_or(own)
}

// =============================================================================
// Public API: the window
// =============================================================================

impl Shared {
    /// The quick switches, as the state lists them.
    #[must_use]
    pub fn quick_json(&self) -> Value {
        self.config()
            .quick_switches
            .iter()
            .map(|(id, switch)| {
                let mut value = serde_json::to_value(switch).unwrap_or_default();
                value["id"] = json!(id);
                value
            })
            .collect()
    }

    /// `POST /api/v1/quick-switches`.
    ///
    /// # Errors
    /// [`Refused`]: 400 for one that isn't valid, 409 when there are
    /// [`MAX_QUICK_SWITCHES`], 500 if it can't be saved.
    pub fn add_quick_switch(&self, body: &Value) -> Result<Value, Refused> {
        if self.config().quick_switches.len() >= MAX_QUICK_SWITCHES {
            return Err(refused(
                409,
                format!("There can be {MAX_QUICK_SWITCHES} quick switches. Remove one first."),
            ));
        }
        let id = new_id()?;
        self.edit_settings(|c| c.patch_quick_switch(&id, body))?;
        info!("window: quick switch {id} added");
        self.presentation_changed();
        Ok(json!({ "id": id }))
    }

    /// `PATCH /api/v1/quick-switches/<id>`.
    ///
    /// # Errors
    /// [`Refused`]: 404, or as [`Self::add_quick_switch`].
    pub fn patch_quick_switch(&self, id: &str, body: &Value) -> Result<Value, Refused> {
        if !self.config().quick_switches.contains_key(id) {
            return Err(unknown());
        }
        self.edit_settings(|c| c.patch_quick_switch(id, body))?;
        info!("window: quick switch {id} changed");
        self.presentation_changed();
        Ok(json!({ "id": id }))
    }

    /// `DELETE /api/v1/quick-switches/<id>`.
    ///
    /// # Errors
    /// [`Refused`]: 404, or 500 if the settings can't be saved.
    pub fn remove_quick_switch(&self, id: &str) -> Result<Value, Refused> {
        let removed = self.edit_settings(|c| Ok(c.quick_switches.remove(id).is_some()))?;
        if !removed.value {
            return Err(unknown());
        }
        info!("window: quick switch {id} removed");
        self.presentation_changed();
        Ok(json!({}))
    }

    /// `POST /api/v1/quick-switches/<id>/run`: what its buttons do, from the
    /// computer its device plays on (or would, asleep). For one pressed on
    /// any device of a kind, from where the first it moves plays.
    ///
    /// # Errors
    /// As [`Self::quick_move`].
    pub fn run_quick_switch(&self, id: &str) -> Result<Value, Refused> {
        let switch = self
            .config()
            .quick_switches
            .get(id)
            .cloned()
            .ok_or_else(unknown)?;
        let device = if switch.device.is_empty() {
            let moved = self.quick_moved(&switch, None, &self.state_now())?;
            moved.into_iter().next().unwrap_or_default()
        } else {
            switch.device
        };
        let own_id = self.computers().own_id();
        let from = self.device_plays_at(&device).unwrap_or_else(|| {
            let config = self.config();
            let own = config.device(&device).computer;
            let set = if own == crate::computers::DEFAULT {
                config.settings.computers.default.clone()
            } else {
                own
            };
            if set == crate::computers::THIS {
                own_id
            } else {
                set
            }
        });
        self.quick_move(id, &from, None)
    }

    /// `POST /api/v1/devices/<address>/buttons`, on the computer it plays
    /// on: begins to listen, or says what it heard.
    pub fn quick_listen(&self, address: &str, start: bool) -> Value {
        let now = Instant::now();
        let mut listening = self.quick.listening();
        listening.retain(|_, l| now < l.until);
        if start {
            info!("window: listening to {address} for a quick switch's buttons");
            listening.insert(address.to_owned(), Listening::new(now));
            self.quick.epoch.fetch_add(1, Ordering::Relaxed);
        }
        listening.get(address).map_or_else(
            || json!({"listening": false, "held": [], "pressed": []}),
            |l| l.json(now),
        )
    }
}

// =============================================================================
// Public API: switching
// =============================================================================

impl Shared {
    /// The computer the device at `address` plays on, by id; `None` if it
    /// isn't connected.
    pub(crate) fn device_plays_at(&self, address: &str) -> Option<String> {
        self.plays_at_by(&self.state_now(), address)
    }

    /// The server that reads and drives the device at `address`, by id: the
    /// computer it plays on or, for one on a console, the server that holds
    /// the console's node.
    /// `None` if it isn't connected.
    pub fn device_read_at(&self, address: &str) -> Option<String> {
        self.read_at_by(&self.state_now(), address)
    }

    /// [`Self::device_read_at`] up to a second ago, for who asks often.
    pub(crate) fn device_read_lately_at(&self, address: &str) -> Option<String> {
        self.read_at_by(&self.recent_state(), address)
    }

    fn read_at_by(&self, state: &Value, address: &str) -> Option<String> {
        let at = self.plays_at_by(state, address)?;
        if !plays::is_own_place(&at) {
            return Some(at);
        }
        let mut devices = plays::list(&state["devices"]).iter();
        let device = devices.find(|d| d["address"] == address)?;
        let holder = device["read_by"]
            .as_str()
            .or_else(|| device["held_by"]["id"].as_str())
            .map(str::to_owned);
        Some(holder.unwrap_or_else(|| self.computers().own_id()))
    }

    fn plays_at_by(&self, state: &Value, address: &str) -> Option<String> {
        let own_id = self.computers().own_id();
        plays::list(&state["devices"])
            .iter()
            .find(|d| d["address"] == address)
            .and_then(|d| plays::plays_at(d, &own_id))
    }

    /// The devices `switch` moves once its buttons were pressed on the
    /// device at `pressed`, Joy-Con pairs whole: its list, every one of its
    /// kind, or that device.
    ///
    /// # Errors
    /// [`Refused`], 409: there are none.
    fn quick_moved(
        &self,
        switch: &QuickSwitch,
        pressed: Option<&str>,
        state: &Value,
    ) -> Result<BTreeSet<String>, Refused> {
        let devices = plays::list(&state["devices"]);
        let mut moved = BTreeSet::new();
        if !switch.devices_match.is_empty() {
            for device in devices {
                let Some(address) = device["address"].as_str() else {
                    continue;
                };
                if !switch.moves_kind(address, &Traits::of_state(device)) {
                    continue;
                }
                let whole = self.with_joycon_mate(address, state);
                // One half left out leaves out the pair.
                if whole.iter().all(|a| !switch.devices_except.contains(a)) {
                    moved.extend(whole);
                }
            }
            if moved.is_empty() {
                return Err(refused(409, "There's no such device to move"));
            }
        } else if !switch.devices.is_empty() {
            for address in &switch.devices {
                moved.extend(self.with_joycon_mate(address, state));
            }
        } else {
            let pressed = pressed.ok_or_else(|| {
                refused(
                    409,
                    "It moves the device its buttons are pressed on. Press them there.",
                )
            })?;
            moved = self.with_joycon_mate(pressed, state);
        }
        Ok(moved)
    }

    /// The room whose computers `switch` goes through; `None`: it doesn't go
    /// by one. `device`: the one pressed on, or the first it moves.
    ///
    /// # Errors
    /// [`Refused`], 409: that room is gone, or the device is in none.
    fn quick_room(
        &self,
        switch: &QuickSwitch,
        device: &str,
        state: &Value,
    ) -> Result<Option<String>, Refused> {
        if switch.room.is_empty() {
            return Ok(None);
        }
        if switch.room != ROOM_HERE {
            if !self.config().rooms.contains_key(&switch.room) {
                return Err(refused(409, "Its room was removed. Choose another."));
            }
            return Ok(Some(switch.room.clone()));
        }
        plays::list(&state["devices"])
            .iter()
            .find(|d| d["address"] == device)
            .and_then(|d| d["room_id"].as_str())
            .map(|room| Some(room.to_owned()))
            .ok_or_else(|| {
                refused(
                    409,
                    "The device isn't in a room. Put its node in one on Home.",
                )
            })
    }

    /// Moves quick switch `id`'s devices from the computer `from` to the
    /// next one online, its buttons `pressed` on the device at that address
    /// (`None`: from the window). Answers `{"to"}`: its name.
    ///
    /// # Errors
    /// [`Refused`]: 404 for one there isn't, 409 when no other computer is
    /// online or nothing moves, or why the settings can't be changed.
    pub fn quick_move(
        &self,
        id: &str,
        from: &str,
        pressed: Option<&str>,
    ) -> Result<Value, Refused> {
        let switch = self
            .config()
            .quick_switches
            .get(id)
            .filter(|q| q.complete())
            .cloned()
            .ok_or_else(unknown)?;
        let state = self.state_now();
        if let Some(pressed) = pressed.filter(|_| !switch.device_match.is_empty()) {
            // Watched for by address; the other half of its pair may be the
            // one left out.
            let whole = self.with_joycon_mate(pressed, &state);
            if whole.iter().any(|a| switch.device_except.contains(a)) {
                return Err(refused(409, "It doesn't hold for that device"));
            }
        }
        let members = plays::list(&state["computers"]["cluster"]["members"]);
        let devices = self.quick_moved(&switch, pressed, &state)?;
        let first = pressed.or_else(|| devices.first().map(String::as_str));
        let room = self.quick_room(&switch, first.unwrap_or_default(), &state)?;
        let rooms = room.map(|room| rooms_with_pcs(&self.config(), &room, members));
        let (order, mut online) = computers(&switch, members, rooms.as_ref());
        // Consoles only if they're in its list.
        let consoles = self.consoles().connected().into_iter();
        let others = self.computers().remote_consoles().into_iter();
        let consoles = consoles.chain(others.map(|(serial, _)| serial));
        // And players that reach theirs by another node.
        let consoles = consoles.chain(self.ways.moved());
        online.extend(consoles.map(|serial| format!("node:{serial}")));
        let tvs = plays::list(&state["tvs"]).iter();
        let ready = tvs.filter(|tv| tv["ready"] == true);
        online.extend(ready.filter_map(|tv| tv["id"].as_str().map(crate::tvs::tv_choice)));
        if order.is_empty() {
            let why = if rooms.is_some() {
                "No PC that plays devices is in that room"
            } else {
                "No PC plays devices now"
            };
            return Err(refused(409, why));
        }
        let to = next_computer(&order, &online, from)
            .ok_or_else(|| refused(409, "No other PC it goes to is online"))?;
        let here = to == self.computers().own_id();
        let computer = if here { crate::computers::THIS } else { &to };
        let patch = json!({ "computer": computer });
        self.edit_settings(|c| {
            devices
                .iter()
                .try_for_each(|address| c.patch_device(address, &patch).map(|_| ()))
        })?;
        let name = members
            .iter()
            .find(|m| m["id"] == to.as_str())
            .and_then(|m| m["name"].as_str())
            .map(str::to_owned)
            .or_else(|| self.tv_names().remove(&to))
            .or_else(|| node_of(&to).map(|serial| super::node_name(&self.config(), serial)))
            .unwrap_or_else(|| to.clone());
        info!(
            "quick switch {id}: {} device(s) play on {name} now",
            devices.len()
        );
        self.show_popup(&switch, members, &order, from, &to);
        self.computers().share_now(); // before the devices go
        self.presentation_changed();
        self.state_changed();
        Ok(json!({ "to": name }))
    }

    /// Changes when [`Self::quick_wanted`] may answer otherwise.
    #[must_use]
    pub fn quick_epoch(&self) -> u64 {
        // Every settings change that matters here counts as one of these.
        self.presentation_epoch()
            .wrapping_add(self.quick.epoch.load(Ordering::Relaxed))
    }

    /// What to watch the device at `address`, which plays here, for;
    /// `None` when there's nothing.
    #[must_use]
    pub fn quick_wanted(&self, address: &str, traits: &Traits) -> Option<Vec<Combination>> {
        let mut wanted: Vec<Combination> = self
            .config()
            .quick_switches
            .iter()
            .filter(|(_, q)| q.pressed_on(address, traits) && q.complete())
            .map(|(id, q)| Combination {
                id: id.clone(),
                buttons: q.held(),
                hold: Duration::from_millis(q.hold_ms.into()),
                follows: false,
                keeps: false,
            })
            .collect();
        wanted.extend(self.automations_wanted(address, traits));
        wanted.extend(self.sent_wanted(address, traits));
        let now = Instant::now();
        let listening = self.quick.listening();
        let listening = listening.get(address).is_some_and(|l| now < l.until);
        (listening || !wanted.is_empty()).then_some(wanted)
    }

    /// The buttons held on a watched device: kept only while it's listened
    /// to.
    pub fn quick_heard(&self, address: &str, held: &Held) {
        if let Some(listening) = self.quick.listening().get_mut(address) {
            listening.hear(held, Instant::now());
        }
    }

    /// Whether the device at `address` is being listened to: its presses
    /// set a quick switch up, and fire none.
    #[must_use]
    pub fn quick_listening(&self, address: &str) -> bool {
        let now = Instant::now();
        self.quick
            .listening()
            .get(address)
            .is_some_and(|l| l.on(now))
    }

    /// Quick switch `id`'s buttons were pressed on the device at `address`,
    /// which plays here: moves its devices, or on a client asks a server to. On a thread
    /// of its own: the caller carries reports, and saving can wait.
    pub fn quick_pressed(self: &Arc<Self>, id: String, address: String) {
        let shared = self.clone();
        let started = thread::Builder::new()
            .name("quick switch".into())
            .spawn(move || {
                if Self::is_automation(&id) {
                    shared.automation_pressed(&id, &address);
                    return;
                }
                if crate::role::is_client() {
                    if !shared.computers().ask_quick(&id, &address) {
                        warn!("quick switch {id}: no server is connected to move its devices");
                    }
                    return;
                }
                let own_id = shared.computers().own_id();
                // Its reports are read here while it plays on a console too.
                let console = shared
                    .device_plays_at(&address)
                    .filter(|at| plays::is_own_place(at));
                let from = console.unwrap_or(own_id);
                if let Err(e) = shared.quick_move(&id, &from, Some(&address)) {
                    info!("quick switch {id}: nothing moved: {}", e.text);
                }
            });
        if let Err(e) = started {
            warn!("quick switch: can't start: {e}");
        }
    }

    /// Computer `from`, a member of the cluster, says quick switch `id`'s
    /// buttons were pressed there on the device at `pressed` (empty from one
    /// before 0.7.0). Taken only if its device plays there.
    pub fn quick_asked(&self, from: &str, id: &str, pressed: &str) {
        if Self::is_automation(id) {
            // A server may pass on a client's; a client speaks for itself.
            let members = self.computers().members();
            let server = members.get(from).is_some_and(|m| !m.client && !m.removed);
            if !server && self.device_plays_at(pressed).as_deref() != Some(from) {
                warn!("automation: {from} asked, but its device doesn't play there; ignored");
                return;
            }
            self.automation_pressed(id, pressed);
            return;
        }
        let Some(switch) = self.config().quick_switches.get(id).cloned() else {
            debug!("quick switch: {from} asked for one there isn't");
            return;
        };
        let device = if switch.device_match.is_empty() {
            switch.device
        } else {
            let state = self.state_now();
            let traits = traits_of(plays::list(&state["devices"]), pressed);
            if !traits.is_some_and(|t| switch.pressed_on(pressed, &t)) {
                warn!("quick switch {id}: {from} asked for a device it doesn't hold for; ignored");
                return;
            }
            pressed.to_owned()
        };
        // On a console, `from` reads it there.
        let state = self.state_now();
        let at = self
            .plays_at_by(&state, &device)
            .filter(|_| self.read_at_by(&state, &device).as_deref() == Some(from));
        let Some(at) = at else {
            warn!("quick switch {id}: {from} asked, but its device doesn't play there; ignored");
            return;
        };
        if let Err(e) = self.quick_move(id, &at, Some(&device)) {
            info!("quick switch {id}: nothing moved: {}", e.text);
        }
    }

    /// Takes the requests of the cluster's clients ([`Self::quick_asked`]).
    pub fn take_quick_requests(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        self.computers()
            .set_quick(Arc::new(move |from, id, device| {
                let Some(shared) = weak.upgrade() else {
                    return;
                };
                let (from, id, device) = (from.to_owned(), id.to_owned(), device.to_owned());
                // Not on the link's thread, which carries reports.
                thread::spawn(move || shared.quick_asked(&from, &id, &device));
            }));
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::hid_kind::Kind;
    use crate::web::logs::LogRing;
    use crate::web::settings::Config;

    const PAD: &str = "28:CD:C1:00:00:A1";
    const KEYS: &str = "28:CD:C1:00:00:A2";

    fn shared() -> Arc<Shared> {
        Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ))
    }

    fn body() -> Value {
        json!({"name": "Desk", "devices": [PAD, KEYS], "device": KEYS,
               "buttons": ["key:E0", "key:39"], "hold_ms": 500})
    }

    fn plain() -> Traits {
        Traits::new("Device", Kind::Unknown, 0)
    }

    fn held(texts: &[&str]) -> Held {
        texts.iter().map(|t| t.parse().unwrap()).collect()
    }

    #[test]
    fn quick_switches_are_added_changed_and_removed() {
        let shared = shared();
        let id = shared.add_quick_switch(&body()).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(valid_id(&id), "{id}");
        let listed = shared.quick_json();
        assert_eq!(listed[0]["id"], id.as_str());
        assert_eq!(listed[0]["buttons"], json!(["key:39", "key:E0"]), "sorted");

        let wanted = shared.quick_wanted(KEYS, &plain()).unwrap();
        assert_eq!(wanted[0].hold, Duration::from_millis(500));
        assert_eq!(
            shared.quick_wanted(PAD, &plain()),
            None,
            "it's moved, not pressed on"
        );

        let epoch = shared.quick_epoch();
        shared
            .patch_quick_switch(&id, &json!({"hold_ms": 0}))
            .unwrap();
        assert_ne!(shared.quick_epoch(), epoch);
        assert_eq!(
            shared.quick_wanted(KEYS, &plain()).unwrap()[0].hold,
            Duration::ZERO
        );
        assert_eq!(
            shared
                .patch_quick_switch(&id, &json!({"buttons": []}))
                .unwrap_err()
                .status,
            400
        );
        let alone = shared.run_quick_switch(&id).unwrap_err();
        assert_eq!(alone.status, 409, "no other computer: {}", alone.text);
        assert!(shared.config().devices.is_empty(), "nothing was changed");

        shared.remove_quick_switch(&id).unwrap();
        assert_eq!(shared.remove_quick_switch(&id).unwrap_err().status, 404);
        assert_eq!(shared.run_quick_switch(&id).unwrap_err().status, 404);
        assert_eq!(shared.quick_wanted(KEYS, &plain()), None);
    }

    #[test]
    fn there_is_a_most() {
        let shared = shared();
        for _ in 0..MAX_QUICK_SWITCHES {
            shared.add_quick_switch(&body()).unwrap();
        }
        assert_eq!(shared.add_quick_switch(&body()).unwrap_err().status, 409);
    }

    #[test]
    fn a_request_from_a_computer_the_device_doesnt_play_on_is_ignored() {
        let shared = shared();
        let id = shared.add_quick_switch(&body()).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        shared.quick_asked("RC00000000000002", &id, KEYS);
        shared.quick_asked("RC00000000000002", "00000000", KEYS);
        let any = json!({"name": "Any", "device_match": "type:keyboard", "buttons": ["key:39"]});
        let any = shared.add_quick_switch(&any).unwrap()["id"].clone();
        shared.quick_asked("RC00000000000002", any.as_str().unwrap(), KEYS);
        assert!(shared.config().devices.is_empty());
    }

    #[test]
    fn the_order_is_the_lists_or_every_computers_by_name() {
        let members = [
            json!({"id": "RC00000000000001", "name": "den", "state": "this"}),
            json!({"id": "RC00000000000002", "name": "Attic", "state": "connected"}),
            json!({"id": "RC00000000000003", "name": "Desk", "state": "away"}),
        ];
        let mut switch = QuickSwitch::default();
        let (order, online) = computers(&switch, &members, None);
        assert_eq!(
            order,
            ["RC00000000000002", "RC00000000000001", "RC00000000000003"]
        );
        assert!(!online.contains("RC00000000000003"));
        switch.computers = vec!["RC00000000000003".into(), "RC00000000000001".into()];
        assert_eq!(computers(&switch, &members, None).0, switch.computers);
    }

    #[test]
    fn a_room_goes_through_the_pcs_in_it() {
        let members = [
            json!({"id": "RC00000000000001", "name": "Den", "state": "this", "room_id": "0000000a"}),
            json!({"id": "RC00000000000002", "name": "Attic", "state": "connected"}),
            json!({"id": "RC00000000000003", "name": "Couch", "state": "connected",
                   "room_id": "0000000a"}),
        ];
        let switch = QuickSwitch {
            room: ROOM_HERE.into(),
            ..QuickSwitch::default()
        };
        let mut config = Config::default();
        for (id, inside) in [
            ("0000000a", "0000000c"),
            ("0000000b", "0000000c"),
            ("0000000c", ""),
        ] {
            let room = crate::web::settings::Room {
                inside: inside.into(),
                ..Default::default()
            };
            config.rooms.insert(id.into(), room);
        }
        let rooms = |room: &str| rooms_with_pcs(&config, room, &members);
        assert_eq!(rooms("0000000c").len(), 3, "with the rooms in it");
        let near = [json!({"id": "RC00000000000004", "room_id": "0000000c"})];
        let around = rooms_with_pcs(&config, "0000000b", &near);
        assert_eq!(around, ["0000000c".to_owned()].into(), "none in its own");
        assert_eq!(rooms("0000000b").len(), 1, "never one beside it");
        let (order, online) = computers(&switch, &members, Some(&rooms("0000000a")));
        assert_eq!(order, ["RC00000000000003", "RC00000000000001"]);
        // From outside the room, the first in it.
        assert_eq!(
            next_computer(&order, &online, "RC00000000000002").as_deref(),
            Some("RC00000000000003")
        );
        let state = json!({"devices": [{"address": PAD, "room_id": "0000000a"},
                                       {"address": KEYS, "room_id": null}]});
        let shared = shared();
        let room = |device: &str| shared.quick_room(&switch, device, &state);
        assert_eq!(room(PAD).unwrap().as_deref(), Some("0000000a"));
        assert_eq!(room(KEYS).unwrap_err().status, 409);
        let mut with = body();
        with["room"] = json!("den");
        assert_eq!(shared.add_quick_switch(&with).unwrap_err().status, 400);
        with["room"] = json!("0000000b");
        let id = shared.add_quick_switch(&with).unwrap()["id"].clone();
        let gone = shared.run_quick_switch(id.as_str().unwrap()).unwrap_err();
        assert!(gone.text.contains("removed"), "{}", gone.text);
    }

    #[test]
    fn a_server_that_plays_no_devices_is_no_stop() {
        let members = [
            json!({"id": "RC00000000000001", "name": "A", "state": "this", "plays_devices": true}),
            json!({"id": "RC00000000000002", "name": "B", "state": "connected",
                   "plays_devices": false}),
            json!({"id": "RC00000000000003", "name": "C", "state": "connected"}),
        ];
        let next = |switch: &QuickSwitch, from: &str| {
            let (order, online) = computers(switch, &members, None);
            next_computer(&order, &online, from)
        };
        let mut switch = QuickSwitch::default();
        assert_eq!(
            next(&switch, "RC00000000000001").as_deref(),
            Some("RC00000000000003")
        );
        // Also when it's in the owner's own list.
        switch.computers = vec!["RC00000000000002".into(), "RC00000000000001".into()];
        assert_eq!(next(&switch, "RC00000000000001"), None);
    }

    #[test]
    fn one_for_a_kind_is_watched_on_each_and_moves_the_one_pressed() {
        let shared = shared();
        let any = json!({"name": "Any", "device_match": "console:playstation",
                         "device_except": [KEYS], "buttons": ["pad:LB", "pad:RB"]});
        let id = shared.add_quick_switch(&any).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let sony = Traits::new("DualSense", Kind::Controller, 0x054C);
        let xbox = Traits::new("Xbox Wireless Controller", Kind::Controller, 0x045E);
        assert_eq!(shared.quick_wanted(PAD, &sony).unwrap().len(), 1);
        assert_eq!(shared.quick_wanted(PAD, &xbox), None);
        assert_eq!(shared.quick_wanted(KEYS, &sony), None, "left out");

        let state = json!({"devices": [
            {"address": PAD, "name": "DualSense", "kind": "controller", "vendor_id": 0x054C},
            {"address": KEYS, "name": "DualSense", "kind": "controller", "vendor_id": 0x054C},
            {"address": "28:CD:C1:00:00:A3", "name": "Joy-Con (L)", "kind": "controller"},
            {"address": "28:CD:C1:00:00:A4", "name": "Joy-Con (R)", "kind": "controller",
             "pair_with": "28:CD:C1:00:00:A3"},
        ]});
        let moved = |shared: &Shared, pressed: Option<&str>| {
            let switch = shared.config().quick_switches[&id].clone();
            shared.quick_moved(&switch, pressed, &state)
        };
        assert_eq!(moved(&shared, Some(PAD)).unwrap(), [PAD.to_owned()].into());
        assert_eq!(moved(&shared, None).unwrap_err().status, 409);
        assert_eq!(shared.run_quick_switch(&id).unwrap_err().status, 409);

        // Every device of a kind; half a pair left out leaves out both.
        let kind = json!({"devices_match": "type:controller"});
        shared.patch_quick_switch(&id, &kind).unwrap();
        assert_eq!(moved(&shared, Some(PAD)).unwrap().len(), 4);
        let but = json!({"devices_except": ["28:CD:C1:00:00:A3"]});
        shared.patch_quick_switch(&id, &but).unwrap();
        let both = [PAD.to_owned(), KEYS.to_owned()].into();
        assert_eq!(moved(&shared, None).unwrap(), both);
    }

    #[test]
    fn listening_hears_one_combination_and_ends_when_its_let_go() {
        let shared = shared();
        assert_eq!(shared.quick_listen(PAD, false)["listening"], false);
        assert_eq!(shared.quick_wanted(PAD, &plain()), None);
        shared.quick_heard(PAD, &held(&["pad:X"]));

        assert_eq!(shared.quick_listen(PAD, true)["listening"], true);
        assert_eq!(
            shared.quick_wanted(PAD, &plain()),
            Some(vec![]),
            "watched meanwhile"
        );
        shared.quick_heard(PAD, &Held::new());
        assert_eq!(shared.quick_listen(PAD, false)["listening"], true);
        shared.quick_heard(PAD, &held(&["pad:LB"]));
        shared.quick_heard(PAD, &held(&["pad:LB", "pad:RB"]));
        shared.quick_heard(PAD, &held(&["pad:RB"]));
        let now = shared.quick_listen(PAD, false);
        assert_eq!(now["held"], json!(["pad:RB"]));
        assert_eq!(now["pressed"], json!(["pad:LB", "pad:RB"]));
        assert!(shared.quick_listening(PAD));
        shared.quick_heard(PAD, &Held::new());
        assert!(!shared.quick_listening(PAD));
        // Nothing after it.
        shared.quick_heard(PAD, &held(&["pad:A", "pad:B", "pad:X"]));
        let after = shared.quick_listen(PAD, false);
        assert_eq!(after["listening"], false);
        assert_eq!(after["pressed"], json!(["pad:LB", "pad:RB"]));
    }
}
