//! Nintendo Switch controllers, presented as a wired Pro Controller
//! (057E:2009), which Steam and SDL drive with gyro, rumble and lights
//! (research `docs/research/controllers-nintendo.md`).
//!
//! - A Pro Controller is presented as itself, wired.
//! - Joy-Con (L) and (R) become one Pro Controller, through the same node
//!   or two: the first to connect is exported at once, and the other joins
//!   it. Either can leave and come back (through any node); the controller
//!   goes when both have. Which Joy-Con joins which is [`partners`]' call.
//! - Switch 2 controllers are presented the same way: a Pro Controller 2
//!   or NSO GameCube controller as a Pro Controller, Joy-Con 2 as halves
//!   of one.
//!
//! Any of them can instead be presented as an Xbox 360 controller (the
//! owner's `presentation = "xbox360"`): see [`pro`]. A Joy-Con pair is
//! presented as its first half chose; the second half's choice is only
//! logged if it differs ([`Pair::join_as`]).
//!
//! [`link`] runs each Switch 1 controller's Bluetooth side (init,
//! subcommands, rumble), [`gen2`] each Switch 2 controller's
//! ([`gen2_host`] has one remember the nodes); [`pro`] is
//! the virtual wired Pro Controller; [`rumble`] makes HD rumble from Xbox
//! 360 motor speeds.

pub mod gen2;
pub mod gen2_host;
pub mod link;
pub mod partners;
pub mod pro;
pub mod rumble;

// =============================================================================
// Imports
// =============================================================================

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use log::warn;

use crate::descriptors::DescriptorError;
use crate::device::VirtualDevice;
use crate::profile::tuning::TuningCell;
use crate::sync::lock;
use crate::tunnel::message::{DevConnected, IdSource, Message, PadMotion};
use crate::xbox360;
use link::{Event, Purpose, FULL_LEN};

// =============================================================================
// Constants
// =============================================================================

/// Nintendo's USB-IF vendor ID.
pub const NINTENDO_VENDOR_ID: u16 = 0x057E;
const JOYCON_L: u16 = 0x2006;
const JOYCON_R: u16 = 0x2007;
/// The Pro Controller, over Bluetooth and USB.
pub const PRO_CONTROLLER: u16 = 0x2009;

/// The player lights (bits 0-3, light 1 first) for player slots 1-8, as a
/// Switch shows them: 1-4 light the first n, 5-8 are its own patterns.
const PLAYER_LIGHTS: [u8; 8] = [0x01, 0x03, 0x07, 0x0F, 0x09, 0x05, 0x0D, 0x06];

/// Rumble that doesn't move the motors, for both actuators.
pub const NEUTRAL_RUMBLE: [u8; 8] = [0x00, 0x01, 0x40, 0x40, 0x00, 0x01, 0x40, 0x40];

/// Report IDs.
#[rustfmt::skip]
pub(crate) mod report {
    /// Input: full state with motion, about every 8-15 ms.
    pub const FULL           : u8 = 0x30;
    /// Input: state and a subcommand reply.
    pub const REPLY          : u8 = 0x21;
    /// Input: Bluetooth's default, buttons only.
    pub const SIMPLE         : u8 = 0x3F;
    /// Output: rumble and a subcommand.
    pub const RUMBLE_AND_SUB : u8 = 0x01;
    /// Output: rumble only.
    pub const RUMBLE         : u8 = 0x10;
    /// Output and its reply: USB-only commands.
    pub const USB_COMMAND    : u8 = 0x80;
    pub const USB_REPLY      : u8 = 0x81;
}

/// Subcommands (research §2.3).
#[rustfmt::skip]
pub(crate) mod sub {
    pub const PAIRING           : u8 = 0x01;
    pub const DEVICE_INFO       : u8 = 0x02;
    pub const INPUT_MODE        : u8 = 0x03;
    pub const TRIGGER_TIME      : u8 = 0x04;
    pub const HCI_STATE         : u8 = 0x06;
    pub const SHIPMENT          : u8 = 0x08;
    pub const SPI_READ          : u8 = 0x10;
    pub const PLAYER_LIGHTS     : u8 = 0x30;
    pub const HOME_LIGHT        : u8 = 0x38;
    pub const IMU               : u8 = 0x40;
    pub const IMU_SENSITIVITY   : u8 = 0x41;
    pub const IMU_READ_REGISTER : u8 = 0x43;
    pub const VIBRATION         : u8 = 0x48;
    pub const BATTERY_VOLTAGE   : u8 = 0x50;
}

/// Reply ACK bytes.
#[rustfmt::skip]
pub(crate) mod ack {
    /// Set in every positive reply.
    pub const OK          : u8 = 0x80;
    pub const DEVICE_INFO : u8 = 0x82;
    pub const SPI_READ    : u8 = 0x90;
}

// =============================================================================
// Types
// =============================================================================

/// Which part of the presented Pro Controller a Bluetooth controller is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// A Pro Controller: all of it.
    Whole,
    /// Joy-Con (L): the left half.
    Left,
    /// Joy-Con (R): the right half.
    Right,
}

/// One controller's Bluetooth side, Switch 1 or Switch 2.
#[derive(Debug)]
pub enum Backend {
    /// A Switch 1 controller.
    One(link::Link),
    /// A Switch 2 controller.
    Two(gen2::Link),
}

/// A Joy-Con pair's presented controller, which the other Joy-Con can join.
#[derive(Debug, Clone)]
pub struct Pair(Arc<Mutex<pro::Pad>>);

/// Converts one Switch controller's reports.
#[derive(Debug)]
pub struct Converter {
    pad: Arc<Mutex<pro::Pad>>,
    role: Role,
    /// This controller's place in the pad ([`pro::Pad::join`]): once
    /// another took it, this one does nothing.
    token: u64,
}

// =============================================================================
// Public API
// =============================================================================

/// The part of a Pro Controller `dev` is, if it's a Switch controller this
/// profile presents. Without a device ID, the names the controllers give
/// themselves are used.
pub fn role(dev: &DevConnected) -> Option<Role> {
    if dev.id_source != IdSource::Unknown && dev.vendor_id == NINTENDO_VENDOR_ID {
        match gen2::model(dev.product_id) {
            Some(gen2::Model::JoyConL) => return Some(Role::Left),
            Some(gen2::Model::JoyConR) => return Some(Role::Right),
            Some(gen2::Model::Pro | gen2::Model::GameCube) => return Some(Role::Whole),
            None => {}
        }
    }
    let product = if dev.id_source == IdSource::Unknown || dev.vendor_id != NINTENDO_VENDOR_ID {
        match dev.name.as_str() {
            "Joy-Con (L)" => JOYCON_L,
            "Joy-Con (R)" => JOYCON_R,
            "Pro Controller" => PRO_CONTROLLER,
            _ => return None,
        }
    } else {
        dev.product_id
    };
    match product {
        JOYCON_L => Some(Role::Left),
        JOYCON_R => Some(Role::Right),
        PRO_CONTROLLER => Some(Role::Whole),
        _ => None,
    }
}

/// The player lights for player slot `slot` (1-8; 0 or more shows 8's).
pub fn player_lights(slot: u8) -> u8 {
    PLAYER_LIGHTS[usize::from(slot.clamp(1, 8)) - 1]
}

/// The virtual wired Pro Controller for `dev` and its converter, or with
/// `xbox360` a virtual Xbox 360 controller. Starts the controller's init.
///
/// # Errors
/// [`DescriptorError`] only if the built-in descriptors are inconsistent.
pub fn build(
    dev: &DevConnected,
    role: Role,
    single: bool,
    xbox360: bool,
    outputs: Sender<Message>,
    tuning: TuningCell,
) -> Result<(VirtualDevice, Converter), DescriptorError> {
    let single = single && role != Role::Whole;
    let pad = if single {
        pro::Pad::new_single()
    } else {
        pro::Pad::new(role != Role::Whole)
    }
    .with_tuning(tuning);
    let (pad, device) = if xbox360 {
        let product = match role {
            Role::Whole => "Pro Controller (Blueteeth)",
            Role::Left if single => "Joy-Con (L) (Blueteeth)",
            Role::Right if single => "Joy-Con (R) (Blueteeth)",
            Role::Left | Role::Right => "Joy-Con (L) + (R) (Blueteeth)",
        };
        let pad = Arc::new(Mutex::new(pad.into_xbox360()));
        let device = pro::xbox_device(dev, pad.clone(), product)?;
        (pad, device)
    } else {
        let pad = Arc::new(Mutex::new(pad));
        let device = pro::device(dev, pad.clone())?;
        (pad, device)
    };
    let converter = Pair(pad).join(dev, role, outputs);
    Ok((device, converter))
}

impl Pair {
    /// Whether a Joy-Con with `role` can join.
    pub fn has_room(&self, role: Role) -> bool {
        lock(&self.0).has_room(role)
    }

    /// Adds `dev` as `role` and starts its init.
    pub fn join(&self, dev: &DevConnected, role: Role, outputs: Sender<Message>) -> Converter {
        let link = Backend::new(dev, outputs);
        let token = lock(&self.0).join(role, dev.address, link, Instant::now());
        Converter {
            pad: self.0.clone(),
            role,
            token,
        }
    }

    /// Adds `dev` as `role`, as [`Self::join`] does. The pair stays
    /// presented as its first half chose: if `xbox360` (this half's own
    /// choice) differs, that is logged and the pair's kept. It goes by the
    /// right half's `tuning`, whichever came first.
    pub fn join_as(
        &self,
        dev: &DevConnected,
        role: Role,
        outputs: Sender<Message>,
        xbox360: bool,
        tuning: TuningCell,
    ) -> Converter {
        if role == Role::Right {
            lock(&self.0).set_tuning(tuning);
        }
        let pair_xbox360 = lock(&self.0).is_xbox360();
        if pair_xbox360 != xbox360 {
            let name = |x: bool| if x { "Xbox 360" } else { "native" };
            warn!(
                "dev {}: this Joy-Con is set to {} but joins a pair presented as {}; \
                 the pair keeps its first half's choice",
                dev.dev,
                name(xbox360),
                name(pair_xbox360)
            );
        }
        self.join(dev, role, outputs)
    }

    /// Whether the pair is presented as an Xbox 360 controller.
    pub fn is_xbox360(&self) -> bool {
        lock(&self.0).is_xbox360()
    }

    /// Whether no controller is left in it.
    pub fn is_empty(&self) -> bool {
        lock(&self.0).is_empty()
    }

    /// Whether `other` is the same presented controller.
    pub fn same(&self, other: &Pair) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Converter {
    /// The USB endpoint and report for a Bluetooth input report, if any.
    /// (The Pro Controller and the Xbox 360 controller both send on
    /// endpoint 1.)
    pub fn input(&mut self, bt: &[u8]) -> Option<(u8, Vec<u8>)> {
        let mut pad = lock(&self.pad);
        if !pad.holds(self.token) {
            return None; // replaced: its place is another's now
        }
        pad.input(self.role, bt, Instant::now())
            .map(|usb| (pro::IN_ENDPOINT, usb))
    }

    /// The presented controller's tuning.
    pub fn tuning_cell(&self) -> TuningCell {
        lock(&self.pad).tuning_cell()
    }

    /// Sends what is due to the controller.
    pub fn tick(&mut self, now: Instant) {
        let mut pad = lock(&self.pad);
        if pad.holds(self.token) {
            pad.pump(self.role, now);
        }
    }

    /// When [`Self::tick`] next has something to do.
    pub fn wake_at(&self) -> Option<Instant> {
        let pad = lock(&self.pad);
        pad.holds(self.token)
            .then(|| pad.wake_at(self.role))
            .flatten()
    }

    /// The controller is gone. Returns whether the presented controller has
    /// nothing left and should be removed.
    pub fn leave(&self) -> bool {
        let mut pad = lock(&self.pad);
        pad.leave(self.token);
        pad.is_empty()
    }

    /// Whether this controller still has its place in the presented one
    /// (another can take it: see [`pro::Pad::join`]).
    pub fn is_in(&self) -> bool {
        lock(&self.pad).holds(self.token)
    }

    /// The presented controller's neutral report (see
    /// [`pro::Pad::neutral_report`]): endpoint and report.
    pub fn neutral(&self) -> Option<(u8, Vec<u8>)> {
        lock(&self.pad)
            .neutral_report()
            .map(|usb| (pro::IN_ENDPOINT, usb))
    }

    /// The same controller connected again (`dev`, on whichever node): it
    /// rejoins the presented controller it left, in the same role.
    /// Identify, if it was on, ended with the connection.
    pub fn rejoin(&self, dev: &DevConnected, outputs: Sender<Message>) -> Converter {
        lock(&self.pad).end_identify();
        Pair(self.pad.clone()).join(dev, self.role, outputs)
    }

    /// How it moves, for a console ([`pro::Pad::pad_motion`]).
    pub fn motion(&self) -> Option<PadMotion> {
        lock(&self.pad).pad_motion()
    }

    /// The right half's motion ([`pro::Pad::right_motion`]).
    pub fn right_motion(&self) -> Option<[u8; link::FULL_LEN]> {
        lock(&self.pad).right_motion()
    }

    /// Shows player number `slot` on this controller's player lights
    /// ([`player_lights`]; both halves of a Joy-Con pair). Not as an
    /// Xbox 360 controller, whose lights follow the number Windows gives
    /// it (see [`pro`]). Returns whether it did.
    pub fn show_player(&mut self, slot: u8) -> bool {
        let mut pad = lock(&self.pad);
        if pad.is_xbox360() || !pad.holds(self.token) {
            return false;
        }
        pad.show_player(player_lights(slot), Instant::now());
        true
    }

    /// Identify: rumbles the presented controller (both halves of a pair),
    /// or stops it ([`pro::Pad::identify`]).
    pub fn identify(&mut self, on: bool) {
        lock(&self.pad).identify(on, Instant::now());
    }

    /// Stops the rumble, whatever the host last said.
    pub fn stop_rumble(&mut self) {
        lock(&self.pad).stop_rumble();
    }

    /// The presented controls as an Xbox 360 controller's, with the dead
    /// zone ([`pro::Pad::controls`]).
    pub fn controls(&self) -> xbox360::State {
        lock(&self.pad).controls()
    }

    /// The same without the dead zone.
    pub fn controls_raw(&self) -> xbox360::State {
        lock(&self.pad).xbox_state()
    }

    /// Whether it's presented as an Xbox 360 controller.
    pub fn is_xbox360(&self) -> bool {
        lock(&self.pad).is_xbox360()
    }

    /// The Joy-Con pair this is part of, if it's a Joy-Con.
    pub fn pair(&self) -> Option<Pair> {
        (self.role != Role::Whole).then(|| Pair(self.pad.clone()))
    }

    /// This controller's own battery charge in percent, if known. (The
    /// presented pair reports the lower of the two to the computer.)
    pub fn battery(&self) -> Option<u8> {
        let pad = lock(&self.pad);
        pad.holds(self.token)
            .then(|| pad.battery(self.role))
            .flatten()
    }

    /// Short name of the presentation, for logs.
    pub fn family(&self) -> &'static str {
        let xbox360 = lock(&self.pad).is_xbox360();
        match (self.role, xbox360) {
            (Role::Whole, false) => "Switch Pro Controller",
            (Role::Left | Role::Right, false) => "Switch Pro Controller, from Joy-Con",
            (Role::Whole, true) => "Xbox 360 controller, from Switch Pro Controller",
            (Role::Left | Role::Right, true) => "Xbox 360 controller, from Joy-Con",
        }
    }
}

impl Backend {
    /// The link for `dev`: Switch 2 by its product ID, else Switch 1.
    pub fn new(dev: &DevConnected, outputs: Sender<Message>) -> Self {
        let model = (dev.id_source != IdSource::Unknown && dev.vendor_id == NINTENDO_VENDOR_ID)
            .then(|| gen2::model(dev.product_id))
            .flatten();
        match model {
            Some(model) => Self::Two(gen2::Link::new(dev.dev, model, outputs)),
            None => Self::One(link::Link::new(dev.dev, outputs)),
        }
    }

    /// Tunnel device number.
    pub fn dev(&self) -> u8 {
        match self {
            Self::One(l) => l.dev,
            Self::Two(l) => l.dev,
        }
    }

    /// The device info reply's data, if the controller gave one.
    pub fn info(&self) -> Option<Vec<u8>> {
        match self {
            Self::One(l) => l.info.clone(),
            Self::Two(l) => l.info().cloned(),
        }
    }

    /// The latest state, as a Switch 1 0x30 report.
    pub fn full(&self) -> Option<[u8; FULL_LEN]> {
        match self {
            Self::One(l) => l.full,
            Self::Two(l) => l.full,
        }
    }

    /// Battery charge in percent, once the controller has sent its state.
    /// Switch 1 controllers give only a level (0-8), so this is coarse.
    pub fn battery(&self) -> Option<u8> {
        match self {
            Self::One(l) => l.full.map(|f| (f[2] >> 5) * 25),
            Self::Two(l) => {
                (l.full.is_some() && l.battery_mv > 0).then(|| gen2::battery_percent(l.battery_mv))
            }
        }
    }

    /// Switch 1 flash bytes, if known.
    pub fn spi(&self, address: u32, len: u8) -> Option<Vec<u8>> {
        match self {
            Self::One(l) => l.spi(address, len),
            Self::Two(l) => l.spi(address, len),
        }
    }

    /// Changes whenever the flash [`Self::spi`] answers from changes.
    pub fn spi_revision(&self) -> u64 {
        match self {
            Self::One(l) => l.spi_revision(),
            Self::Two(l) => l.spi_revision(),
        }
    }

    /// Handles an input report from the controller.
    pub fn input(&mut self, bt: &[u8], now: Instant) -> Event {
        match self {
            Self::One(l) => l.input(bt, now),
            Self::Two(l) => l.input(bt, now),
        }
    }

    /// Sends what is due.
    pub fn pump(&mut self, now: Instant) {
        match self {
            Self::One(l) => l.pump(now),
            Self::Two(l) => l.pump(now),
        }
    }

    /// When [`Self::pump`] next has something to do.
    pub fn wake_at(&self) -> Option<Instant> {
        match self {
            Self::One(l) => l.wake_at(),
            Self::Two(l) => l.wake_at(),
        }
    }

    /// Sets the rumble (Switch 1 HD rumble, left then right actuator).
    pub fn set_rumble(&mut self, rumble: [u8; 8], always: bool) {
        match self {
            Self::One(l) => l.set_rumble(rumble, always),
            Self::Two(l) => l.set_rumble(rumble, always),
        }
    }

    /// A host setting whose latest value matters.
    pub fn request_latest(&mut self, sub: u8, args: &[u8]) {
        match self {
            Self::One(l) => l.request_latest(sub, args),
            Self::Two(l) => l.request_latest(sub, args),
        }
    }

    /// A host subcommand. A Switch 2 controller answers relayed ones from
    /// what it knows and ignores the rest.
    pub fn request(&mut self, sub: u8, args: &[u8], purpose: Purpose) {
        match self {
            Self::One(l) => l.request(sub, args, purpose),
            Self::Two(l) if purpose == Purpose::Relay => l.relay(sub),
            Self::Two(_) => {}
        }
    }
}

// =============================================================================
// Helpers: stick values
// =============================================================================

/// Packs two 12-bit stick values into 3 bytes, as Switch controllers do
/// (x in the low 12 bits, y in the high 12). Bits above the 12th are dropped.
fn pack(v: [u16; 2]) -> [u8; 3] {
    [
        (v[0] & 0xFF) as u8,
        (((v[0] >> 8) & 0x0F) | ((v[1] & 0x0F) << 4)) as u8,
        (v[1] >> 4) as u8,
    ]
}

/// Two 12-bit values from 3 packed bytes ([`pack`]'s inverse). `b` must hold
/// at least 3 bytes.
fn unpack(b: &[u8]) -> [u16; 2] {
    [
        u16::from(b[0]) | (u16::from(b[1] & 0x0F) << 8),
        (u16::from(b[1]) >> 4) | (u16::from(b[2]) << 4),
    ]
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::profile::tuning::{Tuning, TuningCell};
    use crate::tunnel::message::Transport;

    pub fn switch_dev(dev: u8, product_id: u16, name: &str) -> DevConnected {
        DevConnected {
            dev,
            transport: Transport::Classic,
            address_type: 0,
            address: [0x98, 0xB6, 0xE9, 0x00, 0x00, dev],
            id_source: IdSource::UsbIf,
            vendor_id: NINTENDO_VENDOR_ID,
            product_id,
            version: 0x0001,
            name: name.to_owned(),
            descriptor: vec![0x05, 0x01, 0x09, 0x04, 0xA1, 0x01, 0xC0],
        }
    }

    #[test]
    fn roles_come_from_ids_or_names() {
        assert_eq!(role(&switch_dev(1, 0x2009, "x")), Some(Role::Whole));
        assert_eq!(role(&switch_dev(1, 0x2006, "x")), Some(Role::Left));
        assert_eq!(role(&switch_dev(1, 0x2007, "x")), Some(Role::Right));
        assert_eq!(role(&switch_dev(1, 0x2017, "x")), None);
        assert_eq!(role(&switch_dev(1, 0x2067, "x")), Some(Role::Left));
        assert_eq!(role(&switch_dev(1, 0x2066, "x")), Some(Role::Right));
        assert_eq!(role(&switch_dev(1, 0x2069, "x")), Some(Role::Whole));
        assert_eq!(role(&switch_dev(1, 0x2073, "x")), Some(Role::Whole));
        let mut unnamed = switch_dev(1, 0, "Joy-Con (R)");
        unnamed.id_source = IdSource::Unknown;
        assert_eq!(role(&unnamed), Some(Role::Right));
    }

    #[test]
    fn a_pair_fills_and_empties() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let left = switch_dev(1, JOYCON_L, "Joy-Con (L)");
        let (_device, converter) = build(
            &left,
            Role::Left,
            false,
            false,
            tx.clone(),
            TuningCell::default(),
        )
        .unwrap();
        let pair = converter.pair().unwrap();
        assert!(!pair.has_room(Role::Left));
        assert!(pair.has_room(Role::Right));
        let right = pair.join(&switch_dev(2, JOYCON_R, "Joy-Con (R)"), Role::Right, tx);
        assert!(!pair.has_room(Role::Right));
        assert!(pair.same(&right.pair().unwrap()));
        assert!(!converter.leave());
        assert!(pair.has_room(Role::Left));
        assert!(right.leave());
        assert!(pair.is_empty());
    }

    #[test]
    fn halves_through_two_nodes_merge_inputs_and_get_their_own_outputs() {
        use std::sync::mpsc::{channel, Receiver};
        use std::time::Duration;
        let (node_a, from_a) = channel();
        let (node_b, from_b) = channel();
        // The same device number, on two nodes.
        let left = switch_dev(1, JOYCON_L, "Joy-Con (L)");
        let mut right = switch_dev(1, JOYCON_R, "Joy-Con (R)");
        right.address[5] = 2;
        let (_device, mut l) = build(
            &left,
            Role::Left,
            false,
            false,
            node_a,
            TuningCell::default(),
        )
        .unwrap();
        let pair = l.pair().unwrap();
        let mut r = pair.join(&right, Role::Right, node_b);
        let drain = |rx: &Receiver<Message>| rx.try_iter().count();
        assert!(drain(&from_a) > 0 && drain(&from_b) > 0, "each half's init");

        // Inputs from both halves make one report.
        let later = Instant::now() + Duration::from_secs(1);
        lock(&pair.0).host_output(&[report::USB_COMMAND, 0x04], later);
        let full = |at: usize, bits: u8| {
            let mut f = vec![0u8; FULL_LEN];
            f[0] = report::FULL;
            f[2] = 0x80;
            f[at] = bits;
            f
        };
        l.input(&full(5, 0x01)).unwrap();
        let (_, usb) = r.input(&full(3, 0x04)).unwrap();
        assert_eq!((usb[3] & 0x04, usb[5] & 0x01), (0x04, 0x01), "both halves");

        // The host's rumble goes to each half through its own node.
        drain(&from_a);
        drain(&from_b);
        let motors = [0x28, 0x88, 0x60, 0x61, 0x28, 0x88, 0x60, 0x61];
        let mut rumble = vec![report::RUMBLE, 0];
        rumble.extend_from_slice(&motors);
        lock(&pair.0).host_output(&rumble, later + Duration::from_secs(1));
        for rx in [&from_a, &from_b] {
            let sent: Vec<Message> = rx.try_iter().collect();
            // Alone, or riding with the next subcommand of its init.
            assert!(
                sent.iter()
                    .any(|m| matches!(m, Message::OutputReport { dev: 1, report, .. }
                    if report.get(2..10) == Some(&motors[..]))),
                "{sent:?}"
            );
        }
    }

    #[test]
    fn a_replaced_half_neither_drives_nor_leaves() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let left = switch_dev(1, JOYCON_L, "Joy-Con (L)");
        let (_device, old) = build(
            &left,
            Role::Left,
            false,
            false,
            tx.clone(),
            TuningCell::default(),
        )
        .unwrap();
        let pair = old.pair().unwrap();
        let right = pair.join(
            &switch_dev(2, JOYCON_R, "Joy-Con (R)"),
            Role::Right,
            tx.clone(),
        );
        // Another left half (or the same one through another node) takes
        // the left place.
        let new = pair.join(&switch_dev(3, JOYCON_L, "Joy-Con (L)"), Role::Left, tx);
        assert!(!old.is_in() && new.is_in() && right.is_in());
        assert!(!old.leave(), "the pair stays");
        assert!(
            new.is_in(),
            "the old half's leaving doesn't take the new one"
        );
        assert!(!new.leave());
        assert!(right.leave());
    }

    #[test]
    fn xbox360_builds_an_xbox_360_controller_for_each_kind() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let pro = switch_dev(1, PRO_CONTROLLER, "Pro Controller");
        let left = switch_dev(2, JOYCON_L, "Joy-Con (L)");
        let right = switch_dev(3, JOYCON_R, "Joy-Con (R)");
        for (dev, role, single, family) in [
            (
                &pro,
                Role::Whole,
                false,
                "Xbox 360 controller, from Switch Pro Controller",
            ),
            (
                &left,
                Role::Left,
                false,
                "Xbox 360 controller, from Joy-Con",
            ),
            (
                &right,
                Role::Right,
                true,
                "Xbox 360 controller, from Joy-Con",
            ),
        ] {
            let (device, converter) =
                build(dev, role, single, true, tx.clone(), TuningCell::default()).unwrap();
            let exported = device.exported("1-1", 1, 1);
            assert_eq!((exported.vendor_id, exported.product_id), (0x045E, 0x028E));
            assert_eq!(converter.family(), family);
        }
        // A pair keeps its first half's choice.
        let (_device, converter) = build(
            &left,
            Role::Left,
            false,
            true,
            tx.clone(),
            TuningCell::default(),
        )
        .unwrap();
        let pair = converter.pair().unwrap();
        let own = TuningCell::default();
        own.set(Tuning {
            deadzone: 7,
            ..Tuning::default()
        });
        let joined = pair.join_as(&right, Role::Right, tx, false, own);
        assert_eq!(joined.tuning_cell().get().deadzone, 7, "the right half's");
        assert!(pair.is_xbox360());
        assert_eq!(joined.family(), "Xbox 360 controller, from Joy-Con");
        assert_eq!(pro::IN_ENDPOINT, crate::xbox360::IN_ENDPOINT);
    }

    #[test]
    fn stick_pairs_pack_into_three_bytes() {
        assert_eq!(pack([0x7F0, 0x810]), [0xF0, 0x07, 0x81]);
        assert_eq!(pack([0xABC, 0x123]), [0xBC, 0x3A, 0x12]);
        assert_eq!(pack([0, 0]), [0, 0, 0]);
        assert_eq!(pack([0xFFF, 0xFFF]), [0xFF, 0xFF, 0xFF]);
        // Bits above the 12th are dropped.
        assert_eq!(pack([0xF123, 0xE456]), [0x23, 0x61, 0x45]);
        assert_eq!(unpack(&[0xBC, 0x3A, 0x12]), [0xABC, 0x123]);
    }

    #[test]
    fn stick_pairs_round_trip() {
        for x in (0..4096u16).step_by(13).chain([4095]) {
            for y in (0..4096u16).step_by(17).chain([4095]) {
                assert_eq!(unpack(&pack([x, y])), [x, y]);
            }
        }
    }
}
