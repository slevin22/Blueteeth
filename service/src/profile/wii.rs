//! The Wii U Pro Controller, presented as an Xbox 360 controller: it has no
//! wired form to present (research `docs/research/controllers-nintendo.md`
//! §8).
//!
//! It speaks the Wii Remote protocol, with the controls in "extension"
//! data. The node pairs it with the Wii binary PIN (firmware 0.7). Here:
//!
//! - **Init**: player light 1; turn the extension on unencrypted (0x55 to
//!   0xA400F0, then 0x00 to 0xA400FB, each acknowledged); read its ID for
//!   the log; then ask for report 0x34 (core buttons + 19 extension bytes).
//!   A status report (0x20) stops the reports, so the mode is set again
//!   after each.
//! - **Input**: buttons (low-active) and four 12-bit sticks, laid out as
//!   Linux's hid-wiimote reads them; positional face buttons (B, the bottom
//!   one, is Xbox A).
//! - **Output**: rumble is one motor, on while either Xbox motor runs; it
//!   rides in bit 0 of every output report. The Xbox player ring becomes
//!   the player lights.
//!
//! Unit-tested only: the owner has no Wii U Pro Controller.

// =============================================================================
// Imports
// =============================================================================

use std::collections::VecDeque;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use log::{info, warn};

use super::playstation::lock;
use super::tuning::TuningCell;
use crate::descriptors::DescriptorError;
use crate::device::{DeviceHandler, VirtualDevice};
use crate::passthrough;
use crate::tunnel::message::{DevConnected, IdSource, Message};
use crate::xbox360::{self, button, Output, State};

// =============================================================================
// Constants
// =============================================================================

const NINTENDO_VENDOR_ID: u16 = 0x057E;
/// Shared by the Wii U Pro and the Wii Remote Plus; the name tells them
/// apart.
const PRODUCT_ID: u16 = 0x0330;
const NAME: &str = "Nintendo RVL-CNT-01-UC";
const WII_REMOTE_NAME: &str = "Nintendo RVL-CNT-01";

/// All four player lights, while Identify runs.
const IDENTIFY_LEDS: u8 = 0xF0;

/// Output report IDs.
#[rustfmt::skip]
mod out {
    pub const RUMBLE : u8 = 0x10;
    pub const LEDS   : u8 = 0x11;
    pub const MODE   : u8 = 0x12;
    pub const WRITE  : u8 = 0x16;
    pub const READ   : u8 = 0x17;
}

/// Input report IDs.
#[rustfmt::skip]
mod input {
    pub const STATUS     : u8 = 0x20;
    pub const READ_REPLY : u8 = 0x21;
    pub const ACK        : u8 = 0x22;
    pub const EXTENSION  : u8 = 0x34;
}

/// Memory space flag for the extension's registers.
const REGISTERS: u8 = 0x04;
const EXTENSION_INIT_1: u32 = 0xA4_00F0;
const EXTENSION_INIT_2: u32 = 0xA4_00FB;
const EXTENSION_ID: u32 = 0xA4_00FA;
/// A write carries 16 data bytes, used or not.
const WRITE_DATA: usize = 16;
/// Extension data starts after the report ID and two core button bytes.
const EXTENSION_AT: usize = 3;
const EXTENSION_LEN: usize = 11;

const SEND_GAP: Duration = Duration::from_millis(50);
const REPLY_WAIT: Duration = Duration::from_millis(300);
const TRIES: u8 = 3;

/// Stick centre and the travel taken as full (hid-wiimote's range).
const STICK_CENTRE: i32 = 0x800;
const STICK_RANGE: i32 = 0x400;

// =============================================================================
// Types
// =============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expect {
    Nothing,
    Ack,
    ReadReply,
}

#[derive(Debug, Clone)]
struct Request {
    report: Vec<u8>,
    expect: Expect,
    tries: u8,
}

/// Writes to the controller, shared by the converter and the host side.
#[derive(Debug)]
struct Writer {
    dev: u8,
    outputs: Sender<Message>,
    queue: VecDeque<Request>,
    waiting: Option<(Request, Instant)>,
    last_send: Option<Instant>,
    rumble: bool,
    rumble_due: bool,
    leds: u8,
}

/// Converts a Wii U Pro Controller's reports to Xbox 360 reports.
#[derive(Debug)]
pub struct Converter {
    writer: Arc<Mutex<Writer>>,
    /// The player lights before Identify lit them all.
    lights_before: Option<u8>,
}

/// The host side: rumble and player lights.
struct Handler {
    writer: Arc<Mutex<Writer>>,
    /// The rumble strength: 0 % keeps the motor off.
    tuning: TuningCell,
}

// =============================================================================
// Public API
// =============================================================================

/// Whether `dev` is a Wii U Pro Controller.
pub fn matches(dev: &DevConnected) -> bool {
    if dev.name == NAME {
        return true;
    }
    // Unnamed: by its IDs, unless it says it's a Wii Remote.
    dev.id_source != IdSource::Unknown
        && dev.vendor_id == NINTENDO_VENDOR_ID
        && dev.product_id == PRODUCT_ID
        && !dev.name.starts_with(WII_REMOTE_NAME)
}

/// The virtual Xbox 360 controller and its converter. Starts the init.
///
/// # Errors
/// [`DescriptorError`] only if the built-in descriptors are inconsistent.
pub fn build(
    dev: &DevConnected,
    outputs: Sender<Message>,
    tuning: TuningCell,
) -> Result<(VirtualDevice, Converter), DescriptorError> {
    let now = Instant::now();
    let mut writer = Writer {
        dev: dev.dev,
        outputs,
        queue: VecDeque::new(),
        waiting: None,
        last_send: None,
        rumble: false,
        rumble_due: false,
        leds: 0x10,
    };
    writer.init();
    writer.pump(now);
    let writer = Arc::new(Mutex::new(writer));
    let handler = Handler {
        tuning,
        writer: writer.clone(),
    };
    let device = xbox360::device(
        "Wii U Pro Controller (Blueteeth)",
        &passthrough::serial(dev),
        Box::new(handler),
    )?;
    Ok((
        device,
        Converter {
            writer,
            lights_before: None,
        },
    ))
}

impl Converter {
    /// The converter for the same controller connected again (`dev`), for
    /// the virtual device it left: runs the init again, with the host's
    /// player lights and rumble.
    pub fn rejoin(&self, dev: &DevConnected, outputs: Sender<Message>) -> Self {
        lock(&self.writer).restart(dev.dev, outputs, self.lights_before, Instant::now());
        Self {
            writer: self.writer.clone(),
            lights_before: None,
        }
    }

    /// The Xbox 360 report for an input report, if it carried the controls.
    pub fn input(&mut self, report: &[u8]) -> Option<(u8, Vec<u8>)> {
        let now = Instant::now();
        let mut writer = lock(&self.writer);
        writer.input(report);
        writer.pump(now);
        drop(writer);
        let state = state(report)?;
        Some((xbox360::IN_ENDPOINT, state.report().to_vec()))
    }

    /// Sends what is due to the controller.
    pub fn tick(&mut self, now: Instant) {
        lock(&self.writer).pump(now);
    }

    /// Identify: runs the motor and lights all four player lights (`on`),
    /// or stops it and gives the lights back.
    pub fn identify(&mut self, on: bool) {
        let mut writer = lock(&self.writer);
        writer.set_rumble(on);
        if on {
            self.lights_before.get_or_insert(writer.leds);
            writer.set_leds(IDENTIFY_LEDS);
        } else if let Some(leds) = self.lights_before.take() {
            writer.set_leds(leds);
        }
        writer.pump(Instant::now());
    }

    /// When [`Self::tick`] next has something to do.
    pub fn wake_at(&self) -> Option<Instant> {
        lock(&self.writer).wake_at()
    }

    /// Short name of the presentation, for logs.
    pub fn family(&self) -> &'static str {
        "Xbox 360 controller, from a Wii U Pro Controller"
    }
}

// =============================================================================
// Helpers: input
// =============================================================================

/// A 12-bit stick value as an Xbox axis.
fn axis(raw: i32, invert: bool) -> i16 {
    let value = (raw - STICK_CENTRE) * 32767 / STICK_RANGE;
    let value = if invert { -value } else { value };
    value.clamp(-32768, 32767) as i16
}

/// The controls in a 0x34 report.
fn state(report: &[u8]) -> Option<State> {
    if report.first() != Some(&input::EXTENSION) {
        return None;
    }
    let ext = report.get(EXTENSION_AT..EXTENSION_AT + EXTENSION_LEN)?;
    let stick = |at: usize| i32::from(ext[at]) | (i32::from(ext[at + 1] & 0x0F) << 8);
    // Low-active: 1 here means pressed.
    let (b8, b9, b10) = (!ext[8], !ext[9], !ext[10]);
    let pressed = |byte: u8, bit: u8| byte & (1 << bit) != 0;
    #[rustfmt::skip]
    let map: [(u8, u8, u16); 15] = [
        (b8, 7, button::DPAD_RIGHT),
        (b8, 6, button::DPAD_DOWN),
        (b8, 5, button::LB),
        (b8, 4, button::BACK),
        (b8, 3, button::GUIDE),
        (b8, 2, button::START),
        (b8, 1, button::RB),
        (b9, 6, button::A), // B, the bottom face button
        (b9, 5, button::X), // Y, left
        (b9, 4, button::B), // A, right
        (b9, 3, button::Y), // X, top
        (b9, 1, button::DPAD_LEFT), // ZL (bit 7) and ZR (bit 2) are triggers
        (b9, 0, button::DPAD_UP),
        (b10, 1, button::LEFT_STICK),
        (b10, 0, button::RIGHT_STICK),
    ];
    let buttons = map
        .iter()
        .filter(|(byte, bit, _)| pressed(*byte, *bit))
        .fold(0, |acc, (_, _, b)| acc | b);
    Some(State {
        buttons,
        left_trigger: if pressed(b9, 7) { 255 } else { 0 },
        right_trigger: if pressed(b9, 2) { 255 } else { 0 },
        left_x: axis(stick(0), false),
        right_x: axis(stick(2), false),
        left_y: axis(stick(4), false),
        right_y: axis(stick(6), false),
    })
}

// =============================================================================
// Helpers: output
// =============================================================================

/// Report 0x16: write `value` to extension register `address`.
fn write_register(address: u32, value: u8) -> Vec<u8> {
    let mut report = vec![out::WRITE, REGISTERS];
    report.extend_from_slice(&address.to_be_bytes()[1..]);
    report.push(1);
    report.push(value);
    report.resize(6 + WRITE_DATA, 0);
    report
}

/// Report 0x17: read `len` bytes of extension registers at `address`.
fn read_registers(address: u32, len: u16) -> Vec<u8> {
    let mut report = vec![out::READ, REGISTERS];
    report.extend_from_slice(&address.to_be_bytes()[1..]);
    report.extend_from_slice(&len.to_be_bytes());
    report
}

/// The player lights for an Xbox 360 ring pattern, if it names a player.
fn player_leds(pattern: u8) -> Option<u8> {
    let player = match pattern {
        2..=5 => pattern - 1, // flash, then on
        6..=9 => pattern - 5, // on
        _ => return None,
    };
    Some(0x10 << (player - 1))
}

impl Writer {
    /// Starts afresh for the controller connected again as `dev`. If
    /// Identify was on (`lights_before`, the lights it replaced), it ended
    /// with the connection.
    fn restart(
        &mut self,
        dev: u8,
        outputs: Sender<Message>,
        lights_before: Option<u8>,
        now: Instant,
    ) {
        self.dev = dev;
        self.outputs = outputs;
        self.queue.clear();
        self.waiting = None;
        self.last_send = None;
        if let Some(leds) = lights_before {
            self.leds = leds;
            self.rumble = false;
        }
        self.rumble_due = false; // it rides in every report of the init
        self.init();
        self.pump(now);
    }

    fn init(&mut self) {
        self.request(vec![out::LEDS, self.leds], Expect::Nothing);
        self.request(write_register(EXTENSION_INIT_1, 0x55), Expect::Ack);
        self.request(write_register(EXTENSION_INIT_2, 0x00), Expect::Ack);
        self.request(read_registers(EXTENSION_ID, 6), Expect::ReadReply);
        self.set_mode();
    }

    fn set_mode(&mut self) {
        if !self.queue.iter().any(|r| r.report[0] == out::MODE) {
            self.request(vec![out::MODE, 0x00, input::EXTENSION], Expect::Nothing);
        }
    }

    fn request(&mut self, report: Vec<u8>, expect: Expect) {
        self.queue.push_back(Request {
            report,
            expect,
            tries: 0,
        });
    }

    fn input(&mut self, report: &[u8]) {
        let answered = match (report.first(), &self.waiting) {
            (Some(&input::ACK), Some((r, _))) if r.expect == Expect::Ack => {
                if report.get(3) == Some(&r.report[0]) {
                    if let Some(&error) = report.get(4).filter(|e| **e != 0) {
                        warn!("dev {}: Wii U Pro write refused (0x{error:02x})", self.dev);
                    }
                    true
                } else {
                    false
                }
            }
            (Some(&input::READ_REPLY), Some((r, _))) if r.expect == Expect::ReadReply => {
                let id = report.get(6..12).unwrap_or_default();
                info!("dev {}: Wii U Pro extension ID {id:02x?}", self.dev);
                true
            }
            _ => false,
        };
        if answered {
            self.waiting = None;
        }
        if report.first() == Some(&input::STATUS) {
            self.set_mode(); // a status report ends the reporting mode
        }
    }

    fn set_rumble(&mut self, on: bool) {
        if on != self.rumble {
            self.rumble = on;
            self.rumble_due = true;
        }
    }

    fn set_leds(&mut self, leds: u8) {
        if leds != self.leds {
            self.leds = leds;
            self.queue.retain(|r| r.report[0] != out::LEDS);
            self.request(vec![out::LEDS, leds], Expect::Nothing);
        }
    }

    fn send_due(&self, now: Instant) -> bool {
        self.last_send
            .is_none_or(|at| now.duration_since(at) >= SEND_GAP)
    }

    fn pump(&mut self, now: Instant) {
        if let Some((request, _)) = self
            .waiting
            .take_if(|(_, sent)| now.duration_since(*sent) >= REPLY_WAIT)
        {
            if request.tries < TRIES {
                self.queue.push_front(request);
            } else {
                warn!(
                    "dev {}: Wii U Pro output 0x{:02x} not answered",
                    self.dev, request.report[0]
                );
            }
        }
        if !self.send_due(now) {
            return;
        }
        if self.waiting.is_none() {
            if let Some(mut request) = self.queue.pop_front() {
                request.tries += 1;
                self.send(request.report.clone(), now);
                if request.expect != Expect::Nothing {
                    self.waiting = Some((request, now));
                }
                return;
            }
        }
        if self.rumble_due {
            self.send(vec![out::RUMBLE, 0], now);
        }
    }

    /// Sends a report with the rumble bit set as it is now.
    fn send(&mut self, mut report: Vec<u8>, now: Instant) {
        if let Some(flags) = report.get_mut(1) {
            *flags = (*flags & !0x01) | u8::from(self.rumble);
        }
        self.rumble_due = false;
        self.last_send = Some(now);
        let _ = self.outputs.send(Message::OutputReport {
            dev: self.dev,
            report_type: 2,
            report,
        });
    }

    fn wake_at(&self) -> Option<Instant> {
        let next_send = self.last_send.map(|at| at + SEND_GAP);
        if let Some((_, sent)) = &self.waiting {
            let expiry = *sent + REPLY_WAIT;
            return Some(match next_send {
                Some(n) if self.rumble_due => n.min(expiry),
                _ => expiry,
            });
        }
        if self.queue.is_empty() && !self.rumble_due {
            return None;
        }
        Some(next_send.unwrap_or_else(Instant::now))
    }
}

impl DeviceHandler for Handler {
    fn interrupt_out(&mut self, _endpoint: u8, data: &[u8]) {
        let mut writer = lock(&self.writer);
        match xbox360::parse_output(data) {
            Some(Output::Rumble { strong, weak }) => {
                let tuning = self.tuning.get();
                writer.set_rumble(tuning.motor(strong) > 0 || tuning.motor(weak) > 0);
            }
            Some(Output::Led(pattern)) => {
                if let Some(leds) = player_leds(pattern) {
                    writer.set_leds(leds);
                }
            }
            None => {}
        }
        writer.pump(Instant::now());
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

    fn dev(name: &str, product_id: u16) -> DevConnected {
        DevConnected {
            dev: 1,
            transport: Transport::Classic,
            address_type: 0,
            address: [0x00, 0x1F, 0x32, 0x00, 0x00, 0x01],
            id_source: IdSource::UsbIf,
            vendor_id: NINTENDO_VENDOR_ID,
            product_id,
            version: 0,
            name: name.to_owned(),
            descriptor: vec![0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0xC0],
        }
    }

    fn sent(rx: &mpsc::Receiver<Message>) -> Vec<Vec<u8>> {
        rx.try_iter()
            .map(|m| match m {
                Message::OutputReport { report, .. } => report,
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    fn writer(tx: Sender<Message>) -> Writer {
        Writer {
            dev: 1,
            outputs: tx,
            queue: VecDeque::new(),
            waiting: None,
            last_send: None,
            rumble: false,
            rumble_due: false,
            leds: 0x10,
        }
    }

    /// An extension report: sticks (12-bit) and pressed-button bits for
    /// bytes 8-10 (inverted to the controller's low-active form).
    fn extension(sticks: [u16; 4], pressed: [u8; 3]) -> Vec<u8> {
        let mut report = vec![input::EXTENSION, 0, 0];
        for s in sticks {
            report.extend_from_slice(&s.to_le_bytes());
        }
        report.extend(pressed.iter().map(|p| !p));
        report.resize(22, 0);
        report
    }

    #[test]
    fn found_by_name_or_ids_but_not_as_a_wii_remote() {
        assert!(matches(&dev(NAME, 0)));
        assert!(matches(&dev("", PRODUCT_ID)));
        assert!(!matches(&dev("Nintendo RVL-CNT-01-TR", PRODUCT_ID)));
        assert!(!matches(&dev("", 0x0306)));
    }

    #[test]
    fn init_waits_for_acks_and_sets_the_mode() {
        let (tx, rx) = mpsc::channel();
        let mut w = writer(tx);
        w.init();
        let mut now = Instant::now();
        let mut ids = Vec::new();
        for _ in 0..20 {
            w.pump(now);
            for report in sent(&rx) {
                ids.push(report[0]);
                match report[0] {
                    out::WRITE => w.input(&[input::ACK, 0, 0, out::WRITE, 0]),
                    out::READ => {
                        w.input(&[
                            input::READ_REPLY,
                            0,
                            0,
                            0x50,
                            0,
                            0xFA,
                            0,
                            0,
                            0xA4,
                            0x20,
                            1,
                            0x20,
                        ]);
                    }
                    _ => {}
                }
            }
            now += SEND_GAP;
        }
        assert_eq!(
            ids,
            vec![out::LEDS, out::WRITE, out::WRITE, out::READ, out::MODE]
        );
        // A status report sets the mode again.
        w.input(&[input::STATUS, 0, 0, 0x02, 0, 0, 0xC0]);
        w.pump(now);
        assert_eq!(sent(&rx), vec![vec![out::MODE, 0x00, input::EXTENSION]]);
    }

    #[test]
    fn register_writes_and_reads_are_laid_out_as_the_protocol_says() {
        let write = write_register(EXTENSION_INIT_1, 0x55);
        assert_eq!(&write[..7], &[0x16, 0x04, 0xA4, 0x00, 0xF0, 0x01, 0x55]);
        assert_eq!(write.len(), 22);
        assert_eq!(
            read_registers(EXTENSION_ID, 6),
            vec![0x17, 0x04, 0xA4, 0x00, 0xFA, 0x00, 0x06]
        );
    }

    #[test]
    fn extension_data_becomes_xbox_controls() {
        let report = extension(
            [0x800 + 0x400, 0x800, 0x800 - 0x400, 0x800],
            [0x80 | 0x08, 0x40 | 0x04 | 0x01, 0x02],
        );
        let s = state(&report).unwrap();
        assert_eq!(
            s.buttons,
            button::DPAD_RIGHT | button::GUIDE | button::A | button::DPAD_UP | button::LEFT_STICK
        );
        assert_eq!(s.right_trigger, 255);
        assert_eq!(s.left_trigger, 0);
        assert_eq!(s.left_x, 32767);
        assert_eq!(s.left_y, -32767);
        assert_eq!(s.right_x, 0);
        assert!(state(&[input::STATUS, 0, 0]).is_none());
    }

    #[test]
    fn rumble_rides_in_outputs_and_leds_follow_the_ring() {
        let (tx, rx) = mpsc::channel();
        let mut w = writer(tx);
        let now = Instant::now();
        w.set_rumble(true);
        w.pump(now);
        assert_eq!(sent(&rx), vec![vec![out::RUMBLE, 0x01]]);
        assert_eq!(player_leds(0x07), Some(0x20));
        assert_eq!(player_leds(0x01), None);
        w.set_leds(0x20);
        w.pump(now + SEND_GAP);
        assert_eq!(sent(&rx), vec![vec![out::LEDS, 0x21]]);
    }

    #[test]
    fn zero_rumble_strength_keeps_the_motor_off() {
        let (tx, rx) = mpsc::channel();
        let writer = Arc::new(Mutex::new(writer(tx)));
        let tuning = TuningCell::new(crate::profile::tuning::Tuning {
            rumble: 0,
            ..crate::profile::tuning::Tuning::default()
        });
        let mut handler = Handler {
            writer: writer.clone(),
            tuning: tuning.clone(),
        };
        handler.interrupt_out(2, &[0x00, 0x08, 0x00, 0xFF, 0xFF, 0, 0, 0]);
        assert!(!lock(&writer).rumble);
        tuning.set(crate::profile::tuning::Tuning::default());
        handler.interrupt_out(2, &[0x00, 0x08, 0x00, 0xFF, 0xFF, 0, 0, 0]);
        assert!(lock(&writer).rumble);
        let _ = sent(&rx);
    }

    #[test]
    fn identify_rumbles_lights_all_four_then_gives_the_lights_back() {
        let (tx, rx) = mpsc::channel();
        let mut w = writer(tx);
        w.set_leds(0x20);
        let mut converter = Converter {
            writer: Arc::new(Mutex::new(w)),
            lights_before: None,
        };
        converter.identify(true);
        {
            let w = lock(&converter.writer);
            assert!(w.rumble);
            assert_eq!(w.leds, IDENTIFY_LEDS);
        }
        // All four lights, with the rumble bit.
        assert_eq!(sent(&rx), vec![vec![out::LEDS, 0xF1]]);
        converter.identify(false);
        let w = lock(&converter.writer);
        assert!(!w.rumble);
        assert_eq!(w.leds, 0x20, "the player number again");
    }
}
