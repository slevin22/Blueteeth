//! ESP32 boards on USB-serial ports, for the Firmware page (docs/esp32.md):
//! which ports could hold one, which run a node, and flashing one through
//! its ROM loader ([`crate::esp_rom`]) — the ESP32's counterpart of
//! [`super::boards`]' BOOTSEL drives.
//!
//! The service's node scan (the binary) tries the same ports as nodes; it
//! asks [`SerialPorts::may_probe`] first, so a port being flashed is left
//! alone, and keeps here which ports didn't answer ([`ProbeBackoff`]) and
//! which run a node ([`Shared::serial_node_on`]).
//!
//! A board that runs a node can be flashed again, if the request names that
//! node (the window asks first): the way out when the node takes no updates
//! from this PC, its firmware built with another PC's key.
//!
//! A flash, in its own thread:
//!
//! 0. A node running on the port has its session ended, which frees the port.
//! 1. Open the port (the scan may hold it for a moment: a few tries).
//! 2. Reset into the ROM loader, write the build's files (bootloader,
//!    partition table, update data, app), check each, restart. Pairings and
//!    settings are in NVS, which isn't written: they stay.
//! 3. Wait for a node to answer on the port (the scan tries it at once): its
//!    serial number is shown. The node keeps its new image by itself (no
//!    trial after a flash).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use log::{info, warn};
use serde_json::{json, Value};

use super::Shared;
use crate::esp_rom::{self, Progress};
use crate::firmware::{self, version_text, Board, ESP32};
use crate::tunnel::link::ProbeBackoff;

/// How long a fresh node has to answer on its port after a flash.
const NODE_WAIT: Duration = Duration::from_secs(40);
/// How long a node running on the port has to let go of it.
const RELEASE_WAIT: Duration = Duration::from_secs(10);
/// How long the port is tried before giving up (the scan may hold it).
const OPEN_WAIT: Duration = Duration::from_secs(8);

/// Where a flash is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SerialStep {
    /// Opening the port and reaching the ROM loader.
    Connecting,
    /// Writing and checking the files.
    Writing,
    /// Written; waiting for the node to answer.
    WaitingForNode,
    /// The node answered.
    Done,
    /// It stopped; see the error.
    Failed,
}

impl SerialStep {
    fn text(self) -> &'static str {
        match self {
            Self::Connecting => "connecting",
            Self::Writing => "writing",
            Self::WaitingForNode => "waiting_for_node",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }
}

/// One flash of a board on a serial port.
#[derive(Debug, Clone)]
pub struct SerialJob {
    /// The port.
    pub port: String,
    /// The board it's flashed as.
    pub board: &'static Board,
    /// The firmware version written.
    pub version: [u8; 3],
    /// Where it is.
    pub step: SerialStep,
    /// Bytes written, of all.
    pub progress: Progress,
    /// Why it failed.
    pub error: Option<String>,
    /// The node that answered.
    pub serial: Option<String>,
}

/// What the node scan found on a port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    /// A node answered.
    Node,
    /// Opened, and nothing answered as a node.
    Silent,
    /// It couldn't be opened.
    Busy,
}

/// The serial ports, the nodes on them, and the flash of one.
#[derive(Debug, Default)]
pub struct SerialPorts {
    /// Ports that could hold an ESP32 board, as last listed.
    listed: Vec<String>,
    /// Port → the node running on it.
    nodes: HashMap<String, String>,
    /// Ports that didn't answer as a node.
    probes: ProbeBackoff,
    /// The current or last flash.
    job: Option<SerialJob>,
}

impl SerialPorts {
    /// Whether the node scan may open `port` now: not while it's flashed,
    /// and (`found`: a port found by itself, not listed by hand) not before
    /// its turn after not answering.
    #[must_use]
    pub fn may_probe(&self, port: &str, found: bool, now: Instant) -> bool {
        let flashing = self.job.as_ref().is_some_and(|j| {
            j.port == port && matches!(j.step, SerialStep::Connecting | SerialStep::Writing)
        });
        !flashing && (!found || self.probes.due(port, now))
    }

    /// The node scan's answer from `port`.
    pub fn probed(&mut self, port: &str, probe: Probe, now: Instant) {
        match probe {
            Probe::Node => self.probes.answered(port),
            Probe::Silent => self.probes.failed(port, now),
            Probe::Busy => self.probes.busy(port, now),
        }
    }

    /// The USB-serial ports there are now, from the node scan. Kept here, so
    /// nothing that holds the settings waits for a driver to list them.
    pub fn set_listed(&mut self, ports: Vec<String>) {
        self.probes.listed(&ports);
        self.listed = ports;
    }

    fn running(&self) -> bool {
        self.job.as_ref().is_some_and(|j| {
            matches!(
                j.step,
                SerialStep::Connecting | SerialStep::Writing | SerialStep::WaitingForNode
            )
        })
    }

    fn job_json(&self) -> Value {
        let Some(job) = &self.job else {
            return Value::Null;
        };
        json!({
            "port": job.port,
            "board": job.board.sdk,
            "board_name": job.board.name,
            "version": version_text(job.version),
            "state": job.step.text(),
            "done": job.progress.done,
            "total": job.progress.total,
            "error": job.error,
            "serial": job.serial,
        })
    }
}

/// The ESP32 boards Blueteeth builds for.
pub fn esp32_boards() -> impl Iterator<Item = &'static Board> {
    firmware::BOARDS.iter().filter(|b| b.family == ESP32)
}

impl Shared {
    /// The serial ports' state.
    pub fn serial_ports(&self) -> std::sync::MutexGuard<'_, SerialPorts> {
        self.serial_ports
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A node runs on `port` (`Some(serial)`), or no longer does (`None`).
    pub fn serial_node_on(&self, port: &str, serial: Option<&str>) {
        let mut ports = self.serial_ports();
        match serial {
            Some(serial) => {
                ports.nodes.insert(port.to_owned(), serial.to_owned());
            }
            None => {
                ports.nodes.remove(port);
            }
        }
    }

    /// Whether node `serial` is on a serial port of this PC.
    #[must_use]
    pub fn on_serial_port(&self, serial: &str) -> bool {
        self.serial_ports().nodes.values().any(|n| n == serial)
    }

    /// `serial_boards`: each port that could hold an ESP32 board, with the
    /// node on it; `serial_flash`: the current or last flash; and
    /// `esp32_boards`: the boards it can be flashed as, with whether this
    /// PC has their firmware.
    pub fn decorate_serial(&self, state: &mut Value, files: &super::live::Files) {
        let (ports, job) = {
            let serial = self.serial_ports();
            let ports: Vec<Value> = serial
                .listed
                .iter()
                .map(|port| json!({ "port": port, "node": serial.nodes.get(port) }))
                .collect();
            (ports, serial.job_json())
        };
        let boards: Vec<Value> = esp32_boards()
            .map(|b| {
                let version = files.boards.get(b.sdk);
                json!({ "sdk": b.sdk, "name": b.name, "version": version })
            })
            .collect();
        state["serial_boards"] = Value::Array(ports);
        state["serial_flash"] = job;
        state["esp32_boards"] = Value::Array(boards);
    }
}

/// `POST /api/v1/serial/flash` `{"port": "COM9", "board": "esp32_atom_u",
/// "replace": "<serial>"}`: starts flashing the board on `port` as `board`
/// (the only ESP32 board, if it names none). `replace` names the node that
/// runs on it, if one does. Returns the version.
///
/// # Errors
/// Why it wasn't started (as text for the window); nothing was written.
pub fn start_serial_flash_request(
    shared: &Arc<Shared>,
    body: &[u8],
) -> Result<(String, [u8; 3]), String> {
    let asked: Value = serde_json::from_slice(body).map_err(|_| "Say which port".to_owned())?;
    let port = asked["port"].as_str().ok_or("Say which port")?.to_owned();
    let board = match asked.get("board") {
        None | Some(Value::Null) => esp32_boards().next(),
        Some(Value::String(sdk)) => esp32_boards().find(|b| b.sdk == sdk),
        Some(_) => None,
    }
    .ok_or("Blueteeth has no firmware for that board")?;
    let replace = match asked.get("replace") {
        None | Some(Value::Null) => None,
        Some(Value::String(serial)) => Some(serial.as_str()),
        Some(_) => return Err("replace: the serial of the node on that port".into()),
    };
    let version = start_serial_flash(shared, &port, board, replace)?;
    Ok((port, version))
}

/// Starts flashing `board`'s firmware to the board on `port`, in its own
/// thread. Returns the version. `replace` is the node the owner agreed to
/// flash over; it has to be the one running on the port.
///
/// # Errors
/// Why it wasn't started: a port that isn't a listed USB-serial one,
/// one running a node that `replace` doesn't name or that is being updated,
/// a flash under way, or no firmware.
pub fn start_serial_flash(
    shared: &Arc<Shared>,
    port: &str,
    board: &'static Board,
    replace: Option<&str>,
) -> Result<[u8; 3], String> {
    // Before the ports are locked: the model is never locked after them.
    if replace.is_some_and(|node| shared.model().update_running(node, Instant::now())) {
        return Err("The node on that board is being updated. Wait for it to finish".into());
    }
    let image = shared
        .firmware_for(board)
        .map_err(|e| format!("No {} firmware on this PC: {e}", board.name))?;
    let folder: PathBuf = shared
        .firmware_file_for(board)
        .and_then(|file| file.parent().map(PathBuf::from))
        .ok_or_else(|| format!("No {} firmware on this PC", board.name))?;
    let files = esp_rom::load_build(&folder).map_err(|e| e.to_string())?;
    let running = {
        let mut serial = shared.serial_ports();
        if !serial.listed.iter().any(|p| p == port) {
            return Err(format!(
                "{port} isn't a USB-serial port Blueteeth can flash"
            ));
        }
        if serial.running() {
            return Err("Another board is being flashed".into());
        }
        let running = serial.nodes.get(port).cloned();
        if let Some(node) = running.as_ref().filter(|n| replace != Some(n.as_str())) {
            return Err(format!(
                "{port} runs node {node}. Say that it's to be flashed again"
            ));
        }
        serial.job = Some(SerialJob {
            port: port.to_owned(),
            board,
            version: image.version,
            step: SerialStep::Connecting,
            progress: Progress { done: 0, total: 0 },
            error: None,
            serial: None,
        });
        running
    };
    info!(
        "window: flashing {} {} onto the board on {port}{}",
        board.name,
        image.version_text(),
        running
            .as_ref()
            .map_or_else(String::new, |n| format!(", over node {n}"))
    );
    let (shared, port) = (shared.clone(), port.to_owned());
    thread::spawn(move || run_flash(&shared, &port, &files, running.as_deref()));
    Ok(image.version)
}

/// Ends `node`'s session and waits until it has let go of `port`. The scan
/// doesn't open it again meanwhile ([`SerialPorts::may_probe`]).
fn release(shared: &Shared, port: &str, node: &str, wait: Duration) -> bool {
    shared.end_session(node);
    let deadline = Instant::now() + wait;
    while shared.serial_ports().nodes.contains_key(port) {
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(50));
    }
    true
}

fn run_flash(
    shared: &Arc<Shared>,
    port: &str,
    files: &[esp_rom::FlashFile],
    running: Option<&str>,
) {
    let set = |f: &dyn Fn(&mut SerialJob)| {
        if let Some(job) = shared.serial_ports().job.as_mut() {
            f(job);
        }
    };
    if let Some(node) = running {
        if !release(shared, port, node, RELEASE_WAIT) {
            warn!("flash of the board on {port}: node {node} didn't let go of the port");
            set(&|job| {
                job.step = SerialStep::Failed;
                job.error = Some(
                    "The node on it didn't let go of the port, so nothing was written. Try again"
                        .into(),
                );
            });
            return;
        }
    }
    // The node scan may be trying the port: a few tries.
    let started = Instant::now();
    let result = loop {
        let result = esp_rom::flash(port, files, |progress| {
            set(&|job| {
                job.step = SerialStep::Writing;
                job.progress = progress;
            });
        });
        let busy = matches!(&result, Err(esp_rom::EspFlashError::Port(_)));
        if !busy || started.elapsed() > OPEN_WAIT {
            break result;
        }
        thread::sleep(Duration::from_millis(500));
    };
    if let Err(e) = result {
        warn!("flash of the board on {port}: {e}");
        set(&|job| {
            job.step = SerialStep::Failed;
            job.error = Some(e.to_string());
        });
        return;
    }
    info!("flash of the board on {port}: written; waiting for the node");
    {
        let mut serial = shared.serial_ports();
        serial.probes.forget(port);
        if let Some(job) = serial.job.as_mut() {
            job.step = SerialStep::WaitingForNode;
        }
    }
    let deadline = Instant::now() + NODE_WAIT;
    while Instant::now() < deadline {
        thread::sleep(Duration::from_millis(500));
        let node = shared.serial_ports().nodes.get(port).cloned();
        if let Some(node) = node {
            info!("flash of the board on {port}: node {node} answered");
            shared.model().update_over(&node);
            set(&|job| {
                job.step = SerialStep::Done;
                job.serial = Some(node.clone());
            });
            return;
        }
    }
    set(&|job| {
        job.step = SerialStep::Failed;
        job.error = Some(
            "Written, but no node answered. Press the board's reset button, or unplug it and plug it in again"
                .into(),
        );
    });
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scan_leaves_a_port_alone_while_it_is_flashed() {
        let now = Instant::now();
        let mut serial = SerialPorts::default();
        assert!(serial.may_probe("COM9", true, now));
        serial.probed("COM9", Probe::Silent, now);
        assert!(!serial.may_probe("COM9", true, now), "waits its turn");
        assert!(
            serial.may_probe("COM9", false, now),
            "listed by hand: every scan"
        );
        serial.probed("COM9", Probe::Node, now);
        assert!(serial.may_probe("COM9", true, now));
        serial.job = Some(SerialJob {
            port: "COM9".into(),
            board: &firmware::BOARDS[3],
            version: [0, 11, 26],
            step: SerialStep::Writing,
            progress: Progress { done: 0, total: 1 },
            error: None,
            serial: None,
        });
        assert!(!serial.may_probe("COM9", false, now));
        assert!(serial.may_probe("COM3", true, now));
        assert!(serial.running());
        if let Some(job) = serial.job.as_mut() {
            job.step = SerialStep::WaitingForNode;
        }
        assert!(
            serial.may_probe("COM9", true, now),
            "the fresh node is looked for at once"
        );
        assert_eq!(serial.job_json()["state"], "waiting_for_node");
    }

    #[test]
    fn a_running_node_lets_go_of_the_port_before_a_flash() {
        use crate::web::logs::LogRing;
        use crate::web::settings::Config;
        const NODE: &str = "E53264B708000190";
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        shared.serial_node_on("COM9", Some(NODE));
        // No session to end: the port stays the node's, and nothing is written.
        assert!(!release(&shared, "COM9", NODE, Duration::from_millis(60)));
        // One that ends a moment after it's told to.
        let ending = shared.clone();
        shared.set_node_stopper(Arc::new(move |serial| {
            assert_eq!(serial, NODE);
            let ending = ending.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(80));
                ending.serial_node_on("COM9", None);
            });
            true
        }));
        assert!(release(&shared, "COM9", NODE, Duration::from_secs(5)));
    }

    #[test]
    fn the_esp32_boards_are_listed() {
        assert_eq!(
            esp32_boards().map(|b| b.sdk).collect::<Vec<_>>(),
            ["esp32_atom_u"]
        );
    }
}
