//! The Blueteeth service (plan §5, M4 step 4), run as a console program for now.
//!
//! Watches USB for nodes. For each node it opens the tunnel, and for each
//! Bluetooth device the node announces it exports a passthrough USB HID
//! device on the local USB/IP server and attaches it with usbip-win2, so the
//! device appears in Windows as if plugged in. Input reports flow node →
//! virtual device; output reports (LEDs, rumble) flow back. When a device or
//! node goes away, its virtual devices are removed (unplugged).
//!
//! `blueteeth-service --make-signing-key [PUBLIC_KEY_COPY]` makes this PC's
//! firmware signing key if there's none (never replacing one), and copies
//! its public key to `PUBLIC_KEY_COPY`, by default the
//! `firmware/signing/firmware-signing.pub` of the checkout it's run in
//! (docs/ota.md §9). The service makes its own key for its nodes' key slots at
//! start-up; this one also signs releases.
//!
//! Usage: `blueteeth-service [--no-attach] [--stats]`. `--no-attach` exports
//! devices without attaching them, for attaching by hand or from another
//! computer. On Linux, devices are attached through the packages' systemd
//! helper unit instead of usbip-win2 (`blueteeth::linux_attach`).
//! `--stats` prints each device's report latency every 10 s (M3b): from the
//! report's arrival over Bluetooth to the service, and on to the USB/IP
//! client. Set `RUST_LOG=debug` for more detail.
//!
//! It also serves the Blueteeth window (docs/gui-plan.md) on
//! `127.0.0.1:47800`: the page, live state, the log and the settings file,
//! which add to the command line's choices when a device connects.
//!
//! With `network.wifi_nodes` on, nodes can also connect over Wi-Fi
//! (protocol/tunnel.md §8): the service listens on `0.0.0.0:<network.port>`
//! (checked every 2 s, so turning it on or off takes effect at once), and
//! gives each node on USB with firmware 0.8.1 or later its key and the
//! service's address (`NET_SETUP`). A node on Wi-Fi runs exactly as on USB.
//! USB always wins: a Wi-Fi connection from a node already connected is
//! refused, and a node found on USB while on Wi-Fi has its Wi-Fi link closed.
//!
//! Nodes on firmware 0.10 or later also pair from the window, keep their
//! bonds in step with the master copy in the secrets folder, and take
//! settings (protocol/tunnel.md §12-13, `blueteeth::web::pairing`). From
//! 0.10.1 they also get the shared Bluetooth identity, kept beside the
//! bonds (§15, `blueteeth::web::identity`). From 0.11 the service chooses
//! which node connects each LE device, by signal (§14, `blueteeth::web::rooms`).
//!
//! A device handed off between nodes, or whose link is lost, keeps its
//! virtual device for the grace period (`roaming.grace_s`, `blueteeth::grace`):
//! if it connects again on any node within it, the same virtual device
//! carries on and Windows sees no unplug.
//!
//! The window's "Reconnect" unplugs a device's virtual device and plugs a
//! freshly built one in, with Bluetooth left connected; a change to how a
//! connected device is presented (or its Joy-Con mode) does the same at
//! once. "Reconnect Bluetooth" has the node drop the link (firmware 0.11.1,
//! `DEV_DROP`), and the disconnect that follows gets the grace period
//! (`blueteeth::web::reconnect`).
//!
//! Each gamepad gets a player slot (`blueteeth::players`, kept in the window's
//! model). When a device's slot is given or changes, its node's thread
//! shows it on the device's own lights where the presentation has them
//! (`Converter::show_player`). Virtual devices are attached a moment after
//! they're exported, several at once in slot order, so XInput's numbers
//! usually follow the slots.
//!
//! Several Blueteeth computers (`blueteeth::computers`, docs/multi-computer.md):
//! a device whose `computer` setting (or `computers.default`) names a
//! computer joined to this one isn't presented here: its node's thread
//! routes it there ([`Routing`]), and moves it when the setting or the
//! link changes. A main computer using this one connects as a node with
//! its `RC…` id (`Link::Computer`): its devices are presented here like
//! any node's, but it gets no node actions (no bonds, identity, rooms or
//! updates), and with Wi-Fi nodes off the listener runs only for joining
//! and for mains.

#![forbid(unsafe_code)]

// =============================================================================
// Imports
// =============================================================================

mod guest_pads;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::error::Error;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use blueteeth::computers::{self, Route, Target};
use blueteeth::console::{mouse_buttons, pad_state, Connection, Feel, Playing, MOUSE_FIRMWARE};
use blueteeth::grace::{self, GraceBook, Relay};
use blueteeth::hex::{address_text as address, encode as hex};
use blueteeth::hid_kind::{self, Kind};
use blueteeth::hid_report::InputMap;
use blueteeth::latency::{ClockSync, LatencyStats, Summary};
use blueteeth::linux_attach;
use blueteeth::ota::{self, Updater};
use blueteeth::plugging::Plugs;
use blueteeth::profile::switch::gen2_host::HostPairing;
use blueteeth::profile::switch::partners::{Member, Partners};
use blueteeth::profile::switch::Role;
use blueteeth::profile::tuning::{Activity, TuningCell};
use blueteeth::profile::{self, Choices, Converter};
use blueteeth::quick_switch::{
    pad_held, release_reports, Button, Held as HeldButtons, Keys, Watch,
};
use blueteeth::report_requests::{Asked, ReportRequests};
use blueteeth::server::{DeviceHandle, Server};
use blueteeth::signing::{self, SLOTS_FIRMWARE};
use blueteeth::stall::{self, Cause};
use blueteeth::subnets::Door;
use blueteeth::test_data::{self, Mover};
use blueteeth::touch_mouse::{self, TouchMouse};
use blueteeth::touchpad::{self, MouseMove};
use blueteeth::traits::Traits;
use blueteeth::tunnel::bonds::BOND_FILE;
use blueteeth::tunnel::child;
use blueteeth::tunnel::identity::IDENTITY_FILE;
use blueteeth::tunnel::input::INPUT_FIRMWARE;
use blueteeth::tunnel::keys::KeyStore;
use blueteeth::tunnel::link::{self, LinkReader, LinkWriter};
use blueteeth::tunnel::message::{
    kind, DevConnected, Message, NetSetupSlot, PadState, ReplyStatus, SlotInfo, SLOT_USB,
};
use blueteeth::tunnel::net::{self, Incoming, Listener, NodeKey};
use blueteeth::web::devtools::IDENTIFY_FOR;
use blueteeth::web::guests::Guests;
use blueteeth::web::logs::{Capture, LogRing};
use blueteeth::web::model::{Link, Presented, UpdateEvent, UpdatePhase};
use blueteeth::web::node_wifi::Said;
use blueteeth::web::reconnect::can_drop;
use blueteeth::web::serial_flash::Probe;
use blueteeth::web::settings::{self, Config};
use blueteeth::web::{http, token, Shared, LAST_OPEN_SETUP_FIRMWARE};
use blueteeth::wifi_scan::{ScanSource, SystemScans};
use blueteeth::xbox360::State;
use log::{debug, error, info, trace, warn};

// =============================================================================
// Constants
// =============================================================================

/// How often USB is checked for newly plugged-in nodes.
const NODE_SCAN_INTERVAL: Duration = Duration::from_secs(2);

/// How long a node read waits before checking again (no work happens then;
/// it only bounds how long the thread can't notice it should stop).
const READ_WAIT: Duration = Duration::from_secs(1);

/// How often a USB node is checked for needing its Wi-Fi link set up.
const NET_SETUP_CHECK: Duration = Duration::from_secs(2);
/// How often the node's clock is checked, for latency (M3b).
const PING_INTERVAL: Duration = Duration::from_millis(200);

/// `DEV_DISCONNECTED` reason: the link was lost (supervision timeout).
const LINK_LOST: u8 = 0x08;

/// How often `--stats` prints.
const STATS_INTERVAL: Duration = Duration::from_secs(10);

/// A node on Wi-Fi that sends nothing for this long is gone (it answers the
/// 200 ms PINGs, so this is many missed answers). USB notices unplugging
/// itself; TCP may not notice a node that lost power for minutes.
const WIFI_SILENCE: Duration = Duration::from_secs(5);

/// The first firmware that takes `NET_SETUP`.
const NET_SETUP_FIRMWARE: [u8; 3] = [0, 8, 1];

/// The reason a computer is given for a device that leaves it because
/// another borrows it for a test (none of Bluetooth's; an older version
/// takes it as any other): it keeps the device's place.
const LENT: u8 = 0xFE;

/// The longest a lent device's virtual device is kept.
const LENT_AT_MOST: Duration = Duration::from_secs(2 * 60 * 60);

/// How often devices in their grace period are checked for running out.
const GRACE_CHECK: Duration = Duration::from_millis(250);

/// How often the nodes' stutters are checked for ending or needing a look
/// into their cause.
const STALL_CHECK: Duration = Duration::from_secs(1);

/// How often virtual devices waiting to be attached are checked.
const ATTACH_CHECK: Duration = Duration::from_millis(50);

/// How long the service waits, as it stops, for virtual devices already being
/// removed.
const UNPLUG_AT_END: Duration = Duration::from_secs(3);

/// usbip-win2's USB/IP port unless told otherwise.
const DEFAULT_USBIP_PORT: u16 = 3240;

/// The USB/IP server's port (`advanced.usbip_port`, set at start).
static USBIP_PORT: AtomicU16 = AtomicU16::new(DEFAULT_USBIP_PORT);

/// A `usbip` command for this service's USB/IP server: with `--tcp-port`
/// when it isn't on the default port.
fn usbip_command(usbip: &Path) -> Command {
    let mut command = Command::new(usbip);
    let port = USBIP_PORT.load(Ordering::Relaxed);
    if port != DEFAULT_USBIP_PORT {
        command.args(["--tcp-port", &port.to_string()]);
    }
    command
}

// =============================================================================
// Types
// =============================================================================

/// What the service does once a device is exported.
#[derive(Clone)]
struct Attach {
    /// The usbip tool to run, or `None` with `--no-attach`.
    usbip: Option<PathBuf>,
    /// Attach through the systemd helper unit (Linux), not `usbip`.
    helper: bool,
    /// usbip-win2's port for each attached bus ID, for detaching.
    ports: Arc<Mutex<HashMap<String, u8>>>,
    /// Virtual devices waiting to be attached ([`run_attacher`]) or removed
    /// ([`run_unplugger`]).
    plugs: Arc<Plugs<Unplug>>,
    /// The mouse that controllers' touchpads are.
    mouse: Arc<TouchMouse>,
}

/// A virtual device to remove, and whose it was.
struct Unplug {
    node: String,
    dev: u8,
    handle: DeviceHandle,
}

/// Command-line options.
#[derive(Clone)]
struct Options {
    attach: Attach,
    stats: bool,
    /// Read every input and feature report a device declares when it
    /// connects, and log them: for learning a new controller.
    read_reports: bool,
    /// How the owner wants devices presented (from the command line; the
    /// settings add to it at each connect).
    choices: Choices,
    /// What the window shows, and the settings.
    shared: Arc<Shared>,
    /// The nodes' keys for Wi-Fi, or `None` if there's no place for them.
    keys: Option<Arc<KeyStore>>,
    /// Devices away for their grace period, on any node.
    grace: Grace,
    /// Joy-Cons in pair mode on every node, and their pair devices: a
    /// pair's halves may be connected through different nodes.
    joycons: Joycons,
}

/// What's needed to keep a presented device through a gap.
struct Held {
    relay: Relay,
    address: [u8; 6],
    /// Vendor ID, product ID and report descriptor: a device that comes
    /// back must match to carry on with the same virtual device.
    ids: (u16, u16, Vec<u8>),
    /// How it's presented: chosen otherwise meanwhile, it's plugged in
    /// afresh.
    choices: Choices,
}

/// A device away for its grace period.
struct Parked {
    node: String,
    dev: u8,
    device: (DeviceHandle, Converter),
    held: Held,
}

/// Devices away for their grace period, by address.
type Grace = Arc<Mutex<GraceBook<Parked>>>;

/// Joy-Cons in pair mode and the device each pair is exported as.
type Joycons = Arc<Mutex<Partners<DeviceHandle>>>;

/// A node with a running thread.
struct ActiveNode {
    link: Link,
    /// Set to end the node's session (its Wi-Fi link, when it's found on USB).
    stop: Arc<AtomicBool>,
}

/// Nodes with a running thread, by USB serial number.
type ActiveNodes = Arc<Mutex<HashMap<String, ActiveNode>>>;

/// The Wi-Fi listener as last set up from the settings.
#[derive(Default)]
struct WifiListening {
    /// What it was set up for: listening, the port, discovery beacons, and
    /// Wi-Fi nodes (rather than only computers).
    wanted: Option<(bool, u16, bool, bool)>,
    listener: Option<Listener>,
    /// The discovery beacon thread (protocol §18), while it runs.
    beacon: Option<(Arc<AtomicBool>, std::thread::JoinHandle<()>)>,
}

impl WifiListening {
    fn stop_beacon(&mut self) {
        if let Some((stop, handle)) = self.beacon.take() {
            stop.store(true, Ordering::Relaxed);
            if handle.join().is_err() {
                warn!("discovery: the beacon thread panicked");
            }
        }
    }
}

/// Latencies of one device: Bluetooth → service, and → USB/IP client.
#[derive(Default)]
struct DeviceLatency {
    tunnel: LatencyStats,
    delivered: LatencyStats,
}

// =============================================================================
// Helpers
// =============================================================================

/// Microseconds on the host's monotonic clock, since the service started.
#[allow(clippy::cast_possible_truncation)] // u64 µs lasts 584 000 years
fn host_us() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64
}

fn lock_grace(grace: &Grace) -> MutexGuard<'_, GraceBook<Parked>> {
    grace.lock().unwrap_or_else(PoisonError::into_inner)
}

fn lock_joycons(joycons: &Joycons) -> MutexGuard<'_, Partners<DeviceHandle>> {
    joycons.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Gives the model what a node's thread kept back for it: now if `must`
/// (something else of the node is about to use the model) or it has waited
/// its time, otherwise only if the model is free.
fn settle(options: &Options, node: &str, later: &mut blueteeth::web::model::Later, must: bool) {
    if !later.any() {
        return;
    }
    let model = if must || later.overdue(Instant::now()) {
        Some(options.shared.model())
    } else {
        options.shared.model_if_free()
    };
    if let Some(mut model) = model {
        model.take_in(node, later);
    }
}

fn lock_sync(sync: &Mutex<ClockSync>) -> std::sync::MutexGuard<'_, ClockSync> {
    // A panic elsewhere can't leave ClockSync inconsistent; keep going.
    sync.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn show_summary(node: &str, dev: u8, what: &str, summary: Option<Summary>) {
    if let Some(s) = summary {
        info!(
            "node {node} dev {dev}: {what}: {} reports, median {} us, p95 {} us, p99 {} us, min {} us, max {} us",
            s.count, s.median, s.p95, s.p99, s.min, s.max
        );
    }
}

/// Logs `text` as a warning the first time only.
fn warn_once(text: &str) {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let mut seen = SEEN
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if seen.len() < 64 && seen.insert(text.to_owned()) {
        warn!("{text}");
    }
}

impl Attach {
    /// Attaches `busid` shortly, on [`run_attacher`]'s thread: usbip
    /// connects back to our server, so this must not run on a thread the
    /// server needs.
    fn start(&self, busid: &str) {
        if self.usbip.is_none() {
            let port = USBIP_PORT.load(Ordering::Relaxed);
            let tcp = if port == DEFAULT_USBIP_PORT {
                String::new()
            } else {
                format!("--tcp-port {port} ")
            };
            info!("{busid}: exported; attach with: usbip {tcp}attach -r 127.0.0.1 -b {busid}");
            return;
        }
        self.plugs.plug(busid, Instant::now());
    }

    /// Attaches `busid` to Windows now, waiting for usbip to finish. Only
    /// then is its port known, so one removed meanwhile is detached here.
    fn attach_now(&self, busid: &str) {
        let Some(usbip) = &self.usbip else {
            return;
        };
        if self.helper {
            match linux_attach::attach(USBIP_PORT.load(Ordering::Relaxed), busid) {
                Ok(()) => info!("{busid}: attached"),
                Err(e) => warn!("{busid}: attach failed: {e}"),
            }
            if self.plugs.attach_ended() {
                info!("{busid}: removed while it was being attached; detaching it");
                self.detach(busid);
            }
            return;
        }
        // --once: don't keep trying if the first attempt fails.
        // --terse: print just the port, needed to detach.
        let result = usbip_command(usbip)
            .args([
                "attach",
                "-r",
                "127.0.0.1",
                "-b",
                busid,
                "--once",
                "--terse",
            ])
            .output();
        match result {
            Ok(output) if output.status.success() => {
                let text = String::from_utf8_lossy(&output.stdout);
                match text.trim().parse::<u8>() {
                    Ok(port) => {
                        info!("{busid}: attached to Windows on port {port}");
                        if let Ok(mut ports) = self.ports.lock() {
                            ports.insert(busid.to_owned(), port);
                        }
                    }
                    Err(_) => warn!("{busid}: attached, but no port in {:?}", text.trim()),
                }
            }
            Ok(output) => warn!(
                "{busid}: usbip attach failed ({}): {} {}",
                output.status,
                String::from_utf8_lossy(&output.stdout).trim(),
                String::from_utf8_lossy(&output.stderr).trim()
            ),
            Err(e) => warn!("{busid}: can't run {}: {e}", usbip.display()),
        }
        if self.plugs.attach_ended() {
            info!("{busid}: removed while it was being attached; detaching it");
            self.detach(busid);
        }
    }
}

/// Attaches exported virtual devices to Windows, one at a time: those
/// exported around the same time (service start, a node coming up) wait a
/// moment together and go in player slot order, so XInput, which numbers
/// controllers as they arrive, usually agrees (`blueteeth::players`). One
/// removed is out of Windows before the next goes in (`blueteeth::plugging`).
/// Runs for the life of the service.
fn run_attacher(attach: &Attach, shared: &Shared) {
    loop {
        thread::sleep(ATTACH_CHECK);
        while let Some(busid) = attach
            .plugs
            .next_attach(Instant::now(), |busid| shared.player_slot_of_busid(busid))
        {
            attach.attach_now(&busid);
        }
        if let Some(handle) = attach.mouse.tidy(Instant::now()) {
            info!("no controller's touchpad is a mouse any more; removing it");
            let gone = Unplug {
                node: "touchpad".to_owned(),
                dev: 0,
                handle: handle.clone(),
            };
            attach.plugs.unplug(handle.busid(), gone);
        }
    }
}

/// Exports the mouse that controllers' touchpads are, and attaches it.
fn plug_mouse(server: &Server, attach: &Attach) -> Option<DeviceHandle> {
    let device = touch_mouse::build().map_err(|e| e.to_string());
    match device.and_then(|d| server.add_device(d).map_err(|e| e.to_string())) {
        Ok(handle) => {
            info!("a controller's touchpad is a mouse, as {}", handle.busid());
            attach.start(handle.busid());
            Some(handle)
        }
        Err(e) => {
            error!("a controller's touchpad can't be a mouse: {e}");
            None
        }
    }
}

/// Removes virtual devices, one at a time: each is detached from Windows,
/// then dropped by the server ([`Attach::detach`] says why in that order).
/// Runs for the life of the service.
fn run_unplugger(server: &Server, attach: &Attach) {
    loop {
        let gone = attach.plugs.next_unplug();
        attach.detach(gone.handle.busid());
        drop_device(server, &gone.node, gone.dev, &gone.handle);
        attach.plugs.unplugged();
    }
}

impl Attach {
    /// Unplugs `busid` from Windows. usbip-win2 treats a closed connection as
    /// a dropout and keeps the port, retrying; while it does, Windows still
    /// has the old device, and the same device coming back (same serial) can
    /// be ignored. So the port is detached, and any retrying stopped, before
    /// the server drops the device.
    fn detach(&self, busid: &str) {
        let Some(usbip) = &self.usbip else {
            return;
        };
        if self.helper {
            if let Err(e) = linux_attach::detach(USBIP_PORT.load(Ordering::Relaxed), busid) {
                warn!("{busid}: detach failed: {e}");
            }
            return;
        }
        let port = self
            .ports
            .lock()
            .ok()
            .and_then(|mut ports| ports.remove(busid));
        if let Some(port) = port {
            let result = usbip_command(usbip)
                .args(["detach", "-p", &port.to_string()])
                .output();
            match result {
                Ok(output) if output.status.success() => debug!("{busid}: port {port} detached"),
                Ok(output) => warn!(
                    "{busid}: usbip detach -p {port} failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
                Err(e) => warn!("can't run {}: {e}", usbip.display()),
            }
        }
        let _ = usbip_command(usbip)
            .args(["attach", "-r", "127.0.0.1", "-b", busid, "--stop"])
            .output();
    }

    /// Stops attach attempts left over from an earlier run, whose bus IDs
    /// may now belong to other devices.
    fn clear_leftovers(&self) {
        let Some(usbip) = &self.usbip else {
            return;
        };
        if self.helper {
            match linux_attach::stop_all() {
                Ok(()) => debug!("old attaches stopped"),
                Err(e) => debug!("stopping old attaches: {e}"),
            }
            return;
        }
        match usbip_command(usbip).args(["attach", "--stop-all"]).output() {
            Ok(output) if output.status.success() => debug!("old usbip attach attempts stopped"),
            Ok(output) => debug!(
                "usbip attach --stop-all: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
            Err(e) => warn!("can't run {}: {e}", usbip.display()),
        }
    }
}

/// Exports and attaches one announced device.
fn add_device(
    label: &str,
    server: &Server,
    attach: &Attach,
    node: &str,
    dev: &DevConnected,
    outputs: Sender<Message>,
    choices: &Choices,
) -> Result<(DeviceHandle, Converter), Box<dyn Error>> {
    let presented = profile::build(dev, outputs, choices)?;
    let handle = server.add_device(presented.device)?;
    info!(
        "node {node} dev {}: {} \"{}\" ({:04x}:{:04x}, {} byte descriptor) exported as {} ({})",
        dev.dev,
        address(&dev.address),
        label,
        dev.vendor_id,
        dev.product_id,
        dev.descriptor.len(),
        handle.busid(),
        presented.converter.family()
    );
    debug!(
        "node {node} dev {}: report descriptor {}",
        dev.dev,
        hex(&dev.descriptor)
    );
    // On a console it stays unplugged here: only its controls are read.
    if choices.console.is_none() {
        attach.start(handle.busid());
    }
    Ok((handle, presented.converter))
}

impl Held {
    fn new(dev: &DevConnected, relay: Relay, choices: &Choices) -> Self {
        Self {
            relay,
            address: dev.address,
            ids: (dev.vendor_id, dev.product_id, dev.descriptor.clone()),
            choices: choices.clone(),
        }
    }
}

/// A device has gone: keeps its virtual device for the grace period if it
/// was handed off, its link was lost, or the window asked for the drop
/// (`asked`, "Reconnect Bluetooth"; `blueteeth::grace`), else releases it.
fn depart(
    server: &Server,
    options: &Options,
    node: &str,
    (dev, reason): (u8, u8),
    device: (DeviceHandle, Converter),
    held: Option<Held>,
    asked: bool,
) {
    let grace = options.shared.grace_period();
    let lent = reason == LENT;
    let kept = held.as_ref().is_some_and(|h| {
        // Announced through another node before this one noticed it left:
        // it's there already, so keeping this copy would make two.
        let elsewhere = options
            .shared
            .model()
            .connected_elsewhere(&self::address(&h.address), node);
        if elsewhere {
            info!(
                "node {node} dev {dev}: {} is on another node already; not kept",
                self::address(&h.address)
            );
        }
        !elsewhere
            && device.1.pair().is_none()
            && (lent && device.1.can_hold()
                || grace::should_park(
                    grace,
                    device.1.can_hold(),
                    asked || options.shared.handed_off_recently(&h.address),
                    reason,
                ))
    });
    let held = match held {
        Some(held) if kept => held,
        held => {
            release(
                server,
                &options.attach,
                node,
                dev,
                &device,
                held.as_ref(),
                &options.joycons,
            );
            return;
        }
    };
    let (handle, converter) = &device;
    converter.leave();
    held.relay.pause();
    if let Some((endpoint, report)) = converter.neutral() {
        if let Err(e) = handle.send_input(endpoint, report) {
            debug!("node {node} dev {dev}: neutral report: {e}");
        }
    }
    let grace = if lent { LENT_AT_MOST } else { grace };
    if lent {
        info!(
            "node {node} dev {dev}: keeping {} until the test it's borrowed for is over",
            handle.busid()
        );
    } else {
        info!(
            "node {node} dev {dev}: keeping {} for {} s in case it comes back",
            handle.busid(),
            grace.as_secs()
        );
    }
    let address = held.address;
    // Still a player while it's away: it keeps its slot.
    options
        .shared
        .model()
        .device_parked(&self::address(&address), true);
    let parked = Parked {
        node: node.to_owned(),
        dev,
        device,
        held,
    };
    let replaced = lock_grace(&options.grace).park(address, parked, Instant::now() + grace);
    if let Some(old) = replaced {
        remove_device(server, &options.attach, &old.node, old.dev, &old.device.0);
    }
}

/// A device in its grace period is back (on this node or another): carries
/// on with the same virtual device if it's the same kind of device and
/// still presented the same way, or gives it back to be released.
fn resume(
    node: &str,
    dev: &DevConnected,
    parked: Parked,
    outputs: &Sender<Message>,
    choices: &Choices,
) -> Result<((DeviceHandle, Converter), Held), Box<Parked>> {
    let held = Held::new(dev, parked.held.relay.clone(), choices);
    if held.ids != parked.held.ids
        || !profile::same_presentation(dev, &parked.held.choices, choices)
    {
        return Err(Box::new(parked));
    }
    parked.held.relay.retarget(outputs.clone(), dev.dev);
    let sender = parked.held.relay.sender();
    let (handle, old) = &parked.device;
    let converter = match old.rejoin(dev, sender.clone()) {
        Some(rejoined) => Some(rejoined),
        None => profile::build(dev, sender, choices)
            .ok()
            .map(|p| p.converter)
            .filter(|c| c.family() == old.family()),
    };
    let Some(converter) = converter else {
        parked.held.relay.pause();
        return Err(Box::new(parked));
    };
    info!(
        "node {node} dev {}: {} \"{}\" is back; carrying on as {} (was node {} dev {})",
        dev.dev,
        address(&dev.address),
        dev.name,
        handle.busid(),
        parked.node,
        parked.dev
    );
    Ok(((handle.clone(), converter), held))
}

/// Finds out, once per stutter of a Wi-Fi node's input, whether this PC's
/// own Wi-Fi was scanning, and logs one line per stutter. Runs for the life
/// of the service, off every node's thread: asking can take a few seconds.
fn watch_stutters(shared: &Shared, source: &dyn ScanSource) {
    loop {
        thread::sleep(STALL_CHECK);
        let due = shared.model().stall_poll(Instant::now());
        for (node, poll) in due {
            let mut report = poll.report;
            if let Some(request) = poll.lookup {
                let result = stall::resolve(source, &request, request.made.elapsed());
                report = shared.model().stall_answer(&node, &request, result);
            }
            if let Some(report) = report {
                info!(
                    "node {node}: input stuttered for {:.1} s ({} stalls, worst hold-up {} ms); cause: {}",
                    report.length.as_secs_f64(),
                    report.stalls,
                    report.worst_us / 1000,
                    match report.cause {
                        Cause::WifiScan => "this PC's Wi-Fi was scanning",
                        Cause::Unknown => "not known",
                    }
                );
            }
        }
    }
}

/// Releases the devices whose grace period is over. Runs for the life of
/// the service.
fn reap_grace(server: &Server, options: &Options) {
    loop {
        thread::sleep(GRACE_CHECK);
        let lent = options.shared.config().lent.clone();
        let is_lent = |address: &str| lent.contains_key(address);
        // The guard goes before the grace book is locked.
        let over = options.shared.model().lent_over(is_lent, Instant::now());
        let mut due = lock_grace(&options.grace).expired(Instant::now());
        for text in over {
            if let Some(bytes) = blueteeth::hex::address(&text) {
                let left = lock_grace(&options.grace).take(&bytes);
                due.extend(left.map(|parked| (bytes, parked)));
            }
        }
        for (bytes, parked) in due {
            info!(
                "{}: didn't come back within the grace period",
                address(&bytes)
            );
            options
                .shared
                .model()
                .device_parked(&address(&bytes), false);
            remove_device(
                server,
                &options.attach,
                &parked.node,
                parked.dev,
                &parked.device.0,
            );
        }
    }
}

/// A device has gone: removes its virtual device unless another device
/// (the other Joy-Con of a pair, on this node or another) still uses it.
/// `held` is dropped with it: what the computer still sends to the virtual
/// device until it's out goes nowhere, as its number on the node may be
/// another device's by then.
fn release(
    server: &Server,
    attach: &Attach,
    node: &str,
    dev: u8,
    (handle, converter): &(DeviceHandle, Converter),
    held: Option<&Held>,
    joycons: &Joycons,
) {
    let empty = {
        let mut book = lock_joycons(joycons);
        book.left(node, dev);
        converter.leave()
    };
    if empty {
        if let Some(held) = held {
            held.relay.pause();
        }
        remove_device(server, attach, node, dev, handle);
    } else {
        info!(
            "node {node} dev {dev}: left {}; the other Joy-Con keeps it",
            handle.busid()
        );
    }
}

/// Lets go of everything held on a device about to leave, so no key stays
/// down on this computer: it is told before the device is unplugged. Not
/// for a Joy-Con pair, whose other half may play on.
fn let_go(node: &str, dev: u8, (handle, converter): &(DeviceHandle, Converter), descriptor: &[u8]) {
    let reports: Vec<(u8, Vec<u8>)> = match converter {
        Converter::Passthrough => release_reports(descriptor)
            .into_iter()
            .map(|report| (blueteeth::passthrough::IN_ENDPOINT, report))
            .collect(),
        _ if converter.pair().is_some() => Vec::new(),
        _ => converter.neutral().into_iter().collect(),
    };
    for (endpoint, report) in reports {
        if let Err(e) = handle.send_input(endpoint, report) {
            debug!("node {node} dev {dev}: letting go: {e}");
        }
    }
}

/// How long after a controller connects its + wakes the console it's set to,
/// also if it plays on a PC meanwhile.
const PLUS_WAKES_FOR: Duration = Duration::from_secs(60);

/// The devices a node presents, and what's needed to present them again.
/// (Joy-Con pairs, which can span nodes, are kept in [`Options::joycons`].)
#[derive(Default)]
struct Presenting {
    devices: HashMap<u8, (DeviceHandle, Converter)>,
    /// What's needed to keep each device through a gap (not Joy-Con pairs).
    held: HashMap<u8, Held>,
    /// What each presented device announced, and the choices it was
    /// presented with: to build it again, and to see when they change.
    announced: HashMap<u8, (DevConnected, Choices)>,
    /// Those that play on a game console (`blueteeth::console`), once they
    /// have sent something, and whether they keep their slot through a gap.
    /// By the virtual device it was then: one presented again is another.
    on_console: HashMap<u8, (Playing, bool, String)>,
    /// The buttons that wake a console each holds, and when it first sent
    /// something.
    waking: HashMap<u8, (u16, Instant)>,
    /// What each one's touchpad is doing.
    touching: HashMap<u8, touchpad::Reader>,
}

impl Presenting {
    /// What tells `dev` from a console's other players: its address, or for
    /// a Joy-Con pair, which is one player, the virtual device both halves
    /// have. A device moved away and back is presented as another one.
    fn console_key(&self, dev: u8) -> Option<String> {
        let (handle, converter) = self.devices.get(&dev)?;
        let (announced, _) = self.announced.get(&dev)?;
        Some(if converter.pair().is_some() {
            handle.busid().to_owned()
        } else {
            address(&announced.address)
        })
    }

    /// Whether HOME or + of `dev`, which holds `buttons`, has just gone down
    /// to wake the console it's set to. A controller whose console is off
    /// comes to play on a PC after a while, where + is a game's: there it
    /// counts only soon after the controller connected.
    fn wakes_console(&mut self, dev: u8, buttons: u16, now: Instant) -> bool {
        use blueteeth::xbox360::button::{GUIDE, START};
        let (held, since) = self.waking.entry(dev).or_insert((0, now));
        let down = buttons & (GUIDE | START) & !*held;
        *held = buttons & (GUIDE | START);
        let fresh = now.duration_since(*since) < PLUS_WAKES_FOR;
        let waits = self
            .announced
            .get(&dev)
            .is_some_and(|(_, choices)| choices.console.is_some());
        down & GUIDE != 0 || (down != 0 && (fresh || waits))
    }

    /// Has the devices that went, or play elsewhere now, let go on the
    /// console they were on. One that went keeps its slot for `grace`.
    fn leave_consoles(&mut self, grace: Duration) {
        let mut on_console = std::mem::take(&mut self.on_console);
        on_console.retain(|dev, (playing, returns, _)| {
            let Some(key) = self.console_key(*dev) else {
                if *returns {
                    playing.keep_slot(grace);
                }
                return false;
            };
            let choices = self.announced.get(dev).map(|(_, choices)| choices);
            let console = choices.and_then(|choices| choices.console.as_deref());
            console.is_some_and(|serial| playing.is(serial, &key))
        });
        self.on_console = on_console;
    }

    /// What `dev` holds goes to its console. A Joy-Con pair is one player:
    /// it goes by the virtual device, which both halves have.
    #[allow(clippy::too_many_arguments)] // what one report says
    fn hold_on_console(
        &mut self,
        shared: &Shared,
        dev: u8,
        serial: &str,
        pad: PadState,
        moved: MouseMove,
        arrived: Option<i64>,
    ) {
        let Some(key) = self.console_key(dev) else {
            return;
        };
        let Some((handle, converter)) = self.devices.get(&dev) else {
            return;
        };
        // Presented again: what the console asks goes to the new device. The
        // place stays its own.
        let again = |(_, _, busid): &(Playing, bool, String)| busid != handle.busid();
        if self.on_console.get(&dev).is_some_and(again) {
            if let Some((mut playing, ..)) = self.on_console.remove(&dev) {
                playing.keep_slot(shared.grace_period().max(Duration::from_secs(1)));
            }
        }
        self.on_console
            .entry(dev)
            .or_insert_with(|| {
                let device = handle.clone();
                let feel: Feel = Arc::new(move |output| device.console_output(output));
                // Its slot is that of the number chosen for it, whose colour
                // the console has.
                let owner = self.announced.get(&dev).map(|(d, _)| address(&d.address));
                let number = owner.and_then(|a| shared.config().device(&a).player_on_consoles());
                let playing = shared.consoles().play(serial, &key, Some(feel));
                let playing = playing.as_player(number);
                (
                    playing,
                    converter.pair().is_none(),
                    handle.busid().to_owned(),
                )
            })
            .0
            .hold_and_move(pad, moved, arrived);
    }

    /// Presents a device that has just connected (and isn't back from its
    /// grace period): a Joy-Con in pair mode joins the pair device its
    /// partner is in, on any node (`blueteeth::profile::switch::partners`),
    /// else the device is exported. Returns whether its reports should be
    /// read.
    fn present(
        &mut self,
        server: &Server,
        options: &Options,
        node: &str,
        dev: &DevConnected,
        outputs: &Sender<Message>,
        choices: Choices,
    ) -> bool {
        let member = profile::joycon_role(dev, &choices).map(|side| Member {
            node: node.to_owned(),
            dev: dev.dev,
            address: dev.address,
            side,
            chosen: choices.joycon_partner,
        });
        // Held through the export, so two halves connecting at once through
        // two nodes can't each start a pair device of their own.
        let mut book = lock_joycons(&options.joycons);
        if let Some(member) = &member {
            if let Some((pair, handle)) = book.plan(member) {
                let converter = pair.join_as(
                    dev,
                    member.side,
                    outputs.clone(),
                    choices.xbox360,
                    choices.tuning.clone(),
                );
                book.add(member.clone(), pair, handle.clone());
                let partner = book.partner(&dev.address);
                drop(book);
                info!(
                    "node {node} dev {}: {} \"{}\" joined {} ({}){}",
                    dev.dev,
                    address(&dev.address),
                    options.shared.device_label(&dev.address),
                    handle.busid(),
                    converter.family(),
                    partner.map_or_else(String::new, |p| format!(" with {}", address(&p)))
                );
                let joined = (handle, Converter::Switch(Box::new(converter)));
                show_connected(options, node, dev, &joined);
                self.devices.insert(dev.dev, joined);
                self.announced.insert(dev.dev, (dev.clone(), choices));
                return false;
            }
        }
        let relay = Relay::new(outputs.clone(), dev.dev);
        match add_device(
            &options.shared.device_label(&dev.address),
            server,
            &options.attach,
            node,
            dev,
            relay.sender(),
            &choices,
        ) {
            Ok(added) => {
                if let (Some(member), Some(pair)) = (member, added.1.pair()) {
                    book.add(member, pair, added.0.clone());
                }
                drop(book);
                self.held.insert(dev.dev, Held::new(dev, relay, &choices));
                show_connected(options, node, dev, &added);
                self.devices.insert(dev.dev, added);
                self.announced.insert(dev.dev, (dev.clone(), choices));
                true
            }
            Err(e) => {
                error!("node {node} dev {}: can't export: {e}", dev.dev);
                false
            }
        }
    }

    /// A device kept while it was away ([`depart`]) carries on, if it can
    /// ([`resume`]). Returns whether it does.
    fn carry_on(
        &mut self,
        server: &Server,
        options: &Options,
        node: &str,
        dev: &DevConnected,
        outputs: &Sender<Message>,
        choices: &Choices,
    ) -> bool {
        let parked = lock_grace(&options.grace).take(&dev.address);
        let Some(parked) = parked else {
            return false;
        };
        match resume(node, dev, parked, outputs, choices) {
            Ok((resumed, kept)) => {
                show_connected(options, node, dev, &resumed);
                self.devices.insert(dev.dev, resumed);
                self.held.insert(dev.dev, kept);
                self.announced
                    .insert(dev.dev, (dev.clone(), choices.clone()));
                true
            }
            Err(parked) => {
                info!(
                    "node {node} dev {}: back, but not as the same device",
                    dev.dev
                );
                let handle = &parked.device.0;
                remove_device(server, &options.attach, &parked.node, parked.dev, handle);
                false
            }
        }
    }

    /// Takes a device out that another computer borrows: its virtual device
    /// stays until it's back.
    fn lend(&mut self, server: &Server, options: &Options, node: &str, dev: u8) {
        if let Some((_, converter)) = self.devices.get_mut(&dev) {
            let (tx, rx) = mpsc::channel();
            converter.stop_rumble(dev, &tx);
            for message in rx.try_iter() {
                options.shared.send_to_node(node, message);
            }
        }
        self.disconnected(server, options, node, dev, LENT);
    }

    /// Takes a device out and releases its virtual device (unless the
    /// other Joy-Con of its pair keeps it).
    fn release(&mut self, server: &Server, options: &Options, node: &str, dev: u8) {
        let held = self.held.remove(&dev);
        if let Some(mut old) = self.devices.remove(&dev) {
            let (tx, rx) = mpsc::channel();
            old.1.stop_rumble(dev, &tx);
            for message in rx.try_iter() {
                options.shared.send_to_node(node, message);
            }
            if let Some((announced, _)) = self.announced.get(&dev) {
                let_go(node, dev, &old, &announced.descriptor);
            }
            release(
                server,
                &options.attach,
                node,
                dev,
                &old,
                held.as_ref(),
                &options.joycons,
            );
        }
    }

    /// Releases every device: the node is gone. A link over the network
    /// that is `lost`, or a main computer's (protocol/tunnel.md §19) ending,
    /// isn't each device leaving: its devices leave as on a lost Bluetooth
    /// link (`0x08`), so they're kept for the grace period and taken back
    /// when the node has connected again. A node unplugged from USB is gone.
    fn release_all(&mut self, server: &Server, options: &Options, node: &str, lost: bool) {
        let devs: Vec<u8> = self.devices.keys().copied().collect();
        let keep = lost || options.shared.is_computer_link(node);
        for dev in devs {
            if keep {
                self.disconnected(server, options, node, dev, LINK_LOST);
            } else {
                self.release(server, options, node, dev);
            }
        }
        lock_joycons(&options.joycons).take_asks(node);
    }

    /// A device disconnected: it leaves, kept for the grace period if it
    /// can be (`depart`).
    fn disconnected(
        &mut self,
        server: &Server,
        options: &Options,
        node: &str,
        dev: u8,
        reason: u8,
    ) {
        let announced = self.announced.remove(&dev);
        let Some(gone) = self.devices.remove(&dev) else {
            return;
        };
        if let (LENT, Some((d, _))) = (reason, &announced) {
            let mut model = options.shared.model();
            model.device_lent(&address(&d.address), Instant::now());
        }
        if let Some((announced, _)) = &announced {
            let_go(node, dev, &gone, &announced.descriptor);
        }
        let kept = self.held.remove(&dev);
        // Asked for from the window: held whatever the reason (§16).
        let asked =
            announced.is_some_and(|(d, _)| options.shared.bluetooth_drop_disconnected(&d.address));
        depart(server, options, node, (dev, reason), gone, kept, asked);
    }

    /// The device presented for `address`, if any.
    fn dev_of(&self, address: &[u8; 6]) -> Option<u8> {
        self.announced
            .iter()
            .find(|(dev, (d, _))| d.address == *address && self.devices.contains_key(dev))
            .map(|(dev, _)| *dev)
    }

    /// The devices the current settings would present otherwise than they
    /// are.
    fn changed(&self, options: &Options) -> Vec<u8> {
        let mut changed: Vec<u8> = self
            .announced
            .iter()
            .filter(|(dev, (d, used))| {
                self.devices.contains_key(dev)
                    && !profile::same_presentation(d, used, &choices_for(options, d))
            })
            .map(|(dev, _)| *dev)
            .collect();
        changed.sort_unstable();
        changed
    }

    /// Unplugs the virtual devices of `devs` and plugs freshly built ones
    /// in, with the current settings, as if each had just connected; the
    /// other Joy-Con of a pair among them too (by its own node if it's on
    /// another), so the pair is rebuilt (or split, or joined). Bluetooth isn't touched. Returns the devices
    /// whose reports should be read.
    fn rebuild(
        &mut self,
        server: &Server,
        options: &Options,
        node: &str,
        devs: &[u8],
        outputs: &Sender<Message>,
    ) -> Vec<u8> {
        let mut chosen: BTreeSet<u8> = devs
            .iter()
            .copied()
            .filter(|dev| self.devices.contains_key(dev) && self.announced.contains_key(dev))
            .collect();
        // A Joy-Con's pair is split: its other half is presented again too,
        // here or by its own node. Here, it goes first, so a half whose
        // setting changed finds it waiting (and, on automatic, rejoins it).
        let mut partners = BTreeSet::new();
        {
            let mut book = lock_joycons(&options.joycons);
            for dev in chosen.clone() {
                for (other_node, other) in book.split(node, dev) {
                    match (other_node == node).then(|| self.dev_of(&other)).flatten() {
                        Some(other) if !chosen.contains(&other) => {
                            partners.insert(other);
                        }
                        Some(_) => {}
                        None => book.ask(&other_node, other),
                    }
                }
            }
        }
        chosen.extend(&partners);
        for &dev in &chosen {
            self.release(server, options, node, dev);
        }
        let mut read = Vec::new();
        let order = partners
            .iter()
            .chain(chosen.iter().filter(|dev| !partners.contains(dev)));
        for &dev in order {
            let Some((announced, _)) = self.announced.remove(&dev) else {
                continue;
            };
            let choices = choices_for(options, &announced);
            if self.present(server, options, node, &announced, outputs, choices) {
                read.push(dev);
            }
            if !self.devices.contains_key(&dev) {
                options.shared.model().device_disconnected(node, dev);
            }
        }
        read
    }
}

/// Quick switching for the devices one node presents here
/// (docs/quick-switching.md).
#[derive(Default)]
struct Quick {
    watch: Watch,
    /// The settings and the devices (number and bus ID) it was set up for.
    seen: Option<(u64, Vec<(u8, String)>)>,
}

impl Quick {
    /// Watches the devices with a quick switch among those presented now,
    /// and fires the holds that are over.
    fn follow(&mut self, options: &Options, presenting: &Presenting, now: Instant) {
        let shared = &options.shared;
        let epoch = shared.quick_epoch();
        let same = self.seen.as_ref().is_some_and(|(before, devices)| {
            *before == epoch
                && devices.len() == presenting.devices.len()
                && devices.iter().all(|(dev, busid)| {
                    let there = presenting.devices.get(dev);
                    there.is_some_and(|(handle, _)| handle.busid() == busid)
                })
        });
        if !same {
            let mut watched = BTreeSet::new();
            for (dev, (handle, converter)) in &presenting.devices {
                let Some((announced, _)) = presenting.announced.get(dev) else {
                    continue;
                };
                let address = address(&announced.address);
                let traits = Traits::of_announced(announced);
                let Some(wanted) = shared.quick_wanted(&address, &traits) else {
                    continue;
                };
                let raw = matches!(converter, Converter::Passthrough);
                let descriptor = raw.then_some(announced.descriptor.as_slice());
                let arrived = !self.seen.as_ref().is_some_and(|(_, devices)| {
                    devices
                        .iter()
                        .any(|(d, busid)| d == dev && busid == handle.busid())
                });
                self.watch
                    .watch(*dev, &address, descriptor, wanted, arrived);
                watched.insert(*dev);
            }
            self.watch.retain(|dev| watched.contains(&dev));
            let devices = presenting.devices.iter();
            let devices = devices.map(|(dev, (handle, _))| (*dev, handle.busid().to_owned()));
            self.seen = Some((epoch, devices.collect()));
        }
        for (address, id) in self.watch.due(now) {
            shared.quick_pressed(id, address);
        }
    }

    /// The buttons held on `dev` after a report.
    fn held(&mut self, options: &Options, dev: u8, held: &HeldButtons, now: Instant) {
        let Some((address, fired)) = self.watch.held(dev, held, now) else {
            return;
        };
        let setting_up = options.shared.quick_listening(address);
        options.shared.quick_heard(address, held);
        if !setting_up {
            for id in fired {
                options.shared.quick_pressed(id, address.to_owned());
            }
        }
    }
}

/// The last report of each device with turbo buttons or macros: taken again
/// when those change what it holds and the device says nothing, as many do
/// while nothing on them moves.
#[derive(Debug, Default)]
struct Repeats(HashMap<u8, Repeat>);

#[derive(Debug)]
struct Repeat {
    cell: TuningCell,
    report: Vec<u8>,
    timestamp: u32,
    /// When it was last taken.
    at: Instant,
}

impl Repeats {
    /// A device silent for this long sends only changes.
    const SILENT: Duration = Duration::from_millis(20);

    fn keep(&mut self, dev: u8, cell: &TuningCell, report: &[u8], timestamp: u32) {
        if !cell.has_actions() {
            self.0.remove(&dev);
            return;
        }
        let repeat = Repeat {
            cell: cell.clone(),
            report: report.to_vec(),
            timestamp,
            at: Instant::now(),
        };
        self.0.insert(dev, repeat);
    }

    fn only(&mut self, there: impl Fn(u8) -> bool) {
        self.0.retain(|dev, _| there(*dev));
    }

    /// When a device's last report is to be taken again.
    fn next_at(&self) -> Option<Instant> {
        self.0.values().filter_map(Repeat::due_at).min()
    }

    fn due(&mut self, now: Instant) -> Option<(u8, Vec<u8>, u32)> {
        let (dev, repeat) = self
            .0
            .iter_mut()
            .find(|(_, r)| r.due_at().is_some_and(|at| at <= now))?;
        repeat.at = now;
        Some((*dev, repeat.report.clone(), repeat.timestamp))
    }
}

impl Repeat {
    fn due_at(&self) -> Option<Instant> {
        let next = self.cell.next_at(self.at)?;
        Some(next.max(self.at + Repeats::SILENT))
    }
}

/// Reads the keyboards and mice on a Test page (`blueteeth::web::testing`),
/// by address, from when it's opened until it's closed.
#[derive(Debug, Default)]
struct Testers(HashMap<String, Option<(Keys, Mover)>>);

impl Testers {
    /// The device `announced`, if it's on a Test page now.
    fn device<'a>(
        &mut self,
        options: &Options,
        announced: Option<&'a (DevConnected, Choices)>,
    ) -> Option<(String, &'a DevConnected)> {
        if !options.shared.tests_any() {
            self.0.clear();
            return None;
        }
        let (dev, _) = announced?;
        let address = address(&dev.address);
        options.shared.tests(&address).then_some((address, dev))
    }

    /// A report of it: tells what is held, for a keyboard or mouse.
    fn keys(&mut self, options: &Options, address: &str, dev: &DevConnected, report: &[u8]) {
        // What kind it is, read from its descriptor once, not per report:
        // the Test page shows the rate and delay this would add to.
        if !self.0.contains_key(address) {
            let kind = hid_kind::classify(&dev.descriptor, dev.id_source, dev.vendor_id);
            let reads = matches!(kind, Kind::Keyboard | Kind::Mouse)
                .then(|| (Keys::new(&dev.descriptor), Mover::new(&dev.descriptor)));
            self.0.insert(address.to_owned(), reads);
        }
        let Some(Some((keys, mover))) = self.0.get_mut(address) else {
            return;
        };
        let held = keys.input(report);
        options
            .shared
            .test_keys(address, &held, mover.moved(report));
    }
}

/// What [`show_players`] last saw of each presented device, by tunnel
/// device number.
#[derive(Debug, Default)]
struct ShownPlayers {
    /// The slot it was last shown on its lights, and its colour.
    lights: HashMap<u8, (u8, [u8; 3])>,
    /// Its virtual device's bus ID and the player number the computer had
    /// given it, as last passed to the player table.
    given: HashMap<u8, (String, Option<u8>)>,
}

impl ShownPlayers {
    /// Whether the computer has given a presented device a number since
    /// [`show_players`] last looked, or it's a device it hasn't seen.
    fn given_changed(&self, presenting: &Presenting) -> bool {
        presenting.devices.iter().any(|(dev, (handle, _))| {
            self.given
                .get(dev)
                .is_none_or(|(busid, n)| busid != handle.busid() || *n != handle.host_player())
        })
    }
}

/// Hands the player table the number the computer gives each presented
/// device (in Auto the device takes it), then shows each device's player
/// slot on its own lights when that or its colour is new to it (it has just
/// connected, or one of them changed). A console sets those of its own. Sent once, so a game that sets the
/// lights afterwards wins (`Converter::show_player`).
fn show_players(
    node: &str,
    presenting: &mut Presenting,
    shown: &mut ShownPlayers,
    shared: &Shared,
) {
    for (dev, (handle, _)) in &presenting.devices {
        let Some((announced, _)) = presenting.announced.get(dev) else {
            continue;
        };
        let given = (handle.busid().to_owned(), handle.host_player());
        if shown.given.get(dev) == Some(&given) {
            continue;
        }
        // A fresh virtual device hasn't been given one yet: forget the old.
        let fresh = shown
            .given
            .get(dev)
            .is_none_or(|(busid, _)| *busid != given.0);
        if given.1.is_some() || fresh {
            let address = address(&announced.address);
            if let Some(n) = given.1 {
                info!("node {node} dev {dev}: the computer made it player {n}");
            }
            shared.model().device_host_player(&address, given.1);
        }
        shown.given.insert(*dev, given);
    }
    shown
        .given
        .retain(|dev, _| presenting.devices.contains_key(dev));
    for (dev, (_, converter)) in &mut presenting.devices {
        let Some((announced, choices)) = presenting.announced.get(dev) else {
            continue;
        };
        let address = address(&announced.address);
        let slot = shared.player_slot(&address);
        let Some(slot) = slot.filter(|_| choices.console.is_none()) else {
            shown.lights.remove(dev);
            continue;
        };
        let colour = shared.config().player_colour(&address, slot);
        if shown.lights.insert(*dev, (slot, colour)) == Some((slot, colour)) {
            continue;
        }
        if converter.show_player(slot, colour) {
            info!("node {node} dev {dev}: player {slot}, shown on its lights");
        } else {
            debug!("node {node} dev {dev}: player {slot}");
        }
    }
}

/// Tells the window a device is presented.
fn show_connected(
    options: &Options,
    node: &str,
    dev: &DevConnected,
    (handle, converter): &(DeviceHandle, Converter),
) {
    let presented = Presented {
        dev,
        family: converter.family(),
        busid: handle.busid(),
    };
    let mut model = options.shared.model();
    model.device_connected(node, &presented);
    model.device_can_identify(node, dev.dev, converter.can_identify());
    drop(model);
    options
        .shared
        .remember_device_name(&address(&dev.address), &dev.name);
}

/// Disconnects gamepads left idle for their `idle_minutes`: `DEV_DROP`, once
/// per connection, so the controller can sleep. Only devices whose
/// controls Blueteeth reads have an [`Activity`] (keyboards, mice and devices
/// passed through never time out). Not held for the grace period: it
/// wasn't asked for from the window. Nodes before 0.11.1 can't drop a
/// device; that's logged once per device.
fn disconnect_idle(
    node: &str,
    presenting: &Presenting,
    idle: &mut Idle,
    outputs: &Sender<Message>,
    shared: &Shared,
    now: Instant,
) {
    for (dev, activity) in &idle.activity {
        if idle.done.contains(dev) {
            continue;
        }
        let Some((announced, choices)) = presenting.announced.get(dev) else {
            continue;
        };
        let minutes = choices.tuning.get().idle_minutes;
        if minutes == 0 || activity.idle_for(now) < Duration::from_secs(u64::from(minutes) * 60) {
            continue;
        }
        idle.done.insert(*dev);
        let firmware = shared.model().node_link(node).and_then(|(_, f)| f);
        if can_drop(firmware) {
            info!("node {node} dev {dev}: no input for {minutes} min; disconnecting it");
            let _ = outputs.send(Message::DevDrop {
                address: announced.address,
            });
        } else {
            info!("node {node} dev {dev}: idle {minutes} min, but the node needs firmware 0.11.1 to disconnect it");
        }
    }
}

/// Each device's last real input, and which were disconnected for it.
#[derive(Default)]
struct Idle {
    activity: HashMap<u8, Activity>,
    done: BTreeSet<u8>,
}

impl Idle {
    fn forget(&mut self, dev: u8) {
        self.activity.remove(&dev);
        self.done.remove(&dev);
    }
}

/// A device of a node that plays on another computer, or waits for it.
struct Away {
    announced: DevConnected,
    target: Target,
    /// Its route while it plays there (`None` while it waits).
    route: Option<Route>,
}

/// A node's devices that don't play here (`blueteeth::computers`).
#[derive(Default)]
struct Routing {
    devices: HashMap<u8, Away>,
    /// Right Joy-Cons in pair mode on this node (a left half with no
    /// partner follows the latest, on any node).
    rights: HashMap<u8, [u8; 6]>,
}

/// Whose `computer` setting says where `dev` plays: its own, or for a
/// Joy-Con (L) in a pair its right half's (the one it chose, else the one
/// it's paired with here, else the right half that connected last).
fn routing_owner(options: &Options, dev: &DevConnected, choices: &Choices) -> [u8; 6] {
    if profile::joycon_role(dev, choices) != Some(Role::Left) {
        return dev.address;
    }
    choices
        .joycon_partner
        .or_else(|| lock_joycons(&options.joycons).partner(&dev.address))
        .or_else(|| options.shared.computers().latest_right_joycon())
        .unwrap_or(dev.address)
}

/// How to present `dev`: as its settings say, on the console that
/// [`routing_owner`]'s do.
fn choices_for(options: &Options, dev: &DevConnected) -> Choices {
    let own = options.shared.choices_for(&options.choices, dev);
    let owner = routing_owner(options, dev, &own);
    if owner == dev.address {
        return own;
    }
    options.shared.choices_as(&options.choices, dev, &owner)
}

/// Where `dev`, announced by `node`, plays now. Devices of a main computer
/// connected as a node always play here (no chains of computers).
fn target_for(options: &Options, node: &str, dev: &DevConnected, choices: &Choices) -> Target {
    if options.shared.is_computer_link(node) {
        return Target::Here;
    }
    let owner = routing_owner(options, dev, choices);
    let config = options.shared.config();
    options
        .shared
        .computers()
        .target(&config, &owner, Instant::now())
}

impl Routing {
    /// Routes `dev` to its computer, or has it wait for it, and shows that
    /// in the window. `target` isn't [`Target::Here`].
    fn place(
        &mut self,
        options: &Options,
        node: &str,
        dev: &DevConnected,
        target: Target,
        outputs: &Sender<Message>,
    ) {
        let computers = options.shared.computers();
        let (id, mut route) = match &target {
            Target::On(id) => (id.clone(), computers.route(id, node, dev, outputs)),
            Target::Waiting(id) => (id.clone(), None),
            Target::Here => return,
        };
        let name = computers.name_of(&id).unwrap_or_else(|| id.clone());
        let target = match (target, &route) {
            (Target::On(_), None) => {
                warn!(
                    "node {node} dev {}: can't play on {name}; it waits",
                    dev.dev
                );
                Target::Waiting(id.clone())
            }
            (target, _) => target,
        };
        let waiting = matches!(target, Target::Waiting(_));
        if waiting {
            route = None;
            info!(
                "node {node} dev {}: {} \"{}\" waits for {name}, which is away",
                dev.dev,
                address(&dev.address),
                options.shared.device_label(&dev.address)
            );
        } else {
            info!(
                "node {node} dev {}: {} \"{}\" plays on {name}",
                dev.dev,
                address(&dev.address),
                options.shared.device_label(&dev.address)
            );
        }
        options
            .shared
            .model()
            .device_routed(node, dev, &id, waiting);
        options
            .shared
            .remember_device_name(&address(&dev.address), &dev.name);
        self.devices.insert(
            dev.dev,
            Away {
                announced: dev.clone(),
                target,
                route,
            },
        );
    }

    /// Takes `dev` back: its computer is told it left (`reason`).
    fn take(&mut self, options: &Options, dev: u8, reason: u8) -> Option<Away> {
        let away = self.devices.remove(&dev)?;
        if let Some(route) = &away.route {
            options.shared.computers().unroute(route, reason);
        }
        Some(away)
    }

    /// Why `dev` leaves the computer it plays on, as that is told: lent by
    /// it ([`LENT`]), or moved.
    fn reason_to_leave(&self, options: &Options, dev: u8) -> u8 {
        let lent = self.devices.get(&dev).is_some_and(|away| {
            let lender = options.shared.lent_by(&address(&away.announced.address));
            matches!((&away.target, lender), (Target::On(id), Some(by)) if *id == by)
        });
        if lent {
            LENT
        } else {
            0x16
        }
    }

    /// Sends a message of `dev`'s stream to its computer, if it plays on
    /// one. Returns whether `dev` is routed (played or waiting) at all.
    fn forward(&self, options: &Options, dev: u8, message: Message) -> bool {
        let Some(away) = self.devices.get(&dev) else {
            return false;
        };
        if let Some(route) = &away.route {
            options.shared.computers().forward(route, message);
        }
        true
    }

    /// A right Joy-Con came or went.
    fn note_right(&mut self, options: &Options, dev: u8, right: Option<[u8; 6]>) {
        let old = match right {
            Some(address) => self.rights.insert(dev, address),
            None => self.rights.remove(&dev),
        };
        if let Some(old) = old {
            options.shared.computers().joycon_right(old, false);
        }
        if let Some(address) = right {
            options.shared.computers().joycon_right(address, true);
        }
    }

    /// The node is gone: its computers are told (`0x08`, so they can hold
    /// the devices for their grace period).
    fn release_all(&mut self, options: &Options) {
        let devs: Vec<u8> = self.devices.keys().copied().collect();
        for dev in devs {
            self.take(options, dev, 0x08);
        }
        let rights: Vec<u8> = self.rights.keys().copied().collect();
        for dev in rights {
            self.note_right(options, dev, None);
        }
    }

    /// The devices whose place changed (settings, a link coming or
    /// going): each with where it plays now.
    fn moves(&self, presenting: &Presenting, options: &Options, node: &str) -> Vec<(u8, Target)> {
        let mut moves: Vec<(u8, Target)> = Vec::new();
        for (dev, (announced, _)) in &presenting.announced {
            if !presenting.devices.contains_key(dev) {
                continue;
            }
            let choices = choices_for(options, announced);
            let target = target_for(options, node, announced, &choices);
            if target != Target::Here {
                moves.push((*dev, target));
            }
        }
        for (dev, away) in &self.devices {
            let choices = choices_for(options, &away.announced);
            let target = target_for(options, node, &away.announced, &choices);
            if target != away.target {
                moves.push((*dev, target));
            }
        }
        moves.sort_by_key(|(dev, _)| *dev);
        moves
    }
}

/// Has a virtual device removed. That waits for another program, so it's done
/// on [`run_unplugger`]'s thread, never this one: a node's thread carries the
/// reports of its other devices.
fn remove_device(server: &Server, attach: &Attach, node: &str, dev: u8, handle: &DeviceHandle) {
    info!("node {node} dev {dev}: removing {}", handle.busid());
    if attach.usbip.is_none() {
        drop_device(server, node, dev, handle); // never attached from here
        return;
    }
    let gone = Unplug {
        node: node.to_owned(),
        dev,
        handle: handle.clone(),
    };
    attach.plugs.unplug(handle.busid(), gone);
}

/// The server stops exporting a device.
fn drop_device(server: &Server, node: &str, dev: u8, handle: &DeviceHandle) {
    if let Err(e) = server.remove_device(handle) {
        error!("node {node} dev {dev}: remove failed: {e}");
    }
}

/// The reports to read from a newly connected device: those its profile
/// wants, plus every input and feature report with `--read-reports`.
fn reports_to_read(dev: &DevConnected, converter: &Converter, options: &Options) -> Vec<Asked> {
    let mut wanted = converter.wanted_reports();
    if options.read_reports || options.shared.read_reports() {
        if let Ok(map) = InputMap::parse(&dev.descriptor) {
            let inputs = map.input_ids.into_iter().map(|id| (1, id));
            let features = map.feature_ids.into_iter().map(|id| (3, id));
            for report in inputs.chain(features) {
                if !wanted.contains(&report) {
                    wanted.push(report);
                }
            }
        }
    }
    wanted
        .into_iter()
        .map(|(report_type, report_id)| Asked {
            dev: dev.dev,
            report_type,
            report_id,
        })
        .collect()
}

/// Sends the host's output reports and the latency `PING`s to the node,
/// until every sender is gone or the tunnel fails. A failure sets `failed`,
/// which ends the node's session, so the node is found again and reopened
/// (it may have restarted).
fn run_writer(
    node: String,
    mut writer: LinkWriter,
    outputs: mpsc::Receiver<Message>,
    sync: Arc<Mutex<ClockSync>>,
    failed: Arc<AtomicBool>,
) {
    for message in outputs {
        if let Message::Ping { cookie } = message {
            lock_sync(&sync).ping_sent(cookie, host_us());
        }
        if let Err(e) = writer.send(&message) {
            warn!("node {node}: can't send {message:?}: {e}; closing the tunnel");
            failed.store(true, Ordering::Relaxed);
            return;
        }
    }
}

/// The `NET_SETUP` for a node on USB, if Wi-Fi nodes are on and it isn't
/// already set up for this address and port. Logs why not when it can't.
fn net_setup_for(
    node: &str,
    firmware: [u8; 3],
    options: &Options,
) -> Option<(Message, SocketAddrV4)> {
    let network = options.shared.config().settings.network.clone();
    if !network.wifi_nodes || computers::is_computer_id(node) {
        return None;
    }
    let keys = options.keys.as_ref()?;
    let Some(address) = net::lan_ipv4() else {
        warn!("node {node}: no LAN address found for this PC; not setting up its Wi-Fi link");
        return None;
    };
    let target = SocketAddrV4::new(address, network.port);
    if keys.set_up_with(node) == Some(target) {
        trace!("node {node}: Wi-Fi link already set up for {target}");
        return None;
    }
    // A fresh key every time, never the one kept: a USB device giving a
    // real node's serial must not be handed that node's key. Kept before
    // it's sent, so the service has it whenever the node does; if the node
    // doesn't take it, it's set up again (no setup is noted).
    let key = match NodeKey::generate() {
        Ok(key) => key,
        Err(e) => {
            warn!("node {node}: can't make a key for its Wi-Fi link: {e}");
            return None;
        }
    };
    if let Err(e) = keys.set_key(node, &key) {
        warn!("node {node}: can't keep a key for its Wi-Fi link: {e}");
        return None;
    }
    // Firmware with key slots also takes this PC's slot and signing key.
    let slot = if firmware >= SLOTS_FIRMWARE {
        own_slot_setup(keys)
    } else {
        None
    };
    Some((
        Message::NetSetup {
            key,
            address,
            port: network.port,
            slot,
        },
        target,
    ))
}

/// This server's slot and the public half of this PC's firmware signing
/// key, for `NET_SETUP`. `None` (warned once) if there's no key to send.
fn own_slot_setup(keys: &KeyStore) -> Option<NetSetupSlot> {
    static WARNED: AtomicBool = AtomicBool::new(false);
    let public = signing::default_dir().and_then(|dir| signing::public_key(&dir));
    match public {
        Some(public) => Some(NetSetupSlot {
            slot: keys.own_slot(),
            signing_key: Box::new(public),
        }),
        None => {
            if !WARNED.swap(true, Ordering::Relaxed) {
                warn!(
                    "no firmware signing key on this PC; nodes are set up without a key slot \
                     for it"
                );
            }
            None
        }
    }
}

/// A node's key slots as one line: slot number then `U` in use, `X` disabled,
/// `-` empty (never a fingerprint).
fn slot_summary(slots: &[SlotInfo]) -> String {
    slots
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let state = match s.state {
                0 => '-',
                1 => 'U',
                2 => 'X',
                _ => '?',
            };
            format!("{i}{state}")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// What a `SLOT_RESULT` status means (protocol §20.4).
fn slot_status_text(status: u8) -> &'static str {
    match status {
        0 => "done",
        1 => "malformed request",
        2 => "same key as when it was disabled",
        3 => "would leave no slot in use",
        4 => "invalid key",
        5 => "not in use",
        6 => "couldn't store it",
        7 => "out of memory",
        _ => "unknown answer",
    }
}

/// Carries out what a node's firmware update asks: sends its messages and
/// notes its progress. Drops the update once it has ended.
fn apply_update(
    node: &str,
    update: &mut Option<Updater>,
    actions: Vec<ota::Action>,
    outputs: &Sender<Message>,
    shared: &Shared,
) {
    for action in actions {
        match action {
            ota::Action::Send(message) => {
                let _ = outputs.send(message);
            }
            ota::Action::Waiting(free) => info!(
                "node {node}: too short of memory to check the update (largest free block \
                 {free} bytes); asking again"
            ),
            ota::Action::Progress(sent) => shared.model().update_progress(node, sent),
            ota::Action::Verifying => {
                info!("node {node}: firmware sent; the node is checking it");
                shared.model().update_phase(node, UpdatePhase::Verifying);
            }
            ota::Action::Restarting => {
                info!("node {node}: firmware checked; the node is restarting into it");
                shared
                    .model()
                    .update_phase(node, UpdatePhase::Restarting(Instant::now()));
            }
            ota::Action::Failed(why) => {
                warn!("node {node}: firmware update failed: {why}");
                shared.model().update_failed(node, &why);
            }
        }
    }
    if update.as_ref().is_some_and(Updater::finished) {
        *update = None;
    }
}

/// Runs one node until it's unplugged, its tunnel fails, or `stop` is set.
fn run_node(
    node: &str,
    (mut reader, mut writer): (LinkReader, LinkWriter),
    server: &Server,
    options: &Options,
    stop: &AtomicBool,
) -> Result<(), Box<dyn Error>> {
    let stats = link::fence(&mut reader, &mut writer)?;
    run_fenced(node, (reader, writer), stats, server, options, stop)
}

/// [`run_node`] once [`link::fence`] has passed (for Wi-Fi, that proves
/// the node has its key).
fn run_fenced(
    node: &str,
    (reader, writer): (LinkReader, LinkWriter),
    stats: link::FenceStats,
    server: &Server,
    options: &Options,
    stop: &AtomicBool,
) -> Result<(), Box<dyn Error>> {
    let wifi = reader.is_net();
    info!(
        "node {node}: tunnel open{} ({} old frame(s), {} junk byte(s) dropped)",
        if wifi { " over Wi-Fi" } else { "" },
        stats.old_frames,
        stats.junk_bytes
    );

    let (outputs, outputs_rx) = mpsc::channel();
    options.shared.node_attached(node, outputs.clone());
    let result = run_session(
        node,
        reader,
        writer,
        (outputs, outputs_rx),
        server,
        options,
        stop,
    );
    options.shared.node_detached(node);
    result
}

/// Devices of a node that wait until somebody allows them in the window
/// (`blueteeth::web::approvals`): connected, but no device of any PC. By
/// index, with when they began to wait.
type Waiting = HashMap<u8, (DevConnected, Instant)>;

/// Whether `dev`, connected to `node`, may be a device of a PC now;
/// `held_for`, how long it has waited for that. `cable`: the node is on this
/// PC's USB, or is this PC's own adapter.
fn may_play(
    options: &Options,
    (node, cable): (&str, bool),
    dev: &DevConnected,
    held_for: Option<Duration>,
) -> bool {
    let choices = choices_for(options, dev);
    let as_is = profile::passes_through(dev, &choices);
    let trusted = if options.shared.is_computer_link(node) {
        // The server that holds the node asks. A client can't be relied on.
        !options.shared.computers().is_client(node)
    } else {
        // Such a node could be a keyboard of this PC by itself.
        cable && as_is && target_for(options, node, dev, &choices) == Target::Here
    };
    options.shared.may_play(node, dev, as_is, trusted, held_for)
}

/// [`run_node`] once the tunnel is open.
fn run_session(
    node: &str,
    mut reader: LinkReader,
    writer: LinkWriter,
    (outputs, outputs_rx): (Sender<Message>, mpsc::Receiver<Message>),
    server: &Server,
    options: &Options,
    stop: &AtomicBool,
) -> Result<(), Box<dyn Error>> {
    let attach = &options.attach;
    let wifi = reader.is_net();
    let sync = Arc::new(Mutex::new(ClockSync::default()));
    let writer_node = node.to_owned();
    let writer_sync = sync.clone();
    let failed = Arc::new(AtomicBool::new(false));
    let writer_failed = failed.clone();
    thread::spawn(move || run_writer(writer_node, writer, outputs_rx, writer_sync, writer_failed));

    let mut presenting = Presenting::default();
    let mut presentation_epoch = options.shared.presentation_epoch();
    // Devices that play on other computers, and the hub's count of changes
    // that can move them.
    let mut routing = Routing::default();
    let mut routes_epoch = options.shared.computers().epoch();
    // A main computer connected as a node: no node actions for it.
    let computer = options.shared.is_computer_link(node);
    if computer {
        // A new connection: its share messages start afresh.
        options.shared.computers().forget_link(node, false);
    }
    let mut later = blueteeth::web::model::Later::default();
    let mut latency: HashMap<u8, DeviceLatency> = HashMap::new();
    let mut next_ping = Instant::now();
    let mut next_stats = Instant::now() + STATS_INTERVAL;
    let mut cookie: u32 = 0;
    let mut requests = ReportRequests::default();
    let mut can_get_reports = false;
    let mut net_setup_sent = false;
    let mut net_setup_target: Option<SocketAddrV4> = None;
    // Checked now and then, not only at HELLO: the owner may turn Wi-Fi
    // nodes on while this node is plugged in.
    let mut can_net_setup = false;
    let mut node_firmware = [0u8; 3];
    let mut next_net_setup = Instant::now();
    let mut last_frame = Instant::now();
    // A firmware update being sent (docs/ota.md), alongside everything else.
    let mut update: Option<Updater> = None;
    // The player slot each device's lights were given, and the slot table
    // they're from (`None`: look again).
    let mut shown_players = ShownPlayers::default();
    let mut players_epoch: Option<u64> = None;
    // Idle timers, and devices rumbling for Identify until when.
    let mut idle = Idle::default();
    let mut identifying: HashMap<u8, Instant> = HashMap::new();
    // Switch 2 controllers just paired, storing this node's address; held
    // until they have.
    let mut remembering: HashMap<u8, (DevConnected, HostPairing)> = HashMap::new();
    let mut quick = Quick::default();
    let mut testers = Testers::default();
    let mut repeats = Repeats::default();
    // This node is plugged into a game console, and has said so.
    let mut console: Option<Connection> = None;
    // A serial port's chip can't be a keyboard, whatever the node behind it is.
    let cable = !wifi && !computer && !options.shared.on_serial_port(node);
    let mut waiting = Waiting::new();
    // Allowed now: handled as if they had just connected.
    let mut allowed: Vec<DevConnected> = Vec::new();
    let result = loop {
        if !presenting.on_console.is_empty() {
            presenting.leave_consoles(options.shared.grace_period());
        }
        if failed.load(Ordering::Relaxed) {
            break Err("can't write to the node".into());
        }
        if stop.load(Ordering::Relaxed) {
            info!("node {node}: closing its Wi-Fi link");
            break Ok(());
        }
        if computer && !options.shared.computers().is_used_by(node) {
            info!("node {node}: that computer was removed; closing its link");
            break Ok(());
        }
        let now = Instant::now();
        if wifi && now.duration_since(last_frame) > WIFI_SILENCE {
            break Err("nothing from it over Wi-Fi for 5 s".into());
        }
        if can_net_setup && !net_setup_sent && now >= next_net_setup {
            if let Some((setup, target)) = net_setup_for(node, node_firmware, options) {
                info!("node {node}: setting up its Wi-Fi link to {target}");
                let _ = outputs.send(setup);
                net_setup_sent = true;
                net_setup_target = Some(target);
            }
            next_net_setup = now + NET_SETUP_CHECK;
        }
        if update.is_none() {
            if let Some(mut request) = options.shared.take_update_request(node) {
                // Firmware with key slots checks the slot named; this
                // server's own slot is the one its signing key is in.
                if request.signature.is_some() && node_firmware >= SLOTS_FIRMWARE {
                    request.slot = options.keys.as_ref().map(|keys| keys.own_slot());
                }
                info!(
                    "node {node}: sending firmware {} ({} bytes, {})",
                    request.version_text(),
                    request.data.len(),
                    if request.signature.is_some() {
                        "signed by this PC"
                    } else {
                        "unsigned: the node's firmware doesn't check"
                    }
                );
                let (started, begin) = Updater::start(request, now);
                let _ = outputs.send(begin);
                update = Some(started);
            }
        }
        if let Some(actions) = update.as_mut().map(|u| u.poll(now)) {
            apply_update(node, &mut update, actions, &outputs, &options.shared);
        }
        // "Reconnect" from the window, and presentation changes: plugged in
        // again in Windows, Bluetooth untouched.
        let mut rebuild: Vec<u8> = options
            .shared
            .take_reconnects(node)
            .iter()
            .filter_map(|address| presenting.dev_of(address))
            .collect();
        // Joy-Cons whose pair changed through another device (on any node).
        let asked: Vec<u8> = lock_joycons(&options.joycons)
            .take_asks(node)
            .iter()
            .filter_map(|address| presenting.dev_of(address))
            .collect();
        if !asked.is_empty() {
            info!("node {node}: Joy-Con pairing changed for dev {asked:?}; plugging in again");
            rebuild.extend(asked);
        }
        let epoch = options.shared.presentation_epoch();
        let computers_epoch = options.shared.computers().epoch();
        // The other half of a Joy-Con pair coming or going is a new route.
        let look_again = epoch != presentation_epoch || computers_epoch != routes_epoch;
        if look_again {
            routes_epoch = computers_epoch;
            // Shown as they are from now on, or on another PC: may they be?
            let playing = presenting.announced.values().map(|(dev, _)| dev);
            let playing = playing.chain(routing.devices.values().map(|away| &away.announced));
            let stopped: Vec<DevConnected> = playing
                .filter(|dev| !may_play(options, (node, cable), dev, None))
                .cloned()
                .collect();
            for announced in stopped {
                let dev = announced.dev;
                if routing.take(options, dev, 0x16).is_none() {
                    presenting.release(server, options, node, dev);
                    presenting.on_console.remove(&dev);
                    presenting.announced.remove(&dev);
                    requests.forget(dev);
                    latency.remove(&dev);
                    shown_players.lights.remove(&dev);
                    idle.forget(dev);
                    identifying.remove(&dev);
                }
                options.shared.model().device_disconnected(node, dev);
                waiting.insert(dev, (announced, now));
            }
            for (dev, target) in routing.moves(&presenting, options, node) {
                // Out of where it plays now…
                let reason = routing.reason_to_leave(options, dev);
                let announced = if let Some(away) = routing.take(options, dev, reason) {
                    away.announced
                } else if let Some((announced, _)) = presenting.announced.get(&dev).cloned() {
                    let lender = options.shared.lent_by(&address(&announced.address));
                    if lender == Some(options.shared.computers().own_id()) {
                        presenting.lend(server, options, node, dev);
                    } else {
                        presenting.release(server, options, node, dev);
                    }
                    // Moved, not away: its slot on a console is free.
                    presenting.on_console.remove(&dev);
                    presenting.announced.remove(&dev);
                    requests.forget(dev);
                    latency.remove(&dev);
                    shown_players.lights.remove(&dev);
                    idle.forget(dev);
                    identifying.remove(&dev);
                    announced
                } else {
                    continue;
                };
                // …and into where it plays from now on.
                if target != Target::Here {
                    routing.place(options, node, &announced, target, &outputs);
                    continue;
                }
                info!("node {node} dev {dev}: plays here now");
                players_epoch = None;
                let choices = choices_for(options, &announced);
                if !presenting.carry_on(server, options, node, &announced, &outputs, &choices)
                    && !presenting.present(server, options, node, &announced, &outputs, choices)
                {
                    if !presenting.devices.contains_key(&dev) {
                        options.shared.model().device_disconnected(node, dev);
                    }
                    continue;
                }
                if let (true, Some((_, converter))) =
                    (can_get_reports, presenting.devices.get(&dev))
                {
                    for asked in reports_to_read(&announced, converter, options) {
                        let _ = outputs.send(requests.ask(asked, Instant::now()));
                    }
                }
            }
        }
        if look_again {
            presentation_epoch = epoch;
            let changed = presenting.changed(options);
            if !changed.is_empty() {
                info!("node {node}: presentation changed for dev {changed:?}; plugging in again");
            }
            rebuild.extend(changed);
        }
        if !rebuild.is_empty() {
            for dev in &rebuild {
                requests.forget(*dev);
                latency.remove(dev);
                shown_players.lights.remove(dev); // a fresh device: show it again
            }
            players_epoch = None;
            for dev in presenting.rebuild(server, options, node, &rebuild, &outputs) {
                if let (Some((announced, _)), Some((_, converter))) =
                    (presenting.announced.get(&dev), presenting.devices.get(&dev))
                {
                    if can_get_reports {
                        for asked in reports_to_read(announced, converter, options) {
                            let _ = outputs.send(requests.ask(asked, Instant::now()));
                        }
                    }
                }
            }
        }
        // Identify from the window: rumble, then stop and show the player
        // number on the lights again.
        for address in options.shared.take_identify(node) {
            let Some(dev) = presenting.dev_of(&address) else {
                continue;
            };
            if let Some((_, converter)) = presenting.devices.get_mut(&dev) {
                if converter.identify(true, dev, &outputs) {
                    identifying.insert(dev, now + IDENTIFY_FOR);
                }
            }
        }
        let finished: Vec<u8> = identifying
            .iter()
            .filter(|(_, until)| **until <= now)
            .map(|(dev, _)| *dev)
            .collect();
        for dev in finished {
            identifying.remove(&dev);
            if let Some((_, converter)) = presenting.devices.get_mut(&dev) {
                converter.identify(false, dev, &outputs);
            }
            shown_players.lights.remove(&dev);
            players_epoch = None;
        }
        let epoch = options.shared.players_epoch();
        if players_epoch != Some(epoch) || shown_players.given_changed(&presenting) {
            players_epoch = Some(epoch);
            show_players(node, &mut presenting, &mut shown_players, &options.shared);
        }
        // Clusters: a Wi-Fi node whose home server is connected goes there.
        if wifi && !computer && now >= next_ping && options.shared.node_goes_home(node) {
            info!("node {node}: going to its home server; closing its Wi-Fi link");
            break Ok(());
        }
        if now >= next_ping {
            options.shared.identity_tick(now);
            options.shared.consoles_tick(now);
            options.shared.name_software_node(node);
            cookie = cookie.wrapping_add(1);
            let _ = outputs.send(Message::Ping { cookie });
            next_ping = now + PING_INTERVAL;
            disconnect_idle(node, &presenting, &mut idle, &outputs, &options.shared, now);
            for (dev, since) in waiting.values() {
                let held_for = Some(now.duration_since(*since));
                if may_play(options, (node, cable), dev, held_for) {
                    allowed.push(dev.clone());
                }
            }
            for dev in &allowed {
                waiting.remove(&dev.dev);
            }
        }
        if options.stats && now >= next_stats {
            for (dev, stats) in &mut latency {
                show_summary(node, *dev, "Bluetooth to service", stats.tunnel.take());
                show_summary(node, *dev, "Bluetooth to USB/IP", stats.delivered.take());
            }
            if let Some(rtt) = lock_sync(&sync).best_round_trip() {
                info!("node {node}: clock estimate within ±{} us", rtt / 2);
            }
            next_stats = now + STATS_INTERVAL;
        }
        for asked in requests.expired(now) {
            warn!(
                "node {node} dev {}: no answer to GET_REPORT type {} ID {}",
                asked.dev, asked.report_type, asked.report_id
            );
            if let Some((_, converter)) = presenting.devices.get_mut(&asked.dev) {
                converter.report_reply(
                    asked.report_type,
                    asked.report_id,
                    ReplyStatus::TimedOut,
                    &[],
                );
            }
        }
        for (_, converter) in presenting.devices.values_mut() {
            if converter.wake_at().is_some_and(|at| at <= now) {
                converter.tick(now);
            }
        }
        let wake = presenting
            .devices
            .values()
            .filter_map(|(_, c)| c.wake_at())
            .min();
        // The stats deadline counts only when stats are on: otherwise it
        // stays in the past and the read would never wait (or read) again.
        let mut wait = next_ping.min(now + READ_WAIT);
        if options.stats {
            wait = wait.min(next_stats);
        }
        if let Some(until) = identifying.values().min() {
            wait = wait.min((*until).max(now));
        }
        // Switch 2 controllers just paired store their node.
        remembering.retain(|dev, (held, pairing)| match pairing.pump(now) {
            Ok(report) => {
                if let Some(report) = report {
                    let _ = outputs.send(Message::OutputReport {
                        dev: *dev,
                        report_type: 2,
                        report,
                    });
                }
                wait = wait.min(pairing.wake_at().max(now));
                true
            }
            Err(outcome) => {
                options
                    .shared
                    .switch2_host_ended(node, &held.address, outcome);
                allowed.push(held.clone());
                wait = now;
                false
            }
        });
        quick.follow(options, &presenting, now);
        if let Some(due) = quick.watch.due_at() {
            wait = wait.min(due.max(now));
        }
        let wake = match (wake, update.as_ref().and_then(Updater::wake_at)) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let wait = wake.map_or(wait, |at| wait.min(at.max(now)));
        // What input left for the model, as soon as it's free.
        let wait = if later.any() {
            settle(options, node, &mut later, false);
            wait.min(now + Duration::from_millis(10))
        } else {
            wait
        };
        repeats.only(|dev| presenting.devices.contains_key(&dev));
        let wait = repeats.next_at().map_or(wait, |at| wait.min(at.max(now)));
        let mut again = false;
        let (timestamp, message) = if let Some(dev) = allowed.pop() {
            (0, Ok(Message::DevConnected(dev)))
        } else if let Some((dev, report, timestamp)) = repeats.due(now) {
            again = true;
            (timestamp, Ok(Message::InputReport { dev, report }))
        } else {
            let frame = match reader.next(wait) {
                Ok(Some(frame)) => frame,
                Ok(None) => continue,
                Err(e) => break Err(e.into()),
            };
            last_frame = Instant::now();
            later.frame(last_frame);
            let message = Message::decode(frame.kind, &frame.payload);
            (frame.timestamp, message)
        };
        let received = host_us();
        // Only input waits for the model; anything else finds it up to date.
        settle(
            options,
            node,
            &mut later,
            !matches!(message, Ok(Message::InputReport { .. })),
        );
        if let (Ok(message), Some(updater)) = (&message, update.as_mut()) {
            let actions = updater.on_message(message, Instant::now());
            apply_update(node, &mut update, actions, &outputs, &options.shared);
        }
        if let Ok(Message::InputReport { dev, report }) = &message {
            let ended = remembering
                .get_mut(dev)
                .and_then(|(_, pairing)| pairing.input(report, Instant::now()));
            if let Some(outcome) = ended {
                if let Some((held, _)) = remembering.remove(dev) {
                    options
                        .shared
                        .switch2_host_ended(node, &held.address, outcome);
                    allowed.push(held);
                }
                continue;
            }
        }
        // Pairing, bonds and node settings (protocol/tunnel.md §12-13); not
        // for a main computer.
        let message = match message.map(|m| {
            if computer {
                Some(m)
            } else {
                options.shared.radio_message(node, m)
            }
        }) {
            Ok(Some(message)) => Ok(message),
            Ok(None) => continue,
            Err(e) => Err(e),
        };
        match message {
            // Sharing between computers (clusters): answered on this link.
            Ok(message @ Message::Cluster { .. }) if computer => {
                for reply in options.shared.computers().cluster_in(node, false, &message) {
                    let _ = outputs.send(reply);
                }
            }
            Ok(message @ Message::Share { .. }) if computer => {
                for reply in options.shared.computers().share_in(node, false, &message) {
                    let _ = outputs.send(reply);
                }
            }
            Ok(Message::Hello(hello)) => {
                let event = options.shared.model().node_hello(
                    node,
                    hello.firmware,
                    hello.protocol_version,
                    hello.max_devices,
                );
                if let Some(port) = reader
                    .input_port()
                    .filter(|_| hello.firmware >= INPUT_FIRMWARE)
                {
                    let _ = outputs.send(Message::InputOffer { port });
                }
                info!(
                    "node {node}: firmware {}.{}.{}, protocol {}",
                    hello.firmware[0], hello.firmware[1], hello.firmware[2], hello.protocol_version
                );
                match event {
                    Some(UpdateEvent::Confirming) => {
                        info!(
                            "node {node}: back on the new firmware; waiting for it to confirm it"
                        );
                    }
                    Some(UpdateEvent::Done) => info!("node {node}: firmware update done"),
                    Some(UpdateEvent::RolledBack(why)) => {
                        warn!("node {node}: firmware update failed: {why}");
                    }
                    None => {}
                }
                can_get_reports = ReportRequests::supported_by(hello.firmware);
                if !can_get_reports {
                    warn!("node {node}: firmware before 0.5 can't read reports; update it");
                }
                node_firmware = hello.firmware;
                can_net_setup =
                    !wifi && !reader.is_program() && hello.firmware >= NET_SETUP_FIRMWARE;
                next_net_setup = Instant::now();
                if !computer && !reader.is_program() && hello.firmware > LAST_OPEN_SETUP_FIRMWARE {
                    let _ = outputs.send(Message::SetupNetworkGet);
                }
                if !computer {
                    options.shared.radio_hello(node, hello.firmware);
                }
            }
            Ok(Message::NetSetupDone { status }) => {
                if status == 0 {
                    info!("node {node}: Wi-Fi link set up");
                    if let (Some(keys), Some(target)) = (&options.keys, net_setup_target) {
                        if let Err(e) = keys.remember_set_up(node, target) {
                            warn!("node {node}: can't note its Wi-Fi setup: {e}");
                        }
                    }
                } else {
                    info!("node {node}: Wi-Fi link setup refused (status {status})");
                }
            }
            Ok(Message::Slots { link_slot, slots }) => {
                debug!(
                    "node {node}: key slots {} (this link on {})",
                    slot_summary(&slots[..]),
                    if link_slot == SLOT_USB {
                        "USB".to_owned()
                    } else {
                        format!("slot {link_slot}")
                    }
                );
                // Clusters: the node's slots follow the cluster's.
                for change in options.shared.computers().node_slots(node, &slots) {
                    let _ = outputs.send(change);
                }
            }
            Ok(Message::SlotResult {
                slot,
                status,
                counter,
            }) => info!(
                "node {node}: key slot {slot}: {} (status {status}, change {counter})",
                slot_status_text(status)
            ),
            Ok(Message::WifiSetupDone { status }) => match status {
                0 => info!("node {node}: Wi-Fi network stored; joining"),
                _ => info!("node {node}: Wi-Fi network refused (status {status})"),
            },
            Ok(Message::WifiChangeState { id, state, why }) if !computer => {
                let said = Said { id, state, why };
                if options.shared.model().node_wifi_change(node, said) {
                    let said = said.json();
                    let why = said["why"].as_str().unwrap_or_default();
                    match state {
                        0 => warn!("node {node}: refused a new Wi-Fi network: {why}"),
                        1 => info!("node {node}: trying a new Wi-Fi network"),
                        2 => info!("node {node}: the new Wi-Fi network works; kept"),
                        3 => warn!("node {node}: back on its old Wi-Fi network: {why}"),
                        _ => info!("node {node}: new Wi-Fi network stored; joining"),
                    }
                }
            }
            Ok(Message::BluetoothState { enabled }) => {
                info!(
                    "node {node}: Bluetooth {}",
                    if enabled { "on" } else { "off" }
                );
                if let Some(set) = options.shared.bluetooth_state(node, enabled) {
                    info!(
                        "node {node}: turning its Bluetooth {} as the owner asked",
                        if enabled { "off" } else { "on" }
                    );
                    let _ = outputs.send(set);
                }
                // A radio that's off holds no links: end them here, as if
                // each had reported DEV_DISCONNECTED (a node may not, and a
                // device left "connected" is never chosen a room again).
                if !enabled {
                    remembering.clear();
                    waiting.clear();
                    allowed.clear();
                    let mut held: Vec<u8> = presenting
                        .devices
                        .keys()
                        .chain(routing.devices.keys())
                        .copied()
                        .collect();
                    held.sort_unstable();
                    held.dedup();
                    for dev in held {
                        // 0x16: ended by this side.
                        let reason = 0x16;
                        info!("node {node} dev {dev}: its Bluetooth is off; disconnected");
                        routing.note_right(options, dev, None);
                        if routing.take(options, dev, reason).is_some() {
                            options.shared.model().device_disconnected(node, dev);
                            continue;
                        }
                        presenting.disconnected(server, options, node, dev, reason);
                        options.shared.model().device_disconnected(node, dev);
                        shown_players.lights.remove(&dev);
                        latency.remove(&dev);
                        requests.forget(dev);
                        idle.forget(dev);
                        identifying.remove(&dev);
                    }
                }
            }
            Ok(Message::WifiStatus(status)) => {
                debug!(
                    "node {node}: Wi-Fi status {}, link {}",
                    status.link_status, status.net
                );
                options.shared.model().node_wifi(node, status);
            }
            Ok(Message::SetupNetwork { ssid, password }) if !computer => {
                if let Some(keys) = &options.keys {
                    if let Err(e) = keys.keep_setup_network(node, &ssid, &password) {
                        warn!("node {node}: can't keep its phone set-up password: {e}");
                    }
                }
            }
            Ok(Message::WifiScanResult { status, networks }) => {
                let found = options.shared.model().node_scan_result(
                    node,
                    status,
                    networks,
                    SystemTime::now(),
                );
                if status == 0 {
                    info!("node {node}: Wi-Fi scan found {found} network(s)");
                } else {
                    info!("node {node}: Wi-Fi scan failed (status {status})");
                }
            }
            Ok(Message::DevConnected(dev)) => {
                let dev = profile::playstation::with_ids(dev);
                // Its lights are shown its player number once it's in.
                shown_players.lights.remove(&dev.dev);
                idle.forget(dev.dev);
                identifying.remove(&dev.dev);
                remembering.remove(&dev.dev);
                players_epoch = None;
                presenting.release(server, options, node, dev.dev); // announced again
                presenting.announced.remove(&dev.dev);
                presenting.waking.remove(&dev.dev);
                presenting.touching.remove(&dev.dev);
                routing.take(options, dev.dev, 0x08);
                waiting.remove(&dev.dev);
                if !computer && profile::switch::gen2::is_gen2(&dev) {
                    if !options.shared.switch2_known(&dev.address) {
                        options.shared.switch2_refused(node, &dev.address);
                        let _ = outputs.send(Message::DevDrop {
                            address: dev.address,
                        });
                        continue;
                    }
                    options.shared.switch2_taken(&dev.address);
                    let now = Instant::now();
                    if let Some(pairing) =
                        options.shared.switch2_host_pairing(node, &dev.address, now)
                    {
                        // Presented once that ended, one way or the other.
                        remembering.insert(dev.dev, (dev, pairing));
                        continue;
                    }
                }
                if !computer && options.shared.wished_elsewhere(node, &dev.address) {
                    let _ = outputs.send(Message::DevDrop {
                        address: dev.address,
                    });
                    continue;
                }
                if !may_play(options, (node, cable), &dev, None) {
                    debug!("node {node} dev {}: not known; held", dev.dev);
                    waiting.insert(dev.dev, (dev, Instant::now()));
                    continue;
                }
                lock_joycons(&options.joycons).connected(dev.address);
                requests.forget(dev.dev);
                if !computer {
                    options.shared.bond_name(dev.address, &dev.name);
                    options.shared.room_connected(node, dev.address);
                }
                options.shared.bluetooth_drop_back(&dev.address);
                let choices = choices_for(options, &dev);
                let right = (profile::joycon_role(&dev, &choices) == Some(Role::Right))
                    .then_some(dev.address);
                routing.note_right(options, dev.dev, right);
                let target = target_for(options, node, &dev, &choices);
                if target != Target::Here {
                    // Kept here for its grace period: it plays elsewhere now.
                    // Lent, it stays kept until it's back.
                    let lent = options.shared.lent_by(&address(&dev.address)).is_some();
                    let parked = (!lent)
                        .then(|| lock_grace(&options.grace).take(&dev.address))
                        .flatten();
                    if let Some(parked) = parked {
                        options
                            .shared
                            .model()
                            .device_parked(&address(&dev.address), false);
                        remove_device(server, attach, &parked.node, parked.dev, &parked.device.0);
                    }
                    routing.place(options, node, &dev, target, &outputs);
                    continue;
                }
                if presenting.carry_on(server, options, node, &dev, &outputs, &choices) {
                    if let (true, Some((_, converter))) =
                        (can_get_reports, presenting.devices.get(&dev.dev))
                    {
                        for asked in reports_to_read(&dev, converter, options) {
                            let _ = outputs.send(requests.ask(asked, Instant::now()));
                        }
                    }
                    continue;
                }
                if !presenting.present(server, options, node, &dev, &outputs, choices) {
                    continue;
                }
                let Some((_, converter)) = presenting.devices.get(&dev.dev) else {
                    continue;
                };
                let wanted = reports_to_read(&dev, converter, options);
                if can_get_reports {
                    for asked in wanted {
                        let _ = outputs.send(requests.ask(asked, Instant::now()));
                    }
                } else if !wanted.is_empty() {
                    warn!("node {node} dev {}: can't read its reports", dev.dev);
                }
            }
            Ok(Message::DevDisconnected { dev, reason }) => {
                allowed.retain(|d| d.dev != dev);
                if let Some((held, pairing)) = remembering.remove(&dev) {
                    warn!(
                        "node {node} dev {dev}: {} went (reason 0x{reason:02x}) before it \
                         remembered the nodes (at 15/{:02x}); it does when it's back",
                        address(&held.address),
                        pairing.at()
                    );
                    options.shared.switch2_host_left(&held.address);
                    continue;
                }
                if waiting.remove(&dev).is_some() {
                    info!("node {node} dev {dev}: disconnected while held (reason 0x{reason:02x})");
                    continue;
                }
                let name = options.shared.name_at(node, dev);
                info!("node {node} dev {dev}: {name}disconnected (reason 0x{reason:02x})");
                routing.note_right(options, dev, None);
                if routing.take(options, dev, reason).is_some() {
                    options.shared.model().device_disconnected(node, dev);
                    continue;
                }
                presenting.disconnected(server, options, node, dev, reason);
                options.shared.model().device_disconnected(node, dev);
                shown_players.lights.remove(&dev);
                latency.remove(&dev);
                requests.forget(dev);
                idle.forget(dev);
                identifying.remove(&dev);
            }
            Ok(Message::InputReport { dev, report }) if routing.devices.contains_key(&dev) => {
                routing.forward(options, dev, Message::InputReport { dev, report });
                // Its delay from the node to here, though it plays elsewhere.
                let tunnel = lock_sync(&sync)
                    .to_host(timestamp)
                    .map(|at| i64::try_from(received).unwrap_or(i64::MAX) - at);
                later.report(dev, Instant::now(), tunnel, None, None);
            }
            Ok(Message::ConsoleStatus {
                attached,
                asleep,
                asked,
            }) if !computer => {
                debug!("node {node}: console: attached {attached}, asleep {asleep}, asked for {asked:#x}");
                let console = console.get_or_insert_with(|| {
                    let consoles = options.shared.consoles();
                    // Also of a node whose firmware has only the usual ones.
                    let shows = options.shared.config().console_options(node);
                    consoles.set_colours(node, shows.rgb());
                    consoles.set_mouse(node, node_firmware >= MOUSE_FIRMWARE);
                    consoles.connect(node, outputs.clone(), reader.road())
                });
                console.is_on(attached && !asleep);
                console.asks_for(asked != 0);
            }
            Ok(Message::ConsoleOutput(wants)) => {
                if let Some(console) = &console {
                    console.wants(wants);
                }
            }
            Ok(Message::ConsoleInputAck {
                number,
                shown,
                shown_at,
            }) => {
                if let Some(console) = &console {
                    console.acked(number, shown, lock_sync(&sync).to_host(shown_at));
                }
            }
            Ok(Message::InputReport { dev, report }) => match presenting.devices.get_mut(&dev) {
                Some((handle, converter)) => {
                    let announced = presenting.announced.get(&dev);
                    let cell = converter
                        .shared_tuning()
                        .or_else(|| announced.map(|(_, choices)| choices.tuning.clone()))
                        .unwrap_or_default();
                    let mut tuning = cell.get();
                    if !again {
                        repeats.keep(dev, &cell, &report, timestamp);
                    }
                    if converter.touchpad().is_some() {
                        let at = announced.and_then(|(_, choices)| choices.console.as_deref());
                        let mouse = at.is_some_and(|at| options.shared.consoles().has_mouse(at));
                        tuning.touch = tuning.touch.settle(at.map(|_| tuning.console), mouse);
                    }
                    let mut touch = touchpad::Effects::default();
                    let mut controls = None;
                    let pressed = quick.watch.raw(dev, &report);
                    let testing = testers.device(options, presenting.announced.get(&dev));
                    if let Some((address, announced)) = &testing {
                        testers.keys(options, address, announced, &report);
                    }
                    // A Test page is told where the sticks are without it.
                    let dead_zone = tuning.deadzone;
                    if testing.is_some() {
                        tuning.deadzone = 0;
                    }
                    if let Some((endpoint, mut report)) = converter.input(report, tuning) {
                        if let Some((address, _)) = &testing {
                            if let Some(sticks) = converter.sticks(&report) {
                                options.shared.test_sticks(address, sticks);
                            }
                            tuning.deadzone = dead_zone;
                            converter.dead_zone(&mut report, dead_zone);
                        }
                        // As pressed: quick switches and idle go by those.
                        controls = converter.controls(&report);
                        tuning.buttons = converter.buttons_now(&report, &tuning, &cell);
                        converter.remap(&mut report, &tuning);
                        if let Some(pad) = converter.touchpad() {
                            let own = !converter.presents_xbox360();
                            let reader = presenting.touching.entry(dev).or_default();
                            touch = reader.read(pad, &tuning.touch, own, timestamp);
                            if !touch.leaves_controls() {
                                if let Some(mut state) = State::parse(&report) {
                                    touch.apply(&mut state);
                                    report = state.report().to_vec();
                                }
                            }
                        }
                        if let Some((address, announced)) = &testing {
                            let (motion, touches) = test_data::of_report(announced, &report);
                            // What a console is told, for one playing there.
                            let motion = motion
                                .or_else(|| converter.motion().as_ref().map(test_data::of_pad));
                            if motion.is_some() || touches.is_some() {
                                let right = converter
                                    .right_motion()
                                    .and_then(|full| test_data::of_switch(&full));
                                options.shared.test_motion(address, motion, right, touches);
                            }
                        }
                        if announced.is_some_and(|(_, choices)| choices.console.is_some()) {
                            // Nothing here is plugged in to send it to.
                        } else {
                            if converter.presents_xbox360() {
                                blueteeth::xbox360::without_share(&mut report);
                            }
                            if let Err(e) = handle.send_input(endpoint, report) {
                                error!("node {node} dev {dev}: {e}");
                            }
                        }
                    }
                    let pressed = pressed.or_else(|| {
                        let mut held = controls.as_ref().map(pad_held)?;
                        held.extend(touch.swipe.map(|way| Button::Swipe(way.name())));
                        Some(held)
                    });
                    if let Some(held) = pressed {
                        quick.held(options, dev, &held, last_frame);
                    }
                    let delivered = host_us();
                    // A turbo press or a macro's comes from no report.
                    let arrived = (!again)
                        .then(|| lock_sync(&sync).to_host(timestamp))
                        .flatten();
                    let tunnel = arrived.map(|at| i64::try_from(received).unwrap_or(i64::MAX) - at);
                    if let (Some(arrived), Some(tunnel)) = (arrived, tunnel) {
                        let stats = latency.entry(dev).or_default();
                        stats.tunnel.add(tunnel);
                        stats
                            .delivered
                            .add(i64::try_from(delivered).unwrap_or(i64::MAX) - arrived);
                    }
                    let battery = converter.battery();
                    let now = Instant::now();
                    let controls = controls.map(|controls| {
                        let activity = idle
                            .activity
                            .entry(dev)
                            .or_insert_with(|| Activity::new(now));
                        let changed = activity.input(&controls, now);
                        if touch.touched {
                            activity.used(now);
                        }
                        let mut held = converter.remapped(&controls, &tuning);
                        touch.apply(&mut held);
                        (held, changed || touch.touched)
                    });
                    let faces = converter.console_faces(&tuning);
                    let serial = presenting
                        .announced
                        .get(&dev)
                        .and_then(|(_, choices)| choices.console.clone());
                    if let (Some(moved), None) = (touch.mouse, &serial) {
                        if let Some((device, _)) = presenting.announced.get(&dev) {
                            let plug = || plug_mouse(server, &options.attach);
                            let owner = address(&device.address);
                            options.attach.mouse.moved(&owner, moved, now, plug);
                        }
                    }
                    if let (Some(serial), Some((held, _))) = (serial, &controls) {
                        let moved = touch.mouse.unwrap_or_default();
                        let mut pad = PadState {
                            motion: converter.motion(),
                            ..pad_state(held, faces)
                        };
                        pad.buttons |= mouse_buttons(moved.buttons);
                        presenting.hold_on_console(
                            &options.shared,
                            dev,
                            &serial,
                            pad,
                            moved,
                            arrived,
                        );
                    }
                    let buttons = controls.as_ref().map(|(held, _)| held.buttons);
                    if buttons.is_some_and(|held| presenting.wakes_console(dev, held, now)) {
                        if let Some((announced, choices)) = presenting.announced.get(&dev) {
                            let owner = routing_owner(options, announced, choices);
                            let set_to = options.shared.config().device(&address(&owner)).computer;
                            options.shared.wake_pressed(&set_to);
                        }
                    }
                    // After the report went to the PC, and never waiting for
                    // the window's state to be built.
                    later.report(dev, now, tunnel, battery, controls);
                    settle(options, node, &mut later, false);
                }
                None => debug!("node {node}: report for unknown dev {dev}"),
            },
            Ok(Message::ReportReply {
                dev,
                request,
                status,
                report_type,
                report,
            }) if routing.devices.contains_key(&dev) => {
                let reply = Message::ReportReply {
                    dev,
                    request,
                    status,
                    report_type,
                    report,
                };
                routing.forward(options, dev, reply);
            }
            Ok(Message::ReportReply {
                dev,
                request,
                status,
                report_type,
                report,
            }) => {
                let Some(asked) = requests.answer(dev, request) else {
                    debug!("node {node} dev {dev}: late or unknown REPORT_REPLY {request}");
                    continue;
                };
                if options.read_reports {
                    info!(
                        "node {node} dev {dev}: report type {report_type} ID {}: {status:?} {}",
                        asked.report_id,
                        hex(&report)
                    );
                }
                if let Some((_, converter)) = presenting.devices.get_mut(&dev) {
                    converter.report_reply(asked.report_type, asked.report_id, status, &report);
                }
            }
            Ok(Message::Pong { cookie, .. }) => {
                let mut sync = lock_sync(&sync);
                sync.pong_received(cookie, timestamp, received);
                // The session runs: a node whose entry was removed meanwhile
                // (or shows offline) is shown online again, with its link.
                let link = if computer {
                    Link::Computer
                } else if wifi {
                    Link::Wifi
                } else {
                    Link::Usb
                };
                let mut model = options.shared.model();
                if model.node_alive(node, link) {
                    warn!("node {node}: its entry was missing or offline while its session runs; put right");
                }
                if let Some(rtt) = sync.best_round_trip() {
                    model.node_round_trip(node, rtt);
                }
                if let Some(rtt) = sync.last_round_trip() {
                    model.node_check(node, Instant::now(), rtt);
                }
            }
            Ok(Message::Log { level, text }) => match level {
                1 => error!("node {node}: {text}"),
                2 => warn!("node {node}: {text}"),
                3 => info!("node {node}: {text}"),
                _ => debug!("node {node}: {text}"),
            },
            Ok(Message::Error {
                code,
                frame_type,
                frame_seq,
            }) => {
                warn!(
                    "node {node}: refused our frame type 0x{frame_type:02x} seq {frame_seq} (error {code})"
                );
                if frame_type == kind::BLUETOOTH_SET {
                    options.shared.model().node_bluetooth_refused(node);
                }
                if (kind::SCAN_START..=kind::BOND_PUSHED).contains(&frame_type)
                    || frame_type == kind::NODE_SETTINGS
                    || Shared::is_identity_frame(frame_type)
                    || (kind::ARBITRATION..=kind::HANDOFF).contains(&frame_type)
                {
                    options.shared.radio_refused(node, frame_type);
                }
            }
            Ok(Message::DevDropped { address, status }) => {
                options.shared.dev_dropped(node, &address, status);
                let routed = routing
                    .devices
                    .iter()
                    .find(|(_, away)| away.announced.address == address)
                    .map(|(dev, _)| *dev);
                if let Some(dev) = routed {
                    routing.forward(options, dev, Message::DevDropped { address, status });
                }
            }
            Ok(Message::CaptureStep {
                ago_ms,
                lost,
                kind,
                bytes,
            }) => options
                .shared
                .capture_step(node, ago_ms, lost, kind, &bytes),
            Ok(Message::Switch2Heard { call, rssi }) => {
                options.shared.switch2_heard(node, call, rssi);
            }
            Ok(Message::Switch2WakeDone { status }) => {
                options.shared.switch2_wake_done(node, status);
            }
            Ok(Message::RadioStats(stats)) => {
                options
                    .shared
                    .model()
                    .radio_stats(node, stats, Instant::now());
            }
            Ok(Message::LinkQuality { dev, rssi }) => {
                routing.forward(options, dev, Message::LinkQuality { dev, rssi });
                options.shared.model().link_quality(
                    node,
                    dev,
                    Message::link_quality_dbm(rssi),
                    Instant::now(),
                );
            }
            Ok(
                Message::UpdateReady { .. }
                | Message::UpdateAck { .. }
                | Message::UpdateDone { .. },
            ) => {} // handled above, while an update runs
            // Either way (§4.3): a main computer checks its link's round
            // trip with it (protocol/tunnel.md §19).
            Ok(Message::Ping { cookie }) => {
                let _ = outputs.send(Message::Pong {
                    cookie,
                    ping_time: timestamp,
                });
            }
            Ok(other) => debug!("node {node}: ignoring {other:?}"),
            Err(e) => {
                options.shared.model().node_dropped(node);
                warn!("node {node}: bad message: {e}");
            }
        }
    };

    presenting.release_all(server, options, node, wifi && result.is_err());
    presenting.leave_consoles(options.shared.grace_period());
    routing.release_all(options);
    result
}

/// Whether `serial` is listed in `BLUETEETH_WIFI_ONLY` (comma-separated): a
/// troubleshooting switch that leaves the node's USB link closed, so it
/// can be reached over Wi-Fi (console `link wifi`) with its console still
/// open on USB.
fn wifi_only(serial: &str) -> bool {
    std::env::var("BLUETEETH_WIFI_ONLY")
        .is_ok_and(|list| list.split(',').any(|s| s.trim() == serial))
}

/// Serial ports to try as nodes (ESP32 boards behind a USB-serial chip,
/// docs/esp32.md): every port on such a chip ([`link::node_serial_ports`]),
/// or the comma-separated list in `BLUETEETH_SERIAL_NODES` (`COM9`), or none
/// if that's `off`. Whether each was found by itself: one that didn't
/// answer as a node then waits its turn (the window's `SerialPorts`).
fn serial_node_ports(shared: &Shared) -> Vec<(String, bool)> {
    // Listed before the lock is taken: a driver can be slow to answer.
    let listed = link::node_serial_ports();
    shared.serial_ports().set_listed(listed.clone());
    match std::env::var("BLUETEETH_SERIAL_NODES") {
        Ok(list) if list.trim().eq_ignore_ascii_case("off") => Vec::new(),
        Ok(list) if !list.trim().is_empty() => list
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| (p.to_owned(), false))
            .collect(),
        _ => listed.into_iter().map(|port| (port, true)).collect(),
    }
}

/// Starts a thread for each serial node not already running. Its name is
/// the USB-serial chip's serial number, or the port if that's unknown.
fn start_serial_nodes(server: &Server, options: &Options, active: &ActiveNodes) {
    for (port, found) in serial_node_ports(&options.shared) {
        // Not while the Firmware page flashes it, nor before its turn.
        if !options
            .shared
            .serial_ports()
            .may_probe(&port, found, Instant::now())
        {
            continue;
        }
        // The port is held while it's probed, so it's opened once at a time.
        let port_key = format!("port:{port}");
        let Some(port_stop) = claim(active, &port_key, Link::Usb) else {
            continue;
        };
        let (server, options, active) = (server.clone(), options.clone(), active.clone());
        thread::spawn(move || {
            let probe = run_serial_port(&port, &server, &options, &active);
            if found {
                options
                    .shared
                    .serial_ports()
                    .probed(&port, probe, Instant::now());
            }
            release_node(&active, &port_key, &port_stop);
        });
    }
}

/// How long a serial node has, after the fence, to say its serial number.
const SERIAL_NUMBER_WAIT: Duration = Duration::from_millis(1500);

/// One serial port: opened, fenced, asked who it is, then run as that node.
/// Shown only once it answers, so a board running something else never
/// flickers in the window. What answered.
fn run_serial_port(port: &str, server: &Server, options: &Options, active: &ActiveNodes) -> Probe {
    let (mut reader, mut writer) = match link::open_serial(port) {
        Ok(pair) => pair,
        Err(e) => {
            debug!("serial port {port}: {e}");
            return Probe::Busy;
        }
    };
    if let Err(e) = link::fence(&mut reader, &mut writer) {
        debug!("serial port {port}: {e}");
        return Probe::Silent;
    }
    // The node's serial number from its NODE_BOARD (firmware 0.11.26); before
    // that, the USB-serial chip's, or the port's name. Only characters the
    // window's addresses for a node can hold (a port is /dev/ttyUSB0 on Linux).
    let serial: String = serial_number_from_board(&mut reader)
        .or_else(|| link::serial_port_number(port))
        .unwrap_or_else(|| port.to_owned())
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(32)
        .collect();
    if computers::is_computer_id(&serial) {
        warn_once(&format!(
            "serial port {port} gives the computer id {serial}; ignored"
        ));
        return Probe::Node;
    }
    // On a serial port now: its Wi-Fi link, if any, is closed (claim) and
    // the next scan takes it.
    let Some(stop) = claim(active, &serial, Link::Usb) else {
        return Probe::Node;
    };
    // Again from the start: run_fenced wants the node's HELLO and device list.
    let result = link::fence(&mut reader, &mut writer)
        .map_err(Box::<dyn Error>::from)
        .and_then(|stats| {
            info!("node {serial}: found on {port}");
            options.shared.model().node_found(&serial, Link::Usb);
            usb_contact(options, &serial);
            options.shared.model().node_via(&serial, "usb", Some(port));
            options.shared.serial_node_on(port, Some(&serial));
            let result = run_fenced(&serial, (reader, writer), stats, server, options, &stop);
            options.shared.serial_node_on(port, None);
            options.shared.model().node_stopped(&serial);
            usb_contact(options, &serial);
            result
        });
    match result {
        Ok(()) => info!("node {serial}: stopped"),
        Err(e) => warn!("node {serial}: stopped: {e}"),
    }
    release_node(active, &serial, &stop);
    Probe::Node
}

/// Reads the frames after a fence until the node's `NODE_BOARD`, and returns
/// the serial number in it, if it has one.
fn serial_number_from_board(reader: &mut LinkReader) -> Option<String> {
    let deadline = Instant::now() + SERIAL_NUMBER_WAIT;
    while let Ok(Some(frame)) = reader.next(deadline) {
        if frame.kind != kind::NODE_BOARD {
            continue;
        }
        return match Message::decode(frame.kind, &frame.payload) {
            Ok(Message::NodeBoard { serial, .. }) => serial,
            _ => None,
        };
    }
    None
}

/// How long an adapter's program has, from its start, to answer the first
/// fence: it answers once its radio is up (loading the adapter's firmware
/// takes a few seconds), or after 5 s without one.
const ADAPTER_START_WAIT: Duration = Duration::from_secs(20);

/// One adapter's runner, as the watcher keeps it.
struct AdapterRunner {
    /// Set to have it end its program and not start it again.
    quit: Arc<AtomicBool>,
    /// Set to have it end its program and start it again at once.
    restart: Arc<AtomicBool>,
    /// The running node's stop flag, while it runs as a node.
    node_stop: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    /// Its thread: finished once it gave up on the program.
    thread: thread::JoinHandle<()>,
}

impl AdapterRunner {
    fn stop_node(&self) {
        if let Ok(stop) = self.node_stop.lock() {
            if let Some(stop) = stop.as_ref() {
                stop.store(true, Ordering::Relaxed);
            }
        }
    }

    fn quit(&self) {
        self.quit.store(true, Ordering::Relaxed);
        self.stop_node();
    }

    fn restart(&self) {
        self.restart.store(true, Ordering::Relaxed);
        self.stop_node();
    }
}

/// Runs this computer's own Bluetooth adapters as nodes
/// (docs/pc-adapter-plan.md): reads the adapters file every few seconds,
/// starts a runner for each new adapter, and ends the runners of adapters
/// that left it or were stopped, so the window's Adapters card needs no
/// restart; and restarts the ones the window asks for.
fn start_adapter_nodes(server: &Server, options: &Options, active: &ActiveNodes) {
    let Some(path) = blueteeth::web::adapters::adapters_path() else {
        return;
    };
    let (server, options, active) = (server.clone(), options.clone(), active.clone());
    let spawned = thread::Builder::new()
        .name("adapters".into())
        .spawn(move || watch_adapters(&path, &server, &options, &active));
    if let Err(e) = spawned {
        warn!("adapters: can't start: {e}");
    }
}

fn watch_adapters(path: &Path, server: &Server, options: &Options, active: &ActiveNodes) {
    use blueteeth::web::adapters::{note_status, take_restarts};
    let mut runners: HashMap<child::Adapter, AdapterRunner> = HashMap::new();
    let mut last_error = String::new();
    while !blueteeth::winservice::stopping() {
        match blueteeth::web::adapters::load(path) {
            Ok(adapters) => {
                last_error.clear();
                for adapter in adapters.iter().filter(|a| a.stopped) {
                    note_status(&adapter.device, "stopped");
                }
                let wanted: Vec<child::Adapter> =
                    adapters.into_iter().filter(|a| !a.stopped).collect();
                runners.retain(|adapter, runner| {
                    let keep = wanted.contains(adapter);
                    if !keep {
                        info!(
                            "adapters: {} left the adapters file or was stopped; ending it",
                            adapter_name(adapter)
                        );
                        runner.quit();
                    }
                    keep
                });
                // Restarts: a runner that gave up is replaced by a new one.
                for device in take_restarts() {
                    let found = runners
                        .iter()
                        .find(|(a, _)| a.device.eq_ignore_ascii_case(&device))
                        .map(|(a, r)| (a.clone(), r.thread.is_finished()));
                    match found {
                        Some((adapter, true)) => {
                            info!("{}: starting it again", adapter_name(&adapter));
                            runners.remove(&adapter);
                        }
                        Some((adapter, false)) => {
                            info!("{}: restarting it", adapter_name(&adapter));
                            if let Some(runner) = runners.get(&adapter) {
                                runner.restart();
                            }
                        }
                        None => {}
                    }
                }
                for adapter in wanted {
                    if runners.contains_key(&adapter) {
                        continue;
                    }
                    match spawn_adapter_runner(&adapter, server, options, active) {
                        Ok(runner) => {
                            runners.insert(adapter, runner);
                        }
                        Err(e) => warn!("adapters: can't start a thread: {e}"),
                    }
                }
            }
            Err(e) => {
                // Keep what runs; say so once per new fault.
                let text = e.to_string();
                if text != last_error {
                    warn!("adapters: {text}; nothing changed");
                    last_error = text;
                }
            }
        }
        let until = Instant::now() + blueteeth::web::adapters::WATCH_EVERY;
        while Instant::now() < until && !blueteeth::winservice::stopping() {
            thread::sleep(Duration::from_millis(250));
        }
    }
}

fn spawn_adapter_runner(
    adapter: &child::Adapter,
    server: &Server,
    options: &Options,
    active: &ActiveNodes,
) -> std::io::Result<AdapterRunner> {
    let name = adapter_name(adapter);
    let quit = Arc::new(AtomicBool::new(false));
    let restart = Arc::new(AtomicBool::new(false));
    let node_stop = Arc::new(Mutex::new(None));
    let flags = AdapterFlags {
        quit: quit.clone(),
        restart: restart.clone(),
        node_stop: node_stop.clone(),
    };
    let (server, options, active, a) = (
        server.clone(),
        options.clone(),
        active.clone(),
        adapter.clone(),
    );
    let thread = thread::Builder::new()
        .name(name.clone())
        .spawn(move || run_adapter(&name, &a, &server, &options, &active, &flags))?;
    Ok(AdapterRunner {
        quit,
        restart,
        node_stop,
        thread,
    })
}

/// An adapter's name in the log: its data folder's name ("adapter-…").
fn adapter_name(adapter: &child::Adapter) -> String {
    adapter.data.file_name().map_or_else(
        || "adapter".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// What the watcher asks of a runner (see [`AdapterRunner`]).
struct AdapterFlags {
    quit: Arc<AtomicBool>,
    restart: Arc<AtomicBool>,
    node_stop: Arc<Mutex<Option<Arc<AtomicBool>>>>,
}

impl AdapterFlags {
    /// Whether the program should end now: quit, or restart.
    fn halt(&self) -> bool {
        self.quit.load(Ordering::Relaxed) || self.restart.load(Ordering::Relaxed)
    }
}

/// The node program's exit code in words (firmware/pc/README.md).
fn adapter_exit_text(code: Option<i32>) -> String {
    match code {
        None => "it was ended".into(),
        Some(0) => "it stopped".into(),
        Some(1) => "it failed".into(),
        Some(2) => "it refused its settings".into(),
        Some(3) => if cfg!(windows) {
            "it couldn't use the adapter (not plugged in, or not on WinUSB)".into()
        } else {
            "it couldn't use the adapter (not plugged in, or no permission to open it)".into()
        },
        Some(4) => "another copy already uses the adapter".into(),
        Some(5) => "its data folder, firmware files or log couldn't be used".into(),
        Some(6) => "the adapter was unplugged".into(),
        Some(7) => "its link to the service closed".into(),
        Some(child::EXIT_CHIP) => {
            "this adapter has another Bluetooth chip than its USB ID stands for (such as a newer version of the same product), and it isn't supported".into()
        }
        Some(code) => format!("exit code {code}"),
    }
}

/// Keeps one adapter's program running until the service stops or it is
/// asked to quit: started again at once after a restart (the service's or
/// the window's), otherwise after a growing wait, and not at all if it
/// refused its arguments (until the window restarts it).
fn run_adapter(
    name: &str,
    adapter: &child::Adapter,
    server: &Server,
    options: &Options,
    active: &ActiveNodes,
    flags: &AdapterFlags,
) {
    use blueteeth::web::adapters::note_status;
    let ended = || blueteeth::winservice::stopping() || flags.quit.load(Ordering::Relaxed);
    let mut backoff = child::Backoff::default();
    while !ended() {
        let began = Instant::now();
        note_status(&adapter.device, "starting");
        let (code, said) = run_adapter_once(name, adapter, server, options, active, flags);
        // Why it ended, in its own words, when it said anything (it does
        // when it can't start: a folder or file it can't use).
        let said = said.lines();
        let reason = said
            .last()
            .map(|l| format!(" (it said: {l})"))
            .unwrap_or_default();
        if code.is_some_and(|c| c != 0 && c != child::EXIT_RESTART) {
            for line in &said {
                info!("{name}: the program said: {line}");
            }
        }
        if flags.quit.load(Ordering::Relaxed) {
            info!("{name}: ended");
            note_status(&adapter.device, "stopped");
            return;
        }
        if flags.restart.swap(false, Ordering::Relaxed) {
            info!("{name}: restarted from the window");
            backoff = child::Backoff::default();
            continue;
        }
        match child::after_exit(code) {
            child::Next::Now => {}
            child::Next::Never(why) => {
                warn!("{name}: not started again: {why}; check the adapters file");
                note_status(
                    &adapter.device,
                    &format!("not started again: {}{reason}", adapter_exit_text(code)),
                );
                return;
            }
            child::Next::Later => {
                let wait = backoff.next(began.elapsed());
                info!(
                    "{name}: ended: {}; again in {} s",
                    adapter_exit_text(code),
                    wait.as_secs()
                );
                note_status(
                    &adapter.device,
                    &format!(
                        "ended: {}{reason}; trying again in {} s",
                        adapter_exit_text(code),
                        wait.as_secs()
                    ),
                );
                let until = Instant::now() + wait;
                while Instant::now() < until && !ended() && !flags.restart.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(250));
                }
                flags.restart.store(false, Ordering::Relaxed);
            }
        }
    }
}

/// One run of an adapter's program: started, fenced, asked who it is, then
/// run as that node, like a node on a serial port. Its exit code.
fn run_adapter_once(
    name: &str,
    adapter: &child::Adapter,
    server: &Server,
    options: &Options,
    active: &ActiveNodes,
    flags: &AdapterFlags,
) -> (Option<i32>, child::Said) {
    use blueteeth::web::adapters::{note_node, note_status};
    let (mut reader, mut writer, mut running) = match child::start(adapter) {
        Ok(started) => started,
        Err(e) => {
            warn_once(&format!("{name}: {e}"));
            note_status(&adapter.device, &format!("can't start the program: {e}"));
            return (None, child::Said::default());
        }
    };
    let said = running.said();
    let deadline = Instant::now() + ADAPTER_START_WAIT;
    while let Err(e) = link::fence(&mut reader, &mut writer) {
        if running.ended().is_some() || Instant::now() >= deadline || flags.halt() {
            info!("{name}: no answer from the program: {e}");
            drop(writer);
            return (running.end(), said);
        }
    }
    let serial: String = serial_number_from_board(&mut reader)
        .unwrap_or_default()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(32)
        .collect();
    if serial.is_empty() || computers::is_computer_id(&serial) {
        warn_once(&format!("{name}: it gave no usable serial number; ignored"));
        drop(writer);
        return (running.end(), said);
    }
    note_node(&adapter.device, &serial);
    let Some(stop) = claim(active, &serial, Link::Usb) else {
        warn_once(&format!(
            "{name}: node {serial} is running already; two adapters may share an address"
        ));
        note_status(&adapter.device, "its node is running already elsewhere");
        drop(writer);
        return (running.end(), said);
    };
    // The watcher ends the node through this when the adapter leaves the
    // file, is stopped or is restarted.
    if let Ok(mut slot) = flags.node_stop.lock() {
        *slot = Some(stop.clone());
    }
    if flags.halt() {
        stop.store(true, Ordering::Relaxed);
    }
    // Again from the start: run_fenced wants the node's HELLO and device list.
    let result = link::fence(&mut reader, &mut writer)
        .map_err(Box::<dyn Error>::from)
        .and_then(|stats| {
            info!("node {serial}: found ({name})");
            note_status(&adapter.device, "running");
            options.shared.model().node_found(&serial, Link::Usb);
            usb_contact(options, &serial);
            options.shared.model().node_via(&serial, "adapter", None);
            // Takes the reader and the writer: the program's input closes
            // when the session ends, which is how it is told to stop.
            let result = run_fenced(&serial, (reader, writer), stats, server, options, &stop);
            options.shared.model().node_stopped(&serial);
            usb_contact(options, &serial);
            result
        });
    match result {
        Ok(()) => info!("node {serial}: stopped"),
        Err(e) => warn!("node {serial}: stopped: {e}"),
    }
    if let Ok(mut slot) = flags.node_stop.lock() {
        *slot = None;
    }
    release_node(active, &serial, &stop);
    (running.end(), said)
}

/// Starts a thread for each node not already running.
fn start_new_nodes(server: &Server, options: &Options, active: &ActiveNodes) {
    let nodes = match link::find_nodes() {
        Ok(nodes) => nodes,
        Err(e) => {
            warn!("can't list USB devices: {e}");
            return;
        }
    };
    for info in nodes {
        let Some(serial) = info.serial_number().map(str::to_owned) else {
            continue;
        };
        if wifi_only(&serial) {
            continue;
        }
        // Computer ids are only ever main computers over the network.
        if computers::is_computer_id(&serial) {
            warn_once(&format!(
                "a USB device gives the computer id {serial} as its serial; ignored"
            ));
            continue;
        }
        let Some(stop) = claim(active, &serial, Link::Usb) else {
            continue;
        };

        let (server, options, active) = (server.clone(), options.clone(), active.clone());
        thread::spawn(move || {
            info!("node {serial}: found");
            options.shared.model().node_found(&serial, Link::Usb);
            usb_contact(&options, &serial);
            let result = link::open(&info)
                .map_err(Box::<dyn Error>::from)
                .and_then(|tunnel| run_node(&serial, tunnel, &server, &options, &stop));
            match result {
                Ok(()) => info!("node {serial}: stopped"),
                Err(e) => warn!("node {serial}: stopped: {e}"),
            }
            options.shared.model().node_stopped(&serial);
            usb_contact(&options, &serial);
            release_node(&active, &serial, &stop);
        });
    }
}

/// Marks a node as running over `link`, giving its stop flag; `None` if
/// it's already running. A node found on USB while on Wi-Fi has its Wi-Fi
/// session stopped, so the next scan opens it on USB (USB wins).
fn claim(active: &ActiveNodes, serial: &str, link: Link) -> Option<Arc<AtomicBool>> {
    let mut running = active.lock().ok()?;
    if let Some(current) = running.get(serial) {
        if link == Link::Usb
            && current.link == Link::Wifi
            && !current.stop.swap(true, Ordering::Relaxed)
        {
            info!("node {serial}: on USB now; closing its Wi-Fi link");
        }
        return None;
    }
    let stop = Arc::new(AtomicBool::new(false));
    running.insert(
        serial.to_owned(),
        ActiveNode {
            link,
            stop: stop.clone(),
        },
    );
    Some(stop)
}

/// A node's thread has finished.
fn release_node(active: &ActiveNodes, serial: &str, stop: &Arc<AtomicBool>) {
    if let Ok(mut running) = active.lock() {
        if running
            .get(serial)
            .is_some_and(|n| Arc::ptr_eq(&n.stop, stop))
        {
            running.remove(serial);
        }
    }
}

/// Notes that node `serial` is connected by USB (or stopped being) now, so
/// that a removal made on another server, older than this, never takes the
/// keys it was set up with (`computers::removal`).
fn usb_contact(options: &Options, serial: &str) {
    if let Some(keys) = &options.keys {
        if let Err(e) = keys.note_usb_contact(serial, blueteeth::share::now_ms()) {
            debug!("node {serial}: can't note its USB contact: {e}");
        }
    }
}

/// Lets the window end a node's session, as a node that goes off does: its
/// stop flag is set, and its thread ends the session. Whether it had one.
fn wire_node_stopper(shared: &Shared, active: &ActiveNodes) {
    let active = active.clone();
    shared.set_node_stopper(Arc::new(move |serial| {
        let running = active.lock().unwrap_or_else(PoisonError::into_inner);
        running.get(serial).is_some_and(|node| {
            node.stop.store(true, Ordering::Relaxed);
            true
        })
    }));
}

/// A node connecting over Wi-Fi, its hello read and key found: let it in
/// unless it's already connected, and run it like a node on USB.
fn run_wifi_node(incoming: Incoming, server: &Server, options: &Options, active: &ActiveNodes) {
    let serial = incoming.serial().to_owned();
    let peer = incoming.peer();
    // A main computer using this one connects as a node with its id.
    let computer = computers::is_computer_id(&serial);
    if computer && !options.shared.computers().is_used_by(&serial) {
        net::warn_refused(
            peer.ip(),
            &format!("computer {serial} at {peer}: not one using this PC; refused"),
        );
        return;
    }
    if !computer && !options.shared.config().settings.network.wifi_nodes {
        net::warn_refused(
            peer.ip(),
            &format!("node {serial}: Wi-Fi nodes are off; refusing its connection from {peer}"),
        );
        return;
    }
    if !computer && options.shared.node_calls(&serial) {
        // It calls the last address until it hears another server's beacon,
        // and listens for one only after 10 s without a link: taken back for
        // a moment each time, it would never leave.
        debug!("node {serial}: another server takes it; not taken back");
        return;
    }
    let link = if computer { Link::Computer } else { Link::Wifi };
    if is_active(active, &serial) {
        net::warn_refused(
            peer.ip(),
            &format!("node {serial}: already connected; refusing its Wi-Fi connection from {peer}"),
        );
        return;
    }
    // Anyone can send a hello with a real node's serial: the connection is
    // only taken as that node, and the node only marked found, once it has
    // answered the fence over the sealed link, which needs the node's key.
    // Until then it can't keep the real node out.
    let (mut reader, mut writer) = match incoming.accept() {
        Ok(tunnel) => tunnel,
        Err(e) => {
            net::warn_refused(
                peer.ip(),
                &format!("node {serial}: Wi-Fi connection from {peer} failed: {e}"),
            );
            return;
        }
    };
    let stats = match link::fence(&mut reader, &mut writer) {
        Ok(stats) => stats,
        Err(e) => {
            net::warn_refused(
                peer.ip(),
                &format!(
                    "node {serial}: Wi-Fi connection from {peer} didn't prove its key ({e}); closed"
                ),
            );
            return;
        }
    };
    if computer {
        // Clusters: link back to it, or follow it to a new address. Only now
        // that it has proven its key: anyone can send a hello with its id,
        // and would have this one call them, and keep their address.
        options.shared.computers().note_incoming(&serial, peer.ip());
    }
    let Some(stop) = claim(active, &serial, link) else {
        warn!("node {serial}: already connected; refusing its Wi-Fi connection from {peer}");
        return;
    };
    info!("node {serial}: connected over Wi-Fi from {peer}");
    options.shared.model().node_found(&serial, link);
    options
        .shared
        .model()
        .node_via(&serial, "wifi", Some(&peer.to_string()));
    let result = run_fenced(&serial, (reader, writer), stats, server, options, &stop);
    options.shared.model().node_stopped(&serial);
    match result {
        Ok(()) => info!("node {serial}: Wi-Fi link closed"),
        Err(e) => warn!("node {serial}: Wi-Fi link closed: {e}"),
    }
    release_node(active, &serial, &stop);
}

/// Whether `serial` has a running session.
fn is_active(active: &ActiveNodes, serial: &str) -> bool {
    active
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .contains_key(serial)
}

/// Starts, stops or moves the Wi-Fi listener to match the settings. When
/// Wi-Fi nodes are turned off, nodes on Wi-Fi are disconnected too.
fn update_wifi_listener(
    listening: &mut WifiListening,
    server: &Server,
    options: &Options,
    active: &ActiveNodes,
) {
    let network = options.shared.config().settings.network.clone();
    // Computers need the listener too: to join this one, and for the mains
    // using it (protocol/tunnel.md §19).
    let for_computers = options.shared.computers().wants_listener();
    let listen = network.wifi_nodes || for_computers;
    let beacons = network.wifi_nodes && network.discovery == "mdns";
    let wanted = (listen, network.port, beacons, network.wifi_nodes);
    if listening.wanted == Some(wanted) {
        return;
    }
    let nodes_were_on = listening.wanted.is_some_and(|(_, _, _, nodes)| nodes);
    listening.wanted = Some(wanted);
    listening.listener = None; // stops the old one
    listening.stop_beacon();
    if nodes_were_on && !network.wifi_nodes {
        info!("Wi-Fi nodes off: nodes on Wi-Fi are disconnected");
        if let Ok(running) = active.lock() {
            for node in running.values().filter(|n| n.link == Link::Wifi) {
                node.stop.store(true, Ordering::Relaxed);
            }
        }
    }
    if !listen {
        if nodes_were_on {
            info!("not listening on the network");
        }
        return;
    }
    let Some(keys) = options.keys.clone() else {
        warn!("no place for node and computer keys; not listening on the network");
        return;
    };
    let (server, handler_options, active) = (server.clone(), options.clone(), active.clone());
    let handler = Arc::new(move |incoming: Incoming| {
        run_wifi_node(incoming, &server, &handler_options, &active);
    });
    let address = SocketAddr::from((Ipv4Addr::UNSPECIFIED, network.port));
    let keys_for_beacon = keys.clone();
    let hub = options.shared.computers().clone();
    let join: net::JoinHandler = Arc::new(move |stream, peer| hub.serve_join(stream, peer));
    let shared = options.shared.clone();
    let admits: net::Admits = Arc::new(move |ip| shared.admits(ip, Door::Link));
    match Listener::start_with_join(address, keys, handler, Some(join), admits) {
        Ok(listener) => {
            info!(
                "{}: listening on {} (keys in {})",
                if network.wifi_nodes {
                    "Wi-Fi nodes on"
                } else {
                    "for other Blueteeth computers only"
                },
                listener.local_addr(),
                options
                    .keys
                    .as_ref()
                    .map_or_else(String::new, |k| k.dir().display().to_string())
            );
            listening.listener = Some(listener);
            if beacons {
                let stop = Arc::new(AtomicBool::new(false));
                let store = keys_for_beacon;
                let shared = options.shared.clone();
                match blueteeth::discovery::Beaconer::spawn(
                    stop.clone(),
                    // Clusters: no beacons for a node going to its home server.
                    move || {
                        let mut keys = blueteeth::discovery::store_beacon_keys(&store);
                        keys.retain(|key| !shared.node_goes_home(key.serial()));
                        keys
                    },
                    network.port,
                ) {
                    Ok(handle) => {
                        info!("discovery: sending signed beacons so nodes can find this PC");
                        listening.beacon = Some((stop, handle));
                    }
                    Err(e) => warn!("discovery: can't start the beacon: {e}"),
                }
            }
        }
        Err(e) => error!(
            "can't listen on port {} for nodes and computers: {e}; change network.port",
            network.port
        ),
    }
}

/// A `VID:PID` pair in hex, such as `2dc8:6006`.
fn parse_ids(text: &str) -> Option<(u16, u16)> {
    let (vendor, product) = text.split_once(':')?;
    Some((
        u16::from_str_radix(vendor, 16).ok()?,
        u16::from_str_radix(product, 16).ok()?,
    ))
}

fn parse_options(shared: Arc<Shared>) -> Result<Options, String> {
    const USAGE: &str = "usage: blueteeth-service [--no-attach] [--stats] [--read-reports] \
        [--passthrough VID:PID]...\n       blueteeth-service --install-service [--leave-stopped] | --uninstall-service \
        (Windows, elevated)";
    let mut attach = true;
    let mut stats = false;
    let mut read_reports = false;
    let mut choices = Choices::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--no-attach" => attach = false,
            // Running as the Windows service (handled in main).
            "--service" => {}
            "--stats" => stats = true,
            "--read-reports" => read_reports = true,
            "--passthrough" => {
                let ids = args.next().as_deref().and_then(parse_ids);
                choices.passthrough.push(ids.ok_or(USAGE)?);
            }
            _ => return Err(USAGE.to_owned()),
        }
    }
    let usbip = attach.then(blueteeth::attach_driver::windows_tool);
    // Linux: root attaches, through the packages' helper unit.
    let helper = cfg!(target_os = "linux");
    let keys = KeyStore::default_dir().map(|dir| Arc::new(KeyStore::new(dir)));
    Ok(Options {
        attach: Attach {
            usbip,
            helper,
            ports: Arc::default(),
            plugs: Arc::default(),
            mouse: Arc::default(),
        },
        stats,
        read_reports,
        choices,
        shared,
        keys,
        grace: Grace::default(),
        joycons: Joycons::default(),
    })
}

/// The settings, or the defaults if the file is missing or bad, and where
/// they are saved. A bad file is kept beside its place (`config.toml.bad`) for
/// the owner to mend, as the next save would replace it; if it can't be moved,
/// nothing is saved. The sharing then fills the defaults in from its table
/// (`blueteeth::computers::sharing`).
fn load_settings(path: Option<PathBuf>) -> (Config, Option<PathBuf>) {
    let Some(path) = path else {
        warn!("no place for the settings file; settings last until the service stops");
        return (Config::default(), None);
    };
    let e = match Config::load(&path) {
        Ok(config) => {
            info!("settings from {}", path.display());
            return (config, Some(path));
        }
        Err(e) => e,
    };
    match blueteeth::private_files::keep_aside(&path) {
        Ok(aside) => {
            warn!(
                "{}: {e}; kept as {}, and not used",
                path.display(),
                aside.unwrap_or_default().display()
            );
            (Config::default(), Some(path))
        }
        Err(why) => {
            warn!(
                "{}: {e}, and it can't be moved aside ({why}); settings last until the service \
                 stops",
                path.display()
            );
            (Config::default(), None)
        }
    }
}

/// Makes the window tokens, writes the one for everyone where the tray reads
/// it and the administrators' where only they do, and starts the web server
/// on `advanced.window_port`, writing that port beside the token for the
/// tray. The service runs on without the window if that fails.
fn start_window(shared: &Arc<Shared>) {
    let tokens = http::Tokens::with(token::generate());
    if let Err(e) = token::write_admin(&tokens.administrators) {
        warn!("can't write the administrators' window token: {e}");
    }
    let path = token::default_path();
    match &path {
        Some(path) => {
            if let Err(e) = token::write(path, &tokens.everyone) {
                warn!("can't write the window token to {}: {e}", path.display());
            }
        }
        None => warn!("no place for the window token; the tray can't open the window"),
    }
    let port = shared.config().settings.advanced.window_port;

    match http::start(shared.clone(), tokens, port) {
        Ok(()) => {
            info!("Blueteeth window on http://127.0.0.1:{port}/");
            if let Some(path) = &path {
                if let Err(e) = token::write_port(path, port) {
                    warn!(
                        "can't write the window's port beside {}: {e}; the tray looks on {}",
                        path.display(),
                        http::DEFAULT_PORT
                    );
                }
            }
        }
        Err(e) => error!(
            "can't serve the Blueteeth window on 127.0.0.1:{port}: {e}; change Settings \u{2192} \
             Advanced \u{2192} Window port in config.toml (advanced.window_port)"
        ),
    }
}

// =============================================================================
// Entry point
// =============================================================================

/// `--make-signing-key [PUBLIC_KEY_COPY]`: makes the key if missing and
/// copies its public key where the firmware build reads it.
fn make_signing_key(copy: Option<PathBuf>) -> Result<(), Box<dyn Error>> {
    let dir = signing::default_dir().ok_or("no folder for the firmware signing key")?;
    let created = signing::create_release(&dir)?;
    println!(
        "{} firmware signing key: {} (fingerprint {})",
        if created.made {
            "Made the"
        } else {
            "This PC already has its"
        },
        dir.join(signing::KEY_FILE).display(),
        signing::fingerprint(&created.public)
    );
    println!("Public key: {}", dir.join(signing::PUBLIC_FILE).display());
    let target = copy.or_else(|| {
        let cwd = std::env::current_dir().ok()?;
        cwd.ancestors()
            .take(4)
            .map(|d| d.join("firmware"))
            .find(|f| f.join("CMakeLists.txt").is_file())
            .map(|f| f.join("signing").join(signing::PUBLIC_FILE))
    });
    match target {
        Some(target) => {
            let written = signing::export_public(&created.public, &target)?;
            println!(
                "{} {}: commit it, then build the firmware; nodes take only updates signed by \
                 this key once they run that build.",
                if written {
                    "Copied it to"
                } else {
                    "Already in"
                },
                target.display()
            );
        }
        None => println!(
            "Copy it to firmware/signing/{} in the Blueteeth checkout (or run this from there), \
             then build the firmware.",
            signing::PUBLIC_FILE
        ),
    }
    Ok(())
}

/// Makes the firmware signing key at start-up if there's none.
fn ensure_signing_key(shared: &Shared) {
    let Some(dir) = shared.signing_dir() else {
        warn!(
            "no folder for the firmware signing key; updates to nodes on 0.11.13+ can't be signed"
        );
        return;
    };
    match signing::create(&dir) {
        Ok(created) if created.made => info!(
            "made this PC's firmware signing key in {} (fingerprint {})",
            dir.display(),
            signing::fingerprint(&created.public)
        ),
        Ok(created) => info!(
            "firmware updates are signed with this PC's key (fingerprint {})",
            signing::fingerprint(&created.public)
        ),
        Err(e) => error!("firmware signing key: {e}; updates to nodes on 0.11.13+ can't be signed"),
    }
}

/// `--sign-release-manifest FILE [INSTALLER...]`: signs a release manifest
/// with this PC's release signing key, writing the signatures into the file
/// (docs/releases.md). The installers named are put in it, with their sizes
/// and hashes, in place of any it had for the same system. `dev_key`: signs a
/// dev build with the dev key in that file instead.
fn sign_release_manifest(
    file: &std::path::Path,
    installers: &[String],
    dev_key: Option<&std::path::Path>,
) -> Result<(), Box<dyn Error>> {
    use blueteeth::updates::{self, Manifest};
    let key = match dev_key {
        Some(path) => signing::load_dev(path)?,
        None => {
            let dir = signing::default_dir().ok_or("no folder for the signing key")?;
            signing::load_release(&dir)?
        }
    };
    let text = std::fs::read_to_string(file)?;
    // Windows PowerShell starts a file with a byte order mark.
    let mut draft: Manifest = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
    for installer in installers {
        let path = std::path::Path::new(installer);
        let (system, described) = updates::describe_installer(path, &draft.version)?;
        draft.installers.insert(system, described);
    }
    if dev_key.is_some() && !updates::is_dev_build(&draft.version) {
        return Err(format!("the dev key is for dev builds, not for {}", draft.version).into());
    }
    let manifest = updates::sign_manifest(&serde_json::to_string(&draft)?, &key)?;
    let mut out = serde_json::to_string_pretty(&manifest)?;
    out.push('\n');
    std::fs::write(file, out)?;
    println!(
        "Signed {} (Blueteeth {}) with key {}",
        file.display(),
        manifest.version,
        signing::fingerprint(&key.public())
    );
    let built_in = match dev_key {
        Some(_) => updates::dev_key(),
        None => updates::embedded_key(),
    };
    if built_in != Some(key.public()) {
        println!("  Not the key built into Blueteeth: only servers that trust this one take it");
    }
    for system in [updates::WINDOWS, updates::RPM, updates::DEB] {
        match manifest.installers.get(system) {
            Some(i) => println!("  {system}: {} ({} bytes, {})", i.file, i.size, i.sha256),
            None => println!(
                "  {system}: none, so these servers can't be upgraded to it from the window"
            ),
        }
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let first = std::env::args().nth(1);
    // As the Windows service, before any path that depends on it is read.
    if first.as_deref() == Some("--service") {
        blueteeth::winservice::mark_as_service();
    }
    let logs = Arc::new(LogRing::default());
    Capture::install(logs.clone())?;
    match first.as_deref() {
        Some("--install-service") => {
            let start = match std::env::args().nth(2).as_deref() {
                None => true,
                Some("--leave-stopped") => false,
                Some(_) => {
                    return Err(
                        "usage: blueteeth-service --install-service [--leave-stopped]".into(),
                    )
                }
            };
            let exe = std::env::current_exe()?;
            blueteeth::winservice::install(&exe, start)?;
            info!("the Blueteeth service is installed");
            return Ok(());
        }
        Some("--uninstall-service") => {
            blueteeth::winservice::uninstall()?;
            info!("the Blueteeth service is removed");
            return Ok(());
        }
        // Run by the setup, as administrator or SYSTEM, before the service
        // first starts. Moves nothing from folders of before the rename, as
        // below: they are, or could be, made by somebody without the rights
        // it has here. Exit code 3: a data folder that wasn't
        // administrators' was moved aside (packaging/windows/blueteeth.iss).
        Some("--prepare-install") => {
            let role = match std::env::args().nth(2).as_deref() {
                Some("server") => blueteeth::role::Role::Server,
                Some("client") => blueteeth::role::Role::Client,
                _ => return Err("usage: blueteeth-service --prepare-install server|client".into()),
            };
            let moved = blueteeth::private_files::prepare_for_service()
                .map_err(|e| format!("can't make the data folder ready: {e}"))?;
            blueteeth::role::set(role)?;
            std::process::exit(if moved { 3 } else { 0 });
        }
        // Run as root by blueteeth-upgrade.service: before anything else is
        // read (docs/packaging.md).
        #[cfg(target_os = "linux")]
        Some("--install-upgrade") => {
            if std::env::args().len() != 2 {
                return Err("usage: blueteeth-service --install-upgrade".into());
            }
            return blueteeth::upgrade::install::run().map_err(Into::into);
        }
        // For dev builds: of no server's data folder, so no administrator
        // is needed (docs/releases.md).
        Some("--make-dev-key") => {
            let path = std::env::args().nth(2).map(std::path::PathBuf::from);
            let path = path.ok_or("usage: blueteeth-service --make-dev-key FILE")?;
            let created = signing::create_dev(&path)?;
            let what = if created.made {
                "Made"
            } else {
                "Already there:"
            };
            println!("{what} {}", path.display());
            println!("{}", blueteeth::hex::encode(&created.public));
            return Ok(());
        }
        Some("--sign-dev-manifest") => {
            let all: Vec<String> = std::env::args().skip(2).collect();
            return match all.as_slice() {
                [key, file, installers @ ..] => {
                    let key = Some(std::path::Path::new(key));
                    sign_release_manifest(std::path::Path::new(file), installers, key)
                }
                _ => Err(
                    "usage: blueteeth-service --sign-dev-manifest KEY FILE [INSTALLER...]".into(),
                ),
            };
        }
        _ => {}
    }
    // Before anything in the data folders is read or written: folders from
    // before the rename to Blueteeth move to their new names (docs/rename.md).
    blueteeth::migrate::run_default()?;
    let all: Vec<String> = std::env::args().skip(1).collect();
    if all.first().map(String::as_str) == Some("--sign-release-manifest") {
        return match all.as_slice() {
            [_, file, installers @ ..] => {
                sign_release_manifest(std::path::Path::new(file), installers, None)
            }
            _ => Err("usage: blueteeth-service --sign-release-manifest FILE [INSTALLER...]".into()),
        };
    }
    if all.first().map(String::as_str) == Some("--set-role") {
        // As the setup's Server/Client choice (docs/clustering.md, Clients).
        let role = match all.get(1).map(String::as_str) {
            Some("server") if all.len() == 2 => blueteeth::role::Role::Server,
            Some("client") if all.len() == 2 => blueteeth::role::Role::Client,
            _ => return Err("usage: blueteeth-service --set-role server|client".into()),
        };
        let file = blueteeth::role::set(role)?;
        println!(
            "This PC is a Blueteeth {} ({})",
            role.word(),
            file.display()
        );
        return Ok(());
    }
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--make-signing-key") {
        let copy = args.next().map(PathBuf::from);
        if args.next().is_some() {
            return Err("usage: blueteeth-service --make-signing-key [PUBLIC_KEY_COPY]".into());
        }
        return make_signing_key(copy);
    }
    if blueteeth::winservice::as_service() {
        return blueteeth::winservice::run(Box::new(move || {
            serve(logs.clone()).map_err(|e| e.to_string())
        }))
        .map_err(Into::into);
    }
    serve(logs)
}

/// The service itself: until Windows asks the service to stop
/// ([`blueteeth::winservice::stopping`]), or for ever when run as a
/// program.
fn serve(logs: Arc<LogRing>) -> Result<(), Box<dyn Error>> {
    // Before anything in the data folder is read or written.
    blueteeth::private_files::protect_data_folder();
    let (config, config_path) = load_settings(settings::default_path());
    let shared = Arc::new(Shared::new(config, config_path, logs));
    let options = parse_options(shared.clone())?;
    shared.load_bonds(options.keys.as_ref().map(|k| k.dir().join(BOND_FILE)));
    shared.load_identity(options.keys.as_ref().map(|k| k.dir().join(IDENTITY_FILE)));
    shared.start_computers(options.keys.clone());
    shared.start_sharing(
        options.keys.as_ref().map(|keys| keys.dir().to_path_buf()),
        signing::default_dir(),
    );
    shared.approve_known();
    ensure_signing_key(&shared);
    host_us(); // starts the clock
    start_window(&shared);
    blueteeth::mqtt::start(shared.clone());
    if let Err(e) = blueteeth::wifi_quiet::supervise(shared.clone()) {
        warn!("can't follow who plays, for the Wi-Fi option: {e}");
    }

    let server = Server::new();
    // Loopback only: USB/IP has no authentication.
    let usbip_port = shared.config().settings.advanced.usbip_port;
    USBIP_PORT.store(usbip_port, Ordering::Relaxed);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, usbip_port)).map_err(|e| {
        format!(
            "can't open the USB/IP server on 127.0.0.1:{usbip_port}: {e}; change \
             advanced.usbip_port in config.toml"
        )
    })?;
    let serving = server.clone();
    thread::spawn(move || {
        if let Err(e) = serving.serve(&listener) {
            error!("USB/IP server stopped: {e}");
            std::process::exit(1);
        }
    });

    let reaping = (server.clone(), options.clone());
    thread::spawn(move || reap_grace(&reaping.0, &reaping.1));
    let watching = shared.clone();
    thread::spawn(move || watch_stutters(&watching, &SystemScans));
    let attaching = (options.attach.clone(), shared.clone());
    thread::spawn(move || run_attacher(&attaching.0, &attaching.1));
    let unplugging = (server.clone(), options.attach.clone());
    thread::spawn(move || run_unplugger(&unplugging.0, &unplugging.1));
    Shared::start_rooms(&shared);
    shared.take_quick_requests();
    shared.take_popups();
    shared.start_window_files();
    Shared::start_automations(&shared);
    Shared::start_batteries(&shared);

    Guests::start(
        shared.guests(),
        Box::new(guest_pads::GuestPads {
            server: server.clone(),
            attach: options.attach.clone(),
            shared: shared.clone(),
        }),
    );

    options.attach.clear_leftovers();
    info!("Blueteeth service running; waiting for nodes");
    let active = ActiveNodes::default();
    wire_node_stopper(&shared, &active);
    let mut listening = WifiListening::default();
    start_adapter_nodes(&server, &options, &active);
    let started = Instant::now();
    let mut rooms_made = blueteeth::role::is_client(); // the servers' to make
    while !blueteeth::winservice::stopping() {
        update_wifi_listener(&mut listening, &server, &options, &active);
        start_new_nodes(&server, &options, &active);
        start_serial_nodes(&server, &options, &active);
        rooms_made = rooms_made || shared.make_rooms(started.elapsed());
        thread::sleep(NODE_SCAN_INTERVAL);
    }
    info!("Blueteeth service stopping");
    // What the Test page borrowed: the next start knows nothing of it.
    shared.end_loans(None);
    shared.end_node_loans();
    if !options.attach.plugs.wait_unplugged(UNPLUG_AT_END) {
        // The next start clears what is left (`Attach::clear_leftovers`).
        warn!("some virtual devices are still being unplugged");
    }
    Ok(())
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use blueteeth::tunnel::message::{IdSource, Transport};
    use serde_json::json;

    const NODE: &str = "N1";
    const GAMEPAD: [u8; 7] = [0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0xC0];

    fn options() -> Options {
        let shared = Shared::new(Config::default(), None, Arc::new(LogRing::default()));
        Options {
            attach: Attach {
                usbip: None,
                helper: false,
                ports: Arc::default(),
                plugs: Arc::default(),
                mouse: Arc::default(),
            },
            stats: false,
            read_reports: false,
            choices: Choices::default(),
            shared: Arc::new(shared),
            keys: None,
            grace: Grace::default(),
            joycons: Joycons::default(),
        }
    }

    fn pad(dev: u8, product_id: u16, name: &str) -> DevConnected {
        DevConnected {
            dev,
            transport: Transport::Classic,
            address_type: 0,
            address: [0x28, 0xCD, 0xC1, 0x00, 0x00, dev],
            id_source: IdSource::UsbIf,
            vendor_id: if product_id == 0x09CC { 0x054C } else { 0x057E },
            product_id,
            version: 0x0100,
            name: name.to_owned(),
            descriptor: GAMEPAD.to_vec(),
        }
    }

    fn ds4() -> DevConnected {
        pad(0, 0x09CC, "Wireless Controller")
    }

    fn joycons() -> [DevConnected; 2] {
        [pad(1, 0x2006, "Joy-Con (L)"), pad(2, 0x2007, "Joy-Con (R)")]
    }

    /// Presents `dev` as the session does when it connects.
    fn connect(
        presenting: &mut Presenting,
        server: &Server,
        options: &Options,
        dev: &DevConnected,
        outputs: &Sender<Message>,
    ) {
        connect_on(presenting, server, options, NODE, dev, outputs);
    }

    /// [`connect`] on `node`.
    fn connect_on(
        presenting: &mut Presenting,
        server: &Server,
        options: &Options,
        node: &str,
        dev: &DevConnected,
        outputs: &Sender<Message>,
    ) {
        lock_joycons(&options.joycons).connected(dev.address);
        let choices = choices_for(options, dev);
        presenting.present(server, options, node, dev, outputs, choices);
    }

    /// How long [`take_quiet`] waits for relayed output to stop.
    const RELAY_QUIET: Duration = Duration::from_millis(200);

    /// Everything sent so far. Output passes through each device's relay
    /// thread (`grace::Relay`), so on a busy machine it can arrive well
    /// after the call that caused it: this waits until nothing more has
    /// come for [`RELAY_QUIET`].
    fn take_quiet(sent: &mpsc::Receiver<Message>) -> Vec<Message> {
        let mut taken = Vec::new();
        while let Ok(message) = sent.recv_timeout(RELAY_QUIET) {
            taken.push(message);
        }
        taken
    }

    /// One node: what it presents, and what it sends to its node.
    struct TestNode {
        name: &'static str,
        presenting: Presenting,
        outputs: Sender<Message>,
        sent: mpsc::Receiver<Message>,
    }

    impl TestNode {
        fn new(name: &'static str) -> Self {
            let (outputs, sent) = mpsc::channel();
            Self {
                name,
                presenting: Presenting::default(),
                outputs,
                sent,
            }
        }

        fn connect(&mut self, server: &Server, options: &Options, dev: &DevConnected) {
            let (name, outputs) = (self.name, self.outputs.clone());
            connect_on(&mut self.presenting, server, options, name, dev, &outputs);
        }

        fn busid(&self, dev: u8) -> String {
            busid(&self.presenting, dev)
        }

        /// What the session loop does with the presentation check and the
        /// Joy-Con book's asks.
        fn settle(&mut self, server: &Server, options: &Options) {
            let mut devs = self.presenting.changed(options);
            devs.extend(
                lock_joycons(&options.joycons)
                    .take_asks(self.name)
                    .iter()
                    .filter_map(|a| self.presenting.dev_of(a)),
            );
            let outputs = self.outputs.clone();
            self.presenting
                .rebuild(server, options, self.name, &devs, &outputs);
        }

        /// Everything sent since last asked ([`take_quiet`]).
        fn take_sent(&self) -> Vec<Message> {
            take_quiet(&self.sent)
        }

        /// The tunnel device numbers its output went to since last asked.
        fn output_devs(&self) -> BTreeSet<u8> {
            self.take_sent()
                .into_iter()
                .filter_map(|m| match m {
                    Message::OutputReport { dev, .. } => Some(dev),
                    _ => None,
                })
                .collect()
        }
    }

    fn partner(options: &Options, dev: &DevConnected) -> Option<[u8; 6]> {
        lock_joycons(&options.joycons).partner(&dev.address)
    }

    fn busid(presenting: &Presenting, dev: u8) -> String {
        presenting.devices[&dev].0.busid().to_owned()
    }

    fn family(presenting: &Presenting, dev: u8) -> &'static str {
        presenting.devices[&dev].1.family()
    }

    fn patch_device(options: &Options, dev: &DevConnected, patch: &serde_json::Value) {
        let address = blueteeth::web::model::address_text(&dev.address);
        options
            .shared
            .config()
            .patch_device(&address, patch)
            .unwrap();
        options.shared.presentation_changed();
    }

    #[test]
    fn player_slots_reach_the_lights_once_per_change() {
        let (server, options) = (Server::new(), options());
        let (outputs, sent) = mpsc::channel();
        let mut presenting = Presenting::default();
        let mut shown = ShownPlayers::default();
        // Output goes through each device's relay thread: let it arrive.
        let lights = |sent: &mpsc::Receiver<Message>| -> Vec<(u8, Vec<u8>)> {
            take_quiet(sent)
                .into_iter()
                .filter_map(|m| match m {
                    Message::OutputReport { dev, report, .. } => Some((dev, report)),
                    _ => None,
                })
                .collect()
        };
        connect(&mut presenting, &server, &options, &ds4(), &outputs);
        let [left, right] = joycons();
        connect(&mut presenting, &server, &options, &left, &outputs);
        connect(&mut presenting, &server, &options, &right, &outputs);
        lights(&sent);
        show_players(NODE, &mut presenting, &mut shown, &options.shared);
        // The DS4 is player 1 (its light bar goes blue), the pair 2.
        let ds4_out: Vec<Vec<u8>> = lights(&sent)
            .into_iter()
            .filter(|(dev, _)| *dev == 0)
            .map(|(_, r)| r)
            .collect();
        assert_eq!(ds4_out.len(), 1);
        assert_eq!(&ds4_out[0][8..11], &[0x00, 0x00, 0xC0], "player 1: blue");
        assert_eq!(
            shown.lights,
            HashMap::from([
                (0, (1, [0, 0, 0xC0])),
                (1, (2, [0xC0, 0, 0])),
                (2, (2, [0xC0, 0, 0]))
            ])
        );
        // Nothing changed: nothing sent.
        show_players(NODE, &mut presenting, &mut shown, &options.shared);
        assert!(lights(&sent).is_empty());
        // Pinned to 3: shown again, once.
        let address = blueteeth::web::model::address_text(&ds4().address);
        let mut config = options.shared.config();
        config
            .patch_device(&address, &json!({"player": "3"}))
            .unwrap();
        options.shared.player_rules_changed(&config);
        drop(config);
        show_players(NODE, &mut presenting, &mut shown, &options.shared);
        let out = lights(&sent);
        assert_eq!(out.len(), 1);
        assert_eq!(&out[0].1[8..11], &[0x00, 0xC0, 0x00], "player 3: green");
        // Another colour for player 3: only that one is told.
        let mut config = options.shared.config();
        let mine = json!({"controllers": {"player_colours": {"3": "#0A141E"}}});
        config.patch_settings(&mine).unwrap();
        let epoch = options.shared.players_epoch();
        options.shared.player_rules_changed(&config);
        assert_ne!(options.shared.players_epoch(), epoch);
        assert_eq!(config.grip_colours()[1..3], ["#e63946", "#0a141e"]);
        for bad in [json!({"9": "#000000"}), json!({"1": "blue"})] {
            let bad = json!({"controllers": {"player_colours": bad}});
            assert!(config.patch_settings(&bad).is_err());
        }
        drop(config);
        show_players(NODE, &mut presenting, &mut shown, &options.shared);
        let out = lights(&sent);
        assert_eq!(out.len(), 1);
        assert_eq!(&out[0].1[8..11], &[10, 20, 30]);
        let mut config = options.shared.config();
        let none = json!({"controllers": {"player_colours": {"3": null}}});
        config.patch_settings(&none).unwrap();
        assert_eq!(config.player_colour(&address, 3), [0x00, 0xC0, 0x00]);
        // The controller's own colour, where the player has none.
        config
            .patch_device(&address, &json!({"color": "#010203"}))
            .unwrap();
        assert_eq!(config.player_colour(&address, 3), [1, 2, 3]);
        assert_eq!(config.grip_colours()[2], "#010203");
        // Given a number on one PC only, as with several.
        let one = json!({"player": "auto", "player_on": {"RC00000000000001": "4"}});
        config.patch_device(&address, &one).unwrap();
        assert_eq!(config.grip_colours()[2..], ["#f6c945", "#010203"]);
        config.patch_settings(&mine).unwrap();
        assert_eq!(config.player_colour(&address, 3), [10, 20, 30]);
        assert_eq!(config.grip_colours()[2], "#0a141e");
    }

    #[test]
    fn reconnect_plugs_in_a_fresh_device_with_bluetooth_left_alone() {
        let (server, options) = (Server::new(), options());
        let (outputs, sent) = mpsc::channel();
        let mut presenting = Presenting::default();
        let dev = ds4();
        connect(&mut presenting, &server, &options, &dev, &outputs);
        let before = busid(&presenting, 0);
        while sent.try_recv().is_ok() {}

        assert_eq!(presenting.dev_of(&dev.address), Some(0));
        let read = presenting.rebuild(&server, &options, NODE, &[0], &outputs);
        assert_eq!(read, vec![0], "a DS4's reports are read again");
        assert_ne!(busid(&presenting, 0), before, "a new virtual device");
        assert_eq!(family(&presenting, 0), "DualShock 4");
        // Only the fresh device's own output (its light) goes to the node:
        // nothing that touches the Bluetooth link.
        assert!(sent
            .try_iter()
            .all(|m| matches!(m, Message::OutputReport { .. } | Message::GetReport { .. })));
        let model = options.shared.model();
        assert_eq!(model.devices.len(), 1);
        assert!(model.devices[0].connected);
        assert_eq!(
            model.devices[0].busid.as_deref(),
            Some(busid(&presenting, 0).as_str())
        );
    }

    #[test]
    fn a_presentation_change_rebuilds_only_the_devices_it_changes() {
        let (server, options) = (Server::new(), options());
        let (outputs, _sent) = mpsc::channel();
        let mut presenting = Presenting::default();
        let dev = ds4();
        let wii = pad(5, 0x0330, "Nintendo RVL-CNT-01-UC");
        connect(&mut presenting, &server, &options, &dev, &outputs);
        connect(&mut presenting, &server, &options, &wii, &outputs);
        assert!(presenting.changed(&options).is_empty());

        // The default to Xbox 360: the DS4 changes, the Wii U pad already is one.
        options
            .shared
            .config()
            .patch_settings(&json!({"controllers": {"presentation": "xbox360"}}))
            .unwrap();
        assert_eq!(presenting.changed(&options), vec![0]);
        let wii_busid = busid(&presenting, 5);
        presenting.rebuild(&server, &options, NODE, &[0], &outputs);
        assert_eq!(
            family(&presenting, 0),
            "Xbox 360 controller, from DualShock 4"
        );
        assert_eq!(busid(&presenting, 5), wii_busid);
        assert!(presenting.changed(&options).is_empty(), "applied");

        // Its own setting back to native, then passthrough.
        patch_device(&options, &dev, &json!({"presentation": "native"}));
        assert_eq!(presenting.changed(&options), vec![0]);
        presenting.rebuild(&server, &options, NODE, &[0], &outputs);
        assert_eq!(family(&presenting, 0), "DualShock 4");
        patch_device(&options, &dev, &json!({"presentation": "passthrough"}));
        presenting.rebuild(
            &server,
            &options,
            NODE,
            &presenting.changed(&options),
            &outputs,
        );
        assert_eq!(family(&presenting, 0), "HID passthrough");
    }

    #[test]
    fn joycons_split_and_join_when_their_mode_changes() {
        let (server, options) = (Server::new(), options());
        let (outputs, _sent) = mpsc::channel();
        let mut presenting = Presenting::default();
        let [left, right] = joycons();
        connect(&mut presenting, &server, &options, &left, &outputs);
        connect(&mut presenting, &server, &options, &right, &outputs);
        let paired = busid(&presenting, 1);
        assert_eq!(busid(&presenting, 2), paired, "one pair device");
        assert_eq!(partner(&options, &left), Some(right.address));

        // Reconnecting either half rebuilds the pair device.
        presenting.rebuild(&server, &options, NODE, &[2], &outputs);
        let rebuilt = busid(&presenting, 1);
        assert_ne!(rebuilt, paired);
        assert_eq!(busid(&presenting, 2), rebuilt);
        assert_eq!(partner(&options, &right), Some(left.address));

        // Pair → single (the default): the pair goes, each half gets its own.
        options
            .shared
            .config()
            .patch_settings(&json!({"controllers": {"joycon": "single"}}))
            .unwrap();
        let changed = presenting.changed(&options);
        assert_eq!(changed, vec![1, 2]);
        presenting.rebuild(&server, &options, NODE, &changed, &outputs);
        assert_ne!(busid(&presenting, 1), busid(&presenting, 2));
        assert_ne!(busid(&presenting, 1), rebuilt);
        assert_ne!(busid(&presenting, 2), rebuilt);

        // Single → pair for one half only: it becomes a pair device of its
        // own, waiting for its partner; the other stays single.
        let single_right = busid(&presenting, 2);
        patch_device(&options, &left, &json!({"joycon": "pair"}));
        let changed = presenting.changed(&options);
        assert_eq!(changed, vec![1]);
        let single_left = busid(&presenting, 1);
        presenting.rebuild(&server, &options, NODE, &changed, &outputs);
        assert_ne!(busid(&presenting, 1), single_left);
        assert_eq!(busid(&presenting, 2), single_right);
        assert_ne!(busid(&presenting, 1), single_right, "not into the single");

        // And the other: it joins the first.
        patch_device(&options, &right, &json!({"joycon": "pair"}));
        let changed = presenting.changed(&options);
        assert_eq!(changed, vec![2]);
        presenting.rebuild(&server, &options, NODE, &changed, &outputs);
        assert_eq!(busid(&presenting, 1), busid(&presenting, 2));
        assert_eq!(partner(&options, &left), Some(right.address));
    }

    #[test]
    fn a_pair_spans_two_nodes_and_a_half_moving_node_rejoins_it() {
        let (server, options) = (Server::new(), options());
        let (mut a, mut b) = (TestNode::new("A"), TestNode::new("B"));
        let [left, right] = joycons();
        a.connect(&server, &options, &left);
        a.connect(&server, &options, &right);
        let paired = a.busid(1);
        assert_eq!(a.busid(2), paired);

        // The right half drops, and comes back through the other node.
        a.presenting.disconnected(&server, &options, "A", 2, 0x08);
        assert_eq!(a.busid(1), paired, "the left keeps the pair device");
        let _ = a.take_sent();
        let mut moved = right.clone();
        moved.dev = 0;
        b.connect(&server, &options, &moved);
        assert_eq!(b.busid(0), paired, "rejoined through node B");
        assert_eq!(partner(&options, &left), Some(right.address));
        assert_eq!(b.output_devs(), BTreeSet::from([0]), "its init through B");
        let through_a = a.output_devs();
        assert!(
            through_a.is_empty(),
            "nothing for it through A: {through_a:?}"
        );
        {
            let model = options.shared.model();
            let shown = model
                .devices
                .iter()
                .find(|d| d.name == "Joy-Con (L)")
                .unwrap();
            assert_eq!(
                model.pair_with(shown).map(|d| d.node.as_deref()),
                Some(Some("B"))
            );
        }

        // Both halves' reports reach the one device, from either node.
        let report = |b: u8| {
            let mut full = vec![0u8; 49];
            full[0] = 0x30;
            full[5] = b;
            full
        };
        a.presenting
            .devices
            .get_mut(&1)
            .unwrap()
            .1
            .input(report(1), Default::default());
        b.presenting
            .devices
            .get_mut(&0)
            .unwrap()
            .1
            .input(report(0), Default::default());
        let [l, r] = [&a.presenting.devices[&1].1, &b.presenting.devices[&0].1];
        assert!(l.pair().unwrap().same(&r.pair().unwrap()));

        // The left half leaves: the right keeps the device.
        a.presenting.disconnected(&server, &options, "A", 1, 0x13);
        assert_eq!(b.busid(0), paired);
        assert!(lock_grace(&options.grace).is_empty(), "never held");
        assert_eq!(partner(&options, &right), None);
    }

    #[test]
    fn a_half_back_through_another_node_before_the_first_noticed_takes_its_place() {
        let (server, options) = (Server::new(), options());
        let (mut a, mut b) = (TestNode::new("A"), TestNode::new("B"));
        let [left, right] = joycons();
        a.connect(&server, &options, &left);
        a.connect(&server, &options, &right);
        let paired = a.busid(1);
        let mut moved = right.clone();
        moved.dev = 0;
        b.connect(&server, &options, &moved);
        assert_eq!(b.busid(0), paired);
        // Node A notices only now: the pair and its new place stay.
        a.presenting.disconnected(&server, &options, "A", 2, 0x08);
        assert_eq!(a.busid(1), paired);
        assert_eq!(b.busid(0), paired);
        assert_eq!(partner(&options, &left), Some(right.address));
        let converter = &b.presenting.devices[&0].1;
        assert_eq!(converter.family(), "Switch Pro Controller, from Joy-Con");
    }

    #[test]
    fn automatic_pairs_with_the_most_recently_connected_waiting_half() {
        let (server, options) = (Server::new(), options());
        let (mut a, mut b) = (TestNode::new("A"), TestNode::new("B"));
        let older = pad(1, 0x2006, "Joy-Con (L)");
        let newer = pad(3, 0x2006, "Joy-Con (L)");
        let right = pad(2, 0x2007, "Joy-Con (R)");
        a.connect(&server, &options, &older);
        b.connect(&server, &options, &newer);
        assert_ne!(a.busid(1), b.busid(3), "two waiting halves");
        a.connect(&server, &options, &right);
        assert_eq!(a.busid(2), b.busid(3), "joined the newer, on node B");
        assert_ne!(a.busid(2), a.busid(1));
        assert_eq!(partner(&options, &right), Some(newer.address));
    }

    #[test]
    fn a_chosen_partner_beats_automatic_and_works_both_ways() {
        let (server, options) = (Server::new(), options());
        let (mut a, mut b) = (TestNode::new("A"), TestNode::new("B"));
        let [left, right] = joycons();
        a.connect(&server, &options, &left);
        a.connect(&server, &options, &right);
        let paired = a.busid(1);
        assert_eq!(a.busid(2), paired, "an automatic pair");

        // A right half that chose the left takes the automatic one's place.
        let chooser = pad(3, 0x2007, "Joy-Con (R)");
        patch_device(
            &options,
            &chooser,
            &json!({"joycon_partner": blueteeth::web::model::address_text(&left.address)}),
        );
        b.connect(&server, &options, &chooser);
        assert_eq!(b.busid(3), paired);
        assert_eq!(partner(&options, &left), Some(chooser.address));
        // The displaced half is plugged in again by its node, waiting alone.
        a.settle(&server, &options);
        assert_ne!(a.busid(2), paired);
        assert_eq!(partner(&options, &right), None);

        // A choice works both ways: a left half on automatic joins the
        // right half that chose it, not the more recent waiting one.
        let wanted = pad(4, 0x2006, "Joy-Con (L)");
        let waiting = pad(5, 0x2007, "Joy-Con (R)");
        let choosing = pad(6, 0x2007, "Joy-Con (R)");
        patch_device(
            &options,
            &choosing,
            &json!({"joycon_partner": blueteeth::web::model::address_text(&wanted.address)}),
        );
        a.connect(&server, &options, &choosing);
        b.connect(&server, &options, &waiting);
        assert_ne!(
            b.busid(5),
            a.busid(2),
            "it didn't join the other waiting right half: both right"
        );
        b.connect(&server, &options, &wanted);
        assert_eq!(b.busid(4), a.busid(6));
        assert_eq!(partner(&options, &wanted), Some(choosing.address));
    }

    #[test]
    fn a_partner_change_re_pairs_at_once_across_nodes() {
        let (server, options) = (Server::new(), options());
        let (mut a, mut b) = (TestNode::new("A"), TestNode::new("B"));
        let [left, right] = joycons();
        let other = pad(3, 0x2007, "Joy-Con (R)");
        a.connect(&server, &options, &left);
        b.connect(&server, &options, &right);
        b.connect(&server, &options, &other);
        let paired = a.busid(1);
        assert_eq!(b.busid(2), paired, "a pair through two nodes");
        assert_ne!(b.busid(3), paired, "waiting alone");
        let waiting = b.busid(3);

        patch_device(
            &options,
            &left,
            &json!({"joycon_partner": blueteeth::web::model::address_text(&other.address)}),
        );
        assert_eq!(a.presenting.changed(&options), vec![1]);
        a.settle(&server, &options);
        assert_eq!(a.busid(1), waiting, "joined the one it chose");
        b.settle(&server, &options);
        assert_ne!(b.busid(2), paired, "its old partner: plugged in again");
        assert_ne!(b.busid(2), waiting);
        assert_eq!(partner(&options, &left), Some(other.address));
        assert_eq!(partner(&options, &right), None);

        // Back to automatic: both are plugged in again, and stay together
        // (not the more recently connected right half that waits).
        patch_device(&options, &left, &json!({"joycon_partner": ""}));
        a.settle(&server, &options);
        b.settle(&server, &options);
        assert_eq!(partner(&options, &left), Some(other.address));
        assert_eq!(a.busid(1), b.busid(3));
        assert_ne!(a.busid(1), waiting, "a fresh device");
    }

    #[test]
    fn single_and_pair_apply_at_once_across_nodes() {
        let (server, options) = (Server::new(), options());
        let (mut a, mut b) = (TestNode::new("A"), TestNode::new("B"));
        let [left, right] = joycons();
        let spare = pad(4, 0x2007, "Joy-Con (R)");
        a.connect(&server, &options, &left);
        b.connect(&server, &options, &right);
        b.connect(&server, &options, &spare);
        let paired = a.busid(1);
        assert_eq!(b.busid(2), paired);

        // Pair → single: the pair splits; the other half joins the waiting
        // right half, by the automatic rule.
        patch_device(&options, &right, &json!({"joycon": "single"}));
        b.settle(&server, &options);
        a.settle(&server, &options);
        assert_ne!(b.busid(2), paired);
        assert_eq!(a.busid(1), b.busid(4));
        assert_eq!(partner(&options, &left), Some(spare.address));
        assert_eq!(partner(&options, &right), None);

        // Single → pair: no half is free, so it waits alone.
        patch_device(&options, &right, &json!({"joycon": "pair"}));
        let single = b.busid(2);
        b.settle(&server, &options);
        a.settle(&server, &options);
        assert_ne!(b.busid(2), single);
        assert_ne!(b.busid(2), a.busid(1));
        // Its old partner, freed, joins it.
        patch_device(&options, &spare, &json!({"joycon": "single"}));
        b.settle(&server, &options);
        a.settle(&server, &options);
        assert_eq!(a.busid(1), b.busid(2));
        assert_eq!(partner(&options, &left), Some(right.address));
    }

    #[test]
    fn a_disconnect_after_reconnect_bluetooth_is_held_whatever_the_reason() {
        let (server, options) = (Server::new(), options());
        let (outputs, sent) = mpsc::channel();
        let mut presenting = Presenting::default();
        let dev = ds4();
        let shared = &options.shared;
        shared.node_attached(NODE, outputs.clone());
        shared
            .model()
            .node_found(NODE, blueteeth::web::model::Link::Usb);
        shared.model().node_hello(NODE, [0, 11, 1], 1, 4);
        connect(&mut presenting, &server, &options, &dev, &outputs);
        let _ = take_quiet(&sent);

        let address = blueteeth::web::model::address_text(&dev.address);
        shared.reconnect_bluetooth(&address).unwrap();
        assert_eq!(
            sent.try_recv().unwrap(),
            Message::DevDrop {
                address: dev.address
            }
        );
        // 0x13: the remote ended it, which otherwise isn't held.
        presenting.disconnected(&server, &options, NODE, 0, 0x13);
        assert!(presenting.devices.is_empty());
        assert_eq!(lock_grace(&options.grace).len(), 1, "held");

        // Without asking first, the same reason isn't held.
        let other = pad(3, 0x09CC, "Wireless Controller");
        connect(&mut presenting, &server, &options, &other, &outputs);
        presenting.disconnected(&server, &options, NODE, 3, 0x13);
        assert_eq!(lock_grace(&options.grace).len(), 1, "released");
    }

    #[test]
    fn a_held_device_comes_back_as_it_is_now_chosen_to_be_presented() {
        let (server, options) = (Server::new(), options());
        let mut node = TestNode::new("A");
        let dev = pad(0, 0x2009, "Pro Controller");
        let mut park = || {
            node.connect(&server, &options, &dev);
            node.presenting
                .disconnected(&server, &options, "A", dev.dev, 0x08);
            lock_grace(&options.grace).take(&dev.address).unwrap()
        };
        let choices = || choices_for(&options, &dev);
        let outputs = mpsc::channel().0;

        assert!(resume("A", &dev, park(), &outputs, &choices()).is_ok());

        let parked = park();
        patch_device(&options, &dev, &json!({"presentation": "xbox360"}));
        assert!(
            resume("A", &dev, parked, &outputs, &choices()).is_err(),
            "plugged in afresh"
        );
    }

    #[test]
    fn a_device_already_on_another_node_isnt_kept_by_the_old_one() {
        let (server, options) = (Server::new(), options());
        let mut a = TestNode::new("A");
        let mut b = TestNode::new("B");
        let dev = ds4();

        // The ordinary roam: A notices first, keeps it, B takes it back.
        a.connect(&server, &options, &dev);
        a.presenting
            .disconnected(&server, &options, "A", dev.dev, 0x08);
        assert_eq!(lock_grace(&options.grace).len(), 1, "kept");
        let _ = lock_grace(&options.grace).take(&dev.address);

        // B announces it before A notices it left: A's copy goes at once,
        // or Windows would see two controllers for the grace period.
        a.connect(&server, &options, &dev);
        b.connect(&server, &options, &dev);
        a.presenting
            .disconnected(&server, &options, "A", dev.dev, 0x08);
        assert!(lock_grace(&options.grace).is_empty(), "not kept");
        assert!(b.presenting.devices.contains_key(&dev.dev));
        let device = options
            .shared
            .model()
            .devices
            .iter()
            .find(|d| d.address == blueteeth::web::model::address_text(&dev.address))
            .cloned()
            .unwrap();
        assert!(device.connected);
        assert_eq!(device.node.as_deref(), Some("B"));
    }

    /// An `Attach` whose `usbip` is a script that writes what it's asked to
    /// `log` as it starts and ends, taking a while over each.
    #[cfg(unix)]
    fn slow_usbip(dir: &Path) -> (Attach, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let (script, log) = (dir.join("usbip"), dir.join("log"));
        let text = format!(
            "#!/bin/sh\necho \"start $*\" >> {log}\nsleep 0.3\necho \"end $*\" >> {log}\n\
             case \"$*\" in *--terse*) echo 7;; esac\n",
            log = log.display()
        );
        std::fs::write(&script, text).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let attach = Attach {
            usbip: Some(script),
            ..options().attach
        };
        (attach, log)
    }

    #[cfg(unix)]
    #[test]
    fn unplugging_never_holds_up_a_node_and_ends_before_the_next_goes_in() {
        let dir = std::env::temp_dir().join(format!("blueteeth-unplug-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (attach, log) = slow_usbip(&dir);
        let mut options = options();
        options.attach = attach.clone();
        let server = Server::new();
        let (outputs, sent) = mpsc::channel();
        let mut presenting = Presenting::default();
        let dev = ds4();
        connect(&mut presenting, &server, &options, &dev, &outputs);
        let old = presenting.devices[&dev.dev].0.clone();
        let old_relay = presenting.held[&dev.dev].relay.sender();
        let shared = options.shared.clone();
        let attaching = attach.clone();
        thread::spawn(move || run_attacher(&attaching, &shared));
        let unplugging = (server.clone(), attach.clone());
        thread::spawn(move || run_unplugger(&unplugging.0, &unplugging.1));
        wait_until("the first is attached", || {
            attach.ports.lock().unwrap().contains_key(old.busid())
        });
        let _ = take_quiet(&sent);

        // Plugged in afresh, as a changed setting does on the node's thread.
        let began = Instant::now();
        presenting.rebuild(&server, &options, NODE, &[dev.dev], &outputs);
        let took = began.elapsed();
        assert!(took < Duration::from_millis(250), "usbip wasn't waited for");
        let new = presenting.devices[&dev.dev].0.clone();
        assert_ne!(new.busid(), old.busid());
        // The old one takes nothing more to the controller.
        let _ = take_quiet(&sent);
        let _ = old_relay.send(Message::OutputReport {
            dev: dev.dev,
            report_type: 2,
            report: vec![9],
        });
        assert!(take_quiet(&sent).is_empty());
        wait_until("the new one is attached", || {
            attach.ports.lock().unwrap().contains_key(new.busid())
        });
        assert!(attach.plugs.wait_unplugged(Duration::ZERO));

        let log = std::fs::read_to_string(log).unwrap();
        let at = |what: &str| log.find(what).unwrap_or_else(|| panic!("{what}: {log}"));
        let attached = |busid: &str| format!("attach -r 127.0.0.1 -b {busid} --once");
        assert!(at(&format!("end {}", attached(old.busid()))) < at("start detach -p 7"));
        let stopped = format!("end attach -r 127.0.0.1 -b {} --stop", old.busid());
        assert!(at(&stopped) < at(&format!("start {}", attached(new.busid()))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_joycon_pair_is_never_held_even_after_reconnect_bluetooth() {
        let (server, options) = (Server::new(), options());
        let (outputs, _sent) = mpsc::channel();
        let mut presenting = Presenting::default();
        let shared = &options.shared;
        shared.node_attached(NODE, outputs.clone());
        shared
            .model()
            .node_found(NODE, blueteeth::web::model::Link::Usb);
        shared.model().node_hello(NODE, [0, 11, 2], 1, 4);
        let [left, right] = joycons();
        connect(&mut presenting, &server, &options, &left, &outputs);
        connect(&mut presenting, &server, &options, &right, &outputs);
        let address = blueteeth::web::model::address_text(&left.address);
        shared.reconnect_bluetooth(&address).unwrap();
        presenting.disconnected(&server, &options, NODE, 1, 0x16);
        assert!(lock_grace(&options.grace).is_empty());
    }

    // =========================================================================
    // Two Blueteeth computers in one process (docs/multi-computer.md)
    // =========================================================================

    use blueteeth::computers::JoinCode;
    use blueteeth::tunnel::message::Hello;
    use blueteeth::tunnel::net::NodeKey;

    const NODE_SERIAL: &str = "E6614C311B7A8B2C";

    /// One computer: its options, server, running nodes and listener on a
    /// free loopback port (with the join hook), as `update_wifi_listener`
    /// starts it.
    struct Computer {
        options: Options,
        listener: Listener,
        keys: Arc<KeyStore>,
    }

    impl Computer {
        fn dir(name: &str) -> PathBuf {
            std::env::temp_dir().join(format!("blueteeth-two-{name}-{}", std::process::id()))
        }

        fn new(name: &str, wifi_nodes: bool) -> Self {
            let dir = Self::dir(name);
            let _ = std::fs::remove_dir_all(&dir);
            Self::on(dir, wifi_nodes)
        }

        /// On what `dir` already holds.
        fn on(dir: PathBuf, wifi_nodes: bool) -> Self {
            let keys = Arc::new(KeyStore::new(dir));
            let mut options = options();
            options.keys = Some(keys.clone());
            options
                .shared
                .config()
                .patch_settings(&json!({"network": {"wifi_nodes": wifi_nodes}}))
                .unwrap();
            options.shared.start_computers(Some(keys.clone()));
            let signing_dir = keys.dir().join("signing");
            blueteeth::signing::create(&signing_dir).unwrap();
            options.shared.start_sharing(None, Some(signing_dir));
            let (server, active) = (Server::new(), ActiveNodes::default());
            wire_node_stopper(&options.shared, &active);
            let handler = {
                let options = options.clone();
                Arc::new(move |incoming: Incoming| {
                    run_wifi_node(incoming, &server, &options, &active);
                })
            };
            let hub = options.shared.computers().clone();
            let join: net::JoinHandler = Arc::new(move |stream, peer| hub.serve_join(stream, peer));
            let listener = Listener::start_with_join(
                "127.0.0.1:0".parse().unwrap(),
                keys.clone(),
                handler,
                Some(join),
                Arc::new(|_| true),
            )
            .unwrap();
            // Dialled back here, never on the default port (a real
            // service may be listening there).
            options
                .shared
                .computers()
                .set_listen_port(listener.local_addr().port());
            Self {
                options,
                listener,
                keys,
            }
        }

        fn shared(&self) -> &Shared {
            &self.options.shared
        }

        /// The device at `address` in this computer's window.
        fn device(&self, address: &[u8; 6]) -> Option<blueteeth::web::model::DeviceState> {
            let text = blueteeth::web::model::address_text(address);
            self.shared()
                .model()
                .devices
                .iter()
                .find(|d| d.address == text)
                .cloned()
        }

        fn settings(&self, patch: &serde_json::Value) {
            let mut config = self.shared().config();
            config.patch_settings(patch).unwrap();
            self.shared().player_rules_changed(&config);
            drop(config);
            self.shared().presentation_changed();
        }

        /// Removes every computer (stopping main's link threads) and the
        /// key folder.
        fn close(self) {
            let json = self
                .shared()
                .computers()
                .json(&|_| false, 0, Instant::now());
            for list in ["joined", "used_by"] {
                for entry in json[list].as_array().unwrap() {
                    let _ = self.shared().remove_computer(entry["id"].as_str().unwrap());
                }
            }
            drop(self.listener);
            let _ = std::fs::remove_dir_all(self.keys.dir());
        }
    }

    /// Waits up to 30 s for `done`.
    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting: {what}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// A node on Wi-Fi: answers the fence and the PINGs, sends what it's
    /// given, and hands on everything else it receives.
    struct FakeNode {
        send: Sender<Message>,
        got: mpsc::Receiver<Message>,
        /// Why its thread stopped, once it has.
        stopped: Arc<Mutex<Option<String>>>,
    }

    impl FakeNode {
        fn connect(address: SocketAddr, key: &NodeKey) -> Self {
            Self::connect_as(address, NODE_SERIAL, key)
        }

        fn connect_as(address: SocketAddr, serial: &str, key: &NodeKey) -> Self {
            // As a real node does: try again if the server turned it away
            // (at most two handshakes per address, and every test is on
            // 127.0.0.1).
            let mut tries = 0;
            let (mut reader, mut writer, stream) = loop {
                match net::connect_as_node(address, serial, key) {
                    Ok(link) => break link,
                    Err(e) => {
                        tries += 1;
                        assert!(tries < 20, "the node can't connect: {e:?}");
                        thread::sleep(Duration::from_millis(100));
                    }
                }
            };
            let (send, queue) = mpsc::channel::<Message>();
            let (handed, got) = mpsc::channel();
            let stopped = Arc::new(Mutex::new(None));
            let why = stopped.clone();
            thread::spawn(move || {
                let _stream = stream;
                let reason = Self::run(&mut reader, &mut writer, &queue, &handed);
                *why.lock().unwrap() = Some(reason);
            });
            Self { send, got, stopped }
        }

        /// Sends the queue and answers the session until the link ends;
        /// returns why it did.
        fn run(
            reader: &mut LinkReader,
            writer: &mut LinkWriter,
            queue: &mpsc::Receiver<Message>,
            handed: &Sender<Message>,
        ) -> String {
            loop {
                loop {
                    match queue.try_recv() {
                        Ok(message) => {
                            if let Err(e) = writer.send(&message) {
                                return format!("sending: {e}");
                            }
                        }
                        Err(mpsc::TryRecvError::Empty) => break,
                        Err(mpsc::TryRecvError::Disconnected) => return "the test ended".into(),
                    }
                }
                let frame = match reader.next(Instant::now() + Duration::from_millis(10)) {
                    Ok(Some(frame)) => frame,
                    Ok(None) => continue,
                    Err(e) => return format!("reading: {e}"),
                };
                let answer = match Message::decode(frame.kind, &frame.payload) {
                    Ok(Message::Ping { cookie }) => Some(Message::Pong {
                        cookie,
                        ping_time: frame.timestamp,
                    }),
                    Ok(Message::Sync) => Some(Message::Hello(Hello {
                        protocol_version: 1,
                        firmware: [0, 11, 11],
                        max_devices: 4,
                        max_payload: 2048,
                    })),
                    Ok(other) => {
                        let _ = handed.send(other);
                        None
                    }
                    Err(_) => None,
                };
                if let Some(answer) = answer {
                    if let Err(e) = writer.send(&answer) {
                        return format!("answering: {e}");
                    }
                }
            }
        }

        /// Hands `message` to the node, which must still be running.
        fn give(&self, message: Message) {
            if self.send.send(message).is_err() {
                panic!("the fake node stopped: {:?}", self.stopped.lock().unwrap());
            }
        }

        /// Whether an output report for `dev` arrived (since last asked).
        fn output_for(&self, dev: u8) -> bool {
            self.got
                .try_iter()
                .any(|m| matches!(m, Message::OutputReport { dev: d, .. } if d == dev))
        }
    }

    /// What a node with key slots keeps of one: its keys, or the fingerprint
    /// of the link key it was disabled with.
    #[derive(Clone)]
    enum Slot {
        Empty,
        InUse([u8; 32], [u8; 65]),
        Disabled([u8; 8]),
    }

    /// A Wi-Fi node with key slots (protocol/tunnel.md §20), as the firmware
    /// behaves: it says its slots after `SYNC`, when asked and after a change,
    /// and closes the link when its own slot changed. It dials `addresses` in
    /// turn until `stop`.
    struct SlotNode {
        slots: Arc<Mutex<Vec<Slot>>>,
        /// The slot of the link it has now, and the address.
        linked: Arc<Mutex<Option<(u8, SocketAddr)>>>,
        /// Closes the link, once.
        drop_link: Arc<AtomicBool>,
        stop: Arc<AtomicBool>,
    }

    impl SlotNode {
        fn start(addresses: Vec<SocketAddr>, first: (u8, [u8; 32], [u8; 65])) -> Self {
            let mut slots = vec![Slot::Empty; 8];
            slots[usize::from(first.0)] = Slot::InUse(first.1, first.2);
            let node = Self {
                slots: Arc::new(Mutex::new(slots)),
                linked: Arc::default(),
                drop_link: Arc::default(),
                stop: Arc::default(),
            };
            let (slots, linked) = (node.slots.clone(), node.linked.clone());
            let (drop_link, stop) = (node.drop_link.clone(), node.stop.clone());
            thread::spawn(move || {
                for address in addresses.iter().cycle() {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    if let Some((slot, mut reader, mut writer)) = Self::dial(*address, &slots) {
                        *linked.lock().unwrap() = Some((slot, *address));
                        let closed = || {
                            stop.load(Ordering::Relaxed) || drop_link.swap(false, Ordering::Relaxed)
                        };
                        Self::session(slot, &mut reader, &mut writer, &slots, &closed);
                        *linked.lock().unwrap() = None;
                    }
                    thread::sleep(Duration::from_millis(60));
                }
            });
            node
        }

        /// Connects with link version 3: the service names the slot.
        fn dial(
            address: SocketAddr,
            slots: &Mutex<Vec<Slot>>,
        ) -> Option<(u8, LinkReader, LinkWriter)> {
            use std::io::{Read, Write};
            let mut nonce = [0; net::NONCE_LEN];
            getrandom::fill(&mut nonce).unwrap();
            let ephemeral = net::Ephemeral::generate().unwrap();
            let public = *ephemeral.public();
            let mut stream = std::net::TcpStream::connect(address).ok()?;
            let hello = net::encode_hello(net::LINK_VERSION_3, NODE_SERIAL, &nonce).unwrap();
            stream.write_all(&[&hello[..], &public[..]].concat()).ok()?;
            let mut answer = [0; net::ANSWER_V3_LEN];
            stream.read_exact(&mut answer).ok()?;
            let theirs: [u8; 16] = answer[..16].try_into().unwrap();
            let their_public: [u8; 32] = answer[16..48].try_into().unwrap();
            let slot = answer[48];
            let Slot::InUse(key, _) = slots.lock().unwrap()[usize::from(slot)].clone() else {
                return None;
            };
            let shared = ephemeral.agree(&their_public).unwrap();
            let keys = net::SessionKeys::derive_v3(
                &NodeKey::from_bytes(key),
                &nonce,
                &theirs,
                &shared,
                &public,
                &their_public,
                slot,
            );
            stream
                .set_read_timeout(Some(Duration::from_millis(10)))
                .unwrap();
            let reader = net::RecordRead::new(stream.try_clone().ok()?, keys.service_to_node());
            let writer = net::RecordWrite::new(stream, keys.node_to_service());
            let (reader, writer) = link::from_streams(reader, writer);
            Some((slot, reader, writer))
        }

        fn report(own: u8, slots: &[Slot]) -> Message {
            use blueteeth::computers::cluster::fingerprint;
            use blueteeth::tunnel::message::SLOT_COUNT;
            let mut all = [SlotInfo::EMPTY; SLOT_COUNT];
            for (info, slot) in all.iter_mut().zip(slots) {
                match slot {
                    Slot::Empty => {}
                    Slot::InUse(key, signing) => {
                        info.state = 1;
                        info.link_fingerprint = fingerprint(key);
                        info.signing_fingerprint = fingerprint(signing);
                    }
                    Slot::Disabled(link) => {
                        info.state = 2;
                        info.link_fingerprint = *link;
                    }
                }
            }
            Message::Slots {
                link_slot: own,
                slots: Box::new(all),
            }
        }

        fn session(
            own: u8,
            reader: &mut LinkReader,
            writer: &mut LinkWriter,
            slots: &Mutex<Vec<Slot>>,
            closed: &dyn Fn() -> bool,
        ) {
            use blueteeth::computers::cluster::fingerprint;
            while !closed() {
                let frame = match reader.next(Instant::now() + Duration::from_millis(10)) {
                    Ok(Some(frame)) => frame,
                    Ok(None) => continue,
                    Err(_) => return,
                };
                let mut slots = slots.lock().unwrap();
                let mut changed = None;
                let mut answers = Vec::new();
                match Message::decode(frame.kind, &frame.payload) {
                    Ok(Message::Ping { cookie }) => answers.push(Message::Pong {
                        cookie,
                        ping_time: frame.timestamp,
                    }),
                    Ok(Message::Sync) => {
                        answers.push(Message::Hello(Hello {
                            protocol_version: 1,
                            firmware: [0, 13, 2],
                            max_devices: 4,
                            max_payload: 2048,
                        }));
                        answers.push(Self::report(own, &slots));
                    }
                    Ok(Message::SlotsGet) => answers.push(Self::report(own, &slots)),
                    Ok(Message::SlotSet { slot, keys }) => {
                        let bytes = keys.as_bytes();
                        let link: [u8; 32] = bytes[..32].try_into().unwrap();
                        let signing = bytes[32..].try_into().unwrap();
                        let at = &mut slots[usize::from(slot)];
                        let refused =
                            matches!(at, Slot::Disabled(print) if *print == fingerprint(&link));
                        if !refused {
                            *at = Slot::InUse(link, signing);
                        }
                        changed = Some((slot, if refused { 2 } else { 0 }));
                    }
                    Ok(Message::SlotDisable { slot }) => {
                        let used = slots
                            .iter()
                            .filter(|s| matches!(s, Slot::InUse(..)))
                            .count();
                        let at = &mut slots[usize::from(slot)];
                        let status = match at {
                            Slot::InUse(key, _) if used > 1 => {
                                *at = Slot::Disabled(fingerprint(key));
                                0
                            }
                            Slot::InUse(..) => 3,
                            _ => 5,
                        };
                        changed = Some((slot, status));
                    }
                    _ => {}
                }
                if let Some((slot, status)) = changed {
                    answers.push(Message::SlotResult {
                        slot,
                        status,
                        counter: 1,
                    });
                    answers.push(Self::report(own, &slots));
                }
                drop(slots);
                for answer in answers {
                    if writer.send(&answer).is_err() {
                        return;
                    }
                }
                if changed == Some((own, 0)) {
                    return;
                }
            }
        }

        /// Whether the node has `computer`'s keys in its slot, in use.
        fn has(&self, computer: &Computer) -> bool {
            let public = blueteeth::signing::public_key(&computer.keys.dir().join("signing"));
            let key = computer.keys.key(NODE_SERIAL).ok().flatten();
            matches!(
                &self.slots.lock().unwrap()[usize::from(computer.keys.own_slot())],
                Slot::InUse(link, signing)
                    if Some(*signing) == public && key.is_some_and(|k| k.as_bytes() == link)
            )
        }

        fn in_use(&self) -> usize {
            let slots = self.slots.lock().unwrap();
            slots
                .iter()
                .filter(|s| matches!(s, Slot::InUse(..)))
                .count()
        }

        /// Whether it's linked to the server listening on `address`.
        fn linked_to(&self, address: SocketAddr) -> bool {
            self.linked
                .lock()
                .unwrap()
                .is_some_and(|(_, at)| at == address)
        }

        fn drop_link(&self) {
            self.drop_link.store(true, Ordering::Relaxed);
        }
    }

    impl Drop for SlotNode {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
        }
    }

    #[test]
    fn a_linked_node_follows_new_keys_and_is_never_cut_off() {
        let main = Computer::new("rkmain", true);
        let desk = Computer::new("rkdesk", true);
        let lost = Computer::new("rklost", true);
        let hub = |c: &Computer| c.shared().computers().clone();
        let public =
            |c: &Computer| blueteeth::signing::public_key(&c.keys.dir().join("signing")).unwrap();
        let node_key = main.keys.key_or_new(NODE_SERIAL).unwrap();
        for other in [&desk, &lost] {
            let (code, _) = hub(&main).open_code().unwrap();
            hub(other).join(main.listener.local_addr(), &code).unwrap();
        }
        wait_until("three slots, the same everywhere", || {
            let slots =
                |c: &Computer| -> Vec<_> { hub(c).members().values().map(|m| m.slot).collect() };
            let mine = slots(&main);
            mine.len() == 3
                && mine.iter().all(Option::is_some)
                && slots(&desk) == mine
                && slots(&lost) == mine
        });
        let node = SlotNode::start(
            vec![main.listener.local_addr()],
            (0, *node_key.as_bytes(), public(&main)),
        );
        wait_until("every server's keys on the node", || {
            node.has(&main) && node.has(&desk) && node.has(&lost)
        });

        // One server is lost while main holds the node: all make new keys, and
        // the node has them at once, and nothing of the lost one's.
        let lost_id = hub(&lost).this().0;
        let lost_slot = usize::from(lost.keys.own_slot());
        assert!(hub(&main).remove_member(&lost_id, true).is_some());
        wait_until("the new keys of the two that stay, and only those", || {
            // ...and the one every server shares.
            node.has(&main) && node.has(&desk) && node.in_use() == 3
        });
        assert!(matches!(
            node.slots.lock().unwrap()[lost_slot],
            Slot::Disabled(_)
        ));
        wait_until("linked with the new keys", || {
            node.linked_to(main.listener.local_addr())
        });
        assert!(main.keys.old_keys(NODE_SERIAL).is_empty());

        // New keys while it isn't linked: it comes back with the ones it has.
        node.stop.store(true, Ordering::Relaxed);
        wait_until("main lost the node", || {
            main.shared()
                .model()
                .node_link(NODE_SERIAL)
                .is_none_or(|(_, f)| f.is_none())
        });
        hub(&main).rotate_own().unwrap();
        hub(&main).rotate_own().unwrap();
        let (slot, key, signing) = node
            .slots
            .lock()
            .unwrap()
            .iter()
            .enumerate()
            .find_map(|(n, s)| match s {
                Slot::InUse(key, signing) if *signing != public(&desk) => {
                    Some((u8::try_from(n).unwrap(), *key, *signing))
                }
                _ => None,
            })
            .unwrap();
        let back = SlotNode::start(vec![main.listener.local_addr()], (slot, key, signing));
        wait_until("the node back, with main's new keys", || {
            back.has(&main) && back.linked_to(main.listener.local_addr())
        });
        back.drop_link();
        wait_until("and linked with them", || {
            main.keys.old_keys(NODE_SERIAL).is_empty()
                && back
                    .linked
                    .lock()
                    .unwrap()
                    .is_some_and(|(slot, _)| slot == main.keys.own_slot())
        });
        drop(back);
        main.close();
        desk.close();
        lost.close();
    }

    #[test]
    fn a_node_let_go_to_its_home_server_isnt_taken_back_meanwhile() {
        let main = Computer::new("hmmain", true);
        let desk = Computer::new("hmdesk", true);
        let hub = |c: &Computer| c.shared().computers().clone();
        let (code, _) = hub(&main).open_code().unwrap();
        hub(&desk).join(main.listener.local_addr(), &code).unwrap();
        let desk_id = hub(&desk).this().0;
        let key = main.keys.key_or_new(NODE_SERIAL).unwrap();
        let at = main.listener.local_addr();
        let on_main = || {
            let model = main.shared().model();
            model
                .nodes
                .iter()
                .any(|n| n.serial == NODE_SERIAL && n.plugged_in)
        };
        let node = FakeNode::connect(at, &key);
        wait_until("main has the node", on_main);
        wait_until("the desk is linked", || {
            hub(&main).leaves_for_home(NODE_SERIAL, Some(desk_id.as_str()))
        });
        let home = |id: Option<&str>| {
            main.shared()
                .edit_settings_anyway(|c| c.set_node_home(NODE_SERIAL, id));
        };
        home(Some(&desk_id));
        wait_until("main lets it go", || !on_main());
        // It calls the last address every 3 s, and listens for another
        // server's beacon only after 10 s without a link.
        for _ in 0..3 {
            assert!(net::connect_as_node(at, NODE_SERIAL, &key).is_err());
        }
        home(None);
        let back = FakeNode::connect(at, &key);
        wait_until("with no home, main takes it", on_main);
        drop((node, back));
        main.close();
        desk.close();
    }

    #[test]
    fn a_paused_server_shares_nothing_until_its_resumed_but_stays_managed() {
        let main = Computer::new("psmain", true);
        let desk = Computer::new("psdesk", true);
        let hub = |c: &Computer| c.shared().computers().clone();
        let (code, _) = hub(&main).open_code().unwrap();
        hub(&desk).join(main.listener.local_addr(), &code).unwrap();
        let (main_id, desk_id) = (hub(&main).this().0, hub(&desk).this().0);
        let rumble = |c: &Computer| c.shared().config().settings.controllers.rumble;
        let set = |c: &Computer, v: u8| c.settings(&json!({"controllers": {"rumble": v}}));
        let slots = |c: &Computer| c.shared().config().settings.players.slots;
        wait_until("the desk shares main's settings", || {
            set(&main, 40);
            rumble(&desk) == 40
        });
        let member = |on: &Computer, id: &str| {
            let state = on.shared().state_now();
            let members = state["computers"]["cluster"]["members"].as_array().unwrap();
            members.iter().find(|m| m["id"] == id).cloned().unwrap()
        };
        let pad = [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1];
        let plays_at = |on: &Computer, id: &str| {
            let mut config = on.shared().config().clone();
            config.settings.computers.default = id.to_owned();
            hub(on).target(&config, &pad, Instant::now())
        };
        assert_eq!(plays_at(&main, &desk_id), Target::On(desk_id.clone()));

        // Paused from main: the desk hears of it, and so does its window.
        assert!(hub(&main).set_paused("RC00000000000000", true).is_err());
        hub(&main).set_paused(&desk_id, true).unwrap();
        wait_until("the desk knows it's paused", || hub(&desk).paused());
        assert_eq!(member(&desk, &desk_id)["paused"], true);
        assert_eq!(member(&main, &desk_id)["paused"], true);
        assert_eq!(member(&main, &main_id)["paused"], false);
        set(&main, 50);
        desk.settings(&json!({"players": {"slots": 6}}));
        thread::sleep(Duration::from_secs(4));
        assert_eq!((rumble(&main), rumble(&desk)), (50, 40), "not shared");
        assert_ne!(slots(&main), 6, "nor the other way");
        assert_eq!(plays_at(&main, &desk_id), Target::Here, "as if it were off");
        assert_eq!(plays_at(&desk, &main_id), Target::Here);
        // Main takes its nodes on Wi-Fi, and doesn't let go of its own.
        assert!(hub(&desk).leaves_for_home(NODE_SERIAL, None));
        assert!(!hub(&main).leaves_for_home(NODE_SERIAL, None));
        // Its link is up, and it can still be seen and asked.
        assert_eq!(member(&main, &desk_id)["state"], "connected");
        assert_eq!(
            member(&main, &desk_id)["version"],
            env!("CARGO_PKG_VERSION")
        );

        // Resumed, on the desk itself: both sides' changes are shared.
        hub(&desk).set_paused(&desk_id, false).unwrap();
        wait_until("shared again", || {
            !hub(&main).link_paused(&desk_id) && rumble(&desk) == 50 && slots(&main) == 6
        });
        assert_eq!(plays_at(&main, &desk_id), Target::On(desk_id.clone()));

        // The desk plays no devices, said on main: neither sends any there.
        let pad_text = address(&pad);
        main.shared()
            .patch_device(&pad_text, &json!({"computer": desk_id}), "test")
            .unwrap();
        main.settings(&json!({"computers": {"default": desk_id}}));
        main.shared().set_server_plays(&desk_id, false).unwrap();
        wait_until("the desk knows it plays none", || {
            !hub(&desk).plays_devices("this")
                && desk.shared().config().settings.computers.default == main_id
        });
        assert_eq!(main.shared().config().settings.computers.default, "this");
        assert_eq!(main.shared().config().device(&pad_text).computer, "default");
        assert_eq!(member(&desk, &desk_id)["plays_devices"], false);
        assert_eq!(plays_at(&main, &desk_id), Target::Here, "an older choice");
        assert_eq!(plays_at(&desk, "this"), Target::On(main_id.clone()));
        let refused = main
            .shared()
            .patch_device(&pad_text, &json!({"computer": desk_id}), "test")
            .unwrap_err();
        assert_eq!(refused.status, 409);
        assert!(desk.shared().check_plays("this").is_err());
        let last = main.shared().set_server_plays(&main_id, false);
        assert_eq!(last.unwrap_err().status, 409, "one has to play");
        // Allowed again, on the desk.
        desk.shared().set_server_plays(&desk_id, true).unwrap();
        wait_until("main knows it plays again", || {
            plays_at(&main, &desk_id) == Target::On(desk_id.clone())
        });
        main.close();
        desk.close();
    }

    #[test]
    fn a_node_that_was_off_when_a_server_joined_links_to_it() {
        let main = Computer::new("shmain", true);
        let hub = |c: &Computer| c.shared().computers().clone();
        let public =
            |c: &Computer| blueteeth::signing::public_key(&c.keys.dir().join("signing")).unwrap();
        let join = |other: &Computer| {
            let (code, _) = hub(&main).open_code().unwrap();
            hub(other).join(main.listener.local_addr(), &code).unwrap();
        };
        let desk = Computer::new("shdesk", true);
        join(&desk);
        let node_key = main.keys.key_or_new(NODE_SERIAL).unwrap();
        let address = main.listener.local_addr();
        let node = SlotNode::start(vec![address], (0, *node_key.as_bytes(), public(&main)));
        let shared = |node: &SlotNode| match &node.slots.lock().unwrap()[7] {
            Slot::InUse(key, signing) => Some((7, *key, *signing)),
            _ => None,
        };
        wait_until("the shared key on the node", || {
            shared(&node).is_some() && node.has(&desk)
        });
        let kept = shared(&node).unwrap();
        // Off; then another server joins, which it has never been linked to.
        node.stop.store(true, Ordering::Relaxed);
        drop(node);
        let den = Computer::new("shden", true);
        join(&den);
        wait_until("the den knows the node", || {
            !den.keys.shared_serials().is_empty()
        });
        assert!(
            den.keys.key(NODE_SERIAL).unwrap().is_none(),
            "never held it"
        );

        let node = SlotNode::start(vec![den.listener.local_addr()], kept);
        wait_until("linked to the den, with keys of its own", || {
            node.linked_to(den.listener.local_addr()) && node.has(&den)
        });
        den.close();
        main.close();
        desk.close();
    }

    #[test]
    fn a_node_removed_on_one_server_is_gone_from_every_server_and_set_up_again_by_usb() {
        use blueteeth::web::model::Link as ModelLink;
        let main = Computer::new("rmmain", true);
        let desk = Computer::new("rmdesk", true);
        let hub = |c: &Computer| c.shared().computers().clone();
        let (code, _) = hub(&main).open_code().unwrap();
        hub(&desk).join(main.listener.local_addr(), &code).unwrap();
        let (main_id, _) = hub(&main).this();
        let window =
            |c: &Computer| http::Window::new(c.options.shared.clone(), "t".repeat(32), 47_800);
        let ask = |w: &http::Window, method: &str, url: &str| {
            let request = http::Incoming {
                method: method.into(),
                url: url.into(),
                headers: vec![
                    ("Host".into(), "127.0.0.1:47800".into()),
                    (http::TOKEN_HEADER.into(), "t".repeat(32)),
                ],
                body: Vec::new(),
                body_too_large: false,
                passed_on: false,
            };
            match w.handle(&request) {
                http::Reply::Answer(a) => (a.status, String::from_utf8_lossy(&a.body).into_owned()),
                http::Reply::Events => (0, String::new()),
            }
        };
        let (main_window, desk_window) = (window(&main), window(&desk));
        let listed = |w: &http::Window| {
            let state = w.state_json();
            state["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n["serial"] == NODE_SERIAL)
        };
        let forget = format!("/api/v1/nodes/{NODE_SERIAL}/forget");

        // Main holds the node over Wi-Fi; the desk has an old key for it, and
        // the owner named it (a setting every server has).
        let node_key = main.keys.key_or_new(NODE_SERIAL).unwrap();
        desk.keys.key_or_new(NODE_SERIAL).unwrap();
        main.shared()
            .edit_settings_anyway(|c| c.set_node_name(NODE_SERIAL, Some("Den")));
        let node = FakeNode::connect(main.listener.local_addr(), &node_key);
        wait_until("main holds it, and the desk lists it and its name", || {
            main.shared()
                .model()
                .nodes
                .iter()
                .any(|n| n.serial == NODE_SERIAL && n.plugged_in)
                && hub(&desk).known_nodes() == [NODE_SERIAL]
                && desk.shared().config().nodes.contains_key(NODE_SERIAL)
                && desk_window.state_json()["nodes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|n| {
                        n["serial"] == NODE_SERIAL
                            && n["held_by"]["id"] == main_id
                            && n["plugged_in"] == true
                    })
        });

        // Its entry removed while the session runs: its next PONG puts it right.
        main.shared()
            .model()
            .nodes
            .retain(|n| n.serial != NODE_SERIAL);
        wait_until("it shows online again", || {
            main.shared()
                .model()
                .nodes
                .iter()
                .any(|n| n.serial == NODE_SERIAL && n.plugged_in && n.link == ModelLink::Wifi)
        });

        // Main's own adapters, asked of the desk's window.
        let (status, text) = ask(
            &desk_window,
            "GET",
            &format!("/api/v1/computers/{main_id}/adapters"),
        );
        assert_eq!(status, 200, "{text}");
        assert!(text.contains("supported"), "{text}");
        let stranger = format!("/api/v1/computers/{}/adapters", "0".repeat(main_id.len()));
        assert_ne!(ask(&desk_window, "GET", &stranger).0, 200);

        // Asked of the desk's window: passed on to main, which ends the
        // session first.
        let (status, text) = ask(&desk_window, "POST", &forget);
        assert_eq!(status, 200, "{text}");
        wait_until("its session ended", || {
            node.stopped.lock().unwrap().is_some()
        });
        for c in [&main, &desk] {
            wait_until(
                "gone from the settings, the keys and the cluster's list",
                || {
                    !c.keys.has_node_files(NODE_SERIAL)
                        && hub(c).known_nodes().is_empty()
                        && !c.shared().config().nodes.contains_key(NODE_SERIAL)
                        && c.shared()
                            .model()
                            .nodes
                            .iter()
                            .all(|n| n.serial != NODE_SERIAL)
                },
            );
        }
        // And it stays gone from both windows (no offline entry, no status
        // from before it), also after the servers have talked again.
        thread::sleep(Duration::from_secs(5));
        assert!(!listed(&main_window) && !listed(&desk_window));
        assert!(hub(&main).known_nodes().is_empty() && hub(&desk).known_nodes().is_empty());
        assert_eq!(
            ask(&main_window, "POST", &forget).0,
            404,
            "nothing to remove now"
        );

        // Plugged into the desk by USB and set up afresh: it is listed again
        // with the new key, which the removal of before never takes.
        let fresh = NodeKey::generate().unwrap();
        desk.shared()
            .model()
            .node_found(NODE_SERIAL, ModelLink::Usb);
        usb_contact(&desk.options, NODE_SERIAL);
        desk.keys.set_key(NODE_SERIAL, &fresh).unwrap();
        wait_until("listed on both servers again", || {
            hub(&main).known_nodes() == [NODE_SERIAL] && hub(&desk).known_nodes() == [NODE_SERIAL]
        });
        thread::sleep(Duration::from_secs(3));
        assert_eq!(
            desk.keys.key(NODE_SERIAL).unwrap(),
            Some(fresh),
            "the new key stays"
        );
        assert!(listed(&desk_window) && listed(&main_window));
        // On USB it can't be removed from any window until it's unplugged.
        let (status, text) = ask(&main_window, "POST", &forget);
        assert_eq!(status, 409, "{text}");
        assert!(text.contains("Unplug the node"), "{text}");
        main.close();
        desk.close();
    }

    #[test]
    fn a_settings_file_that_cant_be_read_is_kept_beside_the_next() {
        let dir = std::env::temp_dir().join(format!("blueteeth-badtoml-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        for n in ["config.toml.bad", "config.toml.bad-2"] {
            std::fs::write(&path, format!("[players\nslots = 8 # {n}")).unwrap();
            let (config, saved_to) = load_settings(Some(path.clone()));
            assert_eq!(config, Config::default());
            assert_eq!(saved_to, Some(path.clone()));
            assert!(!path.exists());
            assert!(std::fs::read_to_string(dir.join(n)).unwrap().contains(n));
        }
        // None there at all: nothing to keep.
        let (_, saved_to) = load_settings(Some(path.clone()));
        assert_eq!(saved_to, Some(path));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn servers_that_missed_their_introduction_are_linked_later() {
        let main = Computer::new("mend-main", false);
        let desk = Computer::new("mend-desk", false);
        let den = Computer::new("mend-den", false);
        let hub = |c: &Computer| c.shared().computers().clone();
        for joining in [&desk, &den] {
            let (code, _) = hub(&main).open_code().unwrap();
            hub(joining)
                .join(main.listener.local_addr(), &code)
                .unwrap();
        }
        let ((desk_id, _), (den_id, _)) = (hub(&desk).this(), hub(&den).this());
        let linked = || {
            desk.keys.computer_key(&den_id).unwrap().is_some()
                && den.keys.computer_key(&desk_id).unwrap().is_some()
        };
        let member = |on: &Computer, id: &str| {
            hub(on)
                .members()
                .get(id)
                .is_some_and(|m| !m.removed && m.slot.is_some())
        };
        wait_until("all three linked", || {
            linked() && member(&desk, &den_id) && member(&den, &desk_id)
        });

        // As if that introduction had failed: both are members, without a link.
        hub(&desk).remove(&den_id);
        hub(&den).remove(&desk_id);
        assert!(!linked());
        hub(&main).set_mend_after(Duration::from_millis(500));
        wait_until("linked again, through main", linked);
        assert!(member(&desk, &den_id) && member(&den, &desk_id));
        for c in [main, desk, den] {
            c.close();
        }
    }

    #[test]
    fn a_cluster_claims_slots_introduces_members_and_keeps_node_slots() {
        use blueteeth::computers::cluster::{fingerprint, SlotUse};
        use blueteeth::tunnel::message::{SlotInfo, SLOT_COUNT};
        let main = Computer::new("c3main", true);
        let desk = Computer::new("c3desk", false);
        let den = Computer::new("c3den", false);
        let hub = |c: &Computer| c.shared().computers().clone();
        let public =
            |c: &Computer| blueteeth::signing::public_key(&c.keys.dir().join("signing")).unwrap();
        let slot_of = |on: &Computer, id: &str| hub(on).members().get(id).and_then(|m| m.slot);
        // Main held a node before clusters.
        let node_key = main.keys.key_or_new(NODE_SERIAL).unwrap();
        let (main_id, _) = hub(&main).this();

        // The desk joins: each claims its own slot (main keeps 0).
        let (code, _) = hub(&main).open_code().unwrap();
        hub(&desk).join(main.listener.local_addr(), &code).unwrap();
        let (desk_id, _) = hub(&desk).this();
        wait_until("both slots claimed", || {
            let (a, b) = (slot_of(&main, &main_id), slot_of(&main, &desk_id));
            a.is_some() && b.is_some() && a != b && slot_of(&desk, &desk_id) == b
        });
        assert_eq!(main.keys.own_slot(), 0, "main kept its slot");

        // The den joins through main and is introduced to the desk; joining
        // again while in the cluster is refused.
        let (code, _) = hub(&main).open_code().unwrap();
        hub(&den).join(main.listener.local_addr(), &code).unwrap();
        let (den_id, _) = hub(&den).this();
        let (code, _) = hub(&desk).open_code().unwrap();
        assert!(hub(&den).join(desk.listener.local_addr(), &code).is_err());
        hub(&desk).cancel_code();
        wait_until("the den and the desk linked", || {
            desk.keys.computer_key(&den_id).unwrap().is_some()
                && den.keys.key(&desk_id).unwrap().is_some()
        });
        wait_until("three slots, the same everywhere", || {
            let slots: Vec<_> = [&main_id, &desk_id, &den_id]
                .iter()
                .map(|id| slot_of(&main, id))
                .collect();
            slots.iter().all(Option::is_some)
                && slots[0] != slots[1]
                && slots[1] != slots[2]
                && slots[0] != slots[2]
                && [&desk, &den].iter().all(|c| {
                    [&main_id, &desk_id, &den_id]
                        .iter()
                        .all(|id| slot_of(c, id) == slot_of(&main, id))
                })
        });
        let desk_slot = slot_of(&main, &desk_id).unwrap();
        let den_slot = slot_of(&main, &den_id).unwrap();

        // A node with only main's slot: main fills the desk's and the
        // den's, with their keys.
        let node = FakeNode::connect(main.listener.local_addr(), &node_key);
        let report = |slots: &[(u8, [u8; 8], [u8; 8])]| {
            let mut all = [SlotInfo::EMPTY; SLOT_COUNT];
            for (n, link, signing) in slots {
                all[usize::from(*n)] = SlotInfo {
                    state: 1,
                    counter: 1,
                    changed_by: 0,
                    link_fingerprint: *link,
                    signing_fingerprint: *signing,
                };
            }
            Message::Slots {
                link_slot: 0,
                slots: Box::new(all),
            }
        };
        let main_entry = (
            0,
            fingerprint(node_key.as_bytes()),
            fingerprint(&public(&main)),
        );
        let wait_for = |what: &str, want: &dyn Fn(&Message) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                assert!(Instant::now() < deadline, "timed out waiting: {what}");
                if let Ok(m) = node.got.recv_timeout(Duration::from_millis(50)) {
                    if want(&m) {
                        return m;
                    }
                }
            }
        };
        wait_until("the node linked to main", || {
            main.shared()
                .model()
                .node_link(NODE_SERIAL)
                .is_some_and(|(_, firmware)| firmware.is_some())
        });
        node.give(report(&[main_entry]));
        let mut filled = std::collections::BTreeMap::new();
        while filled.len() < 2 {
            if let Message::SlotSet { slot, keys } =
                // The one every server shares comes too, from main itself.
                wait_for(
                    "the fills",
                    &|m| matches!(m, Message::SlotSet { slot, .. } if *slot != 7),
                )
            {
                filled.insert(slot, keys.as_bytes().to_vec());
            }
        }
        for (computer, slot) in [(&desk, desk_slot), (&den, den_slot)] {
            let bytes = &filled[&slot];
            let link = computer.keys.key(NODE_SERIAL).unwrap().unwrap();
            assert_eq!(&bytes[..32], link.as_bytes(), "its link key");
            assert_eq!(&bytes[32..], public(computer).as_slice(), "its signing key");
        }
        // The desk's window shows main's node, held by main, and passes a
        // node action on to main, which answers as its own window would.
        let window =
            |c: &Computer| http::Window::new(c.options.shared.clone(), "t".repeat(32), 47_800);
        let ask = |w: &http::Window, method: &str, url: &str| {
            let request = http::Incoming {
                method: method.into(),
                url: url.into(),
                headers: vec![
                    ("Host".into(), "127.0.0.1:47800".into()),
                    (http::TOKEN_HEADER.into(), "t".repeat(32)),
                ],
                body: Vec::new(),
                body_too_large: false,
                passed_on: false,
            };
            match w.handle(&request) {
                http::Reply::Answer(a) => (a.status, String::from_utf8_lossy(&a.body).into_owned()),
                http::Reply::Events => (0, String::new()),
            }
        };
        let (main_window, desk_window) = (window(&main), window(&desk));
        wait_until("main's node in the desk's window", || {
            let state = desk_window.state_json();
            state["nodes"].as_array().unwrap().iter().any(|n| {
                n["serial"] == NODE_SERIAL
                    && n["plugged_in"] == true
                    && n["held_by"]["id"] == main_id
            })
        });
        let url = format!("/api/v1/nodes/{NODE_SERIAL}/identify");
        let direct = ask(&main_window, "POST", &url);
        assert_eq!(ask(&desk_window, "POST", &url), direct, "passed on to main");
        let alone = ask(
            &window(&den),
            "POST",
            "/api/v1/nodes/0000000000000000/identify",
        );
        assert_ne!(alone, direct, "an unknown node is answered here");
        // Only node actions are run for another server.
        let refused = hub(&desk).forward_request(&main_id, "PATCH", "/api/v1/settings", b"{}");
        assert_eq!(refused.map(|(status, _)| status), Ok(403));
        // Upgrading is passed on too (this test program wasn't installed, so
        // main says it can't), but not upgrading every server.
        wait_until("main says whether it can be upgraded", || {
            let all = hub(&desk).remote_status();
            all.iter()
                .any(|(id, _, s)| *id == main_id && s["upgrade"]["why_not"].is_string())
        });
        let (status, said) = hub(&desk)
            .forward_request(&main_id, "POST", "/api/v1/upgrade", b"{}")
            .unwrap();
        let said = String::from_utf8_lossy(&said).into_owned();
        assert_eq!(status, 409, "{said}");
        assert!(said.contains("Blueteeth"), "{said}");
        let refused = hub(&desk).forward_request(&main_id, "POST", "/api/v1/upgrade/all", b"{}");
        assert_eq!(refused.map(|(status, _)| status), Ok(403));
        // A sign-in code main shows signs a browser in at the desk, once.
        for window in [&main_window, &desk_window] {
            window.lan().set_status(
                blueteeth::web::lan::Status {
                    running: true,
                    names: vec!["192.0.2.1".into()],
                    ..blueteeth::web::lan::Status::default()
                },
                None,
            );
        }
        let sign_in = |w: &http::Window, code: &str| {
            let request = http::Incoming {
                method: "POST".into(),
                url: "/api/v1/lan/sign-in".into(),
                headers: vec![
                    ("Host".into(), "192.0.2.1:47801".into()),
                    ("Origin".into(), "https://192.0.2.1:47801".into()),
                ],
                body: json!({ "code": code }).to_string().into_bytes(),
                body_too_large: false,
                passed_on: false,
            };
            match w.handle_lan(&request, "192.0.2.9".parse().unwrap()) {
                http::Reply::Answer(a) => (a.status, String::from_utf8_lossy(&a.body).into_owned()),
                http::Reply::Events => (0, String::new()),
            }
        };
        let (status, shown) = ask(&main_window, "POST", "/api/v1/lan/code");
        assert_eq!(status, 200, "{shown}");
        let shown: serde_json::Value = serde_json::from_str(&shown).unwrap();
        let code = shown["code"].as_str().unwrap();
        let wrong = if code == "000000" { "000001" } else { "000000" };
        let (status, said) = sign_in(&desk_window, wrong);
        assert!(status == 403 && said.contains("4 more tries"), "{said}");
        assert_eq!(sign_in(&desk_window, code).0, 200, "main's code");
        assert_eq!(desk_window.lan().sessions(SystemTime::now()).len(), 1);
        assert!(main_window.lan().sessions(SystemTime::now()).is_empty());
        let (status, said) = sign_in(&desk_window, code);
        assert!(status == 403 && said.contains("No code is open"), "{said}");

        // Node homes: main lets the node go to the desk (connected), not to
        // itself or to no one.
        assert!(hub(&main).leaves_for_home(NODE_SERIAL, Some(desk_id.as_str())));
        assert!(!hub(&main).leaves_for_home(NODE_SERIAL, Some(main_id.as_str())));
        assert!(!hub(&main).leaves_for_home(NODE_SERIAL, None));

        let entry = |computer: &Computer, slot: u8| {
            let link = computer.keys.key(NODE_SERIAL).unwrap().unwrap();
            (
                slot,
                fingerprint(link.as_bytes()),
                fingerprint(&public(computer)),
            )
        };
        let (desk_entry, den_entry) = (entry(&desk, desk_slot), entry(&den, den_slot));

        // The den is lost: removed on the desk, its slot disabled; main
        // disables it on the node and drops its link.
        let removed = hub(&desk).remove_member(&den_id, false);
        assert!(removed.is_some());
        wait_until("the den's slot disabled on main", || {
            matches!(
                hub(&main).slot_uses()[usize::from(den_slot)],
                SlotUse::Disabled { .. } // Windows refuses reading a file that's being deleted: not yet.
            ) && matches!(main.keys.computer_key(&den_id), Ok(None))
        });
        node.give(report(&[main_entry, desk_entry, den_entry]));
        wait_for(
            "the den's slot disabled",
            &|m| matches!(m, Message::SlotDisable { slot } if *slot == den_slot),
        );

        // New keys for the desk, asked from main: a new slot, the old one
        // disabled, and the node gets both changes.
        let old_public = public(&desk);
        hub(&main).rotate(&desk_id).unwrap();
        wait_until("the desk on a new slot", || {
            slot_of(&main, &desk_id).is_some_and(|s| s != desk_slot)
                && matches!(
                    hub(&main).slot_uses()[usize::from(desk_slot)],
                    SlotUse::Disabled { .. }
                )
        });
        assert_ne!(public(&desk), old_public, "a new signing key");
        let new_slot = slot_of(&main, &desk_id).unwrap();
        node.give(report(&[main_entry, desk_entry]));
        // The fill comes when the desk answers, so the disable may come first.
        let (mut set, mut disabled) = (false, false);
        while !(set && disabled) {
            match wait_for("the desk's new slot filled and old one disabled", &|m| {
                matches!(m, Message::SlotSet { .. } | Message::SlotDisable { .. })
            }) {
                Message::SlotSet { slot, .. } if slot == new_slot => set = true,
                Message::SlotDisable { slot } if slot == desk_slot => disabled = true,
                _ => {}
            }
        }

        // Failover: main goes away; the node links to the desk with the
        // key the desk gave it for its own slot, and the desk takes it.
        drop(node);
        wait_until("main lost the node", || {
            main.shared()
                .model()
                .node_link(NODE_SERIAL)
                .is_none_or(|(_, f)| f.is_none())
        });
        desk.settings(&json!({"network": {"wifi_nodes": true}}));
        let desk_key = desk.keys.key(NODE_SERIAL).unwrap().unwrap();
        let node = SlotNode::start(
            vec![desk.listener.local_addr()],
            (new_slot, *desk_key.as_bytes(), public(&desk)),
        );
        wait_until("the node held by the desk", || {
            desk.shared()
                .model()
                .node_link(NODE_SERIAL)
                .is_some_and(|(_, firmware)| firmware.is_some())
        });
        drop(node);

        // Main is lost: the desk removes it as compromised, disabling its
        // slot, and makes new keys itself.
        let desk_before = desk.keys.own_slot();
        let desk_public = public(&desk);
        assert!(hub(&desk).remove_member(&main_id, true).is_some());
        assert!(matches!(
            hub(&desk).slot_uses()[0],
            SlotUse::Disabled { .. }
        ));
        assert_ne!(desk.keys.own_slot(), desk_before, "the desk moved slot");
        assert_ne!(public(&desk), desk_public, "with a new signing key");
        main.close();
        desk.close();
        den.close();
    }

    #[test]
    fn the_window_state_and_the_sharing_tick_never_wait_on_each_other() {
        // The sharing tick holds the shared table while it reads the
        // settings; the window's state must not hold the settings while it
        // reads the table (2026-12-17: the service hung).
        let main = Computer::new("dlmain", false);
        let desk = Computer::new("dldesk", false);
        let hub = |c: &Computer| c.shared().computers().clone();
        let (code, _) = hub(&main).open_code().unwrap();
        hub(&desk).join(main.listener.local_addr(), &code).unwrap();
        let (desk_id, _) = hub(&desk).this();
        wait_until("the desk has a slot on main", || {
            hub(&main)
                .members()
                .get(&desk_id)
                .is_some_and(|m| m.slot.is_some())
        });
        let (done, finished) = mpsc::channel();
        for _ in 0..4 {
            let window = http::Window::new(main.options.shared.clone(), "t".repeat(32), 47_800);
            let shared = main.options.shared.clone();
            let done = done.clone();
            thread::spawn(move || {
                let until = Instant::now() + Duration::from_secs(5);
                while Instant::now() < until {
                    let _ = window.state_json();
                    let _ = blueteeth::mqtt::snapshot::read_state(&shared);
                }
                let _ = done.send(());
            });
        }
        for _ in 0..4 {
            assert!(
                finished.recv_timeout(Duration::from_secs(30)).is_ok(),
                "the window state hung"
            );
        }
    }

    #[test]
    fn a_device_paired_again_replaces_its_bond_on_every_server() {
        use blueteeth::tunnel::message::BondRecord;
        const PAD: [u8; 6] = [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1];
        let record = |key: u8| {
            let mut bytes = vec![1, 0];
            bytes.extend_from_slice(&PAD);
            bytes.push(4);
            bytes.extend_from_slice(&[key; 16]);
            BondRecord::new(bytes).unwrap()
        };
        let main = Computer::new("anew-main", false);
        let desk = Computer::new("anew-desk", false);
        let (code, _) = main.shared().computers().open_code().unwrap();
        desk.shared()
            .computers()
            .join(main.listener.local_addr(), &code)
            .unwrap();
        // A node on each, without bonds yet.
        let attach = |on: &Computer, serial: &str| {
            let (tx, rx) = mpsc::channel();
            let shared = on.shared();
            shared.node_attached(serial, tx);
            shared
                .model()
                .node_found(serial, blueteeth::web::model::Link::Usb);
            shared.model().node_hello(serial, [0, 12, 0], 1, 8);
            shared.radio_hello(serial, [0, 12, 0]);
            shared.radio_message(serial, Message::BondsEnd { count: 0 });
            rx
        };
        let _main_node = attach(&main, "MAINNODE");
        let desk_node = attach(&desk, "DESKNODE");
        let held = |on: &Computer| {
            let book = on.shared().bonds();
            book.entry(&PAD).map(|e| (e.record.clone(), e.name.clone()))
        };
        let pair = |key: u8| {
            main.shared()
                .radio_message("MAINNODE", Message::BondRecord(record(key)));
        };
        let sent = |wanted: &[Message]| {
            let mut got = Vec::new();
            wait_until("the desk's node is told", || {
                got.extend(desk_node.try_iter());
                wanted.iter().all(|w| got.contains(w))
            });
        };

        pair(1);
        main.shared().bond_name(PAD, "Pro Controller");
        sent(&[Message::BondPush(record(1))]);
        wait_until("the desk has the name", || {
            held(&desk) == Some((record(1), "Pro Controller".into()))
        });

        // Paired again on the main server: the desk's node gets the new
        // bond, and drops any link made with the old one.
        pair(2);
        sent(&[
            Message::BondPush(record(2)),
            Message::DevDrop { address: PAD },
        ]);
        // A name heard since goes to the desk too, and both then agree.
        main.shared().bond_name(PAD, "Pro Controller 2");
        let new = Some((record(2), "Pro Controller 2".to_owned()));
        wait_until("both agree", || held(&main) == new && held(&desk) == new);
        thread::sleep(Duration::from_millis(2500));
        assert_eq!((held(&main), held(&desk)), (new.clone(), new));

        // Forgotten on the desk while a node of its own is away, then paired
        // again on the main server.
        desk.shared().node_detached("DESKNODE");
        desk.shared().forget_device(PAD, false);
        wait_until("forgotten on both", || held(&main).is_none());
        pair(3);
        wait_until("paired on both", || {
            held(&desk).is_some_and(|(r, _)| r == record(3))
        });
        assert!(!desk.shared().bonds().forgetting(&PAD));
        assert!(!main.shared().bonds().forgetting(&PAD));
        let back = attach(&desk, "DESKNODE");
        let told: Vec<Message> = back.try_iter().collect();
        assert!(told.contains(&Message::BondPush(record(3))));
        assert!(!told.contains(&Message::BondDelete { address: PAD }));
        main.close();
        desk.close();
    }

    #[test]
    fn a_node_on_another_server_pairs_and_takes_devices_moving_on() {
        use blueteeth::mqtt::commands::Actions;
        use blueteeth::tunnel::message::{setting, NodeSetting};
        let main = Computer::new("reach-main", false);
        let desk = Computer::new("reach-desk", false);
        // The desk's window, which runs what other servers pass on.
        let desk_shared = desk.options.shared.clone();
        let _window = blueteeth::web::http::Window::new(desk_shared, "token".into(), 47_800);
        let (code, _) = main.shared().computers().open_code().unwrap();
        desk.shared()
            .computers()
            .join(main.listener.local_addr(), &code)
            .unwrap();
        main.settings(&json!({"roaming": {"handoff": true}}));
        let below = |value: u8| NodeSetting::byte(setting::HANDOFF_BELOW, value);
        let attach = |on: &Computer, serial: &str| {
            let (tx, rx) = mpsc::channel();
            let shared = on.shared();
            shared.node_attached(serial, tx);
            shared
                .model()
                .node_found(serial, blueteeth::web::model::Link::Usb);
            shared.model().node_hello(serial, [0, 12, 0], 1, 8);
            shared.radio_hello(serial, [0, 12, 0]);
            shared.radio_message(serial, Message::NodeSettings(vec![below(0)]));
            rx
        };
        let main_node = attach(&main, "MAINNODE");
        let desk_node = attach(&desk, "DESKNODE");

        // The main server's only node may hand a weak device off: the desk's
        // can take it.
        let handoff = below((-80i8).to_le_bytes()[0]);
        wait_until("the node may hand off", || {
            main.shared().rooms_tick(Instant::now());
            main_node
                .try_iter()
                .any(|m| matches!(m, Message::NodeSettings(list) if list.contains(&handoff)))
        });

        // "Pair a device here", from Home Assistant, on the desk's node.
        let shared: &Shared = main.shared();
        wait_until("the desk's node looks", || {
            let _ = Actions::start_scan(shared, Some("DESKNODE"));
            desk_node
                .try_iter()
                .any(|m| matches!(m, Message::ScanStart { .. }))
        });
        assert!(!main_node
            .try_iter()
            .any(|m| matches!(m, Message::ScanStart { .. })));
        main.close();
        desk.close();
    }

    #[test]
    fn a_server_leaves_the_cluster() {
        use blueteeth::computers::cluster::SlotUse;
        let main = Computer::new("lvmain", false);
        let desk = Computer::new("lvdesk", false);
        let hub = |c: &Computer| c.shared().computers().clone();
        let (code, _) = hub(&main).open_code().unwrap();
        hub(&desk).join(main.listener.local_addr(), &code).unwrap();
        let (desk_id, _) = hub(&desk).this();
        wait_until("the desk has a slot on main", || {
            hub(&main)
                .members()
                .get(&desk_id)
                .is_some_and(|m| m.slot.is_some())
        });
        let slot = usize::from(hub(&main).members()[&desk_id].slot.unwrap());
        wait_until("the desk sees the cluster", || {
            let state = hub(&desk).cluster_json(Instant::now());
            state["in_cluster"] == true && state["members"].as_array().unwrap().len() == 2
        });

        hub(&desk).leave();
        wait_until("main drops the desk", || {
            !hub(&main).is_joined(&desk_id)
                && main.keys.computer_key(&desk_id).unwrap().is_none()
                && matches!(hub(&main).slot_uses()[slot], SlotUse::Disabled { .. })
        });
        assert!(!hub(&desk).is_joined(&hub(&main).this().0));
        wait_until("the desk alone, on a slot of its own", || {
            let state = hub(&desk).cluster_json(Instant::now());
            state["in_cluster"] == false
                && hub(&desk)
                    .members()
                    .get(&desk_id)
                    .is_some_and(|m| m.slot.is_some())
        });
        // It can join again.
        let (code, _) = hub(&main).open_code().unwrap();
        hub(&desk).join(main.listener.local_addr(), &code).unwrap();
        wait_until("the desk back in main's cluster", || {
            hub(&main)
                .members()
                .get(&desk_id)
                .is_some_and(|m| !m.removed)
        });
        main.close();
        desk.close();
    }

    /// A keyboard on the same node moves itself and the pad from main to the
    /// desk with two keys, isn't sent on while they're still held there, and
    /// brings both back with the next press. Set up on the desk, by
    /// listening to the keyboard on main.
    /// One computer borrows the pad of the other for a test: the other keeps
    /// its virtual device and player number until it's back, whether the
    /// pad's node is its own or not.
    fn borrowed_for_a_test_and_back(main: &Computer, desk: &Computer, pad: &DevConnected) {
        let text = address(&pad.address);
        let plays = |c: &Computer| c.device(&pad.address).and_then(|d| d.busid);
        let there_and_back = |lender: &Computer, borrower: &Computer| {
            wait_until("the pad on the lender", || plays(lender).is_some());
            let before = (plays(lender), lender.shared().player_slot(&text));
            assert_eq!(before.1, Some(1));
            wait_until("borrowed", || {
                borrower.shared().borrow_device(&text).is_ok()
            });
            wait_until("the pad on the borrower", || plays(borrower).is_some());
            wait_until("kept by the lender", || {
                lock_grace(&lender.options.grace).len() == 1
            });
            assert_eq!(lender.shared().player_slot(&text), before.1, "held");
            borrower.shared().give_back(&text).unwrap();
            wait_until("the pad back", || plays(lender).is_some());
            let after = (plays(lender), lender.shared().player_slot(&text));
            assert_eq!(after, before, "the same virtual device and number");
            wait_until("gone from the borrower", || plays(borrower).is_none());
            assert!(borrower.shared().config().lent.is_empty());
            assert!(lock_grace(&borrower.options.grace).is_empty());
        };
        there_and_back(main, desk);
        let desk_id = desk.shared().computers().own_id();
        patch_device(&main.options, pad, &json!({"computer": desk_id}));
        there_and_back(desk, main);
        patch_device(&main.options, pad, &json!({"computer": "this"}));
        wait_until("the pad on main again", || plays(main).is_some());
    }

    fn quick_switch_there_and_back(
        main: &Computer,
        desk: &Computer,
        node: &FakeNode,
        pad: &DevConnected,
    ) {
        /// A boot keyboard: modifiers, a reserved byte, six keys.
        #[rustfmt::skip]
        const DESCRIPTOR: [u8; 41] = [
            0x05, 0x01, 0x09, 0x06, 0xA1, 0x01,
            0x05, 0x07, 0x19, 0xE0, 0x29, 0xE7, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x08,
            0x81, 0x02, 0x95, 0x01, 0x75, 0x08, 0x81, 0x01,
            0x95, 0x06, 0x75, 0x08, 0x25, 0x65, 0x19, 0x00, 0x29, 0x65, 0x81, 0x00, 0xC0,
        ];
        let keyboard = DevConnected {
            dev: 1,
            address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA2],
            id_source: IdSource::Unknown,
            vendor_id: 0,
            product_id: 0,
            name: "Keyboard".into(),
            descriptor: DESCRIPTOR.to_vec(),
            ..pad.clone()
        };
        let press = |modifiers: u8, key: u8| {
            let report = vec![modifiers, 0, key, 0, 0, 0, 0, 0];
            node.give(Message::InputReport { dev: 1, report });
        };
        let both_on = |computer: &Computer| {
            [&keyboard, pad].iter().all(|d| {
                let there = computer.device(&d.address);
                there.is_some_and(|d| d.connected && d.busid.is_some())
            })
        };
        node.give(Message::DevConnected(keyboard.clone()));
        wait_until("the keyboard on main", || both_on(main));

        // The keys, as the window hears them (here, straight on main).
        let text = address(&keyboard.address);
        main.shared().quick_listen(&text, true);
        thread::sleep(Duration::from_millis(500)); // the node's thread takes it up
        press(0x01, 0);
        press(0x01, 0x1E);
        press(0, 0);
        wait_until("the keys heard", || {
            main.shared().quick_listen(&text, false)["listening"] == false
        });
        let keys = main.shared().quick_listen(&text, false)["pressed"].clone();
        assert_eq!(keys, json!(["key:1E", "key:E0"]));

        desk.shared()
            .add_quick_switch(&json!({
                "name": "Both", "devices": [text.clone(), address(&pad.address)],
                "device": text, "buttons": keys,
            }))
            .unwrap();
        wait_until("the quick switch on main", || {
            main.shared()
                .quick_wanted(&text, &Traits::of_announced(&keyboard))
                .is_some_and(|w| !w.is_empty())
        });
        thread::sleep(Duration::from_millis(500));

        press(0x01, 0x1E);
        wait_until("both on the desk", || both_on(desk));
        // Still held on arrival: they stay. Let go and pressed again: back.
        for _ in 0..5 {
            press(0x01, 0x1E);
            thread::sleep(Duration::from_millis(100));
        }
        assert!(both_on(desk), "a held combination doesn't bounce them on");
        press(0, 0);
        press(0x01, 0x1E);
        wait_until("both back on main", || both_on(main));
        press(0, 0);

        let ids: Vec<String> = main
            .shared()
            .config()
            .quick_switches
            .keys()
            .cloned()
            .collect();
        for id in ids {
            main.shared().remove_quick_switch(&id).unwrap();
        }
        wait_until("the quick switch gone from the desk", || {
            desk.shared().config().quick_switches.is_empty()
        });
        node.give(Message::DevDisconnected {
            dev: 1,
            reason: 0x13,
        });
    }

    #[test]
    fn two_computers_join_route_play_and_move_a_device() {
        let main = Computer::new("main", true);
        let desk = Computer::new("desk", false);

        // Join: main shows a code ("Add a server"), the desk types it
        // ("Join a cluster").
        let (code, _) = main.shared().computers().open_code().unwrap();
        let (joined_id, joined_name) = desk
            .shared()
            .computers()
            .join(main.listener.local_addr(), &code)
            .unwrap();
        let (main_id, main_name) = main.shared().computers().this();
        assert_eq!((joined_id, joined_name), (main_id.clone(), main_name));
        let (desk_id, _) = desk.shared().computers().this();
        wait_until("main links back to the desk", || {
            main.shared().computers().is_joined(&desk_id)
        });
        assert!(desk.shared().computers().is_used_by(&main_id));
        assert!(main.keys.computer_key(&desk_id).unwrap().is_some());
        assert!(
            main.keys.key(&desk_id).unwrap().is_some(),
            "clusters: the desk can link to main too"
        );
        assert!(main.shared().computers().is_used_by(&desk_id));
        assert!(desk.keys.computer_key(&main_id).unwrap().is_some());
        assert!(
            desk.keys.key(&main_id).unwrap().is_some(),
            "main is a node to the desk"
        );
        wait_until("main's link to the desk", || {
            desk.shared()
                .model()
                .node_link(&main_id)
                .is_some_and(|(link, firmware)| link == Link::Computer && firmware.is_some())
        });

        // Clusters: the desk links back to main, as a node to it.
        wait_until("the desk's link back to main", || {
            main.shared()
                .model()
                .node_link(&desk_id)
                .is_some_and(|(link, firmware)| link == Link::Computer && firmware.is_some())
        });

        // Clusters: settings changed on either computer reach the other.
        main.shared()
            .config()
            .patch_settings(&json!({"controllers": {"rumble": 37}}))
            .unwrap();
        wait_until("main's setting on the desk", || {
            desk.shared().config().settings.controllers.rumble == 37
        });
        desk.shared()
            .config()
            .patch_settings(&json!({"players": {"on_leave": "close"}}))
            .unwrap();
        wait_until("the desk's setting on main", || {
            main.shared().config().settings.players.on_leave == "close"
        });
        assert_eq!(
            desk.shared().config().settings.controllers.rumble,
            37,
            "main's change kept"
        );
        // A pairing made on main reaches the desk, and a forget comes back.
        let pad = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
        let mut bytes = vec![1, 0];
        bytes.extend_from_slice(&pad);
        bytes.push(4);
        bytes.extend_from_slice(&[7; 16]);
        let record = blueteeth::tunnel::message::BondRecord::new(bytes).unwrap();
        let _ = main.shared().bonds().import(record, "Pad");
        wait_until("main's pairing on the desk", || {
            desk.shared()
                .bonds()
                .entry(&pad)
                .is_some_and(|e| e.name == "Pad")
        });
        let _ = desk.shared().forget_device(pad, false);
        wait_until("the desk's forget on main", || {
            main.shared().bonds().entry(&pad).is_none()
        });

        // The DS4 plays on the desk; a node brings it to main.
        let dev = ds4();
        patch_device(&main.options, &dev, &json!({"computer": desk_id}));
        let node_key = main.keys.key_or_new(NODE_SERIAL).unwrap();
        let node = FakeNode::connect(main.listener.local_addr(), &node_key);
        wait_until("the node's tunnel on main", || {
            main.shared()
                .model()
                .node_link(NODE_SERIAL)
                .is_some_and(|(_, f)| f.is_some())
        });
        node.give(Message::DevConnected(dev.clone()));
        wait_until("the DS4 presented on the desk", || {
            desk.device(&dev.address).is_some_and(|d| {
                d.connected && d.busid.is_some() && d.node.as_deref() == Some(main_id.as_str())
            })
        });
        let on_main = main.device(&dev.address).unwrap();
        assert!(on_main.connected);
        assert_eq!(on_main.plays_on.as_deref(), Some(desk_id.as_str()));
        assert_eq!(on_main.busid, None, "not presented on main");
        assert_eq!(
            main.shared()
                .player_slot(&blueteeth::web::model::address_text(&dev.address)),
            None,
            "not a player here"
        );

        // The desk's outputs (its player light) reach the real node, as dev 0.
        wait_until("the desk's output at the node", || node.output_for(0));

        // Input reports reach the desk.
        for _ in 0..30 {
            let mut report = vec![0x01; 64];
            report[0] = 0x01;
            node.give(Message::InputReport { dev: 0, report });
            thread::sleep(Duration::from_millis(50));
        }
        wait_until("reports counted on the desk", || {
            desk.device(&dev.address)
                .is_some_and(|d| d.reports.per_s(Instant::now()) > 0.0)
        });

        // Its controls are read on the desk, and asked for on main (Test).
        let window =
            |c: &Computer| http::Window::new(c.options.shared.clone(), "t".repeat(32), 47_800);
        let (main_window, _desk_window) = (window(&main), window(&desk));
        let live = http::Incoming {
            method: "GET".into(),
            url: format!("/api/v1/devices/{}/diagnose", address(&dev.address)),
            headers: vec![
                ("Host".into(), "127.0.0.1:47800".into()),
                (http::TOKEN_HEADER.into(), "t".repeat(32)),
            ],
            body: Vec::new(),
            body_too_large: false,
            passed_on: false,
        };
        let read = || match main_window.handle(&live) {
            http::Reply::Answer(a) => {
                serde_json::from_slice::<serde_json::Value>(&a.body).unwrap_or_default()
            }
            http::Reply::Events => serde_json::Value::Null,
        };
        assert!(
            desk.shared()
                .diagnose(&address(&dev.address))
                .is_ok_and(|d| d["controls"].is_object()),
            "read on the desk"
        );
        wait_until("its controls on main", || {
            let live = read();
            live["controls"].is_object() && live["plays_on"] == desk_id.as_str()
        });
        assert_eq!(read()["node"], NODE_SERIAL, "connected as main knows it");
        wait_until("the desk knows which node it's on", || {
            let state = desk.shared().state_now();
            let devices = state["devices"].as_array().cloned().unwrap_or_default();
            devices.iter().any(|d| {
                d["address"] == address(&dev.address).as_str() && d["via"]["node"] == NODE_SERIAL
            })
        });

        // Main shows what only the desk knows, and has it identified there.
        let on_main = || {
            let state = main.shared().state_now();
            let devices = state["devices"].as_array().cloned().unwrap_or_default();
            let pad = address(&dev.address);
            devices.into_iter().find(|d| d["address"] == pad.as_str())
        };
        wait_until("the desk's player number on main", || {
            on_main().is_some_and(|d| d["player_slot"] == 1 && d["identify"] == true)
        });
        let identify = http::Incoming {
            method: "POST".into(),
            url: format!("/api/v1/devices/{}/identify", address(&dev.address)),
            headers: live.headers.clone(),
            body: Vec::new(),
            body_too_large: false,
            passed_on: false,
        };
        let http::Reply::Answer(answer) = main_window.handle(&identify) else {
            panic!("no answer");
        };
        let said = String::from_utf8_lossy(&answer.body).into_owned();
        assert_eq!(answer.status, 202, "{said}");

        // Plays here now: unplugged on the desk, presented on main.
        patch_device(&main.options, &dev, &json!({"computer": "this"}));
        wait_until("the DS4 back on main", || {
            main.device(&dev.address)
                .is_some_and(|d| d.busid.is_some() && d.plays_on.is_none())
        });
        wait_until("the DS4 gone from the desk", || {
            desk.device(&dev.address).is_some_and(|d| !d.connected)
        });

        quick_switch_there_and_back(&main, &desk, &node, &dev);
        borrowed_for_a_test_and_back(&main, &desk, &dev);

        // And back, through the default.
        patch_device(&main.options, &dev, &json!({"computer": "default"}));
        main.settings(&json!({"computers": {"default": desk_id}}));
        wait_until("the DS4 on the desk again", || {
            desk.device(&dev.address)
                .is_some_and(|d| d.connected && d.busid.is_some())
        });

        // The desk goes away (it removes main): main falls back to playing it.
        main.settings(&json!({"roaming": {"grace_s": 0}}));
        assert!(desk.shared().remove_computer(&main_id).is_ok());
        assert!(
            desk.keys.key(&main_id).unwrap().is_none(),
            "the key is deleted"
        );
        wait_until("main refused by the desk", || {
            main.shared()
                .computers()
                .json(&|_| false, 0, Instant::now())["joined"][0]["state"]
                == "refused"
        });
        wait_until("the DS4 falls back to main", || {
            main.device(&dev.address)
                .is_some_and(|d| d.busid.is_some() && d.plays_on.is_none())
        });

        // Wait instead: connected, played nowhere.
        main.settings(&json!({"computers": {"when_away": "wait"}}));
        wait_until("the DS4 waits", || {
            main.device(&dev.address)
                .is_some_and(|d| d.connected && d.waiting && d.busid.is_none())
        });

        // Main removes the desk: the DS4 follows the default, which is
        // this PC again.
        assert!(main.shared().remove_computer(&desk_id).is_ok());
        assert_eq!(main.shared().config().settings.computers.default, "this");
        assert!(main.keys.computer_key(&desk_id).unwrap().is_none());
        wait_until("the DS4 plays on main after the removal", || {
            main.device(&dev.address)
                .is_some_and(|d| d.busid.is_some() && !d.waiting)
        });

        drop(node);
        main.close();
        desk.close();
    }

    #[test]
    fn joining_takes_the_right_code_once_and_locks_after_three_wrong() {
        let main = Computer::new("lock-main", false);
        let desk = Computer::new("lock-desk", false);
        let address = desk.listener.local_addr();
        let hub = main.shared().computers().clone();

        let error = hub
            .add(address, &JoinCode::generate().unwrap())
            .unwrap_err();
        assert!(error.contains("no join code"), "{error}");
        let (code, _) = desk.shared().computers().open_code().unwrap();
        for _ in 0..3 {
            let error = hub
                .add(address, &JoinCode::generate().unwrap())
                .unwrap_err();
            assert!(error.contains("wrong"), "{error}");
        }
        let error = hub.add(address, &code).unwrap_err();
        assert!(error.contains("locked"), "{error}");
        // Only that address is locked: someone else's wrong codes don't
        // keep the owner from joining from another computer.
        assert!(
            desk.shared().computers().open_code().is_ok(),
            "a new code can be made"
        );
        assert!(!desk.shared().computers().is_joined("x"));
        let json = desk
            .shared()
            .computers()
            .json(&|_| false, 0, Instant::now());
        assert!(json["join"]["locked_s"].is_null(), "not locked for all");
        assert!(json["used_by"].as_array().unwrap().is_empty());
        main.close();
        desk.close();
    }

    #[test]
    fn a_computer_already_joined_cant_be_joined_again() {
        let main = Computer::new("again-main", false);
        let desk = Computer::new("again-desk", false);
        let address = desk.listener.local_addr();
        let hub = main.shared().computers().clone();
        let (code, _) = desk.shared().computers().open_code().unwrap();
        let (desk_id, _) = hub.add(address, &code).unwrap();
        let key = main.keys.computer_key(&desk_id).unwrap().unwrap();
        let (code, _) = desk.shared().computers().open_code().unwrap();
        let error = hub.add(address, &code).unwrap_err();
        assert_eq!(error, "That computer is already joined; remove it first");
        assert!(hub.is_joined(&desk_id));
        assert_eq!(
            main.keys
                .computer_key(&desk_id)
                .unwrap()
                .unwrap()
                .as_bytes(),
            key.as_bytes(),
            "its key isn't replaced"
        );
        main.close();
        desk.close();
    }

    #[test]
    fn an_unproven_hello_with_a_real_serial_cant_keep_the_node_out() {
        let main = Computer::new("unproven", true);
        let key = main.keys.key_or_new(NODE_SERIAL).unwrap();
        // Someone without the key sends the node's hello first: it gets a
        // nonce, but can't answer the fence.
        let impostor = net::connect_as_node(
            main.listener.local_addr(),
            NODE_SERIAL,
            &NodeKey::generate().unwrap(),
        )
        .unwrap();
        thread::sleep(Duration::from_millis(100));
        let node = FakeNode::connect(main.listener.local_addr(), &key);
        wait_until("the real node's tunnel", || {
            main.shared()
                .model()
                .node_link(NODE_SERIAL)
                .is_some_and(|(_, firmware)| firmware.is_some())
        });
        drop((impostor, node));
        main.close();
    }

    #[test]
    fn an_unproven_hello_with_a_servers_id_changes_nothing_about_that_server() {
        const DESK: &str = "RC00112233445566";
        // A PC that joined this one before clusters: its key is held, but
        // not its address, which its first call gives.
        let dir = Computer::dir("unproven-server");
        let _ = std::fs::remove_dir_all(&dir);
        let key = NodeKey::generate().unwrap();
        KeyStore::new(dir.clone()).set_key(DESK, &key).unwrap();
        std::fs::write(
            dir.join("computers.json"),
            json!({"id": "RC0011223344556F", "joined": [],
                   "used_by": [{"id": DESK, "name": "DESK"}]})
            .to_string(),
        )
        .unwrap();
        let main = Computer::on(dir, false);
        assert!(main.shared().computers().is_used_by(DESK));
        let called = || {
            let json = main
                .shared()
                .computers()
                .json(&|_| false, 0, Instant::now());
            !json["joined"].as_array().unwrap().is_empty()
        };
        let to = main.listener.local_addr();
        let impostor = net::connect_as_node(to, DESK, &NodeKey::generate().unwrap()).unwrap();
        thread::sleep(Duration::from_millis(500));
        assert!(!called(), "it would call whoever sent the hello");
        drop(impostor);
        // The PC itself is still linked back to.
        let desk = FakeNode::connect_as(to, DESK, &key);
        wait_until("the way back to the real one", called);
        drop(desk);
        main.close();
    }

    #[test]
    fn a_keyboard_a_node_announces_waits_unless_it_was_paired_from_a_window() {
        let main = Computer::new("announced", true);
        main.shared().approve_known();
        let key = main.keys.key_or_new(NODE_SERIAL).unwrap();
        let node = FakeNode::connect(main.listener.local_addr(), &key);
        wait_until("the node", || {
            let model = main.shared().model();
            let link = model.node_link(NODE_SERIAL);
            link.is_some_and(|(_, firmware)| firmware.is_some())
        });
        let keyboard = |dev: u8| DevConnected {
            id_source: IdSource::Unknown,
            descriptor: vec![0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0xC0],
            ..pad(dev, 0x09CC, "Keyboard")
        };
        let plays = |dev: &DevConnected| {
            let device = main.device(&dev.address);
            device.is_some_and(|d| d.connected && d.busid.is_some())
        };
        let asks = || main.shared().pairing_json()["asks"].clone();

        // Its node says it paired it and that it's connected: held.
        let own = keyboard(1);
        node.give(Message::PairResult {
            address: own.address,
            status: 0,
        });
        node.give(Message::DevConnected(own.clone()));
        wait_until("the question", || asks()[0]["held"] == true);
        assert!(!plays(&own));
        main.shared().start_pair(own.address, None).unwrap();
        wait_until("the allowed keyboard", || plays(&own));

        // A controller needs no yes, unless it's to be passed through as it is.
        let controller = pad(2, 0x09CC, "Pad");
        node.give(Message::DevConnected(controller.clone()));
        wait_until("the controller", || plays(&controller));

        // Paired from the window: plays at once.
        let paired = keyboard(3);
        main.shared().start_scan(None, None).unwrap();
        node.give(Message::ScanResult(
            blueteeth::tunnel::message::ScanResult {
                transport: Transport::Classic,
                address_type: 0,
                address: paired.address,
                rssi: -50,
                class_of_device: 0,
                appearance: 0,
                flags: 2,
                name: "Keyboard".into(),
            },
        ));
        wait_until("the keyboard found", || {
            main.shared().start_pair(paired.address, None).is_ok()
        });
        node.give(Message::PairResult {
            address: paired.address,
            status: 0,
        });
        node.give(Message::DevConnected(paired.clone()));
        wait_until("the paired keyboard", || plays(&paired));
        assert_eq!(asks(), json!([]));
        // Gone while it's held: no question left.
        node.give(Message::DevConnected(keyboard(4)));
        wait_until("the next question", || asks()[0]["held"] == true);
        node.give(Message::DevDisconnected { dev: 4, reason: 8 });
        wait_until("no question", || asks() == json!([]));
        drop(node);
        main.close();
    }

    /// The pad's node and the console's are one here: what matters is the way
    /// from a report to what the console's node is told, and back again.
    #[test]
    fn home_wakes_the_switch_2_a_pad_plays_on_while_it_sleeps() {
        let main = Computer::new("waker", true);
        let key = main.keys.key_or_new(NODE_SERIAL).unwrap();
        let node = FakeNode::connect(main.listener.local_addr(), &key);
        let controller = pad(2, 0x09CC, "Pad");
        let shared = main.shared();
        let patch = json!({ "computer": format!("node:{NODE_SERIAL}") });
        let text = address(&controller.address);
        assert!(shared.patch_device(&text, &patch, "test").is_ok());
        wait_until("the node", || {
            let link = shared.model().node_link(NODE_SERIAL);
            link.is_some_and(|(_, firmware)| firmware.is_some())
        });
        for n in &mut shared.model().nodes {
            n.firmware = Some([0, 22, 0]);
        }
        // Set up from what a node heard.
        let call = blueteeth::tunnel::message::Switch2Call {
            controller: [1, 2, 3, 4, 5, 6],
            product: 0x2066,
            console: [0x98, 0xE2, 0x55, 0x99, 0x1F, 0x97],
        };
        node.give(Message::Switch2Heard { call, rssi: -60 });
        let heard = || shared.state_now()["nodes"][0]["switch2_heard"].clone();
        wait_until("the call", || heard()["model"] == "Joy-Con 2 (R)");
        let set = json!({ "console_wake": heard() });
        shared
            .change_node(NODE_SERIAL, &serde_json::from_value(set).unwrap())
            .unwrap();

        let console = |asleep: bool| {
            node.give(Message::ConsoleStatus {
                attached: true,
                asleep,
                asked: 1,
            });
            wait_until("its status", || {
                shared.consoles().is_awake(NODE_SERIAL) == Some(!asleep)
            });
        };
        // A DS4's short report: sticks centred, PS or nothing.
        let report = |more: u8, ps: u8| {
            node.give(Message::InputReport {
                dev: 2,
                report: vec![1, 0x80, 0x80, 0x80, 0x80, 8, more, ps, 0, 0],
            });
        };
        let press = |ps: u8| report(0, ps);
        let wakes = || {
            let wake = |m: &Message| matches!(m, Message::Switch2Wake(c) if *c == call);
            node.got.try_iter().filter(wake).count()
        };
        node.give(Message::DevConnected(controller.clone()));
        console(false);
        for ps in [0, 1, 0] {
            press(ps);
        }
        thread::sleep(Duration::from_millis(200));
        assert_eq!(wakes(), 0, "it's on already");
        console(true);
        press(1);
        wait_until("the wake-up", || wakes() == 1);
        for ps in [1, 0, 1, 0] {
            press(ps);
        }
        thread::sleep(Duration::from_millis(200));
        assert_eq!(wakes(), 0, "held, or again too soon");
        // Options, the DualShock's +. HOME held as it went off doesn't hide
        // the next press, nor does a console that asks for no controller any
        // more, but hasn't cut the power yet.
        shared.forget_woken();
        report(0x20, 0);
        wait_until("woken by +", || wakes() == 1);
        press(1);
        node.give(Message::DevDisconnected { dev: 2, reason: 0 });
        node.give(Message::DevConnected(controller.clone()));
        node.give(Message::ConsoleStatus {
            attached: true,
            asleep: false,
            asked: 0,
        });
        wait_until("nothing asked for", || {
            shared.consoles().is_awake(NODE_SERIAL) == Some(false)
        });
        shared.forget_woken();
        press(1);
        wait_until("woken again", || wakes() == 1);
        // The window's button, whatever the console says.
        let asked = json!({ "node": NODE_SERIAL });
        assert_eq!(
            shared.wake_switch2_asked(&asked, false).unwrap()["nodes"],
            1
        );
        wait_until("the button's", || wakes() == 1);
        // Forgotten, and set up again, with the node off as the Switch sleeps.
        drop(node);
        wait_until("the node is off", || {
            shared.state_now()["nodes"][0]["plugged_in"] == false
        });
        let forget = serde_json::from_value(json!({ "console_wake": null })).unwrap();
        shared.change_node(NODE_SERIAL, &forget).unwrap();
        let again = json!({ "console_wake": {
            "controller": "01:02:03:04:05:06", "product": 0x2066, "console": "98:E2:55:99:1F:97" } });
        shared
            .change_node(NODE_SERIAL, &serde_json::from_value(again).unwrap())
            .unwrap();
        assert!(shared.config().console_wake.contains_key(NODE_SERIAL));
        shared.change_node(NODE_SERIAL, &forget).unwrap();
        assert!(shared.wake_switch2_asked(&asked, false).is_err());
    }

    #[test]
    fn a_pads_touchpad_is_a_mouse_on_a_pcs_node_and_a_stick_on_an_older_one() {
        for (firmware, mouse) in [([0, 23, 0], true), ([0, 22, 0], false)] {
            let main = Computer::new("touchpad", true);
            let key = main.keys.key_or_new(NODE_SERIAL).unwrap();
            let node = FakeNode::connect(main.listener.local_addr(), &key);
            let controller = pad(2, 0x09CC, "Pad");
            let there = json!({ "computer": format!("node:{NODE_SERIAL}") });
            patch_device(&main.options, &controller, &there);
            main.shared().config().set_node_console(NODE_SERIAL, "pc");
            wait_until("the node", || {
                let link = main.shared().model().node_link(NODE_SERIAL);
                link.is_some_and(|(_, firmware)| firmware.is_some())
            });
            node.give(Message::Hello(Hello {
                protocol_version: 1,
                firmware,
                max_devices: 7,
                max_payload: 2048,
            }));
            node.give(Message::ConsoleStatus {
                attached: true,
                asleep: false,
                asked: 1,
            });
            node.give(Message::DevConnected(controller));
            // A full report with the touchpad pressed and a finger on it that
            // goes on to the right.
            let mut x = 300u16;
            let mut seen = None;
            wait_until("the finger's way", || {
                x = if x > 1700 { 300 } else { x + 40 };
                let mut report = vec![0u8; 78];
                report[..10].copy_from_slice(&[0x11, 0xC0, 0, 128, 128, 128, 128, 8, 0, 2]);
                let [low, high] = x.to_le_bytes();
                report[35..45].copy_from_slice(&[1, 0, 5, low, high, 32, 0x80, 0, 0, 0]);
                node.give(Message::InputReport { dev: 2, report });
                for message in node.got.try_iter() {
                    if let Message::ConsoleInput(input) = message {
                        seen = input.slots[0].or(seen);
                    }
                }
                seen.is_some_and(|pad| {
                    if mouse {
                        pad.mouse.is_some_and(|m| m.x > 0) && pad.buttons == mouse_buttons(1)
                    } else {
                        pad.mouse.is_none()
                            && pad.right_x > 0x800
                            && pad.buttons == blueteeth::console::pro_button::MINUS
                    }
                })
            });
            drop(node);
            main.close();
        }
    }

    #[test]
    fn a_pad_set_to_a_console_plays_there_and_nowhere_else() {
        let main = Computer::new("console", true);
        let key = main.keys.key_or_new(NODE_SERIAL).unwrap();
        let node = FakeNode::connect(main.listener.local_addr(), &key);
        let controller = pad(2, 0x09CC, "Pad");
        let plays_on = |computer: &str| {
            let patch = json!({ "computer": computer });
            let text = address(&controller.address);
            let patched = main.shared().patch_device(&text, &patch, "test");
            assert!(patched.is_ok());
        };
        plays_on(&format!("node:{NODE_SERIAL}"));
        wait_until("the node", || {
            let link = main.shared().model().node_link(NODE_SERIAL);
            link.is_some_and(|(_, firmware)| firmware.is_some())
        });
        node.give(Message::DevConnected(controller.clone()));
        node.give(Message::ConsoleStatus {
            attached: true,
            asleep: false,
            asked: 1,
        });
        // A DS4's short report: sticks centred, Cross.
        let report = |buttons: u8| Message::InputReport {
            dev: 2,
            report: vec![1, 0x80, 0x80, 0x80, 0x80, 8 | buttons, 0, 0, 0, 0],
        };
        let last = || {
            let inputs = node.got.try_iter().filter_map(|message| match message {
                Message::ConsoleInput(input) => Some(input),
                _ => None,
            });
            inputs.last()
        };
        let held = |buttons: u32| {
            last().is_some_and(|input| {
                input.slots[0].is_some_and(|pad| pad.buttons == buttons)
                    && input.slots[1..].iter().all(Option::is_none)
            })
        };
        node.give(report(0x20));
        wait_until("A on the console", || {
            held(blueteeth::console::pro_button::A)
        });
        node.give(report(0));
        wait_until("nothing held", || held(0));

        // The console's rumble and player lights, on the pad.
        let mut wants = [blueteeth::tunnel::message::ConsoleWants::default(); 4];
        wants[0].lights = 0x02;
        wants[0].rumble = [0, 0xC9, 0x40, 0x40, 0, 1, 0x40, 0x40];
        let told = std::cell::RefCell::new(Vec::new());
        let tells = |at: usize, wanted: &[u8]| {
            told.borrow_mut()
                .extend(node.got.try_iter().filter_map(|m| match m {
                    Message::OutputReport { dev: 2, report, .. } => Some(report),
                    _ => None,
                }));
            let told = told.borrow();
            told.iter()
                .any(|report| report.get(at..at + wanted.len()) == Some(wanted))
        };
        node.give(Message::ConsoleOutput(wants));
        // After the header: flags, two bytes, the motors, the colour.
        wait_until("the weak motor", || tells(6, &[255, 0]));
        // The first controller of the console, whatever number it gives it:
        // the colour of its picture there.
        wait_until("its colour there", || tells(8, &[0x00, 0x89, 0xEB]));
        // Nothing more from the console's node: it stops by itself.
        told.borrow_mut().clear();
        wait_until("no rumble", || tells(3, &[1, 0, 0, 0, 0]));

        // Plugged in again from the window: it keeps its place, and what the
        // console asks still gets to it.
        let text = address(&controller.address);
        let busid = || main.device(&controller.address).and_then(|d| d.busid);
        let before = busid();
        assert!(main.shared().reconnect(&text).is_ok());
        wait_until("the pad plugged in again", || {
            busid().is_some_and(|now| Some(now) != before)
        });
        node.give(report(0x20));
        wait_until("A in the same slot", || {
            held(blueteeth::console::pro_button::A)
        });
        told.borrow_mut().clear();
        node.give(Message::ConsoleOutput(wants));
        wait_until("the weak motor again", || tells(6, &[255, 0]));
        node.give(report(0));
        wait_until("nothing held again", || held(0));

        // A quick switch between this PC and the console, there and back.
        let console = format!("node:{NODE_SERIAL}");
        let body = json!({"name": "To and fro", "device": text, "devices": [text], "buttons": ["pad:Back", "pad:Start"],
                          "computers": [main.shared().computers().own_id(), console]});
        let added = main.shared().add_quick_switch(&body);
        assert!(added.is_ok(), "{:?}", added.err().map(|e| e.text));
        let id = added.ok().and_then(|a| a["id"].as_str().map(str::to_owned));
        let id = id.unwrap_or_default();
        let moves = |to: &str| {
            let moved = main.shared().run_quick_switch(&id);
            assert!(moved.is_ok(), "{:?}", moved.err().map(|e| e.text));
            assert_eq!(main.shared().config().device(&text).computer, to);
        };
        moves("this");
        wait_until("the slot free", || {
            last().is_some_and(|input| input.slots == [None; 4])
        });
        moves(&console);
        wait_until("A on the console again", || {
            node.give(report(0x20)); // again, as the move takes a moment
            held(blueteeth::console::pro_button::A)
        });

        // Moved to another PC: its slot is free at once, for the next one.
        patch_device(
            &main.options,
            &controller,
            &json!({"computer": "RC00000000000009"}),
        );
        wait_until("the slot free again", || {
            last().is_some_and(|input| input.slots == [None; 4])
        });
        let second = pad(3, 0x09CC, "Other pad");
        patch_device(&main.options, &second, &json!({ "computer": console }));
        node.give(Message::DevConnected(second));
        wait_until("the other pad in the first slot", || {
            node.give(Message::InputReport {
                dev: 3,
                report: vec![1, 0x80, 0x80, 0x80, 0x80, 0x28, 0, 0, 0, 0],
            });
            held(blueteeth::console::pro_button::A)
        });
        drop(node);
        main.close();
    }

    /// Neither half takes the other's stick back to the middle.
    #[test]
    fn a_joycon_2_pair_holds_its_sticks_steady_on_a_console() {
        let main = Computer::new("cpair", true);
        let key = main.keys.key_or_new(NODE_SERIAL).unwrap();
        let node = FakeNode::connect(main.listener.local_addr(), &key);
        let halves = [(1, 0x2067, "Joy-Con 2 (L)"), (2, 0x2066, "Joy-Con 2 (R)")].map(
            |(dev, product, name)| DevConnected {
                transport: Transport::Le,
                ..pad(dev, product, name)
            },
        );
        let place = format!("node:{NODE_SERIAL}");
        // The right half's setting is the pair's; the left one's still says
        // this PC.
        patch_device(&main.options, &halves[0], &json!({ "computer": "this" }));
        patch_device(&main.options, &halves[1], &json!({ "computer": place }));
        wait_until("the node", || {
            let link = main.shared().model().node_link(NODE_SERIAL);
            link.is_some_and(|(_, firmware)| firmware.is_some())
        });
        node.give(Message::ConsoleStatus {
            attached: true,
            asleep: false,
            asked: 1,
        });
        for half in halves {
            node.give(Message::DevConnected(half));
        }
        // Report 0x05: the left stick up at 0x0A, the right one at 0x0D, each
        // half's own; the other's place is empty. The gyroscope never rests.
        let report = |dev: u8, stick: [u16; 2], turn: u8| {
            let mut report = vec![0u8; 0x40];
            report[0] = 0x05;
            let at = 1 + if dev == 1 { 0x0A } else { 0x0D };
            report[at] = stick[0] as u8;
            report[at + 1] = (stick[0] >> 8) as u8 | ((stick[1] & 0xF) << 4) as u8;
            report[at + 2] = (stick[1] >> 4) as u8;
            report[1 + 0x35] = 0x10; // lying flat
            report[1 + 0x36] = turn;
            Message::InputReport { dev, report }
        };
        let inputs = || {
            let of = |message| match message {
                Message::ConsoleInput(input) => Some(input.slots),
                _ => None,
            };
            node.got.try_iter().filter_map(of).collect::<Vec<_>>()
        };
        wait_until("both halves on the console", || {
            node.give(report(1, [0xE00, 0x800], 0));
            node.give(report(2, [0x800, 0x200], 0));
            inputs().last().is_some_and(|slots| {
                slots[0].is_some_and(|pad| pad.left_x > 0xC00 && pad.right_y < 0x400)
            })
        });
        let mut seen = Vec::new();
        for turn in 0..60 {
            node.give(report(1, [0xE00, 0x800], turn));
            thread::sleep(Duration::from_millis(5));
            node.give(report(2, [0x800, 0x200], turn));
            thread::sleep(Duration::from_millis(5));
            seen.extend(inputs());
        }
        assert!(seen.len() > 10, "only {} went", seen.len());
        for slots in seen {
            let pad = slots[0].expect("the pair's slot");
            let sticks = [pad.left_x, pad.left_y, pad.right_x, pad.right_y];
            assert_eq!(sticks, [0xE00, 0x800, 0x800, 0x200]);
            assert!(pad.motion.is_some() && slots[1..] == [None; 3]);
        }
        drop(node);
        main.close();
    }

    #[test]
    fn a_pad_on_one_servers_node_plays_on_another_servers_console() {
        const CONSOLE: &str = "28CDC10000A70001";
        let main = Computer::new("cxmain", true);
        let desk = Computer::new("cxdesk", true);
        // Each tells the others its status once it has a window.
        let window =
            |c: &Computer| http::Window::new(c.options.shared.clone(), "t".repeat(32), 47_800);
        let _windows = (window(&main), window(&desk));
        let hub = |c: &Computer| c.shared().computers().clone();
        let (code, _) = hub(&main).open_code().unwrap();
        hub(&desk).join(main.listener.local_addr(), &code).unwrap();
        let key = main.keys.key_or_new(CONSOLE).unwrap();
        let console = FakeNode::connect_as(main.listener.local_addr(), CONSOLE, &key);
        let linked = |c: &Computer, serial: &str| {
            let link = c.shared().model().node_link(serial);
            link.is_some_and(|(_, firmware)| firmware.is_some())
        };
        wait_until("the console's node", || linked(&main, CONSOLE));
        console.give(Message::ConsoleStatus {
            attached: true,
            asleep: false,
            asked: 1,
        });
        wait_until("the desk knows main's console", || {
            hub(&desk).holder_of_console(CONSOLE) == Some(hub(&main).own_id())
        });

        let controller = pad(2, 0x09CC, "Pad");
        let text = address(&controller.address);
        let place = format!("node:{CONSOLE}");
        patch_device(&desk.options, &controller, &json!({ "computer": place }));
        wait_until("the choice on main", || {
            main.shared().config().device(&text).computer == place
        });
        let key = desk.keys.key_or_new(NODE_SERIAL).unwrap();
        let node = FakeNode::connect(desk.listener.local_addr(), &key);
        wait_until("the pad's node", || linked(&desk, NODE_SERIAL));
        node.give(Message::DevConnected(controller));
        let shows = |buttons: u32| {
            node.give(Message::InputReport {
                dev: 2,
                report: vec![1, 0x80, 0x80, 0x80, 0x80, 0x28, 0, 0, 0, 0],
            });
            let inputs = console.got.try_iter().filter_map(|message| match message {
                Message::ConsoleInput(input) => input.slots[0],
                _ => None,
            });
            inputs.last().is_some_and(|pad| pad.buttons == buttons)
        };
        wait_until("A on main's console", || {
            shows(blueteeth::console::pro_button::A)
        });

        // The console's rumble, at the pad's own node.
        let mut wants = [blueteeth::tunnel::message::ConsoleWants::default(); 4];
        wants[0].rumble = [0, 0xC9, 0x40, 0x40, 0, 1, 0x40, 0x40];
        console.give(Message::ConsoleOutput(wants));
        wait_until("the rumble at the pad", || {
            node.got.try_iter().any(|message| {
                matches!(message, Message::OutputReport { dev: 2, report, .. }
                    if report.get(6..8) == Some(&[255, 0]))
            })
        });

        // Both windows say it plays there, and who reads it.
        for (server, name) in [(&main, "main"), (&desk, "the desk")] {
            wait_until(name, || {
                let state = server.shared().state_now();
                let devices = state["devices"].as_array().cloned().unwrap_or_default();
                let shown = devices.iter().find(|d| d["address"] == text.as_str());
                shown.is_some_and(|d| {
                    d["plays_on"] == place.as_str()
                        && d["plays_on_name"].is_string()
                        && d["waiting"] != true
                        && server.shared().device_read_at(&text) == Some(hub(&main).own_id())
                })
            });
        }

        // Back to a PC, and its slot is free.
        patch_device(
            &desk.options,
            &pad(2, 0x09CC, "Pad"),
            &json!({ "computer": "this" }),
        );
        wait_until("the slot free", || {
            let inputs = console.got.try_iter().filter_map(|message| match message {
                Message::ConsoleInput(input) => Some(input.slots),
                _ => None,
            });
            inputs.last() == Some([None; 4])
        });
        drop(node);
        drop(console);
        main.close();
        desk.close();
    }

    #[test]
    fn a_joycon_2_paired_from_the_window_stores_its_node_once() {
        let main = Computer::new("gen2-host", true);
        let key = main.keys.key_or_new(NODE_SERIAL).unwrap();
        let node = FakeNode::connect(main.listener.local_addr(), &key);
        wait_until("the node", || {
            let model = main.shared().model();
            let link = model.node_link(NODE_SERIAL);
            link.is_some_and(|(_, firmware)| firmware.is_some())
        });
        let host = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
        node.give(Message::Identity(
            blueteeth::tunnel::message::NodeIdentity {
                active: host,
                factory: host,
                flags: 2,
                bonds: 0,
            },
        ));
        let joycon = DevConnected {
            transport: Transport::Le,
            ..pad(1, 0x2066, "Joy-Con 2 (R)")
        };
        main.shared().start_scan(None, None).unwrap();
        node.give(Message::ScanResult(
            blueteeth::tunnel::message::ScanResult {
                transport: Transport::Le,
                address_type: 0,
                address: joycon.address,
                rssi: -50,
                class_of_device: 0,
                appearance: 0,
                flags: 2,
                name: joycon.name.clone(),
            },
        ));
        wait_until("the Joy-Con found", || {
            main.shared().start_pair(joycon.address, None).is_ok()
        });
        node.give(Message::DevConnected(joycon.clone()));
        node.give(Message::PairResult {
            address: joycon.address,
            status: 0,
        });
        // It goes half way: carried on when it's back.
        wait_until("the first step", || node.output_for(1));
        node.give(Message::DevDisconnected { dev: 1, reason: 8 });
        wait_until("the window to say so", || {
            main.shared().pairing_json()["pair"]["left_early"] == true
        });
        node.give(Message::DevConnected(joycon.clone()));
        // The controller answers every command; the pairing ones are kept.
        let steps = std::cell::RefCell::new(Vec::new());
        let answer = || {
            for message in node.got.try_iter() {
                let Message::OutputReport { dev: 1, report, .. } = message else {
                    continue;
                };
                if report[0] != 0x02 {
                    continue;
                }
                let (command, sub) = (report[1], report[4]);
                if command == 0x15 {
                    steps.borrow_mut().push((sub, report[9..].to_vec()));
                }
                let mut reply = vec![0x06, command, 0x01, 0x01, sub, 0x10, 0x78, 0, 0, 0x01];
                reply.extend_from_slice(&[0; 16]);
                node.give(Message::InputReport {
                    dev: 1,
                    report: reply,
                });
            }
        };
        wait_until("the node stored in the controller", || {
            answer();
            main.shared().pairing_json()["pair"]["remembers"] == true
        });
        let presented = || {
            answer();
            let device = main.device(&joycon.address);
            device.is_some_and(|d| d.connected && d.busid.is_some())
        };
        wait_until("the Joy-Con presented", presented);
        let mut done = std::mem::take(&mut *steps.borrow_mut());
        done.dedup(); // a step asked again before its answer came
        let subs: Vec<u8> = done.iter().map(|(sub, _)| *sub).collect();
        assert_eq!(subs, [0x01, 0x04, 0x02, 0x03]);
        assert_eq!(done[0].1[2..8], [0x55, 0x44, 0x33, 0x22, 0x11, 0x02]);

        // Back by itself: nothing is stored again.
        node.give(Message::DevDisconnected { dev: 1, reason: 8 });
        node.give(Message::DevConnected(joycon.clone()));
        let until = Instant::now() + Duration::from_millis(2500);
        while Instant::now() < until {
            answer();
            thread::sleep(Duration::from_millis(20));
        }
        assert!(steps.borrow().is_empty());
        drop(node);
        main.close();
    }

    #[test]
    fn joycon_2s_paired_on_two_servers_leave_no_old_pairing_on_the_page() {
        let main = Computer::new("pairs-main", true);
        let desk = Computer::new("pairs-desk", true);
        let (code, _) = desk.shared().computers().open_code().unwrap();
        main.shared()
            .computers()
            .add(desk.listener.local_addr(), &code)
            .unwrap();
        let window = http::Window::new(main.options.shared.clone(), "t".repeat(32), 47_800);
        // Answers what main passes on.
        let _desk_window = http::Window::new(desk.options.shared.clone(), "t".repeat(32), 47_800);
        let shown = || window.state_json()["pairing"]["pair"].clone();
        // A node on each, which pairs what it's told to, and answers.
        let serials = [NODE_SERIAL, "E6614C311B5C5C22"];
        let nodes: Vec<FakeNode> = [&main, &desk]
            .into_iter()
            .zip(serials)
            .map(|(computer, serial)| {
                let key = computer.keys.key_or_new(serial).unwrap();
                let node = FakeNode::connect_as(computer.listener.local_addr(), serial, &key);
                wait_until("the node", || {
                    let link = computer.shared().model().node_link(serial);
                    link.is_some_and(|(_, firmware)| firmware.is_some())
                });
                node.give(Message::Identity(
                    blueteeth::tunnel::message::NodeIdentity {
                        active: [0x02, 0x11, 0x22, 0x33, 0x44, 0x55],
                        factory: [0x02, 0x11, 0x22, 0x33, 0x44, 0x55],
                        flags: 2,
                        bonds: 0,
                    },
                ));
                node
            })
            .collect();
        let play = |joycons: &[DevConnected]| {
            for (node, joycon) in nodes.iter().zip(joycons) {
                for message in node.got.try_iter() {
                    match message {
                        Message::Pair { address, .. } => {
                            node.give(Message::DevConnected(joycon.clone()));
                            node.give(Message::PairResult { address, status: 0 });
                        }
                        Message::OutputReport { dev, report, .. } if report[0] == 0x02 => {
                            let mut reply =
                                vec![0x06, report[1], 1, 1, report[4], 0x10, 0x78, 0, 0, 1];
                            reply.extend_from_slice(&[0; 16]);
                            node.give(Message::InputReport { dev, report: reply });
                        }
                        _ => {}
                    }
                }
            }
        };
        let joycons = [
            DevConnected {
                transport: Transport::Le,
                ..pad(1, 0x2066, "Joy-Con 2 (R)")
            },
            DevConnected {
                transport: Transport::Le,
                ..pad(2, 0x2067, "Joy-Con 2 (L)")
            },
        ];
        // What a running service does about once a second.
        let tick = || {
            for computer in [&main, &desk] {
                computer.shared().pairing_tick(Instant::now());
            }
        };
        wait_until("both nodes on main's page", || {
            tick();
            play(&joycons);
            let state = window.state_json();
            let list = state["nodes"].as_array().cloned().unwrap_or_default();
            serials.iter().all(|serial| {
                list.iter()
                    .any(|n| n["serial"] == *serial && n["pairing"] == true)
            })
        });
        main.shared().scan_everywhere(None, None).unwrap();
        for ((node, joycon), serial) in nodes.iter().zip(&joycons).zip(serials) {
            node.give(Message::ScanResult(
                blueteeth::tunnel::message::ScanResult {
                    transport: Transport::Le,
                    address_type: 0,
                    address: joycon.address,
                    rssi: -50,
                    class_of_device: 0,
                    appearance: 0,
                    flags: 2,
                    name: joycon.name.clone(),
                },
            ));
            wait_until("the pairing started", || {
                play(&joycons);
                main.shared()
                    .pair_everywhere(joycon.address, Some(serial))
                    .is_ok()
            });
            // The first one's record doesn't stand in for the second.
            wait_until("this one saved", || {
                play(&joycons);
                let pair = shown();
                pair["address"] == address(&joycon.address).as_str() && pair["remembers"] == true
            });
        }
        // "Pair another": nothing left, here or there.
        main.shared().dismiss_pair_everywhere().unwrap();
        assert!(desk.shared().pairing_json()["pair"].is_null());
        wait_until("an empty page", || shown().is_null());
        // Forgotten on main: the desk's node is told too, though neither
        // has been heard since, and nothing is kept of it on either.
        let text = address(&joycons[1].address);
        main.shared().forget_whole(joycons[1].address, true);
        let mut told = [false; 2];
        wait_until("both nodes told to forget it", || {
            tick();
            for (node, told) in nodes.iter().zip(&mut told) {
                *told |= node.got.try_iter().any(|m| {
                    matches!(m, Message::BondDelete { address } if address == joycons[1].address)
                });
            }
            told == [true; 2]
        });
        wait_until("its name gone on both", || {
            tick();
            [&main, &desk]
                .iter()
                .all(|c| !c.shared().model().remembered.contains_key(&text))
        });
        drop(nodes);
        main.close();
        desk.close();
    }

    #[test]
    fn main_going_away_keeps_its_devices_for_the_grace_period() {
        let main = Computer::new("grace-main", false);
        let desk = Computer::new("grace-desk", false);
        let (code, _) = desk.shared().computers().open_code().unwrap();
        main.shared()
            .computers()
            .add(desk.listener.local_addr(), &code)
            .unwrap();
        let (main_id, _) = main.shared().computers().this();
        // The desk may hear of it a moment after `add` returns.
        wait_until("the desk to know main", || {
            desk.shared().is_computer_link(&main_id)
        });

        // On the desk, main is a node: its link ends with a device on it.
        let (server, options) = (Server::new(), &desk.options);
        let (outputs, _sent) = mpsc::channel();
        let mut presenting = Presenting::default();
        let dev = ds4();
        connect_on(&mut presenting, &server, options, &main_id, &dev, &outputs);
        presenting.release_all(&server, options, &main_id, false);
        assert!(presenting.devices.is_empty());
        assert_eq!(
            lock_grace(&options.grace).len(),
            1,
            "kept, to be taken back"
        );

        // So are a Wi-Fi node's when its link is lost.
        let mut presenting = Presenting::default();
        let xbox = pad(4, 0x09CC, "Wireless Controller");
        connect(&mut presenting, &server, options, &xbox, &outputs);
        presenting.release_all(&server, options, NODE, true);
        assert_eq!(lock_grace(&options.grace).len(), 2, "kept, to be resumed");

        // A real node's devices still go at once when it's gone.
        let mut presenting = Presenting::default();
        let other = pad(3, 0x09CC, "Wireless Controller");
        connect(&mut presenting, &server, options, &other, &outputs);
        presenting.release_all(&server, options, NODE, false);
        assert_eq!(lock_grace(&options.grace).len(), 2, "not kept");
        main.close();
        desk.close();
    }
}
