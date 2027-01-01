//! Steam Controllers over Bluetooth LE, presented as a wired Xbox 360
//! controller (research `docs/research/controllers-steam-xbox-generic.md`
//! §1-§2).
//!
//! Presenting them as the wired Valve controllers would need every command
//! reply relayed, and would let Steam talk firmware to them over a link it
//! doesn't know about; an Xbox 360 controller needs only writes.
//!
//! - **Steam Controller (2015, BLE firmware, 28DE:1106 / 1105).** State
//!   comes in vendor report 0x03, split into 18-byte segments; the
//!   reassembled message carries only the parts that changed. At connect
//!   the service turns lizard mode (keyboard and mouse) off with three
//!   command writes, as SDL does. Its two trackpad actuators stand in for
//!   rumble: each motor's strength becomes a buzz on one pad (strong on the
//!   left, weak on the right), Blueteeth's own mapping.
//! - **Steam Controller (2026, 28DE:1303).** State is report 0x45. Lizard
//!   mode and its watchdog are turned off at connect, and again every 3 s
//!   as SDL does in case the watchdog comes back. Rumble is report 0x80,
//!   refreshed every 40 ms while it lasts (the controller stops it after
//!   about 50 ms).
//!
//! Mapping: A B X Y, bumpers, triggers, Back/View, Start/Menu, Steam →
//! Guide, stick clicks. 2015: left pad quadrants → D-pad, right pad (while
//! touched) → right stick, right pad click → right stick click. Grips, rear
//! buttons, the "…" button, pad touches and motion have no Xbox 360
//! equivalent and are dropped.

// =============================================================================
// Imports
// =============================================================================

use std::collections::VecDeque;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::tuning::TuningCell;
use crate::descriptors::DescriptorError;
use crate::device::{DeviceHandler, VirtualDevice};
use crate::passthrough;
use crate::sync::lock;
use crate::tunnel::message::{DevConnected, IdSource, Message};
use crate::xbox360::{self, button, Output, State};

// =============================================================================
// Constants
// =============================================================================

/// Valve's USB-IF vendor ID.
pub const VALVE_VENDOR_ID: u16 = 0x28DE;
const STEAM_2015_BLE: u16 = 0x1106;
const STEAM_2015_BLE_OLD: u16 = 0x1105;
const STEAM_2026_BLE: u16 = 0x1303;

/// The least time between two writes to the controller.
const WRITE_GAP: Duration = Duration::from_millis(20);
/// Tunnel report types.
const OUTPUT: u8 = 2;
const FEATURE: u8 = 3;

/// 2015 controller (research §1.2-§1.5).
#[rustfmt::skip]
mod d0g {
    /// Vendor report ID for state in, commands out.
    pub const REPORT          : u8 = 0x03;
    /// Segment header bits, and the bytes each segment carries.
    pub const SEGMENT_DATA    : u8 = 0x80;
    pub const SEGMENT_LAST    : u8 = 0x40;
    pub const SEGMENT_INDEX   : u8 = 0x07;
    pub const SEGMENT_PAYLOAD : usize = 18;
    pub const MAX_SEGMENTS    : u8 = 8;
    /// Message type in the low nibble of byte 0.
    pub const STATE           : u8 = 4;
    /// Commands.
    pub const CLEAR_DIGITAL_MAPPINGS : u8 = 0x81;
    pub const LOAD_DEFAULT_SETTINGS  : u8 = 0x8E;
    pub const SET_SETTINGS_VALUES    : u8 = 0x87;
    pub const HAPTIC_PULSE           : u8 = 0x8F;
    /// Settings, as SDL writes them: wireless packet version 2, both
    /// trackpads not mice, no smoothing.
    pub const SETTINGS: [u8; 12] = [49, 2, 0, 7, 7, 0, 8, 7, 0, 24, 0, 0];
    /// Button bits (research §1.5).
    pub const RT_CLICK    : u32 = 1 << 0;
    pub const LT_CLICK    : u32 = 1 << 1;
    pub const RB          : u32 = 1 << 2;
    pub const LB          : u32 = 1 << 3;
    pub const Y           : u32 = 1 << 4;
    pub const B           : u32 = 1 << 5;
    pub const X           : u32 = 1 << 6;
    pub const A           : u32 = 1 << 7;
    pub const PAD_UP      : u32 = 1 << 8;
    pub const PAD_RIGHT   : u32 = 1 << 9;
    pub const PAD_LEFT    : u32 = 1 << 10;
    pub const PAD_DOWN    : u32 = 1 << 11;
    pub const BACK        : u32 = 1 << 12;
    pub const STEAM       : u32 = 1 << 13;
    pub const START       : u32 = 1 << 14;
    pub const RIGHT_CLICK : u32 = 1 << 18;
    pub const RIGHT_TOUCH : u32 = 1 << 20;
    pub const STICK_CLICK : u32 = 1 << 22;
    /// Rumble as pad buzz: a 10 ms cycle, on for longer the stronger it
    /// is, for 120 ms, sent again every 100 ms while it lasts.
    pub const BUZZ_PERIOD_US : u32 = 10_000;
    pub const BUZZ_MIN_ON_US : u32 = 200;
    pub const BUZZ_CYCLES    : u16 = 12;
    pub const LEFT_PAD       : u8 = 1;
    pub const RIGHT_PAD      : u8 = 0;
}

/// 2026 controller (research §2.2-§2.3).
#[rustfmt::skip]
mod triton {
    pub const STATE        : u8 = 0x45;
    pub const STATE_LEN    : usize = 18;
    pub const RUMBLE       : u8 = 0x80;
    /// Feature report carrying commands, and its length with the ID.
    pub const COMMAND      : u8 = 0x01;
    pub const COMMAND_LEN  : usize = 65;
    /// SET_SETTINGS_VALUES: lizard mode off (9 = 0), watchdog off (71 = 0).
    pub const LIZARD_OFF: [u8; 8] = [0x87, 0x06, 9, 0, 0, 71, 0, 0];
    pub const A           : u32 = 0x1;
    pub const B           : u32 = 0x2;
    pub const X           : u32 = 0x4;
    pub const Y           : u32 = 0x8;
    pub const R3          : u32 = 0x20;
    pub const VIEW        : u32 = 0x40;
    pub const RB          : u32 = 0x200;
    pub const DOWN        : u32 = 0x400;
    pub const RIGHT       : u32 = 0x800;
    pub const LEFT        : u32 = 0x1000;
    pub const UP          : u32 = 0x2000;
    pub const MENU        : u32 = 0x4000;
    pub const L3          : u32 = 0x8000;
    pub const STEAM       : u32 = 0x1_0000;
    pub const LB          : u32 = 0x8_0000;
}

/// How often to refresh rumble while it lasts, and lizard mode off.
const D0G_RUMBLE_REFRESH: Duration = Duration::from_millis(100);
const TRITON_RUMBLE_REFRESH: Duration = Duration::from_millis(40);
const TRITON_LIZARD_REFRESH: Duration = Duration::from_secs(3);

// =============================================================================
// Types
// =============================================================================

/// Which Steam Controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Model {
    /// Steam Controller (2015), BLE firmware.
    Original,
    /// Steam Controller (2026).
    Triton,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Write {
    Command(Vec<u8>),
    Rumble(Vec<u8>),
}

/// Writes to the controller, shared by the converter and the host side.
#[derive(Debug)]
struct Writer {
    dev: u8,
    model: Model,
    outputs: Sender<Message>,
    queue: VecDeque<(u8, Write)>,
    last_write: Option<Instant>,
    /// Motor speeds from the host: strong (left), weak (right).
    rumble: (u8, u8),
    /// The host's own, for when Identify ends.
    host_rumble: (u8, u8),
    next_rumble: Option<Instant>,
    next_lizard: Option<Instant>,
}

/// The raw controls of a 2015 controller, kept between messages, since
/// each carries only what changed.
#[derive(Debug, Default, Clone, Copy)]
struct Original {
    buttons: u32,
    left_trigger: u8,
    right_trigger: u8,
    stick: (i16, i16),
    right_pad: (i16, i16),
}

/// Converts a Steam Controller's reports to Xbox 360 reports.
#[derive(Debug)]
pub struct Converter {
    model: Model,
    writer: Arc<Mutex<Writer>>,
    message: Vec<u8>,
    next_segment: u8,
    original: Original,
    /// Identify's rumble is on, in place of the host's.
    identifying: bool,
}

/// The host side: rumble.
struct Handler {
    writer: Arc<Mutex<Writer>>,
    /// The rumble strength.
    tuning: TuningCell,
}

// =============================================================================
// Public API
// =============================================================================

/// Which Steam Controller `dev` is, if it is one.
pub fn model(dev: &DevConnected) -> Option<Model> {
    if dev.id_source == IdSource::Unknown || dev.vendor_id != VALVE_VENDOR_ID {
        return None;
    }
    match dev.product_id {
        STEAM_2015_BLE | STEAM_2015_BLE_OLD => Some(Model::Original),
        STEAM_2026_BLE => Some(Model::Triton),
        _ => None,
    }
}

/// The virtual Xbox 360 controller and its converter. Starts turning
/// lizard mode off.
///
/// # Errors
/// [`DescriptorError`] only if the built-in descriptors are inconsistent.
pub fn build(
    dev: &DevConnected,
    model: Model,
    outputs: Sender<Message>,
    tuning: TuningCell,
) -> Result<(VirtualDevice, Converter), DescriptorError> {
    let now = Instant::now();
    let mut writer = Writer {
        dev: dev.dev,
        model,
        outputs,
        queue: VecDeque::new(),
        last_write: None,
        rumble: (0, 0),
        host_rumble: (0, 0),
        next_rumble: None,
        next_lizard: None,
    };
    writer.lizard_off(now);
    writer.pump(now);
    let writer = Arc::new(Mutex::new(writer));
    let product = match model {
        Model::Original => "Steam Controller (Blueteeth)",
        Model::Triton => "Steam Controller 2026 (Blueteeth)",
    };
    let handler = Handler {
        writer: writer.clone(),
        tuning,
    };
    let device = xbox360::device(product, &passthrough::serial(dev), Box::new(handler))?;
    let converter = Converter {
        model,
        writer,
        message: Vec::new(),
        next_segment: 0,
        original: Original::default(),
        identifying: false,
    };
    Ok((device, converter))
}

impl Converter {
    /// The converter for the same controller connected again (`dev`), for
    /// the virtual device it left: turns lizard mode off again and carries
    /// on with the host's rumble.
    pub fn rejoin(&self, dev: &DevConnected, outputs: Sender<Message>) -> Self {
        lock(&self.writer).restart(dev.dev, outputs, self.identifying, Instant::now());
        Self {
            model: self.model,
            writer: self.writer.clone(),
            message: Vec::new(),
            next_segment: 0,
            original: Original::default(),
            identifying: false,
        }
    }

    /// The Xbox 360 report for an input report, if it carried state.
    pub fn input(&mut self, report: &[u8]) -> Option<(u8, Vec<u8>)> {
        lock(&self.writer).pump(Instant::now());
        let state = match self.model {
            Model::Original => self.original_input(report)?,
            Model::Triton => triton_state(report)?,
        };
        Some((xbox360::IN_ENDPOINT, state.report().to_vec()))
    }

    /// Sends what is due to the controller.
    pub fn tick(&mut self, now: Instant) {
        lock(&self.writer).pump(now);
    }

    /// When [`Self::tick`] next has something to do.
    pub fn wake_at(&self) -> Option<Instant> {
        lock(&self.writer).wake_at()
    }

    /// Identify: buzzes the pads (`on`) or stops, at a fixed strength,
    /// through the same writes as the host's rumble.
    pub fn identify(&mut self, on: bool) {
        self.identifying = on;
        let mut writer = lock(&self.writer);
        let (strong, weak) = if on {
            (super::IDENTIFY_SPEED, super::IDENTIFY_SPEED)
        } else {
            writer.host_rumble
        };
        writer.set_rumble(strong, weak, Instant::now());
    }

    /// Short name of the presentation, for logs.
    pub fn family(&self) -> &'static str {
        match self.model {
            Model::Original => "Xbox 360 controller, from a Steam Controller",
            Model::Triton => "Xbox 360 controller, from a Steam Controller (2026)",
        }
    }
}

// =============================================================================
// Helpers: input
// =============================================================================

impl Converter {
    /// Collects a 2015 segment; on the last one, applies the message.
    fn original_input(&mut self, report: &[u8]) -> Option<State> {
        let (&id, &header) = (report.first()?, report.get(1)?);
        if id != d0g::REPORT || header & d0g::SEGMENT_DATA == 0 {
            return None;
        }
        let index = header & d0g::SEGMENT_INDEX;
        if index == 0 {
            self.message.clear();
            self.next_segment = 0;
        }
        if index != self.next_segment || index >= d0g::MAX_SEGMENTS {
            self.next_segment = u8::MAX; // lost one: wait for the next message
            return None;
        }
        let payload = &report[2..report.len().min(2 + d0g::SEGMENT_PAYLOAD)];
        self.message.extend_from_slice(payload);
        self.next_segment += 1;
        if header & d0g::SEGMENT_LAST == 0 {
            return None;
        }
        let message = std::mem::take(&mut self.message);
        self.original.apply(&message)?;
        Some(self.original.state())
    }
}

impl Original {
    /// Applies a reassembled message's chunks. `None` unless it's state.
    fn apply(&mut self, message: &[u8]) -> Option<()> {
        let (&first, &second) = (message.first()?, message.get(1)?);
        if first & 0x0F != d0g::STATE {
            return None;
        }
        let mask = u32::from(first & 0xF0) | u32::from(second) << 8;
        let mut at = 2;
        let mut take = move |bit: u32, len: usize| -> Option<&[u8]> {
            if mask & bit == 0 {
                return None;
            }
            let chunk = message.get(at..at + len);
            at += len;
            chunk
        };
        let i16_at = |b: &[u8], i: usize| i16::from_le_bytes([b[i], b[i + 1]]);
        if let Some(b) = take(0x0010, 3) {
            self.buttons = u32::from_le_bytes([b[0], b[1], b[2], 0]);
        }
        if let Some(b) = take(0x0020, 2) {
            (self.left_trigger, self.right_trigger) = (b[0], b[1]);
        }
        let _ = take(0x0040, 3);
        if let Some(b) = take(0x0080, 4) {
            self.stick = (i16_at(b, 0), i16_at(b, 2));
        }
        let _ = take(0x0100, 4); // left pad: only its quadrant clicks are used
        if let Some(b) = take(0x0200, 4) {
            self.right_pad = (i16_at(b, 0), i16_at(b, 2));
        }
        Some(())
    }

    fn state(&self) -> State {
        let pressed = |bit| self.buttons & bit != 0;
        let mut buttons = 0;
        for (from, to) in [
            (d0g::A, button::A),
            (d0g::B, button::B),
            (d0g::X, button::X),
            (d0g::Y, button::Y),
            (d0g::LB, button::LB),
            (d0g::RB, button::RB),
            (d0g::BACK, button::BACK),
            (d0g::START, button::START),
            (d0g::STEAM, button::GUIDE),
            (d0g::STICK_CLICK, button::LEFT_STICK),
            (d0g::RIGHT_CLICK, button::RIGHT_STICK),
            (d0g::PAD_UP, button::DPAD_UP),
            (d0g::PAD_DOWN, button::DPAD_DOWN),
            (d0g::PAD_LEFT, button::DPAD_LEFT),
            (d0g::PAD_RIGHT, button::DPAD_RIGHT),
        ] {
            if pressed(from) {
                buttons |= to;
            }
        }
        // A full press with no analog value still counts.
        let trigger = |value: u8, click| if pressed(click) { u8::MAX } else { value };
        let (right_x, right_y) = if pressed(d0g::RIGHT_TOUCH) {
            self.right_pad
        } else {
            (0, 0)
        };
        State {
            buttons,
            left_trigger: trigger(self.left_trigger, d0g::LT_CLICK),
            right_trigger: trigger(self.right_trigger, d0g::RT_CLICK),
            left_x: self.stick.0,
            left_y: self.stick.1,
            right_x,
            right_y,
        }
    }
}

/// A 2026 state report (0x45) as Xbox 360 state. Its sticks are up-positive,
/// as an Xbox 360 controller's are.
fn triton_state(report: &[u8]) -> Option<State> {
    if report.first() != Some(&triton::STATE) || report.len() < triton::STATE_LEN {
        return None;
    }
    let u32_at =
        |i: usize| u32::from_le_bytes([report[i], report[i + 1], report[i + 2], report[i + 3]]);
    let i16_at = |i: usize| i16::from_le_bytes([report[i], report[i + 1]]);
    let held = u32_at(2);
    let mut buttons = 0;
    for (from, to) in [
        (triton::A, button::A),
        (triton::B, button::B),
        (triton::X, button::X),
        (triton::Y, button::Y),
        (triton::LB, button::LB),
        (triton::RB, button::RB),
        (triton::VIEW, button::BACK),
        (triton::MENU, button::START),
        (triton::STEAM, button::GUIDE),
        (triton::L3, button::LEFT_STICK),
        (triton::R3, button::RIGHT_STICK),
        (triton::UP, button::DPAD_UP),
        (triton::DOWN, button::DPAD_DOWN),
        (triton::LEFT, button::DPAD_LEFT),
        (triton::RIGHT, button::DPAD_RIGHT),
    ] {
        if held & from != 0 {
            buttons |= to;
        }
    }
    let trigger = |i| (i16_at(i).max(0) >> 7) as u8;
    Some(State {
        buttons,
        left_trigger: trigger(6),
        right_trigger: trigger(8),
        left_x: i16_at(10),
        left_y: i16_at(12),
        right_x: i16_at(14),
        right_y: i16_at(16),
    })
}

// =============================================================================
// Helpers: output
// =============================================================================

impl Writer {
    /// Starts afresh for the controller connected again as `dev`: lizard
    /// mode off, then the host's rumble if it's on (never Identify's, which
    /// ended with the connection).
    fn restart(&mut self, dev: u8, outputs: Sender<Message>, identifying: bool, now: Instant) {
        self.dev = dev;
        self.outputs = outputs;
        self.queue.clear();
        self.last_write = None;
        if identifying {
            self.rumble = self.host_rumble;
        }
        self.next_rumble = (self.rumble != (0, 0)).then_some(now);
        self.lizard_off(now);
        self.pump(now);
    }

    /// Queues the writes that turn lizard mode off.
    fn lizard_off(&mut self, now: Instant) {
        match self.model {
            Model::Original => {
                self.command(&[d0g::CLEAR_DIGITAL_MAPPINGS]);
                self.command(&[d0g::LOAD_DEFAULT_SETTINGS, 0]);
                let mut settings = vec![d0g::SET_SETTINGS_VALUES, d0g::SETTINGS.len() as u8];
                settings.extend_from_slice(&d0g::SETTINGS);
                self.command(&settings);
            }
            Model::Triton => {
                self.command(&triton::LIZARD_OFF);
                self.next_lizard = Some(now + TRITON_LIZARD_REFRESH);
            }
        }
    }

    /// Queues a command (type, length, payload) as the model frames it.
    fn command(&mut self, command: &[u8]) {
        match self.model {
            Model::Original => {
                // 18-byte segments of report 0x03, 20 bytes each.
                let chunks: Vec<&[u8]> = command.chunks(d0g::SEGMENT_PAYLOAD).collect();
                for (i, chunk) in chunks.iter().enumerate() {
                    let mut header = d0g::SEGMENT_DATA | i as u8;
                    if i + 1 == chunks.len() {
                        header |= d0g::SEGMENT_LAST;
                    }
                    let mut report = vec![d0g::REPORT, header];
                    report.extend_from_slice(chunk);
                    report.resize(2 + d0g::SEGMENT_PAYLOAD, 0);
                    self.queue.push_back((FEATURE, Write::Command(report)));
                }
            }
            Model::Triton => {
                let mut report = vec![triton::COMMAND];
                report.extend_from_slice(command);
                report.resize(triton::COMMAND_LEN, 0);
                self.queue.push_back((FEATURE, Write::Command(report)));
            }
        }
    }

    /// The host's motor speeds. A change is sent at once.
    fn set_rumble(&mut self, strong: u8, weak: u8, now: Instant) {
        if (strong, weak) == self.rumble {
            return;
        }
        let stopping = (strong, weak) == (0, 0);
        self.rumble = (strong, weak);
        self.queue.retain(|(_, w)| !matches!(w, Write::Rumble(_)));
        if stopping {
            self.next_rumble = None;
            if self.model == Model::Triton {
                self.queue_rumble();
            }
        } else {
            self.next_rumble = Some(now);
        }
        self.pump(now);
    }

    fn queue_rumble(&mut self) {
        let (strong, weak) = self.rumble;
        match self.model {
            Model::Original => {
                for (pad, speed) in [(d0g::LEFT_PAD, strong), (d0g::RIGHT_PAD, weak)] {
                    if speed == 0 {
                        continue;
                    }
                    let on = d0g::BUZZ_MIN_ON_US
                        + (d0g::BUZZ_PERIOD_US / 2 - d0g::BUZZ_MIN_ON_US) * u32::from(speed) / 255;
                    let off = d0g::BUZZ_PERIOD_US - on;
                    let mut pulse = vec![d0g::HAPTIC_PULSE, 8, pad];
                    pulse.extend_from_slice(&(on as u16).to_le_bytes());
                    pulse.extend_from_slice(&(off as u16).to_le_bytes());
                    pulse.extend_from_slice(&d0g::BUZZ_CYCLES.to_le_bytes());
                    pulse.push(0); // gain, dB
                    for (_, write) in self.framed(&pulse) {
                        self.queue.push_back((FEATURE, Write::Rumble(write)));
                    }
                }
            }
            Model::Triton => {
                let mut report = vec![triton::RUMBLE, 0, 0, 0];
                report.extend_from_slice(&(u16::from(strong) * 257).to_le_bytes());
                report.push(0);
                report.extend_from_slice(&(u16::from(weak) * 257).to_le_bytes());
                report.push(0);
                self.queue.push_back((OUTPUT, Write::Rumble(report)));
            }
        }
    }

    /// A command's writes, without queuing them.
    fn framed(&mut self, command: &[u8]) -> Vec<(u8, Vec<u8>)> {
        let queued = self.queue.len();
        self.command(command);
        self.queue
            .drain(queued..)
            .map(|(kind, write)| match write {
                Write::Command(bytes) | Write::Rumble(bytes) => (kind, bytes),
            })
            .collect()
    }

    /// Sends the next write if it's time, and queues what is due.
    fn pump(&mut self, now: Instant) {
        if self.next_lizard.is_some_and(|at| at <= now) {
            self.lizard_off(now);
        }
        if self.next_rumble.is_some_and(|at| at <= now) {
            self.queue.retain(|(_, w)| !matches!(w, Write::Rumble(_)));
            self.queue_rumble();
            let refresh = match self.model {
                Model::Original => D0G_RUMBLE_REFRESH,
                Model::Triton => TRITON_RUMBLE_REFRESH,
            };
            self.next_rumble = Some(now + refresh);
        }
        while !self.queue.is_empty()
            && self
                .last_write
                .is_none_or(|at| now.duration_since(at) >= WRITE_GAP)
        {
            let Some((report_type, write)) = self.queue.pop_front() else {
                break;
            };
            let (Write::Command(report) | Write::Rumble(report)) = write;
            let _ = self.outputs.send(Message::OutputReport {
                dev: self.dev,
                report_type,
                report,
            });
            self.last_write = Some(now);
        }
    }

    fn wake_at(&self) -> Option<Instant> {
        let next_write = (!self.queue.is_empty()).then(|| {
            self.last_write
                .map_or_else(Instant::now, |at| at + WRITE_GAP)
        });
        [next_write, self.next_rumble, self.next_lizard]
            .into_iter()
            .flatten()
            .min()
    }
}

impl DeviceHandler for Handler {
    fn interrupt_out(&mut self, _endpoint: u8, data: &[u8]) {
        if let Some(Output::Rumble { strong, weak }) = xbox360::parse_output(data) {
            let tuning = self.tuning.get();
            let speeds = (tuning.motor(strong), tuning.motor(weak));
            let mut writer = lock(&self.writer);
            writer.host_rumble = speeds;
            writer.set_rumble(speeds.0, speeds.1, Instant::now());
        }
    }

    fn detached(&mut self) {
        let mut writer = lock(&self.writer);
        writer.host_rumble = (0, 0);
        writer.set_rumble(0, 0, Instant::now());
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::mpsc;

    use super::*;
    use crate::tunnel::message::Transport;

    fn steam(product_id: u16) -> DevConnected {
        DevConnected {
            dev: 6,
            transport: Transport::Le,
            address_type: 1,
            address: [0xC0, 0x11, 0x22, 0x33, 0x44, 0x55],
            id_source: IdSource::UsbIf,
            vendor_id: VALVE_VENDOR_ID,
            product_id,
            version: 0x0001,
            name: "SteamController".to_owned(),
            descriptor: vec![0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0xC0],
        }
    }

    fn writes(rx: &mpsc::Receiver<Message>) -> Vec<(u8, Vec<u8>)> {
        rx.try_iter()
            .map(|m| match m {
                Message::OutputReport {
                    dev: 6,
                    report_type,
                    report,
                } => (report_type, report),
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    fn built(product_id: u16) -> (Converter, Handler, mpsc::Receiver<Message>) {
        let (tx, rx) = mpsc::channel();
        let dev = steam(product_id);
        let (_device, converter) =
            build(&dev, model(&dev).unwrap(), tx, TuningCell::default()).unwrap();
        let handler = Handler {
            writer: converter.writer.clone(),
            tuning: TuningCell::default(),
        };
        (converter, handler, rx)
    }

    /// Plays the writer forward until nothing is queued.
    fn drain(converter: &mut Converter, rx: &mpsc::Receiver<Message>) -> Vec<(u8, Vec<u8>)> {
        let mut all = writes(rx);
        let mut now = Instant::now();
        for _ in 0..10 {
            now += WRITE_GAP;
            converter.tick(now);
            all.extend(writes(rx));
        }
        all
    }

    /// A 2015 state message, split into segments.
    fn segments(message: &[u8]) -> Vec<Vec<u8>> {
        let chunks: Vec<&[u8]> = message.chunks(18).collect();
        chunks
            .iter()
            .enumerate()
            .map(|(i, chunk)| {
                let last = if i + 1 == chunks.len() { 0x40 } else { 0 };
                let mut report = vec![0x03, 0x80 | last | i as u8];
                report.extend_from_slice(chunk);
                report.resize(20, 0);
                report
            })
            .collect()
    }

    #[test]
    fn models_come_from_ids() {
        assert_eq!(model(&steam(0x1106)), Some(Model::Original));
        assert_eq!(model(&steam(0x1303)), Some(Model::Triton));
        assert_eq!(model(&steam(0x1102)), None);
        let mut unknown = steam(0x1106);
        unknown.id_source = IdSource::Unknown;
        assert_eq!(model(&unknown), None);
    }

    #[test]
    fn original_lizard_mode_is_turned_off_with_spaced_writes() {
        let (mut converter, _handler, rx) = built(0x1106);
        let first = writes(&rx);
        assert_eq!(first.len(), 1); // the rest wait for the gap
        let all = [first, drain(&mut converter, &rx)].concat();
        assert_eq!(all.len(), 3);
        assert!(all.iter().all(|(t, r)| *t == FEATURE && r.len() == 20));
        assert_eq!(&all[0].1[..4], &[0x03, 0xC0, 0x81, 0x00]);
        assert_eq!(&all[1].1[..4], &[0x03, 0xC0, 0x8E, 0x00]);
        assert_eq!(
            &all[2].1[..16],
            &[0x03, 0xC0, 0x87, 0x0C, 49, 2, 0, 7, 7, 0, 8, 7, 0, 24, 0, 0]
        );
    }

    #[test]
    fn original_state_is_reassembled_and_mapped() {
        let (mut converter, _handler, _rx) = built(0x1106);
        // Buttons A, Steam, right pad touched + clicked, LT full press;
        // triggers; stick; left pad; right pad: two segments.
        let buttons = d0g::A | d0g::STEAM | d0g::RIGHT_TOUCH | d0g::RIGHT_CLICK | d0g::LT_CLICK;
        let mut message = vec![0x04 | 0xB0, 0x03]; // chunks 0x10 0x20 0x80 0x100 0x200
        message.extend_from_slice(&buttons.to_le_bytes()[..3]);
        message.extend_from_slice(&[10, 200]);
        message.extend_from_slice(&[0x00, 0x10, 0x00, 0xF0]); // stick 4096, -4096
        message.extend_from_slice(&[9, 9, 9, 9]); // left pad
        message.extend_from_slice(&[0x34, 0x12, 0x00, 0x80]); // right pad
        let parts = segments(&message);
        assert_eq!(parts.len(), 2);
        assert!(converter.input(&parts[0]).is_none());
        let (endpoint, report) = converter.input(&parts[1]).unwrap();
        assert_eq!(endpoint, xbox360::IN_ENDPOINT);
        let buttons = u16::from_le_bytes([report[2], report[3]]);
        assert_eq!(buttons, button::A | button::GUIDE | button::RIGHT_STICK);
        assert_eq!((report[4], report[5]), (255, 200));
        assert_eq!(
            &report[6..14],
            &[0x00, 0x10, 0x00, 0xF0, 0x34, 0x12, 0x00, 0x80]
        );

        // A message with only buttons keeps the rest; without the right
        // pad touched, the right stick centres.
        let mut message = vec![0x14, 0x00];
        message.extend_from_slice(&d0g::PAD_UP.to_le_bytes()[..3]);
        let (_, report) = converter.input(&segments(&message)[0]).unwrap();
        assert_eq!(u16::from_le_bytes([report[2], report[3]]), button::DPAD_UP);
        assert_eq!((report[4], report[5]), (10, 200));
        assert_eq!(&report[6..14], &[0x00, 0x10, 0x00, 0xF0, 0, 0, 0, 0]);
    }

    #[test]
    fn original_lost_segment_drops_the_message() {
        let (mut converter, _handler, _rx) = built(0x1106);
        let mut message = vec![0x04 | 0xB0, 0x03];
        message.resize(26, 0);
        let parts = segments(&message);
        assert!(converter.input(&[0x03, 0xC1, 0, 0]).is_none()); // index 1 first
        assert!(converter.input(&parts[1]).is_none());
        assert!(converter.input(&parts[0]).is_none());
        assert!(converter.input(&parts[1]).is_some());
        assert!(converter.input(&[0x03, 0x00, 0x05]).is_none()); // not data
    }

    #[test]
    fn original_rumble_buzzes_each_pad_and_refreshes() {
        let (mut converter, mut handler, rx) = built(0x1106);
        drain(&mut converter, &rx);
        handler.interrupt_out(2, &[0x00, 0x08, 0x00, 255, 0, 0, 0, 0]);
        let pulses = drain(&mut converter, &rx);
        let left: Vec<_> = pulses.iter().filter(|(_, r)| r[2] == 0x8F).collect();
        assert!(!left.is_empty());
        let first = &left[0].1;
        assert_eq!(&first[2..5], &[0x8F, 8, d0g::LEFT_PAD]);
        let on = u16::from_le_bytes([first[5], first[6]]);
        assert_eq!(on, 5000);
        assert!(pulses
            .iter()
            .all(|(_, r)| r[4] != d0g::RIGHT_PAD || r[2] != 0x8F));
        handler.interrupt_out(2, &[0x00, 0x08, 0x00, 0, 0, 0, 0, 0]);
        assert!(drain(&mut converter, &rx).is_empty());
        assert_eq!(converter.wake_at(), None);
    }

    #[test]
    fn triton_state_and_lizard_refresh() {
        let (mut converter, _handler, rx) = built(0x1303);
        let lizard = writes(&rx);
        assert_eq!(lizard.len(), 1);
        assert_eq!(lizard[0].0, FEATURE);
        assert_eq!(lizard[0].1.len(), 65);
        assert_eq!(&lizard[0].1[..9], &[0x01, 0x87, 0x06, 9, 0, 0, 71, 0, 0]);
        let refresh = converter.wake_at().unwrap();
        converter.tick(refresh);
        assert_eq!(writes(&rx).len(), 1);

        let mut report = vec![0u8; 46];
        report[0] = 0x45;
        let held = triton::A | triton::MENU | triton::STEAM | triton::UP | triton::LB;
        report[2..6].copy_from_slice(&held.to_le_bytes());
        report[6..8].copy_from_slice(&32767i16.to_le_bytes());
        report[10..12].copy_from_slice(&1000i16.to_le_bytes());
        report[12..14].copy_from_slice(&2000i16.to_le_bytes()); // left stick up
        report[16..18].copy_from_slice(&i16::MIN.to_le_bytes()); // right stick down
        let (_, usb) = converter.input(&report).unwrap();
        let buttons = u16::from_le_bytes([usb[2], usb[3]]);
        assert_eq!(
            buttons,
            button::A | button::START | button::GUIDE | button::DPAD_UP | button::LB
        );
        assert_eq!((usb[4], usb[5]), (255, 0));
        assert_eq!(i16::from_le_bytes([usb[6], usb[7]]), 1000);
        assert_eq!(i16::from_le_bytes([usb[8], usb[9]]), 2000);
        assert_eq!(i16::from_le_bytes([usb[12], usb[13]]), i16::MIN);
        assert!(converter.input(&[0x43, 1, 2]).is_none());
    }

    #[test]
    fn triton_rumble_refreshes_until_stopped() {
        let (mut converter, mut handler, rx) = built(0x1303);
        writes(&rx);
        let start = Instant::now() + WRITE_GAP;
        lock(&converter.writer).set_rumble(255, 128, start);
        let sent = writes(&rx);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, OUTPUT);
        assert_eq!(sent[0].1, vec![0x80, 0, 0, 0, 0xFF, 0xFF, 0, 0x80, 0x80, 0]);
        converter.tick(start + TRITON_RUMBLE_REFRESH);
        assert_eq!(writes(&rx).len(), 1);
        handler.interrupt_out(2, &[0x00, 0x08, 0x00, 0, 0, 0, 0, 0]);
        let stop = drain(&mut converter, &rx);
        assert_eq!(stop.len(), 1);
        assert_eq!(&stop[0].1[4..], &[0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn the_hosts_rumble_goes_on_after_identify() {
        let (mut converter, mut handler, rx) = built(0x1303);
        handler.interrupt_out(2, &[0x00, 0x08, 0x00, 255, 128, 0, 0, 0]);
        drain(&mut converter, &rx);
        let hosts = lock(&converter.writer).rumble;
        assert_ne!(hosts, (0, 0));
        converter.identify(true);
        assert_ne!(lock(&converter.writer).rumble, hosts);
        converter.identify(false);
        assert_eq!(lock(&converter.writer).rumble, hosts);
    }

    #[test]
    fn the_hosts_rumble_ends_with_the_host() {
        let (mut converter, mut handler, rx) = built(0x1303);
        let on = [0x00, 0x08, 0x00, 255, 128, 0, 0, 0];
        handler.interrupt_out(2, &on);
        assert!(lock(&converter.writer).next_rumble.is_some());
        handler.detached();
        assert!(lock(&converter.writer).next_rumble.is_none());
        let sent = drain(&mut converter, &rx);
        assert_eq!(&sent.last().unwrap().1[4..], &[0, 0, 0, 0, 0, 0]);
        // The next host's counts.
        handler.interrupt_out(2, &on);
        assert!(lock(&converter.writer).next_rumble.is_some());
    }

    #[test]
    fn rumble_strength_scales_the_motors_and_identify_ignores_it() {
        use crate::profile::tuning::Tuning;
        let (mut converter, mut handler, rx) = built(0x1303);
        writes(&rx);
        handler.tuning.set(Tuning {
            rumble: 50,
            ..Tuning::default()
        });
        handler.interrupt_out(2, &[0x00, 0x08, 0x00, 255, 128, 0, 0, 0]);
        let sent = drain(&mut converter, &rx);
        assert_eq!(sent[0].1, vec![0x80, 0, 0, 0, 0x80, 0x80, 0, 0x40, 0x40, 0]);
        let (mut converter, _handler, rx) = built(0x1303);
        writes(&rx);
        converter.identify(true);
        let sent = drain(&mut converter, &rx);
        assert_eq!(sent[0].1, vec![0x80, 0, 0, 0, 0xC8, 0xC8, 0, 0xC8, 0xC8, 0]);
        converter.identify(false);
        converter.tick(Instant::now() + Duration::from_secs(1));
        let sent = writes(&rx);
        assert_eq!(&sent[0].1[4..], &[0, 0, 0, 0, 0, 0]);
    }
}
