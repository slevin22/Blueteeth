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
                // Room for the longest there is: Windows calls one that doesn't
                // fit an error, and anybody can send those.
                let mut buffer = vec![0; usize::from(u16::MAX)];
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
mod tests;
