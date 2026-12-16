//! Reading gamepad controls as Xbox 360 ones: shared by the profiles that
//! present a controller as an Xbox 360 controller.

// =============================================================================
// Imports
// =============================================================================

use crate::hid_report::Field;
use crate::xbox360::button;

// =============================================================================
// Constants
// =============================================================================

/// Hat switch directions from north clockwise, as Xbox 360 D-pad bits.
#[rustfmt::skip]
const HAT: [u16; 8] = [
    button::DPAD_UP,
    button::DPAD_UP | button::DPAD_RIGHT,
    button::DPAD_RIGHT,
    button::DPAD_DOWN | button::DPAD_RIGHT,
    button::DPAD_DOWN,
    button::DPAD_DOWN | button::DPAD_LEFT,
    button::DPAD_LEFT,
    button::DPAD_UP | button::DPAD_LEFT,
];

// =============================================================================
// Public API
// =============================================================================

/// `field`'s value in `report` as a fraction of its logical range, scaled to
/// 0..=`top`. Out-of-range values are clamped.
pub fn scaled(field: &Field, report: &[u8], uses_ids: bool, top: i64) -> i64 {
    let value = field.read(report, uses_ids).unwrap_or(0);
    let min = i64::from(field.logical_min);
    let range = (i64::from(field.logical_max) - min).max(1);
    ((value - min).clamp(0, range) * top + range / 2) / range
}

/// A stick axis as an Xbox 360 one: -32768..=32767, centre 0. HID Y grows
/// downwards and XInput's upwards, so `invert` flips it around the centre
/// (full down is then -32767).
pub fn axis(field: &Field, report: &[u8], uses_ids: bool, invert: bool) -> i16 {
    let value = scaled(field, report, uses_ids, 65535) - 32768;
    let value = if invert { (-value).min(32767) } else { value };
    i16::try_from(value).unwrap_or(0)
}

/// A trigger (or a button used as one) as 0..=255.
pub fn trigger(field: &Field, report: &[u8], uses_ids: bool) -> u8 {
    u8::try_from(scaled(field, report, uses_ids, 255)).unwrap_or(0)
}

/// D-pad bits for a hat position counted from north (0) clockwise; any
/// other value (the null state) is centred.
pub fn dpad(position: u8) -> u16 {
    HAT.get(usize::from(position)).copied().unwrap_or(0)
}

/// D-pad bits for a hat switch: its logical minimum is north, then
/// clockwise; anything outside the range (the null state) is centred.
/// `None` if the report is too short.
pub fn hat(field: &Field, report: &[u8], uses_ids: bool) -> Option<u16> {
    let position = field.read(report, uses_ids)? - i64::from(field.logical_min);
    Some(
        usize::try_from(position)
            .ok()
            .and_then(|i| HAT.get(i))
            .copied()
            .unwrap_or(0),
    )
}
