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

// =============================================================================
// Imports
// =============================================================================

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use log::debug;

use super::link::{spi_args, Event, Purpose, FULL_LEN, SPI_MAX};
use super::{ack, report, sub, Backend, Role, NINTENDO_VENDOR_ID, PRO_CONTROLLER};
use crate::descriptors::{ConfigurationBuilder, DescriptorError, DeviceDescriptor};
use crate::device::{DeviceDescriptors, DeviceHandler, ReportType, VirtualDevice};
use crate::passthrough;
use crate::profile::playstation::lock;
use crate::tunnel::message::DevConnected;
use crate::usbip::InterfaceClass;

// =============================================================================
// Constants
// =============================================================================

/// Endpoint 1 both ways, as on the real controller.
pub const IN_ENDPOINT: u8 = 1;
const OUT_ENDPOINT: u8 = 1;
const MAX_PACKET: u16 = 64;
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

const HID_INTERFACE: InterfaceClass = InterfaceClass {
    class: 0x03,
    subclass: 0x00,
    protocol: 0x00,
};

/// Roamba's Pro Controller report descriptor. Report 0x30 is described as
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
    address: [u8; 6],
    link: Backend,
}

/// The presented Pro Controller's state, shared by its converters and its
/// virtual device.
#[derive(Debug)]
pub struct Pad {
    /// Made from Joy-Con, not a Pro Controller.
    pair: bool,
    halves: Vec<Half>,
    /// The host asked for input (USB command 0x80 0x04).
    streaming: bool,
    timer: u8,
    /// Replies made here, for the host.
    local: VecDeque<Vec<u8>>,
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
    let configuration = ConfigurationBuilder::new(1, 500)
        .interface(0, 2, HID_INTERFACE, 0)
        .hid(REPORT_DESCRIPTOR.len() as u16)?
        .interrupt_endpoint(0x80 | IN_ENDPOINT, MAX_PACKET, INTERVAL_MS)
        .interrupt_endpoint(OUT_ENDPOINT, MAX_PACKET, INTERVAL_MS)
        .build()?;
    let descriptors = DeviceDescriptors {
        device: DeviceDescriptor {
            usb_version: 0x0200,
            class: 0,
            subclass: 0,
            protocol: 0,
            max_packet_size0: 64,
            vendor_id: NINTENDO_VENDOR_ID,
            product_id: PRO_CONTROLLER,
            bcd_device: BCD_DEVICE,
            manufacturer_index: 1,
            product_index: 2,
            serial_index: 3,
        },
        configuration,
        strings: vec![
            "Roamba".into(),
            "Pro Controller".into(),
            passthrough::serial(dev),
        ],
        report_descriptors: vec![(0, REPORT_DESCRIPTOR.to_vec())],
    };
    Ok(VirtualDevice::new(descriptors, Box::new(Handler { pad })))
}

impl Pad {
    /// An empty presented controller; `pair` if it's made from Joy-Con.
    pub fn new(pair: bool) -> Self {
        Self {
            pair,
            halves: Vec::new(),
            streaming: false,
            timer: 0,
            local: VecDeque::new(),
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

    /// Adds a controller and starts its init.
    pub fn join(&mut self, role: Role, address: [u8; 6], mut link: Backend, now: Instant) {
        link.pump(now);
        self.halves.push(Half {
            role,
            address,
            link,
        });
    }

    /// Removes tunnel device `dev`.
    pub fn leave(&mut self, dev: u8) {
        self.halves.retain(|h| h.link.dev() != dev);
    }

    /// The `role` controller's battery charge in percent, if known.
    pub fn battery(&self, role: Role) -> Option<u8> {
        self.half(role)?.link.battery()
    }

    /// Whether no controller is left.
    pub fn is_empty(&self) -> bool {
        self.halves.is_empty()
    }

    /// The USB report for an input report from the `role` controller.
    pub fn input(&mut self, role: Role, bt: &[u8], now: Instant) -> Option<Vec<u8>> {
        let event = self.half_mut(role)?.link.input(bt, now);
        match event {
            Event::Full if self.streaming => Some(self.full_report()),
            Event::Relay(reply) => Some(self.with_state(reply)),
            Event::Full | Event::Nothing => None,
        }
    }

    /// Sends what is due to the `role` controller.
    pub fn pump(&mut self, role: Role, now: Instant) {
        if let Some(half) = self.half_mut(role) {
            half.link.pump(now);
        }
    }

    /// When [`Self::pump`] next has something to do for `role`.
    pub fn wake_at(&self, role: Role) -> Option<Instant> {
        self.half(role)?.link.wake_at()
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

    /// Splits the host's rumble between the controllers: sent `always` for
    /// a rumble report, only if changed when it rides with a subcommand.
    fn set_rumble(&mut self, rumble: &[u8], always: bool) {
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
        if self.pair {
            info[2] = TYPE_PRO;
            info[4..10].copy_from_slice(&address);
        }
        info
    }

    fn device_type(&self) -> u8 {
        if self.pair {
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

    /// Report bytes 2-12: power, buttons, sticks, vibrator byte.
    fn state(&self) -> [u8; 11] {
        let full = |role| self.half(role).and_then(|h| h.link.full());
        let mut state = [0u8; 11];
        state[0] = DEFAULT_POWER;
        state[4..7].copy_from_slice(&CENTRED);
        state[7..10].copy_from_slice(&CENTRED);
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

    use super::super::link::answer;
    use super::*;
    use crate::hid_report::InputMap;
    use crate::tunnel::message::Message;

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
}
