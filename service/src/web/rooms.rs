//! Choosing a room: which node an LE device connects through, by signal
//! (docs/room-choosing.md "Service rules", `protocol/tunnel.md` §14).
//!
//! Nodes on firmware 0.11 are put in mode 1 (`ARBITRATION`) after each SYNC:
//! they report bonded LE devices advertising (`ADV_SEEN`) instead of
//! connecting them. The service collects every node's readings from the
//! first report of a burst, until every node that could take the device has
//! reported it or a short window is over (longer while only weak readings
//! are in, [`Rules::weak_wait`]), averages them per node, adds each node's signal
//! correction, and sends `CONNECT` to one node:
//!
//! - the node the device used last, unless another beats it by the margin;
//! - otherwise the strongest; ties go to the last node, then USB over Wi-Fi;
//! - for kinds of device set to prefer plugged-in nodes
//!   (`roaming.wired_*`): a USB node hearing it at the set level or better
//!   over any Wi-Fi node, the rules above choosing among those;
//! - skipping nodes with Bluetooth off, at their device limit, or that
//!   refused the device (`LINK_WEAK`, `CONNECT_FAILED`) recently (a node
//!   that only timed out: from its second timeout in a row);
//! - on `CONNECT_FAILED`, the next best at once if the device still
//!   advertises.
//!
//! A device connected anywhere is never sent a `CONNECT`. Every reading also
//! goes into the Signal page's history. Each decision is logged with every
//! node's reading, and kept for the device's detail with its recent
//! handoffs and weak-link drops.
//!
//! The node settings for weak links and handoffs (keys 0x04-0x08, and 0x0E
//! for the kinds of device that move) come from the service-wide `roaming`
//! settings and are sent to every 0.11 node that lists them, when it sends
//! its settings and when they change. A node that lists key 0x0E (firmware
//! 0.11.18) also gets each device's own choice for moving
//! (`HANDOFF_OVERRIDES`): once a session, after it first lists its
//! settings, and again whenever a device's choice changes.
//!
//! [`Rooms`] has the rules (no I/O, tested directly); the methods on
//! [`Shared`] gather the nodes' state, send the frames and log.

// =============================================================================
// Imports
// =============================================================================

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::mpsc;
use std::sync::{Arc, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use log::{debug, info, warn};
use serde_json::{json, Value};

use super::model::{address_text, Link};
use super::settings::Roaming;
use super::through::{Came, Wish};
use super::Shared;
use crate::hid_kind::{self, Choice as MoveChoice, Kind};
use crate::profile::switch::gen2;
use crate::profile::switch::gen2_host::{HostPairing, Outcome};
use crate::tunnel::bonds::Address;
use crate::tunnel::message::{
    setting, HandoffOverride, Message, NodeSetting, Transport, MAX_HANDOFF_OVERRIDES,
};

// =============================================================================
// Constants
// =============================================================================

/// The first firmware that lets the service choose (§14).
pub const ROOM_FIRMWARE: [u8; 3] = [0, 11, 0];

/// A node that answered `CONNECT_FAILED` is skipped for this long. A node
/// that only timed out is skipped from [`TIMEOUTS_BEFORE_SKIP`] in a row.
pub const REFUSED_AFTER_FAILURE: Duration = Duration::from_secs(10);

/// `CONNECT_FAILED` status 1: the device stopped advertising before the node
/// reached it (§14).
pub const FAILED_TIMED_OUT: u8 = 1;

/// A device can stop advertising within half a second of a press, so one
/// timeout says little about the node: the next press should go to the best
/// node again. This many in a row and the node is skipped like any other
/// that failed, so a node that hears a device but can't reach it doesn't
/// keep it from the others.
pub const TIMEOUTS_BEFORE_SKIP: u8 = 2;

/// A node that heard the device this recently counts as still hearing it,
/// for trying the next node after a failure (nodes report every 100 ms
/// while a device advertises).
pub const STILL_ADVERTISING: Duration = Duration::from_millis(1500);

/// A `CONNECT` with neither `DEV_CONNECTED` nor `CONNECT_FAILED` this long
/// is given up (the node's own limit is 5 s).
pub const CONNECT_GIVE_UP: Duration = Duration::from_secs(7);

/// A chosen node that reports the device this long after its `CONNECT` was
/// sent has no link to it: it doesn't listen while it connects, and a
/// connected device doesn't advertise. (Longer than a reading takes over
/// Wi-Fi, or a cancel the `CONNECT` had to wait for.)
pub const HEARD_AGAIN: Duration = Duration::from_millis(1500);

/// After a choice made that late came to nothing, the device's next presses
/// are decided at the usual window for this long: it may advertise too
/// briefly to be waited for.
pub const NO_WEAK_WAIT_FOR: Duration = Duration::from_secs(30);

/// A handoff this recent makes the device's disconnect expected, for the
/// grace period.
pub const HANDOFF_RECENT: Duration = Duration::from_secs(5);

/// Most recent events kept per device.
const MAX_EVENTS: usize = 8;

/// Why a node that could take the device has no reading in a choice.
const DIDNT_HEAR: &str = "didn't hear it";

/// Events older than this aren't shown.
const EVENTS_FOR: Duration = Duration::from_secs(30 * 60);

// =============================================================================
// Types
// =============================================================================

/// The rules, from the `roaming` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rules {
    /// Choose by signal at all (else nodes stay in mode 0).
    pub by_signal: bool,
    /// How long readings are collected.
    pub window: Duration,
    /// How much longer than that a node that hasn't reported is waited for
    /// while there are only readings below `weak_level`. A node may miss
    /// adverts in a row, more so while it serves other devices.
    pub weak_wait: Duration,
    /// While the best reading (after corrections) is below this, dBm, the
    /// device is probably near a node that hasn't reported yet.
    pub weak_level: i16,
    /// How much better another node must be than the last one, dB.
    pub margin_db: i16,
    /// Prefer the last node.
    pub prefer_last: bool,
    /// Per kind of device, prefer USB nodes hearing it at this level or
    /// better, dBm (`None`: no preference).
    pub wired: Wired,
    /// Each device's kind, as last connected (`Unknown` counts as other).
    pub kinds: BTreeMap<Address, Kind>,
}

/// The plugged-in node preference per kind of device, dBm.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wired {
    /// Controllers.
    pub controllers: Option<i16>,
    /// Mice.
    pub mice: Option<i16>,
    /// Keyboards.
    pub keyboards: Option<i16>,
    /// Anything else, or not known yet.
    pub other: Option<i16>,
}

impl Wired {
    /// The level for a kind of device, if it prefers plugged-in nodes.
    #[must_use]
    pub fn for_kind(&self, kind: Kind) -> Option<i16> {
        match kind {
            Kind::Controller => self.controllers,
            Kind::Mouse => self.mice,
            Kind::Keyboard => self.keyboards,
            Kind::Other | Kind::Unknown => self.other,
        }
    }
}

/// What the service knows about a node when choosing.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NodeView {
    /// The room name.
    pub name: String,
    /// Its signal correction, dB.
    pub offset_db: i8,
    /// Connected by USB (preferred over Wi-Fi in a tie).
    pub usb: bool,
    /// Its Bluetooth is off.
    pub bluetooth_off: bool,
    /// It holds as many devices as it may.
    pub full: bool,
}

/// One node's readings in a decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heard {
    /// The node.
    pub node: String,
    /// The average of its readings, dBm (rounded down).
    pub average: i16,
    /// With its correction added.
    pub corrected: i16,
    /// Connected by USB.
    pub usb: bool,
    /// Why it can't be chosen, if so.
    pub skip: Option<&'static str>,
}

/// Why a node was chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// It was the only node that could take the device.
    Only,
    /// It heard the device best (after corrections and ties).
    Strongest,
    /// The node the device used last: the best one wasn't better by the
    /// margin.
    KeptLast {
        /// The node that heard it best.
        best: String,
    },
    /// Plugged into a computer, at the level or better: preferred over a
    /// Wi-Fi node that heard it better.
    Wired {
        /// The Wi-Fi node that heard it best.
        best: String,
    },
    /// The first choice failed; this was next.
    Next,
    /// The owner chose it for this once (`super::through`).
    Asked,
}

/// The outcome of [`choose`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// The node to connect through, if any can.
    pub node: Option<String>,
    /// Why.
    pub why: Why,
    /// The usable nodes, chosen first.
    pub ranked: Vec<String>,
}

/// What else a decision depended on, kept for the device's detail.
#[derive(Debug, Clone, Default)]
struct Setting {
    /// The connected nodes that had no reading, each with why.
    unheard: Vec<(String, &'static str)>,
    /// The node the device used before.
    last: Option<String>,
    /// How much better another had to be than that one, dB; `None` if it
    /// isn't preferred.
    margin_db: Option<i16>,
}

/// A decision as kept for the device's detail.
#[derive(Debug, Clone)]
struct Choice {
    node: String,
    heard: Vec<Heard>,
    setting: Setting,
    why: Why,
    at: Instant,
}

/// Something that happened to a device's link.
#[derive(Debug, Clone)]
struct RoomEvent {
    /// `handoff`, `link_weak` or `connect_failed`.
    kind: &'static str,
    node: String,
    rssi: Option<i8>,
    /// Seconds refused, cooldown, or the `CONNECT_FAILED` status.
    value: u8,
    at: Instant,
}

/// Readings being collected.
#[derive(Debug, Clone)]
struct Burst {
    address_type: u8,
    started: Instant,
    readings: BTreeMap<String, Vec<i8>>,
    /// Only weak readings when its window ended: a better one is waited for
    /// until then.
    until: Option<Instant>,
}

/// A `CONNECT` on its way.
#[derive(Debug, Clone)]
struct Pending {
    node: String,
    address_type: u8,
    sent: Instant,
    /// The other usable nodes, best first, to try if it fails.
    rest: Vec<String>,
    /// The readings it was chosen from.
    heard: Vec<Heard>,
    setting: Setting,
    /// Chosen after waiting longer for a better reading.
    waited_longer: bool,
    /// The nodes that first heard the device after the choice.
    late: Vec<String>,
}

/// One device's room state.
#[derive(Debug, Default)]
struct DeviceRoom {
    last_node: Option<String>,
    burst: Option<Burst>,
    pending: Option<Pending>,
    /// Nodes refusing it, until when.
    refused: BTreeMap<String, Instant>,
    /// Timeouts in a row on each node, since the device last connected.
    timeouts: BTreeMap<String, u8>,
    /// When each node last heard it advertise.
    heard: BTreeMap<String, Instant>,
    choice: Option<Choice>,
    events: VecDeque<RoomEvent>,
    handoff_at: Option<Instant>,
    /// Weak readings aren't waited on until then ([`NO_WEAK_WAIT_FOR`]).
    no_weak_wait: Option<Instant>,
    /// The node it's to connect through next.
    wish: Option<Wish>,
}

impl DeviceRoom {
    /// A `CONNECT` came to nothing: if its choice had waited longer and no
    /// other node heard the device since either, the next ones don't wait.
    fn wait_was_in_vain(&mut self, pending: &Pending, now: Instant) {
        if pending.waited_longer && pending.late.is_empty() {
            self.no_weak_wait = Some(now + NO_WEAK_WAIT_FOR);
        }
    }
}

/// A node's first reading of a device after another node was chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Late {
    /// The device.
    pub address: Address,
    /// The node that heard it late.
    pub node: String,
    /// The reading, dBm.
    pub rssi: i8,
    /// How long after the choice.
    pub after: Duration,
}

/// One node's room state.
#[derive(Debug, Default)]
struct RoomNode {
    /// Firmware 0.11 or later.
    capable: bool,
    /// The settings last sent to it this session.
    pushed: Option<Vec<NodeSetting>>,
    /// The `HANDOFF_OVERRIDES` last sent to it this session.
    overrides: Option<Vec<HandoffOverride>>,
}

/// Every device's and node's room state.
#[derive(Debug, Default)]
pub struct Rooms {
    devices: BTreeMap<Address, DeviceRoom>,
    nodes: BTreeMap<String, RoomNode>,
    /// Switch 2 controllers refused, each logged once.
    refused_switch2: BTreeSet<Address>,
    /// The nodes told to forget one of those.
    told_switch2: BTreeSet<(String, Address)>,
    /// Other servers' nodes that reported here (this server chooses for
    /// the cluster): their server, how they were, and when last heard.
    remote: BTreeMap<String, (String, NodeView, Instant)>,
    /// `CONNECT`s given up on since the last look: device and node.
    gave_up: Vec<(Address, String)>,
    /// `CONNECT`s whose link didn't hold, since the last look: device, node
    /// and how long after it the node heard the device again.
    fell_through: Vec<(Address, String, Duration)>,
    /// Wishes given up since the last look, for the other servers.
    missed: Vec<(Address, String)>,
    /// Nodes that heard a device too late to be chosen, since the last look.
    late: Vec<Late>,
    /// Whether another server's node could take a device handed off here,
    /// and when that was looked at.
    elsewhere: bool,
    elsewhere_at: Option<Instant>,
}

/// How often the other servers' nodes are looked at for `elsewhere`.
const ELSEWHERE_EVERY: Duration = Duration::from_secs(1);

/// How long another server's node counts as there after its last report.
const REMOTE_NODE_FRESH: Duration = Duration::from_secs(10);

// =============================================================================
// Public API: the rules
// =============================================================================

impl Rules {
    /// The rules in the `roaming` settings.
    #[must_use]
    pub fn from_settings(roaming: &Roaming) -> Self {
        Self {
            by_signal: roaming.by_signal,
            window: Duration::from_millis(u64::from(roaming.window_ms)),
            weak_wait: Duration::from_millis(u64::from(roaming.weak_wait_ms)),
            weak_level: i16::from(roaming.weak_wait_dbm),
            margin_db: i16::from(roaming.margin_db),
            prefer_last: roaming.prefer_last,
            wired: Wired {
                controllers: roaming
                    .wired_controllers
                    .then_some(i16::from(roaming.wired_controllers_dbm)),
                mice: roaming
                    .wired_mice
                    .then_some(i16::from(roaming.wired_mice_dbm)),
                keyboards: roaming
                    .wired_keyboards
                    .then_some(i16::from(roaming.wired_keyboards_dbm)),
                other: roaming
                    .wired_other
                    .then_some(i16::from(roaming.wired_other_dbm)),
            },
            kinds: BTreeMap::new(),
        }
    }
}

/// [`choose`], preferring USB nodes that hear the device at `wired` dBm or
/// better (after corrections) when there are any: the usual rules choose
/// among them, and the Wi-Fi nodes follow them in the ranking.
#[must_use]
pub fn choose_preferring(
    heard: &[Heard],
    last: Option<&str>,
    rules: &Rules,
    wired: Option<i16>,
) -> Decision {
    let plain = choose(heard, last, rules);
    let Some(level) = wired else {
        return plain;
    };
    let good = |h: &Heard| h.skip.is_none() && h.usb && h.corrected >= level;
    if !heard.iter().any(good) || heard.iter().all(|h| h.skip.is_some() || h.usb) {
        return plain; // none good enough, or no Wi-Fi node to prefer over
    }
    let wired_only: Vec<Heard> = heard.iter().filter(|h| good(h)).cloned().collect();
    let mut decision = choose(&wired_only, last, rules);
    let best_overall = plain.ranked.first().cloned();
    for node in plain.ranked {
        if !decision.ranked.contains(&node) {
            decision.ranked.push(node);
        }
    }
    if let Some(best) = best_overall.filter(|b| Some(b) != decision.node.as_ref()) {
        if heard.iter().any(|h| h.node == best && !h.usb) {
            decision.why = Why::Wired { best };
        }
    }
    decision
}

/// Picks the node (see the module notes) from each node's readings.
#[must_use]
pub fn choose(heard: &[Heard], last: Option<&str>, rules: &Rules) -> Decision {
    let mut usable: Vec<&Heard> = heard.iter().filter(|h| h.skip.is_none()).collect();
    usable.sort_by(|a, b| {
        b.corrected
            .cmp(&a.corrected)
            .then_with(|| (Some(b.node.as_str()) == last).cmp(&(Some(a.node.as_str()) == last)))
            .then_with(|| b.usb.cmp(&a.usb))
            .then_with(|| a.node.cmp(&b.node))
    });
    let mut ranked: Vec<String> = usable.iter().map(|h| h.node.clone()).collect();
    let Some(best) = usable.first() else {
        return Decision {
            node: None,
            why: Why::Strongest,
            ranked,
        };
    };
    if usable.len() == 1 {
        return Decision {
            node: Some(best.node.clone()),
            why: Why::Only,
            ranked,
        };
    }
    let kept = last
        .filter(|_| rules.prefer_last)
        .and_then(|last| usable.iter().find(|h| h.node == last))
        .filter(|l| l.node != best.node && best.corrected - l.corrected < rules.margin_db);
    if let Some(kept) = kept {
        ranked.retain(|n| *n != kept.node);
        ranked.insert(0, kept.node.clone());
        return Decision {
            node: Some(kept.node.clone()),
            why: Why::KeptLast {
                best: best.node.clone(),
            },
            ranked,
        };
    }
    Decision {
        node: Some(best.node.clone()),
        why: Why::Strongest,
        ranked,
    }
}

/// The node settings (keys 0x04-0x08) the `roaming` settings ask for.
#[must_use]
pub fn wanted_settings(roaming: &Roaming) -> Vec<NodeSetting> {
    let signed = |key, value: i8| NodeSetting::byte(key, value.to_le_bytes()[0]);
    vec![
        signed(setting::WEAK_LINK_BELOW, roaming.weak_dbm),
        NodeSetting::byte(setting::REFUSE_FOR, roaming.deny_s),
        signed(
            setting::HANDOFF_BELOW,
            if roaming.handoff {
                roaming.handoff_dbm
            } else {
                0
            },
        ),
        NodeSetting::byte(setting::HANDOFF_AFTER, roaming.handoff_s),
        NodeSetting::byte(setting::HANDOFF_COOLDOWN, roaming.handoff_cooldown_s),
        NodeSetting::byte(setting::HANDOFF_KINDS, roaming.handoff_kinds()),
    ]
}

/// The `HANDOFF_OVERRIDES` list for `choices` (address, choice), in address
/// order, at most [`MAX_HANDOFF_OVERRIDES`] (a node keeps one per bond, so
/// more can't be paired anyway); addresses that don't parse are skipped.
#[must_use]
pub fn wanted_overrides(choices: &[(String, MoveChoice)]) -> Vec<HandoffOverride> {
    let mut list: Vec<HandoffOverride> = choices
        .iter()
        .filter_map(|(address, choice)| {
            Some(HandoffOverride {
                address: crate::hex::address(address)?,
                choice: choice.byte(),
            })
        })
        .collect();
    list.sort_by_key(|o| o.address);
    if list.len() > MAX_HANDOFF_OVERRIDES {
        warn!(
            "rooms: {} devices have their own choice for moving; nodes take the first {MAX_HANDOFF_OVERRIDES}",
            list.len()
        );
        list.truncate(MAX_HANDOFF_OVERRIDES);
    }
    list
}

/// `CONNECT_FAILED` in plain words.
#[must_use]
pub fn failed_text(status: u8) -> &'static str {
    match status {
        1 => "it stopped advertising (timed out)",
        2 => "the node is full",
        3 => "the node's Bluetooth is off",
        4 => "it isn't paired on that node",
        5 => "the node is busy pairing",
        _ => "unknown reason",
    }
}

// =============================================================================
// Public API: the state
// =============================================================================

impl Rooms {
    /// A node said `HELLO`. Returns whether it takes `ARBITRATION`.
    pub fn node_hello(&mut self, node: &str, firmware: [u8; 3]) -> bool {
        let entry = self.nodes.entry(node.to_owned()).or_default();
        entry.capable = firmware >= ROOM_FIRMWARE;
        entry.pushed = None;
        entry.overrides = None;
        entry.capable
    }

    /// A node's session ended (or it refused these messages): its readings
    /// and any `CONNECT` waiting on it are dropped.
    pub fn node_gone(&mut self, node: &str) {
        self.nodes.remove(node);
        for device in self.devices.values_mut() {
            if let Some(burst) = &mut device.burst {
                burst.readings.remove(node);
            }
            if device.pending.as_ref().is_some_and(|p| p.node == node) {
                device.pending = None;
            }
            device.heard.remove(node);
        }
    }

    /// Whether a node chooses with the service (firmware 0.11+).
    #[must_use]
    pub fn capable(&self, node: &str) -> bool {
        self.nodes.get(node).is_some_and(|n| n.capable)
    }

    /// A node heard a device advertise. `connected`: the device is
    /// connected somewhere, so nothing is decided. Returns whether a burst
    /// is open (the caller wakes the chooser: this reading may be the last
    /// one it was waiting for).
    pub fn advert(
        &mut self,
        node: &str,
        address_type: u8,
        address: Address,
        rssi: i8,
        connected: bool,
        now: Instant,
    ) -> bool {
        let device = self.devices.entry(address).or_default();
        device.heard.insert(node.to_owned(), now);
        if connected {
            return false;
        }
        // The link came up and was lost before the device was ready: a node
        // says nothing of that, but it hears the device again.
        let again = device
            .pending
            .take_if(|p| p.node == node && now.saturating_duration_since(p.sent) >= HEARD_AGAIN);
        if let Some(pending) = again {
            device.wait_was_in_vain(&pending, now);
            let after = now.saturating_duration_since(pending.sent);
            self.fell_through.push((address, pending.node, after));
        }
        if let Some(pending) = &mut device.pending {
            let known = pending.heard.iter().any(|h| h.node == node)
                || pending.late.iter().any(|n| n == node);
            if !known {
                pending.late.push(node.to_owned());
                self.late.push(Late {
                    address,
                    node: node.to_owned(),
                    rssi,
                    after: now.saturating_duration_since(pending.sent),
                });
            }
            return false;
        }
        let burst = device.burst.get_or_insert_with(|| Burst {
            address_type,
            started: now,
            readings: BTreeMap::new(),
            until: None,
        });
        burst
            .readings
            .entry(node.to_owned())
            .or_default()
            .push(rssi);
        true
    }

    /// When something is next due: a burst's window ending or a `CONNECT`
    /// to give up on.
    #[must_use]
    pub fn next_due(&self, rules: &Rules) -> Option<Instant> {
        self.devices
            .values()
            .flat_map(|d| {
                let burst = d
                    .burst
                    .as_ref()
                    .map(|b| b.until.unwrap_or(b.started + rules.window));
                let pending = d.pending.as_ref().map(|p| p.sent + CONNECT_GIVE_UP);
                burst.into_iter().chain(pending)
            })
            .min()
    }

    /// Decides every burst that is ready, and gives up on old `CONNECT`s. A
    /// burst is ready when its window is over, or sooner once every node
    /// that could take the device has reported it: a device may advertise
    /// for well under a second, so time spent waiting for readings that
    /// can't come is time the chosen node doesn't have to connect. With only
    /// weak readings by then, a node that hasn't reported is waited for up to
    /// [`Rules::weak_wait`] more, or until one hears it well. `views`
    /// has every connected node. Returns the `CONNECT`s to send, and the
    /// decisions to log.
    pub fn tick(
        &mut self,
        now: Instant,
        rules: &Rules,
        views: &BTreeMap<String, NodeView>,
    ) -> Vec<Decided> {
        let mut out = Vec::new();
        let Self {
            devices,
            nodes,
            gave_up,
            missed,
            ..
        } = self;
        for (address, device) in devices {
            if let Some(pending) = device
                .pending
                .take_if(|p| now.saturating_duration_since(p.sent) >= CONNECT_GIVE_UP)
            {
                device.wait_was_in_vain(&pending, now);
                gave_up.push((*address, pending.node));
            }
            // A node wished for takes it as soon as it hears it.
            let wished = device
                .wish
                .as_ref()
                .filter(|w| w.waiting(now) && !device.refused.contains_key(&w.node))
                .filter(|w| {
                    let can = |v: &NodeView| !v.bluetooth_off && !v.full;
                    views.get(&w.node).is_some_and(can)
                        && device
                            .burst
                            .as_ref()
                            .is_some_and(|b| b.readings.contains_key(&w.node))
                })
                .map(|w| w.node.clone());
            if let Some(wish) = device.wish.as_mut() {
                if wish.ran_out(now) {
                    missed.push((*address, wish.node.clone()));
                }
            }
            let wishing = device.wish.as_ref().is_some_and(|w| w.waiting(now));
            let may_wait = !wishing
                && !rules.weak_wait.is_zero()
                && device.no_weak_wait.is_none_or(|until| until <= now);
            let refused = &device.refused;
            let due = wished.is_some()
                || device.burst.as_mut().is_some_and(|b| {
                    let refuses = |node: &str| refused.get(node).is_some_and(|u| *u > now);
                    let all_reported = views.iter().all(|(node, view)| {
                        b.readings.contains_key(node)
                            || view.bluetooth_off
                            || view.full
                            || !nodes.get(node).is_some_and(|n| n.capable)
                            || refuses(node)
                    });
                    if all_reported {
                        return true;
                    }
                    let window_over = now.saturating_duration_since(b.started) >= rules.window;
                    if !window_over || !may_wait {
                        return window_over;
                    }
                    let best = b
                        .readings
                        .iter()
                        .filter_map(|(node, readings)| {
                            let view = views.get(node)?;
                            let usable = !view.bluetooth_off && !view.full && !refuses(node);
                            usable.then(|| average(readings) + i16::from(view.offset_db))
                        })
                        .max();
                    if best.is_none_or(|best| best >= rules.weak_level) {
                        return true;
                    }
                    let until = *b
                        .until
                        .get_or_insert(b.started + rules.window + rules.weak_wait);
                    now >= until
                });
            if !due {
                continue;
            }
            let Some(burst) = device.burst.take() else {
                continue;
            };
            device.refused.retain(|_, until| *until > now);
            if wished.is_none() {
                if let Some(wish) = device.wish.as_mut().filter(|w| w.waiting(now)) {
                    if wish.only_others(now) {
                        continue; // the wished node may hear its next adverts
                    }
                    missed.push((*address, wish.node.clone()));
                }
            }
            let heard: Vec<Heard> = burst
                .readings
                .iter()
                .map(|(node, readings)| {
                    let view = views.get(node);
                    let average = average(readings);
                    let skip = match view {
                        None => Some("gone"),
                        Some(v) if v.bluetooth_off => Some("Bluetooth off"),
                        Some(v) if v.full => Some("full"),
                        Some(_) if device.refused.contains_key(node) => Some("refused it"),
                        Some(_) => None,
                    };
                    Heard {
                        node: node.clone(),
                        average,
                        corrected: average + i16::from(view.map_or(0, |v| v.offset_db)),
                        usb: view.is_some_and(|v| v.usb),
                        skip,
                    }
                })
                .collect();
            let kind = rules.kinds.get(address).copied().unwrap_or(Kind::Unknown);
            let decision = match wished {
                Some(node) => Decision {
                    ranked: vec![node.clone()],
                    node: Some(node),
                    why: Why::Asked,
                },
                None => choose_preferring(
                    &heard,
                    device.last_node.as_deref(),
                    rules,
                    rules.wired.for_kind(kind),
                ),
            };
            let unheard: Vec<(String, &'static str)> = views
                .iter()
                .filter(|(node, _)| !burst.readings.contains_key(*node))
                .map(|(node, view)| {
                    let why = if view.bluetooth_off {
                        "Bluetooth off"
                    } else if !nodes.get(node).is_some_and(|n| n.capable) {
                        "needs firmware 0.11"
                    } else if view.full {
                        "full"
                    } else if device.refused.contains_key(node) {
                        "refused it"
                    } else {
                        DIDNT_HEAR
                    };
                    (node.clone(), why)
                })
                .collect();
            let silent = unheard
                .iter()
                .filter(|(_, why)| *why == DIDNT_HEAR)
                .map(|(node, _)| node.clone())
                .collect();
            if let Some(node) = &decision.node {
                let setting = Setting {
                    unheard,
                    last: device.last_node.clone(),
                    margin_db: rules.prefer_last.then_some(rules.margin_db),
                };
                device.pending = Some(Pending {
                    node: node.clone(),
                    address_type: burst.address_type,
                    sent: now,
                    rest: decision.ranked.iter().skip(1).cloned().collect(),
                    heard: heard.clone(),
                    setting: setting.clone(),
                    waited_longer: burst.until.is_some(),
                    late: Vec::new(),
                });
                device.choice = Some(Choice {
                    node: node.clone(),
                    heard: heard.clone(),
                    setting,
                    why: decision.why.clone(),
                    at: now,
                });
            }
            out.push(Decided {
                address: *address,
                address_type: burst.address_type,
                node: decision.node,
                why: decision.why,
                heard,
                silent,
                waited: now.saturating_duration_since(burst.started),
            });
        }
        out
    }

    /// A node answered `CONNECT_FAILED`: it's skipped for a while (after a
    /// timeout, only from the second in a row), and the next best node is
    /// tried at once if it still hears the device.
    pub fn connect_failed(
        &mut self,
        node: &str,
        address: Address,
        status: u8,
        now: Instant,
        views: &BTreeMap<String, NodeView>,
    ) -> Option<Decided> {
        let device = self.devices.entry(address).or_default();
        let timeouts = if status == FAILED_TIMED_OUT {
            let count = device.timeouts.entry(node.to_owned()).or_default();
            *count = count.saturating_add(1);
            *count
        } else {
            TIMEOUTS_BEFORE_SKIP
        };
        if timeouts >= TIMEOUTS_BEFORE_SKIP {
            device.timeouts.remove(node);
            device
                .refused
                .insert(node.to_owned(), now + REFUSED_AFTER_FAILURE);
        }
        push_event(device, "connect_failed", node, None, status, now);
        let pending = device.pending.take_if(|p| p.node == node)?;
        if status == FAILED_TIMED_OUT {
            device.wait_was_in_vain(&pending, now);
        }
        let next = pending.rest.iter().find(|n| {
            views.get(*n).is_some_and(|v| !v.bluetooth_off && !v.full)
                && !device.refused.get(*n).is_some_and(|until| *until > now)
                && device
                    .heard
                    .get(*n)
                    .is_some_and(|at| now.saturating_duration_since(*at) <= STILL_ADVERTISING)
        })?;
        let next = next.clone();
        let rest = pending
            .rest
            .iter()
            .filter(|n| **n != next)
            .cloned()
            .collect();
        device.choice = Some(Choice {
            node: next.clone(),
            heard: pending.heard.clone(),
            setting: pending.setting.clone(),
            why: Why::Next,
            at: now,
        });
        device.pending = Some(Pending {
            node: next.clone(),
            sent: now,
            rest,
            ..pending.clone()
        });
        Some(Decided {
            address,
            address_type: pending.address_type,
            node: Some(next),
            why: Why::Next,
            heard: pending.heard,
            silent: Vec::new(),
            waited: Duration::ZERO,
        })
    }

    /// A node dropped a Classic device's weak new link and refuses it for
    /// `seconds`.
    pub fn link_weak(&mut self, node: &str, address: Address, rssi: i8, seconds: u8, now: Instant) {
        let device = self.devices.entry(address).or_default();
        device.refused.insert(
            node.to_owned(),
            now + Duration::from_secs(u64::from(seconds)),
        );
        push_event(device, "link_weak", node, Some(rssi), seconds, now);
    }

    /// A node let go of a device whose link stayed weak. It stays a
    /// candidate: the device may come back to it if it's still the best.
    pub fn handoff(&mut self, node: &str, address: Address, rssi: i8, seconds: u8, now: Instant) {
        let device = self.devices.entry(address).or_default();
        device.handoff_at = Some(now);
        push_event(device, "handoff", node, Some(rssi), seconds, now);
    }

    /// The `CONNECT`s given up on since the last call: device and node.
    pub fn take_gave_up(&mut self) -> Vec<(Address, String)> {
        std::mem::take(&mut self.gave_up)
    }

    /// The `CONNECT`s whose link didn't hold since the last call.
    pub fn take_fell_through(&mut self) -> Vec<(Address, String, Duration)> {
        std::mem::take(&mut self.fell_through)
    }

    /// The nodes that heard a device too late since the last call.
    pub fn take_late(&mut self) -> Vec<Late> {
        std::mem::take(&mut self.late)
    }

    /// The wishes given up since the last call: device and node. The other
    /// servers must know before the device is connected elsewhere, or they
    /// drop it.
    pub fn take_missed(&mut self) -> Vec<(Address, String)> {
        std::mem::take(&mut self.missed)
    }

    /// Another server's node reported (this server chooses for the
    /// cluster): it counts as a capable node while it keeps reporting.
    pub fn remote_node(&mut self, node: &str, server: &str, view: NodeView, now: Instant) {
        self.nodes.entry(node.to_owned()).or_default().capable = true;
        self.remote
            .insert(node.to_owned(), (server.to_owned(), view, now));
    }

    /// Another server lists this node as one that can take a device: it's
    /// waited for like one of ours, though it may not have reported yet.
    pub fn remote_listed(&mut self, node: &str) {
        self.nodes.entry(node.to_owned()).or_default().capable = true;
    }

    /// The server holding `node`, if it's another server's.
    #[must_use]
    pub fn remote_server(&self, node: &str) -> Option<String> {
        self.remote.get(node).map(|(server, _, _)| server.clone())
    }

    /// Other servers' nodes heard from lately, with how they were.
    #[must_use]
    pub fn remote_views(&self, now: Instant) -> Vec<(String, NodeView)> {
        self.remote
            .iter()
            .filter(|(_, (_, _, at))| now.saturating_duration_since(*at) <= REMOTE_NODE_FRESH)
            .map(|(node, (_, view, _))| (node.clone(), view.clone()))
            .collect()
    }

    /// A device connected through `node` (chosen or not).
    pub fn connected(&mut self, node: &str, address: Address, now: Instant) {
        let device = self.devices.entry(address).or_default();
        device.last_node = Some(node.to_owned());
        device.timeouts.clear();
        device.no_weak_wait = None;
        device.pending = None;
        device.burst = None;
        // Met on the node of a server too old to say so.
        device.wish.take_if(|w| w.node == node);
        if device.choice.as_ref().is_some_and(|c| {
            c.node != node || now.saturating_duration_since(c.at) > CONNECT_GIVE_UP
        }) {
            device.choice = None; // it came another way (Classic, or first come)
        }
    }

    /// The device is to connect through `node` next; `""`: no longer.
    pub fn wish(&mut self, address: Address, node: &str, now: Instant) {
        let device = self.devices.entry(address).or_default();
        if node.is_empty() {
            device.wish = None;
            return;
        }
        device.refused.remove(node);
        device.timeouts.remove(node);
        device.burst = None;
        device.wish = Some(Wish::new(node, now));
    }

    /// The node the device at `address` was last wished onto, if any.
    #[must_use]
    pub fn wished(&self, address: &Address) -> Option<String> {
        let wish = self.devices.get(address)?.wish.as_ref()?;
        Some(wish.node.clone())
    }

    /// The device connected through `node`, which can drop it again or not
    /// (`can_drop`): what its wish says of that; `None` without one.
    pub fn wish_connected(
        &mut self,
        node: &str,
        address: &Address,
        can_drop: bool,
        now: Instant,
    ) -> Option<Came> {
        let device = self.devices.get_mut(address)?;
        let wish = device.wish.as_mut()?;
        if wish.node == node {
            device.wish = None;
            return Some(Came::Met);
        }
        if !wish.waiting(now) {
            return None;
        }
        let wished = wish.node.clone();
        if can_drop && wish.drop_again(now) {
            // Its next adverts count at once.
            device.pending = None;
            device.burst = None;
            return Some(Came::Drop(wished));
        }
        wish.miss(now);
        Some(Came::Missed(wished))
    }

    /// Another server dropped the device again, for its wish for `node`.
    pub fn wish_dropped(&mut self, address: &Address, node: &str) {
        let Some(device) = self.devices.get_mut(address) else {
            return;
        };
        if let Some(wish) = device.wish.as_mut().filter(|w| w.node == node) {
            wish.dropped();
        }
        device.pending = None;
        device.burst = None;
    }

    /// Another server gave up the device's wish for `node`.
    pub fn wish_missed(&mut self, address: &Address, node: &str, now: Instant) {
        let wish = self.devices.get_mut(address).and_then(|d| d.wish.as_mut());
        if let Some(wish) = wish.filter(|w| w.node == node) {
            wish.miss(now);
        }
    }

    /// The wishes the window shows, but the newest: device and node.
    #[must_use]
    pub fn wishes(&self, now: Instant) -> Vec<(Address, String)> {
        let wishes = self
            .devices
            .iter()
            .filter_map(|(a, d)| Some((a, d.wish.as_ref()?)));
        wishes
            .filter(|(_, w)| w.settled(now) && w.state(now).is_some())
            .map(|(a, w)| (*a, w.node.clone()))
            .collect()
    }

    /// Whether the device was handed off in the last few seconds.
    #[must_use]
    pub fn handed_off_recently(&self, address: &Address, now: Instant) -> bool {
        self.devices
            .get(address)
            .and_then(|d| d.handoff_at)
            .is_some_and(|at| now.saturating_duration_since(at) <= HANDOFF_RECENT)
    }

    /// The settings to send a node that listed `listed`: the room keys it
    /// lists whose value differs from `wanted`, unless the same were sent
    /// this session already (so a value the node refuses isn't sent in a
    /// loop).
    pub fn settings_for(
        &mut self,
        node: &str,
        listed: &[NodeSetting],
        wanted: &[NodeSetting],
    ) -> Option<Message> {
        let entry = self.nodes.get_mut(node).filter(|n| n.capable)?;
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
        if send.is_empty() || entry.pushed.as_ref() == Some(&send) {
            return None;
        }
        entry.pushed = Some(send.clone());
        Some(Message::NodeSettings(send))
    }

    /// The `HANDOFF_OVERRIDES` to send a node: `wanted`, if it takes them
    /// (`lists_kinds`: it lists key 0x0E) and wasn't sent the same list this
    /// session. The first list of a session is sent even if empty, since the
    /// node may still hold one from before.
    pub fn overrides_for(
        &mut self,
        node: &str,
        lists_kinds: bool,
        wanted: &[HandoffOverride],
    ) -> Option<Message> {
        let entry = self.nodes.get_mut(node).filter(|n| n.capable)?;
        if !lists_kinds || entry.overrides.as_deref() == Some(wanted) {
            return None;
        }
        entry.overrides = Some(wanted.to_vec());
        Some(Message::HandoffOverrides(wanted.to_vec()))
    }

    /// The settings changed: every node may be sent them again.
    pub fn settings_changed(&mut self) {
        for node in self.nodes.values_mut() {
            node.pushed = None;
        }
    }

    /// The device's last choice (`room`) and recent events (`room_events`)
    /// for its detail, with node names from `name`.
    #[must_use]
    pub fn json(
        &self,
        address: &Address,
        now: Instant,
        name: &dyn Fn(&str) -> String,
    ) -> (Value, Value) {
        let Some(device) = self.devices.get(address) else {
            return (Value::Null, json!([]));
        };
        let choice = device.choice.as_ref().map(|c| {
            json!({
                "node": c.node,
                "node_name": name(&c.node),
                "why": why_text(&c.why, name),
                "readings": c.heard.iter().map(|h| json!({
                    "node": h.node,
                    "node_name": name(&h.node),
                    "dbm": h.average,
                    "corrected": h.corrected,
                    "skipped": h.skip,
                    "usb": h.usb,
                })).collect::<Vec<_>>(),
                "unheard": c.setting.unheard.iter().map(|(node, why)| json!({
                    "node": node,
                    "node_name": name(node),
                    "why": why,
                })).collect::<Vec<_>>(),
                "last": c.setting.last,
                "margin_db": c.setting.margin_db,
                "ago_s": now.saturating_duration_since(c.at).as_secs(),
            })
        });
        let events: Vec<Value> = device
            .events
            .iter()
            .rev()
            .filter(|e| now.saturating_duration_since(e.at) <= EVENTS_FOR)
            .map(|e| {
                json!({
                    "kind": e.kind,
                    "node": e.node,
                    "node_name": name(&e.node),
                    "rssi": e.rssi,
                    "seconds": (e.kind != "connect_failed").then_some(e.value),
                    "status": (e.kind == "connect_failed").then(|| failed_text(e.value)),
                    "ago_s": now.saturating_duration_since(e.at).as_secs(),
                })
            })
            .collect();
        (json!(choice), json!(events))
    }
}

/// A decision made: the `CONNECT` to send (if a node was chosen) and what to
/// log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decided {
    /// The device.
    pub address: Address,
    /// Its LE address type.
    pub address_type: u8,
    /// The node chosen, if any could take it.
    pub node: Option<String>,
    /// Why.
    pub why: Why,
    /// Every node's readings.
    pub heard: Vec<Heard>,
    /// The nodes that could have taken it but didn't hear it in time.
    pub silent: Vec<String>,
    /// How long readings were collected.
    pub waited: Duration,
}

impl Decided {
    /// The `CONNECT` to send, and to which node.
    #[must_use]
    pub fn connect(&self) -> Option<(String, Message)> {
        self.node.clone().map(|node| {
            (
                node,
                Message::Connect {
                    address_type: self.address_type,
                    address: self.address,
                },
            )
        })
    }

    /// The decision as a log line: each node's reading, which didn't hear it
    /// in the time waited, the choice and why.
    #[must_use]
    pub fn text(&self, device: &str, name: &dyn Fn(&str) -> String) -> String {
        let mut readings: Vec<String> = self
            .heard
            .iter()
            .map(|h| {
                let mut text = format!("{} {} dBm", name(&h.node), h.average);
                if h.corrected != h.average {
                    text += &format!(
                        " ({:+} dB correction: {})",
                        h.corrected - h.average,
                        h.corrected
                    );
                }
                if let Some(skip) = h.skip {
                    text += &format!(", skipped: {skip}");
                }
                text
            })
            .collect();
        if !self.silent.is_empty() {
            let names: Vec<String> = self.silent.iter().map(|n| name(n)).collect();
            readings.push(format!(
                "{} {DIDNT_HEAR} within {} ms",
                names.join(", "),
                self.waited.as_millis()
            ));
        }
        match &self.node {
            Some(node) => format!(
                "{device}: {} -> {} ({})",
                readings.join("; "),
                name(node),
                why_text(&self.why, name)
            ),
            None => format!(
                "{device}: {} -> no node can take it now",
                readings.join("; ")
            ),
        }
    }
}

// =============================================================================
// Helpers
// =============================================================================

/// The average of a node's readings, dBm (rounded down).
fn average(readings: &[i8]) -> i16 {
    let sum: i32 = readings.iter().copied().map(i32::from).sum();
    let count = i32::try_from(readings.len().max(1)).unwrap_or(i32::MAX);
    i16::try_from(sum.div_euclid(count)).unwrap_or(i16::MIN)
}

fn push_event(
    device: &mut DeviceRoom,
    kind: &'static str,
    node: &str,
    rssi: Option<i8>,
    value: u8,
    at: Instant,
) {
    if device.events.len() >= MAX_EVENTS {
        device.events.pop_front();
    }
    device.events.push_back(RoomEvent {
        kind,
        node: node.to_owned(),
        rssi,
        value,
        at,
    });
}

/// A node as another server's status lists it, if it can take a device by
/// signal ([`takes_devices`]).
fn listed_view(node: &Value) -> Option<(String, NodeView)> {
    if !takes_devices(node) {
        return None;
    }
    let most = node["max_devices"].as_u64().unwrap_or(u64::MAX);
    let view = NodeView {
        name: node["name"].as_str().unwrap_or_default().to_owned(),
        offset_db: 0, // comes with its report
        usb: node["link"] == "usb",
        bluetooth_off: false,
        full: node["devices"].as_u64().is_some_and(|n| n >= most),
    };
    Some((node["serial"].as_str()?.to_owned(), view))
}

/// Whether a node, as another server's status lists it, can take a device by
/// signal: connected there, on firmware 0.11, with its Bluetooth on.
fn takes_devices(node: &Value) -> bool {
    let firmware: Vec<u8> = node["firmware"]
        .as_str()
        .unwrap_or_default()
        .split('.')
        .filter_map(|n| n.parse().ok())
        .collect();
    node["plugged_in"] == true
        && node["bluetooth"]["enabled"] != false
        && firmware.as_slice() >= ROOM_FIRMWARE.as_slice()
}

fn why_text(why: &Why, name: &dyn Fn(&str) -> String) -> String {
    match why {
        Why::Only => "the only node that could take it".into(),
        Why::Strongest => "strongest signal".into(),
        Why::KeptLast { best } => format!(
            "the node it used last; {} wasn't better by the margin",
            name(best)
        ),
        Why::Wired { best } => format!(
            "plugged into a PC and heard well enough; preferred over {} on Wi-Fi",
            name(best)
        ),
        Why::Next => "the first choice failed; next best".into(),
        Why::Asked => "you chose it".into(),
    }
}

// =============================================================================
// Public API: on the shared state
// =============================================================================

impl Shared {
    /// The room state, locked.
    pub fn rooms(&self) -> MutexGuard<'_, Rooms> {
        self.rooms.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The rules from the settings.
    #[must_use]
    pub fn room_rules(&self) -> Rules {
        let mut rules = Rules::from_settings(&self.config().settings.roaming);
        if rules.wired != Wired::default() {
            rules.kinds = self
                .model()
                .devices
                .iter()
                .filter_map(|d| {
                    let address = crate::hex::address(&d.address)?;
                    Some((address, hid_kind::Kind::from_word(d.kind)))
                })
                .collect();
        }
        rules
    }

    /// Starts the thread that decides when each window ends. Runs for the
    /// life of the service.
    pub fn start_rooms(shared: &Arc<Self>) {
        let (wake, woken) = mpsc::channel::<()>();
        *shared
            .room_wake
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(wake);
        // Other servers' room messages (choosing across the cluster).
        let weak = Arc::downgrade(shared);
        shared
            .computers()
            .set_room_handler(Arc::new(move |from, body| {
                if let Some(shared) = weak.upgrade() {
                    shared.room_from_cluster(from, body);
                }
            }));
        let shared = shared.clone();
        let spawned = thread::Builder::new()
            .name("rooms".into())
            .spawn(move || loop {
                let now = Instant::now();
                let next = shared.rooms_tick(now);
                let wait = next.map_or(Duration::from_secs(1), |at| {
                    at.saturating_duration_since(Instant::now())
                        .min(Duration::from_secs(1))
                });
                match woken.recv_timeout(wait) {
                    Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            });
        if let Err(e) = spawned {
            warn!("rooms: can't start the room chooser: {e}");
        }
    }

    /// Decides what's due; returns when to look again.
    pub fn rooms_tick(&self, now: Instant) -> Option<Instant> {
        self.identity_tick(now);
        self.pairing_tick(now);
        self.look_elsewhere(now);
        self.wishes_met(now);
        let rules = self.room_rules();
        let mut views = self.node_views();
        if self.computers().room_chooser().is_some() {
            // This server's nodes are another's to choose. Only a server
            // that can't reach that one asks here, for its own nodes.
            let own = self.outputs();
            views.retain(|node, _| !own.contains_key(node));
        }
        let (decided, gave_up, fell_through, missed, late, next) = {
            let mut rooms = self.rooms();
            let decided = rooms.tick(now, &rules, &views);
            let (gave_up, missed) = (rooms.take_gave_up(), rooms.take_missed());
            let late = rooms.take_late();
            let fell_through = rooms.take_fell_through();
            let next = rooms.next_due(&rules);
            (decided, gave_up, fell_through, missed, late, next)
        };
        // Before the CONNECTs, so that no server drops what they connect.
        for (address, node) in missed {
            self.tell_wish_missed(&address, &node);
        }
        for (address, node) in gave_up {
            let name = views
                .get(&node)
                .map_or_else(|| node.clone(), |v| v.name.clone());
            info!(
                "rooms: {} didn't connect through {name} within {} s, and the node said nothing; given up",
                self.device_label(&address),
                CONNECT_GIVE_UP.as_secs()
            );
        }
        for (address, node, after) in fell_through {
            let name = views
                .get(&node)
                .map_or_else(|| node.clone(), |v| v.name.clone());
            info!(
                "rooms: {}: its link through {name} didn't hold ({name} heard it calling again after {} ms); choosing again",
                self.device_label(&address),
                after.as_millis()
            );
        }
        for late in late {
            let name = views
                .get(&late.node)
                .map_or_else(|| late.node.clone(), |v| v.name.clone());
            info!(
                "rooms: {}: {name} first heard it {} ms after the choice ({} dBm)",
                self.device_label(&late.address),
                late.after.as_millis(),
                late.rssi
            );
        }
        for decision in decided {
            self.carry_out(&decision, &views);
        }
        next
    }

    /// Logs a decision and sends its `CONNECT`.
    fn carry_out(&self, decision: &Decided, views: &BTreeMap<String, NodeView>) {
        let name = |n: &str| {
            views
                .get(n)
                .map_or_else(|| n.to_owned(), |v| v.name.clone())
        };
        let device = self.device_label(&decision.address);
        info!("rooms: {}", decision.text(&device, &name));
        if let Some((node, message)) = decision.connect() {
            let elsewhere = self.rooms().remote_server(&node);
            let sent = match elsewhere {
                // Another server's node: that server sends the CONNECT.
                Some(server) if !self.outputs().contains_key(&node) => self.computers().send_room(
                    &server,
                    &json!({
                        "k": "connect",
                        "node": node,
                        "address": address_text(&decision.address),
                        "address_type": decision.address_type,
                    }),
                ),
                _ => self
                    .outputs()
                    .get(&node)
                    .is_some_and(|o| o.send(message).is_ok()),
            };
            if !sent {
                debug!("rooms: node {node} has just gone");
            }
        }
    }

    /// Passes something about one of this server's nodes to the server
    /// that chooses rooms for the cluster; whether it went (if not, this
    /// server handles it itself).
    fn to_chooser(&self, body: &Value) -> bool {
        match self.computers().room_chooser() {
            Some(chooser) => self.computers().send_room(&chooser, body),
            None => false,
        }
    }

    /// A "room" message from another server (`from`).
    pub fn room_from_cluster(&self, from: &str, body: &Value) {
        let text = |f: &str| body.get(f).and_then(Value::as_str).unwrap_or_default();
        let number = |f: &str| body.get(f).and_then(Value::as_i64).unwrap_or_default();
        let node = text("node").to_owned();
        let Some(address) = crate::hex::address(text("address")) else {
            return;
        };
        let small = |v: i64| u8::try_from(v).unwrap_or_default();
        let signed = |v: i64| i8::try_from(v).unwrap_or(i8::MIN);
        let now = Instant::now();
        match text("k") {
            // To the chooser: one of `from`'s nodes heard a device.
            "adv" => {
                let Ok(view) = serde_json::from_value::<NodeView>(body["view"].clone()) else {
                    return;
                };
                let connected = body["connected"] == true || self.connected_anywhere(&address);
                let open = {
                    let mut rooms = self.rooms();
                    rooms.remote_node(&node, from, view, now);
                    rooms.advert(
                        &node,
                        small(number("address_type")),
                        address,
                        signed(number("rssi")),
                        connected,
                        now,
                    )
                };
                if open {
                    self.wake_rooms();
                }
            }
            // From the chooser: connect through one of this server's nodes.
            "connect" => {
                let message = Message::Connect {
                    address_type: small(number("address_type")),
                    address,
                };
                let sent = self
                    .outputs()
                    .get(&node)
                    .is_some_and(|o| o.send(message).is_ok());
                if !sent {
                    debug!("rooms: node {node} has just gone");
                }
            }
            // To the chooser: what became of a choice, or of a link.
            "failed" => {
                let views = self.node_views();
                let next = self.rooms().connect_failed(
                    &node,
                    address,
                    small(number("status")),
                    now,
                    &views,
                );
                if let Some(next) = next {
                    self.carry_out(&next, &views);
                }
            }
            "connected" => self.rooms().connected(&node, address, now),
            // To every server: the owner chose a node for the device.
            "wish" if node.is_empty() => self.rooms().wish(address, "", now),
            "wish" => self.wish_made(&address_text(&address), &node),
            "wish_drop" => self.rooms().wish_dropped(&address, &node),
            "wish_missed" => self.rooms().wish_missed(&address, &node, now),
            "weak" => self.rooms().link_weak(
                &node,
                address,
                signed(number("rssi")),
                small(number("seconds")),
                now,
            ),
            "handoff" => self.rooms().handoff(
                &node,
                address,
                signed(number("rssi")),
                small(number("seconds")),
                now,
            ),
            _ => {}
        }
    }

    /// Whether the device is connected through any server's node.
    fn connected_anywhere(&self, address: &Address) -> bool {
        let text = address_text(address);
        let here = self
            .model()
            .devices
            .iter()
            .any(|d| d.address == text && d.connected);
        here || self.computers().holder_of_device(&text).is_some()
    }

    /// What's known of every node to choose from: this server's, and, when
    /// it chooses for the cluster, other servers' too. Those that reported
    /// lately are as they said then, the rest as their server lists them:
    /// left out, this server's own node would get every device it hears
    /// first, as the only one there.
    fn node_views(&self) -> BTreeMap<String, NodeView> {
        let mut views = self.own_node_views();
        // Whoever reports here asks this server to choose, also while it
        // isn't the one that chooses for its own nodes: two servers that
        // reach this one may not reach each other.
        for (node, view) in self.rooms().remote_views(Instant::now()) {
            views.entry(node).or_insert(view);
        }
        if self.computers().room_chooser().is_none() {
            let status = self.computers().remote_status();
            let listed = status
                .iter()
                .filter_map(|(_, _, status)| status["nodes"].as_array())
                .flatten()
                .filter_map(listed_view);
            for (node, view) in listed {
                if let Entry::Vacant(entry) = views.entry(node) {
                    self.rooms().remote_listed(entry.key());
                    entry.insert(view);
                }
            }
        }
        views
    }

    /// What's known of every connected node of this server.
    fn own_node_views(&self) -> BTreeMap<String, NodeView> {
        let connected: Vec<String> = self
            .outputs()
            .keys()
            // A link to another server is kept like a node, but hears nothing.
            .filter(|serial| !crate::computers::is_computer_id(serial))
            .cloned()
            .collect();
        self.views_of(&connected)
    }

    /// What's known of `serial`, if it's a connected node of this server.
    fn connected_view(&self, serial: &str) -> Option<NodeView> {
        let connected = self.outputs().contains_key(serial);
        connected
            .then(|| self.views_of(&[serial.to_owned()]).remove(serial))
            .flatten()
    }

    /// What's known of these connected nodes of this server.
    fn views_of(&self, connected: &[String]) -> BTreeMap<String, NodeView> {
        let names: BTreeMap<String, (String, i8)> = {
            let config = self.config();
            connected
                .iter()
                .map(|s| {
                    let offset = config.nodes.get(s).map_or(0, |n| n.signal_offset_db);
                    (s.clone(), (super::node_name(&config, s), offset))
                })
                .collect()
        };
        let limits: BTreeMap<String, Option<u8>> = {
            let radio = self.radio();
            connected
                .iter()
                .map(|s| (s.clone(), radio.max_devices(s)))
                .collect()
        };
        let model = self.model();
        connected
            .iter()
            .map(|serial| {
                let state = model.nodes.iter().find(|n| n.serial == *serial);
                let max = limits
                    .get(serial)
                    .copied()
                    .flatten()
                    .or(state.map(|n| n.max_devices))
                    .unwrap_or(u8::MAX);
                let (name, offset_db) = names.get(serial).cloned().unwrap_or_default();
                let view = NodeView {
                    name,
                    offset_db,
                    usb: state.is_some_and(|n| n.link == Link::Usb),
                    bluetooth_off: state.is_some_and(|n| n.bluetooth == Some(false)),
                    full: state.is_some_and(|n| n.devs.len() >= usize::from(max)),
                };
                (serial.clone(), view)
            })
            .collect()
    }

    /// A device's name for the log: the owner's, else its remembered or
    /// bond name, else its address.
    pub fn device_label(&self, address: &Address) -> String {
        let text = address_text(address);
        let named = {
            let config = self.config();
            let named = config.devices.get(&text).and_then(|d| d.name.clone());
            named.filter(|name| !name.trim().is_empty())
        };
        if let Some(name) = named {
            return name;
        }
        if let Some(name) = self.model().remembered.get(&text) {
            return name.clone();
        }
        self.bonds()
            .entry(address)
            .map(|e| e.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or(text)
    }

    /// The name of device `dev` on `node` for the start of a log line
    /// (`"Name" `), or nothing if it isn't known.
    pub fn name_at(&self, node: &str, dev: u8) -> String {
        let address = self.model().device_at(node, dev).map(|d| d.address.clone());
        address
            .and_then(|text| crate::hex::address(&text))
            .map_or_else(String::new, |a| format!("\"{}\" ", self.device_label(&a)))
    }

    /// A node said `HELLO`: one on 0.11+ is put in mode 1 (unless choosing
    /// by signal is off).
    pub fn room_hello(&self, serial: &str, firmware: [u8; 3]) {
        let capable = self.rooms().node_hello(serial, firmware);
        self.room_nodes_changed();
        if capable && self.config().settings.roaming.by_signal {
            debug!("node {serial}: the service chooses its LE connections");
            self.send_to_node(serial, Message::Arbitration { mode: 1 });
        }
    }

    /// A node's session ended.
    pub fn room_gone(&self, serial: &str) {
        self.rooms().node_gone(serial);
        self.room_nodes_changed();
    }

    /// A node came, went or switched its Bluetooth: each node may hand weak
    /// devices off only while another could take them.
    pub fn room_nodes_changed(&self) {
        let nodes: Vec<String> = self.outputs().keys().cloned().collect();
        for node in &nodes {
            self.room_settings_listed(node);
        }
    }

    /// Notes whether another server of the cluster has a node that could take
    /// a device handed off here; when that changes, this server's nodes are
    /// told whether to hand off.
    fn look_elsewhere(&self, now: Instant) {
        {
            let mut rooms = self.rooms();
            let due = rooms
                .elsewhere_at
                .is_none_or(|at| now.saturating_duration_since(at) >= ELSEWHERE_EVERY);
            if !due {
                return;
            }
            rooms.elsewhere_at = Some(now);
        }
        let elsewhere = self
            .computers()
            .remote_status()
            .iter()
            .filter_map(|(_, _, status)| status["nodes"].as_array())
            .flatten()
            .any(takes_devices);
        let changed = std::mem::replace(&mut self.rooms().elsewhere, elsewhere) != elsewhere;
        if changed {
            self.room_nodes_changed();
        }
    }

    /// Whether another connected node could take a device `serial` hands
    /// off: one that lets the service choose, with its Bluetooth on, on this
    /// server or another of the cluster (one server chooses for them all).
    fn another_could_take(&self, serial: &str) -> bool {
        if self.rooms().elsewhere {
            return true;
        }
        let others: Vec<String> = self
            .outputs()
            .keys()
            .filter(|n| *n != serial)
            .cloned()
            .collect();
        others.iter().any(|other| {
            let off = self
                .model()
                .nodes
                .iter()
                .any(|n| n.serial == *other && n.bluetooth == Some(false));
            !off && self.rooms().capable(other)
        })
    }

    /// A node sent its settings: the room settings it lists are brought in
    /// line with the service's. With no other node to take them, devices
    /// aren't handed off whatever the settings say: it would only drop them.
    pub fn room_settings_listed(&self, serial: &str) {
        let _sending = self
            .room_sending
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut roaming = self.config().settings.roaming.clone();
        roaming.handoff = roaming.handoff && self.another_could_take(serial);
        let wanted = wanted_settings(&roaming);
        let Some(listed) = self.radio().settings(serial) else {
            return;
        };
        let send = self.rooms().settings_for(serial, &listed, &wanted);
        if let Some(message) = send {
            debug!("node {serial}: sending the room settings");
            self.send_to_node(serial, message);
        }
        self.room_overrides_listed(serial);
    }

    /// Whether a node lists key 0x0E (firmware 0.11.18): it moves by kind
    /// and takes `HANDOFF_OVERRIDES`. `None` before it has listed its
    /// settings.
    fn moves_by_kind(&self, serial: &str) -> Option<bool> {
        self.radio()
            .settings(serial)
            .map(|list| list.iter().any(|s| s.key == setting::HANDOFF_KINDS))
    }

    /// Sends a node each device's own choice for moving, if it takes them
    /// and doesn't have this list yet.
    fn room_overrides_listed(&self, serial: &str) {
        let lists_kinds = self.moves_by_kind(serial) == Some(true);
        let wanted = wanted_overrides(&self.config().handoff_choices());
        let send = self.rooms().overrides_for(serial, lists_kinds, &wanted);
        if let Some(message) = send {
            debug!(
                "node {serial}: {} device(s) with their own choice for moving",
                wanted.len()
            );
            self.send_to_node(serial, message);
        }
    }

    /// A device's own choice for moving changed: every node that takes
    /// them gets the new list.
    pub fn handoff_choices_changed(&self) {
        let nodes: Vec<String> = self.outputs().keys().cloned().collect();
        for node in &nodes {
            self.room_overrides_listed(node);
        }
    }

    /// The `roaming` settings changed: every 0.11 node gets the room
    /// settings and, if choosing by signal was turned on or off, its mode.
    pub fn roaming_changed(&self, before: &Roaming) {
        let after = self.config().settings.roaming.clone();
        let nodes: Vec<String> = self.outputs().keys().cloned().collect();
        self.rooms().settings_changed();
        for node in &nodes {
            if !self.rooms().capable(node) {
                continue;
            }
            if before.by_signal != after.by_signal {
                self.send_to_node(
                    node,
                    Message::Arbitration {
                        mode: u8::from(after.by_signal),
                    },
                );
            }
            self.room_settings_listed(node);
        }
    }

    /// Whether the owner has paired the Switch 2 controller at `address`
    /// (or is pairing it now). These don't bond, and a node connects any
    /// whose advert names the shared Bluetooth address, which anyone in
    /// range can read and copy: so one never paired here is refused.
    #[must_use]
    pub fn switch2_known(&self, address: &Address) -> bool {
        let text = address_text(address);
        // One lock at a time.
        let pairing = self.radio().pairing_or_paired(address);
        // Shared by every server, so forgetting it on one is enough. A saved
        // name or settings can be left on another.
        if let Some(approved) = self.approved(&text) {
            let forgotten = self.config().forgotten.contains_key(&text);
            return pairing || (approved && !forgotten);
        }
        let named = self.model().remembered.contains_key(&text);
        let config = self.config();
        let kept = config.devices.contains_key(&text);
        // It has no bond to delete: forgetting it is what keeps it out.
        let forgotten = config.forgotten.contains_key(&text);
        pairing || (!forgotten && (named || kept))
    }

    /// Has node `serial` forget the Switch 2 controller at `address`, which
    /// it still connects by itself: it was forgotten on another server, or
    /// while this node was off. It has no bond whose removal would tell it.
    fn switch2_forget_on(&self, serial: &str, address: &Address) {
        if self.approved(&address_text(address)) == Some(false) {
            self.send_to_node(serial, Message::BondDelete { address: *address });
        }
    }

    /// Drops the connected Switch 2 controllers that were forgotten, here or
    /// on another server. About once a second.
    pub(super) fn drop_forgotten_switch2(&self) {
        let connected: Vec<(String, Address)> = {
            let model = self.model();
            let gen2 = model.devices.iter().filter(|d| {
                d.connected && d.transport == "le" && gen2::is_product(d.vendor_id, d.product_id)
            });
            gen2.filter_map(|d| Some((d.node.clone()?, crate::hex::address(&d.address)?)))
                .filter(|(node, _)| !crate::computers::is_computer_id(node))
                .collect()
        };
        for (node, address) in connected {
            if !self.switch2_known(&address) {
                self.switch2_forget_on(&node, &address);
            }
        }
    }

    /// A Switch 2 controller connected that may: forgets of it still on
    /// their way are off.
    pub fn switch2_taken(&self, address: &Address) {
        self.rooms().told_switch2.retain(|(_, a)| a != address);
        let mut book = self.bonds();
        if book.keep(address) {
            let outcome = crate::tunnel::bonds::Outcome {
                changed: true,
                ..Default::default()
            };
            self.apply_bonds(&book, outcome);
        }
    }

    /// The pairing that has a Switch 2 controller remember node `serial`, if
    /// it was just paired from the window (it replaces the controller's
    /// console, so never for one that only came back).
    #[must_use]
    pub fn switch2_host_pairing(
        &self,
        serial: &str,
        address: &Address,
        now: Instant,
    ) -> Option<HostPairing> {
        if !self.radio().wants_host(address) {
            return None;
        }
        let Some(host) = self.identity().active_address(serial) else {
            warn!(
                "node {serial}: its Bluetooth address isn't known, so {} can't remember it",
                address_text(address)
            );
            self.radio().host_ended(address, false);
            return None;
        };
        let (mut key, mut challenge) = ([0; 16], [0; 16]);
        if let Err(e) = getrandom::fill(&mut key).and_then(|()| getrandom::fill(&mut challenge)) {
            warn!("no random numbers for {}: {e}", address_text(address));
            self.radio().host_ended(address, false);
            return None;
        }
        Some(HostPairing::new(host, key, challenge, now))
    }

    /// The controller went before that pairing ended: it goes on when it's
    /// back.
    pub fn switch2_host_left(&self, address: &Address) {
        self.radio().host_left(address, true);
    }

    /// How that pairing ended.
    pub fn switch2_host_ended(&self, serial: &str, address: &Address, outcome: Outcome) {
        let text = address_text(address);
        match outcome {
            Outcome::Stored => {
                info!("node {serial}: {text} remembers the nodes; a button press brings it back");
            }
            Outcome::Failed(step) => warn!(
                "node {serial}: {text} doesn't remember the nodes (15/{step:02x} not taken); \
                 only its sync button brings it back"
            ),
        }
        self.radio().host_ended(address, outcome == Outcome::Stored);
    }

    /// Refuses a Switch 2 controller: its node forgets it. Says so once for
    /// each address (up to a few).
    pub fn switch2_refused(&self, serial: &str, address: &Address) {
        let tell = {
            let told = &mut self.rooms().told_switch2;
            told.len() < 64 && told.insert((serial.to_owned(), *address))
        };
        if tell {
            self.switch2_forget_on(serial, address);
        }
        let first = {
            let refused = &mut self.rooms().refused_switch2;
            refused.len() < 32 && refused.insert(*address)
        };
        if first {
            warn!(
                "node {serial}: {} says it's a Switch 2 controller of yours, but it isn't \
                 paired (or was forgotten); not connected. If it's yours, pair it on the Pair page",
                address_text(address)
            );
        }
    }

    /// Handles a room message from a node; gives back any other message.
    pub fn room_message(&self, serial: &str, message: Message) -> Option<Message> {
        let now = Instant::now();
        match message {
            Message::AdvSeen {
                address, kind: 2, ..
            } if !self.switch2_known(&address) => {
                self.switch2_refused(serial, &address);
            }
            Message::AdvSeen {
                address_type,
                address,
                rssi,
                ..
            } => {
                let text = address_text(&address);
                let connected = {
                    let mut model = self.model();
                    model.signal.record_advert(&text, serial, rssi, now);
                    model
                        .devices
                        .iter()
                        .any(|d| d.address == text && d.connected)
                };
                // In a cluster, the server that chooses for every node does.
                let forwarded = self.computers().room_chooser().is_some_and(|chooser| {
                    self.connected_view(serial).is_some_and(|view| {
                        self.computers().send_room(
                            &chooser,
                            &json!({
                                "k": "adv", "node": serial, "address": text,
                                "address_type": address_type, "rssi": rssi,
                                "connected": connected, "view": view,
                            }),
                        )
                    })
                });
                if !forwarded {
                    let open =
                        self.rooms()
                            .advert(serial, address_type, address, rssi, connected, now);
                    if open {
                        self.wake_rooms();
                    }
                }
            }
            Message::ConnectFailed {
                address, status, ..
            } => {
                let views = self.node_views();
                let name = |n: &str| {
                    views
                        .get(n)
                        .map_or_else(|| n.to_owned(), |v| v.name.clone())
                };
                info!(
                    "rooms: {} didn't connect through {}: {}",
                    self.device_label(&address),
                    name(serial),
                    failed_text(status)
                );
                let forwarded = self.to_chooser(&json!({
                    "k": "failed", "node": serial,
                    "address": address_text(&address), "status": status,
                }));
                if !forwarded {
                    let next = self
                        .rooms()
                        .connect_failed(serial, address, status, now, &views);
                    if let Some(next) = next {
                        self.carry_out(&next, &views);
                    }
                }
            }
            Message::LinkWeak {
                address,
                rssi,
                seconds,
                ..
            } => {
                info!(
                    "rooms: {}: link through {} too weak ({rssi} dBm); it refuses it for {seconds} s so another node can take it",
                    self.device_label(&address),
                    self.node_label(serial)
                );
                self.to_chooser(&json!({
                    "k": "weak", "node": serial, "address": address_text(&address),
                    "rssi": rssi, "seconds": seconds,
                }));
                self.rooms().link_weak(serial, address, rssi, seconds, now);
            }
            Message::Handoff {
                transport,
                address,
                rssi,
                seconds,
            } => {
                info!(
                    "rooms: {}: {} let it go, its link weak ({rssi} dBm); {} reconnects through the best node (cooldown {seconds} s)",
                    self.device_label(&address),
                    self.node_label(serial),
                    if transport == Transport::Classic { "it" } else { "the service picks how it" }
                );
                self.to_chooser(&json!({
                    "k": "handoff", "node": serial, "address": address_text(&address),
                    "rssi": rssi, "seconds": seconds,
                }));
                self.rooms().handoff(serial, address, rssi, seconds, now);
            }
            other => return Some(other),
        }
        None
    }

    /// Connected nodes that hand devices off but don't move by kind (on
    /// firmware 0.11 before 0.11.18): they move every device while moving
    /// is on, whatever its kind or own choice. By room name.
    fn older_movers(&self, config: &super::settings::Config) -> Vec<String> {
        let nodes: Vec<String> = self.outputs().keys().cloned().collect();
        nodes
            .into_iter()
            .filter(|n| self.rooms().capable(n) && self.moves_by_kind(n) == Some(false))
            .map(|n| super::node_name(config, &n))
            .collect()
    }

    fn node_label(&self, serial: &str) -> String {
        super::node_name(&self.config(), serial)
    }

    fn wake_rooms(&self) {
        if let Some(wake) = self
            .room_wake
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            let _ = wake.send(());
        }
    }

    /// A device connected through a node.
    pub fn room_connected(&self, serial: &str, address: Address) {
        self.to_chooser(&json!({
            "k": "connected", "node": serial, "address": address_text(&address),
        }));
        self.rooms().connected(serial, address, Instant::now());
    }

    /// Whether the device was handed off in the last few seconds (its
    /// disconnect is then expected: the grace period applies).
    #[must_use]
    pub fn handed_off_recently(&self, address: &Address) -> bool {
        self.rooms().handed_off_recently(address, Instant::now())
    }

    /// The grace period from the settings.
    #[must_use]
    pub fn grace_period(&self) -> Duration {
        Duration::from_secs(u64::from(self.config().settings.roaming.grace_s))
    }

    /// Each device's `room` and `room_events` for the state (the caller
    /// holds the settings).
    pub fn decorate_rooms(&self, state: &mut Value, config: &super::settings::Config) {
        let name = |n: &str| super::node_name(config, n);
        let older = self.older_movers(config);
        let roaming = &config.settings.roaming;
        let connected: Vec<String> = self.outputs().keys().cloned().collect();
        let stuck: Vec<String> = connected
            .into_iter()
            .filter(|n| !self.another_could_take(n))
            .collect();
        let rooms = self.rooms();
        let now = Instant::now();
        if let Some(devices) = state["devices"].as_array_mut() {
            for device in devices {
                let Some(address) = device["address"].as_str().and_then(crate::hex::address) else {
                    continue;
                };
                let (room, events) = rooms.json(&address, now, &name);
                device["room"] = room;
                device["room_events"] = events;
                let wish = rooms.devices.get(&address).and_then(|d| d.wish.as_ref());
                let wish = wish.and_then(|w| Some((w, w.state(now)?)));
                device["wish"] = wish.map_or(Value::Null, |(w, state)| {
                    json!({"node": w.node, "node_name": name(&w.node), "state": state})
                });
                let kind = Kind::from_word(device["kind"].as_str().unwrap_or_default());
                let choice = device["settings"]["handoff"]
                    .as_str()
                    .and_then(MoveChoice::from_setting)
                    .unwrap_or(MoveChoice::Default);
                device["moving"] = json!({
                    "moves": roaming.handoff
                        && hid_kind::may_move(kind, roaming.handoff_kinds(), choice),
                    "older_nodes": older,
                    // Connected where no other node could take it.
                    "nowhere": device["node"]
                        .as_str()
                        .is_some_and(|n| stuck.iter().any(|s| s == n)),
                });
            }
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

    const PAD: Address = [0x3C, 0xFA, 0x06, 0x00, 0x00, 0xC2];

    fn rules() -> Rules {
        Rules {
            by_signal: true,
            window: Duration::from_millis(150),
            weak_wait: Duration::from_millis(1500),
            weak_level: -75,
            margin_db: 6,
            prefer_last: true,
            wired: Wired::default(),
            kinds: BTreeMap::new(),
        }
    }

    fn heard(node: &str, corrected: i16, usb: bool) -> Heard {
        Heard {
            node: node.into(),
            average: corrected,
            corrected,
            usb,
            skip: None,
        }
    }

    fn views(list: &[(&str, NodeView)]) -> BTreeMap<String, NodeView> {
        list.iter()
            .map(|(n, v)| ((*n).to_owned(), v.clone()))
            .collect()
    }

    fn view(offset_db: i8) -> NodeView {
        NodeView {
            name: String::new(),
            offset_db,
            usb: true,
            ..NodeView::default()
        }
    }

    #[test]
    fn the_last_node_stays_unless_another_beats_it_by_the_margin() {
        let r = rules();
        let near = [heard("A", -60, true), heard("B", -64, true)];
        let d = choose(&near, Some("B"), &r);
        assert_eq!(d.node.as_deref(), Some("B"));
        assert_eq!(d.why, Why::KeptLast { best: "A".into() });
        assert_eq!(d.ranked, vec!["B", "A"]);
        let far = [heard("A", -58, true), heard("B", -64, true)];
        assert_eq!(
            choose(&far, Some("B"), &r).node.as_deref(),
            Some("A"),
            "6 dB better"
        );
        let off = Rules {
            prefer_last: false,
            ..rules()
        };
        assert_eq!(choose(&near, Some("B"), &off).node.as_deref(), Some("A"));
        assert_eq!(choose(&near, None, &r).why, Why::Strongest);
    }

    #[test]
    fn plugged_in_nodes_win_over_wifi_while_they_hear_it_well_enough() {
        let r = rules();
        // A Wi-Fi node hears it best; a USB node hears it at -70.
        let heard_now = [heard("WIFI", -50, false), heard("USB", -70, true)];
        let plain = choose_preferring(&heard_now, None, &r, None);
        assert_eq!(plain.node.as_deref(), Some("WIFI"), "no preference");
        let d = choose_preferring(&heard_now, None, &r, Some(-75));
        assert_eq!(d.node.as_deref(), Some("USB"));
        assert_eq!(
            d.why,
            Why::Wired {
                best: "WIFI".into()
            }
        );
        assert_eq!(d.ranked, vec!["USB", "WIFI"], "Wi-Fi next if it fails");
        // Under the level: the strongest, as without it.
        let d = choose_preferring(&heard_now, None, &r, Some(-65));
        assert_eq!(d.node.as_deref(), Some("WIFI"));
        assert_eq!(d.why, Why::Strongest);
        // The corrections count, and a skipped USB node doesn't.
        let mut skipped = heard("USB", -60, true);
        skipped.skip = Some("full");
        let d = choose_preferring(&[heard("WIFI", -50, false), skipped], None, &r, Some(-75));
        assert_eq!(d.node.as_deref(), Some("WIFI"));
        // Among USB nodes, the usual rules: the last one within the margin.
        let two = [
            heard("WIFI", -40, false),
            heard("U1", -60, true),
            heard("U2", -63, true),
        ];
        let d = choose_preferring(&two, Some("U2"), &r, Some(-75));
        assert_eq!(d.node.as_deref(), Some("U2"));
        assert_eq!(d.ranked, vec!["U2", "U1", "WIFI"]);
        // Per kind: only the kinds set.
        let wired = Wired {
            controllers: Some(-75),
            ..Wired::default()
        };
        assert_eq!(wired.for_kind(Kind::Controller), Some(-75));
        assert_eq!(wired.for_kind(Kind::Mouse), None);
        assert_eq!(wired.for_kind(Kind::Unknown), None);
        let roaming = Roaming {
            wired_mice: true,
            wired_mice_dbm: -80,
            ..Roaming::default()
        };
        let from = Rules::from_settings(&roaming).wired;
        assert_eq!((from.mice, from.controllers), (Some(-80), None));
    }

    #[test]
    fn ties_go_to_the_last_node_then_usb() {
        let r = Rules {
            margin_db: 0,
            ..rules()
        };
        let tie = [
            heard("A", -60, false),
            heard("B", -60, true),
            heard("C", -60, false),
        ];
        assert_eq!(choose(&tie, Some("C"), &r).node.as_deref(), Some("C"));
        assert_eq!(
            choose(&tie, None, &r).node.as_deref(),
            Some("B"),
            "USB over Wi-Fi"
        );
        let mut skipped = tie.clone();
        skipped[1].skip = Some("full");
        skipped[2].skip = Some("Bluetooth off");
        let d = choose(&skipped, Some("C"), &r);
        assert_eq!((d.node.as_deref(), d.why), (Some("A"), Why::Only));
        for h in &mut skipped {
            h.skip = Some("refused it");
        }
        assert_eq!(choose(&skipped, None, &r).node, None);
    }

    #[test]
    fn another_servers_node_is_chosen_like_one_of_ours() {
        let t0 = Instant::now();
        let r = rules();
        let mut rooms = Rooms::default();
        rooms.node_hello("A", [0, 11, 0]);
        // B is the other server's: it reported here with how it is.
        rooms.remote_node("B", "RC2", view(0), t0);
        assert!(rooms.capable("B"));
        assert!(rooms.advert("A", 0, PAD, -90, false, t0));
        assert!(rooms.advert("B", 0, PAD, -55, false, t0));
        let mut all = views(&[("A", view(0))]);
        all.extend(rooms.remote_views(t0));
        let decided = rooms.tick(t0, &r, &all);
        assert_eq!(decided.len(), 1, "both reported: decided at once");
        assert_eq!(decided[0].node.as_deref(), Some("B"));
        assert_eq!(rooms.remote_server("B").as_deref(), Some("RC2"));
        assert_eq!(rooms.remote_server("A"), None);
        // It connected there: B is the last node for the next choice.
        rooms.connected("B", PAD, t0);
        assert!(rooms.advert("A", 0, PAD, -60, false, t0 + Duration::from_secs(60)));
        assert!(rooms.advert("B", 0, PAD, -63, false, t0 + Duration::from_secs(60)));
        let later = t0 + Duration::from_secs(60);
        let mut all = views(&[("A", view(0))]);
        all.extend(rooms.remote_views(t0 + Duration::from_secs(5)));
        rooms.remote_node("B", "RC2", view(0), later);
        let decided = rooms.tick(later, &r, &all);
        assert_eq!(
            decided[0].node.as_deref(),
            Some("B"),
            "kept: A isn't 6 dB better"
        );
        // A CONNECT nobody answers is given up on, and said.
        assert!(rooms.take_gave_up().is_empty());
        rooms.tick(later + CONNECT_GIVE_UP, &r, &all);
        assert_eq!(rooms.take_gave_up(), vec![(PAD, "B".to_owned())]);
        // A server's node that stopped reporting drops out.
        assert!(rooms
            .remote_views(later + REMOTE_NODE_FRESH + Duration::from_secs(1))
            .is_empty());
    }

    #[test]
    fn another_servers_quiet_node_is_waited_for() {
        let t0 = Instant::now();
        let r = rules();
        let node = json!({"serial": "B", "name": "Desk", "plugged_in": true, "link": "usb",
            "firmware": "0.11.18", "bluetooth": {"enabled": true},
            "devices": 1, "max_devices": 5});
        let (serial, listed) = listed_view(&node).unwrap();
        assert_eq!(serial, "B");
        assert!(listed.usb && !listed.full);
        let with = |key: &str, value: Value| {
            let mut node = node.clone();
            node[key] = value;
            listed_view(&node)
        };
        assert!(with("devices", json!(5)).unwrap().1.full);
        assert!(with("plugged_in", json!(false)).is_none());
        assert!(with("bluetooth", json!({"enabled": false})).is_none());

        let mut rooms = Rooms::default();
        rooms.node_hello("A", [0, 11, 0]);
        rooms.remote_listed("B");
        let all = views(&[("A", view(0)), ("B", listed)]);
        // This server's node hears it first; B hasn't reported for a while.
        rooms.advert("A", 0, PAD, -75, false, t0);
        assert!(rooms.tick(t0, &r, &all).is_empty(), "B is waited for");
        let soon = t0 + Duration::from_millis(30);
        rooms.remote_node("B", "RC2", view(0), soon);
        rooms.advert("B", 0, PAD, -55, false, soon);
        let decided = rooms.tick(soon, &r, &all);
        assert_eq!(decided[0].node.as_deref(), Some("B"), "the stronger one");
    }

    #[test]
    fn a_burst_is_averaged_corrected_and_skips_busy_nodes() {
        let t0 = Instant::now();
        let r = rules();
        let mut rooms = Rooms::default();
        for n in ["A", "B", "C", "D", "E"] {
            rooms.node_hello(n, [0, 11, 0]);
        }
        assert!(rooms.advert("A", 0, PAD, -70, false, t0));
        assert!(
            rooms.advert("A", 0, PAD, -61, false, t0),
            "burst still open"
        );
        rooms.advert("B", 0, PAD, -60, false, t0);
        rooms.advert("C", 0, PAD, -40, false, t0);
        rooms.advert("D", 0, PAD, -45, false, t0);
        assert_eq!(rooms.next_due(&r), Some(t0 + r.window));
        let full = NodeView {
            full: true,
            ..view(0)
        };
        let off = NodeView {
            bluetooth_off: true,
            ..view(0)
        };
        // E could take it but never reports: the whole window is used.
        let v = views(&[
            ("A", view(5)),
            ("B", view(0)),
            ("C", full),
            ("D", off),
            ("E", view(0)),
        ]);
        assert!(
            rooms
                .tick(t0 + Duration::from_millis(100), &r, &v)
                .is_empty(),
            "window not over"
        );
        let decided = rooms.tick(t0 + r.window, &r, &v);
        assert_eq!(decided.len(), 1);
        let d = &decided[0];
        // A: (-70 - 61) / 2 = -65.5, rounded down -66, +5 = -61; B -60.
        assert_eq!((d.heard[0].average, d.heard[0].corrected), (-66, -61));
        assert_eq!(d.heard[2].skip, Some("full"));
        assert_eq!(d.heard[3].skip, Some("Bluetooth off"));
        assert_eq!(d.node.as_deref(), Some("B"));
        assert_eq!(
            d.connect(),
            Some((
                "B".into(),
                Message::Connect {
                    address_type: 0,
                    address: PAD
                }
            ))
        );
        let text = d.text("Xbox", &|n| format!("Room {n}"));
        assert!(
            text.contains("Room A -66 dBm (+5 dB correction: -61)"),
            "{text}"
        );
        assert!(text.ends_with("-> Room B (strongest signal)"), "{text}");
        // While the CONNECT is out, no new burst; connected: none either.
        assert!(!rooms.advert("A", 0, PAD, -50, false, t0 + r.window));
        rooms.connected("B", PAD, t0 + r.window);
        assert!(!rooms.advert("A", 0, PAD, -50, true, t0 + r.window));
        let (room, _) = rooms.json(&PAD, t0 + r.window, &|n| n.to_owned());
        assert_eq!(room["node"], "B");
        assert_eq!(room["readings"][0]["dbm"], -66);
        // The node that never reported it is listed too, with why.
        assert_eq!(room["unheard"].as_array().map(Vec::len), Some(1));
        assert_eq!(room["unheard"][0]["node"], "E");
        assert!(room["unheard"][0]["why"].is_string());
    }

    #[test]
    fn a_node_chosen_by_hand_wins_and_others_wait_only_a_while() {
        let mut rooms = Rooms::default();
        for node in ["A", "B"] {
            rooms.node_hello(node, [0, 11, 0]);
        }
        let views = views(&[("A", view(0)), ("B", view(0))]);
        let rules = rules();
        let t0 = Instant::now();
        rooms.wish(PAD, "B", t0);
        // A alone hears it: it's kept waiting.
        assert!(rooms.advert("A", 0, PAD, -40, false, t0));
        assert!(rooms.tick(t0 + rules.window, &rules, &views).is_empty());
        // B hears it, far weaker, and takes it at once.
        let t1 = t0 + Duration::from_secs(1);
        rooms.advert("A", 0, PAD, -40, false, t1);
        rooms.advert("B", 0, PAD, -80, false, t1);
        let taken = rooms.tick(t1, &rules, &views);
        assert_eq!(
            (taken[0].node.as_deref(), &taken[0].why),
            (Some("B"), &Why::Asked)
        );
        // It came through A all the same: dropped again, until that's enough.
        assert!(
            !rooms.advert("A", 0, PAD, -40, false, t1),
            "a CONNECT is out"
        );
        let came = rooms.wish_connected("A", &PAD, true, t1);
        assert_eq!(came, Some(Came::Drop("B".into())));
        assert!(rooms.advert("A", 0, PAD, -40, false, t1), "heard at once");
        let came = rooms.wish_connected("B", &PAD, true, t1);
        assert_eq!(came, Some(Came::Met));
        assert_eq!(rooms.wish_connected("A", &PAD, true, t1), None, "met");
        // On another server's node, which only says it's connected.
        rooms.wish(PAD, "B", t1);
        rooms.connected("B", PAD, t1);
        assert_eq!(rooms.wish_connected("A", &PAD, true, t1), None, "met there");

        // Never heard by the wished node: through A after a while.
        rooms.connected("B", PAD, t1);
        rooms.wish(PAD, "B", t1);
        rooms.advert("A", 0, PAD, -40, false, t1);
        assert!(rooms.tick(t1 + rules.window, &rules, &views).is_empty());
        let t2 = t1 + rules.window + crate::web::through::WISH_ELSEWHERE;
        rooms.advert("A", 0, PAD, -40, false, t2);
        let t2 = t2 + rules.window;
        let taken = rooms.tick(t2, &rules, &views);
        assert_eq!(taken[0].node.as_deref(), Some("A"));
        // Said, so that A's server doesn't drop it: it had its own wish.
        assert_eq!(rooms.take_missed(), vec![(PAD, "B".to_owned())]);
        assert_eq!(rooms.wish_connected("A", &PAD, true, t2), None);
        let mut theirs = Rooms::default();
        theirs.wish(PAD, "B", t1);
        theirs.wish_missed(&PAD, "C", t2);
        theirs.wish_dropped(&PAD, "B");
        theirs.wish_dropped(&PAD, "B");
        let came = theirs.wish_connected("A", &PAD, true, t2);
        assert_eq!(came, Some(Came::Missed("B".into())), "dropped twice there");
        theirs.wish(PAD, "B", t1);
        theirs.wish_missed(&PAD, "B", t2);
        assert_eq!(theirs.wish_connected("A", &PAD, true, t2), None);
    }

    #[test]
    fn a_failed_connect_tries_the_next_node_that_still_hears_it() {
        let t0 = Instant::now();
        let r = rules();
        let mut rooms = Rooms::default();
        let v = views(&[("A", view(0)), ("B", view(0)), ("C", view(0))]);
        rooms.advert("A", 0, PAD, -50, false, t0);
        rooms.advert("B", 0, PAD, -60, false, t0);
        rooms.advert("C", 0, PAD, -70, false, t0);
        let first = rooms.tick(t0 + r.window, &r, &v);
        assert_eq!(first[0].node.as_deref(), Some("A"));
        // B keeps hearing it; C doesn't any more.
        let t1 = t0 + Duration::from_secs(1);
        rooms.advert("B", 0, PAD, -60, false, t1);
        let next = rooms.connect_failed("A", PAD, 2, t1, &v).unwrap();
        assert_eq!((next.node.as_deref(), &next.why), (Some("B"), &Why::Next));
        let t2 = t0 + Duration::from_secs(3);
        assert!(
            rooms.connect_failed("B", PAD, 1, t2, &v).is_none(),
            "C is quiet"
        );
        // Both refused for a while: skipped in the next burst.
        rooms.advert("A", 0, PAD, -50, false, t2);
        rooms.advert("C", 0, PAD, -70, false, t2);
        let d = rooms.tick(t2 + r.window, &r, &v);
        assert_eq!(d[0].heard[0].skip, Some("refused it"));
        assert_eq!(d[0].node.as_deref(), Some("C"));
        // A weak-link drop refuses for its seconds.
        rooms.connected("C", PAD, t2 + r.window);
        rooms.link_weak("C", PAD, -88, 10, t2 + r.window);
        let (_, events) = rooms.json(&PAD, t2 + r.window, &|n| n.to_owned());
        assert_eq!(events[0]["kind"], "link_weak");
        assert_eq!(events[0]["seconds"], 10);
        assert_eq!(events[2]["status"], "the node is full");
    }

    #[test]
    fn a_burst_is_decided_as_soon_as_every_node_that_could_take_it_has_reported() {
        let t0 = Instant::now();
        let r = rules();
        let soon = t0 + Duration::from_millis(5);
        let mut rooms = Rooms::default();
        for n in ["A", "B", "C", "D"] {
            rooms.node_hello(n, [0, 11, 0]);
        }
        rooms.node_hello("Old", [0, 10, 0]);
        let full = NodeView {
            full: true,
            ..view(0)
        };
        let off = NodeView {
            bluetooth_off: true,
            ..view(0)
        };
        // Old never reports (it connects by itself), C is full and D is off:
        // only A and B are waited for.
        let v = views(&[
            ("A", view(0)),
            ("B", view(0)),
            ("C", full),
            ("D", off),
            ("Old", view(0)),
        ]);
        assert!(rooms.advert("A", 0, PAD, -70, false, t0));
        assert!(rooms.tick(soon, &r, &v).is_empty(), "B hasn't reported");
        assert!(rooms.advert("B", 0, PAD, -50, false, soon));
        let decided = rooms.tick(soon, &r, &v);
        assert_eq!(decided.len(), 1, "long before the window ends");
        assert_eq!(decided[0].node.as_deref(), Some("B"));
        // One node: its first report decides.
        let mut rooms = Rooms::default();
        rooms.node_hello("A", [0, 11, 0]);
        let v = views(&[("A", view(0))]);
        rooms.advert("A", 0, PAD, -70, false, t0);
        let decided = rooms.tick(t0, &r, &v);
        assert_eq!(
            (decided[0].node.as_deref(), &decided[0].why),
            (Some("A"), &Why::Only)
        );
    }

    /// Two nodes, "FAR" and "NEAR" (which may be left silent).
    fn far_and_near() -> (Rooms, BTreeMap<String, NodeView>, Instant) {
        let mut rooms = Rooms::default();
        rooms.node_hello("FAR", [0, 14, 8]);
        rooms.node_hello("NEAR", [0, 14, 8]);
        let v = views(&[("FAR", view(0)), ("NEAR", view(10))]);
        (rooms, v, Instant::now())
    }

    const fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn with_only_a_weak_reading_a_silent_node_is_waited_for() {
        let r = rules();
        let (mut rooms, v, start) = far_and_near();
        rooms.advert("FAR", 0, PAD, -88, false, start);
        assert!(rooms.tick(start + ms(150), &r, &v).is_empty());
        assert_eq!(rooms.next_due(&r), Some(start + ms(1650)), "no busy loop");
        // Still weak: still waiting. NEAR reports: decided at once.
        rooms.advert("FAR", 0, PAD, -86, false, start + ms(300));
        assert!(rooms.tick(start + ms(300), &r, &v).is_empty());
        rooms.advert("NEAR", 0, PAD, -60, false, start + ms(400));
        let out = rooms.tick(start + ms(400), &r, &v);
        assert_eq!(out[0].node.as_deref(), Some("NEAR"));

        // Nobody else hears it: the weak node has it in the end.
        let (mut rooms, v, start) = far_and_near();
        rooms.advert("FAR", 0, PAD, -88, false, start);
        assert!(rooms.tick(start + ms(150), &r, &v).is_empty());
        assert!(rooms.tick(start + ms(1649), &r, &v).is_empty());
        let out = rooms.tick(start + ms(1650), &r, &v);
        assert_eq!(out[0].node.as_deref(), Some("FAR"));
        let text = out[0].text("Pad", &|n| n.to_owned());
        assert_eq!(
            text,
            "Pad: FAR -88 dBm; NEAR didn't hear it within 1650 ms -> FAR (the only node that could take it)"
        );
        // NEAR hears it after all: noted once.
        for _ in 0..2 {
            rooms.advert("NEAR", 0, PAD, -58, false, start + ms(1880));
        }
        let late = rooms.take_late();
        assert_eq!(late.len(), 1);
        assert_eq!((late[0].node.as_str(), late[0].after), ("NEAR", ms(230)));
    }

    #[test]
    fn a_well_heard_device_or_a_node_that_cant_take_it_is_not_waited_for() {
        let r = rules();
        let (mut rooms, v, start) = far_and_near();
        rooms.advert("FAR", 0, PAD, -75, false, start);
        assert_eq!(rooms.tick(start + ms(150), &r, &v).len(), 1, "well heard");

        // Turned off in the settings.
        let off = Rules {
            weak_wait: Duration::ZERO,
            ..rules()
        };
        let (mut rooms, v, start) = far_and_near();
        rooms.advert("FAR", 0, PAD, -88, false, start);
        assert_eq!(rooms.tick(start + ms(150), &off, &v).len(), 1);

        let full = NodeView {
            full: true,
            ..view(0)
        };
        let off = NodeView {
            bluetooth_off: true,
            ..view(0)
        };
        for near in [full, off] {
            let (mut rooms, _, start) = far_and_near();
            let v = views(&[("FAR", view(0)), ("NEAR", near)]);
            rooms.advert("FAR", 0, PAD, -88, false, start);
            assert_eq!(rooms.tick(start, &r, &v).len(), 1);
        }
    }

    #[test]
    fn a_long_wait_in_vain_is_not_repeated_at_the_next_press() {
        let r = rules();
        let (mut rooms, v, start) = far_and_near();
        rooms.advert("FAR", 0, PAD, -88, false, start);
        rooms.tick(start + ms(150), &r, &v);
        assert_eq!(rooms.tick(start + ms(1650), &r, &v).len(), 1);
        let failed = start + ms(6650);
        rooms.connect_failed("FAR", PAD, FAILED_TIMED_OUT, failed, &v);
        // Had NEAR heard it since, the next press would wait for it again.
        let (mut other, v2, start2) = far_and_near();
        other.advert("FAR", 0, PAD, -88, false, start2);
        other.tick(start2 + ms(150), &r, &v2);
        other.tick(start2 + ms(1650), &r, &v2);
        other.advert("NEAR", 0, PAD, -58, false, start2 + ms(2000));
        let failed2 = start2 + ms(6650);
        other.connect_failed("FAR", PAD, FAILED_TIMED_OUT, failed2, &v2);
        other.advert("FAR", 0, PAD, -88, false, failed2 + ms(2000));
        assert!(other.tick(failed2 + ms(2150), &r, &v2).is_empty());
        // The next press is decided at the window.
        let press = failed + ms(1000);
        rooms.advert("FAR", 0, PAD, -88, false, press);
        assert_eq!(rooms.tick(press + ms(150), &r, &v).len(), 1);
        // Once it has connected, weak readings are waited on again.
        rooms.connected("FAR", PAD, press + ms(400));
        let later = press + ms(2000);
        rooms.advert("FAR", 0, PAD, -88, false, later);
        assert!(rooms.tick(later + ms(150), &r, &v).is_empty());
    }

    #[test]
    fn a_chosen_node_that_hears_the_device_again_has_lost_it() {
        let r = rules();
        let (mut rooms, v, start) = far_and_near();
        rooms.advert("FAR", 0, PAD, -70, false, start);
        assert_eq!(rooms.tick(start + ms(150), &r, &v).len(), 1);
        // A reading that was still on its way says nothing.
        assert!(!rooms.advert("FAR", 0, PAD, -70, false, start + ms(400)));
        assert!(rooms.take_fell_through().is_empty());
        // Later, it does: chosen again without waiting to give up.
        let again = start + ms(2150);
        assert!(rooms.advert("FAR", 0, PAD, -70, false, again));
        let lost = rooms.take_fell_through();
        assert_eq!(lost, vec![(PAD, "FAR".to_owned(), ms(2000))]);
        assert_eq!(rooms.tick(again + ms(150), &r, &v).len(), 1);
        assert!(rooms.take_gave_up().is_empty());
    }

    #[test]
    fn a_node_that_timed_out_is_skipped_only_from_the_second_time_in_a_row() {
        let t0 = Instant::now();
        let r = rules();
        let mut rooms = Rooms::default();
        let v = views(&[("A", view(0)), ("B", view(0))]);
        let press = |rooms: &mut Rooms, at: Instant| {
            rooms.advert("A", 0, PAD, -50, false, at);
            rooms.advert("B", 0, PAD, -70, false, at);
            rooms.tick(at + r.window, &r, &v)[0].node.clone()
        };
        // The device went quiet before A reached it: A is still the best
        // choice for the next press.
        assert_eq!(press(&mut rooms, t0).as_deref(), Some("A"));
        let t1 = t0 + Duration::from_secs(5);
        assert!(rooms
            .connect_failed("A", PAD, FAILED_TIMED_OUT, t1, &v)
            .is_none());
        assert_eq!(press(&mut rooms, t1).as_deref(), Some("A"));
        // Twice in a row: B gets its turn.
        let t2 = t1 + Duration::from_secs(5);
        rooms.connect_failed("A", PAD, FAILED_TIMED_OUT, t2, &v);
        assert_eq!(press(&mut rooms, t2).as_deref(), Some("B"));
        // A connection starts the count again.
        let t3 = t2 + REFUSED_AFTER_FAILURE + Duration::from_secs(1);
        rooms.connected("B", PAD, t3);
        assert_eq!(press(&mut rooms, t3).as_deref(), Some("A"));
        let t4 = t3 + Duration::from_secs(5);
        rooms.connect_failed("A", PAD, FAILED_TIMED_OUT, t4, &v);
        assert_eq!(press(&mut rooms, t4).as_deref(), Some("A"));
    }

    #[test]
    fn another_servers_node_counts_only_while_it_can_take_a_device() {
        let node = |firmware: &str, plugged_in: bool, enabled: Value| {
            json!({ "firmware": firmware, "plugged_in": plugged_in,
                    "bluetooth": { "enabled": enabled } })
        };
        assert!(takes_devices(&node("0.11.18", true, json!(true))));
        assert!(takes_devices(&node("0.12.0", true, Value::Null)));
        assert!(!takes_devices(&node("0.10.3", true, json!(true))));
        assert!(!takes_devices(&node("0.11.18", false, json!(true))));
        assert!(!takes_devices(&node("0.11.18", true, json!(false))));
        assert!(!takes_devices(&json!({ "plugged_in": true })));
    }

    #[test]
    fn handoffs_are_remembered_for_the_grace_period() {
        let t0 = Instant::now();
        let mut rooms = Rooms::default();
        assert!(!rooms.handed_off_recently(&PAD, t0));
        rooms.handoff("A", PAD, -82, 30, t0);
        assert!(rooms.handed_off_recently(&PAD, t0 + Duration::from_secs(2)));
        assert!(!rooms.handed_off_recently(&PAD, t0 + Duration::from_secs(6)));
    }

    #[test]
    fn room_settings_are_sent_once_and_only_where_they_differ() {
        let mut roaming = Roaming::default();
        let wanted = wanted_settings(&roaming);
        assert_eq!(
            Message::NodeSettings(wanted.clone()).encode().unwrap(),
            [0x04, 1, 0xAB, 0x05, 1, 10, 0x06, 1, 0, 0x07, 1, 3, 0x08, 1, 30, 0x0E, 1, 0x0F],
            "handoff off: key 6 is 0; every kind moves by default"
        );
        roaming.handoff = true;
        assert_eq!(
            wanted_settings(&roaming)[2],
            NodeSetting::byte(setting::HANDOFF_BELOW, 0xB0)
        );
        let mut rooms = Rooms::default();
        let listed = vec![
            NodeSetting::byte(setting::MAX_DEVICES, 8),
            NodeSetting::byte(setting::WEAK_LINK_BELOW, 0xAB),
            NodeSetting::byte(setting::REFUSE_FOR, 20),
        ];
        assert!(
            rooms.settings_for("A", &listed, &wanted).is_none(),
            "not 0.11"
        );
        rooms.node_hello("A", [0, 11, 0]);
        let send = rooms.settings_for("A", &listed, &wanted);
        assert_eq!(
            send,
            Some(Message::NodeSettings(vec![NodeSetting::byte(
                setting::REFUSE_FOR,
                10
            )])),
            "only listed keys that differ"
        );
        assert!(
            rooms.settings_for("A", &listed, &wanted).is_none(),
            "not again"
        );
        rooms.settings_changed();
        assert!(rooms.settings_for("A", &listed, &wanted).is_some());
    }

    #[test]
    fn the_kind_switches_make_key_0x0e() {
        let roaming = Roaming {
            handoff_keyboards: false,
            handoff_other: false,
            ..Roaming::default()
        };
        assert_eq!(
            wanted_settings(&roaming).last(),
            Some(&NodeSetting::byte(setting::HANDOFF_KINDS, 0x05)),
            "mice and controllers"
        );
    }

    #[test]
    fn overrides_go_once_a_session_to_nodes_that_move_by_kind() {
        let choices = vec![
            ("3C:FA:06:00:00:C2".to_owned(), MoveChoice::Never),
            ("28:CD:C1:00:00:A1".to_owned(), MoveChoice::Always),
            ("not an address".to_owned(), MoveChoice::Always),
        ];
        let wanted = wanted_overrides(&choices);
        assert_eq!(
            wanted,
            vec![
                HandoffOverride {
                    address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1],
                    choice: 1
                },
                HandoffOverride {
                    address: PAD,
                    choice: 2
                },
            ],
            "in address order, bad addresses skipped"
        );
        let mut rooms = Rooms::default();
        assert!(
            rooms.overrides_for("A", true, &wanted).is_none(),
            "not 0.11"
        );
        rooms.node_hello("A", [0, 11, 17]);
        assert!(
            rooms.overrides_for("A", false, &wanted).is_none(),
            "doesn't list key 0x0E"
        );
        rooms.node_hello("A", [0, 11, 18]);
        assert_eq!(
            rooms.overrides_for("A", true, &[]),
            Some(Message::HandoffOverrides(Vec::new())),
            "the first list of a session goes even if empty"
        );
        assert!(rooms.overrides_for("A", true, &[]).is_none(), "not again");
        assert_eq!(
            rooms.overrides_for("A", true, &wanted),
            Some(Message::HandoffOverrides(wanted.clone())),
            "a changed list goes at once"
        );
        rooms.node_hello("A", [0, 11, 18]);
        assert!(
            rooms.overrides_for("A", true, &wanted).is_some(),
            "again in a new session"
        );
        let many: Vec<(String, MoveChoice)> = (0..40)
            .map(|i| (format!("28:CD:C1:00:00:{i:02X}"), MoveChoice::Never))
            .collect();
        assert_eq!(wanted_overrides(&many).len(), MAX_HANDOFF_OVERRIDES);
    }

    #[test]
    fn an_adverts_node_is_seen_as_when_every_node_is() {
        let logs = std::sync::Arc::new(crate::web::logs::LogRing::default());
        let shared = Shared::new(crate::web::settings::Config::default(), None, logs);
        for serial in ["A1", "B2"] {
            let (outputs, _) = mpsc::channel();
            shared.node_attached(serial, outputs);
            shared.model().node_found(serial, Link::Usb);
            shared.model().node_hello(serial, [0, 11, 18], 1, 4);
        }
        shared.config().set_node_name("B2", Some("Den"));
        shared.config().set_node_signal_offset("B2", -3);
        // A link to another server isn't a node that could take a device.
        let (link, _) = mpsc::channel();
        shared.node_attached("RCE221F333038B00", link);
        let all = shared.own_node_views();
        assert_eq!(all.len(), 2);
        // The owner's name tells two of the same controller apart.
        shared
            .model()
            .remembered
            .insert(address_text(&PAD), "Xbox".into());
        assert_eq!(shared.device_label(&PAD), "Xbox");
        shared
            .config()
            .devices
            .entry(address_text(&PAD))
            .or_default()
            .name = Some("Galaxy".into());
        assert_eq!(shared.device_label(&PAD), "Galaxy");
        assert_eq!(shared.connected_view("B2").as_ref(), all.get("B2"));
        assert_eq!(all["B2"].offset_db, -3);
        assert_eq!(shared.connected_view("C3"), None, "not connected");
    }
}
