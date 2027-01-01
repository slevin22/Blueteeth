//! The controllers of guests who play from a phone
//! ([`blueteeth::web::guests`]).
//!
//! Each is a controller like any other: this program makes a node of its own
//! that holds them, with this computer's id for a serial
//! ([`blueteeth::web::Shared::is_phones_link`]), and its session presents
//! them, routes them to other computers and consoles, and numbers them. It
//! starts with the first phone and then stays. A guest's keyboard and mouse,
//! if the invite allows them, are plugged into this computer, or are a second
//! device of that node, which follows the controller ([`crate::routing`]).

use std::collections::BTreeMap;
use std::io::{Error, ErrorKind, Read, Write};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use blueteeth::computers::THIS;
use blueteeth::console::node_of;
use blueteeth::device::VirtualDevice;
use blueteeth::hex::address_text;
use blueteeth::phone;
use blueteeth::phone_keys::{self, Keys};
use blueteeth::phone_pad;
use blueteeth::server::{DeviceHandle, Server};
use blueteeth::touchpad::MouseMove;
use blueteeth::tunnel::link::{self, LinkReader, LinkWriter};
use blueteeth::tunnel::message::{DevConnected, Hello, Message, PROTOCOL_VERSION};
use blueteeth::web::guests::{KeysAndMouse, Pad, PadHost};
use blueteeth::web::model::Link;
use blueteeth::web::pairing::Refused;
use blueteeth::web::Shared;
use blueteeth::xbox360::State;
use log::{error, info, warn};

use crate::attach::{remove_device, Attach};
use crate::options::Options;
use crate::session::run_node;

/// What the log calls where guests' keyboards come from, as other devices
/// have their node.
const NODE: &str = "guests";
/// The firmware its `HELLO` names: the oldest that reads reports, as it does
/// none of what came after.
const FIRMWARE: [u8; 3] = [0, 5, 0];
/// `DEV_DISCONNECTED`: ended on purpose, so nothing waits for it to be back.
const LEFT: u8 = 0x16;
const FULL: &str = "There's no room for another phone";
/// How long a read of the link waits at most.
const READ: Duration = Duration::from_millis(50);
/// How often what the window knows of the phones is looked up.
const LOOK: Duration = Duration::from_secs(1);
/// How long after a phone left its settings are forgotten: its session has
/// let go of it by then.
const FORGET_AFTER: Duration = Duration::from_secs(2);

/// Connects guests' controllers, and plugs in their keyboards.
pub struct GuestPads {
    server: Server,
    options: Options,
    phones: Arc<Phones>,
}

/// The phones, as the devices of a node.
#[derive(Default)]
struct Phones(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    /// The node's session has been started.
    started: bool,
    /// To the session, while it runs.
    link: Option<LinkWriter>,
    pads: BTreeMap<u8, Phone>,
    /// The number the next one's address ends with.
    next: u8,
    /// Addresses of those that left, and when.
    left: Vec<(Instant, [u8; 6])>,
}

struct Phone {
    announced: DevConnected,
    rumble: (u8, u8),
    player: Option<u8>,
}

struct GuestPad {
    device: OnNode,
    address: [u8; 6],
    shared: Arc<Shared>,
}

/// A device of the phones' node, gone when it's dropped.
struct OnNode {
    dev: u8,
    phones: Arc<Phones>,
}

/// A phone's keyboard and mouse that follow its controller.
struct Following {
    device: OnNode,
    number: u8,
}

/// A virtual device of a guest's, removed when it's dropped.
struct Plugged {
    handle: DeviceHandle,
    server: Server,
    attach: Attach,
}

// =============================================================================
// The phones as a node
// =============================================================================

impl Inner {
    fn send(&mut self, message: &Message) {
        // An error ends the session, which says so, and starts again.
        if let Some(Err(_)) = self.link.as_mut().map(|link| link.send(message)) {
            self.link = None;
        }
    }

    /// A number for a phone that no other has, nor one that just left.
    fn number(&mut self) -> Option<u8> {
        let pads = self.pads.values().map(|p| p.announced.address[5]);
        let taken: Vec<u8> = pads.chain(self.left.iter().map(|(_, a)| a[5])).collect();
        let mut numbers = (0..=u8::MAX).map(|n| self.next.wrapping_add(n));
        let n = numbers.find(|n| !taken.contains(n))?;
        self.next = n.wrapping_add(1);
        Some(n)
    }

    /// Takes in the device that `announce` tells of, for its index on the
    /// link. Returns that.
    fn add(&mut self, announce: impl FnOnce(u8) -> DevConnected) -> Option<u8> {
        let dev = (0..u8::MAX).find(|dev| !self.pads.contains_key(dev))?;
        let announced = announce(dev);
        self.send(&Message::DevConnected(announced.clone()));
        let phone = Phone {
            announced,
            rumble: (0, 0),
            player: None,
        };
        self.pads.insert(dev, phone);
        Some(dev)
    }

    fn remove(&mut self, dev: u8) {
        if let Some(phone) = self.pads.remove(&dev) {
            self.send(&Message::DevDisconnected { dev, reason: LEFT });
            self.left.push((Instant::now(), phone.announced.address));
        }
    }

    /// Answers the session as a node does. `sent`: when, by its clock.
    fn answer(&mut self, message: Message, sent: u32) {
        match message {
            Message::Ping { cookie } => self.send(&Message::Pong {
                cookie,
                ping_time: sent,
            }),
            Message::Sync => {
                self.send(&Message::Hello(Hello {
                    protocol_version: PROTOCOL_VERSION,
                    firmware: FIRMWARE,
                    max_devices: u8::MAX,
                    max_payload: u16::MAX,
                }));
                let all: Vec<DevConnected> =
                    self.pads.values().map(|p| p.announced.clone()).collect();
                for announced in all {
                    self.send(&Message::DevConnected(announced));
                }
            }
            Message::OutputReport {
                dev,
                report_type,
                report,
            } => {
                let rumble = phone_pad::rumble(report_type, &report);
                if let (Some(phone), Some(rumble)) = (self.pads.get_mut(&dev), rumble) {
                    phone.rumble = rumble;
                }
            }
            _ => {} // for boards
        }
    }
}

impl Phones {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts the node's session, and again whenever it ends.
    fn start(self: &Arc<Self>, server: &Server, options: &Options) -> Result<(), String> {
        if std::mem::replace(&mut self.inner().started, true) {
            return Ok(());
        }
        let (phones, server, options) = (self.clone(), server.clone(), options.clone());
        let spawned = thread::Builder::new().name("phones".into());
        let spawned = spawned.spawn(move || {
            options.shared.forget_old_phones(&phones.addresses());
            loop {
                phones.run(&server, &options);
                thread::sleep(LOOK);
            }
        });
        spawned.map(drop).map_err(|e| {
            self.inner().started = false;
            format!("can't start taking phones: {e}")
        })
    }

    /// [`Inner::add`], as what goes when it's dropped.
    fn add(self: &Arc<Self>, announce: impl FnOnce(u8) -> DevConnected) -> Result<OnNode, String> {
        let dev = self.inner().add(announce).ok_or(FULL)?;
        Ok(OnNode {
            dev,
            phones: self.clone(),
        })
    }

    /// One session, until it ends.
    fn run(self: &Arc<Self>, server: &Server, options: &Options) {
        let id = options.shared.computers().own_id();
        let (session, (reader, writer)) = linked();
        self.inner().link = Some(writer);
        let (phones, shared) = (self.clone(), options.shared.clone());
        let answering = thread::Builder::new().name("phones-node".into());
        if let Err(e) = answering.spawn(move || phones.answer(reader, &shared)) {
            warn!("phones: can't start: {e}");
            return;
        }
        options.shared.model().node_found(&id, Link::Computer);
        let result = run_node(&id, session, server, options, &AtomicBool::new(false));
        options.shared.model().node_stopped(&id);
        self.inner().link = None;
        match result {
            Ok(()) => info!("phones: connected again under this computer's new id"),
            Err(e) => warn!("phones: disconnected: {e}"),
        }
    }

    /// Answers the session until it ends.
    fn answer(&self, mut reader: LinkReader, shared: &Shared) {
        let mut next_look = Instant::now();
        loop {
            match reader.next(next_look) {
                Ok(Some(frame)) => {
                    if let Ok(message) = Message::decode(frame.kind, &frame.payload) {
                        self.inner().answer(message, frame.timestamp);
                    }
                }
                Ok(None) => {}
                Err(_) => return,
            }
            let now = Instant::now();
            if now >= next_look {
                next_look = now + LOOK;
                self.look(shared, now);
            }
        }
    }

    /// Looks up the phones' player numbers, and forgets those that left.
    fn look(&self, shared: &Shared, now: Instant) {
        for address in self.addresses() {
            let player = shared.phone_plays(&address).1;
            let mut inner = self.inner();
            let mut all = inner.pads.values_mut();
            if let Some(phone) = all.find(|p| address_text(&p.announced.address) == address) {
                phone.player = player;
            }
        }
        let gone = |at: &Instant| now.saturating_duration_since(*at) >= FORGET_AFTER;
        let left: Vec<[u8; 6]> = {
            let inner = self.inner();
            let left = inner.left.iter().filter(|(at, _)| gone(at));
            left.map(|(_, address)| *address).collect()
        };
        for address in left {
            shared.phone_left(&address_text(&address));
            // Its address is free once its settings are gone.
            self.inner().left.retain(|(_, a)| *a != address);
        }
    }

    fn addresses(&self) -> Vec<String> {
        let inner = self.inner();
        let all = inner.pads.values();
        all.map(|p| address_text(&p.announced.address)).collect()
    }
}

/// Both ends of a tunnel within this program.
fn linked() -> ((LinkReader, LinkWriter), (LinkReader, LinkWriter)) {
    let (to_node, from_session) = mpsc::channel();
    let (to_session, from_node) = mpsc::channel();
    let end = |bytes, to| {
        let bytes = Bytes {
            bytes,
            left: Vec::new(),
        };
        link::from_pipes(bytes, To(to))
    };
    (end(from_node, to_node), end(from_session, to_session))
}

/// What the other end wrote.
struct Bytes {
    bytes: Receiver<Vec<u8>>,
    /// Of the last piece, what hasn't been read.
    left: Vec<u8>,
}

impl Read for Bytes {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.left.is_empty() {
            self.left = self.bytes.recv_timeout(READ).map_err(|e| match e {
                RecvTimeoutError::Timeout => Error::from(ErrorKind::TimedOut),
                RecvTimeoutError::Disconnected => Error::from(ErrorKind::BrokenPipe),
            })?;
        }
        let count = self.left.as_slice().read(buffer)?;
        self.left.drain(..count);
        Ok(count)
    }
}

/// To the other end.
struct To(Sender<Vec<u8>>);

impl Write for To {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let sent = self.0.send(bytes.to_vec());
        sent.map_err(|_| Error::from(ErrorKind::BrokenPipe))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// =============================================================================
// For the guests
// =============================================================================

impl GuestPads {
    pub fn new(server: &Server, options: &Options) -> Self {
        Self {
            server: server.clone(),
            options: options.clone(),
            phones: Arc::default(),
        }
    }

    /// Exports `device` for the guest called `name` and attaches it.
    fn plugged(&self, name: &str, device: VirtualDevice) -> Result<Plugged, String> {
        let handle = self.server.add_device(device).map_err(|e| e.to_string())?;
        info!("{NODE}: \"{name}\" exported as {}", handle.busid());
        let attach = self.options.attach.clone();
        attach.start(handle.busid());
        Ok(Plugged {
            handle,
            server: self.server.clone(),
            attach,
        })
    }
}

impl PadHost for GuestPads {
    fn allowed(&self) -> bool {
        let config = self.options.shared.config();
        config.settings.network.phone_controllers
    }

    fn ready(&self) -> Result<(), String> {
        if self.types(false).is_ok() || self.places().iter().any(|(id, _)| id != THIS) {
            return Ok(());
        }
        Err("This PC plays no devices, and there's no other to play on now".into())
    }

    fn types(&self, every_pc: bool) -> Result<(), String> {
        let other = |(id, _): &(String, String)| id != THIS && node_of(id).is_none();
        if every_pc && self.places().iter().any(other) {
            return Ok(());
        }
        let plays = || self.options.shared.computers().plays_devices(THIS);
        if self.options.attach.usbip.is_none() || !plays() {
            return Err("This PC is set to play no devices".into());
        }
        Ok(())
    }

    fn places(&self) -> Vec<(String, String)> {
        self.options.shared.phone_places()
    }

    fn plug_pad(&self, name: &str, number: Option<u8>) -> Result<Box<dyn Pad>, String> {
        let id = self.options.shared.computers().own_id();
        let number = number.or_else(|| self.phones.inner().number());
        let address = phone::address(&id, number.ok_or(FULL)?);
        let announce = |dev| phone_pad::announced(dev, address, name);
        let pad = GuestPad {
            device: self.phones.add(announce)?,
            address,
            shared: self.options.shared.clone(),
        };
        self.phones.start(&self.server, &self.options)?;
        Ok(Box::new(pad))
    }

    fn plug_keys(&self, name: &str, every_pc: bool) -> Result<Box<dyn KeysAndMouse>, String> {
        if every_pc {
            let id = self.options.shared.computers().own_id();
            let number = self.phones.inner().number().ok_or(FULL)?;
            let of = phone::address(&id, number);
            let device = self.phones.add(|dev| phone_keys::announced(dev, &of))?;
            self.phones.start(&self.server, &self.options)?;
            return Ok(Box::new(Following { device, number }));
        }
        let device = phone_keys::build().map_err(|e| e.to_string())?;
        Ok(Box::new(self.plugged(name, device)?))
    }
}

impl Pad for GuestPad {
    fn send(&self, state: &State) {
        self.device.send(phone_pad::report(state));
    }

    fn rumble(&self) -> (u8, u8) {
        let inner = self.device.phones.inner();
        inner
            .pads
            .get(&self.device.dev)
            .map_or((0, 0), |p| p.rumble)
    }

    fn player(&self) -> Option<u8> {
        self.device
            .phones
            .inner()
            .pads
            .get(&self.device.dev)?
            .player
    }

    fn address(&self) -> String {
        address_text(&self.address)
    }

    fn place(&self) -> Option<String> {
        self.shared.phone_plays(&self.address()).0
    }

    fn play_at(&self, place: &str) -> Result<(), Refused> {
        let patch = serde_json::json!({ "computer": place });
        self.shared
            .patch_device(&self.address(), &patch, "phone")
            .map(drop)
    }
}

impl OnNode {
    fn send(&self, report: Vec<u8>) {
        let dev = self.dev;
        let report = Message::InputReport { dev, report };
        self.phones.inner().send(&report);
    }
}

impl Drop for OnNode {
    fn drop(&mut self) {
        self.phones.inner().remove(self.dev);
    }
}

impl Plugged {
    fn send(&self, endpoint: u8, report: Vec<u8>) {
        if let Err(e) = self.handle.send_input(endpoint, report) {
            error!("{NODE}: {}: {e}", self.handle.busid());
        }
    }
}

impl KeysAndMouse for Following {
    fn keys(&self, held: Keys) {
        self.device.send(phone_keys::keys_report(held));
    }

    fn mouse(&self, moved: MouseMove) {
        self.device.send(phone_keys::mouse_report(moved));
    }

    fn number(&self) -> Option<u8> {
        Some(self.number)
    }
}

impl KeysAndMouse for Plugged {
    fn keys(&self, held: Keys) {
        self.send(phone_keys::IN_ENDPOINT, phone_keys::keys_report(held));
    }

    fn mouse(&self, moved: MouseMove) {
        self.send(phone_keys::IN_ENDPOINT, phone_keys::mouse_report(moved));
    }

    fn number(&self) -> Option<u8> {
        None
    }
}

impl Drop for Plugged {
    fn drop(&mut self) {
        remove_device(&self.server, &self.attach, NODE, 0, &self.handle);
    }
}
