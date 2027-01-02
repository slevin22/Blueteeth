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
//!   a node out of its reach can't keep it out;
//! - headphones and speakers wait to be called: the wished node calls them
//!   (`AUDIO_CALL`), at most [`CALLS`] times.
//!
//! The servers keep one another in step with `"wish_drop"` (it was dropped
//! again), `"wish_missed"` (given up: nobody drops it any more) and a wish
//! without a node (met). Servers before 0.9.0 ignore them all.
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
use super::pairing::{refused, Refused};
use super::plays;
use super::reconnect::can_drop;
use super::Shared;
use crate::tunnel::bonds::Address;
use crate::tunnel::message::Message;
use crate::updates::parse_version;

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

/// The first firmware that calls headphones and speakers (§25).
pub const CALL_FIRMWARE: [u32; 3] = [0, 27, 0];

/// How often they are called for one wish: a node's radio does little else
/// meanwhile.
pub const CALLS: u8 = 4;

/// How long the node they were on gets to let them go.
const CALL_AFTER: Duration = Duration::from_secs(2);

/// From one call to the next.
const CALL_EVERY: Duration = Duration::from_secs(12);

/// How far behind another server's status can be.
const STATUS_BEHIND: Duration = Duration::from_secs(5);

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
    /// How often it was dropped again, by any server.
    drops: u8,
    /// Whether the other servers know, or are being told, that it's over.
    told: bool,
    /// When the headphones are called next, and how often they were.
    call_at: Instant,
    calls: u8,
}

/// What a wish says of a device that has just connected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Came {
    /// Through the node wished for.
    Met,
    /// Through another: it's dropped again, for this wished node.
    Drop(String),
    /// Through another, where it stays: this wish is given up.
    Missed(String),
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
            told: false,
            call_at: now + CALL_AFTER,
            calls: 0,
        }
    }

    /// Whether it was made long enough ago for the other servers' status to
    /// be from after it.
    #[must_use]
    pub fn settled(&self, now: Instant) -> bool {
        now + WISH_FOR >= self.until + STATUS_BEHIND
    }

    /// Whether headphones are to be called now: then that's noted.
    pub fn call(&mut self, now: Instant) -> bool {
        let due = self.waiting(now) && self.calls < CALLS && now >= self.call_at;
        if due {
            self.calls += 1;
            self.call_at = now + CALL_EVERY;
        }
        due
    }

    /// Whether it still counts.
    #[must_use]
    pub fn waiting(&self, now: Instant) -> bool {
        now < self.until
    }

    /// Gives it up. The caller tells the other servers.
    pub fn miss(&mut self, now: Instant) {
        self.until = self.until.min(now);
        self.told = true;
    }

    /// Whether its time is up and the other servers are to be told: once.
    pub fn ran_out(&mut self, now: Instant) -> bool {
        !self.waiting(now) && !std::mem::replace(&mut self.told, true)
    }

    /// Another server dropped the device again.
    pub fn dropped(&mut self) {
        self.drops = self.drops.saturating_add(1);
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

/// Why `node` (as the state lists it) can't take `more` devices, if so.
fn cant_take(node: &Value, more: usize) -> Option<&'static str> {
    if node["plugged_in"] != true {
        return Some("is offline");
    }
    if node["settings"]["usb_port"] == "bluetooth" {
        return Some("is a console's controller now, and takes no devices itself");
    }
    if node["bluetooth"]["enabled"] == false || node["bluetooth"]["wanted"] == false {
        return Some("has its Bluetooth off");
    }
    let most = node["max_devices"].as_u64()?;
    let has = node["devices"].as_u64().unwrap_or_default();
    let more = u64::try_from(more).unwrap_or(u64::MAX);
    if has >= most {
        return Some("has as many devices as it can take");
    }
    (has.saturating_add(more) > most).then_some("has no room for both halves")
}

/// Why `node` can't have the headphones or speaker at `address`, if so.
fn cant_play(state: &Value, node: &Value, address: &str) -> Option<&'static str> {
    if node["board"]["sound"] != true {
        return Some("can't play sound: that takes a Pico 2 board, or a PC's own Bluetooth");
    }
    let firmware = node["firmware"].as_str().and_then(parse_version);
    if firmware.is_none_or(|f| f < CALL_FIRMWARE) {
        return Some("needs node firmware 0.27 to call headphones and speakers. Update it first");
    }
    let mut devices = plays::list(&state["devices"]).iter();
    let other = devices.any(|d| {
        d["kind"] == "audio"
            && d["connected"] == true
            && d["node"] == node["serial"]
            && d["address"] != address
    });
    other.then_some("has other headphones or another speaker on it, and can take one")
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
        if device["kind"] == "audio" && device["node"] != node {
            if let Some(why) = cant_play(state, target, address) {
                return Err(refused(409, format!("{name} {why}")));
            }
        }
        if device["connected"] != true {
            continue;
        }
        if device["phone"] == true {
            return Err(refused(409, "A phone has no Bluetooth node to move to"));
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
    match cant_take(target, addresses.len() - there) {
        Some(why) => Err(refused(409, format!("{name} {why}"))),
        None => Ok((name, drop)),
    }
}

/// Whether the server that sent `status` knows of wishes: since 0.9.0, as it
/// knows of automations.
fn knows_wishes(status: &Value) -> bool {
    status["automations"].is_object()
}

/// Whether `status`, another server's, has the device connected through
/// `node`.
fn is_through(status: &Value, address: &str, node: &str) -> bool {
    plays::list(&status["devices"])
        .iter()
        .any(|d| d["address"] == address && d["connected"] == true && d["node"] == node)
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// `POST /api/v1/devices/<address>/node`: a Joy-Con pair moves whole.
    ///
    /// # Errors
    /// [`Refused`]: 400 without a node, 404 for a device or node there
    /// isn't, 409 when the node can't take it, it's there already, or an
    /// older server holds the node it's on.
    pub fn connect_through(&self, address: &str, body: &Value) -> Result<Value, Refused> {
        let node = body["node"]
            .as_str()
            .ok_or_else(|| refused(400, "send {\"node\": serial}"))?;
        let state = self.state_now();
        let addresses: Vec<String> = self.with_joycon_mate(address, &state).into_iter().collect();
        let (name, drop) = check(&state, &addresses, node)?;
        for address in &drop {
            if let Some(why) = self.kept_by_older(address) {
                return Err(refused(409, why));
            }
        }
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
        let firmware = {
            let model = self.model();
            let found = model.nodes.iter().find(|n| n.serial == node);
            found.and_then(|n| n.firmware)
        };
        // One it can't get to any more: it stays where it is.
        let wished = self.rooms().wished(address);
        let gone = wished.filter(|w| w != node).is_some_and(|wished| {
            let state = self.recent_state();
            let mut nodes = plays::list(&state["nodes"]).iter();
            let target = nodes.find(|n| n["serial"] == wished.as_str());
            target.is_none_or(|n| cant_take(n, 1).is_some())
        });
        let can = can_drop(firmware) && !gone;
        let came = self
            .rooms()
            .wish_connected(node, address, can, Instant::now());
        let text = address_text(address);
        let (kind, wished) = match came {
            None => return false,
            Some(Came::Met) => ("wish", String::new()),
            Some(Came::Drop(wished)) => ("wish_drop", wished),
            Some(Came::Missed(wished)) => ("wish_missed", wished),
        };
        self.tell_servers(&json!({"k": kind, "address": text, "node": wished}));
        let again = kind == "wish_drop";
        if again {
            info!("rooms: {text} came through {node}, not the node chosen for it; dropped again");
        }
        again
    }

    /// The wish for `node` is given up: no server drops the device any more.
    pub(super) fn tell_wish_missed(&self, address: &Address, node: &str) {
        let address = address_text(address);
        self.tell_servers(&json!({"k": "wish_missed", "address": address, "node": node}));
    }

    /// Forgets the wishes that were met on another server's node: one before
    /// 0.9.0 doesn't say so.
    pub(super) fn wishes_met(&self, now: Instant) {
        let wishes = self.rooms().wishes(now);
        if wishes.is_empty() {
            return;
        }
        let servers = self.computers().remote_status();
        for (address, node) in wishes {
            let text = address_text(&address);
            if servers.iter().any(|(_, _, s)| is_through(s, &text, &node)) {
                self.rooms().wish(address, "", now);
            }
        }
    }

    /// Has the nodes of this server call the headphones and speakers that
    /// were wished onto them and aren't there yet.
    pub(super) fn call_wished(&self, now: Instant) {
        let wished = self.rooms().wished_now(now);
        if wished.is_empty() {
            return;
        }
        let ours: Vec<(Address, String)> = {
            let radio = self.radio();
            let outputs = self.outputs();
            let ours = |(a, n): &(Address, String)| radio.plays_sound(a) && outputs.contains_key(n);
            wished.into_iter().filter(ours).collect()
        };
        if ours.is_empty() {
            return;
        }
        let state = self.recent_state();
        for (address, node) in ours {
            let text = address_text(&address);
            let mut devices = plays::list(&state["devices"]).iter();
            if devices.any(|d| d["address"] == text.as_str() && d["connected"] == true) {
                continue; // not let go yet, or it came
            }
            if self.rooms().call(&address, now) {
                info!("rooms: node {node} calls {text}");
                self.send_to_node(&node, Message::AudioCall { address });
            }
        }
    }

    /// Whether server `id` is connected and 0.9.0 or later.
    pub(super) fn knows_wishes(&self, id: &str) -> bool {
        let servers = self.computers().remote_status();
        servers.iter().any(|(s, _, t)| s == id && knows_wishes(t))
    }

    /// Why the connected device at `address` can't be let go: a server before
    /// 0.9.0 holds its node.
    fn kept_by_older(&self, address: &str) -> Option<String> {
        let holder = self.device_elsewhere(address)?;
        let servers = self.computers().remote_status();
        let (_, name, status) = servers.iter().find(|(id, ..)| *id == holder)?;
        (!knows_wishes(status)).then(|| {
            format!("{name} holds the node it's on, and can't let it go before Blueteeth 0.9.0. Update {name} first.")
        })
    }

    /// Sends a "room" message to every server connected now: those the link
    /// is up to, also one that has just come back and hasn't said how it is
    /// yet (it would otherwise never hear of a wish made meanwhile).
    fn tell_servers(&self, body: &Value) {
        for id in self.computers().linked_members() {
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
    fn headphones_are_called_a_few_times() {
        let now = Instant::now();
        let mut wish = Wish::new("A", now);
        assert!(!wish.call(now), "they are let go first");
        let calls = (0..90).filter(|s| wish.call(now + Duration::from_secs(*s)));
        assert_eq!(calls.collect::<Vec<u64>>(), [2, 14, 26, 38]);
    }

    #[test]
    fn a_consoles_controller_takes_no_devices() {
        let node = |usb: &str| json!({"plugged_in": true, "settings": {"usb_port": usb}});
        assert!(cant_take(&node("bluetooth"), 1).is_some());
        assert_eq!(cant_take(&node("computer"), 1), None);
    }

    #[test]
    fn a_wish_that_ran_out_is_told_once_and_an_older_server_is_known() {
        let now = Instant::now();
        let mut wish = Wish::new("A", now);
        assert!(!wish.ran_out(now) && !wish.settled(now));
        let late = now + WISH_FOR;
        assert!(wish.settled(late) && wish.ran_out(late) && !wish.ran_out(late));
        let mut given_up = Wish::new("A", now);
        given_up.miss(now);
        assert!(!given_up.ran_out(late), "told when it was given up");

        let old = json!({"devices": [{"address": PAD, "connected": true, "node": "A"}]});
        assert!(!knows_wishes(&old) && knows_wishes(&json!({"automations": {}})));
        assert!(is_through(&old, PAD, "A") && !is_through(&old, PAD, "B"));
    }

    #[test]
    fn a_node_that_cant_drop_a_device_keeps_it() {
        use crate::web::logs::LogRing;
        use crate::web::model::Link;
        use crate::web::settings::Config;
        let shared = Shared::new(
            Config::default(),
            None,
            std::sync::Arc::new(LogRing::default()),
        );
        let pad = crate::hex::address(PAD).unwrap();
        for (node, firmware) in [("NEW", [0, 11, 1]), ("OLD", [0, 11, 0])] {
            shared.model().node_found(node, Link::Usb);
            let mut model = shared.model();
            let found = model.nodes.iter_mut().find(|n| n.serial == node);
            found.unwrap().firmware = Some(firmware);
        }
        shared.model().node_found("DEN", Link::Usb);
        shared.wish_made(PAD, "GONE");
        assert!(!shared.wished_elsewhere("NEW", &pad), "it can't get there");
        shared.wish_made(PAD, "DEN");
        assert!(shared.wished_elsewhere("NEW", &pad));
        assert!(!shared.wished_elsewhere("OLD", &pad), "it can't let go");
        assert!(!shared.wished_elsewhere("NEW", &pad), "given up");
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
        let mut headphones = state.clone();
        headphones["devices"][0]["kind"] = json!("audio");
        let play = |state: &Value| check(state, &[PAD.to_owned()], "DEN").map_err(|e| e.text);
        let refused = |state: &Value, words: &str| {
            let why = play(state).unwrap_err();
            assert!(why.contains(words), "{why}");
        };
        refused(&headphones, "can't play sound");
        let nodes = headphones["nodes"].as_array_mut().unwrap();
        let den = nodes.iter_mut().find(|n| n["serial"] == "DEN").unwrap();
        den["board"] = json!({"sound": true});
        den["firmware"] = json!("0.26.1");
        refused(&headphones, "firmware 0.27");
        let nodes = headphones["nodes"].as_array_mut().unwrap();
        let den = nodes.iter_mut().find(|n| n["serial"] == "DEN").unwrap();
        den["firmware"] = json!("0.27.0");
        assert_eq!(play(&headphones).unwrap().1, [PAD]);
        let others = json!({"address": "X", "kind": "audio", "connected": true, "node": "DEN"});
        headphones["devices"].as_array_mut().unwrap().push(others);
        refused(&headphones, "other headphones");
        // A pair needs two places.
        assert_eq!(cant_take(&node("DEN", true, 0), 2), None);
        assert!(cant_take(&node("DEN", true, 1), 2)
            .unwrap()
            .contains("both"));
    }
}
