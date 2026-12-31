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
use crate::tunnel::message::{DevConnected, Transport, WifiNetwork, WifiStatus};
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
            latency_us: None,
            battery: None,
            identify: false,
            controls: None,
            last_input: None,
            plays_on: routed.map(|(computer, _)| computer.to_owned()),
            waiting: routed.is_some_and(|(_, waiting)| waiting),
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
        let settings = serde_json::to_value(config.device(&device.address)).unwrap_or(Value::Null);
        json!({
            "address": device.address,
            "name": device.name,
            "label": self.label(device, config),
            "family": device.family,
            "xbox360": device.xbox360,
            "connected": device.connected,
            "node": device.node,
            "transport": device.transport,
            "kind": device.kind,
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
                    latency_us: None,
                    battery: None,
                    identify: false,
                    controls: None,
                    last_input: None,
                    plays_on: None,
                    waiting: false,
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
            .map(|n| node_json(n, config, now))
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
mod tests {
    use super::*;
    use crate::tunnel::message::IdSource;

    #[test]
    fn a_node_known_only_from_the_cluster_is_listed_offline_with_its_name() {
        let mut config = Config::default();
        config.nodes.insert(
            "ABCD1234".into(),
            crate::web::settings::NodeSettings {
                name: Some("Den".into()),
                ..Default::default()
            },
        );
        let node = offline_node_json("ABCD1234", &config, Instant::now());
        assert_eq!(node["serial"], "ABCD1234");
        assert_eq!(node["name"], "Den");
        assert_eq!(node["plugged_in"], false);
        assert_eq!(node["firmware"], Value::Null);
    }

    /// A made-up Wi-Fi node with one controller, and a model holding it.
    fn wifi_model() -> Model {
        let mut model = Model::default();
        model.node_found("2307530000006681", Link::Wifi);
        model
    }

    #[test]
    fn delay_is_what_inputs_took_and_falls_back_to_the_checks() {
        let mut model = wifi_model();
        let config = Config::default();
        let t0 = Instant::now();
        let shown = |model: &Model, at: Instant| node_json(&model.nodes[0], &config, at);
        assert_eq!(shown(&model, t0)["delay"], Value::Null, "nothing yet");

        model.node_round_trip("2307530000006681", 2_000);
        for (i, us) in [3000_u64, 9000, 5000].into_iter().enumerate() {
            model.node_check("2307530000006681", t0 + Duration::from_secs(i as u64), us);
        }
        let delay = &shown(&model, t0 + Duration::from_secs(3))["delay"];
        assert_eq!(delay["from"], "checks");
        assert_eq!(delay["typical_ms"], 5.0);
        assert_eq!(delay["worst_ms"], 9.0);

        // An input in the last minute: the delay is the inputs'.
        let now = t0 + Duration::from_secs(10);
        for us in [7000, 8000, 41_000] {
            model.node_input_delay("2307530000006681", now, us);
        }
        let json = shown(&model, now);
        assert_eq!(json["delay"]["from"], "input");
        assert_eq!(json["delay"]["typical_ms"], 8.0);
        assert_eq!(json["delay"]["worst_ms"], 41.0);
        // The shortest check is what it was, for the clock and the warning.
        assert_eq!(json["round_trip_ms"], 2.0);

        // A minute without input: back to the checks.
        model.node_check("2307530000006681", t0 + Duration::from_secs(80), 4000);
        let json = shown(&model, t0 + Duration::from_secs(81));
        assert_eq!(json["delay"]["from"], "checks");
        assert_eq!(json["delay"]["typical_ms"], 4.0);
    }

    #[test]
    fn a_node_with_a_spell_shows_it_and_one_without_shows_null() {
        let mut model = wifi_model();
        let config = Config::default();
        let t0 = Instant::now();
        assert_eq!(
            node_json(&model.nodes[0], &config, t0)["stutter"],
            Value::Null
        );
        for i in 0..6_u64 {
            model.node_input_delay(
                "2307530000006681",
                t0 + Duration::from_millis(250 * i),
                120_000,
            );
        }
        let json = node_json(&model.nodes[0], &config, t0 + Duration::from_secs(2));
        assert_eq!(json["stutter"]["stalls"], 6);
        assert_eq!(json["stutter"]["worst_ms"], 120.0);
        assert_eq!(json["stutter"]["cause"], "unknown");
        assert_eq!(json["stutter"]["ongoing"], true);
        assert_eq!(json["stutter"]["ago_s"], 0.0);
        let later = node_json(&model.nodes[0], &config, t0 + Duration::from_secs(190));
        assert_eq!(later["stutter"]["ongoing"], false);
        assert_eq!(later["stutter"]["ago_s"], 188.8);
    }

    #[test]
    fn usb_nodes_and_computers_are_never_judged() {
        for link in [Link::Usb, Link::Computer] {
            let mut model = Model::default();
            model.node_found("2307530000006682", link);
            let t0 = Instant::now();
            for i in 0..20_u64 {
                model.node_input_delay(
                    "2307530000006682",
                    t0 + Duration::from_millis(250 * i),
                    120_000,
                );
            }
            let json = node_json(
                &model.nodes[0],
                &Config::default(),
                t0 + Duration::from_secs(6),
            );
            assert_eq!(json["stutter"], Value::Null);
            assert_eq!(json["delay"]["worst_ms"], 120.0, "the figures still show");
        }
    }

    #[test]
    fn input_reports_feed_the_delay_but_unsynced_ones_do_not() {
        let mut model = wifi_model();
        connect(
            &mut model,
            "2307530000006681",
            &announced(0, 1, "Pad", 0),
            "1-1",
        );
        let t0 = Instant::now();
        model.input_report("2307530000006681", 0, t0, None, None);
        assert_eq!(
            node_json(&model.nodes[0], &Config::default(), t0)["delay"],
            Value::Null
        );
        model.input_report("2307530000006681", 0, t0, Some(6000), None);
        assert_eq!(
            node_json(&model.nodes[0], &Config::default(), t0)["delay"]["typical_ms"],
            6.0
        );
        model.node_stopped("2307530000006681");
        assert_eq!(
            node_json(&model.nodes[0], &Config::default(), t0)["delay"],
            Value::Null
        );
    }

    #[test]
    fn a_node_whose_session_runs_never_shows_offline() {
        let (mut model, config) = (Model::default(), Config::default());
        let now = Instant::now();
        let shown = |model: &Model| node_json(&model.nodes[0], &config, now);
        model.node_found("N1", Link::Wifi);
        assert!(!model.node_alive("N1", Link::Wifi), "nothing to put right");

        // Removed while its session runs; the next thing the session says
        // makes an offline entry, which was the bug.
        model.nodes.clear();
        model.node_round_trip("N1", 4000);
        assert_eq!(shown(&model)["plugged_in"], false);
        assert!(model.node_alive("N1", Link::Wifi), "put right");
        let node = shown(&model);
        assert_eq!(node["plugged_in"], true);
        assert_eq!(node["link"], "wifi");
        assert_eq!(node["last_seen"], Value::Null);
        assert!(node["round_trip_ms"].is_number(), "what it knew stays");

        // The entry gone altogether, and a node on USB.
        model.nodes.clear();
        assert!(model.node_alive("N1", Link::Usb));
        assert_eq!(model.nodes.len(), 1);
        assert_eq!(shown(&model)["link"], "usb");
        assert_eq!(shown(&model)["via"], json!({"link": "usb", "where": "USB"}));
        assert!(!model.node_alive("N1", Link::Usb), "once is enough");

        // A session that ended is offline, as before.
        model.node_stopped("N1");
        assert_eq!(shown(&model)["plugged_in"], false);
    }

    #[test]
    fn a_node_remembers_how_it_was_connected_and_when_it_stopped() {
        let mut model = Model::default();
        let config = Config::default();
        let now = Instant::now();
        let node = |model: &Model| node_json(&model.nodes[0], &config, now);
        model.node_found("N1", Link::Usb);
        let first = node(&model);
        assert_eq!(first["last_seen"], Value::Null, "connected");
        assert_eq!(first["via"], json!({"link": "usb", "where": "USB"}));
        model.node_via("N1", "usb", Some("COM9"));
        assert_eq!(node(&model)["via"]["where"], "COM9");
        model.node_stopped("N1");
        let off = node(&model);
        assert_eq!(off["via"], Value::Null);
        assert_eq!(off["last_seen"]["link"], "usb");
        assert_eq!(off["last_seen"]["where"], "COM9");
        assert_eq!(off["last_seen"]["this"], true);
        // Over Wi-Fi: the peer's address, and no `where` before it's known.
        model.node_found("N2", Link::Wifi);
        assert_eq!(model.nodes[1].seen.as_ref().unwrap().1.place, None);
        model.node_via("N2", "wifi", Some("192.168.1.60:51234"));
        model.node_stopped("N2");
        let wifi = node_json(&model.nodes[1], &config, now);
        assert_eq!(wifi["last_seen"]["where"], "192.168.1.60:51234");
        assert_eq!(wifi["link"], "wifi");
        // Its own adapter.
        model.node_found("N3", Link::Usb);
        model.node_via("N3", "adapter", None);
        model.node_stopped("N3");
        let adapter = node_json(&model.nodes[2], &config, now);
        assert_eq!(adapter["last_seen"]["link"], "adapter");
        assert_eq!(adapter["last_seen"]["where"], Value::Null);
    }

    #[test]
    fn a_main_computers_link_has_no_last_seen() {
        let mut model = Model::default();
        let config = Config::default();
        model.node_found("RC000000000000AA", Link::Computer);
        model.node_via("RC000000000000AA", "wifi", Some("192.168.1.61:51234"));
        model.node_stopped("RC000000000000AA");
        let node = node_json(&model.nodes[0], &config, Instant::now());
        assert_eq!(node["last_seen"], Value::Null);
        assert_eq!(node["via"], Value::Null);
        // A node never found has none either.
        let never = offline_node_json("2307530000006681", &config, Instant::now());
        assert_eq!(never["last_seen"], Value::Null);
    }

    fn announced(dev: u8, last: u8, name: &str, product_id: u16) -> DevConnected {
        DevConnected {
            dev,
            transport: Transport::Classic,
            address_type: 0,
            address: [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, last],
            id_source: IdSource::Unknown,
            vendor_id: NINTENDO_VENDOR_ID,
            product_id,
            version: 0,
            name: name.into(),
            descriptor: Vec::new(),
        }
    }

    fn connect(model: &mut Model, serial: &str, dev: &DevConnected, busid: &str) {
        let presented = Presented {
            dev,
            family: "Switch Pro Controller, from Joy-Con",
            busid,
        };
        model.device_connected(serial, &presented);
    }

    fn service() -> Value {
        json!({"version": "0", "usbip": true, "started": "1970-01-01T00:00:00Z"})
    }

    #[test]
    fn a_merged_pair_points_both_ways_and_is_labelled() {
        let mut model = Model::default();
        model.node_found("N1", Link::Usb);
        connect(
            &mut model,
            "N1",
            &announced(0, 1, "Joy-Con (L)", 0x2006),
            "1-1",
        );
        connect(
            &mut model,
            "N1",
            &announced(1, 2, "Joy-Con (R)", 0x2007),
            "1-1",
        );
        connect(
            &mut model,
            "N1",
            &announced(2, 3, "Pro Controller", 0x2009),
            "1-2",
        );
        let state = model.state_json(&Config::default(), &service(), Instant::now());
        let devices = state["devices"].as_array().unwrap();
        assert_eq!(devices[0]["pair_with"], "AA:BB:CC:DD:EE:02");
        assert_eq!(devices[1]["pair_with"], "AA:BB:CC:DD:EE:01");
        assert_eq!(devices[0]["label"], "Joy-Con (L) + (R)");
        assert_eq!(devices[2]["pair_with"], Value::Null);
        assert_eq!(devices[2]["label"], "Pro Controller");
        assert_eq!(state["nodes"][0]["devices"], 3);
        assert_eq!(state["nodes"][0]["name"], "Node N1");
        assert_eq!(state["nodes"][0]["max_devices"], 5);
    }

    #[test]
    fn a_pair_across_nodes_and_the_partners_a_joycon_can_choose() {
        let mut model = Model::default();
        model.node_found("N1", Link::Usb);
        model.node_found("N2", Link::Usb);
        let left = announced(0, 1, "Joy-Con (L)", 0x2006);
        connect(&mut model, "N1", &left, "1-1");
        connect(
            &mut model,
            "N2",
            &announced(0, 2, "Joy-Con (R)", 0x2007),
            "1-1",
        );
        connect(
            &mut model,
            "N2",
            &announced(1, 3, "Joy-Con 2 (R)", 0),
            "1-2",
        );
        model.device_disconnected("N2", 1);
        model.remember_name("AA:BB:CC:DD:EE:04", "Joy-Con (R)");
        model.remember_name("AA:BB:CC:DD:EE:05", "Joy-Con (L)");
        let mut config = Config::default();
        config
            .patch_device("AA:BB:CC:DD:EE:04", &json!({"name": "Spare R"}))
            .unwrap();
        config
            .patch_device(
                "AA:BB:CC:DD:EE:01",
                &json!({"joycon_partner": "AA:BB:CC:DD:EE:09"}),
            )
            .unwrap();
        let state = model.state_json(&config, &service(), Instant::now());
        let devices = state["devices"].as_array().unwrap();
        assert_eq!(
            devices[0]["pair_with"], "AA:BB:CC:DD:EE:02",
            "through two nodes"
        );
        assert_eq!(devices[0]["label"], "Joy-Con (L) + (R)");
        let joycon = &devices[0]["joycon"];
        assert_eq!(joycon["side"], "left");
        let choices: Vec<(&str, &str, bool)> = joycon["choices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                (
                    c["address"].as_str().unwrap(),
                    c["name"].as_str().unwrap(),
                    c["connected"].as_bool().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            choices,
            vec![
                ("AA:BB:CC:DD:EE:02", "Joy-Con (R)", true),
                ("AA:BB:CC:DD:EE:03", "Joy-Con 2 (R)", false),
                ("AA:BB:CC:DD:EE:04", "Spare R", false),
                ("AA:BB:CC:DD:EE:09", "AA:BB:CC:DD:EE:09", false),
            ]
        );
        assert_eq!(devices[1]["joycon"]["side"], "right");
        assert_eq!(
            devices[1]["joycon"]["choices"][0]["address"],
            "AA:BB:CC:DD:EE:01"
        );
        assert_eq!(
            devices[1]["joycon"]["choices"][1]["address"],
            "AA:BB:CC:DD:EE:05"
        );
    }

    #[test]
    fn link_quality_follows_the_device_across_nodes() {
        let mut model = Model::default();
        let t0 = Instant::now();
        let pad = announced(3, 1, "Pro Controller", 0x2009);
        connect(&mut model, "N1", &pad, "1-1");
        model.link_quality("N1", 3, Some(-58), t0);
        model.link_quality("N1", 9, Some(-40), t0); // unknown dev: ignored
        let state = model.state_json(&Config::default(), &service(), t0);
        assert_eq!(state["devices"][0]["rssi"], -58);
        assert_eq!(state["features"]["signal"], true);

        // Reconnects on another node under another index: same history.
        model.device_disconnected("N1", 3);
        let state = model.state_json(&Config::default(), &service(), t0);
        assert_eq!(state["devices"][0]["rssi"], Value::Null);
        let pad = announced(0, 1, "Pro Controller", 0x2009);
        connect(&mut model, "N2", &pad, "2-1");
        let t1 = t0 + Duration::from_secs(1);
        model.link_quality("N2", 0, Some(-71), t1);
        model.link_quality("N2", 0, None, t1 + Duration::from_secs(1));
        let history = model
            .signal
            .json("AA:BB:CC:DD:EE:01", t1, SystemTime::now());
        assert_eq!(history["nodes"][0]["node"], "N1");
        assert_eq!(history["nodes"][1]["node"], "N2");
        assert_eq!(history["nodes"][1]["points"][0][1], -71);
        assert_eq!(model.signal.device_count(), 1);
        // 127 (no reading): no signal now.
        let state = model.state_json(&Config::default(), &service(), t1 + Duration::from_secs(1));
        assert_eq!(state["devices"][0]["rssi"], Value::Null);
    }

    #[test]
    fn joycon_2_pairs_and_owner_names() {
        let mut model = Model::default();
        connect(
            &mut model,
            "N1",
            &announced(0, 1, "Joy-Con 2 (L)", 0),
            "1-1",
        );
        connect(
            &mut model,
            "N1",
            &announced(1, 2, "Joy-Con 2 (R)", 0),
            "1-1",
        );
        let mut config = Config::default();
        assert_eq!(
            model.label(&model.devices[0], &config),
            "Joy-Con 2 (L) + (R)"
        );
        config
            .patch_device("AA:BB:CC:DD:EE:02", &json!({"name": "Desk"}))
            .unwrap();
        let both = |config: &Config| {
            let name = model.label(&model.devices[1], config);
            assert_eq!(model.label(&model.devices[0], config), name);
            name
        };
        assert_eq!(both(&config), "Desk");
        // The right half's name counts, without its side.
        let mut name = |address: &str, name: Value| {
            config
                .patch_device(address, &json!({ "name": name }))
                .unwrap();
            both(&config)
        };
        assert_eq!(name("AA:BB:CC:DD:EE:01", json!("Sofa")), "Desk");
        assert_eq!(name("AA:BB:CC:DD:EE:02", json!("Red (R)")), "Red");
        let plain = json!("Joy-Con 2 (R)");
        assert_eq!(name("AA:BB:CC:DD:EE:02", plain.clone()), "Sofa");
        assert_eq!(
            name("AA:BB:CC:DD:EE:01", Value::Null),
            "Joy-Con 2 (L) + (R)"
        );
    }

    #[test]
    fn devices_stay_listed_after_disconnecting() {
        let mut model = Model::default();
        connect(&mut model, "N1", &announced(0, 1, "Joy-Con (L)", 0), "1-1");
        connect(&mut model, "N1", &announced(1, 2, "Joy-Con (R)", 0), "1-1");
        model.device_disconnected("N1", 1);
        let left = &model.devices[0];
        assert_eq!(model.pair_with(left).map(|d| d.address.as_str()), None);
        assert_eq!(model.label(left, &Config::default()), "Joy-Con (L)");
        let right = &model.devices[1];
        assert!(!right.connected);
        assert_eq!(right.node, None);

        model.node_stopped("N1");
        assert!(!model.devices[0].connected);
        assert!(!model.nodes[0].plugged_in);
        assert_eq!(model.devices.len(), 2);
        assert_eq!(model.devices[0].node, None);
    }

    #[test]
    fn a_device_moving_node_is_listed_once() {
        let mut model = Model::default();
        connect(&mut model, "N1", &announced(0, 1, "Pad", 0), "1-1");
        connect(&mut model, "N2", &announced(3, 1, "Pad", 0), "2-1");
        assert_eq!(model.devices.len(), 1);
        assert_eq!(model.devices[0].node.as_deref(), Some("N2"));
        assert!(model.nodes[0].devs.is_empty());
        model.node_stopped("N1");
        assert!(model.devices[0].connected, "N1 stopping doesn't touch it");
    }

    #[test]
    fn players_json_names_custom_first_then_remembered() {
        let mut config = Config::default();
        config
            .patch_device(
                "AA:00:00:00:00:01",
                &json!({"player": "1", "name": "Dad's pad"}),
            )
            .unwrap();
        config
            .patch_device("AA:00:00:00:00:02", &json!({"player": "2"}))
            .unwrap();
        config
            .patch_device("AA:00:00:00:00:03", &json!({"player": "3"}))
            .unwrap();
        let mut model = Model::default();
        assert!(model.remember_name("AA:00:00:00:00:01", "Xbox Wireless Controller"));
        assert!(model.remember_name("AA:00:00:00:00:02", "DualSense"));
        assert!(!model.remember_name("AA:00:00:00:00:02", "DualSense"));
        assert!(model.remember_name("AA:00:00:00:00:02", "DualSense Edge"));
        model.set_player_rules(config.player_rules(""));
        let players = model.players_json(&config);
        assert_eq!(players["names"]["1"], "Dad's pad");
        assert_eq!(players["names"]["2"], "DualSense Edge");
        assert_eq!(players["names"]["3"], Value::Null);
        assert!(players["names"].get("4").is_none(), "free slots have none");
    }

    #[test]
    fn old_settings_files_still_load() {
        let config =
            Config::from_toml("[devices.\"AA:00:00:00:00:01\"]\nplayer = \"2\"\n").unwrap();
        assert_eq!(config.devices["AA:00:00:00:00:01"].player, "2");
    }

    #[test]
    fn players_come_from_device_settings() {
        let mut config = Config::default();
        config
            .patch_device("AA:00:00:00:00:01", &json!({"player": "2"}))
            .unwrap();
        config
            .patch_device("AA:00:00:00:00:02", &json!({"player": "7"}))
            .unwrap();
        let mut model = Model::default();
        model.set_player_rules(config.player_rules(""));
        let players = model.players_json(&config);
        assert_eq!(players["slots"], 4);
        assert_eq!(players["assigned"]["1"], Value::Null);
        assert_eq!(players["assigned"]["2"], "AA:00:00:00:00:01");
        assert_eq!(
            players["assigned"].as_object().unwrap().len(),
            4,
            "7 is past the slots"
        );
    }

    #[test]
    fn a_lent_player_has_its_number_when_its_back() {
        let mut model = Model::default();
        let pad = |n: u8| address_text(&[0xAA, 0xBB, 0xCC, 0xDD, 0xEE, n]);
        let join = |model: &mut Model, dev: u8, busid: &str| {
            connect(
                model,
                "N",
                &announced(dev, dev, "Pro Controller", 0x2009),
                busid,
            );
        };
        model.node_found("N", Link::Usb);
        // A pair (2 and 3) after player 1, which leaves.
        join(&mut model, 1, "1-1");
        join(&mut model, 2, "1-2");
        join(&mut model, 3, "1-2");
        let slots = |model: &Model| [2, 3, 4].map(|n| model.player_slot(&pad(n)));
        assert_eq!(slots(&model), [Some(2), Some(2), None]);
        model.device_disconnected("N", 1);

        // Lent, both halves: another one connecting takes the free slot.
        let start = Instant::now();
        for dev in [2, 3] {
            model.device_lent(&pad(dev), start);
            model.device_disconnected("N", dev);
        }
        join(&mut model, 4, "1-3");
        assert_eq!(slots(&model), [Some(2), Some(2), Some(1)]);
        let later = start + LENT_LINGER * 3;
        assert!(model.lent_over(|_| true, later).is_empty(), "still lent");
        // Back, one half after the other, as a new virtual device.
        join(&mut model, 3, "1-4");
        assert_eq!(slots(&model), [Some(2), Some(2), Some(1)]);
        join(&mut model, 2, "1-4");
        assert_eq!(slots(&model), [Some(2), Some(2), Some(1)]);
        assert!(model.lent_over(|_| false, later + LENT_LINGER).is_empty());

        // One that never comes back gives its slot up.
        model.device_lent(&pad(4), later);
        model.device_disconnected("N", 4);
        assert_eq!(slots(&model)[2], Some(1));
        let over = model.lent_over(|_| false, later + LENT_LINGER);
        assert_eq!(over, [pad(4)]);
        assert_eq!(slots(&model)[2], None);
    }

    #[test]
    fn live_slots_follow_connects_pairs_and_the_grace_period() {
        let mut config = Config::default();
        let pinned = "AA:BB:CC:DD:EE:05";
        config
            .patch_device(pinned, &json!({"player": "4", "name": "Gran's pad"}))
            .unwrap();
        let mut model = Model::default();
        model.set_player_rules(config.player_rules(""));
        model.node_found("N1", Link::Usb);
        let epoch = |m: &Model| m.players_epoch.load(Ordering::Relaxed);
        let start = epoch(&model);
        connect(
            &mut model,
            "N1",
            &announced(0, 1, "Pro Controller", 0x2009),
            "1-1",
        );
        connect(
            &mut model,
            "N1",
            &announced(1, 2, "Joy-Con (L)", 0x2006),
            "1-2",
        );
        connect(
            &mut model,
            "N1",
            &announced(2, 3, "Joy-Con (R)", 0x2007),
            "1-2",
        );
        connect(&mut model, "N1", &announced(3, 4, "Keyboard", 0), "1-3");
        assert!(epoch(&model) > start);
        let state = model.state_json(&config, &service(), Instant::now());
        let slots: Vec<&Value> = state["devices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| &d["player_slot"])
            .collect();
        assert_eq!(slots, [&json!(1), &json!(2), &json!(2), &Value::Null]);
        let players = &state["players"];
        assert_eq!(
            (&players["on_leave"], &players["pinned_away"]),
            (&json!("keep"), &json!("hold"))
        );
        let live = &players["live"];
        assert_eq!(
            live["1"],
            json!({"address": "AA:BB:CC:DD:EE:01", "addresses": ["AA:BB:CC:DD:EE:01"],
                   "name": "Pro Controller", "connected": true, "pinned": false,
                   "held": false, "lent_by": null, "given": false})
        );
        assert_eq!(
            live["2"]["addresses"],
            json!(["AA:BB:CC:DD:EE:02", "AA:BB:CC:DD:EE:03"])
        );
        assert_eq!(live["2"]["name"], "Joy-Con (L) + (R)");
        assert_eq!(live["3"], Value::Null);
        assert_eq!(
            live["4"],
            json!({"address": pinned, "addresses": [pinned], "name": "Gran's pad",
                   "connected": false, "pinned": true, "held": true, "lent_by": null,
                   "given": false})
        );
        assert_eq!(players["unnumbered"], json!([]));

        // Away for its grace period: the Pro Controller keeps slot 1.
        model.device_parked("AA:BB:CC:DD:EE:01", true);
        model.device_disconnected("N1", 0);
        assert_eq!(model.player_slot("AA:BB:CC:DD:EE:01"), Some(1));
        assert_eq!(model.players_json(&config)["live"]["1"]["connected"], false);
        model.device_parked("AA:BB:CC:DD:EE:01", false);
        assert_eq!(model.player_slot("AA:BB:CC:DD:EE:01"), None);
        assert_eq!(model.players_json(&config)["live"]["1"], Value::Null);

        // Lent out: an Auto player in slot 4 says whose it is.
        config
            .patch_settings(&json!({"players": {"pinned_away": "lend"}}))
            .unwrap();
        model.set_player_rules(config.player_rules(""));
        for dev in [5, 6, 7] {
            connect(
                &mut model,
                "N1",
                &announced(dev, dev + 1, "Pro Controller", 0x2009),
                &format!("1-{dev}"),
            );
        }
        assert_eq!(model.player_slot_of_busid("1-7"), Some(4));
        let live = &model.players_json(&config)["live"];
        assert_eq!(live["4"]["lent_by"], pinned);
        assert_eq!(live["4"]["address"], "AA:BB:CC:DD:EE:08");
    }

    #[test]
    fn reports_latency_and_battery_are_kept() {
        let mut model = Model::default();
        connect(&mut model, "N1", &announced(0, 1, "Pad", 0), "1-1");
        let start = Instant::now();
        for i in 0..=100 {
            let at = start + Duration::from_millis(10 * i);
            model.input_report("N1", 0, at, Some(800), Some(60));
        }
        let now = start + Duration::from_millis(1000);
        let json = model.device_json(&model.devices[0], &Config::default(), now);
        assert_eq!(json["reports_per_s"], 101.0);
        assert_eq!(json["latency_ms"], 0.8);
        assert_eq!(json["battery"], 60);
        let later = start + Duration::from_secs(10);
        assert!(
            model.devices[0].reports.per_s(later) < 1.0,
            "stops count as 0"
        );
    }

    #[test]
    fn diagnose_shows_live_controls_and_the_last_real_input() {
        let mut model = Model::default();
        let mut config = Config::default();
        model.node_found("N1", Link::Wifi);
        connect(&mut model, "N1", &announced(0, 1, "Pad", 0x2009), "1-1");
        let me = "AA:BB:CC:DD:EE:01";
        let start = Instant::now();
        model.device_can_identify("N1", 0, true);
        let held = xbox360::State {
            buttons: button::A | button::DPAD_UP,
            left_x: -32768,
            right_trigger: 255,
            ..xbox360::State::default()
        };
        model.device_controls("N1", 0, held, true, start);
        // The same report again later: not new input.
        model.device_controls("N1", 0, held, false, start + Duration::from_secs(3));
        model.node_round_trip("N1", 21_000);
        let now = start + Duration::from_secs(4);
        let json = model.diagnose_json(me, &config, now).unwrap();
        assert_eq!(json["identify"], true);
        assert_eq!(json["link"], "wifi");
        assert_eq!(json["round_trip_ms"], 21.0);
        assert_eq!(json["last_input_s"], 4.0);
        assert_eq!(json["controls"]["buttons"], json!(["A", "Up"]));
        assert_eq!(json["controls"]["left_x"], -32768);
        assert_eq!(json["controls"]["right_trigger"], 255);
        // The node's round trip is over the default 15 ms warning.
        let state = model.state_json(&config, &service(), now);
        assert_eq!(state["nodes"][0]["latency_warning"], true);
        config
            .patch_settings(&json!({"network": {"latency_warn_ms": 30}}))
            .unwrap();
        let state = model.state_json(&config, &service(), now);
        assert_eq!(state["nodes"][0]["latency_warning"], false);
        model.device_disconnected("N1", 0);
        assert!(model.diagnose_json(me, &config, now).is_none());
        assert_eq!(
            model.device_json(&model.devices[0], &config, now)["identify"],
            false
        );
    }

    #[test]
    fn a_node_on_usb_is_on_wifi_too_once_it_says_so() {
        let mut m = Model::default();
        m.node_found("N1", Link::Usb);
        assert!(!m.node_on_wifi("N1"));
        let mut status = WifiStatus {
            configured: true,
            link_status: 1,
            rssi: -50,
            ipv4: std::net::Ipv4Addr::new(192, 168, 1, 20),
            net: 0,
            ssid: "example".into(),
            channel: 11,
        };
        m.node_wifi("N1", status.clone());
        assert!(!m.node_on_wifi("N1"), "still joining");
        status.link_status = 3;
        m.node_wifi("N1", status);
        assert!(m.node_on_wifi("N1"));
        assert!(!m.node_on_wifi("N2"));
    }

    #[test]
    fn nodes_show_their_link_and_wifi() {
        let mut model = Model::default();
        let config = Config::default();
        model.node_found("N1", Link::Wifi);
        let state = model.state_json(&config, &service(), Instant::now());
        assert_eq!(state["nodes"][0]["link"], "wifi");
        assert_eq!(state["nodes"][0]["plugged_in"], true);
        assert_eq!(state["nodes"][0]["wifi"], Value::Null);
        assert_eq!(state["features"]["wifi_setup"], true);
        assert_eq!(model.node_link("N1"), Some((Link::Wifi, None)));

        model.node_wifi(
            "N1",
            WifiStatus {
                configured: true,
                link_status: 3,
                rssi: -61,
                ipv4: std::net::Ipv4Addr::new(192, 168, 1, 40),
                net: 3,
                ssid: "Home".into(),
                channel: 11,
            },
        );
        let state = model.state_json(&config, &service(), Instant::now());
        assert_eq!(
            state["nodes"][0]["wifi"],
            json!({"configured": true, "state": "connected", "ssid": "Home",
                   "ip": "192.168.1.40", "rssi": -61, "channel": 11, "net": "connected"})
        );

        let unset = WifiStatus {
            configured: false,
            link_status: 0,
            rssi: 0,
            ipv4: std::net::Ipv4Addr::UNSPECIFIED,
            net: 0,
            ssid: String::new(),
            channel: 0,
        };
        assert_eq!(
            wifi_json(&unset),
            json!({"configured": false, "state": "not_set", "ssid": null,
                   "ip": null, "rssi": null, "channel": null, "net": "idle"})
        );
        for (code, state) in [
            (-3, "wrong_password"),
            (-2, "not_found"),
            (-1, "failed"),
            (0, "down"),
            (1, "joining"),
            (2, "no_address"),
        ] {
            let status = WifiStatus {
                configured: true,
                link_status: code,
                ..unset.clone()
            };
            assert_eq!(wifi_json(&status)["state"], state);
        }
        model.node_stopped("N1");
        assert_eq!(model.node_link("N1"), None);
    }

    #[test]
    fn wifi_scans_show_running_done_and_timed_out() {
        let mut model = Model::default();
        let config = Config::default();
        let start = Instant::now();
        let wall = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        model.node_found("N1", Link::Usb);
        let state = model.state_json(&config, &service(), start);
        assert_eq!(state["nodes"][0]["wifi_scan"], Value::Null);
        assert_eq!(state["features"]["wifi_scan"], true);

        model.node_scan_started("N1", start, wall);
        let state = model.state_json(&config, &service(), start + Duration::from_secs(2));
        assert_eq!(
            state["nodes"][0]["wifi_scan"],
            json!({"scanning": true, "networks": [], "at": null})
        );
        let state = model.state_json(&config, &service(), start + Duration::from_secs(11));
        let scan = &state["nodes"][0]["wifi_scan"];
        assert_eq!(scan["scanning"], false);
        assert_eq!(scan["ok"], false);
        assert_eq!(scan["networks"], json!([]));
        assert_eq!(scan["at"], rfc3339(wall + Duration::from_secs(10)));

        let net = |ssid: &str, rssi, secured, channel| WifiNetwork {
            ssid: ssid.into(),
            rssi,
            secured,
            channel,
        };
        let found = model.node_scan_result(
            "N1",
            0,
            vec![net("Far", -80, true, 1), net("Near", -40, false, 6)],
            wall,
        );
        assert_eq!(found, 2);
        let state = model.state_json(&config, &service(), start + Duration::from_secs(3));
        let scan = &state["nodes"][0]["wifi_scan"];
        assert_eq!(scan["scanning"], false);
        assert_eq!(scan["ok"], true);
        assert_eq!(scan["at"], rfc3339(wall));
        assert_eq!(
            scan["networks"],
            json!([
                {"ssid": "Near", "rssi": -40, "secured": false, "channel": 6},
                {"ssid": "Far", "rssi": -80, "secured": true, "channel": 1},
            ])
        );

        model.node_scan_started("N1", start, wall);
        let state = model.state_json(&config, &service(), start);
        let scan = &state["nodes"][0]["wifi_scan"];
        assert_eq!(scan["scanning"], true);
        assert_eq!(scan["networks"].as_array().map(Vec::len), Some(2));
        assert_eq!(scan["at"], rfc3339(wall), "last results while scanning");

        model.node_scan_result("N1", 1, Vec::new(), wall);
        let state = model.state_json(&config, &service(), start);
        assert_eq!(state["nodes"][0]["wifi_scan"]["ok"], false);
    }

    #[test]
    fn rates_start_at_zero() {
        assert!(Rate::default().per_s(Instant::now()).abs() < f64::EPSILON);
    }

    #[test]
    fn unseen_devices_have_the_state_shape() {
        let model = Model::default();
        let json =
            model.device_json_by_address("AA:00:00:00:00:09", &Config::default(), Instant::now());
        assert_eq!(json["connected"], false);
        assert_eq!(json["settings"]["player"], "auto");
        assert_eq!(json["xbox360"], "unknown");
    }

    #[test]
    fn devices_say_what_xbox_360_means_for_them() {
        let mut model = Model::default();
        // A Joy-Con can be presented as an Xbox 360 controller.
        connect(
            &mut model,
            "N1",
            &announced(0, 1, "Joy-Con (L)", 0x2006),
            "1-1",
        );
        // A keyboard can't, however it's set.
        let keyboard = DevConnected {
            vendor_id: 0x046D,
            product_id: 0xB35B,
            descriptor: vec![0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0xC0],
            ..announced(1, 2, "Keyboard", 0)
        };
        connect(&mut model, "N1", &keyboard, "1-2");
        // A Wii U Pro Controller already is one.
        connect(
            &mut model,
            "N1",
            &announced(2, 3, "Nintendo RVL-CNT-01-UC", 0x0330),
            "1-3",
        );
        let now = Instant::now();
        let option = |i: usize| {
            model.device_json(&model.devices[i], &Config::default(), now)["xbox360"].clone()
        };
        assert_eq!(option(0), "available");
        assert_eq!(option(1), "none");
        assert_eq!(option(2), "native");
    }
    #[test]
    fn a_node_updating_over_wifi_has_its_trial_time_to_come_back() {
        let config = Config::default();
        let service = json!({});
        let update = |model: &Model, at: Instant| {
            model.state_json(&config, &service, at)["nodes"][0]["update"].clone()
        };
        let mut model = Model::default();
        model.node_found("N1", Link::Wifi);
        model.node_hello("N1", [0, 9, 0], 1, 5);
        model.update_started("N1", [0, 9, 1], 2000);
        let restarted = Instant::now();
        model.update_phase("N1", UpdatePhase::Restarting(restarted));
        model.node_stopped("N1");
        // 38 s to rejoin Wi-Fi (node A, 2026-12-16) is still restarting.
        let rejoining = restarted + Duration::from_secs(38);
        assert_eq!(update(&model, rejoining)["state"], "restarting");
        let late = restarted + UPDATE_RESTART_TIMEOUT_WIFI + Duration::from_secs(1);
        assert_eq!(update(&model, late)["state"], "failed");
        assert!(update(&model, late)["error"]
            .as_str()
            .unwrap()
            .contains("190 s"));
    }

    #[test]
    fn updates_end_done_rolled_back_failed_or_timed_out() {
        let config = Config::default();
        let service = json!({});
        let now = Instant::now();
        let update = |model: &Model, at: Instant| {
            model.state_json(&config, &service, at)["nodes"][0]["update"].clone()
        };
        let mut model = Model::default();
        model.node_found("N1", Link::Usb);
        model.node_hello("N1", [0, 9, 0], 1, 5);
        assert_eq!(update(&model, now)["state"], "idle");
        assert!(!model.update_running("N1", now));

        model.update_started("N1", [0, 9, 1], 2000);
        model.update_progress("N1", 500);
        assert_eq!(
            update(&model, now),
            json!({"state": "sending", "percent": 25, "error": null, "version": "0.9.1"})
        );
        assert!(model.update_running("N1", now));
        model.update_phase("N1", UpdatePhase::Verifying);
        assert_eq!(update(&model, now)["state"], "verifying");
        model.update_phase("N1", UpdatePhase::Restarting(Instant::now()));
        model.node_stopped("N1");
        assert_eq!(update(&model, now)["state"], "restarting", "expected to go");
        assert!(model.update_running("N1", now));
        let late = now + UPDATE_RESTART_TIMEOUT + Duration::from_secs(1);
        assert_eq!(update(&model, late)["state"], "failed");
        assert!(update(&model, late)["error"]
            .as_str()
            .unwrap()
            .contains("30 s"));
        assert!(!model.update_running("N1", late));
        model.node_found("N1", Link::Wifi);
        assert_eq!(
            model.node_hello("N1", [0, 9, 1], 1, 5),
            Some(UpdateEvent::Confirming)
        );
        assert_eq!(update(&model, now)["state"], "confirming");
        let confirmed = Instant::now() + UPDATE_CONFIRM_WINDOW;
        assert_eq!(update(&model, confirmed)["state"], "done");
        assert!(!model.update_running("N1", confirmed));

        model.update_started("N1", [0, 9, 2], 2000);
        model.update_phase("N1", UpdatePhase::Restarting(Instant::now()));
        assert!(matches!(
            model.node_hello("N1", [0, 9, 1], 1, 5),
            Some(UpdateEvent::RolledBack(_))
        ));
        let rolled = update(&model, now);
        assert_eq!(rolled["state"], "failed");
        assert_eq!(
            rolled["error"],
            "Rolled back: the node came back on 0.9.1, not 0.9.2"
        );

        model.update_started("N1", [0, 9, 2], 2000);
        model.node_stopped("N1");
        let dropped = update(&model, now);
        assert_eq!(dropped["state"], "failed");
        assert!(dropped["error"].as_str().unwrap().contains("dropped"));
    }

    #[test]
    fn a_rollback_while_confirming_fails_the_update() {
        let config = Config::default();
        let service = json!({});
        let update = |model: &Model, at: Instant| {
            model.state_json(&config, &service, at)["nodes"][0]["update"].clone()
        };
        let mut model = Model::default();
        model.node_found("N1", Link::Wifi);
        model.node_hello("N1", [0, 9, 3], 1, 5);
        model.update_started("N1", [0, 9, 4], 2000);
        model.update_phase("N1", UpdatePhase::Restarting(Instant::now()));
        model.node_stopped("N1");
        model.node_found("N1", Link::Wifi);
        model.node_hello("N1", [0, 9, 4], 1, 5);
        let start = Instant::now();
        assert_eq!(update(&model, start)["state"], "confirming");
        assert!(model.update_running("N1", start), "no new update on trial");

        // The trial ends badly: the node restarts on the old image.
        model.node_stopped("N1");
        let later = start + Duration::from_secs(40);
        assert_eq!(update(&model, later)["state"], "confirming");
        model.node_found("N1", Link::Wifi);
        assert_eq!(
            update(
                &model,
                start + UPDATE_CONFIRM_WINDOW + Duration::from_secs(5)
            )["state"],
            "confirming",
            "back, but it hasn't said which firmware yet"
        );
        let event = model.node_hello("N1", [0, 9, 3], 1, 5);
        let why = "Rolled back: the node came back on 0.9.3, not 0.9.4. \
                   It may not have confirmed the new firmware in time.";
        assert_eq!(event, Some(UpdateEvent::RolledBack(why.into())));
        let failed = update(&model, later);
        assert_eq!(failed["state"], "failed");
        assert_eq!(failed["error"], why);
        assert!(!model.update_running("N1", later));
    }

    #[test]
    fn confirming_ends_done_or_gives_up_on_a_node_that_went_away() {
        let config = Config::default();
        let service = json!({});
        let update = |model: &Model, at: Instant| {
            model.state_json(&config, &service, at)["nodes"][0]["update"].clone()
        };
        let mut model = Model::default();
        model.node_found("N1", Link::Usb);
        model.update_started("N1", [0, 9, 4], 2000);
        model.update_phase("N1", UpdatePhase::Restarting(Instant::now()));
        model.node_hello("N1", [0, 9, 4], 1, 5);
        let start = Instant::now();

        // Gone before the window ended, and not back.
        model.node_stopped("N1");
        let after = start + UPDATE_CONFIRM_WINDOW + Duration::from_secs(1);
        assert_eq!(update(&model, after)["state"], "confirming");
        let gave_up = after + UPDATE_RESTART_TIMEOUT;
        assert_eq!(update(&model, gave_up)["state"], "failed");
        assert!(update(&model, gave_up)["error"]
            .as_str()
            .unwrap()
            .contains("went offline while confirming"));
        // It comes back later on the new firmware: that counts.
        let long_ago = Instant::now()
            .checked_sub(UPDATE_CONFIRM_WINDOW + Duration::from_secs(1))
            .unwrap();
        model.update_phase("N1", UpdatePhase::Confirming(long_ago));
        model.node_found("N1", Link::Usb);
        assert_eq!(
            model.node_hello("N1", [0, 9, 4], 1, 5),
            Some(UpdateEvent::Done)
        );
        assert_eq!(update(&model, start)["state"], "done");

        // Kept through the window, then unplugged: done for good, even if
        // it comes back on something else (flashed by hand).
        model.update_started("N1", [0, 9, 5], 2000);
        model.update_phase("N1", UpdatePhase::Restarting(Instant::now()));
        model.node_hello("N1", [0, 9, 5], 1, 5);
        model.update_phase("N1", UpdatePhase::Confirming(long_ago));
        model.node_stopped("N1");
        model.node_found("N1", Link::Usb);
        assert_eq!(model.node_hello("N1", [0, 9, 3], 1, 5), None);
        assert_eq!(update(&model, Instant::now())["state"], "done");
    }

    #[test]
    fn bluetooth_follows_the_owner_once_per_disagreement() {
        let mut config = Config::default();
        let service = json!({});
        let mut model = Model::default();
        let bluetooth = |model: &Model, config: &Config| {
            model.state_json(config, &service, Instant::now())["nodes"][0]["bluetooth"].clone()
        };
        model.node_found("N1", Link::Usb);
        assert_eq!(
            bluetooth(&model, &config),
            json!({"enabled": null, "wanted": true, "supported": null})
        );
        assert_eq!(
            model.state_json(&config, &service, Instant::now())["features"]["node_bluetooth"],
            true
        );
        assert!(!model.bluetooth_reachable("N1"), "firmware not known yet");
        model.node_hello("N1", [0, 9, 2], 1, 5);
        assert!(model.bluetooth_reachable("N1"));
        assert!(!model.node_bluetooth_state("N1", true, true), "agrees");
        assert_eq!(
            bluetooth(&model, &config),
            json!({"enabled": true, "wanted": true, "supported": true})
        );

        // The owner turns it off while the node is away; it comes back on.
        config.set_node_bluetooth("N1", false);
        model.node_stopped("N1");
        assert!(!model.bluetooth_reachable("N1"));
        assert_eq!(
            bluetooth(&model, &config),
            json!({"enabled": true, "wanted": false, "supported": true}),
            "last known while away"
        );
        model.node_found("N1", Link::Wifi);
        model.node_hello("N1", [0, 9, 2], 1, 5);
        assert!(model.node_bluetooth_state("N1", true, false), "send SET 0");
        assert!(
            !model.node_bluetooth_state("N1", true, false),
            "not again for the same disagreement"
        );
        assert!(!model.node_bluetooth_state("N1", false, false));
        assert_eq!(bluetooth(&model, &config)["enabled"], false);
        // The console turns it on: a new disagreement, one SET.
        assert!(model.node_bluetooth_state("N1", true, false));
        assert!(!model.node_bluetooth_state("N1", true, false));
        // A reconnect retries once more.
        model.node_stopped("N1");
        model.node_found("N1", Link::Wifi);
        model.node_hello("N1", [0, 9, 2], 1, 5);
        assert!(model.node_bluetooth_state("N1", true, false));

        // The window's own SET counts as sent.
        model.node_bluetooth_state("N1", false, false);
        model.bluetooth_asked("N1", true);
        assert!(!model.node_bluetooth_state("N1", false, true));

        // A refusal or old firmware: unsupported, no state.
        model.node_bluetooth_refused("N1");
        assert_eq!(model.bluetooth_supported("N1"), Some(false));
        assert_eq!(bluetooth(&model, &config)["enabled"], Value::Null);
        model.node_hello("N1", [0, 9, 1], 1, 5);
        assert_eq!(
            bluetooth(&model, &config),
            json!({"enabled": null, "wanted": false, "supported": false})
        );
        assert!(!model.bluetooth_reachable("N1"));
        assert_eq!(
            model.node_bluetooth_json("N9", &config),
            json!({"enabled": null, "wanted": true, "supported": null}),
            "an unseen node"
        );
    }
}
