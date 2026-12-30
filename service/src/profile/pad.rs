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

/// Generic Desktop page usages the gamepad profiles read (HID Usage Tables
/// 1.5 §4).
#[rustfmt::skip]
pub mod usage {
    pub const JOYSTICK         : u16 = 0x04;
    pub const GAME_PAD         : u16 = 0x05;
    pub const MULTI_AXIS       : u16 = 0x08;
    pub const X                : u16 = 0x30;
    pub const Y                : u16 = 0x31;
    pub const Z                : u16 = 0x32;
    pub const RX               : u16 = 0x33;
    pub const RY               : u16 = 0x34;
    pub const RZ               : u16 = 0x35;
    pub const SLIDER           : u16 = 0x36;
    pub const DIAL             : u16 = 0x37;
    pub const WHEEL            : u16 = 0x38;
    pub const HAT_SWITCH       : u16 = 0x39;
    pub const SYSTEM_MAIN_MENU : u16 = 0x85;
    pub const DPAD_UP          : u16 = 0x90;
    pub const DPAD_DOWN        : u16 = 0x91;
    pub const DPAD_RIGHT       : u16 = 0x92;
    pub const DPAD_LEFT        : u16 = 0x93;
}

/// Simulation Controls page usages (HID Usage Tables 1.5 §5).
#[rustfmt::skip]
pub mod simulation {
    pub const RUDDER      : u16 = 0xBA;
    pub const THROTTLE    : u16 = 0xBB;
    pub const ACCELERATOR : u16 = 0xC4;
    pub const BRAKE       : u16 = 0xC5;
    pub const STEERING    : u16 = 0xC8;
}

/// Consumer page usages (HID Usage Tables 1.5 §15).
#[rustfmt::skip]
pub mod consumer {
    pub const RECORD  : u16 = 0x0B2;
    pub const AC_HOME : u16 = 0x223;
    pub const AC_BACK : u16 = 0x224;
}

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

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_usage_values_are_the_hid_usage_tables_ones() {
        let desktop = [
            (usage::JOYSTICK, 0x04),
            (usage::GAME_PAD, 0x05),
            (usage::MULTI_AXIS, 0x08),
            (usage::X, 0x30),
            (usage::Y, 0x31),
            (usage::Z, 0x32),
            (usage::RX, 0x33),
            (usage::RY, 0x34),
            (usage::RZ, 0x35),
            (usage::SLIDER, 0x36),
            (usage::DIAL, 0x37),
            (usage::WHEEL, 0x38),
            (usage::HAT_SWITCH, 0x39),
            (usage::SYSTEM_MAIN_MENU, 0x85),
            (usage::DPAD_UP, 0x90),
            (usage::DPAD_DOWN, 0x91),
            (usage::DPAD_RIGHT, 0x92),
            (usage::DPAD_LEFT, 0x93),
        ];
        let others = [
            (simulation::RUDDER, 0xBA),
            (simulation::THROTTLE, 0xBB),
            (simulation::ACCELERATOR, 0xC4),
            (simulation::BRAKE, 0xC5),
            (simulation::STEERING, 0xC8),
            (consumer::AC_HOME, 0x223),
            (consumer::AC_BACK, 0x224),
        ];
        for (value, spec) in desktop.into_iter().chain(others) {
            assert_eq!(value, spec);
        }
    }
}
