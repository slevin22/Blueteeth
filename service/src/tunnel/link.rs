//! A node's USB tunnel: finding nodes, opening the tunnel interface, and
//! sending and receiving frames over it (protocol/tunnel.md §3).
//!
//! [`open`] gives a [`LinkReader`] and a [`LinkWriter`], which can live on
//! different threads. [`fence`] does the opening handshake.

// =============================================================================
// Imports
// =============================================================================

use std::io::{ErrorKind, Read, Write};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use log::warn;
use nusb::transfer::{Bulk, In, Out};
use nusb::MaybeFuture;
use thiserror::Error;

use super::frame::{Frame, FrameError, Reader};
use super::message::{Message, MessageError};

// =============================================================================
// Constants
// =============================================================================

/// The node's USB ID (firmware `usb_descriptors.h`; pid.codes test ID).
pub const NODE_VENDOR_ID: u16 = 0x1209;
/// See [`NODE_VENDOR_ID`].
pub const NODE_PRODUCT_ID: u16 = 0x0002;

/// Tunnel interface and its bulk endpoints (firmware `usb_descriptors.h`).
const TUNNEL_INTERFACE: u8 = 3;
const TUNNEL_OUT: u8 = 0x03;
const TUNNEL_IN: u8 = 0x83;
const PACKET_SIZE: usize = 64;

/// Reads return at least this often, so callers' deadlines are kept.
const READ_TIMEOUT: Duration = Duration::from_millis(50);

/// How long [`fence`] waits for its `PONG`.
pub const FENCE_TIMEOUT: Duration = Duration::from_secs(2);

/// How long [`fence`] reads off the node's backlog before asking anything.
pub const DRAIN_TIME: Duration = Duration::from_millis(250);

// =============================================================================
// Types
// =============================================================================

/// Why the tunnel failed.
#[derive(Debug, Error)]
pub enum LinkError {
    /// USB failed: the node was unplugged, or the interface is in use.
    #[error("USB: {0}")]
    Usb(#[from] std::io::Error),
    /// Opening the device or claiming the interface failed.
    #[error("can't open the node: {0}")]
    Open(#[from] nusb::Error),
    /// A frame couldn't be built (a bug: messages are checked first).
    #[error(transparent)]
    Frame(#[from] FrameError),
    /// A message broke a protocol limit.
    #[error(transparent)]
    Message(#[from] MessageError),
    /// The node didn't answer the opening `PING`.
    #[error("no answer to the opening PING (is the node running M4 firmware?)")]
    NoFence,
}

/// The receiving half of a tunnel.
pub struct LinkReader {
    reader: nusb::io::EndpointRead<Bulk>,
    frames: Reader,
    expected_seq: Option<u16>,
    lost: u64,
    /// Gaps before the fence are expected (old frames), so not reported.
    fenced: bool,
}

/// The sending half of a tunnel.
pub struct LinkWriter {
    writer: nusb::io::EndpointWrite<Bulk>,
    next_seq: u16,
}

/// What [`fence`] threw away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FenceStats {
    /// Whole frames from before the fence.
    pub old_frames: u32,
    /// Bytes that weren't part of any frame.
    pub junk_bytes: u64,
}

// =============================================================================
// Helpers
// =============================================================================

/// Microsecond clock for frame timestamps. Truncation intended: the
/// timestamp wraps (protocol/tunnel.md §2.2).
#[allow(clippy::cast_possible_truncation)]
fn now_us() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u32
}

// =============================================================================
// Public API
// =============================================================================

/// Every Roamba node on USB.
///
/// # Errors
/// [`LinkError::Usb`] if USB devices can't be listed.
pub fn find_nodes() -> Result<Vec<nusb::DeviceInfo>, LinkError> {
    Ok(nusb::list_devices()
        .wait()?
        .filter(|d| d.vendor_id() == NODE_VENDOR_ID && d.product_id() == NODE_PRODUCT_ID)
        .collect())
}

/// Opens a node's tunnel interface. Only one program can have it open.
///
/// # Errors
/// [`LinkError::Open`] if the node can't be opened or the interface claimed.
pub fn open(node: &nusb::DeviceInfo) -> Result<(LinkReader, LinkWriter), LinkError> {
    let device = node.open().wait()?;
    let interface = device.claim_interface(TUNNEL_INTERFACE).wait()?;
    let writer = interface
        .endpoint::<Bulk, Out>(TUNNEL_OUT)?
        .writer(PACKET_SIZE)
        .with_num_transfers(4);
    let reader = interface
        .endpoint::<Bulk, In>(TUNNEL_IN)?
        .reader(PACKET_SIZE)
        .with_num_transfers(4)
        .with_read_timeout(READ_TIMEOUT);
    Ok((
        LinkReader {
            reader,
            frames: Reader::new(),
            expected_seq: None,
            lost: 0,
            fenced: false,
        },
        LinkWriter {
            writer,
            next_seq: 0,
        },
    ))
}

/// The opening handshake (protocol/tunnel.md §3): `PING` with a fresh
/// cookie, then `SYNC`, and everything before the matching `PONG` dropped.
/// The next frames are the node's `HELLO` and its devices.
///
/// # Errors
/// [`LinkError::NoFence`] if no `PONG` comes within [`FENCE_TIMEOUT`], or
/// a USB error.
pub fn fence(reader: &mut LinkReader, writer: &mut LinkWriter) -> Result<FenceStats, LinkError> {
    // Take in the node's backlog first. While no one read, its send queue
    // filled up, and answers it makes while the queue is full are dropped:
    // the PONG and the device list (SYNC) would be lost.
    let mut old_frames = 0;
    let drain_until = Instant::now() + DRAIN_TIME;
    while Instant::now() < drain_until {
        if reader.next(drain_until)?.is_some() {
            old_frames += 1;
        }
    }
    let cookie = now_us() ^ 0x5A5A_0000;
    writer.send(&Message::Ping { cookie })?;
    writer.send(&Message::Sync)?;
    let deadline = Instant::now() + FENCE_TIMEOUT;
    while Instant::now() < deadline {
        let Some(frame) = reader.next(deadline)? else {
            break;
        };
        let answer = Message::decode(frame.kind, &frame.payload);
        if matches!(answer, Ok(Message::Pong { cookie: c, .. }) if c == cookie) {
            reader.lost = 0; // gaps before the fence don't count
            reader.fenced = true;
            return Ok(FenceStats {
                old_frames,
                junk_bytes: reader.frames.discarded(),
            });
        }
        old_frames += 1;
    }
    Err(LinkError::NoFence)
}

impl LinkReader {
    /// The next frame, or `None` once `deadline` passes.
    ///
    /// # Errors
    /// [`LinkError::Usb`] if USB fails (typically: the node was unplugged).
    pub fn next(&mut self, deadline: Instant) -> Result<Option<Frame>, LinkError> {
        let mut buffer = [0; 512];
        loop {
            if let Some(frame) = self.frames.next_frame() {
                self.track_seq(frame.seq);
                return Ok(Some(frame));
            }
            // Read before checking the deadline, so a deadline already
            // past still takes in what has arrived instead of starving.
            match self.reader.read(&mut buffer) {
                Ok(count) => self.frames.push(&buffer[..count]),
                Err(e) if e.kind() == ErrorKind::TimedOut => {}
                Err(e) => return Err(e.into()),
            }
            if let Some(frame) = self.frames.next_frame() {
                self.track_seq(frame.seq);
                return Ok(Some(frame));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }

    /// Frames lost since the fence, from gaps in the node's seq.
    pub fn lost(&self) -> u64 {
        self.lost
    }

    /// Bytes thrown away while looking for frames.
    pub fn junk_bytes(&self) -> u64 {
        self.frames.discarded()
    }

    fn track_seq(&mut self, seq: u16) {
        if let Some(expected) = self.expected_seq {
            let gap = seq.wrapping_sub(expected);
            if gap != 0 && self.fenced {
                self.lost += u64::from(gap);
                warn!("tunnel seq gap: expected {expected}, got {seq} ({gap} frame(s) lost)");
            }
        }
        self.expected_seq = Some(seq.wrapping_add(1));
    }
}

impl LinkWriter {
    /// The seq the next frame will carry (to match an `ERROR` to it).
    pub fn next_seq(&self) -> u16 {
        self.next_seq
    }

    /// Sends a message.
    ///
    /// # Errors
    /// [`LinkError::Message`] if it breaks a protocol limit, or a USB error.
    pub fn send(&mut self, message: &Message) -> Result<(), LinkError> {
        self.send_raw(message.kind(), message.encode()?)
    }

    /// Sends a frame with any type and payload (for tests of the node).
    ///
    /// # Errors
    /// As [`send`](Self::send).
    pub fn send_raw(&mut self, kind: u8, payload: Vec<u8>) -> Result<(), LinkError> {
        let frame = Frame {
            kind,
            flags: 0,
            seq: self.next_seq,
            timestamp: now_us(),
            payload,
        };
        self.next_seq = self.next_seq.wrapping_add(1);
        self.writer.write_all(&frame.encode()?)?;
        self.writer.flush()?;
        Ok(())
    }
}
