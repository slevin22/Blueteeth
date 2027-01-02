//! What the window shows live: the nodes and devices the service has seen
//! since it started, fed by each node's thread, and the JSON the API builds
//! from them with the settings.
//!
//! Devices stay listed after they disconnect (not connected, no node) until
//! the service stops. Everything from a node, device names included, is
//! untrusted text: it only ever goes out as JSON strings.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use serde_json::{json, Value};

use super::settings::Config;
use super::signal::SignalHistory;
use super::time::rfc3339;
use crate::computers::is_computer_id;
use crate::computers::last_seen::Via;
pub use crate::hex::address_text;
use crate::players::{PinnedAway, Rules, SlotTable};
use crate::profile::switch::gen2;
use crate::profile::xbox360_option;
use crate::stall::{
    Cause, DelayWindow, LookupRequest, LookupResult, Poll, SpellReport, StallTracker,
};
use crate::tunnel::message::{
    AudioFormat, AudioStatus, DevConnected, Message, MicState, Transport, WifiNetwork, WifiStatus,
};
use crate::xbox360::{self, button};

// =============================================================================
// Constants
// =============================================================================

/// How long a rate is counted before it's worked out again.
const RATE_WINDOW: Duration = Duration::from_secs(1);

/// A rate with nothing counted for this long is worked out from what
/// arrived since, so it falls towards 0 when reports stop.
const RATE_STALE: Duration = Duration::from_secs(2);

/// Weight of each new latency sample in the running average.
const LATENCY_WEIGHT: f64 = 0.05;

/// Nintendo's USB vendor ID.
const NINTENDO_VENDOR_ID: u16 = 0x057E;

/// Devices a node holds when it hasn't said.
const DEFAULT_MAX_DEVICES: u8 = 5;

/// A Wi-Fi scan with no result after this long is given up on.
const SCAN_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a lent device's slot is kept once it isn't lent any more: it's
/// on its way back, or the settings that say so are on theirs.
const LENT_LINGER: Duration = Duration::from_secs(15);

/// How long a node restarting into an update over USB has to come back
/// (docs/ota.md §5).
pub const UPDATE_RESTART_TIMEOUT: Duration = Duration::from_secs(30);

/// The same over Wi-Fi: rejoining can take several tries, and the node
/// keeps a new image on trial for up to three minutes (`OTA_TRIAL_MS` in
/// firmware/src/ota.c), so it gets that long, and a little more.
pub const UPDATE_RESTART_TIMEOUT_WIFI: Duration = Duration::from_secs(190);

/// How long a node back on new firmware is watched before the update counts
/// as done: the image runs on trial and the node can still roll back for up
/// to about a minute while it confirms it (docs/ota.md §5, §8).
pub const UPDATE_CONFIRM_WINDOW: Duration = Duration::from_secs(70);

/// The first firmware that takes `BLUETOOTH_SET` (`protocol/tunnel.md` §10).
pub const BLUETOOTH_FIRMWARE: [u8; 3] = [0, 9, 2];

// =============================================================================
// Types
// =============================================================================

/// Events per second, counted over about a second.
#[derive(Debug, Clone, Copy, Default)]
pub struct Rate {
    start: Option<Instant>,
    count: u32,
    per_s: f64,
}

/// How a node reaches the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// The USB cable.
    Usb,
    /// The encrypted tunnel over Wi-Fi.
    Wifi,
    /// A main computer, connected as a node (`crate::computers`): its
    /// devices play here, but it is never offered node actions.
    Computer,
}

/// A node's Wi-Fi scan: the one running, and the last result.
#[derive(Debug, Clone)]
pub struct WifiScan {
    /// When the running scan was asked for, if one is.
    pub running: Option<(Instant, SystemTime)>,
    /// When the last result arrived.
    pub at: Option<SystemTime>,
    /// The last scan finished.
    pub ok: bool,
    /// The networks the last scan found, strongest first.
    pub networks: Vec<WifiNetwork>,
}

/// Where a node's firmware update is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdatePhase {
    /// Sending the image.
    Sending,
    /// All sent; the node is checking it.
    Verifying,
    /// The node is restarting into it, since this time.
    Restarting(Instant),
    /// The node came back on the new firmware at this time and runs it on
    /// trial; it can still roll back until [`UPDATE_CONFIRM_WINDOW`] has
    /// passed.
    Confirming(Instant),
    /// The node came back on the new firmware and kept it.
    Done,
    /// It failed (see the error).
    Failed,
}

/// A node's firmware update: the one running, or the last.
#[derive(Debug, Clone)]
pub struct NodeUpdate {
    /// Where it is.
    pub phase: UpdatePhase,
    /// The version being installed.
    pub version: [u8; 3],
    /// The image's size, bytes.
    pub size: u32,
    /// Bytes written so far.
    pub sent: u32,
    /// Why it failed.
    pub error: Option<String>,
    /// While confirming: the node's link dropped and it hasn't said `HELLO`
    /// since, so which firmware it runs isn't known.
    pub away: bool,
    /// It started over Wi-Fi, so restarting may take longer
    /// ([`UPDATE_RESTART_TIMEOUT_WIFI`]).
    pub over_wifi: bool,
}

impl NodeUpdate {
    /// How long the node has to come back after restarting into it.
    #[must_use]
    pub fn restart_timeout(&self) -> Duration {
        if self.over_wifi {
            UPDATE_RESTART_TIMEOUT_WIFI
        } else {
            UPDATE_RESTART_TIMEOUT
        }
    }
}

/// What a node's `HELLO` meant for its update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateEvent {
    /// It came back on the new firmware, on trial: confirming.
    Confirming,
    /// It's still on the new firmware after the confirm window: done.
    Done,
    /// It came back on other firmware (why, as the window shows it).
    RolledBack(String),
}

/// One node.
#[derive(Debug, Clone)]
pub struct NodeState {
    /// USB serial number.
    pub serial: String,
    /// Connected with a running tunnel, by USB or Wi-Fi.
    pub plugged_in: bool,
    /// How it's connected now, or was last.
    pub link: Link,
    /// Its last `WIFI_STATUS`, if it ever sent one.
    pub wifi: Option<WifiStatus>,
    /// Its Wi-Fi scan, once one was asked for.
    pub wifi_scan: Option<WifiScan>,
    /// The last Switch 2 controller it heard call its console.
    pub switch2_heard: Option<super::console_wake::Heard>,
    /// How it is with its TV box, once it has said (§26).
    pub tv: Option<crate::tunnel::message::TvState>,
    /// It refused to pair one, as it keeps no more pairings.
    pub tv_full: bool,
    /// How it is with its receiver, if it's a Bluetooth controller (§27).
    pub pad: Option<crate::tunnel::message::PadLink>,
    /// What it last said of a change of its Wi-Fi, and when.
    pub wifi_change: Option<(super::node_wifi::Said, Instant)>,
    /// Its firmware update, once one was started.
    pub update: Option<NodeUpdate>,
    /// Firmware version from its `HELLO`.
    pub firmware: Option<[u8; 3]>,
    /// Its board, from its `NODE_BOARD` (firmware 0.11.16; `None` before:
    /// a Pimoroni Pico Plus 2 W).
    pub board: Option<NodeBoard>,
    /// When it last said `HELLO`.
    pub hello_at: Option<Instant>,
    /// Protocol version from its `HELLO`.
    pub protocol: Option<u16>,
    /// Devices it can hold.
    pub max_devices: u8,
    /// Frames from it.
    pub frames: Rate,
    /// Frames that couldn't be read.
    pub dropped: u64,
    /// Best recent round trip, µs.
    pub round_trip_us: Option<u64>,
    /// The delay of each input from this node to this PC, last minute.
    pub delay: DelayWindow,
    /// The round trips of its periodic `PING`s, last minute: what the delay
    /// shows while no input comes.
    pub checks: DelayWindow,
    /// Stalls and stutters of its inputs (Wi-Fi nodes only).
    pub stalls: StallTracker,
    /// What its radio hears and carries, while a page looks.
    pub radio: super::radio::RadioHistory,
    /// Its device indexes and their addresses.
    pub devs: BTreeMap<u8, String>,
    /// Whether its Bluetooth is on, from its last `BLUETOOTH_STATE`.
    pub bluetooth: Option<bool>,
    /// It answered `BLUETOOTH_SET` with `ERROR` (firmware too old).
    pub bluetooth_refused: bool,
    /// The `BLUETOOTH_SET` sent for the current disagreement, so it's sent
    /// once and not again for every `BLUETOOTH_STATE`.
    pub bluetooth_sent: Option<bool>,
    /// When (Unix ms) and how it was last connected here, or is now; never
    /// for a main computer's link.
    pub seen: Option<(u64, Via)>,
}

/// A node's board, as its `NODE_BOARD` says (protocol/tunnel.md §4.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeBoard {
    /// The Pico SDK's board name, such as `pico_w`.
    pub sdk: String,
    /// It takes firmware updates over the tunnel.
    pub updates: bool,
    /// It plays sound on Bluetooth headphones (protocol/tunnel.md §25).
    pub sound: bool,
    /// It opens their microphone (§25).
    pub microphone: bool,
    /// It can be a TV box's remote (§26).
    pub tv: bool,
    /// It can be a Bluetooth controller (§27).
    pub pad: bool,
}

/// One device.
#[derive(Debug, Clone)]
pub struct DeviceState {
    /// Bluetooth address, `AA:BB:CC:DD:EE:FF`.
    pub address: String,
    /// The name the device gives itself.
    pub name: String,
    /// How it's presented, from its converter.
    pub family: String,
    /// What the Xbox 360 presentation means for it: `available`, `native`
    /// or `none` ([`crate::profile::Xbox360Option`]); `unknown` before it
    /// has connected.
    pub xbox360: &'static str,
    /// Connected through a node now.
    pub connected: bool,
    /// The node's serial, while connected.
    pub node: Option<String>,
    /// `classic` or `le`.
    pub transport: &'static str,
    /// `mouse`, `keyboard`, `controller` or `other`, as the nodes judge it
    /// for moving by kind ([`crate::hid_kind`]); `unknown` before it has
    /// connected.
    pub kind: &'static str,
    /// USB vendor ID, 0 if unknown.
    pub vendor_id: u16,
    /// USB product ID, 0 if unknown.
    pub product_id: u16,
    /// The USB/IP bus ID it's exported on, while connected.
    pub busid: Option<String>,
    /// Input reports.
    pub reports: Rate,
    /// How often something on it was pressed, let go of or moved, going
    /// round: what the map shows, never what it was.
    pub inputs: u32,
    /// Running average of Bluetooth → service latency, µs.
    pub latency_us: Option<f64>,
    /// Battery, percent, where its profile knows it.
    pub battery: Option<u8>,
    /// Whether Identify can rumble it (its converter drives a motor).
    pub identify: bool,
    /// The controls as the host last saw them, as an Xbox 360
    /// controller's; `None` for devices passed through.
    pub controls: Option<xbox360::State>,
    /// When a control last really changed (not a repeated report).
    pub last_input: Option<Instant>,
    /// While connected: the joined computer it plays on (not here), by id
    /// (`crate::computers`).
    pub plays_on: Option<String>,
    /// It waits for that computer, which is away: played nowhere.
    pub waiting: bool,
    /// What it takes and how it goes, if it plays sound and has said.
    pub sound: Option<(AudioFormat, Option<AudioStatus>)>,
    /// How its microphone is.
    pub mic: MicState,
}

/// A device that has just been presented.
#[derive(Debug, Clone)]
pub struct Presented<'a> {
    /// What the node announced.
    pub dev: &'a DevConnected,
    /// The converter's family text.
    pub family: &'a str,
    /// The bus ID it's exported on.
    pub busid: &'a str,
}

/// What a node's thread keeps back while the model is in use (the state is
/// being put together for the window), so that input isn't held up behind
/// it: the counts and facts each frame and report add. Nothing else of a
/// node waits, and it is all taken in ([`Model::take_in`]) before anything
/// else of that node is, so the order within a node stays.
#[derive(Debug, Default)]
pub struct Later {
    noted: Vec<Noted>,
}

#[derive(Debug)]
enum Noted {
    Frame(Instant),
    Report {
        dev: u8,
        at: Instant,
        latency_us: Option<i64>,
        battery: Option<u8>,
        /// What it came to, and whether a control really changed.
        controls: Option<(xbox360::State, bool)>,
    },
}

impl Later {
    /// How long anything waits: a state takes a few milliseconds to build.
    const AT_MOST: Duration = Duration::from_millis(50);

    /// A frame came.
    pub fn frame(&mut self, at: Instant) {
        self.noted.push(Noted::Frame(at));
    }

    /// An input report came ([`Model::input_report`],
    /// [`Model::device_controls`]).
    pub fn report(
        &mut self,
        dev: u8,
        at: Instant,
        latency_us: Option<i64>,
        battery: Option<u8>,
        controls: Option<(xbox360::State, bool)>,
    ) {
        self.noted.push(Noted::Report {
            dev,
            at,
            latency_us,
            battery,
            controls,
        });
    }

    /// Whether anything is kept back.
    #[must_use]
    pub fn any(&self) -> bool {
        !self.noted.is_empty()
    }

    /// Whether the oldest has waited as long as it may at `now`.
    #[must_use]
    pub fn overdue(&self, now: Instant) -> bool {
        self.noted.first().is_some_and(|first| {
            let (Noted::Frame(at) | Noted::Report { at, .. }) = first;
            now.saturating_duration_since(*at) >= Self::AT_MOST
        })
    }
}

/// Everything live.
#[derive(Debug, Clone, Default)]
pub struct Model {
    /// When a device last sent input over a network link (not USB).
    pub last_network_input: Option<Instant>,
    /// Nodes, in the order they were found.
    pub nodes: Vec<NodeState>,
    /// Devices, in the order they first connected.
    pub devices: Vec<DeviceState>,
    /// Each device's signal over the last ten minutes, by node.
    pub signal: SignalHistory,
    /// Each device's own Bluetooth name as last seen, by address; kept in
    /// `device-names.toml` so a pinned device that is away can be named.
    pub remembered: BTreeMap<String, String>,
    /// Each gamepad's player slot (`crate::players`), kept up to date as
    /// devices come and go and the settings change.
    pub players: SlotTable,
    /// Devices away for their grace period (`crate::grace`): still players,
    /// so a handoff between nodes doesn't cost a slot.
    pub parked: BTreeSet<String>,
    /// Devices lent to another computer for a test: still players here, so
    /// they have their slot when they're back. Each with when it was last
    /// known to be lent.
    pub lent: BTreeMap<String, Instant>,
    /// Counts changes to the slots; node threads compare it to show a
    /// device's new number on its lights.
    pub players_epoch: Arc<AtomicU64>,
}

// =============================================================================
// Public API: rates
// =============================================================================

impl Rate {
    /// Counts one event at `now`.
    pub fn add(&mut self, now: Instant) {
        let start = *self.start.get_or_insert(now);
        self.count = self.count.saturating_add(1);
        let elapsed = now.saturating_duration_since(start);
        if elapsed >= RATE_WINDOW {
            self.per_s = f64::from(self.count) / elapsed.as_secs_f64();
            self.start = Some(now);
            self.count = 0;
        }
    }

    /// Events per second as of `now`, to one decimal.
    #[must_use]
    pub fn per_s(&self, now: Instant) -> f64 {
        let Some(start) = self.start else {
            return 0.0;
        };
        let elapsed = now.saturating_duration_since(start);
        let rate = if elapsed >= RATE_STALE {
            f64::from(self.count) / elapsed.as_secs_f64()
        } else {
            self.per_s
        };
        (rate * 10.0).round() / 10.0
    }
}

// =============================================================================
// Public API: changes from the node threads
// =============================================================================

impl NodeState {
    /// A node never heard from here.
    fn new(serial: &str) -> Self {
        Self {
            serial: serial.to_owned(),
            plugged_in: false,
            link: Link::Usb,
            wifi: None,
            wifi_scan: None,
            switch2_heard: None,
            tv: None,
            tv_full: false,
            pad: None,
            wifi_change: None,
            update: None,
            firmware: None,
            board: None,
            hello_at: None,
            protocol: None,
            max_devices: DEFAULT_MAX_DEVICES,
            frames: Rate::default(),
            dropped: 0,
            round_trip_us: None,
            delay: DelayWindow::default(),
            checks: DelayWindow::default(),
            stalls: StallTracker::default(),
            radio: super::radio::RadioHistory::default(),
            devs: BTreeMap::new(),
            bluetooth: None,
            bluetooth_refused: false,
            bluetooth_sent: None,
            seen: None,
        }
    }
}

impl Model {
    fn node_mut(&mut self, serial: &str) -> &mut NodeState {
        let index = match self.nodes.iter().position(|n| n.serial == serial) {
            Some(index) => index,
            None => {
                self.nodes.push(NodeState::new(serial));
                self.nodes.len() - 1
            }
        };
        &mut self.nodes[index]
    }

    fn device_mut(&mut self, address: &str) -> Option<&mut DeviceState> {
        self.devices.iter_mut().find(|d| d.address == address)
    }

    pub(crate) fn device_at(&mut self, serial: &str, dev: u8) -> Option<&mut DeviceState> {
        let node = self.nodes.iter().find(|n| n.serial == serial)?;
        let address = node.devs.get(&dev)?.clone();
        self.device_mut(&address)
    }

    /// A node was found (on USB, or connected over Wi-Fi) and its tunnel is
    /// being opened.
    pub fn node_found(&mut self, serial: &str, link: Link) {
        let node = self.node_mut(serial);
        node.plugged_in = true;
        node.link = link;
        node.frames = Rate::default();
        let usb = (link == Link::Usb).then_some("USB");
        node.seen = (link != Link::Computer && !is_computer_id(serial))
            .then(|| (crate::share::now_ms(), Via::new(link_text(link), usb)));
    }

    /// A node's session is running (said with its regular traffic, about
    /// five times a second): a node whose entry is missing, as when it was
    /// removed while its session ran, or shows it offline, is put right with
    /// the link the session has. Cheap when nothing is wrong. Whether it had
    /// to be put right.
    pub fn node_alive(&mut self, serial: &str, link: Link) -> bool {
        if self
            .nodes
            .iter()
            .any(|n| n.serial == serial && n.plugged_in)
        {
            return false;
        }
        self.node_found(serial, link);
        true
    }

    /// Where the node just found is connected: `link` (`usb`, `wifi` or
    /// `adapter`, this PC's own adapter) at `place` (a Wi-Fi node's peer
    /// address and port, a serial node's port).
    pub fn node_via(&mut self, serial: &str, link: &str, place: Option<&str>) {
        if let Some(seen) = &mut self.node_mut(serial).seen {
            seen.1 = Via::new(link, place);
        }
    }

    /// A node said `HELLO`. A node restarting into an update is confirming
    /// it if it runs the new version now, rolled back if not; one that was
    /// confirming has rolled back if it comes back on another version.
    /// Returns what that meant for its update, if anything.
    pub fn node_hello(
        &mut self,
        serial: &str,
        firmware: [u8; 3],
        protocol: u16,
        max_devices: u8,
    ) -> Option<UpdateEvent> {
        let now = Instant::now();
        let node = self.node_mut(serial);
        node.firmware = Some(firmware);
        node.board = None; // its NODE_BOARD follows, if it sends one
        node.hello_at = Some(now);
        node.radio.forget_asking();
        node.protocol = Some(protocol);
        node.max_devices = max_devices;
        node.bluetooth_sent = None;
        node.bluetooth_refused = false;
        if firmware < BLUETOOTH_FIRMWARE {
            node.bluetooth = None;
        }
        let update = node.update.as_mut()?;
        let rolled_back = |update: &NodeUpdate| {
            format!(
                "Rolled back: the node came back on {}, not {}",
                crate::firmware::version_text(firmware),
                crate::firmware::version_text(update.version)
            )
        };
        match update.phase {
            UpdatePhase::Restarting(since) if since.elapsed() <= update.restart_timeout() => {
                if firmware == update.version {
                    update.phase = UpdatePhase::Confirming(now);
                    update.away = false;
                    Some(UpdateEvent::Confirming)
                } else {
                    let why = rolled_back(update);
                    update.phase = UpdatePhase::Failed;
                    update.error = Some(why.clone());
                    Some(UpdateEvent::RolledBack(why))
                }
            }
            UpdatePhase::Confirming(since) => {
                if firmware == update.version {
                    update.away = false;
                    if now.saturating_duration_since(since) >= UPDATE_CONFIRM_WINDOW {
                        update.phase = UpdatePhase::Done;
                        return Some(UpdateEvent::Done);
                    }
                    None
                } else {
                    let why = format!(
                        "{}. It may not have confirmed the new firmware in time.",
                        rolled_back(update)
                    );
                    update.phase = UpdatePhase::Failed;
                    update.error = Some(why.clone());
                    Some(UpdateEvent::RolledBack(why))
                }
            }
            _ => None,
        }
    }

    /// The node was flashed over USB: why its last update failed no longer
    /// counts.
    pub fn update_over(&mut self, serial: &str) {
        for node in self.nodes.iter_mut().filter(|n| n.serial == serial) {
            node.update = None;
        }
    }

    /// Whether an update is running for a node at `now`: sending, checking,
    /// or restarting and not yet given up on.
    #[must_use]
    pub fn update_running(&self, serial: &str, now: Instant) -> bool {
        self.nodes
            .iter()
            .find(|n| n.serial == serial)
            .is_some_and(|n| {
                matches!(
                    update_view(n, now),
                    Some(("sending" | "verifying" | "restarting" | "confirming", _))
                )
            })
    }

    /// An update to `version` (`size` bytes) is starting for a node.
    pub fn update_started(&mut self, serial: &str, version: [u8; 3], size: u32) {
        let node = self.node_mut(serial);
        let over_wifi = node.link == Link::Wifi;
        node.update = Some(NodeUpdate {
            phase: UpdatePhase::Sending,
            version,
            size,
            sent: 0,
            error: None,
            away: false,
            over_wifi,
        });
    }

    /// `sent` bytes of a node's update are written.
    pub fn update_progress(&mut self, serial: &str, sent: u32) {
        if let Some(update) = &mut self.node_mut(serial).update {
            update.sent = sent.min(update.size);
        }
    }

    /// A node's update moved on to `phase`.
    pub fn update_phase(&mut self, serial: &str, phase: UpdatePhase) {
        if let Some(update) = &mut self.node_mut(serial).update {
            update.phase = phase;
        }
    }

    /// A node's update failed.
    pub fn update_failed(&mut self, serial: &str, error: &str) {
        if let Some(update) = &mut self.node_mut(serial).update {
            update.phase = UpdatePhase::Failed;
            update.error = Some(error.to_owned());
        }
    }

    /// A node sent its `BLUETOOTH_STATE`; the owner wants it `wanted`.
    /// Returns whether to send `BLUETOOTH_SET` with `wanted`: once per
    /// disagreement, so a node that stays at the other state isn't asked
    /// again and again.
    pub fn node_bluetooth_state(&mut self, serial: &str, enabled: bool, wanted: bool) -> bool {
        let node = self.node_mut(serial);
        node.bluetooth = Some(enabled);
        node.bluetooth_refused = false;
        if enabled == wanted {
            node.bluetooth_sent = None;
            return false;
        }
        if node.bluetooth_sent == Some(wanted) {
            return false;
        }
        node.bluetooth_sent = Some(wanted);
        true
    }

    /// The connected nodes whose Bluetooth isn't as `config` wants it, and
    /// weren't asked for that yet, with what it wants.
    #[must_use]
    pub fn bluetooth_to_ask(&self, config: &Config) -> Vec<(String, bool)> {
        let nodes = self.nodes.iter().filter(|n| n.plugged_in);
        nodes
            .filter_map(|n| {
                let wanted = config.node_bluetooth(&n.serial);
                let now = n.bluetooth_sent.or(n.bluetooth)?;
                (now != wanted).then(|| (n.serial.clone(), wanted))
            })
            .collect()
    }

    /// A `BLUETOOTH_SET` with `enabled` is being sent to a node.
    pub fn bluetooth_asked(&mut self, serial: &str, enabled: bool) {
        self.node_mut(serial).bluetooth_sent = Some(enabled);
    }

    /// A node answered `BLUETOOTH_SET` with `ERROR`: its firmware can't.
    pub fn node_bluetooth_refused(&mut self, serial: &str) {
        let node = self.node_mut(serial);
        node.bluetooth_refused = true;
        node.bluetooth = None;
        node.bluetooth_sent = None;
    }

    /// Whether a node can turn its Bluetooth off: `None` until its firmware
    /// is known.
    #[must_use]
    pub fn bluetooth_supported(&self, serial: &str) -> Option<bool> {
        self.nodes
            .iter()
            .find(|n| n.serial == serial)
            .and_then(bluetooth_supported)
    }

    /// Whether a node is connected now with firmware that takes
    /// `BLUETOOTH_SET`.
    #[must_use]
    pub fn bluetooth_reachable(&self, serial: &str) -> bool {
        self.nodes
            .iter()
            .find(|n| n.serial == serial)
            .is_some_and(|n| n.plugged_in && bluetooth_supported(n) == Some(true))
    }

    /// A node's `bluetooth` object, as the state shows it.
    #[must_use]
    pub fn node_bluetooth_json(&self, serial: &str, config: &Config) -> Value {
        let node = self.nodes.iter().find(|n| n.serial == serial);
        bluetooth_json(node, config.node_bluetooth(serial))
    }

    /// A node sent its Wi-Fi state.
    pub fn node_wifi(&mut self, serial: &str, status: WifiStatus) {
        self.node_mut(serial).wifi = Some(status);
    }

    /// A node said how a change of its Wi-Fi went. Whether that is news.
    pub fn node_wifi_change(&mut self, serial: &str, said: super::node_wifi::Said) -> bool {
        let node = self.node_mut(serial);
        if node.wifi_change.is_some_and(|(before, _)| before == said) {
            return false;
        }
        node.wifi_change = Some((said, Instant::now()));
        true
    }

    /// Whether a node said less than `within` ago that it tries a new
    /// network, and nothing since.
    #[must_use]
    pub fn wifi_change_running(&self, serial: &str, within: Duration) -> bool {
        let node = self.nodes.iter().find(|n| n.serial == serial);
        node.and_then(|n| n.wifi_change)
            .is_some_and(|(said, at)| said.state == 1 && at.elapsed() < within)
    }

    /// A `WIFI_SCAN` was sent to a node.
    pub fn node_scan_started(&mut self, serial: &str, now: Instant, wall: SystemTime) {
        let node = self.node_mut(serial);
        let scan = node.wifi_scan.get_or_insert(WifiScan {
            running: None,
            at: None,
            ok: false,
            networks: Vec::new(),
        });
        scan.running = Some((now, wall));
    }

    /// A node sent its `WIFI_SCAN_RESULT`. Returns how many networks it found.
    pub fn node_scan_result(
        &mut self,
        serial: &str,
        status: u8,
        mut networks: Vec<WifiNetwork>,
        wall: SystemTime,
    ) -> usize {
        // Strongest first; 0 means no reading and goes last.
        networks.sort_by_key(|n| (n.rssi == 0, std::cmp::Reverse(n.rssi)));
        let found = networks.len();
        self.node_mut(serial).wifi_scan = Some(WifiScan {
            running: None,
            at: Some(wall),
            ok: status == 0,
            networks,
        });
        found
    }

    /// Where node `serial`'s update is, as the state names it.
    #[must_use]
    pub fn update_state(&self, serial: &str, now: Instant) -> Option<&'static str> {
        let node = self.nodes.iter().find(|n| n.serial == serial)?;
        update_view(node, now).map(|(state, _)| state)
    }

    /// Why node `serial`'s last update failed.
    #[must_use]
    pub fn update_error(&self, serial: &str) -> Option<String> {
        let node = self.nodes.iter().find(|n| n.serial == serial)?;
        update_view(node, Instant::now()).and_then(|(_, error)| error)
    }

    /// A node's firmware and how it's connected, while it's connected.
    #[must_use]
    pub fn node_link(&self, serial: &str) -> Option<(Link, Option<[u8; 3]>)> {
        let node = self.nodes.iter().find(|n| n.serial == serial)?;
        node.plugged_in.then_some((node.link, node.firmware))
    }

    /// Whether a node here is on Wi-Fi: linked over it, or, linked over USB,
    /// saying it's connected.
    #[must_use]
    pub fn node_on_wifi(&self, serial: &str) -> bool {
        self.nodes.iter().any(|n| {
            n.serial == serial
                && n.plugged_in
                && (n.link == Link::Wifi || n.wifi.as_ref().is_some_and(|w| w.link_status == 3))
        })
    }

    /// A node said which board it is (`NODE_BOARD`, after `HELLO`).
    pub fn node_board(&mut self, serial: &str, board: NodeBoard) {
        self.node_mut(serial).board = Some(board);
    }

    /// A node's board: its SDK name and whether it takes updates over the
    /// tunnel. A node that hasn't said is the day-to-day board, which does.
    #[must_use]
    pub fn board_of(&self, serial: &str) -> (String, bool) {
        let said = self
            .nodes
            .iter()
            .find(|n| n.serial == serial)
            .and_then(|n| n.board.clone());
        match said {
            Some(board) => (board.sdk, board.updates),
            None => (crate::firmware::default_board().sdk.to_owned(), true),
        }
    }

    /// A frame arrived from a node.
    pub fn node_frame(&mut self, serial: &str, now: Instant) {
        self.node_mut(serial).frames.add(now);
    }

    /// A frame from a node couldn't be read.
    pub fn node_dropped(&mut self, serial: &str) {
        let node = self.node_mut(serial);
        node.dropped = node.dropped.saturating_add(1);
    }

    /// A node's best recent round trip, µs.
    pub fn node_round_trip(&mut self, serial: &str, micros: u64) {
        self.node_mut(serial).round_trip_us = Some(micros);
    }

    /// A node's periodic `PING` was answered after `micros` (µs, at
    /// `now`); kept for the delay shown while no input comes.
    pub fn node_check(&mut self, serial: &str, now: Instant, micros: u64) {
        let micros = i64::try_from(micros).unwrap_or(i64::MAX);
        if let Some(node) = self.nodes.iter_mut().find(|n| n.serial == serial) {
            node.checks.add(now, micros);
        }
    }

    /// An input of a node reached this PC `micros` after the node had it.
    /// Kept for the node's delay figures; a Wi-Fi node's is also judged for
    /// stalls (USB nodes and links between servers aren't).
    pub fn node_input_delay(&mut self, serial: &str, now: Instant, micros: i64) {
        let micros = micros.max(0);
        let Some(node) = self.nodes.iter_mut().find(|n| n.serial == serial) else {
            return;
        };
        node.delay.add(now, micros);
        if node.link == Link::Wifi {
            node.stalls.input(now, micros);
        }
    }

    /// Time has passed: the stutters to look into and to log. Called about
    /// once a second by the thread that asks.
    pub fn stall_poll(&mut self, now: Instant) -> Vec<(String, Poll)> {
        self.nodes
            .iter_mut()
            .filter_map(|n| {
                let poll = n.stalls.poll(now);
                (poll != Poll::default()).then(|| (n.serial.clone(), poll))
            })
            .collect()
    }

    /// The look into a node's stutter found `result`; the report to log if
    /// that settles it.
    pub fn stall_answer(
        &mut self,
        serial: &str,
        request: &LookupRequest,
        result: LookupResult,
    ) -> Option<SpellReport> {
        let node = self.nodes.iter_mut().find(|n| n.serial == serial)?;
        node.stalls.answered(request.id, result)
    }

    /// A node's thread stopped (unplugged or failed): its devices are gone.
    pub fn node_stopped(&mut self, serial: &str) {
        let now = Instant::now();
        let node = self.node_mut(serial);
        let on_new = node_on_new_firmware(node);
        if let Some(update) = &mut node.update {
            match update.phase {
                UpdatePhase::Sending | UpdatePhase::Verifying => {
                    update.phase = UpdatePhase::Failed;
                    update.error = Some(
                        "The link to the node dropped during the update; nothing changed".into(),
                    );
                }
                // Kept the new firmware for the whole window: done, whatever
                // happens next.
                UpdatePhase::Confirming(since)
                    if on_new && now.saturating_duration_since(since) >= UPDATE_CONFIRM_WINDOW =>
                {
                    update.phase = UpdatePhase::Done;
                }
                UpdatePhase::Confirming(_) => update.away = true,
                _ => {}
            }
        }
        node.plugged_in = false;
        node.tv = None;
        node.pad = None;
        if let Some(seen) = &mut node.seen {
            seen.0 = crate::share::now_ms();
        }
        node.bluetooth_sent = None;
        node.frames = Rate::default();
        node.round_trip_us = None;
        node.delay.clear();
        node.checks.clear();
        node.stalls.reset();
        let devs: Vec<u8> = node.devs.keys().copied().collect();
        for dev in devs {
            self.mark_disconnected(serial, dev);
        }
        self.settle_players();
    }

    /// A device is presented through a node (exported, or joined a pair).
    pub fn device_connected(&mut self, serial: &str, presented: &Presented<'_>) {
        self.put_device(serial, presented, None);
        self.settle_players();
    }

    /// [`Self::device_connected`] without working the slots out again;
    /// `routed` is where it plays instead, and whether it waits there.
    fn put_device(
        &mut self,
        serial: &str,
        presented: &Presented<'_>,
        routed: Option<(&str, bool)>,
    ) {
        let dev = presented.dev;
        if self
            .nodes
            .iter()
            .any(|n| n.serial == serial && n.devs.contains_key(&dev.dev))
        {
            self.mark_disconnected(serial, dev.dev); // announced again
        }
        let address = address_text(&dev.address);
        // The same device can't be on two nodes at once; the newest wins.
        for node in &mut self.nodes {
            node.devs.retain(|_, a| *a != address);
        }
        self.node_mut(serial).devs.insert(dev.dev, address.clone());
        let state = DeviceState {
            address: address.clone(),
            name: dev.name.clone(),
            family: presented.family.to_owned(),
            xbox360: xbox360_option(dev).as_str(),
            connected: true,
            node: Some(serial.to_owned()),
            transport: match dev.transport {
                Transport::Classic => "classic",
                Transport::Le => "le",
                Transport::Other(_) => "other",
            },
            kind: crate::hid_kind::classify(&dev.descriptor, dev.id_source, dev.vendor_id).as_str(),
            vendor_id: dev.vendor_id,
            product_id: dev.product_id,
            busid: routed.is_none().then(|| presented.busid.to_owned()),
            reports: Rate::default(),
            inputs: 0,
            latency_us: None,
            battery: None,
            identify: false,
            controls: None,
            last_input: None,
            plays_on: routed.map(|(computer, _)| computer.to_owned()),
            waiting: routed.is_some_and(|(_, waiting)| waiting),
            sound: None,
            mic: MicState::Closed,
        };
        match self.device_mut(&address) {
            Some(old) => *old = state,
            None => self.devices.push(state),
        }
        self.parked.remove(&address);
        if routed.is_none() {
            self.lent.remove(&address);
        }
    }

    /// A device connected through a node plays on another computer
    /// (`computer`), or waits for it (`waiting`): it's connected, but not
    /// presented here, and isn't one of this computer's players.
    pub fn device_routed(
        &mut self,
        serial: &str,
        dev: &DevConnected,
        computer: &str,
        waiting: bool,
    ) {
        let presented = Presented {
            dev,
            family: "",
            busid: "",
        };
        self.put_device(serial, &presented, Some((computer, waiting)));
        self.settle_players();
    }

    /// Remembers a device's own name. Returns whether it changed (so the
    /// caller saves only then); an empty name is ignored.
    pub fn remember_name(&mut self, address: &str, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() || self.remembered.get(address).is_some_and(|n| n == name) {
            return false;
        }
        self.remembered.insert(address.to_owned(), name.to_owned());
        true
    }

    /// Whether the device at `address` is connected through a node other
    /// than `serial` now (it was announced there since).
    #[must_use]
    pub fn connected_elsewhere(&self, address: &str, serial: &str) -> bool {
        self.devices.iter().any(|d| {
            d.address == address && d.connected && d.node.as_deref().is_some_and(|n| n != serial)
        })
    }

    /// A device left its node.
    pub fn device_disconnected(&mut self, serial: &str, dev: u8) {
        self.mark_disconnected(serial, dev);
        self.settle_players();
    }

    /// [`Self::device_disconnected`] without working the slots out again.
    fn mark_disconnected(&mut self, serial: &str, dev: u8) {
        if let Some(device) = self.device_at(serial, dev) {
            device.connected = false;
            device.node = None;
            device.busid = None;
            device.reports = Rate::default();
            device.latency_us = None;
            device.battery = None;
            device.controls = None;
            device.last_input = None;
            device.plays_on = None;
            device.waiting = false;
        }
        if let Some(node) = self.nodes.iter_mut().find(|n| n.serial == serial) {
            node.devs.remove(&dev);
        }
    }

    /// A node sent `RADIO_STATS`.
    pub fn radio_stats(
        &mut self,
        serial: &str,
        stats: crate::tunnel::message::RadioStats,
        now: Instant,
    ) {
        if let Some(node) = self.nodes.iter_mut().find(|n| n.serial == serial) {
            node.radio.record(stats, &node.devs, now);
        }
    }

    /// A node sent `LINK_QUALITY` for one of its devices: `dbm`, or `None`
    /// when it had no reading. Kept under the device's address, so its
    /// history carries on across nodes and reconnects.
    pub fn link_quality(&mut self, serial: &str, dev: u8, dbm: Option<i8>, now: Instant) {
        let Some(address) = self
            .nodes
            .iter()
            .find(|n| n.serial == serial)
            .and_then(|n| n.devs.get(&dev))
            .cloned()
        else {
            return;
        };
        self.signal.record(&address, serial, dbm, now);
    }

    /// What a node says of headphones' sound: the format they take, their
    /// volume, or how it goes.
    pub fn device_sound(&mut self, serial: &str, dev: u8, message: &Message) {
        let node = self.nodes.iter().find(|n| n.serial == serial);
        let Some(address) = node.and_then(|n| n.devs.get(&dev)).cloned() else {
            return;
        };
        let Some(device) = self.device_mut(&address) else {
            return;
        };
        match (message, &mut device.sound) {
            (Message::AudioFormat(format), sound) => {
                *sound = Some((*format, None));
                device.mic = MicState::Closed;
            }
            (Message::AudioMic { state, .. }, _) => device.mic = *state,
            (Message::AudioVolume { volume, .. }, Some((format, _))) => {
                format.volume = Some(*volume);
            }
            (Message::AudioStatus(status), Some((_, last))) => *last = Some(*status),
            _ => {}
        }
    }

    /// An input report from a device: counts it, and keeps its latency
    /// (µs, if the clocks are synced) and battery.
    pub fn input_report(
        &mut self,
        serial: &str,
        dev: u8,
        now: Instant,
        latency_us: Option<i64>,
        battery: Option<u8>,
    ) {
        if self
            .nodes
            .iter()
            .any(|n| n.serial == serial && n.link != Link::Usb)
        {
            self.last_network_input = Some(now);
        }
        if let Some(micros) = latency_us {
            self.node_input_delay(serial, now, micros);
        }
        if let Some(device) = self.device_at(serial, dev) {
            device.reports.add(now);
            // These only report what happens; a controller's controls are
            // compared (`Self::device_controls`).
            if matches!(device.kind, "keyboard" | "mouse") {
                device.inputs = device.inputs.wrapping_add(1);
            }
            #[allow(clippy::cast_precision_loss)] // µs latencies are small
            if let Some(sample) = latency_us.filter(|&l| l >= 0).map(|l| l as f64) {
                device.latency_us = Some(
                    device
                        .latency_us
                        .map_or(sample, |avg| avg + (sample - avg) * LATENCY_WEIGHT),
                );
            }
            if battery.is_some() {
                device.battery = battery;
            }
        }
    }

    /// How often each connected device had input, by address.
    #[must_use]
    pub fn inputs(&self) -> BTreeMap<String, u32> {
        let connected = self.devices.iter().filter(|d| d.connected);
        connected.map(|d| (d.address.clone(), d.inputs)).collect()
    }

    /// Whether a device sent input over a network link in the `within` before
    /// `now`: somebody plays on this PC through Wi-Fi or another server.
    #[must_use]
    pub fn network_input_since(&self, now: Instant, within: Duration) -> bool {
        self.last_network_input
            .is_some_and(|at| now.saturating_duration_since(at) < within)
    }

    /// Whether Identify can rumble a just-presented device.
    pub fn device_can_identify(&mut self, serial: &str, dev: u8, identify: bool) {
        if let Some(device) = self.device_at(serial, dev) {
            device.identify = identify;
        }
    }

    /// Takes in what a node's thread kept back ([`Later`]), in the order it
    /// came.
    pub fn take_in(&mut self, serial: &str, later: &mut Later) {
        for noted in later.noted.drain(..) {
            match noted {
                Noted::Frame(at) => self.node_frame(serial, at),
                Noted::Report {
                    dev,
                    at,
                    latency_us,
                    battery,
                    controls,
                } => {
                    self.input_report(serial, dev, at, latency_us, battery);
                    if let Some((controls, changed)) = controls {
                        self.device_controls(serial, dev, controls, changed, at);
                    }
                }
            }
        }
    }

    /// The controls a report from a device came to, and whether a control
    /// really changed ([`crate::profile::tuning::Activity`]).
    pub fn device_controls(
        &mut self,
        serial: &str,
        dev: u8,
        controls: xbox360::State,
        changed: bool,
        now: Instant,
    ) {
        if let Some(device) = self.device_at(serial, dev) {
            device.controls = Some(controls);
            if changed {
                device.inputs = device.inputs.wrapping_add(1);
            }
            if changed || device.last_input.is_none() {
                device.last_input = Some(now);
            }
        }
    }
}

// =============================================================================
// Public API: players
// =============================================================================

impl Model {
    /// The player rules from the settings changed (or were first read).
    pub fn set_player_rules(&mut self, rules: Rules) {
        if self.players.set_rules(rules) {
            self.players_epoch.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// A device is away for its grace period (`parked`), or no longer is
    /// (back, or the period is over). While parked it keeps its slot.
    pub fn device_parked(&mut self, address: &str, parked: bool) {
        let changed = if parked {
            self.parked.insert(address.to_owned())
        } else {
            self.parked.remove(address)
        };
        if changed {
            self.settle_players();
        }
    }

    /// The device at `address` leaves, lent to another computer: it keeps
    /// its slot until it's back or [`Self::lent_over`].
    pub fn device_lent(&mut self, address: &str, now: Instant) {
        self.lent.insert(address.to_owned(), now);
        self.settle_players();
    }

    /// Forgets the devices that weren't lent any more for [`LENT_LINGER`],
    /// by `is_lent`, and didn't come back; returns them.
    pub fn lent_over(&mut self, is_lent: impl Fn(&str) -> bool, now: Instant) -> Vec<String> {
        let mut over = Vec::new();
        self.lent.retain(|address, seen| {
            if is_lent(address) {
                *seen = now;
            }
            let keep = now.saturating_duration_since(*seen) < LENT_LINGER;
            if !keep {
                over.push(address.clone());
            }
            keep
        });
        if !over.is_empty() {
            self.settle_players();
        }
        over
    }

    /// The computer gave the device at `address` player number `n`, by its
    /// lights (`host_player`); `None`: its virtual device is new and hasn't
    /// been given one yet. In Auto the device takes that number.
    pub fn device_host_player(&mut self, address: &str, n: Option<u8>) {
        if self.players.set_host_player(address, n) {
            self.players_epoch.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The player slot of the device at `address` (a Joy-Con pair's halves
    /// share one), if it has one.
    #[must_use]
    pub fn player_slot(&self, address: &str) -> Option<u8> {
        self.players.slot_of(address)
    }

    /// The player slot of the connected device exported on `busid`, if it
    /// has one.
    #[must_use]
    pub fn player_slot_of_busid(&self, busid: &str) -> Option<u8> {
        self.devices
            .iter()
            .filter(|d| d.connected && d.busid.as_deref() == Some(busid))
            .find_map(|d| self.players.slot_of(&d.address))
    }

    /// Works out every player's slot again from the devices there are now.
    fn settle_players(&mut self) {
        // A phone that left isn't asleep: it's gone.
        let parked = &self.parked;
        self.devices.retain(|d| {
            d.connected || parked.contains(&d.address) || !crate::phone::is_phone_text(&d.address)
        });
        let live = self.player_groups();
        if self.players.update(&live) {
            self.players_epoch.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The players there are now, as groups of addresses in the order the
    /// devices first connected: each connected gamepad, the halves of a
    /// Joy-Con pair (one virtual device) together, and gamepads away for
    /// their grace period. Keyboards, mice and other devices without a
    /// gamepad profile are never players.
    fn player_groups(&self) -> Vec<Vec<String>> {
        let mut groups: Vec<Vec<String>> = Vec::new();
        let mut by_busid: HashMap<&str, usize> = HashMap::new();
        // A device playing on another computer is a player there, not here.
        for device in self
            .devices
            .iter()
            .filter(|d| is_gamepad(d) && d.plays_on.is_none())
        {
            let address = device.address.clone();
            if !device.connected {
                if self.parked.contains(&device.address) {
                    groups.push(vec![address]);
                }
                continue;
            }
            match device.busid.as_deref() {
                Some(busid) => match by_busid.get(busid) {
                    Some(&index) => groups[index].push(address),
                    None => {
                        by_busid.insert(busid, groups.len());
                        groups.push(vec![address]);
                    }
                },
                None => groups.push(vec![address]),
            }
        }
        // Lent ones stay the players they are; of a pair, one half may be
        // back already.
        for address in self.lent.keys() {
            let Some(player) = self.players.player_of(address) else {
                continue;
            };
            if groups.iter().any(|g| g.contains(address)) {
                continue;
            }
            let rest = groups
                .iter_mut()
                .find(|g| g.iter().any(|a| player.members.contains(a)));
            match rest {
                Some(group) => group.push(address.clone()),
                None => groups.push(vec![address.clone()]),
            }
        }
        groups
    }
}

// =============================================================================
// Public API: JSON
// =============================================================================

impl Model {
    /// The other device exported on the same bus ID (a merged Joy-Con
    /// pair, whose halves may be on different nodes), if any.
    #[must_use]
    pub fn pair_with(&self, device: &DeviceState) -> Option<&DeviceState> {
        let busid = device.busid.as_deref().filter(|_| device.connected)?;
        self.devices.iter().find(|other| {
            other.address != device.address
                && other.connected
                && other.busid.as_deref() == Some(busid)
        })
    }

    /// For a Joy-Con, what the window needs to choose its partner: its
    /// side, and every Joy-Con of the other side the service knows
    /// (connected or remembered), with the one chosen even if it's
    /// unknown. `None` for anything else.
    #[must_use]
    pub fn joycon_json(&self, device: &DeviceState, config: &Config) -> Option<Value> {
        let side = joycon_side(&device.name, device.vendor_id, device.product_id)?;
        let other = if side == "left" { "right" } else { "left" };
        let name = |address: &str, own: &str| {
            config
                .devices
                .get(address)
                .and_then(|s| s.name.clone())
                .unwrap_or_else(|| own.to_owned())
        };
        let mut choices: Vec<Value> = self
            .devices
            .iter()
            .filter(|d| joycon_side(&d.name, d.vendor_id, d.product_id) == Some(other))
            .map(|d| json!({"address": d.address, "name": name(&d.address, &d.name), "connected": d.connected}))
            .collect();
        for (address, own) in &self.remembered {
            if joycon_side(own, 0, 0) == Some(other)
                && !self.devices.iter().any(|d| d.address == *address)
            {
                choices.push(
                    json!({"address": address, "name": name(address, own), "connected": false}),
                );
            }
        }
        let chosen = config.device(&device.address).joycon_partner;
        if !chosen.is_empty() && !choices.iter().any(|c| c["address"] == chosen.as_str()) {
            choices.push(json!({"address": chosen, "name": chosen, "connected": false}));
        }
        Some(json!({"side": side, "choices": choices}))
    }

    /// The name shown for a device: the owner's, else its own. The halves of
    /// a merged Joy-Con pair share one: what the owner calls the right half,
    /// else the left, without its side; else both sides named.
    #[must_use]
    pub fn label(&self, device: &DeviceState, config: &Config) -> String {
        let named = |d: &DeviceState| config.devices.get(&d.address).and_then(|s| s.name.clone());
        let Some(mate) = self.pair_with(device) else {
            return named(device).unwrap_or_else(|| device.name.clone());
        };
        let left = joycon_side(&device.name, device.vendor_id, device.product_id) == Some("left");
        let (first, second) = if left { (mate, device) } else { (device, mate) };
        [first, second]
            .into_iter()
            .filter_map(named)
            .find_map(|name| pair_name(&name))
            .unwrap_or_else(|| {
                if is_gen2(device) || is_gen2(mate) {
                    "Joy-Con 2 (L) + (R)".into()
                } else {
                    "Joy-Con (L) + (R)".into()
                }
            })
    }

    /// One device as `GET /api/v1/state` lists it.
    #[must_use]
    pub fn device_json(&self, device: &DeviceState, config: &Config, now: Instant) -> Value {
        let set = config.device(&device.address);
        // Headphones not seen since the start are known by their setting.
        let kind = match device.kind {
            "unknown" if !set.sound.is_empty() => "audio",
            kind => kind,
        };
        let settings = serde_json::to_value(set).unwrap_or(Value::Null);
        json!({
            "address": device.address,
            "name": device.name,
            "label": self.label(device, config),
            "family": device.family,
            "xbox360": device.xbox360,
            "connected": device.connected,
            "node": device.node,
            "transport": device.transport,
            "phone": crate::phone::is_phone_text(&device.address),
            "kind": kind,
            "sound": device.sound.as_ref().filter(|_| device.connected).map(|s| sound_json(s, device.mic)),
            "vendor_id": device.vendor_id,
            "product_id": device.product_id,
            "busid": device.busid,
            "pair_with": self.pair_with(device).map(|d| d.address.clone()),
            "joycon": self.joycon_json(device, config),
            "player_slot": self.players.slot_of(&device.address),
            "reports_per_s": device.reports.per_s(now),
            "latency_ms": device.latency_us.map(|us| (us / 100.0).round() / 10.0),
            "rssi": device
                .node
                .as_deref()
                .filter(|_| device.connected)
                .and_then(|node| self.signal.latest(&device.address, node, now)),
            "battery": device.battery,
            "identify": device.connected && device.identify,
            "settings": settings,
            "plays_on": device.plays_on.as_ref().filter(|_| device.connected),
            "waiting": device.connected && device.waiting,
            "reconnect_bluetooth": device.connected
                && crate::web::reconnect::can_drop(
                    device
                        .node
                        .as_deref()
                        .and_then(|node| self.nodes.iter().find(|n| n.serial == node))
                        .and_then(|n| n.firmware),
                ),
        })
    }

    /// A device by address as the API shows it; one not seen since the
    /// service started is shown as not connected, named by its address.
    #[must_use]
    pub fn device_json_by_address(&self, address: &str, config: &Config, now: Instant) -> Value {
        match self.devices.iter().find(|d| d.address == address) {
            Some(device) => self.device_json(device, config, now),
            None => {
                let unseen = DeviceState {
                    address: address.to_owned(),
                    name: address.to_owned(),
                    family: String::new(),
                    xbox360: "unknown",
                    connected: false,
                    node: None,
                    transport: "classic",
                    kind: "unknown",
                    vendor_id: 0,
                    product_id: 0,
                    busid: None,
                    reports: Rate::default(),
                    inputs: 0,
                    latency_us: None,
                    battery: None,
                    identify: false,
                    controls: None,
                    last_input: None,
                    plays_on: None,
                    waiting: false,
                    sound: None,
                    mic: MicState::Closed,
                };
                self.device_json(&unseen, config, now)
            }
        }
    }

    /// "Diagnose" (`GET /api/v1/devices/<address>/diagnose`): a connected
    /// device as the state lists it, with its node, link and round trip,
    /// how long since a control changed, and its controls as the host sees
    /// them (after the dead zone and face buttons). `None` if it isn't
    /// connected.
    #[must_use]
    pub fn diagnose_json(&self, address: &str, config: &Config, now: Instant) -> Option<Value> {
        let device = self
            .devices
            .iter()
            .find(|d| d.address == address && d.connected)?;
        let node = device
            .node
            .as_deref()
            .and_then(|serial| self.nodes.iter().find(|n| n.serial == serial));
        let mut json = self.device_json(device, config, now);
        json["node_name"] = json!(node.map(|n| super::node_name(config, &n.serial)));
        json["link"] = json!(node.map(|n| link_text(n.link)));
        json["round_trip_ms"] = json!(node.and_then(|n| n.round_trip_us).map(micros_to_ms));
        json["last_input_s"] =
            json!(device
                .last_input
                .map(|at| (now.duration_since(at).as_secs_f64() * 10.0).round() / 10.0));
        json["controls"] = device.controls.as_ref().map_or(Value::Null, controls_json);
        Some(json)
    }

    /// `GET /api/v1/state`.
    #[must_use]
    pub fn state_json(&self, config: &Config, service: &Value, now: Instant) -> Value {
        let nodes: Vec<Value> = self
            .nodes
            .iter()
            .map(|n| {
                let mut json = node_json(n, config, now);
                json["busy"] = json!(self.busy(n, now));
                json
            })
            .collect();
        let devices: Vec<Value> = self
            .devices
            .iter()
            .map(|d| self.device_json(d, config, now))
            .collect();
        json!({
            "service": service,
            "features": {
                "settings": true,
                "pairing": true,
                "forget": true,
                "node_settings": true,
                "signal": true,
                "network": false,
                "flashing": true,
                "computers": true,
                "wifi_setup": true,
                "wifi_scan": true,
                "ota": true,
                "node_bluetooth": true,
                "identity": true,
                "reconnect": true,
                "node_forget": true,
                "server_names": true,
                "quiet_wifi": true,
                "scan_clear": true,
            },
            "nodes": nodes,
            "devices": devices,
            // Forgotten devices whose settings are kept for if they're
            // paired again.
            "forgotten": config
                .forgotten
                .iter()
                .map(|(address, settings)| json!({
                    "address": address,
                    "name": settings.name,
                    "icon": settings.icon,
                    "color": settings.color,
                }))
                .collect::<Vec<_>>(),
            "players": self.players_json(config),
        })
    }
}

/// `usb` or `wifi`.
#[must_use]
pub fn link_text(link: Link) -> &'static str {
    match link {
        Link::Usb => "usb",
        Link::Wifi => "wifi",
        Link::Computer => "computer",
    }
}

/// A node's `wifi` object in the state: what it last said of its Wi-Fi.
#[must_use]
pub fn wifi_json(status: &WifiStatus) -> Value {
    let state = if !status.configured {
        "not_set"
    } else {
        match status.link_status {
            1 => "joining",
            2 => "no_address",
            3 => "connected",
            -2 => "not_found",
            -3 => "wrong_password",
            s if s < 0 => "failed",
            _ => "down",
        }
    };
    let net = match status.net {
        1 => "connecting",
        2 => "handshake",
        3 => "connected",
        _ => "idle",
    };
    json!({
        "configured": status.configured,
        "state": state,
        "ssid": (status.configured && !status.ssid.is_empty()).then_some(&status.ssid),
        "ip": (!status.ipv4.is_unspecified()).then(|| status.ipv4.to_string()),
        "rssi": (status.rssi != 0).then_some(status.rssi),
        "channel": (status.channel != 0).then_some(status.channel),
        "net": net,
    })
}

/// A node's `wifi_scan` object in the state. A scan with no result after
/// [`SCAN_TIMEOUT`] shows as failed.
#[must_use]
pub fn wifi_scan_json(scan: &WifiScan, now: Instant) -> Value {
    let networks = |list: &[WifiNetwork]| -> Vec<Value> {
        list.iter()
            .map(|n| {
                json!({"ssid": n.ssid, "rssi": (n.rssi != 0).then_some(n.rssi), "secured": n.secured, "channel": n.channel})
            })
            .collect()
    };
    match scan.running {
        Some((started, _)) if now.duration_since(started) < SCAN_TIMEOUT => json!({
            "scanning": true,
            "networks": networks(&scan.networks),
            "at": scan.at.map(rfc3339),
        }),
        Some((_, wall)) => json!({
            "scanning": false,
            "ok": false,
            "at": rfc3339(wall + SCAN_TIMEOUT),
            "networks": [],
        }),
        None => json!({
            "scanning": false,
            "ok": scan.ok,
            "at": scan.at.map(rfc3339),
            "networks": networks(&scan.networks),
        }),
    }
}

/// A device's `sound` in the state: what it takes, and how it goes.
fn sound_json((format, status): &(AudioFormat, Option<AudioStatus>), mic: MicState) -> Value {
    let encoder = crate::sound::sbc::Encoder::new(format);
    json!({
        "rate": format.rate,
        "stereo": format.channels != 0,
        "kbit_s": encoder.map(|e| e.bit_rate(format.rate) / 1000), // null: no sound
        "volume": format.volume.map(|v| (u32::from(v) * 100 + 63) / 127),
        "state": match status.map_or(0, |s| s.state) {
            1 => "filling",
            2 => "playing",
            _ => "stopped",
        },
        "waiting_ms": status.map(|s| s.waiting_ms),
        "missing": status.map(|s| s.missing),
        "late": status.map(|s| s.late),
        "empty": status.map(|s| s.empty),
        "microphone": match mic {
            MicState::Closed => "closed",
            MicState::Opening => "opening",
            MicState::Open => "open",
            MicState::Refused(_) => "refused",
        },
        "microphone_why": mic.why(),
    })
}

/// A node's `board`: `{sdk, name, updates, why}`; `why` says how it's
/// updated when it takes no updates over the tunnel.
fn board_json(board: &NodeBoard) -> Value {
    use crate::firmware::{NO_UPDATES_WHY, SOFTWARE_BOARD, SOFTWARE_UPDATES_WHY};
    let known = crate::firmware::board(&board.sdk);
    // A software node (a PC's own adapter): no Wi-Fi, no firmware image.
    let software = board.sdk == SOFTWARE_BOARD;
    let name = if software {
        "Software node"
    } else {
        known.map_or(board.sdk.as_str(), |b| b.name)
    };
    let why = if software {
        SOFTWARE_UPDATES_WHY
    } else {
        NO_UPDATES_WHY
    };
    json!({
        "sdk": board.sdk,
        "name": name,
        "software": software,
        "updates": board.updates && !software,
        "sound": board.sound,
        "microphone": board.microphone,
        "why": (!board.updates || software).then_some(why),
    })
}

/// A node's `update` object in the state: `state` is `idle`, `sending`,
/// `verifying`, `restarting`, `confirming`, `done` or `failed`; `percent` is
/// how much is written. A node restarting for longer than its
/// [`NodeUpdate::restart_timeout`] shows as failed; one confirming is done once
/// [`UPDATE_CONFIRM_WINDOW`] has passed with it still on the new firmware.
#[must_use]
pub fn update_json(node: &NodeState, now: Instant) -> Value {
    let (Some(update), Some((state, error))) = (node.update.as_ref(), update_view(node, now))
    else {
        return json!({"state": "idle", "percent": 0, "error": null, "version": null});
    };
    let percent = if update.size == 0 {
        0
    } else {
        u64::from(update.sent) * 100 / u64::from(update.size)
    };
    json!({
        "state": state,
        "percent": percent,
        "error": error,
        "version": crate::firmware::version_text(update.version),
    })
}

/// A node's `bluetooth` object in the state: `enabled` from its last
/// `BLUETOOTH_STATE` (`null` if unknown, or its firmware can't), `wanted`
/// from the settings, and `supported` (`null` until its firmware is known).
#[must_use]
pub fn bluetooth_json(node: Option<&NodeState>, wanted: bool) -> Value {
    let supported = node.and_then(bluetooth_supported);
    let enabled = node
        .and_then(|n| n.bluetooth)
        .filter(|_| supported != Some(false));
    json!({"enabled": enabled, "wanted": wanted, "supported": supported})
}

// =============================================================================
// Helpers
// =============================================================================

/// Where a node's update is at `now`, as the state names it, and why it
/// failed; `None` when it never had one.
fn update_view(node: &NodeState, now: Instant) -> Option<(&'static str, Option<String>)> {
    let update = node.update.as_ref()?;
    Some(match update.phase {
        UpdatePhase::Sending => ("sending", None),
        UpdatePhase::Verifying => ("verifying", None),
        UpdatePhase::Restarting(since)
            if now.saturating_duration_since(since) <= update.restart_timeout() =>
        {
            ("restarting", None)
        }
        UpdatePhase::Restarting(_) => (
            "failed",
            Some(format!(
                "The node didn't come back within {} s after restarting",
                update.restart_timeout().as_secs()
            )),
        ),
        UpdatePhase::Confirming(since) => {
            let waited = now.saturating_duration_since(since);
            if waited < UPDATE_CONFIRM_WINDOW {
                ("confirming", None)
            } else if node_on_new_firmware(node) {
                ("done", None)
            } else if waited <= UPDATE_CONFIRM_WINDOW + update.restart_timeout() {
                // It went away while confirming: wait a little for it to
                // say which firmware it came back on.
                ("confirming", None)
            } else {
                (
                    "failed",
                    Some(
                        "The node went offline while confirming the new firmware and didn't come back"
                            .to_owned(),
                    ),
                )
            }
        }
        UpdatePhase::Done => ("done", None),
        UpdatePhase::Failed => ("failed", update.error.clone()),
    })
}

/// Whether a node is connected and has said `HELLO` on its update's
/// version since it last went away.
fn node_on_new_firmware(node: &NodeState) -> bool {
    node.update
        .as_ref()
        .is_some_and(|u| node.plugged_in && !u.away && node.firmware == Some(u.version))
}

/// See [`Model::bluetooth_supported`].
fn bluetooth_supported(node: &NodeState) -> Option<bool> {
    if node.bluetooth_refused {
        return Some(false);
    }
    node.firmware.map(|f| f >= BLUETOOTH_FIRMWARE)
}

/// µs as ms to one decimal.
#[allow(clippy::cast_precision_loss)] // µs round trips are small
/// Controls as Diagnose shows them: the buttons held, by Xbox name, and
/// the sticks and triggers.
fn controls_json(state: &xbox360::State) -> Value {
    const NAMES: [(u16, &str); 15] = [
        (button::A, "A"),
        (button::B, "B"),
        (button::X, "X"),
        (button::Y, "Y"),
        (button::LB, "LB"),
        (button::RB, "RB"),
        (button::BACK, "Back"),
        (button::START, "Start"),
        (button::GUIDE, "Guide"),
        (button::LEFT_STICK, "LS"),
        (button::RIGHT_STICK, "RS"),
        (button::DPAD_UP, "Up"),
        (button::DPAD_DOWN, "Down"),
        (button::DPAD_LEFT, "Left"),
        (button::DPAD_RIGHT, "Right"),
    ];
    let held: Vec<&str> = NAMES
        .iter()
        .filter(|(bit, _)| state.buttons & bit != 0)
        .map(|(_, name)| *name)
        .collect();
    json!({
        "buttons": held,
        "left_x": state.left_x,
        "left_y": state.left_y,
        "right_x": state.right_x,
        "right_y": state.right_y,
        "left_trigger": state.left_trigger,
        "right_trigger": state.right_trigger,
    })
}

fn micros_to_ms(micros: u64) -> f64 {
    (micros as f64 / 100.0).round() / 10.0
}

fn is_gen2(device: &DeviceState) -> bool {
    device.name.starts_with("Joy-Con 2")
        || (device.vendor_id == NINTENDO_VENDOR_ID
            && matches!(
                gen2::model(device.product_id),
                Some(gen2::Model::JoyConL | gen2::Model::JoyConR)
            ))
}

/// `name`, what the owner calls one half, as the pair's: without its side.
/// `None` if that leaves only what every Joy-Con is called.
fn pair_name(name: &str) -> Option<String> {
    let name = name.trim();
    let base = ["(L)", "(R)", "(l)", "(r)"]
        .iter()
        .find_map(|side| name.strip_suffix(side))
        .unwrap_or(name)
        .trim_end();
    let plain = ["", "joy-con", "joy-con 2"];
    (!plain.contains(&base.to_lowercase().as_str())).then(|| base.to_owned())
}

/// Which Joy-Con a device is, `left` or `right`: by its USB IDs if known,
/// else by the name it gives itself; `None` if it isn't a Joy-Con.
fn joycon_side(name: &str, vendor_id: u16, product_id: u16) -> Option<&'static str> {
    if vendor_id == NINTENDO_VENDOR_ID {
        match product_id {
            0x2006 | gen2::JOYCON2_L => return Some("left"),
            0x2007 | gen2::JOYCON2_R => return Some("right"),
            _ => {}
        }
    }
    let name = name.strip_prefix("Joy-Con ")?;
    let name = name.strip_prefix("2 ").unwrap_or(name);
    match name {
        "(L)" => Some("left"),
        "(R)" => Some("right"),
        _ => None,
    }
}

/// Whether a device is a gamepad, and so a player: it has a gamepad
/// profile (whether or not the owner passes it through).
fn is_gamepad(device: &DeviceState) -> bool {
    matches!(device.xbox360, "available" | "native")
}

impl Model {
    /// The `players` object in the state: `slots`, `on_leave`,
    /// `pinned_away`; `assigned`, the device pinned to each slot (from the
    /// settings) and `names`, each pinned slot's device name (the owner's
    /// own name for it, else the one it was last seen with, else null);
    /// `live`, who has each slot now (see [`Self::live_slot_json`], null
    /// when free); and `unnumbered`, players with no slot (more players
    /// than slots), in connect order.
    #[must_use]
    pub fn players_json(&self, config: &Config) -> Value {
        let slots = config.settings.players.slots;
        let mut assigned = serde_json::Map::new();
        let mut names = serde_json::Map::new();
        let mut live = serde_json::Map::new();
        let away = self.players.away_pins();
        for slot in 1..=slots {
            let key = slot.to_string();
            let pins = &self.players.rules().pins;
            let address = pins.iter().find(|(_, n)| **n == slot);
            let address = address.map(|(address, _)| address.clone());
            if let Some(address) = &address {
                names.insert(
                    key.clone(),
                    self.pinned_name(config, address)
                        .map_or(Value::Null, |n| json!(n)),
                );
            }
            let away_pin = away.iter().find(|(n, _)| *n == slot).map(|(_, a)| a);
            live.insert(key.clone(), self.live_slot_json(config, slot, away_pin));
            assigned.insert(key, address.map_or(Value::Null, Value::String));
        }
        let unnumbered: Vec<Value> = self
            .players
            .players()
            .iter()
            .filter(|p| p.slot.is_none())
            .map(|p| {
                json!({
                    "address": p.address(),
                    "name": self.player_name(config, p.address()),
                    "connected": self.player_connected(&p.members),
                })
            })
            .collect();
        json!({
            "slots": slots,
            "on_leave": config.settings.players.on_leave,
            "pinned_away": config.settings.players.pinned_away,
            "assigned": assigned,
            "names": names,
            "live": live,
            "unnumbered": unnumbered,
        })
    }

    /// Who has `slot` now: `{address, addresses, name, connected, pinned,
    /// held, lent_by, given}`. `address` is the player's (a Joy-Con pair's first
    /// half), `addresses` all its devices; `connected` is false while it's
    /// away for its grace period. A slot held for a pinned device that's
    /// away (`away_pin`, with `pinned_away = hold`) has that device, not
    /// connected, with `held` true. `lent_by` is the pinned device whose
    /// slot an Auto player has while it's away (`lend`). `given`: an Auto
    /// player has the slot because the computer gave it that number
    /// (`host_player`). Null when free.
    fn live_slot_json(&self, config: &Config, slot: u8, away_pin: Option<&String>) -> Value {
        let rules = self.players.rules();
        let lend = rules.pinned_away == PinnedAway::Lend;
        if let Some(player) = self.players.players().iter().find(|p| p.slot == Some(slot)) {
            let pinned = player.members.iter().any(|a| rules.pin(a) == Some(slot));
            return json!({
                "address": player.address(),
                "addresses": player.members,
                "name": self.player_name(config, player.address()),
                "connected": self.player_connected(&player.members),
                "pinned": pinned,
                "held": false,
                "lent_by": away_pin.filter(|_| lend && !pinned),
                "given": !pinned
                    && player.members.iter().any(|a| self.players.host_player(a) == Some(slot)),
            });
        }
        match away_pin.filter(|_| !lend) {
            Some(address) => json!({
                "address": address,
                "addresses": [address],
                "name": self.pinned_name(config, address),
                "connected": false,
                "pinned": true,
                "held": true,
                "lent_by": null,
                "given": false,
            }),
            None => Value::Null,
        }
    }

    /// The name shown for a player: its device's label.
    fn player_name(&self, config: &Config, address: &str) -> String {
        self.devices
            .iter()
            .find(|d| d.address == address)
            .map_or_else(|| address.to_owned(), |d| self.label(d, config))
    }

    /// Whether any of a player's devices is connected now.
    fn player_connected(&self, members: &[String]) -> bool {
        self.devices
            .iter()
            .any(|d| d.connected && members.contains(&d.address))
    }

    /// A pinned device's name: the owner's, else the one it was last seen
    /// with.
    fn pinned_name<'a>(&'a self, config: &'a Config, address: &str) -> Option<&'a str> {
        let custom = config
            .devices
            .get(address)
            .and_then(|s| s.name.as_deref())
            .map(str::trim)
            .filter(|n| !n.is_empty());
        custom.or_else(|| self.remembered.get(address).map(String::as_str))
    }
}

// =============================================================================
// Tests
// =============================================================================

/// One node in `GET /api/v1/state`.
fn node_json(n: &NodeState, config: &Config, now: Instant) -> Value {
    let shows = config.console_options(&n.serial);
    json!({
        "serial": n.serial,
        "name": super::node_name(config, &n.serial),
        "console_preset": config.node_console(&n.serial),
        "console_wake": config.console_wake.get(&n.serial),
        "switch2_heard": n.switch2_heard.as_ref().and_then(|heard| heard.json(now)),
        "tv": super::tvs::node_json(n),
        "pad": super::pads::node_json(n, config),
        "console_shows": shows.json(shows != config.node_preset_options(&n.serial)),
        "plugged_in": n.plugged_in,
        "firmware": n.firmware.map(|f| format!("{}.{}.{}", f[0], f[1], f[2])),
        "protocol": n.protocol,
        "devices": n.devs.len(),
        "max_devices": n.max_devices,
        "frames_per_s": n.frames.per_s(now),
        "dropped": n.dropped,
        "radio": n.plugged_in && n.firmware.is_some_and(|f| f >= super::radio::RADIO_FIRMWARE),
        "round_trip_ms": n.round_trip_us.map(micros_to_ms),
        "delay": delay_json(n, now),
        "stutter": n.stalls.view(now).map(|v| stutter_json(&v)),
        "latency_warning": super::devtools::latency_warning(
            n.round_trip_us,
            config.settings.network.latency_warn_ms,
        ),
        "link": link_text(n.link),
        "wifi": n.wifi.as_ref().map(wifi_json),
        "wifi_scan": n.wifi_scan.as_ref().map(|s| wifi_scan_json(s, now)),
        "wifi_change": n.wifi_change.map(|(said, _)| said.json()),
        "update": update_json(n, now),
        "board": n.board.as_ref().map(board_json),
        "bluetooth": bluetooth_json(Some(n), config.node_bluetooth(&n.serial)),
        "via": n.seen.as_ref().filter(|_| n.plugged_in).map(|(_, via)| via_json(via)),
        "last_seen": n.seen.as_ref().filter(|_| !n.plugged_in).map(|(at, via)| last_seen_json(*at, via)),
    })
}

/// A node's delay figures: what its inputs took from the node to this PC
/// over the last minute (`from` is `input`), or, with no input, what its
/// periodic checks took (`checks`); null with neither. Unlike
/// `round_trip_ms` (the shortest recent check, for the clock estimate and
/// the slow warning) these are what a person feels.
fn delay_json(n: &NodeState, now: Instant) -> Value {
    let (delay, from) = match (n.delay.summary(now), n.checks.summary(now)) {
        (Some(d), _) => (d, "input"),
        (None, Some(d)) => (d, "checks"),
        (None, None) => return Value::Null,
    };
    json!({
        "typical_ms": micros_to_ms(u64::try_from(delay.typical_us).unwrap_or(0)),
        "worst_ms": micros_to_ms(u64::try_from(delay.worst_us).unwrap_or(0)),
        "from": from,
    })
}

/// A node's last stutter: how long ago it ended (0 while it goes on), how
/// long it lasted, its stalls, the longest hold-up and its cause
/// (`wifi_scan` or `unknown`; unknown is not a guess).
fn stutter_json(v: &crate::stall::SpellView) -> Value {
    json!({
        "ago_s": v.ago_s,
        "length_s": v.length_s,
        "stalls": v.stalls,
        "worst_ms": micros_to_ms(u64::try_from(v.worst_us).unwrap_or(0)),
        "cause": match v.cause {
            Cause::WifiScan => "wifi_scan",
            Cause::Unknown => "unknown",
        },
        "ongoing": v.ongoing,
    })
}

/// Where a node is connected now, in the state: `link` and `where` (or null).
fn via_json(via: &Via) -> Value {
    json!({ "link": via.link, "where": via.place })
}

/// A node's `last_seen` in the state, from this server's own record: when
/// (RFC 3339), by this server, over which link and where. The cluster's
/// record, if newer, replaces it (`Shared::decorate_computers`).
#[must_use]
pub fn last_seen_json(at_ms: u64, via: &Via) -> Value {
    let time = SystemTime::UNIX_EPOCH + Duration::from_millis(at_ms);
    json!({
        "at": rfc3339(time),
        "server": Value::Null,
        "this": true,
        "link": via.link,
        "where": via.place,
    })
}

/// A node no server holds now, known from the cluster (it was seen by
/// one), as `GET /api/v1/state` lists an offline node.
#[must_use]
pub fn offline_node_json(serial: &str, config: &Config, now: Instant) -> Value {
    node_json(&NodeState::new(serial), config, now)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests;
