//! Hisense TVs with VIDAA: MQTT with the TV as the broker, as their remote app
//! has. What is known is from <https://github.com/Krazy998/mqtt-hisensetv>.
//!
//! Only TVs that let in any app. Newer ones want a certificate with a private
//! key from inside the maker's app, which isn't ours to have. Those with
//! Google TV, Roku or Fire TV are reached as such.

use std::io::{self, ErrorKind};
use std::net::{IpAddr, TcpStream};
use std::sync::Mutex;
use std::time::Instant;

use serde_json::json;

use super::{
    element, encrypted, page, refused, Duplex, Key, Me, Session, TvError, Who, SILENCE, TEST_EVERY,
};
use crate::tv_net::{lock, ANSWER_WITHIN};

const PORT: u16 = 36669;
/// Where most of them describe themselves, for one whose address was typed.
const ABOUT: (u16, &str) = (38400, "/MediaServer/rendererdevicedesc.xml");
/// The same in every TV, and published long ago: no secret.
const USER: &str = "hisenseservice";
const PASSWORD: &str = "multimqttservice";

/// The longest message taken.
const MOST: usize = 256 * 1024;

/// Kinds of MQTT packets (version 3.1.1), with their flags.
mod packet {
    pub const CONNECT: u8 = 0x10;
    pub const CONNECTED: u8 = 0x20;
    pub const PUBLISH: u8 = 0x30;
    pub const SUBSCRIBE: u8 = 0x82;
    pub const PING: u8 = 0xC0;
}

/// A connection to the TV's broker, and what was read from it and not used.
struct Broker {
    connection: Duplex,
    unread: Vec<u8>,
    id: String,
}

/// A TV that may show a code.
pub struct Pairing {
    broker: Broker,
    who: Who,
    code: bool,
}

pub(super) struct Remote {
    broker: Mutex<Vec<u8>>,
    connection: Duplex,
    id: String,
    tested: Mutex<Instant>,
}

fn text(text: &str, out: &mut Vec<u8>) {
    let length = u16::try_from(text.len()).unwrap_or(0);
    out.extend(length.to_be_bytes());
    out.extend_from_slice(&text.as_bytes()[..length.into()]);
}

fn whole_packet(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![kind];
    let mut left = body.len();
    loop {
        let low = u8::try_from(left & 0x7F).unwrap_or(0);
        left >>= 7;
        out.push(if left > 0 { low | 0x80 } else { low });
        if left == 0 {
            break;
        }
    }
    out.extend_from_slice(body);
    out
}

pub(super) fn publish(topic: &str, message: &str) -> Vec<u8> {
    let mut body = Vec::new();
    text(topic, &mut body);
    body.extend_from_slice(message.as_bytes());
    whole_packet(packet::PUBLISH, &body)
}

/// The packet at the front of `bytes`, if it's all there: its kind, its body,
/// and how long it is.
pub(super) fn first(bytes: &[u8]) -> io::Result<Option<(u8, &[u8], usize)>> {
    let Some((kind, rest)) = bytes.split_first() else {
        return Ok(None);
    };
    let mut length = 0;
    for (at, byte) in rest.iter().take(4).enumerate() {
        length |= usize::from(byte & 0x7F) << (7 * at);
        if byte & 0x80 == 0 {
            if length > MOST {
                break;
            }
            let body = rest.get(at + 1..at + 1 + length);
            return Ok(body.map(|body| (*kind, body, at + 2 + length)));
        }
    }
    if rest.len() < 4 && length <= MOST {
        return Ok(None);
    }
    let long = "its message is too long";
    Err(io::Error::new(ErrorKind::InvalidData, long))
}

/// A published message's topic and text. It may have a number between them.
fn published(kind: u8, body: &[u8]) -> Option<(String, String)> {
    let (length, rest) = body.split_first_chunk()?;
    let (topic, mut rest) = rest.split_at_checked(u16::from_be_bytes(*length).into())?;
    if kind & 0x06 != 0 {
        rest = rest.get(2..)?;
    }
    let text = |bytes| String::from_utf8_lossy(bytes).into_owned();
    Some((text(topic), text(rest)))
}

impl Broker {
    fn connect(host: IpAddr, me: &Me) -> Result<Self, TvError> {
        // Older ones don't encrypt.
        let plain = Duplex::plain((host, PORT).into())?;
        match Self::over(plain, me) {
            Ok(broker) => Ok(broker),
            Err(e @ TvError::Other(_)) => Err(e),
            Err(_) => Self::over(encrypted(host, PORT)?, me).map_err(|_| {
                refused(
                    "it lets in only Hisense's own app, as newer VIDAA TVs do. If it has Google \
                     TV, Roku or Fire TV, add it as that",
                )
            }),
        }
    }

    fn over(connection: Duplex, me: &Me) -> Result<Self, TvError> {
        let mut body = Vec::new();
        text("MQTT", &mut body);
        // Version 3.1.1, a name and a password, and a fresh start; silent for
        // a minute at most.
        body.extend([4, 0xC2, 0, 60]);
        text(&me.id, &mut body);
        text(USER, &mut body);
        text(PASSWORD, &mut body);
        connection.send(&whole_packet(packet::CONNECT, &body))?;
        let mut broker = Self {
            connection,
            unread: Vec::new(),
            id: me.id.clone(),
        };
        let (kind, body) = broker.next()?;
        if kind != packet::CONNECTED {
            return Err(io::Error::from(ErrorKind::InvalidData).into());
        }
        if body.get(1) != Some(&0) {
            return Err(refused("it doesn't take the usual password"));
        }
        let mut body = vec![0, 1];
        text("/remoteapp/mobile/#", &mut body);
        body.push(0);
        let subscribe = whole_packet(packet::SUBSCRIBE, &body);
        broker.connection.send(&subscribe)?;
        Ok(broker)
    }

    fn next(&mut self) -> io::Result<(u8, Vec<u8>)> {
        loop {
            if let Some((kind, body, length)) = first(&self.unread)? {
                let body = body.to_vec();
                self.unread.drain(..length);
                return Ok((kind, body));
            }
            self.connection.read(&mut self.unread)?;
        }
    }

    fn act(&self, action: &str, message: &str) -> io::Result<()> {
        let topic = format!("/remoteapp/tv/ui_service/{}/actions/{action}", self.id);
        self.connection.send(&publish(&topic, message))
    }

    /// Waits for what `wanted` makes of a message, for some seconds.
    fn wait<T>(&mut self, wanted: impl Fn(&str, &str) -> Option<T>) -> Result<Option<T>, TvError> {
        let until = Instant::now() + ANSWER_WITHIN;
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            self.connection
                .patience(left.max(std::time::Duration::from_millis(10)))?;
            let (kind, body) = match self.next() {
                Ok(next) => next,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => break,
                Err(e) => return Err(e.into()),
            };
            let said = (kind & 0xF0 == packet::PUBLISH).then(|| published(kind, &body));
            if let Some(found) = said
                .flatten()
                .and_then(|(topic, said)| wanted(&topic, &said))
            {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }
}

pub(super) fn who(agent: &ureq::Agent, host: IpAddr, about: Option<&str>) -> Result<Who, TvError> {
    // Only from the TV itself, whatever it says.
    let there = about.and_then(|about| {
        let (at, path) = about.strip_prefix("http://")?.split_once('/')?;
        let (is, port) = at.rsplit_once(':').unwrap_or((at, "80"));
        let itself = is.parse().is_ok_and(|is: IpAddr| is == host);
        let port = port.parse().ok().filter(|_| itself)?;
        Some((port, format!("/{path}")))
    });
    let (port, path) = there.unwrap_or((ABOUT.0, ABOUT.1.to_owned()));
    let about = page(agent, host, port, &path)?;
    read_who(&about).ok_or_else(|| refused("it isn't a Hisense TV with VIDAA"))
}

pub(super) fn read_who(about: &str) -> Option<Who> {
    let low = about.to_lowercase();
    if !low.contains("vidaa") && !low.contains("hisense") {
        return None;
    }
    let name = element(about, "friendlyName");
    super::who(element(about, "UDN"), name, "Hisense TV")
}

impl Pairing {
    /// Asks the TV at `host` in. It may show a code.
    ///
    /// # Errors
    /// It can't be reached, or won't.
    pub fn start(host: IpAddr, me: &Me) -> Result<Self, TvError> {
        let who = who(&super::agent(), host, None)?;
        Self::with(Broker::connect(host, me)?, who)
    }

    fn with(mut broker: Broker, who: Who) -> Result<Self, TvError> {
        broker.act("gettvstate", "")?;
        let asks = format!(
            "/remoteapp/mobile/{}/ui_service/data/authentication",
            broker.id
        );
        // It says how it is, or asks for the code it shows.
        let code = broker.wait(|topic, _| {
            if topic == asks {
                Some(true)
            } else {
                topic.ends_with("/ui_service/state").then_some(false)
            }
        })?;
        let code = code.ok_or_else(|| refused("it doesn't answer this remote"))?;
        Ok(Self { broker, who, code })
    }

    /// Whether it shows a code.
    #[must_use]
    pub fn wants_code(&self) -> bool {
        self.code
    }

    /// Which TV it is.
    #[must_use]
    pub fn who(&self) -> &Who {
        &self.who
    }

    /// The code it shows was typed.
    ///
    /// # Errors
    /// [`TvError::WrongCode`], with which it can be tried again, or it's gone.
    pub fn finish(&mut self, code: &str) -> Result<(), TvError> {
        let code = code.trim();
        if code.len() != 4 || !code.bytes().all(|b| b.is_ascii_digit()) {
            return Err(TvError::WrongCode);
        }
        let code = json!({ "authNum": code }).to_string();
        self.broker.act("authenticationcode", &code)?;
        let answers = format!(
            "/remoteapp/mobile/{}/ui_service/data/authenticationcode",
            self.broker.id
        );
        let right = self.broker.wait(|topic, said| {
            let said: serde_json::Value = serde_json::from_str(said).unwrap_or_default();
            (topic == answers).then(|| said["result"] == 1)
        })?;
        match right {
            Some(true) => Ok(()),
            Some(false) => Err(TvError::WrongCode),
            None => Err(refused("it didn't say if that was the code")),
        }
    }
}

impl Remote {
    pub(super) fn connect(host: IpAddr, me: &Me) -> Result<Self, TvError> {
        Self::with(Broker::connect(host, me)?)
    }

    fn with(broker: Broker) -> Result<Self, TvError> {
        broker.connection.patience(SILENCE)?;
        Ok(Self {
            broker: Mutex::new(broker.unread),
            connection: broker.connection,
            id: broker.id,
            tested: Mutex::new(Instant::now()),
        })
    }

    #[cfg(test)]
    pub(super) fn over(connection: Duplex, me: &Me) -> Result<Self, TvError> {
        Self::with(Broker::over(connection, me)?)
    }
}

#[cfg(test)]
impl Pairing {
    pub(super) fn over(connection: Duplex, me: &Me, who: Who) -> Result<Self, TvError> {
        Self::with(Broker::over(connection, me)?, who)
    }
}

impl Session for Remote {
    fn socket(&self) -> Option<&TcpStream> {
        Some(self.connection.socket())
    }

    fn key(&self, key: &'static str, _down: bool) -> io::Result<()> {
        let topic = format!("/remoteapp/tv/remote_service/{}/actions/sendkey", self.id);
        self.connection.send(&publish(&topic, key))
    }

    fn test(&self) -> io::Result<()> {
        let mut tested = lock(&self.tested);
        if tested.elapsed() < TEST_EVERY {
            return Ok(());
        }
        *tested = Instant::now();
        self.connection.send(&whole_packet(packet::PING, &[]))
    }

    fn listen(&self, over: &dyn Fn() -> bool) -> Result<(), TvError> {
        let mut unread = lock(&self.broker);
        while !over() {
            while let Some((_, _, length)) = first(&unread)? {
                unread.drain(..length); // nothing it says is needed
            }
            self.connection.read(&mut unread)?;
        }
        Ok(())
    }
}

pub(super) fn code(key: Key) -> Option<&'static str> {
    Some(match key {
        Key::Up => "KEY_UP",
        Key::Down => "KEY_DOWN",
        Key::Left => "KEY_LEFT",
        Key::Right => "KEY_RIGHT",
        Key::Select => "KEY_OK",
        Key::Back => "KEY_RETURNS",
        Key::Home => "KEY_HOME",
        Key::Menu => "KEY_MENU",
        Key::Play => "KEY_PLAY",
        Key::Pause => "KEY_PAUSE",
        Key::Stop => "KEY_STOP",
        Key::Forward => "KEY_FORWARDS",
        Key::Rewind => "KEY_BACK",
        Key::VolumeUp => "KEY_VOLUMEUP",
        Key::VolumeDown => "KEY_VOLUMEDOWN",
        Key::Mute => "KEY_MUTE",
        Key::Captions => "KEY_SUBTITLE",
        Key::Power => "KEY_POWER",
        Key::PlayPause
        | Key::Next
        | Key::Previous
        | Key::ChannelUp
        | Key::ChannelDown
        | Key::Guide
        | Key::Info
        | Key::Search
        | Key::Backspace => return None,
    })
}
