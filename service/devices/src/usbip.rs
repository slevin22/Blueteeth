//! USB/IP wire format: the messages a USB/IP client (usbip-win2, or Linux
//! `usbip attach` with `vhci-hcd`) exchanges with our server.
//!
//! Reference: Linux kernel `Documentation/usb/usbip_protocol.rst` (cited
//! below as "protocol doc"), and `tools/usb/usbip/src/usbip_network.h` for
//! the import status codes, which the protocol doc leaves out.
//!
//! Every field is big-endian. Everything read here comes from a socket, so it
//! is untrusted: each length is checked before it is used. This module does
//! no I/O except reading and writing whole messages on a stream it is given.

// =============================================================================
// Imports
// =============================================================================

use std::io::{self, Read, Write};

use thiserror::Error;

// =============================================================================
// Constants
// =============================================================================

/// Protocol constants, aligned for comparison (hence the `rustfmt::skip`).
#[rustfmt::skip]
pub mod code {
    /// Version carried in every `OP_*` header (protocol doc, "OP_REQ_DEVLIST").
    pub const USBIP_VERSION  : u16 = 0x0111;

    /// List exported devices (protocol doc, "OP_REQ_DEVLIST").
    pub const OP_REQ_DEVLIST : u16 = 0x8005;
    /// Reply to `OP_REQ_DEVLIST` (protocol doc, "OP_REP_DEVLIST").
    pub const OP_REP_DEVLIST : u16 = 0x0005;
    /// Attach one device by bus ID (protocol doc, "OP_REQ_IMPORT").
    pub const OP_REQ_IMPORT  : u16 = 0x8003;
    /// Reply to `OP_REQ_IMPORT` (protocol doc, "OP_REP_IMPORT").
    pub const OP_REP_IMPORT  : u16 = 0x0003;

    /// Submit a URB (protocol doc, "USBIP_CMD_SUBMIT").
    pub const CMD_SUBMIT     : u32 = 0x0000_0001;
    /// Cancel a submitted URB (protocol doc, "USBIP_CMD_UNLINK").
    pub const CMD_UNLINK     : u32 = 0x0000_0002;
    /// URB completion (protocol doc, "USBIP_RET_SUBMIT").
    pub const RET_SUBMIT     : u32 = 0x0000_0003;
    /// Unlink completion (protocol doc, "USBIP_RET_UNLINK").
    pub const RET_UNLINK     : u32 = 0x0000_0004;

    /// Host-to-device transfer (protocol doc, "usbip_header_basic").
    pub const DIR_OUT        : u32 = 0;
    /// Device-to-host transfer (protocol doc, "usbip_header_basic").
    pub const DIR_IN         : u32 = 1;

    /// Import succeeded (usbip_network.h, `ST_OK`).
    pub const ST_OK          : u32 = 0x00;
    /// Device is already imported by another client (usbip_network.h, `ST_DEV_BUSY`).
    pub const ST_DEV_BUSY    : u32 = 0x02;
    /// No device with that bus ID (usbip_network.h, `ST_NODEV`).
    pub const ST_NODEV       : u32 = 0x04;

    /// `enum usb_device_speed` value for full speed (Linux `include/uapi/linux/usb/ch9.h`).
    pub const SPEED_FULL     : u32 = 2;
    /// The same for high speed.
    pub const SPEED_HIGH     : u32 = 3;

    /// URB status for a stalled endpoint: `-EPIPE` (Linux `errno-base.h`).
    pub const STATUS_STALL   : i32 = -32;
    /// RET_UNLINK status when the URB was cancelled: `-ECONNRESET` (Linux `errno.h`).
    pub const STATUS_UNLINKED: i32 = -104;
    /// RET_UNLINK status when the URB had already completed (protocol doc, "USBIP_RET_UNLINK").
    pub const STATUS_OK      : i32 = 0;
}

use code::*;

#[rustfmt::skip]
mod layout {
    /// `OP_*` common header: version, code, status.
    pub const OP_HEADER_LEN       : usize = 8;
    /// Fixed-width, NUL-padded bus ID field.
    pub const BUSID_LEN           : usize = 32;
    /// Fixed-width, NUL-padded sysfs path field.
    pub const PATH_LEN            : usize = 256;
    /// Exported device block without interfaces (protocol doc, "OP_REP_DEVLIST").
    pub const DEVICE_BLOCK_LEN    : usize = 312;
    /// One interface entry in `OP_REP_DEVLIST`: class, subclass, protocol, padding.
    pub const INTERFACE_ENTRY_LEN : usize = 4;
    /// Every URB command and reply header is this long, padding included.
    pub const URB_HEADER_LEN      : usize = 48;
    /// Setup packet carried in every `CMD_SUBMIT`.
    pub const SETUP_LEN           : usize = 8;
    /// One isochronous packet: offset, length, actual length, status
    /// (Linux `drivers/usb/usbip/usbip_common.h`, `usbip_iso_packet_descriptor`).
    pub const ISO_PACKET_LEN      : usize = 16;
}

pub use layout::SETUP_LEN;
use layout::*;

/// Largest transfer we accept from a client. Our devices are full-speed HID,
/// whose transfers are at most a few hundred bytes; this only bounds the
/// allocation a hostile client can cause.
pub const MAX_TRANSFER_LEN: u32 = 64 * 1024;

/// The most packets in one isochronous transfer (Linux `usbip_common.h`,
/// `USBIP_MAX_ISO_PACKETS`).
pub const MAX_ISO_PACKETS: u32 = 1024;

/// `number_of_packets` value that means "not isochronous" (protocol doc,
/// "USBIP_CMD_SUBMIT"). Clients also send 0 for the same meaning.
const NOT_ISOCHRONOUS: u32 = 0xFFFF_FFFF;

// =============================================================================
// Types
// =============================================================================

/// Errors from decoding USB/IP messages or from the stream underneath.
#[derive(Debug, Error)]
pub enum UsbipError {
    /// The stream failed or closed mid-message.
    #[error("USB/IP stream I/O failed")]
    Io(#[from] io::Error),

    /// An `OP_*` request carried a protocol version we don't speak.
    #[error("unsupported USB/IP version {0:#06x}")]
    UnsupportedVersion(u16),

    /// An `OP_*` request code we don't implement.
    #[error("unknown USB/IP operation {0:#06x}")]
    UnknownOperation(u16),

    /// A URB command code we don't implement.
    #[error("unknown USB/IP command {0:#010x}")]
    UnknownCommand(u32),

    /// A direction field that is neither IN nor OUT.
    #[error("invalid USB/IP direction {0}")]
    InvalidDirection(u32),

    /// A transfer length above [`MAX_TRANSFER_LEN`].
    #[error("transfer length {0} exceeds the {MAX_TRANSFER_LEN}-byte limit")]
    TransferTooLong(u32),

    /// An isochronous transfer of more than [`MAX_ISO_PACKETS`].
    #[error("isochronous transfer of {0} packets; the limit is {MAX_ISO_PACKETS}")]
    TooManyPackets(u32),

    /// A string that does not fit its fixed-width field.
    #[error("{field} is {len} bytes; the field holds at most {max}")]
    FieldTooLong {
        /// Which field.
        field: &'static str,
        /// Length of the value.
        len: usize,
        /// Longest value the field holds (one byte is kept for the NUL).
        max: usize,
    },
}

/// Transfer direction, from the host's point of view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Host to device.
    Out,
    /// Device to host.
    In,
}

/// A request sent before a device is imported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpRequest {
    /// `OP_REQ_DEVLIST`: list exported devices.
    DevList,
    /// `OP_REQ_IMPORT`: attach the device with this bus ID.
    Import {
        /// Bus ID, such as `1-1`.
        busid: String,
    },
}

/// Class triple of one interface, as listed in `OP_REP_DEVLIST`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InterfaceClass {
    /// `bInterfaceClass`.
    pub class: u8,
    /// `bInterfaceSubClass`.
    pub subclass: u8,
    /// `bInterfaceProtocol`.
    pub protocol: u8,
}

/// What a client learns about an exported device before importing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedDevice {
    /// Sysfs-style path; clients only display it.
    pub path: String,
    /// Bus ID the client passes to `OP_REQ_IMPORT`.
    pub busid: String,
    /// Bus number.
    pub busnum: u32,
    /// Device number on that bus.
    pub devnum: u32,
    /// `enum usb_device_speed`, such as [`code::SPEED_FULL`].
    pub speed: u32,
    /// `idVendor`.
    pub vendor_id: u16,
    /// `idProduct`.
    pub product_id: u16,
    /// `bcdDevice`.
    pub bcd_device: u16,
    /// `bDeviceClass`.
    pub device_class: u8,
    /// `bDeviceSubClass`.
    pub device_subclass: u8,
    /// `bDeviceProtocol`.
    pub device_protocol: u8,
    /// `bConfigurationValue` of the active configuration.
    pub configuration_value: u8,
    /// `bNumConfigurations`.
    pub num_configurations: u8,
    /// One entry per interface of the active configuration.
    pub interfaces: Vec<InterfaceClass>,
}

/// One packet of an isochronous transfer: where its data is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IsoPacket {
    /// Where it starts in the transfer.
    pub offset: u32,
    /// How long it is.
    pub length: u32,
    /// How much of it there is: for a transfer to the host, maybe less.
    pub actual: u32,
}

/// A decoded `CMD_SUBMIT`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmitCommand {
    /// Sequence number; the reply must carry it back.
    pub seqnum: u32,
    /// `busnum << 16 | devnum` of the target device.
    pub devid: u32,
    /// Transfer direction.
    pub direction: Direction,
    /// Endpoint number, without the direction bit.
    pub endpoint: u32,
    /// URB transfer flags; only passed through for logging.
    pub transfer_flags: u32,
    /// For IN, the most bytes the client accepts; for OUT, the length of `out_data`.
    pub transfer_buffer_length: u32,
    /// Polling interval the client requested.
    pub interval: u32,
    /// Setup packet; meaningful only on endpoint 0.
    pub setup: [u8; SETUP_LEN],
    /// Data the host sends with an OUT transfer.
    pub out_data: Vec<u8>,
    /// The packets of an isochronous transfer; empty for any other.
    pub packets: Vec<IsoPacket>,
}

/// A decoded `CMD_UNLINK`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnlinkCommand {
    /// Sequence number of this unlink request.
    pub seqnum: u32,
    /// Sequence number of the `CMD_SUBMIT` to cancel.
    pub unlink_seqnum: u32,
}

/// A URB command received after import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// `CMD_SUBMIT`.
    Submit(SubmitCommand),
    /// `CMD_UNLINK`.
    Unlink(UnlinkCommand),
}

/// Completion of one submitted URB, to be encoded as `RET_SUBMIT`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmitReply {
    /// Sequence number of the `CMD_SUBMIT` this completes.
    pub seqnum: u32,
    /// 0 on success, or a negative Linux errno such as [`code::STATUS_STALL`].
    pub status: i32,
    /// Bytes transferred. For IN this is `in_data.len()`.
    pub actual_length: u32,
    /// Data returned to the host by an IN transfer; empty for OUT.
    pub in_data: Vec<u8>,
    /// The packets of an isochronous transfer.
    pub packets: Vec<IsoPacket>,
}

impl SubmitReply {
    /// A successful IN completion carrying `data`.
    pub fn with_data(seqnum: u32, data: Vec<u8>) -> Self {
        let actual_length = u32::try_from(data.len()).unwrap_or(u32::MAX);
        Self {
            seqnum,
            status: 0,
            actual_length,
            in_data: data,
            packets: Vec::new(),
        }
    }

    /// A successful OUT completion that consumed `length` bytes.
    pub fn out_done(seqnum: u32, length: u32) -> Self {
        Self {
            seqnum,
            status: 0,
            actual_length: length,
            in_data: Vec::new(),
            packets: Vec::new(),
        }
    }

    /// A successful isochronous OUT completion of `packets`.
    pub fn iso_done(seqnum: u32, length: u32, packets: Vec<IsoPacket>) -> Self {
        Self {
            packets,
            ..Self::out_done(seqnum, length)
        }
    }

    /// A successful isochronous IN completion: `data` has what each of
    /// `packets` actually is, without gaps (Linux `usbip_common.c`,
    /// `usbip_pad_iso`, puts them where they belong).
    pub fn iso_data(seqnum: u32, data: Vec<u8>, packets: Vec<IsoPacket>) -> Self {
        Self {
            packets,
            ..Self::with_data(seqnum, data)
        }
    }

    /// A stalled completion (the endpoint rejected the request).
    pub fn stall(seqnum: u32) -> Self {
        Self {
            seqnum,
            status: STATUS_STALL,
            actual_length: 0,
            in_data: Vec::new(),
            packets: Vec::new(),
        }
    }
}

// =============================================================================
// Helpers
// =============================================================================

/// Big-endian field reader over a fixed buffer. Callers size the buffer to
/// the message first, so every read is in bounds.
struct FieldReader<'a> {
    bytes: &'a [u8],
}

impl<'a> FieldReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes }
    }

    fn take<const N: usize>(&mut self) -> [u8; N] {
        let mut out = [0u8; N];
        let available = self.bytes.len().min(N);
        let (head, tail) = self.bytes.split_at(available);
        if let Some(prefix) = out.get_mut(..available) {
            prefix.copy_from_slice(head);
        }
        self.bytes = tail;
        out
    }

    fn u16(&mut self) -> u16 {
        u16::from_be_bytes(self.take())
    }

    fn u32(&mut self) -> u32 {
        u32::from_be_bytes(self.take())
    }
}

fn put_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn put_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_be_bytes());
}

/// Writes `value` NUL-padded into a `width`-byte field, keeping one byte for
/// the terminating NUL that C readers expect.
fn put_fixed_str(
    out: &mut Vec<u8>,
    field: &'static str,
    value: &str,
    width: usize,
) -> Result<(), UsbipError> {
    let max = width - 1;
    if value.len() > max {
        return Err(UsbipError::FieldTooLong {
            field,
            len: value.len(),
            max,
        });
    }
    out.extend_from_slice(value.as_bytes());
    out.resize(out.len() + width - value.len(), 0);
    Ok(())
}

/// Reads a NUL-padded string. Bytes after the first NUL are ignored, and
/// invalid UTF-8 is replaced rather than rejected, since bus IDs are only
/// compared against our own.
fn fixed_str(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(bytes.get(..end).unwrap_or_default()).into_owned()
}

fn put_op_header(out: &mut Vec<u8>, reply_code: u16, status: u32) {
    put_u16(out, USBIP_VERSION);
    put_u16(out, reply_code);
    put_u32(out, status);
}

/// The 312-byte device block shared by `OP_REP_DEVLIST` and `OP_REP_IMPORT`.
fn put_device_block(out: &mut Vec<u8>, device: &ExportedDevice) -> Result<(), UsbipError> {
    let num_interfaces =
        u8::try_from(device.interfaces.len()).map_err(|_| UsbipError::FieldTooLong {
            field: "interface list",
            len: device.interfaces.len(),
            max: 255,
        })?;

    put_fixed_str(out, "path", &device.path, PATH_LEN)?;
    put_fixed_str(out, "busid", &device.busid, BUSID_LEN)?;
    put_u32(out, device.busnum);
    put_u32(out, device.devnum);
    put_u32(out, device.speed);
    put_u16(out, device.vendor_id);
    put_u16(out, device.product_id);
    put_u16(out, device.bcd_device);
    out.extend_from_slice(&[
        device.device_class,
        device.device_subclass,
        device.device_protocol,
        device.configuration_value,
        device.num_configurations,
        num_interfaces,
    ]);
    Ok(())
}

/// Decodes the 48-byte header of a URB command, and how many isochronous
/// packets follow it. For an OUT submit, the caller still has to read
/// `transfer_buffer_length` bytes of data, then the packets.
fn decode_command_header(header: &[u8; URB_HEADER_LEN]) -> Result<(Command, u32), UsbipError> {
    let mut fields = FieldReader::new(header);
    let command = fields.u32();
    let seqnum = fields.u32();
    let devid = fields.u32();
    let direction_raw = fields.u32();
    let endpoint = fields.u32();

    match command {
        CMD_SUBMIT => {
            let direction = match direction_raw {
                DIR_OUT => Direction::Out,
                DIR_IN => Direction::In,
                other => return Err(UsbipError::InvalidDirection(other)),
            };
            let transfer_flags = fields.u32();
            let transfer_buffer_length = fields.u32();
            let _start_frame = fields.u32();
            let number_of_packets = fields.u32();
            let interval = fields.u32();
            let setup = fields.take::<SETUP_LEN>();

            if transfer_buffer_length > MAX_TRANSFER_LEN {
                return Err(UsbipError::TransferTooLong(transfer_buffer_length));
            }
            let packets = match number_of_packets {
                NOT_ISOCHRONOUS => 0,
                n if n > MAX_ISO_PACKETS => return Err(UsbipError::TooManyPackets(n)),
                n => n,
            };

            let submit = Command::Submit(SubmitCommand {
                seqnum,
                devid,
                direction,
                endpoint,
                transfer_flags,
                transfer_buffer_length,
                interval,
                setup,
                out_data: Vec::new(),
                packets: Vec::new(),
            });
            Ok((submit, packets))
        }
        CMD_UNLINK => {
            let unlink_seqnum = fields.u32();
            let unlink = Command::Unlink(UnlinkCommand {
                seqnum,
                unlink_seqnum,
            });
            Ok((unlink, 0))
        }
        other => Err(UsbipError::UnknownCommand(other)),
    }
}

// =============================================================================
// Public API: requests before import
// =============================================================================

/// Reads one `OP_REQ_*` request from a client that has not imported a device.
///
/// # Errors
/// Stream errors, a version other than [`code::USBIP_VERSION`], or an
/// operation other than `OP_REQ_DEVLIST` / `OP_REQ_IMPORT`.
pub fn read_op_request(stream: &mut impl Read) -> Result<OpRequest, UsbipError> {
    let mut header = [0u8; OP_HEADER_LEN];
    stream.read_exact(&mut header)?;

    let mut fields = FieldReader::new(&header);
    let version = fields.u16();
    let operation = fields.u16();
    if version != USBIP_VERSION {
        return Err(UsbipError::UnsupportedVersion(version));
    }

    match operation {
        OP_REQ_DEVLIST => Ok(OpRequest::DevList),
        OP_REQ_IMPORT => {
            let mut busid = [0u8; BUSID_LEN];
            stream.read_exact(&mut busid)?;
            Ok(OpRequest::Import {
                busid: fixed_str(&busid),
            })
        }
        other => Err(UsbipError::UnknownOperation(other)),
    }
}

/// Encodes `OP_REP_DEVLIST` for the given devices.
///
/// # Errors
/// [`UsbipError::FieldTooLong`] if a path or bus ID does not fit its field.
pub fn encode_devlist_reply(devices: &[ExportedDevice]) -> Result<Vec<u8>, UsbipError> {
    let count = u32::try_from(devices.len()).map_err(|_| UsbipError::FieldTooLong {
        field: "device list",
        len: devices.len(),
        max: u32::MAX as usize,
    })?;

    let interface_count: usize = devices.iter().map(|device| device.interfaces.len()).sum();
    let mut out = Vec::with_capacity(
        OP_HEADER_LEN
            + 4
            + devices.len() * DEVICE_BLOCK_LEN
            + interface_count * INTERFACE_ENTRY_LEN,
    );
    put_op_header(&mut out, OP_REP_DEVLIST, ST_OK);
    put_u32(&mut out, count);
    for device in devices {
        put_device_block(&mut out, device)?;
        for interface in &device.interfaces {
            out.extend_from_slice(&[interface.class, interface.subclass, interface.protocol, 0]);
        }
    }
    Ok(out)
}

/// Encodes `OP_REP_IMPORT`: the device block on success, or just the header
/// carrying an `ST_*` status on failure.
///
/// # Errors
/// [`UsbipError::FieldTooLong`] if a path or bus ID does not fit its field.
pub fn encode_import_reply(result: Result<&ExportedDevice, u32>) -> Result<Vec<u8>, UsbipError> {
    let mut out = Vec::new();
    match result {
        Ok(device) => {
            put_op_header(&mut out, OP_REP_IMPORT, ST_OK);
            put_device_block(&mut out, device)?;
        }
        Err(status) => put_op_header(&mut out, OP_REP_IMPORT, status),
    }
    Ok(out)
}

// =============================================================================
// Public API: URB traffic after import
// =============================================================================

/// Reads one URB command, including the data of an OUT submit.
///
/// # Errors
/// Stream errors, unknown commands, or a transfer longer than
/// [`MAX_TRANSFER_LEN`] or of more than [`MAX_ISO_PACKETS`].
pub fn read_command(stream: &mut impl Read) -> Result<Command, UsbipError> {
    let mut header = [0u8; URB_HEADER_LEN];
    stream.read_exact(&mut header)?;

    let (mut command, packets) = decode_command_header(&header)?;
    if let Command::Submit(submit) = &mut command {
        if submit.direction == Direction::Out && submit.transfer_buffer_length > 0 {
            // Bounded by MAX_TRANSFER_LEN in decode_command_header.
            let mut data = vec![0u8; submit.transfer_buffer_length as usize];
            stream.read_exact(&mut data)?;
            submit.out_data = data;
        }
        for _ in 0..packets {
            let mut packet = [0u8; ISO_PACKET_LEN];
            stream.read_exact(&mut packet)?;
            let mut fields = FieldReader::new(&packet);
            let (offset, length) = (fields.u32(), fields.u32());
            submit.packets.push(IsoPacket {
                offset,
                length,
                actual: length,
            });
        }
    }
    Ok(command)
}

/// Encodes `RET_SUBMIT`, followed by the IN data if there is any, then the
/// packets of an isochronous transfer.
pub fn encode_submit_reply(reply: &SubmitReply) -> Vec<u8> {
    let packets = u32::try_from(reply.packets.len()).unwrap_or(0);
    let mut out = Vec::with_capacity(
        URB_HEADER_LEN + reply.in_data.len() + reply.packets.len() * ISO_PACKET_LEN,
    );
    put_u32(&mut out, RET_SUBMIT);
    put_u32(&mut out, reply.seqnum);
    put_u32(&mut out, 0); // devid: the protocol doc says replies carry 0
    put_u32(&mut out, 0); // direction: likewise
    put_u32(&mut out, 0); // ep: likewise
    put_i32(&mut out, reply.status);
    put_u32(&mut out, reply.actual_length);
    put_u32(&mut out, 0); // start_frame: isochronous only, and nobody reads it
    put_u32(&mut out, packets); // 0 if not isochronous, as Linux's stub sends
    put_u32(&mut out, 0); // error_count: isochronous only
    out.resize(URB_HEADER_LEN, 0);
    out.extend_from_slice(&reply.in_data);
    for packet in &reply.packets {
        put_u32(&mut out, packet.offset);
        put_u32(&mut out, packet.length);
        put_u32(&mut out, packet.actual);
        put_u32(&mut out, 0); // status
    }
    out
}

/// Encodes `RET_UNLINK` for the unlink request `seqnum`.
///
/// Send [`code::STATUS_UNLINKED`] when the URB was still pending and is now
/// cancelled; in that case no `RET_SUBMIT` may follow for it. Send
/// [`code::STATUS_OK`] when it had already completed.
pub fn encode_unlink_reply(seqnum: u32, status: i32) -> Vec<u8> {
    let mut out = Vec::with_capacity(URB_HEADER_LEN);
    put_u32(&mut out, RET_UNLINK);
    put_u32(&mut out, seqnum);
    put_u32(&mut out, 0);
    put_u32(&mut out, 0);
    put_u32(&mut out, 0);
    put_i32(&mut out, status);
    out.resize(URB_HEADER_LEN, 0);
    out
}

/// Writes one already-encoded message in a single call, so replies from
/// different threads sharing a stream never interleave.
///
/// # Errors
/// Stream errors.
pub fn write_message(stream: &mut impl Write, message: &[u8]) -> Result<(), UsbipError> {
    stream.write_all(message)?;
    stream.flush()?;
    Ok(())
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn sample_device() -> ExportedDevice {
        ExportedDevice {
            path: "/sys/devices/blueteeth/1-1".into(),
            busid: "1-1".into(),
            busnum: 1,
            devnum: 1,
            speed: SPEED_FULL,
            vendor_id: 0x1209,
            product_id: 0x0001,
            bcd_device: 0x0100,
            device_class: 0,
            device_subclass: 0,
            device_protocol: 0,
            configuration_value: 1,
            num_configurations: 1,
            interfaces: vec![InterfaceClass {
                class: 3,
                subclass: 1,
                protocol: 2,
            }],
        }
    }

    fn submit_header(direction: u32, length: u32, packets: u32) -> Vec<u8> {
        let mut out = Vec::new();
        for value in [
            CMD_SUBMIT,
            7,
            0x0001_0001,
            direction,
            1,
            0,
            length,
            0,
            packets,
            8,
        ] {
            put_u32(&mut out, value);
        }
        out.extend_from_slice(&[0x80, 6, 0, 1, 0, 0, 18, 0]);
        out
    }

    #[test]
    fn devlist_request_decodes() {
        let bytes = [0x01, 0x11, 0x80, 0x05, 0, 0, 0, 0];
        assert_eq!(
            read_op_request(&mut &bytes[..]).unwrap(),
            OpRequest::DevList
        );
    }

    #[test]
    fn import_request_reads_busid_up_to_nul() {
        let mut bytes = vec![0x01, 0x11, 0x80, 0x03, 0, 0, 0, 0];
        let mut busid = [0u8; BUSID_LEN];
        busid[..3].copy_from_slice(b"1-1");
        busid[10] = b'x'; // after the NUL; must be ignored
        bytes.extend_from_slice(&busid);
        let request = read_op_request(&mut &bytes[..]).unwrap();
        assert_eq!(
            request,
            OpRequest::Import {
                busid: "1-1".into()
            }
        );
    }

    #[test]
    fn wrong_version_is_rejected() {
        let bytes = [0x01, 0x06, 0x80, 0x05, 0, 0, 0, 0];
        assert!(matches!(
            read_op_request(&mut &bytes[..]),
            Err(UsbipError::UnsupportedVersion(0x0106))
        ));
    }

    #[test]
    fn truncated_request_is_an_io_error() {
        let bytes = [0x01, 0x11, 0x80];
        assert!(matches!(
            read_op_request(&mut &bytes[..]),
            Err(UsbipError::Io(_))
        ));
    }

    #[test]
    fn devlist_reply_has_expected_layout() {
        let reply = encode_devlist_reply(&[sample_device()]).unwrap();
        assert_eq!(
            reply.len(),
            OP_HEADER_LEN + 4 + DEVICE_BLOCK_LEN + INTERFACE_ENTRY_LEN
        );
        assert_eq!(&reply[..8], &[0x01, 0x11, 0x00, 0x05, 0, 0, 0, 0]);
        assert_eq!(&reply[8..12], &[0, 0, 0, 1]);
        let block = &reply[12..];
        assert_eq!(&block[PATH_LEN..PATH_LEN + 3], b"1-1");
        assert_eq!(&block[300..306], &[0x12, 0x09, 0x00, 0x01, 0x01, 0x00]);
        assert_eq!(block[311], 1, "bNumInterfaces");
        assert_eq!(&block[312..316], &[3, 1, 2, 0]);
    }

    #[test]
    fn import_reply_failure_is_header_only() {
        let reply = encode_import_reply(Err(ST_NODEV)).unwrap();
        assert_eq!(reply, vec![0x01, 0x11, 0x00, 0x03, 0, 0, 0, 4]);
    }

    #[test]
    fn import_reply_success_has_no_interface_list() {
        let reply = encode_import_reply(Ok(&sample_device())).unwrap();
        assert_eq!(reply.len(), OP_HEADER_LEN + DEVICE_BLOCK_LEN);
    }

    #[test]
    fn overlong_busid_is_rejected() {
        let mut device = sample_device();
        device.busid = "x".repeat(BUSID_LEN);
        assert!(matches!(
            encode_import_reply(Ok(&device)),
            Err(UsbipError::FieldTooLong { field: "busid", .. })
        ));
    }

    #[test]
    fn in_submit_decodes_without_data() {
        let bytes = submit_header(DIR_IN, 18, 0);
        let Command::Submit(submit) = read_command(&mut &bytes[..]).unwrap() else {
            panic!("expected submit");
        };
        assert_eq!(submit.seqnum, 7);
        assert_eq!(submit.direction, Direction::In);
        assert_eq!(submit.transfer_buffer_length, 18);
        assert_eq!(submit.setup, [0x80, 6, 0, 1, 0, 0, 18, 0]);
        assert!(submit.out_data.is_empty());
    }

    #[test]
    fn out_submit_reads_its_data() {
        let mut bytes = submit_header(DIR_OUT, 3, NOT_ISOCHRONOUS);
        bytes.extend_from_slice(&[1, 2, 3, 99]);
        let mut stream = &bytes[..];
        let Command::Submit(submit) = read_command(&mut stream).unwrap() else {
            panic!("expected submit");
        };
        assert_eq!(submit.out_data, vec![1, 2, 3]);
        assert_eq!(stream, &[99], "must not read past the transfer");
    }

    #[test]
    fn out_submit_with_short_data_is_an_io_error() {
        let mut bytes = submit_header(DIR_OUT, 3, 0);
        bytes.push(1);
        assert!(matches!(
            read_command(&mut &bytes[..]),
            Err(UsbipError::Io(_))
        ));
    }

    #[test]
    fn oversize_transfer_is_rejected_before_allocating() {
        let bytes = submit_header(DIR_OUT, MAX_TRANSFER_LEN + 1, 0);
        assert!(matches!(
            read_command(&mut &bytes[..]),
            Err(UsbipError::TransferTooLong(_))
        ));
    }

    #[test]
    fn isochronous_packets_follow_the_data() {
        let mut bytes = submit_header(DIR_OUT, 6, 2);
        bytes.extend_from_slice(&[1, 2, 3, 4, 5, 6]);
        for value in [0, 4, 0, 0, 4, 2, 0, 0] {
            put_u32(&mut bytes, value);
        }
        bytes.push(99);
        let mut stream = &bytes[..];
        let Command::Submit(submit) = read_command(&mut stream).unwrap() else {
            panic!("expected submit");
        };
        let packet = |offset, length| IsoPacket {
            offset,
            length,
            actual: length,
        };
        assert_eq!(submit.packets, [packet(0, 4), packet(4, 2)]);
        assert_eq!(submit.out_data, [1, 2, 3, 4, 5, 6]);
        assert_eq!(stream, &[99], "must not read past the packets");

        let reply = encode_submit_reply(&SubmitReply::iso_done(7, 6, submit.packets));
        assert_eq!(reply.len(), URB_HEADER_LEN + 2 * ISO_PACKET_LEN);
        assert_eq!(&reply[32..36], &[0, 0, 0, 2]);
        assert_eq!(
            &reply[64..],
            &[0, 0, 0, 4, 0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 0]
        );

        let short = IsoPacket {
            actual: 3,
            ..packet(0, 4)
        };
        let reply = encode_submit_reply(&SubmitReply::iso_data(8, vec![1, 2, 3], vec![short]));
        assert_eq!(&reply[24..28], &[0, 0, 0, 3]);
        assert_eq!(
            &reply[48..],
            &[1, 2, 3, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 3, 0, 0, 0, 0]
        );
    }

    #[test]
    fn too_many_isochronous_packets_are_rejected() {
        let bytes = submit_header(DIR_OUT, 0, MAX_ISO_PACKETS + 1);
        assert!(matches!(
            read_command(&mut &bytes[..]),
            Err(UsbipError::TooManyPackets(_))
        ));
    }

    #[test]
    fn bad_direction_is_rejected() {
        let bytes = submit_header(5, 8, 0);
        assert!(matches!(
            read_command(&mut &bytes[..]),
            Err(UsbipError::InvalidDirection(5))
        ));
    }

    #[test]
    fn unlink_decodes() {
        let mut bytes = Vec::new();
        for value in [CMD_UNLINK, 9, 0x0001_0001, 0, 0, 7] {
            put_u32(&mut bytes, value);
        }
        bytes.resize(URB_HEADER_LEN, 0);
        let command = read_command(&mut &bytes[..]).unwrap();
        assert_eq!(
            command,
            Command::Unlink(UnlinkCommand {
                seqnum: 9,
                unlink_seqnum: 7
            })
        );
    }

    #[test]
    fn unknown_command_is_rejected() {
        let mut bytes = [0u8; URB_HEADER_LEN];
        bytes[3] = 9;
        assert!(matches!(
            read_command(&mut &bytes[..]),
            Err(UsbipError::UnknownCommand(9))
        ));
    }

    #[test]
    fn submit_reply_layout() {
        let reply = encode_submit_reply(&SubmitReply::with_data(7, vec![0xAA, 0xBB]));
        assert_eq!(reply.len(), URB_HEADER_LEN + 2);
        assert_eq!(&reply[..8], &[0, 0, 0, 3, 0, 0, 0, 7]);
        assert_eq!(&reply[20..28], &[0, 0, 0, 0, 0, 0, 0, 2]);
        assert_eq!(&reply[48..], &[0xAA, 0xBB]);
    }

    #[test]
    fn stall_reply_carries_epipe() {
        let reply = encode_submit_reply(&SubmitReply::stall(1));
        assert_eq!(&reply[20..24], &(-32i32).to_be_bytes());
    }

    #[test]
    fn unlink_reply_layout() {
        let reply = encode_unlink_reply(9, STATUS_UNLINKED);
        assert_eq!(reply.len(), URB_HEADER_LEN);
        assert_eq!(&reply[..8], &[0, 0, 0, 4, 0, 0, 0, 9]);
        assert_eq!(&reply[20..24], &(-104i32).to_be_bytes());
    }
}
