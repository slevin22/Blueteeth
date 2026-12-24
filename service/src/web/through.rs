//! Connecting a device through the node the owner drags it onto on Home
//! (docs/rooms.md "Connecting through a chosen node").
//!
//! `POST /api/v1/devices/<address>/node` `{"node": serial}` makes a **wish**
//! that lasts [`WISH_FOR`], known to every server of the cluster (a "room"
//! message, `"k": "wish"`). A device connected through another node is
//! dropped there, held for the grace period. Then:
//!
//! - an LE device connects where the service says, so that is the wished
//!   node as soon as it hears the device. If only others hear it for
//!   [`WISH_ELSEWHERE`], the wish is given up, so it isn't kept waiting;
//! - a Classic device calls the nodes itself and any may answer. One that
//!   isn't the wished node drops it again, at most [`WISH_DROPS`] times, so
//!   a node out of its reach can't keep it out.
//!
//! The state's devices have `wish`: `{"node", "node_name", "state"}`, with
//! `waiting`, or `missed` for [`MISSED_SHOWN`] after it was given up.

// =============================================================================
// Imports
// =============================================================================

use std::time::{Duration, Instant};

use log::info;
use serde_json::{json, Value};

use super::model::address_text;
use super::pairing::Refused;
use super::plays;
use super::Shared;
use crate::tunnel::bonds::Address;

// =============================================================================
// Constants
// =============================================================================

/// How long a wish lasts: long enough to walk over and wake the device.
pub const WISH_FOR: Duration = Duration::from_secs(90);

/// An LE device heard only by other nodes for this long connects through
/// one of them.
pub const WISH_ELSEWHERE: Duration = Duration::from_secs(4);

/// How often a device that connected through another node is dropped again.
pub const WISH_DROPS: u8 = 2;

/// How long the window says that a wish wasn't met.
pub const MISSED_SHOWN: Duration = Duration::from_secs(60);

// =============================================================================
// Types
// =============================================================================

/// The node a device is to connect through next.
#[derive(Debug, Clone)]
pub struct Wish {
    /// The node's serial.
    pub node: String,
    /// Until when; after that it counts as missed.
    until: Instant,
    /// When only other nodes first heard the device.
    elsewhere: Option<Instant>,
    /// How often it was dropped again.
    drops: u8,
}

impl Wish {
    /// A wish made `now`.
    #[must_use]
    pub fn new(node: &str, now: Instant) -> Self {
        Self {
            node: node.to_owned(),
            until: now + WISH_FOR,
            elsewhere: None,
            drops: 0,
        }
    }

    /// Whether it still counts.
    #[must_use]
    pub fn waiting(&self, now: Instant) -> bool {
        now < self.until
    }

    /// Gives it up.
    pub fn miss(&mut self, now: Instant) {
        self.until = self.until.min(now);
    }

    /// Only other nodes hear the device: whether to keep waiting for the
    /// wished one. Gives the wish up after [`WISH_ELSEWHERE`].
    pub fn only_others(&mut self, now: Instant) -> bool {
        let since = *self.elsewhere.get_or_insert(now);
        if now.saturating_duration_since(since) < WISH_ELSEWHERE {
            return true;
        }
        self.miss(now);
        false
    }

    /// The device connected through another node: whether that one drops
    /// it again. Gives the wish up after [`WISH_DROPS`].
    pub fn drop_again(&mut self, now: Instant) -> bool {
        if !self.waiting(now) {
            return false;
        }
        if self.drops >= WISH_DROPS {
            self.miss(now);
            return false;
        }
        self.drops += 1;
        true
    }

    /// For the window: `waiting`, `missed`, or `None` once it's old.
    #[must_use]
    pub fn state(&self, now: Instant) -> Option<&'static str> {
        if self.waiting(now) {
            Some("waiting")
        } else {
            (now.saturating_duration_since(self.until) < MISSED_SHOWN).then_some("missed")
        }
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

/// Why `node` (as the state lists it) can't take another device, if so.
fn cant_take(node: &Value) -> Option<&'static str> {
    if node["plugged_in"] != true {
        return Some("is offline");
    }
    if node["bluetooth"]["enabled"] == false || node["bluetooth"]["wanted"] == false {
        return Some("has its Bluetooth off");
    }
    let full = node["devices"].as_u64() >= node["max_devices"].as_u64();
    (full && node["max_devices"].is_u64()).then_some("has as many devices as it can take")
}

/// The devices to move to `node`, and which of them are connected now.
///
/// # Errors
/// [`Refused`]: 404 for a device or node there isn't, 409 when it can't.
fn check(
    state: &Value,
    addresses: &[String],
    node: &str,
) -> Result<(String, Vec<String>), Refused> {
    let target = plays::list(&state["nodes"])
        .iter()
        .find(|n| n["serial"] == node)
        .ok_or_else(|| refused(404, "There's no such node"))?;
    let name = target["name"].as_str().unwrap_or(node).to_owned();
    let mut drop = Vec::new();
    let mut found = false;
    let mut there = 0;
    for address in addresses {
        let device = plays::list(&state["devices"])
            .iter()
            .find(|d| d["address"] == address.as_str());
        let Some(device) = device else { continue };
        found = true;
        if device["connected"] != true {
            continue;
        }
        if device["node"] == node || device["via"]["node"] == node {
            there += 1;
            continue;
        }
        if device["reconnect_bluetooth"] != true {
            return Err(refused(
                409,
                "The node it's connected through can't let it go. Update that node first.",
            ));
        }
        drop.push(address.clone());
    }
    if !found {
        return Err(refused(404, "There's no such device"));
    }
    if there == addresses.len() {
        return Err(refused(
            409,
            format!("It's already connected through {name}"),
        ));
    }
    match cant_take(target) {
        Some(why) => Err(refused(409, format!("{name} {why}"))),
        None => Ok((name, drop)),
    }
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// `POST /api/v1/devices/<address>/node`: a Joy-Con pair moves whole.
    ///
    /// # Errors
    /// [`Refused`]: 400 without a node, 404 for a device or node there
    /// isn't, 409 when the node can't take it or it's there already.
    pub fn connect_through(&self, address: &str, body: &Value) -> Result<Value, Refused> {
        let node = body["node"]
            .as_str()
            .ok_or_else(|| refused(400, "send {\"node\": serial}"))?;
        let state = self.state_now();
        let addresses: Vec<String> = self.with_joycon_mate(address, &state).into_iter().collect();
        let (name, drop) = check(&state, &addresses, node)?;
        info!("window: {address} is to connect through {name}");
        for address in &addresses {
            let body = json!({"k": "wish", "address": address, "node": node});
            self.tell_servers(&body);
            self.wish_made(address, node);
        }
        self.state_changed();
        Ok(json!({ "through": name, "dropped": !drop.is_empty() }))
    }

    /// Notes a wish, made here or on another server, and drops the device
    /// if it's connected through another of this server's nodes.
    pub(super) fn wish_made(&self, address: &str, node: &str) {
        let Some(bytes) = crate::hex::address(address) else {
            return;
        };
        self.rooms().wish(bytes, node, Instant::now());
        let connected = {
            let model = self.model();
            let device = model.devices.iter().find(|d| d.address == address);
            device.filter(|d| d.connected).and_then(|d| d.node.clone())
        };
        let here = connected.filter(|on| on != node && !crate::computers::is_computer_id(on));
        if here.is_some() {
            if let Err(why) = self.reconnect_bluetooth(address) {
                info!("rooms: {address} stays on the node it's on: {}", why.text);
            }
        }
    }

    /// A device connected through `node`, one of this server's: whether it
    /// must be dropped again, since another was wished for.
    #[must_use]
    pub fn wished_elsewhere(&self, node: &str, address: &Address) -> bool {
        let again = self.rooms().wish_connected(node, address, Instant::now());
        let Some(again) = again else { return false };
        let text = address_text(address);
        if again {
            info!("rooms: {text} came through {node}, not the node chosen for it; dropped again");
            return true;
        }
        // Met or given up: the others forget it.
        self.tell_servers(&json!({"k": "wish", "address": text, "node": ""}));
        false
    }

    /// Sends a "room" message to every server connected now.
    fn tell_servers(&self, body: &Value) {
        for (id, _, _) in self.computers().remote_status() {
            self.computers().send_room(&id, body);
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

    const PAD: &str = "28:CD:C1:00:00:A1";

    #[test]
    fn a_wish_is_given_up_after_its_drops_and_shown_as_missed_for_a_while() {
        let now = Instant::now();
        let mut wish = Wish::new("A", now);
        assert_eq!(wish.state(now), Some("waiting"));
        for _ in 0..WISH_DROPS {
            assert!(wish.drop_again(now));
        }
        assert!(!wish.drop_again(now), "it may stay where it is");
        assert_eq!(wish.state(now), Some("missed"));
        assert_eq!(wish.state(now + MISSED_SHOWN), None);
        let late = Wish::new("A", now);
        assert!(!late.waiting(now + WISH_FOR));
    }

    #[test]
    fn a_node_that_cant_take_it_is_refused_in_words() {
        let node = |serial: &str, on: bool, devices: u8| {
            json!({"serial": serial, "name": serial.to_lowercase(), "plugged_in": true,
                   "devices": devices, "max_devices": 2,
                   "bluetooth": {"enabled": on, "wanted": on}})
        };
        let state = json!({
            "nodes": [node("DEN", true, 1), node("OFF", false, 0), node("FULL", true, 2),
                      node("DESK", true, 1)],
            "devices": [{"address": PAD, "connected": true, "node": "DESK",
                         "reconnect_bluetooth": true}],
        });
        let to = |node: &str| check(&state, &[PAD.to_owned()], node);
        assert_eq!(to("DEN").unwrap(), ("den".into(), vec![PAD.to_owned()]));
        for (node, words) in [
            ("OFF", "Bluetooth off"),
            ("FULL", "as many devices"),
            ("DESK", "already"),
        ] {
            let why = to(node).unwrap_err();
            assert_eq!(why.status, 409);
            assert!(why.text.contains(words), "{}", why.text);
        }
        assert_eq!(to("GONE").unwrap_err().status, 404);
    }
}
