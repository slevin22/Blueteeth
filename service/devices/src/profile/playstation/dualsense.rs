//! DualSense (054C:0CE6) and DualSense Edge (054C:0DF2), presented as the
//! wired controller's HID interface (research
//! `docs/research/controllers-playstation.md` §4). No audio: the speaker,
//! headset jack and audio haptics need USB isochronous transfers. Rumble
//! and the adaptive triggers work, since they're HID output.
//!
//! - **Input:** Bluetooth report 0x31 (78 bytes) becomes USB report 0x01
//!   (64 bytes): the payload moves 1 byte earlier. A pad still in reduced
//!   mode (report 0x01, 10 bytes, DS4 order) is reordered into the full
//!   layout and asked again to switch.
//! - **Output:** USB report 0x02 becomes Bluetooth report 0x31: a sequence
//!   number, the 0x10 tag, the same payload and a CRC32. At connect the pad
//!   is told to fade out its connect animation (as Linux does), and the
//!   host's last output is sent again once that has had time to finish, so
//!   the lightbar and player LEDs end up as the host set them.
//! - **Player number:** when the player slot is given or changes, the
//!   player LEDs and light bar show it ([`player_leds`],
//!   [`super::lightbar`]), sent again after the connect animation; the
//!   host's own output, sent later, wins.
//! - **Rumble:** SDL picks the rumble flag from the firmware version in
//!   feature 0x20. Firmware before 2.36 (0x0224) ignores the newer flag, so
//!   the service also sets the older one unless it knows the firmware is new
//!   enough.
//! - **Features:** 0x05 (calibration) and 0x20 (firmware) come from the pad,
//!   read at connect (ideal or recent values until then), with the
//!   Bluetooth CRC bytes cleared; 0x09 (address) is answered locally. Writes
//!   are never forwarded: 0x0A would re-pair the pad, 0xF4/0xF5 are firmware
//!   updates, and 0x08 would turn the Bluetooth link off.
//!
//! The report descriptor is Blueteeth's own, with the real one's report IDs
//! and sizes.
//!
//! **As an Xbox 360 controller** ([`build_xbox360`]): the same input
//! conversion, then the USB report is read as Xbox 360 controls
//! ([`super::xbox_state`]). The host's rumble becomes an output that sets
//! only the motors (with the rumble flags above), so the lightbar and
//! player LEDs stay as the pad sets them. Only the firmware is read, for
//! the rumble flag.

// =============================================================================
// Imports
// =============================================================================

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use log::{debug, info};

use super::{
    address_le, ideal_calibration, lock, pad_motion, put_crc, seed, xbox_state, NOT_TOUCHING,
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

pub(super) const DUALSENSE: u16 = 0x0CE6;
pub(super) const EDGE: u16 = 0x0DF2;

/// Endpoints of the real controller's HID interface.
pub const IN_ENDPOINT: u8 = 4;
const OUT_ENDPOINT: u8 = 3;
/// The DualSense polls every 6 ms over USB; the Edge every 1 ms.
const INTERVAL_MS: u8 = 6;
const EDGE_INTERVAL_MS: u8 = 1;
const BCD_DEVICE: u16 = 0x0100;

/// Report IDs and sizes, report ID included.
#[rustfmt::skip]
mod report {
    pub const USB_INPUT        : u8 = 0x01;
    pub const USB_INPUT_LEN    : usize = 64;
    pub const BT_REDUCED       : u8 = 0x01;
    pub const BT_REDUCED_LEN   : usize = 10;
    pub const BT_FULL          : u8 = 0x31;
    /// Through the last byte USB carries.
    pub const BT_FULL_MIN_LEN  : usize = 65;
    pub const BT_OUTPUT_LEN    : usize = 78;
    pub const USB_OUTPUT       : u8 = 0x02;
    pub const USB_OUTPUT_LEN   : usize = 48;
    pub const CALIBRATION      : u8 = 0x05;
    pub const CALIBRATION_LEN  : usize = 41;
    pub const PAIRING          : u8 = 0x09;
    pub const PAIRING_LEN      : usize = 20;
    pub const FIRMWARE         : u8 = 0x20;
    pub const FIRMWARE_LEN     : usize = 64;
}

/// Offsets in the USB output report (research §4.3).
#[rustfmt::skip]
mod output {
    pub const VALID_FLAG0       : usize = 1;
    pub const VALID_FLAG1       : usize = 2;
    pub const WEAK_MOTOR        : usize = 3;
    pub const STRONG_MOTOR      : usize = 4;
    pub const VALID_FLAG2       : usize = 39;
    pub const LIGHTBAR_SETUP    : usize = 42;
    pub const PLAYER_LEDS       : usize = 44;
    /// Red, green, blue.
    pub const LIGHTBAR          : usize = 45;
    /// valid_flag0: compatible vibration (the older rumble flag), and
    /// haptics select, which older firmware wants with it.
    pub const RUMBLE_V1         : u8 = 0x01;
    pub const HAPTICS_SELECT    : u8 = 0x02;
    /// valid_flag0: each trigger's resistance (11 bytes, from 11 and 22).
    pub const RIGHT_TRIGGER     : u8 = 0x04;
    pub const LEFT_TRIGGER      : u8 = 0x08;
    /// valid_flag1: lightbar colour; player LEDs.
    pub const LIGHTBAR_COLOUR   : u8 = 0x04;
    pub const PLAYER_INDICATOR  : u8 = 0x10;
    /// valid_flag2: lightbar setup; and compatible vibration v2.
    pub const SETUP_LIGHTBAR    : u8 = 0x02;
    pub const RUMBLE_V2         : u8 = 0x04;
    /// lightbar_setup: fade the connect animation out.
    pub const FADE_OUT          : u8 = 0x02;
}

/// Bluetooth output header: the tag byte after the sequence number.
const OUTPUT_TAG: u8 = 0x10;
/// Feature 0x20 bytes 44-45: the firmware update version. 0x0224 is the
/// first that honours the newer rumble flag (SDL's threshold).
const UPDATE_VERSION_AT: usize = 44;
const RUMBLE_V2_FIRMWARE: u16 = 0x0224;
/// When to send the host's output again after connecting: SDL waits about
/// 3.4 s for the connect animation.
const ANIMATION: Duration = Duration::from_millis(3500);
/// Ask a pad stuck in reduced mode to switch at most this often.
const SWITCH_RETRY: Duration = Duration::from_secs(1);
/// USB input offsets of both touch points' tracking bytes.
const TOUCH_POINTS_AT: [usize; 2] = [33, 37];
/// USB input offset of the battery and charging byte.
const STATUS_AT: usize = 53;
/// Where the USB report has its gyroscope, then its accelerometer.
const MOTION_AT: usize = 16;
/// Where it has the two fingers, and how tall the touchpad is, in its units.
const TOUCHES_AT: usize = 33;
const TOUCHPAD_HEIGHT: f32 = 1080.0;
/// Bluetooth CRC at the end of feature answers: cleared for USB.
const CRC_LEN: usize = 4;

/// The player LEDs (bits 0-4, left to right) for player slots 1-8: a PS5's
/// patterns for 1-4 (centre; inner two; outer two and centre; all but the
/// centre), then all five, the outer two, the inner three, and the left
/// four.
const PLAYER_LEDS: [u8; 8] = [0x04, 0x0A, 0x15, 0x1B, 0x1F, 0x11, 0x0E, 0x0F];
/// Every player LED, while Identify runs.
const IDENTIFY_LEDS: u8 = 0x1F;

/// Feature writes dropped with a log line: pairing, firmware update.
const NEVER_FORWARDED: [u8; 3] = [0x0A, 0xF4, 0xF5];

/// Blueteeth's DualSense report descriptor: report 0x01 laid out as the USB
/// DualSense's (sticks and triggers, counter, hat, 15 buttons, then the
/// rest as vendor data), output 0x02, and the feature reports PC software
/// reads or writes.
#[rustfmt::skip]
const REPORT_DESCRIPTOR: &[u8] = &[
    0x05, 0x01,             // Usage Page (Generic Desktop)
    0x09, 0x05,             // Usage (Game Pad)
    0xA1, 0x01,             // Collection (Application)
    0x85, 0x01,             //   Report ID 0x01: input, 63 bytes
    0x09, 0x30, 0x09, 0x31, 0x09, 0x32, 0x09, 0x35, 0x09, 0x33, 0x09, 0x34,
    0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x06, // X Y Z Rz Rx Ry
    0x81, 0x02,             //   Input (Data, Variable, Absolute)
    0x06, 0x00, 0xFF, 0x09, 0x20, 0x95, 0x01, // Vendor: report counter
    0x81, 0x02,
    0x05, 0x01, 0x09, 0x39, //   Usage (Hat Switch): 0-7, 8 released
    0x25, 0x07, 0x35, 0x00, 0x46, 0x3B, 0x01, 0x65, 0x14, 0x75, 0x04, 0x95, 0x01,
    0x81, 0x42,             //   Input (Data, Variable, Absolute, Null)
    0x65, 0x00, 0x45, 0x00, //   Unit none, Physical Max 0
    0x05, 0x09, 0x19, 0x01, 0x29, 0x0F, // Buttons 1-15
    0x25, 0x01, 0x75, 0x01, 0x95, 0x0F,
    0x81, 0x02,
    0x06, 0x00, 0xFF, 0x09, 0x21, 0x95, 0x0D, // Vendor: 13 bits (Edge buttons)
    0x81, 0x02,
    0x09, 0x22, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x34, // Vendor: 52 bytes
    0x81, 0x02,
    0x85, 0x02, 0x09, 0x23, 0x95, 0x2F, 0x91, 0x02, // Output 0x02, 47 bytes
    0x85, 0x05, 0x09, 0x24, 0x95, 0x28, 0xB1, 0x02, // Feature 0x05, 40: calibration
    0x85, 0x08, 0x09, 0x25, 0x95, 0x2F, 0xB1, 0x02, // Feature 0x08, 47
    0x85, 0x09, 0x09, 0x26, 0x95, 0x13, 0xB1, 0x02, // Feature 0x09, 19: pairing info
    0x85, 0x0A, 0x09, 0x27, 0x95, 0x1A, 0xB1, 0x02, // Feature 0x0A, 26: set pairing
    0x85, 0x20, 0x09, 0x28, 0x95, 0x3F, 0xB1, 0x02, // Feature 0x20, 63: firmware
    0x85, 0xF0, 0x09, 0x29, 0x95, 0x3F, 0xB1, 0x02, // Feature 0xF0-0xF2: PS5
    0x85, 0xF1, 0x09, 0x2A, 0x95, 0x3F, 0xB1, 0x02, //   authentication
    0x85, 0xF2, 0x09, 0x2B, 0x95, 0x0F, 0xB1, 0x02,
    0x85, 0xF4, 0x09, 0x2C, 0x95, 0x3F, 0xB1, 0x02, // Feature 0xF4, 0xF5:
    0x85, 0xF5, 0x09, 0x2D, 0x95, 0x03, 0xB1, 0x02, //   firmware update
    0xC0,                   // End Collection
];

// =============================================================================
// Types
// =============================================================================

/// State shared by the converter and the virtual device's handler.
#[derive(Debug)]
struct Shared {
    dev: u8,
    outputs: Sender<Message>,
    /// USB feature 0x05, from the pad.
    calibration: Option<Vec<u8>>,
    /// USB feature 0x20, from the pad.
    firmware: Option<Vec<u8>>,
    /// The host's last USB output report, as the host sent it.
    last_output: Option<Vec<u8>>,
    /// All its outputs so far set, as one ([`with_earlier`]): what a pad that
    /// comes back is told.
    host_state: Option<Vec<u8>>,
    /// The output showing the player number, once there is one: sent
    /// again after the connect animation, before the host's.
    player: Option<Vec<u8>>,
    /// Bluetooth output sequence number, 0-15.
    seq: u8,
    /// The rumble strength.
    tuning: TuningCell,
}

/// Converts a DualSense's Bluetooth reports to the wired DualSense's.
#[derive(Debug)]
pub struct Converter {
    shared: Arc<Mutex<Shared>>,
    connected: Instant,
    resent_after_animation: bool,
    last_switch: Option<Instant>,
    /// Presented as an Xbox 360 controller, not the wired DualSense.
    xbox360: bool,
    /// The battery and charging byte of the pad's last full report, for
    /// reports that don't carry it.
    status: u8,
    /// How it moved in its last report, if that said.
    motion: Option<PadMotion>,
    /// Where its touchpad is touched, as last said.
    touchpad: Pad,
}

/// The virtual Xbox 360 controller's rumble, for a DualSense presented as
/// one.
struct XboxHandler {
    shared: Arc<Mutex<Shared>>,
}

/// The virtual DualSense's control requests and output.
struct Handler {
    address: [u8; 6],
    shared: Arc<Mutex<Shared>>,
}

// =============================================================================
// Public API
// =============================================================================

/// Whether `dev` is a DualSense or DualSense Edge.
pub fn matches(dev: &DevConnected) -> bool {
    dev.id_source == IdSource::UsbIf
        && dev.vendor_id == SONY_VENDOR_ID
        && matches!(dev.product_id, DUALSENSE | EDGE)
}

/// The virtual wired DualSense and its converter. Also sends the output
/// that switches the pad to full reports and fades its connect animation.
///
/// # Errors
/// [`DescriptorError`] only if the built-in descriptors are inconsistent.
pub fn build(
    dev: &DevConnected,
    outputs: Sender<Message>,
    tuning: TuningCell,
) -> Result<(VirtualDevice, Converter), DescriptorError> {
    let interval = if dev.product_id == EDGE {
        EDGE_INTERVAL_MS
    } else {
        INTERVAL_MS
    };
    let descriptors = hid_device(HidDeviceSpec {
        vendor_id: SONY_VENDOR_ID,
        product_id: dev.product_id,
        bcd_device: BCD_DEVICE,
        max_power_ma: 500,
        in_endpoint: IN_ENDPOINT,
        out_endpoint: OUT_ENDPOINT,
        interval_ms: interval,
        strings: [
            "Blueteeth".into(),
            passthrough::product_name(dev),
            passthrough::serial(dev),
        ],
        report_descriptor: REPORT_DESCRIPTOR,
    })?;
    let shared = new_shared(dev, outputs, tuning);
    let handler = Handler {
        address: dev.address,
        shared: shared.clone(),
    };
    let converter = Converter::new(shared, false);
    Ok((
        VirtualDevice::new(descriptors, Box::new(handler)),
        converter,
    ))
}

/// A virtual Xbox 360 controller for the DualSense, and its converter.
/// Also sends the output that switches the pad to full reports and fades
/// its connect animation.
///
/// # Errors
/// [`DescriptorError`] only if the built-in descriptors are inconsistent.
pub fn build_xbox360(
    dev: &DevConnected,
    outputs: Sender<Message>,
    tuning: TuningCell,
) -> Result<(VirtualDevice, Converter), DescriptorError> {
    let shared = new_shared(dev, outputs, tuning);
    let product = if dev.product_id == EDGE {
        "DualSense Edge (Blueteeth)"
    } else {
        "DualSense (Blueteeth)"
    };
    let handler = XboxHandler {
        shared: shared.clone(),
    };
    let device = xbox360::device(product, &passthrough::serial(dev), Box::new(handler))?;
    Ok((device, Converter::new(shared, true)))
}

fn new_shared(
    dev: &DevConnected,
    outputs: Sender<Message>,
    tuning: TuningCell,
) -> Arc<Mutex<Shared>> {
    Arc::new(Mutex::new(Shared {
        dev: dev.dev,
        outputs,
        calibration: None,
        firmware: None,
        last_output: None,
        host_state: None,
        player: None,
        seq: 0,
        tuning,
    }))
}

impl Converter {
    /// A converter that has just sent the switch to full reports.
    fn new(shared: Arc<Mutex<Shared>>, xbox360: bool) -> Self {
        let mut converter = Self {
            shared,
            connected: Instant::now(),
            resent_after_animation: false,
            last_switch: None,
            xbox360,
            status: STATUS_UNKNOWN,
            motion: None,
            touchpad: Pad::default(),
        };
        converter.switch_to_full_reports(Instant::now());
        converter
    }

    /// The converter for the same pad connected again (`dev`), for the
    /// virtual device it left: starts as at any connect, and sends the
    /// host's last output (rumble, triggers, lights) again, which the pad
    /// has forgotten and the host won't repeat.
    pub fn rejoin(&self, dev: &DevConnected, outputs: Sender<Message>) -> Self {
        {
            let mut shared = lock(&self.shared);
            shared.dev = dev.dev;
            shared.outputs = outputs;
        }
        let mut converter = Self::new(self.shared.clone(), self.xbox360);
        converter.status = self.status;
        let mut shared = lock(&self.shared);
        if let Some(usb) = shared.host_state.clone() {
            shared.send_host(&usb);
        }
        drop(shared);
        converter
    }

    /// Short name of the presentation, for logs.
    pub fn family(&self) -> &'static str {
        if self.xbox360 {
            "Xbox 360 controller, from DualSense"
        } else {
            "DualSense"
        }
    }

    /// Whether the DualSense is presented as an Xbox 360 controller.
    pub fn is_xbox360(&self) -> bool {
        self.xbox360
    }

    /// The USB endpoint and report for a Bluetooth input report, if any.
    pub fn input(&mut self, bt: &[u8]) -> Option<(u8, Vec<u8>)> {
        let now = Instant::now();
        let usb = match (bt.first()?, bt.len()) {
            (&report::BT_FULL, len) if len >= report::BT_FULL_MIN_LEN => {
                self.after_animation(now);
                let usb = full_to_usb(bt);
                self.status = usb[STATUS_AT];
                self.motion =
                    pad_motion(&usb[MOTION_AT..], lock(&self.shared).calibration.as_deref());
                self.touchpad = Pad::read(
                    usb.get(TOUCHES_AT..TOUCHES_AT + 8),
                    TOUCHPAD_HEIGHT,
                    usb[10] & 2 != 0,
                    usb[9] & 0x10 != 0,
                );
                usb
            }
            (&report::BT_REDUCED, len) if len >= report::BT_REDUCED_LEN => {
                self.switch_to_full_reports(now);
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

    /// Reports to read from the pad at connect: firmware, then calibration.
    pub fn wanted_reports(&self) -> Vec<(u8, u8)> {
        vec![(3, report::FIRMWARE), (3, report::CALIBRATION)]
    }

    /// Keeps what the pad answered to [`Self::wanted_reports`], with the
    /// Bluetooth CRC cleared as a USB pad has none.
    pub fn report_reply(&mut self, report_id: u8, status: ReplyStatus, bytes: &[u8]) {
        let mut shared = lock(&self.shared);
        if status != ReplyStatus::Ok {
            info!(
                "dev {}: DualSense feature 0x{report_id:02x} not read ({status:?})",
                shared.dev
            );
            return;
        }
        let usb = |len: usize| {
            let mut usb = bytes.get(..len)?.to_vec();
            usb[len - CRC_LEN..].fill(0);
            Some(usb)
        };
        match report_id {
            report::CALIBRATION => shared.calibration = usb(report::CALIBRATION_LEN),
            report::FIRMWARE => shared.firmware = usb(report::FIRMWARE_LEN),
            _ => {}
        }
    }

    /// Once the connect animation is over, sends the host's last output
    /// again so its lightbar and player LEDs stick.
    fn after_animation(&mut self, now: Instant) {
        if self.resent_after_animation || now.duration_since(self.connected) < ANIMATION {
            return;
        }
        self.resent_after_animation = true;
        let mut shared = lock(&self.shared);
        if let Some(usb) = shared.player.clone() {
            shared.send(&usb);
        }
        if let Some(usb) = shared.host_state.clone() {
            shared.send_host(&usb);
        }
    }

    /// Shows player number `slot` on the player LEDs ([`player_leds`]) and
    /// `colour` on the light bar, touching nothing else (rumble and triggers
    /// stay).
    pub fn show_player(&mut self, slot: u8, colour: [u8; 3]) {
        lock(&self.shared).show_player(slot, colour);
    }

    /// Identify: rumbles the pad (`on`) or stops it, and as the wired
    /// DualSense also lights every player LED and turns the light bar white,
    /// then gives back the player number's lights and the host's last
    /// output. At a fixed strength, through the same output as the host's.
    pub fn identify(&mut self, on: bool) {
        let mut shared = lock(&self.shared);
        let mut usb = shared.rumble_output(if on {
            crate::profile::IDENTIFY_SPEED
        } else {
            0
        });
        if on && !self.xbox360 {
            usb[output::VALID_FLAG1] = output::LIGHTBAR_COLOUR | output::PLAYER_INDICATOR;
            usb[output::PLAYER_LEDS] = IDENTIFY_LEDS;
            usb[output::LIGHTBAR..output::LIGHTBAR + 3].copy_from_slice(&[0xFF; 3]);
        }
        shared.send(&usb);
        if on {
            return;
        }
        if let Some(player) = shared.player.clone().filter(|_| !self.xbox360) {
            shared.send(&player);
        }
        if let Some(host) = shared.host_state.clone() {
            shared.send_host(&host);
        }
    }

    /// Stops the rumble, whatever the host last said.
    pub fn stop_rumble(&mut self) {
        let mut shared = lock(&self.shared);
        let usb = shared.rumble_output(0);
        shared.send(&usb);
    }

    /// Sends an output that makes the pad send full reports and fades out
    /// its connect animation, unless one went out in the last second.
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
        usb[output::VALID_FLAG2] = output::SETUP_LIGHTBAR;
        usb[output::LIGHTBAR_SETUP] = output::FADE_OUT;
        lock(&self.shared).send(&usb);
    }
}

// =============================================================================
// Helpers: conversion
// =============================================================================

/// The player LEDs for player slot `slot` (1-8; more shows 8's).
pub fn player_leds(slot: u8) -> u8 {
    PLAYER_LEDS[usize::from(slot.clamp(1, 8)) - 1]
}

/// The host's output `new` with what `earlier` ones set and it leaves alone:
/// each says by its flags which of its parts count.
fn with_earlier(new: &[u8], earlier: Option<&[u8]>) -> Vec<u8> {
    let mut all = new.to_vec();
    let Some(old) = earlier.filter(|old| old.len() == new.len() && new.len() > 47) else {
        return all;
    };
    let rumble = |usb: &[u8]| {
        usb[output::VALID_FLAG0] & (output::RUMBLE_V1 | output::HAPTICS_SELECT) != 0
            || usb[output::VALID_FLAG2] & output::RUMBLE_V2 != 0
    };
    if rumble(old) && !rumble(new) {
        let v1 = output::RUMBLE_V1 | output::HAPTICS_SELECT;
        all[output::VALID_FLAG0] |= old[output::VALID_FLAG0] & v1;
        all[output::VALID_FLAG2] |= old[output::VALID_FLAG2] & output::RUMBLE_V2;
        let motors = output::WEAK_MOTOR..=output::STRONG_MOTOR;
        all[motors.clone()].copy_from_slice(&old[motors]);
    }
    let parts = [
        (output::VALID_FLAG0, output::RIGHT_TRIGGER, 11..22),
        (output::VALID_FLAG0, output::LEFT_TRIGGER, 22..33),
        (
            output::VALID_FLAG1,
            output::PLAYER_INDICATOR,
            output::PLAYER_LEDS..output::PLAYER_LEDS + 1,
        ),
        (
            output::VALID_FLAG1,
            output::LIGHTBAR_COLOUR,
            output::LIGHTBAR..output::LIGHTBAR + 3,
        ),
    ];
    for (flags, flag, bytes) in parts {
        if old[flags] & flag != 0 && new[flags] & flag == 0 {
            all[flags] |= flag;
            all[bytes.clone()].copy_from_slice(&old[bytes]);
        }
    }
    all
}

/// Bluetooth 0x31 to USB 0x01.
fn full_to_usb(bt: &[u8]) -> Vec<u8> {
    let mut usb = vec![0u8; report::USB_INPUT_LEN];
    usb[0] = report::USB_INPUT;
    usb[1..].copy_from_slice(&bt[2..report::BT_FULL_MIN_LEN]);
    usb
}

/// A neutral Bluetooth reduced report (DS4 order): sticks centred, hat
/// released, no buttons, triggers up.
const NEUTRAL_BT: [u8; 10] = [0x01, 0x80, 0x80, 0x80, 0x80, 0x08, 0, 0, 0, 0];

/// Where the wired report has its buttons and triggers.
pub(crate) const LAYOUT: PlayStationLayout = PlayStationLayout {
    buttons: 8,
    triggers: 5,
};

/// The Xbox 360 controls in a USB 0x01 report (sticks, L2, R2, counter,
/// then three button bytes).
pub(crate) fn usb_to_xbox(usb: &[u8]) -> xbox360::State {
    let byte = |i: usize| usb.get(i).copied().unwrap_or(0);
    xbox_state(
        [byte(1), byte(2), byte(3), byte(4)],
        [byte(5), byte(6)],
        [byte(8), byte(9), byte(10)],
    )
}

/// Reduced Bluetooth 0x01 (DS4 order: sticks, 3 button bytes, triggers)
/// to the full USB layout, with no motion or touch. It doesn't carry the
/// battery: `status` is that byte.
fn reduced_to_usb(bt: &[u8], status: u8) -> Vec<u8> {
    let mut usb = vec![0u8; report::USB_INPUT_LEN];
    usb[0] = report::USB_INPUT;
    usb[1..5].copy_from_slice(&bt[1..5]); // sticks
    usb[5] = bt[8]; // L2
    usb[6] = bt[9]; // R2
    usb[8] = bt[5]; // hat, face buttons
    usb[9] = bt[6]; // shoulders, Create, Options, stick clicks
    usb[10] = bt[7] & 0x03; // PS, touchpad (the rest is a counter)
    for at in TOUCH_POINTS_AT {
        usb[at] = NOT_TOUCHING;
    }
    usb[STATUS_AT] = status;
    usb
}

impl Shared {
    /// Sends a USB output report to the pad as Bluetooth report 0x31.
    fn send(&mut self, usb: &[u8]) {
        let mut usb = usb.to_vec();
        if usb
            .get(output::VALID_FLAG2)
            .is_some_and(|f| f & output::RUMBLE_V2 != 0)
            && !self.firmware_has_rumble_v2()
        {
            usb[output::VALID_FLAG0] |= output::RUMBLE_V1;
        }
        let mut bt = vec![0u8; report::BT_OUTPUT_LEN];
        bt[0] = report::BT_FULL;
        bt[1] = self.seq << 4;
        bt[2] = OUTPUT_TAG;
        let payload = &usb[1..usb.len().min(report::BT_OUTPUT_LEN - CRC_LEN - 2)];
        bt[3..3 + payload.len()].copy_from_slice(payload);
        put_crc(seed::OUTPUT, &mut bt);
        self.seq = (self.seq + 1) & 0x0F;
        let _ = self.outputs.send(Message::OutputReport {
            dev: self.dev,
            report_type: 2,
            report: bt,
        });
    }

    /// Whether the pad's firmware is known to honour the newer rumble flag.
    fn firmware_has_rumble_v2(&self) -> bool {
        self.firmware
            .as_ref()
            .and_then(|f| f.get(UPDATE_VERSION_AT..UPDATE_VERSION_AT + 2))
            .is_some_and(|v| u16::from_le_bytes([v[0], v[1]]) >= RUMBLE_V2_FIRMWARE)
    }
}

/// Firmware info for SDL until the pad's own arrives: only the update
/// version, new enough for the newer rumble flag (the service adds the
/// older flag while the real version is unknown).
fn recent_firmware() -> Vec<u8> {
    let mut usb = vec![0u8; report::FIRMWARE_LEN];
    usb[0] = report::FIRMWARE;
    usb[UPDATE_VERSION_AT..UPDATE_VERSION_AT + 2]
        .copy_from_slice(&RUMBLE_V2_FIRMWARE.to_le_bytes());
    usb
}

// =============================================================================
// Helpers: the virtual device
// =============================================================================

impl DeviceHandler for Handler {
    fn get_report(&mut self, _interface: u8, report_type: ReportType, id: u8) -> Option<Vec<u8>> {
        if report_type != ReportType::Feature {
            return None;
        }
        let shared = lock(&self.shared);
        match id {
            report::CALIBRATION => Some(shared.calibration.clone().unwrap_or_else(|| {
                ideal_calibration(report::CALIBRATION, report::CALIBRATION_LEN)
            })),
            report::PAIRING => {
                let mut answer = vec![0u8; report::PAIRING_LEN];
                answer[0] = report::PAIRING;
                answer[1..7].copy_from_slice(&address_le(&self.address));
                Some(answer)
            }
            report::FIRMWARE => Some(shared.firmware.clone().unwrap_or_else(recent_firmware)),
            _ => None,
        }
    }

    fn set_report(&mut self, _interface: u8, report_type: ReportType, id: u8, data: &[u8]) {
        let mut shared = lock(&self.shared);
        match report_type {
            ReportType::Output => shared.host_output(data),
            _ if NEVER_FORWARDED.contains(&id) => {
                info!(
                    "dev {}: DualSense feature 0x{id:02x} write dropped",
                    shared.dev
                );
            }
            _ => debug!(
                "dev {}: DualSense feature 0x{id:02x} write dropped",
                shared.dev
            ),
        }
    }

    fn interrupt_out(&mut self, _endpoint: u8, data: &[u8]) {
        lock(&self.shared).host_output(data);
    }
}

impl DeviceHandler for XboxHandler {
    fn interrupt_out(&mut self, _endpoint: u8, data: &[u8]) {
        if let Some(Output::Rumble { strong, weak }) = xbox360::parse_output(data) {
            lock(&self.shared).rumble(strong, weak);
        }
    }

    /// The console's player number is on the player LEDs and the light bar.
    fn console_output(&mut self, output: ConsoleOutput) {
        if let Some((player, colour)) = output.player().zip(output.light_colour()) {
            lock(&self.shared).show_player(player, colour);
        } else if let Some(message) = output.for_xbox360() {
            self.interrupt_out(xbox360::OUT_ENDPOINT, &message);
        }
    }
}

impl Shared {
    fn show_player(&mut self, slot: u8, colour: [u8; 3]) {
        let mut usb = vec![0u8; report::USB_OUTPUT_LEN];
        usb[0] = report::USB_OUTPUT;
        usb[output::VALID_FLAG1] = output::LIGHTBAR_COLOUR | output::PLAYER_INDICATOR;
        usb[output::PLAYER_LEDS] = player_leds(slot);
        usb[output::LIGHTBAR..output::LIGHTBAR + 3].copy_from_slice(&colour);
        self.send(&usb);
        self.player = Some(usb);
    }

    /// Xbox 360 motor speeds as a USB output that sets only the motors,
    /// with the rumble flags SDL uses for the pad's firmware; sent on if it
    /// changed.
    fn rumble(&mut self, strong: u8, weak: u8) {
        let mut usb = self.rumble_output(strong);
        usb[output::WEAK_MOTOR] = weak;
        self.host_output(&usb);
    }

    /// A USB output that sets only the motors, both to `speed`, with the
    /// rumble flags SDL uses for the pad's firmware.
    fn rumble_output(&self, speed: u8) -> Vec<u8> {
        let mut usb = vec![0u8; report::USB_OUTPUT_LEN];
        usb[0] = report::USB_OUTPUT;
        if !self.firmware_has_rumble_v2() {
            // `send` adds the older flag itself.
            usb[output::VALID_FLAG0] = output::HAPTICS_SELECT;
        }
        usb[output::VALID_FLAG2] = output::RUMBLE_V2;
        usb[output::WEAK_MOTOR] = speed;
        usb[output::STRONG_MOTOR] = speed;
        usb
    }

    /// An output report from the host: sent on if it changed.
    fn host_output(&mut self, usb: &[u8]) {
        if usb.first() != Some(&report::USB_OUTPUT) || self.last_output.as_deref() == Some(usb) {
            return;
        }
        self.last_output = Some(usb.to_vec());
        self.host_state = Some(with_earlier(usb, self.host_state.as_deref()));
        self.send_host(usb);
    }

    /// Sends the host's output with its motors at the rumble strength.
    fn send_host(&mut self, usb: &[u8]) {
        let mut usb = usb.to_vec();
        let tuning = self.tuning.get();
        for motor in [output::WEAK_MOTOR, output::STRONG_MOTOR] {
            if let Some(speed) = usb.get_mut(motor) {
                *speed = tuning.motor(*speed);
            }
        }
        self.send(&usb);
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
    use crate::profile::playstation::crc_ok;
    use crate::tunnel::message::Transport;

    #[test]
    fn a_pad_that_comes_back_is_told_all_the_host_set() {
        let mut lights = vec![0u8; report::USB_OUTPUT_LEN];
        lights[0] = report::USB_OUTPUT;
        lights[output::VALID_FLAG1] = output::LIGHTBAR_COLOUR;
        lights[output::LIGHTBAR..output::LIGHTBAR + 3].copy_from_slice(&[1, 2, 3]);
        let mut rumble = vec![0u8; report::USB_OUTPUT_LEN];
        rumble[0] = report::USB_OUTPUT;
        rumble[output::VALID_FLAG0] = output::RUMBLE_V1 | output::LEFT_TRIGGER;
        rumble[output::STRONG_MOTOR] = 90;
        rumble[22] = 7;
        let first = with_earlier(&lights, None);
        let both = with_earlier(&rumble, Some(&first));
        assert_eq!(both[output::LIGHTBAR..output::LIGHTBAR + 3], [1, 2, 3]);
        assert_eq!(both[output::VALID_FLAG1], output::LIGHTBAR_COLOUR);
        assert_eq!((both[output::STRONG_MOTOR], both[22]), (90, 7));
        // Set again, the newer counts.
        lights[output::LIGHTBAR] = 9;
        let all = with_earlier(&lights, Some(&both));
        assert_eq!((all[output::LIGHTBAR], all[output::STRONG_MOTOR]), (9, 90));
    }

    fn dualsense(product_id: u16) -> DevConnected {
        DevConnected {
            dev: 5,
            transport: Transport::Classic,
            address_type: 0,
            address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1],
            id_source: IdSource::UsbIf,
            vendor_id: SONY_VENDOR_ID,
            product_id,
            version: 0x0100,
            name: "DualSense Wireless Controller".to_owned(),
            descriptor: vec![0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0xC0],
        }
    }

    fn built() -> (VirtualDevice, Converter, Handler, mpsc::Receiver<Message>) {
        let (tx, rx) = mpsc::channel();
        let (device, converter) = build(&dualsense(DUALSENSE), tx, TuningCell::default()).unwrap();
        let handler = Handler {
            address: dualsense(DUALSENSE).address,
            shared: converter.shared.clone(),
        };
        (device, converter, handler, rx)
    }

    fn sent(rx: &mpsc::Receiver<Message>) -> Vec<Vec<u8>> {
        rx.try_iter()
            .map(|m| match m {
                Message::OutputReport {
                    dev: 5,
                    report_type: 2,
                    report,
                } => report,
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    /// A USB output report with rumble `weak`/`strong` and the newer rumble
    /// flag, lightbar green.
    fn rumble(weak: u8, strong: u8) -> Vec<u8> {
        let mut usb = vec![0u8; 48];
        usb[0] = 0x02;
        usb[1] = 0x02; // haptics select
        usb[2] = 0x04; // lightbar colour
        usb[3] = weak;
        usb[4] = strong;
        usb[39] = output::RUMBLE_V2;
        usb[46] = 0xFF;
        usb
    }

    #[test]
    fn recognises_dualsense_and_edge() {
        assert!(matches(&dualsense(DUALSENSE)));
        assert!(matches(&dualsense(EDGE)));
        assert!(!matches(&dualsense(0x09CC)));
    }

    #[test]
    fn descriptor_is_a_64_byte_gamepad() {
        let map = InputMap::parse(REPORT_DESCRIPTOR).unwrap();
        assert_eq!(map.applications, vec![(1, 5)]);
        let bits = map
            .fields
            .iter()
            .map(|f| f.bit_offset + f.bit_size)
            .max()
            .unwrap();
        assert_eq!(bits, 63 * 8);
        for id in [0x05, 0x09, 0x20] {
            assert!(map.feature_ids.contains(&id));
        }
    }

    #[test]
    fn connecting_switches_modes_and_fades_the_animation() {
        let (_device, _converter, _handler, rx) = built();
        let reports = sent(&rx);
        assert_eq!(reports.len(), 1);
        let bt = &reports[0];
        assert_eq!(bt.len(), 78);
        assert_eq!(&bt[..3], &[0x31, 0x00, 0x10]);
        assert_eq!((bt[41], bt[44]), (output::SETUP_LIGHTBAR, output::FADE_OUT));
        assert!(crc_ok(seed::OUTPUT, bt));
    }

    #[test]
    fn reports_without_touch_or_battery_say_not_touching_and_the_last_battery() {
        let (_device, mut converter, _handler, _rx) = built();
        let points = |usb: &[u8]| TOUCH_POINTS_AT.map(|at| usb[at] & 0x80);
        let reduced = [0x01, 0x80, 0x80, 0x80, 0x80, 0x08, 0, 0, 0, 0];
        for usb in [converter.input(&reduced).unwrap().1, converter.neutral().1] {
            assert_eq!(points(&usb), [0x80; 2]);
            assert_eq!(usb[STATUS_AT], STATUS_UNKNOWN, "not an empty battery");
        }
        let mut full = vec![0u8; 78];
        full[0] = 0x31;
        full[STATUS_AT + 1] = 0x17; // Bluetooth has one more header byte
        converter.input(&full).unwrap();
        assert_eq!(converter.neutral().1[STATUS_AT], 0x17);
        assert_eq!(converter.input(&reduced).unwrap().1[STATUS_AT], 0x17);
    }

    #[test]
    fn full_report_moves_one_byte_earlier() {
        let (_device, mut converter, _handler, _rx) = built();
        let mut bt = vec![0u8; 78];
        bt[0] = 0x31;
        for (i, b) in bt.iter_mut().enumerate().skip(1) {
            *b = i as u8;
        }
        let (endpoint, usb) = converter.input(&bt).unwrap();
        assert_eq!(endpoint, IN_ENDPOINT);
        assert_eq!(usb.len(), 64);
        assert_eq!(usb[0], 0x01);
        assert_eq!(&usb[1..], &bt[2..65]);
        assert!(converter.input(&bt[..64]).is_none());
    }

    #[test]
    fn reduced_report_is_reordered() {
        let (_device, mut converter, _handler, _rx) = built();
        let bt = [0x01, 0x11, 0x22, 0x33, 0x44, 0x28, 0x81, 0x05, 0xAA, 0xBB];
        let (_, usb) = converter.input(&bt).unwrap();
        assert_eq!(
            &usb[..11],
            &[0x01, 0x11, 0x22, 0x33, 0x44, 0xAA, 0xBB, 0, 0x28, 0x81, 0x01]
        );
    }

    #[test]
    fn host_output_goes_once_with_sequence_and_older_rumble_flag() {
        let (_device, _converter, mut handler, rx) = built();
        sent(&rx);
        handler.interrupt_out(OUT_ENDPOINT, &rumble(0x40, 0x80));
        handler.interrupt_out(OUT_ENDPOINT, &rumble(0x40, 0x80));
        handler.set_report(0, ReportType::Output, 2, &rumble(0, 0));
        let reports = sent(&rx);
        assert_eq!(reports.len(), 2);
        let bt = &reports[0];
        // Sequence 1 (the connect output was 0), tag, payload from USB[1].
        assert_eq!(&bt[..7], &[0x31, 0x10, 0x10, 0x03, 0x04, 0x40, 0x80]);
        assert_eq!(bt[3] & output::RUMBLE_V1, output::RUMBLE_V1); // firmware unknown
        assert_eq!((bt[41], bt[48]), (output::RUMBLE_V2, 0xFF));
        assert!(crc_ok(seed::OUTPUT, bt));
        assert_eq!(reports[1][1], 0x20);
    }

    #[test]
    fn new_firmware_keeps_the_hosts_rumble_flags() {
        let (_device, mut converter, mut handler, rx) = built();
        let mut firmware = vec![0u8; 64];
        firmware[0] = 0x20;
        firmware[44..46].copy_from_slice(&0x0230u16.to_le_bytes());
        firmware[60..].fill(0xEE); // the Bluetooth CRC
        converter.report_reply(0x20, ReplyStatus::Ok, &firmware);
        let answer = handler.get_report(0, ReportType::Feature, 0x20).unwrap();
        assert_eq!(&answer[60..], &[0; 4]);
        assert_eq!(&answer[..60], &firmware[..60]);
        sent(&rx);
        handler.interrupt_out(OUT_ENDPOINT, &rumble(1, 2));
        assert_eq!(sent(&rx)[0][3], 0x02);
    }

    #[test]
    fn as_xbox360_reads_the_controls_and_sends_only_rumble() {
        let (tx, rx) = mpsc::channel();
        let (device, mut converter) =
            build_xbox360(&dualsense(EDGE), tx, TuningCell::default()).unwrap();
        let exported = device.exported("1-1", 1, 1);
        assert_eq!((exported.vendor_id, exported.product_id), (0x045E, 0x028E));
        assert_eq!(converter.family(), "Xbox 360 controller, from DualSense");
        assert_eq!(converter.wanted_reports(), vec![(3, 0x20), (3, 0x05)]);
        assert_eq!(sent(&rx).len(), 1); // switch and fade

        // Right stick full right and down, R2, square + triangle, Create,
        // the touchpad click (also Back), R3.
        let mut bt = vec![0u8; 78];
        bt[0] = 0x31;
        bt[2..9].copy_from_slice(&[0x80, 0x80, 0xFF, 0xFF, 0x00, 0xF0, 0x00]);
        bt[9] = 0x10 | 0x80 | 0x08;
        bt[10] = 0x10 | 0x80;
        bt[11] = 0x02;
        let (endpoint, report) = converter.input(&bt).unwrap();
        assert_eq!(endpoint, xbox360::IN_ENDPOINT);
        let expected = xbox360::State {
            buttons: xbox360::button::X
                | xbox360::button::Y
                | xbox360::button::BACK
                | xbox360::button::RIGHT_STICK,
            right_trigger: 0xF0,
            right_x: 32767,
            right_y: -32767,
            ..Default::default()
        };
        assert_eq!(report, expected.report().to_vec());

        let mut handler = XboxHandler {
            shared: converter.shared.clone(),
        };
        handler.interrupt_out(2, &[0x00, 0x08, 0x00, 0xC0, 0x30, 0, 0, 0]);
        handler.interrupt_out(2, &[0x00, 0x08, 0x00, 0xC0, 0x30, 0, 0, 0]);
        let reports = sent(&rx);
        assert_eq!(reports.len(), 1);
        let bt = &reports[0];
        // Firmware unknown: both rumble flags and haptics select; nothing
        // for the lightbar (valid_flag1 clear).
        assert_eq!(&bt[3..7], &[0x03, 0x00, 0x30, 0xC0]);
        assert_eq!((bt[41], bt[44], bt[48]), (output::RUMBLE_V2, 0, 0));
        assert!(crc_ok(seed::OUTPUT, bt));

        // New firmware: only the newer flag.
        let mut firmware = vec![0u8; 64];
        firmware[0] = 0x20;
        firmware[44..46].copy_from_slice(&0x0230u16.to_le_bytes());
        converter.report_reply(0x20, ReplyStatus::Ok, &firmware);
        handler.interrupt_out(2, &[0x00, 0x08, 0x00, 0x00, 0x00, 0, 0, 0]);
        let bt = &sent(&rx)[0];
        assert_eq!(&bt[3..7], &[0x00, 0x00, 0x00, 0x00]);
        assert_eq!(bt[41], output::RUMBLE_V2);
    }

    #[test]
    fn rumble_strength_scales_the_hosts_motors_and_changes_at_once() {
        let (_device, converter, mut handler, rx) = built();
        sent(&rx);
        let half = crate::profile::tuning::Tuning {
            rumble: 50,
            ..crate::profile::tuning::Tuning::default()
        };
        lock(&converter.shared).tuning.set(half);
        handler.interrupt_out(OUT_ENDPOINT, &rumble(0x80, 0xFF));
        let bt = &sent(&rx)[0];
        // Weak 0x80 → 0x40, strong 0xFF → 0x80; the light bar as the host set it.
        assert_eq!(&bt[5..7], &[0x40, 0x80]);
        assert_eq!(bt[48], 0xFF);
        assert!(crc_ok(seed::OUTPUT, bt));
        // As an Xbox 360 controller, at 0 %: nothing moves.
        let (tx, rx) = mpsc::channel();
        let off = TuningCell::new(crate::profile::tuning::Tuning { rumble: 0, ..half });
        let (_device, xbox) = build_xbox360(&dualsense(DUALSENSE), tx, off).unwrap();
        sent(&rx);
        let mut handler = XboxHandler {
            shared: xbox.shared.clone(),
        };
        handler.interrupt_out(2, &[0x00, 0x08, 0x00, 0xFF, 0xFF, 0, 0, 0]);
        assert_eq!(&sent(&rx)[0][5..7], &[0, 0]);
    }

    #[test]
    fn identify_rumbles_lights_everything_then_gives_the_lights_back() {
        let (_device, mut converter, mut handler, rx) = built();
        converter.show_player(1, crate::profile::playstation::lightbar(1));
        handler.interrupt_out(OUT_ENDPOINT, &rumble(0, 0));
        sent(&rx);
        converter.identify(true);
        let on = sent(&rx);
        assert_eq!(on.len(), 1);
        // Motors at the identify speed, all five LEDs, a white light bar.
        assert_eq!(&on[0][5..7], &[200, 200]);
        assert_eq!(on[0][41], output::RUMBLE_V2);
        assert_eq!(on[0][46], 0x1F);
        assert_eq!(&on[0][47..50], &[0xFF; 3]);
        converter.identify(false);
        let off = sent(&rx);
        // Motors off, player 1's lights, then the host's own output.
        assert_eq!(off.len(), 3);
        assert_eq!(&off[0][5..7], &[0, 0]);
        assert_eq!(off[1][46], 0x04);
        assert_eq!(off[2][48], 0xFF);
        assert!(off.iter().all(|bt| crc_ok(seed::OUTPUT, bt)));
    }

    #[test]
    fn features_are_answered_and_risky_writes_dropped() {
        let (_device, mut converter, mut handler, rx) = built();
        let calibration = handler.get_report(0, ReportType::Feature, 0x05).unwrap();
        assert_eq!(calibration.len(), 41);
        assert_eq!(&calibration[7..9], &8640i16.to_le_bytes());
        let firmware = handler.get_report(0, ReportType::Feature, 0x20).unwrap();
        assert_eq!(&firmware[44..46], &[0x24, 0x02]);
        let pairing = handler.get_report(0, ReportType::Feature, 0x09).unwrap();
        assert_eq!(pairing.len(), 20);
        assert_eq!(&pairing[..7], &[0x09, 0xA1, 0x00, 0x00, 0xC1, 0xCD, 0x28]);
        assert!(handler.get_report(0, ReportType::Feature, 0xF0).is_none());

        let mut real = vec![0x05; 41];
        real[37..].fill(0xEE);
        converter.report_reply(0x05, ReplyStatus::Ok, &real);
        let calibration = handler.get_report(0, ReportType::Feature, 0x05).unwrap();
        assert_eq!(&calibration[..37], &real[..37]);
        assert_eq!(&calibration[37..], &[0; 4]);

        sent(&rx);
        for id in [0x08, 0x0A, 0xF4, 0xF5] {
            handler.set_report(0, ReportType::Feature, id, &[id; 8]);
        }
        assert!(sent(&rx).is_empty());
    }

    #[test]
    fn a_player_slot_sets_the_player_leds_and_light_bar_after_the_animation_too() {
        let (_device, mut converter, mut handler, rx) = built();
        sent(&rx);
        converter.show_player(3, crate::profile::playstation::lightbar(3));
        let reports = sent(&rx);
        assert_eq!(reports.len(), 1);
        // Bluetooth byte = USB byte + 2. No rumble or trigger flags.
        let bt = &reports[0];
        assert_eq!(
            (bt[3], bt[4], bt[41]),
            (0, output::LIGHTBAR_COLOUR | output::PLAYER_INDICATOR, 0)
        );
        assert_eq!(bt[46], 0x15, "player 3: outer two and centre");
        assert_eq!(&bt[47..50], &[0x00, 0xC0, 0x00], "green");
        assert!(crc_ok(seed::OUTPUT, bt));
        assert_eq!((player_leds(1), player_leds(8)), (0x04, 0x0F));
        // After the connect animation: the player's output again, then the
        // host's last, which wins.
        handler.interrupt_out(OUT_ENDPOINT, &rumble(0, 0));
        sent(&rx);
        converter.connected = Instant::now().checked_sub(ANIMATION).unwrap();
        let mut full = vec![0u8; 78];
        full[0] = 0x31;
        converter.input(&full).unwrap();
        let again = sent(&rx);
        assert_eq!(again.len(), 2);
        assert_eq!(again[0][46], 0x15);
        assert_eq!(again[1][48], 0xFF, "the host's green");
        // As an Xbox 360 controller too: no game sets them then.
        let (tx, rx) = mpsc::channel();
        let (_device, mut xbox) =
            build_xbox360(&dualsense(DUALSENSE), tx, TuningCell::default()).unwrap();
        sent(&rx);
        xbox.show_player(1, [1, 2, 3]);
        let reports = sent(&rx);
        assert_eq!(reports.len(), 1);
        assert!(reports[0].windows(3).any(|part| part == [1, 2, 3]));
    }

    #[test]
    fn host_output_is_sent_again_after_the_animation() {
        let (_device, mut converter, mut handler, rx) = built();
        handler.interrupt_out(OUT_ENDPOINT, &rumble(0, 0));
        sent(&rx);
        let mut bt = vec![0u8; 78];
        bt[0] = 0x31;
        converter.input(&bt).unwrap();
        assert!(sent(&rx).is_empty()); // too soon
        converter.connected = Instant::now().checked_sub(ANIMATION).unwrap();
        converter.input(&bt).unwrap();
        converter.input(&bt).unwrap();
        assert_eq!(sent(&rx).len(), 1); // once
    }

    #[test]
    fn serves_its_descriptors_unchanged() {
        let mut device = built().0;
        let served = served::read(&mut device);
        #[rustfmt::skip]
        let device_descriptor: [u8; 18] = [0x12, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x40, 0x4C, 0x05, 0xE6, 0x0C, 0x00, 0x01, 0x01, 0x02, 0x03, 0x01];
        #[rustfmt::skip]
        let configuration: [u8; 41] = [0x09, 0x02, 0x29, 0x00, 0x01, 0x01, 0x00, 0x80, 0xFA, 0x09, 0x04, 0x00, 0x00, 0x02, 0x03, 0x00, 0x00, 0x00, 0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0xBA, 0x00, 0x07, 0x05, 0x84, 0x03, 0x40, 0x00, 0x06, 0x07, 0x05, 0x03, 0x03, 0x40, 0x00, 0x06];
        #[rustfmt::skip]
        let hid: [u8; 9] = [0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0xBA, 0x00];
        assert_eq!(served.device, device_descriptor);
        assert_eq!(served.configuration, configuration);
        assert_eq!(served.hid, hid);
        assert_eq!(served.report, REPORT_DESCRIPTOR);
        assert_eq!(
            served.strings,
            ["Blueteeth", "DualSense Wireless Controller", "28CDC10000A1"]
        );
    }

    #[test]
    fn the_edge_polls_every_frame() {
        let mut device = {
            let (tx, _rx) = mpsc::channel();
            build(&dualsense(EDGE), tx, TuningCell::default())
                .unwrap()
                .0
        };
        let served = served::read(&mut device);
        #[rustfmt::skip]
        let device_descriptor: [u8; 18] = [0x12, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x40, 0x4C, 0x05, 0xF2, 0x0D, 0x00, 0x01, 0x01, 0x02, 0x03, 0x01];
        #[rustfmt::skip]
        let configuration: [u8; 41] = [0x09, 0x02, 0x29, 0x00, 0x01, 0x01, 0x00, 0x80, 0xFA, 0x09, 0x04, 0x00, 0x00, 0x02, 0x03, 0x00, 0x00, 0x00, 0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0xBA, 0x00, 0x07, 0x05, 0x84, 0x03, 0x40, 0x00, 0x01, 0x07, 0x05, 0x03, 0x03, 0x40, 0x00, 0x01];
        #[rustfmt::skip]
        let hid: [u8; 9] = [0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0xBA, 0x00];
        assert_eq!(served.device, device_descriptor);
        assert_eq!(served.configuration, configuration);
        assert_eq!(served.hid, hid);
        assert_eq!(served.report, REPORT_DESCRIPTOR);
        assert_eq!(
            served.strings,
            ["Blueteeth", "DualSense Wireless Controller", "28CDC10000A1"]
        );
    }
}
