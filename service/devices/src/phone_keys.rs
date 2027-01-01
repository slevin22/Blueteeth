//! The keyboard and mouse of a guest who plays from a phone
//! (docs/phone-controller.md): one device that is both. It's plugged into the
//! computer the phone joined ([`build`]), or is a device of the tunnel
//! ([`announced`]) and so can play on others.

// =============================================================================
// Imports
// =============================================================================

use crate::descriptors::{hid_device, DescriptorError, HidDeviceSpec};
use crate::device::{DeviceHandler, VirtualDevice};
use crate::touchpad::MouseMove;
use crate::tunnel::message::{DevConnected, IdSource, Transport};

// =============================================================================
// Constants
// =============================================================================

/// pid.codes' test IDs: Windows and Linux go by what the descriptor says.
const VENDOR_ID: u16 = 0x1209;
const PRODUCT_ID: u16 = 0x0005;
const BCD_DEVICE: u16 = 0x0100;
const NAME: &str = "Phone keyboard and mouse (Blueteeth)";
/// The endpoint its reports go out on.
pub const IN_ENDPOINT: u8 = 1;
const OUT_ENDPOINT: u8 = 2;
const INTERVAL_MS: u8 = 4;

const KEYS_REPORT: u8 = 1;
const MOUSE_REPORT: u8 = 2;

/// Report 1: modifiers and six keys. Report 2: three buttons, X and Y of 16
/// bits, a wheel.
#[rustfmt::skip]
const REPORT_DESCRIPTOR: &[u8] = &[
    0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0x85, KEYS_REPORT, // keyboard
    0x05, 0x07, 0x19, 0xE0, 0x29, 0xE7, 0x15, 0x00, 0x25, 0x01, // modifiers
    0x75, 0x01, 0x95, 0x08, 0x81, 0x02,
    0x19, 0x00, 0x2A, 0xFF, 0x00, 0x15, 0x00, 0x26, 0xFF, 0x00, // keys
    0x75, 0x08, 0x95, 0x06, 0x81, 0x00,
    0xC0,
    0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x85, MOUSE_REPORT, // mouse
    0x09, 0x01, 0xA1, 0x00,                                 // pointer
    0x05, 0x09, 0x19, 0x01, 0x29, 0x03, 0x15, 0x00, 0x25, 0x01, // buttons 1-3
    0x75, 0x01, 0x95, 0x03, 0x81, 0x02,
    0x95, 0x05, 0x81, 0x03,
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31, // X, Y
    0x16, 0x01, 0x80, 0x26, 0xFF, 0x7F, 0x75, 0x10, 0x95, 0x02, 0x81, 0x06,
    0x09, 0x38, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, // wheel
    0xC0, 0xC0,
];

// =============================================================================
// Types
// =============================================================================

/// The keys held on the keyboard.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Keys {
    /// Ctrl, Shift, Alt and the system key on the left, then on the right.
    pub modifiers: u8,
    /// Usages of the keyboard page; 0 is none.
    pub keys: [u8; 6],
}

/// It has nothing of its own to say or hear.
struct Handler;
impl DeviceHandler for Handler {}

// =============================================================================
// Public API
// =============================================================================

/// The virtual USB keyboard and mouse.
///
/// # Errors
/// [`DescriptorError`] only if the built-in descriptors are inconsistent.
pub fn build() -> Result<VirtualDevice, DescriptorError> {
    let descriptors = hid_device(HidDeviceSpec {
        vendor_id: VENDOR_ID,
        product_id: PRODUCT_ID,
        bcd_device: BCD_DEVICE,
        max_power_ma: 100,
        in_endpoint: IN_ENDPOINT,
        out_endpoint: OUT_ENDPOINT,
        interval_ms: INTERVAL_MS,
        strings: ["Blueteeth".into(), NAME.into(), String::new()],
        report_descriptor: REPORT_DESCRIPTOR,
    })?;
    Ok(VirtualDevice::new(descriptors, Box::new(Handler)))
}

/// The keyboard and mouse of the phone at `phone`, as a node's device `dev`.
#[must_use]
pub fn announced(dev: u8, phone: &[u8; 6]) -> DevConnected {
    DevConnected {
        dev,
        transport: Transport::Le,
        address_type: 1,
        address: crate::phone::keys_address(phone),
        id_source: IdSource::UsbIf,
        vendor_id: VENDOR_ID,
        product_id: PRODUCT_ID,
        version: BCD_DEVICE,
        name: NAME.into(),
        descriptor: REPORT_DESCRIPTOR.to_vec(),
    }
}

/// The report of the keys held.
#[must_use]
pub fn keys_report(held: Keys) -> Vec<u8> {
    let mut report = vec![KEYS_REPORT, held.modifiers];
    report.extend_from_slice(&held.keys);
    report
}

/// The report of the mouse.
#[must_use]
pub fn mouse_report(moved: MouseMove) -> Vec<u8> {
    let mut report = vec![MOUSE_REPORT];
    report.extend(crate::touch_mouse::report(moved));
    report
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quick_switch::Keys as HeldKeys;
    use crate::test_data::Mover;

    #[test]
    fn its_reports_are_as_its_descriptor_says() {
        let held = Keys {
            modifiers: 0x02,
            keys: [0x04, 0, 0, 0, 0, 0],
        };
        let mut keys = HeldKeys::new(REPORT_DESCRIPTOR);
        let read = keys.input(&keys_report(held));
        let read: Vec<String> = read.iter().map(ToString::to_string).collect();
        assert_eq!(read, ["key:04", "key:E1"]);
        let moved = MouseMove {
            x: 300,
            y: -5,
            wheel: -1,
            buttons: 4,
        };
        let mover = Mover::new(REPORT_DESCRIPTOR);
        assert_eq!(mover.moved(&mouse_report(moved)), [300, -5, -1]);
        assert!(build().is_ok());
    }
}
