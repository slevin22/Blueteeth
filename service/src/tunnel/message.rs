//! Tunnel message payloads (protocol/tunnel.md §4).
//!
//! [`Message::decode`] turns a received frame's type and payload into a
//! [`Message`]; [`Message::encode`] goes the other way. Payloads longer than
//! their layout are accepted (later versions may add fields at the end);
//! shorter ones are an error. Text is decoded leniently: bad UTF-8 from a
//! node becomes U+FFFD rather than an error.

// =============================================================================
// Imports
// =============================================================================

use std::fmt;
use std::net::Ipv4Addr;

use thiserror::Error;

use super::frame::MAX_PAYLOAD;
use super::net::{NodeKey, KEY_LEN};

// =============================================================================
// Constants
// =============================================================================

/// The protocol version this code speaks.
pub const PROTOCOL_VERSION: u16 = 1;
/// Longest device name in `DEV_CONNECTED`.
pub const MAX_NAME: usize = 64;
/// Longest `LOG` text.
pub const MAX_LOG_TEXT: usize = 200;

/// Message type numbers (§4).
#[allow(missing_docs)] // the names are the documentation
pub mod kind {
    pub const HELLO: u8 = 0x01;
    pub const SYNC: u8 = 0x02;
    pub const DEV_CONNECTED: u8 = 0x10;
    pub const DEV_DISCONNECTED: u8 = 0x11;
    pub const INPUT_REPORT: u8 = 0x12;
    pub const OUTPUT_REPORT: u8 = 0x13;
    pub const PING: u8 = 0x20;
    pub const PONG: u8 = 0x21;
    pub const LOG: u8 = 0x22;
    pub const ERROR: u8 = 0x23;
    pub const LINK_QUALITY: u8 = 0x24;
    pub const GET_REPORT: u8 = 0x60;
    pub const REPORT_REPLY: u8 = 0x61;
    pub const NET_SETUP: u8 = 0x70;
    pub const NET_SETUP_DONE: u8 = 0x71;
    pub const WIFI_SETUP: u8 = 0x72;
    pub const WIFI_SETUP_DONE: u8 = 0x73;
    pub const WIFI_STATUS: u8 = 0x74;
    pub const WIFI_SCAN: u8 = 0x75;
    pub const WIFI_SCAN_RESULT: u8 = 0x76;
    pub const UPDATE_BEGIN: u8 = 0x77;
    pub const UPDATE_READY: u8 = 0x78;
    pub const UPDATE_DATA: u8 = 0x79;
    pub const UPDATE_ACK: u8 = 0x7A;
    pub const UPDATE_END: u8 = 0x7B;
    pub const UPDATE_DONE: u8 = 0x7C;
    pub const BLUETOOTH_SET: u8 = 0x7D;
    pub const BLUETOOTH_STATE: u8 = 0x7E;
}

/// Longest Wi-Fi network name (SSID), bytes.
pub const MAX_SSID: usize = 32;
/// Longest Wi-Fi password (WPA2 passphrase), bytes.
pub const MAX_WIFI_PASSWORD: usize = 63;
/// Most networks in one `WIFI_SCAN_RESULT`.
pub const MAX_SCAN_NETWORKS: usize = 24;
/// `LINK_QUALITY` rssi meaning the node has no reading (§11).
pub const RSSI_NOT_AVAILABLE: i8 = 127;

// =============================================================================
// Types
// =============================================================================

/// How a device is connected to its node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// Bluetooth Classic (BR/EDR).
    Classic,
    /// Bluetooth Low Energy.
    Le,
    /// A value this version doesn't know.
    Other(u8),
}

/// How a `GET_REPORT` went (`REPORT_REPLY` status, §4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyStatus {
    /// The report is in the reply.
    Ok,
    /// The device refused (HID handshake error, or an ATT error).
    Refused,
    /// Another `GET_REPORT` for the device was still running.
    Busy,
    /// The device has no such report.
    NoSuchReport,
    /// The device didn't answer in time.
    TimedOut,
    /// The node couldn't send the request.
    SendFailed,
    /// A status this version doesn't know.
    Other(u8),
}

impl ReplyStatus {
    /// Decodes the status byte.
    pub fn from_byte(byte: u8) -> Self {
        match byte {
            0 => Self::Ok,
            1 => Self::Refused,
            2 => Self::Busy,
            3 => Self::NoSuchReport,
            4 => Self::TimedOut,
            5 => Self::SendFailed,
            other => Self::Other(other),
        }
    }

    /// The status byte.
    pub fn to_byte(self) -> u8 {
        match self {
            Self::Ok => 0,
            Self::Refused => 1,
            Self::Busy => 2,
            Self::NoSuchReport => 3,
            Self::TimedOut => 4,
            Self::SendFailed => 5,
            Self::Other(byte) => byte,
        }
    }
}

/// Where a device's vendor and product IDs come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdSource {
    /// Not known; the IDs are 0.
    Unknown,
    /// Assigned by the Bluetooth SIG.
    BluetoothSig,
    /// Assigned by the USB-IF, so they can be presented as USB IDs as they are.
    UsbIf,
    /// A value this version doesn't know.
    Other(u8),
}

/// `HELLO`: who the node is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    /// The node's protocol version.
    pub protocol_version: u16,
    /// Firmware version: major, minor, patch.
    pub firmware: [u8; 3],
    /// Devices the node can hold at once.
    pub max_devices: u8,
    /// Largest payload the node accepts.
    pub max_payload: u16,
}

/// `DEV_CONNECTED`: a device is connected and its report descriptor known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevConnected {
    /// The node's index for the device.
    pub dev: u8,
    /// Classic or LE.
    pub transport: Transport,
    /// 0 public, 1 random (LE only).
    pub address_type: u8,
    /// Bluetooth address, most significant byte first.
    pub address: [u8; 6],
    /// Where the IDs below come from.
    pub id_source: IdSource,
    /// Vendor ID, 0 if unknown.
    pub vendor_id: u16,
    /// Product ID, 0 if unknown.
    pub product_id: u16,
    /// Product version, 0 if unknown.
    pub version: u16,
    /// The device's name.
    pub name: String,
    /// The HID report descriptor.
    pub descriptor: Vec<u8>,
}

/// A Wi-Fi password on its way to a node. `Debug` doesn't show it, and its
/// bytes are overwritten with zeros when it's dropped.
#[derive(Clone, PartialEq, Eq)]
pub struct WifiPassword(Vec<u8>);

/// `WIFI_STATUS`: the node's Wi-Fi and network-link state (firmware 0.8.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiStatus {
    /// A network is stored.
    pub configured: bool,
    /// CYW43 link status: 0 down, 1 joining, 2 joined without an address,
    /// 3 up, -1 failed, -2 network not found, -3 wrong password.
    pub link_status: i8,
    /// Signal, dBm; 0 when unknown.
    pub rssi: i8,
    /// The node's address; 0.0.0.0 when it has none.
    pub ipv4: Ipv4Addr,
    /// The tunnel over Wi-Fi: 0 idle, 1 connecting, 2 handshake, 3 connected.
    pub net: u8,
    /// The stored network's name.
    pub ssid: String,
}

/// One network in a `WIFI_SCAN_RESULT` (firmware 0.8.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiNetwork {
    /// The network's name.
    pub ssid: String,
    /// Signal, dBm.
    pub rssi: i8,
    /// It needs a password.
    pub secured: bool,
    /// The 2.4 GHz channel.
    pub channel: u8,
}

/// A message (§4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// Node → service: who the node is.
    Hello(Hello),
    /// Service → node: send `HELLO` and every connected device.
    Sync,
    /// Node → service: a device connected.
    DevConnected(DevConnected),
    /// Node → service: a device went away, with the HCI reason (0 if unknown).
    DevDisconnected {
        /// The node's index for the device.
        dev: u8,
        /// Bluetooth disconnect reason.
        reason: u8,
    },
    /// Node → service: an input report, report ID first if the device uses IDs.
    InputReport {
        /// The node's index for the device.
        dev: u8,
        /// The report bytes.
        report: Vec<u8>,
    },
    /// Service → node: a report for the device.
    OutputReport {
        /// The node's index for the device.
        dev: u8,
        /// 2 output, 3 feature.
        report_type: u8,
        /// The report bytes, report ID first if the device uses IDs.
        report: Vec<u8>,
    },
    /// Service → node: read a report from the device (firmware 0.5).
    GetReport {
        /// The node's index for the device.
        dev: u8,
        /// 1 input, 2 output, 3 feature.
        report_type: u8,
        /// 0 if the device doesn't use report IDs.
        report_id: u8,
        /// Echoed in the `REPORT_REPLY`.
        request: u16,
    },
    /// Node → service: the answer to a `GET_REPORT`.
    ReportReply {
        /// The node's index for the device.
        dev: u8,
        /// From the `GET_REPORT`.
        request: u16,
        /// See [`ReplyStatus`].
        status: ReplyStatus,
        /// From the `GET_REPORT`.
        report_type: u8,
        /// The report, report ID first if the device uses IDs. Empty unless
        /// the status is [`ReplyStatus::Ok`].
        report: Vec<u8>,
    },
    /// Either way: please answer with `PONG`.
    Ping {
        /// Echoed in the answer.
        cookie: u32,
    },
    /// Either way: the answer to a `PING`.
    Pong {
        /// From the `PING`.
        cookie: u32,
        /// The `PING` frame's timestamp.
        ping_time: u32,
    },
    /// Node → service: a log line. Level 1 error to 4 debug.
    Log {
        /// 1 error, 2 warning, 3 info, 4 debug.
        level: u8,
        /// The line.
        text: String,
    },
    /// Either way: a frame couldn't be acted on.
    Error {
        /// 1 unknown type, 2 too short, 3 no such device, 4 report refused.
        code: u8,
        /// Type of the frame that caused it.
        frame_type: u8,
        /// Seq of the frame that caused it.
        frame_seq: u16,
    },
    /// Service → node, over USB only: the key and address for the tunnel
    /// over Wi-Fi (§8). Its `Debug` doesn't show the key.
    NetSetup {
        /// The node's key.
        key: NodeKey,
        /// The service's IPv4 address on the LAN.
        address: Ipv4Addr,
        /// The TCP port the service listens on.
        port: u16,
    },
    /// Node → service: the answer to `NET_SETUP`.
    NetSetupDone {
        /// 0 stored, 1 refused.
        status: u8,
    },
    /// Service → node, over USB only: join this Wi-Fi network (an empty
    /// SSID forgets the stored one). Its `Debug` doesn't show the password.
    WifiSetup {
        /// The network's name; empty to forget.
        ssid: Vec<u8>,
        /// Its password: empty for an open network, else 8 to 63 bytes.
        password: WifiPassword,
    },
    /// Node → service: the answer to `WIFI_SETUP`.
    WifiSetupDone {
        /// 0 stored and joining, 1 refused.
        status: u8,
    },
    /// Node → service: its Wi-Fi state, on each change and after `SYNC`.
    WifiStatus(WifiStatus),
    /// Service → node, over USB only: scan for Wi-Fi networks (firmware 0.8.3).
    WifiScan,
    /// Node → service: the scan ended.
    WifiScanResult {
        /// 0 done, 1 couldn't scan.
        status: u8,
        /// The networks found, strongest first.
        networks: Vec<WifiNetwork>,
    },
    /// Service → node: a firmware update follows (docs/ota.md §3).
    UpdateBegin {
        /// The image's size, bytes.
        size: u32,
        /// The image's SHA-256.
        sha256: [u8; 32],
        /// Its version, major/minor/patch.
        version: [u8; 3],
    },
    /// Node → service: the answer to `UPDATE_BEGIN`.
    UpdateReady {
        /// 0 ok, 1 busy, 2 too big, 3 no partition table, 4 bad request.
        status: u8,
        /// The largest data chunk it accepts, bytes.
        chunk: u16,
    },
    /// Service → node: part of the image.
    UpdateData {
        /// Where `data` goes in the image.
        offset: u32,
        /// The bytes (at most the node's chunk).
        data: Vec<u8>,
    },
    /// Node → service: the answer to `UPDATE_DATA`.
    UpdateAck {
        /// The offset of the next byte it wants.
        offset: u32,
        /// 0 ok, 1 out of order, 2 flash error, 3 not started.
        status: u8,
    },
    /// Service → node: the whole image was sent; check it and restart.
    UpdateEnd,
    /// Node → service: the answer to `UPDATE_END`.
    UpdateDone {
        /// 0 verified (restarting), 1 hash mismatch, 2 size mismatch,
        /// 3 flash error, 4 not started.
        status: u8,
    },
    /// Service → node: turn the node's Bluetooth on or off (firmware
    /// 0.9.2, `protocol/tunnel.md` §10). The node keeps it in flash.
    BluetoothSet {
        /// On (1) or off (0).
        enabled: bool,
    },
    /// Node → service: whether its Bluetooth is on. Sent after `HELLO`, in
    /// answer to every `BLUETOOTH_SET`, and when the console changes it.
    BluetoothState {
        /// On (1) or off (0).
        enabled: bool,
    },
    /// Node → service: a connected device's signal (firmware 0.9.5,
    /// `protocol/tunnel.md` §11), once a second for each device.
    LinkQuality {
        /// The node's index for the device.
        dev: u8,
        /// dBm as the node's controller reports it; [`RSSI_NOT_AVAILABLE`]
        /// when it has none (see [`Message::link_quality_dbm`]).
        rssi: i8,
    },
    /// A type this version doesn't know; kept so it can be logged (§4).
    Unknown {
        /// The frame's type.
        kind: u8,
        /// Its payload, untouched.
        payload: Vec<u8>,
    },
}

/// Why a payload couldn't be read or built.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum MessageError {
    /// A received payload is shorter than its layout.
    #[error("type 0x{kind:02X} payload is {got} bytes, too short for its layout")]
    TooShort {
        /// The frame's type.
        kind: u8,
        /// The payload's length.
        got: usize,
    },
    /// A message to send breaks a limit of the protocol.
    #[error("can't send type 0x{kind:02X}: {reason}")]
    Invalid {
        /// The message's type.
        kind: u8,
        /// Which limit.
        reason: &'static str,
    },
}

/// Reads a payload field by field, failing on the first field that's missing.
struct Cursor<'a> {
    bytes: &'a [u8],
    kind: u8,
    payload_length: usize,
}

// =============================================================================
// Helpers
// =============================================================================

impl<'a> Cursor<'a> {
    fn too_short(&self) -> MessageError {
        MessageError::TooShort {
            kind: self.kind,
            got: self.payload_length,
        }
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], MessageError> {
        let error = self.too_short();
        let (head, rest) = self.bytes.split_at_checked(count).ok_or(error)?;
        self.bytes = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], MessageError> {
        let error = self.too_short();
        self.take(N)?.try_into().map_err(|_| error)
    }

    fn u8(&mut self) -> Result<u8, MessageError> {
        Ok(self.array::<1>()?[0])
    }

    fn u16(&mut self) -> Result<u16, MessageError> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    fn u32(&mut self) -> Result<u32, MessageError> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    /// Everything left; at least one byte.
    fn rest_nonempty(&mut self) -> Result<Vec<u8>, MessageError> {
        if self.bytes.is_empty() {
            return Err(self.too_short());
        }
        Ok(std::mem::take(&mut self.bytes).to_vec())
    }
}

impl Transport {
    fn from_byte(byte: u8) -> Self {
        match byte {
            1 => Self::Classic,
            2 => Self::Le,
            other => Self::Other(other),
        }
    }

    fn to_byte(self) -> u8 {
        match self {
            Self::Classic => 1,
            Self::Le => 2,
            Self::Other(other) => other,
        }
    }
}

impl IdSource {
    fn from_byte(byte: u8) -> Self {
        match byte {
            0 => Self::Unknown,
            1 => Self::BluetoothSig,
            2 => Self::UsbIf,
            other => Self::Other(other),
        }
    }

    fn to_byte(self) -> u8 {
        match self {
            Self::Unknown => 0,
            Self::BluetoothSig => 1,
            Self::UsbIf => 2,
            Self::Other(other) => other,
        }
    }
}

fn invalid(kind: u8, reason: &'static str) -> MessageError {
    MessageError::Invalid { kind, reason }
}

impl WifiPassword {
    /// A password from its bytes (taken, not copied).
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// Its length in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether it's empty (an open network).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for WifiPassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WifiPassword(..)")
    }
}

impl Drop for WifiPassword {
    fn drop(&mut self) {
        self.0.fill(0);
        std::hint::black_box(&mut self.0);
    }
}

// =============================================================================
// Public API
// =============================================================================

impl Message {
    /// The message's type number.
    #[must_use]
    pub fn kind(&self) -> u8 {
        match self {
            Self::Hello(_) => kind::HELLO,
            Self::Sync => kind::SYNC,
            Self::DevConnected(_) => kind::DEV_CONNECTED,
            Self::DevDisconnected { .. } => kind::DEV_DISCONNECTED,
            Self::InputReport { .. } => kind::INPUT_REPORT,
            Self::OutputReport { .. } => kind::OUTPUT_REPORT,
            Self::GetReport { .. } => kind::GET_REPORT,
            Self::ReportReply { .. } => kind::REPORT_REPLY,
            Self::Ping { .. } => kind::PING,
            Self::Pong { .. } => kind::PONG,
            Self::Log { .. } => kind::LOG,
            Self::Error { .. } => kind::ERROR,
            Self::NetSetup { .. } => kind::NET_SETUP,
            Self::NetSetupDone { .. } => kind::NET_SETUP_DONE,
            Self::WifiSetup { .. } => kind::WIFI_SETUP,
            Self::WifiSetupDone { .. } => kind::WIFI_SETUP_DONE,
            Self::WifiStatus(_) => kind::WIFI_STATUS,
            Self::WifiScan => kind::WIFI_SCAN,
            Self::WifiScanResult { .. } => kind::WIFI_SCAN_RESULT,
            Self::UpdateBegin { .. } => kind::UPDATE_BEGIN,
            Self::UpdateReady { .. } => kind::UPDATE_READY,
            Self::UpdateData { .. } => kind::UPDATE_DATA,
            Self::UpdateAck { .. } => kind::UPDATE_ACK,
            Self::UpdateEnd => kind::UPDATE_END,
            Self::UpdateDone { .. } => kind::UPDATE_DONE,
            Self::BluetoothSet { .. } => kind::BLUETOOTH_SET,
            Self::BluetoothState { .. } => kind::BLUETOOTH_STATE,
            Self::LinkQuality { .. } => kind::LINK_QUALITY,
            Self::Unknown { kind, .. } => *kind,
        }
    }

    /// Reads a received frame's payload.
    ///
    /// # Errors
    ///
    /// [`MessageError::TooShort`] if the payload is shorter than the type's
    /// layout.
    pub fn decode(kind: u8, payload: &[u8]) -> Result<Self, MessageError> {
        let mut c = Cursor {
            bytes: payload,
            kind,
            payload_length: payload.len(),
        };
        Ok(match kind {
            kind::HELLO => Self::Hello(Hello {
                protocol_version: c.u16()?,
                firmware: c.array()?,
                max_devices: c.u8()?,
                max_payload: c.u16()?,
            }),
            kind::SYNC => Self::Sync,
            kind::DEV_CONNECTED => {
                let dev = c.u8()?;
                let transport = Transport::from_byte(c.u8()?);
                let address_type = c.u8()?;
                let address = c.array()?;
                let id_source = IdSource::from_byte(c.u8()?);
                let vendor_id = c.u16()?;
                let product_id = c.u16()?;
                let version = c.u16()?;
                let name_length = usize::from(c.u8()?);
                let name = String::from_utf8_lossy(c.take(name_length)?).into_owned();
                let descriptor_length = usize::from(c.u16()?);
                if descriptor_length == 0 {
                    return Err(c.too_short());
                }
                let descriptor = c.take(descriptor_length)?.to_vec();
                Self::DevConnected(DevConnected {
                    dev,
                    transport,
                    address_type,
                    address,
                    id_source,
                    vendor_id,
                    product_id,
                    version,
                    name,
                    descriptor,
                })
            }
            kind::DEV_DISCONNECTED => Self::DevDisconnected {
                dev: c.u8()?,
                reason: c.u8()?,
            },
            kind::INPUT_REPORT => Self::InputReport {
                dev: c.u8()?,
                report: c.rest_nonempty()?,
            },
            kind::OUTPUT_REPORT => Self::OutputReport {
                dev: c.u8()?,
                report_type: c.u8()?,
                report: c.rest_nonempty()?,
            },
            kind::GET_REPORT => Self::GetReport {
                dev: c.u8()?,
                report_type: c.u8()?,
                report_id: c.u8()?,
                request: c.u16()?,
            },
            kind::REPORT_REPLY => {
                let dev = c.u8()?;
                let request = c.u16()?;
                let status = ReplyStatus::from_byte(c.u8()?);
                let report_type = c.u8()?;
                let report = if status == ReplyStatus::Ok {
                    c.bytes.to_vec()
                } else {
                    Vec::new()
                };
                Self::ReportReply {
                    dev,
                    request,
                    status,
                    report_type,
                    report,
                }
            }
            kind::PING => Self::Ping { cookie: c.u32()? },
            kind::PONG => Self::Pong {
                cookie: c.u32()?,
                ping_time: c.u32()?,
            },
            kind::LOG => Self::Log {
                level: c.u8()?,
                text: String::from_utf8_lossy(c.bytes).into_owned(),
            },
            kind::ERROR => Self::Error {
                code: c.u8()?,
                frame_type: c.u8()?,
                frame_seq: c.u16()?,
            },
            kind::NET_SETUP => Self::NetSetup {
                key: NodeKey::from_bytes(c.array::<KEY_LEN>()?),
                address: Ipv4Addr::from(c.array::<4>()?),
                port: c.u16()?,
            },
            kind::NET_SETUP_DONE => Self::NetSetupDone { status: c.u8()? },
            kind::WIFI_SETUP => {
                let ssid_length = usize::from(c.u8()?);
                let ssid = c.take(ssid_length)?.to_vec();
                let password_length = usize::from(c.u8()?);
                let password = WifiPassword::new(c.take(password_length)?.to_vec());
                Self::WifiSetup { ssid, password }
            }
            kind::WIFI_SETUP_DONE => Self::WifiSetupDone { status: c.u8()? },
            kind::WIFI_STATUS => {
                let configured = c.u8()? != 0;
                let link_status = i8::from_le_bytes([c.u8()?]);
                let rssi = i8::from_le_bytes([c.u8()?]);
                let ipv4 = Ipv4Addr::from(c.array::<4>()?);
                let net = c.u8()?;
                let ssid_length = usize::from(c.u8()?);
                let ssid = String::from_utf8_lossy(c.take(ssid_length)?).into_owned();
                Self::WifiStatus(WifiStatus {
                    configured,
                    link_status,
                    rssi,
                    ipv4,
                    net,
                    ssid,
                })
            }
            kind::WIFI_SCAN => Self::WifiScan,
            kind::WIFI_SCAN_RESULT => {
                let status = c.u8()?;
                let count = usize::from(c.u8()?);
                let mut networks = Vec::with_capacity(count.min(MAX_SCAN_NETWORKS));
                for _ in 0..count {
                    let rssi = i8::from_le_bytes([c.u8()?]);
                    let secured = c.u8()? != 0;
                    let channel = c.u8()?;
                    let ssid_length = usize::from(c.u8()?);
                    let ssid = String::from_utf8_lossy(c.take(ssid_length)?).into_owned();
                    networks.push(WifiNetwork {
                        ssid,
                        rssi,
                        secured,
                        channel,
                    });
                }
                Self::WifiScanResult { status, networks }
            }
            kind::UPDATE_BEGIN => Self::UpdateBegin {
                size: c.u32()?,
                sha256: c.array()?,
                version: c.array()?,
            },
            kind::UPDATE_READY => Self::UpdateReady {
                status: c.u8()?,
                chunk: c.u16()?,
            },
            kind::UPDATE_DATA => Self::UpdateData {
                offset: c.u32()?,
                data: c.rest_nonempty()?,
            },
            kind::UPDATE_ACK => Self::UpdateAck {
                offset: c.u32()?,
                status: c.u8()?,
            },
            kind::UPDATE_END => Self::UpdateEnd,
            kind::UPDATE_DONE => Self::UpdateDone { status: c.u8()? },
            kind::BLUETOOTH_SET => Self::BluetoothSet {
                enabled: c.u8()? != 0,
            },
            kind::BLUETOOTH_STATE => Self::BluetoothState {
                enabled: c.u8()? != 0,
            },
            kind::LINK_QUALITY => Self::LinkQuality {
                dev: c.u8()?,
                rssi: i8::from_le_bytes([c.u8()?]),
            },
            other => Self::Unknown {
                kind: other,
                payload: payload.to_vec(),
            },
        })
    }

    /// A `LINK_QUALITY` rssi as dBm: `None` for [`RSSI_NOT_AVAILABLE`].
    #[must_use]
    pub fn link_quality_dbm(rssi: i8) -> Option<i8> {
        (rssi != RSSI_NOT_AVAILABLE).then_some(rssi)
    }

    /// The payload to send for this message.
    ///
    /// # Errors
    ///
    /// [`MessageError::Invalid`] if the message breaks a protocol limit: a
    /// name over [`MAX_NAME`] bytes, an empty descriptor or report, log text
    /// over [`MAX_LOG_TEXT`] bytes, or a payload over the frame limit.
    pub fn encode(&self) -> Result<Vec<u8>, MessageError> {
        let kind = self.kind();
        let mut out = Vec::new();
        match self {
            Self::Hello(hello) => {
                out.extend_from_slice(&hello.protocol_version.to_le_bytes());
                out.extend_from_slice(&hello.firmware);
                out.push(hello.max_devices);
                out.extend_from_slice(&hello.max_payload.to_le_bytes());
            }
            Self::Sync => {}
            Self::DevConnected(dev) => {
                let name_length = u8::try_from(dev.name.len())
                    .ok()
                    .filter(|&n| usize::from(n) <= MAX_NAME)
                    .ok_or(invalid(kind, "name over 64 bytes"))?;
                if dev.descriptor.is_empty() {
                    return Err(invalid(kind, "empty report descriptor"));
                }
                let descriptor_length = u16::try_from(dev.descriptor.len())
                    .map_err(|_| invalid(kind, "payload over 2048 bytes"))?;
                out.extend_from_slice(&[dev.dev, dev.transport.to_byte(), dev.address_type]);
                out.extend_from_slice(&dev.address);
                out.push(dev.id_source.to_byte());
                out.extend_from_slice(&dev.vendor_id.to_le_bytes());
                out.extend_from_slice(&dev.product_id.to_le_bytes());
                out.extend_from_slice(&dev.version.to_le_bytes());
                out.push(name_length);
                out.extend_from_slice(dev.name.as_bytes());
                out.extend_from_slice(&descriptor_length.to_le_bytes());
                out.extend_from_slice(&dev.descriptor);
            }
            Self::DevDisconnected { dev, reason } => out.extend_from_slice(&[*dev, *reason]),
            Self::InputReport { dev, report } => {
                if report.is_empty() {
                    return Err(invalid(kind, "empty report"));
                }
                out.push(*dev);
                out.extend_from_slice(report);
            }
            Self::OutputReport {
                dev,
                report_type,
                report,
            } => {
                if report.is_empty() {
                    return Err(invalid(kind, "empty report"));
                }
                out.extend_from_slice(&[*dev, *report_type]);
                out.extend_from_slice(report);
            }
            Self::GetReport {
                dev,
                report_type,
                report_id,
                request,
            } => {
                out.extend_from_slice(&[*dev, *report_type, *report_id]);
                out.extend_from_slice(&request.to_le_bytes());
            }
            Self::ReportReply {
                dev,
                request,
                status,
                report_type,
                report,
            } => {
                out.push(*dev);
                out.extend_from_slice(&request.to_le_bytes());
                out.extend_from_slice(&[status.to_byte(), *report_type]);
                if *status == ReplyStatus::Ok {
                    out.extend_from_slice(report);
                }
            }
            Self::Ping { cookie } => out.extend_from_slice(&cookie.to_le_bytes()),
            Self::Pong { cookie, ping_time } => {
                out.extend_from_slice(&cookie.to_le_bytes());
                out.extend_from_slice(&ping_time.to_le_bytes());
            }
            Self::Log { level, text } => {
                if text.len() > MAX_LOG_TEXT {
                    return Err(invalid(kind, "log text over 200 bytes"));
                }
                out.push(*level);
                out.extend_from_slice(text.as_bytes());
            }
            Self::Error {
                code,
                frame_type,
                frame_seq,
            } => {
                out.extend_from_slice(&[*code, *frame_type]);
                out.extend_from_slice(&frame_seq.to_le_bytes());
            }
            Self::NetSetup { key, address, port } => {
                out.extend_from_slice(key.as_bytes());
                out.extend_from_slice(&address.octets());
                out.extend_from_slice(&port.to_le_bytes());
            }
            Self::NetSetupDone { status } => out.push(*status),
            Self::WifiSetup { ssid, password } => {
                if ssid.len() > MAX_SSID {
                    return Err(invalid(kind, "SSID over 32 bytes"));
                }
                if password.0.len() > MAX_WIFI_PASSWORD {
                    return Err(invalid(kind, "password over 63 bytes"));
                }
                out.push(u8::try_from(ssid.len()).unwrap_or(0));
                out.extend_from_slice(ssid);
                out.push(u8::try_from(password.0.len()).unwrap_or(0));
                out.extend_from_slice(&password.0);
            }
            Self::WifiSetupDone { status } => out.push(*status),
            Self::WifiStatus(status) => {
                let ssid_length = u8::try_from(status.ssid.len())
                    .ok()
                    .filter(|&n| usize::from(n) <= MAX_SSID)
                    .ok_or(invalid(kind, "SSID over 32 bytes"))?;
                out.push(u8::from(status.configured));
                out.extend_from_slice(&status.link_status.to_le_bytes());
                out.extend_from_slice(&status.rssi.to_le_bytes());
                out.extend_from_slice(&status.ipv4.octets());
                out.push(status.net);
                out.push(ssid_length);
                out.extend_from_slice(status.ssid.as_bytes());
            }
            Self::WifiScan => {}
            Self::WifiScanResult { status, networks } => {
                if networks.len() > MAX_SCAN_NETWORKS {
                    return Err(invalid(kind, "over 24 networks"));
                }
                out.push(*status);
                out.push(u8::try_from(networks.len()).unwrap_or(0));
                for network in networks {
                    let ssid_length = u8::try_from(network.ssid.len())
                        .ok()
                        .filter(|&n| usize::from(n) <= MAX_SSID)
                        .ok_or(invalid(kind, "SSID over 32 bytes"))?;
                    out.extend_from_slice(&network.rssi.to_le_bytes());
                    out.push(u8::from(network.secured));
                    out.push(network.channel);
                    out.push(ssid_length);
                    out.extend_from_slice(network.ssid.as_bytes());
                }
            }
            Self::UpdateBegin {
                size,
                sha256,
                version,
            } => {
                out.extend_from_slice(&size.to_le_bytes());
                out.extend_from_slice(sha256);
                out.extend_from_slice(version);
            }
            Self::UpdateReady { status, chunk } => {
                out.push(*status);
                out.extend_from_slice(&chunk.to_le_bytes());
            }
            Self::UpdateData { offset, data } => {
                if data.is_empty() {
                    return Err(invalid(kind, "empty data"));
                }
                out.extend_from_slice(&offset.to_le_bytes());
                out.extend_from_slice(data);
            }
            Self::UpdateAck { offset, status } => {
                out.extend_from_slice(&offset.to_le_bytes());
                out.push(*status);
            }
            Self::UpdateEnd => {}
            Self::UpdateDone { status } => out.push(*status),
            Self::BluetoothSet { enabled } | Self::BluetoothState { enabled } => {
                out.push(u8::from(*enabled));
            }
            Self::LinkQuality { dev, rssi } => {
                out.push(*dev);
                out.extend_from_slice(&rssi.to_le_bytes());
            }
            Self::Unknown { payload, .. } => out.extend_from_slice(payload),
        }
        if out.len() > MAX_PAYLOAD {
            return Err(invalid(kind, "payload over 2048 bytes"));
        }
        Ok(out)
    }
}

// =============================================================================
// Tests (the shared vectors are in tests/tunnel_vectors.rs)
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    #[test]
    fn network_messages_round_trip_and_hide_secrets() {
        let setup = Message::NetSetup {
            key: NodeKey::from_bytes([0x11; 32]),
            address: Ipv4Addr::new(192, 168, 1, 20),
            port: 47_130,
        };
        let payload = setup.encode().unwrap();
        assert_eq!(payload.len(), 38);
        assert_eq!(&payload[32..], &[192, 168, 1, 20, 0x1A, 0xB8]);
        assert_eq!(Message::decode(kind::NET_SETUP, &payload).unwrap(), setup);
        assert!(!format!("{setup:?}").contains("17"), "no key in Debug");

        let status = Message::WifiStatus(WifiStatus {
            configured: true,
            link_status: -3,
            rssi: -70,
            ipv4: Ipv4Addr::UNSPECIFIED,
            net: 1,
            ssid: "Home".into(),
        });
        let payload = status.encode().unwrap();
        assert_eq!(
            payload,
            [1, 0xFD, 0xBA, 0, 0, 0, 0, 1, 4, b'H', b'o', b'm', b'e']
        );
        assert_eq!(
            Message::decode(kind::WIFI_STATUS, &payload).unwrap(),
            status
        );
        assert!(Message::decode(kind::WIFI_STATUS, &payload[..8]).is_err());

        let join = Message::WifiSetup {
            ssid: b"Home".to_vec(),
            password: WifiPassword::new(b"password1".to_vec()),
        };
        let payload = join.encode().unwrap();
        assert_eq!(Message::decode(kind::WIFI_SETUP, &payload).unwrap(), join);
        assert!(!format!("{join:?}").contains("password1"));
        let too_long = Message::WifiSetup {
            ssid: vec![b'x'; 33],
            password: WifiPassword::new(Vec::new()),
        };
        assert!(too_long.encode().is_err());
        assert_eq!(
            Message::decode(kind::NET_SETUP_DONE, &[0]).unwrap(),
            Message::NetSetupDone { status: 0 }
        );
        assert_eq!(
            Message::decode(kind::WIFI_SETUP_DONE, &[1]).unwrap(),
            Message::WifiSetupDone { status: 1 }
        );
    }

    #[test]
    fn update_messages_match_the_node() {
        let begin = Message::UpdateBegin {
            size: 0x0008_7600,
            sha256: [0xAB; 32],
            version: [0, 9, 1],
        };
        let payload = begin.encode().unwrap();
        assert_eq!(payload.len(), 39);
        assert_eq!(&payload[..4], &[0x00, 0x76, 0x08, 0x00]);
        assert_eq!(&payload[36..], &[0, 9, 1]);
        assert_eq!(
            Message::decode(kind::UPDATE_BEGIN, &payload).unwrap(),
            begin
        );
        assert_eq!(
            Message::decode(kind::UPDATE_READY, &[3, 0x00, 0x04]).unwrap(),
            Message::UpdateReady {
                status: 3,
                chunk: 1024
            }
        );
        let data = Message::UpdateData {
            offset: 2048,
            data: vec![1, 2, 3],
        };
        assert_eq!(data.encode().unwrap(), [0, 8, 0, 0, 1, 2, 3]);
        assert!(Message::UpdateData {
            offset: 0,
            data: Vec::new()
        }
        .encode()
        .is_err());
        assert_eq!(
            Message::decode(kind::UPDATE_ACK, &[0, 4, 0, 0, 1]).unwrap(),
            Message::UpdateAck {
                offset: 1024,
                status: 1
            }
        );
        assert!(Message::decode(kind::UPDATE_ACK, &[0, 4, 0, 0]).is_err());
        assert!(Message::UpdateEnd.encode().unwrap().is_empty());
        assert_eq!(Message::UpdateEnd.kind(), 0x7B);
        assert_eq!(
            Message::decode(kind::UPDATE_DONE, &[0]).unwrap(),
            Message::UpdateDone { status: 0 }
        );
    }

    #[test]
    fn bluetooth_messages_match_the_node() {
        let set = Message::BluetoothSet { enabled: false };
        assert_eq!(set.kind(), 0x7D);
        assert_eq!(set.encode().unwrap(), [0]);
        assert_eq!(
            Message::BluetoothSet { enabled: true }.encode().unwrap(),
            [1]
        );
        assert_eq!(Message::decode(kind::BLUETOOTH_SET, &[0]).unwrap(), set);
        let state = Message::BluetoothState { enabled: true };
        assert_eq!(state.kind(), 0x7E);
        assert_eq!(state.encode().unwrap(), [1]);
        assert_eq!(Message::decode(kind::BLUETOOTH_STATE, &[1]).unwrap(), state);
        assert_eq!(
            Message::decode(kind::BLUETOOTH_STATE, &[0]).unwrap(),
            Message::BluetoothState { enabled: false }
        );
        assert!(Message::decode(kind::BLUETOOTH_STATE, &[]).is_err());
    }

    #[test]
    fn link_quality_matches_the_node() {
        // dev 2, -67 dBm (0xBD).
        let reading = Message::decode(kind::LINK_QUALITY, &[2, 0xBD]).unwrap();
        assert_eq!(reading, Message::LinkQuality { dev: 2, rssi: -67 });
        assert_eq!(reading.kind(), 0x24);
        assert_eq!(reading.encode().unwrap(), [2, 0xBD]);
        assert_eq!(Message::link_quality_dbm(-67), Some(-67));
        // 127: no reading.
        let none = Message::decode(kind::LINK_QUALITY, &[0, 0x7F]).unwrap();
        assert_eq!(none, Message::LinkQuality { dev: 0, rssi: 127 });
        assert_eq!(Message::link_quality_dbm(127), None);
        assert_eq!(Message::link_quality_dbm(-128), Some(-128));
        // Longer is fine (later fields), shorter isn't.
        assert_eq!(
            Message::decode(kind::LINK_QUALITY, &[1, 0xC4, 9]).unwrap(),
            Message::LinkQuality { dev: 1, rssi: -60 }
        );
        assert!(Message::decode(kind::LINK_QUALITY, &[1]).is_err());
    }

    #[test]
    fn wifi_scan_messages_round_trip() {
        assert_eq!(Message::WifiScan.kind(), 0x75);
        assert!(Message::WifiScan.encode().unwrap().is_empty());
        assert_eq!(
            Message::decode(kind::WIFI_SCAN, &[]).unwrap(),
            Message::WifiScan
        );

        let result = Message::WifiScanResult {
            status: 0,
            networks: vec![
                WifiNetwork {
                    ssid: "Home".into(),
                    rssi: -48,
                    secured: true,
                    channel: 6,
                },
                WifiNetwork {
                    ssid: "Cafe".into(),
                    rssi: -71,
                    secured: false,
                    channel: 11,
                },
            ],
        };
        let payload = result.encode().unwrap();
        assert_eq!(
            payload,
            [0, 2, 0xD0, 1, 6, 4, b'H', b'o', b'm', b'e', 0xB9, 0, 11, 4, b'C', b'a', b'f', b'e']
        );
        assert_eq!(result.kind(), 0x76);
        assert_eq!(
            Message::decode(kind::WIFI_SCAN_RESULT, &payload).unwrap(),
            result
        );
        assert!(Message::decode(kind::WIFI_SCAN_RESULT, &payload[..12]).is_err());
        assert_eq!(
            Message::decode(kind::WIFI_SCAN_RESULT, &[1, 0]).unwrap(),
            Message::WifiScanResult {
                status: 1,
                networks: Vec::new()
            }
        );

        let too_many = Message::WifiScanResult {
            status: 0,
            networks: vec![
                WifiNetwork {
                    ssid: "x".into(),
                    rssi: -50,
                    secured: false,
                    channel: 1,
                };
                25
            ],
        };
        assert!(too_many.encode().is_err());
    }
}
