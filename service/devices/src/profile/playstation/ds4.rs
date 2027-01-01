//! DualShock 4 (v1 054C:05C4, v2 054C:09CC), presented as the wired DS4
//! (research `docs/research/controllers-playstation.md` §3).
//!
//! - **Input:** Bluetooth report 0x11 (78 bytes, CRC) becomes USB report
//!   0x01 (64 bytes): the 32-byte common block moves 2 bytes earlier, and of
//!   up to 4 touch frames the newest 3 are kept. A pad still in its reduced
//!   mode (report 0x01, 10 bytes) gives sticks, buttons and triggers with no
//!   motion or touch, and is asked again to switch.
//! - **Output:** USB report 0x05 (rumble, lightbar) becomes Bluetooth report
//!   0x11 with its hw_control byte and CRC32, sent only when it changes. An
//!   output at connect switches the pad to full reports.
//! - **Player number:** the light bar takes the player slot's colour
//!   ([`super::lightbar`]) when the slot is given or changes; the host's
//!   own colour, sent later, wins.
//! - **Features:** 0x02 (motion calibration) is built from the pad's own
//!   Bluetooth 0x05, read with `GET_REPORT` at connect, and from ideal values
//!   until then. 0x12 and 0x81 (addresses) are answered locally, 0xA3
//!   (firmware) from the pad. Feature writes are never forwarded: 0x13 and
//!   0x14 would re-pair the pad with another host, 0xF0–0xF3 are PS4 console
//!   authentication.
//!
//! The report descriptor is Blueteeth's own: the same report IDs and sizes as
//! the real one, with the standard gamepad controls DirectInput reads.
//!
//! **As an Xbox 360 controller** ([`build_xbox360`]): the same input
//! conversion, then the USB report is read as Xbox 360 controls
//! ([`super::xbox_state`]). The host's rumble becomes a Bluetooth 0x11
//! that sets only the motors, so the lightbar stays as it is. No features
//! are read: nothing on the Xbox 360 side uses them.

// =============================================================================
// Imports
// =============================================================================

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use log::{debug, info, warn};

use super::{
    address_le, crc_ok, ideal_calibration, lock, put_crc, seed, xbox_state, NOT_TOUCHING,
    SONY_VENDOR_ID, STATUS_UNKNOWN,
};
use crate::console::ConsoleOutput;
use crate::descriptors::{hid_device, DescriptorError, HidDeviceSpec};
use crate::device::{DeviceHandler, ReportType, VirtualDevice};
use crate::passthrough;
use crate::profile::remap::PlayStationLayout;
use crate::profile::tuning::TuningCell;
use crate::touchpad::Pad;
use crate::tunnel::message::{DevConnected, IdSource, Message, PadMotion, ReplyStatus};
use crate::xbox360::{self, Output};

// =============================================================================
// Constants
// =============================================================================

/// DS4 v2, which a DS4 without IDs is taken for.
pub(super) const V2: u16 = 0x09CC;
/// DS4 v1 and v2 product IDs (the same over Bluetooth and USB).
const PRODUCT_IDS: [u16; 2] = [0x05C4, V2];

/// Endpoints of the real controller's HID interface.
pub const IN_ENDPOINT: u8 = 4;
const OUT_ENDPOINT: u8 = 3;
const INTERVAL_MS: u8 = 5;
const BCD_DEVICE: u16 = 0x0100;

/// Report IDs and sizes, report ID included.
#[rustfmt::skip]
mod report {
    pub const USB_INPUT        : u8 = 0x01;
    pub const USB_INPUT_LEN    : usize = 64;
    pub const BT_REDUCED       : u8 = 0x01;
    pub const BT_REDUCED_LEN   : usize = 10;
    pub const BT_FULL          : u8 = 0x11;
    /// Through the 4th touch frame; the CRC follows.
    pub const BT_FULL_MIN_LEN  : usize = 72;
    pub const BT_OUTPUT_LEN    : usize = 78;
    pub const USB_OUTPUT       : u8 = 0x05;
    pub const USB_OUTPUT_LEN   : usize = 32;
    pub const CALIBRATION      : u8 = 0x02;
    pub const CALIBRATION_LEN  : usize = 37;
    pub const BT_CALIBRATION   : u8 = 0x05;
    pub const BT_CALIBRATION_LEN : usize = 41;
    pub const PAIRING          : u8 = 0x12;
    pub const PAIRING_LEN      : usize = 16;
    pub const MAC              : u8 = 0x81;
    pub const MAC_LEN          : usize = 7;
    pub const FIRMWARE         : u8 = 0xA3;
    pub const FIRMWARE_LEN     : usize = 49;
}

/// Bluetooth report 0x11 header: HID data and CRC present, and the report
/// interval in ms (research §3.4).
const HW_CONTROL: u8 = 0xC0 | 4;
/// Output valid flags: rumble, lightbar colour, lightbar blink.
const VALID_ALL: u8 = 0x07;
const VALID_RUMBLE: u8 = 0x01;
const VALID_LIGHTBAR: u8 = 0x02;
/// USB output offset of the light bar colour (red, green, blue).
const LIGHTBAR_AT: usize = 6;
/// USB output offsets of the right (weak) and left (strong) motors.
const WEAK_MOTOR: usize = 4;
const STRONG_MOTOR: usize = 5;
/// The light bar while Identify runs: white.
const IDENTIFY_LIGHTBAR: [u8; 3] = [0xFF, 0xFF, 0xFF];
/// The lightbar until the host sets one: dim blue.
const DEFAULT_LIGHTBAR: [u8; 3] = [0x00, 0x00, 0x40];
/// Status byte 1 bit "dongle: controller disconnected": must be clear, or
/// SDL drops the report.
const STATUS_DISCONNECTED: u8 = 0x04;
/// USB input offset of the battery and cable byte.
const STATUS_AT: usize = 30;
/// Where the USB report has its gyroscope, then its accelerometer.
const MOTION_AT: usize = 13;
/// How tall the touchpad is, in its units.
const TOUCHPAD_HEIGHT: f32 = 942.0;
/// USB input offsets of the tracking bytes of both touch points in each of
/// the 3 touch frames.
const TOUCH_POINTS_AT: [usize; 6] = [35, 39, 44, 48, 53, 57];
/// Ask a pad stuck in reduced mode to switch at most this often.
const SWITCH_RETRY: Duration = Duration::from_secs(1);

/// Feature reports the host may write that are dropped silently: they'd
/// re-pair the controller or are console authentication.
const NEVER_FORWARDED: [u8; 6] = [0x13, 0x14, 0xF0, 0xF1, 0xF2, 0xF3];

/// Blueteeth's DS4 report descriptor: a Game Pad with report 0x01 laid out as
/// the USB DS4's (sticks, hat, 14 buttons, counter, triggers, then motion,
/// touch and status as vendor bytes), output 0x05 and the feature reports
/// PC software reads.
#[rustfmt::skip]
const REPORT_DESCRIPTOR: &[u8] = &[
    0x05, 0x01,             // Usage Page (Generic Desktop)
    0x09, 0x05,             // Usage (Game Pad)
    0xA1, 0x01,             // Collection (Application)
    0x85, 0x01,             //   Report ID 0x01: input, 63 bytes
    0x09, 0x30, 0x09, 0x31, 0x09, 0x32, 0x09, 0x35, // X, Y, Z, Rz
    0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x04,
    0x81, 0x02,             //   Input (Data, Variable, Absolute)
    0x09, 0x39,             //   Usage (Hat Switch): 0-7, 8 released
    0x15, 0x00, 0x25, 0x07, 0x35, 0x00, 0x46, 0x3B, 0x01, 0x65, 0x14,
    0x75, 0x04, 0x95, 0x01,
    0x81, 0x42,             //   Input (Data, Variable, Absolute, Null)
    0x65, 0x00, 0x45, 0x00, //   Unit none, Physical Max 0
    0x05, 0x09, 0x19, 0x01, 0x29, 0x0E, // Buttons 1-14
    0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x0E,
    0x81, 0x02,
    0x06, 0x00, 0xFF, 0x09, 0x20, // Vendor: frame counter, 6 bits
    0x25, 0x3F, 0x75, 0x06, 0x95, 0x01,
    0x81, 0x02,
    0x05, 0x01, 0x09, 0x33, 0x09, 0x34, // Rx, Ry: L2, R2
    0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x02,
    0x81, 0x02,
    0x06, 0x00, 0xFF, 0x09, 0x21, // Vendor: motion, touch, status
    0x95, 0x36,
    0x81, 0x02,
    0x85, 0x05, 0x09, 0x22, 0x95, 0x1F, 0x91, 0x02, // Output 0x05, 31 bytes
    0x85, 0x02, 0x09, 0x24, 0x95, 0x24, 0xB1, 0x02, // Feature 0x02, 36: calibration
    0x85, 0x12, 0x09, 0x25, 0x95, 0x0F, 0xB1, 0x02, // Feature 0x12, 15: pairing info
    0x85, 0x13, 0x09, 0x26, 0x95, 0x16, 0xB1, 0x02, // Feature 0x13, 22: set pairing
    0x85, 0x14, 0x09, 0x27, 0x95, 0x10, 0xB1, 0x02, // Feature 0x14, 16
    0x85, 0x81, 0x09, 0x28, 0x95, 0x06, 0xB1, 0x02, // Feature 0x81, 6: address
    0x85, 0xA3, 0x09, 0x29, 0x95, 0x30, 0xB1, 0x02, // Feature 0xA3, 48: firmware
    0x85, 0xF0, 0x09, 0x2A, 0x95, 0x3F, 0xB1, 0x02, // Feature 0xF0-0xF2: PS4
    0x85, 0xF1, 0x09, 0x2B, 0x95, 0x3F, 0xB1, 0x02, //   authentication
    0x85, 0xF2, 0x09, 0x2C, 0x95, 0x0F, 0xB1, 0x02,
    0xC0,                   // End Collection
];

// =============================================================================
// Types
// =============================================================================

/// What the converter and the virtual device's handler share. It outlives a
/// reconnection: the virtual device stays while the pad is away.
#[derive(Debug, Default)]
struct Shared {
    /// USB feature 0x02, from the pad's Bluetooth 0x05.
    calibration: Option<[u8; report::CALIBRATION_LEN]>,
    /// Feature 0xA3, as the pad sent it.
    firmware: Option<Vec<u8>>,
    /// The host's last output as it was sent on (USB form, at the rumble
    /// strength), to send again when the pad is back.
    host_output: Option<Vec<u8>>,
}

/// Converts a DS4's Bluetooth reports to the wired DS4's.
#[derive(Debug)]
pub struct Converter {
    dev: u8,
    outputs: Sender<Message>,
    shared: Arc<Mutex<Shared>>,
    last_switch: Option<Instant>,
    /// Presented as an Xbox 360 controller, not the wired DS4.
    xbox360: bool,
    /// The light bar colour Blueteeth gives the pad: its player slot's, else
    /// dim blue.
    lightbar: [u8; 3],
    /// The battery and cable byte of the pad's last full report, for
    /// reports that don't carry it.
    status: u8,
    /// How it moved in its last report, if that said.
    motion: Option<PadMotion>,
    /// Where its touchpad is touched, as last said.
    touchpad: Pad,
    /// The pad has just come back: the host's output goes out again once
    /// the player number has been shown, so its light bar still wins.
    host_output_due: bool,
}

/// The virtual Xbox 360 controller's rumble, for a DS4 presented as one.
struct XboxHandler {
    dev: u8,
    outputs: Sender<Message>,
    shared: Arc<Mutex<Shared>>,
    /// The last motor speeds sent (strong, weak), so repeats aren't.
    last: Option<(u8, u8)>,
    /// The rumble strength.
    tuning: TuningCell,
}

/// The virtual DS4's control requests and output.
struct Handler {
    dev: u8,
    outputs: Sender<Message>,
    address: [u8; 6],
    shared: Arc<Mutex<Shared>>,
    /// The last USB output payload sent on, so repeats aren't.
    last_output: Option<Vec<u8>>,
    /// The rumble strength.
    tuning: TuningCell,
}

// =============================================================================
// Public API
// =============================================================================

/// Whether `dev` is a DualShock 4.
pub fn matches(dev: &DevConnected) -> bool {
    dev.id_source == IdSource::UsbIf
        && dev.vendor_id == SONY_VENDOR_ID
        && PRODUCT_IDS.contains(&dev.product_id)
}

/// The virtual wired DS4 and its converter. Also sends the output that
/// switches the pad to full reports.
///
/// # Errors
/// [`DescriptorError`] only if the built-in descriptors are inconsistent.
pub fn build(
    dev: &DevConnected,
    outputs: Sender<Message>,
    tuning: TuningCell,
) -> Result<(VirtualDevice, Converter), DescriptorError> {
    let shared = Arc::new(Mutex::new(Shared::default()));
    let descriptors = hid_device(HidDeviceSpec {
        vendor_id: SONY_VENDOR_ID,
        product_id: dev.product_id,
        bcd_device: BCD_DEVICE,
        max_power_ma: 500,
        in_endpoint: IN_ENDPOINT,
        out_endpoint: OUT_ENDPOINT,
        interval_ms: INTERVAL_MS,
        strings: [
            "Blueteeth".into(),
            passthrough::product_name(dev),
            passthrough::serial(dev),
        ],
        report_descriptor: REPORT_DESCRIPTOR,
    })?;
    let handler = Handler {
        dev: dev.dev,
        outputs: outputs.clone(),
        address: dev.address,
        shared: shared.clone(),
        last_output: None,
        tuning,
    };
    let mut converter = Converter {
        dev: dev.dev,
        outputs,
        shared,
        last_switch: None,
        xbox360: false,
        lightbar: DEFAULT_LIGHTBAR,
        status: STATUS_UNKNOWN,
        motion: None,
        touchpad: Pad::default(),
        host_output_due: false,
    };
    converter.switch_to_full_reports(Instant::now());
    Ok((
        VirtualDevice::new(descriptors, Box::new(handler)),
        converter,
    ))
}

/// A virtual Xbox 360 controller for the DS4, and its converter. Also
/// sends the output that switches the pad to full reports.
///
/// # Errors
/// [`DescriptorError`] only if the built-in descriptors are inconsistent.
pub fn build_xbox360(
    dev: &DevConnected,
    outputs: Sender<Message>,
    tuning: TuningCell,
) -> Result<(VirtualDevice, Converter), DescriptorError> {
    let shared = Arc::new(Mutex::new(Shared::default()));
    let handler = XboxHandler {
        dev: dev.dev,
        outputs: outputs.clone(),
        shared: shared.clone(),
        last: None,
        tuning,
    };
    let device = xbox360::device(
        "DualShock 4 (Blueteeth)",
        &passthrough::serial(dev),
        Box::new(handler),
    )?;
    let mut converter = Converter {
        dev: dev.dev,
        outputs,
        shared,
        last_switch: None,
        xbox360: true,
        lightbar: DEFAULT_LIGHTBAR,
        status: STATUS_UNKNOWN,
        motion: None,
        touchpad: Pad::default(),
        host_output_due: false,
    };
    converter.switch_to_full_reports(Instant::now());
    Ok((device, converter))
}

impl Converter {
    /// The converter for the same pad connected again (`dev`), for the
    /// virtual device it left: switches the pad to full reports and sends
    /// the host's last output again, which the pad has forgotten and the
    /// host won't repeat.
    pub fn rejoin(&self, dev: &DevConnected, outputs: Sender<Message>) -> Self {
        let mut converter = Self {
            dev: dev.dev,
            outputs,
            shared: self.shared.clone(),
            last_switch: None,
            xbox360: self.xbox360,
            lightbar: self.lightbar,
            status: self.status,
            motion: None,
            touchpad: Pad::default(),
            host_output_due: true,
        };
        converter.switch_to_full_reports(Instant::now());
        converter.send_host_output();
        converter
    }

    /// Sends the host's last output again, if there was one.
    fn send_host_output(&self) {
        if let Some(usb) = &lock(&self.shared).host_output {
            let _ = self.outputs.send(Message::OutputReport {
                dev: self.dev,
                report_type: 2,
                report: output_to_bt(usb),
            });
        }
    }

    /// The USB endpoint and report for a Bluetooth input report, if any.
    pub fn input(&mut self, bt: &[u8]) -> Option<(u8, Vec<u8>)> {
        let usb = match (bt.first()?, bt.len()) {
            (&report::BT_FULL, len) if len >= report::BT_FULL_MIN_LEN => {
                let usb = full_to_usb(bt)?;
                self.status = usb[STATUS_AT];
                let calibration = lock(&self.shared).calibration;
                let calibration = calibration.as_ref().map(|c| &c[..]);
                self.motion = super::pad_motion(&usb[MOTION_AT..], calibration);
                // The newest of its frames. Without one, nothing changed.
                let frames = usize::from(usb[33]);
                let at = 26 + 9 * frames;
                let touches = usb.get(at..at + 8).filter(|_| frames > 0);
                let pad = Pad::read(
                    touches,
                    TOUCHPAD_HEIGHT,
                    usb[7] & 2 != 0,
                    usb[6] & 0x10 != 0,
                );
                self.touchpad = if frames > 0 {
                    pad
                } else {
                    self.touchpad.with_buttons_of(pad)
                };
                usb
            }
            (&report::BT_REDUCED, len) if len >= report::BT_REDUCED_LEN => {
                self.switch_to_full_reports(Instant::now());
                self.motion = None;
                self.touchpad = Pad::default();
                reduced_to_usb(bt, self.status)
            }
            _ => return None,
        };
        if self.xbox360 {
            return Some((xbox360::IN_ENDPOINT, usb_to_xbox(&usb).report().to_vec()));
        }
        Some((IN_ENDPOINT, usb))
    }

    /// The wired report that releases everything (sticks centred, no
    /// buttons, triggers up, no touch): sent while the pad is away for a
    /// moment, so nothing stays held. The battery stays as last reported.
    #[must_use]
    pub fn neutral(&self) -> (u8, Vec<u8>) {
        (IN_ENDPOINT, reduced_to_usb(&NEUTRAL_BT, self.status))
    }

    /// How the pad moves, for a console.
    pub fn motion(&self) -> Option<PadMotion> {
        self.motion
    }

    /// Its touchpad, as last said.
    pub fn touchpad(&self) -> Pad {
        self.touchpad
    }

    /// Short name of the presentation, for logs.
    pub fn family(&self) -> &'static str {
        if self.xbox360 {
            "Xbox 360 controller, from DualShock 4"
        } else {
            "DualShock 4"
        }
    }

    /// Whether the DS4 is presented as an Xbox 360 controller.
    pub fn is_xbox360(&self) -> bool {
        self.xbox360
    }

    /// Reports to read from the pad at connect: calibration and firmware
    /// (as an Xbox 360 controller only the calibration, for a console).
    pub fn wanted_reports(&self) -> Vec<(u8, u8)> {
        if self.xbox360 {
            return vec![(3, report::BT_CALIBRATION)];
        }
        vec![(3, report::BT_CALIBRATION), (3, report::FIRMWARE)]
    }

    /// Keeps what the pad answered to [`Self::wanted_reports`].
    pub fn report_reply(&mut self, report_id: u8, status: ReplyStatus, bytes: &[u8]) {
        if status != ReplyStatus::Ok {
            info!(
                "dev {}: DS4 feature 0x{report_id:02x} not read ({status:?})",
                self.dev
            );
            return;
        }
        let mut shared = lock(&self.shared);
        match report_id {
            report::BT_CALIBRATION => match calibration_from_bt(bytes) {
                Some(calibration) => shared.calibration = Some(calibration),
                None => warn!(
                    "dev {}: DS4 calibration unreadable; using ideal values",
                    self.dev
                ),
            },
            report::FIRMWARE if bytes.len() >= report::FIRMWARE_LEN => {
                shared.firmware = Some(bytes[..report::FIRMWARE_LEN].to_vec());
            }
            _ => {}
        }
    }

    /// Sends the output that makes the pad send full reports, unless one
    /// went out in the last second.
    fn switch_to_full_reports(&mut self, now: Instant) {
        if self
            .last_switch
            .is_some_and(|sent| now.duration_since(sent) < SWITCH_RETRY)
        {
            return;
        }
        self.last_switch = Some(now);
        let mut usb = vec![0u8; report::USB_OUTPUT_LEN];
        usb[0] = report::USB_OUTPUT;
        usb[1] = VALID_ALL;
        usb[LIGHTBAR_AT..LIGHTBAR_AT + 3].copy_from_slice(&self.lightbar);
        let _ = self.outputs.send(Message::OutputReport {
            dev: self.dev,
            report_type: 2,
            report: output_to_bt(&usb),
        });
    }

    /// Shows a player's `colour` on the light bar, touching nothing else
    /// (rumble stays).
    pub fn show_player(&mut self, colour: [u8; 3]) {
        self.lightbar = colour;
        let usb = lightbar_output(self.lightbar);
        let _ = self.outputs.send(Message::OutputReport {
            dev: self.dev,
            report_type: 2,
            report: output_to_bt(&usb),
        });
        if std::mem::take(&mut self.host_output_due) {
            self.send_host_output();
        }
    }

    /// Identify: rumbles the pad (`on`) or stops it, and as the wired DS4
    /// also flashes the light bar white, then gives it back its colour.
    /// Through the same output as the host's rumble, at a fixed strength.
    pub fn identify(&mut self, on: bool) {
        let mut usb = vec![0u8; report::USB_OUTPUT_LEN];
        usb[0] = report::USB_OUTPUT;
        usb[1] = VALID_RUMBLE;
        if on {
            usb[WEAK_MOTOR] = crate::profile::IDENTIFY_SPEED;
            usb[STRONG_MOTOR] = crate::profile::IDENTIFY_SPEED;
        }
        if !self.xbox360 {
            usb[1] |= VALID_LIGHTBAR;
            let colour = if on { IDENTIFY_LIGHTBAR } else { self.lightbar };
            usb[LIGHTBAR_AT..LIGHTBAR_AT + 3].copy_from_slice(&colour);
        }
        let _ = self.outputs.send(Message::OutputReport {
            dev: self.dev,
            report_type: 2,
            report: output_to_bt(&usb),
        });
    }
}

// =============================================================================
// Helpers: conversion
// =============================================================================

/// Bluetooth 0x11 to USB 0x01 (research §3.9). `None` if the pad says the
/// report holds no HID data.
fn full_to_usb(bt: &[u8]) -> Option<Vec<u8>> {
    if bt[1] & 0x80 == 0 {
        return None;
    }
    let mut usb = vec![0u8; report::USB_INPUT_LEN];
    usb[0] = report::USB_INPUT;
    usb[1..33].copy_from_slice(&bt[3..35]);
    usb[31] &= !STATUS_DISCONNECTED;
    // Touch frames: USB has room for 3 of Bluetooth's 4; keep the newest.
    let frames = bt[35];
    usb[33] = frames.min(3);
    let first = if frames >= 4 { 45 } else { 36 };
    usb[34..61].copy_from_slice(&bt[first..first + 27]);
    Some(usb)
}

/// A neutral Bluetooth reduced report (DS4 order): sticks centred, hat
/// released, no buttons, triggers up.
const NEUTRAL_BT: [u8; 10] = [0x01, 0x80, 0x80, 0x80, 0x80, 0x08, 0, 0, 0, 0];

/// Reduced Bluetooth 0x01 (sticks, buttons, triggers) to USB 0x01, with no
/// motion or touch. It doesn't carry the battery: `status` is that byte.
/// SDL reads the first touch frame whatever the frame count says, so each
/// point also says it isn't touching.
fn reduced_to_usb(bt: &[u8], status: u8) -> Vec<u8> {
    let mut usb = vec![0u8; report::USB_INPUT_LEN];
    usb[0] = report::USB_INPUT;
    usb[1..report::BT_REDUCED_LEN].copy_from_slice(&bt[1..report::BT_REDUCED_LEN]);
    usb[STATUS_AT] = status;
    for at in TOUCH_POINTS_AT {
        usb[at] = NOT_TOUCHING;
    }
    usb
}

/// Where the wired report has its buttons and triggers.
pub(crate) const LAYOUT: PlayStationLayout = PlayStationLayout {
    buttons: 5,
    triggers: 8,
};

/// The Xbox 360 controls in a USB 0x01 report (sticks, three button bytes,
/// then L2 and R2).
pub(crate) fn usb_to_xbox(usb: &[u8]) -> xbox360::State {
    let byte = |i: usize| usb.get(i).copied().unwrap_or(0);
    xbox_state(
        [byte(1), byte(2), byte(3), byte(4)],
        [byte(8), byte(9)],
        [byte(5), byte(6), byte(7)],
    )
}

/// USB output 0x05 to Bluetooth 0x11 (research §3.10). Short writes are
/// zero-filled.
fn output_to_bt(usb: &[u8]) -> Vec<u8> {
    let mut bt = vec![0u8; report::BT_OUTPUT_LEN];
    bt[0] = report::BT_FULL;
    bt[1] = HW_CONTROL;
    let payload = &usb[1..usb.len().min(report::USB_OUTPUT_LEN)];
    bt[3..3 + payload.len()].copy_from_slice(payload);
    put_crc(seed::OUTPUT, &mut bt);
    bt
}

/// A USB output that sets only the light bar.
fn lightbar_output(colour: [u8; 3]) -> Vec<u8> {
    let mut usb = vec![0u8; report::USB_OUTPUT_LEN];
    usb[0] = report::USB_OUTPUT;
    usb[1] = VALID_LIGHTBAR;
    usb[LIGHTBAR_AT..LIGHTBAR_AT + 3].copy_from_slice(&colour);
    usb
}

/// The pad's Bluetooth calibration (0x05) as USB feature 0x02: the gyro
/// plus/minus words are in a different order (research §3.6). `None` if
/// it's short or its CRC is wrong.
fn calibration_from_bt(bt: &[u8]) -> Option<[u8; report::CALIBRATION_LEN]> {
    let bt = bt.get(..report::BT_CALIBRATION_LEN)?;
    if bt[0] != report::BT_CALIBRATION || !crc_ok(seed::FEATURE, bt) {
        return None;
    }
    let mut usb = [0u8; report::CALIBRATION_LEN];
    usb[0] = report::CALIBRATION;
    usb[1..9].copy_from_slice(&bt[1..9]); // biases, pitch plus
    usb[9..11].copy_from_slice(&bt[13..15]); // pitch minus
    usb[11..13].copy_from_slice(&bt[9..11]); // yaw plus
    usb[13..15].copy_from_slice(&bt[15..17]); // yaw minus
    usb[15..17].copy_from_slice(&bt[11..13]); // roll plus
    usb[17..37].copy_from_slice(&bt[17..37]); // roll minus, speed, accel
    Some(usb)
}

// =============================================================================
// Helpers: the virtual device
// =============================================================================

impl Handler {
    fn send_output(&mut self, usb: &[u8]) {
        if usb.first() != Some(&report::USB_OUTPUT) {
            return;
        }
        if self.last_output.as_deref() == Some(usb) {
            return;
        }
        self.last_output = Some(usb.to_vec());
        let mut usb = usb.to_vec();
        let tuning = self.tuning.get();
        for motor in [WEAK_MOTOR, STRONG_MOTOR] {
            if let Some(speed) = usb.get_mut(motor) {
                *speed = tuning.motor(*speed);
            }
        }
        lock(&self.shared).host_output = Some(usb.clone());
        let _ = self.outputs.send(Message::OutputReport {
            dev: self.dev,
            report_type: 2,
            report: output_to_bt(&usb),
        });
    }
}

impl DeviceHandler for XboxHandler {
    fn interrupt_out(&mut self, _endpoint: u8, data: &[u8]) {
        let Some(Output::Rumble { strong, weak }) = xbox360::parse_output(data) else {
            return;
        };
        let tuning = self.tuning.get();
        let (strong, weak) = (tuning.motor(strong), tuning.motor(weak));
        if self.last == Some((strong, weak)) {
            return;
        }
        self.last = Some((strong, weak));
        let mut usb = [0u8; report::USB_OUTPUT_LEN];
        usb[0] = report::USB_OUTPUT;
        usb[1] = VALID_RUMBLE;
        usb[WEAK_MOTOR] = weak;
        usb[STRONG_MOTOR] = strong;
        lock(&self.shared).host_output = Some(usb.to_vec());
        let _ = self.outputs.send(Message::OutputReport {
            dev: self.dev,
            report_type: 2,
            report: output_to_bt(&usb),
        });
    }

    /// The console's player number is the light bar's colour.
    fn console_output(&mut self, output: ConsoleOutput) {
        if let Some(colour) = output.light_colour() {
            let _ = self.outputs.send(Message::OutputReport {
                dev: self.dev,
                report_type: 2,
                report: output_to_bt(&lightbar_output(colour)),
            });
        } else if let Some(message) = output.for_xbox360() {
            self.interrupt_out(xbox360::OUT_ENDPOINT, &message);
        }
    }
}

impl DeviceHandler for Handler {
    fn get_report(&mut self, _interface: u8, report_type: ReportType, id: u8) -> Option<Vec<u8>> {
        if report_type != ReportType::Feature {
            return None;
        }
        let address = address_le(&self.address);
        match id {
            report::CALIBRATION => Some(lock(&self.shared).calibration.map_or_else(
                || ideal_calibration(report::CALIBRATION, report::CALIBRATION_LEN),
                |c| c.to_vec(),
            )),
            report::PAIRING => {
                // Controller address, class of device, host address (the
                // node's isn't known here: zeros).
                let mut answer = vec![0u8; report::PAIRING_LEN];
                answer[0] = report::PAIRING;
                answer[1..7].copy_from_slice(&address);
                answer[7..10].copy_from_slice(&[0x08, 0x25, 0x00]);
                Some(answer)
            }
            report::MAC => {
                let mut answer = vec![report::MAC];
                answer.extend_from_slice(&address);
                debug_assert_eq!(answer.len(), report::MAC_LEN);
                Some(answer)
            }
            report::FIRMWARE => lock(&self.shared).firmware.clone(),
            _ => None,
        }
    }

    fn set_report(&mut self, _interface: u8, report_type: ReportType, id: u8, data: &[u8]) {
        match report_type {
            ReportType::Output => self.send_output(data),
            _ if NEVER_FORWARDED.contains(&id) => {
                info!(
                    "dev {}: DS4 feature 0x{id:02x} write dropped (pairing)",
                    self.dev
                );
            }
            _ => debug!("dev {}: DS4 feature 0x{id:02x} write dropped", self.dev),
        }
    }

    fn interrupt_out(&mut self, _endpoint: u8, data: &[u8]) {
        self.send_output(data);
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
    use crate::descriptors::served;
    use crate::hid_report::InputMap;
    use crate::tunnel::message::Transport;

    fn ds4() -> DevConnected {
        DevConnected {
            dev: 3,
            transport: Transport::Classic,
            address_type: 0,
            address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1],
            id_source: IdSource::UsbIf,
            vendor_id: SONY_VENDOR_ID,
            product_id: 0x09CC,
            version: 0x0100,
            name: "Wireless Controller".to_owned(),
            descriptor: vec![0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0xC0],
        }
    }

    fn built() -> (VirtualDevice, Converter, mpsc::Receiver<Message>) {
        let (tx, rx) = mpsc::channel();
        let (device, converter) = build(&ds4(), tx, TuningCell::default()).unwrap();
        (device, converter, rx)
    }

    fn sent(rx: &mpsc::Receiver<Message>) -> Vec<Vec<u8>> {
        rx.try_iter()
            .map(|m| match m {
                Message::OutputReport {
                    dev: 3,
                    report_type: 2,
                    report,
                } => report,
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    /// A full Bluetooth 0x11 report with a CRC: `common` is the 32-byte
    /// block, touch frame n (1-4) filled with byte n.
    fn bt_full(common: &[u8; 32], frames: u8) -> Vec<u8> {
        let mut bt = vec![0u8; 78];
        bt[0] = 0x11;
        bt[1] = 0xC0;
        bt[3..35].copy_from_slice(common);
        bt[35] = frames;
        for n in 0..4u8 {
            let at = 36 + 9 * usize::from(n);
            bt[at..at + 9].fill(n + 1);
        }
        put_crc(seed::INPUT, &mut bt);
        bt
    }

    #[test]
    fn recognises_both_ds4s_only() {
        assert!(matches(&ds4()));
        assert!(matches(&DevConnected {
            product_id: 0x05C4,
            ..ds4()
        }));
        assert!(!matches(&DevConnected {
            product_id: 0x0CE6,
            ..ds4()
        }));
        assert!(!matches(&DevConnected {
            id_source: IdSource::BluetoothSig,
            ..ds4()
        }));
    }

    #[test]
    fn descriptor_is_a_64_byte_gamepad() {
        let map = InputMap::parse(REPORT_DESCRIPTOR).unwrap();
        assert_eq!(map.applications, vec![(1, 5)]);
        assert_eq!(map.input_ids, vec![1]);
        let bits: u32 = map
            .fields
            .iter()
            .map(|f| f.bit_offset + f.bit_size)
            .max()
            .unwrap();
        assert_eq!(bits, 63 * 8);
        assert!(map.feature_ids.contains(&0x02) && map.feature_ids.contains(&0x12));
    }

    #[test]
    fn connecting_switches_the_pad_to_full_reports() {
        let (_device, _converter, rx) = built();
        let reports = sent(&rx);
        assert_eq!(reports.len(), 1);
        let bt = &reports[0];
        assert_eq!(bt.len(), 78);
        assert_eq!(&bt[..4], &[0x11, 0xC4, 0x00, 0x07]);
        assert_eq!(&bt[8..11], &DEFAULT_LIGHTBAR);
        assert!(crc_ok(seed::OUTPUT, bt));
    }

    #[test]
    fn a_player_slot_sets_only_the_light_bar_colour() {
        let (_device, mut converter, rx) = built();
        sent(&rx); // the switch to full reports
        converter.show_player(crate::profile::playstation::lightbar(2));
        let reports = sent(&rx);
        assert_eq!(reports.len(), 1);
        // Light bar colour flag only: the motors aren't touched.
        assert_eq!(
            &reports[0][..11],
            &[0x11, 0xC4, 0, VALID_LIGHTBAR, 0, 0, 0, 0, 0xC0, 0x00, 0x00]
        );
        assert!(crc_ok(seed::OUTPUT, &reports[0]));
        // Asking again for full reports keeps the player's colour.
        converter.last_switch = None;
        converter.input(&[0x01, 0x80, 0x80, 0x80, 0x80, 0x08, 0, 0, 0, 0]);
        let reports = sent(&rx);
        assert_eq!(reports[0][3], VALID_ALL);
        assert_eq!(&reports[0][8..11], &[0xC0, 0x00, 0x00]);
        // As an Xbox 360 controller too: no game sets it then.
        let (tx, rx) = mpsc::channel();
        let (_device, mut xbox) = build_xbox360(&ds4(), tx, TuningCell::default()).unwrap();
        sent(&rx);
        xbox.show_player([1, 2, 3]);
        let reports = sent(&rx);
        assert_eq!(reports.len(), 1);
        assert!(reports[0].windows(3).any(|part| part == [1, 2, 3]));
    }

    #[test]
    fn full_report_becomes_usb_with_the_newest_touches() {
        let (_device, mut converter, _rx) = built();
        let mut common = [0u8; 32];
        for (i, b) in common.iter_mut().enumerate() {
            *b = i as u8 + 0x40;
        }
        common[30] |= STATUS_DISCONNECTED; // status1 (USB 31)
        let (endpoint, usb) = converter.input(&bt_full(&common, 4)).unwrap();
        assert_eq!(endpoint, IN_ENDPOINT);
        assert_eq!(usb.len(), 64);
        assert_eq!(usb[0], 0x01);
        assert_eq!(&usb[1..31], &common[..30]);
        assert_eq!(usb[31] & STATUS_DISCONNECTED, 0);
        assert_eq!(usb[33], 3);
        assert_eq!(&usb[34..43], &[2; 9]); // frames 2, 3, 4
        assert_eq!(&usb[52..61], &[4; 9]);

        let (_, usb) = converter.input(&bt_full(&common, 1)).unwrap();
        assert_eq!((usb[33], usb[34]), (1, 1)); // frames 1-3
    }

    #[test]
    fn reduced_report_gives_controls_and_asks_again_later() {
        let (_device, mut converter, rx) = built();
        sent(&rx);
        let bt = [0x01, 0x10, 0x20, 0x30, 0x40, 0x28, 0x01, 0x04, 0xFF, 0x00];
        let (_, usb) = converter.input(&bt).unwrap();
        assert_eq!(&usb[..10], &bt);
        let rest = |i: &usize| !TOUCH_POINTS_AT.contains(i) && *i != STATUS_AT;
        assert!((10..64).filter(rest).all(|i| usb[i] == 0));
        assert!(sent(&rx).is_empty()); // asked less than a second ago
        converter.last_switch = Instant::now().checked_sub(SWITCH_RETRY);
        converter.input(&bt).unwrap();
        assert_eq!(sent(&rx).len(), 1);
        assert!(converter.input(&[0x11, 0x80]).is_none()); // too short
    }

    #[test]
    fn reports_without_touch_or_battery_say_not_touching_and_the_last_battery() {
        let (_device, mut converter, _rx) = built();
        let points = |usb: &[u8]| TOUCH_POINTS_AT.map(|at| usb[at] & 0x80);
        let reduced = [0x01, 0x80, 0x80, 0x80, 0x80, 0x08, 0, 0, 0, 0];
        for usb in [converter.input(&reduced).unwrap().1, converter.neutral().1] {
            assert_eq!(points(&usb), [0x80; 6]);
            assert_eq!(usb[STATUS_AT], STATUS_UNKNOWN, "not an empty battery");
        }
        let mut common = [0u8; 32];
        common[STATUS_AT - 1] = 0x06;
        converter.input(&bt_full(&common, 0)).unwrap();
        assert_eq!(converter.neutral().1[STATUS_AT], 0x06);
        assert_eq!(converter.input(&reduced).unwrap().1[STATUS_AT], 0x06);
    }

    #[test]
    fn host_output_becomes_bluetooth_once_per_change() {
        let (tx, rx) = mpsc::channel();
        let mut handler = Handler {
            dev: 3,
            outputs: tx,
            address: ds4().address,
            shared: Arc::default(),
            last_output: None,
            tuning: TuningCell::default(),
        };
        // Rumble 0x10 (weak) 0x80 (strong), lightbar red.
        let mut usb = vec![0u8; 32];
        usb[..9].copy_from_slice(&[0x05, 0x03, 0, 0, 0x10, 0x80, 0xFF, 0, 0]);
        handler.interrupt_out(OUT_ENDPOINT, &usb);
        handler.interrupt_out(OUT_ENDPOINT, &usb);
        handler.set_report(0, ReportType::Output, 5, &usb);
        let reports = sent(&rx);
        assert_eq!(reports.len(), 1);
        assert_eq!(
            &reports[0][..11],
            &[0x11, 0xC4, 0, 0x03, 0, 0, 0x10, 0x80, 0xFF, 0, 0]
        );
        assert!(crc_ok(seed::OUTPUT, &reports[0]));
    }

    #[test]
    fn as_xbox360_reads_the_controls_and_sends_only_rumble() {
        let (tx, rx) = mpsc::channel();
        let (device, mut converter) = build_xbox360(&ds4(), tx, TuningCell::default()).unwrap();
        let exported = device.exported("1-1", 1, 1);
        assert_eq!((exported.vendor_id, exported.product_id), (0x045E, 0x028E));
        assert_eq!(converter.family(), "Xbox 360 controller, from DualShock 4");
        assert_eq!(converter.wanted_reports(), vec![(3, 0x05)]);
        assert_eq!(sent(&rx).len(), 1); // the switch to full reports

        // Full report: left stick full left and up, cross + hat east,
        // Options, PS, L2 half.
        let mut common = [0u8; 32];
        common[..4].copy_from_slice(&[0x00, 0x00, 0x80, 0x80]);
        common[4] = 0x20 | 0x02;
        common[5] = 0x20;
        common[6] = 0x01;
        common[7] = 0x80;
        let (endpoint, report) = converter.input(&bt_full(&common, 0)).unwrap();
        assert_eq!(endpoint, xbox360::IN_ENDPOINT);
        let expected = xbox360::State {
            buttons: xbox360::button::A
                | xbox360::button::DPAD_RIGHT
                | xbox360::button::START
                | xbox360::button::GUIDE,
            left_trigger: 0x80,
            left_x: -32768,
            left_y: 32767,
            ..Default::default()
        };
        assert_eq!(report, expected.report().to_vec());
        // A reduced report too.
        let bt = [0x01, 0x80, 0x80, 0x80, 0x80, 0x08, 0x02, 0x00, 0x00, 0xFF];
        let (_, report) = converter.input(&bt).unwrap();
        let expected = xbox360::State {
            buttons: xbox360::button::RB,
            right_trigger: 0xFF,
            ..Default::default()
        };
        assert_eq!(report, expected.report().to_vec());

        let (tx, rx) = mpsc::channel();
        let mut handler = XboxHandler {
            dev: 3,
            outputs: tx,
            shared: Arc::default(),
            last: None,
            tuning: TuningCell::default(),
        };
        handler.interrupt_out(2, &[0x00, 0x08, 0x00, 0xC0, 0x30, 0, 0, 0]);
        handler.interrupt_out(2, &[0x00, 0x08, 0x00, 0xC0, 0x30, 0, 0, 0]);
        handler.interrupt_out(2, &[0x01, 0x03, 0x06]); // LEDs: ignored
        let reports = sent(&rx);
        assert_eq!(reports.len(), 1);
        // Only the rumble flag; weak (right) then strong (left) motor.
        assert_eq!(
            &reports[0][..9],
            &[0x11, 0xC4, 0, 0x01, 0, 0, 0x30, 0xC0, 0]
        );
        assert!(crc_ok(seed::OUTPUT, &reports[0]));
    }

    #[test]
    fn rumble_strength_scales_both_motors_in_both_presentations() {
        let quarter = TuningCell::new(crate::profile::tuning::Tuning {
            rumble: 25,
            ..crate::profile::tuning::Tuning::default()
        });
        let (tx, rx) = mpsc::channel();
        let mut handler = Handler {
            dev: 3,
            outputs: tx,
            address: ds4().address,
            shared: Arc::default(),
            last_output: None,
            tuning: quarter.clone(),
        };
        let mut usb = vec![0u8; 32];
        usb[..9].copy_from_slice(&[0x05, 0x03, 0, 0, 0x40, 0xFF, 0xFF, 0, 0]);
        handler.interrupt_out(OUT_ENDPOINT, &usb);
        let reports = sent(&rx);
        // Weak 0x40 → 0x10, strong 0xFF → 0x40; the light bar untouched.
        assert_eq!(
            &reports[0][..9],
            &[0x11, 0xC4, 0, 0x03, 0, 0, 0x10, 0x40, 0xFF]
        );
        assert!(crc_ok(seed::OUTPUT, &reports[0]));

        let (tx, rx) = mpsc::channel();
        let mut xbox = XboxHandler {
            dev: 3,
            outputs: tx,
            shared: Arc::default(),
            last: None,
            tuning: quarter,
        };
        xbox.interrupt_out(2, &[0x00, 0x08, 0x00, 0xFF, 0x40, 0, 0, 0]);
        assert_eq!(&sent(&rx)[0][..8], &[0x11, 0xC4, 0, 0x01, 0, 0, 0x10, 0x40]);
    }

    #[test]
    fn identify_rumbles_and_flashes_the_light_bar_then_restores_it() {
        let (_device, mut converter, rx) = built();
        let _ = sent(&rx);
        converter.show_player(crate::profile::playstation::lightbar(2));
        converter.identify(true);
        converter.identify(false);
        let reports = sent(&rx);
        assert_eq!(reports.len(), 3);
        // Rumble and light bar flags; both motors; white.
        assert_eq!(
            &reports[1][..11],
            &[0x11, 0xC4, 0, 0x03, 0, 0, 200, 200, 0xFF, 0xFF, 0xFF]
        );
        // Motors off, player 2's red back.
        assert_eq!(
            &reports[2][..11],
            &[0x11, 0xC4, 0, 0x03, 0, 0, 0, 0, 0xC0, 0x00, 0x00]
        );
        assert!(reports.iter().all(|r| crc_ok(seed::OUTPUT, r)));
        // As an Xbox 360 controller: rumble only.
        let (tx, rx) = mpsc::channel();
        let (_device, mut xbox) = build_xbox360(&ds4(), tx, TuningCell::default()).unwrap();
        let _ = sent(&rx);
        xbox.identify(true);
        assert_eq!(
            &sent(&rx)[0][..11],
            &[0x11, 0xC4, 0, 0x01, 0, 0, 200, 200, 0, 0, 0]
        );
    }

    #[test]
    fn calibration_comes_from_the_pad_once_read() {
        let (_device, mut converter, _rx) = built();
        let mut handler = Handler {
            dev: 3,
            outputs: mpsc::channel().0,
            address: ds4().address,
            shared: converter.shared.clone(),
            last_output: None,
            tuning: TuningCell::default(),
        };
        let ideal = handler.get_report(0, ReportType::Feature, 0x02).unwrap();
        assert_eq!(ideal.len(), 37);
        assert_eq!(&ideal[7..11], &[0xC0, 0x21, 0x40, 0xDE]); // +8640, -8640

        // Bluetooth 0x05: word n (1-18) holds n, then the CRC.
        let mut bt = vec![0u8; 41];
        bt[0] = 0x05;
        for n in 1..=18u8 {
            bt[2 * usize::from(n) - 1] = n;
        }
        put_crc(seed::FEATURE, &mut bt);
        converter.report_reply(0x05, ReplyStatus::Ok, &bt);
        let usb = handler.get_report(0, ReportType::Feature, 0x02).unwrap();
        let words: Vec<u8> = (0..18).map(|i| usb[1 + 2 * i]).collect();
        // BT order: ..., pitch+ (4), yaw+ (5), roll+ (6), pitch- (7), yaw- (8).
        assert_eq!(
            words,
            vec![1, 2, 3, 4, 7, 5, 8, 6, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18]
        );

        // A bad CRC keeps what was there.
        bt[3] ^= 1;
        converter.report_reply(0x05, ReplyStatus::Ok, &bt);
        assert_eq!(
            handler.get_report(0, ReportType::Feature, 0x02).unwrap(),
            usb
        );
    }

    #[test]
    fn addresses_are_answered_and_pairing_writes_dropped() {
        let (tx, rx) = mpsc::channel();
        let mut handler = Handler {
            dev: 3,
            outputs: tx,
            address: ds4().address,
            shared: Arc::default(),
            last_output: None,
            tuning: TuningCell::default(),
        };
        let pairing = handler.get_report(0, ReportType::Feature, 0x12).unwrap();
        assert_eq!(
            pairing,
            vec![0x12, 0xA1, 0x00, 0x00, 0xC1, 0xCD, 0x28, 0x08, 0x25, 0x00, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            handler
                .get_report(0, ReportType::Feature, 0x81)
                .unwrap()
                .len(),
            7
        );
        assert!(handler.get_report(0, ReportType::Feature, 0xA3).is_none()); // not read yet
        assert!(handler.get_report(0, ReportType::Feature, 0xF1).is_none());
        handler.set_report(0, ReportType::Feature, 0x13, &[0x13; 23]);
        handler.set_report(0, ReportType::Feature, 0x14, &[0x14; 17]);
        assert!(rx.try_iter().next().is_none());
    }

    #[test]
    fn serves_its_descriptors_unchanged() {
        let mut device = built().0;
        let served = served::read(&mut device);
        #[rustfmt::skip]
        let device_descriptor: [u8; 18] = [0x12, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x40, 0x4C, 0x05, 0xCC, 0x09, 0x00, 0x01, 0x01, 0x02, 0x03, 0x01];
        #[rustfmt::skip]
        let configuration: [u8; 41] = [0x09, 0x02, 0x29, 0x00, 0x01, 0x01, 0x00, 0x80, 0xFA, 0x09, 0x04, 0x00, 0x00, 0x02, 0x03, 0x00, 0x00, 0x00, 0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0xB8, 0x00, 0x07, 0x05, 0x84, 0x03, 0x40, 0x00, 0x05, 0x07, 0x05, 0x03, 0x03, 0x40, 0x00, 0x05];
        #[rustfmt::skip]
        let hid: [u8; 9] = [0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0xB8, 0x00];
        assert_eq!(served.device, device_descriptor);
        assert_eq!(served.configuration, configuration);
        assert_eq!(served.hid, hid);
        assert_eq!(served.report, REPORT_DESCRIPTOR);
        assert_eq!(
            served.strings,
            ["Blueteeth", "Wireless Controller", "28CDC10000A1"]
        );
    }
}
