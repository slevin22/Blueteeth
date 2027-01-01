//! A phone's controller as the tunnel has it: an Xbox Wireless Controller
//! (the layout of its Bluetooth LE firmware, [`crate::profile::xbox`]), so
//! everything that is done for a controller is done for a phone.

use crate::phone;
use crate::tunnel::message::{DevConnected, IdSource, Transport, MAX_NAME};
use crate::xbox360::{button, State};

/// Report 1: sticks, triggers, D-pad and 15 buttons. Report 3, to it: rumble.
#[rustfmt::skip]
const DESCRIPTOR: &[u8] = &[
    0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0x85, INPUT,
    // X, Y, Z, Rz: 16 bits each.
    0x09, 0x30, 0x09, 0x31, 0x09, 0x32, 0x09, 0x35,
    0x15, 0x00, 0x27, 0xFF, 0xFF, 0x00, 0x00, 0x75, 0x10, 0x95, 0x04, 0x81, 0x02,
    // Simulation Controls: Brake, Accelerator, 8 bits each.
    0x05, 0x02, 0x09, 0xC5, 0x09, 0xC4,
    0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x02, 0x81, 0x02,
    // Hat switch: 1 is up, then clockwise; 0 is none.
    0x05, 0x01, 0x09, 0x39, 0x15, 0x01, 0x25, 0x08, 0x35, 0x00, 0x46, 0x3B, 0x01, 0x66, 0x14, 0x00,
    0x75, 0x04, 0x95, 0x01, 0x81, 0x42, 0x81, 0x03,
    0x35, 0x00, 0x45, 0x00, 0x65, 0x00,
    // 15 buttons.
    0x05, 0x09, 0x19, 0x01, 0x29, 0x0F, 0x15, 0x00, 0x25, 0x01,
    0x75, 0x01, 0x95, 0x0F, 0x81, 0x02, 0x95, 0x01, 0x81, 0x03,
    // Physical Interface Device: Set Effect Report, as the controller has it.
    0x05, 0x0F, 0x09, 0x21, 0x85, RUMBLE, 0xA1, 0x02,
    0x09, 0x97, 0x15, 0x00, 0x25, 0x01, 0x75, 0x04, 0x95, 0x01, 0x91, 0x02,
    0x15, 0x00, 0x25, 0x00, 0x91, 0x03,
    0x09, 0x70, 0x15, 0x00, 0x25, 0x64, 0x75, 0x08, 0x95, 0x04, 0x91, 0x02,
    0x09, 0x50, 0x26, 0xFF, 0x00, 0x95, 0x01, 0x91, 0x02,
    0x09, 0xA7, 0x91, 0x02,
    0x09, 0x7C, 0x91, 0x02,
    0xC0, 0xC0,
];

const INPUT: u8 = 1;
const RUMBLE: u8 = 3;
/// The tunnel's report type of an output report.
const OUTPUT_REPORT: u8 = 2;
/// Full rumble in the controller's reports.
const FULL: u32 = 100;

const MICROSOFT: u16 = 0x045E;
const SERIES: u16 = 0x0B13;

/// Which button, counted from 0, says each of these.
#[rustfmt::skip]
const BUTTONS: [(u16, u8); 11] = [
    (button::A, 0), (button::B, 1), (button::X, 3), (button::Y, 4),
    (button::LB, 6), (button::RB, 7), (button::BACK, 10), (button::START, 11),
    (button::GUIDE, 12), (button::LEFT_STICK, 13), (button::RIGHT_STICK, 14),
];

/// Phone `dev`, whose guest is called `guest`, as a node announces a device.
#[must_use]
pub fn announced(dev: u8, address: [u8; 6], guest: &str) -> DevConnected {
    debug_assert!(phone::is_phone(&address));
    const END: &str = "\u{2019}s phone";
    let mut name = String::new();
    for c in guest.chars() {
        if name.len() + c.len_utf8() + END.len() > MAX_NAME {
            break;
        }
        name.push(c);
    }
    name.push_str(END);
    DevConnected {
        dev,
        transport: Transport::Le,
        address_type: 1,
        address,
        id_source: IdSource::UsbIf,
        vendor_id: MICROSOFT,
        product_id: SERIES,
        version: 0,
        name,
        descriptor: DESCRIPTOR.to_vec(),
    }
}

/// The input report that says what `state` holds.
#[must_use]
pub fn report(state: &State) -> Vec<u8> {
    let right = |v: i16| u16::from_ne_bytes(v.to_ne_bytes()) ^ 0x8000;
    // Down is positive there.
    let down = |v: i16| right(v.saturating_neg());
    let mut report = vec![INPUT];
    for axis in [
        right(state.left_x),
        down(state.left_y),
        right(state.right_x),
        down(state.right_y),
    ] {
        report.extend(axis.to_le_bytes());
    }
    report.extend([state.left_trigger, state.right_trigger, hat(state.buttons)]);
    let held = BUTTONS.iter().filter(|(bit, _)| state.buttons & bit != 0);
    let buttons = held.fold(0u16, |all, (_, at)| all | 1 << at);
    report.extend(buttons.to_le_bytes());
    report
}

/// The strong and the weak motor, 0..=255, if the output `report` sets them.
#[must_use]
pub fn rumble(report_type: u8, report: &[u8]) -> Option<(u8, u8)> {
    if report_type != OUTPUT_REPORT || report.first() != Some(&RUMBLE) {
        return None;
    }
    let motor = |at: usize| {
        let magnitude = u32::from(*report.get(at)?).min(FULL);
        u8::try_from(magnitude * 255 / FULL).ok()
    };
    Some((motor(4)?, motor(5)?))
}

/// The D-pad as the hat switch says it. Opposite directions cancel out.
fn hat(buttons: u16) -> u8 {
    let held = |bit: u16| i8::from(buttons & bit != 0);
    let x = held(button::DPAD_RIGHT) - held(button::DPAD_LEFT);
    let y = held(button::DPAD_DOWN) - held(button::DPAD_UP);
    match (x, y) {
        (0, -1) => 1,
        (1, -1) => 2,
        (1, 0) => 3,
        (1, 1) => 4,
        (0, 1) => 5,
        (-1, 1) => 6,
        (-1, 0) => 7,
        (-1, -1) => 8,
        _ => 0,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::profile::xbox;

    fn phone(guest: &str) -> DevConnected {
        announced(1, phone::address("RC00000000000001", 0), guest)
    }

    #[test]
    fn what_is_held_reaches_the_games_as_it_is() {
        let mut pad = xbox::Converter::for_device(&phone("Ana")).unwrap();
        let every = BUTTONS.iter().map(|(bit, _)| *bit);
        let ways = [
            button::DPAD_UP,
            button::DPAD_UP | button::DPAD_RIGHT,
            button::DPAD_DOWN | button::DPAD_LEFT,
            button::DPAD_LEFT,
            0,
        ];
        for (n, buttons) in every.chain(ways).enumerate() {
            let n = i16::try_from(n).unwrap();
            let state = State {
                buttons,
                left_trigger: 255,
                right_trigger: 13,
                left_x: -32768 + n,
                left_y: 32767 - n,
                right_x: 32767,
                right_y: -n,
            };
            assert_eq!(pad.update(&report(&state)), Some(state));
        }
        let rest = State::default();
        assert_eq!(pad.update(&report(&rest)), Some(rest));
    }

    #[test]
    fn rumble_reaches_the_phone() {
        assert_eq!(
            rumble(OUTPUT_REPORT, &[3, 3, 0, 0, 100, 50, 255, 0, 235]),
            Some((255, 127))
        );
        assert_eq!(
            rumble(OUTPUT_REPORT, &[3, 3, 0, 0, 0, 0, 0, 0, 0]),
            Some((0, 0))
        );
        assert_eq!(rumble(OUTPUT_REPORT, &[3, 3]), None);
        assert_eq!(rumble(3, &[3, 3, 0, 0, 100, 50, 255, 0, 235]), None);
    }

    #[test]
    fn a_long_name_fits() {
        assert_eq!(phone("Ana").name, "Ana\u{2019}s phone");
        let long = phone(&"\u{1F3AE}".repeat(24)).name;
        assert!(long.len() <= MAX_NAME && long.ends_with("\u{2019}s phone"));
    }
}
