//! Samsung TVs since 2016 (Tizen): a WebSocket, as their Smart View app has.
//! What is known is from <https://github.com/xchwarze/samsung-tv-ws-api>.

use std::io;
use std::net::{IpAddr, TcpStream};
use std::sync::Mutex;
use std::time::Instant;

use serde_json::{json, Value};

use super::super::ws::{base64, Unread, WebSocket};
use super::{
    encrypted, no_answer, page, refused, Duplex, Key, Me, Session, TvError, Who, ALLOW_WITHIN,
    SILENCE, TEST_EVERY,
};
use crate::tv_net::lock;

/// Where the TV describes itself, and where its remote is: TVs until about
/// 2017 have only the first, and no password.
pub(super) const PORT: u16 = 8001;
pub(super) const SAFE_PORT: u16 = 8002;

pub(super) struct Remote {
    socket: WebSocket,
    unread: Mutex<Unread>,
    token: Option<String>,
    tested: Mutex<Instant>,
}

/// Which TV it is, and whether its remote is the encrypted one.
pub(super) fn who(agent: &ureq::Agent, host: IpAddr) -> Result<(Who, bool), TvError> {
    let about = page(agent, host, PORT, "/api/v2/")?;
    read_who(&about).ok_or_else(|| refused("it isn't a Samsung TV of 2016 or later"))
}

pub(super) fn read_who(about: &str) -> Option<(Who, bool)> {
    let about: Value = serde_json::from_str(about).ok()?;
    let device = &about["device"];
    let id = device["duid"].as_str().or(device["id"].as_str());
    let name = device["name"].as_str().or(about["name"].as_str());
    let safe = device["TokenAuthSupport"] == "true" || device["TokenAuthSupport"] == true;
    Some((super::who(id, name, "Samsung TV")?, safe))
}

/// As it is in an address.
fn escaped(text: &str) -> String {
    let each = text.bytes().map(|b| match b {
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => char::from(b).to_string(),
        _ => format!("%{b:02X}"),
    });
    each.collect()
}

/// What the TV says first: `None` if that isn't an answer yet, else its
/// password, if it gives one.
pub(super) fn let_in(said: &str) -> Option<Result<Option<String>, TvError>> {
    let said: Value = serde_json::from_str(said).ok()?;
    match said["event"].as_str()? {
        "ms.channel.connect" => {
            let token = &said["data"]["token"];
            let token = token.as_str().map(str::to_owned);
            let token = token.or(said["data"]["token"].as_u64().map(|t| t.to_string()));
            Some(Ok(token))
        }
        "ms.channel.unauthorized" => Some(Err(refused(
            "it doesn't allow this server. On the TV, look in Settings → General → External \
             Device Manager → Device Connection Manager",
        ))),
        "ms.channel.timeOut" => Some(Err(refused("nobody allowed it on the TV in time"))),
        "ms.error" => Some(Err(refused(
            "it has an older remote, which Blueteeth can't use",
        ))),
        _ => None,
    }
}

impl Remote {
    pub(super) fn connect(
        host: IpAddr,
        me: &Me,
        token: Option<&str>,
        new: bool,
    ) -> Result<Self, TvError> {
        let (_, safe) = who(&super::agent(), host)?;
        let connection = if safe {
            encrypted(host, SAFE_PORT)?
        } else {
            Duplex::plain((host, PORT).into())?
        };
        if safe && token.is_none() && !new {
            return Err(refused("pair it again"));
        }
        Self::over(connection, host, me, token.filter(|_| safe), new)
    }

    pub(super) fn over(
        connection: Duplex,
        host: IpAddr,
        me: &Me,
        token: Option<&str>,
        new: bool,
    ) -> Result<Self, TvError> {
        let name = escaped(&base64(me.name.as_bytes()));
        let mut path = format!("/api/v2/channels/samsung.remote.control?name={name}");
        if let Some(token) = token {
            path += "&token=";
            path += &escaped(token);
        }
        let (socket, mut unread) = WebSocket::start(connection, &host.to_string(), &path)?;
        if new {
            socket.patience(ALLOW_WITHIN)?;
        }
        let token = loop {
            let said = socket.hear(&mut unread).map_err(no_answer)?;
            if let Some(answer) = let_in(&said) {
                break answer?;
            }
        };
        socket.patience(SILENCE)?;
        Ok(Self {
            socket,
            unread: Mutex::new(unread),
            token,
            tested: Mutex::new(Instant::now()),
        })
    }
}

impl Session for Remote {
    fn socket(&self) -> Option<&TcpStream> {
        Some(self.socket.connection().socket())
    }

    fn key(&self, key: &'static str, down: bool) -> io::Result<()> {
        let press = json!({
            "method": "ms.remote.control",
            "params": {
                "Cmd": if down { "Press" } else { "Release" },
                "DataOfCmd": key,
                "Option": "false",
                "TypeOfRemote": "SendRemoteKey",
            },
        });
        self.socket.say(&press.to_string())
    }

    fn test(&self) -> io::Result<()> {
        let mut tested = lock(&self.tested);
        if tested.elapsed() < TEST_EVERY {
            return Ok(());
        }
        *tested = Instant::now();
        self.socket.ping()
    }

    fn listen(&self, over: &dyn Fn() -> bool) -> Result<(), TvError> {
        let mut unread = lock(&self.unread);
        while !over() {
            self.socket.hear(&mut unread)?;
        }
        Ok(())
    }

    fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }
}

pub(super) fn code(key: Key) -> Option<&'static str> {
    Some(match key {
        Key::Up => "KEY_UP",
        Key::Down => "KEY_DOWN",
        Key::Left => "KEY_LEFT",
        Key::Right => "KEY_RIGHT",
        Key::Select => "KEY_ENTER",
        Key::Back => "KEY_RETURN",
        Key::Home => "KEY_HOME",
        Key::Menu => "KEY_MENU",
        Key::Play => "KEY_PLAY",
        Key::Pause => "KEY_PAUSE",
        Key::Stop => "KEY_STOP",
        Key::Forward => "KEY_FF",
        Key::Rewind => "KEY_REWIND",
        Key::VolumeUp => "KEY_VOLUP",
        Key::VolumeDown => "KEY_VOLDOWN",
        Key::Mute => "KEY_MUTE",
        Key::ChannelUp => "KEY_CHUP",
        Key::ChannelDown => "KEY_CHDOWN",
        Key::Guide => "KEY_GUIDE",
        Key::Info => "KEY_INFO",
        Key::Captions => "KEY_CAPTION",
        Key::Power => "KEY_POWER",
        Key::PlayPause | Key::Next | Key::Previous | Key::Search | Key::Backspace => return None,
    })
}
