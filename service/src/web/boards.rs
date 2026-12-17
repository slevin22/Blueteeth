//! Flashing a new board from the Firmware page (docs/gui-plan.md §9,
//! docs/ota.md §6, docs/boards.md), through the board's own USB drive: no
//! picotool, no driver, nothing to install. Also each board's firmware file
//! ([`board_firmware_path`]) and the nodes' boards in the state.
//!
//! A board plugged in with BOOTSEL held shows up as a small removable drive
//! (label `RP2350`, or `RPI-RP2` for an RP2040) holding `INFO_UF2.TXT`,
//! whose text names the chip ("Board-ID: RP2350"). [`watch`] looks for such
//! drives every [`SCAN_INTERVAL`]: on Windows it checks `C:` to `Z:` for
//! that one file; elsewhere the usual mount folders. Nothing is written
//! until the window asks ([`start_flash_request`]).
//!
//! The drive names the chip, not the board: an RP2040 is a Pico W, but an
//! RP2350 may be a Pimoroni Pico Plus 2 W (the default) or a Pico 2 W, and
//! the window asks which. Each gets its own build (their flash sizes, so
//! their partition tables and storage, differ).
//!
//! A flash, in its own thread:
//!
//! 1. RP2350 boards only: copy `blueteeth_pt.uf2` (the partition table, family `absolute`) onto
//!    the drive. The bootrom writes it to the first flash sector and
//!    restarts; with no app in the new partitions it comes back in BOOTSEL.
//!    Seen here as the drive going away, or coming back without the file
//!    (its FAT is made up afresh at each start). The firmware is written
//!    only after that, so it can't land in flash without the table.
//! 2. Copy `blueteeth_m4.uf2` onto the drive that came back. The bootrom puts
//!    it in partition A and starts it on trial. (A Pico W just runs it.)
//! 3. Wait for a node to say `HELLO`. The service's USB scan finds it and
//!    sends `SYNC`, which makes the node keep the image; nothing here
//!    delays that. If the board turns up in BOOTSEL again instead, it
//!    didn't hear from the service in its trial window.
//!
//! Each file is written with a plain create, write, flush and sync; nothing
//! else is ever written to the drive.

// =============================================================================
// Imports
// =============================================================================

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use log::{debug, info, warn};
use serde_json::{json, Value};

use super::Shared;
use crate::firmware::{self, version_text, Board, FirmwareImage, MAX_TABLE_FILE, RP2040};

// =============================================================================
// Constants
// =============================================================================

/// How often the drives are looked at.
pub const SCAN_INTERVAL: Duration = Duration::from_millis(1500);

/// The file every UF2 drive holds.
pub const INFO_FILE: &str = "INFO_UF2.TXT";

/// The partition table, beside the firmware file.
pub const TABLE_FILE: &str = "blueteeth_pt.uf2";

/// The name the firmware is written to the drive under.
pub const FIRMWARE_FILE: &str = "blueteeth_m4.uf2";

/// A drive that takes longer than this to answer (a sleeping network
/// share, say) is left alone for [`SLOW_BACKOFF`].
const SLOW_PROBE: Duration = Duration::from_millis(500);
const SLOW_BACKOFF: Duration = Duration::from_secs(60);

/// Most of `INFO_UF2.TXT` read (it's about 60 bytes).
const MAX_INFO: u64 = 4096;

/// Largest firmware `.uf2` read.
const MAX_FIRMWARE_FILE: u64 = 16 * 1024 * 1024;

/// How long a finished flash stays on the page.
const KEEP_RESULT: Duration = Duration::from_secs(10 * 60);

// =============================================================================
// Types
// =============================================================================

/// The chip a boot drive belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chip {
    /// RP2350: the Pimoroni Pico Plus 2 W or the Pico 2 W.
    Rp2350,
    /// RP2040: the Pico W.
    Rp2040,
}

/// A board in boot mode: its drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootDrive {
    /// The drive's ID in the API: the letter on Windows (`E`).
    pub id: String,
    /// Its root folder (`E:\`).
    pub root: PathBuf,
    /// Its chip.
    pub chip: Chip,
}

/// Where a flash is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlashStep {
    /// Writing the partition table, and waiting for the board to restart.
    Table,
    /// Writing the firmware.
    Firmware,
    /// Waiting for the new node to say `HELLO`.
    WaitingForNode,
    /// The node said `HELLO`.
    Done,
    /// It failed (see the error).
    Failed,
}

/// The flash running, or the last one.
#[derive(Debug, Clone)]
pub struct FlashJob {
    /// The drive it started on.
    pub drive: String,
    /// The board's chip.
    pub chip: Chip,
    /// The board it's being flashed as.
    pub target: &'static Board,
    /// Where it is.
    pub step: FlashStep,
    /// The firmware version written.
    pub version: [u8; 3],
    /// Why it failed.
    pub error: Option<String>,
    /// The new node's serial, once it said `HELLO`.
    pub serial: Option<String>,
    /// When it finished.
    pub finished: Option<Instant>,
}

/// How long each wait of a flash lasts (shorter in tests).
#[derive(Debug, Clone)]
pub struct Timing {
    /// How often the drive and the nodes are looked at.
    pub poll: Duration,
    /// For the board to restart after a file is written.
    pub restart: Duration,
    /// For it to come back in boot mode after the partition table.
    pub back: Duration,
    /// For the new node to say `HELLO` (its trial window is 16.7 s).
    pub hello: Duration,
}

/// The boards in boot mode and the flash.
#[derive(Debug, Default)]
pub struct Boards {
    /// Drives of boards in boot mode, as last seen.
    pub drives: Vec<BootDrive>,
    /// The flash running, or the last one.
    pub job: Option<FlashJob>,
    /// How long a flash waits.
    pub timing: Timing,
    /// Each board's firmware file as last read, by SDK name.
    firmware: HashMap<&'static str, BoardFirmware>,
    /// Where the boards' builds are instead of [`board_firmware_path`]:
    /// `<root>/<folder>/blueteeth_m4.uf2` (tests).
    pub firmware_root: Option<PathBuf>,
}

/// A board's firmware file as last read: what it was (path, size,
/// modified) and what it held, or why it held nothing.
#[derive(Debug)]
struct BoardFirmware {
    seen: (PathBuf, Option<(u64, std::time::SystemTime)>),
    image: Result<Arc<FirmwareImage>, String>,
}

/// Why a flash wasn't started.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FlashError {
    /// One is running.
    #[error("A board is already being flashed; wait for it to finish")]
    Running,
    /// No board in boot mode on that drive.
    #[error(
        "There's no board in boot mode on drive {0} any more. Plug it in again with BOOTSEL held"
    )]
    NoBoard(String),
    /// The board asked for has another chip than the one on the drive.
    #[error("The board on drive {0} is an {1}, so it can't be a {2}")]
    WrongChip(String, &'static str, &'static str),
    /// The board asked for isn't one Blueteeth builds for.
    #[error("Blueteeth has no firmware for the board \"{0}\"")]
    UnknownBoard(String),
    /// No firmware file, or not a Blueteeth image.
    #[error("No node firmware to install: {0}")]
    NoFirmware(String),
    /// No partition table beside it.
    #[error("No partition table to install: {0}")]
    NoTable(String),
    /// The flash thread couldn't start.
    #[error("Couldn't start flashing: {0}")]
    Start(String),
}

/// What a flash writes, and where.
struct Plan {
    /// The board's drive when it started.
    board: BootDrive,
    /// Other boot drives there then: other boards, never written to.
    others: Vec<String>,
    /// The partition table, for an RP2350 board.
    table: Option<Vec<u8>>,
    firmware: Vec<u8>,
    timing: Timing,
}

/// Looks for boot drives, leaving slow drives alone for a while.
#[derive(Debug, Default)]
pub struct Scanner {
    slow: HashMap<String, Instant>,
}

// =============================================================================
// Public API
// =============================================================================

impl Default for Timing {
    fn default() -> Self {
        Self {
            poll: Duration::from_millis(250),
            restart: Duration::from_secs(15),
            back: Duration::from_secs(20),
            hello: Duration::from_secs(45),
        }
    }
}

impl Chip {
    /// `RP2350` or `RP2040`.
    #[must_use]
    pub fn text(self) -> &'static str {
        match self {
            Self::Rp2350 => "RP2350",
            Self::Rp2040 => "RP2040",
        }
    }
}

impl Chip {
    /// The chip's UF2 family.
    #[must_use]
    pub fn family(self) -> u32 {
        match self {
            Self::Rp2350 => firmware::RP2350_ARM_S,
            Self::Rp2040 => RP2040,
        }
    }

    /// The boards with this chip, the default first.
    pub fn boards(self) -> impl Iterator<Item = &'static Board> {
        firmware::BOARDS
            .iter()
            .filter(move |b| b.family == self.family())
    }
}

/// A chip's boards for the state: `[{sdk, name}]`.
fn boards_json(chip: Chip) -> Value {
    chip.boards()
        .map(|b| json!({ "sdk": b.sdk, "name": b.name }))
        .collect()
}

/// Where `board`'s firmware is when the `advanced.firmware_file` setting
/// doesn't give it: the development build's,
/// `~/.cache/blueteeth/firmware/<folder>/<file>` (`%USERPROFILE%` on
/// Windows), when there is one; otherwise the installed copy,
/// `firmware/<folder>/` beside the service (see
/// [`super::installed_firmware_path`]). For the Pimoroni this is
/// [`super::default_firmware_path`].
#[must_use]
pub fn board_firmware_path(board: &Board) -> Option<PathBuf> {
    let home = if cfg!(windows) {
        std::env::var_os("USERPROFILE")
    } else {
        std::env::var_os("HOME")
    };
    let development = home.filter(|h| !h.is_empty()).map(|home| {
        PathBuf::from(home)
            .join(".cache")
            .join("blueteeth")
            .join("firmware")
            .join(board.folder)
            .join(board.file)
    });
    if development.as_ref().is_some_and(|path| path.is_file()) {
        return development;
    }
    let installed = std::env::current_exe().ok().and_then(|exe| {
        let pimoroni = super::installed_firmware_path(exe.parent()?);
        Some(
            pimoroni
                .parent()?
                .parent()?
                .join(board.folder)
                .join(board.file),
        )
    });
    installed.filter(|path| path.is_file()).or(development)
}

impl Shared {
    /// [`board_firmware_path`], or under [`Boards::firmware_root`].
    fn board_file(&self, board: &Board) -> Option<PathBuf> {
        let root = self.boards().firmware_root.clone();
        match root {
            Some(root) => Some(root.join(board.folder).join(board.file)),
            None => board_firmware_path(board),
        }
    }

    /// The firmware file for `board`: [`Shared::firmware_path`] (the
    /// setting, or the Pimoroni's build) for the day-to-day board, or if it
    /// was built for `board`; else [`board_firmware_path`].
    #[must_use]
    pub fn firmware_file_for(&self, board: &'static Board) -> Option<PathBuf> {
        if board == firmware::default_board()
            || self
                .firmware()
                .is_ok_and(|image| image.built_for() == Some(board))
        {
            return self.firmware_path();
        }
        self.board_file(board)
    }

    /// The firmware to install on nodes of `board`, read again whenever
    /// its file changes, checked to be built for that board.
    ///
    /// # Errors
    /// Why there's none, as the window shows it.
    pub fn firmware_for(&self, board: &'static Board) -> Result<Arc<FirmwareImage>, String> {
        self.firmware_for_from(board, self.firmware_path())
    }

    /// [`Shared::firmware_for`], with the configured firmware file given
    /// (the configuration may be locked by the caller).
    pub(super) fn firmware_for_from(
        &self,
        board: &'static Board,
        configured: Option<PathBuf>,
    ) -> Result<Arc<FirmwareImage>, String> {
        // The configured file is the day-to-day board's (as before boards
        // were told apart), and another board's if it was built for it.
        let image = self.firmware_at(configured);
        if board == firmware::default_board() {
            let image = image?;
            return match image.built_for() {
                Some(built) if built == board => Ok(image),
                _ => Err(format!(
                    "the firmware file isn't for the {}: {}",
                    board.name,
                    image.board.as_deref().unwrap_or("?")
                )),
            };
        }
        if let Ok(image) = image {
            if image.built_for() == Some(board) {
                return Ok(image);
            }
        }
        let path = self
            .board_file(board)
            .ok_or_else(|| "no home folder to find the firmware in".to_owned())?;
        let stamp = fs::metadata(&path).ok().map(|m| {
            (
                m.len(),
                m.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH),
            )
        });
        let seen = (path.clone(), stamp);
        let mut boards = self.boards();
        if let Some(cached) = boards.firmware.get(board.sdk).filter(|c| c.seen == seen) {
            return cached.image.clone();
        }
        let image = if stamp.is_none() {
            Err(format!("no {} firmware at {}", board.name, path.display()))
        } else {
            firmware::load(&path)
                .map_err(|e| e.to_string())
                .and_then(|image| {
                    check_built_for(&image, board)
                        .map(|()| Arc::new(image))
                        .map_err(|e| format!("{}: {e}", path.display()))
                })
        };
        boards.firmware.insert(
            board.sdk,
            BoardFirmware {
                seen,
                image: image.clone(),
            },
        );
        image
    }

    /// A node said which board it is (`NODE_BOARD`).
    pub fn node_board(&self, serial: &str, features: u8, sdk: String) {
        let updates = features & crate::tunnel::message::NODE_BOARD_UPDATES != 0;
        let name = firmware::board(&sdk).map_or(sdk.as_str(), |b| b.name);
        debug!(
            "node {serial}: {name}{}",
            if updates {
                ""
            } else {
                ", updated by USB drive only"
            }
        );
        self.model()
            .node_board(serial, super::model::NodeBoard { sdk, updates });
    }

    /// Adds each node's `firmware_available`: the version the service would
    /// install on it, for its board (`null`: none, or a board Blueteeth has no
    /// firmware for).
    /// `config` is the caller's (locked) configuration.
    pub fn decorate_boards(&self, state: &mut Value, config: &super::settings::Config) {
        let configured = super::configured_firmware_path(config);
        let Some(nodes) = state["nodes"].as_array_mut() else {
            return;
        };
        for node in nodes {
            let sdk = node["board"]["sdk"]
                .as_str()
                .unwrap_or(firmware::default_board().sdk);
            let available = firmware::board(sdk)
                .and_then(|b| self.firmware_for_from(b, configured.clone()).ok())
                .map(|image| image.version_text());
            node["firmware_available"] = json!(available);
        }
    }
}

impl FlashStep {
    /// The step's name in the state.
    #[must_use]
    pub fn text(self) -> &'static str {
        match self {
            Self::Table => "flashing_table",
            Self::Firmware => "flashing_firmware",
            Self::WaitingForNode => "waiting_for_node",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }
}

impl Boards {
    /// Whether a flash is running.
    #[must_use]
    pub fn running(&self) -> bool {
        self.job.as_ref().is_some_and(|j| j.finished.is_none())
    }

    /// The drives just found, logging boards that came or went.
    pub fn seen(&mut self, drives: Vec<BootDrive>) {
        for drive in &drives {
            if !self.drives.contains(drive) {
                info!(
                    "boards: {} board in boot mode on {}",
                    drive.chip.text(),
                    drive_text(&drive.id)
                );
            }
        }
        for drive in &self.drives {
            if !drives.contains(drive) {
                debug!("boards: {} went away", drive_text(&drive.id));
            }
        }
        self.drives = drives;
    }

    fn step(&mut self, step: FlashStep) {
        if let Some(job) = &mut self.job {
            job.step = step;
        }
    }

    fn finish(&mut self, result: Result<String, String>) {
        let Some(job) = &mut self.job else {
            return;
        };
        job.finished = Some(Instant::now());
        match result {
            Ok(serial) => {
                info!(
                    "flash: node {serial} is running Blueteeth {}",
                    version_text(job.version)
                );
                job.step = FlashStep::Done;
                job.serial = Some(serial);
            }
            Err(error) => {
                warn!("flash: {} failed: {error}", drive_text(&job.drive));
                job.step = FlashStep::Failed;
                job.error = Some(error);
            }
        }
    }

    /// `boot_boards` in the state: the flash (while it runs, or its result
    /// for a while) and every board in boot mode. Each is `{drive, board,
    /// target, boards, state, error, serial, version}`: `board` is the chip,
    /// `boards` the boards it may be (`[{sdk, name}]`, the default first),
    /// `target` the one being flashed; `state` is `ready`,
    /// `flashing_table`, `flashing_firmware`, `waiting_for_node`, `done` or
    /// `failed`. A board back in boot mode after a failed flash is `ready`
    /// again, with that flash's error.
    #[must_use]
    pub fn json(&self, now: Instant) -> Value {
        let job = self.job.as_ref().filter(|j| {
            j.finished
                .is_none_or(|at| now.saturating_duration_since(at) <= KEEP_RESULT)
        });
        let shown =
            job.filter(|j| j.finished.is_none() || !self.drives.iter().any(|d| d.id == j.drive));
        let mut out = Vec::new();
        if let Some(j) = shown {
            out.push(json!({
                "drive": j.drive,
                "board": j.chip.text(),
                "target": j.target.sdk,
                "boards": boards_json(j.chip),
                "state": j.step.text(),
                "error": j.error,
                "serial": j.serial,
                "version": version_text(j.version),
            }));
        }
        for drive in &self.drives {
            if shown.is_some_and(|j| j.drive == drive.id) {
                continue;
            }
            let error = job
                .filter(|j| j.drive == drive.id && j.step == FlashStep::Failed)
                .and_then(|j| j.error.clone());
            out.push(json!({
                "drive": drive.id,
                "board": drive.chip.text(),
                "target": null,
                "boards": boards_json(drive.chip),
                "state": "ready",
                "error": error,
                "serial": null,
                "version": null,
            }));
        }
        Value::Array(out)
    }
}

impl Scanner {
    /// The boot drives there now.
    pub fn scan(&mut self) -> Vec<BootDrive> {
        let now = Instant::now();
        self.slow.retain(|_, until| *until > now);
        let mut found = Vec::new();
        for (id, root) in candidates() {
            if self.slow.contains_key(&id) {
                continue;
            }
            let started = Instant::now();
            let drive = probe(&id, &root);
            if started.elapsed() > SLOW_PROBE {
                debug!(
                    "boards: {} is slow to answer; skipping it for a while",
                    root.display()
                );
                self.slow.insert(id, Instant::now() + SLOW_BACKOFF);
            }
            found.extend(drive);
        }
        found
    }
}

/// Starts looking for boards in boot mode, in its own thread.
///
/// # Errors
/// If the thread can't start.
pub fn watch(shared: Arc<Shared>) -> io::Result<()> {
    thread::Builder::new()
        .name("boards".into())
        .spawn(move || {
            let mut scanner = Scanner::default();
            loop {
                let found = scanner.scan();
                shared.boards().seen(found);
                thread::sleep(SCAN_INTERVAL);
            }
        })?;
    Ok(())
}

/// The board on `root`, if it's a UF2 drive of an RP2350 or RP2040.
#[must_use]
pub fn probe(id: &str, root: &Path) -> Option<BootDrive> {
    let file = File::open(root.join(INFO_FILE)).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_INFO).read_to_end(&mut bytes).ok()?;
    let chip = chip_from_info(&String::from_utf8_lossy(&bytes))?;
    Some(BootDrive {
        id: id.to_owned(),
        root: root.to_owned(),
        chip,
    })
}

/// The chip `INFO_UF2.TXT` names: `RP2350` in its model or board ID, or
/// `RPI-RP2` / `RP2040` for an RP2040. Other UF2 bootloaders: none.
#[must_use]
pub fn chip_from_info(text: &str) -> Option<Chip> {
    let text = text.to_ascii_uppercase();
    if text.contains("RP2350") {
        Some(Chip::Rp2350)
    } else if text.contains("RPI-RP2") || text.contains("RP2040") {
        Some(Chip::Rp2040)
    } else {
        None
    }
}

/// A drive as people know it: `E:` for a letter, else its ID.
#[must_use]
pub fn drive_text(id: &str) -> String {
    if id.len() == 1 && id.bytes().all(|b| b.is_ascii_alphabetic()) {
        format!("{id}:")
    } else {
        id.to_owned()
    }
}

/// Whether text is a drive ID as the API takes it: 1 to 32 ASCII letters
/// and digits.
#[must_use]
pub fn valid_drive(text: &str) -> bool {
    (1..=32).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// `POST /api/v1/boards/<drive>/flash`: the body may name the board,
/// `{"board": "pico2_w"}` (an SDK name); empty, the drive's chip decides
/// (an RP2350 is taken to be the Pimoroni Pico Plus 2 W).
///
/// # Errors
/// As [`start_flash_board`], and [`FlashError::UnknownBoard`] for a body
/// that names no board Blueteeth knows.
pub fn start_flash_request(
    shared: &Arc<Shared>,
    drive: &str,
    body: &[u8],
) -> Result<[u8; 3], FlashError> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return start_flash_board(shared, drive, None);
    }
    let asked: Value =
        serde_json::from_slice(body).map_err(|_| FlashError::UnknownBoard("?".into()))?;
    match asked.get("board") {
        None | Some(Value::Null) => start_flash_board(shared, drive, None),
        Some(Value::String(sdk)) => {
            let board =
                firmware::board(sdk).ok_or_else(|| FlashError::UnknownBoard(sdk.clone()))?;
            start_flash_board(shared, drive, Some(board))
        }
        Some(other) => Err(FlashError::UnknownBoard(other.to_string())),
    }
}

/// Starts flashing the board on `drive` as the day-to-day board for its
/// chip (see [`start_flash_board`]).
///
/// # Errors
/// As [`start_flash_board`].
pub fn start_flash(shared: &Arc<Shared>, drive: &str) -> Result<[u8; 3], FlashError> {
    start_flash_board(shared, drive, None)
}

/// Starts flashing the board on `drive` (its ID) as `target` (`None`: the
/// first of [`firmware::BOARDS`] with its chip): checks the board, the
/// firmware and, for an RP2350, the partition table, then runs the flash
/// in its own thread. Returns the firmware version.
///
/// # Errors
/// [`FlashError`] says why it wasn't started; nothing was written.
pub fn start_flash_board(
    shared: &Arc<Shared>,
    drive: &str,
    target: Option<&'static Board>,
) -> Result<[u8; 3], FlashError> {
    let (board, others) = {
        let boards = shared.boards();
        if boards.running() {
            return Err(FlashError::Running);
        }
        let board = boards
            .drives
            .iter()
            .find(|d| d.id == drive)
            .cloned()
            .ok_or_else(|| FlashError::NoBoard(drive_text(drive)))?;
        let others: Vec<String> = boards
            .drives
            .iter()
            .filter(|d| d.id != drive)
            .map(|d| d.id.clone())
            .collect();
        (board, others)
    };
    let target = match target {
        Some(target) if target.family != board.chip.family() => {
            return Err(FlashError::WrongChip(
                drive_text(drive),
                board.chip.text(),
                target.name,
            ));
        }
        Some(target) => target,
        None => board
            .chip
            .boards()
            .next()
            .unwrap_or(firmware::default_board()),
    };
    let (path, firmware, version) = read_firmware(shared, target)?;
    let table = if target.partition_table {
        Some(read_table(&path)?)
    } else {
        None
    };
    let timing = {
        let mut boards = shared.boards();
        if boards.running() {
            return Err(FlashError::Running);
        }
        boards.job = Some(FlashJob {
            drive: board.id.clone(),
            chip: board.chip,
            target,
            step: if table.is_some() {
                FlashStep::Table
            } else {
                FlashStep::Firmware
            },
            version,
            error: None,
            serial: None,
            finished: None,
        });
        boards.timing.clone()
    };
    info!(
        "flash: installing Blueteeth {} on the board on {} as a {}",
        version_text(version),
        drive_text(&board.id),
        target.name
    );
    let worker = shared.clone();
    let spawned = thread::Builder::new().name("flash".into()).spawn(move || {
        let plan = Plan {
            board,
            others,
            table,
            firmware,
            timing,
        };
        let result = run(&worker, &plan);
        worker.boards().finish(result);
    });
    if let Err(e) = spawned {
        shared.boards().finish(Err(format!("couldn't start: {e}")));
        return Err(FlashError::Start(e.to_string()));
    }
    Ok(version)
}

// =============================================================================
// Helpers
// =============================================================================

/// Where boot drives may be: `C:` to `Z:` on Windows (`A:` and `B:` are
/// left alone), else the folders removable drives are mounted in.
fn candidates() -> Vec<(String, PathBuf)> {
    if cfg!(windows) {
        return (b'C'..=b'Z')
            .map(char::from)
            .map(|letter| (letter.to_string(), PathBuf::from(format!("{letter}:\\"))))
            .collect();
    }
    let mut out = Vec::new();
    let user = std::env::var("USER").unwrap_or_default();
    let mut bases = vec![PathBuf::from("/Volumes"), PathBuf::from("/media")];
    if !user.is_empty() {
        bases.push(Path::new("/media").join(&user));
        bases.push(Path::new("/run/media").join(&user));
    }
    for base in bases {
        let Ok(entries) = fs::read_dir(&base) else {
            continue;
        };
        for entry in entries.flatten() {
            let name: String = entry
                .file_name()
                .to_string_lossy()
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .take(32)
                .collect();
            if !name.is_empty() {
                out.push((name.to_ascii_uppercase(), entry.path()));
            }
        }
    }
    out
}

/// Reads `target`'s firmware file ([`Shared::firmware_file_for`]) and
/// checks it's a Blueteeth node image built for that board. Returns its path,
/// bytes and version.
fn read_firmware(
    shared: &Shared,
    target: &'static Board,
) -> Result<(PathBuf, Vec<u8>, [u8; 3]), FlashError> {
    let path = shared
        .firmware_file_for(target)
        .ok_or_else(|| FlashError::NoFirmware("no home folder to find the firmware in".into()))?;
    let bytes = read_limited(&path, MAX_FIRMWARE_FILE).map_err(FlashError::NoFirmware)?;
    let image = firmware::image_from_uf2(&bytes)
        .map_err(|e| FlashError::NoFirmware(format!("{}: {e}", path.display())))?;
    check_built_for(&image, target)
        .map_err(|e| FlashError::NoFirmware(format!("{}: {e}", path.display())))?;
    Ok((path, bytes, image.version))
}

/// Whether `image` was built for `target` (and its chip).
fn check_built_for(image: &FirmwareImage, target: &Board) -> Result<(), String> {
    match image.built_for() {
        Some(board) if board == target && image.family == target.family => Ok(()),
        Some(board) => Err(format!("built for a {}, not a {}", board.name, target.name)),
        None => Err(format!(
            "built for the board \"{}\", not a {}",
            image.board.as_deref().unwrap_or("?"),
            target.name
        )),
    }
}

/// Reads `blueteeth_pt.uf2` beside the firmware file and checks it's a
/// partition table.
fn read_table(firmware: &Path) -> Result<Vec<u8>, FlashError> {
    let path = firmware.with_file_name(TABLE_FILE);
    let limit = u64::try_from(MAX_TABLE_FILE).unwrap_or(u64::MAX);
    let bytes = read_limited(&path, limit).map_err(FlashError::NoTable)?;
    firmware::check_partition_table_uf2(&bytes)
        .map_err(|e| FlashError::NoTable(format!("{}: {e}", path.display())))?;
    Ok(bytes)
}

fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let size = match fs::metadata(path) {
        Ok(meta) => meta.len(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(format!("no file at {}", path.display()));
        }
        Err(e) => return Err(format!("can't read {}: {e}", path.display())),
    };
    if size > limit {
        return Err(format!("{} is too big ({size} bytes)", path.display()));
    }
    fs::read(path).map_err(|e| format!("can't read {}: {e}", path.display()))
}

/// The flash itself; the new node's serial, or what went wrong in plain
/// words.
fn run(shared: &Shared, plan: &Plan) -> Result<String, String> {
    let Plan {
        board,
        table,
        firmware,
        timing,
        ..
    } = plan;
    let shown = drive_text(&board.id);
    let again = "Unplug the board, hold BOOTSEL, plug it back in and try again";

    let board = match table {
        Some(table) => {
            copy_to(board, TABLE_FILE, table).map_err(|e| {
                format!("Couldn't write the partition table to drive {shown} ({e}). {again}")
            })?;
            info!("flash: partition table written to {shown}; waiting for the board to restart");
            if wait(timing, timing.restart, || {
                restarted(board, TABLE_FILE).then_some(())
            })
            .is_none()
            {
                return Err(format!(
                    "The board didn't restart after taking the partition table, so the firmware wasn't written. {again}"
                ));
            }
            wait(timing, timing.back, || back_in_boot_mode(shared, plan)).ok_or_else(|| {
                format!(
                    "The board restarted after taking the partition table but didn't come back in boot mode. {again}"
                )
            })?
        }
        None => board.clone(), // a Pico W: no partitions
    };

    shared.boards().step(FlashStep::Firmware);
    let since = Instant::now();
    let shown = drive_text(&board.id);
    copy_to(&board, FIRMWARE_FILE, firmware)
        .map_err(|e| format!("Couldn't write the firmware to drive {shown} ({e}). {again}"))?;
    info!("flash: firmware written to {shown}; waiting for the board to start it");
    if wait(timing, timing.restart, || {
        restarted(&board, FIRMWARE_FILE).then_some(())
    })
    .is_none()
    {
        return Err(format!(
            "The board didn't restart after taking the firmware. {again}"
        ));
    }

    shared.boards().step(FlashStep::WaitingForNode);
    let deadline = Instant::now() + timing.hello;
    loop {
        if let Some(serial) = new_node(shared, since) {
            return Ok(serial);
        }
        if probe(&board.id, &board.root).is_some_and(|d| d.chip == board.chip) {
            return Err(if table.is_some() {
                "The board went back to boot mode instead of starting Blueteeth: it didn't hear from \
                 Blueteeth within its trial window, or the firmware didn't start. Press Flash Blueteeth \
                 to try again"
            } else {
                "The board went back to boot mode instead of starting Blueteeth: the firmware didn't \
                 start. Check it's a Pico W, then press Flash Blueteeth to try again"
            }
            .into());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "The firmware is on the board, but it hasn't shown up as a node within {} s. \
                 Unplug it and plug it back in (without BOOTSEL); the Log page may say more",
                timing.hello.as_secs()
            ));
        }
        thread::sleep(timing.poll);
    }
}

/// Writes one file onto the drive: create, write, flush, sync. The board
/// may restart as soon as the last block arrives, so an error once the
/// drive is gone isn't one.
fn copy_to(board: &BootDrive, name: &str, bytes: &[u8]) -> io::Result<()> {
    let write = || {
        let mut file = File::create(board.root.join(name))?;
        file.write_all(bytes)?;
        file.flush()?;
        file.sync_all()
    };
    match write() {
        Err(_) if probe(&board.id, &board.root).is_none() => Ok(()),
        other => other,
    }
}

/// Whether the board restarted since `name` was written to it: its drive
/// is gone, or back without the file.
fn restarted(board: &BootDrive, name: &str) -> bool {
    probe(&board.id, &board.root).is_none() || !board.root.join(name).exists()
}

/// The board back in boot mode after its restart: on the same drive, else
/// the only RP2350 drive that has turned up since the flash started (one
/// that was already there is another board). Drives are looked at afresh:
/// the watcher's list may be a moment old.
fn back_in_boot_mode(shared: &Shared, plan: &Plan) -> Option<BootDrive> {
    let board = &plan.board;
    let fresh = |d: &BootDrive| d.chip == Chip::Rp2350 && !d.root.join(TABLE_FILE).exists();
    if let Some(same) = probe(&board.id, &board.root).filter(|d| fresh(d)) {
        return Some(same);
    }
    let listed: Vec<BootDrive> = shared.boards().drives.clone();
    let mut new = listed
        .iter()
        .filter(|d| d.id != board.id && !plan.others.contains(&d.id))
        .filter_map(|d| probe(&d.id, &d.root))
        .filter(|d| fresh(d));
    match (new.next(), new.next()) {
        (Some(only), None) => Some(only),
        _ => None,
    }
}

/// A node that has said `HELLO` since `since`.
fn new_node(shared: &Shared, since: Instant) -> Option<String> {
    let model = shared.model();
    model
        .nodes
        .iter()
        .find(|n| n.plugged_in && n.hello_at.is_some_and(|at| at >= since))
        .map(|n| n.serial.clone())
}

/// Calls `check` every poll until it gives something or `limit` passes.
fn wait<T>(timing: &Timing, limit: Duration, mut check: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(found) = check() {
            return Some(found);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(timing.poll);
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::firmware::tests::{image, image_for, table_uf2, uf2, uf2_family};
    use crate::web::logs::LogRing;
    use crate::web::model::Link;
    use crate::web::settings::Config;

    const RP2350_INFO: &str =
        "UF2 Bootloader v1.0\r\nModel: Raspberry Pi RP2350\r\nBoard-ID: RP2350\r\n";
    const RP2040_INFO: &str =
        "UF2 Bootloader v3.0\r\nModel: Raspberry Pi RP2\r\nBoard-ID: RPI-RP2\r\n";

    fn quick() -> Timing {
        Timing {
            poll: Duration::from_millis(10),
            restart: Duration::from_secs(3),
            back: Duration::from_secs(3),
            hello: Duration::from_secs(3),
        }
    }

    /// A folder standing in for the PC: firmware files and boot drives.
    struct Bench {
        dir: PathBuf,
        shared: Arc<Shared>,
    }

    impl Bench {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("blueteeth-flash-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("build")).unwrap();
            let shared = Arc::new(Shared::new(
                Config::default(),
                None,
                Arc::new(LogRing::default()),
            ));
            let path = dir.join("build").join("blueteeth_m4.uf2");
            let patch = json!({"advanced": {"firmware_file": path.to_string_lossy()}});
            shared.config().patch_settings(&patch).unwrap();
            shared.boards().timing = quick();
            shared.boards().firmware_root = Some(dir.join("boards"));
            Self { dir, shared }
        }

        fn files(&self) {
            let build = self.dir.join("build");
            fs::write(
                build.join("blueteeth_m4.uf2"),
                uf2(&image("blueteeth_m4", Some("0.9.1"), 3000)),
            )
            .unwrap();
            fs::write(build.join(TABLE_FILE), table_uf2()).unwrap();
        }

        fn drive(&self, id: &str, info: &str) -> BootDrive {
            let root = self.dir.join(id);
            fs::create_dir_all(&root).unwrap();
            fs::write(root.join(INFO_FILE), info).unwrap();
            let drive = probe(id, &root).unwrap();
            let mut drives = self.shared.boards().drives.clone();
            drives.push(drive.clone());
            self.shared.boards().seen(drives);
            drive
        }

        fn finished(&self) -> FlashJob {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let job = self.shared.boards().job.clone().unwrap();
                if job.finished.is_some() {
                    return job;
                }
                assert!(Instant::now() < deadline, "the flash never finished");
                thread::sleep(Duration::from_millis(10));
            }
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    /// Waits for `name` to be written in full on `root`, returns its bytes
    /// and removes it with the info file (the board restarting).
    fn take(root: &Path, name: &str, size: usize) -> Vec<u8> {
        let path = root.join(name);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if fs::metadata(&path).is_ok_and(|m| m.len() as usize == size) {
                let bytes = fs::read(&path).unwrap();
                // The drive goes first, then the file with it (which may
                // still be open for a moment).
                fs::remove_file(root.join(INFO_FILE)).unwrap();
                while fs::remove_file(&path).is_err() {
                    thread::sleep(Duration::from_millis(5));
                }
                return bytes;
            }
            assert!(Instant::now() < deadline, "{name} never arrived");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn info_files_name_the_chip() {
        assert_eq!(chip_from_info(RP2350_INFO), Some(Chip::Rp2350));
        assert_eq!(chip_from_info(RP2040_INFO), Some(Chip::Rp2040));
        assert_eq!(chip_from_info("Board-ID: NRF52840-Feather"), None);
        assert_eq!(chip_from_info(""), None);
        assert_eq!(drive_text("E"), "E:");
        assert_eq!(drive_text("RP2350"), "RP2350");
        assert!(valid_drive("E") && valid_drive("RP2350"));
        assert!(!valid_drive("") && !valid_drive("E:") && !valid_drive(".."));
    }

    #[test]
    fn a_new_board_gets_the_table_then_the_firmware_then_says_hello() {
        let bench = Bench::new("ok");
        bench.files();
        let drive = bench.drive("E", RP2350_INFO);
        let state = bench.shared.boards().json(Instant::now());
        assert_eq!(
            state,
            json!([{"drive": "E", "board": "RP2350", "target": null, "state": "ready", "error": null, "serial": null, "version": null,
                "boards": [{"sdk": "pimoroni_pico_plus2_w_rp2350", "name": "Pimoroni Pico Plus 2 W"},
                           {"sdk": "pico2_w", "name": "Raspberry Pi Pico 2 W"}]}])
        );

        let table = table_uf2();
        let firmware = fs::read(bench.dir.join("build").join("blueteeth_m4.uf2")).unwrap();
        let board = {
            let shared = bench.shared.clone();
            let root = drive.root.clone();
            let (table_size, firmware_size) = (table.len(), firmware.len());
            thread::spawn(move || {
                let got_table = take(&root, TABLE_FILE, table_size);
                assert!(
                    !root.join(FIRMWARE_FILE).exists(),
                    "firmware only after the restart"
                );
                thread::sleep(Duration::from_millis(50));
                fs::write(root.join(INFO_FILE), RP2350_INFO).unwrap();
                let got_firmware = take(&root, FIRMWARE_FILE, firmware_size);
                thread::sleep(Duration::from_millis(50));
                shared.model().node_found("NEW1", Link::Usb);
                shared.model().node_hello("NEW1", [0, 9, 1], 1, 5);
                (got_table, got_firmware)
            })
        };
        assert_eq!(start_flash(&bench.shared, "E"), Ok([0, 9, 1]));
        assert_eq!(start_flash(&bench.shared, "E"), Err(FlashError::Running));
        let running = bench.shared.boards().json(Instant::now());
        assert_eq!(
            running.as_array().unwrap().len(),
            1,
            "the drive isn't listed twice"
        );
        assert_eq!(running[0]["version"], "0.9.1");

        let job = bench.finished();
        assert_eq!(job.step, FlashStep::Done, "{:?}", job.error);
        assert_eq!(job.serial.as_deref(), Some("NEW1"));
        let (got_table, got_firmware) = board.join().unwrap();
        assert_eq!(got_table, table);
        assert_eq!(got_firmware, firmware);
        bench.shared.boards().seen(Vec::new()); // as the watcher finds it gone
        let state = bench.shared.boards().json(Instant::now());
        assert_eq!(state[0]["state"], "done");
        assert_eq!(state[0]["serial"], "NEW1");
        assert!(
            bench
                .shared
                .boards()
                .json(Instant::now() + KEEP_RESULT * 2)
                .as_array()
                .unwrap()
                .iter()
                .all(|b| b["state"] != "done"),
            "dropped after a while"
        );
    }

    #[test]
    fn a_board_that_doesnt_restart_gets_no_firmware() {
        let bench = Bench::new("stuck");
        bench.files();
        let drive = bench.drive("F", RP2350_INFO);
        start_flash(&bench.shared, "F").unwrap();
        let job = bench.finished();
        assert_eq!(job.step, FlashStep::Failed);
        assert!(job
            .error
            .unwrap()
            .contains("didn't restart after taking the partition table"));
        assert!(!drive.root.join(FIRMWARE_FILE).exists());
        let state = bench.shared.boards().json(Instant::now());
        assert_eq!(
            state[0]["state"], "ready",
            "still in boot mode, can try again"
        );
        assert!(state[0]["error"]
            .as_str()
            .unwrap()
            .contains("didn't restart"));
    }

    #[test]
    fn a_board_back_in_boot_mode_after_its_trial_fails() {
        let bench = Bench::new("trial");
        bench.files();
        let drive = bench.drive("G", RP2350_INFO);
        let root = drive.root.clone();
        let board = thread::spawn(move || {
            take(&root, TABLE_FILE, table_uf2().len());
            fs::write(root.join(INFO_FILE), RP2350_INFO).unwrap();
            let size = fs::metadata(root.parent().unwrap().join("build/blueteeth_m4.uf2"))
                .unwrap()
                .len() as usize;
            take(&root, FIRMWARE_FILE, size);
            thread::sleep(Duration::from_millis(100));
            fs::write(root.join(INFO_FILE), RP2350_INFO).unwrap();
        });
        start_flash(&bench.shared, "G").unwrap();
        let job = bench.finished();
        board.join().unwrap();
        assert_eq!(job.step, FlashStep::Failed);
        assert!(job.error.unwrap().contains("trial window"));
    }

    /// Writes `board`'s build under the bench's firmware root.
    fn board_files(bench: &Bench, folder: &str, firmware: &[u8], table: bool) {
        let dir = bench.dir.join("boards").join(folder);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(FIRMWARE_FILE), firmware).unwrap();
        if table {
            fs::write(dir.join(TABLE_FILE), table_uf2()).unwrap();
        }
    }

    #[test]
    fn a_pico_w_gets_its_firmware_and_no_partition_table() {
        let bench = Bench::new("picow");
        let firmware = uf2_family(
            &image_for("blueteeth_m4", Some("0.11.16"), Some("pico_w"), 2000),
            RP2040,
        );
        board_files(&bench, "pico_w", &firmware, false);
        let drive = bench.drive("J", RP2040_INFO);
        let board = {
            let shared = bench.shared.clone();
            let root = drive.root.clone();
            let size = firmware.len();
            thread::spawn(move || {
                let got = take(&root, FIRMWARE_FILE, size);
                assert!(!root.join(TABLE_FILE).exists());
                thread::sleep(Duration::from_millis(50));
                shared.model().node_found("PICOW", Link::Usb);
                shared.model().node_hello("PICOW", [0, 11, 16], 1, 8);
                got
            })
        };
        assert_eq!(start_flash(&bench.shared, "J"), Ok([0, 11, 16]));
        assert_eq!(
            bench.shared.boards().json(Instant::now())[0]["target"],
            "pico_w"
        );
        let job = bench.finished();
        assert_eq!(job.step, FlashStep::Done, "{:?}", job.error);
        assert_eq!(board.join().unwrap(), firmware);
    }

    #[test]
    fn a_pico_2_w_is_flashed_with_its_own_build_when_asked() {
        let bench = Bench::new("pico2w");
        bench.files(); // the Pimoroni's, from the setting
        let pico2 = uf2(&image_for(
            "blueteeth_m4",
            Some("0.11.16"),
            Some("pico2_w"),
            2500,
        ));
        board_files(&bench, "pico2_w", &pico2, true);
        let drive = bench.drive("K", RP2350_INFO);
        let board = {
            let shared = bench.shared.clone();
            let root = drive.root.clone();
            let (table_size, firmware_size) = (table_uf2().len(), pico2.len());
            thread::spawn(move || {
                take(&root, TABLE_FILE, table_size);
                thread::sleep(Duration::from_millis(50));
                fs::write(root.join(INFO_FILE), RP2350_INFO).unwrap();
                let got = take(&root, FIRMWARE_FILE, firmware_size);
                thread::sleep(Duration::from_millis(50));
                shared.model().node_found("P2W", Link::Usb);
                shared.model().node_hello("P2W", [0, 11, 16], 1, 8);
                got
            })
        };
        assert_eq!(
            start_flash_request(&bench.shared, "K", br#"{"board": "pico2_w"}"#),
            Ok([0, 11, 16])
        );
        let job = bench.finished();
        assert_eq!(job.step, FlashStep::Done, "{:?}", job.error);
        assert_eq!(board.join().unwrap(), pico2);

        // A Pimoroni build where the Pico 2 W's should be is refused.
        board_files(
            &bench,
            "pico2_w",
            &fs::read(bench.dir.join("build/blueteeth_m4.uf2")).unwrap(),
            true,
        );
        bench.shared.boards().job = None;
        assert!(matches!(
            start_flash_request(&bench.shared, "K", br#"{"board": "pico2_w"}"#),
            Err(FlashError::NoFirmware(e)) if e.contains("built for a Pimoroni Pico Plus 2 W, not a Raspberry Pi Pico 2 W")
        ));
    }

    #[test]
    fn nodes_are_updated_with_their_boards_firmware() {
        let bench = Bench::new("nodeboards");
        bench.files(); // the Pimoroni's 0.9.1
        let pico2 = uf2(&image_for(
            "blueteeth_m4",
            Some("0.11.16"),
            Some("pico2_w"),
            100,
        ));
        board_files(&bench, "pico2_w", &pico2, true);
        let shared = &bench.shared;
        for serial in ["PIM", "P2W", "PW", "OLD"] {
            shared.model().node_found(serial, Link::Usb);
            shared.model().node_hello(serial, [0, 11, 16], 1, 8);
        }
        shared.node_board("PIM", 1, "pimoroni_pico_plus2_w_rp2350".into());
        shared.node_board("P2W", 1, "pico2_w".into());
        shared.node_board("PW", 0, "pico_w".into());
        let mut state = json!({"nodes": [
            {"serial": "PIM", "board": {"sdk": "pimoroni_pico_plus2_w_rp2350"}},
            {"serial": "P2W", "board": {"sdk": "pico2_w"}},
            {"serial": "PW", "board": {"sdk": "pico_w"}},
            {"serial": "OLD", "board": null},
        ]});
        let config = shared.config().clone();
        shared.decorate_boards(&mut state, &config);
        let available: Vec<&Value> = (0..4)
            .map(|i| &state["nodes"][i]["firmware_available"])
            .collect();
        assert_eq!(
            available,
            [
                &json!("0.9.1"),
                &json!("0.11.16"),
                &Value::Null,
                &json!("0.9.1")
            ]
        );
        assert_eq!(
            shared
                .firmware_for(firmware::board("pico2_w").unwrap())
                .unwrap()
                .board
                .as_deref(),
            Some("pico2_w")
        );
        // The Pico W takes none over the link; it says why.
        assert!(matches!(
            shared.start_update("PW", false),
            Err(super::super::NodeUpdateError::BoardNoUpdates(why)) if why.contains("BOOTSEL")
        ));
        let model = shared.model();
        let listed = model.state_json(&Config::default(), &json!({}), Instant::now());
        let pw = listed["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["serial"] == "PW")
            .unwrap();
        assert_eq!(pw["board"]["name"], "Raspberry Pi Pico W");
        assert_eq!(pw["board"]["updates"], false);
        assert!(pw["board"]["why"].as_str().unwrap().contains("USB"));
    }

    #[test]
    fn nothing_starts_without_a_good_board_and_files() {
        let bench = Bench::new("refused");
        assert_eq!(
            start_flash(&bench.shared, "H"),
            Err(FlashError::NoBoard("H:".into()))
        );
        let pico1 = bench.drive("H", RP2040_INFO);
        let listed = bench.shared.boards().json(Instant::now());
        assert_eq!(listed[0]["state"], "ready");
        assert_eq!(
            listed[0]["boards"],
            json!([{"sdk": "pico_w", "name": "Raspberry Pi Pico W"}])
        );
        // A Pico W needs its own build.
        assert!(matches!(
            start_flash(&bench.shared, "H"),
            Err(FlashError::NoFirmware(e)) if e.starts_with("no file at")
        ));
        assert_eq!(
            start_flash_request(&bench.shared, "H", br#"{"board": "pico2_w"}"#),
            Err(FlashError::WrongChip(
                "H:".into(),
                "RP2040",
                "Raspberry Pi Pico 2 W"
            ))
        );
        assert_eq!(
            start_flash_request(&bench.shared, "H", br#"{"board": "pico"}"#),
            Err(FlashError::UnknownBoard("pico".into()))
        );
        let drive = bench.drive("I", RP2350_INFO);
        assert!(matches!(
            start_flash(&bench.shared, "I"),
            Err(FlashError::NoFirmware(e)) if e.starts_with("no file at")
        ));
        let build = bench.dir.join("build");
        fs::write(
            build.join("blueteeth_m4.uf2"),
            uf2(&image("blink", Some("1.0.0"), 0)),
        )
        .unwrap();
        assert!(matches!(
            start_flash(&bench.shared, "I"),
            Err(FlashError::NoFirmware(_))
        ));
        fs::write(
            build.join("blueteeth_m4.uf2"),
            uf2(&image("blueteeth_m4", Some("0.9.1"), 0)),
        )
        .unwrap();
        assert!(matches!(
            start_flash(&bench.shared, "I"),
            Err(FlashError::NoTable(_))
        ));
        fs::write(
            build.join(TABLE_FILE),
            uf2(&image("blueteeth_m4", Some("0.9.1"), 0)),
        )
        .unwrap();
        assert!(matches!(
            start_flash(&bench.shared, "I"),
            Err(FlashError::NoTable(_))
        ));
        assert!(bench.shared.boards().job.is_none());
        for root in [&pico1.root, &drive.root] {
            let names: Vec<_> = fs::read_dir(root)
                .unwrap()
                .flatten()
                .map(|e| e.file_name())
                .collect();
            assert_eq!(
                names,
                vec![std::ffi::OsString::from(INFO_FILE)],
                "nothing written"
            );
        }
    }
}
