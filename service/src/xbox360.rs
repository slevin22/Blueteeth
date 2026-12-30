//! The wired Xbox 360 controller as Windows sees it (plan §6): vendor IDs
//! 045E:028E, one vendor-class gamepad interface, which Windows' built-in
//! `xusb22` driver binds to and games read through XInput.
//!
//! Report formats are the controller's own, as documented by open-source
//! drivers (Linux `xpad`, SDL): 20-byte input reports, and short output
//! messages for rumble and the ring LEDs.

// =============================================================================
// Imports
// =============================================================================

use crate::descriptors::{ConfigurationBuilder, DescriptorError, DeviceDescriptor};
use crate::device::{DeviceDescriptors, DeviceHandler, VirtualDevice};
use crate::usbip::InterfaceClass;

// =============================================================================
// Constants
// =============================================================================

#[rustfmt::skip]
mod ids {
    pub const VENDOR_ID  : u16 = 0x045E;
    pub const PRODUCT_ID : u16 = 0x028E;
    pub const BCD_DEVICE : u16 = 0x0114;
}

/// Interrupt IN endpoint number input reports go out on.
pub const IN_ENDPOINT: u8 = 1;
/// Interrupt OUT endpoint number the host sends rumble and LED messages on.
pub const OUT_ENDPOINT: u8 = 2;

/// Vendor-specific interface triple of the controller's gamepad interface.
pub const GAMEPAD_INTERFACE: InterfaceClass = InterfaceClass {
    class: 0xFF,
    subclass: 0x5D,
    protocol: 0x01,
};

/// Undocumented class descriptor (type 0x21) that follows the gamepad
/// interface. Its contents come from descriptor dumps of real controllers,
/// as reproduced by open-source XInput device projects.
#[rustfmt::skip]
pub const UNKNOWN_DESCRIPTOR: [u8; 16] = [
    0x10, 0x21, 0x10, 0x01, 0x01, 0x24, 0x81, 0x14,
    0x03, 0x00, 0x03, 0x13, 0x02, 0x00, 0x03, 0x00,
];

/// Input report: message type 0x00, length 0x14.
pub const REPORT_LEN: usize = 20;
const INPUT_MESSAGE: u8 = 0x00;

/// Output messages from the host.
#[rustfmt::skip]
mod output {
    pub const LED    : u8 = 0x01; // 01 03 nn
    pub const RUMBLE : u8 = 0x00; // 00 08 00 big small 00 00 00
}

/// Bits of the input report's button word.
#[rustfmt::skip]
pub mod button {
    /// D-pad up.
    pub const DPAD_UP    : u16 = 1 << 0;
    /// D-pad down.
    pub const DPAD_DOWN  : u16 = 1 << 1;
    /// D-pad left.
    pub const DPAD_LEFT  : u16 = 1 << 2;
    /// D-pad right.
    pub const DPAD_RIGHT : u16 = 1 << 3;
    /// Start (Menu).
    pub const START      : u16 = 1 << 4;
    /// Back (View).
    pub const BACK       : u16 = 1 << 5;
    /// Left stick click.
    pub const LEFT_STICK : u16 = 1 << 6;
    /// Right stick click.
    pub const RIGHT_STICK: u16 = 1 << 7;
    /// Left bumper.
    pub const LB         : u16 = 1 << 8;
    /// Right bumper.
    pub const RB         : u16 = 1 << 9;
    /// Xbox button.
    pub const GUIDE      : u16 = 1 << 10;
    /// Share or Capture, which an Xbox 360 controller doesn't have: for a
    /// game console only ([`super::without_share`]).
    pub const SHARE      : u16 = 1 << 11;
    /// A.
    pub const A          : u16 = 1 << 12;
    /// B.
    pub const B          : u16 = 1 << 13;
    /// X.
    pub const X          : u16 = 1 << 14;
    /// Y.
    pub const Y          : u16 = 1 << 15;
}

// =============================================================================
// Types
// =============================================================================

/// The controller's state, as an Xbox 360 input report carries it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct State {
    /// [`button`] bits.
    pub buttons: u16,
    /// Left trigger, 0..=255.
    pub left_trigger: u8,
    /// Right trigger, 0..=255.
    pub right_trigger: u8,
    /// Sticks: -32768..=32767, right and up positive.
    pub left_x: i16,
    /// Left stick, up positive.
    pub left_y: i16,
    /// Right stick, right positive.
    pub right_x: i16,
    /// Right stick, up positive.
    pub right_y: i16,
}

/// What the host asked of the controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    /// Motor speeds, 0..=255: `strong` is the left, low-frequency motor.
    Rumble {
        /// Left, low-frequency motor.
        strong: u8,
        /// Right, high-frequency motor.
        weak: u8,
    },
    /// Ring LED pattern (0..=15).
    Led(u8),
}

// =============================================================================
// Public API
// =============================================================================

impl State {
    /// The 20-byte input report.
    pub fn report(&self) -> [u8; REPORT_LEN] {
        let mut report = [0u8; REPORT_LEN];
        report[0] = INPUT_MESSAGE;
        report[1] = REPORT_LEN as u8;
        report[2..4].copy_from_slice(&self.buttons.to_le_bytes());
        report[4] = self.left_trigger;
        report[5] = self.right_trigger;
        report[6..8].copy_from_slice(&self.left_x.to_le_bytes());
        report[8..10].copy_from_slice(&self.left_y.to_le_bytes());
        report[10..12].copy_from_slice(&self.right_x.to_le_bytes());
        report[12..14].copy_from_slice(&self.right_y.to_le_bytes());
        report
    }

    /// The state an input report carries, as [`Self::report`] makes it.
    /// `None` if it isn't one.
    #[must_use]
    pub fn parse(report: &[u8]) -> Option<Self> {
        if report.len() < REPORT_LEN || report[0] != INPUT_MESSAGE {
            return None;
        }
        let word = |at: usize| [report[at], report[at + 1]];
        Some(Self {
            buttons: u16::from_le_bytes(word(2)),
            left_trigger: report[4],
            right_trigger: report[5],
            left_x: i16::from_le_bytes(word(6)),
            left_y: i16::from_le_bytes(word(8)),
            right_x: i16::from_le_bytes(word(10)),
            right_y: i16::from_le_bytes(word(12)),
        })
    }
}

/// Takes [`button::SHARE`] out of an input report, for a computer.
pub fn without_share(report: &mut [u8]) {
    if let Some(high) = report.get_mut(3) {
        *high &= !button::SHARE.to_le_bytes()[1];
    }
}

/// The host's message that sets the motors' speeds.
#[must_use]
pub fn rumble_message(strong: u8, weak: u8) -> [u8; 8] {
    [output::RUMBLE, 0x08, 0x00, strong, weak, 0, 0, 0]
}

/// The host's message that lights player `player`'s part of the ring (1-4).
#[must_use]
pub fn ring_message(player: u8) -> [u8; 3] {
    [output::LED, 0x03, 5 + player.clamp(1, 4)]
}

/// Decodes a message the host sent on the OUT endpoint. `None` for
/// messages that aren't rumble or LEDs, or are too short.
pub fn parse_output(data: &[u8]) -> Option<Output> {
    match data {
        [output::RUMBLE, len, _, strong, weak, ..] if *len >= 5 => Some(Output::Rumble {
            strong: *strong,
            weak: *weak,
        }),
        [output::LED, 0x03, pattern, ..] => Some(Output::Led(*pattern)),
        _ => None,
    }
}

/// The player number (1 to 4) an LED ring pattern names, if it names one.
/// Patterns 0x02-0x05 flash the player's quadrant and then keep it lit,
/// 0x06-0x09 light it at once; the rest are animations and "off". The
/// numbering is the Linux `xpad` driver's, from `drivers/input/joystick/xpad.c`.
#[must_use]
pub fn ring_player(pattern: u8) -> Option<u8> {
    match pattern {
        2..=5 => Some(pattern - 1),
        6..=9 => Some(pattern - 5),
        _ => None,
    }
}

/// A wired Xbox 360 controller: vendor class FF/FF/FF device, one gamepad
/// interface (FF/5D/01) with a 48-byte configuration. `serial` may be empty.
///
/// # Errors
/// Only if the built-in descriptors are inconsistent, which tests rule out.
pub fn device(
    product: &str,
    serial: &str,
    handler: Box<dyn DeviceHandler>,
) -> Result<VirtualDevice, DescriptorError> {
    let configuration = ConfigurationBuilder::new(1, 500)
        .interface(0, 2, GAMEPAD_INTERFACE, 0)
        .raw(&UNKNOWN_DESCRIPTOR)?
        .interrupt_endpoint(0x80 | IN_ENDPOINT, 32, 1)
        .interrupt_endpoint(OUT_ENDPOINT, 32, 8)
        .build()?;

    let mut strings = vec!["Blueteeth".to_owned(), product.to_owned()];
    if !serial.is_empty() {
        strings.push(serial.to_owned());
    }
    let descriptors = DeviceDescriptors {
        device: DeviceDescriptor {
            usb_version: 0x0200,
            class: 0xFF,
            subclass: 0xFF,
            protocol: 0xFF,
            max_packet_size0: 8,
            vendor_id: ids::VENDOR_ID,
            product_id: ids::PRODUCT_ID,
            bcd_device: ids::BCD_DEVICE,
            manufacturer_index: 1,
            product_index: 2,
            serial_index: if serial.is_empty() { 0 } else { 3 },
        },
        configuration,
        strings,
        report_descriptors: Vec::new(),
    };
    Ok(VirtualDevice::new(descriptors, handler))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    struct Nothing;
    impl DeviceHandler for Nothing {}

    #[test]
    fn configuration_is_48_bytes_and_ids_are_the_360s() {
        let device = device("Controller", "", Box::new(Nothing)).unwrap();
        let exported = device.exported("1-1", 1, 1);
        assert_eq!(exported.interfaces, vec![GAMEPAD_INTERFACE]);
        assert_eq!((exported.vendor_id, exported.product_id), (0x045E, 0x028E));
        let configuration = ConfigurationBuilder::new(1, 500)
            .interface(0, 2, GAMEPAD_INTERFACE, 0)
            .raw(&UNKNOWN_DESCRIPTOR)
            .unwrap()
            .interrupt_endpoint(0x81, 32, 1)
            .interrupt_endpoint(0x02, 32, 8)
            .build()
            .unwrap();
        assert_eq!(configuration.bytes.len(), 48);
    }

    #[test]
    fn report_layout() {
        let state = State {
            buttons: button::A | button::DPAD_UP,
            left_trigger: 0x80,
            right_trigger: 0xFF,
            left_x: -1,
            left_y: 0x1234,
            right_x: i16::MIN,
            right_y: i16::MAX,
        };
        let report = state.report();
        assert_eq!(report[..6], [0x00, 0x14, 0x01, 0x10, 0x80, 0xFF]);
        assert_eq!(
            report[6..14],
            [0xFF, 0xFF, 0x34, 0x12, 0x00, 0x80, 0xFF, 0x7F]
        );
        assert_eq!(report[14..], [0; 6]);
        assert_eq!(State::parse(&report), Some(state));
        assert_eq!(State::parse(&report[..19]), None);
    }

    #[test]
    fn decodes_rumble_and_leds() {
        assert_eq!(
            parse_output(&[0x00, 0x08, 0x00, 0x40, 0x20, 0, 0, 0]),
            Some(Output::Rumble {
                strong: 0x40,
                weak: 0x20
            })
        );
        assert_eq!(parse_output(&[0x01, 0x03, 0x06]), Some(Output::Led(6)));
        assert_eq!(parse_output(&[0x00, 0x08]), None);
        assert_eq!(parse_output(&[0x02, 0x03, 0x00]), None);
    }

    #[test]
    fn ring_patterns_name_a_player_or_none() {
        for pattern in 0..=u8::MAX {
            let expected = match pattern {
                2 => Some(1),
                3 => Some(2),
                4 => Some(3),
                5 => Some(4),
                6 => Some(1),
                7 => Some(2),
                8 => Some(3),
                9 => Some(4),
                _ => None,
            };
            assert_eq!(ring_player(pattern), expected, "pattern {pattern}");
        }
    }
}
