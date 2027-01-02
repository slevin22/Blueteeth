//! A Google TV or Android TV box's remote over the home network
//! (`docs/tv-plan.md`): the protocol the Google Home app's remote uses,
//! version 2. Keys only: it has no mouse and no game controller.
//!
//! - [`Identity`]: the certificate this server shows, which the box
//!   remembers when it's paired.
//! - [`Pairing`]: once, with the code the box shows.
//! - [`Link`]: the connection to a paired box, kept up by threads of its own.
//! - [`search`]: the boxes there are.
//!
//! The box's certificate is its own, so it is pinned: the code proves it when
//! pairing, and only the one seen then is taken later. That also tells a box
//! whose address has changed from the others that [`search`] finds.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, ErrorKind, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use log::{debug, info};
use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair, PKCS_RSA_SHA256};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::hex;
use crate::private_files;
use crate::quick_switch::{Button, Held};

pub mod apple;
pub mod brands;
mod duplex;
mod keys;
mod search;
mod wire;
mod ws;

use duplex::Duplex;
pub use search::{apple as search_apple, search, Found};
use wire::Fields;

// =============================================================================
// Constants
// =============================================================================

/// The identity's file in the secrets folder.
pub const FILE: &str = "tv-remote.json";

/// Where a box takes pairings, and where keys.
const PAIRING_PORT: u16 = 6467;
const REMOTE_PORT: u16 = 6466;

const CONNECT_WITHIN: Duration = Duration::from_secs(4);
const ANSWER_WITHIN: Duration = Duration::from_secs(10);
/// A box asks whether anybody is there every 5 s.
const SILENCE: Duration = Duration::from_secs(16);
/// Waits between tries to connect, the last one again and again.
const RETRIES: [u64; 4] = [2, 5, 15, 30];

/// Fields of the pairing's messages (`polo.proto`).
mod pair {
    pub const VERSION: u32 = 1;
    pub const STATUS: u32 = 2;
    pub const REQUEST: u32 = 10;
    pub const REQUEST_ACK: u32 = 11;
    pub const OPTIONS: u32 = 20;
    pub const CONFIGURATION: u32 = 30;
    pub const CONFIGURATION_ACK: u32 = 31;
    pub const SECRET: u32 = 40;
    pub const SECRET_ACK: u32 = 41;

    pub const OK: u64 = 200;
    pub const HEXADECIMAL: u64 = 3;
    pub const CODE_LENGTH: u64 = 6;
    pub const ROLE_INPUT: u64 = 1;
}

/// Fields of the remote's messages (`remotemessage.proto`).
mod remote {
    pub const CONFIGURE: u32 = 1;
    pub const SET_ACTIVE: u32 = 2;
    pub const PING: u32 = 8;
    pub const PONG: u32 = 9;
    pub const KEY: u32 = 10;
    pub const START: u32 = 40;

    /// Ping, keys, power and volume.
    pub const FEATURES: u64 = 1 | 1 << 1 | 1 << 5 | 1 << 6;
    pub const DOWN: u64 = 1;
    pub const UP: u64 = 2;
}

/// rsaEncryption (RFC 8017), with the tag and length before it.
const RSA_OID: [u8; 11] = [
    0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01,
];

// =============================================================================
// Types
// =============================================================================

/// Why a box can't be paired or used.
#[derive(Debug, thiserror::Error)]
pub enum TvError {
    /// The certificate couldn't be made.
    #[error("couldn't make the certificate: {0}")]
    Make(#[from] rcgen::Error),
    /// The network, or a file.
    #[error("{0}")]
    Io(#[from] io::Error),
    /// The encrypted connection.
    #[error("the TV box refused the connection: {0}")]
    Tls(#[from] rustls::Error),
    /// It said no.
    #[error("the TV box refused (status {0})")]
    Refused(u64),
    /// Another code than it shows.
    #[error("That isn't the code the TV shows")]
    WrongCode,
    /// The same, and the box takes no second try.
    #[error("That wasn't the code the TV showed. Start again for a new one.")]
    CodeUsedUp,
    /// Too many tries, or too soon.
    #[error("it wants a pause after several tries: wait a few minutes")]
    Wait,
    /// An Apple TV that lets in only its own home's people.
    #[error(
        "it lets in only people who share its home. On it, open Settings → AirPlay and HomeKit → \
         Allow Access, and choose Anyone on the Same Network"
    )]
    Closed,
    /// Another reason, in words.
    #[error("{0}")]
    Other(String),
    /// Its certificate isn't one this protocol can use.
    #[error("the TV box has a certificate of an unknown kind")]
    Certificate,
}

/// This server's certificate for boxes, and its key.
#[derive(Clone)]
pub struct Identity {
    cert: Vec<u8>,
    /// PKCS #8. Never logged.
    key: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    cert: String,
    key: String,
}

type Stream = StreamOwned<ClientConnection, TcpStream>;

/// A pairing that waits for the code.
pub struct Pairing {
    stream: Stream,
    client: Vec<u8>,
    server: Vec<u8>,
}

/// The connection to one box, kept up until this is dropped.
pub struct Link {
    to: mpsc::Sender<Held>,
    state: Arc<LinkState>,
}

#[derive(Default)]
struct LinkState {
    over: AtomicBool,
    ready: AtomicBool,
    /// Why it isn't connected, for the window.
    problem: Mutex<Option<String>>,
    /// To end a read that waits.
    socket: Mutex<Option<TcpStream>>,
}

/// What a link tells its owner, and how it looks for a box that is gone from
/// its address.
struct Around<C, M, F> {
    /// It's ready, or no longer.
    changed: C,
    /// The box has another address now.
    moved: M,
    /// Where there are boxes.
    find: F,
}

/// Takes the one certificate, or when pairing any.
#[derive(Debug)]
struct Pinned {
    fingerprint: Option<String>,
    provider: Arc<CryptoProvider>,
}

// =============================================================================
// Helpers
// =============================================================================

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn fingerprint(cert: &[u8]) -> String {
    hex::encode(&Sha256::digest(cert))
}

/// The value at the front of `der`, if its tag is `tag`, and what follows it.
fn value(der: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    let (&[found, short], rest) = der.split_first_chunk::<2>()?;
    if found != tag {
        return None;
    }
    let (length, rest) = if short < 0x80 {
        (usize::from(short), rest)
    } else {
        let (long, rest) = rest.split_at_checked(usize::from(short & 0x7F))?;
        if long.len() > 4 {
            return None;
        }
        let length = long.iter().fold(0, |sum, b| sum << 8 | usize::from(*b));
        (length, rest)
    };
    rest.split_at_checked(length)
}

/// The modulus and exponent of `cert`'s RSA key, without leading zeros, one
/// after the other.
fn rsa_numbers(cert: &[u8]) -> Option<Vec<u8>> {
    const SEQUENCE: u8 = 0x30;
    const INTEGER: u8 = 0x02;
    const BITS: u8 = 0x03;
    const NULL: u8 = 0x05;
    let at = cert.windows(RSA_OID.len()).position(|w| w == RSA_OID)?;
    let after = cert.get(at + RSA_OID.len()..)?;
    let after = value(after, NULL).map_or(after, |(_, rest)| rest);
    let (bits, _) = value(after, BITS)?;
    let (key, _) = value(bits.strip_prefix(&[0])?, SEQUENCE)?;
    let (modulus, rest) = value(key, INTEGER)?;
    let (exponent, _) = value(rest, INTEGER)?;
    let strip = |number: &[u8]| {
        let zeros = number.iter().take_while(|b| **b == 0).count();
        number[zeros..].to_vec()
    };
    Some([strip(modulus), strip(exponent)].concat())
}

/// What proves that both ends see the code, which the box shows: its first
/// byte is that of the rest's. `None` if it isn't.
fn secret(client: &[u8], server: &[u8], code: &str) -> Option<[u8; 32]> {
    let code = hex::decode(code.trim())?;
    let (first, rest) = code.split_first().filter(|(_, rest)| rest.len() == 2)?;
    let mut hash = Sha256::new();
    for part in [client, server, rest] {
        hash.update(part);
    }
    let hash: [u8; 32] = hash.finalize().into();
    (hash[0] == *first).then_some(hash)
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let known = self.fingerprint.as_ref();
        if known.is_some_and(|known| *known != fingerprint(cert)) {
            return Err(rustls::Error::General(
                "it's another box, or was reset".into(),
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls12_signature(message, cert, dss, algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls13_signature(message, cert, dss, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// An encrypted connection to the box at `to`, whose certificate must be
/// `pinned` if that is known.
fn connect(to: SocketAddr, me: &Identity, pinned: Option<&str>) -> Result<Stream, TvError> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = Pinned {
        fingerprint: pinned.map(str::to_owned),
        provider: provider.clone(),
    };
    let key = PrivatePkcs8KeyDer::from(me.key.clone());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous() // rustls' word for a verifier of one's own
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_client_auth_cert(vec![CertificateDer::from(me.cert.clone())], key.into())?;
    let connection = ClientConnection::new(Arc::new(config), to.ip().into())?;
    let socket = TcpStream::connect_timeout(&to, CONNECT_WITHIN)?;
    socket.set_nodelay(true)?;
    socket.set_read_timeout(Some(ANSWER_WITHIN))?;
    socket.set_write_timeout(Some(ANSWER_WITHIN))?;
    let mut stream = StreamOwned::new(connection, socket);
    while stream.conn.is_handshaking() {
        stream.conn.complete_io(&mut stream.sock)?;
    }
    Ok(stream)
}

// =============================================================================
// Public API: pairing
// =============================================================================

/// Whether a Google TV has something for `button`.
#[must_use]
pub fn has(button: Button) -> bool {
    keys::code(button).is_some()
}

impl Identity {
    /// A new one.
    ///
    /// # Errors
    /// The key or certificate couldn't be made.
    pub fn generate() -> Result<Self, TvError> {
        // The pairing counts on the numbers of an RSA key.
        let key = KeyPair::generate_for(&PKCS_RSA_SHA256)?;
        let mut params = CertificateParams::default();
        let mut subject = DistinguishedName::new();
        subject.push(DnType::CommonName, "Blueteeth");
        params.distinguished_name = subject;
        Ok(Self {
            cert: params.self_signed(&key)?.der().to_vec(),
            key: key.serialize_der(),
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
                let broken = || io::Error::new(ErrorKind::InvalidData, format!("{FILE} is broken"));
                let stored: Stored = serde_json::from_str(&text).map_err(|_| broken())?;
                let part = |text: &str| hex::decode(text).ok_or_else(broken);
                Ok(Self {
                    cert: part(&stored.cert)?,
                    key: part(&stored.key)?,
                })
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let made = Self::generate()?;
                let stored = Stored {
                    cert: hex::encode(&made.cert),
                    key: hex::encode(&made.key),
                };
                let text = serde_json::to_string(&stored).map_err(io::Error::other)?;
                private_files::write_private(&path, text.as_bytes())?;
                Ok(made)
            }
            Err(e) => Err(e.into()),
        }
    }
}

impl Pairing {
    /// Has the box at `host` show a code. `name`: what it calls this server.
    ///
    /// # Errors
    /// It can't be reached, or won't.
    pub fn start(host: IpAddr, me: &Identity, name: &str) -> Result<Self, TvError> {
        Self::start_at(SocketAddr::new(host, PAIRING_PORT), me, name)
    }

    fn start_at(to: SocketAddr, me: &Identity, name: &str) -> Result<Self, TvError> {
        let stream = connect(to, me, None)?;
        let server = stream.conn.peer_certificates().and_then(<[_]>::first);
        let server = server.ok_or(TvError::Certificate)?.to_vec();
        rsa_numbers(&server).ok_or(TvError::Certificate)?;
        let mut pairing = Self {
            stream,
            client: me.cert.clone(),
            server,
        };
        let request = Fields::default().bytes(1, "atvremote").bytes(2, name);
        pairing.ask(pair::REQUEST, &request, pair::REQUEST_ACK)?;
        let encoding = Fields::default()
            .number(1, pair::HEXADECIMAL)
            .number(2, pair::CODE_LENGTH);
        let options = Fields::default()
            .message(1, &encoding)
            .number(3, pair::ROLE_INPUT);
        pairing.ask(pair::OPTIONS, &options, pair::OPTIONS)?;
        let configuration = Fields::default()
            .message(1, &encoding)
            .number(2, pair::ROLE_INPUT);
        pairing.ask(pair::CONFIGURATION, &configuration, pair::CONFIGURATION_ACK)?;
        Ok(pairing)
    }

    /// The code it shows was typed. Returns what to know the box by: its
    /// certificate's SHA-256.
    ///
    /// # Errors
    /// [`TvError::WrongCode`], with which it can be tried again, or the box
    /// refused or has gone.
    pub fn finish(&mut self, code: &str) -> Result<String, TvError> {
        let numbers = |cert: &[u8]| rsa_numbers(cert).ok_or(TvError::Certificate);
        let (client, server) = (numbers(&self.client)?, numbers(&self.server)?);
        let secret = secret(&client, &server, code).ok_or(TvError::WrongCode)?;
        let secret = Fields::default().bytes(1, secret);
        self.ask(pair::SECRET, &secret, pair::SECRET_ACK)?;
        Ok(fingerprint(&self.server))
    }

    /// Sends `message` as `field`, and waits for the `answer`.
    fn ask(&mut self, field: u32, message: &Fields, answer: u32) -> Result<(), TvError> {
        let whole = Fields::default()
            .number(pair::VERSION, 2)
            .number(pair::STATUS, pair::OK)
            .message(field, message);
        self.stream.write_all(&whole.framed())?;
        self.stream.flush()?;
        let said = Fields::read(&mut self.stream)?;
        match said.get_number(pair::STATUS) {
            pair::OK if said.get(answer).is_some() => Ok(()),
            status => Err(TvError::Refused(status)),
        }
    }
}

// =============================================================================
// Public API: the remote
// =============================================================================

impl Link {
    /// Connects to the box at `host` with certificate `pinned`, and again
    /// whenever that ends. `changed` is called as it's ready or no longer.
    /// If the box isn't there, it's looked for on the home network; `moved` is
    /// called with the address it was found at.
    ///
    /// # Errors
    /// No thread could be started.
    pub fn open(
        host: IpAddr,
        me: Identity,
        pinned: String,
        changed: impl Fn() + Send + 'static,
        moved: impl Fn(IpAddr) + Send + 'static,
    ) -> io::Result<Self> {
        let find = || {
            let found = search().unwrap_or_else(|e| {
                debug!("TV boxes can't be looked for: {e}");
                BTreeMap::new()
            });
            let hosts = found.into_keys();
            hosts
                .map(|host| SocketAddr::new(host, REMOTE_PORT))
                .collect()
        };
        let around = Around {
            changed,
            moved: move |to: SocketAddr| moved(to.ip()),
            find,
        };
        Self::open_at(SocketAddr::new(host, REMOTE_PORT), me, pinned, around)
    }

    fn open_at(
        to: SocketAddr,
        me: Identity,
        pinned: String,
        around: Around<
            impl Fn() + Send + 'static,
            impl Fn(SocketAddr) + Send + 'static,
            impl Fn() -> Vec<SocketAddr> + Send + 'static,
        >,
    ) -> io::Result<Self> {
        let mut to = to;
        let Around {
            changed,
            moved,
            find,
        } = around;
        let reach = move |state: &LinkState| {
            let stream = reach(&mut to, &me, &pinned, state, &moved, &find)?;
            let socket = stream.sock.try_clone()?;
            Ok((stream, Some(socket)))
        };
        Self::start(changed, reach, talk)
    }

    /// Keeps a connection up in a thread of its own: `reach` makes one, and
    /// gives its socket too, and `talk` has it until it ends.
    fn start<C: 'static>(
        changed: impl Fn() + Send + 'static,
        reach: impl FnMut(&LinkState) -> Result<(C, Option<TcpStream>), TvError> + Send + 'static,
        talk: impl Fn(C, &mpsc::Receiver<Held>, &LinkState, &dyn Fn()) -> Result<(), TvError>
            + Send
            + 'static,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let state = Arc::new(LinkState::default());
        let keeping = state.clone();
        thread::Builder::new()
            .name("tv box".into())
            .spawn(move || keep_up(&rx, &keeping, &changed, reach, talk))?;
        Ok(Self { to: tx, state })
    }

    /// Takes the keys that are held, whenever that changes.
    #[must_use]
    pub fn sender(&self) -> mpsc::Sender<Held> {
        self.to.clone()
    }

    /// Whether the box takes keys now.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.state.ready.load(Ordering::Acquire)
    }

    /// Why it isn't connected, if it isn't.
    #[must_use]
    pub fn problem(&self) -> Option<String> {
        lock(&self.state.problem).clone()
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.state.over.store(true, Ordering::Release);
        if let Some(socket) = lock(&self.state.socket).as_ref() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

impl LinkState {
    fn is_over(&self) -> bool {
        self.over.load(Ordering::Acquire)
    }
}

/// Connects to the box at `to`, or wherever it is now: `to` is that then.
fn reach(
    to: &mut SocketAddr,
    me: &Identity,
    pinned: &str,
    state: &LinkState,
    moved: &impl Fn(SocketAddr),
    find: &impl Fn() -> Vec<SocketAddr>,
) -> Result<Stream, TvError> {
    let why = match connect(*to, me, Some(pinned)) {
        Ok(stream) => return Ok(stream),
        Err(why) => why,
    };
    for other in find() {
        if state.is_over() {
            break;
        }
        if other == *to {
            continue;
        }
        // Only the one that was paired has the certificate.
        if let Ok(stream) = connect(other, me, Some(pinned)) {
            info!("TV box: it has another address now");
            *to = other;
            moved(other);
            return Ok(stream);
        }
    }
    Err(why)
}

/// Connects, and again, until the link is over.
fn keep_up<C>(
    keys: &mpsc::Receiver<Held>,
    state: &LinkState,
    changed: &dyn Fn(),
    mut reach: impl FnMut(&LinkState) -> Result<(C, Option<TcpStream>), TvError>,
    talk: impl Fn(C, &mpsc::Receiver<Held>, &LinkState, &dyn Fn()) -> Result<(), TvError>,
) {
    let mut tries = 0;
    while !state.is_over() {
        let ended = match reach(state) {
            Ok((connection, socket)) => {
                *lock(&state.socket) = socket;
                // Dropped just before: nobody else would end it.
                if state.is_over() {
                    return;
                }
                let ended = talk(connection, keys, state, changed);
                *lock(&state.socket) = None;
                ended
            }
            Err(e) => Err(e),
        };
        if state.is_over() {
            return;
        }
        let was_ready = state.ready.swap(false, Ordering::AcqRel);
        let why = ended
            .err()
            .map_or_else(|| "it hung up".into(), |e| e.to_string());
        if was_ready {
            info!("TV box: the connection ended: {why}");
            tries = 0;
        } else {
            debug!("TV box: not connected: {why}");
        }
        *lock(&state.problem) = Some(why);
        changed();
        let wait = Duration::from_secs(RETRIES[tries.min(RETRIES.len() - 1)]);
        tries += 1;
        let step = Duration::from_millis(250);
        let mut waited = Duration::ZERO;
        while waited < wait && !state.is_over() {
            thread::sleep(step);
            waited += step;
        }
        // Pressed for nobody meanwhile.
        while keys.try_recv().is_ok() {}
    }
}

/// Has `send` press and let go of what is held, until the connection is
/// `done`: `code` is what a button is to the box. Between the keys, `send` is
/// called with none, several times a second.
///
/// # Errors
/// What `send` says, which ends it.
fn pass_on<K: Ord + Copy>(
    keys: &mpsc::Receiver<Held>,
    state: &LinkState,
    changed: &dyn Fn(),
    done: &AtomicBool,
    code: impl Fn(Button) -> Option<K>,
    mut send: impl FnMut(Option<(K, bool)>) -> io::Result<()>,
) -> io::Result<()> {
    let moment = Duration::from_millis(250);
    let mut down = BTreeSet::new();
    let mut was_ready = false;
    while !done.load(Ordering::Acquire) && !state.is_over() {
        let ready = state.ready.load(Ordering::Acquire);
        if ready != was_ready {
            was_ready = ready;
            changed();
        }
        let now: BTreeSet<K> = match keys.recv_timeout(moment) {
            Ok(held) => held.into_iter().filter_map(&code).collect(),
            Err(gone) => {
                // Nobody will press anything any more, but it stays there
                // until the link is dropped.
                if gone == mpsc::RecvTimeoutError::Disconnected {
                    thread::sleep(moment);
                }
                down.clone()
            }
        };
        let went = down.difference(&now).map(|key| Some((*key, false)));
        let came = now.difference(&down).map(|key| Some((*key, true)));
        let mut all = went.chain(came).chain([None]);
        all.try_for_each(&mut send)?;
        down = now;
    }
    Ok(())
}

/// One connection: a thread reads what the box says and answers; this one
/// sends the keys.
fn talk(
    stream: Stream,
    keys: &mpsc::Receiver<Held>,
    state: &LinkState,
    changed: &dyn Fn(),
) -> Result<(), TvError> {
    let connection = Duplex::encrypted(stream);
    connection.patience(SILENCE)?;
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        let listening = scope.spawn(|| {
            let ended = listen(&connection, state);
            done.store(true, Ordering::Release);
            ended
        });
        let sent = pass_on(keys, state, changed, &done, keys::code, |key| {
            let Some((code, down)) = key else {
                return Ok(());
            };
            let way = if down { remote::DOWN } else { remote::UP };
            let key = Fields::default().number(1, code.into()).number(2, way);
            let message = Fields::default().message(remote::KEY, &key);
            connection.send(&message.framed())
        });
        if sent.is_err() {
            connection.close(); // `listen` ends too
        }
        let ended = listening.join();
        ended.unwrap_or_else(|_| Err(io::Error::other("it failed").into()))
    })
}

fn listen(connection: &Duplex, state: &LinkState) -> Result<(), TvError> {
    let mut plain = Vec::new();
    loop {
        while let Some((message, took)) = wire::whole(&plain)? {
            plain.drain(..took);
            if let Some(answer) = answer(&message, state) {
                connection.send(&answer.framed())?;
            }
        }
        match connection.read(&mut plain) {
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(()),
            read => read?,
        }
    }
}

/// What to answer the box's `message`, if anything.
fn answer(message: &Fields, state: &LinkState) -> Option<Fields> {
    let out = Fields::default();
    if let Some(configure) = message.get(remote::CONFIGURE) {
        let about = Fields::default()
            .number(3, 1)
            .bytes(4, "1")
            .bytes(5, "atvremote")
            .bytes(6, "1.0.0");
        let configure = Fields::default()
            .number(1, remote::FEATURES & configure.get_number(1))
            .message(2, &about);
        return Some(out.message(remote::CONFIGURE, &configure));
    }
    if message.get(remote::SET_ACTIVE).is_some() {
        let active = Fields::default().number(1, remote::FEATURES);
        return Some(out.message(remote::SET_ACTIVE, &active));
    }
    if let Some(ping) = message.get(remote::PING) {
        let pong = Fields::default().number(1, ping.get_number(1));
        return Some(out.message(remote::PONG, &pong));
    }
    if message.get(remote::START).is_some() && !state.ready.swap(true, Ordering::AcqRel) {
        *lock(&state.problem) = None;
        info!("TV box: connected over the home network");
    }
    None
}

#[cfg(test)]
mod tests;
