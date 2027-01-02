//! An Apple TV's remote over the home network: the Companion protocol, which
//! the remote in an iPhone's Control Center uses. Apple doesn't document it;
//! this follows what the pyatv project found out (<https://pyatv.dev>), and
//! hasn't been tried on a real Apple TV. Keys only.
//!
//! - [`Identity`]: this server's key, which the TV remembers when it's paired.
//! - [`Pairing`]: once, with the code the TV shows.
//! - [`open`]: the connection to a paired one.
//!
//! Each message is a frame: its kind, its length, and a value in Apple's own
//! form ([`opack`]). The pairing in it is HomeKit's. An Apple TV is known by
//! its long-term key, which it proves each time; its address and port change.

// =============================================================================
// Imports
// =============================================================================

use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair as _, UnparsedPublicKey, ED25519};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hmac::{Hmac, Mac};
use log::info;
use serde::{Deserialize, Serialize};
use sha2::Sha512;
use x25519_dalek::{PublicKey, StaticSecret};

use super::{lock, pass_on, Link, LinkState, TvError, ANSWER_WITHIN, CONNECT_WITHIN};
use crate::hex;
use crate::private_files;
use crate::quick_switch::Held;
use keys::{button, Does};
use opack::{map, Value};

mod keys;
mod opack;
mod srp;

// =============================================================================
// Constants
// =============================================================================

/// The identity's file in the secrets folder.
const FILE: &str = "apple-tv.json";

/// The longest frame taken. A TV's are far shorter.
const MOST: usize = 256 * 1024;
/// A sealed message is this much longer.
const SEAL: usize = 16;

/// The TV is asked how it is this often: it says nothing by itself, and a
/// connection that broke would go unnoticed.
const ASK_EVERY: Duration = Duration::from_secs(20);
const SILENCE: Duration = Duration::from_secs(50);

/// Kinds of frames.
mod frame {
    pub const SETUP_START: u8 = 3;
    pub const SETUP_NEXT: u8 = 4;
    pub const VERIFY_START: u8 = 5;
    pub const VERIFY_NEXT: u8 = 6;
    pub const SEALED: u8 = 8;
}

/// Kinds of messages (`_t`).
const EVENT: u64 = 1;
const REQUEST: u64 = 2;
const RESPONSE: u64 = 3;

/// The pairing's fields (HomeKit's TLV8).
mod tlv {
    pub const METHOD: u8 = 0;
    pub const IDENTIFIER: u8 = 1;
    pub const SALT: u8 = 2;
    pub const PUBLIC_KEY: u8 = 3;
    pub const PROOF: u8 = 4;
    pub const SEALED: u8 = 5;
    pub const STEP: u8 = 6;
    pub const ERROR: u8 = 7;
    pub const SIGNATURE: u8 = 10;
    pub const NAME: u8 = 17;

    pub const WRONG_CODE: u8 = 2;
}

/// The TV's state (`FetchAttentionState`) while it sleeps.
const ASLEEP: u64 = 1;

// =============================================================================
// Types
// =============================================================================

/// This server to Apple TVs: a name and a key.
#[derive(Clone)]
pub struct Identity {
    id: String,
    /// Of an Ed25519 key. Never logged.
    seed: [u8; 32],
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    id: String,
    key: String,
}

/// A pairing that waits for the code.
pub struct Pairing {
    wire: Wire,
    me: Identity,
    name: String,
    salt: Vec<u8>,
    theirs: Vec<u8>,
}

/// One direction of a sealed connection: its key, and how many messages there
/// were.
struct Sealing {
    cipher: ChaCha20Poly1305,
    count: u64,
}

struct Wire {
    socket: TcpStream,
    /// Out, and in. `None` until both ends know each other.
    sealed: Option<(Sealing, Sealing)>,
    /// The next message's number.
    next: u64,
}

// =============================================================================
// Helpers
// =============================================================================

fn broken(what: &str) -> TvError {
    io::Error::new(ErrorKind::InvalidData, what.to_owned()).into()
}

fn random<const N: usize>() -> Result<[u8; N], TvError> {
    let mut out = [0; N];
    getrandom::fill(&mut out).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(out)
}

/// 32 bytes of key from `secret` (HKDF with SHA-512, RFC 5869).
fn derive(secret: &[u8], salt: &str, info: &str) -> [u8; 32] {
    let mac = |key: &[u8], parts: &[&[u8]]| -> [u8; 64] {
        // A key of any length will do for HMAC.
        let Ok(mut mac) = <Hmac<Sha512> as hmac::KeyInit>::new_from_slice(key) else {
            unreachable!("HMAC takes keys of any length")
        };
        parts.iter().for_each(|part| mac.update(part));
        mac.finalize().into_bytes().into()
    };
    let first = mac(salt.as_bytes(), &[secret]);
    let long = mac(&first, &[info.as_bytes(), &[1]]);
    let mut out = [0; 32];
    out.copy_from_slice(&long[..32]);
    out
}

fn cipher(key: &[u8; 32]) -> ChaCha20Poly1305 {
    ChaCha20Poly1305::new(&Key::from(*key))
}

/// The pairing's messages are sealed with their name as the number.
fn named(name: &[u8; 8]) -> Nonce {
    let mut nonce = [0; 12];
    nonce[4..].copy_from_slice(name);
    Nonce::from(nonce)
}

fn seal_named(key: &[u8; 32], name: &[u8; 8], plain: &[u8]) -> Result<Vec<u8>, TvError> {
    let sealed = cipher(key).encrypt(&named(name), plain);
    sealed.map_err(|_| broken("it can't be encrypted"))
}

fn open_named(key: &[u8; 32], name: &[u8; 8], sealed: &[u8]) -> Result<Vec<u8>, TvError> {
    let plain = cipher(key).decrypt(&named(name), sealed);
    plain.map_err(|_| broken("its answer can't be read"))
}

/// A pairing's fields; one that is longer than 255 bytes is there in parts.
fn write_fields(fields: &[(u8, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (tag, value) in fields {
        for part in value.chunks(255) {
            out.extend([*tag, u8::try_from(part.len()).unwrap_or(255)]);
            out.extend_from_slice(part);
        }
    }
    out
}

struct Fields(Vec<(u8, Vec<u8>)>);

impl Fields {
    fn read(mut bytes: &[u8]) -> Option<Self> {
        let mut all: Vec<(u8, Vec<u8>)> = Vec::new();
        while let Some((&[tag, length], rest)) = bytes.split_first_chunk() {
            let (value, rest) = rest.split_at_checked(length.into())?;
            match all.iter_mut().find(|(t, _)| *t == tag) {
                Some((_, before)) => before.extend_from_slice(value),
                None => all.push((tag, value.to_vec())),
            }
            bytes = rest;
        }
        bytes.is_empty().then_some(Self(all))
    }

    fn get(&self, tag: u8) -> Result<&[u8], TvError> {
        let found = self.0.iter().find(|(t, _)| *t == tag);
        let found = found.ok_or_else(|| broken("its answer lacks something"))?;
        Ok(&found.1)
    }
}

impl Sealing {
    fn new(key: &[u8; 32]) -> Self {
        Self {
            cipher: cipher(key),
            count: 0,
        }
    }

    fn nonce(&mut self) -> Nonce {
        let mut nonce = [0; 12];
        nonce[..8].copy_from_slice(&self.count.to_le_bytes());
        self.count += 1;
        Nonce::from(nonce)
    }
}

/// Sends one frame.
fn send(
    mut socket: &TcpStream,
    sealing: Option<&mut Sealing>,
    kind: u8,
    body: &[u8],
) -> io::Result<()> {
    let extra = if sealing.is_some() { SEAL } else { 0 };
    let length = u32::try_from(body.len() + extra).map_err(io::Error::other)?;
    let [_, a, b, c] = length.to_be_bytes();
    let header = [kind, a, b, c];
    let mut out = header.to_vec();
    match sealing {
        None => out.extend_from_slice(body),
        Some(sealing) => {
            let nonce = sealing.nonce();
            let payload = Payload {
                msg: body,
                aad: &header,
            };
            let sealed = sealing.cipher.encrypt(&nonce, payload);
            out.extend(sealed.map_err(|_| io::Error::other("it can't be encrypted"))?);
        }
    }
    socket.write_all(&out)
}

/// Takes one frame: its kind and what it says.
fn receive(mut socket: &TcpStream, sealing: Option<&mut Sealing>) -> Result<(u8, Value), TvError> {
    let mut header = [0; 4];
    socket.read_exact(&mut header)?;
    let [kind, a, b, c] = header;
    let length = usize::try_from(u32::from_be_bytes([0, a, b, c])).unwrap_or(usize::MAX);
    if length > MOST {
        return Err(broken("its message is too long"));
    }
    let mut body = vec![0; length];
    socket.read_exact(&mut body)?;
    if body.is_empty() {
        return Ok((kind, Value::Nothing));
    }
    if let Some(sealing) = sealing {
        let nonce = sealing.nonce();
        let payload = Payload {
            msg: &body,
            aad: &header,
        };
        let plain = sealing.cipher.decrypt(&nonce, payload);
        body = plain.map_err(|_| broken("its message can't be read"))?;
    }
    // A form that isn't known is nothing that was asked for.
    Ok((kind, Value::decode(&body).unwrap_or(Value::Nothing)))
}

impl Wire {
    fn connect(to: SocketAddr) -> Result<Self, TvError> {
        let socket = TcpStream::connect_timeout(&to, CONNECT_WITHIN)?;
        socket.set_nodelay(true)?;
        socket.set_read_timeout(Some(ANSWER_WITHIN))?;
        socket.set_write_timeout(Some(ANSWER_WITHIN))?;
        let next = u64::from(u16::from_le_bytes(random()?));
        Ok(Self {
            socket,
            sealed: None,
            next,
        })
    }

    /// One step of a pairing, and the fields of the answer.
    fn step(
        &mut self,
        kind: u8,
        fields: &[(u8, &[u8])],
        also: Option<&str>,
        flag: u64,
    ) -> Result<Fields, TvError> {
        let answers = match kind {
            frame::SETUP_START | frame::SETUP_NEXT => frame::SETUP_NEXT,
            _ => frame::VERIFY_NEXT,
        };
        let mut message = vec![("_pd".into(), write_fields(fields).into())];
        message.extend(also.map(|name| (name.into(), flag.into())));
        message.push(("_x".into(), self.number().into()));
        send(&self.socket, None, kind, &Value::Map(message).encode())?;
        let until = Instant::now() + ANSWER_WITHIN;
        while Instant::now() < until {
            let (kind, said) = receive(&self.socket, None)?;
            if kind != answers {
                continue;
            }
            let data = said.get("_pd").and_then(Value::data);
            let fields = data.and_then(Fields::read);
            let fields = fields.ok_or_else(|| broken("its answer isn't a pairing's"))?;
            return match fields.get(tlv::ERROR) {
                Ok([tlv::WRONG_CODE]) => Err(TvError::CodeUsedUp),
                Ok([3 | 5]) => Err(TvError::Wait),
                Ok(error) => {
                    let code = error.first().copied().unwrap_or(0);
                    Err(TvError::Refused(code.into()))
                }
                Err(_) => Ok(fields),
            };
        }
        Err(io::Error::from(ErrorKind::TimedOut).into())
    }

    fn number(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// Proves to each end that the other is who was paired: the TV has the key
    /// `pinned` (hex). Sealed from then on.
    fn verify(&mut self, me: &Identity, pinned: &str) -> Result<(), TvError> {
        let secret = StaticSecret::from(random::<32>()?);
        let public = PublicKey::from(&secret).to_bytes();
        let said = self.step(
            frame::VERIFY_START,
            &[(tlv::STEP, &[1]), (tlv::PUBLIC_KEY, &public)],
            Some("_auTy"),
            4,
        )?;
        let theirs: [u8; 32] = said
            .get(tlv::PUBLIC_KEY)?
            .try_into()
            .map_err(|_| broken("its key isn't one"))?;
        let shared = secret.diffie_hellman(&PublicKey::from(theirs));
        if !shared.was_contributory() {
            return Err(broken("its key isn't one"));
        }
        let shared = shared.as_bytes();
        let key = derive(
            shared,
            "Pair-Verify-Encrypt-Salt",
            "Pair-Verify-Encrypt-Info",
        );
        let inner = open_named(&key, b"PV-Msg02", said.get(tlv::SEALED)?)?;
        let inner = Fields::read(&inner).ok_or_else(|| broken("its proof isn't one"))?;
        let claims = [&theirs, inner.get(tlv::IDENTIFIER)?, &public].concat();
        let known = hex::decode(pinned).ok_or_else(|| broken("the saved key isn't one"))?;
        UnparsedPublicKey::new(&ED25519, known)
            .verify(&claims, inner.get(tlv::SIGNATURE)?)
            .map_err(|_| broken("it's another Apple TV, or was reset"))?;

        let signature = me.sign(&[&public, me.id.as_bytes(), &theirs].concat())?;
        let inner = write_fields(&[
            (tlv::IDENTIFIER, me.id.as_bytes()),
            (tlv::SIGNATURE, &signature),
        ]);
        let sealed = seal_named(&key, b"PV-Msg03", &inner)?;
        self.step(
            frame::VERIFY_NEXT,
            &[(tlv::STEP, &[3]), (tlv::SEALED, &sealed)],
            None,
            0,
        )?;
        self.sealed = Some((
            Sealing::new(&derive(shared, "", "ClientEncrypt-main")),
            Sealing::new(&derive(shared, "", "ServerEncrypt-main")),
        ));
        Ok(())
    }

    /// Asks the TV, and waits for what it answers; `None` if it doesn't know
    /// the question.
    fn ask(&mut self, what: &str, content: Value) -> Result<Option<Value>, TvError> {
        let number = self.number();
        let message = message(REQUEST, what, content, number).encode();
        let (out, into) = self.sealed.as_mut().ok_or_else(|| broken("not sealed"))?;
        send(&self.socket, Some(out), frame::SEALED, &message)?;
        let until = Instant::now() + ANSWER_WITHIN;
        while Instant::now() < until {
            let (_, said) = receive(&self.socket, Some(&mut *into))?;
            let kind = said.get("_t").and_then(Value::number);
            if kind == Some(RESPONSE) && said.get("_x").and_then(Value::number) == Some(number) {
                return Ok(said
                    .get("_c")
                    .filter(|_| said.get("_em").is_none())
                    .cloned());
            }
        }
        Err(io::Error::from(ErrorKind::TimedOut).into())
    }

    /// What a remote says before its keys count.
    fn begin(&mut self, me: &Identity) -> Result<(), TvError> {
        // What the numbers mean isn't known; these are pyatv's. The name is
        // what the TV has to go by, and the model is one it knows.
        let about = map([
            ("_bf", 0.into()),
            ("_cf", 512.into()),
            ("_clFl", 128.into()),
            ("_i", me.short().as_str().into()),
            ("_idsID", me.id.clone().into_bytes().into()),
            ("_pubID", me.address().as_str().into()),
            ("_sf", 256.into()),
            ("_sv", "170.18".into()),
            ("model", "iPhone10,6".into()),
            ("name", "Blueteeth".into()),
        ]);
        self.ask("_systemInfo", about)?;
        let touch = map([
            ("_height", 1000.0.into()),
            ("_tFl", 0.into()),
            ("_width", 1000.0.into()),
        ]);
        self.ask("_touchStart", touch)?;
        let session = u64::from(u32::from_le_bytes(random()?));
        let session = map([
            ("_srvT", "com.apple.tvremoteservices".into()),
            ("_sid", session.into()),
        ]);
        let started = self.ask("_sessionStart", session)?;
        started.ok_or_else(|| broken("it starts no remote"))?;
        // Older ones don't know this, and don't need it.
        self.ask(
            "TVRCSessionStart",
            map([("ProtocolVersionKey", "1.2".into())]),
        )?;
        Ok(())
    }
}

fn message(kind: u64, what: &str, content: Value, number: u64) -> Value {
    map([
        ("_i", what.into()),
        ("_t", kind.into()),
        ("_c", content),
        ("_x", number.into()),
    ])
}

// =============================================================================
// Public API: pairing
// =============================================================================

/// Whether an Apple TV has something for `button`.
#[must_use]
pub fn has(button: crate::quick_switch::Button) -> bool {
    keys::does(button).is_some()
}

impl Identity {
    fn generate() -> Result<Self, TvError> {
        let mut id: [u8; 16] = random()?;
        id[6] = id[6] & 0x0F | 0x40; // a random UUID, as RFC 9562 has them
        id[8] = id[8] & 0x3F | 0x80;
        let id = hex::encode(&id);
        let parts = [&id[..8], &id[8..12], &id[12..16], &id[16..20], &id[20..]];
        Ok(Self {
            id: parts.join("-"),
            seed: random()?,
        })
    }

    /// The one in folder `secrets`, made there if there's none.
    ///
    /// # Errors
    /// It couldn't be read, made or kept.
    pub fn load_or_make(secrets: &Path) -> Result<Self, TvError> {
        let path = secrets.join(FILE);
        match private_files::read_to_string(&path) {
            Ok(text) => {
                let stored: Option<Stored> = serde_json::from_str(&text).ok();
                let me = stored.and_then(|stored| {
                    let seed = hex::decode(&stored.key)?.try_into().ok()?;
                    Some(Self {
                        id: stored.id,
                        seed,
                    })
                });
                me.ok_or_else(|| broken(&format!("{FILE} is broken")))
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let made = Self::generate()?;
                let stored = Stored {
                    id: made.id.clone(),
                    key: hex::encode(&made.seed),
                };
                let text = serde_json::to_string(&stored).map_err(io::Error::other)?;
                private_files::write_private(&path, text.as_bytes())?;
                Ok(made)
            }
            Err(e) => Err(e.into()),
        }
    }

    fn key(&self) -> Result<Ed25519KeyPair, TvError> {
        let key = Ed25519KeyPair::from_seed_unchecked(&self.seed);
        key.map_err(|_| broken("this server's key isn't one"))
    }

    fn sign(&self, what: &[u8]) -> Result<Vec<u8>, TvError> {
        Ok(self.key()?.sign(what).as_ref().to_vec())
    }

    /// Twelve hexadecimal digits that are always the same.
    fn short(&self) -> String {
        self.id.chars().filter(|c| *c != '-').take(12).collect()
    }

    /// The same as an address: none that any device has.
    fn address(&self) -> String {
        let digits = self.short().to_uppercase();
        let digits: Vec<char> = digits.chars().collect();
        let pairs = digits.chunks(2).map(|pair| pair.iter().collect::<String>());
        pairs.collect::<Vec<_>>().join(":")
    }
}

impl Pairing {
    /// Has the Apple TV at `host` show a code. `name`: what it calls this
    /// server.
    ///
    /// # Errors
    /// It can't be found, or won't.
    pub fn start(host: IpAddr, me: &Identity, name: &str) -> Result<Self, TvError> {
        let found = super::search::apple(Some(host))?;
        let there = found.into_iter().find(|there| there.at.ip() == host);
        let there = there.ok_or_else(|| {
            io::Error::new(ErrorKind::NotFound, "there is no Apple TV at that address")
        })?;
        if there.closed {
            return Err(TvError::Closed);
        }
        Self::start_at(there.at, me, name)
    }

    fn start_at(to: SocketAddr, me: &Identity, name: &str) -> Result<Self, TvError> {
        let mut wire = Wire::connect(to)?;
        let fields: [(u8, &[u8]); 2] = [(tlv::METHOD, &[0]), (tlv::STEP, &[1])];
        let said = wire.step(frame::SETUP_START, &fields, Some("_pwTy"), 1)?;
        Ok(Self {
            salt: said.get(tlv::SALT)?.to_vec(),
            theirs: said.get(tlv::PUBLIC_KEY)?.to_vec(),
            wire,
            me: me.clone(),
            name: name.to_owned(),
        })
    }

    /// The code it shows was typed. Returns what to know the TV by: its key.
    ///
    /// # Errors
    /// [`TvError::WrongCode`] if it can't be one, so it can be typed again;
    /// any other ends the pairing.
    pub fn finish(&mut self, code: &str) -> Result<String, TvError> {
        let code = code.trim();
        if code.len() != 4 || !code.bytes().all(|b| b.is_ascii_digit()) {
            return Err(TvError::WrongCode);
        }
        let proof = srp::prove(code, &self.salt, &self.theirs);
        let proof = proof.ok_or_else(|| broken("its number isn't one"))?;
        let said = self.next(&[
            (tlv::STEP, &[3]),
            (tlv::PUBLIC_KEY, &proof.public),
            (tlv::PROOF, &proof.proof),
        ])?;
        if said.get(tlv::PROOF)? != proof.answer {
            return Err(broken("it doesn't know the code itself"));
        }

        let own = derive(
            &proof.key,
            "Pair-Setup-Controller-Sign-Salt",
            "Pair-Setup-Controller-Sign-Info",
        );
        let key = derive(
            &proof.key,
            "Pair-Setup-Encrypt-Salt",
            "Pair-Setup-Encrypt-Info",
        );
        let public = self.me.key()?.public_key().as_ref().to_vec();
        let id = self.me.id.as_bytes();
        let signature = self.me.sign(&[&own, id, &public].concat())?;
        let name = map([("name", self.name.as_str().into())]).encode();
        let inner = write_fields(&[
            (tlv::IDENTIFIER, id),
            (tlv::PUBLIC_KEY, &public),
            (tlv::SIGNATURE, &signature),
            (tlv::NAME, &name),
        ]);
        let sealed = seal_named(&key, b"PS-Msg05", &inner)?;
        let said = self.next(&[(tlv::STEP, &[5]), (tlv::SEALED, &sealed)])?;
        // Only who knows the code can have sealed this.
        let inner = open_named(&key, b"PS-Msg06", said.get(tlv::SEALED)?)?;
        let inner = Fields::read(&inner).ok_or_else(|| broken("its key isn't one"))?;
        Ok(hex::encode(inner.get(tlv::PUBLIC_KEY)?))
    }

    fn next(&mut self, fields: &[(u8, &[u8])]) -> Result<Fields, TvError> {
        self.wire.step(frame::SETUP_NEXT, fields, Some("_pwTy"), 1)
    }
}

// =============================================================================
// Public API: the remote
// =============================================================================

/// Connects to the Apple TV at `host` that has the key `pinned`, as
/// [`Link::open`] does to other boxes.
///
/// # Errors
/// No thread could be started.
pub fn open(
    host: IpAddr,
    me: Identity,
    pinned: String,
    changed: impl Fn() + Send + 'static,
    moved: impl Fn(IpAddr) + Send + 'static,
) -> io::Result<Link> {
    let find = |host| {
        let found = super::search::apple(Some(host))?;
        Ok(found.into_iter().map(|there| there.at).collect())
    };
    open_with(host, me, pinned, changed, moved, find)
}

fn open_with(
    mut host: IpAddr,
    me: Identity,
    pinned: String,
    changed: impl Fn() + Send + 'static,
    moved: impl Fn(IpAddr) + Send + 'static,
    find: impl Fn(IpAddr) -> io::Result<Vec<SocketAddr>> + Send + 'static,
) -> io::Result<Link> {
    let mut last: Option<SocketAddr> = None;
    let talking = me.clone();
    let reach = move |state: &LinkState| {
        let connect = |to: SocketAddr| {
            let mut wire = Wire::connect(to)?;
            wire.verify(&me, &pinned)?;
            let socket = wire.socket.try_clone()?;
            Ok::<_, TvError>((wire, Some(socket)))
        };
        if let Some(reached) = last.and_then(|at| connect(at).ok()) {
            return Ok(reached);
        }
        // Its port is another after each start, so it's always looked for.
        let mut found = find(host)?;
        found.sort_by_key(|at| at.ip() != host);
        let mut why = TvError::from(io::Error::new(
            ErrorKind::NotFound,
            "it doesn't answer on the home network",
        ));
        for at in found {
            if state.is_over() {
                break;
            }
            match connect(at) {
                Ok(reached) => {
                    last = Some(at);
                    if at.ip() != host {
                        info!("Apple TV: it has another address now");
                        host = at.ip();
                        moved(host);
                    }
                    return Ok(reached);
                }
                Err(e) if at.ip() == host => why = e,
                Err(_) => {} // another one
            }
        }
        Err(why)
    };
    Link::start(changed, reach, move |wire, keys, state, changed| {
        talk(wire, &talking, keys, state, changed)
    })
}

/// One connection: a thread reads what the TV says; this one sends the keys.
fn talk(
    mut wire: Wire,
    me: &Identity,
    keys: &mpsc::Receiver<Held>,
    state: &LinkState,
    changed: &dyn Fn(),
) -> Result<(), TvError> {
    wire.begin(me)?;
    wire.socket.set_read_timeout(Some(SILENCE))?;
    let (mut out, mut into) = wire.sealed.take().ok_or_else(|| broken("not sealed"))?;
    let socket = &wire.socket;
    let (done, attention) = (AtomicBool::new(false), AtomicU64::new(0));
    state.ready.store(true, Ordering::Release);
    *lock(&state.problem) = None;
    info!("Apple TV: connected over the home network");
    thread::scope(|scope| {
        let listening = scope.spawn(|| {
            let ended = listen(socket, &mut into, &attention);
            done.store(true, Ordering::Release);
            ended
        });
        let mut next = wire.next;
        let mut say = |what: &str, content: Value| {
            next += 1;
            let message = message(REQUEST, what, content, next).encode();
            send(socket, Some(&mut out), frame::SEALED, &message)
        };
        let mut asked: Option<Instant> = None;
        let sent = pass_on(keys, state, changed, &done, keys::does, |key| {
            let Some((does, down)) = key else {
                if asked.is_none_or(|asked| asked.elapsed() >= ASK_EVERY) {
                    asked = Some(Instant::now());
                    say("FetchAttentionState", map([]))?;
                }
                return Ok(());
            };
            let press = |button: u8, down: bool| {
                let way = if down { 1 } else { 2 };
                map([("_hBtS", way.into()), ("_hidC", u64::from(button).into())])
            };
            let video = |does: u8| map([("_mcc", u64::from(does).into())]);
            match does {
                Does::Press(button) => say("_hidC", press(button, down)),
                Does::While(start, end) => say("_mcc", video(if down { start } else { end })),
                Does::Once(once) if down => say("_mcc", video(once)),
                Does::Sleep if down => say("_hidC", press(button::SLEEP, false)),
                Does::Power if down => {
                    let asleep = attention.load(Ordering::Acquire) == ASLEEP;
                    let does = if asleep { button::WAKE } else { button::SLEEP };
                    asked = None; // it's another now
                    say("_hidC", press(does, false))
                }
                Does::Once(_) | Does::Sleep | Does::Power => Ok(()),
            }
        });
        if sent.is_err() {
            let _ = socket.shutdown(Shutdown::Both); // `listen` ends too
        }
        let ended = listening.join();
        ended.unwrap_or_else(|_| Err(io::Error::other("it failed").into()))
    })
}

/// Reads until the connection ends. `attention` is how the TV said it is.
fn listen(socket: &TcpStream, sealing: &mut Sealing, attention: &AtomicU64) -> Result<(), TvError> {
    loop {
        let said = match receive(socket, Some(&mut *sealing)) {
            Ok((_, said)) => said,
            Err(TvError::Io(e)) if e.kind() == ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e),
        };
        let kind = said.get("_t").and_then(Value::number);
        let now = said.get("_c").and_then(|content| content.get("state"));
        if let (Some(RESPONSE | EVENT), Some(now)) = (kind, now.and_then(Value::number)) {
            attention.store(now, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests;
