//! Input reports in numbered batches, over UDP where it gets through
//! (protocol/tunnel.md §22, node firmware 0.14.0).
//!
//! TCP hands over nothing that follows a lost segment until it has been sent
//! again, so one lost packet holds up every report after it. Here every
//! batch carries all the reports the service hasn't confirmed yet: the next
//! one to arrive makes good what was lost, in order and without a wait.
//! Everything else stays on the TCP link, and so does input when UDP doesn't
//! get through (a firewall): the same batches, as `INPUT_BATCH` frames.
//!
//! - [`Batch`] is what a batch holds, [`Inbox`] which of its reports are new
//!   (no I/O).
//! - [`InputKeys`] seal and open the datagrams, with keys of their own made
//!   from the link's.
//! - [`InputSocket`] is the service's UDP socket, for every node.
//! - [`Merged`] is one link's TCP bytes and datagrams as one stream, in the
//!   order they come, for [`super::link::LinkReader`].

// =============================================================================
// Imports
// =============================================================================

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io::{self, ErrorKind, Read};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use log::{debug, warn};
use zeroize::Zeroizing;

use super::frame::Frame;
use super::message::{kind, Message};
use super::net::{derive_key, NetError, SessionKeys, KEY_LEN, TAG_LEN};

// =============================================================================
// Constants
// =============================================================================

/// The first firmware that takes `INPUT_OFFER`.
pub const INPUT_FIRMWARE: [u8; 3] = [0, 14, 0];

/// What the datagram keys and the session's id are made with.
const LABEL_NODE_TO_SERVICE: &[u8] = b"blueteeth v3 input n2s";
const LABEL_SERVICE_TO_NODE: &[u8] = b"blueteeth v3 input s2n";
const LABEL_ID: &[u8] = b"blueteeth v3 input id";

/// The session's id, in the clear at the start of each datagram.
pub const ID_LEN: usize = 8;
/// Then the sender's datagram count, u64 LE: the nonce.
const HEADER_LEN: usize = ID_LEN + 8;
/// Larger than any datagram a node sends (1500-byte packets).
const MAX_DATAGRAM: usize = 1600;

/// Before the reports in a batch: the last number given out, u32 LE.
const BATCH_FIXED: usize = 4;
/// Before each report: how far its number is behind that (u16), dev,
/// generation, timestamp (u32), length (u16).
const ENTRY_FIXED: usize = 10;

/// A batch is confirmed at once if the last confirmation was this long ago,
/// else when that time is up: at 250 reports a second one for each would be
/// as many packets again on a shared antenna.
const CONFIRM_GAP: Duration = Duration::from_millis(10);
/// A report from a device whose `DEV_CONNECTED` hasn't come yet waits for it
/// this long.
const WAIT_FOR_DEVICE: Duration = Duration::from_secs(1);
/// Chunks and datagrams waiting for the session's thread. Full: TCP waits
/// (as its window does), a datagram is dropped (the next one repeats it).
const QUEUE: usize = 64;
/// How often the threads look whether they should stop.
const STOP_POLL: Duration = Duration::from_millis(250);

// =============================================================================
// Batches
// =============================================================================

/// One report in a batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Its number: the node counts its reports from 2 (1 is the marker that
    /// starts numbering).
    pub number: u32,
    /// The device's index.
    pub dev: u8,
    /// Which device had that index, as its `DEV_CONNECTED` says.
    pub generation: u8,
    /// When it arrived over Bluetooth, on the node's clock.
    pub timestamp: u32,
    /// The report, as in `INPUT_REPORT`.
    pub report: Vec<u8>,
}

/// The reports the node hasn't had confirmed, oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    /// The last number the node has given out.
    pub last: u32,
    /// Its reports. A missing number is one the node let go of.
    pub entries: Vec<Entry>,
}

impl Batch {
    /// Reads a batch; `None` if it isn't one (cut short, numbers out of
    /// order, or an empty report).
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let last = u32::from_le_bytes(bytes.get(..BATCH_FIXED)?.try_into().ok()?);
        let mut rest = &bytes[BATCH_FIXED..];
        let mut entries: Vec<Entry> = Vec::new();
        while !rest.is_empty() {
            let head = rest.get(..ENTRY_FIXED)?;
            let behind = u16::from_le_bytes([head[0], head[1]]);
            let length = usize::from(u16::from_le_bytes([head[8], head[9]]));
            let report = rest.get(ENTRY_FIXED..ENTRY_FIXED + length)?;
            let number = last.wrapping_sub(u32::from(behind));
            let in_order = entries.last().is_none_or(|e| after(number, e.number));
            if length == 0 || !in_order {
                return None;
            }
            entries.push(Entry {
                number,
                dev: head[2],
                generation: head[3],
                timestamp: u32::from_le_bytes([head[4], head[5], head[6], head[7]]),
                report: report.to_vec(),
            });
            rest = &rest[ENTRY_FIXED + length..];
        }
        Some(Self { last, entries })
    }
}

/// Whether number `a` comes after `b`, across the wrap.
fn after(a: u32, b: u32) -> bool {
    a != b && a.wrapping_sub(b) < u32::MAX / 2
}

/// Which reports of the batches are new, and what to confirm.
#[derive(Debug, Default)]
pub struct Inbox {
    /// Every report up to this number has been handed on or let go.
    done: u32,
    /// The generation each device index has now, by its `DEV_CONNECTED`.
    generations: HashMap<u8, u8>,
    /// Since when a report has waited for its device.
    waiting: Option<Instant>,
}

impl Inbox {
    /// Notes a `DEV_CONNECTED`'s payload: which device its index is now.
    pub fn connected(&mut self, payload: &[u8]) {
        if let Some((dev, generation)) = generation_of(payload) {
            self.generations.insert(dev, generation);
        }
    }

    /// The new reports in `batch`, in order. A batch over UDP can overtake
    /// the `DEV_CONNECTED` of a device in it (`can_wait`): its reports, and
    /// what follows them, are left for the next batch, which has them again.
    pub fn take(&mut self, batch: Batch, can_wait: bool, now: Instant) -> Vec<Entry> {
        let mut new = Vec::new();
        for entry in batch.entries {
            if !after(entry.number, self.done) {
                continue;
            }
            // Ahead of the generation known: its device is about to be
            // announced. Behind: that device has gone.
            let ahead = match self.generations.get(&entry.dev) {
                Some(known) => match entry.generation.wrapping_sub(*known) {
                    0 => None,
                    n => Some(n < 128),
                },
                None => Some(true),
            };
            match ahead {
                None => {
                    self.waiting = None;
                    self.done = entry.number;
                    new.push(entry);
                }
                Some(true) if can_wait => {
                    let since = *self.waiting.get_or_insert(now);
                    if now.duration_since(since) < WAIT_FOR_DEVICE {
                        return new;
                    }
                    self.done = entry.number;
                }
                Some(_) => self.done = entry.number,
            }
        }
        if after(batch.last, self.done) {
            self.done = batch.last;
        }
        self.waiting = None;
        new
    }

    /// The number to confirm.
    #[must_use]
    pub fn done(&self) -> u32 {
        self.done
    }
}

/// A `DEV_CONNECTED`'s index and generation: the byte after its descriptor
/// (firmware 0.14.0).
fn generation_of(payload: &[u8]) -> Option<(u8, u8)> {
    const NAME_LENGTH_AT: usize = 16;
    let name = usize::from(*payload.get(NAME_LENGTH_AT)?);
    let at = NAME_LENGTH_AT + 1 + name;
    let descriptor = usize::from(u16::from_le_bytes([
        *payload.get(at)?,
        *payload.get(at + 1)?,
    ]));
    Some((payload[0], *payload.get(at + 2 + descriptor)?))
}

/// `entry` as the `INPUT_REPORT` it stands for.
fn frame_of(entry: Entry) -> Frame {
    let mut payload = Vec::with_capacity(1 + entry.report.len());
    payload.push(entry.dev);
    payload.extend_from_slice(&entry.report);
    Frame {
        kind: kind::INPUT_REPORT,
        flags: 0,
        seq: 0, // numbered by its batch, not by the link
        timestamp: entry.timestamp,
        payload,
    }
}

// =============================================================================
// Datagrams
// =============================================================================

/// One link's keys for datagrams, made from its session keys: of their own,
/// so a nonce is never used twice with one key. `Debug` shows nothing.
pub struct InputKeys {
    id: [u8; ID_LEN],
    from_node: ChaCha20Poly1305,
    to_node: ChaCha20Poly1305,
}

impl InputKeys {
    /// The keys and id for the link with the session keys `keys`.
    #[must_use]
    pub fn derive(keys: &SessionKeys) -> Self {
        let cipher = |key: &[u8; KEY_LEN], label: &[u8]| {
            let made = Zeroizing::new(derive_key(key, label));
            ChaCha20Poly1305::new(&Key::from(*made))
        };
        let mut id = [0; ID_LEN];
        id.copy_from_slice(&derive_key(keys.node_to_service(), LABEL_ID)[..ID_LEN]);
        Self {
            id,
            from_node: cipher(keys.node_to_service(), LABEL_NODE_TO_SERVICE),
            to_node: cipher(keys.service_to_node(), LABEL_SERVICE_TO_NODE),
        }
    }
}

impl fmt::Debug for InputKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InputKeys").finish_non_exhaustive()
    }
}

/// The nonce for the datagram with this count, as for the link's records.
fn nonce(count: u64) -> Nonce {
    let mut bytes = [0; 12];
    bytes[..8].copy_from_slice(&count.to_le_bytes());
    Nonce::from(bytes)
}

/// The datagram with this count: id, count, then `plain` sealed, with both
/// of those authenticated.
fn seal(
    cipher: &ChaCha20Poly1305,
    id: &[u8; ID_LEN],
    count: u64,
    plain: &[u8],
) -> Result<Vec<u8>, NetError> {
    let mut out = Vec::with_capacity(HEADER_LEN + plain.len() + TAG_LEN);
    out.extend_from_slice(id);
    out.extend_from_slice(&count.to_le_bytes());
    let payload = Payload {
        msg: plain,
        aad: &out,
    };
    let sealed = cipher
        .encrypt(&nonce(count), payload)
        .map_err(|_| NetError::BadRecord)?;
    out.extend_from_slice(&sealed);
    Ok(out)
}

/// A datagram's count and plaintext, if it's from the holder of the key.
fn open(cipher: &ChaCha20Poly1305, datagram: &[u8]) -> Option<(u64, Vec<u8>)> {
    let (header, sealed) = datagram.split_at_checked(HEADER_LEN)?;
    let count = u64::from_le_bytes(header[ID_LEN..].try_into().ok()?);
    let payload = Payload {
        msg: sealed,
        aad: header,
    };
    Some((count, cipher.decrypt(&nonce(count), payload).ok()?))
}

// =============================================================================
// The socket
// =============================================================================

/// What reaches a link's reader.
enum Event {
    /// Whole records' tunnel bytes from the TCP link.
    Bytes(Vec<u8>),
    /// A batch from an opened datagram, and where that came from.
    Datagram(Vec<u8>, SocketAddr),
    /// The TCP link failed.
    Failed(io::Error),
}

/// A link whose datagrams the socket takes.
struct Session {
    cipher: ChaCha20Poly1305,
    /// The highest count opened. An older datagram is one repeated by
    /// somebody, or overtaken: a later one has everything it had.
    highest: Option<u64>,
    /// The other end of its TCP link: datagrams from elsewhere aren't its.
    peer: IpAddr,
    events: SyncSender<Event>,
}

type Sessions = Arc<Mutex<HashMap<[u8; ID_LEN], Session>>>;

fn lock(sessions: &Sessions) -> MutexGuard<'_, HashMap<[u8; ID_LEN], Session>> {
    sessions.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The service's UDP socket for input, beside its TCP listener. Dropping it
/// closes the port; the links it had carry on over TCP.
pub struct InputSocket {
    socket: Arc<UdpSocket>,
    sessions: Sessions,
    port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl InputSocket {
    /// Listens on `address`.
    ///
    /// # Errors
    /// If the port can't be bound.
    pub fn start(address: SocketAddr) -> io::Result<Self> {
        let socket = UdpSocket::bind(address)?;
        socket.set_read_timeout(Some(STOP_POLL))?;
        // Confirmations: a late one only means a report is sent again.
        super::net::mark_urgent(&socket);
        let port = socket.local_addr()?.port();
        let socket = Arc::new(socket);
        let sessions = Sessions::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (receiving, listed, stopping) = (socket.clone(), sessions.clone(), stop.clone());
        let thread = thread::Builder::new()
            .name("node input".into())
            .spawn(move || {
                let mut buffer = [0; MAX_DATAGRAM];
                while !stopping.load(Ordering::Relaxed) {
                    match receiving.recv_from(&mut buffer) {
                        Ok((length, from)) => deliver(&listed, &buffer[..length], from),
                        Err(e)
                            if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                        // Windows reports a confirmation that found nobody
                        // here; nothing is wrong with the socket.
                        Err(e) if e.kind() == ErrorKind::ConnectionReset => {}
                        Err(e) => {
                            debug!("node input: {e}");
                            thread::sleep(STOP_POLL);
                        }
                    }
                }
            })?;
        Ok(Self {
            socket,
            sessions,
            port,
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for InputSocket {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Gives a datagram to its link, if it's genuine and newer than the last.
/// Anything else is dropped without a word: anybody can send one.
fn deliver(sessions: &Sessions, datagram: &[u8], from: SocketAddr) {
    let Some(id) = datagram.get(..ID_LEN) else {
        return;
    };
    let mut sessions = lock(sessions);
    let Some(session) = sessions.get_mut(id) else {
        return;
    };
    if session.peer != from.ip() {
        return;
    }
    let Some((count, batch)) = open(&session.cipher, datagram) else {
        return;
    };
    if session.highest.is_some_and(|highest| count <= highest) {
        return;
    }
    session.highest = Some(count);
    match session.events.try_send(Event::Datagram(batch, from)) {
        Ok(()) | Err(TrySendError::Full(_)) => {}
        Err(TrySendError::Disconnected(_)) => {
            sessions.remove(id);
        }
    }
}

// =============================================================================
// One link's stream
// =============================================================================

/// The way to a link's node by UDP: for confirmations, and for what the
/// players of a console hold ([`crate::console`]).
pub struct Road {
    /// Not held: a session outlives a listener that restarts, and mustn't
    /// keep its port.
    socket: Weak<UdpSocket>,
    id: [u8; ID_LEN],
    cipher: ChaCha20Poly1305,
    /// The next datagram's count, never used twice, and where the node's
    /// last one came from; none until one has.
    next: Mutex<(u64, Option<SocketAddr>)>,
}

impl fmt::Debug for Road {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Road").finish_non_exhaustive()
    }
}

impl Road {
    fn next(&self) -> MutexGuard<'_, (u64, Option<SocketAddr>)> {
        self.next.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_known(&self) -> bool {
        self.next().1.is_some()
    }

    /// Sends a message (§23.1): its type, then its payload. False if there
    /// is no way yet, or it can't be sent.
    pub fn send(&self, message: &Message) -> bool {
        let Ok(payload) = message.encode() else {
            return false;
        };
        let mut plain = vec![message.kind()];
        plain.extend_from_slice(&payload);
        self.send_plain(&plain)
    }

    fn send_plain(&self, plain: &[u8]) -> bool {
        // Held while it's sent: the node takes no datagram whose count is
        // below one it has had.
        let mut next = self.next();
        let (Some(to), Some(socket)) = (next.1, self.socket.upgrade()) else {
            return false;
        };
        let datagram = seal(&self.cipher, &self.id, next.0, plain);
        next.0 += 1;
        let Ok(datagram) = datagram else {
            return false;
        };
        if let Err(e) = socket.send_to(&datagram, to) {
            debug!("node input: can't send to {to}: {e}");
            return false;
        }
        true
    }
}

/// Confirms a link's batches over UDP.
struct Confirmer {
    road: Arc<Road>,
    sessions: Sessions,
    last: Option<Instant>,
    /// When the confirmation owed is due.
    due: Option<Instant>,
}

impl Confirmer {
    /// A batch came at `now`: when it should be confirmed.
    fn owe(&mut self, now: Instant) {
        if self.road.is_known() && self.due.is_none() {
            self.due = Some(self.last.map_or(now, |last| (last + CONFIRM_GAP).max(now)));
        }
    }

    /// Confirms everything up to `done`, if that's due.
    fn confirm(&mut self, done: u32, now: Instant) {
        if self.due.is_none_or(|due| due > now) {
            return;
        }
        self.due = None;
        self.last = Some(now);
        self.road.send_plain(&done.to_le_bytes());
    }
}

impl Drop for Confirmer {
    fn drop(&mut self) {
        lock(&self.sessions).remove(&self.road.id);
    }
}

/// A link's TCP bytes and datagrams as one stream of what
/// [`super::link::LinkReader`] reads.
pub struct Merged {
    events: Receiver<Event>,
    inbox: Inbox,
    ready: VecDeque<Frame>,
    confirmer: Option<Confirmer>,
    port: u16,
    /// Ends the thread that reads the TCP link, which closes it.
    stop: Arc<AtomicBool>,
}

impl Merged {
    /// Reads `tcp` (whose reads give whole frames and end with
    /// [`ErrorKind::TimedOut`] when nothing comes) on a thread of its own,
    /// together with the datagrams from `peer` that `keys` open, if there's
    /// a `socket` for them.
    ///
    /// # Errors
    /// If the thread can't be started.
    pub fn new(
        mut tcp: impl Read + Send + 'static,
        keys: InputKeys,
        peer: IpAddr,
        socket: Option<&InputSocket>,
    ) -> io::Result<Self> {
        let (sender, events) = mpsc::sync_channel(QUEUE);
        let stop = Arc::new(AtomicBool::new(false));
        let InputKeys {
            id,
            from_node,
            to_node,
        } = keys;
        let confirmer = socket.map(|socket| {
            lock(&socket.sessions).insert(
                id,
                Session {
                    cipher: from_node,
                    highest: None,
                    peer,
                    events: sender.clone(),
                },
            );
            Confirmer {
                road: Arc::new(Road {
                    socket: Arc::downgrade(&socket.socket),
                    id,
                    cipher: to_node,
                    next: Mutex::new((0, None)),
                }),
                sessions: socket.sessions.clone(),
                last: None,
                due: None,
            }
        });
        let stopping = stop.clone();
        thread::Builder::new()
            .name("node link".into())
            .spawn(move || {
                // Room for everything one read can open, so what is handed
                // on ends where a frame does.
                let mut buffer = vec![0; 16 * 1024];
                while !stopping.load(Ordering::Relaxed) {
                    let event = match tcp.read(&mut buffer) {
                        Ok(count) => Event::Bytes(buffer[..count].to_vec()),
                        Err(e)
                            if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::Interrupted) =>
                        {
                            continue
                        }
                        Err(e) => Event::Failed(e),
                    };
                    let failed = matches!(event, Event::Failed(_));
                    if sender.send(event).is_err() || failed {
                        return;
                    }
                }
            })?;
        Ok(Self {
            events,
            inbox: Inbox::default(),
            ready: VecDeque::new(),
            confirmer,
            port: socket.map_or(0, |socket| socket.port),
            stop,
        })
    }

    /// The port for `INPUT_OFFER`: 0 if batches can only come over TCP.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The way to the node by UDP, if there's a socket.
    #[must_use]
    pub fn road(&self) -> Option<Arc<Road>> {
        self.confirmer.as_ref().map(|c| c.road.clone())
    }

    /// The next input report of the batches read.
    pub fn next_ready(&mut self) -> Option<Frame> {
        self.ready.pop_front()
    }

    /// Looks at a frame from the TCP link before its reader has it. Takes
    /// an `INPUT_BATCH`, whose reports are then ready, and gives back any
    /// other.
    pub fn look_at(&mut self, frame: Frame) -> Option<Frame> {
        match frame.kind {
            kind::INPUT_BATCH => {
                self.batch(&frame.payload, false);
                None
            }
            kind::DEV_CONNECTED => {
                self.inbox.connected(&frame.payload);
                Some(frame)
            }
            _ => Some(frame),
        }
    }

    fn batch(&mut self, payload: &[u8], can_wait: bool) {
        let Some(batch) = Batch::decode(payload) else {
            warn!("a batch of input reports doesn't parse; dropped");
            return;
        };
        let now = Instant::now();
        let new = self.inbox.take(batch, can_wait, now);
        self.ready.extend(new.into_iter().map(frame_of));
        if let Some(confirmer) = &mut self.confirmer {
            confirmer.owe(now);
            confirmer.confirm(self.inbox.done(), now);
        }
    }

    /// Waits for what comes next, `limit` at most (and takes what is there
    /// already even if that is no time at all): bytes of the TCP link, or
    /// `None`, after which reports may be ready.
    ///
    /// # Errors
    /// The TCP link's; every time, once it has failed.
    pub fn wait(&mut self, limit: Duration) -> io::Result<Option<Vec<u8>>> {
        let now = Instant::now();
        let due = self.confirmer.as_ref().and_then(|c| c.due);
        let wait = due.map_or(limit, |due| limit.min(due.saturating_duration_since(now)));
        let event = self.events.recv_timeout(wait);
        if let Some(confirmer) = &mut self.confirmer {
            confirmer.confirm(self.inbox.done(), Instant::now());
        }
        match event {
            Ok(Event::Bytes(bytes)) => Ok(Some(bytes)),
            Ok(Event::Datagram(batch, from)) => {
                if let Some(confirmer) = &mut self.confirmer {
                    confirmer.road.next().1 = Some(from);
                }
                self.batch(&batch, true);
                Ok(None)
            }
            Ok(Event::Failed(e)) => Err(e),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(ErrorKind::NotConnected.into()),
        }
    }
}

impl Drop for Merged {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use std::io::Write;
    use std::net::{Ipv4Addr, TcpListener, TcpStream};

    use super::super::link::{self, LinkReader, LinkWriter};
    use super::super::message::Message;
    use super::super::net::{
        encode_hello, parse_hello, Ephemeral, Incoming, NodeKey, Opener, Sealer,
    };
    use super::*;

    const VECTORS: &str = include_str!("../../../../protocol/input-vectors.txt");

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    fn vector(name: &str) -> Vec<u8> {
        let line = VECTORS
            .lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(' '))
            .unwrap_or_else(|| panic!("no vector {name}"));
        hex(line.trim())
    }

    fn entry(number: u32, dev: u8, generation: u8, report: &[u8]) -> Entry {
        Entry {
            number,
            dev,
            generation,
            timestamp: number * 1000,
            report: report.to_vec(),
        }
    }

    fn encode(batch: &Batch) -> Vec<u8> {
        let mut out = batch.last.to_le_bytes().to_vec();
        for e in &batch.entries {
            let behind = u16::try_from(batch.last.wrapping_sub(e.number)).unwrap();
            out.extend_from_slice(&behind.to_le_bytes());
            out.extend_from_slice(&[e.dev, e.generation]);
            out.extend_from_slice(&e.timestamp.to_le_bytes());
            out.extend_from_slice(&u16::try_from(e.report.len()).unwrap().to_le_bytes());
            out.extend_from_slice(&e.report);
        }
        out
    }

    fn batch(last: u32, entries: &[Entry]) -> Batch {
        Batch {
            last,
            entries: entries.to_vec(),
        }
    }

    /// A `DEV_CONNECTED` payload for `dev`, with `generation` after it.
    fn connected(dev: u8, generation: u8) -> Vec<u8> {
        let mut payload = Message::DevConnected(super::super::message::DevConnected {
            dev,
            transport: super::super::message::Transport::Le,
            address_type: 0,
            address: [0x28, 0xCD, 0xC1, 0, 0, 0xA1],
            id_source: super::super::message::IdSource::UsbIf,
            vendor_id: 0x045E,
            product_id: 0x0B13,
            version: 1,
            name: "Pad".into(),
            descriptor: vec![5, 1, 9, 5],
        })
        .encode()
        .unwrap();
        payload.push(generation);
        payload
    }

    fn numbers(entries: &[Entry]) -> Vec<u32> {
        entries.iter().map(|e| e.number).collect()
    }

    #[test]
    fn batches_match_the_vector_and_bad_ones_are_refused() {
        let expected = batch(
            0x0102_0304,
            &[
                Entry {
                    number: 0x0102_0302,
                    dev: 1,
                    generation: 7,
                    timestamp: 0x1122_3344,
                    report: vec![1, 2, 3],
                },
                Entry {
                    number: 0x0102_0304,
                    dev: 0,
                    generation: 255,
                    timestamp: 0x1122_3355,
                    report: vec![0xAA],
                },
            ],
        );
        let bytes = vector("batch");
        assert_eq!(Batch::decode(&bytes).unwrap(), expected);
        assert_eq!(encode(&expected), bytes);
        for length in [0, 3, 5, 13, bytes.len() - 1] {
            assert_eq!(Batch::decode(&bytes[..length]), None, "{length} bytes");
        }
        let backwards = batch(5, &[entry(5, 0, 0, &[1]), entry(4, 0, 0, &[1])]);
        assert_eq!(Batch::decode(&encode(&backwards)), None);
        assert_eq!(
            Batch::decode(&encode(&batch(5, &[entry(5, 0, 0, &[])]))),
            None
        );
    }

    #[test]
    fn the_next_batch_makes_good_a_lost_one() {
        let now = Instant::now();
        let mut inbox = Inbox::default();
        inbox.connected(&connected(0, 3));
        let e = |n| entry(n, 0, 3, &[u8::try_from(n).unwrap()]);
        assert_eq!(numbers(&inbox.take(batch(2, &[e(2)]), true, now)), [2]);
        // 3 was in a datagram that never came; 4's has both.
        assert_eq!(
            numbers(&inbox.take(batch(4, &[e(3), e(4)]), true, now)),
            [3, 4]
        );
        // Repeated, late, and with a report the node let go of (5).
        assert_eq!(
            numbers(&inbox.take(batch(4, &[e(3), e(4)]), true, now)),
            [0; 0]
        );
        assert_eq!(
            numbers(&inbox.take(batch(6, &[e(4), e(6)]), true, now)),
            [6]
        );
        assert_eq!(inbox.done(), 6);
        // Nothing left to send, but numbers let go of.
        assert!(inbox.take(batch(9, &[]), true, now).is_empty());
        assert_eq!(inbox.done(), 9);
    }

    #[test]
    fn numbers_carry_on_across_the_wrap() {
        let now = Instant::now();
        let mut inbox = Inbox {
            done: u32::MAX - 1,
            ..Inbox::default()
        };
        inbox.connected(&connected(0, 0));
        let wrapped = batch(
            1,
            &[
                Entry {
                    number: u32::MAX,
                    ..entry(0, 0, 0, &[1])
                },
                entry(0, 0, 0, &[2]),
                entry(1, 0, 0, &[3]),
            ],
        );
        let wrapped = Batch::decode(&encode(&wrapped)).unwrap();
        assert_eq!(numbers(&inbox.take(wrapped, true, now)), [u32::MAX, 0, 1]);
        assert_eq!(inbox.done(), 1);
    }

    #[test]
    fn a_report_never_reaches_another_device_with_the_same_index() {
        let now = Instant::now();
        let mut inbox = Inbox::default();
        inbox.connected(&connected(0, 255));
        // The next device on index 0 is ahead of its DEV_CONNECTED: it and
        // what follows wait, and aren't confirmed.
        let news = batch(3, &[entry(2, 0, 0, &[1]), entry(3, 0, 0, &[2])]);
        assert!(inbox.take(news.clone(), true, now).is_empty());
        assert_eq!(inbox.done(), 0);
        inbox.connected(&connected(0, 0));
        assert_eq!(numbers(&inbox.take(news, true, now)), [2, 3]);
        // The last one's reports come too late.
        let old = batch(4, &[entry(4, 0, 255, &[9])]);
        assert!(inbox.take(old, true, now).is_empty());
        assert_eq!(inbox.done(), 4);
        // One that is never announced doesn't hold the others up for ever.
        let stuck = batch(6, &[entry(5, 1, 0, &[1]), entry(6, 0, 0, &[2])]);
        assert!(inbox.take(stuck.clone(), true, now).is_empty());
        let later = now + WAIT_FOR_DEVICE;
        assert_eq!(numbers(&inbox.take(stuck, true, later)), [6]);
        // Over TCP it can't be on its way: nothing overtakes there.
        let mut inbox = Inbox::default();
        assert!(inbox
            .take(batch(2, &[entry(2, 0, 0, &[1])]), false, now)
            .is_empty());
        assert_eq!(inbox.done(), 2);
    }

    fn vector_keys() -> SessionKeys {
        SessionKeys::from_bytes(
            vector("n2s").try_into().unwrap(),
            vector("s2n").try_into().unwrap(),
        )
    }

    #[test]
    fn datagrams_match_the_vectors() {
        let keys = InputKeys::derive(&vector_keys());
        assert_eq!(keys.id.to_vec(), vector("id"));
        let from_node = vector("datagram_n2s");
        assert_eq!(
            open(&keys.from_node, &from_node),
            Some((5, vector("batch")))
        );
        assert_eq!(
            seal(&keys.from_node, &keys.id, 5, &vector("batch")).unwrap(),
            from_node
        );
        assert_eq!(
            seal(&keys.to_node, &keys.id, 9, &0x0102_0304_u32.to_le_bytes()).unwrap(),
            vector("datagram_s2n")
        );
        // Any byte changed, and the other direction's key.
        for at in 0..from_node.len() {
            let mut changed = from_node.clone();
            changed[at] ^= 1;
            assert_eq!(open(&keys.from_node, &changed), None, "byte {at}");
        }
        assert_eq!(open(&keys.to_node, &from_node), None);
        assert_eq!(format!("{keys:?}"), "InputKeys { .. }");
    }

    /// The node's end of a link, by hand.
    struct Node {
        tcp: TcpStream,
        seal: Sealer,
        open: Opener,
        seq: u16,
        udp: UdpSocket,
        keys: InputKeys,
        count: u64,
    }

    impl Node {
        /// A version 3 link to a service that takes input at `socket`.
        fn link(socket: Option<Arc<InputSocket>>) -> (Self, LinkReader, LinkWriter) {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let mut tcp = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            tcp.set_nodelay(true).unwrap();
            let (stream, peer) = listener.accept().unwrap();
            let (key, nonce) = (NodeKey::from_bytes([7; 32]), [9; 16]);
            let mut hello =
                parse_hello(&encode_hello(3, "2307530000006681", &nonce).unwrap()).unwrap();
            let secret = Ephemeral::generate().unwrap();
            let public = *secret.public();
            hello.public = Some(public);
            let incoming = Incoming::new(stream, hello, key.clone(), peer)
                .with_slot(2)
                .with_input(socket);
            let (reader, writer) = incoming.accept().unwrap();
            let mut answer = [0; 49];
            tcp.read_exact(&mut answer).unwrap();
            let theirs: [u8; 32] = answer[16..48].try_into().unwrap();
            let shared = secret.agree(&theirs).unwrap();
            let service_nonce = answer[..16].try_into().unwrap();
            let keys =
                SessionKeys::derive_v3(&key, &nonce, &service_nonce, &shared, &public, &theirs, 2);
            let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            udp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let node = Self {
                tcp,
                seal: Sealer::new(keys.node_to_service()),
                open: Opener::new(keys.service_to_node()),
                seq: 0,
                udp,
                keys: InputKeys::derive(&keys),
                count: 0,
            };
            (node, reader, writer)
        }

        fn send(&mut self, kind: u8, payload: &[u8]) {
            let frame = Frame {
                kind,
                flags: 0,
                seq: self.seq,
                timestamp: 1,
                payload: payload.to_vec(),
            };
            self.seq += 1;
            let record = self.seal.seal(&frame.encode().unwrap()).unwrap();
            self.tcp.write_all(&record).unwrap();
        }

        fn datagram(&mut self, batch: &Batch) -> Vec<u8> {
            let sealed = seal(
                &self.keys.from_node,
                &self.keys.id,
                self.count,
                &encode(batch),
            );
            self.count += 1;
            sealed.unwrap()
        }

        fn confirmed(&self) -> Option<u32> {
            let mut buffer = [0; 100];
            let length = self.udp.recv(&mut buffer).ok()?;
            let (_, plain) = open(&self.keys.to_node, &buffer[..length]).unwrap();
            Some(u32::from_le_bytes(plain.try_into().unwrap()))
        }
    }

    fn next(reader: &mut LinkReader) -> Option<(u8, Vec<u8>)> {
        let frame = reader
            .next(Instant::now() + Duration::from_secs(2))
            .unwrap()?;
        Some((frame.kind, frame.payload))
    }

    fn nothing(reader: &mut LinkReader) -> bool {
        let soon = Instant::now() + Duration::from_millis(120);
        reader.next(soon).unwrap().is_none()
    }

    #[test]
    fn input_comes_by_udp_in_order_while_the_link_carries_the_rest() {
        let socket = Arc::new(InputSocket::start((Ipv4Addr::LOCALHOST, 0).into()).unwrap());
        let service = (Ipv4Addr::LOCALHOST, socket.port);
        let (mut node, mut reader, mut writer) = Node::link(Some(socket.clone()));
        assert_eq!(reader.input_port(), Some(socket.port));
        writer.send(&Message::Ping { cookie: 1 }).unwrap();
        let mut head = [0; 2];
        node.tcp.read_exact(&mut head).unwrap();
        let mut record = vec![0; usize::from(u16::from_le_bytes(head))];
        node.tcp.read_exact(&mut record).unwrap();
        assert!(
            node.open.open(&record).is_ok(),
            "the link still works both ways"
        );

        // Over the link first, as a node does until UDP is known to work.
        node.send(kind::DEV_CONNECTED, &connected(0, 4));
        node.send(
            kind::INPUT_BATCH,
            &encode(&batch(2, &[entry(2, 0, 4, &[2])])),
        );
        assert_eq!(next(&mut reader).unwrap().0, kind::DEV_CONNECTED);
        assert_eq!(next(&mut reader), Some((kind::INPUT_REPORT, vec![0, 2])));

        // 3 is lost on the way; the next one has it.
        let _lost = node.datagram(&batch(3, &[entry(3, 0, 4, &[3])]));
        let both = node.datagram(&batch(4, &[entry(3, 0, 4, &[3]), entry(4, 0, 4, &[4])]));
        node.udp.send_to(&both, service).unwrap();
        assert_eq!(next(&mut reader), Some((kind::INPUT_REPORT, vec![0, 3])));
        assert_eq!(next(&mut reader), Some((kind::INPUT_REPORT, vec![0, 4])));
        assert_eq!(node.confirmed(), Some(4));

        // Repeated by somebody else, and a slow copy over the link.
        node.udp.send_to(&both, service).unwrap();
        node.send(
            kind::INPUT_BATCH,
            &encode(&batch(4, &[entry(4, 0, 4, &[4])])),
        );
        assert!(nothing(&mut reader));
        // The frames of the link are still numbered without gaps.
        node.send(kind::DEV_DISCONNECTED, &[0, 0x13]);
        assert_eq!(next(&mut reader).unwrap().0, kind::DEV_DISCONNECTED);
        assert_eq!(reader.lost(), 0);

        // Gone with the link.
        drop((reader, writer));
        assert!(lock(&socket.sessions).is_empty());
    }

    #[test]
    fn a_message_shares_the_way_and_the_count_with_confirmations() {
        let socket = Arc::new(InputSocket::start((Ipv4Addr::LOCALHOST, 0).into()).unwrap());
        let service = (Ipv4Addr::LOCALHOST, socket.port);
        let (mut node, mut reader, _writer) = Node::link(Some(socket.clone()));
        let road = reader.road().unwrap();
        let message = Message::Ping { cookie: 7 };
        assert!(!road.send(&message), "no way known yet");
        let marker = node.datagram(&batch(1, &[]));
        node.udp.send_to(&marker, service).unwrap();
        assert!(nothing(&mut reader));
        assert!(road.send(&message));
        let mut buffer = [0; 64];
        let mut counts = Vec::new();
        for expected in [vec![1, 0, 0, 0], vec![kind::PING, 7, 0, 0, 0]] {
            let length = node.udp.recv(&mut buffer).unwrap();
            let (count, plain) = open(&node.keys.to_node, &buffer[..length]).unwrap();
            assert_eq!(plain, expected);
            counts.push(count);
        }
        assert_eq!(counts, [0, 1]);
    }

    #[test]
    fn confirmations_are_gathered_and_the_last_is_never_left_out() {
        let socket = Arc::new(InputSocket::start((Ipv4Addr::LOCALHOST, 0).into()).unwrap());
        let service = (Ipv4Addr::LOCALHOST, socket.port);
        let (mut node, mut reader, _writer) = Node::link(Some(socket.clone()));
        node.send(kind::DEV_CONNECTED, &connected(0, 0));
        next(&mut reader).unwrap();
        for n in 2..=20 {
            // As a node does: everything not confirmed yet, which also
            // covers two that arrive the wrong way round.
            let all: Vec<Entry> = (2..=n).map(|n| entry(n, 0, 0, &[1])).collect();
            let datagram = node.datagram(&batch(n, &all));
            node.udp.send_to(&datagram, service).unwrap();
        }
        for _ in 2..=20 {
            assert_eq!(next(&mut reader).unwrap().0, kind::INPUT_REPORT);
        }
        assert!(nothing(&mut reader));
        node.udp
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let confirmed: Vec<u32> = std::iter::from_fn(|| node.confirmed()).collect();
        assert!(confirmed.len() < 19, "{confirmed:?}");
        assert_eq!(confirmed.last(), Some(&20), "{confirmed:?}");
    }

    #[test]
    fn datagrams_from_strangers_change_nothing() {
        let socket = Arc::new(InputSocket::start((Ipv4Addr::LOCALHOST, 0).into()).unwrap());
        let service = (Ipv4Addr::LOCALHOST, socket.port);
        let (mut node, mut reader, _writer) = Node::link(Some(socket.clone()));
        node.send(kind::DEV_CONNECTED, &connected(0, 0));
        next(&mut reader).unwrap();
        let mut forged = node.datagram(&batch(2, &[entry(2, 0, 0, &[1])]));
        *forged.last_mut().unwrap() ^= 1;
        for junk in [&forged[..], &forged[..12], &[0; 200], &[]] {
            node.udp.send_to(junk, service).unwrap();
        }
        assert!(nothing(&mut reader));
        // A genuine one from another address.
        let genuine = node.datagram(&batch(2, &[entry(2, 0, 0, &[1])]));
        deliver(&socket.sessions, &genuine, "192.0.2.1:9".parse().unwrap());
        assert!(nothing(&mut reader));
        node.udp.send_to(&genuine, service).unwrap();
        assert_eq!(next(&mut reader).unwrap().0, kind::INPUT_REPORT);
    }

    #[test]
    fn a_link_without_the_socket_carries_batches_itself() {
        let (mut node, mut reader, writer) = Node::link(None);
        assert_eq!(reader.input_port(), Some(0));
        node.send(kind::DEV_CONNECTED, &connected(0, 0));
        node.send(
            kind::INPUT_BATCH,
            &encode(&batch(3, &[entry(3, 0, 0, &[7])])),
        );
        assert_eq!(next(&mut reader).unwrap().0, kind::DEV_CONNECTED);
        assert_eq!(next(&mut reader), Some((kind::INPUT_REPORT, vec![0, 7])));
        // The link closes with its reader and writer, and says so when the
        // node closes it.
        node.tcp.shutdown(std::net::Shutdown::Write).unwrap();
        let soon = Instant::now() + Duration::from_secs(2);
        assert!(matches!(reader.next(soon), Err(link::LinkError::Net(_))));
        drop((reader, writer));
        node.tcp
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        assert_eq!(node.tcp.read(&mut [0; 8]).unwrap(), 0);
    }

    #[test]
    fn a_stopped_socket_gives_its_port_back() {
        let socket = Arc::new(InputSocket::start((Ipv4Addr::LOCALHOST, 0).into()).unwrap());
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, socket.port));
        let (_node, _reader, _writer) = Node::link(Some(socket.clone()));
        drop(socket);
        assert!(InputSocket::start(address).is_ok());
    }
}
