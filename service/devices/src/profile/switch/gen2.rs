//! The Bluetooth side of one Switch 2 controller (Joy-Con 2, Pro Controller
//! 2, NSO GameCube), made to look like a Switch 1 controller to the
//! presented Pro Controller (research `docs/research/controllers-nintendo.md`
//! §9, §13).
//!
//! Switch 2 controllers aren't HID over GATT: the node's Switch 2 client
//! relays Nintendo's own GATT service as tunnel reports (`firmware/src/
//! switch2.h`):
//!
//! | Report | Way | Characteristic |
//! |---|---|---|
//! | 0x05 | in | input report 0x05, the state every controller sends |
//! | 0x06 | in | command response |
//! | 0x01 | out | vibration (written as given) |
//! | 0x02 | out | command (written as given) |
//!
//! Commands carry an 8-byte header (command, 0x91, transport 0x01,
//! subcommand, 0, data length, 0, 0) and go one at a time, each waiting for
//! its response. Report 0x05 becomes a Switch 1 0x30 report; flash the
//! Switch 1 host reads is made up here from what the controller says
//! (stick calibration, colours) and fixed values (motion calibration);
//! rumble is re-encoded.
//!
//! **Untested on hardware**: the motion axes and gyro scale, the stick
//! calibration format, the rumble packing and the response framing come
//! from other projects' notes and are marked where used.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use log::{debug, warn};

use super::link::{Event, FULL_LEN};
use super::{ack, pack, report, sub, unpack};
use crate::tunnel::message::{DevConnected, Message, Transport};

// =============================================================================
// Constants
// =============================================================================

// Joy-Con 2 (R) has the lower ID, unlike Switch 1.
/// Joy-Con 2 (R).
pub const JOYCON2_R: u16 = 0x2066;
/// Joy-Con 2 (L).
pub const JOYCON2_L: u16 = 0x2067;
/// Switch 2 Pro Controller.
pub const PRO2: u16 = 0x2069;
/// NSO GameCube controller (Switch 2).
pub const GAMECUBE: u16 = 0x2073;

/// The product IDs a node takes for Switch 2 controllers (firmware
/// `switch2.c`).
const PRODUCTS: std::ops::RangeInclusive<u16> = 0x2060..=0x207F;

/// Whether a device was announced as a Switch 2 controller.
#[must_use]
pub fn is_gen2(dev: &DevConnected) -> bool {
    dev.transport == Transport::Le && is_product(dev.vendor_id, dev.product_id)
}

/// Whether these are a Switch 2 controller's USB IDs.
#[must_use]
pub fn is_product(vendor_id: u16, product_id: u16) -> bool {
    vendor_id == 0x057E && PRODUCTS.contains(&product_id)
}

/// Tunnel report IDs (firmware `switch2.h`).
const IN_STATE: u8 = 0x05;
pub(super) const IN_RESPONSE: u8 = 0x06;
const OUT_VIBRATION: u8 = 0x01;
pub(super) const OUT_COMMAND: u8 = 0x02;

/// Command header bytes.
pub(super) const REQUEST: u8 = 0x91;
pub(super) const RESPONSE: u8 = 0x01;
pub(super) const BLUETOOTH: u8 = 0x01;
pub(super) const HEADER_LEN: usize = 8;

/// Commands (research §9.3).
const CMD_FLASH: u8 = 0x02;
const SUB_FLASH_READ: u8 = 0x04;
const CMD_LEDS: u8 = 0x09;
const SUB_LEDS: u8 = 0x07;
const CMD_FEATURES: u8 = 0x0C;
const SUB_FEATURE_MASK: u8 = 0x02;
const SUB_FEATURE_ENABLE: u8 = 0x04;
const CMD_INIT: u8 = 0x07;
/// Buttons, sticks, motion and rumble (SDL's choice; no mouse, no
/// magnetometer).
const FEATURES: u8 = 0x01 | 0x02 | 0x04 | 0x20;

/// Flash blocks read at connect: identity and colours, then the two stick
/// calibration blocks (factory calibration at +0x28 in each).
const FLASH_READS: [u32; 3] = [0x13000, 0x13080, 0x130C0];
const FLASH_BLOCK: u8 = 0x40;
const COLOURS: u32 = 0x13019;
const STICK_1: u32 = 0x130A8;
const STICK_2: u32 = 0x130E8;

/// Least time between two commands (joycon2cpp waits 80 ms), and between
/// any two writes.
const COMMAND_GAP: Duration = Duration::from_millis(80);
const WRITE_GAP: Duration = Duration::from_millis(15);
const REPLY_WAIT: Duration = Duration::from_millis(300);
const TRIES: u8 = 3;
/// Rumble is resent this often while it's on (SDL: 12 ms, 24 ms in a pair).
const RUMBLE_PERIOD: Duration = Duration::from_millis(24);

/// Report 0x05 offsets (no report ID; research §13.4).
const AT_BUTTONS: usize = 0x04;
const AT_LEFT_STICK: usize = 0x0A;
const AT_RIGHT_STICK: usize = 0x0D;
const AT_BATTERY: usize = 0x1F;
/// Charge state: 0 on battery; set (0x20-0x34) on USB power.
const AT_CHARGE: usize = 0x21;
const AT_ACCEL: usize = 0x30;
const AT_GYRO: usize = 0x36;
const STATE_LEN: usize = 0x3C;

/// Vibration writes, report ID position included (research: 42 bytes).
const VIBRATION_LEN: usize = 42;
/// SDL's default LRA frequencies and its amplitude limit.
const HIGH_FREQUENCY: u16 = 0x187;
const LOW_FREQUENCY: u16 = 0x112;
const MAX_AMPLITUDE: f32 = 29000.0;

/// Switch 1 gyro LSB per °/s with the calibration given below (13371 /
/// 936), over Switch 2's (32767 / 2000). **UNCONFIRMED**: sources
/// disagree on the Switch 2 scale.
const GYRO_SCALE: f32 = (13371.0 / 936.0) / (32767.0 / 2000.0);

/// Flash a Switch 1 host reads that's the same for every Switch 2
/// controller: factory motion calibration (zero offsets, accel 0x4000, gyro
/// 0x343B per axis), IMU horizontal offsets and stick parameters as a Pro
/// Controller has them.
const IMU_CALIBRATION: [u8; 24] = [
    0, 0, 0, 0, 0, 0, 0x00, 0x40, 0x00, 0x40, 0x00, 0x40, 0, 0, 0, 0, 0, 0, 0x3B, 0x34, 0x3B, 0x34,
    0x3B, 0x34,
];
const IMU_HORIZONTAL: [u8; 6] = [0x50, 0xFD, 0x00, 0x00, 0xC6, 0x0F];
const STICK_PARAMETERS: [u8; 18] = [
    0x0F, 0x30, 0x61, 0x96, 0x30, 0xF3, 0xD4, 0x14, 0x54, 0x41, 0x15, 0x54, 0xC7, 0x79, 0x9C, 0x33,
    0x36, 0x63,
];
/// A Switch 1 Pro Controller's type byte.
const TYPE_PRO: u8 = 0x03;
/// Stick calibration used when the controller's can't be read: centre
/// 0x800, 0x600 each way.
const STICK_CENTRE: u16 = 0x800;
const STICK_RANGE: u16 = 0x600;

// =============================================================================
// Types
// =============================================================================

/// Which Switch 2 controller it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Model {
    /// Joy-Con 2 (L).
    JoyConL,
    /// Joy-Con 2 (R).
    JoyConR,
    /// Switch 2 Pro Controller.
    Pro,
    /// NSO GameCube controller.
    GameCube,
}

#[derive(Debug, Clone)]
struct Command {
    command: u8,
    sub: u8,
    data: Vec<u8>,
    tries: u8,
}

#[derive(Debug)]
struct Waiting {
    command: Command,
    sent: Instant,
}

/// One Switch 2 controller's Bluetooth link.
#[derive(Debug)]
pub struct Link {
    /// Tunnel device number.
    pub dev: u8,
    model: Model,
    outputs: Sender<Message>,
    queue: VecDeque<Command>,
    waiting: Option<Waiting>,
    last_command: Option<Instant>,
    last_write: Option<Instant>,
    flash: HashMap<u32, u8>,
    /// Counts the flash replies kept ([`Self::spi_revision`]).
    flash_revision: u64,
    /// The latest state, as a Switch 1 0x30 report.
    pub full: Option<[u8; FULL_LEN]>,
    /// Battery voltage, mV (0 until the first state).
    pub battery_mv: u16,
    /// Rumble amplitudes (0-1): left/high, left/low, right/high, right/low.
    rumble: [f32; 4],
    rumble_sent: Option<Instant>,
    rumble_stop_due: bool,
    rumble_seq: u8,
    /// Relayed host subcommands, answered with the next state.
    relays: VecDeque<u8>,
}

// =============================================================================
// Public API
// =============================================================================

/// The Switch 2 controller with `product_id`, if it is one.
pub fn model(product_id: u16) -> Option<Model> {
    match product_id {
        JOYCON2_L => Some(Model::JoyConL),
        JOYCON2_R => Some(Model::JoyConR),
        PRO2 => Some(Model::Pro),
        GAMECUBE => Some(Model::GameCube),
        _ => None,
    }
}

impl Link {
    /// A link that runs the init (research §13.3) as soon as it can send.
    pub fn new(dev: u8, model: Model, outputs: Sender<Message>) -> Self {
        let mut link = Self {
            dev,
            model,
            outputs,
            queue: VecDeque::new(),
            waiting: None,
            last_command: None,
            last_write: None,
            flash: HashMap::new(),
            flash_revision: 0,
            full: None,
            battery_mv: 0,
            rumble: [0.0; 4],
            rumble_sent: None,
            rumble_stop_due: false,
            rumble_seq: 0,
            relays: VecDeque::new(),
        };
        link.command(CMD_INIT, 0x01, &[]);
        for address in FLASH_READS {
            link.command(CMD_FLASH, SUB_FLASH_READ, &read_args(address, FLASH_BLOCK));
        }
        link.command(CMD_FEATURES, SUB_FEATURE_MASK, &[FEATURES, 0, 0, 0]);
        link.command(CMD_FEATURES, SUB_FEATURE_ENABLE, &[FEATURES, 0, 0, 0]);
        // No connect buzz (owner's choice): the player light shows it.
        link.command(CMD_LEDS, SUB_LEDS, &leds(0x01));
        link
    }

    /// The device info reply's data: none, so the presented controller
    /// makes its own.
    pub fn info(&self) -> Option<&Vec<u8>> {
        None
    }

    /// A host subcommand that needs the controller's answer. Switch 2
    /// controllers don't speak Switch 1 subcommands, so it's answered here:
    /// battery voltage from the latest state, anything else unsupported.
    pub fn relay(&mut self, id: u8) {
        self.relays.push_back(id);
    }

    /// The 0x21 reply to relayed subcommand `id`.
    fn relay_reply(&self, id: u8) -> Vec<u8> {
        let mut bt = vec![0u8; 13];
        bt[0] = report::REPLY;
        if id == sub::BATTERY_VOLTAGE {
            bt.extend_from_slice(&[0xD0, id]);
            bt.extend_from_slice(&self.battery_mv.to_le_bytes());
        } else {
            bt.extend_from_slice(&[ack::OK, id, 0x03]);
        }
        bt
    }

    /// A host setting whose latest value matters: the player lights become
    /// the Switch 2 pattern; the rest (motion, vibration on) are always on.
    pub fn request_latest(&mut self, id: u8, args: &[u8]) {
        if id != sub::PLAYER_LIGHTS {
            return;
        }
        let lights = args.first().copied().unwrap_or(0);
        // Switch 1: low nibble on, high nibble flashing.
        let pattern = if lights & 0x0F != 0 {
            lights & 0x0F
        } else {
            lights >> 4
        };
        let data = leds(pattern);
        if let Some(queued) = self
            .queue
            .iter_mut()
            .find(|c| c.command == CMD_LEDS && c.sub == SUB_LEDS)
        {
            queued.data = data;
        } else {
            self.command(CMD_LEDS, SUB_LEDS, &data);
        }
    }

    /// Sets the rumble from Switch 1 HD rumble (8 bytes: left, then right
    /// actuator). Amplitude only: Switch 2's frequency codes aren't known.
    pub fn set_rumble(&mut self, rumble: [u8; 8], _always: bool) {
        let left = decode_rumble(&rumble[..4]);
        let right = decode_rumble(&rumble[4..]);
        let new = [left.0, left.1, right.0, right.1];
        let was_on = self.rumble.iter().any(|a| *a > 0.0);
        let on = new.iter().any(|a| *a > 0.0);
        if was_on && !on {
            self.rumble_stop_due = true;
        }
        if new != self.rumble && on {
            self.rumble_sent = None; // send the change now
        }
        self.rumble = new;
    }

    /// Bytes of the Switch 1 flash a host reads, made up from this
    /// controller.
    pub fn spi(&self, address: u32, len: u8) -> Option<Vec<u8>> {
        let end = address.checked_add(u32::from(len))?;
        Some((address..end).map(|a| self.spi_byte(a)).collect())
    }

    /// Changes whenever flash bytes arrive, and only then, as what
    /// [`Self::spi`] makes up depends on nothing else that changes.
    pub fn spi_revision(&self) -> u64 {
        self.flash_revision
    }

    /// Handles an input report from the controller (report ID first).
    pub fn input(&mut self, bt: &[u8], now: Instant) -> Event {
        let event = match bt.split_first() {
            Some((&IN_STATE, state)) if state.len() >= STATE_LEN => {
                self.state(state);
                match self.relays.pop_front() {
                    Some(id) => Event::Relay(self.relay_reply(id)),
                    None => Event::Full,
                }
            }
            Some((&IN_RESPONSE, response)) => {
                self.response(response);
                Event::Nothing
            }
            _ => Event::Nothing,
        };
        self.pump(now);
        event
    }

    /// Sends what is due. Call when input arrives and at
    /// [`Self::wake_at`].
    pub fn pump(&mut self, now: Instant) {
        if let Some(waiting) = self
            .waiting
            .take_if(|w| now.duration_since(w.sent) >= REPLY_WAIT)
        {
            // A newer value of the lights is queued: not the old again.
            let replaced = waiting.command.command == CMD_LEDS
                && self.queue.iter().any(|c| c.command == CMD_LEDS);
            if replaced {
                debug!("dev {}: newer lights are queued", self.dev);
            } else if waiting.command.tries < TRIES {
                self.queue.push_front(waiting.command);
            } else {
                warn!(
                    "dev {}: Switch 2 command {:02x}/{:02x} not answered",
                    self.dev, waiting.command.command, waiting.command.sub
                );
            }
        }
        if !self.write_due(now) {
            return;
        }
        if self.waiting.is_none() && !self.queue.is_empty() && self.command_due(now) {
            self.send_command(now);
        } else if self.rumble_due(now) {
            self.send_rumble(now);
        }
    }

    /// When [`Self::pump`] next has something to do, if anything.
    pub fn wake_at(&self) -> Option<Instant> {
        let write = self.last_write.map(|w| w + WRITE_GAP);
        let mut due: Vec<Instant> = Vec::new();
        if let Some(waiting) = &self.waiting {
            due.push(waiting.sent + REPLY_WAIT);
        } else if !self.queue.is_empty() {
            due.push(
                self.last_command
                    .map_or_else(Instant::now, |c| c + COMMAND_GAP),
            );
        }
        if self.rumble_stop_due || self.rumble.iter().any(|a| *a > 0.0) {
            due.push(
                self.rumble_sent
                    .map_or_else(Instant::now, |s| s + RUMBLE_PERIOD),
            );
        }
        let next = due.into_iter().min()?;
        Some(write.map_or(next, |w| next.max(w)))
    }
}

// =============================================================================
// Helpers: commands
// =============================================================================

/// A flash read's data: length, 0x7E, two zeros, address (little-endian).
fn read_args(address: u32, len: u8) -> Vec<u8> {
    let mut data = vec![len, 0x7E, 0, 0];
    data.extend_from_slice(&address.to_le_bytes());
    data
}

/// Player light command data: the pattern (bits 0-3), padded.
fn leds(pattern: u8) -> Vec<u8> {
    let mut data = vec![0u8; 8];
    data[0] = pattern & 0x0F;
    data
}

impl Link {
    fn command(&mut self, command: u8, sub: u8, data: &[u8]) {
        self.queue.push_back(Command {
            command,
            sub,
            data: data.to_vec(),
            tries: 0,
        });
    }

    fn write_due(&self, now: Instant) -> bool {
        self.last_write
            .is_none_or(|w| now.duration_since(w) >= WRITE_GAP)
    }

    fn command_due(&self, now: Instant) -> bool {
        self.last_command
            .is_none_or(|c| now.duration_since(c) >= COMMAND_GAP)
    }

    fn send_command(&mut self, now: Instant) {
        let Some(mut command) = self.queue.pop_front() else {
            return;
        };
        command.tries += 1;
        let mut report = vec![
            OUT_COMMAND,
            command.command,
            REQUEST,
            BLUETOOTH,
            command.sub,
            0,
            command.data.len() as u8,
            0,
            0,
        ];
        report.extend_from_slice(&command.data);
        self.write(report, now);
        self.last_command = Some(now);
        self.waiting = Some(Waiting { command, sent: now });
    }

    fn write(&mut self, report: Vec<u8>, now: Instant) {
        self.last_write = Some(now);
        let _ = self.outputs.send(Message::OutputReport {
            dev: self.dev,
            report_type: 2,
            report,
        });
    }

    /// A command response. Its framing over Bluetooth isn't documented
    /// (**UNCONFIRMED**), so the header is looked for: the command waited
    /// for, marked as a response, with its subcommand.
    fn response(&mut self, response: &[u8]) {
        let Some(waiting) = &self.waiting else {
            return;
        };
        let (command, sub) = (waiting.command.command, waiting.command.sub);
        let Some(at) = (0..response.len().saturating_sub(HEADER_LEN - 1)).find(|&i| {
            response[i] == command && response[i + 1] == RESPONSE && response[i + 3] == sub
        }) else {
            return;
        };
        let data = &response[at + HEADER_LEN..];
        if command == CMD_FLASH && sub == SUB_FLASH_READ {
            // Data: length, 3 zeros, address, then the bytes.
            let asked = &waiting.command.data[4..8];
            if data.get(4..8) != Some(asked) {
                return;
            }
            let address = u32::from_le_bytes([asked[0], asked[1], asked[2], asked[3]]);
            for (i, byte) in data.iter().skip(8).take(usize::from(data[0])).enumerate() {
                self.flash.insert(address + i as u32, *byte);
            }
            self.flash_revision = self.flash_revision.wrapping_add(1);
        }
        self.waiting = None;
    }
}

// =============================================================================
// Helpers: state
// =============================================================================

fn i16_at(state: &[u8], at: usize) -> i16 {
    i16::from_le_bytes([state[at], state[at + 1]])
}

/// Switch 2 axes to Switch 1's: (y, −x, z). Derived from how SDL maps each
/// to its own frame; **UNCONFIRMED** until measured.
fn axes(state: &[u8], at: usize, scale: f32) -> [i16; 3] {
    let [x, y, z] = [0, 2, 4].map(|o| f32::from(i16_at(state, at + o)) * scale);
    [y, -x, z].map(|v| v.round().clamp(-32768.0, 32767.0) as i16)
}

/// Battery mV to percent, on a typical lithium-ion curve under light load.
#[must_use]
pub fn battery_percent(mv: u16) -> u8 {
    const CURVE: [(u16, u8); 9] = [
        (3300, 0),
        (3500, 10),
        (3600, 20),
        (3700, 40),
        (3800, 60),
        (3900, 75),
        (4000, 85),
        (4100, 95),
        (4150, 100),
    ];
    let mut low = CURVE[0];
    for high in CURVE {
        if mv < high.0 {
            if mv <= low.0 {
                return low.1;
            }
            let span = u32::from(high.0 - low.0);
            let gain = u32::from(high.1 - low.1) * u32::from(mv - low.0) / span;
            #[allow(clippy::cast_possible_truncation)] // at most 100
            return low.1 + gain as u8;
        }
        low = high;
    }
    100
}

/// Battery mV to the Switch 1 level (0-8, high nibble of byte 2).
fn battery_level(mv: u16) -> u8 {
    match battery_percent(mv) {
        76.. => 8,
        41..=75 => 6,
        16..=40 => 4,
        1..=15 => 2,
        0 => 0,
    }
}

impl Link {
    fn state(&mut self, state: &[u8]) {
        let mut full = [0u8; FULL_LEN];
        full[0] = report::FULL;
        full[1] = state[0];
        self.battery_mv = u16::from_le_bytes([state[AT_BATTERY], state[AT_BATTERY + 1]]);
        full[2] = battery_level(self.battery_mv) << 4;
        if state[AT_CHARGE] != 0 {
            full[2] |= 0x10; // charging
        }
        // Buttons: the same bits as Switch 1's bytes 3-5, plus C (dropped).
        full[3] = state[AT_BUTTONS];
        full[4] = state[AT_BUTTONS + 1] & 0x3F;
        full[5] = state[AT_BUTTONS + 2];
        full[6..9].copy_from_slice(&state[AT_LEFT_STICK..AT_LEFT_STICK + 3]);
        full[9..12].copy_from_slice(&state[AT_RIGHT_STICK..AT_RIGHT_STICK + 3]);
        // One motion sample per report; Switch 1 sends three.
        let accel = axes(state, AT_ACCEL, 1.0);
        let gyro = axes(state, AT_GYRO, GYRO_SCALE);
        for frame in 0..3 {
            let at = 13 + frame * 12;
            for (i, v) in accel.iter().chain(gyro.iter()).enumerate() {
                full[at + i * 2..at + i * 2 + 2].copy_from_slice(&v.to_le_bytes());
            }
        }
        self.full = Some(full);
    }
}

// =============================================================================
// Helpers: flash
// =============================================================================

impl Link {
    /// A stick's calibration: centre, range above, range below, each an
    /// (x, y) pair. Switch 2 stores centre, max and min as packed pairs,
    /// read here as distances from the centre as SDL does
    /// (**UNCONFIRMED**); missing or implausible gives the default.
    fn stick(&self, block: u32) -> [(u16, u16); 3] {
        let fallback = [
            (STICK_CENTRE, STICK_CENTRE),
            (STICK_RANGE, STICK_RANGE),
            (STICK_RANGE, STICK_RANGE),
        ];
        let Some(bytes) = (block..block + 9)
            .map(|a| self.flash.get(&a).copied())
            .collect::<Option<Vec<u8>>>()
        else {
            return fallback;
        };
        let pair = |at: usize| {
            let [x, y] = unpack(&bytes[at..at + 3]);
            (x, y)
        };
        let read = [pair(0), pair(3), pair(6)];
        let plausible = |v: u16| (0x100..0xF00).contains(&v);
        let ok = read.iter().all(|(x, y)| plausible(*x) && plausible(*y))
            && read[1..].iter().all(|(x, y)| *x < 0xA00 && *y < 0xA00);
        if ok {
            read
        } else {
            fallback
        }
    }

    /// Which calibration block each stick uses: the Pro and GameCube have
    /// left in the first and right in the second; a right Joy-Con's own
    /// stick is in the second if it's there, else the first.
    fn stick_blocks(&self) -> (u32, u32) {
        let has_second = self.flash.contains_key(&STICK_2);
        match self.model {
            Model::JoyConR if !has_second => (STICK_1, STICK_1),
            _ => (STICK_1, STICK_2),
        }
    }

    fn spi_byte(&self, address: u32) -> u8 {
        let (left, right) = self.stick_blocks();
        match address {
            0x6012 => TYPE_PRO,
            0x6020..=0x6037 => IMU_CALIBRATION[(address - 0x6020) as usize],
            // Switch 1 left stick: above, centre, below.
            0x603D..=0x6045 => {
                let [centre, above, below] = self.stick(left);
                stick_bytes([above, centre, below], address - 0x603D)
            }
            // Switch 1 right stick: centre, below, above.
            0x6046..=0x604E => {
                let [centre, above, below] = self.stick(right);
                stick_bytes([centre, below, above], address - 0x6046)
            }
            0x6050..=0x605B => self
                .flash
                .get(&(COLOURS + address - 0x6050))
                .copied()
                .unwrap_or(0xFF),
            0x6080..=0x6085 => IMU_HORIZONTAL[(address - 0x6080) as usize],
            0x6086..=0x6097 => STICK_PARAMETERS[(address - 0x6086) as usize],
            0x6098..=0x60A9 => STICK_PARAMETERS[(address - 0x6098) as usize],
            _ => 0xFF, // no serial, no user calibration
        }
    }
}

fn stick_bytes(pairs: [(u16, u16); 3], offset: u32) -> u8 {
    let packed: Vec<u8> = pairs.iter().flat_map(|(x, y)| pack([*x, *y])).collect();
    packed[offset as usize]
}

// =============================================================================
// Helpers: rumble
// =============================================================================

/// Amplitudes (0-1) of a Switch 1 HD rumble value's high and low bands.
/// The codes are logarithmic; this approximates them.
fn decode_rumble(bytes: &[u8]) -> (f32, f32) {
    let amplitude = |code: i32| {
        if code <= 0 {
            0.0
        } else {
            2f32.powf((code.min(100) - 100) as f32 / 20.0)
        }
    };
    let high = i32::from(bytes[1] >> 1);
    let low = (i32::from(bytes[3] & 0x7F) - 0x40).max(0) * 2 + i32::from(bytes[2] >> 7);
    (amplitude(high), amplitude(low))
}

/// SDL's packing of one LRA sample (`EncodeHDRumble`, research §13.5).
fn encode_rumble(high: f32, low: f32) -> [u8; 5] {
    let ha = (high * MAX_AMPLITUDE) as u16;
    let la = (low * MAX_AMPLITUDE) as u16;
    let (hf, lf) = (HIGH_FREQUENCY, LOW_FREQUENCY);
    [
        hf as u8,
        (((ha >> 4) & 0xFC) | ((hf >> 8) & 0x03)) as u8,
        ((ha >> 12) | (lf << 4)) as u8,
        ((la & 0xC0) | ((lf >> 4) & 0x3F)) as u8,
        (la >> 8) as u8,
    ]
}

impl Link {
    fn rumble_due(&self, now: Instant) -> bool {
        let on = self.rumble.iter().any(|a| *a > 0.0);
        (on || self.rumble_stop_due)
            && self
                .rumble_sent
                .is_none_or(|s| now.duration_since(s) >= RUMBLE_PERIOD)
    }

    fn send_rumble(&mut self, now: Instant) {
        self.rumble_stop_due = false;
        self.rumble_sent = Some(now);
        let seq = 0x50 | (self.rumble_seq & 0x0F);
        self.rumble_seq = self.rumble_seq.wrapping_add(1);
        let [lh, ll, rh, rl] = self.rumble;
        let mut report = vec![0u8; VIBRATION_LEN + 1];
        report[0] = OUT_VIBRATION;
        let body = &mut report[1..]; // body[0] is the report ID position, 0
        match self.model {
            Model::JoyConL | Model::JoyConR => {
                body[1] = seq;
                body[2..7].copy_from_slice(&encode_rumble(lh.max(rh), ll.max(rl)));
            }
            Model::Pro => {
                body[1] = seq;
                body[2..7].copy_from_slice(&encode_rumble(lh, ll));
                body[0x11] = seq;
                body[0x12..0x17].copy_from_slice(&encode_rumble(rh, rl));
            }
            // One motor, on or off (**UNCONFIRMED** over Bluetooth).
            Model::GameCube => {
                body[1] = seq;
                body[2] = u8::from(self.rumble.iter().any(|a| *a > 0.2));
            }
        }
        self.write(report, now);
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use crate::profile::test_support::sent;
    #[test]
    fn battery_percent_follows_the_curve() {
        assert_eq!(super::battery_percent(0), 0);
        assert_eq!(super::battery_percent(3249), 0);
        assert_eq!(super::battery_percent(3400), 5);
        assert_eq!(super::battery_percent(3750), 50);
        assert_eq!(super::battery_percent(4200), 100);
        assert_eq!(super::battery_level(3249), 0);
        assert_eq!(super::battery_level(3378), 2);
        assert_eq!(super::battery_level(4000), 8);
    }

    use std::sync::mpsc;

    use super::*;

    /// A controller's response to a command report, framed with 14 zero
    /// bytes first as on the second response characteristic; flash reads
    /// answer from `flash`.
    fn respond(out: &[u8], flash: impl Fn(u32) -> u8) -> Option<Vec<u8>> {
        if out[0] != OUT_COMMAND {
            return None;
        }
        let (command, sub, data) = (out[1], out[4], &out[9..]);
        let mut response = vec![IN_RESPONSE];
        response.extend_from_slice(&[0u8; 14]);
        response.extend_from_slice(&[command, RESPONSE, BLUETOOTH, sub, 0, 0x78, 0, 0]);
        if command == CMD_FLASH {
            let address = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
            response.extend_from_slice(&[data[0], 0, 0, 0]);
            response.extend_from_slice(&data[4..8]);
            response.extend((0..u32::from(data[0])).map(|i| flash(address + i)));
        }
        Some(response)
    }

    fn run(link: &mut Link, rx: &mpsc::Receiver<Message>, flash: impl Fn(u32) -> u8) -> Instant {
        let mut now = Instant::now();
        link.pump(now);
        for _ in 0..40 {
            for out in sent(rx) {
                if let Some(response) = respond(&out, &flash) {
                    link.input(&response, now);
                }
            }
            now += COMMAND_GAP;
            link.pump(now);
        }
        now
    }

    fn state_report(buttons: [u8; 3], left: [u8; 3], right: [u8; 3]) -> Vec<u8> {
        let mut state = vec![0u8; 0x40];
        state[0] = IN_STATE;
        let s = &mut state[1..];
        s[AT_BUTTONS..AT_BUTTONS + 3].copy_from_slice(&buttons);
        s[AT_LEFT_STICK..AT_LEFT_STICK + 3].copy_from_slice(&left);
        s[AT_RIGHT_STICK..AT_RIGHT_STICK + 3].copy_from_slice(&right);
        s[AT_BATTERY..AT_BATTERY + 2].copy_from_slice(&4000u16.to_le_bytes());
        s[AT_ACCEL..AT_ACCEL + 6].copy_from_slice(&[0x00, 0x10, 0x00, 0x20, 0x00, 0x30]);
        s[AT_GYRO..AT_GYRO + 6].copy_from_slice(&[0xE8, 0x03, 0, 0, 0, 0]);
        state
    }

    #[test]
    fn init_reads_flash_and_enables_features() {
        let (tx, rx) = mpsc::channel();
        let mut link = Link::new(1, Model::Pro, tx);
        let mut commands = Vec::new();
        let mut now = Instant::now();
        link.pump(now);
        for _ in 0..40 {
            for out in sent(&rx) {
                commands.push((out[1], out[4]));
                assert_eq!(&out[2..4], &[REQUEST, BLUETOOTH]);
                let response = respond(&out, |a| (a & 0xFF) as u8).unwrap();
                link.input(&response, now);
            }
            now += COMMAND_GAP;
            link.pump(now);
        }
        assert_eq!(
            commands,
            vec![
                (CMD_INIT, 0x01),
                (CMD_FLASH, SUB_FLASH_READ),
                (CMD_FLASH, SUB_FLASH_READ),
                (CMD_FLASH, SUB_FLASH_READ),
                (CMD_FEATURES, SUB_FEATURE_MASK),
                (CMD_FEATURES, SUB_FEATURE_ENABLE),
                (CMD_LEDS, SUB_LEDS),
            ]
        );
        // Colours come from the identity block.
        assert_eq!(link.spi(0x6050, 2).unwrap(), vec![0x19, 0x1A]);
        assert_eq!(link.spi(0x6012, 1).unwrap(), vec![TYPE_PRO]);
    }

    #[test]
    fn a_flash_read_past_the_end_of_addresses_is_not_answered() {
        let (tx, _rx) = mpsc::channel();
        let link = Link::new(1, Model::JoyConL, tx);
        assert!(link.spi(u32::MAX, 16).is_none());
        assert!(link.spi(u32::MAX - 2, 4).is_none());
        assert_eq!(link.spi(u32::MAX - 16, 16).map(|b| b.len()), Some(16));
    }

    #[test]
    fn unanswered_commands_are_retried_then_given_up() {
        let (tx, rx) = mpsc::channel();
        let mut link = Link::new(1, Model::JoyConL, tx);
        let mut now = Instant::now();
        let mut first = 0;
        for _ in 0..20 {
            link.pump(now);
            first += sent(&rx).iter().filter(|o| o[1] == CMD_INIT).count();
            now += REPLY_WAIT;
        }
        assert_eq!(first, usize::from(TRIES));
    }

    #[test]
    fn stick_calibration_is_reordered_for_switch_1() {
        let (tx, rx) = mpsc::channel();
        let mut link = Link::new(1, Model::Pro, tx);
        // Left: centre (0x7F0, 0x810), max (0x500, 0x520), min (0x480, 0x4A0).
        let mut cal = HashMap::new();
        for (i, b) in [
            pack([0x7F0, 0x810]),
            pack([0x500, 0x520]),
            pack([0x480, 0x4A0]),
        ]
        .concat()
        .into_iter()
        .enumerate()
        {
            cal.insert(STICK_1 + i as u32, b);
        }
        run(&mut link, &rx, |a| cal.get(&a).copied().unwrap_or(0xFF));
        let left = link.spi(0x603D, 9).unwrap();
        assert_eq!(unpack(&left[0..3]), [0x500, 0x520]); // above
        assert_eq!(unpack(&left[3..6]), [0x7F0, 0x810]); // centre
        assert_eq!(unpack(&left[6..9]), [0x480, 0x4A0]); // below
                                                         // Right block is all 0xFF: the default.
        let right = link.spi(0x6046, 9).unwrap();
        assert_eq!(unpack(&right[0..3]), [STICK_CENTRE, STICK_CENTRE]);
    }

    #[test]
    fn state_becomes_a_switch_1_full_report() {
        let (tx, rx) = mpsc::channel();
        let mut link = Link::new(1, Model::Pro, tx);
        let now = run(&mut link, &rx, |_| 0);
        let event = link.input(&state_report([0x08, 0x52, 0x01], [1, 2, 3], [4, 5, 6]), now);
        assert_eq!(event, Event::Full);
        let full = link.full.unwrap();
        assert_eq!(full[0], report::FULL);
        assert_eq!(full[2] >> 4, 8, "full, on battery");
        assert_eq!(&full[3..6], &[0x08, 0x12, 0x01]); // C (0x40) dropped
        assert_eq!(&full[6..12], &[1, 2, 3, 4, 5, 6]);
        let mut charging = state_report([0; 3], [0; 3], [0; 3]);
        charging[1 + AT_CHARGE] = 0x34; // after the report ID
        link.input(&charging, now);
        assert_eq!(link.full.unwrap()[2] >> 4, 9, "full, charging");
        // Accel (0x1000, 0x2000, 0x3000) → (y, −x, z).
        assert_eq!(i16_at(&full, 13), 0x2000);
        assert_eq!(i16_at(&full, 15), -0x1000);
        assert_eq!(i16_at(&full, 17), 0x3000);
        // Gyro x 1000 → Switch 1 y −1000 × scale; all three frames alike.
        let gyro_y = i16_at(&full, 21);
        assert_eq!(gyro_y, (-1000.0 * GYRO_SCALE).round() as i16);
        assert_eq!(&full[13..25], &full[25..37]);
    }

    #[test]
    fn relayed_subcommands_are_answered_with_the_next_state() {
        let (tx, rx) = mpsc::channel();
        let mut link = Link::new(1, Model::JoyConR, tx);
        let now = run(&mut link, &rx, |_| 0);
        link.relay(sub::BATTERY_VOLTAGE);
        let Event::Relay(reply) = link.input(&state_report([0; 3], [0; 3], [0; 3]), now) else {
            panic!("no relay");
        };
        assert_eq!(reply[0], report::REPLY);
        assert_eq!(&reply[13..17], &[0xD0, sub::BATTERY_VOLTAGE, 0xA0, 0x0F]);
        link.relay(sub::TRIGGER_TIME);
        let Event::Relay(reply) = link.input(&state_report([0; 3], [0; 3], [0; 3]), now) else {
            panic!("no relay");
        };
        assert_eq!(&reply[13..16], &[ack::OK, sub::TRIGGER_TIME, 0x03]);
    }

    #[test]
    fn rumble_repeats_while_on_and_stops_once() {
        let (tx, rx) = mpsc::channel();
        let mut link = Link::new(1, Model::Pro, tx);
        let mut now = run(&mut link, &rx, |_| 0);
        // Left strong high band, right silent.
        link.set_rumble([0x00, 0xC8, 0x40, 0x40, 0x00, 0x01, 0x40, 0x40], true);
        let mut writes = Vec::new();
        for _ in 0..4 {
            link.pump(now);
            writes.extend(sent(&rx));
            now += RUMBLE_PERIOD;
        }
        assert_eq!(writes.len(), 4);
        let first = &writes[0];
        assert_eq!(first[0], OUT_VIBRATION);
        assert_eq!(first.len(), VIBRATION_LEN + 1);
        assert_eq!(first[2] & 0xF0, 0x50);
        assert_eq!(&first[3..8], &encode_rumble(1.0, 0.0));
        assert_eq!(&first[0x13..0x18], &encode_rumble(0.0, 0.0));
        link.set_rumble(super::super::NEUTRAL_RUMBLE, true);
        let mut stops = Vec::new();
        for _ in 0..4 {
            link.pump(now);
            stops.extend(sent(&rx));
            now += RUMBLE_PERIOD;
        }
        assert_eq!(stops.len(), 1);
        assert_eq!(&stops[0][3..8], &encode_rumble(0.0, 0.0));
    }

    #[test]
    fn player_lights_become_the_switch_2_pattern() {
        let (tx, rx) = mpsc::channel();
        let mut link = Link::new(1, Model::JoyConL, tx);
        let mut now = run(&mut link, &rx, |_| 0);
        link.request_latest(sub::PLAYER_LIGHTS, &[0x30]);
        link.request_latest(sub::PLAYER_LIGHTS, &[0x03]);
        link.request_latest(sub::IMU, &[0x01]);
        let mut writes = Vec::new();
        for _ in 0..6 {
            link.pump(now);
            writes.extend(sent(&rx));
            now += REPLY_WAIT;
        }
        let leds: Vec<_> = writes.iter().filter(|w| w[1] == CMD_LEDS).collect();
        assert!(!leds.is_empty());
        assert!(leds.iter().all(|w| w[9] == 0x03));
        // Unanswered, and another number since: only that is sent again.
        now += COMMAND_GAP;
        link.waiting = None;
        link.queue.clear();
        link.request_latest(sub::PLAYER_LIGHTS, &[0x01]);
        link.pump(now);
        link.request_latest(sub::PLAYER_LIGHTS, &[0x07]);
        now += REPLY_WAIT;
        link.pump(now);
        let lights: Vec<u8> = sent(&rx).iter().map(|w| w[9]).collect();
        assert_eq!(lights, [0x01, 0x07]);
    }

    #[test]
    fn the_spi_revision_changes_when_flash_arrives_and_only_then() {
        let (tx, rx) = mpsc::channel();
        let mut link = Link::new(1, Model::Pro, tx);
        let before = link.spi_revision();
        let left_before = link.spi(0x603D, 9).unwrap();
        let flash = |a: u32| match a.checked_sub(STICK_1) {
            Some(i) if i < 9 => [
                pack([0x7F0, 0x810]),
                pack([0x500, 0x520]),
                pack([0x480, 0x4A0]),
            ]
            .concat()[i as usize],
            _ => 0xFF,
        };
        let now = run(&mut link, &rx, flash);
        let after = link.spi_revision();
        assert_ne!(before, after);
        assert_ne!(link.spi(0x603D, 9).unwrap(), left_before, "it took effect");
        // State reports and the like leave the flash, and so the revision, alone.
        link.input(&state_report([0; 3], [1, 2, 3], [4, 5, 6]), now);
        assert_eq!(link.spi_revision(), after);
    }
}
