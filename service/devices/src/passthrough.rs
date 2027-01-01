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

use crate::descriptors::{hid_device, DescriptorError, HidDeviceSpec};
use crate::device::{DeviceHandler, ReportType, VirtualDevice};
use crate::tunnel::frame::MAX_PAYLOAD;
use crate::tunnel::message::{DevConnected, IdSource, Message, Transport};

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

/// Full-speed interrupt endpoints: 64-byte packets, polled every 1 ms, the
/// fastest full speed allows. Reports arrive whenever the node sends them;
/// polling only bounds how long a ready report waits.
const INTERVAL_MS: u8 = 1;

/// The longest report a message to the node holds, after its device index and
/// report type.
const MAX_REPORT_LEN: usize = MAX_PAYLOAD - 2;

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
        if data.len() > MAX_REPORT_LEN {
            // Sending it would fail, which ends the node's whole link.
            warn!(
                "dev {}: report of {} bytes is too long; dropped",
                self.dev,
                data.len()
            );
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
    let (vendor_id, product_id, bcd_device) = match dev.id_source {
        IdSource::UsbIf => (dev.vendor_id, dev.product_id, dev.version),
        _ => (
            test_ids::VENDOR_ID,
            test_ids::PRODUCT_ID,
            BCD_DEVICE_UNKNOWN,
        ),
    };
    let descriptors = hid_device(HidDeviceSpec {
        vendor_id,
        product_id,
        bcd_device,
        max_power_ma: 100,
        in_endpoint: IN_ENDPOINT,
        out_endpoint: OUT_ENDPOINT,
        interval_ms: INTERVAL_MS,
        strings: ["Blueteeth".into(), product_name(dev), serial(dev)],
        report_descriptor: &dev.descriptor,
    })?;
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
    use crate::descriptors::served;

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
    fn a_report_too_long_for_the_link_is_dropped() {
        let (tx, rx) = mpsc::channel();
        let mut handler = PassthroughHandler {
            dev: 4,
            outputs: tx,
        };
        handler.interrupt_out(OUT_ENDPOINT, &[7; MAX_REPORT_LEN + 1]);
        assert!(rx.try_recv().is_err());
        handler.set_report(0, ReportType::Output, 7, &[7; MAX_REPORT_LEN]);
        assert!(rx.try_recv().unwrap().encode().is_ok());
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

    #[test]
    fn serves_its_descriptors_unchanged_for_an_unknown_device() {
        let mut device = build(&keyboard(), mpsc::channel().0).unwrap();
        let served = served::read(&mut device);
        #[rustfmt::skip]
        let device_descriptor: [u8; 18] = [0x12, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x40, 0x09, 0x12, 0x01, 0x00, 0x00, 0x01, 0x01, 0x02, 0x03, 0x01];
        #[rustfmt::skip]
        let configuration: [u8; 41] = [0x09, 0x02, 0x29, 0x00, 0x01, 0x01, 0x00, 0x80, 0x32, 0x09, 0x04, 0x00, 0x00, 0x02, 0x03, 0x00, 0x00, 0x00, 0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0x07, 0x00, 0x07, 0x05, 0x81, 0x03, 0x40, 0x00, 0x01, 0x07, 0x05, 0x02, 0x03, 0x40, 0x00, 0x01];
        #[rustfmt::skip]
        let hid: [u8; 9] = [0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0x07, 0x00];
        assert_eq!(served.device, device_descriptor);
        assert_eq!(served.configuration, configuration);
        assert_eq!(served.hid, hid);
        assert_eq!(served.report, keyboard().descriptor);
        assert_eq!(
            served.strings,
            ["Blueteeth", "Bluetooth device (Blueteeth)", "B4EE2500002A"]
        );
    }

    #[test]
    fn serves_the_devices_own_ids_when_it_reports_them() {
        let known = DevConnected {
            id_source: IdSource::UsbIf,
            vendor_id: 0x046D,
            product_id: 0xC52B,
            version: 0x1234,
            name: "TH80".into(),
            ..keyboard()
        };
        let mut device = build(&known, mpsc::channel().0).unwrap();
        let served = served::read(&mut device);
        #[rustfmt::skip]
        let device_descriptor: [u8; 18] = [0x12, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x40, 0x6D, 0x04, 0x2B, 0xC5, 0x34, 0x12, 0x01, 0x02, 0x03, 0x01];
        #[rustfmt::skip]
        let configuration: [u8; 41] = [0x09, 0x02, 0x29, 0x00, 0x01, 0x01, 0x00, 0x80, 0x32, 0x09, 0x04, 0x00, 0x00, 0x02, 0x03, 0x00, 0x00, 0x00, 0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0x07, 0x00, 0x07, 0x05, 0x81, 0x03, 0x40, 0x00, 0x01, 0x07, 0x05, 0x02, 0x03, 0x40, 0x00, 0x01];
        #[rustfmt::skip]
        let hid: [u8; 9] = [0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0x07, 0x00];
        assert_eq!(served.device, device_descriptor);
        assert_eq!(served.configuration, configuration);
        assert_eq!(served.hid, hid);
        assert_eq!(served.report, known.descriptor);
        assert_eq!(served.strings, ["Blueteeth", "TH80", "B4EE2500002A"]);
    }
}
