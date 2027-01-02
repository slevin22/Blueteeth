//! Where each device plays, for the tray: its status
//! (`GET /api/v1/status`), and "Steal device"
//! (`POST /api/v1/devices/<address>/play-here`), which has a device that
//! plays on another computer of the cluster play on this one.
//!
//! Stealing sets the device's "Plays on" to this computer, as the window's
//! Devices page does, so it lasts until somebody changes it. The server
//! whose node holds the device follows the setting and moves it at once. A
//! Joy-Con pair plays where one of its halves says, so both are set.
//!
//! The Test page borrows a device the same way
//! (`POST /api/v1/devices/<address>/borrow`), but only while it is open: it
//! says so every few seconds (`…/borrow/keep`), and a loan it is silent
//! about for [`LOAN_FOR`] ends by itself, whatever became of the page. The
//! computer lending it keeps its virtual device and player number meanwhile
//! (the settings' `lent`), so it's the same player there once it's back.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeSet, HashMap};
use std::sync::{MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::pairing::Refused;
use super::Shared;

// =============================================================================
// Constants
// =============================================================================

/// How long a borrowed device stays after the page last said it's open.
const LOAN_FOR: Duration = Duration::from_secs(10);

// =============================================================================
// Types
// =============================================================================

/// Devices borrowed for a test, each with when it goes back.
pub(super) type Loans = HashMap<String, Instant>;

/// Per stolen device: it and the other half of its pair, each with the
/// computer it was set to play on before.
pub(super) type Stolen = HashMap<String, Vec<(String, String)>>;

// =============================================================================
// Helpers
// =============================================================================

/// Whether `address` is one of the devices `before` tells of.
fn is_among(before: &[(String, String)], address: &str) -> bool {
    before.iter().any(|(one, _)| one == address)
}

/// Whether the `computer` setting `choice` names a place of its own, no
/// computer: a console or a TV box.
pub(crate) fn is_own_place(choice: &str) -> bool {
    crate::console::node_of(choice).is_some() || crate::tvs::tv_of(choice).is_some()
}

pub(super) fn list_mut(value: &mut Value) -> &mut [Value] {
    value.as_array_mut().map_or(&mut [], Vec::as_mut_slice)
}

pub(super) fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// The id of the computer a connected `device` (as the state lists it) plays
/// on or waits for, or its console or TV box as its setting names it
/// ([`is_own_place`]); `None` for one that isn't connected.
pub(super) fn plays_at(device: &Value, own_id: &str) -> Option<String> {
    if device["connected"] != true {
        return None;
    }
    let id = device["plays_on"]
        .as_str()
        // Another server's entry: it plays on that server.
        .or_else(|| device["held_by"]["id"].as_str())
        .or_else(|| {
            let set = device["settings"]["computer"].as_str();
            set.filter(|set| is_own_place(set))
        })
        .unwrap_or(own_id);
    Some(id.to_owned())
}

/// The name of the computer a connected `device` (as the state lists it)
/// plays on or waits for, if that isn't this one, `own_id`.
fn elsewhere(device: &Value, own_id: &str) -> Option<String> {
    if device["connected"] != true {
        return None;
    }
    let name = match device["plays_on"].as_str() {
        Some(id) if id == own_id => return None,
        Some(_) => &device["plays_on_name"],
        // Another server's entry: it plays on that server.
        None if device["held_by"].is_object() => &device["held_by"]["name"],
        None => return None,
    };
    Some(name.as_str().unwrap_or("another PC").to_owned())
}

/// The status from the window's `state`, on the computer `own_id`. A device
/// can be stolen if it plays elsewhere and this computer `may_play` it: it
/// isn't a client, which changes nothing, nor one that plays no devices.
fn status_of(state: &Value, own_id: &str, may_play: bool) -> Value {
    let nodes: Vec<Value> = list(&state["nodes"])
        .iter()
        .filter(|n| n["serial"] != own_id) // its phones
        .map(|n| json!({"serial": n["serial"], "name": n["name"], "plugged_in": n["plugged_in"]}))
        .collect();
    let devices: Vec<Value> = list(&state["devices"])
        .iter()
        .map(|d| {
            let elsewhere = elsewhere(d, own_id);
            json!({
                "address": d["address"],
                "name": d["label"],
                "node": d["node"],
                "can_steal": elsewhere.is_some() && may_play,
                "plays_on": elsewhere,
            })
        })
        .collect();
    json!({"nodes": nodes, "devices": devices})
}

/// `address` and the other half of its Joy-Con pair, from any of `lists` of
/// devices: only the computer a pair plays on knows it.
fn with_mate<'a>(address: &str, lists: impl Iterator<Item = &'a Value>) -> BTreeSet<String> {
    let mut all = BTreeSet::from([address.to_owned()]);
    for device in lists.flat_map(list) {
        let pair = (device["address"].as_str(), device["pair_with"].as_str());
        if let (Some(one), Some(other)) = pair {
            if one == address {
                all.insert(other.to_owned());
            } else if other == address {
                all.insert(one.to_owned());
            }
        }
    }
    all
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// `GET /api/v1/status`: every node and device of the cluster, in short.
    #[must_use]
    pub fn status_json(&self) -> Value {
        let state = self.recent_state();
        let computers = self.computers();
        let own = computers.own_id();
        let client = crate::role::is_client();
        let plays = computers.plays_devices(crate::computers::THIS);
        let mut status = status_of(&state, &own, !client && plays);
        // For the tray's "Disable playing on this PC".
        let fixed = if client {
            Some("set it on a server")
        } else if plays && !computers.others_play() {
            Some("no other server to play on")
        } else {
            None
        };
        status["playing"] = json!({ "server": own, "disabled": !plays, "fixed": fixed });
        // For the tray: a client has no pairing screen.
        status["role"] = json!(crate::role::current().word());
        // Those that move the same devices whatever they're pressed on.
        if !client {
            status["quick"] = self
                .config()
                .quick_switches
                .iter()
                .filter(|(_, q)| q.complete())
                .filter(|(_, q)| {
                    q.device_match.is_empty()
                        || !q.devices.is_empty()
                        || !q.devices_match.is_empty()
                })
                .map(|(id, q)| json!({"id": id, "name": q.name}))
                .collect();
        }
        self.add_automations_status(&mut status);
        status
    }

    /// Where a phone can play now, as (setting, name): the computers that play
    /// devices and are connected, then the consoles. A client changes no
    /// settings, so a phone that joined there stays there.
    #[must_use]
    pub fn phone_places(&self) -> Vec<(String, String)> {
        let state = self.recent_state();
        let named = |v: &Value| v["name"].as_str().unwrap_or_default().to_owned();
        let client = crate::role::is_client();
        let members = list(&state["computers"]["cluster"]["members"]).iter();
        let members = members
            .filter(|m| m["plays_devices"] != false)
            .filter_map(|m| match m["state"].as_str()? {
                "this" => Some((crate::computers::THIS.to_owned(), named(m))),
                "connected" if !client => Some((m["id"].as_str()?.to_owned(), named(m))),
                _ => None,
            });
        let nodes = list(&state["nodes"]).iter().filter(|_| !client);
        // Of a console with two ways, its players.
        let config = self.config().clone();
        let consoles = nodes
            .filter(|n| n["console"]["connected"] == true)
            .filter(|n| {
                n["serial"]
                    .as_str()
                    .is_some_and(|s| config.player_node(s) == s)
            })
            .filter_map(|n| Some((format!("node:{}", n["serial"].as_str()?), named(n))));
        let tvs = list(&state["tvs"]).iter().filter(|_| !client);
        let tvs = tvs
            .filter(|t| t["ready"] == true)
            .filter_map(|t| Some((crate::tvs::tv_choice(t["id"].as_str()?), named(t))));
        members.chain(consoles).chain(tvs).collect()
    }

    /// Where the connected device at `address` plays, as
    /// [`Self::phone_places`] names it, and its player number there.
    #[must_use]
    pub fn phone_plays(&self, address: &str) -> (Option<String>, Option<u8>) {
        let state = self.recent_state();
        let device = list(&state["devices"])
            .iter()
            .find(|d| d["address"] == address);
        let Some(device) = device else {
            return (None, None);
        };
        let own = self.computers().own_id();
        let at = plays_at(device, &own).map(|at| {
            if at == own {
                crate::computers::THIS.to_owned()
            } else {
                at
            }
        });
        let slot = device["player_slot"].as_u64();
        let slot = slot.and_then(|slot| u8::try_from(slot).ok());
        (at, slot.filter(|slot| *slot > 0))
    }

    /// A phone left: nothing is kept of what was set for it.
    pub fn phone_left(&self, address: &str) {
        if !self.config().devices.contains_key(address) {
            return;
        }
        let forgotten = self.edit_settings(|c| {
            c.forget_device(address, true, None);
            Ok(())
        });
        if let Err(e) = forgotten {
            log::warn!(
                "guests: can't forget the settings of {address}: {}",
                Refused::from(e).text
            );
        }
    }

    /// Forgets what was set for phones of this computer that are gone without
    /// a word, as when the service was stopped. `here`: those that play now.
    pub fn forget_old_phones(&self, here: &[String]) {
        let own = self.computers().own_id();
        let old: Vec<String> = {
            let config = self.config();
            let phones = config.devices.keys().filter(|a| {
                crate::hex::address(a).is_some_and(|a| crate::phone::is_phone_of(&a, &own))
            });
            phones.filter(|a| !here.contains(a)).cloned().collect()
        };
        for address in &old {
            self.phone_left(address);
        }
    }

    /// Refuses the microphone of the device at `address` if it plays on this
    /// PC, or is to, and that can't carry one
    /// ([`crate::attach_driver::carries_microphone`]). Another server of the
    /// cluster sees to itself: it leaves the microphone out.
    ///
    /// # Errors
    /// [`Refused`], 409, with why.
    pub(super) fn check_microphone(
        &self,
        address: &str,
        patch: &serde_json::Value,
    ) -> Result<(), Refused> {
        if crate::attach_driver::carries_microphone() {
            return Ok(());
        }
        let set = self.config().device(address).computer;
        let computer = patch["computer"].as_str().unwrap_or(&set);
        let computer = if computer == crate::computers::DEFAULT {
            self.config().settings.computers.default.clone()
        } else {
            computer.to_owned()
        };
        let here = computer == crate::computers::THIS || computer == self.computers().own_id();
        if !here {
            return Ok(());
        }
        Err(super::pairing::refused(
            409,
            crate::attach_driver::NO_MICROPHONE,
        ))
    }

    /// Refuses `computer` (a server's id, `this` or `default`) as a place to
    /// play if it plays no devices.
    ///
    /// # Errors
    /// [`Refused`], 409, with its name.
    pub fn check_plays(&self, computer: &str) -> Result<(), Refused> {
        let computers = self.computers();
        if let Some(id) = crate::tvs::tv_of(computer) {
            if self.config().tvs.contains_key(id) {
                return Ok(());
            }
            return Err(super::pairing::refused(
                404,
                "There is no such TV box any more",
            ));
        }
        if computer == crate::computers::DEFAULT
            || crate::console::node_of(computer).is_some()
            || computers.plays_devices(computer)
        {
            return Ok(());
        }
        let own = computers.own_id();
        let id = if computer == crate::computers::THIS {
            &own
        } else {
            computer
        };
        let name = computers.display_name(id).unwrap_or_else(|| id.to_owned());
        Err(Refused {
            status: 409,
            text: format!("{name} is set to play no devices (Network, Servers)"),
        })
    }

    /// "Steal device": the device at `address`, which plays on another
    /// computer, plays on this one from now on. Answers `{"name", "from"}`:
    /// the device, and the computer it played on.
    ///
    /// # Errors
    /// [`Refused`]: 404 for a device that isn't connected, 409 if it plays
    /// here already, or why the settings can't be changed.
    pub fn play_here(&self, address: &str) -> Result<Value, Refused> {
        self.take_device(address, false)
    }

    /// [`Self::play_here`]; `lent`: only for a while, so the computer it
    /// plays on keeps its place.
    fn take_device(&self, address: &str, lent: bool) -> Result<Value, Refused> {
        let state = self.state_now();
        let device = list(&state["devices"])
            .iter()
            .find(|d| d["address"] == address && d["connected"] == true)
            .ok_or_else(|| Refused {
                status: 404,
                text: "That device isn't connected now".into(),
            })?;
        let name = device["label"].as_str().unwrap_or(address);
        let own_id = self.computers().own_id();
        let from = elsewhere(device, &own_id).ok_or_else(|| Refused {
            status: 409,
            text: format!("{name} plays on this computer already"),
        })?;
        self.check_plays(crate::computers::THIS)?;
        let from_id = plays_at(device, &own_id).unwrap_or_default();
        let here = json!({"computer": crate::computers::THIS});
        // Read before the change, which is made to both halves of a pair.
        let before: Vec<(String, String)> = {
            let both = self.with_joycon_mate(address, &state);
            let config = self.config();
            both.into_iter()
                .map(|one| {
                    let set = config.device(&one).computer;
                    // Set to play here all along, and played there for want
                    // of this computer: back means there.
                    let here = set == crate::computers::THIS;
                    (one, if here { from_id.clone() } else { set })
                })
                .collect()
        };
        if lent {
            // Before it moves, so whoever moves it knows.
            self.edit_settings(|c| {
                let both = before.iter().map(|(one, _)| (one.clone(), from_id.clone()));
                c.lent.extend(both);
                Ok(())
            })?;
        }
        if let Err(why) = self.patch_device(address, &here, "steal device") {
            self.edit_settings_anyway(|c| c.lent.retain(|a, _| !is_among(&before, a)));
            return Err(why);
        }
        self.stolen().insert(address.to_owned(), before);
        Ok(json!({"name": name, "from": from}))
    }

    /// Undoes [`Self::play_here`]: the device at `address` plays where it
    /// did before, unless it was set to play elsewhere since.
    ///
    /// # Errors
    /// [`Refused`]: 404 if it wasn't stolen, 409 if it was moved since, or
    /// why the settings can't be changed.
    pub fn give_back(&self, address: &str) -> Result<Value, Refused> {
        let before = self.stolen().get(address).cloned();
        // Borrowed before the service last stopped.
        let before = before.or_else(|| self.config().borrowed_devices.get(address).cloned());
        let before = before.ok_or_else(|| Refused {
            status: 404,
            text: "That device wasn't taken from another PC".into(),
        })?;
        if self.config().device(address).computer != crate::computers::THIS {
            return Err(Refused {
                status: 409,
                text: "It was moved again since".into(),
            });
        }
        for (_, computer) in &before {
            self.check_plays(computer)?;
        }
        // Both halves of a pair or neither.
        self.edit_settings(|c| {
            c.borrowed_devices.remove(address);
            c.lent.retain(|a, _| !is_among(&before, a));
            before.iter().try_for_each(|(one, computer)| {
                let patch = json!({ "computer": computer });
                c.patch_device(one, &patch).map(|_| ())
            })
        })?;
        self.stolen().remove(address);
        self.loans().remove(address);
        log::info!("give back: {address} plays where it did before");
        self.computers().share_now(); // before it goes
        self.presentation_changed();
        Ok(json!({}))
    }

    /// The Test page borrows the device at `address`: [`Self::play_here`],
    /// until the page is closed.
    ///
    /// # Errors
    /// As [`Self::play_here`].
    pub fn borrow_device(&self, address: &str) -> Result<Value, Refused> {
        let taken = self.take_device(address, true)?;
        // First: what is kept as borrowed without this is given back.
        self.loans()
            .insert(address.to_owned(), Instant::now() + LOAN_FOR);
        // Kept, so it goes back even if the service is killed meanwhile.
        let before = self.stolen().get(address).cloned().unwrap_or_default();
        self.edit_settings_anyway(|c| {
            c.borrowed_devices.insert(address.to_owned(), before);
        });
        log::info!("test: {address} is borrowed while the Test page is open");
        Ok(taken)
    }

    /// The Test page is still open on the device it borrowed.
    ///
    /// # Errors
    /// [`Refused`]: 404 if the loan is over.
    pub fn keep_loan(&self, address: &str) -> Result<Value, Refused> {
        let moved = self.config().device(address).computer != crate::computers::THIS;
        let mut loans = self.loans();
        if moved {
            loans.remove(address);
        }
        let until = loans.get_mut(address).ok_or_else(|| Refused {
            status: 404,
            text: "It isn't borrowed any more".into(),
        })?;
        *until = Instant::now() + LOAN_FOR;
        Ok(json!({}))
    }

    /// Gives back what was borrowed by a page that is gone by `now`; `None`:
    /// everything, as the service stops.
    pub fn end_loans(&self, now: Option<Instant>) {
        let kept: Vec<String> = self.config().borrowed_devices.keys().cloned().collect();
        let over: BTreeSet<String> = {
            let loans = self.loans();
            let ended = loans
                .iter()
                .filter(|(_, until)| now.is_none_or(|now| **until <= now))
                .map(|(address, _)| address.clone());
            // Those of a service that was killed have no page any more.
            let left = kept.into_iter().filter(|a| !loans.contains_key(a));
            ended.chain(left).collect()
        };
        for address in over {
            // Moved again meanwhile, or its PC plays no devices now: then
            // it stays where it is.
            if let Err(why) = self.give_back(&address) {
                log::warn!("test: {address} isn't given back: {}", why.text);
            }
            self.loans().remove(&address);
            if self.config().borrowed_devices.contains_key(&address) {
                self.edit_settings_anyway(|c| {
                    let before = c.borrowed_devices.remove(&address).unwrap_or_default();
                    c.lent.retain(|a, _| !is_among(&before, a));
                });
            }
        }
    }

    /// The computer lending the device at `address` for a test, if one is.
    #[must_use]
    pub fn lent_by(&self, address: &str) -> Option<String> {
        self.config().lent.get(address).cloned()
    }

    fn loans(&self) -> MutexGuard<'_, Loans> {
        self.loans.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn stolen(&self) -> MutexGuard<'_, Stolen> {
        self.stolen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The device at `address`, and the other half of its Joy-Con pair now:
    /// the window shows them as one, so what is done to one is to both.
    pub(crate) fn whole_pair(&self, address: &str) -> BTreeSet<String> {
        self.with_joycon_mate(address, &self.state_now())
    }

    /// `address`, and the other half when it's in a Joy-Con pair, here or on
    /// another server. `state`: the window's.
    pub(super) fn with_joycon_mate(&self, address: &str, state: &Value) -> BTreeSet<String> {
        let remote = self.computers().remote_status();
        let lists = remote
            .iter()
            .flat_map(|(_, _, status)| [&status["devices"], &status["playing"]])
            .chain([&state["devices"]]);
        with_mate(address, lists)
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    const HERE: &str = "RC00000000000001";
    const DESK: &str = "RC00000000000002";
    const PAD: &str = "28:CD:C1:00:00:A1";
    const LEFT: &str = "28:CD:C1:00:00:A2";
    const RIGHT: &str = "28:CD:C1:00:00:A3";

    #[test]
    fn a_device_plays_elsewhere_only_while_another_computer_has_it() {
        let at = |device: Value| elsewhere(&device, HERE);
        // This server's node, played here, there, or waiting for there.
        assert_eq!(at(json!({"connected": true, "plays_on": null})), None);
        let away = json!({"connected": true, "plays_on": DESK, "plays_on_name": "DESK-PC"});
        assert_eq!(at(away).as_deref(), Some("DESK-PC"));
        // Another server's node: played there, on a third, or sent here.
        let held = |plays_on: Value, name: Value| {
            json!({"connected": true, "plays_on": plays_on, "plays_on_name": name,
                   "held_by": {"id": DESK, "name": "DESK-PC"}})
        };
        assert_eq!(
            at(held(Value::Null, Value::Null)).as_deref(),
            Some("DESK-PC")
        );
        let third = held(json!("RC00000000000003"), json!("DEN-PC"));
        assert_eq!(at(third).as_deref(), Some("DEN-PC"));
        assert_eq!(at(held(json!(HERE), json!("ME"))), None);
        // Asleep: nowhere.
        let asleep = json!({"connected": false, "held_by": {"name": "DESK-PC"}});
        assert_eq!(at(asleep.clone()), None);

        let id = |device: Value| plays_at(&device, HERE);
        assert_eq!(id(json!({"connected": true})).as_deref(), Some(HERE));
        assert_eq!(id(held(Value::Null, Value::Null)).as_deref(), Some(DESK));
        assert_eq!(id(held(json!(HERE), json!("ME"))).as_deref(), Some(HERE));
        assert_eq!(id(asleep), None);
    }

    #[test]
    fn the_status_offers_stealing_on_servers_only() {
        let state = json!({
            "nodes": [{"serial": "S1", "name": "Den", "plugged_in": true, "firmware": "0.13.3"}],
            "devices": [
                {"address": PAD, "label": "Pad", "node": "S1", "connected": true,
                 "held_by": {"id": DESK, "name": "DESK-PC"}},
                {"address": LEFT, "label": "Keys", "node": null, "connected": false},
            ],
        });
        let server = status_of(&state, HERE, true);
        assert_eq!(
            server["nodes"],
            json!([{"serial": "S1", "name": "Den", "plugged_in": true}])
        );
        assert_eq!(
            server["devices"][0],
            json!({"address": PAD, "name": "Pad", "node": "S1",
                   "plays_on": "DESK-PC", "can_steal": true})
        );
        assert_eq!(server["devices"][1]["can_steal"], false);
        let client = status_of(&state, HERE, false);
        assert_eq!(client["devices"][0]["plays_on"], "DESK-PC");
        assert_eq!(client["devices"][0]["can_steal"], false);
    }

    #[test]
    fn a_borrowed_device_goes_back_once_the_page_is_silent() {
        let logs = std::sync::Arc::new(crate::web::logs::LogRing::default());
        let shared = Shared::new(crate::web::settings::Config::default(), None, logs);
        let plays_on = || shared.config().device(PAD).computer;
        let lend = |until: Instant| {
            let here = json!({"computer": crate::computers::THIS});
            shared.config().patch_device(PAD, &here).unwrap();
            let before = vec![(PAD.to_owned(), crate::computers::DEFAULT.to_owned())];
            shared.stolen().insert(PAD.into(), before);
            shared.loans().insert(PAD.into(), until);
        };
        let start = Instant::now();
        lend(start);
        // The page is open: kept past what it had.
        shared.keep_loan(PAD).unwrap();
        shared.end_loans(Some(start + LOAN_FOR / 2));
        assert_eq!(plays_on(), crate::computers::THIS);
        // It's gone.
        shared.end_loans(Some(start + LOAN_FOR * 2));
        assert_eq!(plays_on(), crate::computers::DEFAULT);
        assert_eq!(shared.keep_loan(PAD).unwrap_err().status, 404);
        // The service stops: at once.
        lend(start + LOAN_FOR);
        shared.end_loans(None);
        assert_eq!(plays_on(), crate::computers::DEFAULT);
        // It was killed: the next one gives it back.
        let here = json!({"computer": crate::computers::THIS});
        shared.config().patch_device(PAD, &here).unwrap();
        let before = vec![(PAD.to_owned(), DESK.to_owned())];
        let saved = |c: &mut crate::web::settings::Config| {
            c.borrowed_devices.insert(PAD.into(), before);
        };
        saved(&mut shared.config());
        shared.end_loans(Some(start));
        assert_eq!(plays_on(), DESK);
        assert!(shared.config().borrowed_devices.is_empty());
    }

    #[test]
    fn both_halves_of_a_pair_move_whichever_is_stolen() {
        let ours = json!([{"address": LEFT}, {"address": RIGHT}, {"address": PAD}]);
        let theirs = json!([{"address": LEFT, "pair_with": RIGHT}]);
        let both = BTreeSet::from([LEFT.to_owned(), RIGHT.to_owned()]);
        assert_eq!(with_mate(LEFT, [&ours, &theirs].into_iter()), both);
        assert_eq!(with_mate(RIGHT, [&ours, &theirs].into_iter()), both);
        let alone = BTreeSet::from([PAD.to_owned()]);
        assert_eq!(with_mate(PAD, [&ours, &theirs].into_iter()), alone);
    }
}
