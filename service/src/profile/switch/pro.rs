//! The virtual wired Pro Controller (research §3), fed by a Pro Controller
//! or a Joy-Con pair.
//!
//! - **USB-only commands** (output 0x80) are answered here: status with the
//!   controller type and address, the handshakes, and "stream input", after
//!   which full 0x30 reports go to the host as a wired Pro sends them.
//! - **Subcommands** (output 0x01) are answered here when the answer is
//!   known (device info, input mode, flash read at connect), so the host
//!   gets its reply well inside SDL's 100 ms. Lights, IMU and vibration
//!   settings are acknowledged here and sent on. Reads the service can't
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

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use log::debug;

use super::link::{spi_args, Event, Purpose, FULL_LEN, SPI_MAX};
use super::{ack, report, sub, Backend, Role, NINTENDO_VENDOR_ID, PRO_CONTROLLER};
use crate::descriptors::{hid_device, DescriptorError, HidDeviceSpec};
use crate::device::{DeviceHandler, ReportType, VirtualDevice};
use crate::passthrough;
use crate::profile::playstation::lock;
use crate::profile::tuning::{self, Tuning, TuningCell};
use crate::tunnel::message::DevConnected;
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
    /// Dead zone and rumble strength (the first controller's, for a pair).
    tuning: TuningCell,
    /// Identify is rumbling the controllers.
    identifying: bool,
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
        }
    }

    /// The same controller, tuned by `tuning`.
    #[must_use]
    pub fn with_tuning(self, tuning: TuningCell) -> Self {
        Self { tuning, ..self }
    }

    /// Its dead zone and rumble strength now.
    pub fn tuning(&self) -> Tuning {
        self.tuning.get()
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
        });
        token
    }

    /// Removes the controller that joined with `token`, if it's still in.
    pub fn leave(&mut self, token: u64) {
        self.halves.retain(|h| h.token != token);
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
    /// zone: what the window's Diagnose shows, and what idle is told from.
    pub fn controls(&self) -> xbox360::State {
        let mut state = self.xbox_state();
        tuning::deadzone_state(&mut state, self.tuning().deadzone);
        state
    }

    /// Sets the `role` controller's player lights to `lights` (bits 0-3
    /// on), as the host's player lights subcommand would. The host's own
    /// lights, sent later, win.
    pub fn show_player(&mut self, role: Role, lights: u8) {
        if let Some(half) = self.half_mut(role) {
            half.link
                .request_latest(sub::PLAYER_LIGHTS, &[lights & 0x0F]);
        }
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
            sub::INPUT_MODE | sub::SHIPMENT | sub::PAIRING => self.reply(ack::OK, id, &[]),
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
            sub::PLAYER_LIGHTS | sub::IMU | sub::IMU_SENSITIVITY | sub::VIBRATION => {
                self.reply(ack::OK, id, &[]);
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
        (address..address + u32::from(len))
            .map(|a| self.spi_byte(a))
            .collect()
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
    fn stick_cal(&self, half: &Half, right_stick: bool) -> StickCal {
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

/// Two packed 12-bit values.
fn unpack(b: &[u8]) -> [u16; 2] {
    [
        u16::from(b[0]) | (u16::from(b[1] & 0x0F) << 8),
        (u16::from(b[1]) >> 4) | (u16::from(b[2]) << 4),
    ]
}

fn pack(v: [u16; 2]) -> [u8; 3] {
    [
        (v[0] & 0xFF) as u8,
        (((v[0] >> 8) & 0x0F) | ((v[1] & 0x0F) << 4)) as u8,
        (v[1] >> 4) as u8,
    ]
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
    /// dead zone.
    fn state(&self) -> [u8; 11] {
        let mut state = self.raw_state();
        let percent = self.tuning().deadzone;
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
    type Played = (Role, mpsc::Receiver<Message>, u8, fn(u32) -> u8);

    struct Rig {
        pad: Pad,
        now: Instant,
        links: Vec<Played>,
    }

    fn sent(rx: &mpsc::Receiver<Message>) -> Vec<Vec<u8>> {
        rx.try_iter()
            .map(|m| match m {
                Message::OutputReport { report, .. } => report,
                other => panic!("unexpected {other:?}"),
            })
            .collect()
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

        fn add(&mut self, role: Role, dev: u8, device_type: u8, flash: fn(u32) -> u8) {
            let (tx, rx) = mpsc::channel();
            let address = [0x98, 0xB6, 0xE9, 0x00, 0x00, dev];
            let link = Backend::One(super::super::link::Link::new(dev, tx));
            self.pad.join(role, address, link, self.now);
            self.links.push((role, rx, device_type, flash));
        }

        /// Plays the controllers for a while, answering every subcommand.
        fn run(&mut self) -> Vec<Vec<u8>> {
            let mut to_host = Vec::new();
            for _ in 0..40 {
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
    fn a_player_number_lights_the_half_it_is_shown_on() {
        let mut rig = Rig::new(true);
        rig.add(Role::Left, 1, 0x01, left_flash);
        rig.add(Role::Right, 2, 0x02, right_flash);
        rig.run();
        rig.outputs(Role::Left);
        rig.outputs(Role::Right);
        rig.pad
            .show_player(Role::Left, super::super::player_lights(3));
        rig.pad
            .pump(Role::Left, rig.now + Duration::from_millis(60));
        rig.pad
            .pump(Role::Right, rig.now + Duration::from_millis(60));
        let out = rig.outputs(Role::Left);
        assert_eq!((out[0][0], out[0][10], out[0][11]), (0x01, 0x30, 0x07));
        assert!(
            rig.outputs(Role::Right).is_empty(),
            "its own number, its own call"
        );
        assert_eq!(
            (1..=8).map(super::super::player_lights).collect::<Vec<_>>(),
            [0x01, 0x03, 0x07, 0x0F, 0x09, 0x05, 0x0D, 0x06]
        );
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
}
