//! PlayStation controllers, presented as their wired USB selves (plan §6
//! step 4; research: `docs/research/controllers-playstation.md`).
//!
//! Games, Steam, SDL and DS4Windows all know the wired controllers, so the
//! service presents each pad as its USB version (HID interface only: the
//! audio interfaces would need isochronous transfers) and converts reports
//! both ways. The Bluetooth reports carry a CRC32 the USB ones don't.
//!
//! - [`ds4`]: DualShock 4 v1 and v2.
//! - [`dualsense`]: DualSense and DualSense Edge.
//!
//! Feature writes that would re-pair the real controller with another host
//! are never forwarded.
//!
//! Either pad can instead be presented as an Xbox 360 controller (the
//! owner's `presentation = "xbox360"`): its reports, converted to the USB
//! layout as above, are read with [`xbox_state`], and the host's rumble goes
//! to the pad's own motors. Motion, touch, the lightbar and the adaptive
//! triggers have no Xbox 360 form; the lightbar stays as the pad sets it.

pub mod ds4;
pub mod dualsense;

// =============================================================================
// Imports
// =============================================================================

use std::sync::{Mutex, MutexGuard, PoisonError};

use super::pad::dpad;
use crate::xbox360::{button, State};

// =============================================================================
// Constants
// =============================================================================

/// Sony's USB vendor ID.
pub const SONY_VENDOR_ID: u16 = 0x054C;

/// The light bar colour (red, green, blue) for player slots 1-8: a
/// PlayStation's blue, red, green and pink, then yellow, cyan, purple and
/// white.
const LIGHTBAR: [[u8; 3]; 8] = [
    [0x00, 0x00, 0xC0], // blue
    [0xC0, 0x00, 0x00], // red
    [0x00, 0xC0, 0x00], // green
    [0xC0, 0x00, 0x60], // pink
    [0xC0, 0xA0, 0x00], // yellow
    [0x00, 0xC0, 0xC0], // cyan
    [0x60, 0x00, 0xC0], // purple
    [0xC0, 0xC0, 0xC0], // white
];

/// A touch point's tracking byte with no finger on it (bit 7; research
/// §3.3, §4.2).
const NOT_TOUCHING: u8 = 0x80;
/// The battery byte until the pad has sent its own: both pads' level 10,
/// which hosts read as full, so none warns of a low battery.
const STATUS_UNKNOWN: u8 = 0x0A;

/// CRC32 seeds: the HIDP transaction header the CRC starts with (research §2).
#[rustfmt::skip]
pub mod seed {
    /// DATA | Input: input reports from the controller.
    pub const INPUT   : u8 = 0xA1;
    /// DATA | Output: output reports to the controller.
    pub const OUTPUT  : u8 = 0xA2;
    /// DATA | Feature: GET_REPORT feature answers.
    pub const FEATURE : u8 = 0xA3;
}

// =============================================================================
// Public API
// =============================================================================

/// The light bar colour for player slot `slot` (1-8; more shows 8's).
pub fn lightbar(slot: u8) -> [u8; 3] {
    LIGHTBAR[usize::from(slot.clamp(1, 8)) - 1]
}

/// The CRC32 of a Bluetooth report: zlib's CRC-32 over `seed` and then
/// `bytes` (the report from its ID, without the CRC itself).
pub fn crc32(seed: u8, bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in std::iter::once(&seed).chain(bytes) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                crc >> 1 ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// Whether a Bluetooth report's last 4 bytes are the CRC32 of the rest.
pub fn crc_ok(seed: u8, report: &[u8]) -> bool {
    let Some(split) = report.len().checked_sub(4) else {
        return false;
    };
    let (data, stored) = report.split_at(split);
    stored == crc32(seed, data).to_le_bytes()
}

/// Writes the CRC32 of `report[..len - 4]` into its last 4 bytes.
pub fn put_crc(seed: u8, report: &mut [u8]) {
    let split = report.len().saturating_sub(4);
    let crc = crc32(seed, &report[..split]);
    report[split..].copy_from_slice(&crc.to_le_bytes());
}

/// A Bluetooth address as the tunnel gives it (most significant byte
/// first) in the little-endian order the controllers' reports use.
pub fn address_le(address: &[u8; 6]) -> [u8; 6] {
    let mut reversed = *address;
    reversed.reverse();
    reversed
}

/// Ideal motion calibration, for the time before (or instead of) the pad's
/// own: no bias, 1/16 °/s and 1/8192 g per step (research §3.6). In the
/// USB order both pads use: biases, then pitch, yaw, roll plus/minus, gyro
/// speed plus/minus, accel X, Y, Z plus/minus. `len` bytes, ID first.
pub fn ideal_calibration(id: u8, len: usize) -> Vec<u8> {
    #[rustfmt::skip]
    let words: [i16; 17] = [
        0, 0, 0,
        8640, -8640, 8640, -8640, 8640, -8640,
        540, 540,
        8192, -8192, 8192, -8192, 8192, -8192,
    ];
    let mut report = vec![0u8; len];
    report[0] = id;
    for (i, word) in words.iter().enumerate() {
        if let Some(bytes) = report.get_mut(1 + 2 * i..3 + 2 * i) {
            bytes.copy_from_slice(&word.to_le_bytes());
        }
    }
    report
}

/// A PlayStation pad's controls, as read from its USB input report, as an
/// Xbox 360 controller's. Face buttons go by position: cross is A, circle B,
/// square X, triangle Y. Share (Create) and the touchpad click are both
/// Back, Options is Start and PS is Guide. `sticks` are left X, Y, right X,
/// Y (0-255, centre 128, down positive); `triggers` L2, R2; `buttons` the
/// three button bytes: hat and face, shoulders and the middle, PS and
/// touchpad.
pub(crate) fn xbox_state(sticks: [u8; 4], triggers: [u8; 2], buttons: [u8; 3]) -> State {
    let pressed = |byte: usize, bit: u8| buttons[byte] & bit != 0;
    #[rustfmt::skip]
    let map: [(usize, u8, u16); 12] = [
        (0, 0x10, button::X),           // square
        (0, 0x20, button::A),           // cross
        (0, 0x40, button::B),           // circle
        (0, 0x80, button::Y),           // triangle
        (1, 0x01, button::LB),          // L1
        (1, 0x02, button::RB),          // R1
        (1, 0x10, button::BACK),        // Share, Create
        (1, 0x20, button::START),       // Options
        (1, 0x40, button::LEFT_STICK),  // L3
        (1, 0x80, button::RIGHT_STICK), // R3
        (2, 0x01, button::GUIDE),       // PS
        (2, 0x02, button::BACK),        // touchpad click
    ];
    let held = map
        .iter()
        .filter(|(byte, bit, _)| pressed(*byte, *bit))
        .fold(0, |acc, (_, _, b)| acc | b);
    State {
        buttons: held | dpad(buttons[0] & 0x0F),
        left_trigger: triggers[0],
        right_trigger: triggers[1],
        left_x: stick(sticks[0], false),
        left_y: stick(sticks[1], true),
        right_x: stick(sticks[2], false),
        right_y: stick(sticks[3], true),
    }
}

/// A PlayStation stick axis (0-255, centre 128) as an Xbox 360 one: centre
/// 0, -32768 to 32767. `invert` for Y, which grows downwards.
fn stick(value: u8, invert: bool) -> i16 {
    let centred = i32::from(value) - 128;
    let centred = if invert { -centred } else { centred };
    (centred * 32767 / 127).clamp(-32768, 32767) as i16
}

/// Locks shared profile state, even if a thread panicked holding it: the
/// data is plain bytes and stays usable.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_is_zlibs() {
        // zlib's check value is over "123456789"; the seed is its first byte.
        assert_eq!(crc32(b'1', b"23456789"), 0xCBF4_3926);
    }

    #[test]
    fn crc_written_is_crc_checked() {
        let mut report = [0x11, 0xC0, 0, 7, 0, 0, 0, 0];
        put_crc(seed::OUTPUT, &mut report);
        assert!(crc_ok(seed::OUTPUT, &report));
        assert!(!crc_ok(seed::INPUT, &report));
        report[1] ^= 1;
        assert!(!crc_ok(seed::OUTPUT, &report));
        assert!(!crc_ok(seed::OUTPUT, &[1, 2, 3]));
    }

    #[test]
    fn controls_map_by_position() {
        let state = xbox_state(
            [0, 255, 128, 128],
            [10, 200],
            [0x20 | 0x03, 0x01 | 0x40, 0x01],
        );
        assert_eq!(
            state.buttons,
            button::A
                | button::DPAD_DOWN
                | button::DPAD_RIGHT
                | button::LB
                | button::LEFT_STICK
                | button::GUIDE
        );
        assert_eq!((state.left_trigger, state.right_trigger), (10, 200));
        assert_eq!((state.left_x, state.left_y), (-32767 - 1, -32767));
        assert_eq!((state.right_x, state.right_y), (0, 0));
        let state = xbox_state(
            [255, 0, 128, 128],
            [0, 0],
            [0x08 | 0x40 | 0x80 | 0x10, 0x02 | 0x10 | 0x20 | 0x80, 0x02],
        );
        assert_eq!(
            state.buttons,
            button::B
                | button::Y
                | button::X
                | button::RB
                | button::BACK
                | button::START
                | button::RIGHT_STICK
        );
        assert_eq!((state.left_x, state.left_y), (32767, 32767));
    }

    #[test]
    fn addresses_turn_round() {
        assert_eq!(
            address_le(&[0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1]),
            [0xA1, 0x00, 0x00, 0xC1, 0xCD, 0x28]
        );
    }
}
