//! A Bluetooth HID device presented as a USB HID device (plan §6, M4).
//!
//! The virtual device has one HID interface whose report descriptor is the
//! Bluetooth device's own, so Windows (or Linux) loads its ordinary HID
//! drivers and the reports need no translation: an `INPUT_REPORT` from the
//! node goes out on the interrupt IN endpoint as it is, report ID first if
//! the device uses IDs, exactly as USB HID expects.
//!
//! Reports from the host (keyboard LEDs, rumble) arrive either on the
//! interrupt OUT endpoint or as `SET_REPORT` on the control pipe; both become
//! `OUTPUT_REPORT` messages for the node, sent through a channel because
//! [`DeviceHandler`] methods must not block.

// =============================================================================
// Imports
// =============================================================================

use std::sync::mpsc::Sender;

use log::{debug, warn};

use crate::descriptors::{ConfigurationBuilder, DescriptorError, DeviceDescriptor};
use crate::device::{DeviceDescriptors, DeviceHandler, ReportType, VirtualDevice};
use crate::tunnel::message::{DevConnected, IdSource, Message, Transport};
use crate::usbip::InterfaceClass;

// =============================================================================
// Constants
// =============================================================================

/// Interrupt IN endpoint number input reports go out on.
pub const IN_ENDPOINT: u8 = 1;
/// Interrupt OUT endpoint number the host may send output reports on.
pub const OUT_ENDPOINT: u8 = 2;

/// pid.codes test VID/PID, used when the device's own IDs aren't USB IDs
/// (<https://pid.codes/1209/0001/>).
#[rustfmt::skip]
mod test_ids {
    pub const VENDOR_ID  : u16 = 0x1209;
    pub const PRODUCT_ID : u16 = 0x0001;
}

/// Plain HID interface: no boot protocol, so the host always uses the report
/// descriptor (HID 1.11 §4.2).
const HID_INTERFACE: InterfaceClass = InterfaceClass {
    class: 0x03,
    subclass: 0x00,
    protocol: 0x00,
};

/// Full-speed interrupt endpoints: 64-byte packets, polled every 1 ms, the
/// fastest full speed allows. Reports arrive whenever the node sends them;
/// polling only bounds how long a ready report waits.
const MAX_PACKET: u16 = 64;
const INTERVAL_MS: u8 = 1;

const BCD_DEVICE_UNKNOWN: u16 = 0x0100;

// =============================================================================
// Types
// =============================================================================

/// Passes the host's reports to the node.
struct PassthroughHandler {
    dev: u8,
    outputs: Sender<Message>,
}

impl PassthroughHandler {
    fn forward(&self, report_type: u8, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let message = Message::OutputReport {
            dev: self.dev,
            report_type,
            report: data.to_vec(),
        };
        if self.outputs.send(message).is_err() {
            debug!("dev {}: node link gone; output report dropped", self.dev);
        }
    }
}

impl DeviceHandler for PassthroughHandler {
    // The data stage already starts with the report ID when the device uses
    // IDs (HID 1.11 §7.2.2), which is the protocol's format too.
    fn set_report(&mut self, _interface: u8, report_type: ReportType, _report_id: u8, data: &[u8]) {
        match report_type {
            ReportType::Output => self.forward(2, data),
            ReportType::Feature => self.forward(3, data),
            ReportType::Input => warn!("dev {}: SET_REPORT of an input report ignored", self.dev),
        }
    }

    fn interrupt_out(&mut self, _endpoint: u8, data: &[u8]) {
        self.forward(2, data);
    }
}

// =============================================================================
// Helpers
// =============================================================================

/// The product string: the device's name, or what it is.
pub(crate) fn product_name(dev: &DevConnected) -> String {
    if !dev.name.is_empty() {
        return dev.name.clone();
    }
    match dev.transport {
        Transport::Classic => "Bluetooth device (Blueteeth)".to_owned(),
        Transport::Le => "Bluetooth LE device (Blueteeth)".to_owned(),
        Transport::Other(_) => "Blueteeth device".to_owned(),
    }
}

/// The serial string: the Bluetooth address, so the host tells devices apart
/// and remembers each one's settings.
pub(crate) fn serial(dev: &DevConnected) -> String {
    dev.address.iter().map(|b| format!("{b:02X}")).collect()
}

// =============================================================================
// Public API
// =============================================================================

/// Builds the virtual USB device for a connected Bluetooth device. Output
/// reports from the host go to `outputs` as `OUTPUT_REPORT` messages.
///
/// # Errors
/// [`DescriptorError`] if the report descriptor is too long for a HID
/// descriptor, which the tunnel's 2048-byte limit rules out.
pub fn build(
    dev: &DevConnected,
    outputs: Sender<Message>,
) -> Result<VirtualDevice, DescriptorError> {
    let report_len = u16::try_from(dev.descriptor.len())
        .map_err(|_| DescriptorError::ConfigurationTooLong(dev.descriptor.len()))?;
    let configuration = ConfigurationBuilder::new(1, 100)
        .interface(0, 2, HID_INTERFACE, 0)
        .hid(report_len)?
        .interrupt_endpoint(0x80 | IN_ENDPOINT, MAX_PACKET, INTERVAL_MS)
        .interrupt_endpoint(OUT_ENDPOINT, MAX_PACKET, INTERVAL_MS)
        .build()?;

    let (vendor_id, product_id, bcd_device) = match dev.id_source {
        IdSource::UsbIf => (dev.vendor_id, dev.product_id, dev.version),
        _ => (
            test_ids::VENDOR_ID,
            test_ids::PRODUCT_ID,
            BCD_DEVICE_UNKNOWN,
        ),
    };
    let descriptors = DeviceDescriptors {
        device: DeviceDescriptor {
            usb_version: 0x0200,
            class: 0,
            subclass: 0,
            protocol: 0,
            max_packet_size0: 64,
            vendor_id,
            product_id,
            bcd_device,
            manufacturer_index: 1,
            product_index: 2,
            serial_index: 3,
        },
        configuration,
        strings: vec!["Blueteeth".into(), product_name(dev), serial(dev)],
        report_descriptors: vec![(0, dev.descriptor.clone())],
    };
    let handler = PassthroughHandler {
        dev: dev.dev,
        outputs,
    };
    Ok(VirtualDevice::new(descriptors, Box::new(handler)))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::mpsc;

    use super::*;

    fn keyboard() -> DevConnected {
        DevConnected {
            dev: 4,
            transport: Transport::Classic,
            address_type: 0,
            address: [0xB4, 0xEE, 0x25, 0x00, 0x00, 0x2A],
            id_source: IdSource::Unknown,
            vendor_id: 0,
            product_id: 0,
            version: 0,
            name: String::new(),
            descriptor: vec![0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0xC0],
        }
    }

    #[test]
    fn names_and_serial_come_from_the_device() {
        let dev = keyboard();
        assert_eq!(product_name(&dev), "Bluetooth device (Blueteeth)");
        assert_eq!(serial(&dev), "B4EE2500002A");
        let named = DevConnected {
            name: "TH80".into(),
            ..keyboard()
        };
        assert_eq!(product_name(&named), "TH80");
    }

    #[test]
    fn host_reports_become_output_messages() {
        let (tx, rx) = mpsc::channel();
        let mut handler = PassthroughHandler {
            dev: 4,
            outputs: tx,
        };
        handler.interrupt_out(OUT_ENDPOINT, &[1, 0x02]);
        handler.set_report(0, ReportType::Feature, 5, &[5, 9]);
        handler.set_report(0, ReportType::Output, 0, &[]); // nothing to send
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            vec![
                Message::OutputReport {
                    dev: 4,
                    report_type: 2,
                    report: vec![1, 2]
                },
                Message::OutputReport {
                    dev: 4,
                    report_type: 3,
                    report: vec![5, 9]
                },
            ]
        );
    }

    #[test]
    fn builds_a_device() {
        let (tx, _rx) = mpsc::channel();
        assert!(build(&keyboard(), tx).is_ok());
    }
}
