//! One node's session: from its open tunnel until it's gone. Messages go
//! both ways between the node, its devices here and the window.

use std::collections::HashMap;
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
use blueteeth::tunnel::message::{kind, DevConnected, Message, PadState, ReplyStatus, SLOT_USB};
use blueteeth::web::devtools::IDENTIFY_FOR;
use blueteeth::web::model::{Link, UpdateEvent};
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
use crate::quick::{Quick, Repeats, Testers};
use crate::routing::{choices_for, routing_owner, target_for, Routing};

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
