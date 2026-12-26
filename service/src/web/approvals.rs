//! Which Bluetooth devices may be a keyboard, a mouse or anything else that
//! is passed through as it is (docs/clustering.md, "Devices a node
//! announces").
//!
//! A node says what is connected to it, and nothing proves it: whoever holds
//! a node's link key could announce a keyboard and type on the PCs. So a
//! device is presented as it is only if somebody approved it: it was paired
//! from a window (or MQTT), allowed there, or known when this began to be
//! kept. Any other waits, connected but doing nothing, and the window asks,
//! as it does for unknown devices.
//!
//! - An approval is the shared item `approved/<address>`, `{"can": bits}`
//!   ([`crate::hid_kind::abilities`]): what the device could do when it was
//!   first seen after the approval. One that later can do more is asked
//!   about again. Clients read these and can't write them.
//! - A device with a profile of its own (a game controller) shows up as that
//!   controller whatever it says of itself, so it waits for nobody.
//! - `approved/since` says approvals are kept. Until a server has made it
//!   nothing is held back: then everything known counts as approved.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use log::info;
use serde_json::{json, Value};

use super::model::address_text;
use super::pairing::Held;
use super::Shared;
use crate::computers::sharing::APPROVED;
use crate::hid_kind::{self, abilities, Kind};
use crate::share::BOND_PREFIX;
use crate::tunnel::bonds::Address;
use crate::tunnel::message::{DevConnected, Message};

// =============================================================================
// Constants
// =============================================================================

/// The item that says approvals are kept.
const SINCE: &str = "approved/since";

/// How long a device is held before the window asks: an approval on its way
/// (a pairing's end, another server's yes) is in by then.
const ASK_AFTER: Duration = Duration::from_secs(1);

// =============================================================================
// Types
// =============================================================================

/// What isn't in the shared table.
#[derive(Debug, Default)]
pub(super) struct Approvals {
    /// On a client, which can't write the table: its own approvals, until
    /// the service stops.
    own: BTreeMap<String, Option<u8>>,
    /// Refused in the window: not asked about again until the service stops
    /// or they are paired.
    refused: BTreeSet<Address>,
    /// The forgets taken from the shared table: when each was made (Unix ms).
    forgets: BTreeMap<Address, u64>,
}

/// What is known of a device's approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Approval {
    /// Approvals aren't kept (yet).
    NotKept,
    No,
    /// Approved, for these abilities (`None`: for what it first shows).
    Yes(Option<u8>),
}

fn key(address: &str) -> String {
    format!("{APPROVED}{address}")
}

fn can_of(item: &Value) -> Option<u8> {
    item.get("can")?.as_u64()?.try_into().ok()
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    fn approvals(&self) -> MutexGuard<'_, Approvals> {
        self.approvals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn publish_approval(&self, key: &str, value: Option<Value>) {
        let parts = self.computers().sharing().set(key, value);
        self.computers().share_out(&parts, None);
    }

    fn approval(&self, address: &str) -> Approval {
        let sharing = self.computers().sharing();
        if sharing.get(SINCE).is_none() {
            return Approval::NotKept;
        }
        let shared = sharing.get(&key(address)).map(|item| can_of(&item));
        let own = self.approvals().own.get(address).copied();
        match (shared, own) {
            (Some(can), own) => Approval::Yes(can.or(own.flatten())),
            (None, Some(own)) => Approval::Yes(own),
            (None, None) => Approval::No,
        }
    }

    /// Whether the device at `address` is approved; `None` while approvals
    /// aren't kept or are still arriving.
    pub(super) fn approved(&self, address: &str) -> Option<bool> {
        if self.computers().sharing().adopting() {
            return None;
        }
        match self.approval(address) {
            Approval::NotKept => None,
            Approval::No => Some(false),
            Approval::Yes(_) => Some(true),
        }
    }

    /// Starts keeping approvals, once: every device known by now is approved,
    /// so nobody is asked about one they use. The start-up and the room
    /// chooser's thread call this.
    pub fn approve_known(&self) {
        let sharing = self.computers().sharing();
        if crate::role::is_client()
            || !sharing.started()
            || sharing.adopting()
            || sharing.get(SINCE).is_some()
        {
            return;
        }
        let mut known: BTreeSet<String> = self
            .bonds()
            .entries()
            .map(|(address, _)| address_text(address))
            .collect();
        let shared = sharing.under(BOND_PREFIX).into_iter();
        known.extend(shared.filter_map(|(rest, _)| Some(rest.split('/').next()?.to_owned())));
        known.extend(self.model().remembered.keys().cloned());
        {
            let config = self.config();
            known.extend(config.devices.keys().cloned());
            known.retain(|address| {
                crate::hex::address(address).is_some() && !config.forgotten.contains_key(address)
            });
        }
        for address in &known {
            if sharing.get(&key(address)).is_none() {
                self.publish_approval(&key(address), Some(json!({})));
            }
        }
        self.publish_approval(SINCE, Some(json!({ "at": crate::share::now_ms() })));
        info!(
            "devices: the {} known are approved; a new one that isn't paired from the window is asked about",
            known.len()
        );
    }

    /// Approves the device at `address`: for `can`, or for whatever it shows
    /// first (`None`).
    pub(super) fn approve(&self, address: Address, can: Option<u8>) {
        let text = address_text(&address);
        {
            let mut approvals = self.approvals();
            approvals.refused.remove(&address);
            if crate::role::is_client() {
                approvals.own.insert(text, can);
                return;
            }
        }
        let item = can.map_or_else(|| json!({}), |can| json!({ "can": can }));
        self.publish_approval(&key(&text), Some(item));
    }

    /// [`Self::approve`] for one that isn't approved yet (a pairings file).
    pub(super) fn approve_new(&self, address: Address) {
        if self.approval(&address_text(&address)) == Approval::No {
            self.approve(address, None);
        }
    }

    /// The device at `address` was forgotten: it is asked about again.
    pub(super) fn disapprove(&self, address: &Address) {
        let text = address_text(address);
        self.approvals().own.remove(&text);
        if !crate::role::is_client() {
            self.publish_approval(&key(&text), None);
        }
    }

    /// Forgets here what was forgotten on another server, or while this one
    /// was off. A device with a bond goes with its bond; one without (a
    /// Switch 2 controller) has only its approval to say so. This server's
    /// nodes are told, those that are off when they're back, and the name it
    /// gave itself goes unless its settings are kept. About once a second.
    pub(super) fn take_forgets(&self) {
        let deleted: BTreeMap<Address, u64> = self
            .computers()
            .sharing()
            .deleted_under(APPROVED)
            .into_iter()
            .filter_map(|(text, at)| Some((crate::hex::address(&text)?, at)))
            .collect();
        let (new, back) = {
            let mut approvals = self.approvals();
            let back: Vec<Address> = approvals
                .forgets
                .keys()
                .filter(|a| !deleted.contains_key(*a))
                .copied()
                .collect();
            approvals.forgets.retain(|a, _| deleted.contains_key(a));
            let new: Vec<(Address, u64)> = deleted
                .into_iter()
                .filter(|(a, at)| approvals.forgets.get(a) != Some(at))
                .collect();
            (new, back)
        };
        // Paired again: nodes not told yet aren't any more.
        for address in back {
            if self.approved(&address_text(&address)) == Some(true) {
                self.switch2_taken(&address);
            }
        }
        for (address, at) in new {
            let text = address_text(&address);
            if self.approved(&text) != Some(false) {
                continue; // approved by this client itself, or not known yet
            }
            // A finished pairing of it is what was forgotten; a running one
            // pairs it again.
            self.radio().forgotten(&address);
            if self.radio().pairing_or_paired(&address) {
                continue;
            }
            {
                let mut book = self.bonds();
                if book.entry(&address).is_some() {
                    continue; // its bond's own forget is on its way
                }
                if !book.forgetting(&address) {
                    let outcome = book.forget(address).0;
                    self.apply_bonds(&book, outcome);
                }
            }
            self.approvals().forgets.insert(address, at);
            let kept = {
                let config = self.config();
                config.forgotten.contains_key(&text) || config.devices.contains_key(&text)
            };
            if !kept {
                self.forget_device_name(&text);
            }
            self.drop_forgotten(&address);
            self.state_changed();
        }
    }

    /// The window's Refuse for a held device: its nodes let go of it.
    pub(super) fn refuse_held(&self, address: Address, nodes: Vec<String>) {
        self.approvals().refused.insert(address);
        info!(
            "window: the owner refused {}; it stays held if it connects again",
            address_text(&address)
        );
        for node in nodes {
            if !crate::computers::is_computer_id(&node) {
                self.send_to_node(&node, Message::DevDrop { address });
            }
        }
    }

    /// Whether `dev`, connected to `node`, may be a device of a PC now. If
    /// not, it's to be held, and this asked again while it is (`held_for`):
    /// the window asks about it meanwhile.
    ///
    /// `as_is`: it would be passed through as it is, not shown as the
    /// controller its profile makes of it. `trusted`: what announces it could
    /// do the same without us, or has checked it.
    #[must_use]
    pub fn may_play(
        &self,
        node: &str,
        dev: &DevConnected,
        as_is: bool,
        trusted: bool,
        held_for: Option<Duration>,
    ) -> bool {
        let can = if as_is { abilities(&dev.descriptor) } else { 0 };
        let before = match self.approval(&address_text(&dev.address)) {
            Approval::NotKept => return true,
            Approval::Yes(None) => {
                self.approve(dev.address, Some(can));
                return true;
            }
            Approval::Yes(Some(may)) if can & !may == 0 => return true,
            Approval::Yes(Some(may)) => Some(may),
            Approval::No if !as_is => return true,
            Approval::No => None,
        };
        if trusted {
            return true;
        }
        let now = Instant::now();
        if held_for.is_none_or(|held| held < ASK_AFTER)
            || self.approvals().refused.contains(&dev.address)
        {
            return false;
        }
        let kind = if can & hid_kind::TYPES != 0 {
            "keyboard"
        } else if can & hid_kind::POINTS != 0 {
            "mouse"
        } else if hid_kind::classify(&dev.descriptor, dev.id_source, dev.vendor_id)
            == Kind::Controller
        {
            "gamepad"
        } else {
            "other"
        };
        let known = before.is_some();
        let held = Held {
            can: can | before.unwrap_or(0),
            known,
        };
        let mut radio = self.radio();
        // It may be the one being paired there, under another address.
        if radio.pairing_now(now).is_some_and(|(on, ..)| on == node) {
            return false;
        }
        if radio.hold(node, dev, kind, held, now) {
            info!(
                "node {node}: {} \"{}\" {}; held until somebody allows it in the window",
                address_text(&dev.address),
                dev.name,
                if known {
                    "can now type or point, which it couldn't before"
                } else {
                    "wasn't paired from a window"
                }
            );
        }
        false
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::tunnel::message::{IdSource, Transport};
    use crate::web::logs::LogRing;
    use crate::web::settings::Config;

    const NODE: &str = "N1";
    const KEYBOARD: [u8; 7] = [0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0xC0];
    const MOUSE: [u8; 7] = [0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0xC0];
    const OLD: Address = [0x28, 0xCD, 0xC1, 0x00, 0x00, 0x01];
    const NEW: Address = [0x28, 0xCD, 0xC1, 0x00, 0x00, 0x02];
    const LONG: Option<Duration> = Some(Duration::from_secs(5));

    /// A server that knows [`OLD`].
    fn server() -> Arc<Shared> {
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        shared.start_computers(None);
        shared.start_sharing_in(None, None, None);
        shared.remember_device_name(&address_text(&OLD), "Old");
        shared
    }

    fn device(address: Address, descriptor: &[u8]) -> DevConnected {
        DevConnected {
            dev: 0,
            transport: Transport::Classic,
            address_type: 0,
            address,
            id_source: IdSource::Unknown,
            vendor_id: 0,
            product_id: 0,
            version: 0,
            name: "Thing".into(),
            descriptor: descriptor.to_vec(),
        }
    }

    fn plays(shared: &Shared, address: Address, descriptor: &[u8]) -> bool {
        shared.may_play(NODE, &device(address, descriptor), true, false, LONG)
    }

    fn asks(shared: &Shared) -> Vec<Value> {
        let json = shared.pairing_json();
        json["asks"].as_array().unwrap().clone()
    }

    #[test]
    fn a_keyboard_nobody_paired_waits_for_a_yes() {
        let shared = server();
        assert!(plays(&shared, NEW, &KEYBOARD), "nothing is kept yet");
        shared.approve_known();
        let new = device(NEW, &KEYBOARD);
        assert!(!shared.may_play(NODE, &new, true, false, None));
        assert!(asks(&shared).is_empty(), "not at once");
        assert!(!plays(&shared, NEW, &KEYBOARD));
        let ask = &asks(&shared)[0];
        assert_eq!(
            (&ask["kind"], &ask["held"]),
            (&json!("keyboard"), &json!(true))
        );
        assert_eq!(ask["known"], false);
        // As a controller it plays; so does what a cable could do anyway.
        assert!(shared.may_play(NODE, &new, false, false, LONG));
        assert!(shared.may_play(NODE, &new, true, true, LONG));
        // Yes: through the window's Allow, without pairing anything.
        shared.start_pair(NEW, None).unwrap();
        assert!(plays(&shared, NEW, &KEYBOARD));
        assert!(asks(&shared).is_empty() && !shared.radio().has_pair_job());
        shared.forget_device(NEW, true);
        assert!(!plays(&shared, NEW, &KEYBOARD), "forgotten");
        // No: held, and not asked about again.
        let id = asks(&shared)[0]["id"].as_u64().unwrap();
        shared
            .pair_input("refuse", Some(u32::try_from(id).unwrap()))
            .unwrap();
        assert!(!plays(&shared, NEW, &KEYBOARD));
        assert!(asks(&shared).is_empty());
    }

    #[test]
    fn a_switch2_controller_forgotten_on_another_server_is_let_go() {
        let shared = server();
        let (tx, rx) = std::sync::mpsc::channel();
        shared.node_attached(NODE, tx);
        let _ = shared.bonds().node_connected(NODE);
        let told = || {
            rx.try_iter()
                .any(|m| matches!(m, Message::BondDelete { address } if address == OLD))
        };
        let seen = || Message::AdvSeen {
            address_type: 0,
            address: OLD,
            rssi: -50,
            kind: 2,
            flags: 0,
        };
        shared.approve_known();
        shared.radio_message(NODE, seen());
        assert!(shared.switch2_known(&OLD) && !told());
        // The other server's forget takes the approval; the name stays here.
        shared.disapprove(&OLD);
        assert!(!shared.switch2_known(&OLD));
        shared.radio_message(NODE, seen());
        assert!(told(), "its node forgets it");
        shared.radio_message(NODE, seen());
        assert!(!told(), "once");
        // Forgotten here, then paired again: nodes that were off when it was
        // forgotten don't undo that.
        shared.forget_device(OLD, true);
        assert!(shared.bonds().forgetting(&OLD) && told());
        shared.approve(OLD, None);
        shared.switch2_taken(&OLD);
        assert!(!shared.bonds().forgetting(&OLD));
    }

    #[test]
    fn a_forget_on_another_server_reaches_nodes_that_are_off_too() {
        let shared = server();
        let (tx, rx) = std::sync::mpsc::channel();
        shared.node_attached(NODE, tx);
        let _ = shared.bonds().node_connected(NODE);
        let _ = shared.bonds().node_connected("OFF");
        shared.bonds().node_gone("OFF");
        let told = || {
            rx.try_iter()
                .any(|m| matches!(m, Message::BondDelete { address } if address == OLD))
        };
        shared.approve_known();
        shared.take_forgets();
        assert!(!told());
        // The other server's forget: only the approval goes.
        shared.disapprove(&OLD);
        shared.take_forgets();
        assert!(told() && shared.bonds().forgetting(&OLD));
        assert!(!shared.model().remembered.contains_key(&address_text(&OLD)));
        shared.bonds().deleted(NODE, OLD);
        shared.take_forgets();
        assert!(!told(), "once");
        assert!(shared.bonds().forgetting(&OLD), "the one that's off");
        // Paired again on the other server: that one isn't told any more.
        shared.approve(OLD, None);
        shared.take_forgets();
        assert!(!shared.bonds().forgetting(&OLD));
    }

    #[test]
    fn a_known_device_plays_on_but_not_as_something_more() {
        let shared = server();
        shared.approve_known();
        assert!(plays(&shared, OLD, &MOUSE), "known before: nobody is asked");
        assert!(!plays(&shared, OLD, &KEYBOARD), "its address, typing");
        assert_eq!(asks(&shared)[0]["known"], true);
        assert!(plays(&shared, OLD, &MOUSE));
        // Once only: what came later isn't known.
        shared.remember_device_name(&address_text(&NEW), "New");
        shared.approve_known();
        assert!(!plays(&shared, NEW, &MOUSE));
        // Allowed: both from now on.
        shared.start_pair(OLD, None).unwrap();
        assert!(plays(&shared, OLD, &KEYBOARD) && plays(&shared, OLD, &MOUSE));
    }

    #[test]
    fn mqtt_never_says_yes_to_a_keyboard() {
        let shared = server();
        shared.approve_known();
        assert!(!plays(&shared, NEW, &KEYBOARD));
        for refused in [
            shared.start_pair_controller(NEW, None),
            shared.pair_controller_everywhere(NEW, None),
        ] {
            assert_eq!(refused.unwrap_err().status, 409);
        }
        assert!(!plays(&shared, NEW, &KEYBOARD), "still waits");
        // Paired as a controller, it is no keyboard.
        shared.approve(NEW, Some(0));
        assert!(!plays(&shared, NEW, &KEYBOARD));
    }
}
