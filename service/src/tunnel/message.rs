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

use thiserror::Error;

use super::frame::MAX_PAYLOAD;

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
    pub const GET_REPORT: u8 = 0x60;
    pub const REPORT_REPLY: u8 = 0x61;
}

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
            other => Self::Unknown {
                kind: other,
                payload: payload.to_vec(),
            },
        })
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
            Self::Unknown { payload, .. } => out.extend_from_slice(payload),
        }
        if out.len() > MAX_PAYLOAD {
            return Err(invalid(kind, "payload over 2048 bytes"));
        }
        Ok(out)
    }
}
