//! A node's tunnel: finding nodes on USB, opening the tunnel interface, and
//! sending and receiving frames over it (protocol/tunnel.md §3).
//!
//! [`open`] gives a [`LinkReader`] and a [`LinkWriter`] for USB, which can
//! live on different threads; [`from_streams`] gives the same pair over any
//! byte stream (the tunnel over Wi-Fi, `net`); [`open_serial`] over a serial
//! port (an ESP32 node behind a USB-serial chip, docs/esp32.md). [`fence`]
//! does the opening handshake, the same on all of them.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{HashMap, HashSet};
use std::io::{ErrorKind, Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use log::warn;
use nusb::transfer::{Bulk, In, Out};
use nusb::MaybeFuture;
use thiserror::Error;

use super::frame::{Frame, FrameError, Reader};
use super::input::{Merged, Road};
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

/// A serial node's line speed: the ESP32's console speed, which its boot
/// messages also use (docs/esp32.md).
pub const SERIAL_BAUD: u32 = 115_200;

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
    /// The network link failed: the node went away or sent a bad record.
    #[error("Wi-Fi link: {0}")]
    Net(std::io::Error),
    /// A serial port couldn't be opened or set up.
    #[error("serial port: {0}")]
    Serial(#[from] serialport::Error),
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
    /// The node's frames started again from 0: it restarted while the link
    /// stayed open (a serial port, which doesn't close when the board
    /// restarts). The link is opened and fenced again.
    #[error("the node restarted")]
    Restarted,
}

/// Where a tunnel's bytes come from.
enum Source {
    /// One byte stream.
    Stream(Box<dyn Read + Send>),
    /// A node's TCP link, with its input from datagrams too (§22).
    Merged(Box<Merged>),
}

/// The receiving half of a tunnel.
pub struct LinkReader {
    source: Source,
    /// Over the network (errors say so) rather than USB.
    net: bool,
    /// Over the pipes of a program on this computer.
    pipes: bool,
    frames: Reader,
    expected_seq: Option<u16>,
    lost: u64,
    /// Gaps before the fence are expected (old frames), so not reported.
    fenced: bool,
}

/// The sending half of a tunnel.
pub struct LinkWriter {
    writer: Box<dyn Write + Send>,
    net: bool,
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

fn io_error(net: bool, error: std::io::Error) -> LinkError {
    if net {
        LinkError::Net(error)
    } else {
        LinkError::Usb(error)
    }
}

fn pair(source: Source, writer: Box<dyn Write + Send>, net: bool) -> (LinkReader, LinkWriter) {
    (
        LinkReader {
            source,
            net,
            pipes: false,
            frames: Reader::new(),
            expected_seq: None,
            lost: 0,
            fenced: false,
        },
        LinkWriter {
            writer,
            net,
            next_seq: 0,
        },
    )
}

// =============================================================================
// Public API
// =============================================================================

/// Every Blueteeth node on USB.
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
    Ok(pair(
        Source::Stream(Box::new(reader)),
        Box::new(writer),
        false,
    ))
}

/// A serial node: a COM port (`COM9`) or device path (`/dev/ttyUSB0`)
/// carrying plain tunnel frames, with the node's own text in between,
/// which [`fence`] and the frame reader skip (protocol/tunnel.md §3).
///
/// DTR and RTS stay off: on ESP32 boards they drive the chip's reset and
/// boot pins, so raising them would restart it or hold it in its loader.
///
/// Its errors read as USB ones: to the owner the node is on a USB cable.
///
/// # Errors
/// [`LinkError::Serial`] if the port can't be opened.
pub fn open_serial(port: &str) -> Result<(LinkReader, LinkWriter), LinkError> {
    let mut reader = serialport::new(port, SERIAL_BAUD)
        .timeout(READ_TIMEOUT)
        .dtr_on_open(false)
        .open()?;
    reader.write_request_to_send(false)?;
    let writer = reader.try_clone()?;
    Ok(pair(
        Source::Stream(Box::new(reader)),
        Box::new(writer),
        false,
    ))
}

/// USB vendors of the USB-serial chips ESP32 boards use (docs/esp32.md):
/// FTDI, Silicon Labs (CP210x), WCH (CH340/CH343/CH9102), and Espressif's
/// own USB. A Pico's console (Raspberry Pi's vendor) is never one: Picos are
/// found by their vendor interface.
pub const NODE_SERIAL_VENDORS: [u16; 4] = [0x0403, 0x10C4, 0x1A86, 0x303A];

/// Serial ports on a USB-serial chip an ESP32 node could be behind
/// ([`NODE_SERIAL_VENDORS`]), by name (`COM9`, `/dev/ttyUSB0`).
#[must_use]
pub fn node_serial_ports() -> Vec<String> {
    let Ok(ports) = serialport::available_ports() else {
        return Vec::new();
    };
    let mut names: Vec<String> = ports
        .into_iter()
        .filter(|p| match &p.port_type {
            serialport::SerialPortType::UsbPort(usb) => NODE_SERIAL_VENDORS.contains(&usb.vid),
            _ => false,
        })
        .map(|p| p.port_name)
        // Linux lists a port twice, as /dev/tty… and /dev/cu…, on macOS.
        .filter(|name| !name.starts_with("/dev/cu."))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// When to try a serial port again that didn't answer as a node: after 5 s,
/// then twice as long each time, up to [`PROBE_BACKOFF_MAX`]; and after
/// [`PROBE_TRIES`] not until it's plugged in again ([`Self::listed`]), so
/// another device on the same kind of chip is soon left alone. A port that
/// has had a node is tried for good.
#[derive(Debug, Default)]
pub struct ProbeBackoff {
    ports: HashMap<String, (Instant, u32)>,
    /// Ports a node has answered on since they were plugged in.
    had_node: HashSet<String>,
}

/// The first wait after a port didn't answer.
const PROBE_BACKOFF_FIRST: Duration = Duration::from_secs(5);
/// The wait after a port was in use by another program.
const PROBE_BUSY_WAIT: Duration = Duration::from_secs(30);
/// The longest wait between tries of a port that doesn't answer.
pub const PROBE_BACKOFF_MAX: Duration = Duration::from_secs(300);
/// Tries of a port that never answered (over about 5 minutes).
const PROBE_TRIES: u32 = 7;

impl ProbeBackoff {
    /// Whether `port` may be tried at `now`.
    #[must_use]
    pub fn due(&self, port: &str, now: Instant) -> bool {
        self.ports.get(port).is_none_or(|&(next, tries)| {
            now >= next && (tries < PROBE_TRIES || self.had_node.contains(port))
        })
    }

    /// `port` didn't answer as a node at `now`.
    pub fn failed(&mut self, port: &str, now: Instant) {
        let entry = self.ports.entry(port.to_owned()).or_insert((now, 0));
        let wait = PROBE_BACKOFF_FIRST
            .saturating_mul(1 << entry.1.min(8))
            .min(PROBE_BACKOFF_MAX);
        *entry = (now + wait, entry.1 + 1);
    }

    /// `port` couldn't be opened (another program has it) at `now`: nothing
    /// was sent, so this isn't one of its tries.
    pub fn busy(&mut self, port: &str, now: Instant) {
        self.ports.entry(port.to_owned()).or_insert((now, 0)).0 = now + PROBE_BUSY_WAIT;
    }

    /// `port` answered.
    pub fn answered(&mut self, port: &str) {
        self.ports.remove(port);
        self.had_node.insert(port.to_owned());
    }

    /// `port` is tried at once next time, as if just plugged in.
    pub fn forget(&mut self, port: &str) {
        self.ports.remove(port);
    }

    /// The ports there are now: one that went away starts afresh.
    pub fn listed(&mut self, ports: &[String]) {
        self.ports.retain(|port, _| ports.contains(port));
        self.had_node.retain(|port| ports.contains(port));
    }
}

/// The USB serial number behind a serial port, when the system knows it
/// (the USB-serial chip's own), so a serial node keeps one name.
pub fn serial_port_number(port: &str) -> Option<String> {
    serialport::available_ports()
        .ok()?
        .into_iter()
        .find(|p| p.port_name.eq_ignore_ascii_case(port))
        .and_then(|p| match p.port_type {
            serialport::SerialPortType::UsbPort(usb) => usb.serial_number,
            _ => None,
        })
        // FTDI ports through their own driver can give an empty one.
        .filter(|number| !number.trim().is_empty())
}

/// A tunnel over the network: plain tunnel bytes from `reader` and to
/// `writer` (`net::RecordRead` and `net::RecordWrite`). Reads must return
/// [`ErrorKind::TimedOut`] when nothing has arrived, and fail when the link
/// is gone; each frame is written then flushed.
pub fn from_streams(
    reader: impl Read + Send + 'static,
    writer: impl Write + Send + 'static,
) -> (LinkReader, LinkWriter) {
    pair(Source::Stream(Box::new(reader)), Box::new(writer), true)
}

/// [`from_streams`] for a node whose input can also come in datagrams.
pub(super) fn from_merged(
    merged: Merged,
    writer: impl Write + Send + 'static,
) -> (LinkReader, LinkWriter) {
    pair(Source::Merged(Box::new(merged)), Box::new(writer), true)
}

/// A tunnel over the pipes of a program this service started (`child`):
/// plain tunnel bytes, with reads that return [`ErrorKind::TimedOut`] when
/// nothing has arrived. To the owner it is a node on this computer, not on
/// the network, so its errors read as the cable ones do.
pub fn from_pipes(
    reader: impl Read + Send + 'static,
    writer: impl Write + Send + 'static,
) -> (LinkReader, LinkWriter) {
    let (mut reader, writer) = pair(Source::Stream(Box::new(reader)), Box::new(writer), false);
    reader.pipes = true;
    (reader, writer)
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

/// Whether a frame numbered `seq` where `expected` was due shows that the
/// node started counting again, rather than that frames were lost on the way.
fn restarted(expected: u16, seq: u16) -> bool {
    /// Frames a link can lose in one go and still be the same session.
    const LOST_AT_MOST: u16 = 1000;
    /// The same just before the wrap. Fewer, as a node that starts again
    /// while its number is that high isn't noticed.
    const LOST_AT_WRAP: u16 = 32;
    let gap = seq.wrapping_sub(expected);
    match seq {
        0 => gap > LOST_AT_WRAP,
        _ => gap > u16::MAX / 2 || (seq < LOST_AT_MOST && gap > LOST_AT_MOST),
    }
}

impl LinkReader {
    /// The next frame, or `None` once `deadline` passes.
    ///
    /// # Errors
    /// [`LinkError::Usb`] if USB fails (typically: the node was unplugged).
    pub fn next(&mut self, deadline: Instant) -> Result<Option<Frame>, LinkError> {
        loop {
            if let Some(frame) = self.take()? {
                return Ok(Some(frame));
            }
            // Read before checking the deadline, so a deadline already
            // past still takes in what has arrived instead of starving.
            self.fill(deadline)?;
            if let Some(frame) = self.take()? {
                return Ok(Some(frame));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }

    /// The next frame of what has been read.
    fn take(&mut self) -> Result<Option<Frame>, LinkError> {
        loop {
            if let Source::Merged(merged) = &mut self.source {
                if let Some(report) = merged.next_ready() {
                    return Ok(Some(report));
                }
            }
            let Some(frame) = self.frames.next_frame() else {
                return Ok(None);
            };
            let frame = self.checked(frame)?;
            match &mut self.source {
                Source::Stream(_) => return Ok(Some(frame)),
                Source::Merged(merged) => {
                    if let Some(frame) = merged.look_at(frame) {
                        return Ok(Some(frame));
                    }
                }
            }
        }
    }

    /// Reads what comes next, for [`READ_TIMEOUT`] at most.
    fn fill(&mut self, deadline: Instant) -> Result<(), LinkError> {
        match &mut self.source {
            Source::Stream(reader) => {
                let mut buffer = [0; 512];
                match reader.read(&mut buffer) {
                    Ok(count) => self.frames.push(&buffer[..count]),
                    Err(e) if e.kind() == ErrorKind::TimedOut => {}
                    Err(e) => return Err(io_error(self.net, e)),
                }
            }
            Source::Merged(merged) => {
                let limit = deadline
                    .saturating_duration_since(Instant::now())
                    .min(READ_TIMEOUT);
                if let Some(bytes) = merged.wait(limit).map_err(|e| io_error(self.net, e))? {
                    self.frames.push(&bytes);
                }
            }
        }
        Ok(())
    }

    /// The port for `INPUT_OFFER`, on a link that takes batches of input
    /// (§22): 0 if they can only come over TCP.
    #[must_use]
    pub fn input_port(&self) -> Option<u16> {
        match &self.source {
            Source::Stream(_) => None,
            Source::Merged(merged) => Some(merged.port()),
        }
    }

    /// The way to the node by UDP ([`Road`]), on a link that has one.
    #[must_use]
    pub fn road(&self) -> Option<Arc<Road>> {
        match &self.source {
            Source::Stream(_) => None,
            Source::Merged(merged) => merged.road(),
        }
    }

    /// Whether this tunnel runs over the network rather than USB.
    pub fn is_net(&self) -> bool {
        self.net
    }

    /// Whether the node is a program on this computer: it has no Wi-Fi of
    /// its own to set up.
    pub fn is_program(&self) -> bool {
        self.pipes
    }

    /// Frames lost since the fence, from gaps in the node's seq.
    pub fn lost(&self) -> u64 {
        self.lost
    }

    /// Bytes thrown away while looking for frames.
    pub fn junk_bytes(&self) -> u64 {
        self.frames.discarded()
    }

    /// `frame`, after noting its sequence number; an error if it shows the
    /// node restarted.
    fn checked(&mut self, frame: Frame) -> Result<Frame, LinkError> {
        // A node starts counting at 0; after a fence, a jump back to 0 (not
        // the wrap from 65535) means it restarted under an open link.
        // So does any other step back, or a leap to a low number: its first
        // frames were lost (a serial line garbles some as a board starts).
        if self.fenced && self.expected_seq.is_some_and(|e| restarted(e, frame.seq)) {
            self.expected_seq = None;
            return Err(LinkError::Restarted);
        }
        self.track_seq(frame.seq);
        Ok(frame)
    }

    fn track_seq(&mut self, seq: u16) {
        if let Some(expected) = self.expected_seq {
            let gap = seq.wrapping_sub(expected);
            if gap != 0 && self.fenced {
                self.lost += u64::from(gap);
                let junk = self.frames.take_recent_junk();
                warn!(
                    "tunnel seq gap: expected {expected}, got {seq} ({gap} frame(s) lost); dropped bytes before it: \"{junk}\""
                );
            }
        }
        // Only what came after this frame belongs to the next gap.
        self.frames.clear_recent_junk();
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
        let mut frame = frame;
        let mut bytes = frame.encode()?;
        let sent = self
            .writer
            .write_all(&bytes)
            .and_then(|()| self.writer.flush())
            .map_err(|e| io_error(self.net, e));
        // A payload may hold a secret (NET_SETUP, WIFI_SETUP): don't leave it about.
        bytes.fill(0);
        frame.payload.fill(0);
        std::hint::black_box((&mut bytes, &mut frame.payload));
        sent
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    /// A fenced reader over frames with these sequence numbers.
    fn reader_over(seqs: &[u16]) -> LinkReader {
        let mut bytes = Vec::new();
        for &seq in seqs {
            let frame = Frame {
                kind: 0x02,
                flags: 0,
                seq,
                timestamp: 0,
                payload: Vec::new(),
            };
            bytes.extend(frame.encode().unwrap());
        }
        let (mut reader, _) = pair(
            Source::Stream(Box::new(std::io::Cursor::new(bytes))),
            Box::new(std::io::sink()),
            false,
        );
        reader.fenced = true;
        reader
    }

    fn seqs(reader: &mut LinkReader) -> Vec<Result<u16, String>> {
        let mut out = Vec::new();
        loop {
            match reader.next(Instant::now()) {
                Ok(Some(frame)) => out.push(Ok(frame.seq)),
                Ok(None) => return out,
                Err(e) => out.push(Err(e.to_string())),
            }
        }
    }

    #[test]
    fn a_restart_under_an_open_link_is_noticed() {
        // Counting from 0 again: the node restarted.
        let mut reader = reader_over(&[40, 41, 0, 1]);
        assert_eq!(
            seqs(&mut reader),
            [Ok(40), Ok(41), Err("the node restarted".into()), Ok(1)]
        );
        // The wrap from 65535 isn't a restart; nor is a first frame of 0.
        let mut reader = reader_over(&[65534, 65535, 0, 1]);
        assert_eq!(seqs(&mut reader), [Ok(65534), Ok(65535), Ok(0), Ok(1)]);
        let mut reader = reader_over(&[0, 1]);
        assert_eq!(seqs(&mut reader), [Ok(0), Ok(1)]);
        // Its first frames lost: still a restart, from low or high numbers.
        assert!(restarted(500, 2));
        assert!(restarted(60_000, 3));
        // Frames lost on the way, also across the wrap, aren't one.
        assert!(!restarted(500, 520));
        assert!(!restarted(65_530, 4));
        assert!(!restarted(65_535, 0));
        assert!(!restarted(65_520, 0));
        assert!(restarted(65_000, 0));
        assert!(restarted(1, 0));
        assert!(!restarted(2000, 9000));
        assert_eq!(reader.lost, 0);
    }

    #[test]
    fn ports_that_dont_answer_are_tried_less_often() {
        let start = Instant::now();
        let mut probes = ProbeBackoff::default();
        assert!(probes.due("COM9", start));
        probes.failed("COM9", start);
        assert!(!probes.due("COM9", start + Duration::from_secs(4)));
        assert!(probes.due("COM9", start + Duration::from_secs(5)));
        assert!(probes.due("COM3", start), "other ports aren't held back");
        // 5, 10, 20 … s, then at most 5 minutes, on a port that had a node.
        let mut at = start;
        probes.answered("COM9");
        for _ in 0..20 {
            probes.failed("COM9", at);
            at += Duration::from_secs(1);
        }
        assert!(!probes.due("COM9", at + PROBE_BACKOFF_MAX - Duration::from_secs(2)));
        assert!(probes.due("COM9", at + PROBE_BACKOFF_MAX));
        probes.forget("COM9");
        assert!(probes.due("COM9", at));
        // One that never had a node is given up on, until it's plugged in again.
        let much_later = start + Duration::from_secs(100_000);
        for _ in 0..PROBE_TRIES {
            assert!(probes.due("COM3", much_later));
            probes.failed("COM3", start);
        }
        assert!(!probes.due("COM3", much_later));
        probes.listed(&["COM3".into()]);
        assert!(!probes.due("COM3", much_later));
        probes.listed(&[]);
        assert!(probes.due("COM3", much_later));
        // In use by another program: not counted.
        for _ in 0..20 {
            probes.busy("COM4", start);
        }
        assert!(!probes.due("COM4", start));
        assert!(probes.due("COM4", much_later));
    }
}
