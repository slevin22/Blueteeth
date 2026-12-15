//! Demo devices for the M2 spike (plan §7, M2): a mouse that moves in a
//! circle, and a wired Xbox 360 controller. They prove the USB/IP path
//! before any Bluetooth device exists, and they back the integration tests.

// =============================================================================
// Imports
// =============================================================================

use log::info;

use crate::descriptors::{ConfigurationBuilder, DescriptorError, DeviceDescriptor};
use crate::device::{DeviceDescriptors, DeviceHandler, VirtualDevice};
use crate::usbip::InterfaceClass;

// =============================================================================
// Constants
// =============================================================================

/// pid.codes test VID/PID, reserved for exactly this kind of testing
/// (<https://pid.codes/1209/0001/>).
#[rustfmt::skip]
mod test_ids {
    pub const VENDOR_ID  : u16 = 0x1209;
    pub const PRODUCT_ID : u16 = 0x0001;
}

/// Wired Xbox 360 controller identity, which Windows' `xusb22` driver binds
/// to (plan §6).
#[rustfmt::skip]
mod xbox360_ids {
    pub const VENDOR_ID  : u16 = 0x045E;
    pub const PRODUCT_ID : u16 = 0x028E;
    pub const BCD_DEVICE : u16 = 0x0114;
}

/// Interrupt IN endpoint number the mouse reports on.
pub const MOUSE_IN_ENDPOINT: u8 = 1;

/// Interrupt IN endpoint number the Xbox 360 pad reports on.
pub const XBOX360_IN_ENDPOINT: u8 = 1;

/// Report interval, matching what a Bluetooth mouse manages (plan §6).
pub const DEMO_REPORT_INTERVAL_MS: u8 = 8;

/// HID class triple for a boot-protocol mouse (HID 1.11 appendix B).
const HID_BOOT_MOUSE: InterfaceClass = InterfaceClass {
    class: 0x03,
    subclass: 0x01,
    protocol: 0x02,
};

/// Vendor-specific interface triple of the Xbox 360 controller's gamepad
/// interface, as the real device reports it.
const XBOX360_GAMEPAD: InterfaceClass = InterfaceClass {
    class: 0xFF,
    subclass: 0x5D,
    protocol: 0x01,
};

/// Report descriptor: 3 buttons, then relative X, Y and wheel, one byte each.
/// Same layout as the HID boot mouse (HID 1.11 appendix B.2) plus a wheel.
#[rustfmt::skip]
const MOUSE_REPORT_DESCRIPTOR: [u8; 52] = [
    0x05, 0x01,  // Usage Page (Generic Desktop)
    0x09, 0x02,  // Usage (Mouse)
    0xA1, 0x01,  // Collection (Application)
    0x09, 0x01,  //   Usage (Pointer)
    0xA1, 0x00,  //   Collection (Physical)
    0x05, 0x09,  //     Usage Page (Button)
    0x19, 0x01,  //     Usage Minimum (1)
    0x29, 0x03,  //     Usage Maximum (3)
    0x15, 0x00,  //     Logical Minimum (0)
    0x25, 0x01,  //     Logical Maximum (1)
    0x95, 0x03,  //     Report Count (3)
    0x75, 0x01,  //     Report Size (1)
    0x81, 0x02,  //     Input (Data, Variable, Absolute)
    0x95, 0x01,  //     Report Count (1)
    0x75, 0x05,  //     Report Size (5)
    0x81, 0x03,  //     Input (Constant): padding to a byte
    0x05, 0x01,  //     Usage Page (Generic Desktop)
    0x09, 0x30,  //     Usage (X)
    0x09, 0x31,  //     Usage (Y)
    0x09, 0x38,  //     Usage (Wheel)
    0x15, 0x81,  //     Logical Minimum (-127)
    0x25, 0x7F,  //     Logical Maximum (127)
    0x75, 0x08,  //     Report Size (8)
    0x95, 0x03,  //     Report Count (3)
    0x81, 0x06,  //     Input (Data, Variable, Relative)
    0xC0,        //   End Collection
    0xC0,        // End Collection
];

/// Undocumented class descriptor (type 0x21) that follows the Xbox 360
/// controller's gamepad interface. Its contents come from descriptor dumps of
/// real controllers, as reproduced by open-source XInput device projects.
/// `xusb22` is believed to check it; M2's stretch goal tests that.
#[rustfmt::skip]
const XBOX360_UNKNOWN_DESCRIPTOR: [u8; 16] = [
    0x10, 0x21, 0x10, 0x01, 0x01, 0x24, 0x81, 0x14,
    0x03, 0x00, 0x03, 0x13, 0x02, 0x00, 0x03, 0x00,
];

/// Xbox 360 input report: message type 0x00, length 0x14 (20 bytes).
#[rustfmt::skip]
mod xbox360_report {
    pub const LEN          : usize = 20;
    pub const MESSAGE_TYPE : u8    = 0x00;
}

/// Radius and period of the demo mouse's circle.
#[rustfmt::skip]
mod circle {
    pub const RADIUS_PIXELS    : f64 = 200.0;
    pub const STEPS_PER_CIRCLE : u32 = 250;  // 2 s at the 8 ms report interval
}

// =============================================================================
// Types
// =============================================================================

/// Generates mouse reports that trace a circle. Positions are rounded before
/// differencing, so rounding error never accumulates and the circle closes.
#[derive(Debug, Default, Clone)]
pub struct CircleMotion {
    step: u32,
}

/// Logs what the host sends an emulated Xbox 360 pad (rumble and LED
/// commands), so the owner can report it from the M2 test.
struct Xbox360Handler;

impl DeviceHandler for Xbox360Handler {
    fn interrupt_out(&mut self, endpoint: u8, data: &[u8]) {
        info!("Xbox 360 OUT on endpoint {endpoint}: {data:02x?}");
    }
}

/// The mouse needs no device-specific behaviour.
struct PlainHandler;

impl DeviceHandler for PlainHandler {}

// =============================================================================
// Helpers
// =============================================================================

fn clamp_to_i8(value: i64) -> i8 {
    i8::try_from(value.clamp(i64::from(i8::MIN), i64::from(i8::MAX))).unwrap_or_default()
}

// =============================================================================
// Public API
// =============================================================================

impl CircleMotion {
    /// Point on the circle at `step`, in whole pixels. Rounded values within
    /// ±RADIUS_PIXELS convert to i64 exactly.
    #[allow(clippy::cast_possible_truncation)]
    fn position(step: u32) -> (i64, i64) {
        let angle = std::f64::consts::TAU * f64::from(step) / f64::from(circle::STEPS_PER_CIRCLE);
        let x = (circle::RADIUS_PIXELS * angle.cos()).round() as i64;
        let y = (circle::RADIUS_PIXELS * angle.sin()).round() as i64;
        (x, y)
    }

    /// The next 4-byte mouse report: buttons, X, Y, wheel.
    pub fn next_report(&mut self) -> [u8; 4] {
        let (x0, y0) = Self::position(self.step);
        self.step = (self.step + 1) % circle::STEPS_PER_CIRCLE;
        let (x1, y1) = Self::position(self.step);
        let dx = clamp_to_i8(x1 - x0).to_le_bytes()[0];
        let dy = clamp_to_i8(y1 - y0).to_le_bytes()[0];
        [0, dx, dy, 0]
    }
}

/// A full-speed HID mouse with the pid.codes test VID/PID.
///
/// # Errors
/// Only if the built-in descriptors are inconsistent, which tests rule out.
pub fn circle_mouse() -> Result<VirtualDevice, DescriptorError> {
    let report_len = MOUSE_REPORT_DESCRIPTOR.len() as u16;
    let configuration = ConfigurationBuilder::new(1, 100)
        .interface(0, 1, HID_BOOT_MOUSE, 0)
        .hid(report_len)?
        .interrupt_endpoint(0x80 | MOUSE_IN_ENDPOINT, 4, DEMO_REPORT_INTERVAL_MS)
        .build()?;

    let descriptors = DeviceDescriptors {
        device: DeviceDescriptor {
            usb_version: 0x0200,
            class: 0,
            subclass: 0,
            protocol: 0,
            max_packet_size0: 64,
            vendor_id: test_ids::VENDOR_ID,
            product_id: test_ids::PRODUCT_ID,
            bcd_device: 0x0100,
            manufacturer_index: 1,
            product_index: 2,
            serial_index: 0,
        },
        configuration,
        strings: vec!["BT Roam".into(), "BT Roam demo mouse".into()],
        report_descriptors: vec![(0, MOUSE_REPORT_DESCRIPTOR.to_vec())],
    };
    Ok(VirtualDevice::new(descriptors, Box::new(PlainHandler)))
}

/// A wired Xbox 360 controller: vendor class FF/FF/FF device, one gamepad
/// interface (FF/5D/01) with a 48-byte configuration, per plan §6.
///
/// # Errors
/// Only if the built-in descriptors are inconsistent, which tests rule out.
pub fn xbox360_pad() -> Result<VirtualDevice, DescriptorError> {
    let configuration = ConfigurationBuilder::new(1, 500)
        .interface(0, 2, XBOX360_GAMEPAD, 0)
        .raw(&XBOX360_UNKNOWN_DESCRIPTOR)?
        .interrupt_endpoint(0x80 | XBOX360_IN_ENDPOINT, 32, 1)
        .interrupt_endpoint(0x02, 32, 8)
        .build()?;

    let descriptors = DeviceDescriptors {
        device: DeviceDescriptor {
            usb_version: 0x0200,
            class: 0xFF,
            subclass: 0xFF,
            protocol: 0xFF,
            max_packet_size0: 8,
            vendor_id: xbox360_ids::VENDOR_ID,
            product_id: xbox360_ids::PRODUCT_ID,
            bcd_device: xbox360_ids::BCD_DEVICE,
            manufacturer_index: 1,
            product_index: 2,
            serial_index: 0,
        },
        configuration,
        strings: vec!["BT Roam".into(), "Controller".into()],
        report_descriptors: Vec::new(),
    };
    Ok(VirtualDevice::new(descriptors, Box::new(Xbox360Handler)))
}

/// An Xbox 360 input report with no buttons pressed and the left stick at
/// (`left_x`, `left_y`), each -32768..=32767 with up positive.
pub fn xbox360_report(left_x: i16, left_y: i16) -> [u8; xbox360_report::LEN] {
    let mut report = [0u8; xbox360_report::LEN];
    let [x_lo, x_hi] = left_x.to_le_bytes();
    let [y_lo, y_hi] = left_y.to_le_bytes();
    report[0] = xbox360_report::MESSAGE_TYPE;
    report[1] = xbox360_report::LEN as u8;
    report[6] = x_lo;
    report[7] = x_hi;
    report[8] = y_lo;
    report[9] = y_hi;
    report
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn circle_closes_exactly() {
        let mut motion = CircleMotion::default();
        let (mut x, mut y) = (0i64, 0i64);
        for _ in 0..circle::STEPS_PER_CIRCLE {
            let report = motion.next_report();
            x += i64::from(report[1] as i8);
            y += i64::from(report[2] as i8);
        }
        assert_eq!((x, y), (0, 0));
    }

    #[test]
    fn demo_devices_build() {
        circle_mouse().unwrap();
        xbox360_pad().unwrap();
    }

    #[test]
    fn xbox360_configuration_is_48_bytes() {
        let device = xbox360_pad().unwrap();
        let exported = device.exported("1-1", 1, 1);
        assert_eq!(exported.interfaces, vec![XBOX360_GAMEPAD]);
        assert_eq!((exported.vendor_id, exported.product_id), (0x045E, 0x028E));
        let configuration = ConfigurationBuilder::new(1, 500)
            .interface(0, 2, XBOX360_GAMEPAD, 0)
            .raw(&XBOX360_UNKNOWN_DESCRIPTOR)
            .unwrap()
            .interrupt_endpoint(0x81, 32, 1)
            .interrupt_endpoint(0x02, 32, 8)
            .build()
            .unwrap();
        assert_eq!(configuration.bytes.len(), 48);
    }

    #[test]
    fn xbox360_report_layout() {
        let report = xbox360_report(-1, 0x1234);
        assert_eq!(report[..2], [0x00, 0x14]);
        assert_eq!(report[6..10], [0xFF, 0xFF, 0x34, 0x12]);
    }
}
