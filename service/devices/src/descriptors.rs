//! Builders for the USB descriptors a virtual device serves: device,
//! configuration (with interface, HID, endpoint and class-specific
//! descriptors inside it) and string descriptors.
//!
//! Reference: USB 2.0 specification chapter 9 ("USB 2.0 §9.6") and the HID
//! 1.11 specification ("HID 1.11 §6.2"). Descriptor fields are little-endian.

// =============================================================================
// Imports
// =============================================================================

use thiserror::Error;

use crate::device::DeviceDescriptors;
use crate::usbip::InterfaceClass;

// =============================================================================
// Constants
// =============================================================================

/// Descriptor type codes, aligned for comparison.
#[rustfmt::skip]
pub mod descriptor_type {
    /// Device descriptor (USB 2.0 §9.4, table 9-5).
    pub const DEVICE        : u8 = 0x01;
    /// Configuration descriptor (USB 2.0 §9.4, table 9-5).
    pub const CONFIGURATION : u8 = 0x02;
    /// String descriptor (USB 2.0 §9.4, table 9-5).
    pub const STRING        : u8 = 0x03;
    /// Interface descriptor (USB 2.0 §9.4, table 9-5).
    pub const INTERFACE     : u8 = 0x04;
    /// Endpoint descriptor (USB 2.0 §9.4, table 9-5).
    pub const ENDPOINT      : u8 = 0x05;
    /// HID descriptor (HID 1.11 §7.1).
    pub const HID           : u8 = 0x21;
    /// HID report descriptor (HID 1.11 §7.1).
    pub const HID_REPORT    : u8 = 0x22;
}

#[rustfmt::skip]
mod sizes {
    pub const DEVICE_LEN        : usize = 18;
    pub const CONFIGURATION_LEN : usize = 9;
    pub const INTERFACE_LEN     : usize = 9;
    pub const ENDPOINT_LEN      : usize = 7;
    /// Length of a HID descriptor with one class descriptor (HID 1.11 §6.2.1).
    pub const HID_LEN           : usize = 9;
}

pub use sizes::HID_LEN;
use sizes::*;

/// `bmAttributes` bit 7, which USB 2.0 §9.6.3 requires to be set.
const CONFIG_ATTRIBUTES_RESERVED: u8 = 0x80;

/// `bMaxPower` is in units of 2 mA (USB 2.0 §9.6.3).
const MAX_POWER_UNIT_MA: u16 = 2;

/// Endpoint type for sound the device takes at the host's pace: isochronous,
/// adaptive (USB 2.0 §9.6.6, `bmAttributes`).
const ENDPOINT_ISO_ADAPTIVE: u8 = 0x09;
/// For sound the device gives at its own pace: isochronous, asynchronous.
const ENDPOINT_ISO_ASYNCHRONOUS: u8 = 0x05;

/// Endpoint transfer type for interrupt endpoints (USB 2.0 §9.6.6, `bmAttributes`).
pub const ENDPOINT_INTERRUPT: u8 = 0x03;

/// Direction bit of `bEndpointAddress` (USB 2.0 §9.6.6).
pub const ENDPOINT_DIR_IN: u8 = 0x80;

/// HID class specification release 1.11, in BCD (HID 1.11 §6.2.1).
const HID_SPEC_RELEASE: u16 = 0x0111;

/// Language ID for US English, the only language we serve (USB LANGIDs table).
const LANGID_EN_US: u16 = 0x0409;

/// Plain HID interface: no boot protocol, so the host always uses the report
/// descriptor (HID 1.11 §4.2).
const HID_INTERFACE: InterfaceClass = InterfaceClass {
    class: 0x03,
    subclass: 0x00,
    protocol: 0x00,
};

/// Packet size of the control endpoint and of both interrupt endpoints of a
/// full-speed HID device (USB 2.0 §5.7.3, §9.6.6).
const HID_MAX_PACKET: u16 = 64;

/// USB specification release 2.0, in BCD (USB 2.0 §9.6.1, `bcdUSB`).
const USB_SPEC_RELEASE: u16 = 0x0200;

/// A string descriptor's length byte limits it to (255 - 2) / 2 UTF-16 units.
const MAX_STRING_UNITS: usize = 126;

// =============================================================================
// Types
// =============================================================================

/// Errors from building descriptors.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum DescriptorError {
    /// The configuration exceeds the 65535 bytes `wTotalLength` can describe.
    #[error("configuration descriptor is {0} bytes; the limit is 65535")]
    ConfigurationTooLong(usize),

    /// A class-specific descriptor whose length byte disagrees with its size.
    #[error("raw descriptor declares {declared} bytes but is {actual}")]
    RawLengthMismatch {
        /// `bLength` as written.
        declared: usize,
        /// Bytes actually supplied.
        actual: usize,
    },

    /// A HID descriptor was added before any interface.
    #[error("a HID descriptor must follow an interface descriptor")]
    HidWithoutInterface,

    /// More than 255 interfaces.
    #[error("too many interfaces")]
    TooManyInterfaces,
}

/// The fields of a device descriptor (USB 2.0 §9.6.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceDescriptor {
    /// `bcdUSB`, such as `0x0200`.
    pub usb_version: u16,
    /// `bDeviceClass`; 0 means "defined per interface".
    pub class: u8,
    /// `bDeviceSubClass`.
    pub subclass: u8,
    /// `bDeviceProtocol`.
    pub protocol: u8,
    /// `bMaxPacketSize0`: 8, 16, 32 or 64 at full speed.
    pub max_packet_size0: u8,
    /// `idVendor`.
    pub vendor_id: u16,
    /// `idProduct`.
    pub product_id: u16,
    /// `bcdDevice`.
    pub bcd_device: u16,
    /// `iManufacturer` string index, 0 for none.
    pub manufacturer_index: u8,
    /// `iProduct` string index, 0 for none.
    pub product_index: u8,
    /// `iSerialNumber` string index, 0 for none.
    pub serial_index: u8,
}

impl DeviceDescriptor {
    /// Encodes the descriptor. Virtual devices have exactly one configuration.
    pub fn to_bytes(&self) -> [u8; DEVICE_LEN] {
        let [usb_lo, usb_hi] = self.usb_version.to_le_bytes();
        let [vid_lo, vid_hi] = self.vendor_id.to_le_bytes();
        let [pid_lo, pid_hi] = self.product_id.to_le_bytes();
        let [bcd_lo, bcd_hi] = self.bcd_device.to_le_bytes();
        [
            DEVICE_LEN as u8,
            descriptor_type::DEVICE,
            usb_lo,
            usb_hi,
            self.class,
            self.subclass,
            self.protocol,
            self.max_packet_size0,
            vid_lo,
            vid_hi,
            pid_lo,
            pid_hi,
            bcd_lo,
            bcd_hi,
            self.manufacturer_index,
            self.product_index,
            self.serial_index,
            1, // bNumConfigurations
        ]
    }
}

/// An interrupt endpoint found while building a configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndpointInfo {
    /// `bEndpointAddress`, including the direction bit.
    pub address: u8,
    /// `wMaxPacketSize`.
    pub max_packet_size: u16,
}

impl EndpointInfo {
    /// Endpoint number without the direction bit.
    pub fn number(&self) -> u8 {
        self.address & !ENDPOINT_DIR_IN
    }

    /// Whether this is an IN (device-to-host) endpoint.
    pub fn is_in(&self) -> bool {
        self.address & ENDPOINT_DIR_IN != 0
    }
}

/// A finished configuration descriptor plus what was learned building it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Configuration {
    /// The full descriptor set returned by GET_DESCRIPTOR(configuration).
    pub bytes: Vec<u8>,
    /// `bConfigurationValue`.
    pub value: u8,
    /// Class triple of each interface, in order.
    pub interfaces: Vec<InterfaceClass>,
    /// Every interrupt endpoint.
    pub endpoints: Vec<EndpointInfo>,
    /// Every isochronous OUT endpoint: a packet each millisecond.
    pub sound_endpoints: Vec<EndpointInfo>,
    /// HID descriptor of each HID interface, keyed by interface number.
    pub hid_descriptors: Vec<(u8, [u8; HID_LEN])>,
}

/// Builds a configuration descriptor and the descriptors nested in it.
#[derive(Debug, Clone)]
pub struct ConfigurationBuilder {
    value: u8,
    attributes: u8,
    max_power_ma: u16,
    body: Vec<u8>,
    interfaces: Vec<InterfaceClass>,
    endpoints: Vec<EndpointInfo>,
    sound_endpoints: Vec<EndpointInfo>,
    hid_descriptors: Vec<(u8, [u8; HID_LEN])>,
    current_interface: Option<u8>,
}

impl ConfigurationBuilder {
    /// Starts configuration `value`, bus-powered, drawing `max_power_ma`.
    pub fn new(value: u8, max_power_ma: u16) -> Self {
        Self {
            value,
            attributes: CONFIG_ATTRIBUTES_RESERVED,
            max_power_ma,
            body: Vec::new(),
            interfaces: Vec::new(),
            endpoints: Vec::new(),
            sound_endpoints: Vec::new(),
            hid_descriptors: Vec::new(),
            current_interface: None,
        }
    }

    /// Adds an interface descriptor (USB 2.0 §9.6.5), alternate setting 0.
    pub fn interface(
        mut self,
        number: u8,
        num_endpoints: u8,
        class: InterfaceClass,
        string_index: u8,
    ) -> Self {
        self.interfaces.push(class);
        self.current_interface = Some(number);
        self.setting((number, 0), num_endpoints, class, string_index)
    }

    /// Adds another setting of the interface just added: `alternate`.
    pub fn alternate(self, alternate: u8, num_endpoints: u8, class: InterfaceClass) -> Self {
        let number = self.current_interface.unwrap_or_default();
        self.setting((number, alternate), num_endpoints, class, 0)
    }

    fn setting(
        mut self,
        (number, alternate): (u8, u8),
        num_endpoints: u8,
        class: InterfaceClass,
        string_index: u8,
    ) -> Self {
        self.body.extend_from_slice(&[
            INTERFACE_LEN as u8,
            descriptor_type::INTERFACE,
            number,
            alternate,
            num_endpoints,
            class.class,
            class.subclass,
            class.protocol,
            string_index,
        ]);
        self
    }

    /// Adds an endpoint for sound, from the host or (by `address`) to it: a packet of up to
    /// `max_packet_size` bytes each millisecond at high speed, which is every
    /// 8 microframes (USB 2.0 §9.6.6), with the two fields an Audio 1.0
    /// endpoint has more (USB Audio 1.0 §4.6.1.1).
    pub fn sound_endpoint(mut self, address: u8, max_packet_size: u16) -> Self {
        let [size_lo, size_hi] = max_packet_size.to_le_bytes();
        let kind = if address & ENDPOINT_DIR_IN == 0 {
            ENDPOINT_ISO_ADAPTIVE
        } else {
            ENDPOINT_ISO_ASYNCHRONOUS
        };
        self.body.extend_from_slice(&[
            9,
            descriptor_type::ENDPOINT,
            address,
            kind,
            size_lo,
            size_hi,
            4, // bInterval: 2^(4-1) microframes
            0, // bRefresh
            0, // bSynchAddress
        ]);
        self.sound_endpoints.push(EndpointInfo {
            address,
            max_packet_size,
        });
        self
    }

    /// Adds a HID descriptor (HID 1.11 §6.2.1) for the current interface,
    /// describing one report descriptor of `report_descriptor_len` bytes.
    ///
    /// # Errors
    /// [`DescriptorError::HidWithoutInterface`] if no interface was added yet.
    pub fn hid(mut self, report_descriptor_len: u16) -> Result<Self, DescriptorError> {
        let interface = self
            .current_interface
            .ok_or(DescriptorError::HidWithoutInterface)?;
        let [release_lo, release_hi] = HID_SPEC_RELEASE.to_le_bytes();
        let [len_lo, len_hi] = report_descriptor_len.to_le_bytes();
        let hid = [
            HID_LEN as u8,
            descriptor_type::HID,
            release_lo,
            release_hi,
            0, // bCountryCode: not localized
            1, // bNumDescriptors
            descriptor_type::HID_REPORT,
            len_lo,
            len_hi,
        ];
        self.body.extend_from_slice(&hid);
        self.hid_descriptors.push((interface, hid));
        Ok(self)
    }

    /// Adds an interrupt endpoint descriptor (USB 2.0 §9.6.6).
    /// `interval_ms` is the polling interval in frames (1 ms at full speed).
    pub fn interrupt_endpoint(
        mut self,
        address: u8,
        max_packet_size: u16,
        interval_ms: u8,
    ) -> Self {
        let [size_lo, size_hi] = max_packet_size.to_le_bytes();
        self.body.extend_from_slice(&[
            ENDPOINT_LEN as u8,
            descriptor_type::ENDPOINT,
            address,
            ENDPOINT_INTERRUPT,
            size_lo,
            size_hi,
            interval_ms,
        ]);
        self.endpoints.push(EndpointInfo {
            address,
            max_packet_size,
        });
        self
    }

    /// Adds a class- or vendor-specific descriptor verbatim.
    ///
    /// # Errors
    /// [`DescriptorError::RawLengthMismatch`] if its `bLength` is wrong.
    pub fn raw(mut self, descriptor: &[u8]) -> Result<Self, DescriptorError> {
        let declared = descriptor.first().copied().map_or(0, usize::from);
        if declared != descriptor.len() || declared < 2 {
            return Err(DescriptorError::RawLengthMismatch {
                declared,
                actual: descriptor.len(),
            });
        }
        self.body.extend_from_slice(descriptor);
        Ok(self)
    }

    /// Prepends the configuration descriptor (USB 2.0 §9.6.3) and finishes.
    ///
    /// # Errors
    /// [`DescriptorError::ConfigurationTooLong`] or
    /// [`DescriptorError::TooManyInterfaces`].
    pub fn build(self) -> Result<Configuration, DescriptorError> {
        let total = CONFIGURATION_LEN + self.body.len();
        let total_length =
            u16::try_from(total).map_err(|_| DescriptorError::ConfigurationTooLong(total))?;
        let num_interfaces =
            u8::try_from(self.interfaces.len()).map_err(|_| DescriptorError::TooManyInterfaces)?;
        let max_power = u8::try_from(self.max_power_ma / MAX_POWER_UNIT_MA).unwrap_or(u8::MAX);
        let [total_lo, total_hi] = total_length.to_le_bytes();

        let mut bytes = Vec::with_capacity(total);
        bytes.extend_from_slice(&[
            CONFIGURATION_LEN as u8,
            descriptor_type::CONFIGURATION,
            total_lo,
            total_hi,
            num_interfaces,
            self.value,
            0, // iConfiguration
            self.attributes,
            max_power,
        ]);
        bytes.extend_from_slice(&self.body);

        Ok(Configuration {
            bytes,
            value: self.value,
            interfaces: self.interfaces,
            endpoints: self.endpoints,
            sound_endpoints: self.sound_endpoints,
            hid_descriptors: self.hid_descriptors,
        })
    }
}

// =============================================================================
// HID devices
// =============================================================================

/// What differs between the virtual HID devices: one interface with a report
/// descriptor, an interrupt IN endpoint and an interrupt OUT endpoint.
#[derive(Debug, Clone)]
pub struct HidDeviceSpec<'a> {
    /// `idVendor`.
    pub vendor_id: u16,
    /// `idProduct`.
    pub product_id: u16,
    /// `bcdDevice`.
    pub bcd_device: u16,
    /// What the configuration says it draws, in mA.
    pub max_power_ma: u16,
    /// Interrupt IN endpoint number, without the direction bit.
    pub in_endpoint: u8,
    /// Interrupt OUT endpoint number.
    pub out_endpoint: u8,
    /// Polling interval of both endpoints, in 1 ms frames.
    pub interval_ms: u8,
    /// Strings 1 to 3: manufacturer, product and serial number.
    pub strings: [String; 3],
    /// The HID report descriptor.
    pub report_descriptor: &'a [u8],
}

/// The descriptors of a full-speed HID device that has one interface.
///
/// # Errors
/// [`DescriptorError::ConfigurationTooLong`] if the report descriptor is too
/// long for a HID descriptor to describe.
pub fn hid_device(spec: HidDeviceSpec<'_>) -> Result<DeviceDescriptors, DescriptorError> {
    let report_len = u16::try_from(spec.report_descriptor.len())
        .map_err(|_| DescriptorError::ConfigurationTooLong(spec.report_descriptor.len()))?;
    let configuration = ConfigurationBuilder::new(1, spec.max_power_ma)
        .interface(0, 2, HID_INTERFACE, 0)
        .hid(report_len)?
        .interrupt_endpoint(
            ENDPOINT_DIR_IN | spec.in_endpoint,
            HID_MAX_PACKET,
            spec.interval_ms,
        )
        .interrupt_endpoint(spec.out_endpoint, HID_MAX_PACKET, spec.interval_ms)
        .build()?;
    Ok(DeviceDescriptors {
        device: DeviceDescriptor {
            usb_version: USB_SPEC_RELEASE,
            class: 0,
            subclass: 0,
            protocol: 0,
            max_packet_size0: HID_MAX_PACKET as u8,
            vendor_id: spec.vendor_id,
            product_id: spec.product_id,
            bcd_device: spec.bcd_device,
            manufacturer_index: 1,
            product_index: 2,
            serial_index: 3,
        },
        configuration,
        strings: spec.strings.into(),
        report_descriptors: vec![(0, spec.report_descriptor.to_vec())],
    })
}

// =============================================================================
// String descriptors
// =============================================================================

/// String descriptor 0: the list of supported language IDs (USB 2.0 §9.6.7).
pub fn language_ids_descriptor() -> Vec<u8> {
    let [lang_lo, lang_hi] = LANGID_EN_US.to_le_bytes();
    vec![4, descriptor_type::STRING, lang_lo, lang_hi]
}

/// Encodes `text` as a UTF-16LE string descriptor (USB 2.0 §9.6.7),
/// truncated to the 126 code units a descriptor can hold.
pub fn string_descriptor(text: &str) -> Vec<u8> {
    let units: Vec<u16> = text.encode_utf16().take(MAX_STRING_UNITS).collect();
    let length = 2 + units.len() * 2;
    let mut bytes = Vec::with_capacity(length);
    bytes.push(u8::try_from(length).unwrap_or(u8::MAX));
    bytes.push(descriptor_type::STRING);
    for unit in units {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

// =============================================================================
// Test support
// =============================================================================

/// Reads a virtual device's descriptors the way the computer does, over
/// control transfers, so tests pin exactly what is served.
#[cfg(test)]
pub(crate) mod served {
    use crate::device::VirtualDevice;
    use crate::usbip::{Direction, SubmitCommand};

    /// Everything a host can read from a one-interface HID device.
    #[derive(Debug, PartialEq, Eq)]
    pub struct Served {
        pub device: Vec<u8>,
        pub configuration: Vec<u8>,
        pub hid: Vec<u8>,
        pub report: Vec<u8>,
        /// Strings 1 to 3, decoded.
        pub strings: Vec<String>,
    }

    fn get(device: &mut VirtualDevice, kind: u8, index: u8, interface: u8) -> Vec<u8> {
        let setup = [0x80, 6, index, kind, 0, interface, 0xFF, 0x0F];
        let command = SubmitCommand {
            seqnum: 1,
            devid: 0x0001_0001,
            direction: Direction::In,
            endpoint: 0,
            transfer_flags: 0,
            transfer_buffer_length: 0x0FFF,
            interval: 0,
            setup,
            out_data: Vec::new(),
            packets: Vec::new(),
        };
        device
            .submit(command)
            .map(|r| r.in_data)
            .unwrap_or_default()
    }

    /// Reads the descriptors of `device`, whose strings are 1 to 3.
    pub fn read(device: &mut VirtualDevice) -> Served {
        let strings = (1..=3)
            .map(|i| {
                let raw = get(device, 3, i, 0);
                let units: Vec<u16> = raw
                    .get(2..)
                    .unwrap_or_default()
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                String::from_utf16_lossy(&units)
            })
            .collect();
        Served {
            device: get(device, 1, 0, 0),
            configuration: get(device, 2, 0, 0),
            hid: get(device, 0x21, 0, 0),
            report: get(device, 0x22, 0, 0),
            strings,
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    const HID_MOUSE: InterfaceClass = InterfaceClass {
        class: 3,
        subclass: 1,
        protocol: 2,
    };

    #[test]
    fn device_descriptor_layout() {
        let descriptor = DeviceDescriptor {
            usb_version: 0x0200,
            class: 0,
            subclass: 0,
            protocol: 0,
            max_packet_size0: 64,
            vendor_id: 0x1209,
            product_id: 0x0001,
            bcd_device: 0x0100,
            manufacturer_index: 1,
            product_index: 2,
            serial_index: 3,
        };
        assert_eq!(
            descriptor.to_bytes(),
            [18, 1, 0x00, 0x02, 0, 0, 0, 64, 0x09, 0x12, 0x01, 0x00, 0x00, 0x01, 1, 2, 3, 1]
        );
    }

    #[test]
    fn configuration_has_correct_total_length_and_counts() {
        let configuration = ConfigurationBuilder::new(1, 100)
            .interface(0, 1, HID_MOUSE, 0)
            .hid(52)
            .unwrap()
            .interrupt_endpoint(0x81, 8, 1)
            .build()
            .unwrap();
        assert_eq!(configuration.bytes.len(), 9 + 9 + 9 + 7);
        assert_eq!(&configuration.bytes[..9], &[9, 2, 34, 0, 1, 1, 0, 0x80, 50]);
        assert_eq!(configuration.interfaces, vec![HID_MOUSE]);
        assert_eq!(configuration.endpoints[0].number(), 1);
        assert!(configuration.endpoints[0].is_in());
        assert_eq!(
            configuration.hid_descriptors[0],
            (0, [9, 0x21, 0x11, 0x01, 0, 1, 0x22, 52, 0])
        );
    }

    #[test]
    fn hid_before_interface_is_rejected() {
        let result = ConfigurationBuilder::new(1, 100).hid(10);
        assert_eq!(result.err(), Some(DescriptorError::HidWithoutInterface));
    }

    #[test]
    fn raw_descriptor_length_is_checked() {
        let result = ConfigurationBuilder::new(1, 100).raw(&[5, 0x21, 0]);
        assert_eq!(
            result.err(),
            Some(DescriptorError::RawLengthMismatch {
                declared: 5,
                actual: 3
            })
        );
    }

    #[test]
    fn string_descriptor_is_utf16le() {
        assert_eq!(string_descriptor("Hi"), vec![6, 3, b'H', 0, b'i', 0]);
    }

    #[test]
    fn long_string_is_truncated_to_fit() {
        let descriptor = string_descriptor(&"x".repeat(300));
        assert_eq!(descriptor.len(), 254);
        assert_eq!(descriptor[0], 254);
    }

    #[test]
    fn a_report_descriptor_too_long_for_a_hid_descriptor_is_refused() {
        let long = vec![0u8; 70_000];
        let spec = HidDeviceSpec {
            vendor_id: 1,
            product_id: 2,
            bcd_device: 3,
            max_power_ma: 100,
            in_endpoint: 1,
            out_endpoint: 2,
            interval_ms: 1,
            strings: ["a".into(), "b".into(), "c".into()],
            report_descriptor: &long,
        };
        assert_eq!(
            hid_device(spec).unwrap_err(),
            DescriptorError::ConfigurationTooLong(70_000)
        );
    }
}
