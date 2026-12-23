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

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use log::{debug, info, warn};
use serde_json::{json, Value};

use super::pairing::Refused;
use super::plays;
use super::settings::{QuickSwitch, MAX_BUTTONS, MAX_QUICK_SWITCHES};
use super::Shared;
use crate::quick_switch::{next_computer, Combination, Held};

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

fn refused(status: u16, text: impl Into<String>) -> Refused {
    Refused {
        status,
        text: text.into(),
    }
}

fn unknown() -> Refused {
    refused(404, "There's no such quick switch")
}

/// A new quick switch's id: 8 hex digits.
fn new_id() -> Result<String, Refused> {
    let mut bytes = [0; 4];
    getrandom::fill(&mut bytes).map_err(|_| refused(500, "No random numbers for an id"))?;
    Ok(crate::hex::encode(&bytes))
}

/// The computers a quick switch goes through and those online, by id, from
/// the state's cluster `members`. Without its own list: all, by name.
fn computers(switch: &QuickSwitch, members: &[Value]) -> (Vec<String>, BTreeSet<String>) {
    let id = |m: &Value| m["id"].as_str().map(str::to_owned);
    let online = members
        .iter()
        .filter(|m| matches!(m["state"].as_str(), Some("this" | "connected")))
        .filter_map(id)
        .collect();
    if !switch.computers.is_empty() {
        return (switch.computers.clone(), online);
    }
    let mut named: Vec<(String, String)> = members
        .iter()
        .filter_map(|m| Some((m["name"].as_str()?.to_lowercase(), id(m)?)))
        .collect();
    named.sort();
    (named.into_iter().map(|(_, id)| id).collect(), online)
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
    /// computer its device plays on (or would, asleep).
    ///
    /// # Errors
    /// As [`Self::quick_move`].
    pub fn run_quick_switch(&self, id: &str) -> Result<Value, Refused> {
        let device = self
            .config()
            .quick_switches
            .get(id)
            .map(|q| q.device.clone())
            .ok_or_else(unknown)?;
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
        self.quick_move(id, &from)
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
        let state = self.state_now();
        let own_id = self.computers().own_id();
        plays::list(&state["devices"])
            .iter()
            .find(|d| d["address"] == address)
            .and_then(|d| plays::plays_at(d, &own_id))
    }

    /// Moves quick switch `id`'s devices from the computer `from` to the
    /// next one online. Answers `{"to"}`: its name.
    ///
    /// # Errors
    /// [`Refused`]: 404 for one there isn't, 409 when no other computer is
    /// online, or why the settings can't be changed.
    pub fn quick_move(&self, id: &str, from: &str) -> Result<Value, Refused> {
        let switch = self
            .config()
            .quick_switches
            .get(id)
            .filter(|q| q.complete())
            .cloned()
            .ok_or_else(unknown)?;
        let state = self.state_now();
        let members = plays::list(&state["computers"]["cluster"]["members"]);
        let (order, online) = computers(&switch, members);
        let to = next_computer(&order, &online, from)
            .ok_or_else(|| refused(409, "No other computer it goes to is online"))?;
        let mut devices = BTreeSet::new();
        for address in &switch.devices {
            devices.extend(self.with_joycon_mate(address, &state));
        }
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
            .unwrap_or(&to)
            .to_owned();
        info!(
            "quick switch {id}: {} device(s) play on {name} now",
            devices.len()
        );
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
    pub fn quick_wanted(&self, address: &str) -> Option<Vec<Combination>> {
        let wanted: Vec<Combination> = self
            .config()
            .quick_switches
            .iter()
            .filter(|(_, q)| q.device == address && q.complete())
            .map(|(id, q)| Combination {
                id: id.clone(),
                buttons: q.held(),
                hold: Duration::from_millis(q.hold_ms.into()),
            })
            .collect();
        let listening = self.quick.listening().contains_key(address);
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

    /// Quick switch `id`'s buttons were pressed on a device that plays
    /// here: moves its devices, or on a client asks a server to. On a thread
    /// of its own: the caller carries reports, and saving can wait.
    pub fn quick_pressed(self: &Arc<Self>, id: String) {
        let shared = self.clone();
        let started = thread::Builder::new()
            .name("quick switch".into())
            .spawn(move || {
                if crate::role::is_client() {
                    if !shared.computers().ask_quick(&id) {
                        warn!("quick switch {id}: no server is connected to move its devices");
                    }
                    return;
                }
                let own_id = shared.computers().own_id();
                if let Err(e) = shared.quick_move(&id, &own_id) {
                    info!("quick switch {id}: nothing moved: {}", e.text);
                }
            });
        if let Err(e) = started {
            warn!("quick switch: can't start: {e}");
        }
    }

    /// Computer `from`, a member of the cluster, says quick switch `id`'s
    /// buttons were pressed there. Taken only if its device plays there.
    pub fn quick_asked(&self, from: &str, id: &str) {
        let device = self
            .config()
            .quick_switches
            .get(id)
            .map(|q| q.device.clone());
        let Some(device) = device else {
            debug!("quick switch: {from} asked for one there isn't");
            return;
        };
        if self.device_plays_at(&device).as_deref() != Some(from) {
            warn!("quick switch {id}: {from} asked, but its device doesn't play there; ignored");
            return;
        }
        if let Err(e) = self.quick_move(id, from) {
            info!("quick switch {id}: nothing moved: {}", e.text);
        }
    }

    /// Takes the requests of the cluster's clients ([`Self::quick_asked`]).
    pub fn take_quick_requests(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        self.computers().set_quick(Arc::new(move |from, id| {
            let Some(shared) = weak.upgrade() else {
                return;
            };
            let (from, id) = (from.to_owned(), id.to_owned());
            // Not on the link's thread, which carries reports.
            thread::spawn(move || shared.quick_asked(&from, &id));
        }));
    }
}

/// Checks `id` as a request names it: what [`new_id`] makes.
#[must_use]
pub fn valid_id(id: &str) -> bool {
    id.len() == 8
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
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

        let wanted = shared.quick_wanted(KEYS).unwrap();
        assert_eq!(wanted[0].hold, Duration::from_millis(500));
        assert_eq!(shared.quick_wanted(PAD), None, "it's moved, not pressed on");

        let epoch = shared.quick_epoch();
        shared
            .patch_quick_switch(&id, &json!({"hold_ms": 0}))
            .unwrap();
        assert_ne!(shared.quick_epoch(), epoch);
        assert_eq!(shared.quick_wanted(KEYS).unwrap()[0].hold, Duration::ZERO);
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
        assert_eq!(shared.quick_wanted(KEYS), None);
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
        shared.quick_asked("RC00000000000002", &id);
        shared.quick_asked("RC00000000000002", "00000000");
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
        let (order, online) = computers(&switch, &members);
        assert_eq!(
            order,
            ["RC00000000000002", "RC00000000000001", "RC00000000000003"]
        );
        assert!(!online.contains("RC00000000000003"));
        switch.computers = vec!["RC00000000000003".into(), "RC00000000000001".into()];
        assert_eq!(computers(&switch, &members).0, switch.computers);
    }

    #[test]
    fn listening_hears_one_combination_and_ends_when_its_let_go() {
        let shared = shared();
        assert_eq!(shared.quick_listen(PAD, false)["listening"], false);
        assert_eq!(shared.quick_wanted(PAD), None);
        shared.quick_heard(PAD, &held(&["pad:X"]));

        assert_eq!(shared.quick_listen(PAD, true)["listening"], true);
        assert_eq!(shared.quick_wanted(PAD), Some(vec![]), "watched meanwhile");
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
