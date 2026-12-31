//! Pairing from the window, forgetting, bond sync and node settings
//! (`protocol/tunnel.md` §12–13, docs/gui-plan.md §4.2–4.3, §5.5).
//!
//! - **Scan:** `SCAN_START` to the chosen nodes; their `SCAN_RESULT`s merge
//!   per address, with the signal each node hears.
//! - **Pair:** `PAIR` to the node that hears the device best (its signal
//!   plus the node's signal correction), or the one chosen; its progress,
//!   passkey prompts and result are kept for the window.
//! - **Bonds:** the master copy ([`BondBook`]) is synced with each node at
//!   its `HELLO`, and after each pairing; Forget sends `BOND_DELETE` to every
//!   node, now or when it connects. Records never leave the service except
//!   to a node.
//! - **Node settings:** each node's last `NODE_SETTINGS`, and changes and
//!   actions (identify, restart) sent to it; the `pairing` settings
//!   (BOOTSEL button, unknown devices) go to the nodes that list their keys.
//! - **Unknown devices** (§17): a node's `UNKNOWN_DEVICE` is shown to the
//!   owner until the node stops waiting; Allow goes through `POST /pair` (the
//!   node gets `UNKNOWN_ANSWER` allow and pairs as for `PAIR`), Refuse
//!   through `POST /pair/input` with answer `refuse` and the ask's `id` in
//!   `passkey`. Nothing is allowed without the owner.
//!
//! Everything here is in [`Radio`] (no I/O, tested directly) plus methods on
//! [`Shared`] that send the frames and keep the bond file.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::MutexGuard;
use std::time::{Duration, Instant};

use log::{debug, info, warn};
use serde_json::{json, Value};

use super::console_wake::ConsoleWake;
use super::live::Files;
use super::model::{address_text, Link};
use super::settings::{Config, Pairing};
use super::Shared;
use crate::hex;
use crate::tunnel::bonds::{
    Address, BondBook, BondFileError, PUSHED_FULL, PUSHED_OK, PUSHED_PAIRING,
};
use crate::tunnel::message::{
    kind, light, setting, usb_port, DevConnected, Message, NodeSetting, ScanResult, Transport,
    UnknownDevice,
};

// =============================================================================
// Constants
// =============================================================================

/// The first firmware that pairs, syncs bonds and has node settings.
pub const PAIRING_FIRMWARE: [u8; 3] = [0, 10, 0];

/// What the window says for a node too old for these.
pub const NEEDS_FIRMWARE: &str = "Needs node firmware 0.10 — update it from the Firmware page";

/// The first firmware whose status light can be Quiet (§13 key `0x02` = 2).
/// Older nodes skip the value, so the window greys Quiet out for them.
pub const QUIET_LIGHT_FIRMWARE: [u8; 3] = [0, 11, 18];

/// A scan with no `SCAN_DONE` this long after its time is over.
const SCAN_GRACE: Duration = Duration::from_secs(5);

/// How long what a scan found is kept once it's over (or once a pairing from
/// it is): most of it is other people's and passes by.
const RESULTS_KEPT: Duration = Duration::from_secs(60);

/// A pairing with no `PAIR_RESULT` this long after it started, or after its
/// last prompt or answer, is over: the node's own limit counts from the same
/// moments (30 s, 60 s while a prompt waits).
const PAIR_TIMEOUT: Duration = Duration::from_secs(75);

/// Switch 2 controllers often switch themselves off before they're paired.
/// For this long their pairing starts over by itself, so holding the sync
/// button again is enough. What the node still takes fits [`PAIR_TIMEOUT`].
const PAIR_AGAIN_FOR: Duration = Duration::from_secs(40);
const PAIR_AGAIN_AFTER: Duration = Duration::from_secs(1);
/// A paired Switch 2 controller has stored its node within this, or failed to.
const HOST_STORED_WITHIN: Duration = Duration::from_secs(10);

/// `PAIR_RESULT` status: paired.
const PAIRED: u8 = 0;

/// `PAIR_RESULT` status: the node is still pairing something, this device
/// perhaps.
const PAIR_BUSY: u8 = 4;

/// A signal older than this doesn't count for choosing the node that pairs.
const SIGNAL_FRESH: Duration = Duration::from_secs(30);

/// Most devices kept from one scan.
const MAX_FOUND: usize = 64;

/// Longest a node may blink for Identify, s.
const MAX_IDENTIFY_S: u8 = 30;

/// Longest an unknown device is shown, s, whatever its node says (§17; nodes
/// wait 20 s).
const MAX_ASK_S: u8 = 60;

/// Most unknown devices shown at once.
const MAX_ASKS: usize = 8;

/// How long a held device is shown after its node's thread last said that it
/// is (it does five times a second).
const HELD_SHOWN: Duration = Duration::from_secs(3);

// =============================================================================
// Types
// =============================================================================

/// One node's signal for a device heard while scanning.
#[derive(Debug, Clone)]
struct Heard {
    /// dBm; `None` when the node didn't get one (rssi 127).
    rssi: Option<i8>,
    at: Instant,
    paired_here: bool,
}

/// A device heard while scanning, merged across nodes.
#[derive(Debug, Clone)]
struct Found {
    transport: Transport,
    address_type: u8,
    name: String,
    class_of_device: u32,
    appearance: u16,
    pairing_mode: bool,
    heard: BTreeMap<String, Heard>,
}

/// The scan the owner started.
#[derive(Debug, Clone)]
struct Scan {
    started: Instant,
    seconds: u8,
    /// The nodes asked, and how each ended (`None` while it looks).
    nodes: BTreeMap<String, Option<&'static str>>,
    found: BTreeMap<Address, Found>,
    /// When it, or the last pairing from it, was seen to be over.
    over: Option<Instant>,
}

/// A pairing the owner started.
#[derive(Debug, Clone)]
struct PairJob {
    address: Address,
    node: String,
    name: String,
    kind: &'static str,
    started: Instant,
    /// What [`PAIR_TIMEOUT`] counts from.
    limit_from: Instant,
    step: u8,
    /// The prompt waiting: kind and passkey.
    prompt: Option<(u8, u32)>,
    /// How it ended.
    result: Option<&'static str>,
    /// The address its bond is under, when the node sent it: for LE the
    /// device's identity address, which may differ from `address`.
    bond: Option<Address>,
    /// What the device is approved for once paired ([`super::approvals`]):
    /// `None`, whatever it shows first.
    can: Option<u8>,
    /// Whether a Switch 2 controller stored the node's address
    /// ([`crate::profile::switch::gen2_host`]); `None` until that ended.
    host_stored: Option<bool>,
    /// It went before that ended, and isn't back.
    host_left: bool,
    /// The `PAIR` that starts it over, for a Switch 2 controller.
    repeat: Option<Message>,
    /// How often it started over, and when it next does.
    repeats: u32,
    repeat_at: Option<Instant>,
}

/// An unknown device that nodes ask the owner about (§17), merged per
/// address: every node it tried waits for the answer.
#[derive(Debug, Clone)]
struct Ask {
    /// For the window's Refuse.
    id: u32,
    address: Address,
    transport: Transport,
    address_type: u8,
    name: String,
    kind: &'static str,
    /// The nodes waiting, and until when.
    nodes: BTreeMap<String, Instant>,
    /// When it was first asked.
    since: Instant,
    /// It's connected already, and held until the owner allows it
    /// ([`super::approvals`]); `None` for one that wants to pair.
    held: Option<Held>,
}

/// What a held device ([`super::approvals`]) wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Held {
    /// What a yes lets it do ([`crate::hid_kind::abilities`]).
    pub can: u8,
    /// It's approved, but for less.
    pub known: bool,
}

/// Messages to send, each with its node.
type Sends = Vec<(String, Message)>;

/// What each node can do and its last settings.
#[derive(Debug, Clone, Default)]
struct NodeRadio {
    /// Takes pairing and bond messages: `None` until its firmware is known.
    pairing: Option<bool>,
    /// Its last `NODE_SETTINGS` (`None`: it never sent one).
    settings: Option<Vec<NodeSetting>>,
    /// It answered `NODE_SETTINGS` with `ERROR`.
    settings_refused: bool,
    /// The pairing settings last sent to it, so a value it refuses isn't
    /// sent in a loop.
    pairing_pushed: Option<Vec<NodeSetting>>,
    /// The room name and the console preset last sent to it, likewise, by
    /// key.
    pushed: BTreeMap<u8, NodeSetting>,
}

/// The scan, the pairing and each node's pairing support and settings.
#[derive(Debug, Default)]
pub struct Radio {
    scan: Option<Scan>,
    pair: Option<PairJob>,
    nodes: BTreeMap<String, NodeRadio>,
    asks: Vec<Ask>,
    next_ask: u32,
    /// Switch 2 controllers paired here that haven't stored their node yet.
    host_wanted: BTreeSet<Address>,
}

/// A change to a node's settings, from the window.
#[derive(Debug, Default, Clone, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeChange {
    /// Room name (kept by the service); `null` or empty for the default.
    #[serde(default, deserialize_with = "double_option::deserialize")]
    pub name: Option<Option<String>>,
    /// Signal correction for where the node sits, dB (kept by the service).
    pub signal_offset_db: Option<i8>,
    /// Most devices at once (sent to the node).
    pub max_devices: Option<u8>,
    /// Status light: `"on"`, `"quiet"` or `"off"` (sent to the node);
    /// `true` and `false` still mean on and off.
    pub status_light: Option<LightChange>,
    /// Bluetooth transmit power, dBm (sent to the node; after a restart).
    pub tx_power_dbm: Option<i8>,
    /// The node's own status page on or off (sent to the node).
    pub status_page: Option<bool>,
    /// The status light fitted to it (sent to the node).
    pub light_fitted: Option<super::fitted_light::Fitted>,
    /// A fitted light's brightness, % (sent to the node).
    pub light_level: Option<u8>,
    /// Bluetooth off after this many seconds without a server; 0 never (sent
    /// to the node).
    pub rest_after_s: Option<u16>,
    /// What its USB port is for: `"computer"` or `"console"` (sent to the
    /// node, which restarts).
    pub usb_port: Option<String>,
    /// The preset (an id) for the console it's plugged into (kept by the
    /// service, shared; the node gets what is in it).
    pub console_preset: Option<String>,
    /// What this node has other than in that preset: a patch, or `null` for
    /// nothing (kept by the service, shared).
    #[serde(default, deserialize_with = "double_option::deserialize")]
    pub console_own: Option<Option<Value>>,
    /// How to wake the console it's plugged into, or `null` to forget that
    /// (kept by the service, shared).
    #[serde(default, deserialize_with = "double_option::deserialize")]
    pub console_wake: Option<Option<ConsoleWake>>,
    /// Clusters: the server it goes back to (an id), or `null` for any
    /// server (kept by the service, shared).
    #[serde(default, deserialize_with = "double_option::deserialize")]
    pub home: Option<Option<String>>,
    /// The room it is in (an id), or `null` for none (kept by the service,
    /// shared).
    #[serde(default, deserialize_with = "double_option::deserialize")]
    pub room: Option<Option<String>>,
}

/// A status light value from the window.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(untagged)]
pub enum LightChange {
    /// `true` on, `false` off (the window before Quiet).
    Flag(bool),
    /// `on`, `quiet` or `off`.
    Word(String),
}

impl LightChange {
    /// The §13 key `0x02` value, if it's one.
    fn value(&self) -> Option<u8> {
        match self {
            Self::Flag(on) => Some(if *on { light::ON } else { light::OFF }),
            Self::Word(word) => match word.as_str() {
                "on" => Some(light::ON),
                "quiet" => Some(light::QUIET),
                "off" => Some(light::OFF),
                _ => None,
            },
        }
    }
}

/// The window's word for a status light value.
fn light_word(value: u8) -> &'static str {
    match value {
        light::OFF => "off",
        light::QUIET => "quiet",
        _ => "on",
    }
}

/// `Option<Option<T>>` that tells a missing field from `null`.
mod double_option {
    use serde::{Deserialize, Deserializer};

    pub fn deserialize<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
    where
        D: Deserializer<'de>,
        T: Deserialize<'de>,
    {
        Option::<T>::deserialize(deserializer).map(Some)
    }
}

/// Why a window request about pairing or a node wasn't done: an HTTP status
/// and the words the window shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    /// HTTP status.
    pub status: u16,
    /// The words.
    pub text: String,
}

// =============================================================================
// Helpers
// =============================================================================

/// A [`Refused`] with `status` and `text`.
pub(crate) fn refused(status: u16, text: impl Into<String>) -> Refused {
    Refused {
        status,
        text: text.into(),
    }
}

/// The node settings (§17 keys) the `pairing` settings ask for.
#[must_use]
pub fn wanted_pairing_settings(pairing: &Pairing) -> Vec<NodeSetting> {
    vec![
        NodeSetting::byte(setting::BOOTSEL_PAIRING, u8::from(pairing.bootsel_pairing)),
        NodeSetting::byte(setting::UNKNOWN_DEVICES, u8::from(pairing.unknown == "ask")),
    ]
}

/// What kind of device a scan result is, from its class of device (Classic),
/// appearance (LE) or name: `gamepad`, `keyboard`, `mouse`, `audio` or
/// `other`.
#[must_use]
pub fn device_kind(class_of_device: u32, appearance: u16, name: &str) -> &'static str {
    let major = (class_of_device >> 8) & 0x1F;
    if major == 0x05 {
        // Peripheral: bits 7-6 of the minor class say keyboard or pointer,
        // bits 5-2 joystick or gamepad.
        let minor = (class_of_device >> 2) & 0x3F;
        match minor & 0x0F {
            1 | 2 => return "gamepad",
            _ => {}
        }
        match minor >> 4 {
            1 | 3 => return "keyboard",
            2 => return "mouse",
            _ => {}
        }
    } else if major == 0x04 {
        return "audio";
    }
    match appearance {
        0x03C1 => return "keyboard",
        0x03C2 => return "mouse",
        0x03C3 | 0x03C4 => return "gamepad",
        0x0940..=0x097F | 0x0840..=0x087F => return "audio",
        _ => {}
    }
    let lower = name.to_ascii_lowercase();
    if [
        "controller",
        "joy-con",
        "gamepad",
        "dualsense",
        "dualshock",
        "joystick",
    ]
    .iter()
    .any(|w| lower.contains(w))
    {
        "gamepad"
    } else if lower.contains("keyboard") {
        "keyboard"
    } else if lower.contains("mouse") || lower.contains("mx master") {
        "mouse"
    } else {
        "other"
    }
}

/// Whether a device called `name` pairs without making a bond: a Switch 2
/// controller.
#[must_use]
pub fn never_bonds(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("joy-con 2")
        || name.contains("switch 2")
        || name.contains("switch2")
        || name == "nintendo gamecube controller"
}

fn transport_text(transport: Transport) -> &'static str {
    match transport {
        Transport::Classic => "classic",
        Transport::Le => "le",
        Transport::Other(_) => "other",
    }
}

fn scan_done_text(status: u8) -> &'static str {
    match status {
        0 => "done",
        1 => "stopped",
        2 => "bluetooth_off",
        3 => "busy",
        _ => "failed",
    }
}

fn pair_result_text(status: u8) -> &'static str {
    match status {
        0 => "paired",
        1 => "not_found",
        2 => "timed_out",
        3 => "refused",
        4 => "busy",
        5 => "bluetooth_off",
        6 => "cancelled",
        7 => "table_full",
        _ => "failed",
    }
}

fn prompt_text(kind: u8) -> &'static str {
    match kind {
        1 => "display",
        2 => "confirm",
        _ => "enter",
    }
}

fn age_s(at: Instant, now: Instant) -> u64 {
    now.saturating_duration_since(at).as_secs()
}

/// A status light change as its value, or why it isn't one.
fn light_value(change: &LightChange) -> Result<u8, Refused> {
    change
        .value()
        .ok_or_else(|| refused(400, "The status light is on, quiet or off"))
}

fn setting_u8(settings: &[NodeSetting], key: u8) -> Option<u8> {
    settings
        .iter()
        .find(|s| s.key == key)
        .and_then(|s| s.value.first().copied())
}

/// A `NODE_SETTINGS` list as the window shows it: only what the node lists.
fn settings_json(node: Option<&NodeRadio>, firmware: Option<[u8; 3]>) -> Value {
    let list = node.and_then(|n| n.settings.as_deref());
    let refused = node.is_some_and(|n| n.settings_refused);
    let supported = match (list, firmware) {
        (Some(_), _) => Some(true),
        _ if refused => Some(false),
        (None, Some(f)) if f < PAIRING_FIRMWARE => Some(false),
        _ => None,
    };
    let list = list.unwrap_or_default();
    json!({
        "supported": supported,
        "keys": list.iter().map(|s| s.key).collect::<Vec<_>>(),
        "max_devices": setting_u8(list, setting::MAX_DEVICES),
        "status_light": setting_u8(list, setting::STATUS_LIGHT).map(light_word),
        "quiet_light": firmware.is_some_and(|f| f >= QUIET_LIGHT_FIRMWARE),
        "tx_power_dbm": setting_u8(list, setting::TX_POWER).map(|v| i8::from_le_bytes([v])),
        "status_page": setting_u8(list, setting::STATUS_PAGE).map(|v| v != 0),
        "light_fitted": list
            .iter()
            .find(|s| s.key == setting::LIGHT_FITTED)
            .and_then(|s| super::fitted_light::Fitted::from_bytes(&s.value)),
        "light_level": setting_u8(list, setting::LIGHT_LEVEL),
        "rest_after_s": list
            .iter()
            .find(|s| s.key == setting::REST_AFTER)
            .and_then(|s| Some(u16::from_le_bytes(s.value.as_slice().try_into().ok()?))),
        "usb_port": setting_u8(list, setting::USB_PORT).map(|v| match v {
            usb_port::CONSOLE => "console",
            _ => "computer",
        }),
    })
}

/// To MQTT, for a device the window asks about.
pub(super) fn waits_for_a_yes() -> Refused {
    refused(
        409,
        "The window asks whether this device may connect; answer there",
    )
}

impl PairJob {
    /// Whether the node is still pairing: no result, and not given up on.
    fn running(&self, now: Instant) -> bool {
        self.result.is_none() && now.saturating_duration_since(self.limit_from) < PAIR_TIMEOUT
    }
}

impl Found {
    fn from_result(result: &ScanResult) -> Self {
        Self {
            transport: result.transport,
            address_type: result.address_type,
            name: String::new(),
            class_of_device: 0,
            appearance: 0,
            pairing_mode: false,
            heard: BTreeMap::new(),
        }
    }

    fn kind(&self) -> &'static str {
        device_kind(self.class_of_device, self.appearance, &self.name)
    }

    /// The node that hears it best, with each node's correction added, among
    /// `usable` nodes and fresh readings; without one, the node that heard it
    /// last.
    fn best(
        &self,
        now: Instant,
        offset: &dyn Fn(&str) -> i8,
        usable: &dyn Fn(&str) -> bool,
    ) -> Option<String> {
        self.heard
            .iter()
            .filter(|(node, h)| {
                h.rssi.is_some()
                    && now.saturating_duration_since(h.at) <= SIGNAL_FRESH
                    && usable(node)
            })
            .max_by_key(|(node, h)| {
                h.rssi
                    .map_or(i16::MIN, |r| i16::from(r) + i16::from(offset(node)))
            })
            .map(|(node, _)| node.clone())
            .or_else(|| {
                // No node has a fresh reading: the usable node that heard it
                // last. Whatever is still listed can be tried.
                self.heard
                    .iter()
                    .filter(|(node, _)| usable(node))
                    .max_by_key(|(_, h)| h.at)
                    .map(|(node, _)| node.clone())
            })
    }
}

// =============================================================================
// Public API: the radio state
// =============================================================================

impl Radio {
    fn node(&mut self, serial: &str) -> &mut NodeRadio {
        self.nodes.entry(serial.to_owned()).or_default()
    }

    /// A node said `HELLO`: whether it can pair is known now.
    pub fn hello(&mut self, serial: &str, firmware: [u8; 3]) {
        let node = self.node(serial);
        node.pairing = Some(firmware >= PAIRING_FIRMWARE);
        if firmware < PAIRING_FIRMWARE {
            node.settings = None;
        }
        node.settings_refused = false;
        node.pushed.clear();
    }

    /// Whether a node takes pairing messages: `None` until known.
    #[must_use]
    pub fn pairing_supported(&self, serial: &str) -> Option<bool> {
        self.nodes.get(serial).and_then(|n| n.pairing)
    }

    /// A node answered one of ours with `ERROR` (unknown type): it's older
    /// than its version said, or built without these.
    pub fn refused(&mut self, serial: &str, frame_type: u8) {
        let node = self.node(serial);
        if (kind::SCAN_START..=kind::BOND_PUSHED).contains(&frame_type) {
            node.pairing = Some(false);
            if let Some(scan) = &mut self.scan {
                if let Some(state) = scan.nodes.get_mut(serial) {
                    *state = Some("old_firmware");
                }
            }
        } else if frame_type == kind::NODE_SETTINGS {
            node.settings_refused = true;
            node.settings = None;
        }
    }

    /// A node's session ended: its scan and pairing end with it.
    pub fn gone(&mut self, serial: &str) {
        if let Some(scan) = &mut self.scan {
            if let Some(state) = scan.nodes.get_mut(serial) {
                state.get_or_insert("gone");
            }
        }
        if let Some(job) = &mut self.pair {
            if job.node == serial && job.result.is_none() {
                job.result = Some("node_gone");
                job.prompt = None;
            }
        }
        for ask in &mut self.asks {
            ask.nodes.remove(serial);
        }
        self.asks.retain(|a| !a.nodes.is_empty());
        if let Some(node) = self.nodes.get_mut(serial) {
            node.pairing_pushed = None;
            node.pushed.clear();
        }
    }

    /// A scan was sent to `nodes`.
    pub fn scan_started(&mut self, nodes: &[String], seconds: u8, now: Instant) {
        self.scan = Some(Scan {
            started: now,
            seconds,
            nodes: nodes.iter().map(|n| (n.clone(), None)).collect(),
            found: BTreeMap::new(),
            over: None,
        });
    }

    /// Drops the scan and what it found.
    pub fn clear_scan(&mut self) {
        self.scan = None;
    }

    /// Drops what a scan found [`RESULTS_KEPT`] after it was over; not while
    /// a device from it is being paired. Whether it did.
    pub fn expire_scan(&mut self, now: Instant) -> bool {
        let busy = self.pairing(now);
        let Some(scan) = &mut self.scan else {
            return false;
        };
        if busy || scan_running(scan, now) {
            scan.over = None;
            return false;
        }
        let over = *scan.over.get_or_insert(now);
        if now.saturating_duration_since(over) < RESULTS_KEPT {
            return false;
        }
        self.scan = None;
        true
    }

    /// Whether a scan is running.
    #[must_use]
    pub fn scanning(&self, now: Instant) -> bool {
        self.scan.as_ref().is_some_and(|s| scan_running(s, now))
    }

    /// The nodes still looking.
    #[must_use]
    pub fn scanning_nodes(&self) -> Vec<String> {
        self.scan.as_ref().map_or_else(Vec::new, |s| {
            s.nodes
                .iter()
                .filter(|(_, state)| state.is_none())
                .map(|(n, _)| n.clone())
                .collect()
        })
    }

    /// A node heard a device. Returns its name if it has one now.
    pub fn scan_result(
        &mut self,
        serial: &str,
        result: &ScanResult,
        now: Instant,
    ) -> Option<String> {
        let scan = self.scan.as_mut()?;
        if !scan.found.contains_key(&result.address) && scan.found.len() >= MAX_FOUND {
            return None;
        }
        let found = scan
            .found
            .entry(result.address)
            .or_insert_with(|| Found::from_result(result));
        found.transport = result.transport;
        found.address_type = result.address_type;
        if !result.name.is_empty() {
            found.name.clone_from(&result.name);
        }
        if result.class_of_device != 0 {
            found.class_of_device = result.class_of_device;
        }
        if result.appearance != 0 {
            found.appearance = result.appearance;
        }
        found.pairing_mode |= result.flags & 0x02 != 0;
        found.heard.insert(
            serial.to_owned(),
            Heard {
                rssi: Message::link_quality_dbm(result.rssi),
                at: now,
                paired_here: result.flags & 0x01 != 0,
            },
        );
        (!found.name.is_empty()).then(|| found.name.clone())
    }

    /// A node's scan ended.
    pub fn scan_done(&mut self, serial: &str, status: u8) {
        if let Some(scan) = &mut self.scan {
            if let Some(state) = scan.nodes.get_mut(serial) {
                *state = Some(scan_done_text(status));
            }
        }
    }

    /// Whether a pairing is under way (no result yet, not given up on).
    #[must_use]
    pub fn pairing(&self, now: Instant) -> bool {
        self.pair.as_ref().is_some_and(|j| j.running(now))
    }

    /// What `PAIR` to send for a device the scan found, and to which node:
    /// `node` if given (it must be `usable`), else the one that hears it
    /// best (signal plus `offset`). Notes the pairing as started.
    ///
    /// # Errors
    /// [`Refused`] with the window's words.
    pub fn start_pair(
        &mut self,
        address: Address,
        node: Option<&str>,
        offset: &dyn Fn(&str) -> i8,
        usable: &dyn Fn(&str) -> bool,
        now: Instant,
    ) -> Result<(String, Message), Refused> {
        if self.pairing(now) {
            let name = self.pair.as_ref().map_or("a device", |j| j.name.as_str());
            return Err(refused(
                409,
                format!("Already pairing {name}; wait for it to finish"),
            ));
        }
        let Some(found) = self.scan.as_ref().and_then(|s| s.found.get(&address)) else {
            return Err(refused(
                409,
                "No node has heard this device. Start looking again",
            ));
        };
        let node = match node {
            Some(node) if usable(node) => node.to_owned(),
            Some(_) => return Err(refused(409, "That node can't pair now. Pick another, or All nodes")),
            None => found.best(now, offset, usable).ok_or_else(|| {
                refused(409, "No connected node has heard this device lately. Put it in pairing mode and look again")
            })?,
        };
        let message = Message::Pair {
            transport: found.transport,
            address_type: found.address_type,
            address,
        };
        self.pair = Some(PairJob {
            address,
            node: node.clone(),
            name: if found.name.is_empty() {
                address_text(&address)
            } else {
                found.name.clone()
            },
            kind: found.kind(),
            started: now,
            limit_from: now,
            step: 0,
            host_stored: None,
            host_left: false,
            repeat: None,
            repeats: 0,
            repeat_at: None,
            prompt: None,
            result: None,
            bond: None,
            can: None,
        });
        if let Some(job) = self.pair.as_mut().filter(|j| never_bonds(&j.name)) {
            job.repeat = Some(message.clone());
        }
        Ok((node, message))
    }

    /// Whether the pairing that just failed with `status` starts over instead.
    pub fn pair_again(
        &mut self,
        serial: &str,
        address: &Address,
        status: u8,
        now: Instant,
    ) -> bool {
        let Some(job) = self.job_for(serial, address) else {
            return false;
        };
        // Not found, timed out or refused (it went); busy, if still at the last.
        let worth = matches!(status, 1..=3) || (status == PAIR_BUSY && job.repeats > 0);
        if !worth
            || job.repeat.is_none()
            || now.saturating_duration_since(job.started) >= PAIR_AGAIN_FOR
        {
            return false;
        }
        job.repeats += 1;
        job.repeat_at = Some(now + PAIR_AGAIN_AFTER);
        job.step = 1;
        true
    }

    /// The `PAIR` to send again now, and its node.
    pub fn pair_repeat(&mut self, now: Instant) -> Option<(String, Message)> {
        let job = self.pair.as_mut().filter(|j| j.result.is_none())?;
        job.repeat_at.take_if(|at| *at <= now)?;
        Some((job.node.clone(), job.repeat.clone()?))
    }

    fn job_for(&mut self, serial: &str, address: &Address) -> Option<&mut PairJob> {
        self.pair
            .as_mut()
            .filter(|j| j.node == serial && j.address == *address && j.result.is_none())
    }

    /// `PAIR_PROGRESS`.
    pub fn pair_progress(&mut self, serial: &str, address: &Address, step: u8) {
        if let Some(job) = self.job_for(serial, address) {
            job.step = step;
            if step >= 3 {
                job.prompt = None;
            }
        }
    }

    /// `PAIR_PROMPT`.
    pub fn pair_prompt(
        &mut self,
        serial: &str,
        address: &Address,
        kind: u8,
        passkey: u32,
        now: Instant,
    ) {
        if let Some(job) = self.job_for(serial, address) {
            job.prompt = Some((kind, passkey));
            job.limit_from = now;
        }
    }

    /// `PAIR_RESULT`. Returns the device's name if it paired and has one (not
    /// the address that stands in for it).
    pub fn pair_result(
        &mut self,
        serial: &str,
        address: &Address,
        status: u8,
        now: Instant,
    ) -> Option<String> {
        let job = self.job_for(serial, address)?;
        job.result = Some(pair_result_text(status));
        job.prompt = None;
        if status == 0 {
            job.step = 4;
            job.limit_from = now;
        }
        (status == 0 && job.name != address_text(&job.address)).then(|| job.name.clone())
    }

    /// Gives up on a pairing whose node never said how it ended. Returns the
    /// node and the device.
    pub fn expire_pair(&mut self, now: Instant) -> Option<(String, Address)> {
        let job = self
            .pair
            .as_mut()
            .filter(|j| j.result.is_none() && !j.running(now))?;
        job.result = Some("timed_out");
        job.prompt = None;
        Some((job.node.clone(), job.address))
    }

    /// Whether the last pairing from the window is of `address`, and runs or
    /// worked.
    #[must_use]
    pub fn pairing_or_paired(&self, address: &Address) -> bool {
        self.pair
            .as_ref()
            .is_some_and(|job| job.address == *address && (job.result.is_none() || job.step == 4))
    }

    /// Whether the Switch 2 controller at `address`, just connected, was
    /// paired from the window and hasn't stored its node yet. If it goes
    /// before it has, it still does when it's back, whatever was paired
    /// since.
    pub fn wants_host(&mut self, address: &Address) -> bool {
        if self.pairing_or_paired(address)
            && self.pair.as_ref().is_some_and(|j| j.host_stored.is_none())
        {
            self.host_wanted.insert(*address);
        }
        self.host_left(address, false);
        self.host_wanted.contains(address)
    }

    /// The controller went before it had stored its node's address, or is
    /// back.
    pub fn host_left(&mut self, address: &Address, left: bool) {
        if let Some(job) = self.pair.as_mut().filter(|j| j.address == *address) {
            job.host_left = left;
        }
    }

    /// The controller stored its node's address, or didn't: not tried again
    /// until it's paired again.
    pub fn host_ended(&mut self, address: &Address, stored: bool) {
        self.host_wanted.remove(address);
        if let Some(job) = self.pair.as_mut().filter(|j| j.address == *address) {
            job.host_stored = Some(stored);
        }
    }

    /// The owner's answer to the prompt: the `PAIR_INPUT` and its node.
    ///
    /// # Errors
    /// [`Refused`] if nothing is waiting for it, or the passkey isn't 0 to
    /// 999999.
    pub fn pair_input(
        &mut self,
        answer: &str,
        passkey: Option<u32>,
        now: Instant,
    ) -> Result<(String, Message), Refused> {
        let Some(job) = self.pair.as_mut().filter(|j| j.result.is_none()) else {
            return Err(refused(409, "No pairing is waiting for an answer"));
        };
        // Reject works at any time: it's the window's Cancel (status 6).
        let prompt = match (job.prompt, answer) {
            (Some((prompt, _)), _) => prompt,
            (None, "reject") => 0,
            (None, _) => return Err(refused(409, "The device isn't asking for anything now")),
        };
        let (kind, passkey) = match answer {
            "accept" if prompt == 2 => (1, 0),
            "reject" => (2, 0),
            "passkey" if prompt == 3 => match passkey {
                Some(p) if p <= 999_999 => (3, p),
                _ => return Err(refused(400, "The passkey is 6 digits")),
            },
            _ => {
                return Err(refused(
                    400,
                    "Answer accept, reject, or passkey with the number",
                ))
            }
        };
        job.prompt = None;
        job.limit_from = now;
        if kind == 2 && job.repeat_at.take().is_some() {
            job.result = Some(pair_result_text(6)); // the node isn't pairing now
        }
        Ok((
            job.node.clone(),
            Message::PairInput {
                address: job.address,
                kind,
                passkey,
            },
        ))
    }

    /// Clears a finished pairing (for Pair another). One under way is
    /// cancelled instead (a reject, which the node ends with status 6):
    /// returns that `PAIR_INPUT`.
    ///
    /// # Errors
    /// None in practice; kept for the caller's shape.
    pub fn dismiss_pair(&mut self, now: Instant) -> Result<Option<(String, Message)>, Refused> {
        if !self.pairing(now) {
            self.pair = None;
            return Ok(None);
        }
        self.pair_input("reject", None, now).map(Some)
    }

    /// A node sent a bond it wasn't asked for: if it's the node pairing now
    /// (or just paired), and the first bond since, notes the bond's address (an
    /// LE device's identity address may differ from the one paired) and returns
    /// the device's name.
    pub fn bonded(&mut self, serial: &str, address: Address) -> Option<String> {
        let job = self.pair.as_mut().filter(|j| {
            j.node == serial
                && matches!(j.result, None | Some("paired"))
                && j.bond.is_none_or(|bond| bond == address)
        })?;
        job.bond = Some(address);
        Some(job.name.clone()).filter(|n| *n != address_text(&job.address))
    }

    /// A device was forgotten: what the scan heard of its pairing is over, and
    /// so is a pairing of it that worked.
    pub fn forgotten(&mut self, address: &Address) {
        if self
            .pair
            .as_ref()
            .is_some_and(|j| j.address == *address && j.result.is_some())
        {
            self.pair = None;
        }
        let found = self.scan.as_mut().and_then(|s| s.found.get_mut(address));
        for heard in found.into_iter().flat_map(|f| f.heard.values_mut()) {
            heard.paired_here = false;
        }
    }

    /// Whether a bond for `address` from `serial` is the one its pairing has
    /// just made, rather than one of those it lists.
    #[must_use]
    pub fn just_paired(&self, serial: &str, address: &Address) -> bool {
        self.pair.as_ref().is_some_and(|j| {
            j.node == serial
                && j.address == *address
                && j.result == Some("paired")
                && j.bond.is_none()
        })
    }

    /// A device's name as the pairing or the scan heard it, if any.
    #[must_use]
    pub fn name_for(&self, address: &Address) -> Option<String> {
        let paired = self
            .pair
            .as_ref()
            .filter(|j| j.address == *address)
            .map(|j| j.name.clone());
        let heard = self
            .scan
            .as_ref()
            .and_then(|s| s.found.get(address))
            .map(|f| f.name.clone());
        paired
            .or(heard)
            .filter(|n| !n.is_empty() && *n != address_text(address))
    }

    /// The pairing settings to send a node: the §17 keys it lists whose
    /// value differs from `wanted`, unless the same were just sent.
    pub fn pairing_settings_for(
        &mut self,
        serial: &str,
        wanted: &[NodeSetting],
    ) -> Option<Message> {
        let node = self.nodes.get_mut(serial)?;
        let listed = node.settings.as_ref()?;
        let send: Vec<NodeSetting> = wanted
            .iter()
            .filter(|w| {
                listed
                    .iter()
                    .find(|l| l.key == w.key)
                    .is_some_and(|l| l.value != w.value)
            })
            .cloned()
            .collect();
        if send.is_empty() {
            node.pairing_pushed = None;
            return None;
        }
        if node.pairing_pushed.as_ref() == Some(&send) {
            return None;
        }
        node.pairing_pushed = Some(send.clone());
        Some(Message::NodeSettings(send))
    }

    /// A setting the service keeps, to send a node: `wanted` if the node
    /// lists its key with another value, and it wasn't just sent. A node
    /// whose firmware doesn't have it doesn't list it and gets nothing.
    pub fn one_setting_for(&mut self, serial: &str, wanted: &NodeSetting) -> Option<Message> {
        let node = self.nodes.get_mut(serial)?;
        let listed = node
            .settings
            .as_ref()?
            .iter()
            .find(|s| s.key == wanted.key)?;
        if listed.value == wanted.value {
            node.pushed.remove(&wanted.key);
            return None;
        }
        if node.pushed.get(&wanted.key) == Some(wanted) {
            return None;
        }
        node.pushed.insert(wanted.key, wanted.clone());
        Some(Message::NodeSettings(vec![wanted.clone()]))
    }

    fn expire_asks(&mut self, now: Instant) {
        for ask in &mut self.asks {
            ask.nodes.retain(|_, until| *until > now);
        }
        self.asks.retain(|a| !a.nodes.is_empty());
    }

    /// `UNKNOWN_DEVICE`: shows the device until the node stops waiting.
    /// Returns false if too many are shown already (the node then waits in
    /// vain, and refuses it).
    pub fn unknown_device(&mut self, serial: &str, device: &UnknownDevice, now: Instant) -> bool {
        self.expire_asks(now);
        let seconds = device.seconds.clamp(1, MAX_ASK_S);
        let until = now + Duration::from_secs(u64::from(seconds));
        let mut asks = self.asks.iter_mut().filter(|a| a.held.is_none());
        if let Some(ask) = asks.find(|a| a.address == device.address) {
            ask.nodes.insert(serial.to_owned(), until);
            if !device.name.is_empty() {
                ask.name.clone_from(&device.name);
            }
            return true;
        }
        if self.asks.iter().filter(|a| a.held.is_none()).count() >= MAX_ASKS {
            return false;
        }
        self.next_ask = self.next_ask.wrapping_add(1);
        self.asks.push(Ask {
            id: self.next_ask,
            address: device.address,
            transport: device.transport,
            address_type: device.address_type,
            name: device.name.clone(),
            kind: device_kind(device.class_of_device, device.appearance, &device.name),
            nodes: BTreeMap::from([(serial.to_owned(), until)]),
            since: now,
            held: None,
        });
        true
    }

    /// Shows `dev`, connected to `serial` and held, for [`HELD_SHOWN`] more.
    /// Returns whether it wasn't shown yet. Past [`MAX_ASKS`] of them it waits
    /// for its turn.
    pub fn hold(
        &mut self,
        serial: &str,
        dev: &DevConnected,
        kind: &'static str,
        held: Held,
        now: Instant,
    ) -> bool {
        self.expire_asks(now);
        let until = now + HELD_SHOWN;
        let mut asks = self.asks.iter_mut().filter(|a| a.held.is_some());
        if let Some(ask) = asks.find(|a| a.address == dev.address) {
            ask.nodes.insert(serial.to_owned(), until);
            ask.held = Some(held);
            ask.kind = kind;
            return false;
        }
        if self.asks.iter().filter(|a| a.held.is_some()).count() >= MAX_ASKS {
            return false;
        }
        self.next_ask = self.next_ask.wrapping_add(1);
        self.asks.push(Ask {
            id: self.next_ask,
            address: dev.address,
            transport: dev.transport,
            address_type: dev.address_type,
            name: dev.name.clone(),
            kind,
            nodes: BTreeMap::from([(serial.to_owned(), until)]),
            since: now,
            held: Some(held),
        });
        true
    }

    /// Takes the question about a held device, by `id` or `address`: its
    /// address, what it can do, and the nodes it's connected to.
    pub fn take_held(
        &mut self,
        id: Option<u32>,
        address: Option<&Address>,
        now: Instant,
    ) -> Option<(Address, Held, Vec<String>)> {
        self.expire_asks(now);
        let index = self.asks.iter().position(|a| {
            a.held.is_some()
                && (id.is_some_and(|i| a.id == i) || address.is_some_and(|x| a.address == *x))
        })?;
        let ask = self.asks.remove(index);
        Some((ask.address, ask.held?, ask.nodes.into_keys().collect()))
    }

    /// Whether the pairing asked for here, on node `serial`, made the bond for
    /// `address` ([`Self::bonded`]): what the device is then approved for.
    #[must_use]
    pub fn pairing_made(&self, serial: &str, address: &Address) -> Option<Option<u8>> {
        self.pair
            .as_ref()
            .filter(|j| j.node == serial && j.bond == Some(*address))
            .map(|j| j.can)
    }

    /// Allow for an unknown device asked about (the window's `POST /pair`):
    /// the `UNKNOWN_ANSWER`s to send, allow to `node` (or the node that
    /// asked last) and refuse to any other, and the pairing noted as
    /// started. `None` if nobody asks about `address`.
    ///
    /// # Errors
    /// [`Refused`] while another pairing runs, or for a node that isn't
    /// asking.
    pub fn allow_unknown(
        &mut self,
        address: Address,
        node: Option<&str>,
        now: Instant,
    ) -> Result<Option<(String, Sends)>, Refused> {
        self.expire_asks(now);
        let wanted = |a: &Ask| a.held.is_none() && a.address == address;
        let Some(index) = self.asks.iter().position(wanted) else {
            return Ok(None);
        };
        if self.pairing(now) {
            let name = self.pair.as_ref().map_or("a device", |j| j.name.as_str());
            return Err(refused(
                409,
                format!("Already pairing {name}; wait for it to finish"),
            ));
        }
        let ask = &self.asks[index];
        let chosen = match node {
            Some(n) if ask.nodes.contains_key(n) => n.to_owned(),
            Some(_) => return Err(refused(409, "That node isn't asking about this device")),
            None => ask
                .nodes
                .iter()
                .max_by_key(|(_, until)| **until)
                .map(|(n, _)| n.clone())
                .ok_or_else(|| {
                    refused(409, "The device stopped waiting. Try connecting it again")
                })?,
        };
        let ask = self.asks.remove(index);
        let sends = ask
            .nodes
            .keys()
            .map(|n| {
                (
                    n.clone(),
                    Message::UnknownAnswer {
                        address,
                        allow: *n == chosen,
                    },
                )
            })
            .collect();
        self.pair = Some(PairJob {
            address,
            node: chosen.clone(),
            name: if ask.name.is_empty() {
                address_text(&address)
            } else {
                ask.name
            },
            kind: ask.kind,
            started: now,
            limit_from: now,
            step: 0,
            host_stored: None,
            host_left: false,
            repeat: None,
            repeats: 0,
            repeat_at: None,
            prompt: None,
            result: None,
            bond: None,
            can: None,
        });
        Ok(Some((chosen, sends)))
    }

    /// Refuse for the unknown device asked about as `id`: the
    /// `UNKNOWN_ANSWER`s to send.
    ///
    /// # Errors
    /// [`Refused`] if it's no longer asked about.
    pub fn refuse_unknown(&mut self, id: u32, now: Instant) -> Result<Sends, Refused> {
        self.expire_asks(now);
        let Some(index) = self.asks.iter().position(|a| a.id == id) else {
            return Err(refused(409, "That device has stopped waiting"));
        };
        let ask = self.asks.remove(index);
        Ok(ask
            .nodes
            .into_keys()
            .map(|n| {
                (
                    n,
                    Message::UnknownAnswer {
                        address: ask.address,
                        allow: false,
                    },
                )
            })
            .collect())
    }

    /// The unknown devices asked about, oldest first, for the window.
    /// The pairing running now, if any: its node and the device's
    /// addresses (as asked, and its bond's once the node sent it).
    #[must_use]
    pub fn pairing_now(&self, now: Instant) -> Option<(String, Address, Option<Address>)> {
        self.pair
            .as_ref()
            .filter(|job| job.running(now))
            .map(|job| (job.node.clone(), job.address, job.bond))
    }

    /// Whether a pairing is shown here (running or finished, not cleared).
    #[must_use]
    pub fn has_pair_job(&self) -> bool {
        self.pair.is_some()
    }

    /// Drops a pairing that ended; a running one stays.
    pub fn clear_finished_pair(&mut self) {
        self.pair.take_if(|job| job.result.is_some());
    }

    /// Whether this server is asking about an unknown device: by `id`, or
    /// by its `address`.
    #[must_use]
    pub fn has_ask(&self, id: Option<u32>, address: Option<&Address>) -> bool {
        self.asks
            .iter()
            .any(|a| id.is_some_and(|i| a.id == i) || address.is_some_and(|x| a.address == *x))
    }

    fn asks_json(&self, now: Instant) -> Value {
        let asks: Vec<Value> = self
            .asks
            .iter()
            .filter_map(|a| {
                let live: Vec<(&String, &Instant)> =
                    a.nodes.iter().filter(|(_, until)| **until > now).collect();
                let left = live
                    .iter()
                    .map(|(_, until)| until.saturating_duration_since(now).as_secs())
                    .max()?;
                let mut ask = json!({
                    "id": a.id,
                    "address": address_text(&a.address),
                    "name": a.name,
                    "kind": a.kind,
                    "transport": transport_text(a.transport),
                    "address_type": a.address_type,
                    "nodes": live.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
                    "seconds_left": left,
                    "age_s": age_s(a.since, now),
                });
                if let Some(held) = a.held {
                    // It waits as long as it's connected; a window from
                    // before this shows the seconds.
                    ask["seconds_left"] = json!(MAX_ASK_S);
                    ask["held"] = json!(true);
                    ask["known"] = json!(held.known);
                }
                Some(ask)
            })
            .collect();
        // Those with a time limit first.
        let (held, timed): (Vec<_>, Vec<_>) = asks.into_iter().partition(|a| a["held"] == true);
        Value::Array(timed.into_iter().chain(held).collect())
    }

    /// A node sent its settings.
    pub fn node_settings(&mut self, serial: &str, settings: Vec<NodeSetting>) {
        let node = self.node(serial);
        node.settings = Some(settings);
        node.settings_refused = false;
    }

    /// A node's settings as it last sent them.
    #[must_use]
    pub fn settings(&self, serial: &str) -> Option<Vec<NodeSetting>> {
        self.nodes.get(serial).and_then(|n| n.settings.clone())
    }

    /// The most devices a node takes, from its settings.
    #[must_use]
    pub fn max_devices(&self, serial: &str) -> Option<u8> {
        self.nodes
            .get(serial)
            .and_then(|n| n.settings.as_deref())
            .and_then(|s| setting_u8(s, setting::MAX_DEVICES))
    }

    /// The keys a node listed (`None` if it never sent its settings).
    #[must_use]
    pub fn setting_keys(&self, serial: &str) -> Option<Vec<u8>> {
        self.nodes
            .get(serial)
            .and_then(|n| n.settings.as_ref())
            .map(|s| s.iter().map(|s| s.key).collect())
    }

    /// A node's `settings` object for the state.
    #[must_use]
    pub fn settings_json(&self, serial: &str, firmware: Option<[u8; 3]>) -> Value {
        settings_json(self.nodes.get(serial), firmware)
    }

    /// The `pairing` object of the state. `book` gives each result's "paired
    /// already" and the pairing's copies; `offset` the nodes' corrections.
    #[must_use]
    pub fn json(&self, book: &BondBook, offset: &dyn Fn(&str) -> i8, now: Instant) -> Value {
        let scan = self.scan.as_ref().map(|scan| {
            let mut results: Vec<(i16, Value)> = scan
                .found
                .iter()
                .map(|(address, f)| {
                    let best = f.best(now, offset, &|_| true);
                    let strongest = f
                        .heard
                        .iter()
                        .filter_map(|(n, h)| h.rssi.map(|r| i16::from(r) + i16::from(offset(n))))
                        .max()
                        .unwrap_or(i16::MIN);
                    let signals: Vec<Value> = f
                        .heard
                        .iter()
                        .map(|(node, h)| {
                            json!({
                                "node": node,
                                "rssi": h.rssi,
                                "age_s": age_s(h.at, now),
                                "paired_here": h.paired_here,
                            })
                        })
                        .collect();
                    let kind = f.kind();
                    (
                        strongest,
                        json!({
                            "address": address_text(address),
                            "name": f.name,
                            "transport": transport_text(f.transport),
                            "kind": kind,
                            "controller": kind == "gamepad",
                            "class_of_device": f.class_of_device,
                            "appearance": f.appearance,
                            "pairing_mode": f.pairing_mode,
                            "known": book.entry(address).is_some()
                                || (!book.forgetting(address)
                                    && f.heard.values().any(|h| h.paired_here)),
                            "best": best,
                            "signals": signals,
                        }),
                    )
                })
                .collect();
            results.sort_by_key(|a| std::cmp::Reverse(a.0));
            let nodes: Vec<Value> = scan
                .nodes
                .iter()
                .map(|(node, state)| json!({ "node": node, "state": state.unwrap_or("scanning") }))
                .collect();
            json!({
                "running": scan_running(scan, now),
                "seconds": scan.seconds,
                "elapsed_s": age_s(scan.started, now),
                "nodes": nodes,
                "results": results.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
            })
        });
        let pair = self.pair.as_ref().map(|job| {
            let timed_out = job.result.is_none() && !job.running(now);
            // Nothing came of it, and it isn't known to have gone (its node
            // may have): not waited for on the page.
            let unheard = job.step == 4
                && !job.host_left
                && now.saturating_duration_since(job.limit_from) > HOST_STORED_WITHIN;
            let bonded = job.bond.unwrap_or(job.address);
            let entry = book.entry(&bonded);
            let on = entry.map_or(0, |e| e.on.len());
            let here = entry.is_some_and(|e| e.on.contains(&job.node));
            json!({
                "address": address_text(&job.address),
                "device": address_text(&bonded),
                // Switch 2 controllers don't bond: they work on every node already.
                "no_bond": never_bonds(&job.name),
                "remembers": job.host_stored.or(unheard.then_some(false)),
                "left_early": job.host_left,
                "again": job.repeats > 0,
                "name": job.name,
                "kind": job.kind,
                "node": job.node,
                "step": job.step,
                "prompt": job.prompt.map(|(kind, passkey)| json!({
                    "kind": prompt_text(kind),
                    "passkey": (kind != 3).then_some(passkey),
                })),
                "result": if timed_out { Some("timed_out") } else { job.result },
                "elapsed_s": age_s(job.started, now),
                "stored": entry.is_some(),
                "copied_to": on.saturating_sub(usize::from(here)),
                "copying": book.copying(&bonded),
                "full_on": book.full_on(&bonded),
                "nodes_total": book.nodes().len(),
            })
        });
        let mut asks = self.asks_json(now);
        for ask in asks.as_array_mut().into_iter().flatten() {
            if ask["held"] == true {
                continue;
            }
            // Paired, but asking to pair anew: it lost its side of the pairing.
            let known = ask["address"]
                .as_str()
                .and_then(hex::address)
                .is_some_and(|a| book.entry(&a).is_some());
            ask["known"] = json!(known);
        }
        json!({ "scan": scan, "pair": pair, "asks": asks })
    }
}

fn scan_running(scan: &Scan, now: Instant) -> bool {
    let limit = Duration::from_secs(u64::from(scan.seconds)) + SCAN_GRACE;
    scan.nodes.values().any(Option::is_none) && now.saturating_duration_since(scan.started) < limit
}

// =============================================================================
// Public API: on the shared state
// =============================================================================

impl Shared {
    /// The pairing and node-settings state, locked.
    pub fn radio(&self) -> MutexGuard<'_, Radio> {
        self.radio
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The master copy of the bonds, locked.
    pub fn bonds(&self) -> MutexGuard<'_, BondBook> {
        self.bonds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Reads the master copy of the bonds from `path` and keeps it there. A
    /// file that can't be read is set aside (`bonds.bin.bad`) and the copy
    /// starts empty: it is filled again from the shared table
    /// (`crate::computers::sharing`) and by the nodes at their next sync.
    /// `None` keeps the bonds in memory only.
    pub fn load_bonds(&self, path: Option<PathBuf>) {
        let Some(path) = path else {
            warn!("bonds: no secrets folder; the master copy lasts until the service stops");
            return;
        };
        let book = match BondBook::load(&path) {
            Ok(book) => book,
            Err(e @ BondFileError::Corrupt(_)) => {
                match crate::private_files::keep_aside(&path) {
                    Ok(aside) => warn!(
                        "bonds: {e}; moved to {} and starting empty",
                        aside.unwrap_or_default().display()
                    ),
                    Err(why) => {
                        warn!("bonds: {e}, and can't be moved aside ({why}); in memory only");
                        return;
                    }
                }
                BondBook::default()
            }
            Err(e) => {
                warn!(
                    "bonds: can't read {}: {e}; keeping them in memory only",
                    path.display()
                );
                *self.bonds() = BondBook::default();
                return;
            }
        };
        info!(
            "bonds: {} in the master copy ({})",
            book.entries().count(),
            path.display()
        );
        *self.bonds() = book;
        *self
            .bond_file
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(path);
    }

    /// Sends what a bond change asks and writes the file if it changed.
    pub(super) fn apply_bonds(&self, book: &BondBook, outcome: crate::tunnel::bonds::Outcome) {
        if outcome.changed {
            let path = self
                .bond_file
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if let Some(path) = path {
                if let Err(e) = book.save(&path) {
                    warn!("bonds: can't write {}: {e}", path.display());
                }
            }
        }
        // A node pairing a device again isn't sent its old pairing meanwhile
        // (it would pair with the old keys): the new one replaces it. Locks:
        // the bonds, then the radio, as elsewhere.
        let pairing = self.radio().pairing_now(Instant::now());
        let outputs = self.outputs();
        for (node, message) in outcome.sends {
            if let (Some((on, asked, bond)), Message::BondPush(record)) = (&pairing, &message) {
                let address = record.address();
                if *on == node && (address == *asked || Some(address) == *bond) {
                    debug!(
                        "bonds: not sending {} to node {node} while it pairs it again",
                        address_text(&address)
                    );
                    continue;
                }
            }
            if let Some(out) = outputs.get(&node) {
                let _ = out.send(message);
            }
        }
    }

    /// A node said `HELLO`: notes whether it pairs; one that does gets the
    /// forgets it missed, then `BONDS_GET`.
    pub fn radio_hello(&self, serial: &str, firmware: [u8; 3]) {
        self.radio().hello(serial, firmware);
        self.room_hello(serial, firmware);
        self.capture_hello(serial, firmware);
        if firmware < PAIRING_FIRMWARE {
            return;
        }
        let mut book = self.bonds();
        let outcome = book.node_connected(serial);
        debug!("node {serial}: syncing bonds");
        self.apply_bonds(&book, outcome);
    }

    /// A node's session ended.
    pub fn radio_gone(&self, serial: &str) {
        self.radio().gone(serial);
        self.bonds().node_gone(serial);
        self.identity_gone(serial);
        self.room_gone(serial);
    }

    /// A node refused one of our frames as unknown.
    pub fn radio_refused(&self, serial: &str, frame_type: u8) {
        if (kind::SCAN_START..=kind::BOND_PUSHED).contains(&frame_type) {
            warn!("node {serial}: its firmware can't pair from the window");
            self.bonds().node_gone(serial);
        }
        if Self::is_identity_frame(frame_type) {
            warn!("node {serial}: its firmware can't take the shared Bluetooth address");
            self.identity_gone(serial);
        }
        if (kind::ARBITRATION..=kind::HANDOFF).contains(&frame_type) {
            warn!("node {serial}: its firmware can't let the service choose rooms");
            self.room_gone(serial);
        }
        self.radio().refused(serial, frame_type);
    }

    /// A device connected: its name goes with its bond.
    pub fn bond_name(&self, address: Address, name: &str) {
        let mut book = self.bonds();
        if book.set_name(address, name) {
            let outcome = crate::tunnel::bonds::Outcome {
                sends: Vec::new(),
                changed: true,
            };
            self.apply_bonds(&book, outcome);
        }
    }

    /// Handles a pairing, bond, settings or identity message from a node;
    /// gives back any other message.
    pub fn radio_message(&self, serial: &str, message: Message) -> Option<Message> {
        let now = Instant::now();
        match message {
            Message::ScanResult(result) => {
                let name = self.radio().scan_result(serial, &result, now);
                if let Some(name) = name {
                    self.bond_name(result.address, &name);
                }
            }
            Message::ScanDone { status } => {
                debug!("node {serial}: scan ended ({})", scan_done_text(status));
                self.radio().scan_done(serial, status);
            }
            Message::PairProgress { address, step } => {
                debug!(
                    "node {serial}: pairing {}: step {step}",
                    address_text(&address)
                );
                self.radio().pair_progress(serial, &address, step);
            }
            Message::PairPrompt {
                address,
                kind,
                passkey,
            } => {
                info!(
                    "node {serial}: pairing {} asks the owner ({})",
                    address_text(&address),
                    prompt_text(kind)
                );
                self.radio()
                    .pair_prompt(serial, &address, kind, passkey, now);
            }
            Message::PairResult { address, status }
                if self
                    .radio()
                    .pair_again(serial, &address, status, Instant::now()) =>
            {
                info!(
                    "node {serial}: pairing {}: {}; trying again",
                    address_text(&address),
                    pair_result_text(status)
                );
            }
            Message::PairResult { address, status } => {
                info!(
                    "node {serial}: pairing {}: {}",
                    address_text(&address),
                    pair_result_text(status)
                );
                let made = self.radio().job_for(serial, &address).map(|j| j.can);
                if let Some(can) = made.filter(|_| status == PAIRED) {
                    self.approve(address, can);
                }
                // Out of the `if let`, or the radio would stay locked in it.
                let name = self.radio().pair_result(serial, &address, status, now);
                if let Some(name) = name {
                    self.bond_name(address, &name);
                }
                if status == PAIRED {
                    // Now, not with its bond: a Switch 2 controller makes none.
                    self.restore_after_pairing(&address);
                    let named = self.radio().name_for(&address);
                    if named.is_some_and(|name| never_bonds(&name)) {
                        self.switch2_taken(&address);
                    }
                }
                if !matches!(status, PAIRED | PAIR_BUSY) {
                    self.give_bond_back(serial, address);
                }
                self.identity_pair_ended(serial);
            }
            Message::BondRecord(record) => {
                let address = record.address();
                let mut book = self.bonds();
                let old = book.entry(&address).map(|e| e.record.clone());
                let paired = self.radio().just_paired(serial, &address);
                let listed = book.listing(serial) && !paired;
                let mut outcome = if listed {
                    book.record(serial, record)
                } else {
                    book.paired(serial, record)
                };
                let name = {
                    let mut radio = self.radio();
                    let paired = if listed {
                        None
                    } else {
                        radio.bonded(serial, address)
                    };
                    paired.or_else(|| radio.name_for(&address))
                };
                if let Some(name) = name {
                    outcome.changed |= book.set_name(address, &name);
                }
                let added = outcome.changed && old.is_none();
                let replaced =
                    old.is_some_and(|old| book.entry(&address).is_some_and(|e| e.record != old));
                if added {
                    info!(
                        "node {serial}: bond for {} kept in the master copy",
                        address_text(&address)
                    );
                }
                let copies = outcome
                    .sends
                    .iter()
                    .filter(|(_, m)| matches!(m, Message::BondPush(_)))
                    .count();
                if copies > 0 {
                    info!(
                        "bonds: copying {} to {copies} node(s)",
                        address_text(&address)
                    );
                }
                self.apply_bonds(&book, outcome);
                drop(book); // the settings lock is taken alone
                let made = self.radio().pairing_made(serial, &address);
                if let Some(can) = made.filter(|_| !listed) {
                    self.approve(address, can);
                }
                if added {
                    self.restore_after_pairing(&address);
                }
                if replaced {
                    self.drop_old_links(&address, Some(serial));
                }
            }
            Message::BondsEnd { count } => {
                let mut book = self.bonds();
                let outcome = book.end(serial);
                debug!(
                    "node {serial}: has {count} bond(s); pushing {}",
                    outcome.sends.len()
                );
                self.apply_bonds(&book, outcome);
            }
            Message::BondPushed { address, status } => {
                match status {
                    PUSHED_OK => debug!(
                        "node {serial}: stored the bond for {}",
                        address_text(&address)
                    ),
                    PUSHED_PAIRING => debug!(
                        "node {serial}: pairing {} itself; its bond is offered again if it still lacks one",
                        address_text(&address)
                    ),
                    PUSHED_FULL => warn!(
                        "node {serial}: no room for the bond for {}",
                        address_text(&address)
                    ),
                    _ => warn!(
                        "node {serial}: refused the bond for {} (status {status})",
                        address_text(&address)
                    ),
                }
                let mut book = self.bonds();
                if status == PUSHED_PAIRING {
                    book.put_off(serial, address, now);
                }
                if book.pushed(serial, address, status) {
                    let outcome = crate::tunnel::bonds::Outcome {
                        sends: Vec::new(),
                        changed: true,
                    };
                    self.apply_bonds(&book, outcome);
                }
            }
            Message::BondDeleted { address, status } => {
                info!(
                    "node {serial}: {} {}",
                    address_text(&address),
                    if status == 0 {
                        "forgotten"
                    } else {
                        "wasn't paired"
                    }
                );
                let mut book = self.bonds();
                if book.deleted(serial, address) {
                    let outcome = crate::tunnel::bonds::Outcome {
                        sends: Vec::new(),
                        changed: true,
                    };
                    self.apply_bonds(&book, outcome);
                }
            }
            Message::NodeBoard {
                features, board, ..
            } => self.node_board(serial, features, board),
            Message::NodeSettings(settings) => {
                debug!("node {serial}: {} setting(s)", settings.len());
                self.radio().node_settings(serial, settings);
                self.room_settings_listed(serial);
                let wanted = wanted_pairing_settings(&self.config().settings.pairing);
                self.pairing_settings_listed(serial, &wanted);
                self.room_name_listed(serial);
                self.console_presets_listed(&self.config());
            }
            Message::UnknownDevice(device) => self.unknown_device(serial, &device, now),
            other => {
                let other = self.room_message(serial, other)?;
                return self.identity_message(serial, other);
            }
        }
        None
    }

    /// A pairing on `serial` didn't work: the node dropped its own bond as the
    /// device answered, so it's given the one that still counts, if there is
    /// one.
    fn give_bond_back(&self, serial: &str, address: Address) {
        let mut book = self.bonds();
        let outcome = book.give_back(serial, &address);
        self.apply_bonds(&book, outcome);
    }

    /// A pairing whose node never said how it ended is given up on, and bonds
    /// nodes put off while pairing are offered again. The room
    /// chooser's thread calls this about once a second.
    pub fn pairing_tick(&self, now: Instant) {
        if self.radio().expire_scan(now) {
            self.state_changed();
        }
        let repeat = self.radio().pair_repeat(now);
        if let Some((node, message)) = repeat {
            self.send_to_node(&node, message);
        }
        let expired = self.radio().expire_pair(now);
        if let Some((node, address)) = expired {
            info!(
                "node {node}: pairing {}: no answer; given up",
                address_text(&address)
            );
            self.give_bond_back(&node, address);
        }
        self.approve_known();
        self.take_forgets();
        self.drop_forgotten_switch2();
        let mut book = self.bonds();
        let outcome = book.push_put_off(now);
        self.apply_bonds(&book, outcome);
    }

    /// Connected nodes that pair, by serial.
    fn pairing_nodes(&self) -> Vec<String> {
        let connected: Vec<String> = self.outputs().keys().cloned().collect();
        let radio = self.radio();
        connected
            .into_iter()
            .filter(|n| radio.pairing_supported(n) == Some(true))
            .collect()
    }

    /// Sends `message` to node `serial`. Whether it could.
    pub fn send_to_node(&self, serial: &str, message: Message) -> bool {
        self.outputs()
            .get(serial)
            .is_some_and(|o| o.send(message).is_ok())
    }

    /// A node listed its settings (or the state is being built): the
    /// pairing settings it lists are brought in line with `wanted`.
    fn pairing_settings_listed(&self, serial: &str, wanted: &[NodeSetting]) {
        let send = self.radio().pairing_settings_for(serial, wanted);
        if let Some(message) = send {
            debug!("node {serial}: sending the pairing settings");
            self.send_to_node(serial, message);
        }
    }

    /// A node listed its settings, or the owner renamed it: a node that
    /// shows a room name on its own page (§13 key `0x0D`) gets the name
    /// the window shows for it (empty when it has none), cut to fit.
    fn room_name_listed(&self, serial: &str) {
        if !self.outputs().contains_key(serial) {
            return;
        }
        let name = self.config().node_name(serial).unwrap_or_default();
        let wanted = NodeSetting::room_name(&name);
        let send = self.radio().one_setting_for(serial, &wanted);
        if let Some(message) = send {
            debug!("node {serial}: sending its room name");
            self.send_to_node(serial, message);
        }
    }

    /// Gives a software node with no name the name of the PC it runs on,
    /// this one. Kept in the settings, so the cluster's other servers, which
    /// can't tell where it runs, show it too. Called while the node is
    /// connected, not only as it connects: joining a cluster replaces the
    /// settings, and the owner can clear the name.
    pub fn name_software_node(&self, serial: &str) {
        let software = self.model().nodes.iter().any(|n| {
            n.serial == serial
                && n.board
                    .as_ref()
                    .is_some_and(|b| b.sdk == crate::firmware::SOFTWARE_BOARD)
        });
        if !software {
            return;
        }
        if self.config().node_name(serial).is_some() {
            return;
        }
        // Even if it can't be saved: this is asked again and again while the
        // node is connected, and it must not try, and fail, each time.
        let host = crate::computers::host_name();
        self.edit_settings_anyway(|c| {
            if c.node_name(serial).is_none() {
                let name = c.free_node_name(&host);
                c.set_node_name(serial, Some(&name));
            }
        });
        let name = self.config().node_name(serial).unwrap_or_default();
        info!("node {serial}: named {name}, after this PC");
        self.room_name_listed(serial);
    }

    /// `UNKNOWN_DEVICE`: shown to the owner, or refused at once if the
    /// setting is `refuse` (the node hasn't had the change yet).
    fn unknown_device(&self, serial: &str, device: &UnknownDevice, now: Instant) {
        let text = address_text(&device.address);
        let who = if device.name.is_empty() {
            text.clone()
        } else {
            format!("{} ({text})", device.name)
        };
        // A paired device that lost its side of the pairing asks this way too.
        let wants = if self.bonds().entry(&device.address).is_some() {
            "is paired and wants to pair anew"
        } else {
            "isn't paired and wants to connect"
        };
        let ask = self.config().settings.pairing.unknown == "ask";
        if ask && self.radio().unknown_device(serial, device, now) {
            info!("node {serial}: {who} {wants}; asking the owner");
            return;
        }
        info!("node {serial}: {who} {wants}; refused");
        self.send_to_node(
            serial,
            Message::UnknownAnswer {
                address: device.address,
                allow: false,
            },
        );
    }

    /// `POST /api/v1/scan`: starts looking on `nodes` (all that can, by
    /// default) for `seconds` (the setting, by default).
    ///
    /// # Errors
    /// [`Refused`] if no chosen node can look.
    pub fn start_scan(
        &self,
        nodes: Option<Vec<String>>,
        seconds: Option<u8>,
    ) -> Result<Value, Refused> {
        let seconds = seconds
            .unwrap_or(self.config().settings.pairing.scan_seconds)
            .clamp(1, 60);
        let able = self.pairing_nodes();
        // By default every node, but not another computer linked in as
        // one (a cluster's server or client): it never pairs, and isn't a
        // node to tell the owner about.
        let computers: Vec<String> = self
            .model()
            .nodes
            .iter()
            .filter(|n| n.link == Link::Computer)
            .map(|n| n.serial.clone())
            .collect();
        let wanted = nodes.unwrap_or_else(|| {
            self.outputs()
                .keys()
                .filter(|s| !computers.contains(*s) && !crate::computers::is_computer_id(s))
                .cloned()
                .collect()
        });
        let mut sent = Vec::new();
        let mut skipped = Vec::new();
        for node in wanted {
            if able.contains(&node) && self.send_to_node(&node, Message::ScanStart { seconds }) {
                sent.push(node);
            } else {
                let why = if self.outputs().contains_key(&node) {
                    NEEDS_FIRMWARE
                } else {
                    "The node isn't connected"
                };
                skipped.push(json!({ "node": node, "why": why }));
            }
        }
        if sent.is_empty() {
            let text = skipped
                .first()
                .and_then(|s: &Value| s["why"].as_str())
                .unwrap_or("No node is connected. Plug one in by USB or connect it over Wi-Fi")
                .to_owned();
            return Err(refused(409, text));
        }
        sent.sort();
        info!(
            "window: looking for devices on {} node(s) for {seconds} s",
            sent.len()
        );
        self.radio().scan_started(&sent, seconds, Instant::now());
        Ok(json!({ "scanning": true, "seconds": seconds, "nodes": sent, "skipped": skipped }))
    }

    /// This server's own search, pairing and asks, as its window shows them
    /// before other servers' are added.
    #[must_use]
    pub fn pairing_json(&self) -> Value {
        let offsets: BTreeMap<String, i8> = self
            .config()
            .nodes
            .iter()
            .map(|(s, n)| (s.clone(), n.signal_offset_db))
            .collect();
        let offset = |n: &str| offsets.get(n).copied().unwrap_or(0);
        let book = self.bonds();
        let json = self.radio().json(&book, &offset, Instant::now());
        json
    }

    /// `DELETE /api/v1/scan`: stops looking.
    pub fn stop_scan(&self) -> Value {
        let nodes = self.radio().scanning_nodes();
        for node in &nodes {
            self.send_to_node(node, Message::ScanStop);
        }
        json!({ "stopping": nodes.len() })
    }

    /// `DELETE /api/v1/scan/results`: stops looking and drops what was found.
    pub fn clear_scan(&self) -> Value {
        self.stop_scan();
        self.radio().clear_scan();
        self.state_changed();
        json!({ "cleared": true })
    }

    /// `POST /api/v1/pair`: pairs a device the scan found.
    ///
    /// # Errors
    /// [`Refused`] with the window's words.
    pub fn start_pair(&self, address: Address, node: Option<&str>) -> Result<Value, Refused> {
        // Out of the `if let`, or the radio would stay locked in it.
        let held = self.radio().take_held(None, Some(&address), Instant::now());
        if let Some((_, held, nodes)) = held {
            info!("window: the owner allowed {}", address_text(&address));
            self.approve(address, Some(held.can));
            self.state_changed();
            return Ok(json!({ "pairing": false, "node": nodes.first(), "allowed": true }));
        }
        let allowed = self.radio().allow_unknown(address, node, Instant::now())?;
        if let Some((node, sends)) = allowed {
            let mut reached = false;
            for (to, message) in sends {
                let sent = self.send_to_node(&to, message);
                reached |= sent && to == node;
            }
            if !reached {
                self.radio().gone(&node);
                return Err(refused(409, "The node has just gone; try again"));
            }
            info!(
                "window: the owner allowed {}; pairing it through node {node}",
                address_text(&address)
            );
            return Ok(json!({ "pairing": true, "node": node, "allowed": true }));
        }
        let able = self.pairing_nodes();
        let offsets = self.signal_offsets();
        let offset = |n: &str| offsets.get(n).copied().unwrap_or(0);
        let usable = |n: &str| able.iter().any(|a| a == n);
        let (node, message) =
            self.radio()
                .start_pair(address, node, &offset, &usable, Instant::now())?;
        if !self.send_to_node(&node, message) {
            self.radio().gone(&node);
            return Err(refused(409, "The node has just gone; try again"));
        }
        // The pairing node stops its own scan; the others stop too, so the
        // radio is quiet and the list holds still.
        let scanning = self.radio().scanning_nodes();
        for other in scanning {
            if other != node {
                self.send_to_node(&other, Message::ScanStop);
            }
        }
        info!(
            "window: pairing {} through node {node}",
            address_text(&address)
        );
        Ok(json!({ "pairing": true, "node": node }))
    }

    /// [`Self::start_pair`] of a device nobody looked at first (MQTT): once
    /// paired it is approved as a controller only. If it can type or point
    /// after all, the window asks. Never a yes to a question of the window's.
    ///
    /// # Errors
    /// [`Refused`] with the window's words.
    pub fn start_pair_controller(
        &self,
        address: Address,
        node: Option<&str>,
    ) -> Result<Value, Refused> {
        if self.radio().has_ask(None, Some(&address)) {
            return Err(waits_for_a_yes());
        }
        let started = self.start_pair(address, node)?;
        if let Some(job) = self.radio().pair.as_mut().filter(|j| j.address == address) {
            job.can = Some(0);
        }
        Ok(started)
    }

    /// `POST /api/v1/pair/input`: the owner's answer to a passkey prompt.
    ///
    /// # Errors
    /// [`Refused`] with the window's words.
    pub fn pair_input(&self, answer: &str, passkey: Option<u32>) -> Result<Value, Refused> {
        if answer == "refuse" {
            // An unknown device (§17); `passkey` carries the ask's id.
            let id = passkey.ok_or_else(|| refused(400, "refuse needs the device's id"))?;
            let held = self.radio().take_held(Some(id), None, Instant::now());
            if let Some((address, _, nodes)) = held {
                self.refuse_held(address, nodes);
                self.state_changed();
                return Ok(json!({ "refused": true }));
            }
            let sends = self.radio().refuse_unknown(id, Instant::now())?;
            for (to, message) in sends {
                if let Message::UnknownAnswer { address, .. } = &message {
                    info!(
                        "window: the owner refused {} (node {to})",
                        address_text(address)
                    );
                }
                self.send_to_node(&to, message);
            }
            return Ok(json!({ "refused": true }));
        }
        let (node, message) = self.radio().pair_input(answer, passkey, Instant::now())?;
        if !self.send_to_node(&node, message) {
            return Err(refused(409, "The node has just gone"));
        }
        Ok(json!({ "sent": true }))
    }

    /// `DELETE /api/v1/pair`: clears a finished pairing, or rejects one
    /// waiting on a prompt.
    ///
    /// # Errors
    /// [`Refused`] for one that can't be stopped now.
    pub fn dismiss_pair(&self) -> Result<Value, Refused> {
        let reject = self.radio().dismiss_pair(Instant::now())?;
        if let Some((node, message)) = reject {
            self.send_to_node(&node, message);
            return Ok(json!({ "rejected": true }));
        }
        Ok(json!({ "cleared": true }))
    }

    /// [`Self::forget_device`] for the device at `address` and the other half
    /// of its Joy-Con pair.
    pub fn forget_whole(&self, address: Address, completely: bool) -> Value {
        let text = address_text(&address);
        let mates = self.whole_pair(&text).into_iter().filter(|a| *a != text);
        for mate in mates.filter_map(|a| crate::hex::address(&a)) {
            self.forget_device(mate, completely);
        }
        self.forget_device(address, completely)
    }

    /// `POST /api/v1/devices/<address>/forget`: drops the device's bond from
    /// the master copy and every node (now, or when each next connects), and
    /// its settings.
    pub fn forget_device(&self, address: Address, completely: bool) -> Value {
        let text = address_text(&address);
        let (now, later) = {
            let mut book = self.bonds();
            let (outcome, later) = book.forget(address);
            let now = outcome.sends.len();
            self.apply_bonds(&book, outcome);
            self.radio().forgotten(&address);
            (now, later)
        };
        self.disapprove(&address);
        {
            let own_name = {
                let model = self.model();
                let device = model.devices.iter().find(|d| d.address == text);
                device
                    .map(|d| d.name.clone())
                    .filter(|n| !n.is_empty() && *n != text)
                    .or_else(|| model.remembered.get(&text).cloned())
            };
            // Left as they were if they can't be saved, and logged: the
            // pairing is gone either way.
            let _ = self.edit_settings(|c| {
                c.forget_device(&text, completely, own_name.as_deref());
                Ok(())
            });
        }
        if completely {
            self.forget_device_name(&text);
        }
        let how = if completely {
            "completely"
        } else {
            "(its settings kept for if it's paired again)"
        };
        info!("window: forgot {text} {how}: told {now} node(s) now, {later} when they connect");
        self.state_changed();
        // Still connected: its link goes too, or it plays on, unpaired.
        self.drop_forgotten(&address);
        json!({ "forgotten": true, "nodes_now": now, "nodes_later": later })
    }

    /// A device paired again: the settings kept when it was forgotten come
    /// back.
    fn restore_after_pairing(&self, address: &Address) {
        let text = address_text(address);
        let edited = self.edit_settings(|c| Ok(c.restore_device(&text)));
        if edited.is_ok_and(|e| e.value) {
            info!("window: {text} paired again: its settings are back");
        }
    }

    /// The settings kept for forgotten devices: removed for `address`.
    /// Returns whether there were any.
    pub fn drop_forgotten_settings(&self, address: &str) -> bool {
        let edited = self.edit_settings(|c| Ok(c.forgotten.remove(address).is_some()));
        let removed = edited.is_ok_and(|e| e.value);
        if removed {
            self.forget_device_name(address);
            info!("window: kept settings of forgotten {address} removed");
        }
        removed
    }

    /// Each node's signal correction, dB.
    pub(super) fn signal_offsets(&self) -> BTreeMap<String, i8> {
        self.config()
            .nodes
            .iter()
            .map(|(serial, n)| (serial.clone(), n.signal_offset_db))
            .collect()
    }

    /// Whether `serial` is a node this service knows: connected now, found
    /// since it started, or with settings of its own.
    fn knows_node(&self, serial: &str) -> bool {
        // One lock at a time.
        let connected = self.outputs().contains_key(serial);
        let found = connected || self.model().nodes.iter().any(|n| n.serial == serial);
        found
            || self.config().nodes.contains_key(serial)
            // One that is off now, and was last on another server.
            || self.computers().remote_status().iter().any(|(_, _, status)| {
                let nodes = status["nodes"].as_array();
                nodes.is_some_and(|nodes| nodes.iter().any(|n| n["serial"] == serial))
            })
    }

    /// `POST /api/v1/nodes/<serial>/settings`. The room name and signal
    /// correction are saved only once the node's own settings in the same
    /// change have gone to it.
    ///
    /// # Errors
    /// [`Refused`] if the node isn't known (404), a value is out of range,
    /// or the node can't take a setting meant for it; nothing changes then.
    pub fn change_node(&self, serial: &str, change: &NodeChange) -> Result<Value, Refused> {
        if let Some(Some(name)) = &change.name {
            if name.chars().count() > 64 || name.chars().any(char::is_control) {
                return Err(refused(400, "A room name is at most 64 characters"));
            }
        }
        if change
            .signal_offset_db
            .is_some_and(|v| !(-20..=20).contains(&v))
        {
            return Err(refused(400, "Signal correction is -20 to 20 dB"));
        }
        if change.max_devices.is_some_and(|v| !(1..=8).contains(&v)) {
            return Err(refused(400, "Most devices at once is 1 to 8"));
        }
        if change
            .tx_power_dbm
            .is_some_and(|v| !(-30..=20).contains(&v))
        {
            return Err(refused(400, "Transmit power is -30 to 20 dBm"));
        }
        if let Some(fitted) = &change.light_fitted {
            fitted.check().map_err(|why| refused(400, why))?;
        }
        if change
            .light_level
            .is_some_and(|v| !super::fitted_light::level_ok(v))
        {
            return Err(refused(400, "Brightness is 5 to 100 %"));
        }
        if change
            .rest_after_s
            .is_some_and(|v| v != 0 && !(5..=3600).contains(&v))
        {
            return Err(refused(
                400,
                "Bluetooth goes off after 5 to 3600 seconds, or 0 for never",
            ));
        }
        let port = match change.usb_port.as_deref() {
            None => None,
            Some("computer") => Some(usb_port::COMPUTER),
            Some("console") => Some(usb_port::CONSOLE),
            Some(_) => return Err(refused(400, "The USB port is for a computer or a console")),
        };
        if !self.knows_node(serial) {
            return Err(refused(404, "There's no such node"));
        }
        if port == Some(usb_port::CONSOLE) && !self.model().node_on_wifi(serial) {
            return Err(refused(
                409,
                "Set up this node's Wi-Fi first: on a console that's the only way to it",
            ));
        }
        let mut send = Vec::new();
        if let Some(port) = port {
            send.push(NodeSetting::byte(setting::USB_PORT, port));
        }
        if let Some(v) = change.max_devices {
            send.push(NodeSetting::byte(setting::MAX_DEVICES, v));
        }
        if let Some(v) = &change.status_light {
            send.push(NodeSetting::byte(setting::STATUS_LIGHT, light_value(v)?));
            if v.value() == Some(light::QUIET) && !self.quiet_light(serial) {
                return Err(refused(
                    409,
                    "Quiet needs node firmware 0.11.18 — update it from the Firmware page",
                ));
            }
        }
        if let Some(v) = change.tx_power_dbm {
            send.push(NodeSetting::byte(setting::TX_POWER, v.to_le_bytes()[0]));
        }
        if let Some(v) = change.status_page {
            send.push(NodeSetting::byte(setting::STATUS_PAGE, u8::from(v)));
        }
        if let Some(fitted) = &change.light_fitted {
            send.push(NodeSetting {
                key: setting::LIGHT_FITTED,
                value: fitted.to_bytes().to_vec(),
            });
        }
        if let Some(v) = change.light_level {
            send.push(NodeSetting::byte(setting::LIGHT_LEVEL, v));
        }
        if let Some(v) = change.rest_after_s {
            send.push(NodeSetting {
                key: setting::REST_AFTER,
                value: v.to_le_bytes().to_vec(),
            });
        }
        if let Some(Some(home)) = &change.home {
            // A node on USB always stays with the PC it's plugged into
            // (owner, 2026-12-17): no home server for it.
            let on_usb = self
                .model()
                .nodes
                .iter()
                .any(|n| n.serial == serial && n.plugged_in && n.link == Link::Usb);
            if on_usb {
                return Err(refused(
                    409,
                    "A node on USB stays with the PC it's plugged into; a home server is only for Wi-Fi",
                ));
            }
            let known = self
                .computers()
                .members()
                .get(home)
                .is_some_and(|m| !m.removed);
            if !known {
                return Err(refused(409, "That server isn't in the cluster"));
            }
        }
        if let Some(Some(room)) = &change.room {
            if !self.config().rooms.contains_key(room) {
                return Err(refused(404, "There's no such room"));
            }
        }
        if let Some(preset) = &change.console_preset {
            if !self.config().has_console_preset(preset) {
                return Err(refused(404, "There's no such console preset"));
            }
        }
        if let Some(own) = &change.console_own {
            let mut tried = self.config().clone();
            if let Some(preset) = &change.console_preset {
                tried.set_node_console(serial, preset);
            }
            tried
                .patch_console_own(serial, own.as_ref())
                .map_err(|e| refused(400, e.to_string()))?;
        }
        if let Some(Some(wake)) = &change.console_wake {
            if wake.call().is_none() {
                return Err(refused(
                    400,
                    "That isn't a Switch 2 controller and its Switch",
                ));
            }
        }
        let restart = change.tx_power_dbm.is_some();
        if !send.is_empty() {
            self.node_can_take(serial, &send)?;
            if !self.send_to_node(serial, Message::NodeSettings(send)) {
                return Err(refused(409, "The node has just gone"));
            }
        }
        if change.name.is_some()
            || change.signal_offset_db.is_some()
            || change.home.is_some()
            || change.room.is_some()
            || change.console_preset.is_some()
            || change.console_own.is_some()
            || change.console_wake.is_some()
        {
            self.edit_settings(|c| {
                if let Some(name) = &change.name {
                    c.set_node_name(serial, name.as_deref());
                }
                if let Some(offset) = change.signal_offset_db {
                    c.set_node_signal_offset(serial, offset);
                }
                if let Some(home) = &change.home {
                    c.set_node_home(serial, home.as_deref());
                }
                if let Some(room) = &change.room {
                    c.set_node_room(serial, room.as_deref());
                }
                if let Some(preset) = &change.console_preset {
                    c.set_node_console(serial, preset);
                }
                if let Some(own) = &change.console_own {
                    c.patch_console_own(serial, own.as_ref())?;
                }
                match &change.console_wake {
                    Some(Some(wake)) => {
                        c.console_wake.insert(serial.to_owned(), wake.clone());
                    }
                    Some(None) => {
                        c.console_wake.remove(serial);
                    }
                    None => {}
                }
                Ok(())
            })?;
        }
        if change.name.is_some() {
            self.room_name_listed(serial);
        }
        info!("window: node {serial}: settings changed");
        Ok(json!({ "applies": if restart { "restart" } else { "now" } }))
    }

    /// Checks a node is connected and lists every setting in `send` (or,
    /// for actions, has sent its settings at all).
    /// Whether a node's firmware has the Quiet status light.
    fn quiet_light(&self, serial: &str) -> bool {
        self.model()
            .nodes
            .iter()
            .find(|n| n.serial == serial)
            .and_then(|n| n.firmware)
            .is_some_and(|f| f >= QUIET_LIGHT_FIRMWARE)
    }

    fn node_can_take(&self, serial: &str, send: &[NodeSetting]) -> Result<(), Refused> {
        if !self.outputs().contains_key(serial) {
            return Err(refused(409, "The node isn't connected"));
        }
        let Some(keys) = self.radio().setting_keys(serial) else {
            return Err(refused(409, NEEDS_FIRMWARE));
        };
        if send.iter().any(|s| s.key < 0x80 && !keys.contains(&s.key)) {
            return Err(refused(409, "This node doesn't have that setting"));
        }
        Ok(())
    }

    /// `POST /api/v1/nodes/<serial>/identify` and `/restart`.
    ///
    /// # Errors
    /// [`Refused`] if the node isn't connected or can't.
    pub fn node_action(
        &self,
        serial: &str,
        action: u8,
        seconds: Option<u8>,
    ) -> Result<Value, Refused> {
        let value = if action == setting::IDENTIFY {
            vec![seconds.unwrap_or(10).clamp(1, MAX_IDENTIFY_S)]
        } else {
            Vec::new()
        };
        let send = vec![NodeSetting { key: action, value }];
        self.node_can_take(serial, &send)?;
        if !self.send_to_node(serial, Message::NodeSettings(send)) {
            return Err(refused(409, "The node has just gone"));
        }
        let what = if action == setting::IDENTIFY {
            "blink"
        } else {
            "restart"
        };
        info!("window: asked node {serial} to {what}");
        Ok(json!({ "sent": true }))
    }

    /// Adds pairing, bonds and node settings to the state: `pairing`, each
    /// node's `settings`, `signal_offset_db` and `pairing` support, each
    /// device's `paired` (on N of M nodes), devices known only from their
    /// bond, and hides forgotten devices that aren't connected.
    pub fn decorate_state(&self, state: &mut Value, config: &Config, files: &Files, now: Instant) {
        // A changed `pairing` setting reaches the nodes here (the window is
        // open while it changes) or when each next lists its settings.
        let wanted = wanted_pairing_settings(&config.settings.pairing);
        let connected: Vec<String> = self.outputs().keys().cloned().collect();
        for serial in &connected {
            self.pairing_settings_listed(serial, &wanted);
        }
        self.decorate_identity(state);
        self.decorate_rooms(state, config);
        Self::decorate_signing(state, files);
        Self::decorate_boards(state, files);
        self.decorate_serial(state, files);
        let offsets: BTreeMap<String, i8> = config
            .nodes
            .iter()
            .map(|(s, n)| (s.clone(), n.signal_offset_db))
            .collect();
        let offset = |n: &str| offsets.get(n).copied().unwrap_or(0);
        let firmware: BTreeMap<String, Option<[u8; 3]>> = {
            let model = self.model();
            model
                .nodes
                .iter()
                .map(|n| (n.serial.clone(), n.firmware))
                .collect()
        };
        let book = self.bonds();
        {
            let radio = self.radio();
            state["pairing"] = radio.json(&book, &offset, now);
            if let Some(nodes) = state["nodes"].as_array_mut() {
                for node in nodes {
                    let serial = node["serial"].as_str().unwrap_or_default().to_owned();
                    let fw = firmware.get(&serial).copied().flatten();
                    let settings = radio.settings_json(&serial, fw);
                    if let Some(max) = settings["max_devices"].as_u64() {
                        node["max_devices"] = json!(max);
                    }
                    node["settings"] = settings;
                    node["signal_offset_db"] = json!(offset(&serial));
                    node["home"] = json!(config.nodes.get(&serial).and_then(|n| n.home.clone()));
                    node["pairing"] = json!(match radio.pairing_supported(&serial) {
                        Some(s) => Some(s),
                        None => fw.map(|f| f >= PAIRING_FIRMWARE),
                    });
                }
            }
        }
        let total = book.nodes().len();
        let devices = state["devices"].as_array_mut();
        let Some(devices) = devices else {
            return;
        };
        devices.retain(|d| {
            let connected = d["connected"].as_bool().unwrap_or(false);
            let forgotten = d["address"]
                .as_str()
                .and_then(hex::address)
                .is_some_and(|a| book.forgetting(&a));
            connected || !forgotten
        });
        for device in devices.iter_mut() {
            let entry = device["address"]
                .as_str()
                .and_then(hex::address)
                .and_then(|a| book.entry(&a));
            device["paired"] =
                entry.map_or(Value::Null, |e| json!({ "on": e.on.len(), "of": total }));
        }
        let listed: Vec<String> = devices
            .iter()
            .filter_map(|d| d["address"].as_str().map(str::to_owned))
            .collect();
        for (address, entry) in book.entries() {
            let text = address_text(address);
            if listed.contains(&text) {
                continue;
            }
            let mut device = self.model().device_json_by_address(&text, config, now);
            if !entry.name.is_empty() {
                device["name"] = json!(entry.name);
                if config
                    .devices
                    .get(&text)
                    .and_then(|s| s.name.clone())
                    .is_none()
                {
                    device["label"] = json!(entry.name);
                }
            }
            device["transport"] = json!(transport_text(entry.record.transport()));
            device["paired"] = json!({ "on": entry.on.len(), "of": total });
            devices.push(device);
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::tunnel::message::{BondRecord, DevConnected};
    use crate::web::logs::LogRing;
    use std::sync::{mpsc, Arc};
    use std::thread;

    const PAD: Address = [0x98, 0xB6, 0xE9, 0x01, 0x02, 0x7C];

    fn heard(rssi: i8, flags: u8, name: &str) -> ScanResult {
        ScanResult {
            transport: Transport::Classic,
            address_type: 0,
            address: PAD,
            rssi,
            class_of_device: 0x00_2508,
            appearance: 0,
            flags,
            name: name.into(),
        }
    }

    #[test]
    fn kinds_come_from_class_appearance_or_name() {
        assert_eq!(device_kind(0x00_2508, 0, ""), "gamepad"); // Joy-Con
        assert_eq!(device_kind(0x00_2540, 0, ""), "keyboard");
        assert_eq!(device_kind(0x00_2580, 0, ""), "mouse");
        assert_eq!(device_kind(0x24_0404, 0, ""), "audio");
        assert_eq!(device_kind(0, 0x03C4, ""), "gamepad");
        assert_eq!(device_kind(0, 0x03C1, ""), "keyboard");
        assert_eq!(device_kind(0, 0x03C2, ""), "mouse");
        assert_eq!(device_kind(0, 0, "Xbox Wireless Controller"), "gamepad");
        assert_eq!(device_kind(0, 0, "Toothbrush"), "other");
    }

    #[test]
    fn results_merge_per_address_and_the_best_node_pairs() {
        let mut radio = Radio::default();
        let now = Instant::now();
        let nodes = vec!["A".to_owned(), "B".to_owned()];
        assert!(
            radio.scan_result("A", &heard(-50, 2, ""), now).is_none(),
            "no scan"
        );
        radio.scan_started(&nodes, 20, now);
        assert!(radio.scanning(now));
        assert_eq!(radio.scan_result("A", &heard(-70, 2, ""), now), None);
        assert_eq!(
            radio
                .scan_result("B", &heard(-60, 3, "Joy-Con (R)"), now)
                .as_deref(),
            Some("Joy-Con (R)")
        );
        let book = BondBook::default();
        let none = |_: &str| 0;
        let json = radio.json(&book, &none, now);
        let result = &json["scan"]["results"][0];
        assert_eq!(result["address"], "98:B6:E9:01:02:7C");
        assert_eq!(result["kind"], "gamepad");
        assert_eq!(result["controller"], true);
        assert_eq!(result["pairing_mode"], true);
        assert_eq!(result["best"], "B");
        assert_eq!(result["signals"].as_array().unwrap().len(), 2);
        assert_eq!(result["signals"][1]["paired_here"], true);

        // A correction of +15 dB on A makes A the better one.
        let a_up = |n: &str| if n == "A" { 15 } else { 0 };
        let all = |_: &str| true;
        let (node, message) = radio.start_pair(PAD, None, &a_up, &all, now).unwrap();
        assert_eq!(node, "A");
        assert_eq!(
            message,
            Message::Pair {
                transport: Transport::Classic,
                address_type: 0,
                address: PAD
            }
        );
        assert!(radio.pairing(now));
        assert_eq!(
            radio
                .start_pair(PAD, None, &none, &all, now)
                .unwrap_err()
                .status,
            409
        );

        radio.scan_done("A", 1);
        radio.scan_done("B", 0);
        assert!(!radio.scanning(now));
    }

    #[test]
    fn a_switch2_pairing_starts_over_when_the_controller_switches_off() {
        let start = Instant::now();
        let all = |_: &str| true;
        let pairing = |name: &str| {
            let mut radio = Radio::default();
            radio.scan_started(&["A".to_owned()], 20, start);
            radio.scan_result("A", &heard(-50, 2, name), start);
            let sent = radio.start_pair(PAD, None, &|_| 0, &all, start).unwrap();
            (radio, sent)
        };
        let (mut radio, sent) = pairing("Joy-Con 2 (R)");
        assert!(!radio.pair_again("A", &PAD, PAIR_BUSY, start));
        assert!(radio.pair_again("A", &PAD, 1, start));
        assert!(radio.pairing(start), "not failed");
        assert_eq!(radio.pair_repeat(start), None, "a moment later");
        let next = start + PAIR_AGAIN_AFTER;
        assert_eq!(radio.pair_repeat(next), Some(sent));
        assert_eq!(radio.pair_repeat(next), None, "once");
        // Cancelled between two tries: over, though the node has nothing to end.
        assert!(radio.pair_again("A", &PAD, 3, next));
        radio.pair_input("reject", None, next).unwrap();
        assert!(!radio.pairing(next));
        assert_eq!(radio.pair_repeat(next + PAIR_AGAIN_AFTER), None);

        let (mut radio, _) = pairing("Joy-Con 2 (R)");
        assert!(!radio.pair_again("A", &PAD, 1, start + PAIR_AGAIN_FOR));
        assert!(!radio.pair_again("A", &PAD, 6, start), "cancelled");
        let (mut radio, _) = pairing("Joy-Con (R)");
        assert!(
            !radio.pair_again("A", &PAD, 1, start),
            "others fail as before"
        );

        // Paired, but nothing said about storing the nodes: not waited for.
        let (mut radio, _) = pairing("Joy-Con 2 (R)");
        radio.pair_result("A", &PAD, 0, start);
        let told = |radio: &Radio, at| {
            radio.json(&BondBook::default(), &|_| 0, at)["pair"]["remembers"].clone()
        };
        assert_eq!(told(&radio, start), Value::Null);
        let late = start + HOST_STORED_WITHIN + Duration::from_secs(1);
        assert_eq!(told(&radio, late), false);
        radio.host_ended(&PAD, true);
        assert_eq!(told(&radio, late), true);
    }

    #[test]
    fn a_pairing_shows_its_steps_prompt_and_result() {
        let mut radio = Radio::default();
        let now = Instant::now();
        radio.scan_started(&["A".to_owned()], 20, now);
        radio.scan_result("A", &heard(-50, 2, "Keyboard K3"), now);
        let none = |_: &str| 0;
        let only_b = |n: &str| n == "B";
        assert!(
            radio
                .start_pair(PAD, Some("A"), &none, &only_b, now)
                .is_err(),
            "A can't"
        );
        assert!(
            radio
                .start_pair([0; 6], None, &none, &|_| true, now)
                .is_err(),
            "not found"
        );
        radio
            .start_pair(PAD, Some("A"), &none, &|_| true, now)
            .unwrap();
        assert!(
            radio.pair_input("accept", None, now).is_err(),
            "no prompt yet"
        );

        radio.pair_progress("A", &PAD, 2);
        radio.pair_prompt("A", &PAD, 3, 0, now);
        let book = BondBook::default();
        let json = radio.json(&book, &none, now);
        assert_eq!(json["pair"]["step"], 2);
        assert_eq!(
            json["pair"]["prompt"],
            json!({"kind": "enter", "passkey": null})
        );
        assert_eq!(
            radio.pair_input("accept", None, now).unwrap_err().status,
            400
        );
        assert_eq!(
            radio
                .pair_input("passkey", Some(1_000_000), now)
                .unwrap_err()
                .status,
            400
        );
        let (node, input) = radio.pair_input("passkey", Some(123_456), now).unwrap();
        assert_eq!(node, "A");
        assert_eq!(
            input,
            Message::PairInput {
                address: PAD,
                kind: 3,
                passkey: 123_456
            }
        );
        radio.pair_prompt("A", &PAD, 2, 654_321, now);
        let json = radio.json(&book, &none, now);
        assert_eq!(
            json["pair"]["prompt"],
            json!({"kind": "confirm", "passkey": 654_321})
        );
        assert_eq!(
            radio.dismiss_pair(now).unwrap().unwrap().1,
            Message::PairInput {
                address: PAD,
                kind: 2,
                passkey: 0
            }
        );
        assert_eq!(
            radio.dismiss_pair(now).unwrap().unwrap().1,
            Message::PairInput {
                address: PAD,
                kind: 2,
                passkey: 0
            },
            "cancel at any time"
        );

        radio.pair_result("B", &PAD, 0, now); // another node: ignored
        assert!(radio.pairing(now));
        assert_eq!(
            radio.pair_result("A", &PAD, 0, now).as_deref(),
            Some("Keyboard K3")
        );
        let json = radio.json(&book, &none, now);
        assert_eq!(json["pair"]["result"], "paired");
        assert_eq!(
            json["pair"]["kind"], "gamepad",
            "its class of device wins over the name"
        );
        assert!(!radio.pairing(now));
        assert_eq!(radio.dismiss_pair(now).unwrap(), None);
        assert_eq!(radio.json(&book, &none, now)["pair"], Value::Null);
    }

    #[test]
    fn a_node_going_away_ends_its_scan_and_pairing() {
        let mut radio = Radio::default();
        let now = Instant::now();
        radio.scan_started(&["A".to_owned()], 20, now);
        radio.scan_result("A", &heard(-50, 2, ""), now);
        radio.start_pair(PAD, None, &|_| 0, &|_| true, now).unwrap();
        radio.gone("A");
        let json = radio.json(&BondBook::default(), &|_| 0, now);
        assert_eq!(json["pair"]["result"], "node_gone");
        assert_eq!(json["scan"]["nodes"][0]["state"], "gone");
        assert_eq!(json["scan"]["running"], false);
    }

    #[test]
    fn what_a_scan_found_goes_a_while_after_it() {
        let mut radio = Radio::default();
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        assert!(!radio.expire_scan(t0), "nothing to drop");
        radio.scan_started(&["A".to_owned()], 20, t0);
        radio.scan_result("A", &heard(-50, 2, ""), t0);
        assert!(!radio.expire_scan(at(10)), "still looking");
        radio.scan_done("A", 0);
        assert!(!radio.expire_scan(at(20)));
        // A pairing from it, however long ago it was heard: kept for its
        // length, then as long again.
        radio
            .start_pair(PAD, None, &|_| 0, &|_| true, at(70))
            .unwrap();
        assert!(!radio.expire_scan(at(100)), "being paired");
        radio.pair_result("A", &PAD, 1, Instant::now());
        assert!(!radio.expire_scan(at(110)));
        assert!(!radio.expire_scan(at(169)), "kept to try again");
        assert!(radio.expire_scan(at(170)));
        let json = radio.json(&BondBook::default(), &|_| 0, at(170));
        assert_eq!(json["scan"], Value::Null);

        radio.scan_started(&["A".to_owned()], 20, at(300));
        radio.scan_result("A", &heard(-50, 2, ""), at(300));
        radio.clear_scan();
        // One heard as the node stops isn't listed again.
        assert!(radio
            .scan_result("A", &heard(-50, 2, "Pad"), at(301))
            .is_none());
        let json = radio.json(&BondBook::default(), &|_| 0, at(301));
        assert_eq!(json["scan"], Value::Null);
    }

    #[test]
    fn node_settings_show_only_what_the_node_lists() {
        let mut radio = Radio::default();
        assert_eq!(radio.settings_json("A", None)["supported"], Value::Null);
        radio.hello("A", [0, 9, 5]);
        assert_eq!(
            radio.settings_json("A", Some([0, 9, 5]))["supported"],
            false
        );
        radio.hello("A", [0, 10, 0]);
        assert_eq!(
            radio.settings_json("A", Some([0, 10, 0]))["supported"],
            Value::Null
        );
        radio.node_settings(
            "A",
            vec![
                NodeSetting::byte(setting::MAX_DEVICES, 4),
                NodeSetting::byte(setting::STATUS_LIGHT, 0),
            ],
        );
        let json = radio.settings_json("A", Some([0, 10, 0]));
        assert_eq!(json["supported"], true);
        assert_eq!(json["max_devices"], 4);
        assert_eq!(json["status_light"], "off");
        assert_eq!(json["quiet_light"], false, "0.10 has no Quiet");
        radio.node_settings("A", vec![NodeSetting::byte(setting::STATUS_LIGHT, 2)]);
        let json = radio.settings_json("A", Some(QUIET_LIGHT_FIRMWARE));
        assert_eq!(
            (&json["status_light"], &json["quiet_light"]),
            (&json!("quiet"), &json!(true))
        );
        radio.node_settings(
            "A",
            vec![
                NodeSetting::byte(setting::MAX_DEVICES, 4),
                NodeSetting::byte(setting::STATUS_LIGHT, 0),
            ],
        );
        assert_eq!(json["tx_power_dbm"], Value::Null, "not listed");
        assert_eq!(radio.setting_keys("A"), Some(vec![1, 2]));
        radio.node_settings("A", vec![NodeSetting::byte(setting::TX_POWER, 0xFC)]);
        assert_eq!(radio.settings_json("A", None)["tx_power_dbm"], -4);
        assert_eq!(radio.settings_json("A", None)["light_fitted"], Value::Null);
        radio.node_settings(
            "A",
            vec![
                NodeSetting {
                    key: setting::LIGHT_FITTED,
                    value: vec![3, 16, 0xFF, 0xFF, 2],
                },
                NodeSetting::byte(setting::LIGHT_LEVEL, 60),
                NodeSetting {
                    key: setting::REST_AFTER,
                    value: vec![0x2C, 0x01],
                },
            ],
        );
        let json = radio.settings_json("A", None);
        assert_eq!(
            json["light_fitted"],
            json!({"kind": "ws2812", "pins": [16], "inverted": false, "rgb_order": true})
        );
        assert_eq!(json["light_level"], 60);
        assert_eq!(json["rest_after_s"], 300);
        radio.refused("A", kind::NODE_SETTINGS);
        assert_eq!(
            radio.settings_json("A", Some([0, 10, 0]))["supported"],
            false
        );
        radio.refused("A", kind::SCAN_START);
        assert_eq!(radio.pairing_supported("A"), Some(false));
    }

    fn unknown(name: &str) -> UnknownDevice {
        UnknownDevice {
            transport: Transport::Classic,
            address_type: 0,
            address: PAD,
            class_of_device: 0x0000_2508,
            appearance: 0,
            seconds: 20,
            name: name.into(),
        }
    }

    #[test]
    fn unknown_devices_are_shown_until_the_nodes_stop_waiting() {
        let mut radio = Radio::default();
        let now = Instant::now();
        assert!(radio.unknown_device("A", &unknown(""), now));
        // The same device at another node, with its name: one entry.
        assert!(radio.unknown_device(
            "B",
            &unknown("Pro Controller"),
            now + Duration::from_secs(5)
        ));
        let asks = radio.asks_json(now + Duration::from_secs(6));
        assert_eq!(asks.as_array().unwrap().len(), 1);
        assert_eq!(asks[0]["name"], "Pro Controller");
        assert_eq!(asks[0]["kind"], "gamepad");
        assert_eq!(asks[0]["nodes"], json!(["A", "B"]));
        assert_eq!(asks[0]["seconds_left"], 19);
        // A's wait is over; B's isn't.
        let asks = radio.asks_json(now + Duration::from_secs(21));
        assert_eq!(asks[0]["nodes"], json!(["B"]));
        assert_eq!(radio.asks_json(now + Duration::from_secs(26)), json!([]));
        // A node going away takes its waits with it.
        radio.gone("B");
        assert_eq!(radio.asks_json(now)[0]["nodes"], json!(["A"]));
        radio.gone("A");
        assert_eq!(radio.asks_json(now), json!([]));
        // Nodes can't keep one on screen for long.
        let mut long = unknown("");
        long.seconds = 255;
        assert!(radio.unknown_device("A", &long, now));
        assert_eq!(radio.asks_json(now)[0]["seconds_left"], 60);
    }

    #[test]
    fn allowing_an_unknown_device_pairs_it_through_one_node() {
        let mut radio = Radio::default();
        let now = Instant::now();
        // Nobody asks about it: an ordinary pairing.
        assert_eq!(radio.allow_unknown(PAD, None, now).unwrap(), None);
        radio.unknown_device("A", &unknown("Pad"), now);
        radio.unknown_device("B", &unknown("Pad"), now + Duration::from_secs(1));
        assert_eq!(
            radio
                .allow_unknown(PAD, Some("C"), now + Duration::from_secs(2))
                .unwrap_err()
                .status,
            409
        );
        // The node that asked last pairs it; the other is told no.
        let (node, sends) = radio
            .allow_unknown(PAD, None, now + Duration::from_secs(2))
            .unwrap()
            .unwrap();
        assert_eq!(node, "B");
        assert_eq!(
            sends,
            vec![
                (
                    "A".to_owned(),
                    Message::UnknownAnswer {
                        address: PAD,
                        allow: false
                    }
                ),
                (
                    "B".to_owned(),
                    Message::UnknownAnswer {
                        address: PAD,
                        allow: true
                    }
                ),
            ]
        );
        assert_eq!(radio.asks_json(now), json!([]));
        // It shows as a pairing, which the node's PAIR_RESULT ends.
        assert!(radio.pairing(now + Duration::from_secs(2)));
        assert_eq!(radio.pair_result("B", &PAD, 0, now), Some("Pad".to_owned()));
        // A second device while one pairs waits its turn.
        radio.unknown_device("A", &unknown("Pad"), now);
        radio.pair = None;
        radio.unknown_device("A", &unknown("Pad"), now);
        assert!(radio.allow_unknown(PAD, Some("A"), now).unwrap().is_some());
        let mut other = unknown("Other");
        other.address = [1, 2, 3, 4, 5, 6];
        radio.unknown_device("A", &other, now);
        assert_eq!(
            radio
                .allow_unknown(other.address, None, now)
                .unwrap_err()
                .status,
            409
        );
    }

    #[test]
    fn refusing_an_unknown_device_tells_every_node_waiting() {
        let mut radio = Radio::default();
        let now = Instant::now();
        radio.unknown_device("A", &unknown(""), now);
        radio.unknown_device("B", &unknown(""), now);
        let id = radio.asks_json(now)[0]["id"].as_u64().unwrap();
        let id = u32::try_from(id).unwrap();
        assert_eq!(radio.refuse_unknown(id + 1, now).unwrap_err().status, 409);
        let sends = radio.refuse_unknown(id, now).unwrap();
        assert_eq!(sends.len(), 2);
        assert!(sends
            .iter()
            .all(|(_, m)| matches!(m, Message::UnknownAnswer { allow: false, .. })));
        assert_eq!(radio.asks_json(now), json!([]));
        assert!(!radio.pairing(now));
        // Gone, or timed out: nothing to refuse.
        assert_eq!(radio.refuse_unknown(id, now).unwrap_err().status, 409);
    }

    #[test]
    fn pairing_settings_go_only_to_nodes_that_list_them() {
        let mut radio = Radio::default();
        let mut pairing = Pairing::default();
        let wanted = wanted_pairing_settings(&pairing);
        assert_eq!(
            wanted,
            vec![
                NodeSetting::byte(setting::BOOTSEL_PAIRING, 1),
                NodeSetting::byte(setting::UNKNOWN_DEVICES, 0),
            ]
        );
        // A node before 0.11.10 doesn't list them: nothing sent.
        radio.node_settings("A", vec![NodeSetting::byte(setting::MAX_DEVICES, 8)]);
        assert_eq!(radio.pairing_settings_for("A", &wanted), None);
        assert_eq!(radio.pairing_settings_for("Z", &wanted), None);
        // One that does gets what differs, once.
        radio.node_settings(
            "B",
            vec![
                NodeSetting::byte(setting::BOOTSEL_PAIRING, 1),
                NodeSetting::byte(setting::UNKNOWN_DEVICES, 0),
            ],
        );
        assert_eq!(radio.pairing_settings_for("B", &wanted), None);
        pairing.unknown = "ask".into();
        pairing.bootsel_pairing = false;
        let wanted = wanted_pairing_settings(&pairing);
        assert_eq!(
            radio.pairing_settings_for("B", &wanted),
            Some(Message::NodeSettings(wanted.clone()))
        );
        assert_eq!(
            radio.pairing_settings_for("B", &wanted),
            None,
            "sent already"
        );
        radio.node_settings("B", wanted.clone());
        assert_eq!(radio.pairing_settings_for("B", &wanted), None, "in line");
        // Changed back: sent again.
        let back = wanted_pairing_settings(&Pairing::default());
        assert_eq!(
            radio.pairing_settings_for("B", &back),
            Some(Message::NodeSettings(back.clone()))
        );
    }

    #[test]
    fn room_names_go_only_to_nodes_that_list_them() {
        let mut radio = Radio::default();
        let hall = NodeSetting::room_name("Hall");
        // Before 0.11.15 the key isn't listed: nothing is sent, no error.
        radio.node_settings("OLD", vec![NodeSetting::byte(setting::MAX_DEVICES, 8)]);
        assert_eq!(radio.one_setting_for("OLD", &hall), None);
        assert_eq!(radio.one_setting_for("NEVER", &hall), None);
        // A node that lists it gets the name once, until it lists it back.
        radio.node_settings(
            "A",
            vec![
                NodeSetting::byte(setting::STATUS_PAGE, 1),
                NodeSetting::room_name(""),
            ],
        );
        let sent = Some(Message::NodeSettings(vec![hall.clone()]));
        assert_eq!(radio.one_setting_for("A", &hall), sent);
        assert_eq!(radio.one_setting_for("A", &hall), None, "sent already");
        radio.node_settings("A", vec![hall.clone()]);
        assert_eq!(radio.one_setting_for("A", &hall), None, "in line");
        // Renamed: the new name goes.
        let den = NodeSetting::room_name("Den");
        assert_eq!(
            radio.one_setting_for("A", &den),
            Some(Message::NodeSettings(vec![den.clone()]))
        );
        // A node that skipped it isn't sent it in a loop, but gets it again
        // after it reconnects.
        radio.node_settings("A", vec![hall.clone()]);
        assert_eq!(radio.one_setting_for("A", &den), None);
        radio.gone("A");
        radio.hello("A", [0, 11, 15]);
        radio.node_settings("A", vec![hall]);
        assert_eq!(
            radio.one_setting_for("A", &den),
            Some(Message::NodeSettings(vec![den]))
        );
    }

    #[test]
    fn unknown_signals_and_identity_addresses() {
        let mut radio = Radio::default();
        let now = Instant::now();
        radio.scan_started(&["A".to_owned(), "B".to_owned()], 20, now);
        radio.scan_result("A", &heard(127, 2, ""), now);
        let json = radio.json(&BondBook::default(), &|_| 0, now);
        assert_eq!(
            json["scan"]["results"][0]["signals"][0]["rssi"],
            Value::Null
        );
        assert_eq!(
            json["scan"]["results"][0]["best"], "A",
            "heard, if without a reading"
        );
        radio.scan_result("B", &heard(-80, 2, ""), now);
        assert_eq!(
            radio.json(&BondBook::default(), &|_| 0, now)["scan"]["results"][0]["best"],
            "B"
        );

        // Cancel before any prompt; then an LE bond under its identity address.
        radio
            .start_pair(PAD, Some("A"), &|_| 0, &|_| true, now)
            .unwrap();
        let (_, cancel) = radio.pair_input("reject", None, now).unwrap();
        assert_eq!(
            cancel,
            Message::PairInput {
                address: PAD,
                kind: 2,
                passkey: 0
            }
        );
        let identity = [0xC0, 0x11, 0x22, 0x33, 0x44, 0x55];
        assert_eq!(radio.bonded("B", identity), None, "not the pairing node");
        radio.bonded("A", identity);
        radio.pair_result("A", &PAD, 0, now);
        let json = radio.json(&BondBook::default(), &|_| 0, now);
        assert_eq!(json["pair"]["device"], "C0:11:22:33:44:55");
        assert_eq!(json["pair"]["address"], "98:B6:E9:01:02:7C");
        assert_eq!(json["pair"]["no_bond"], false);
    }

    // ---------- pairing a paired device again ----------

    const HELD: &str = "98:B6:E9:01:02:7C";

    /// A bond of `transport` for [`PAD`], told apart by `key`.
    fn bond(transport: Transport, key: u8) -> BondRecord {
        let le = transport == Transport::Le;
        let mut bytes = vec![if le { 2 } else { 1 }, 0];
        bytes.extend_from_slice(&PAD);
        if le {
            bytes.extend_from_slice(&[key; 42]);
            bytes.extend_from_slice(&[16, 1, 0, 1]);
        } else {
            bytes.push(4);
            bytes.extend_from_slice(&[key; 16]);
        }
        BondRecord::new(bytes).unwrap()
    }

    /// The service with nodes attached, as their threads attach them.
    struct Bench {
        shared: Arc<Shared>,
        transport: Transport,
        nodes: BTreeMap<&'static str, mpsc::Receiver<Message>>,
    }

    impl Bench {
        /// Nodes `A` and `B`, both holding [`PAD`]'s bond with key 1, under
        /// the name "Pro Controller".
        fn paired(transport: Transport) -> Self {
            let shared = Shared::new(Config::default(), None, Arc::new(LogRing::default()));
            let mut bench = Self {
                shared: Arc::new(shared),
                transport,
                nodes: BTreeMap::new(),
            };
            for node in ["A", "B"] {
                bench.attach(node, &[bond(transport, 1)]);
            }
            bench.shared.bond_name(PAD, "Pro Controller");
            bench.take("A");
            bench.take("B");
            bench
        }

        /// `node` connects and lists `bonds`.
        fn attach(&mut self, node: &'static str, bonds: &[BondRecord]) {
            let (tx, rx) = mpsc::channel();
            self.shared.node_attached(node, tx);
            self.shared.model().node_found(node, Link::Usb);
            self.shared.model().node_hello(node, [0, 12, 0], 1, 8);
            self.shared.radio_hello(node, [0, 12, 0]);
            for record in bonds {
                self.says(node, Message::BondRecord(record.clone()));
            }
            self.says(node, Message::BondsEnd { count: 0 });
            self.nodes.insert(node, rx);
        }

        fn detach(&mut self, node: &'static str) {
            self.nodes.remove(node);
            self.shared.node_detached(node);
            self.shared.model().node_stopped(node);
        }

        fn says(&self, node: &str, message: Message) {
            assert!(self.shared.radio_message(node, message).is_none());
        }

        /// What `node` was sent since last asked.
        fn take(&self, node: &str) -> Vec<Message> {
            self.nodes
                .get(node)
                .map_or_else(Vec::new, |rx| rx.try_iter().collect())
        }

        /// The bonds among what `node` was sent.
        fn pushed(&self, node: &str) -> Vec<BondRecord> {
            self.take(node)
                .into_iter()
                .filter_map(|m| match m {
                    Message::BondPush(record) => Some(record),
                    _ => None,
                })
                .collect()
        }

        /// Looks for devices, hears the pad as `name` on A, and starts
        /// pairing it there.
        fn start(&self, name: &str) {
            self.shared.start_scan(None, None).unwrap();
            let mut heard = heard(-50, 2, name);
            heard.transport = self.transport;
            self.says("A", Message::ScanResult(heard));
            self.shared.start_pair(PAD, Some("A")).unwrap();
            self.take("A");
            self.take("B");
        }

        fn result(&self, status: u8) {
            self.says(
                "A",
                Message::PairResult {
                    address: PAD,
                    status,
                },
            );
        }

        /// The pairing on A works, making the bond with `key`.
        fn finish(&self, key: u8) {
            self.result(0);
            self.says("A", Message::BondRecord(bond(self.transport, key)));
        }

        fn connect(&self, node: &str, dev: u8) {
            let device = DevConnected {
                dev,
                transport: self.transport,
                address_type: 0,
                address: PAD,
                id_source: crate::tunnel::message::IdSource::UsbIf,
                vendor_id: 0x057E,
                product_id: 0x2009,
                version: 1,
                name: "Pro Controller".into(),
                descriptor: Vec::new(),
            };
            self.shared.model().device_connected(
                node,
                &crate::web::model::Presented {
                    dev: &device,
                    family: "Switch Pro Controller",
                    busid: "1-1",
                },
            );
        }

        fn master(&self) -> (BondRecord, String) {
            let book = self.shared.bonds();
            let entry = book.entry(&PAD).unwrap();
            (entry.record.clone(), entry.name.clone())
        }

        fn state(&self) -> Value {
            let config = self.shared.config();
            let now = Instant::now();
            let mut state = self.shared.model().state_json(&config, &json!({}), now);
            self.shared
                .decorate_state(&mut state, &config, &Files::default(), now);
            state
        }
    }

    const BOTH: [Transport; 2] = [Transport::Classic, Transport::Le];

    #[test]
    fn a_device_paired_again_has_its_new_bond_on_every_node() {
        for transport in BOTH {
            let mut bench = Bench::paired(transport);
            bench.attach("C", &[bond(transport, 1)]);
            bench.detach("C");
            bench.start("Pro Controller");
            bench.finish(2);
            assert_eq!(bench.master().0, bond(transport, 2));
            assert_eq!(bench.pushed("B"), vec![bond(transport, 2)]);
            bench.says(
                "B",
                Message::BondPushed {
                    address: PAD,
                    status: 0,
                },
            );
            // C was away and lists the old one: it gets the new one.
            bench.attach("C", &[bond(transport, 1)]);
            assert_eq!(bench.pushed("C"), vec![bond(transport, 2)]);
            // So does a node that has none, and A keeps its own.
            bench.attach("D", &[]);
            assert_eq!(bench.pushed("D"), vec![bond(transport, 2)]);
            bench.detach("A");
            bench.attach("A", &[bond(transport, 2)]);
            assert!(bench.pushed("A").is_empty());
            assert_eq!(bench.master().0, bond(transport, 2));
        }
    }

    #[test]
    fn a_scan_that_heard_no_name_leaves_a_paired_devices_name() {
        for transport in BOTH {
            let bench = Bench::paired(transport);
            // On its own thread, so a lock taken twice fails the test
            // rather than hanging it.
            let (done, finished) = mpsc::channel();
            thread::spawn(move || {
                bench.start("");
                bench.finish(2);
                let _ = done.send(bench.master());
            });
            let (record, name) = finished
                .recv_timeout(Duration::from_secs(20))
                .expect("the pairing's result is handled");
            assert_eq!(record, bond(transport, 2));
            assert_eq!(name, "Pro Controller");
        }
    }

    #[test]
    fn a_device_paired_again_under_another_name_takes_it() {
        let bench = Bench::paired(Transport::Classic);
        bench.start("Pro Controller");
        bench.shared.bond_name(PAD, "Old Name");
        let (done, finished) = mpsc::channel();
        thread::spawn(move || {
            bench.finish(2);
            let _ = done.send(bench.master());
        });
        let (_, name) = finished
            .recv_timeout(Duration::from_secs(20))
            .expect("the pairing's result is handled");
        assert_eq!(name, "Pro Controller");
    }

    #[test]
    fn a_device_paired_again_keeps_every_choice_the_owner_made() {
        for transport in BOTH {
            let bench = Bench::paired(transport);
            let patch = json!({
                "name": "Ana's pad", "icon": "star", "color": "#3b82f6",
                "player": "2", "presentation": "xbox360", "joycon": "single",
                "joycon_partner": "28:CD:C1:00:00:A1", "deadzone": 10,
                "rumble": 50, "idle_minutes": 30, "computer": "this",
                "handoff": "never",
            });
            bench.shared.patch_device(HELD, &patch, "test").unwrap();
            let before = bench.shared.config().clone();
            bench.start("Pro Controller");
            bench.finish(2);
            assert_eq!(*bench.shared.config(), before);
        }
    }

    #[test]
    fn a_failed_pairing_leaves_the_old_bond_and_gives_it_back_to_the_node() {
        for transport in BOTH {
            // Not found, timed out, refused, cancelled, another failure.
            for status in [1, 2, 3, 6, 9] {
                let bench = Bench::paired(transport);
                bench.start("Pro Controller");
                assert!(bench.pushed("A").is_empty(), "not while it pairs");
                bench.result(status);
                assert_eq!(bench.master().0, bond(transport, 1));
                assert_eq!(bench.pushed("A"), vec![bond(transport, 1)], "{status}");
                assert!(bench.pushed("B").is_empty(), "B never lost it");
            }
        }
    }

    #[test]
    fn a_node_still_pairing_is_given_nothing_back() {
        let bench = Bench::paired(Transport::Classic);
        bench.start("Pro Controller");
        // Busy: this device's pairing may be what it's busy with.
        bench.result(PAIR_BUSY);
        assert!(bench.pushed("A").is_empty());
    }

    #[test]
    fn a_pairing_nobody_ends_is_given_up_on_after_its_last_prompt() {
        let bench = Bench::paired(Transport::Le);
        let start = Instant::now();
        bench.start("Pro Controller");
        let prompted = start + Duration::from_secs(25);
        bench.shared.radio().pair_prompt("A", &PAD, 3, 0, prompted);
        // The node may wait a minute for the passkey: it's still pairing.
        bench.shared.pairing_tick(start + PAIR_TIMEOUT);
        assert!(bench.pushed("A").is_empty());
        bench.shared.pairing_tick(prompted + PAIR_TIMEOUT);
        assert_eq!(bench.pushed("A"), vec![bond(Transport::Le, 1)]);
        assert_eq!(bench.state()["pairing"]["pair"]["result"], "timed_out");
        bench.shared.pairing_tick(prompted + PAIR_TIMEOUT * 2);
        assert!(bench.pushed("A").is_empty(), "once");
    }

    #[test]
    fn an_import_while_a_device_pairs_again_doesnt_send_the_old_bond() {
        let bench = Bench::paired(Transport::Classic);
        let sealed = {
            let file = crate::web::backup::Pairings {
                bonds: vec![(bond(Transport::Classic, 5), "Pro Controller".into())],
                identity: None,
            };
            crate::web::backup::seal(&file.encode(), "a long passphrase").unwrap()
        };
        bench.start("Pro Controller");
        bench
            .shared
            .import_pairings("a long passphrase", &sealed)
            .unwrap();
        assert!(bench.pushed("A").is_empty());
        assert_eq!(bench.pushed("B"), vec![bond(Transport::Classic, 5)]);
    }

    #[test]
    fn a_scan_knows_a_paired_device_until_its_forgotten() {
        let bench = Bench::paired(Transport::Le);
        bench.shared.start_scan(None, None).unwrap();
        let mut result = heard(-50, 3, "");
        result.transport = Transport::Le;
        bench.says("A", Message::ScanResult(result.clone()));
        // One heard under a private address: only the node can tell.
        result.address = [0x4A, 0x11, 0x22, 0x33, 0x44, 0x55];
        bench.says("A", Message::ScanResult(result));
        let known = || -> Vec<bool> {
            let state = bench.state();
            let results = state["pairing"]["scan"]["results"].as_array().unwrap();
            let mut all: Vec<(String, bool)> = results
                .iter()
                .map(|r| (r["address"].to_string(), r["known"] == true))
                .collect();
            all.sort();
            all.into_iter().map(|(_, k)| k).collect()
        };
        assert_eq!(known(), [true, true]);
        bench.shared.forget_device(PAD, false);
        assert_eq!(known(), [true, false]);
    }

    #[test]
    fn a_change_with_a_part_that_cant_be_done_does_none_of_it() {
        let bench = Bench::paired(Transport::Classic);
        let settings = vec![NodeSetting::byte(setting::MAX_DEVICES, 8)];
        bench.says("A", Message::NodeSettings(settings));
        bench.take("A");
        // A node on USB has no home server.
        let change = NodeChange {
            max_devices: Some(3),
            home: Some(Some("RC000000000000AA".into())),
            ..NodeChange::default()
        };
        let refused = bench.shared.change_node("A", &change).unwrap_err();
        assert_eq!(refused.status, 409);
        assert!(bench.take("A").is_empty());
    }

    #[test]
    fn a_bond_a_node_puts_off_is_offered_until_it_has_one() {
        for transport in BOTH {
            let bench = Bench::paired(transport);
            let put_off = Message::BondPushed {
                address: PAD,
                status: PUSHED_PAIRING,
            };
            let mut now = Instant::now();
            let mut later = || {
                now += Duration::from_secs(4);
                bench.shared.pairing_tick(now);
                bench.pushed("A")
            };
            bench.start("Pro Controller");
            bench.result(2);
            assert_eq!(bench.pushed("A").len(), 1);
            for _ in 0..2 {
                bench.says("A", put_off.clone());
                assert!(!bench.shared.bonds().entry(&PAD).unwrap().on.contains("A"));
                assert!(bench.pushed("A").is_empty(), "not at once");
                assert_eq!(later(), vec![bond(transport, 1)]);
            }
            let stored = Message::BondPushed {
                address: PAD,
                status: PUSHED_OK,
            };
            bench.says("A", stored);
            assert!(later().is_empty());

            // A push that crossed a pairing that worked: the node's own counts.
            bench.start("Pro Controller");
            bench.finish(2);
            bench.says("A", put_off);
            assert!(later().is_empty());
            assert_eq!(bench.master().0, bond(transport, 2));
        }
    }

    #[test]
    fn a_node_that_goes_while_pairing_gets_the_old_bond_when_its_back() {
        for transport in BOTH {
            let mut bench = Bench::paired(transport);
            bench.start("Pro Controller");
            bench.detach("A");
            bench.attach("A", &[]);
            assert_eq!(bench.pushed("A"), vec![bond(transport, 1)]);
        }
    }

    #[test]
    fn a_device_paired_again_is_dropped_by_the_node_it_was_on() {
        for transport in BOTH {
            let bench = Bench::paired(transport);
            bench.connect("B", 3);
            bench.start("Pro Controller");
            // The new link may be announced before the pairing's result.
            bench.connect("A", 1);
            bench.finish(2);
            let drop = Message::DevDrop { address: PAD };
            assert!(bench.take("B").contains(&drop));
            assert!(!bench.take("A").contains(&drop));
            bench.shared.model().device_disconnected("B", 3);
            let state = bench.state();
            let shown = state["devices"].as_array().unwrap();
            assert_eq!(shown.len(), 1);
            assert_eq!(shown[0]["connected"], true);
            assert_eq!(shown[0]["node"], "A");
        }
    }

    #[test]
    fn a_device_being_forgotten_and_paired_again_is_paired_everywhere() {
        for transport in BOTH {
            let mut bench = Bench::paired(transport);
            bench.detach("B");
            bench.shared.forget_device(PAD, false);
            assert_eq!(bench.take("A"), vec![Message::BondDelete { address: PAD }]);
            bench.start("Pro Controller");
            bench.finish(2);
            // Its answer to the forget comes after the new pairing.
            bench.says(
                "A",
                Message::BondDeleted {
                    address: PAD,
                    status: 0,
                },
            );
            assert!(!bench.shared.bonds().forgetting(&PAD));
            bench.attach("B", &[bond(transport, 1)]);
            let sent = bench.take("B");
            assert!(!sent.contains(&Message::BondDelete { address: PAD }));
            assert!(sent.contains(&Message::BondPush(bond(transport, 2))));
            assert_eq!(bench.master().0, bond(transport, 2));
        }
    }

    #[test]
    fn an_unknown_device_allowed_again_keeps_its_name_and_takes_the_new_bond() {
        let mut bench = Bench::paired(Transport::Classic);
        bench.shared.config().settings.pairing.unknown = "ask".into();
        bench.says("A", Message::UnknownDevice(unknown("")));
        assert_eq!(bench.state()["pairing"]["asks"][0]["known"], true);
        bench.shared.start_pair(PAD, None).unwrap();
        let (done, finished) = mpsc::channel();
        thread::spawn(move || {
            bench.finish(2);
            bench.attach("C", &[]);
            let _ = done.send((bench.master(), bench.pushed("C")));
        });
        let ((record, name), pushed) = finished
            .recv_timeout(Duration::from_secs(20))
            .expect("the pairing's result is handled");
        assert_eq!(record, bond(Transport::Classic, 2));
        assert_eq!(name, "Pro Controller");
        assert_eq!(pushed, vec![record]);
    }

    #[test]
    fn a_nodes_other_bonds_keep_their_names_when_it_syncs_after_a_pairing() {
        let mut bench = Bench::paired(Transport::Classic);
        let mut bytes = vec![1, 0, 0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1, 4];
        bytes.extend_from_slice(&[7; 16]);
        let other = BondRecord::new(bytes).unwrap();
        bench.says("A", Message::BondRecord(other.clone()));
        bench.shared.bond_name(other.address(), "Keyboard");
        bench.start("Pro Controller");
        bench.finish(2);
        bench.detach("A");
        bench.attach("A", &[bond(Transport::Classic, 2), other.clone()]);
        let name = |a: &Address| bench.shared.bonds().entry(a).unwrap().name.clone();
        assert_eq!(name(&other.address()), "Keyboard");
        assert_eq!(name(&PAD), "Pro Controller");
        assert_eq!(bench.state()["pairing"]["pair"]["device"], HELD);
    }
}
