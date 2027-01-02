//! TVs with a remote of their maker's own over the home network: Samsung, LG,
//! Hisense and Roku. Keys only. **None has been tried on a real TV**: each
//! follows what others found out, or the maker says.
//!
//! - [`pair`]: once. Some ask on the TV's screen whether to allow it, which is
//!   waited for; Hisense's may show a code.
//! - [`open`]: the connection to a paired one.
//!
//! None of these TVs can prove which one it is. It's known by the id it says,
//! so that another at its address isn't taken for it, but anything on the home
//! network could claim one. What it would get is the keys that are pressed,
//! and the password the TV gave.

// =============================================================================
// Imports
// =============================================================================

use std::collections::BTreeMap;
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use log::{info, warn};
use rustls::{ClientConfig, ClientConnection, StreamOwned};

use super::duplex::Duplex;
use super::{lock, pass_on, Link, LinkState, Pinned, TvError, ANSWER_WITHIN, CONNECT_WITHIN};
use crate::private_files;
use crate::quick_switch::{Button, Held};
use crate::tv::media;

mod hisense;
mod lg;
mod roku;
mod samsung;

pub use hisense::Pairing as HisensePairing;

// =============================================================================
// Constants
// =============================================================================

/// The TVs' passwords, in the secrets folder.
const FILE: &str = "tv-tokens.json";

/// How long somebody has to allow it on the TV.
const ALLOW_WITHIN: Duration = Duration::from_secs(60);
/// A connection is tested this often, and over after this much silence.
const TEST_EVERY: Duration = Duration::from_secs(15);
const SILENCE: Duration = Duration::from_secs(40);
/// A key that is held counts again after this, and then each time the loop
/// that sends them comes round, for TVs that don't do so themselves.
const REPEAT_AFTER: Duration = Duration::from_millis(600);

const SSDP: (Ipv4Addr, u16) = (Ipv4Addr::new(239, 255, 255, 250), 1900);
/// How long answers to a search are waited for.
const SEARCH: Duration = Duration::from_millis(2500);
/// The most TVs a search asks who they are.
const MOST_FOUND: usize = 32;
/// The longest answer about a TV.
const MOST_ANSWER: u64 = 256 * 1024;

// =============================================================================
// Types
// =============================================================================

/// Whose remote it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)] // the names are the documentation
pub enum Brand {
    Samsung,
    Lg,
    Hisense,
    Roku,
}

/// Who this server is to a TV.
#[derive(Debug, Clone)]
pub struct Me {
    /// What the TV calls it.
    pub name: String,
    /// What the TV knows it by: letters and digits, always the same.
    pub id: String,
}

/// Which TV it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Who {
    /// What it's known by.
    pub id: String,
    /// What it calls itself.
    pub name: String,
}

/// The keys these remotes have between them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Up,
    Down,
    Left,
    Right,
    Select,
    Back,
    Home,
    Menu,
    PlayPause,
    Play,
    Pause,
    Stop,
    Forward,
    Rewind,
    Next,
    Previous,
    VolumeUp,
    VolumeDown,
    Mute,
    ChannelUp,
    ChannelDown,
    Guide,
    Info,
    Captions,
    Search,
    Power,
    Backspace,
}

/// A connection to a TV. One thread listens while another presses keys.
trait Session: Send + Sync {
    /// Ends it when shut down, if it's one connection all the time.
    fn socket(&self) -> Option<&TcpStream>;
    /// Presses a key or lets go of it.
    fn key(&self, key: &'static str, down: bool) -> io::Result<()>;
    /// Called often, to test the connection now and then.
    fn test(&self) -> io::Result<()>;
    /// Reads until it ends, or `over` says so.
    fn listen(&self, over: &dyn Fn() -> bool) -> Result<(), TvError>;
    /// The password the TV gave, if it did.
    fn token(&self) -> Option<&str> {
        None
    }
}

/// The TVs' passwords, by their id.
#[derive(Debug, Clone)]
pub struct Tokens(PathBuf);

// =============================================================================
// Helpers
// =============================================================================

fn refused(why: &str) -> TvError {
    TvError::Other(why.to_owned())
}

/// A wait that ended without anything, in words.
fn no_answer(e: io::Error) -> TvError {
    match e.kind() {
        ErrorKind::WouldBlock | ErrorKind::TimedOut => {
            refused("nobody allowed it on the TV in time")
        }
        _ => e.into(),
    }
}

/// What `button` is on a TV's remote.
fn key(button: Button) -> Option<Key> {
    Some(match button {
        Button::Key(key) => match key {
            0x28 | 0x58 => Key::Select, // Enter
            0x29 => Key::Back,
            0x2A => Key::Backspace,
            0x2C => Key::PlayPause, // Space
            0x4F => Key::Right,
            0x50 => Key::Left,
            0x51 => Key::Down,
            0x52 => Key::Up,
            0xE3 | 0xE7 => Key::Home,
            _ => return None,
        },
        Button::Media(usage) => match usage {
            0x30 | 0x34 => Key::Power,
            media::MENU => Key::Menu,
            media::SELECT => Key::Select,
            0x42 => Key::Up,
            0x43 => Key::Down,
            0x44 => Key::Left,
            0x45 => Key::Right,
            0x46 | media::BACK => Key::Back,
            0x60 => Key::Info,
            0x61 => Key::Captions,
            0x8D => Key::Guide,
            0x9C => Key::ChannelUp,
            0x9D => Key::ChannelDown,
            0xB0 => Key::Play,
            0xB1 => Key::Pause,
            media::FORWARD => Key::Forward,
            media::REWIND => Key::Rewind,
            0xB5 => Key::Next,
            0xB6 => Key::Previous,
            0xB7 => Key::Stop,
            media::PLAY_PAUSE => Key::PlayPause,
            media::MUTE => Key::Mute,
            media::VOLUME_UP => Key::VolumeUp,
            media::VOLUME_DOWN => Key::VolumeDown,
            media::SEARCH => Key::Search,
            media::HOME => Key::Home,
            _ => return None,
        },
        _ => return None,
    })
}

/// Keys that go on while they are held.
fn repeats(key: Key) -> bool {
    use Key::{Backspace, ChannelDown, ChannelUp, Down, Left, Right, Up, VolumeDown, VolumeUp};
    matches!(
        key,
        Up | Down | Left | Right | VolumeUp | VolumeDown | ChannelUp | ChannelDown | Backspace
    )
}

/// The encrypted connection to `host`'s `port`, whoever it is: these TVs'
/// certificates say nothing.
fn encrypted(host: IpAddr, port: u16) -> Result<Duplex, TvError> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = Pinned {
        fingerprint: None,
        provider: provider.clone(),
    };
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous() // rustls' word for a verifier of one's own
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    let connection = ClientConnection::new(Arc::new(config), host.into())?;
    let socket = TcpStream::connect_timeout(&(host, port).into(), CONNECT_WITHIN)?;
    socket.set_nodelay(true)?;
    socket.set_read_timeout(Some(ANSWER_WITHIN))?;
    socket.set_write_timeout(Some(ANSWER_WITHIN))?;
    let mut stream = StreamOwned::new(connection, socket);
    while stream.conn.is_handshaking() {
        stream.conn.complete_io(&mut stream.sock)?;
    }
    Ok(Duplex::encrypted(stream))
}

/// For the questions and keys that go by HTTP.
fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(CONNECT_WITHIN))
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false) // the answer says why
        .build()
        .into()
}

/// A page of `host`.
fn page(agent: &ureq::Agent, host: IpAddr, port: u16, path: &str) -> io::Result<String> {
    let url = format!("http://{}{path}", std::net::SocketAddr::new(host, port));
    let mut answer = agent.get(&url).call().map_err(ureq::Error::into_io)?;
    if answer.status() != 200 {
        let status = answer.status().as_u16();
        return Err(io::Error::other(format!("it answered with error {status}")));
    }
    let body = answer.body_mut().with_config().limit(MOST_ANSWER);
    body.read_to_string().map_err(ureq::Error::into_io)
}

/// What is between `<name>` and its end in `xml`.
fn element<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let (_, after) = xml.split_once(&format!("<{name}>"))?;
    let (inside, _) = after.split_once(&format!("</{name}>"))?;
    Some(inside.trim())
}

/// A name or id that a TV said, without what has no place in one.
fn clean(text: &str) -> String {
    let kept = text.trim().chars().filter(|c| !c.is_control());
    kept.take(64).collect()
}

/// A TV's id and name, if it has an id.
fn who(id: Option<&str>, name: Option<&str>, brand: &str) -> Option<Who> {
    let id = id.map(clean).filter(|id| !id.is_empty())?;
    let name = name.map(clean).filter(|name| !name.is_empty());
    Some(Who {
        id,
        name: name.unwrap_or_else(|| brand.to_owned()),
    })
}

/// A header's value in an answer to a search.
fn header<'a>(answer: &'a str, name: &str) -> Option<&'a str> {
    let mut all = answer.lines().filter_map(|line| line.split_once(':'));
    all.find(|(key, _)| key.trim().eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim())
}

/// What answers on the home network when asked for `service` (SSDP): each
/// one's address, and where it says it's described.
fn look_for(service: &str) -> io::Result<BTreeMap<IpAddr, Option<String>>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    let question = format!(
        "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\n\
         MX: 1\r\nST: {service}\r\n\r\n"
    );
    let started = Instant::now();
    let mut asked = 0;
    let mut found = BTreeMap::new();
    let mut packet = [0; 2048];
    while started.elapsed() < SEARCH && found.len() < MOST_FOUND {
        // Twice, in case the first is lost.
        if asked < 2 && started.elapsed() >= Duration::from_millis(700) * asked {
            asked += 1;
            socket.send_to(question.as_bytes(), SSDP)?;
        }
        socket.set_read_timeout(Some(Duration::from_millis(200)))?;
        // An error is a quiet moment.
        if let Ok((length, from)) = socket.recv_from(&mut packet) {
            let answer = String::from_utf8_lossy(&packet[..length]);
            let about = header(&answer, "LOCATION").map(str::to_owned);
            found.entry(from.ip()).or_insert(about);
        }
    }
    Ok(found)
}

impl Brand {
    /// Whether its TVs have something for `button`.
    #[must_use]
    pub fn has(self, button: Button) -> bool {
        key(button).is_some_and(|key| {
            let toggled = key == Key::PlayPause && self.code(Key::Play).is_some();
            toggled || self.code(key).is_some()
        })
    }

    /// What to ask the home network for.
    fn service(self) -> &'static str {
        match self {
            Self::Samsung => "urn:samsung.com:device:RemoteControlReceiver:1",
            Self::Lg => "urn:lge-com:service:webos-second-screen:1",
            Self::Hisense => "urn:schemas-upnp-org:device:MediaRenderer:1",
            Self::Roku => "roku:ecp",
        }
    }

    /// Which TV is at `host`. `about`: where a search says it's described.
    fn who(self, host: IpAddr, about: Option<&str>) -> Result<Who, TvError> {
        let agent = agent();
        match self {
            Self::Samsung => samsung::who(&agent, host).map(|(who, _)| who),
            Self::Lg => lg::who(host),
            Self::Hisense => hisense::who(&agent, host, about),
            Self::Roku => roku::who(&agent, host),
        }
    }

    fn code(self, key: Key) -> Option<&'static str> {
        match self {
            Self::Samsung => samsung::code(key),
            Self::Lg => lg::code(key),
            Self::Hisense => hisense::code(key),
            Self::Roku => roku::code(key),
        }
    }

    /// Whether the TV itself goes on while a key is held.
    fn holds(self) -> bool {
        matches!(self, Self::Samsung | Self::Roku)
    }

    /// Connects to the TV at `host`. `new`: somebody is there to allow it.
    fn connect(
        self,
        host: IpAddr,
        me: &Me,
        token: Option<&str>,
        new: bool,
    ) -> Result<Box<dyn Session>, TvError> {
        Ok(match self {
            Self::Samsung => Box::new(samsung::Remote::connect(host, me, token, new)?),
            Self::Lg => Box::new(lg::Remote::connect(host, token, new)?),
            Self::Hisense => Box::new(hisense::Remote::connect(host, me)?),
            Self::Roku => Box::new(roku::Remote::connect(host)?),
        })
    }
}

impl Tokens {
    /// Those in folder `secrets`.
    #[must_use]
    pub fn of(secrets: &Path) -> Self {
        Self(secrets.join(FILE))
    }

    fn all(&self) -> io::Result<BTreeMap<String, String>> {
        match private_files::read_to_string(&self.0) {
            Ok(text) => serde_json::from_str(&text).map_err(io::Error::other),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(e),
        }
    }

    fn get(&self, id: &str) -> Option<String> {
        let all = self.all().unwrap_or_else(|e| {
            warn!("the TVs' passwords can't be read: {e}");
            BTreeMap::new()
        });
        all.get(id).cloned()
    }

    fn set(&self, id: &str, token: &str) -> io::Result<()> {
        /// Two TVs may say theirs at once.
        static WRITING: Mutex<()> = Mutex::new(());
        let _writing = lock(&WRITING);
        let mut all = self.all()?;
        if all.get(id).is_some_and(|before| before == token) {
            return Ok(());
        }
        all.insert(id.to_owned(), token.to_owned());
        let text = serde_json::to_string(&all).map_err(io::Error::other)?;
        private_files::write_private(&self.0, text.as_bytes())
    }
}

// =============================================================================
// Public API
// =============================================================================

/// The `brand`'s TVs that answer now. Takes some seconds.
///
/// # Errors
/// The network can't be asked.
pub fn search(brand: Brand) -> io::Result<BTreeMap<IpAddr, Who>> {
    let found = look_for(brand.service())?;
    Ok(thread::scope(|scope| {
        let asking = found.iter().map(|(host, about)| {
            let asked = scope.spawn(move || brand.who(*host, about.as_deref()).ok());
            (*host, asked)
        });
        let asking: Vec<_> = asking.collect();
        let each = asking.into_iter();
        each.filter_map(|(host, asked)| Some((host, asked.join().ok()??)))
            .collect()
    }))
}

/// Pairs with the TV at `host`, which may ask on its screen: that is waited
/// for. Not for Hisense, which may want a code: [`HisensePairing`].
///
/// # Errors
/// It can't be reached, or nobody allowed it.
pub fn pair(brand: Brand, host: IpAddr, me: &Me, tokens: &Tokens) -> Result<Who, TvError> {
    let who = brand.who(host, None)?;
    let session = brand.connect(host, me, tokens.get(&who.id).as_deref(), true)?;
    if let Some(token) = session.token() {
        tokens.set(&who.id, token)?;
    }
    Ok(who)
}

/// Connects to the TV at `host` whose id is `id`, as [`Link::open`] does to
/// other boxes.
///
/// # Errors
/// No thread could be started.
pub fn open(
    brand: Brand,
    mut host: IpAddr,
    me: Me,
    id: String,
    tokens: Tokens,
    changed: impl Fn() + Send + 'static,
    moved: impl Fn(IpAddr) + Send + 'static,
) -> io::Result<Link> {
    let reach = move |state: &LinkState| {
        let connect = |host: IpAddr, about: Option<&str>| {
            if brand.who(host, about)?.id != id {
                return Err(refused("another TV is at its address"));
            }
            let session = brand.connect(host, &me, tokens.get(&id).as_deref(), false)?;
            if let Some(Err(e)) = session.token().map(|token| tokens.set(&id, token)) {
                warn!("the TV's password can't be kept: {e}");
            }
            let socket = session.socket().map(TcpStream::try_clone).transpose()?;
            Ok((session, socket))
        };
        let why = match connect(host, None) {
            Ok(reached) => return Ok(reached),
            Err(why) => why,
        };
        for (other, about) in look_for(brand.service())? {
            if state.is_over() {
                break;
            }
            if other == host {
                continue;
            }
            if let Ok(reached) = connect(other, about.as_deref()) {
                info!("TV: it has another address now");
                host = other;
                moved(other);
                return Ok(reached);
            }
        }
        Err(why)
    };
    Link::start(changed, reach, move |session, keys, state, changed| {
        talk(brand, session.as_ref(), keys, state, changed)
    })
}

/// One connection: a thread listens; this one sends the keys.
fn talk(
    brand: Brand,
    session: &dyn Session,
    keys: &mpsc::Receiver<Held>,
    state: &LinkState,
    changed: &dyn Fn(),
) -> Result<(), TvError> {
    let done = AtomicBool::new(false);
    state.ready.store(true, Ordering::Release);
    *lock(&state.problem) = None;
    info!("{brand:?} TV: connected over the home network");
    thread::scope(|scope| {
        let listening = scope.spawn(|| {
            let over = || state.is_over() || done.load(Ordering::Acquire);
            let ended = session.listen(&over);
            done.store(true, Ordering::Release);
            ended
        });
        let mut playing = true;
        // A key that is held, and since when.
        let mut held: Option<(&'static str, Instant)> = None;
        let code =
            |button| key(button).filter(|key| brand.code(*key).is_some() || *key == Key::PlayPause);
        let sent = pass_on(keys, state, changed, &done, code, |pressed| {
            let Some((key, down)) = pressed else {
                if let Some((code, _)) = held.filter(|(_, since)| since.elapsed() >= REPEAT_AFTER) {
                    session.key(code, true)?;
                }
                return session.test();
            };
            // Most have a key for each, and say nothing of what plays.
            let key = if key == Key::PlayPause && brand.code(key).is_none() {
                if down {
                    playing = !playing;
                }
                if playing {
                    Key::Play
                } else {
                    Key::Pause
                }
            } else {
                key
            };
            let Some(code) = brand.code(key) else {
                return Ok(());
            };
            if brand.holds() {
                return session.key(code, down);
            }
            held = None;
            if !down {
                return Ok(());
            }
            held = repeats(key).then(|| (code, Instant::now()));
            session.key(code, true)
        });
        done.store(true, Ordering::Release);
        if let Some(socket) = session.socket().filter(|_| sent.is_err()) {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
        let ended = listening.join();
        let ended = ended.unwrap_or_else(|_| Err(io::Error::other("it failed").into()));
        sent.map_err(TvError::from).and(ended)
    })
}

#[cfg(test)]
mod tests;
