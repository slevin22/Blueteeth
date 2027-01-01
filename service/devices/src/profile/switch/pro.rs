//! The virtual wired Pro Controller (research §3), fed by a Pro Controller
//! or a Joy-Con pair.
//!
//! - **USB-only commands** (output 0x80) are answered here: status with the
//!   controller type and address, the handshakes, and "stream input", after
//!   which full 0x30 reports go to the host as a wired Pro sends them.
//! - **Subcommands** (output 0x01) are answered here when the answer is
//!   known (device info, input mode, flash read at connect), so the host
//!   gets its reply well inside SDL's 100 ms. Lights, IMU sensitivity and
//!   vibration settings are acknowledged here and sent on. Turning motion
//!   on or off is only acknowledged: it stays on, since Steam and browsers
//!   turn it off for everyone when they don't use it themselves. Reads the service can't
//!   answer (other flash, battery voltage) go to the controller and its
//!   reply is relayed. Anything that could change the controller for good
//!   (pairing, flash writes, MCU updates) is never sent on.
//! - **Rumble** (output 0x10, and in 0x01) goes to the controller, spaced.
//! - **A Joy-Con pair** is merged: buttons, sticks and calibration from
//!   each side, motion and its calibration from the left (whose axes are
//!   the Pro Controller's), rumble split by actuator, identity from the
//!   right. SL and SR are dropped.
//! - **A single Joy-Con, sideways** (the owner's `joycon = "single"`, gui-plan
//!   §4.5) is its own Pro Controller: the stick turns 90° and becomes the left
//!   stick, the four buttons turn with it, SL and SR become L and R, the far
//!   shoulder buttons become ZL and ZR, either menu button is Plus. The stick
//!   is scaled with the Joy-Con's own calibration and the host is given an
//!   ideal stick's, since the rotated axes no longer match the stored ones.
//! - **As an Xbox 360 controller** (the owner's `presentation = "xbox360"`):
//!   the same controllers, merged the same way, are read as Xbox 360
//!   controls instead ([`x360`]); the host's rumble becomes HD rumble.

// =============================================================================
// Imports
// =============================================================================

use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use log::debug;

use super::link::{spi_args, Event, Purpose, FULL_LEN, SPI_MAX};
use super::{ack, pack, report, sub, unpack, Backend, Role, NINTENDO_VENDOR_ID, PRO_CONTROLLER};
use crate::console::ConsoleOutput;
use crate::descriptors::{hid_device, DescriptorError, HidDeviceSpec};
use crate::device::{DeviceHandler, ReportType, VirtualDevice};
use crate::passthrough;
use crate::profile::motion_step;
use crate::profile::remap;
use crate::profile::tuning::{self, Tuning, TuningCell};
use crate::sync::lock;
use crate::tunnel::message::{DevConnected, PadMotion};
use crate::xbox360;

mod x360;

/// Identify's rumble, for each actuator: both bands at the identify speed.
fn identify_rumble() -> [u8; 4] {
    super::rumble::frame(
        crate::profile::IDENTIFY_SPEED,
        crate::profile::IDENTIFY_SPEED,
    )
}
pub use x360::xbox_device;

// =============================================================================
// Constants
// =============================================================================

/// Endpoint 1 both ways, as on the real controller.
pub const IN_ENDPOINT: u8 = 1;
const OUT_ENDPOINT: u8 = 1;
const INTERVAL_MS: u8 = 8;
const BCD_DEVICE: u16 = 0x0200;
/// USB reports, report ID included.
const USB_LEN: usize = 64;
/// Device type in the status and device info replies.
const TYPE_PRO: u8 = 0x03;
/// A centred stick: X and Y both 0x800, packed.
const CENTRED: [u8; 3] = [0x00, 0x08, 0x80];
/// Report byte 2: battery full, wired Pro Controller, powered.
const DEFAULT_POWER: u8 = 0x81;
/// Reply data for a subcommand the controller doesn't support.
const UNSUPPORTED: [u8; 1] = [0x03];

/// Byte 4 of the state: which Joy-Con each shared button comes from.
const LEFT_SHARED: u8 = 0x01 | 0x08 | 0x20; // Minus, left stick, Capture
const RIGHT_SHARED: u8 = 0x02 | 0x04 | 0x10; // Plus, right stick, Home
/// SR and SL in bytes 3 and 5.
const SIDE_BUTTONS: u8 = 0x30;

/// Blueteeth's Pro Controller report descriptor. Report 0x30 is described as
/// it is laid out (24 buttons, four 12-bit stick axes, then vendor bytes),
/// so even plain DirectInput reads the buttons and sticks; 0x21, 0x81 and
/// the outputs are vendor data, 63 bytes each, as on the real controller.
#[rustfmt::skip]
const REPORT_DESCRIPTOR: &[u8] = &[
    0x05, 0x01,             // Usage Page (Generic Desktop)
    0x09, 0x04,             // Usage (Joystick)
    0xA1, 0x01,             // Collection (Application)
    0x85, 0x30,             //   Report ID 0x30: full state
    0x06, 0x00, 0xFF, 0x09, 0x01, // Vendor: timer, power
    0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x02,
    0x81, 0x02,
    0x05, 0x09, 0x19, 0x01, 0x29, 0x18, // Buttons 1-24
    0x25, 0x01, 0x75, 0x01, 0x95, 0x18,
    0x81, 0x02,
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x33, 0x09, 0x34, // X Y Rx Ry
    0x26, 0xFF, 0x0F, 0x75, 0x0C, 0x95, 0x04,
    0x81, 0x02,
    0x06, 0x00, 0xFF, 0x09, 0x02, // Vendor: vibrator byte, motion, rest
    0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x34,
    0x81, 0x02,
    0x85, 0x21, 0x09, 0x03, 0x95, 0x3F, 0x81, 0x02, // Input 0x21: subcommand reply
    0x85, 0x81, 0x09, 0x04, 0x95, 0x3F, 0x81, 0x02, // Input 0x81: USB command reply
    0x85, 0x01, 0x09, 0x05, 0x95, 0x3F, 0x91, 0x02, // Output 0x01: rumble, subcommand
    0x85, 0x10, 0x09, 0x06, 0x95, 0x3F, 0x91, 0x02, // Output 0x10: rumble
    0x85, 0x80, 0x09, 0x07, 0x95, 0x3F, 0x91, 0x02, // Output 0x80: USB command
    0x85, 0x82, 0x09, 0x08, 0x95, 0x3F, 0x91, 0x02, // Output 0x82
    0xC0,                   // End Collection
];

// =============================================================================
// Types
// =============================================================================

/// One Bluetooth controller in the presented one.
#[derive(Debug)]
struct Half {
    role: Role,
    /// Which joining this is ([`Pad::join`]), so a half replaced by another
    /// (the same Joy-Con through another node, or a chosen partner taking
    /// its place) can't leave or drive in the newcomer's name.
    token: u64,
    address: [u8; 6],
    link: Backend,
    /// When the Xbox 360 rumble was last given to it.
    rumble_at: Option<Instant>,
    /// Its left and right stick calibrations, once worked out from its
    /// flash. They are good for as long as `cal_revision` is the flash's.
    cal: Cell<[Option<StickCal>; 2]>,
    /// The [`Backend::spi_revision`] that `cal` was worked out at.
    cal_revision: Cell<u64>,
    /// How many times a calibration was worked out from the flash.
    #[cfg(test)]
    cal_reads: Cell<u32>,
}

/// The presented Pro Controller's state, shared by its converters and its
/// virtual device.
#[derive(Debug)]
pub struct Pad {
    /// Made from Joy-Con, not a Pro Controller.
    pair: bool,
    /// One Joy-Con held sideways, presented on its own.
    single: bool,
    halves: Vec<Half>,
    /// The token the next half to join gets.
    next_token: u64,
    /// The host asked for input (USB command 0x80 0x04).
    streaming: bool,
    timer: u8,
    /// Replies made here, for the host.
    local: VecDeque<Vec<u8>>,
    /// Presented as an Xbox 360 controller, not a Pro Controller.
    xbox360: bool,
    /// The host's Xbox 360 rumble as one actuator's HD rumble frame.
    xbox_rumble: [u8; 4],
    /// Dead zone, rumble strength and buttons (a pair's right half's, once
    /// it is there).
    tuning: TuningCell,
    /// Identify is rumbling the controllers.
    identifying: bool,
    /// The player lights last set.
    lights: Option<u8>,
}

/// The virtual device's host side.
struct Handler {
    pad: Arc<Mutex<Pad>>,
}

// =============================================================================
// Public API
// =============================================================================

/// The virtual wired Pro Controller, driven by `pad`.
///
/// # Errors
/// [`DescriptorError`] only if the built-in descriptors are inconsistent.
pub fn device(dev: &DevConnected, pad: Arc<Mutex<Pad>>) -> Result<VirtualDevice, DescriptorError> {
    let descriptors = hid_device(HidDeviceSpec {
        vendor_id: NINTENDO_VENDOR_ID,
        product_id: PRO_CONTROLLER,
        bcd_device: BCD_DEVICE,
        max_power_ma: 500,
        in_endpoint: IN_ENDPOINT,
        out_endpoint: OUT_ENDPOINT,
        interval_ms: INTERVAL_MS,
        strings: [
            "Blueteeth".into(),
            "Pro Controller".into(),
            passthrough::serial(dev),
        ],
        report_descriptor: REPORT_DESCRIPTOR,
    })?;
    Ok(VirtualDevice::new(descriptors, Box::new(Handler { pad })))
}

impl Pad {
    /// An empty presented controller; `pair` if it's made from Joy-Con.
    pub fn new(pair: bool) -> Self {
        Self {
            pair,
            single: false,
            halves: Vec::new(),
            next_token: 0,
            streaming: false,
            timer: 0,
            local: VecDeque::new(),
            xbox360: false,
            xbox_rumble: x360::RUMBLE_OFF,
            tuning: TuningCell::default(),
            identifying: false,
            lights: None,
        }
    }

    /// The same controller, tuned by `tuning`.
    #[must_use]
    pub fn with_tuning(self, tuning: TuningCell) -> Self {
        Self { tuning, ..self }
    }

    /// Goes by `tuning` from now on.
    pub fn set_tuning(&mut self, tuning: TuningCell) {
        self.tuning = tuning;
    }

    /// Its dead zone and rumble strength now.
    pub fn tuning(&self) -> Tuning {
        self.tuning.get()
    }

    /// The cell it's in.
    pub fn tuning_cell(&self) -> TuningCell {
        self.tuning.clone()
    }

    /// The same controller, presented as an Xbox 360 controller.
    pub fn into_xbox360(self) -> Self {
        Self {
            xbox360: true,
            ..self
        }
    }

    /// Whether it's presented as an Xbox 360 controller.
    pub fn is_xbox360(&self) -> bool {
        self.xbox360
    }

    /// An empty presented controller for one Joy-Con held sideways.
    pub fn new_single() -> Self {
        Self {
            single: true,
            ..Self::new(false)
        }
    }

    /// Whether a controller with `role` can join.
    pub fn has_room(&self, role: Role) -> bool {
        if self.pair {
            role != Role::Whole && self.half(role).is_none()
        } else {
            self.halves.is_empty()
        }
    }

    /// Adds a controller and starts its init. A controller already in the
    /// same role is replaced (it's the same Joy-Con back through another
    /// node, or a half whose place a chosen partner takes). Returns the
    /// token that [`Self::leave`] and [`Self::holds`] take.
    pub fn join(&mut self, role: Role, address: [u8; 6], mut link: Backend, now: Instant) -> u64 {
        // The Xbox 360 host gives its number once, and nothing here does.
        if let Some(lights) = self.lights.filter(|_| self.xbox360) {
            link.request_latest(sub::PLAYER_LIGHTS, &[lights]);
        }
        link.pump(now);
        self.halves.retain(|h| h.role != role);
        let token = self.next_token;
        self.next_token = self.next_token.wrapping_add(1);
        self.halves.push(Half {
            role,
            token,
            address,
            link,
            rumble_at: None,
            cal: Cell::new([None; 2]),
            cal_revision: Cell::new(0),
            #[cfg(test)]
            cal_reads: Cell::new(0),
        });
        token
    }

    /// Removes the controller that joined with `token`, if it's still in.
    pub fn leave(&mut self, token: u64) {
        self.halves.retain(|h| h.token != token);
        // The one Identify was for may be the one that left, and nothing
        // else would stop the other.
        if self.identifying && !self.halves.is_empty() {
            let now = Instant::now();
            self.identify(false, now);
            if let Some(lights) = self.lights {
                self.show_player(lights, now);
            }
        }
    }

    /// The virtual device goes, but its controllers stay: they stop
    /// rumbling, as its host can't tell them any more.
    pub fn stop_rumble(&mut self) {
        self.xbox_rumble = x360::RUMBLE_OFF;
        self.identify(false, Instant::now());
    }

    /// Whether the controller that joined with `token` is still in.
    pub fn holds(&self, token: u64) -> bool {
        self.halves.iter().any(|h| h.token == token)
    }

    /// The `role` controller's battery charge in percent, if known.
    pub fn battery(&self, role: Role) -> Option<u8> {
        self.half(role)?.link.battery()
    }

    /// Whether no controller is left.
    pub fn is_empty(&self) -> bool {
        self.halves.is_empty()
    }

    /// The report the host gets with no controller in it (sticks centred,
    /// nothing pressed), if it has started streaming: sent while the
    /// controller is away for a moment, so nothing stays held.
    pub fn neutral_report(&mut self) -> Option<Vec<u8>> {
        if self.xbox360 {
            return Some(xbox360::State::default().report().to_vec());
        }
        self.streaming.then(|| self.full_report())
    }

    /// The USB report for an input report from the `role` controller.
    pub fn input(&mut self, role: Role, bt: &[u8], now: Instant) -> Option<Vec<u8>> {
        let event = self.half_mut(role)?.link.input(bt, now);
        match event {
            Event::Full if self.xbox360 => Some(self.xbox_state().report().to_vec()),
            // The Xbox 360 host sends no subcommands, so has none to relay.
            Event::Relay(_) if self.xbox360 => None,
            Event::Full if self.streaming => Some(self.full_report()),
            Event::Relay(reply) => Some(self.with_state(reply)),
            Event::Full | Event::Nothing => None,
        }
    }

    /// Sends what is due to the `role` controller.
    pub fn pump(&mut self, role: Role, now: Instant) {
        let rumble = self.refreshed_rumble();
        if let Some(half) = self.half_mut(role) {
            x360::refresh_rumble(half, rumble, now);
            half.link.pump(now);
        }
    }

    /// When [`Self::pump`] next has something to do for `role`.
    pub fn wake_at(&self, role: Role) -> Option<Instant> {
        let half = self.half(role)?;
        let refresh = x360::rumble_refresh_at(half, self.refreshed_rumble());
        match (half.link.wake_at(), refresh) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// An output report from the host.
    pub fn host_output(&mut self, usb: &[u8], now: Instant) {
        match usb.first() {
            Some(&report::USB_COMMAND) => debug!("host: USB command {:02x?}", usb.get(1)),
            Some(&report::RUMBLE_AND_SUB) => debug!("host: subcommand {:02x?}", usb.get(10..14)),
            _ => {}
        }
        match usb.first() {
            Some(&report::USB_COMMAND) => self.usb_command(usb.get(1).copied().unwrap_or(0)),
            Some(&report::RUMBLE) if usb.len() >= 10 => self.set_rumble(&usb[2..10], true),
            Some(&report::RUMBLE_AND_SUB) if usb.len() >= 11 => {
                self.set_rumble(&usb[2..10], false);
                self.subcommand(usb[10], &usb[11..]);
            }
            _ => {}
        }
        for half in &mut self.halves {
            half.link.pump(now);
        }
    }

    /// What a game console asks of it. The console gives its rumble again and
    /// again while it lasts.
    fn console_output(&mut self, output: ConsoleOutput, now: Instant) {
        match output {
            ConsoleOutput::Rumble(rumble) => self.set_rumble(&rumble, true),
            ConsoleOutput::Lights(lights, _) => {
                self.lights = Some(lights & 0x0F);
                for half in &mut self.halves {
                    half.link.request_latest(sub::PLAYER_LIGHTS, &[lights]); // flashing too
                }
            }
        }
        for half in &mut self.halves {
            half.link.pump(now);
        }
    }

    /// Identify: rumbles every controller in it (`on`), given again while it
    /// lasts as the Xbox 360 host's rumble is, or stops it; as a Pro
    /// Controller also lights all four player lights (the caller shows the
    /// player number again afterwards). At a fixed strength.
    pub fn identify(&mut self, on: bool, now: Instant) {
        self.identifying = on;
        let frame = if on {
            identify_rumble()
        } else {
            x360::RUMBLE_OFF
        };
        let lights = on && !self.xbox360;
        for half in &mut self.halves {
            let mut both = [0u8; 8];
            both[..4].copy_from_slice(&frame);
            both[4..].copy_from_slice(&frame);
            half.link.set_rumble(both, true);
            half.rumble_at = Some(now);
            if lights {
                half.link.request_latest(sub::PLAYER_LIGHTS, &[0x0F]);
            }
            half.link.pump(now);
        }
    }

    /// Identify is over without a stop to send: its controller has gone.
    pub fn end_identify(&mut self) {
        self.identifying = false;
    }

    /// The presented controls as an Xbox 360 controller's, with the dead
    /// zone, every button as itself: what idle is told from.
    pub fn controls(&self) -> xbox360::State {
        let mut state = self.xbox_state();
        tuning::deadzone_state(&mut state, self.tuning().deadzone);
        state
    }

    /// Sets the player lights to `lights` (bits 0-3 on), as the host's
    /// player lights subcommand would: on both halves of a pair, or one that
    /// joins would show another number than the host left on the first. The
    /// host's own lights, sent later, win.
    pub fn show_player(&mut self, lights: u8, now: Instant) {
        self.lights = Some(lights & 0x0F);
        for half in &mut self.halves {
            half.link
                .request_latest(sub::PLAYER_LIGHTS, &[lights & 0x0F]);
            half.link.pump(now);
        }
    }

    /// How the controller moves, for a console: in a Pro Controller's axes,
    /// by its own calibration. Of a pair it's the right half's, the hand
    /// games aim with, or the left's while that's all there is.
    pub fn pad_motion(&self) -> Option<PadMotion> {
        let half = self.primary()?;
        let motion = half.moves()?;
        let turned = |[x, y, z]: [i16; 3]| match half.role {
            // Held sideways, its rail is the top.
            Role::Left if self.single => [y.saturating_neg(), x, z],
            Role::Right if self.single => [y, x.saturating_neg(), z],
            _ => [x, y, z],
        };
        Some(PadMotion {
            accel: turned(motion.accel),
            gyro: turned(motion.gyro),
        })
    }

    /// The right Joy-Con's latest report, where the host gets the left's
    /// motion instead: its motion turned to the left's axes.
    pub fn right_motion(&self) -> Option<[u8; FULL_LEN]> {
        if self.xbox360 || !self.pair {
            return None;
        }
        self.half(Role::Left)?;
        let right = self.half(Role::Right)?;
        let mut full = right.link.full()?;
        if matches!(right.link, Backend::One(_)) {
            // Its y and z point the other way (SDL turns them too).
            for at in (13..FULL_LEN).step_by(6).flat_map(|at| [at + 2, at + 4]) {
                let value = i16::from_le_bytes([full[at], full[at + 1]]).saturating_neg();
                full[at..at + 2].copy_from_slice(&value.to_le_bytes());
            }
        }
        Some(full)
    }
}

// =============================================================================
// Helpers: motion
// =============================================================================

/// Motion calibration in flash, the factory's and after its two magic bytes
/// the user's: the accelerometer's zero and coefficient, then the
/// gyroscope's, X, Y, Z each (research §2.5).
const MOTION_FACTORY: u32 = 0x6020;
const MOTION_USER: u32 = 0x8026;
const MOTION_USER_MAGIC: [u8; 2] = [0xB2, 0xA1];
/// What an ideal controller's coefficients are, as the node tells consoles.
const MOTION_IDEAL: [f32; 2] = [16384.0, 13371.0];

impl Half {
    /// The zero and the factor to an ideal controller's steps, per axis of
    /// the accelerometer, then of the gyroscope. Its zero isn't taken off
    /// the accelerometer: it's for a controller lying on its sticks.
    fn motion_scales(&self) -> [(f32, f32); 6] {
        let user = self
            .link
            .spi(MOTION_USER, 26)
            .filter(|user| user[..2] == MOTION_USER_MAGIC)
            .map(|user| user[2..].to_vec());
        let flash = user.or_else(|| self.link.spi(MOTION_FACTORY, 24));
        std::array::from_fn(|axis| {
            let (sensor, axis) = (axis / 3, axis % 3);
            let ideal = MOTION_IDEAL[sensor];
            let word = |group: usize| {
                let at = 2 * (3 * group + axis);
                flash
                    .as_ref()
                    .map(|f| f32::from(i16::from_le_bytes([f[at], f[at + 1]])))
            };
            let (zero, full) = word(2 * sensor)
                .zip(word(2 * sensor + 1))
                .unwrap_or((0.0, ideal));
            let factor = ideal / (full - zero);
            // Far from any real one (erased flash too): not a calibration.
            if !(0.5..=2.0).contains(&factor) {
                return (0.0, 1.0);
            }
            (if sensor == 0 { 0.0 } else { zero }, factor)
        })
    }

    /// How it moves by its latest report, in a Pro Controller's axes; `None`
    /// without motion in it. The report's three samples are taken as one.
    fn moves(&self) -> Option<PadMotion> {
        let full = self.link.full()?;
        let samples = &full[13..FULL_LEN];
        if samples.iter().all(|b| *b == 0) {
            return None;
        }
        // A Switch 1 right Joy-Con's y and z point the other way.
        let turned = self.role == Role::Right && matches!(self.link, Backend::One(_));
        let scales = self.motion_scales();
        let mut values = [0i16; 6];
        for (i, value) in values.iter_mut().enumerate() {
            let sum: f32 = samples
                .chunks_exact(12)
                .map(|s| f32::from(i16::from_le_bytes([s[2 * i], s[2 * i + 1]])))
                .sum();
            let (zero, factor) = scales[i];
            let way = if turned && i % 3 != 0 { -1.0 } else { 1.0 };
            *value = motion_step((sum / 3.0 - zero) * factor * way);
        }
        let [ax, ay, az, gx, gy, gz] = values;
        Some(PadMotion {
            accel: [ax, ay, az],
            gyro: [gx, gy, gz],
        })
    }
}

// =============================================================================
// Helpers: host commands
// =============================================================================

impl Pad {
    fn half(&self, role: Role) -> Option<&Half> {
        self.halves.iter().find(|h| h.role == role)
    }

    fn half_mut(&mut self, role: Role) -> Option<&mut Half> {
        self.halves.iter_mut().find(|h| h.role == role)
    }

    /// The controller that speaks for the whole: the Pro Controller, or the
    /// right Joy-Con if there is one.
    fn primary(&self) -> Option<&Half> {
        self.half(Role::Whole)
            .or_else(|| self.half(Role::Right))
            .or_else(|| self.half(Role::Left))
    }

    fn primary_mut(&mut self) -> Option<&mut Half> {
        let role = self.primary()?.role;
        self.half_mut(role)
    }

    /// The controller motion comes from.
    fn motion(&self) -> Option<&Half> {
        self.half(Role::Whole)
            .or_else(|| self.half(Role::Left))
            .or_else(|| self.half(Role::Right))
    }

    fn usb_command(&mut self, command: u8) {
        match command {
            0x01 => {
                let mut reply = vec![report::USB_REPLY, 0x01, 0x00, self.device_type()];
                let mut address = self.address();
                address.reverse();
                reply.extend_from_slice(&address);
                self.push_local(reply);
            }
            0x02 | 0x03 => self.push_local(vec![report::USB_REPLY, command]),
            0x04 => self.streaming = true,
            0x05 => self.streaming = false,
            _ => {}
        }
    }

    /// The rumble given again while it's on: Identify's, else the Xbox 360
    /// host's.
    fn refreshed_rumble(&self) -> [u8; 4] {
        if self.identifying {
            identify_rumble()
        } else {
            self.xbox_rumble
        }
    }

    /// Splits the host's rumble between the controllers, each actuator at
    /// the rumble strength: sent `always` for a rumble report, only if
    /// changed when it rides with a subcommand.
    fn set_rumble(&mut self, rumble: &[u8], always: bool) {
        let percent = self.tuning().rumble;
        let mut scaled = [0u8; 8];
        for (out, frame) in scaled.chunks_exact_mut(4).zip(rumble.chunks_exact(4)) {
            let mut one = [0u8; 4];
            one.copy_from_slice(frame);
            out.copy_from_slice(&super::rumble::scale_frame(one, percent));
        }
        let rumble = &scaled;
        for half in &mut self.halves {
            let mut mine = [0u8; 8];
            match half.role {
                Role::Whole => mine.copy_from_slice(rumble),
                Role::Left => {
                    mine[..4].copy_from_slice(&rumble[..4]);
                    mine[4..].copy_from_slice(&rumble[..4]);
                }
                Role::Right => {
                    mine[..4].copy_from_slice(&rumble[4..]);
                    mine[4..].copy_from_slice(&rumble[4..]);
                }
            }
            half.link.set_rumble(mine, always);
        }
    }

    fn subcommand(&mut self, id: u8, args: &[u8]) {
        let args = &args[..args.len().min(arg_len(id))];
        match id {
            sub::DEVICE_INFO => {
                let info = self.info();
                self.reply(ack::DEVICE_INFO, id, &info);
            }
            // Motion and rumble stay on whatever the host asks: one program
            // turning them off would take them from a game or the Test page.
            sub::INPUT_MODE | sub::SHIPMENT | sub::PAIRING | sub::IMU | sub::VIBRATION => {
                self.reply(ack::OK, id, &[]);
            }
            sub::SPI_READ if args.len() == 5 => {
                let address = u32::from_le_bytes([args[0], args[1], args[2], args[3]]);
                let len = args[4].min(SPI_MAX);
                match self.spi(address, len) {
                    Some(bytes) => {
                        let mut data = spi_args(address, len);
                        data.extend_from_slice(&bytes);
                        self.reply(ack::SPI_READ, id, &data);
                    }
                    None => self.relay(id, args),
                }
            }
            sub::PLAYER_LIGHTS | sub::IMU_SENSITIVITY => {
                self.reply(ack::OK, id, &[]);
                if id == sub::PLAYER_LIGHTS {
                    self.lights = args.first().copied();
                }
                for half in &mut self.halves {
                    half.link.request_latest(id, args);
                }
            }
            sub::HOME_LIGHT => {
                self.reply(ack::OK, id, &[]);
                for half in self.halves.iter_mut().filter(|h| h.role != Role::Left) {
                    half.link.request_latest(id, args);
                }
            }
            // Turn the controller off (Steam does this); other states would
            // re-pair or reboot it.
            sub::HCI_STATE if args.first() == Some(&0) => {
                self.reply(ack::OK, id, &[]);
                for half in &mut self.halves {
                    half.link.request(id, args, Purpose::Host);
                }
            }
            sub::TRIGGER_TIME | sub::BATTERY_VOLTAGE | sub::IMU_READ_REGISTER => {
                self.relay(id, args);
            }
            _ => self.reply(ack::OK, id, &UNSUPPORTED),
        }
    }

    /// Sends a host subcommand to the controller and relays its reply.
    fn relay(&mut self, id: u8, args: &[u8]) {
        match self.primary_mut() {
            Some(half) => half.link.request(id, args, Purpose::Relay),
            None => self.reply(ack::OK, id, &UNSUPPORTED),
        }
    }

    /// The device info reply's data, as the presented controller.
    fn info(&self) -> Vec<u8> {
        let address = self.address();
        let mut info = self
            .primary()
            .and_then(|h| h.link.info())
            .filter(|i| i.len() >= 12)
            .unwrap_or_else(|| {
                let mut info = vec![0x03, 0x48, TYPE_PRO, 0x02];
                info.extend_from_slice(&address);
                info.extend_from_slice(&[0x01, 0x01]);
                info
            });
        if self.pair || self.single {
            info[2] = TYPE_PRO;
            info[4..10].copy_from_slice(&address);
        }
        info
    }

    fn device_type(&self) -> u8 {
        if self.pair || self.single {
            return TYPE_PRO;
        }
        self.primary()
            .and_then(|h| h.link.info())
            .and_then(|i| i.get(2).copied())
            .unwrap_or(TYPE_PRO)
    }

    fn address(&self) -> [u8; 6] {
        self.primary().map_or([0; 6], |h| h.address)
    }

    /// Flash bytes the service can answer for, if it can for all of them.
    fn spi(&self, address: u32, len: u8) -> Option<Vec<u8>> {
        let end = address.checked_add(u32::from(len))?;
        (address..end).map(|a| self.spi_byte(a)).collect()
    }

    /// One flash byte: a Pro Controller's own, or a Joy-Con pair's merge
    /// (research §12.3).
    fn spi_byte(&self, address: u32) -> Option<u8> {
        if self.single {
            return self.single_spi_byte(address);
        }
        if !self.pair {
            return self.primary()?.link.spi(address, 1).map(|b| b[0]);
        }
        let motion = self.motion().map_or(Role::Left, |h| h.role);
        let (role, at) = match address {
            0x6012 => return Some(TYPE_PRO),
            0x603D..=0x6045 | 0x6086..=0x6097 | 0x8010..=0x801A => (Role::Left, address),
            0x6046..=0x604E | 0x6098..=0x60A9 | 0x801B..=0x8025 => (Role::Right, address),
            0x6020..=0x6037 | 0x6080..=0x6085 | 0x8026..=0x803F => (motion, address),
            // Grip colours: each Joy-Con's body colour.
            0x6056..=0x6058 => (Role::Left, address - 6),
            0x6059..=0x605B => (Role::Right, address - 9),
            _ => (Role::Right, address),
        };
        let read = |h: &Half| h.link.spi(at, 1).map(|b| b[0]);
        self.half(role)
            .and_then(read)
            .or_else(|| self.halves.iter().find_map(read))
    }
}

impl Pad {
    /// A single Joy-Con's flash as the host should see it: a Pro Controller's
    /// type, an ideal left stick (the presented stick is rescaled here), the
    /// Joy-Con's own stick parameters and colours.
    fn single_spi_byte(&self, address: u32) -> Option<u8> {
        let half = self.halves.first()?;
        let own = |at: u32| half.link.spi(at, 1).map(|b| b[0]);
        match address {
            0x6012 => Some(TYPE_PRO),
            0x603D..=0x6045 => Some(IDEAL_LEFT_CAL[(address - 0x603D) as usize]),
            // No user calibration: the host uses the ideal factory one.
            0x8010..=0x801A => Some(0xFF),
            // Left stick parameters (dead zone): the right Joy-Con keeps its own.
            0x6086..=0x6097 if half.role == Role::Right => own(address + 0x12),
            _ => own(address),
        }
    }

    /// The Joy-Con's stick calibration: user calibration if set, else factory.
    /// `right_stick` picks the right stick's calibration (a Pro
    /// Controller has both; a Joy-Con only its own).
    ///
    /// Worked out once per half and kept until more flash arrives, as every
    /// input report needs it. A controller that rejoins is a new [`Half`],
    /// with nothing kept.
    fn stick_cal(&self, half: &Half, right_stick: bool) -> StickCal {
        let revision = half.link.spi_revision();
        if half.cal_revision.get() != revision {
            half.cal.set([None; 2]);
            half.cal_revision.set(revision);
        }
        let slot = usize::from(right_stick);
        if let Some(cal) = half.cal.get()[slot] {
            return cal;
        }
        let cal = self.read_stick_cal(half, right_stick);
        let mut kept = half.cal.get();
        kept[slot] = Some(cal);
        half.cal.set(kept);
        #[cfg(test)]
        half.cal_reads.set(half.cal_reads.get() + 1);
        cal
    }

    /// [`Self::stick_cal`], read from the flash each time.
    fn read_stick_cal(&self, half: &Half, right_stick: bool) -> StickCal {
        let read = |at: u32, len: u8| half.link.spi(at, len);
        let (user_magic, user, factory) = if right_stick {
            (0x801B, 0x801D, 0x6046)
        } else {
            (0x8010, 0x8012, 0x603D)
        };
        let bytes = match read(user_magic, 2) {
            Some(m) if m == [0xB2, 0xA1] => read(user, 9),
            _ => read(factory, 9),
        };
        bytes
            .and_then(|b| StickCal::parse(&b, right_stick))
            .unwrap_or_default()
    }
}

/// Flash 0x603D-0x6045 for the presented single Joy-Con: 0x600 above and
/// below a centre of 0x800 on both axes (left stick order: above, centre,
/// below).
const IDEAL_LEFT_CAL: [u8; 9] = [0x00, 0x06, 0x60, 0x00, 0x08, 0x80, 0x00, 0x06, 0x60];
/// The presented stick's centre and reach, matching [`IDEAL_LEFT_CAL`].
const IDEAL_CENTRE: f32 = 2048.0;
const IDEAL_REACH: f32 = 1536.0;

/// A stick's centre and how far it reaches each way, per axis.
#[derive(Debug, Clone, Copy, PartialEq)]
struct StickCal {
    centre: [f32; 2],
    above: [f32; 2],
    below: [f32; 2],
}

impl Default for StickCal {
    fn default() -> Self {
        Self {
            centre: [IDEAL_CENTRE; 2],
            above: [IDEAL_REACH; 2],
            below: [IDEAL_REACH; 2],
        }
    }
}

impl StickCal {
    /// Nine calibration bytes: the left stick's order is above, centre,
    /// below; the right stick's is centre, below, above.
    fn parse(bytes: &[u8], right: bool) -> Option<Self> {
        let triple = |i: usize| bytes.get(i * 3..i * 3 + 3).map(unpack);
        let (above, centre, below) = if right {
            (triple(2)?, triple(0)?, triple(1)?)
        } else {
            (triple(0)?, triple(1)?, triple(2)?)
        };
        let f = |v: [u16; 2]| [f32::from(v[0]), f32::from(v[1])];
        let cal = Self {
            centre: f(centre),
            above: f(above),
            below: f(below),
        };
        // Blank flash (all 0xFF) or zero ranges: not usable.
        let sane = cal
            .above
            .iter()
            .chain(&cal.below)
            .all(|r| *r > 64.0 && *r < 4000.0)
            && cal.centre.iter().all(|c| *c > 256.0 && *c < 3840.0);
        sane.then_some(cal)
    }

    /// A raw axis value as -1.0 (lowest) to 1.0 (highest).
    fn normalise(&self, axis: usize, raw: u16) -> f32 {
        let d = f32::from(raw) - self.centre[axis];
        let reach = if d >= 0.0 {
            self.above[axis]
        } else {
            self.below[axis]
        };
        (d / reach).clamp(-1.0, 1.0)
    }
}

impl StickCal {
    /// -1.0 to 1.0 back to a raw axis value.
    fn raw(&self, axis: usize, value: f32) -> u16 {
        let reach = if value >= 0.0 {
            self.above[axis]
        } else {
            self.below[axis]
        };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to 12 bits
        let raw = (self.centre[axis] + value * reach)
            .round()
            .clamp(0.0, 4095.0) as u16;
        raw
    }
}

/// Applies a dead zone of `percent` to a packed stick read with `cal`.
fn deadzone(packed: &mut [u8], cal: StickCal, percent: u8) {
    let raw = unpack(packed);
    let (x, y) = tuning::radial(cal.normalise(0, raw[0]), cal.normalise(1, raw[1]), percent);
    packed.copy_from_slice(&pack([cal.raw(0, x), cal.raw(1, y)]));
}

/// Writes a single Joy-Con's report `f`, turned sideways, into the presented
/// state (report bytes 2-12).
fn sideways(state: &mut [u8; 11], role: Role, f: &[u8; FULL_LEN], cal: StickCal) {
    // Report byte 3 (state[1]): Y 01, X 02, B 04, A 08, SR 10, SL 20, R 40, ZR 80.
    // Byte 4 (state[2]): Minus 01, Plus 02, R stick 04, L stick 08, Home 10, Capture 20.
    // Byte 5 (state[3]): Down 01, Up 02, Right 04, Left 08, SR 10, SL 20, L 40, ZL 80.
    const Y: u8 = 0x01;
    const X: u8 = 0x02;
    const B: u8 = 0x04;
    const A: u8 = 0x08;
    const SR: u8 = 0x10;
    const SL: u8 = 0x20;
    const SHOULDER: u8 = 0x40;
    const TRIGGER: u8 = 0x80;
    const PLUS: u8 = 0x02;
    const L_STICK: u8 = 0x08;
    const HOME: u8 = 0x10;
    state[0] = (f[2] & 0xF0) | 0x01;
    let (own, raw) = match role {
        Role::Right => (f[3], unpack(&f[9..12])),
        _ => (f[5], unpack(&f[6..9])),
    };
    let shared = f[4];
    let held = |bit: u8| own & bit != 0;
    // The four buttons, by where they end up: (south, east, north, west).
    let (south, east, north, west) = match role {
        // Turned anticlockwise: Left at the bottom, Down on the right.
        Role::Left => (held(0x08), held(0x01), held(0x04), held(0x02)),
        // Turned clockwise: A at the bottom, X on the right.
        _ => (held(A), held(X), held(Y), held(B)),
    };
    let mut right = 0;
    let mut left = 0;
    // Pro Controller positions: B south, A east, X north, Y west.
    for (on, bit) in [(south, B), (east, A), (north, X), (west, Y)] {
        if on {
            right |= bit;
        }
    }
    if held(SL) {
        left |= SHOULDER; // L
    }
    if held(SR) {
        right |= SHOULDER; // R
    }
    if held(SHOULDER) {
        left |= TRIGGER; // the far L or R: ZL
    }
    if held(TRIGGER) {
        right |= TRIGGER; // the far ZL or ZR: ZR
    }
    let mut middle = 0;
    let (menu, stick, home) = match role {
        Role::Right => (0x02, 0x04, 0x10), // Plus, R stick, Home
        _ => (0x01, 0x08, 0x20),           // Minus, L stick, Capture
    };
    if shared & menu != 0 {
        middle |= PLUS;
    }
    if shared & stick != 0 {
        middle |= L_STICK;
    }
    if shared & home != 0 {
        middle |= HOME;
    }
    state[1] = right;
    state[2] = middle;
    state[3] = left;
    let (x, y) = (cal.normalise(0, raw[0]), cal.normalise(1, raw[1]));
    // Up is higher on both axes.
    let (nx, ny) = match role {
        Role::Right => (y, -x),
        _ => (-y, x),
    };
    let out = |v: f32| (IDEAL_CENTRE + v * IDEAL_REACH).round().clamp(0.0, 4095.0) as u16;
    state[4..7].copy_from_slice(&pack([out(nx), out(ny)]));
    state[7..10].copy_from_slice(&CENTRED);
}

/// How many argument bytes subcommand `id` takes, of the host's padded
/// report.
fn arg_len(id: u8) -> usize {
    match id {
        sub::PLAYER_LIGHTS | sub::IMU | sub::VIBRATION | sub::HCI_STATE | sub::INPUT_MODE => 1,
        sub::IMU_READ_REGISTER => 2,
        sub::IMU_SENSITIVITY => 4,
        sub::SPI_READ => 5,
        sub::HOME_LIGHT => 25,
        _ => 0,
    }
}

// =============================================================================
// Helpers: reports for the host
// =============================================================================

impl Pad {
    fn next_timer(&mut self) -> u8 {
        self.timer = self.timer.wrapping_add(1);
        self.timer
    }

    /// Report bytes 2-12: power, buttons, sticks, vibrator byte, with the
    /// dead zone, and each button doing what it was set to.
    fn state(&self) -> [u8; 11] {
        let mut state = self.raw_state();
        let tuning = self.tuning();
        let held = remap::held_in_switch(&state[1..4]);
        let buttons = self
            .tuning
            .buttons_now(tuning.buttons, held, Instant::now());
        buttons.switch_pro(&mut state[1..4]);
        let percent = tuning.deadzone;
        if percent == 0 {
            return state;
        }
        let (left, right) = if self.single {
            (Some(StickCal::default()), None)
        } else if self.pair {
            (
                self.half(Role::Left).map(|h| self.stick_cal(h, false)),
                self.half(Role::Right).map(|h| self.stick_cal(h, true)),
            )
        } else {
            let whole = self.half(Role::Whole);
            (
                whole.map(|h| self.stick_cal(h, false)),
                whole.map(|h| self.stick_cal(h, true)),
            )
        };
        if let Some(cal) = left {
            deadzone(&mut state[4..7], cal, percent);
        }
        if let Some(cal) = right {
            deadzone(&mut state[7..10], cal, percent);
        }
        state
    }

    /// Report bytes 2-12 as the controllers give them.
    fn raw_state(&self) -> [u8; 11] {
        let full = |role| self.half(role).and_then(|h| h.link.full());
        let mut state = [0u8; 11];
        state[0] = DEFAULT_POWER;
        state[4..7].copy_from_slice(&CENTRED);
        state[7..10].copy_from_slice(&CENTRED);
        if self.single {
            if let Some(half) = self.halves.first() {
                if let Some(f) = half.link.full() {
                    sideways(
                        &mut state,
                        half.role,
                        &f,
                        self.stick_cal(half, half.role == Role::Right),
                    );
                }
            }
            return state;
        }
        if !self.pair {
            if let Some(f) = full(Role::Whole) {
                state.copy_from_slice(&f[2..13]);
                state[0] = (state[0] & 0xF0) | 0x01;
            }
            return state;
        }
        let (left, right) = (full(Role::Left), full(Role::Right));
        let battery = [left, right]
            .iter()
            .flatten()
            .map(|f| f[2] >> 4)
            .min()
            .unwrap_or(DEFAULT_POWER >> 4);
        state[0] = (battery << 4) | 0x01;
        if let Some(r) = right {
            state[1] = r[3] & !SIDE_BUTTONS;
            state[2] |= r[4] & RIGHT_SHARED;
            state[7..10].copy_from_slice(&r[9..12]);
            state[10] = r[12];
        }
        if let Some(l) = left {
            state[2] |= l[4] & LEFT_SHARED;
            state[3] = l[5] & !SIDE_BUTTONS;
            state[4..7].copy_from_slice(&l[6..9]);
        }
        state
    }

    fn full_report(&mut self) -> Vec<u8> {
        let mut usb = vec![0u8; USB_LEN];
        usb[0] = report::FULL;
        usb[1] = self.next_timer();
        usb[2..13].copy_from_slice(&self.state());
        if let Some(full) = self.motion().and_then(|h| h.link.full()) {
            usb[13..FULL_LEN].copy_from_slice(&full[13..FULL_LEN]);
        }
        usb
    }

    /// A controller's report, padded for USB, with the presented state.
    fn with_state(&mut self, mut usb: Vec<u8>) -> Vec<u8> {
        usb.resize(USB_LEN, 0);
        usb[1] = self.next_timer();
        usb[2..13].copy_from_slice(&self.state());
        usb
    }

    /// Queues a 0x21 subcommand reply made here.
    fn reply(&mut self, ack_byte: u8, id: u8, data: &[u8]) {
        let mut usb = vec![report::REPLY];
        usb.resize(13, 0);
        usb.push(ack_byte);
        usb.push(id);
        usb.extend_from_slice(&data[..data.len().min(USB_LEN - 15)]);
        let usb = self.with_state(usb);
        self.local.push_back(usb);
    }

    fn push_local(&mut self, mut usb: Vec<u8>) {
        usb.resize(USB_LEN, 0);
        self.local.push_back(usb);
    }
}

impl DeviceHandler for Handler {
    fn set_report(&mut self, _interface: u8, report_type: ReportType, _id: u8, data: &[u8]) {
        if report_type == ReportType::Output {
            lock(&self.pad).host_output(data, Instant::now());
        }
    }

    fn interrupt_out(&mut self, _endpoint: u8, data: &[u8]) {
        lock(&self.pad).host_output(data, Instant::now());
    }

    fn take_input(&mut self) -> Vec<(u8, Vec<u8>)> {
        lock(&self.pad)
            .local
            .drain(..)
            .map(|usb| (IN_ENDPOINT, usb))
            .collect()
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use crate::profile::test_support::sent;
    use std::sync::mpsc;
    use std::time::Duration;

    /// A Joy-Con report with `own` buttons, `shared` byte 4 and its stick at
    /// `raw`, as `role` sends it.
    fn joycon(role: Role, own: u8, shared: u8, raw: [u16; 2]) -> [u8; FULL_LEN] {
        let mut f = [0u8; FULL_LEN];
        f[2] = 0x90; // battery
        f[4] = shared;
        let stick = pack(raw);
        match role {
            Role::Right => {
                f[3] = own;
                f[9..12].copy_from_slice(&stick);
            }
            _ => {
                f[5] = own;
                f[6..9].copy_from_slice(&stick);
            }
        }
        f
    }

    fn side(role: Role, own: u8, shared: u8, raw: [u16; 2]) -> [u8; 11] {
        let mut state = [0u8; 11];
        sideways(
            &mut state,
            role,
            &joycon(role, own, shared, raw),
            StickCal::default(),
        );
        state
    }

    #[test]
    fn a_left_joycon_sideways_turns_its_buttons_anticlockwise() {
        // Left, Down, Right, Up become B (south), A (east), X (north), Y (west).
        assert_eq!(side(Role::Left, 0x08, 0, [2048, 2048])[1], 0x04);
        assert_eq!(side(Role::Left, 0x01, 0, [2048, 2048])[1], 0x08);
        assert_eq!(side(Role::Left, 0x04, 0, [2048, 2048])[1], 0x02);
        assert_eq!(side(Role::Left, 0x02, 0, [2048, 2048])[1], 0x01);
        // SL is L, SR is R, the far L is ZL; Minus is Plus, Capture is Home.
        let s = side(
            Role::Left,
            0x20 | 0x10 | 0x40,
            0x01 | 0x20 | 0x08,
            [2048, 2048],
        );
        assert_eq!((s[1], s[2], s[3]), (0x40, 0x02 | 0x10 | 0x08, 0x40 | 0x80));
    }

    #[test]
    fn a_right_joycon_sideways_turns_its_buttons_clockwise() {
        // A, X, Y, B become B (south), A (east), X (north), Y (west).
        assert_eq!(side(Role::Right, 0x08, 0, [2048, 2048])[1], 0x04);
        assert_eq!(side(Role::Right, 0x02, 0, [2048, 2048])[1], 0x08);
        assert_eq!(side(Role::Right, 0x01, 0, [2048, 2048])[1], 0x02);
        assert_eq!(side(Role::Right, 0x04, 0, [2048, 2048])[1], 0x01);
        // SL is L, SR is R, the far R is ZL; Plus, Home and the stick click pass.
        let s = side(
            Role::Right,
            0x20 | 0x10 | 0x40,
            0x02 | 0x10 | 0x04,
            [2048, 2048],
        );
        assert_eq!((s[1], s[2], s[3]), (0x40, 0x02 | 0x10 | 0x08, 0x40 | 0x80));
    }

    #[test]
    fn the_stick_turns_with_the_joycon_and_goes_left() {
        let full = [2048 + 1536, 2048];
        // Left Joy-Con pushed toward its rail (+x) is up when held sideways.
        let s = side(Role::Left, 0, 0, full);
        assert_eq!(unpack(&s[4..7]), [2048, 2048 + 1536]);
        // Right Joy-Con pushed toward +x is down.
        let s = side(Role::Right, 0, 0, full);
        assert_eq!(unpack(&s[4..7]), [2048, 2048 - 1536]);
        assert_eq!(s[7..10], CENTRED);
        // Up on a left Joy-Con (+y) is left.
        let s = side(Role::Left, 0, 0, [2048, 2048 + 1536]);
        assert_eq!(unpack(&s[4..7]), [2048 - 1536, 2048]);
    }

    #[test]
    fn stick_calibration_reads_both_byte_orders_and_rescales() {
        // Above 0x500, centre 0x7F0 / 0x810, below 0x400.
        let above = pack([0x500, 0x500]);
        let centre = pack([0x7F0, 0x810]);
        let below = pack([0x400, 0x400]);
        let left: Vec<u8> = [above, centre, below].concat();
        let right: Vec<u8> = [centre, below, above].concat();
        let l = StickCal::parse(&left, false).unwrap();
        assert_eq!(l, StickCal::parse(&right, true).unwrap());
        assert_eq!(l.normalise(0, 0x7F0 + 0x500), 1.0);
        assert_eq!(l.normalise(1, 0x810 - 0x400), -1.0);
        assert_eq!(l.normalise(0, 0x7F0), 0.0);
        // Blank flash isn't used.
        assert!(StickCal::parse(&[0xFF; 9], false).is_none());
        assert_eq!(unpack(&IDEAL_LEFT_CAL[0..3]), [1536, 1536]);
        assert_eq!(unpack(&IDEAL_LEFT_CAL[3..6]), [2048, 2048]);
    }

    use super::super::link::answer;
    use super::*;
    use crate::descriptors::served;
    use crate::hid_report::InputMap;
    use crate::tunnel::message::Message;
    use crate::tunnel::message::{IdSource, Transport};

    /// A controller the rig plays: role, its outputs, device type, flash.
    type Played = (Role, mpsc::Receiver<Message>, u8, Box<dyn Fn(u32) -> u8>);

    struct Rig {
        pad: Pad,
        now: Instant,
        links: Vec<Played>,
    }

    #[test]
    fn a_flash_read_past_the_end_of_addresses_is_not_answered() {
        for pair in [false, true] {
            let mut rig = Rig::new(pair);
            rig.add(Role::Left, 1, TYPE_PRO, pro_flash);
            assert!(rig.pad.spi(u32::MAX, 16).is_none());
            assert!(rig.pad.spi(u32::MAX - 2, 4).is_none());
        }
    }

    fn pro_flash(a: u32) -> u8 {
        a as u8
    }
    fn left_flash(_: u32) -> u8 {
        0x11
    }
    fn right_flash(_: u32) -> u8 {
        0x22
    }

    impl Rig {
        fn new(pair: bool) -> Self {
            Self {
                pad: Pad::new(pair),
                now: Instant::now(),
                links: Vec::new(),
            }
        }

        fn add(
            &mut self,
            role: Role,
            dev: u8,
            device_type: u8,
            flash: impl Fn(u32) -> u8 + 'static,
        ) {
            let (tx, rx) = mpsc::channel();
            let address = [0x98, 0xB6, 0xE9, 0x00, 0x00, dev];
            let link = Backend::One(super::super::link::Link::new(dev, tx));
            self.pad.join(role, address, link, self.now);
            self.links.push((role, rx, device_type, Box::new(flash)));
        }

        /// Plays the controllers for a while, answering every subcommand.
        fn run(&mut self) -> Vec<Vec<u8>> {
            let mut to_host = Vec::new();
            for _ in 0..40 {
                to_host.extend(self.step());
            }
            to_host
        }

        /// One round of answers, then the time for the next.
        fn step(&mut self) -> Vec<Vec<u8>> {
            let mut to_host = Vec::new();
            for (role, rx, device_type, flash) in &self.links {
                for bt in sent(rx) {
                    if let Some(reply) = answer(&bt, flash, *device_type) {
                        to_host.extend(self.pad.input(*role, &reply, self.now));
                    }
                }
            }
            self.now += Duration::from_millis(50);
            for (role, ..) in &self.links {
                self.pad.pump(*role, self.now);
            }
            to_host
        }

        fn host(&mut self, usb: &[u8]) -> Vec<Vec<u8>> {
            let mut usb = usb.to_vec();
            usb.resize(USB_LEN, 0);
            self.pad.host_output(&usb, self.now);
            self.pad.local.drain(..).collect()
        }

        fn outputs(&self, role: Role) -> Vec<Vec<u8>> {
            sent(&self.links.iter().find(|l| l.0 == role).unwrap().1)
        }

        fn full(&mut self, role: Role, bytes_3_to_12: [u8; 10]) -> Option<Vec<u8>> {
            let mut bt = vec![0u8; 49];
            bt[0] = 0x30;
            bt[2] = 0x80;
            bt[3..13].copy_from_slice(&bytes_3_to_12);
            bt[13] = role as u8 + 1; // marks whose motion it is
            self.pad.input(role, &bt, self.now)
        }
    }

    fn subcommand(id: u8, args: &[u8]) -> Vec<u8> {
        let mut usb = vec![0x01, 0x00, 0, 1, 0x40, 0x40, 0, 1, 0x40, 0x40, id];
        usb.extend_from_slice(args);
        usb
    }

    #[test]
    fn descriptor_has_64_byte_reports() {
        let map = InputMap::parse(REPORT_DESCRIPTOR).unwrap();
        assert_eq!(map.applications, vec![(1, 4)]);
        for id in [0x30, 0x21, 0x81] {
            assert!(map.input_ids.contains(&id));
        }
        let bits = map
            .fields
            .iter()
            .map(|f| f.bit_offset + f.bit_size)
            .max()
            .unwrap();
        assert_eq!(bits, 63 * 8);
    }

    #[test]
    fn usb_handshake_is_answered_here_and_input_waits_for_it() {
        let mut rig = Rig::new(false);
        rig.add(Role::Whole, 4, TYPE_PRO, pro_flash);
        rig.run();
        let status = rig.host(&[0x80, 0x01]);
        assert_eq!(
            &status[0][..10],
            &[0x81, 0x01, 0x00, 0x03, 4, 0, 0, 0xE9, 0xB6, 0x98]
        );
        assert_eq!(status[0].len(), 64);
        assert_eq!(&rig.host(&[0x80, 0x02])[0][..2], &[0x81, 0x02]);
        assert!(rig.full(Role::Whole, [0; 10]).is_none());
        assert!(rig.host(&[0x80, 0x04]).is_empty());
        let usb = rig
            .full(Role::Whole, [0x08, 0, 0, 1, 2, 3, 4, 5, 6, 7])
            .unwrap();
        assert_eq!(usb.len(), 64);
        assert_eq!(&usb[2..13], &[0x81, 0x08, 0, 0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(usb[13], 1);
    }

    #[test]
    fn known_answers_are_local_and_others_relayed() {
        let mut rig = Rig::new(false);
        rig.add(Role::Whole, 4, TYPE_PRO, pro_flash);
        rig.run();
        rig.outputs(Role::Whole);

        let info = rig.host(&subcommand(0x02, &[]));
        assert_eq!(&info[0][13..18], &[0x82, 0x02, 0x03, 0x48, 0x03]);
        let spi = rig.host(&subcommand(0x10, &[0x3D, 0x60, 0, 0, 3]));
        assert_eq!(
            &spi[0][13..23],
            &[0x90, 0x10, 0x3D, 0x60, 0, 0, 3, 0x3D, 0x3E, 0x3F]
        );
        assert!(rig.outputs(Role::Whole).is_empty());

        // Not cached: asked of the controller, and its reply relayed.
        assert!(rig
            .host(&subcommand(0x10, &[0x00, 0x50, 0, 0, 4]))
            .is_empty());
        let relayed = rig.run();
        assert_eq!(relayed.len(), 1);
        assert_eq!(&relayed[0][13..16], &[0x90, 0x10, 0x00]);
        assert_eq!(relayed[0].len(), 64);
    }

    #[test]
    fn settings_are_acked_here_and_risky_subcommands_kept_back() {
        let mut rig = Rig::new(false);
        rig.add(Role::Whole, 4, TYPE_PRO, pro_flash);
        rig.run();
        rig.outputs(Role::Whole);
        let ack = rig.host(&subcommand(0x30, &[0x01]));
        assert_eq!(&ack[0][13..15], &[0x80, 0x30]);
        let sent_on = rig.outputs(Role::Whole);
        assert_eq!(&sent_on[0][10..12], &[0x30, 0x01]);
        assert_eq!(sent_on[0][12], 0); // host padding not sent on

        for (id, args) in [
            (0x07, &[][..]),
            (0x11, &[0, 0x20, 0, 0, 1][..]),
            (0x06, &[0x02][..]),
        ] {
            let reply = rig.host(&subcommand(id, args));
            assert_eq!(&reply[0][13..16], &[0x80, id, 0x03]);
        }
        rig.run();
        assert!(rig.outputs(Role::Whole).is_empty());
    }

    #[test]
    fn a_player_number_lights_both_halves() {
        let mut rig = Rig::new(true);
        rig.add(Role::Left, 1, 0x01, left_flash);
        rig.add(Role::Right, 2, 0x02, right_flash);
        rig.run();
        rig.outputs(Role::Left);
        rig.outputs(Role::Right);
        rig.pad.show_player(
            super::super::player_lights(3),
            rig.now + Duration::from_millis(60),
        );
        for role in [Role::Left, Role::Right] {
            let out = rig.outputs(role);
            assert_eq!((out[0][0], out[0][10], out[0][11]), (0x01, 0x30, 0x07));
        }
        assert_eq!(
            (1..=8).map(super::super::player_lights).collect::<Vec<_>>(),
            [0x01, 0x03, 0x07, 0x0F, 0x09, 0x05, 0x0D, 0x06]
        );
    }

    #[test]
    fn motion_stays_on_and_the_right_halfs_is_turned() {
        let mut rig = Rig::new(true);
        rig.add(Role::Left, 1, 0x01, left_flash);
        rig.run();
        rig.outputs(Role::Left);
        let reply = rig.host(&subcommand(sub::IMU, &[0x00]));
        assert_eq!(&reply[0][13..15], &[ack::OK, sub::IMU]);
        rig.run();
        assert!(rig.outputs(Role::Left).is_empty(), "not sent on");
        assert_eq!(rig.pad.right_motion(), None, "no right half");
        rig.add(Role::Right, 2, 0x02, right_flash);
        rig.run();
        let mut bt = vec![0u8; FULL_LEN];
        bt[0] = report::FULL;
        for (i, v) in [1i16, 2, i16::MIN, 4, 5, 6].iter().enumerate() {
            bt[13 + i * 2..15 + i * 2].copy_from_slice(&v.to_le_bytes());
        }
        rig.pad.input(Role::Right, &bt, rig.now);
        let full = rig.pad.right_motion().unwrap();
        let got =
            [0, 1, 2, 3, 4, 5].map(|i| i16::from_le_bytes([full[13 + i * 2], full[14 + i * 2]]));
        assert_eq!(got, [1, -2, i16::MAX, 4, -5, -6]);
    }

    /// A full report whose three samples are `samples`.
    fn moving(samples: [[i16; 6]; 3]) -> Vec<u8> {
        let mut bt = vec![0u8; FULL_LEN];
        bt[0] = report::FULL;
        for (i, v) in samples.iter().flatten().enumerate() {
            bt[13 + i * 2..15 + i * 2].copy_from_slice(&v.to_le_bytes());
        }
        bt
    }

    /// Flash with a motion calibration at `at`: zeros and coefficients.
    fn motion_flash(at: u32, words: [i16; 12]) -> impl Fn(u32) -> u8 {
        move |a| match a {
            0x8026 if at == 0x8028 => 0xB2,
            0x8027 if at == 0x8028 => 0xA1,
            _ if (at..at + 24).contains(&a) => {
                words[((a - at) / 2) as usize].to_le_bytes()[((a - at) % 2) as usize]
            }
            _ => 0xFF,
        }
    }

    #[test]
    fn a_consoles_motion_goes_by_the_controllers_calibration() {
        // The gyro is off by 100 and half as sensitive in x.
        let own = [50, 0, 0, 16434, 16384, 16384, 100, 0, 0, 8915, 13371, 13371];
        for at in [0x6020, 0x8028] {
            let mut rig = whole(motion_flash(at, own));
            rig.run();
            assert_eq!(rig.pad.pad_motion(), None, "nothing said yet");
            let still = [0, 0, 4096, 100, 0, 0];
            let bt = moving([still, still, [0, 0, 4096, 700, 30, i16::MIN]]);
            rig.pad.input(Role::Whole, &bt, rig.now);
            let motion = rig.pad.pad_motion().unwrap();
            assert_eq!(motion.accel, [0, 0, 4096]);
            // A third of 600 × 13371 / 8815, of 30 and of the most there is.
            assert_eq!(motion.gyro, [303, 10, -10923]);
            // One that has no motion says nothing.
            rig.pad.input(Role::Whole, &moving([[0; 6]; 3]), rig.now);
            assert_eq!(rig.pad.pad_motion(), None);
        }
    }

    #[test]
    fn a_consoles_motion_is_the_right_joycons_or_turned_with_a_sideways_one() {
        let bt = moving([[1, 2, 3, 4, 5, 6]; 3]);
        let mut rig = Rig::new(true);
        rig.add(Role::Left, 1, 0x01, |_| 0xFF);
        rig.run();
        rig.pad.input(Role::Left, &bt, rig.now);
        let left = PadMotion {
            accel: [1, 2, 3],
            gyro: [4, 5, 6],
        };
        assert_eq!(rig.pad.pad_motion(), Some(left), "all there is");
        rig.add(Role::Right, 2, 0x02, |_| 0xFF);
        rig.run();
        rig.pad.input(Role::Right, &bt, rig.now);
        let right = PadMotion {
            accel: [1, -2, -3],
            gyro: [4, -5, -6],
        };
        assert_eq!(rig.pad.pad_motion(), Some(right));

        // Held sideways: a left one's top points left, a right one's right.
        for (role, accel) in [(Role::Left, [-2, 1, 3]), (Role::Right, [-2, -1, -3])] {
            let mut rig = Rig::new(false);
            rig.pad.single = true;
            rig.add(role, 1, role as u8 + 1, |_| 0xFF);
            rig.run();
            rig.pad.input(role, &bt, rig.now);
            assert_eq!(rig.pad.pad_motion().unwrap().accel, accel);
        }
    }

    #[test]
    fn joycon_pair_merges_into_one_pro_controller() {
        let mut rig = Rig::new(true);
        rig.add(Role::Left, 1, 0x01, left_flash);
        rig.add(Role::Right, 2, 0x02, right_flash);
        rig.run();
        rig.host(&[0x80, 0x04]);

        // Right: A, SR (dropped), Plus + Home. Left: Up, SL (dropped),
        // Minus + Capture. Each side's stick.
        rig.full(
            Role::Right,
            [0x08 | 0x10, 0x02 | 0x10, 0, 0, 0, 0, 0xAA, 0xBB, 0xCC, 9],
        );
        let usb = rig
            .full(
                Role::Left,
                [0, 0x01 | 0x20, 0x02 | 0x20, 0x11, 0x22, 0x33, 0, 0, 0, 0],
            )
            .unwrap();
        assert_eq!(
            &usb[3..13],
            &[
                0x08,
                0x12 | 0x21,
                0x02,
                0x11,
                0x22,
                0x33,
                0xAA,
                0xBB,
                0xCC,
                9
            ]
        );
        assert_eq!(usb[13], Role::Left as u8 + 1); // motion from the left

        // Identity: type Pro, the right Joy-Con's address.
        let status = rig.host(&[0x80, 0x01]);
        assert_eq!(&status[0][3..5], &[0x03, 2]);
        let info = rig.host(&subcommand(0x02, &[]));
        assert_eq!(info[0][17], 0x03);
        // Calibration from each side, type and grip colours merged.
        let spi = rig.host(&subcommand(0x10, &[0x3D, 0x60, 0, 0, 18]));
        assert_eq!(&spi[0][20..38], &[[0x11; 9], [0x22; 9]].concat()[..]);
        let spi = rig.host(&subcommand(0x10, &[0x12, 0x60, 0, 0, 1]));
        assert_eq!(spi[0][20], 0x03);

        // Rumble: each actuator to its Joy-Con, in both halves.
        rig.outputs(Role::Left);
        rig.outputs(Role::Right);
        rig.host(&[0x10, 0, 1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(
            &rig.outputs(Role::Left)[0][2..10],
            &[1, 2, 3, 4, 1, 2, 3, 4]
        );
        assert_eq!(
            &rig.outputs(Role::Right)[0][2..10],
            &[5, 6, 7, 8, 5, 6, 7, 8]
        );

        // The HOME light only on the right; the unchanged rumble riding
        // with it isn't sent again.
        rig.now += Duration::from_millis(50);
        rig.host(&[0x01, 1, 1, 2, 3, 4, 5, 6, 7, 8, 0x38, 0x0F]);
        assert!(rig.outputs(Role::Left).is_empty());
        assert_eq!(rig.outputs(Role::Right)[0][10], 0x38);
    }

    #[test]
    fn half_a_pair_still_works() {
        let mut rig = Rig::new(true);
        rig.add(Role::Right, 2, 0x02, right_flash);
        rig.run();
        rig.host(&[0x80, 0x04]);
        let usb = rig
            .full(Role::Right, [0x08, 0, 0, 0, 0, 0, 1, 2, 3, 0])
            .unwrap();
        assert_eq!(&usb[6..12], &[0x00, 0x08, 0x80, 1, 2, 3]); // left stick centred
                                                               // Left stick calibration falls back to the right's flash.
        let spi = rig.host(&subcommand(0x10, &[0x3D, 0x60, 0, 0, 1]));
        assert_eq!(spi[0][20], 0x22);
    }

    #[test]
    fn serves_its_descriptors_unchanged() {
        let dev = DevConnected {
            dev: 3,
            transport: Transport::Classic,
            address_type: 0,
            address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1],
            id_source: IdSource::UsbIf,
            vendor_id: NINTENDO_VENDOR_ID,
            product_id: PRO_CONTROLLER,
            version: 0x0100,
            name: "Pro Controller".to_owned(),
            descriptor: Vec::new(),
        };
        let mut device = device(&dev, Arc::new(Mutex::new(Pad::new(false)))).unwrap();
        let served = served::read(&mut device);
        #[rustfmt::skip]
        let device_descriptor: [u8; 18] = [0x12, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x40, 0x7E, 0x05, 0x09, 0x20, 0x00, 0x02, 0x01, 0x02, 0x03, 0x01];
        #[rustfmt::skip]
        let configuration: [u8; 41] = [0x09, 0x02, 0x29, 0x00, 0x01, 0x01, 0x00, 0x80, 0xFA, 0x09, 0x04, 0x00, 0x00, 0x02, 0x03, 0x00, 0x00, 0x00, 0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0x78, 0x00, 0x07, 0x05, 0x81, 0x03, 0x40, 0x00, 0x08, 0x07, 0x05, 0x01, 0x03, 0x40, 0x00, 0x08];
        #[rustfmt::skip]
        let hid: [u8; 9] = [0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0x78, 0x00];
        assert_eq!(served.device, device_descriptor);
        assert_eq!(served.configuration, configuration);
        assert_eq!(served.hid, hid);
        assert_eq!(served.report, REPORT_DESCRIPTOR);
        assert_eq!(
            served.strings,
            ["Blueteeth", "Pro Controller", "28CDC10000A1"]
        );
    }

    // ---- Stick calibration, kept per half ----------------------------------

    /// Flash holding the calibrations given: factory (left at 0x603D, right
    /// at 0x6046) and user (magic, then left at 0x8012 and right at 0x801D).
    fn cal_flash(
        factory: [[u8; 3]; 6],
        user: Option<[[u8; 3]; 6]>,
        magic: [u8; 2],
    ) -> impl Fn(u32) -> u8 + 'static {
        let mut flash = std::collections::HashMap::new();
        for (i, b) in factory.concat().into_iter().enumerate() {
            flash.insert(0x603D + i as u32, b);
        }
        if let Some(user) = user {
            let bytes = user.concat();
            for (i, b) in bytes[..9].iter().enumerate() {
                flash.insert(0x8012 + i as u32, *b);
            }
            for (i, b) in bytes[9..].iter().enumerate() {
                flash.insert(0x801D + i as u32, *b);
            }
            for side in [0x8010, 0x801B] {
                flash.insert(side, magic[0]);
                flash.insert(side + 1, magic[1]);
            }
        }
        move |a| flash.get(&a).copied().unwrap_or(0xFF)
    }

    /// Three pairs (left: above, centre, below; right: centre, below,
    /// above), as 6 triples.
    fn triples(left: [[u16; 2]; 3], right: [[u16; 2]; 3]) -> [[u8; 3]; 6] {
        let mut out = [[0; 3]; 6];
        for (i, v) in left.iter().chain(right.iter()).enumerate() {
            out[i] = pack(*v);
        }
        out
    }

    fn whole(flash: impl Fn(u32) -> u8 + 'static) -> Rig {
        let mut rig = Rig::new(false);
        rig.add(Role::Whole, 4, TYPE_PRO, flash);
        rig
    }

    fn cals(rig: &Rig) -> [StickCal; 2] {
        let half = rig.pad.half(Role::Whole).unwrap();
        [false, true].map(|right| rig.pad.stick_cal(half, right))
    }

    fn read_cals(rig: &Rig) -> [StickCal; 2] {
        let half = rig.pad.half(Role::Whole).unwrap();
        [false, true].map(|right| rig.pad.read_stick_cal(half, right))
    }

    #[test]
    fn kept_calibrations_match_reading_the_flash_for_many_flashes() {
        let ranges = [
            0u16, 0x40, 0x41, 0x100, 0x400, 0x500, 0x600, 0xA00, 0xFA0, 0xFFF,
        ];
        let centres = [0u16, 0x100, 0x101, 0x7F0, 0x810, 0xEFF, 0xF00, 0xFFF];
        let mut checked = 0;
        for &range in &ranges {
            for &centre in &centres {
                for &other in &ranges {
                    let good = triples(
                        [[range, other], [centre, centre], [other, range]],
                        [[centre, other], [range, range], [other, other]],
                    );
                    let user = triples(
                        [[other, other], [centre, range], [range, other]],
                        [[range, centre], [other, range], [centre, other]],
                    );
                    for (user, magic) in [
                        (None, [0xFF, 0xFF]),
                        (Some(user), [0xB2, 0xA1]),
                        (Some(user), [0xB2, 0x00]),
                        (Some(good), [0xB2, 0xA1]),
                    ] {
                        let mut rig = whole(cal_flash(good, user, magic));
                        // Before any flash has arrived.
                        assert_eq!(cals(&rig), read_cals(&rig));
                        assert_eq!(cals(&rig), [StickCal::default(); 2]);
                        rig.run();
                        let read = read_cals(&rig);
                        for _ in 0..3 {
                            assert_eq!(cals(&rig), read);
                        }
                        checked += 1;
                    }
                }
            }
        }
        assert_eq!(checked, 10 * 8 * 10 * 4);
    }

    #[test]
    fn user_calibration_beats_factory_and_a_bad_one_is_not_replaced() {
        let factory = triples(
            [[0x500, 0x500], [0x7F0, 0x810], [0x400, 0x400]],
            [[0x800, 0x800], [0x600, 0x600], [0x700, 0x700]],
        );
        let user = triples(
            [[0x580, 0x590], [0x7E0, 0x7F0], [0x440, 0x450]],
            [[0x810, 0x820], [0x610, 0x620], [0x710, 0x720]],
        );
        let mut rig = whole(cal_flash(factory, Some(user), [0xB2, 0xA1]));
        rig.run();
        let [left, right] = cals(&rig);
        assert_eq!(
            left,
            StickCal {
                centre: [2016.0, 2032.0],
                above: [1408.0, 1424.0],
                below: [1088.0, 1104.0],
            }
        );
        assert_eq!(
            right,
            StickCal {
                centre: [2064.0, 2080.0],
                above: [1808.0, 1824.0],
                below: [1552.0, 1568.0],
            }
        );
        // Without the magic the factory one is used.
        let mut rig = whole(cal_flash(factory, Some(user), [0, 0]));
        rig.run();
        assert_eq!(
            cals(&rig)[0],
            StickCal {
                centre: [2032.0, 2064.0],
                above: [1280.0, 1280.0],
                below: [1024.0, 1024.0],
            }
        );
        // A user calibration that isn't usable gives the default; it does
        // not fall back to the factory one.
        let blank = [[0xFF; 3]; 6];
        let mut rig = whole(cal_flash(factory, Some(blank), [0xB2, 0xA1]));
        rig.run();
        assert_eq!(cals(&rig), [StickCal::default(); 2]);
    }

    #[test]
    fn flash_that_arrives_later_replaces_the_default_that_was_kept() {
        let factory = triples(
            [[0x500, 0x500], [0x7F0, 0x810], [0x400, 0x400]],
            [[0x800, 0x800], [0x600, 0x600], [0x700, 0x700]],
        );
        let mut rig = whole(cal_flash(factory, None, [0, 0]));
        let reads = |rig: &Rig| rig.pad.half(Role::Whole).unwrap().cal_reads.get();
        // Nothing has arrived: the default, worked out once per stick.
        for _ in 0..5 {
            assert_eq!(cals(&rig), [StickCal::default(); 2]);
        }
        assert_eq!(reads(&rig), 2);
        // The init reads the flash while it runs.
        let mut seen = Vec::new();
        for _ in 0..40 {
            rig.step();
            seen.push(cals(&rig));
        }
        let last = seen[seen.len() - 1];
        assert_ne!(last, [StickCal::default(); 2], "the flash took effect");
        assert_eq!(last, read_cals(&rig));
        for cal in &seen {
            // Never a mixture, and never stale: always what the flash read so
            // far gives.
            assert!(cal == &[StickCal::default(); 2] || cal == &last, "{cal:?}");
        }
        // Once settled, asking again reads nothing.
        let settled = reads(&rig);
        for _ in 0..5 {
            assert_eq!(cals(&rig), last);
        }
        assert_eq!(reads(&rig), settled);
    }

    #[test]
    fn the_xbox_controls_read_the_flash_once_not_per_report() {
        let factory = triples(
            [[0x500, 0x500], [0x7F0, 0x810], [0x400, 0x400]],
            [[0x800, 0x800], [0x600, 0x600], [0x700, 0x700]],
        );
        let mut rig = whole(cal_flash(factory, None, [0, 0]));
        rig.run();
        rig.full(Role::Whole, [0; 10]);
        let first = rig.pad.xbox_state();
        for _ in 0..50 {
            assert_eq!(rig.pad.xbox_state(), first);
        }
        assert_eq!(rig.pad.half(Role::Whole).unwrap().cal_reads.get(), 2);
    }
}
