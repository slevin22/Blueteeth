//! One node's session: from its open tunnel until it's gone. Messages go
//! both ways between the node, its devices here and the window.

use std::collections::{HashMap, HashSet, VecDeque};
use std::error::Error;
use std::net::SocketAddrV4;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use blueteeth::computers::Target;
use blueteeth::console::{mouse_buttons, pad_state, Connection, MOUSE_FIRMWARE};
use blueteeth::hex::{address_text as address, encode as hex};
use blueteeth::hid_report::InputMap;
use blueteeth::latency::ClockSync;
use blueteeth::ota::Updater;
use blueteeth::pads::{self, is_still};
use blueteeth::profile::switch::gen2_host::HostPairing;
use blueteeth::profile::switch::Role;
use blueteeth::profile::tuning::Activity;
use blueteeth::profile::{self, Converter};
use blueteeth::quick_switch::{pad_held, Button};
use blueteeth::report_requests::{Asked, ReportRequests};
use blueteeth::server::Server;
use blueteeth::signing::SLOTS_FIRMWARE;
use blueteeth::test_data;
use blueteeth::touchpad;
use blueteeth::tunnel::input::INPUT_FIRMWARE;
use blueteeth::tunnel::link::{self, LinkReader, LinkWriter};
use blueteeth::tunnel::message::{
    kind, AudioFormat, AudioStatus, DevConnected, Hello, Message, MessageError, MicState, PadLink,
    PadState, ReplyStatus, SlotInfo, WifiNetwork, SLOT_USB,
};
use blueteeth::web::devtools::IDENTIFY_FOR;

use blueteeth::web::model::{Later, Link, UpdateEvent};
use blueteeth::web::node_wifi::Said;
use blueteeth::web::{Shared, LAST_OPEN_SETUP_FIRMWARE};
use blueteeth::xbox360::State;
use log::{debug, error, info, warn};

use crate::attach::{plug_mouse, remove_device};
use crate::grace::{lock_grace, settle};
use crate::latency::{host_us, lock_sync, show_summary, DeviceLatency, STATS_INTERVAL};
use crate::node_setup::{
    apply_update, net_setup_for, slot_status_text, slot_summary, NET_SETUP_CHECK,
    NET_SETUP_FIRMWARE,
};
use crate::options::Options;
use crate::players::{disconnect_idle, show_players, Idle, ShownPlayers};
use crate::presenting::{lock_joycons, Presenting};
use crate::quick::{Last, Quick, Repeats, Testers};
use crate::routing::{choices_for, routing_owner, target_for, Routing};

mod input;
mod messages;

/// How long a node read waits before checking again (no work happens then;
/// it only bounds how long the thread can't notice it should stop).
const READ_WAIT: Duration = Duration::from_secs(1);

/// How often the node's clock is checked, for latency (M3b).
const PING_INTERVAL: Duration = Duration::from_millis(200);

/// `DEV_DISCONNECTED` reason: the link was lost (supervision timeout).
pub(crate) const LINK_LOST: u8 = 0x08;

/// A node on Wi-Fi that sends nothing for this long is gone (it answers the
/// 200 ms PINGs, so this is many missed answers). USB notices unplugging
/// itself; TCP may not notice a node that lost power for minutes.
const WIFI_SILENCE: Duration = Duration::from_secs(5);

/// After this long without anything from it, what its devices hold is let go:
/// a stick must not stay pushed until the node is given up on.
const WIFI_QUIET: Duration = Duration::from_millis(1500);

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
/// until every sender is gone or the tunnel fails. What waits goes before
/// sound, and of sound that waits only the newest [`MAX_SOUND`]: a slow link
/// must not hold input's answers up, nor play what is long over.
///
/// A failure sets `failed`,
/// which ends the node's session, so the node is found again and reopened
/// (it may have restarted).
fn run_writer(
    node: String,
    mut writer: LinkWriter,
    outputs: mpsc::Receiver<Message>,
    sync: Arc<Mutex<ClockSync>>,
    failed: Arc<AtomicBool>,
) {
    let mut waiting = Waited::default();
    while let Some(message) = waiting.next(&outputs) {
        if let Message::Ping { cookie } = message {
            lock_sync(&sync).ping_sent(cookie, host_us());
        }
        if let Err(e) = writer.send(&message) {
            let kind = message.kind();
            warn!("node {node}: can't send message {kind:#04x}: {e}; closing the tunnel");
            failed.store(true, Ordering::Relaxed);
            return;
        }
    }
}

/// The most packets of sound that wait to be written: about 100 ms.
const MAX_SOUND: usize = 8;

/// Messages taken from the channel and not written yet.
#[derive(Default)]
struct Waited {
    /// In order, but for sound.
    others: VecDeque<Message>,
    sound: VecDeque<Message>,
}

impl Waited {
    /// The next to write; waits for one. `None` once every sender is gone.
    fn next(&mut self, outputs: &mpsc::Receiver<Message>) -> Option<Message> {
        if self.others.is_empty() && self.sound.is_empty() {
            self.take(outputs.recv().ok()?);
        }
        while let Ok(message) = outputs.try_recv() {
            self.take(message);
        }
        self.others.pop_front().or_else(|| self.sound.pop_front())
    }

    fn take(&mut self, message: Message) {
        match message {
            Message::AudioData { .. } | Message::AudioVoice { .. } => {
                if self.sound.len() == MAX_SOUND {
                    self.sound.pop_front();
                }
                self.sound.push_back(message);
            }
            // Starting and stopping: what waits is of before.
            Message::AudioPlay { dev, playing, .. } => {
                if !playing {
                    self.sound
                        .retain(|m| !matches!(m, Message::AudioData { dev: d, .. } if *d == dev));
                }
                self.others.push_back(message);
            }
            other => self.others.push_back(other),
        }
    }
}

/// Runs one node until it's unplugged, its tunnel fails, or `stop` is set.
pub(crate) fn run_node(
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
pub(crate) fn run_fenced(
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
    let trusted = if options.shared.is_phones_link(node) {
        true // made here
    } else if options.shared.is_computer_link(node) {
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
    reader: LinkReader,
    writer: LinkWriter,
    (outputs, outputs_rx): (Sender<Message>, mpsc::Receiver<Message>),
    server: &Server,
    options: &Options,
    stop: &AtomicBool,
) -> Result<(), Box<dyn Error>> {
    let wifi = reader.is_net();
    let sync = Arc::new(Mutex::new(ClockSync::default()));
    let writer_node = node.to_owned();
    let writer_sync = sync.clone();
    let failed = Arc::new(AtomicBool::new(false));
    let writer_failed = failed.clone();
    thread::spawn(move || run_writer(writer_node, writer, outputs_rx, writer_sync, writer_failed));

    let phones = options.shared.is_phones_link(node);
    let computer = options.shared.is_computer_link(node);
    if computer {
        // A new connection: its share messages start afresh.
        options.shared.computers().forget_link(node, false);
    }
    let now = Instant::now();
    let session = Session {
        node,
        server,
        options,
        stop,
        reader,
        outputs,
        failed,
        sync,
        wifi,
        computer: computer || phones,
        phones,
        cable: !wifi && !computer && !phones && !options.shared.on_serial_port(node),
        firmware: [0; 3],
        can_get_reports: false,
        last_frame: now,
        let_go: false,
        next_ping: now,
        cookie: 0,
        next_stats: now + STATS_INTERVAL,
        can_net_setup: false,
        net_setup_sent: false,
        net_setup_target: None,
        next_net_setup: now,
        update: None,
        console: None,
        presenting: Presenting::default(),
        presentation_epoch: options.shared.presentation_epoch(),
        routing: Routing::default(),
        routes_epoch: options.shared.computers().epoch(),
        waiting: Waiting::new(),
        allowed: Vec::new(),
        remembering: HashMap::new(),
        sounds: HashMap::new(),
        mics: HashSet::new(),
        requests: ReportRequests::default(),
        later: Later::default(),
        latency: HashMap::new(),
        shown_players: ShownPlayers::default(),
        players_epoch: None,
        idle: Idle::default(),
        identifying: HashMap::new(),
        quick: Quick::default(),
        testers: Testers::default(),
        repeats: Repeats::default(),
        made: None,
    };
    session.run()
}

/// A message that arrived, or one made here.
struct Arrived {
    message: Result<Message, MessageError>,
    /// The node's clock when it was sent, in µs.
    timestamp: u32,
    /// Made here, for turbo or a macro: no new report of the device.
    again: bool,
}

/// When a message was sent by the node's clock, when it came by this
/// computer's, and whether it's one [made here](Arrived::again).
#[derive(Clone, Copy)]
struct At {
    timestamp: u32,
    received: u64,
    again: bool,
}

/// A node's session: what's known of the node, and the devices connected to it.
struct Session<'a> {
    node: &'a str,
    server: &'a Server,
    options: &'a Options,
    /// Set to end the session.
    stop: &'a AtomicBool,
    reader: LinkReader,
    /// To the node, through [`run_writer`].
    outputs: Sender<Message>,
    /// Writing to the node failed.
    failed: Arc<AtomicBool>,
    /// The node's clock against this computer's.
    sync: Arc<Mutex<ClockSync>>,

    wifi: bool,
    /// A main computer connected as a node, or this one's phones: no node
    /// actions for it.
    computer: bool,
    /// The phones that play as controllers ([`crate::guest_pads`]).
    phones: bool,
    /// On this PC's USB. A serial port's chip can't be a keyboard, whatever
    /// the node behind it is.
    cable: bool,
    firmware: [u8; 3],
    can_get_reports: bool,
    last_frame: Instant,
    /// Let go of what was held since then ([`WIFI_QUIET`]).
    let_go: bool,
    next_ping: Instant,
    cookie: u32,
    next_stats: Instant,

    /// Its Wi-Fi link, set up over USB. Checked now and then, not only at
    /// HELLO: the owner may turn Wi-Fi nodes on while it's plugged in.
    can_net_setup: bool,
    net_setup_sent: bool,
    net_setup_target: Option<SocketAddrV4>,
    next_net_setup: Instant,
    /// A firmware update being sent (docs/ota.md).
    update: Option<Updater>,
    /// This node is plugged into a game console, and has said so.
    console: Option<Connection>,

    /// Devices that play on this computer.
    presenting: Presenting,
    presentation_epoch: u64,
    /// Devices that play on other computers, and the hub's count of changes
    /// that can move them.
    routing: Routing,
    routes_epoch: u64,
    /// Devices that wait until somebody allows them.
    waiting: Waiting,
    /// Allowed now: handled as if they had just connected.
    allowed: Vec<DevConnected>,
    /// Switch 2 controllers just paired, storing this node's address; held
    /// until they have.
    remembering: HashMap<u8, (DevConnected, HostPairing)>,

    /// What the headphones here take, and how loud they are: for where they
    /// play next, as their node says it once.
    sounds: HashMap<u8, AudioFormat>,
    /// Those whose microphone is open, or about to be.
    mics: HashSet<u8>,
    requests: ReportRequests,
    later: Later,
    latency: HashMap<u8, DeviceLatency>,
    /// The player slot each device's lights were given, and the slot table
    /// they're from (`None`: look again).
    shown_players: ShownPlayers,
    players_epoch: Option<u64>,
    idle: Idle,
    /// Devices rumbling for Identify, until when.
    identifying: HashMap<u8, Instant>,
    quick: Quick,
    testers: Testers,
    repeats: Repeats,
    /// What was made of the report that is taken again now.
    made: Option<(u8, Vec<u8>)>,
}

impl Session<'_> {
    /// Runs until the node is gone, or its session has to end.
    fn run(mut self) -> Result<(), Box<dyn Error>> {
        let result = loop {
            if !self.presenting.on_console.is_empty() {
                self.presenting
                    .leave_consoles(self.options.shared.grace_period());
            }
            self.presenting.leave_tvs();
            self.presenting.leave_pads();
            let now = Instant::now();
            if let Some(result) = self.ended(now) {
                break result;
            }
            self.set_up_wifi(now);
            self.update_firmware(now);
            self.follow_choices(now);
            self.identify(now);
            self.show_player_numbers();
            self.each_ping(now);
            self.print_stats(now);
            self.answer_late(now);
            let until = self.wait_until(now);
            match self.next_message(until, now) {
                Ok(Some(arrived)) => self.take(arrived),
                Ok(None) => self.let_go_if_quiet(),
                Err(e) => break Err(e),
            }
        };
        let (node, options) = (self.node, self.options);

        // Nor are a Wi-Fi node's devices leaving when it goes home or is on USB
        // now: it's back in a moment, here or on another server.
        let lost = self.wifi && (result.is_err() || self.moves_on());
        self.presenting
            .release_all(self.server, options, node, lost);
        self.presenting
            .leave_consoles(options.shared.grace_period());
        self.presenting.leave_tvs();
        self.presenting.leave_pads();
        self.routing.release_all(options);
        result
    }

    /// Nothing is waiting to be read: a Wi-Fi node that has said nothing for a
    /// while may not be back.
    fn let_go_if_quiet(&mut self) {
        if self.wifi && !self.let_go && self.last_frame.elapsed() > WIFI_QUIET {
            self.let_go = true;
            self.repeats.only(|_| false);
            self.presenting.let_go_all(self.node);
        }
    }

    /// Whether a Wi-Fi link closed on purpose was closed for another of the
    /// node's: not if it was removed, or nodes may not use Wi-Fi any more.
    fn moves_on(&self) -> bool {
        let known = self.options.keys.as_ref();
        !self.computer
            && self.options.shared.config().settings.network.wifi_nodes
            && known.is_some_and(|keys| matches!(keys.key(self.node), Ok(Some(_))))
    }

    /// Whether the session ends now, and how.
    fn ended(&self, now: Instant) -> Option<Result<(), Box<dyn Error>>> {
        let (node, options) = (self.node, self.options);
        if self.failed.load(Ordering::Relaxed) {
            return Some(Err("can't write to the node".into()));
        }
        if self.stop.load(Ordering::Relaxed) {
            info!("node {node}: closing its Wi-Fi link");
            return Some(Ok(()));
        }
        if self.phones {
            // This computer's id is a new one: they're connected again as that.
            let renamed = !options.shared.is_phones_link(node);
            return renamed.then_some(Ok(()));
        }
        if self.computer && !options.shared.computers().is_used_by(node) {
            info!("node {node}: that computer was removed; closing its link");
            return Some(Ok(()));
        }
        if self.wifi && now.duration_since(self.last_frame) > WIFI_SILENCE {
            return Some(Err("nothing from it over Wi-Fi for 5 s".into()));
        }
        if self.wifi
            && !self.computer
            && now >= self.next_ping
            && options.shared.node_goes_home(node)
        {
            info!("node {node}: going to its home server; closing its Wi-Fi link");
            return Some(Ok(()));
        }
        None
    }

    /// Gives a node on USB what it needs to connect over Wi-Fi.
    fn set_up_wifi(&mut self, now: Instant) {
        let (node, options) = (self.node, self.options);
        if self.can_net_setup && !self.net_setup_sent && now >= self.next_net_setup {
            if let Some((setup, target)) = net_setup_for(node, self.firmware, options) {
                info!("node {node}: setting up its Wi-Fi link to {target}");
                let _ = self.outputs.send(setup);
                self.net_setup_sent = true;
                self.net_setup_target = Some(target);
            }
            self.next_net_setup = now + NET_SETUP_CHECK;
        }
    }

    /// Sends the node new firmware (docs/ota.md), alongside everything else.
    fn update_firmware(&mut self, now: Instant) {
        let (node, options) = (self.node, self.options);
        if self.update.is_none() {
            if let Some(mut request) = options.shared.take_update_request(node) {
                // Firmware with key slots checks the slot named; this
                // server's own slot is the one its signing key is in.
                if request.signature.is_some() && self.firmware >= SLOTS_FIRMWARE {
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
                let _ = self.outputs.send(begin);
                self.update = Some(started);
            }
        }
        if let Some(actions) = self.update.as_mut().map(|u| u.poll(now)) {
            apply_update(
                node,
                &mut self.update,
                actions,
                &self.outputs,
                &options.shared,
            );
        }
    }

    /// Follows what was chosen in the window, or changed on another server:
    /// devices are moved, or plugged in again in Windows, Bluetooth untouched.
    fn follow_choices(&mut self, now: Instant) {
        let (node, options) = (self.node, self.options);
        // "Reconnect" from the window, and presentation changes: plugged in
        // again in Windows, Bluetooth untouched.
        let mut rebuild: Vec<u8> = options
            .shared
            .take_reconnects(node)
            .iter()
            .filter_map(|address| self.presenting.dev_of(address))
            .collect();
        // Joy-Cons whose pair changed through another device (on any node).
        let asked: Vec<u8> = lock_joycons(&options.joycons)
            .take_asks(node)
            .iter()
            .filter_map(|address| self.presenting.dev_of(address))
            .collect();
        if !asked.is_empty() {
            info!("node {node}: Joy-Con pairing changed for dev {asked:?}; plugging in again");
            rebuild.extend(asked);
        }
        let epoch = options.shared.presentation_epoch();
        let computers_epoch = options.shared.computers().epoch();
        // The other half of a Joy-Con pair coming or going is a new route.
        let look_again = epoch != self.presentation_epoch || computers_epoch != self.routes_epoch;
        if look_again {
            self.routes_epoch = computers_epoch;
            self.hold_refused(now);
            self.move_devices();
            self.presentation_epoch = epoch;
            let changed = self.presenting.changed(options);
            if !changed.is_empty() {
                info!("node {node}: presentation changed for dev {changed:?}; plugging in again");
            }
            rebuild.extend(changed);
        }
        if !rebuild.is_empty() {
            for dev in &rebuild {
                self.requests.forget(*dev);
                self.latency.remove(dev);
                self.shown_players.lights.remove(dev); // a fresh device: show it again
            }
            self.players_epoch = None;
            for dev in self
                .presenting
                .rebuild(self.server, options, node, &rebuild, &self.outputs)
            {
                if let (Some((announced, _)), Some((_, converter))) = (
                    self.presenting.announced.get(&dev),
                    self.presenting.devices.get(&dev),
                ) {
                    if self.can_get_reports {
                        for asked in reports_to_read(announced, converter, options) {
                            let _ = self.outputs.send(self.requests.ask(asked, Instant::now()));
                        }
                    }
                }
            }
            for dev in rebuild {
                self.sound_again(dev);
            }
        }
    }

    /// Holds devices that may no longer play as they are presented.
    fn hold_refused(&mut self, now: Instant) {
        let (node, options) = (self.node, self.options);
        // Shown as they are from now on, or on another PC: may they be?
        let playing = self.presenting.announced.values().map(|(dev, _)| dev);
        let playing = playing.chain(self.routing.devices.values().map(|away| &away.announced));
        let stopped: Vec<DevConnected> = playing
            .filter(|dev| !may_play(options, (node, self.cable), dev, None))
            .cloned()
            .collect();
        for announced in stopped {
            let dev = announced.dev;
            if self.routing.take(options, dev, 0x16).is_none() {
                self.presenting.release(self.server, options, node, dev);
                self.presenting.on_console.remove(&dev);
                self.presenting.announced.remove(&dev);
                self.forget(dev);
            }
            options.shared.model().device_disconnected(node, dev);
            self.waiting.insert(dev, (announced, now));
        }
    }

    /// Moves devices that play on another computer from now on, or here again.
    fn move_devices(&mut self) {
        let (node, options) = (self.node, self.options);
        for (dev, target) in self.routing.moves(&self.presenting, options, node) {
            // Out of where it plays now…
            let reason = self.routing.reason_to_leave(options, dev);
            let announced = if let Some(away) = self.routing.take(options, dev, reason) {
                away.announced
            } else if let Some((announced, _)) = self.presenting.announced.get(&dev).cloned() {
                let lender = options.shared.lent_by(&address(&announced.address));
                if lender == Some(options.shared.computers().own_id()) {
                    self.presenting.lend(self.server, options, node, dev);
                } else {
                    self.presenting.release(self.server, options, node, dev);
                }
                // Moved, not away: its slot on a console is free.
                self.presenting.on_console.remove(&dev);
                self.presenting.announced.remove(&dev);
                self.forget(dev);
                announced
            } else {
                continue;
            };
            // …and into where it plays from now on.
            if target != Target::Here {
                self.routing
                    .place(options, node, &announced, target, &self.outputs);
                self.sound_again(dev);
                continue;
            }
            info!("node {node} dev {dev}: plays here now");
            self.players_epoch = None;
            let choices = choices_for(options, &announced);
            if !self.presenting.carry_on(
                self.server,
                options,
                node,
                &announced,
                &self.outputs,
                &choices,
            ) && !self.presenting.present(
                self.server,
                options,
                node,
                &announced,
                &self.outputs,
                choices,
            ) {
                if !self.presenting.devices.contains_key(&dev) {
                    options.shared.model().device_disconnected(node, dev);
                }
                continue;
            }
            self.sound_again(dev);
            if let (true, Some((_, converter))) =
                (self.can_get_reports, self.presenting.devices.get(&dev))
            {
                for asked in reports_to_read(&announced, converter, options) {
                    let _ = self.outputs.send(self.requests.ask(asked, Instant::now()));
                }
            }
        }
    }

    /// Identify from the window: rumble, then stop and show the player number on
    /// the lights again.
    fn identify(&mut self, now: Instant) {
        let (node, options) = (self.node, self.options);
        for address in options.shared.take_identify(node) {
            let Some(dev) = self.presenting.dev_of(&address) else {
                continue;
            };
            if let Some((_, converter)) = self.presenting.devices.get_mut(&dev) {
                if converter.identify(true, dev, &self.outputs) {
                    self.identifying.insert(dev, now + IDENTIFY_FOR);
                }
            }
        }
        let finished: Vec<u8> = self
            .identifying
            .iter()
            .filter(|(_, until)| **until <= now)
            .map(|(dev, _)| *dev)
            .collect();
        for dev in finished {
            self.identifying.remove(&dev);
            if let Some((_, converter)) = self.presenting.devices.get_mut(&dev) {
                converter.identify(false, dev, &self.outputs);
            }
            self.shown_players.lights.remove(&dev);
            self.players_epoch = None;
        }
    }

    /// Shows devices' player numbers on their lights, if any changed.
    fn show_player_numbers(&mut self) {
        let (node, options) = (self.node, self.options);
        let epoch = options.shared.players_epoch();
        if self.players_epoch != Some(epoch) || self.shown_players.given_changed(&self.presenting) {
            self.players_epoch = Some(epoch);
            show_players(
                node,
                &mut self.presenting,
                &mut self.shown_players,
                &options.shared,
            );
        }
    }

    /// What is done every [`PING_INTERVAL`].
    fn each_ping(&mut self, now: Instant) {
        let (node, options) = (self.node, self.options);
        if now < self.next_ping {
            return;
        }
        options.shared.identity_tick(now);
        options.shared.consoles_tick(now);
        options.shared.name_software_node(node);
        self.cookie = self.cookie.wrapping_add(1);
        let _ = self.outputs.send(Message::Ping {
            cookie: self.cookie,
        });
        self.next_ping = now + PING_INTERVAL;
        if !self.phones {
            disconnect_idle(
                node,
                &self.presenting,
                &mut self.idle,
                &self.outputs,
                &options.shared,
                now,
            );
        }
        for (dev, since) in self.waiting.values() {
            let held_for = Some(now.duration_since(*since));
            if may_play(options, (node, self.cable), dev, held_for) {
                self.allowed.push(dev.clone());
            }
        }
        for dev in &self.allowed {
            self.waiting.remove(&dev.dev);
        }
    }

    /// `--stats`.
    fn print_stats(&mut self, now: Instant) {
        let (node, options) = (self.node, self.options);
        if options.stats && now >= self.next_stats {
            for (dev, stats) in &mut self.latency {
                show_summary(node, *dev, "Bluetooth to service", stats.tunnel.take());
                show_summary(node, *dev, "Bluetooth to USB/IP", stats.delivered.take());
            }
            if let Some(rtt) = lock_sync(&self.sync).best_round_trip() {
                info!("node {node}: clock estimate within ±{} us", rtt / 2);
            }
            self.next_stats = now + STATS_INTERVAL;
        }
    }

    /// Report requests no answer came to, and converters that wait for a time.
    fn answer_late(&mut self, now: Instant) {
        let node = self.node;
        for asked in self.requests.expired(now) {
            warn!(
                "node {node} dev {}: no answer to GET_REPORT type {} ID {}",
                asked.dev, asked.report_type, asked.report_id
            );
            if let Some((_, converter)) = self.presenting.devices.get_mut(&asked.dev) {
                converter.report_reply(
                    asked.report_type,
                    asked.report_id,
                    ReplyStatus::TimedOut,
                    &[],
                );
            }
        }
        for (_, converter) in self.presenting.devices.values_mut() {
            if converter.wake_at().is_some_and(|at| at <= now) {
                converter.tick(now);
            }
        }
    }

    /// When to stop waiting for the node's next message: something else is due.
    fn wait_until(&mut self, now: Instant) -> Instant {
        let (node, options) = (self.node, self.options);
        let wake = self
            .presenting
            .devices
            .values()
            .filter_map(|(_, c)| c.wake_at())
            .min();
        // The stats deadline counts only when stats are on: otherwise it
        // stays in the past and the read would never wait (or read) again.
        let mut wait = self.next_ping.min(now + READ_WAIT);
        if options.stats {
            wait = wait.min(self.next_stats);
        }
        if let Some(until) = self.identifying.values().min() {
            wait = wait.min((*until).max(now));
        }
        // Switch 2 controllers just paired store their node.
        self.remembering
            .retain(|dev, (held, pairing)| match pairing.pump(now) {
                Ok(report) => {
                    if let Some(report) = report {
                        let _ = self.outputs.send(Message::OutputReport {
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
                    self.allowed.push(held.clone());
                    wait = now;
                    false
                }
            });
        self.quick.follow(options, &self.presenting, now);
        if let Some(due) = self.quick.due_at() {
            wait = wait.min(due.max(now));
        }
        let wake = match (wake, self.update.as_ref().and_then(Updater::wake_at)) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let wait = wake.map_or(wait, |at| wait.min(at.max(now)));
        // What input left for the model, as soon as it's free.
        let wait = if self.later.any() {
            settle(options, node, &mut self.later, false);
            wait.min(now + Duration::from_millis(10))
        } else {
            wait
        };
        self.repeats
            .only(|dev| self.presenting.devices.contains_key(&dev));
        self.repeats
            .next_at()
            .map_or(wait, |at| wait.min(at.max(now)))
    }

    /// The next message: one of ours that is due, or the node's. `None`: nothing
    /// came in time.
    fn next_message(
        &mut self,
        until: Instant,
        now: Instant,
    ) -> Result<Option<Arrived>, Box<dyn Error>> {
        Ok(Some(if let Some(dev) = self.allowed.pop() {
            Arrived {
                message: Ok(Message::DevConnected(dev)),
                timestamp: 0,
                again: false,
            }
        } else if let Some((dev, last)) = self.repeats.due(now) {
            self.made = last.made;
            Arrived {
                message: Ok(Message::InputReport {
                    dev,
                    report: last.report,
                }),
                timestamp: last.timestamp,
                again: true,
            }
        } else {
            let frame = match self.reader.next(until) {
                Ok(Some(frame)) => frame,
                Ok(None) => return Ok(None),
                Err(e) => return Err(e.into()),
            };
            self.last_frame = Instant::now();
            self.let_go = false;
            self.later.frame(self.last_frame);
            let message = Message::decode(frame.kind, &frame.payload);
            Arrived {
                message,
                timestamp: frame.timestamp,
                again: false,
            }
        }))
    }

    /// What the session keeps of a device that plays here, when it no longer does.
    fn forget(&mut self, dev: u8) {
        self.shown_players.lights.remove(&dev);
        self.latency.remove(&dev);
        self.requests.forget(dev);
        self.idle.forget(dev);
        self.identifying.remove(&dev);
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_waits_goes_before_sound_and_old_sound_is_dropped() {
        let (outputs, queue) = mpsc::channel();
        let sound = |number| Message::AudioData {
            dev: 1,
            number,
            frames: 1,
            data: Vec::new(),
        };
        let play = |playing| Message::AudioPlay {
            dev: 1,
            playing,
            keep_ms: 80,
        };
        let send = |message| assert!(outputs.send(message).is_ok());
        let mut waited = Waited::default();
        send(play(true));
        for number in 0..12 {
            send(sound(number));
        }
        send(Message::Ping { cookie: 7 });
        assert_eq!(waited.next(&queue), Some(play(true)));
        assert_eq!(waited.next(&queue), Some(Message::Ping { cookie: 7 }));
        assert_eq!(waited.next(&queue), Some(sound(4)));
        send(play(false));
        send(play(true));
        send(sound(20));
        assert_eq!(waited.next(&queue), Some(play(false)));
        assert_eq!(waited.next(&queue), Some(play(true)));
        assert_eq!(waited.next(&queue), Some(sound(20)));
        drop(outputs);
        assert_eq!(waited.next(&queue), None);
    }
}
