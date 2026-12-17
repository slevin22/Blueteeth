//! Joining one Blueteeth computer to another (`PEER_JOIN`,
//! protocol/tunnel.md §19.1).
//!
//! The computer to be joined shows a **join code**: 20 Crockford base32
//! characters (100 random bits), valid for 10 minutes and one use
//! ([`JoinDesk`]). The main computer connects to its node listener and
//! sends [`JOIN_MAGIC`] instead of a node's hello. Each side sends a nonce
//! and an ephemeral X25519 public key; both prove they know the code with
//! HMAC-SHA256 over the nonces and public keys, main first; then main sends
//! its id, a fresh 32-byte link key and its name sealed under a key made
//! from the code, the nonces, the X25519 shared secret and the public keys,
//! and the joined computer answers with its own id and name, sealed the
//! other way. A code that leaks later, with a recording of the join, then
//! doesn't give the link key away. From then on main connects as a node
//! does (§8, link version 2) with that key.
//!
//! Three wrong codes from one address lock joining for that address for 10
//! minutes; twenty from all addresses lock it for everyone and void the
//! code. Codes
//! and keys are never logged; [`JoinCode`] doesn't show itself in `Debug`
//! and is overwritten when dropped.

// =============================================================================
// Imports
// =============================================================================

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use thiserror::Error;

use zeroize::Zeroizing;

use crate::tunnel::net::{
    self, Ephemeral, NetError, NodeKey, Opener, Sealer, HANDSHAKE_TIMEOUT, JOIN_MAGIC,
    JOIN_TIMEOUT, KEY_LEN, NONCE_LEN, PUBLIC_LEN,
};

// =============================================================================
// Constants
// =============================================================================

/// The join exchange's version: 2 adds the X25519 step. Version 1 is
/// refused (both sides are this code).
pub const JOIN_VERSION: u8 = 2;
/// Characters in a join code (100 bits).
pub const CODE_LEN: usize = 20;
/// How long a join code can be used.
pub const CODE_LIFETIME: Duration = Duration::from_secs(10 * 60);
/// Wrong codes from one address before joining is locked for it.
pub const MAX_WRONG: u32 = 3;
/// Wrong codes from all addresses, while a code is open, before joining is
/// locked for everyone and the code voided.
pub const MAX_WRONG_ALL: u32 = 20;
/// How long joining stays locked after too many wrong codes.
pub const LOCKOUT: Duration = Duration::from_secs(10 * 60);
/// Addresses whose wrong codes are kept track of (more count only towards
/// [`MAX_WRONG_ALL`]).
const MAX_SOURCES: usize = 256;
/// The longest computer name sent, in bytes (cut at a character).
pub const MAX_NAME: usize = 64;
/// A computer's id: `RC` and 14 hex digits, the "serial" main uses as a node.
pub const ID_LEN: usize = 16;

/// Crockford's base32: no I, L, O or U.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Status bytes of the joined computer's answers.
pub mod status {
    /// Go on (step 2), or the code was right (step 4), or stored (step 6).
    pub const OK: u8 = 0;
    /// No join code is open (step 2), or the code was wrong (step 4).
    pub const NO_CODE_OR_WRONG: u8 = 1;
    /// Joining is locked after too many wrong codes.
    pub const LOCKED: u8 = 2;
}

// The join exchange's labels (protocol/tunnel.md §19), kept byte-for-byte
// from the project's old name (docs/rename.md): they are protocol, not
// branding, and computers on an older version make the same keys.
const LABEL_MAIN_PROOF: &[u8] = b"roamba join v2 main";
const LABEL_JOINED_PROOF: &[u8] = b"roamba join v2 joined";
const LABEL_SEAL_M2J: &[u8] = b"roamba join v2 m2j";
const LABEL_SEAL_J2M: &[u8] = b"roamba join v2 j2m";

// =============================================================================
// Types
// =============================================================================

/// A join code, in its canonical form (20 characters, no dashes). Not shown
/// in `Debug`; overwritten when dropped.
#[derive(Clone, PartialEq, Eq)]
pub struct JoinCode([u8; CODE_LEN]);

/// Why joining failed.
#[derive(Debug, Error)]
pub enum JoinError {
    /// The connection failed or timed out.
    #[error("couldn't reach that computer: {0}")]
    Io(#[from] io::Error),
    /// The other side isn't a Blueteeth computer that takes joins.
    #[error("that isn't a Blueteeth computer that can be joined (is Blueteeth running there?)")]
    NotBlueteeth,
    /// No join code is open there (none made, used, or expired).
    #[error("that computer has no join code open: make a new one there")]
    NoCode,
    /// The code was wrong.
    #[error("the join code is wrong")]
    WrongCode,
    /// Joining is locked there after too many wrong codes.
    #[error("joining is locked on that computer for a while after too many wrong codes")]
    Locked,
    /// The other side's proof or sealed answer was wrong: it doesn't know
    /// the code.
    #[error("that computer couldn't prove it knows the code")]
    BadProof,
    /// A malformed message.
    #[error("a join message wasn't valid")]
    Malformed,
    /// No random numbers, or a record that couldn't be sealed.
    #[error(transparent)]
    Net(#[from] NetError),
}

/// What the two sides sent in steps 1 and 2: both nonces and both
/// ephemeral public keys. The proofs cover all of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hellos {
    /// Main's nonce (step 1).
    pub main_nonce: [u8; NONCE_LEN],
    /// The joined computer's nonce (step 2).
    pub joined_nonce: [u8; NONCE_LEN],
    /// Main's ephemeral public key (step 1).
    pub main_public: [u8; PUBLIC_LEN],
    /// The joined computer's ephemeral public key (step 2).
    pub joined_public: [u8; PUBLIC_LEN],
}

/// What main sends in step 5: its id, the link key and its name.
#[derive(Clone, PartialEq, Eq)]
pub struct Offer {
    /// Main's id (`RC` + 14 hex).
    pub id: String,
    /// The link key main will connect with.
    pub key: NodeKey,
    /// Main's name.
    pub name: String,
    /// The port main's node listener is on, where the joined computer links
    /// back to it (clusters); `None` from a main before clusters.
    pub port: Option<u16>,
}

/// What the joined computer answers in step 6.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accepted {
    /// The joined computer's id.
    pub id: String,
    /// Its name.
    pub name: String,
}

/// The joined computer's side: the open code, wrong tries and the locks.
#[derive(Debug, Default)]
pub struct JoinDesk {
    open: Option<(JoinCode, Instant)>,
    /// Wrong codes from all addresses since the code was opened.
    wrong: u32,
    /// Locked for everyone until then.
    locked_until: Option<Instant>,
    /// Wrong codes, and the lock, per address.
    sources: HashMap<IpAddr, Source>,
}

/// One address's wrong codes and lock.
#[derive(Debug, Default)]
struct Source {
    wrong: u32,
    locked_until: Option<Instant>,
}

/// What the desk says about a proof.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Right: the code is used up and given back to make the sealing keys.
    Right(JoinCode),
    /// Wrong (counted).
    Wrong,
    /// No code is open.
    NoCode,
    /// Locked.
    Locked,
}

// =============================================================================
// Helpers
// =============================================================================

fn random<const N: usize>() -> Result<[u8; N], NetError> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|e| NetError::Random(e.to_string()))?;
    Ok(bytes)
}

/// HMAC-SHA256(code, label ‖ main nonce ‖ joined nonce ‖ the X25519 shared
/// secret, if given ‖ main public key ‖ joined public key).
fn mac(code: &JoinCode, label: &[u8], hellos: &Hellos, shared: Option<&[u8; 32]>) -> Hmac<Sha256> {
    // HMAC pads a short key with zeros to the block size, so the code
    // padded to 64 bytes is the same key, and taking it can't fail.
    let mut key = Zeroizing::new([0u8; 64]);
    key[..CODE_LEN].copy_from_slice(&code.0);
    let mut mac = <Hmac<Sha256> as KeyInit>::new(&(*key).into());
    mac.update(label);
    mac.update(&hellos.main_nonce);
    mac.update(&hellos.joined_nonce);
    if let Some(shared) = shared {
        mac.update(shared);
    }
    mac.update(&hellos.main_public);
    mac.update(&hellos.joined_public);
    mac
}

fn derive(code: &JoinCode, label: &[u8], hellos: &Hellos, shared: Option<&[u8; 32]>) -> [u8; 32] {
    mac(code, label, hellos, shared)
        .finalize()
        .into_bytes()
        .into()
}

/// Whether `proof` is right, compared in constant time.
fn verify(code: &JoinCode, label: &[u8], hellos: &Hellos, proof: &[u8]) -> bool {
    mac(code, label, hellos, None).verify_slice(proof).is_ok()
}

/// A name as sent: control characters out, at most [`MAX_NAME`] bytes.
#[must_use]
pub fn clean_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars().filter(|c| !c.is_control()) {
        if out.len() + c.len_utf8() > MAX_NAME {
            break;
        }
        out.push(c);
    }
    out
}

/// Whether `id` is a computer's id: `RC` and 14 hex digits in capitals.
#[must_use]
pub fn is_computer_id(id: &str) -> bool {
    id.len() == ID_LEN
        && id.starts_with("RC")
        && id[2..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
}

/// A new random computer id.
///
/// # Errors
/// No random numbers.
pub fn new_computer_id() -> Result<String, NetError> {
    let bytes: [u8; 7] = random()?;
    Ok(format!(
        "RC{}",
        bytes.iter().map(|b| format!("{b:02X}")).collect::<String>()
    ))
}

fn id_and_name(bytes: &[u8]) -> Result<(String, String, usize), JoinError> {
    let id = bytes.get(..ID_LEN).ok_or(JoinError::Malformed)?;
    let id = std::str::from_utf8(id).map_err(|_| JoinError::Malformed)?;
    if !is_computer_id(id) {
        return Err(JoinError::Malformed);
    }
    let length = usize::from(*bytes.get(ID_LEN).ok_or(JoinError::Malformed)?);
    let name = bytes
        .get(ID_LEN + 1..ID_LEN + 1 + length)
        .ok_or(JoinError::Malformed)?;
    if length > MAX_NAME {
        return Err(JoinError::Malformed);
    }
    let name = std::str::from_utf8(name).map_err(|_| JoinError::Malformed)?;
    Ok((id.to_owned(), clean_name(name), ID_LEN + 1 + length))
}

fn push_id_and_name(out: &mut Vec<u8>, id: &str, name: &str) -> Result<(), JoinError> {
    if !is_computer_id(id) {
        return Err(JoinError::Malformed);
    }
    let name = clean_name(name);
    out.extend_from_slice(id.as_bytes());
    out.push(u8::try_from(name.len()).map_err(|_| JoinError::Malformed)?);
    out.extend_from_slice(name.as_bytes());
    Ok(())
}

/// Reads one record (§8 layout) by `deadline` and opens it.
fn read_record(
    stream: &mut TcpStream,
    opener: &mut Opener,
    deadline: Instant,
) -> Result<Vec<u8>, JoinError> {
    let mut length = [0; 2];
    net::read_exact_until(stream, &mut length, deadline)?;
    let length = net::record_length(length).map_err(|_| JoinError::Malformed)?;
    let mut sealed = vec![0; length];
    net::read_exact_until(stream, &mut sealed, deadline)?;
    opener.open(&sealed).map_err(|_| JoinError::BadProof)
}

// =============================================================================
// Public API: the code
// =============================================================================

impl JoinCode {
    /// A new random code.
    ///
    /// # Errors
    /// No random numbers.
    pub fn generate() -> Result<Self, NetError> {
        // 256 is a multiple of 32, so the low five bits are uniform.
        let mut bytes: [u8; CODE_LEN] = random()?;
        for b in &mut bytes {
            *b = ALPHABET[usize::from(*b & 31)];
        }
        Ok(Self(bytes))
    }

    /// A code as typed: dashes and spaces ignored, any case, `O` read as
    /// `0` and `I`/`L` as `1` (Crockford). `None` if it isn't 20 of them.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut bytes = [0; CODE_LEN];
        let mut count = 0;
        for c in text.chars().filter(|c| !matches!(c, '-' | ' ')) {
            let c = match c.to_ascii_uppercase() {
                'O' => '0',
                'I' | 'L' => '1',
                c => c,
            };
            let byte = u8::try_from(c).ok().filter(|b| ALPHABET.contains(b))?;
            *bytes.get_mut(count)? = byte;
            count += 1;
        }
        (count == CODE_LEN).then_some(Self(bytes))
    }

    /// The code as shown, in five groups of four: `KQ7M-2XPA-9RTV-HC4D-W8NB`.
    #[must_use]
    pub fn grouped(&self) -> String {
        self.0
            .chunks(4)
            .map(|c| c.iter().map(|&b| char::from(b)).collect::<String>())
            .collect::<Vec<_>>()
            .join("-")
    }

    /// The code from its canonical text (for tests and vectors).
    #[must_use]
    pub fn from_canonical(text: &[u8; CODE_LEN]) -> Option<Self> {
        text.iter()
            .all(|b| ALPHABET.contains(b))
            .then_some(Self(*text))
    }
}

impl fmt::Debug for JoinCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JoinCode(..)")
    }
}

impl Drop for JoinCode {
    fn drop(&mut self) {
        self.0.fill(0);
        std::hint::black_box(&mut self.0);
    }
}

impl fmt::Debug for Offer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Offer")
            .field("id", &self.id)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// The two proofs of one exchange, main's and the joined computer's:
/// HMAC-SHA256(code, label ‖ Nm ‖ Nj ‖ Em ‖ Ej) (exposed for the vectors).
#[must_use]
pub fn proofs(code: &JoinCode, hellos: &Hellos) -> [[u8; 32]; 2] {
    [
        derive(code, LABEL_MAIN_PROOF, hellos, None),
        derive(code, LABEL_JOINED_PROOF, hellos, None),
    ]
}

/// The two sealing keys of one exchange, K_m2j and K_j2m:
/// HMAC-SHA256(code, label ‖ Nm ‖ Nj ‖ X25519 shared secret ‖ Em ‖ Ej)
/// (exposed for the vectors).
#[must_use]
pub fn seal_keys(code: &JoinCode, hellos: &Hellos, shared: &[u8; 32]) -> [Zeroizing<[u8; 32]>; 2] {
    [
        Zeroizing::new(derive(code, LABEL_SEAL_M2J, hellos, Some(shared))),
        Zeroizing::new(derive(code, LABEL_SEAL_J2M, hellos, Some(shared))),
    ]
}

/// Step 5's record: main's id, the link key and its name, sealed with the
/// m2j key (record counter 0).
///
/// # Errors
/// A bad id, or the record can't be sealed.
pub fn seal_offer(seal_m2j: &[u8; KEY_LEN], offer: &Offer) -> Result<Vec<u8>, JoinError> {
    let mut plain = Vec::with_capacity(ID_LEN + KEY_LEN + 1 + MAX_NAME);
    plain.extend_from_slice(offer.id.as_bytes());
    plain.extend_from_slice(offer.key.as_bytes());
    let name = clean_name(&offer.name);
    plain.push(u8::try_from(name.len()).map_err(|_| JoinError::Malformed)?);
    plain.extend_from_slice(name.as_bytes());
    if let Some(port) = offer.port {
        plain.extend_from_slice(&port.to_le_bytes());
    }
    if !is_computer_id(&offer.id) {
        return Err(JoinError::Malformed);
    }
    let record = Sealer::new(seal_m2j).seal(&plain);
    plain.fill(0);
    Ok(record?)
}

/// Step 5's plaintext read back.
///
/// # Errors
/// [`JoinError::Malformed`].
pub fn parse_offer(plain: &[u8]) -> Result<Offer, JoinError> {
    let id = plain.get(..ID_LEN).ok_or(JoinError::Malformed)?;
    let key: [u8; KEY_LEN] = plain
        .get(ID_LEN..ID_LEN + KEY_LEN)
        .and_then(|k| k.try_into().ok())
        .ok_or(JoinError::Malformed)?;
    let mut rest = id.to_vec();
    rest.extend_from_slice(plain.get(ID_LEN + KEY_LEN..).ok_or(JoinError::Malformed)?);
    let (id, name, used) = id_and_name(&rest)?;
    let port = match rest.get(used..) {
        Some([]) => None,
        Some(&[low, high]) => Some(u16::from_le_bytes([low, high])).filter(|p| *p != 0),
        _ => return Err(JoinError::Malformed),
    };
    Ok(Offer {
        id,
        key: NodeKey::from_bytes(key),
        name,
        port,
    })
}

/// Step 6's record: status, the joined computer's id and name, sealed with
/// the j2m key (record counter 0).
///
/// # Errors
/// A bad id, or the record can't be sealed.
pub fn seal_accepted(seal_j2m: &[u8; KEY_LEN], accepted: &Accepted) -> Result<Vec<u8>, JoinError> {
    let mut plain = vec![status::OK];
    push_id_and_name(&mut plain, &accepted.id, &accepted.name)?;
    Ok(Sealer::new(seal_j2m).seal(&plain)?)
}

/// Step 6's plaintext read back.
///
/// # Errors
/// [`JoinError::Malformed`].
pub fn parse_accepted(plain: &[u8]) -> Result<Accepted, JoinError> {
    if plain.first() != Some(&status::OK) {
        return Err(JoinError::Malformed);
    }
    let (id, name, used) = id_and_name(&plain[1..])?;
    if used + 1 != plain.len() {
        return Err(JoinError::Malformed);
    }
    Ok(Accepted { id, name })
}

// =============================================================================
// Public API: the joined computer's desk
// =============================================================================

impl JoinDesk {
    /// Opens a new code, valid for [`CODE_LIFETIME`] (any open one is
    /// voided). `Err` with the time left while joining is locked.
    ///
    /// # Errors
    /// The time left on the lock, or no random numbers (`Duration::ZERO`).
    pub fn open(&mut self, now: Instant) -> Result<JoinCode, Duration> {
        if let Some(left) = self.locked_for(now) {
            return Err(left);
        }
        let code = JoinCode::generate().map_err(|_| Duration::ZERO)?;
        self.open = Some((code.clone(), now + CODE_LIFETIME));
        self.wrong = 0;
        // An address locked stays locked; other counts start again.
        self.sources
            .retain(|_, s| s.locked_until.is_some_and(|until| until > now));
        Ok(code)
    }

    /// Voids the open code.
    pub fn cancel(&mut self) {
        self.open = None;
    }

    /// How long joining stays locked, if it is.
    #[must_use]
    pub fn locked_for(&self, now: Instant) -> Option<Duration> {
        self.locked_until
            .filter(|until| *until > now)
            .map(|until| until - now)
    }

    /// How long the open code has left, if one is open.
    #[must_use]
    pub fn open_for(&self, now: Instant) -> Option<Duration> {
        self.open
            .as_ref()
            .filter(|(_, until)| *until > now)
            .map(|(_, until)| *until - now)
    }

    /// Whether joining is locked for `from` alone.
    fn source_locked(&self, from: IpAddr, now: Instant) -> bool {
        self.sources
            .get(&from)
            .and_then(|s| s.locked_until)
            .is_some_and(|until| until > now)
    }

    /// Step 2: whether a join from `from` can go on now.
    #[must_use]
    pub fn ready(&self, from: IpAddr, now: Instant) -> u8 {
        if self.locked_for(now).is_some() || self.source_locked(from, now) {
            status::LOCKED
        } else if self.open_for(now).is_some() {
            status::OK
        } else {
            status::NO_CODE_OR_WRONG
        }
    }

    /// Step 3: checks main's proof, from `from`. Right uses the code up.
    /// The [`MAX_WRONG`]th wrong one from an address locks joining for that
    /// address for [`LOCKOUT`] (the code stays open for others); the
    /// [`MAX_WRONG_ALL`]th from all locks it for everyone and voids the code.
    pub fn check(
        &mut self,
        hellos: &Hellos,
        proof: &[u8; 32],
        from: IpAddr,
        now: Instant,
    ) -> Verdict {
        if self.locked_for(now).is_some() || self.source_locked(from, now) {
            return Verdict::Locked;
        }
        if self.open_for(now).is_none() {
            self.open = None;
            return Verdict::NoCode;
        }
        let Some((code, _)) = self.open.as_ref() else {
            return Verdict::NoCode;
        };
        if verify(code, LABEL_MAIN_PROOF, hellos, proof) {
            let code = code.clone();
            self.open = None;
            self.wrong = 0;
            return Verdict::Right(code);
        }
        self.wrong += 1;
        if self.wrong >= MAX_WRONG_ALL {
            self.wrong = 0;
            self.open = None;
            self.locked_until = Some(now + LOCKOUT);
        }
        if !self.sources.contains_key(&from) && self.sources.len() >= MAX_SOURCES {
            self.sources
                .retain(|_, s| s.locked_until.is_some_and(|until| until > now) || s.wrong > 0);
        }
        if self.sources.contains_key(&from) || self.sources.len() < MAX_SOURCES {
            let source = self.sources.entry(from).or_default();
            source.wrong += 1;
            if source.wrong >= MAX_WRONG {
                source.wrong = 0;
                source.locked_until = Some(now + LOCKOUT);
            }
        }
        Verdict::Wrong
    }
}

// =============================================================================
// Public API: the exchange
// =============================================================================

/// Main's side: joins the computer listening at `address` with `code`,
/// giving it `offer` (main's id, the new link key, main's name). Returns
/// the joined computer's id and name.
///
/// # Errors
/// [`JoinError`] says why.
pub fn join(address: SocketAddr, code: &JoinCode, offer: &Offer) -> Result<Accepted, JoinError> {
    let mut stream = TcpStream::connect_timeout(&address, HANDSHAKE_TIMEOUT)?;
    stream.set_nodelay(true)?;
    stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
    let main_nonce: [u8; NONCE_LEN] = random()?;
    let ephemeral = Ephemeral::generate()?;
    let main_public = *ephemeral.public();
    let mut open = JOIN_MAGIC.to_vec();
    open.push(JOIN_VERSION);
    open.extend_from_slice(&main_nonce);
    open.extend_from_slice(&main_public);
    stream.write_all(&open)?;

    let mut answer = [0; 1 + NONCE_LEN + PUBLIC_LEN];
    net::read_exact_soon(&mut stream, &mut answer[..1 + NONCE_LEN]).map_err(|e| {
        match e.kind() {
            io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset => {
                JoinError::NotBlueteeth
            }
            _ => JoinError::Io(e),
        }
    })?;
    match answer[0] {
        status::OK => {}
        status::NO_CODE_OR_WRONG => return Err(JoinError::NoCode),
        status::LOCKED => return Err(JoinError::Locked),
        _ => return Err(JoinError::Malformed),
    }
    net::read_exact_soon(&mut stream, &mut answer[1 + NONCE_LEN..])?;
    let hellos = Hellos {
        main_nonce,
        joined_nonce: answer[1..1 + NONCE_LEN]
            .try_into()
            .map_err(|_| JoinError::Malformed)?,
        main_public,
        joined_public: answer[1 + NONCE_LEN..]
            .try_into()
            .map_err(|_| JoinError::Malformed)?,
    };
    let shared = ephemeral
        .agree(&hellos.joined_public)
        .map_err(|_| JoinError::Malformed)?;
    let [seal_m2j, seal_j2m] = seal_keys(code, &hellos, &shared);
    drop(shared);
    let [main_proof, _] = proofs(code, &hellos);
    stream.write_all(&main_proof)?;

    let mut verdict = [0; 1 + 32];
    net::read_exact_soon(&mut stream, &mut verdict[..1])?;
    match verdict[0] {
        status::OK => {}
        status::NO_CODE_OR_WRONG => return Err(JoinError::WrongCode),
        status::LOCKED => return Err(JoinError::Locked),
        _ => return Err(JoinError::Malformed),
    }
    net::read_exact_soon(&mut stream, &mut verdict[1..])?;
    if !verify(code, LABEL_JOINED_PROOF, &hellos, &verdict[1..]) {
        return Err(JoinError::BadProof);
    }
    // Only now, with the other side proven, does the key go out.
    stream.write_all(&seal_offer(&seal_m2j, offer)?)?;
    let plain = read_record(
        &mut stream,
        &mut Opener::new(&seal_j2m),
        Instant::now() + HANDSHAKE_TIMEOUT,
    )?;
    parse_accepted(&plain)
}

/// The joined computer's side, after the listener has read [`JOIN_MAGIC`]:
/// runs the exchange against `desk`, and on a right code gives main's
/// offer to `accept`, which stores it and returns this computer's id and
/// name. Returns main's id and name.
///
/// # Errors
/// [`JoinError`] says why it stopped.
pub fn serve(
    mut stream: TcpStream,
    desk: &Mutex<JoinDesk>,
    accept: impl FnOnce(&Offer) -> Result<Accepted, JoinError>,
) -> Result<(String, String), JoinError> {
    let lock = || desk.lock().unwrap_or_else(PoisonError::into_inner);
    let from = stream.peer_addr()?.ip();
    stream.set_nodelay(true)?;
    stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
    // One deadline for the whole exchange: someone without the code can't
    // keep the listener busy with a slow step after step.
    let deadline = Instant::now() + JOIN_TIMEOUT;
    let mut version = [0; 1];
    net::read_exact_until(&mut stream, &mut version, deadline)?;
    if version[0] != JOIN_VERSION {
        return Err(JoinError::Malformed); // closed: a main from before version 2
    }
    let mut open = [0; NONCE_LEN + PUBLIC_LEN];
    net::read_exact_until(&mut stream, &mut open, deadline)?;
    let ephemeral = Ephemeral::generate()?;
    let hellos = Hellos {
        main_nonce: open[..NONCE_LEN]
            .try_into()
            .map_err(|_| JoinError::Malformed)?,
        joined_nonce: random()?,
        main_public: open[NONCE_LEN..]
            .try_into()
            .map_err(|_| JoinError::Malformed)?,
        joined_public: *ephemeral.public(),
    };
    let shared = ephemeral
        .agree(&hellos.main_public)
        .map_err(|_| JoinError::Malformed)?;
    let ready = lock().ready(from, Instant::now());
    let mut answer = vec![ready];
    answer.extend_from_slice(&hellos.joined_nonce);
    // Step 2 is 49 bytes; main reads the public key only after status 0.
    if ready == status::OK {
        answer.extend_from_slice(&hellos.joined_public);
    }
    stream.write_all(&answer)?;
    match ready {
        status::OK => {}
        status::LOCKED => return Err(JoinError::Locked),
        _ => return Err(JoinError::NoCode),
    }

    let mut proof = [0; 32];
    net::read_exact_until(&mut stream, &mut proof, deadline)?;
    let verdict = lock().check(&hellos, &proof, from, Instant::now());
    let code = match verdict {
        Verdict::Right(code) => code,
        Verdict::Wrong => {
            stream.write_all(&[status::NO_CODE_OR_WRONG])?;
            return Err(JoinError::WrongCode);
        }
        Verdict::Locked => {
            stream.write_all(&[status::LOCKED])?;
            return Err(JoinError::Locked);
        }
        Verdict::NoCode => {
            stream.write_all(&[status::NO_CODE_OR_WRONG])?;
            return Err(JoinError::NoCode);
        }
    };
    let [_, joined_proof] = proofs(&code, &hellos);
    let [seal_m2j, seal_j2m] = seal_keys(&code, &hellos, &shared);
    drop(shared);
    let mut verdict = vec![status::OK];
    verdict.extend_from_slice(&joined_proof);
    stream.write_all(&verdict)?;

    let mut plain = read_record(&mut stream, &mut Opener::new(&seal_m2j), deadline)?;
    let offer = parse_offer(&plain);
    plain.fill(0);
    let offer = offer?;
    let accepted = accept(&offer)?;
    stream.write_all(&seal_accepted(&seal_j2m, &accepted)?)?;
    let _ = stream.flush();
    Ok((offer.id, offer.name))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::thread;

    fn to_hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The test vectors in protocol/tunnel.md §19.3.
    const CODE: &[u8; 20] = b"KQ7M2XPA9RTVHC4DW8NB";
    const MAIN_NONCE: [u8; 16] = [0xC0; 16];
    const JOINED_NONCE: [u8; 16] = [0xD0; 16];
    const MAIN_ID: &str = "RC0123456789ABCD";
    const JOINED_ID: &str = "RCFEDCBA98765432";
    const LINK_KEY: [u8; 32] = [0x42; 32];
    const MAIN_SECRET: [u8; 32] = [0xC1; 32];
    const JOINED_SECRET: [u8; 32] = [0xD1; 32];

    fn hellos() -> Hellos {
        Hellos {
            main_nonce: MAIN_NONCE,
            joined_nonce: JOINED_NONCE,
            main_public: *Ephemeral::from_secret(MAIN_SECRET).public(),
            joined_public: *Ephemeral::from_secret(JOINED_SECRET).public(),
        }
    }

    /// The code, then main proof, joined proof, K_m2j and K_j2m.
    fn vectors() -> (JoinCode, [[u8; 32]; 4]) {
        let code = JoinCode::from_canonical(CODE).unwrap();
        let hellos = hellos();
        let shared = Ephemeral::from_secret(MAIN_SECRET)
            .agree(&hellos.joined_public)
            .unwrap();
        let [main, joined] = proofs(&code, &hellos);
        let [m2j, j2m] = seal_keys(&code, &hellos, &shared);
        (code, [main, joined, *m2j, *j2m])
    }

    /// The main proof for `code` over the vector hellos.
    fn main_proof(code: &JoinCode) -> [u8; 32] {
        proofs(code, &hellos())[0]
    }

    fn offer() -> Offer {
        Offer {
            id: MAIN_ID.into(),
            key: NodeKey::from_bytes(LINK_KEY),
            name: "Living room".into(),
            port: None,
        }
    }

    #[test]
    fn an_offer_carries_mains_port_when_it_has_one() {
        let (_, [_, _, m2j, _]) = vectors();
        let with_port = Offer {
            port: Some(47130),
            ..offer()
        };
        let record = seal_offer(&m2j, &with_port).unwrap();
        let plain = Opener::new(&m2j).open(&record[2..]).unwrap();
        assert_eq!(&plain[plain.len() - 2..], &47130u16.to_le_bytes());
        assert_eq!(parse_offer(&plain).unwrap(), with_port);
        assert!(
            parse_offer(&[&plain[..], &[0]].concat()).is_err(),
            "3 extra bytes"
        );
    }

    #[test]
    fn the_vectors_are_in_the_protocol_text() {
        let (_, [main, joined, m2j, j2m]) = vectors();
        let offer = seal_offer(&m2j, &offer()).unwrap();
        let accepted = seal_accepted(
            &j2m,
            &Accepted {
                id: JOINED_ID.into(),
                name: "Desk".into(),
            },
        )
        .unwrap();
        let text = include_str!("../../../protocol/tunnel.md");
        let hellos = hellos();
        let shared = Ephemeral::from_secret(JOINED_SECRET)
            .agree(&hellos.main_public)
            .unwrap();
        for vector in [
            to_hex(&hellos.main_public),
            to_hex(&hellos.joined_public),
            to_hex(&*shared),
            to_hex(&main),
            to_hex(&joined),
            to_hex(&m2j),
            to_hex(&j2m),
            to_hex(&offer),
            to_hex(&accepted),
        ] {
            assert!(
                text.contains(&vector),
                "{vector} missing from tunnel.md §19.3"
            );
        }
    }

    #[test]
    fn proofs_and_keys_differ_and_depend_on_everything() {
        let (code, p) = vectors();
        for i in 0..4 {
            for j in i + 1..4 {
                assert_ne!(p[i], p[j]);
            }
        }
        let other = JoinCode::from_canonical(b"KQ7M2XPA9RTVHC4DW8NC").unwrap();
        assert_ne!(main_proof(&other), p[0]);
        let mut swapped = hellos();
        std::mem::swap(&mut swapped.main_nonce, &mut swapped.joined_nonce);
        assert_ne!(proofs(&code, &swapped)[0], p[0], "order matters");
        let mut other_key = hellos();
        other_key.joined_public = *Ephemeral::from_secret([0xD2; 32]).public();
        assert_ne!(
            proofs(&code, &other_key)[0],
            p[0],
            "the public keys are covered"
        );
        assert_ne!(
            *seal_keys(&code, &hellos(), &[7; 32])[0],
            p[2],
            "the shared secret is in the sealing keys"
        );
        assert!(verify(&code, LABEL_MAIN_PROOF, &hellos(), &p[0]));
        let mut bad = p[0];
        bad[31] ^= 1;
        assert!(!verify(&code, LABEL_MAIN_PROOF, &hellos(), &bad));
        assert!(!verify(&code, LABEL_MAIN_PROOF, &hellos(), &p[0][..31]));
    }

    #[test]
    fn codes_are_made_parsed_and_grouped() {
        let code = JoinCode::generate().unwrap();
        let shown = code.grouped();
        assert_eq!(shown.len(), 24);
        assert_eq!(shown.matches('-').count(), 4);
        assert_eq!(JoinCode::parse(&shown), Some(code.clone()));
        assert_eq!(JoinCode::parse(&shown.to_lowercase()), Some(code.clone()));
        assert_ne!(JoinCode::generate().unwrap(), code, "random");
        assert_eq!(format!("{code:?}"), "JoinCode(..)");
        let typed = JoinCode::parse("kq7m 2xpa-9rtv hc4d-w8nb").unwrap();
        assert_eq!(typed.grouped(), "KQ7M-2XPA-9RTV-HC4D-W8NB");
        assert_eq!(
            JoinCode::parse("OIL0000000000000000A").unwrap().grouped(),
            "0110-0000-0000-0000-000A"
        );
        for bad in [
            "",
            "KQ7M",
            "KQ7M-2XPA-9RTV-HC4D-W8NBX",
            "KQ7M-2XPA-9RTV-HC4D-W8NU",
            "KQ7M-2XPA-9RTV-HC4D-W8N!",
        ] {
            assert_eq!(JoinCode::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn offers_and_answers_round_trip_and_refuse_bad_ids() {
        let (_, [_, _, m2j, j2m]) = vectors();
        let record = seal_offer(&m2j, &offer()).unwrap();
        let plain = Opener::new(&m2j).open(&record[2..]).unwrap();
        assert_eq!(parse_offer(&plain).unwrap(), offer());
        assert!(
            Opener::new(&j2m).open(&record[2..]).is_err(),
            "one key per direction"
        );
        let mut bad = offer();
        bad.id = "E6614C311B7A8B2C".into();
        assert!(
            seal_offer(&m2j, &bad).is_err(),
            "a node serial isn't a computer id"
        );
        assert!(parse_offer(&plain[..plain.len() - 1]).is_err());
        let accepted = Accepted {
            id: JOINED_ID.into(),
            name: "Desk\u{7}PC".into(),
        };
        let record = seal_accepted(&j2m, &accepted).unwrap();
        let plain = Opener::new(&j2m).open(&record[2..]).unwrap();
        assert_eq!(
            parse_accepted(&plain).unwrap().name,
            "DeskPC",
            "no control characters"
        );
        assert_eq!(clean_name(&"é".repeat(40)).len(), 64);
        assert!(format!("{:?}", offer()).contains("Living room"));
        assert!(!format!("{:?}", offer()).contains("42"), "no key in Debug");
    }

    #[test]
    fn ids_are_checked() {
        assert!(is_computer_id(MAIN_ID));
        let made = new_computer_id().unwrap();
        assert!(is_computer_id(&made), "{made}");
        for bad in [
            "",
            "RC0123456789abcd",
            "RX0123456789ABCD",
            "RC0123456789ABC",
            "E6614C311B7A8B2C",
        ] {
            assert!(!is_computer_id(bad), "{bad}");
        }
    }

    const HOST_A: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 10));
    const HOST_B: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 11));

    #[test]
    fn the_desk_counts_wrong_codes_locks_and_expires() {
        let start = Instant::now();
        let mut desk = JoinDesk::default();
        assert_eq!(desk.ready(HOST_A, start), status::NO_CODE_OR_WRONG);
        let code = desk.open(start).unwrap();
        assert_eq!(desk.ready(HOST_A, start), status::OK);
        let wrong = [0; 32];
        for _ in 0..2 {
            assert_eq!(desk.check(&hellos(), &wrong, HOST_A, start), Verdict::Wrong);
        }
        assert_eq!(
            desk.ready(HOST_A, start),
            status::OK,
            "two wrong: still open"
        );
        assert_eq!(desk.check(&hellos(), &wrong, HOST_A, start), Verdict::Wrong);
        assert_eq!(desk.ready(HOST_A, start), status::LOCKED);
        let right = main_proof(&code);
        assert_eq!(
            desk.check(&hellos(), &right, HOST_A, start),
            Verdict::Locked,
            "even the right code, from the locked address"
        );
        // Someone else's wrong codes neither lock out nor void the code.
        assert_eq!(desk.ready(HOST_B, start), status::OK);
        assert_eq!(
            desk.check(&hellos(), &right, HOST_B, start),
            Verdict::Right(code.clone())
        );
        let later = start + LOCKOUT + Duration::from_secs(1);
        let _ = desk.open(start).unwrap();
        assert_eq!(
            desk.ready(HOST_A, start),
            status::LOCKED,
            "a new code keeps the lock"
        );
        let code = desk.open(later).unwrap();
        assert_eq!(desk.ready(HOST_A, later), status::OK, "until it ends");

        // Single use, and expiry.
        let right = main_proof(&code);
        assert_eq!(
            desk.check(&hellos(), &right, HOST_A, later),
            Verdict::Right(code.clone())
        );
        assert_eq!(
            desk.check(&hellos(), &right, HOST_A, later),
            Verdict::NoCode
        );
        let code = desk.open(later).unwrap();
        let right = main_proof(&code);
        let expired = later + CODE_LIFETIME + Duration::from_secs(1);
        assert_eq!(desk.ready(HOST_A, expired), status::NO_CODE_OR_WRONG);
        assert_eq!(
            desk.check(&hellos(), &right, HOST_A, expired),
            Verdict::NoCode
        );
    }

    #[test]
    fn many_addresses_lock_joining_for_everyone_and_void_the_code() {
        let now = Instant::now();
        let mut desk = JoinDesk::default();
        let code = desk.open(now).unwrap();
        let wrong = [0; 32];
        for i in 0..MAX_WRONG_ALL {
            let from = IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, u8::try_from(i).unwrap()));
            assert_eq!(desk.ready(from, now), status::OK, "try {i}");
            assert_eq!(desk.check(&hellos(), &wrong, from, now), Verdict::Wrong);
        }
        assert_eq!(desk.ready(HOST_B, now), status::LOCKED);
        let right = main_proof(&code);
        assert_eq!(desk.check(&hellos(), &right, HOST_B, now), Verdict::Locked);
        assert!(desk.open(now).is_err(), "no new code while locked");
        let later = now + LOCKOUT + Duration::from_secs(1);
        assert_eq!(
            desk.ready(HOST_B, later),
            status::NO_CODE_OR_WRONG,
            "the old code was voided"
        );
    }

    /// A listener that serves one join per connection with `desk`.
    type Served = thread::JoinHandle<Vec<Result<(String, String), String>>>;

    fn joined_side(desk: Arc<Mutex<JoinDesk>>) -> (SocketAddr, Served) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let mut results = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut magic = [0; 4];
                stream.read_exact(&mut magic).unwrap();
                assert_eq!(magic, JOIN_MAGIC);
                let desk = desk.clone();
                let result = serve(stream, &desk, |offer| {
                    assert_eq!(offer.key.as_bytes(), &LINK_KEY);
                    Ok(Accepted {
                        id: JOINED_ID.into(),
                        name: "Desk".into(),
                    })
                });
                results.push(result.map_err(|e| e.to_string()));
            }
            results
        });
        (address, handle)
    }

    #[test]
    fn a_join_over_loopback_with_the_right_code_then_single_use() {
        let desk = Arc::new(Mutex::new(JoinDesk::default()));
        let code = desk.lock().unwrap().open(Instant::now()).unwrap();
        let (address, handle) = joined_side(desk.clone());
        let accepted = join(address, &code, &offer()).unwrap();
        assert_eq!(accepted.id, JOINED_ID);
        assert_eq!(accepted.name, "Desk");
        assert!(matches!(
            join(address, &code, &offer()),
            Err(JoinError::NoCode)
        ));
        let results = handle.join().unwrap();
        assert_eq!(
            results[0],
            Ok((MAIN_ID.to_owned(), "Living room".to_owned()))
        );
        assert!(results[1].is_err());
    }

    /// The connection is closed without an answer.
    fn closed_unanswered(mut stream: TcpStream) {
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut byte = [0; 1];
        assert!(
            !matches!(stream.read(&mut byte), Ok(n) if n > 0),
            "answered"
        );
    }

    #[test]
    fn a_version_1_join_and_a_weak_public_key_are_refused() {
        let desk = Arc::new(Mutex::new(JoinDesk::default()));
        desk.lock().unwrap().open(Instant::now()).unwrap();
        let (address, handle) = joined_side(desk.clone());
        // A main from before version 2: RMBJ, 1, its nonce.
        let mut old = JOIN_MAGIC.to_vec();
        old.push(1);
        old.extend_from_slice(&MAIN_NONCE);
        let mut stream = TcpStream::connect(address).unwrap();
        stream.write_all(&old).unwrap();
        closed_unanswered(stream);
        // Version 2 with an all-zero public key (a low-order point).
        let mut weak = JOIN_MAGIC.to_vec();
        weak.push(JOIN_VERSION);
        weak.extend_from_slice(&MAIN_NONCE);
        weak.extend_from_slice(&[0; 32]);
        let mut stream = TcpStream::connect(address).unwrap();
        stream.write_all(&weak).unwrap();
        closed_unanswered(stream);
        let results = handle.join().unwrap();
        assert!(results.iter().all(Result::is_err));
        let desk = desk.lock().unwrap();
        assert!(
            desk.open_for(Instant::now()).is_some(),
            "the code stays open"
        );
        assert_eq!(desk.wrong, 0, "not counted as wrong codes");
    }

    #[test]
    fn a_wrong_code_is_refused_and_counted() {
        let desk = Arc::new(Mutex::new(JoinDesk::default()));
        desk.lock().unwrap().open(Instant::now()).unwrap();
        let (address, handle) = joined_side(desk.clone());
        let wrong = JoinCode::generate().unwrap();
        assert!(matches!(
            join(address, &wrong, &offer()),
            Err(JoinError::WrongCode)
        ));
        assert!(matches!(
            join(address, &wrong, &offer()),
            Err(JoinError::WrongCode)
        ));
        let results = handle.join().unwrap();
        assert!(results.iter().all(Result::is_err));
        assert_eq!(desk.lock().unwrap().wrong, 2);
    }
}
