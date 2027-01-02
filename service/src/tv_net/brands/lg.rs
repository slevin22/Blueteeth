//! LG TVs (webOS): a WebSocket for asking, and another for the remote's keys.
//! Registering is as LG's Connect SDK does it; the rest is from
//! <https://github.com/home-assistant-libs/aiowebostv>.

use std::io;
use std::net::{IpAddr, TcpStream};
use std::sync::Mutex;
use std::thread;
use std::time::Instant;

use serde_json::{json, Value};

use super::super::ws::{Unread, WebSocket};
use super::{
    encrypted, no_answer, refused, Duplex, Key, Session, TvError, Who, ALLOW_WITHIN, SILENCE,
    TEST_EVERY,
};
use crate::tv_net::lock;

const PORT: u16 = 3001;
const REGISTER: &str = "register";
const POINTER: &str = "pointer";

pub(super) struct Remote {
    main: WebSocket,
    keys: WebSocket,
    unread: Mutex<(Unread, Unread)>,
    token: Option<String>,
    tested: Mutex<Instant>,
}

struct Asking {
    socket: WebSocket,
    unread: Unread,
}

impl Asking {
    fn start(connection: Duplex, host: IpAddr) -> io::Result<Self> {
        let (socket, unread) = WebSocket::start(connection, &host.to_string(), "/")?;
        Ok(Self { socket, unread })
    }

    /// The next answer to `id`: its kind, and what it says.
    fn answer(&mut self, id: &str) -> Result<(String, Value), TvError> {
        loop {
            let said = self.socket.hear(&mut self.unread)?;
            let Ok(mut said) = serde_json::from_str::<Value>(&said) else {
                continue;
            };
            let kind = said["type"].as_str().unwrap_or_default().to_owned();
            if said["id"] == id || kind == id {
                return Ok((kind, said["payload"].take()));
            }
        }
    }

    fn who(&mut self) -> Result<Who, TvError> {
        let hello = json!({ "id": "hello", "type": "hello", "payload": {} });
        self.socket.say(&hello.to_string())?;
        let (_, about) = self.answer("hello")?;
        let id = about["deviceUUID"].as_str();
        super::who(id, None, "LG TV").ok_or_else(|| refused("it doesn't say which TV it is"))
    }

    /// Returns the password it gives.
    fn register(&mut self, token: Option<&str>, new: bool) -> Result<Option<String>, TvError> {
        let mut about = json!({
            "forcePairing": false,
            "pairingType": "PROMPT",
            "manifest": {
                "manifestVersion": 1,
                "appId": "blueteeth",
                "localizedAppNames": { "": "Blueteeth" },
                "permissions": [
                    "CONTROL_MOUSE_AND_KEYBOARD", "CONTROL_INPUT_TEXT", "CONTROL_INPUT_TV",
                    "CONTROL_INPUT_MEDIA_PLAYBACK", "CONTROL_AUDIO", "CONTROL_POWER",
                ],
            },
        });
        if let Some(token) = token {
            about["client-key"] = json!(token);
        }
        let ask = json!({ "id": REGISTER, "type": REGISTER, "payload": about });
        self.socket.say(&ask.to_string())?;
        loop {
            let (kind, said) = self.answer(REGISTER).map_err(|e| match e {
                TvError::Io(e) => no_answer(e),
                e => e,
            })?;
            match kind.as_str() {
                "registered" => return Ok(said["client-key"].as_str().map(str::to_owned)),
                "error" => return Err(refused("it doesn't allow this server. Pair it again")),
                // It asks on its screen.
                _ if said["pairingType"] == "PROMPT" => {
                    if !new {
                        return Err(refused("it forgot this server. Pair it again"));
                    }
                    self.socket.patience(ALLOW_WITHIN)?;
                }
                _ => {}
            }
        }
    }

    /// Where the keys go.
    fn pointer(&mut self) -> Result<String, TvError> {
        let uri = "ssap://com.webos.service.networkinput/getPointerInputSocket";
        let ask = json!({ "id": POINTER, "type": "request", "uri": uri, "payload": {} });
        self.socket.say(&ask.to_string())?;
        let (_, said) = self.answer(POINTER)?;
        let path = said["socketPath"].as_str().and_then(path_of);
        path.ok_or_else(|| refused("it doesn't let its keys be pressed"))
    }
}

/// The path of an address: only that is taken from what the TV says, so the
/// keys go to no other host.
pub(super) fn path_of(address: &str) -> Option<String> {
    let (_, rest) = address.split_once("://")?;
    let path = &rest[rest.find('/')?..];
    let fits = path.bytes().all(|b| b.is_ascii_graphic());
    fits.then(|| path.to_owned())
}

pub(super) fn who(host: IpAddr) -> Result<Who, TvError> {
    Asking::start(encrypted(host, PORT)?, host)?.who()
}

impl Remote {
    pub(super) fn connect(host: IpAddr, token: Option<&str>, new: bool) -> Result<Self, TvError> {
        Self::over(&|| encrypted(host, PORT), host, token, new)
    }

    pub(super) fn over(
        connect: &dyn Fn() -> Result<Duplex, TvError>,
        host: IpAddr,
        token: Option<&str>,
        new: bool,
    ) -> Result<Self, TvError> {
        let mut asking = Asking::start(connect()?, host)?;
        let token = asking.register(token, new)?;
        asking.socket.patience(SILENCE)?;
        let path = asking.pointer()?;
        let (keys, unread) = WebSocket::start(connect()?, &host.to_string(), &path)?;
        keys.patience(SILENCE)?;
        Ok(Self {
            main: asking.socket,
            keys,
            unread: Mutex::new((asking.unread, unread)),
            token,
            tested: Mutex::new(Instant::now()),
        })
    }
}

impl Session for Remote {
    fn socket(&self) -> Option<&TcpStream> {
        Some(self.main.connection().socket())
    }

    fn key(&self, key: &'static str, _down: bool) -> io::Result<()> {
        self.keys.say(&format!("type:button\nname:{key}\n\n"))
    }

    fn test(&self) -> io::Result<()> {
        let mut tested = lock(&self.tested);
        if tested.elapsed() < TEST_EVERY {
            return Ok(());
        }
        *tested = Instant::now();
        self.main.ping()?;
        self.keys.ping()
    }

    fn listen(&self, over: &dyn Fn() -> bool) -> Result<(), TvError> {
        let mut unread = lock(&self.unread);
        let (main, keys) = &mut *unread;
        thread::scope(|scope| {
            // Each ends the other. Nothing is said on this one but pings.
            scope.spawn(|| {
                while self.keys.hear(keys).is_ok() {}
                self.main.connection().close();
            });
            let ended = loop {
                if over() {
                    break Ok(());
                }
                if let Err(e) = self.main.hear(main) {
                    break Err(e.into());
                }
            };
            self.keys.connection().close();
            ended
        })
    }

    fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }
}

pub(super) fn code(key: Key) -> Option<&'static str> {
    Some(match key {
        Key::Up => "UP",
        Key::Down => "DOWN",
        Key::Left => "LEFT",
        Key::Right => "RIGHT",
        Key::Select => "ENTER",
        Key::Back => "BACK",
        Key::Home => "HOME",
        Key::Menu => "MENU",
        Key::Play => "PLAY",
        Key::Pause => "PAUSE",
        Key::Stop => "STOP",
        Key::Forward => "FASTFORWARD",
        Key::Rewind => "REWIND",
        Key::VolumeUp => "VOLUMEUP",
        Key::VolumeDown => "VOLUMEDOWN",
        Key::Mute => "MUTE",
        Key::ChannelUp => "CHANNELUP",
        Key::ChannelDown => "CHANNELDOWN",
        Key::Guide => "GUIDE",
        Key::Info => "INFO",
        Key::Captions => "CC",
        Key::Power => "POWER",
        Key::PlayPause | Key::Next | Key::Previous | Key::Search | Key::Backspace => return None,
    })
}
