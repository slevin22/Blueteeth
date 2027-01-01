//! Nodes plugged into this computer: on USB, or behind a serial port.

use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use blueteeth::computers;
use blueteeth::server::Server;
use blueteeth::tunnel::child::Backoff;
use blueteeth::tunnel::link::{self, LinkReader};
use blueteeth::tunnel::message::{kind, Message};
use blueteeth::web::model::Link;
use blueteeth::web::serial_flash::Probe;
use blueteeth::web::Shared;
use log::{debug, info, warn};

use crate::active::{claim, on_wifi, usb_contact, ActiveNodes};
use crate::options::Options;
use crate::session::{run_fenced, run_node};

/// Logs `text` as a warning the first time only.
pub(crate) fn warn_once(text: &str) {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let mut seen = SEEN
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if seen.len() < 64 && seen.insert(text.to_owned()) {
        warn!("{text}");
    }
}

/// Nodes that are listed on USB but couldn't be opened (another program has
/// one, or its driver is missing): tried again ever later, and left alone on
/// Wi-Fi meanwhile.
#[derive(Default)]
struct Unopened(HashMap<String, (Backoff, Instant, String)>);

impl Unopened {
    /// Whether `serial` may be tried now.
    fn may_try(&self, serial: &str, now: Instant) -> bool {
        self.0.get(serial).is_none_or(|(_, next, _)| now >= *next)
    }

    /// Opening it failed: whether that's news.
    fn failed(&mut self, serial: &str, why: &str, now: Instant) -> bool {
        let entry = self.0.entry(serial.to_owned());
        let (backoff, next, before) =
            entry.or_insert_with(|| (Backoff::default(), now, String::new()));
        *next = now + backoff.next(Duration::ZERO);
        let news = before != why;
        why.clone_into(before);
        news
    }

    /// Only those still `listed` are remembered: one plugged in again is
    /// tried at once.
    fn keep(&mut self, listed: &HashSet<&str>) {
        self.0.retain(|serial, _| listed.contains(serial.as_str()));
    }
}

fn unopened() -> std::sync::MutexGuard<'static, Unopened> {
    static ALL: OnceLock<Mutex<Unopened>> = OnceLock::new();
    ALL.get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Opens the node on USB, noting whether that worked.
fn open_node(serial: &str, info: &nusb::DeviceInfo) -> Option<(LinkReader, link::LinkWriter)> {
    match link::open(info) {
        Ok(tunnel) => {
            unopened().0.remove(serial);
            Some(tunnel)
        }
        Err(e) => {
            let why = e.to_string();
            if unopened().failed(serial, &why, Instant::now()) {
                warn!("node {serial}: can't open it on USB: {why}; trying again now and then");
            } else {
                debug!("node {serial}: still can't open it on USB: {why}");
            }
            None
        }
    }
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
pub(crate) fn start_serial_nodes(server: &Server, options: &Options, active: &ActiveNodes) {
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
        let Some(port_claimed) = claim(active, &port_key, Link::Usb) else {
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
            drop(port_claimed);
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
    let Some(claimed) = claim(active, &serial, Link::Usb) else {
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
            let result = run_fenced(
                &serial,
                (reader, writer),
                stats,
                server,
                options,
                &claimed.stop,
            );
            options.shared.serial_node_on(port, None);
            options.shared.model().node_stopped(&serial);
            usb_contact(options, &serial);
            result
        });
    match result {
        Ok(()) => info!("node {serial}: stopped"),
        Err(e) => warn!("node {serial}: stopped: {e}"),
    }
    drop(claimed);
    Probe::Node
}

/// Reads the frames after a fence until the node's `NODE_BOARD`, and returns
/// the serial number in it, if it has one.
pub(crate) fn serial_number_from_board(reader: &mut LinkReader) -> Option<String> {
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

/// Starts a thread for each node not already running.
pub(crate) fn start_new_nodes(server: &Server, options: &Options, active: &ActiveNodes) {
    let nodes = match link::find_nodes() {
        Ok(nodes) => nodes,
        Err(e) => {
            warn!("can't list USB devices: {e}");
            return;
        }
    };
    let listed = nodes.iter().filter_map(|n| n.serial_number()).collect();
    unopened().keep(&listed);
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
        if !unopened().may_try(&serial, Instant::now()) {
            continue;
        }
        // One on Wi-Fi keeps that link unless it can be had on USB.
        if on_wifi(active, &serial) && open_node(&serial, &info).is_none() {
            continue;
        }
        let Some(claimed) = claim(active, &serial, Link::Usb) else {
            continue;
        };

        let (server, options) = (server.clone(), options.clone());
        thread::spawn(move || {
            let Some(tunnel) = open_node(&serial, &info) else {
                return;
            };
            info!("node {serial}: found");
            options.shared.model().node_found(&serial, Link::Usb);
            usb_contact(&options, &serial);
            match run_node(&serial, tunnel, &server, &options, &claimed.stop) {
                Ok(()) => info!("node {serial}: stopped"),
                Err(e) => warn!("node {serial}: stopped: {e}"),
            }
            options.shared.model().node_stopped(&serial);
            usb_contact(&options, &serial);
            drop(claimed);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_that_cant_be_opened_is_tried_ever_later_and_said_once() {
        let (mut all, now) = (Unopened::default(), Instant::now());
        assert!(all.may_try("N1", now));
        assert!(all.failed("N1", "in use", now));
        assert!(!all.may_try("N1", now));
        assert!(!all.failed("N1", "in use", now), "said already");
        assert!(all.failed("N1", "no driver", now));
        assert!(all.may_try("N1", now + Duration::from_secs(3600)));
        assert!(all.may_try("N2", now));
        all.keep(&HashSet::from(["N2"]));
        assert!(all.may_try("N1", now), "plugged in again");
    }
}
