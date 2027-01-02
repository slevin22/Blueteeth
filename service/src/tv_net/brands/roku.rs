//! Roku players and TVs: a page on the device for each key, which Roku
//! documents (<https://developer.roku.com/docs/developer-program/dev-tools/external-control-api.md>).

use std::io;
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use super::{agent, element, page, refused, Key, Session, TvError, Who, TEST_EVERY};
use crate::tv_net::lock;

pub(super) const PORT: u16 = 8060;
const ABOUT: &str = "/query/device-info";
const CLOSED: &str =
    "it doesn't let its keys be pressed. On it, open Settings → System → Advanced \
                      system settings → Control by mobile apps, and choose Enabled";

pub(super) struct Remote {
    agent: ureq::Agent,
    at: SocketAddr,
    /// Why a key didn't get there.
    failed: Mutex<Option<String>>,
}

pub(super) fn who(agent: &ureq::Agent, host: IpAddr) -> Result<Who, TvError> {
    let about = page(agent, host, PORT, ABOUT)?;
    read_who(&about).ok_or_else(|| refused("it isn't a Roku"))
}

pub(super) fn read_who(about: &str) -> Option<Who> {
    let name = element(about, "user-device-name").filter(|name| !name.is_empty());
    let name = name.or_else(|| element(about, "friendly-device-name"));
    super::who(element(about, "serial-number"), name, "Roku")
}

impl Remote {
    pub(super) fn connect(host: IpAddr) -> Result<Self, TvError> {
        let agent = agent();
        let about = page(&agent, host, PORT, ABOUT)?;
        let mode = element(&about, "ecp-setting-mode").unwrap_or_default();
        if matches!(mode, "limited" | "disabled") {
            return Err(refused(CLOSED));
        }
        Ok(Self::at(agent, (host, PORT).into()))
    }

    pub(super) fn at(agent: ureq::Agent, at: SocketAddr) -> Self {
        Self {
            agent,
            at,
            failed: Mutex::new(None),
        }
    }
}

impl Session for Remote {
    fn socket(&self) -> Option<&TcpStream> {
        None
    }

    fn key(&self, key: &'static str, down: bool) -> io::Result<()> {
        let way = if down { "keydown" } else { "keyup" };
        let url = format!("http://{}/{way}/{key}", self.at);
        let answer = self.agent.post(&url).send_empty();
        let failed = match answer {
            Ok(answer) if answer.status().is_success() => return Ok(()),
            Ok(answer) if answer.status() == 403 || answer.status() == 401 => CLOSED.to_owned(),
            Ok(answer) => format!("it refused a key ({})", answer.status()),
            Err(e) => e.to_string(),
        };
        *lock(&self.failed) = Some(failed.clone());
        Err(io::Error::other(failed))
    }

    fn test(&self) -> io::Result<()> {
        Ok(())
    }

    /// There is nothing to listen to: looks now and then if it's still there.
    fn listen(&self, over: &dyn Fn() -> bool) -> Result<(), TvError> {
        let mut looked = Instant::now();
        while !over() {
            thread::sleep(Duration::from_millis(250));
            if looked.elapsed() >= TEST_EVERY {
                page(&self.agent, self.at.ip(), self.at.port(), ABOUT)?;
                looked = Instant::now();
            }
        }
        match lock(&self.failed).take() {
            Some(why) => Err(TvError::Other(why)),
            None => Ok(()),
        }
    }
}

pub(super) fn code(key: Key) -> Option<&'static str> {
    Some(match key {
        Key::Up => "Up",
        Key::Down => "Down",
        Key::Left => "Left",
        Key::Right => "Right",
        Key::Select => "Select",
        Key::Back => "Back",
        Key::Home => "Home",
        // Its options, as the * of its remote.
        Key::Menu | Key::Info => "Info",
        Key::PlayPause | Key::Play | Key::Pause => "Play",
        Key::Forward => "Fwd",
        Key::Rewind => "Rev",
        Key::Previous => "InstantReplay",
        Key::VolumeUp => "VolumeUp",
        Key::VolumeDown => "VolumeDown",
        Key::Mute => "VolumeMute",
        Key::ChannelUp => "ChannelUp",
        Key::ChannelDown => "ChannelDown",
        Key::Search => "Search",
        Key::Power => "Power",
        Key::Backspace => "Backspace",
        Key::Stop | Key::Next | Key::Guide | Key::Captions => return None,
    })
}
