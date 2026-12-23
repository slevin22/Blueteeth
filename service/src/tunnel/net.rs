//! The tunnel over Wi-Fi (protocol/tunnel.md §8): the node's hello, the
//! session keys, sealed records, and the listener nodes connect to.
//!
//! A node that was set up over USB (`NET_SETUP`) connects to the service's
//! port and sends a 37-byte hello: `RMBA`, its link version, its serial and
//! a random nonce. With link version 2 (firmware 0.11.14, and every main
//! computer, §19) an ephemeral X25519 public key follows the hello and the
//! service answers its nonce and its own ephemeral public key; both make one
//! key per direction with HMAC-SHA256, keyed with the node key, over both
//! nonces, the X25519 shared secret and both public keys. A node key that
//! leaks later then opens no recorded session: the ephemeral secrets are
//! wiped once the keys are made. Link version 1 (older firmware) has no
//! X25519 step: the service answers only its nonce and the keys cover the
//! nonces alone. Version 1 is refused from a computer, and from a node once
//! it has spoken version 2 with its key ([`KeyStore::speaks_v2`]).
//!
//! From then on each direction is a stream of records: a u16 LE length and
//! ChaCha20-Poly1305 ciphertext with its tag, the nonce being the record
//! count. The plaintext is tunnel bytes, read with the same frame reader as
//! USB.
//!
//! [`RecordRead`] and [`RecordWrite`] turn a TCP stream into plain tunnel
//! bytes, so `link::from_streams` gives the same reader and writer as USB.
//!
//! The listener also takes a main computer joining this one
//! (protocol/tunnel.md §19, `crate::computers`): a connection whose first
//! four bytes are [`JOIN_MAGIC`] goes to the join handler instead. A main
//! computer then connects as a node does, with [`connect_as_node`].
//!
//! Keys, nonces and session keys are never logged: the types holding them
//! don't show them in `Debug`.

// =============================================================================
// Imports
// =============================================================================

use std::collections::HashMap;
use std::fmt;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hmac::{Hmac, Mac};
use log::{debug, warn};
use sha2::Sha256;
use thiserror::Error;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, Zeroizing};

use super::frame::{MAX_PAYLOAD, OVERHEAD};
use super::input::{InputKeys, InputSocket, Merged};
use super::keys::{KeyStore, LinkKey};
use super::link::{self, LinkReader, LinkWriter};
use crate::computers::shared_slot::SHARED_SLOT;

// =============================================================================
// Constants
// =============================================================================

/// The first four bytes of a node's hello (`RMBA`, and `RMBJ` and the
/// beacon's `RMBB`, are from the project's old name and stay: protocol).
pub const HELLO_MAGIC: [u8; 4] = *b"RMBA";
/// The first four bytes of a main computer's `PEER_JOIN` (§19).
pub const JOIN_MAGIC: [u8; 4] = *b"RMBJ";
/// The first link version: keys from the node key and the nonces alone.
/// Still taken from a node that has never spoken version 2.
pub const LINK_VERSION_1: u8 = 1;
/// Link version 2: an ephemeral X25519 exchange after the hello, for
/// forward secrecy. What this code sends as a node.
pub const LINK_VERSION_2: u8 = 2;
/// Link version 3 (key slots, protocol/tunnel.md §20.2, firmware 0.12.0):
/// version 2, with the service's key slot in its answer and in the keys.
pub const LINK_VERSION_3: u8 = 3;
/// The link version this code sends.
pub const LINK_VERSION: u8 = LINK_VERSION_2;
/// An X25519 public key, sent after a version 2 hello and in the answer.
pub const PUBLIC_LEN: usize = 32;
/// The service's answer to a version 2 hello: its nonce and public key.
pub const ANSWER_V2_LEN: usize = NONCE_LEN + PUBLIC_LEN;
/// ...and to a version 3 hello: then its key slot.
pub const ANSWER_V3_LEN: usize = ANSWER_V2_LEN + 1;
/// A node's serial in its hello: its USB serial number, ASCII hex.
pub const SERIAL_LEN: usize = 16;
/// Each side's nonce.
pub const NONCE_LEN: usize = 16;
/// The node's hello: magic, version, serial, nonce.
pub const HELLO_LEN: usize = 4 + 1 + SERIAL_LEN + NONCE_LEN;
/// A node key and a session key.
pub const KEY_LEN: usize = 32;
/// The Poly1305 tag at the end of each record.
pub const TAG_LEN: usize = 16;
/// The most plaintext in one record: the largest frame. The node's buffer
/// for one opened record is this size.
pub const MAX_PLAINTEXT: usize = OVERHEAD + MAX_PAYLOAD;
/// The largest record length: the largest frame plus the tag.
pub const MAX_RECORD: usize = MAX_PLAINTEXT + TAG_LEN;
/// How long a node has to send its hello.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a new connection has to send its first bytes (a node's 37-byte
/// hello, or a join's first step): it sends them as soon as it connects.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(1);
/// How long a whole join exchange (§19.1) may take, all steps together.
pub const JOIN_TIMEOUT: Duration = Duration::from_secs(10);

/// The labels the two session keys are made with. All four are kept
/// byte-for-byte from the project's old name (docs/rename.md): they are
/// protocol, not branding, and the nodes make the same keys. Link version 1...
const LABEL_NODE_TO_SERVICE: &[u8] = b"roamba n2s";
const LABEL_SERVICE_TO_NODE: &[u8] = b"roamba s2n";
/// ...and link version 2.
const LABEL_V2_NODE_TO_SERVICE: &[u8] = b"roamba v2 n2s";
const LABEL_V2_SERVICE_TO_NODE: &[u8] = b"roamba v2 s2n";
/// ...and link version 3.
const LABEL_V3_NODE_TO_SERVICE: &[u8] = b"blueteeth v3 n2s";
const LABEL_V3_SERVICE_TO_NODE: &[u8] = b"blueteeth v3 s2n";

/// The IP type of service for the nodes' links: DSCP EF, which Wi-Fi puts in
/// its voice queue (RFC 8325), ahead of downloads and video.
const TOS_URGENT: u32 = 0xB8;

/// Reads return at least this often, as on USB, so callers' deadlines are kept.
const READ_TIMEOUT: Duration = Duration::from_millis(50);
/// A write that can't finish in this long fails: the node is gone.
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// How often the listener checks whether it should stop.
const ACCEPT_POLL: Duration = Duration::from_millis(100);
/// Connections still in their handshake at once; more are closed at once.
const MAX_HANDSHAKES: usize = 32;
/// ...and from any one address.
const MAX_HANDSHAKES_PER_ADDRESS: usize = 2;
/// A refused connection is logged at most this often per address; the
/// others are counted and the count logged with the next.
const REFUSAL_LOG_EVERY: Duration = Duration::from_secs(60);
/// Addresses whose refusals are kept track of; others share one count.
const REFUSAL_SOURCES: usize = 256;

// =============================================================================
// Types
// =============================================================================

/// Why a connection or record failed.
#[derive(Debug, Error)]
pub enum NetError {
    /// The socket failed or the other end closed it.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The hello doesn't start with `RMBA`.
    #[error("not a Blueteeth node (bad hello)")]
    BadMagic,
    /// The hello's link version isn't one this code speaks.
    #[error("link version {0} isn't supported (this service speaks 1, 2 and 3)")]
    BadVersion(u8),
    /// The hello's serial isn't ASCII letters and digits.
    #[error("the hello's serial isn't valid")]
    BadSerial,
    /// A record's length is outside what the protocol allows.
    #[error("a record of {0} bytes is outside the allowed 16 to {MAX_RECORD}")]
    BadLength(usize),
    /// A record failed to open: wrong key, tampered, or out of order.
    #[error("a record failed to open (wrong key?)")]
    BadRecord,
    /// The record counter ran out (after 2^64 records: never in practice).
    #[error("record counter exhausted")]
    CounterExhausted,
    /// The system's random numbers aren't available.
    #[error("no random numbers: {0}")]
    Random(String),
    /// The other side's X25519 public key gave an all-zero shared secret
    /// (a low-order point): refused, it would make the keys guessable.
    #[error("the other side's key exchange value was refused (all-zero shared secret)")]
    WeakKey,
}

/// A node's key: 32 random bytes, made by the service and given to the node
/// over USB. `Debug` doesn't show it.
#[derive(Clone, PartialEq, Eq)]
pub struct NodeKey([u8; KEY_LEN]);

/// A node's hello. `Debug` shows only the serial and version.
#[derive(Clone, PartialEq, Eq)]
pub struct NodeHello {
    /// The link version: [`LINK_VERSION_1`] or [`LINK_VERSION_2`].
    pub version: u8,
    /// The node's serial (its USB serial number).
    pub serial: String,
    /// The node's random nonce.
    pub nonce: [u8; NONCE_LEN],
    /// The node's ephemeral X25519 public key, sent after a version 2
    /// hello (`None` for version 1, or until it has been read).
    pub public: Option<[u8; PUBLIC_LEN]>,
}

/// One side's ephemeral X25519 key for one connection. The secret is wiped
/// when this is dropped or used ([`agree`](Self::agree)). `Debug` shows
/// nothing.
pub struct Ephemeral {
    secret: StaticSecret,
    public: [u8; PUBLIC_LEN],
}

/// The two keys of one connection, wiped when dropped. `Debug` doesn't
/// show them.
pub struct SessionKeys {
    node_to_service: [u8; KEY_LEN],
    service_to_node: [u8; KEY_LEN],
}

/// Seals records in one direction, counting them for the nonce.
pub struct Sealer {
    cipher: ChaCha20Poly1305,
    counter: u64,
}

/// Opens records in one direction, counting them for the nonce.
pub struct Opener {
    cipher: ChaCha20Poly1305,
    counter: u64,
}

/// Plain tunnel bytes from a stream of records. A read returns
/// [`ErrorKind::TimedOut`] when no whole record has arrived yet, and an error
/// when the stream ends or a record is bad: the connection is then done.
pub struct RecordRead<R> {
    inner: R,
    opener: Opener,
    /// Received bytes not yet opened: at most one record and a bit.
    raw: Vec<u8>,
    /// Opened bytes not yet read.
    plain: Vec<u8>,
    /// How much of `plain` has been read.
    plain_at: usize,
    /// Set once the connection has failed; every later read fails.
    broken: bool,
    /// Run when the first record opens.
    proven: Option<OnProven>,
}

/// Tunnel bytes written as records: what is written is held until `flush`,
/// then sealed as records of at most [`MAX_PLAINTEXT`] bytes.
pub struct RecordWrite<W: Write> {
    inner: W,
    sealer: Sealer,
    pending: Vec<u8>,
}

/// Run once, when the first record from the other side opens: the
/// connection has then proved it holds the key.
pub type OnProven = Box<dyn FnOnce() + Send>;

/// A node that has sent a valid hello and has a key here, waiting to be
/// let in ([`Incoming::accept`]) or turned away (drop it).
pub struct Incoming {
    stream: TcpStream,
    hello: NodeHello,
    key: NodeKey,
    peer: SocketAddr,
    proven: Option<OnProven>,
    /// This service's key slot, sent in a version 3 answer (§20.2).
    slot: u8,
    /// Where its input can come by UDP (§22).
    input: Option<Arc<InputSocket>>,
}

/// What the listener does with a connection that starts with
/// [`JOIN_MAGIC`]: the stream (those four bytes read) and where it's from.
pub type JoinHandler = Arc<dyn Fn(TcpStream, SocketAddr) + Send + Sync>;

/// Listens for nodes on a TCP port, each connection on its own thread.
/// Dropping it stops listening (connections already let in carry on).
pub struct Listener {
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

// =============================================================================
// Helpers
// =============================================================================

fn random<const N: usize>() -> Result<[u8; N], NetError> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|e| NetError::Random(e.to_string()))?;
    Ok(bytes)
}

/// HMAC-SHA256(key, label ‖ each of `parts`).
fn session_key(key: &NodeKey, label: &[u8], parts: &[&[u8]]) -> [u8; KEY_LEN] {
    // HMAC takes a key of any length, so this can't fail.
    let Ok(mut mac) = <Hmac<Sha256> as KeyInit>::new_from_slice(&key.0) else {
        return [0; KEY_LEN];
    };
    mac.update(label);
    for part in parts {
        mac.update(part);
    }
    mac.finalize().into_bytes().into()
}

/// The 96-bit nonce: the record count (u64 LE), then four zero bytes.
/// A key made from another by its label alone: HMAC-SHA256(key, label).
pub(crate) fn derive_key(key: &[u8; KEY_LEN], label: &[u8]) -> [u8; KEY_LEN] {
    session_key(&NodeKey(*key), label, &[])
}

/// Asks for `socket`'s packets to go ahead of others where the network has
/// such a queue. Without it they only go as they always did (Windows leaves
/// the mark off).
pub(super) fn mark_urgent<'a>(socket: impl Into<socket2::SockRef<'a>>) {
    if let Err(e) = socket.into().set_tos_v4(TOS_URGENT) {
        debug!("can't mark a node's link as high priority: {e}");
    }
}

fn record_nonce(counter: u64) -> Nonce {
    let mut nonce = [0; 12];
    nonce[..8].copy_from_slice(&counter.to_le_bytes());
    Nonce::from(nonce)
}

fn cipher(key: &[u8; KEY_LEN]) -> ChaCha20Poly1305 {
    ChaCha20Poly1305::new(&Key::from(*key))
}

/// Reads exactly `buffer.len()` bytes by `deadline`, however slowly they
/// come: a per-read timeout alone would let a slow sender hold the thread.
fn read_exact_by(stream: &mut TcpStream, buffer: &mut [u8], deadline: Instant) -> io::Result<()> {
    let mut filled = 0;
    while filled < buffer.len() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::Error::new(ErrorKind::TimedOut, "no hello in time"));
        }
        stream.set_read_timeout(Some(left))?;
        match stream.read(&mut buffer[filled..]) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(count) => filled += count,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn invalid_data(error: NetError) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, error)
}

// =============================================================================
// Public API: keys and the hello
// =============================================================================

impl NodeKey {
    /// A key from its bytes.
    #[must_use]
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(bytes)
    }

    /// A new random key.
    ///
    /// # Errors
    /// [`NetError::Random`] if the system has no random numbers.
    pub fn generate() -> Result<Self, NetError> {
        Ok(Self(random()?))
    }

    /// The key's bytes, to store or send over USB. Never log them.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }
}

impl fmt::Debug for NodeKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NodeKey(..)")
    }
}

impl fmt::Debug for NodeHello {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NodeHello")
            .field("version", &self.version)
            .field("serial", &self.serial)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for Ephemeral {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Ephemeral(..)")
    }
}

impl Ephemeral {
    /// A new random key pair (32 bytes from the system's random numbers,
    /// clamped by X25519 when used).
    ///
    /// # Errors
    /// [`NetError::Random`] if the system has no random numbers.
    pub fn generate() -> Result<Self, NetError> {
        let mut bytes = Zeroizing::new([0u8; 32]);
        getrandom::fill(bytes.as_mut()).map_err(|e| NetError::Random(e.to_string()))?;
        Ok(Self::from_secret(*bytes))
    }

    /// The key pair with this secret (for the test vectors and tools).
    #[must_use]
    pub fn from_secret(secret: [u8; 32]) -> Self {
        let secret = StaticSecret::from(secret);
        let public = PublicKey::from(&secret).to_bytes();
        Self { secret, public }
    }

    /// The public key, to send.
    #[must_use]
    pub fn public(&self) -> &[u8; PUBLIC_LEN] {
        &self.public
    }

    /// The X25519 shared secret with the other side's public key, using up
    /// (and wiping) this secret.
    ///
    /// # Errors
    /// [`NetError::WeakKey`] if it is all zeros (their key is a low-order
    /// point).
    pub fn agree(self, theirs: &[u8; PUBLIC_LEN]) -> Result<Zeroizing<[u8; 32]>, NetError> {
        let shared = self.secret.diffie_hellman(&PublicKey::from(*theirs));
        if shared.was_contributory() {
            Ok(Zeroizing::new(shared.to_bytes()))
        } else {
            Err(NetError::WeakKey)
        }
    }
}

impl fmt::Debug for SessionKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionKeys(..)")
    }
}

/// Reads a node's hello.
///
/// # Errors
/// [`NetError::BadMagic`], [`NetError::BadVersion`] or
/// [`NetError::BadSerial`].
pub fn parse_hello(bytes: &[u8; HELLO_LEN]) -> Result<NodeHello, NetError> {
    let (magic, rest) = bytes.split_at(4);
    if magic != HELLO_MAGIC {
        return Err(NetError::BadMagic);
    }
    let (version, rest) = rest.split_at(1);
    if !matches!(version[0], LINK_VERSION_1 | LINK_VERSION_2 | LINK_VERSION_3) {
        return Err(NetError::BadVersion(version[0]));
    }
    let (serial, nonce) = rest.split_at(SERIAL_LEN);
    if !serial.iter().all(u8::is_ascii_alphanumeric) {
        return Err(NetError::BadSerial);
    }
    Ok(NodeHello {
        version: version[0],
        serial: String::from_utf8_lossy(serial).into_owned(),
        nonce: nonce.try_into().map_err(|_| NetError::BadSerial)?,
        public: None,
    })
}

/// A node's hello with link version `version`, as the node sends it (for
/// tests and tools; a version 2 hello is followed by the public key).
///
/// # Errors
/// [`NetError::BadSerial`] if the serial isn't 16 ASCII letters and digits,
/// [`NetError::BadVersion`] for a version other than 1 or 2.
pub fn encode_hello(
    version: u8,
    serial: &str,
    nonce: &[u8; NONCE_LEN],
) -> Result<[u8; HELLO_LEN], NetError> {
    if serial.len() != SERIAL_LEN || !serial.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(NetError::BadSerial);
    }
    if !matches!(version, LINK_VERSION_1 | LINK_VERSION_2 | LINK_VERSION_3) {
        return Err(NetError::BadVersion(version));
    }
    let mut hello = [0; HELLO_LEN];
    hello[..4].copy_from_slice(&HELLO_MAGIC);
    hello[4] = version;
    hello[5..5 + SERIAL_LEN].copy_from_slice(serial.as_bytes());
    hello[5 + SERIAL_LEN..].copy_from_slice(nonce);
    Ok(hello)
}

impl SessionKeys {
    /// Both session keys for link version 1, from the node's key and the
    /// two nonces.
    #[must_use]
    pub fn derive(
        key: &NodeKey,
        node_nonce: &[u8; NONCE_LEN],
        service_nonce: &[u8; NONCE_LEN],
    ) -> Self {
        let parts: [&[u8]; 2] = [node_nonce, service_nonce];
        Self {
            node_to_service: session_key(key, LABEL_NODE_TO_SERVICE, &parts),
            service_to_node: session_key(key, LABEL_SERVICE_TO_NODE, &parts),
        }
    }

    /// Both session keys for link version 2: HMAC-SHA256(node key, label ‖
    /// node nonce ‖ service nonce ‖ X25519 shared secret ‖ node public key
    /// ‖ service public key), labels `roamba v2 n2s` and `roamba v2 s2n`.
    #[must_use]
    pub fn derive_v2(
        key: &NodeKey,
        node_nonce: &[u8; NONCE_LEN],
        service_nonce: &[u8; NONCE_LEN],
        shared: &[u8; 32],
        node_public: &[u8; PUBLIC_LEN],
        service_public: &[u8; PUBLIC_LEN],
    ) -> Self {
        let parts: [&[u8]; 5] = [
            node_nonce,
            service_nonce,
            shared,
            node_public,
            service_public,
        ];
        Self {
            node_to_service: session_key(key, LABEL_V2_NODE_TO_SERVICE, &parts),
            service_to_node: session_key(key, LABEL_V2_SERVICE_TO_NODE, &parts),
        }
    }

    /// Both session keys for link version 3 (§20.2): as version 2, with the
    /// slot's link key, the slot number after the service's public key, and
    /// the labels `blueteeth v3 n2s` and `blueteeth v3 s2n`.
    #[must_use]
    pub fn derive_v3(
        key: &NodeKey,
        node_nonce: &[u8; NONCE_LEN],
        service_nonce: &[u8; NONCE_LEN],
        shared: &[u8; 32],
        node_public: &[u8; PUBLIC_LEN],
        service_public: &[u8; PUBLIC_LEN],
        slot: u8,
    ) -> Self {
        let slot = [slot];
        let parts: [&[u8]; 6] = [
            node_nonce,
            service_nonce,
            shared,
            node_public,
            service_public,
            &slot,
        ];
        Self {
            node_to_service: session_key(key, LABEL_V3_NODE_TO_SERVICE, &parts),
            service_to_node: session_key(key, LABEL_V3_SERVICE_TO_NODE, &parts),
        }
    }

    /// These two keys (for the shared vectors).
    #[cfg(test)]
    pub(super) fn from_bytes(
        node_to_service: [u8; KEY_LEN],
        service_to_node: [u8; KEY_LEN],
    ) -> Self {
        Self {
            node_to_service,
            service_to_node,
        }
    }

    /// The key for records from the node (label `roamba n2s`).
    #[must_use]
    pub fn node_to_service(&self) -> &[u8; KEY_LEN] {
        &self.node_to_service
    }

    /// The key for records to the node (label `roamba s2n`).
    #[must_use]
    pub fn service_to_node(&self) -> &[u8; KEY_LEN] {
        &self.service_to_node
    }
}

impl Drop for SessionKeys {
    fn drop(&mut self) {
        self.node_to_service.zeroize();
        self.service_to_node.zeroize();
    }
}

// =============================================================================
// Public API: records
// =============================================================================

/// The length in a record's first two bytes, checked: at least the tag, at
/// most [`MAX_RECORD`].
///
/// # Errors
/// [`NetError::BadLength`] if it's outside those.
pub fn record_length(prefix: [u8; 2]) -> Result<usize, NetError> {
    let length = usize::from(u16::from_le_bytes(prefix));
    if (TAG_LEN..=MAX_RECORD).contains(&length) {
        Ok(length)
    } else {
        Err(NetError::BadLength(length))
    }
}

impl Sealer {
    /// A sealer with this session key, its counter at 0.
    #[must_use]
    pub fn new(key: &[u8; KEY_LEN]) -> Self {
        Self {
            cipher: cipher(key),
            counter: 0,
        }
    }

    /// One whole record (length and ciphertext) for `plain`.
    ///
    /// # Errors
    /// [`NetError::BadLength`] if `plain` is over [`MAX_PLAINTEXT`], or
    /// [`NetError::CounterExhausted`].
    pub fn seal(&mut self, plain: &[u8]) -> Result<Vec<u8>, NetError> {
        if plain.len() > MAX_PLAINTEXT {
            return Err(NetError::BadLength(plain.len() + TAG_LEN));
        }
        let next = self
            .counter
            .checked_add(1)
            .ok_or(NetError::CounterExhausted)?;
        let sealed = self
            .cipher
            .encrypt(&record_nonce(self.counter), plain)
            .map_err(|_| NetError::BadRecord)?;
        self.counter = next;
        let length = u16::try_from(sealed.len()).map_err(|_| NetError::BadLength(sealed.len()))?;
        let mut record = Vec::with_capacity(2 + sealed.len());
        record.extend_from_slice(&length.to_le_bytes());
        record.extend_from_slice(&sealed);
        Ok(record)
    }
}

impl Opener {
    /// An opener with this session key, its counter at 0.
    #[must_use]
    pub fn new(key: &[u8; KEY_LEN]) -> Self {
        Self {
            cipher: cipher(key),
            counter: 0,
        }
    }

    /// The plaintext of the next record's ciphertext (without its length).
    ///
    /// # Errors
    /// [`NetError::BadLength`], [`NetError::BadRecord`] if it fails to open
    /// (the counter then stays: the connection is done), or
    /// [`NetError::CounterExhausted`].
    pub fn open(&mut self, sealed: &[u8]) -> Result<Vec<u8>, NetError> {
        if !(TAG_LEN..=MAX_RECORD).contains(&sealed.len()) {
            return Err(NetError::BadLength(sealed.len()));
        }
        let next = self
            .counter
            .checked_add(1)
            .ok_or(NetError::CounterExhausted)?;
        let plain = self
            .cipher
            .decrypt(&record_nonce(self.counter), sealed)
            .map_err(|_| NetError::BadRecord)?;
        self.counter = next;
        Ok(plain)
    }
}

impl<R: Read> RecordRead<R> {
    /// Reads records from `inner`, opening them with `key`. Give `inner` a
    /// read timeout so reads return when nothing arrives.
    pub fn new(inner: R, key: &[u8; KEY_LEN]) -> Self {
        Self {
            inner,
            opener: Opener::new(key),
            raw: Vec::new(),
            plain: Vec::new(),
            plain_at: 0,
            broken: false,
            proven: None,
        }
    }

    /// Runs `proven` once, when the first record opens.
    #[must_use]
    pub fn on_first_record(mut self, proven: OnProven) -> Self {
        self.proven = Some(proven);
        self
    }

    /// Opens every whole record in `raw` into `plain`.
    fn open_records(&mut self) -> Result<(), NetError> {
        loop {
            let Some(prefix) = self.raw.get(..2) else {
                return Ok(());
            };
            let length = record_length([prefix[0], prefix[1]])?;
            let Some(sealed) = self.raw.get(2..2 + length) else {
                return Ok(());
            };
            let plain = self.opener.open(sealed)?;
            self.raw.drain(..2 + length);
            self.plain.extend_from_slice(&plain);
            if let Some(proven) = self.proven.take() {
                proven();
            }
        }
    }

    fn fail(&mut self, error: io::Error) -> io::Error {
        self.broken = true;
        error
    }
}

impl<R: Read> Read for RecordRead<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.broken {
            return Err(ErrorKind::NotConnected.into());
        }
        if self.plain_at == self.plain.len() {
            self.plain.clear();
            self.plain_at = 0;
            let mut incoming = [0; 4096];
            let count = match self.inner.read(&mut incoming) {
                Ok(0) => {
                    let closed =
                        io::Error::new(ErrorKind::UnexpectedEof, "the node closed the link");
                    return Err(self.fail(closed));
                }
                Ok(count) => count,
                // Windows says TimedOut, others WouldBlock; LinkReader waits on TimedOut.
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return Err(ErrorKind::TimedOut.into());
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => return Err(e),
                Err(e) => return Err(self.fail(e)),
            };
            self.raw.extend_from_slice(&incoming[..count]);
            if let Err(e) = self.open_records() {
                return Err(self.fail(invalid_data(e)));
            }
            if self.plain.is_empty() {
                return Err(ErrorKind::TimedOut.into()); // no whole record yet
            }
        }
        let available = &self.plain[self.plain_at..];
        let count = available.len().min(buffer.len());
        buffer[..count].copy_from_slice(&available[..count]);
        self.plain_at += count;
        Ok(count)
    }
}

impl<W: Write> RecordWrite<W> {
    /// Writes records to `inner`, sealed with `key`.
    pub fn new(inner: W, key: &[u8; KEY_LEN]) -> Self {
        Self {
            inner,
            sealer: Sealer::new(key),
            pending: Vec::new(),
        }
    }
}

impl<W: Write> Write for RecordWrite<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut records = Vec::new();
        for chunk in self.pending.chunks(MAX_PLAINTEXT) {
            records.extend(self.sealer.seal(chunk).map_err(invalid_data)?);
        }
        self.pending.fill(0); // it may hold a secret (see LinkWriter::send_raw)
        self.pending.clear();
        self.inner.write_all(&records)?;
        self.inner.flush()
    }
}

// =============================================================================
// Public API: connections
// =============================================================================

/// This computer's IPv4 address on the LAN: the one the system would send
/// from to reach the internet. Nothing is sent (`192.0.2.1` is a
/// documentation address). `None` if there is no route, or only loopback.
#[must_use]
pub fn lan_ipv4() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    match socket.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

/// Reads a new connection's hello (within [`HANDSHAKE_TIMEOUT`]).
///
/// # Errors
/// An I/O error or timeout, or a bad hello.
pub fn read_hello(stream: &mut TcpStream) -> Result<NodeHello, NetError> {
    let mut hello = [0; HELLO_LEN];
    read_exact_by(stream, &mut hello, Instant::now() + HANDSHAKE_TIMEOUT)?;
    parse_hello(&hello)
}

/// Reads exactly `buffer.len()` bytes by `deadline` (for the join
/// exchange, §19, which has one deadline for all its steps).
///
/// # Errors
/// An I/O error, or `TimedOut`.
pub fn read_exact_until(
    stream: &mut TcpStream,
    buffer: &mut [u8],
    deadline: Instant,
) -> io::Result<()> {
    read_exact_by(stream, buffer, deadline)
}

/// Reads exactly `buffer.len()` bytes within [`HANDSHAKE_TIMEOUT`] of now
/// (for the join exchange, §19).
///
/// # Errors
/// An I/O error, or `TimedOut`.
pub fn read_exact_soon(stream: &mut TcpStream, buffer: &mut [u8]) -> io::Result<()> {
    read_exact_by(stream, buffer, Instant::now() + HANDSHAKE_TIMEOUT)
}

/// Connects to a service's listener as a node, link version 2: sends the
/// hello with `serial`, a fresh nonce and an ephemeral public key, reads
/// the service's nonce and public key, and gives the tunnel's reader and
/// writer from the node's side (records to the service sealed with
/// `roamba v2 n2s`), and a handle on the stream to close it with. A main
/// computer reaches the computers joined to it this way (§19).
///
/// # Errors
/// An I/O error or timeout (the service closes a connection whose serial
/// has no key there), no random numbers, or [`NetError::WeakKey`].
pub fn connect_as_node(
    address: SocketAddr,
    serial: &str,
    key: &NodeKey,
) -> Result<(LinkReader, LinkWriter, TcpStream), NetError> {
    let node_nonce: [u8; NONCE_LEN] = random()?;
    let ephemeral = Ephemeral::generate()?;
    let node_public = *ephemeral.public();
    let mut hello = encode_hello(LINK_VERSION_2, serial, &node_nonce)?.to_vec();
    hello.extend_from_slice(&node_public);
    let mut stream = TcpStream::connect_timeout(&address, HANDSHAKE_TIMEOUT)?;
    stream.set_nodelay(true)?;
    mark_urgent(&stream);
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    stream.write_all(&hello)?;
    let mut answer = [0; ANSWER_V2_LEN];
    read_exact_by(&mut stream, &mut answer, Instant::now() + HANDSHAKE_TIMEOUT)?;
    let (service_nonce, service_public) = answer.split_at(NONCE_LEN);
    let service_nonce: [u8; NONCE_LEN] =
        service_nonce.try_into().map_err(|_| NetError::BadRecord)?;
    let service_public: [u8; PUBLIC_LEN] =
        service_public.try_into().map_err(|_| NetError::BadRecord)?;
    let shared = ephemeral.agree(&service_public)?;
    let keys = SessionKeys::derive_v2(
        key,
        &node_nonce,
        &service_nonce,
        &shared,
        &node_public,
        &service_public,
    );
    drop(shared);
    stream.set_read_timeout(Some(READ_TIMEOUT))?;
    let reader = RecordRead::new(stream.try_clone()?, keys.service_to_node());
    let writer = RecordWrite::new(stream.try_clone()?, keys.node_to_service());
    let (reader, writer) = link::from_streams(reader, writer);
    Ok((reader, writer, stream))
}

impl Incoming {
    /// A connection whose hello was read and whose key was found.
    #[must_use]
    pub fn new(stream: TcpStream, hello: NodeHello, key: NodeKey, peer: SocketAddr) -> Self {
        Self {
            stream,
            hello,
            key,
            peer,
            proven: None,
            slot: 0,
            input: None,
        }
    }

    /// The key slot this service answers a version 3 hello with (§20.2).
    #[must_use]
    pub fn with_slot(mut self, slot: u8) -> Self {
        self.slot = slot;
        self
    }

    /// Its input can come by UDP to this socket.
    #[must_use]
    pub fn with_input(mut self, input: Option<Arc<InputSocket>>) -> Self {
        self.input = input;
        self
    }

    /// Runs `proven` once the node's first record opens (it has proved it
    /// holds the key).
    #[must_use]
    pub fn when_proven(mut self, proven: OnProven) -> Self {
        self.proven = Some(proven);
        self
    }

    /// [`when_proven`](Self::when_proven), after what runs then already.
    fn when_proven_too(mut self, also: OnProven) -> Self {
        let before = self.proven.take();
        self.when_proven(Box::new(move || {
            if let Some(before) = before {
                before();
            }
            also();
        }))
    }

    /// The node's serial, from its hello.
    #[must_use]
    pub fn serial(&self) -> &str {
        &self.hello.serial
    }

    /// The link version of its hello.
    #[must_use]
    pub fn link_version(&self) -> u8 {
        self.hello.version
    }

    /// Where it connected from.
    #[must_use]
    pub fn peer(&self) -> SocketAddr {
        self.peer
    }

    /// Lets the node in: sends the service's nonce (and, for link version
    /// 2, its ephemeral public key) and gives the tunnel's reader and
    /// writer, as `link::open` does for USB. Run `link::fence` next, as for
    /// USB.
    ///
    /// # Errors
    /// An I/O error, no random numbers, or [`NetError::WeakKey`] (nothing
    /// is sent then).
    pub fn accept(self) -> Result<(LinkReader, LinkWriter), NetError> {
        let service_nonce: [u8; NONCE_LEN] = random()?;
        let mut answer = service_nonce.to_vec();
        let keys = match (self.hello.version, self.hello.public) {
            (LINK_VERSION_1, _) => {
                SessionKeys::derive(&self.key, &self.hello.nonce, &service_nonce)
            }
            // A version 2 hello whose public key wasn't read: never keys
            // without the exchange.
            (version, None) => return Err(NetError::BadVersion(version)),
            (LINK_VERSION_3, Some(node_public)) => {
                let ephemeral = Ephemeral::generate()?;
                let service_public = *ephemeral.public();
                let shared = ephemeral.agree(&node_public)?;
                answer.extend_from_slice(&service_public);
                answer.push(self.slot);
                SessionKeys::derive_v3(
                    &self.key,
                    &self.hello.nonce,
                    &service_nonce,
                    &shared,
                    &node_public,
                    &service_public,
                    self.slot,
                )
            }
            (_, Some(node_public)) => {
                let ephemeral = Ephemeral::generate()?;
                let service_public = *ephemeral.public();
                let shared = ephemeral.agree(&node_public)?;
                answer.extend_from_slice(&service_public);
                SessionKeys::derive_v2(
                    &self.key,
                    &self.hello.nonce,
                    &service_nonce,
                    &shared,
                    &node_public,
                    &service_public,
                )
            }
        };
        let mut stream = self.stream;
        stream.set_nodelay(true)?;
        mark_urgent(&stream);
        stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
        stream.write_all(&answer)?;
        stream.set_read_timeout(Some(READ_TIMEOUT))?;
        let mut reader = RecordRead::new(stream.try_clone()?, keys.node_to_service());
        if let Some(proven) = self.proven {
            reader = reader.on_first_record(proven);
        }
        let writer = RecordWrite::new(stream, keys.service_to_node());
        // Computers (§19) speak version 2, so only nodes get here.
        if self.hello.version == LINK_VERSION_3 {
            let input = InputKeys::derive(&keys);
            let merged = Merged::new(reader, input, self.peer.ip(), self.input.as_deref())?;
            return Ok(link::from_merged(merged, writer));
        }
        Ok(link::from_streams(reader, writer))
    }
}

impl fmt::Debug for Incoming {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Incoming")
            .field("serial", &self.hello.serial)
            .field("version", &self.hello.version)
            .field("peer", &self.peer)
            .finish_non_exhaustive()
    }
}

/// Connections in their handshake: how many, and from each address.
#[derive(Debug, Default)]
struct Greeting {
    total: usize,
    by_address: HashMap<IpAddr, usize>,
}

impl Greeting {
    /// A connection from `from` starts its handshake. False: too many (all
    /// told, or from that address); it's to be closed.
    fn start(&mut self, from: IpAddr) -> bool {
        let mine = self.by_address.get(&from).copied().unwrap_or(0);
        if self.total >= MAX_HANDSHAKES || mine >= MAX_HANDSHAKES_PER_ADDRESS {
            return false;
        }
        self.total += 1;
        self.by_address.insert(from, mine + 1);
        true
    }

    /// A handshake from `from` ended (handed on, or failed).
    fn end(&mut self, from: IpAddr) {
        self.total = self.total.saturating_sub(1);
        if let Some(count) = self.by_address.get_mut(&from) {
            *count -= 1;
            if *count == 0 {
                self.by_address.remove(&from);
            }
        }
    }
}

fn lock_greeting(greeting: &Mutex<Greeting>) -> std::sync::MutexGuard<'_, Greeting> {
    greeting.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Which refused connections are logged: the first from an address, then
/// at most one a [`REFUSAL_LOG_EVERY`], with how many weren't.
#[derive(Debug, Default)]
pub struct RefusalLog {
    /// When each address was last logged, and its refusals since.
    by_address: HashMap<IpAddr, (Instant, u32)>,
}

impl RefusalLog {
    /// A connection from `from` was refused at `now`. `Some(n)`: log it,
    /// saying `n` more were refused since the last line; `None`: counted.
    pub fn note(&mut self, from: IpAddr, now: Instant) -> Option<u32> {
        if !self.by_address.contains_key(&from) && self.by_address.len() >= REFUSAL_SOURCES {
            self.by_address.retain(|_, (logged, _)| {
                now.saturating_duration_since(*logged) < REFUSAL_LOG_EVERY
            });
        }
        // Too many addresses at once: they share one count.
        let key = if self.by_address.contains_key(&from) || self.by_address.len() < REFUSAL_SOURCES
        {
            from
        } else {
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        };
        match self.by_address.get_mut(&key) {
            Some((logged, quiet)) if now.saturating_duration_since(*logged) < REFUSAL_LOG_EVERY => {
                *quiet += 1;
                None
            }
            Some((logged, quiet)) => {
                let skipped = *quiet;
                *logged = now;
                *quiet = 0;
                Some(skipped)
            }
            None => {
                self.by_address.insert(key, (now, 0));
                Some(0)
            }
        }
    }
}

/// Logs a refused connection from `from` as a warning, at most once a
/// minute per address (anyone on the LAN can make many).
pub fn warn_refused(from: IpAddr, text: &str) {
    static LOG: OnceLock<Mutex<RefusalLog>> = OnceLock::new();
    let noted = LOG
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .note(from, Instant::now());
    match noted {
        Some(0) => warn!("{text}"),
        Some(skipped) => warn!("{text} ({skipped} more refused from {from} in the last minute)"),
        None => debug!("{text}"),
    }
}

/// The key to answer a hello with. A node doesn't say which it has, so with
/// more than one its nonce, new for each connection, decides: it gets to the
/// right one in a few tries, whatever hellos anyone else sends with its serial.
///
/// The one it is known to have goes first (`proven`).
fn pick_key(
    mut all: Vec<LinkKey>,
    nonce: &[u8; NONCE_LEN],
    proven: impl Fn(&LinkKey) -> bool,
) -> Option<LinkKey> {
    if let Some(at) = all.iter().position(proven) {
        return Some(all.swap_remove(at));
    }
    let at = usize::from(nonce[0]) % all.len().max(1);
    (at < all.len()).then(|| all.swap_remove(at))
}

/// The node linked with its current key, so it needs none from before it.
fn settle(keys: &KeyStore, serial: &str) {
    match keys.settle(serial) {
        Ok(true) => log::info!("node {serial}: has its new link key; the earlier one is deleted"),
        Ok(false) => {}
        Err(e) => warn!("node {serial}: can't delete its earlier link key: {e}"),
    }
}

/// One connection: reads the hello (and, for link version 2, the node's
/// public key) and finds the key, applies the downgrade rule, then hands it
/// on; or, if it starts with [`JOIN_MAGIC`] and there's a join handler,
/// hands it to that.
///
/// The downgrade rule: link version 1 is refused from a computer (`RC…`,
/// §19: both sides are this code, which always speaks 2) and from a node
/// that has spoken version 2 with its current key. A node is marked as
/// speaking version 2 once a version 2 connection's first record opens (it
/// has proved it holds the key), so a hello alone can't mark it.
fn greet(
    mut stream: TcpStream,
    peer: SocketAddr,
    keys: &KeyStore,
    handler: &(dyn Fn(Incoming) + Send + Sync),
    join: Option<&JoinHandler>,
) {
    let deadline = Instant::now() + HELLO_TIMEOUT;
    let mut bytes = [0; HELLO_LEN];
    let read = stream
        .set_nonblocking(false)
        .and_then(|()| read_exact_by(&mut stream, &mut bytes[..4], deadline));
    if let Err(e) = read {
        warn_refused(
            peer.ip(),
            &format!("Wi-Fi connection from {peer}: {e}; closed"),
        );
        return;
    }
    if bytes[..4] == JOIN_MAGIC {
        match join {
            Some(join) => join(stream, peer),
            None => warn_refused(
                peer.ip(),
                &format!("Wi-Fi connection from {peer}: a computer asked to join; not taken here"),
            ),
        }
        return;
    }
    let read_public = |stream: &mut TcpStream, mut hello: NodeHello| {
        if hello.version == LINK_VERSION_2 || hello.version == LINK_VERSION_3 {
            let mut public = [0; PUBLIC_LEN];
            read_exact_by(stream, &mut public, deadline)?;
            hello.public = Some(public);
        }
        Ok::<_, NetError>(hello)
    };
    let hello = match read_exact_by(&mut stream, &mut bytes[4..], deadline)
        .map_err(NetError::from)
        .and_then(|()| parse_hello(&bytes))
        .and_then(|hello| read_public(&mut stream, hello))
    {
        Ok(hello) => hello,
        Err(e) => {
            warn_refused(
                peer.ip(),
                &format!("Wi-Fi connection from {peer}: {e}; closed"),
            );
            return;
        }
    };
    let link_key = match keys.link_keys(&hello.serial).map(|mut all| {
        // Only link version 3 says which slot a key is in, and a node
        // with a key in the shared one speaks it.
        all.retain(|key| key.slot != SHARED_SLOT || hello.version == LINK_VERSION_3);
        let picked = pick_key(all, &hello.nonce, |key| {
            keys.is_proven(&hello.serial, &key.key)
        });
        // Known again once the link opens. If it doesn't, the node has lost
        // that key, and the next time any may be tried.
        keys.doubt(&hello.serial);
        picked
    }) {
        Ok(Some(link_key)) => link_key,
        Ok(None) => {
            warn_refused(
                peer.ip(),
                &format!(
                    "Wi-Fi connection from {peer} as node {}: no key for it here; \
                     plug it in by USB once with Wi-Fi nodes on to set it up",
                    hello.serial
                ),
            );
            return;
        }
        Err(e) => {
            warn!(
                "Wi-Fi connection from {peer} as node {}: can't read its key: {e}",
                hello.serial
            );
            return;
        }
    };
    let computer = crate::computers::is_computer_id(&hello.serial);
    if hello.version == LINK_VERSION_1 && computer {
        warn_refused(
            peer.ip(),
            &format!(
                "Wi-Fi connection from {peer} as computer {}: link version 1 refused \
                 (computers speak version 2: update Blueteeth there)",
                hello.serial
            ),
        );
        return;
    }
    let seen = keys.link_version_seen(&hello.serial);
    if seen == LINK_VERSION_3 && hello.version < LINK_VERSION_3 && !computer {
        warn_refused(
            peer.ip(),
            &format!(
                "Wi-Fi connection from {peer} as node {}: link version {} refused, the node has \
                 spoken version 3 (if its firmware was put back to before 0.12.0, plug it in \
                 by USB and set it up again)",
                hello.serial, hello.version
            ),
        );
        return;
    }
    let speaks_v2 = seen >= LINK_VERSION_2;
    if hello.version == LINK_VERSION_1 && speaks_v2 {
        warn_refused(
            peer.ip(),
            &format!(
                "Wi-Fi connection from {peer} as node {}: link version 1 refused, the node has \
                 spoken version 2 (if its firmware was put back to before 0.11.14, plug it in \
                 by USB and set it up again)",
                hello.serial
            ),
        );
        return;
    }
    debug!(
        "Wi-Fi connection from {peer}: node {}, link version {}",
        hello.serial, hello.version
    );
    let (serial, version) = (hello.serial.clone(), hello.version);
    let LinkKey { key, slot, current } = link_key;
    let (known, linked, used) = (keys.clone(), serial.clone(), key.clone());
    let handler = move |incoming: Incoming| {
        let note = Box::new(move || known.note_proven(&linked, &used));
        handler(incoming.when_proven_too(note));
    };
    let mut incoming = Incoming::new(stream, hello, key.clone(), peer).with_slot(slot);
    if !current {
        // The marks below are about the current key.
        handler(incoming);
        return;
    }
    let has_old = !computer && !keys.old_keys(&serial).is_empty();
    if version == LINK_VERSION_3 && !computer && seen < LINK_VERSION_3 {
        let keys = keys.clone();
        incoming = incoming.when_proven(Box::new(move || {
            match keys.mark_speaks_v3(&serial) {
                Ok(()) => log::info!(
                    "node {serial}: speaks link version 3 (key slots); lower versions are \
                     refused from it from now on"
                ),
                Err(e) => warn!("node {serial}: can't note that it speaks link version 3: {e}"),
            }
            settle(&keys, &serial);
        }));
    } else if version == LINK_VERSION_2 && !computer && !speaks_v2 {
        let keys = keys.clone();
        incoming = incoming.when_proven(Box::new(move || {
            match keys.mark_speaks_v2(&serial) {
                Ok(()) => log::info!(
                    "node {serial}: speaks link version 2; version 1 is refused from it from \
                     now on"
                ),
                Err(e) => warn!("node {serial}: can't note that it speaks link version 2: {e}"),
            }
            settle(&keys, &serial);
        }));
    } else if has_old {
        let keys = keys.clone();
        incoming = incoming.when_proven(Box::new(move || settle(&keys, &serial)));
    }
    handler(incoming);
}

impl Listener {
    /// Listens on `address`. Each connection gets a thread that reads its
    /// hello and looks up its key in `keys` (closing it if either fails),
    /// then calls `handler`, which lets it in or drops it.
    ///
    /// # Errors
    /// If the address can't be bound (in use, or not allowed).
    pub fn start(
        address: SocketAddr,
        keys: Arc<KeyStore>,
        handler: Arc<dyn Fn(Incoming) + Send + Sync>,
    ) -> io::Result<Self> {
        Self::start_with_join(address, keys, handler, None)
    }

    /// [`start`](Self::start), with connections that start with
    /// [`JOIN_MAGIC`] given to `join` (if any) on their own thread, counted
    /// with the handshakes until it returns.
    ///
    /// # Errors
    /// If the address can't be bound (in use, or not allowed).
    pub fn start_with_join(
        address: SocketAddr,
        keys: Arc<KeyStore>,
        handler: Arc<dyn Fn(Incoming) + Send + Sync>,
        join: Option<JoinHandler>,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind(address)?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let input = match InputSocket::start(address) {
            Ok(socket) => Some(Arc::new(socket)),
            Err(e) => {
                warn!("can't listen on UDP {address} for the nodes' input: {e}; it comes over TCP");
                None
            }
        };
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = thread::spawn(move || {
            let greeting = Arc::new(Mutex::new(Greeting::default()));
            while !stopping.load(Ordering::Relaxed) {
                let (stream, peer) = match listener.accept() {
                    Ok(accepted) => accepted,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(ACCEPT_POLL);
                        continue;
                    }
                    Err(e) => {
                        warn!("Wi-Fi listener: {e}");
                        thread::sleep(ACCEPT_POLL);
                        continue;
                    }
                };
                if !lock_greeting(&greeting).start(peer.ip()) {
                    warn_refused(
                        peer.ip(),
                        &format!("Wi-Fi connection from {peer}: too many at once; closed"),
                    );
                    continue;
                }
                let (keys, handler, greeting) = (keys.clone(), handler.clone(), greeting.clone());
                let input = input.clone();
                let join = join.clone();
                thread::spawn(move || {
                    // The handshake count drops once the node has proved its key.
                    let counted = Arc::new(AtomicBool::new(true));
                    let release = {
                        let (counted, greeting) = (counted.clone(), greeting.clone());
                        move || {
                            if counted.swap(false, Ordering::Relaxed) {
                                lock_greeting(&greeting).end(peer.ip());
                            }
                        }
                    };
                    // Until it has proved its key: a hello alone, which
                    // anyone can send, keeps its place in the count.
                    let release_when_proven = release.clone();
                    let wrapped = move |incoming: Incoming| {
                        let mut incoming = incoming.with_input(input.clone());
                        let before = incoming.proven.take();
                        let release = release_when_proven.clone();
                        handler(incoming.when_proven(Box::new(move || {
                            release();
                            if let Some(before) = before {
                                before();
                            }
                        })));
                    };
                    greet(stream, peer, &keys, &wrapped, join.as_ref());
                    release();
                });
            }
        });
        Ok(Self {
            address,
            stop,
            thread: Some(thread),
        })
    }

    /// The address it listens on (with the port given when started on 0).
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    fn to_hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The test vectors in protocol/tunnel.md §8.1.
    const KEY: [u8; 32] = {
        let mut key = [0; 32];
        let mut i = 0;
        while i < 32 {
            key[i] = i as u8;
            i += 1;
        }
        key
    };
    const NODE_NONCE: [u8; 16] = [0xA0; 16];
    const SERVICE_NONCE: [u8; 16] = [0xB0; 16];
    const N2S: &str = "867785b9a452a5dd7a65020b6b22806485cdc57108cb8ed6c908c0125fbe576d";
    const S2N: &str = "b7c143e598cf69f895a5f1a10dcab9d5cf0e8080e11bf8fa21d6951157c25111";
    /// A PING frame (cookie 0x12345678, seq 0, timestamp 0).
    const PLAIN: &str = "524d2000000004000000000078563412435d";
    const RECORD_0: &str =
        "22002682d549afe860438bbaf6ff3620fc3b93e0934865a60bb52e28f95484c5a2c7656f";
    const RECORD_1: &str =
        "2200e9a4c145fec7552ecddcef54266ff6c5a8c1b58f630955adbb57863ec1d330b35851";

    /// Link version 2 (§8.1): the ephemeral secrets are RFC 7748 §6.1's
    /// Alice (node) and Bob (service), so the public keys and the shared
    /// secret are the RFC's.
    const V2_NODE_SECRET: &str = "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a";
    const V2_NODE_PUBLIC: &str = "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a";
    const V2_SERVICE_SECRET: &str =
        "5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb";
    const V2_SERVICE_PUBLIC: &str =
        "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f";
    const V2_SHARED: &str = "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742";
    const V2_N2S: &str = "f419924142c487012df1008c8a230f65900426877a87a30acba8964d2f6772fb";
    const V2_S2N: &str = "196f2b6414c7f12efdebcaf21800a2052cf8c51e6f7e4e9b50ec78b5de755444";
    const V2_RECORD_N2S: &str =
        "2200dc4b0c39c2cac37493e6514e082d0aa81536c43f9bd5a8b9ef7f159aedadd886be09";
    const V2_RECORD_S2N: &str =
        "2200c12b90c82db925642763b9621c7344b621212eaa38d5dfa6f05962e2bdf97d773221";

    fn bytes32(text: &str) -> [u8; 32] {
        hex(text).try_into().unwrap()
    }

    #[test]
    fn the_vectors_are_in_the_protocol_text() {
        let text = include_str!("../../../protocol/tunnel.md");
        for vector in [
            N2S,
            S2N,
            PLAIN,
            RECORD_0,
            RECORD_1,
            &to_hex(&KEY),
            V2_NODE_SECRET,
            V2_NODE_PUBLIC,
            V2_SERVICE_SECRET,
            V2_SERVICE_PUBLIC,
            V2_SHARED,
            V2_N2S,
            V2_S2N,
            V2_RECORD_N2S,
            V2_RECORD_S2N,
        ] {
            assert!(
                text.contains(vector),
                "{vector} missing from tunnel.md §8.1"
            );
        }
    }

    #[test]
    fn hmac_matches_rfc_4231_case_2() {
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(b"Jefe").unwrap();
        mac.update(b"what do ya want for nothing?");
        assert_eq!(
            to_hex(&mac.finalize().into_bytes()),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn session_keys_match_the_vectors() {
        let keys = SessionKeys::derive(&NodeKey::from_bytes(KEY), &NODE_NONCE, &SERVICE_NONCE);
        assert_eq!(to_hex(keys.node_to_service()), N2S);
        assert_eq!(to_hex(keys.service_to_node()), S2N);
        assert_ne!(keys.node_to_service(), keys.service_to_node());
        let other = SessionKeys::derive(&NodeKey::from_bytes(KEY), &SERVICE_NONCE, &NODE_NONCE);
        assert_ne!(
            other.node_to_service(),
            keys.node_to_service(),
            "order matters"
        );
    }

    #[test]
    fn version_2_keys_match_the_vectors_from_both_sides() {
        let node = Ephemeral::from_secret(bytes32(V2_NODE_SECRET));
        let service = Ephemeral::from_secret(bytes32(V2_SERVICE_SECRET));
        assert_eq!(to_hex(node.public()), V2_NODE_PUBLIC);
        assert_eq!(to_hex(service.public()), V2_SERVICE_PUBLIC);
        let (node_public, service_public) = (*node.public(), *service.public());
        let at_node = node.agree(&service_public).unwrap();
        let at_service = service.agree(&node_public).unwrap();
        assert_eq!(to_hex(&*at_node), V2_SHARED);
        assert_eq!(at_node, at_service);
        let key = NodeKey::from_bytes(KEY);
        let keys = SessionKeys::derive_v2(
            &key,
            &NODE_NONCE,
            &SERVICE_NONCE,
            &at_node,
            &node_public,
            &service_public,
        );
        assert_eq!(to_hex(keys.node_to_service()), V2_N2S);
        assert_eq!(to_hex(keys.service_to_node()), V2_S2N);
        let v1 = SessionKeys::derive(&key, &NODE_NONCE, &SERVICE_NONCE);
        assert_ne!(
            v1.node_to_service(),
            keys.node_to_service(),
            "versions differ"
        );
        assert_eq!(
            to_hex(
                &Sealer::new(keys.node_to_service())
                    .seal(&hex(PLAIN))
                    .unwrap()
            ),
            V2_RECORD_N2S
        );
        assert_eq!(
            to_hex(
                &Sealer::new(keys.service_to_node())
                    .seal(&hex(PLAIN))
                    .unwrap()
            ),
            V2_RECORD_S2N
        );
        // Every input counts.
        let other_shared = SessionKeys::derive_v2(
            &key,
            &NODE_NONCE,
            &SERVICE_NONCE,
            &[1; 32],
            &node_public,
            &service_public,
        );
        assert_ne!(other_shared.node_to_service(), keys.node_to_service());
        let swapped = SessionKeys::derive_v2(
            &key,
            &NODE_NONCE,
            &SERVICE_NONCE,
            &at_node,
            &service_public,
            &node_public,
        );
        assert_ne!(swapped.node_to_service(), keys.node_to_service());
    }

    #[test]
    fn low_order_public_keys_are_refused() {
        // 0, 1 and an order-8 point (https://cr.yp.to/ecdh.html#validate):
        // each gives an all-zero shared secret.
        let mut one = [0; 32];
        one[0] = 1;
        let order_8 = bytes32("e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800");
        for bad in [[0; 32], one, order_8] {
            assert!(matches!(
                Ephemeral::generate().unwrap().agree(&bad),
                Err(NetError::WeakKey)
            ));
        }
        let a = Ephemeral::generate().unwrap();
        let b = Ephemeral::generate().unwrap();
        assert_ne!(a.public(), b.public(), "random");
        assert_eq!(format!("{a:?}"), "Ephemeral(..)");
    }

    #[test]
    fn records_match_the_vectors_and_count_their_nonces() {
        let keys = SessionKeys::derive(&NodeKey::from_bytes(KEY), &NODE_NONCE, &SERVICE_NONCE);
        let mut frames = crate::tunnel::frame::Reader::new();
        frames.push(&hex(PLAIN));
        assert_eq!(
            frames.next_frame().unwrap().kind,
            0x20,
            "the plaintext is a PING frame"
        );
        let mut sealer = Sealer::new(keys.node_to_service());
        let first = sealer.seal(&hex(PLAIN)).unwrap();
        let second = sealer.seal(&hex(PLAIN)).unwrap();
        assert_eq!(to_hex(&first), RECORD_0);
        assert_eq!(to_hex(&second), RECORD_1);
        assert_ne!(first, second, "the counter changes the nonce");

        let mut opener = Opener::new(keys.node_to_service());
        assert_eq!(opener.open(&first[2..]).unwrap(), hex(PLAIN));
        assert_eq!(opener.open(&second[2..]).unwrap(), hex(PLAIN));
    }

    #[test]
    fn records_out_of_order_or_tampered_fail() {
        let key = [7; 32];
        let mut sealer = Sealer::new(&key);
        let first = sealer.seal(b"one").unwrap();
        let second = sealer.seal(b"two").unwrap();
        assert!(matches!(
            Opener::new(&key).open(&second[2..]),
            Err(NetError::BadRecord)
        ));
        for at in 2..first.len() {
            let mut tampered = first.clone();
            tampered[at] ^= 0x01;
            assert!(
                matches!(
                    Opener::new(&key).open(&tampered[2..]),
                    Err(NetError::BadRecord)
                ),
                "byte {at}"
            );
        }
        assert!(
            Opener::new(&[8; 32]).open(&first[2..]).is_err(),
            "wrong key"
        );
        let mut opener = Opener::new(&key);
        assert!(opener.open(&first[2..]).is_ok());
        assert!(opener.open(&second[2..]).is_ok());
    }

    #[test]
    fn record_lengths_are_checked() {
        assert_eq!(record_length([16, 0]).unwrap(), 16);
        assert_eq!(record_length(2078u16.to_le_bytes()).unwrap(), MAX_RECORD);
        assert!(matches!(
            record_length(2079u16.to_le_bytes()),
            Err(NetError::BadLength(2079))
        ));
        assert!(record_length([15, 0]).is_err());
        assert!(record_length([0xFF, 0xFF]).is_err());
        assert!(Sealer::new(&[0; 32]).seal(&[0; MAX_PLAINTEXT]).is_ok());
        assert!(Sealer::new(&[0; 32]).seal(&[0; MAX_PLAINTEXT + 1]).is_err());
    }

    #[test]
    fn record_streams_read_across_splits_and_refuse_oversize() {
        let key = [3; 32];
        let mut sealer = Sealer::new(&key);
        let mut stream = sealer.seal(b"hello ").unwrap();
        stream.extend(sealer.seal(b"world").unwrap());
        // One byte per read: every split point.
        struct Drip(Vec<u8>, usize);
        impl Read for Drip {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                match self.0.get(self.1) {
                    Some(&b) if !buffer.is_empty() => {
                        buffer[0] = b;
                        self.1 += 1;
                        Ok(1)
                    }
                    _ => Ok(0),
                }
            }
        }
        let mut reader = RecordRead::new(Drip(stream.clone(), 0), &key);
        let mut got = Vec::new();
        let mut buffer = [0; 3];
        loop {
            match reader.read(&mut buffer) {
                Ok(n) => got.extend_from_slice(&buffer[..n]),
                Err(e) if e.kind() == ErrorKind::TimedOut => {}
                Err(e) => {
                    assert_eq!(e.kind(), ErrorKind::UnexpectedEof);
                    break;
                }
            }
        }
        assert_eq!(got, b"hello world");

        let mut oversize = 2079u16.to_le_bytes().to_vec();
        oversize.extend([0; 64]);
        let mut reader = RecordRead::new(&oversize[..], &key);
        assert_eq!(
            reader.read(&mut buffer).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(
            reader.read(&mut buffer).unwrap_err().kind(),
            ErrorKind::NotConnected,
            "a broken link stays broken"
        );

        let mut tampered = stream;
        tampered[5] ^= 0x80;
        let mut reader = RecordRead::new(&tampered[..], &key);
        assert_eq!(
            reader.read(&mut buffer).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }

    #[test]
    fn writes_are_sealed_on_flush_in_frame_sized_records() {
        let key = [5; 32];
        let mut writer = RecordWrite::new(Vec::new(), &key);
        writer.write_all(&[1; MAX_PLAINTEXT + 10]).unwrap();
        assert!(writer.inner.is_empty(), "held until flush");
        writer.flush().unwrap();
        let out = writer.inner.clone();
        let first = record_length([out[0], out[1]]).unwrap();
        assert_eq!(first, MAX_RECORD);
        let rest = &out[2 + first..];
        assert_eq!(record_length([rest[0], rest[1]]).unwrap(), 10 + TAG_LEN);
        let mut reader = RecordRead::new(&out[..], &key);
        let mut all = Vec::new();
        let mut buffer = [0; 512];
        while let Ok(n) = reader.read(&mut buffer) {
            all.extend_from_slice(&buffer[..n]);
        }
        assert_eq!(all, vec![1; MAX_PLAINTEXT + 10]);
    }

    #[test]
    fn hellos_are_parsed_and_checked() {
        let nonce = [9; 16];
        let bytes = encode_hello(LINK_VERSION_1, "E6614C311B7A8B2C", &nonce).unwrap();
        assert_eq!(&bytes[..5], b"RMBA\x01");
        let hello = parse_hello(&bytes).unwrap();
        assert_eq!(hello.serial, "E6614C311B7A8B2C");
        assert_eq!(hello.nonce, nonce);
        assert_eq!(hello.version, 1);
        assert_eq!(hello.public, None);
        let v2 = encode_hello(LINK_VERSION_2, "E6614C311B7A8B2C", &nonce).unwrap();
        assert_eq!(&v2[..5], b"RMBA\x02");
        assert_eq!(parse_hello(&v2).unwrap().version, 2);
        assert_eq!(
            parse_hello(&encode_hello(LINK_VERSION_3, "E6614C311B7A8B2C", &nonce).unwrap())
                .unwrap()
                .version,
            3
        );
        assert!(encode_hello(4, "E6614C311B7A8B2C", &nonce).is_err());
        assert!(!format!("{hello:?}").contains("09"), "no nonce in Debug");

        let mut bad = bytes;
        bad[0] = b'X';
        assert!(matches!(parse_hello(&bad), Err(NetError::BadMagic)));
        let mut bad = bytes;
        bad[4] = 4;
        assert!(matches!(parse_hello(&bad), Err(NetError::BadVersion(4))));
        let mut bad = bytes;
        bad[7] = b'/';
        assert!(matches!(parse_hello(&bad), Err(NetError::BadSerial)));
        assert!(encode_hello(LINK_VERSION_2, "SHORT", &nonce).is_err());
    }

    #[test]
    fn secrets_stay_out_of_debug() {
        let key = NodeKey::from_bytes([0xAB; 32]);
        assert_eq!(format!("{key:?}"), "NodeKey(..)");
        let keys = SessionKeys::derive(&key, &[0; 16], &[0; 16]);
        assert_eq!(format!("{keys:?}"), "SessionKeys(..)");
    }

    #[test]
    fn a_node_reaches_each_key_it_may_have_within_a_few_tries() {
        let key = |n: u8| LinkKey {
            key: NodeKey::from_bytes([n; 32]),
            slot: n,
            current: n == 0,
        };
        assert_eq!(pick_key(Vec::new(), &[7; NONCE_LEN], |_| false), None);
        assert_eq!(
            pick_key(vec![key(0)], &[7; NONCE_LEN], |_| false),
            Some(key(0))
        );
        let picked: Vec<u8> = (0..3u8)
            .filter_map(|n| pick_key(vec![key(0), key(1), key(2)], &[n; NONCE_LEN], |_| false))
            .map(|k| k.slot)
            .collect();
        assert_eq!(picked, [0, 1, 2]);
        // The one it's known to have, whatever the nonce.
        let known = |n: u8| pick_key(vec![key(0), key(1)], &[n; NONCE_LEN], |k| k.slot == 1);
        assert!((0..=255).all(|n| known(n) == Some(key(1))));
    }

    #[test]
    fn handshakes_are_limited_per_address_and_in_all() {
        let mut greeting = Greeting::default();
        let a = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10));
        assert!(greeting.start(a));
        assert!(greeting.start(a));
        assert!(!greeting.start(a), "a third from one address");
        greeting.end(a);
        assert!(greeting.start(a), "room again once one ends");
        // Others aren't kept out by one address's handshakes...
        let mut started = 2;
        for i in 0..=u8::MAX {
            let other = IpAddr::V4(Ipv4Addr::new(10, 0, 0, i));
            if greeting.start(other) {
                started += 1;
            }
        }
        // ...until all of them are in use.
        assert_eq!(started, MAX_HANDSHAKES);
        assert!(!greeting.start(IpAddr::V4(Ipv4Addr::new(10, 0, 1, 1))));
        greeting.end(a);
        greeting.end(a);
        assert_eq!(greeting.total, MAX_HANDSHAKES - 2);
        assert!(!greeting.by_address.contains_key(&a));
    }

    #[test]
    fn refusals_are_logged_once_a_minute_per_address() {
        let mut log = RefusalLog::default();
        let now = Instant::now();
        let a = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10));
        let b = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 11));
        assert_eq!(log.note(a, now), Some(0));
        assert_eq!(log.note(a, now + Duration::from_secs(1)), None);
        assert_eq!(log.note(a, now + Duration::from_secs(2)), None);
        assert_eq!(
            log.note(b, now + Duration::from_secs(2)),
            Some(0),
            "another address"
        );
        assert_eq!(
            log.note(a, now + REFUSAL_LOG_EVERY),
            Some(2),
            "with the count"
        );
        assert_eq!(log.note(a, now + REFUSAL_LOG_EVERY), None);
        // Many addresses at once share one count.
        for i in 0..=u8::MAX {
            let _ = log.note(IpAddr::V4(Ipv4Addr::new(10, 0, 0, i)), now);
        }
        assert!(log.by_address.len() <= REFUSAL_SOURCES + 1);
    }

    #[test]
    fn the_lan_address_is_never_loopback() {
        if let Some(ip) = lan_ipv4() {
            assert!(!ip.is_loopback());
        }
    }

    /// Link version 3 session keys against protocol/slot-vectors.txt (the
    /// firmware tests read the same file).
    #[test]
    fn version_3_keys_match_the_slot_vectors() {
        let mut seen = 0;
        for line in include_str!("../../../protocol/slot-vectors.txt").lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if let ["v3keys", key, node_nonce, service_nonce, shared, node_public, service_public, slot, n2s, s2n] =
                fields.as_slice()
            {
                let slot: u8 = slot.parse().unwrap();
                let keys = SessionKeys::derive_v3(
                    &NodeKey::from_bytes(bytes32(key)),
                    &hex(node_nonce).try_into().unwrap(),
                    &hex(service_nonce).try_into().unwrap(),
                    &bytes32(shared),
                    &bytes32(node_public),
                    &bytes32(service_public),
                    slot,
                );
                assert_eq!(to_hex(keys.node_to_service()), *n2s, "{line}");
                assert_eq!(to_hex(keys.service_to_node()), *s2n, "{line}");
                let other = SessionKeys::derive_v3(
                    &NodeKey::from_bytes(bytes32(key)),
                    &hex(node_nonce).try_into().unwrap(),
                    &hex(service_nonce).try_into().unwrap(),
                    &bytes32(shared),
                    &bytes32(node_public),
                    &bytes32(service_public),
                    slot ^ 1,
                );
                assert_ne!(other.node_to_service(), keys.node_to_service());
                seen += 1;
            }
        }
        assert_eq!(seen, 2);
    }
}
