//! Playing on a game console: what the server sends a node whose USB port is
//! a console's (`protocol/tunnel.md` §23, `docs/console-usb-plan.md`).
//!
//! Each such node has up to four controllers, its slots: how many and what
//! they show up as is its preset ([`presets`]). A device plays there when
//! its `computer` setting is `node:<serial>`: the thread of the node it's
//! connected to says what it holds ([`Consoles::play`], [`Playing::hold`]),
//! and it takes the first slot free. One thread per console's node sends
//! that, by UDP where it gets through, so a lost packet holds nothing up.
//! What the console asks of a controller, its rumble and player lights, comes
//! back the same way ([`Connection::wants`], [`ConsoleOutput`]).
//!
//! - [`PadState`] is what a player holds, as a Pro Controller has it.
//! - [`Sender`] decides what goes when (no I/O).
//! - [`Consoles`] is every console's node, shared between the node threads.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use log::{info, warn};
use serde_json::{json, Value};

use crate::host_player::switch_player;
use crate::profile::playstation::lightbar;
use crate::profile::switch::rumble::{frame, motors};
use crate::profile::switch::NEUTRAL_RUMBLE;
use crate::touchpad::MouseMove;
use crate::tunnel::input::Road;
use crate::tunnel::message::{
    ConsoleChange, ConsoleInput, ConsoleWants, Message, MouseTotal, PadState, CONSOLE_SLOTS,
    MAX_NODE_SERIAL,
};
use crate::xbox360::{self, button, State};

pub mod presets;

use presets::{Faces, Kind};

// =============================================================================
// Constants
// =============================================================================

/// Before a node's serial in the device setting `computer`: the device plays
/// on the console that node is plugged into.
const NODE_PREFIX: &str = "node:";

/// Packets are at least this far apart: what changes meanwhile goes together.
const GAP: Duration = Duration::from_millis(4);
/// Button changes the node hasn't confirmed go again after this long…
const REPEAT_FIRST: Duration = Duration::from_millis(15);
/// …then after twice as long each time, up to this. Also how often the state
/// goes when nothing changes: the node lets go after 500 ms of silence.
const REPEAT_REST: Duration = Duration::from_millis(100);
/// An older button change isn't pressed any more.
const TOO_OLD: Duration = Duration::from_millis(500);
/// Most button changes in one packet, as many as the node keeps per slot.
const MOST_CHANGES: usize = 16;
/// Nothing confirmed for this long: it goes over the link too…
const OVERDUE: Duration = Duration::from_millis(150);
/// …this often at most, as what the link holds up piles up behind it.
const LINK_GAP: Duration = Duration::from_millis(50);

/// A node says every 50 ms what rumbles. Nothing for this long, and it stops.
const RUMBLE_SILENCE: Duration = Duration::from_millis(500);

/// States remembered for the delay worked out when the node shows them.
const MOST_ARRIVALS: usize = 256;
/// The delay is logged this long after playing began, then this often.
const FIRST_SUMMARY: Duration = Duration::from_secs(10);
const NEXT_SUMMARY: Duration = Duration::from_secs(300);

/// A stick's centre and reach on the node's controllers
/// (`firmware/src/pro_pad.h`).
const STICK_CENTRE: i32 = 0x800;
const STICK_REACH: i32 = 0x600;
/// The first firmware whose node is a mouse too, as a computer's controllers.
pub const MOUSE_FIRMWARE: [u8; 3] = [0, 23, 0];

/// ZL and ZR are buttons: pressed from this far on (of 255).
const TRIGGER_PRESSED: u8 = 128;

/// Bits of [`PadState::buttons`] (`firmware/src/pro_pad.h`).
#[rustfmt::skip]
#[allow(missing_docs)] // the names are the documentation
pub mod pro_button {
    pub const Y      : u32 = 1 << 0;
    pub const X      : u32 = 1 << 1;
    pub const B      : u32 = 1 << 2;
    pub const A      : u32 = 1 << 3;
    pub const R      : u32 = 1 << 6;
    pub const ZR     : u32 = 1 << 7;
    pub const MINUS  : u32 = 1 << 8;
    pub const PLUS   : u32 = 1 << 9;
    pub const STICK_R: u32 = 1 << 10;
    pub const STICK_L: u32 = 1 << 11;
    pub const HOME   : u32 = 1 << 12;
    pub const CAPTURE: u32 = 1 << 13;
    pub const DOWN   : u32 = 1 << 16;
    pub const UP     : u32 = 1 << 17;
    pub const RIGHT  : u32 = 1 << 18;
    pub const LEFT   : u32 = 1 << 19;
    pub const L      : u32 = 1 << 22;
    pub const ZL     : u32 = 1 << 23;
}

// =============================================================================
// Types: what a console asks
// =============================================================================

/// What a console asks of a device that plays there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleOutput {
    /// HD rumble in its plain two-band form, the left actuator first.
    Rumble([u8; 8]),
    /// The player lights: bits 0-3 on, bits 4-7 flashing. And the colour the
    /// console draws this controller in, if that's known: for a light bar.
    Lights(u8, Option<[u8; 3]>),
}

/// Hands a device what the console asks of it.
pub type Feel = Arc<dyn Fn(ConsoleOutput) + Send + Sync>;

impl ConsoleOutput {
    /// The player number (1-8) the lights name, if this is lights.
    #[must_use]
    pub fn player(self) -> Option<u8> {
        match self {
            Self::Lights(lights, _) => switch_player(lights),
            Self::Rumble(_) => None,
        }
    }

    /// The light bar's colour for it, if this is lights.
    #[must_use]
    pub fn light_colour(self) -> Option<[u8; 3]> {
        match self {
            Self::Lights(_, Some(colour)) => Some(colour),
            _ => self.player().map(lightbar),
        }
    }

    /// The message that tells an Xbox 360 controller the same, if there is
    /// one: its ring has four players.
    #[must_use]
    pub fn for_xbox360(self) -> Option<Vec<u8>> {
        match self {
            Self::Rumble(rumble) => {
                let (strong, weak) = motors(rumble);
                Some(xbox360::rumble_message(strong, weak).to_vec())
            }
            Self::Lights(..) => self
                .player()
                .filter(|player| *player <= 4)
                .map(|player| xbox360::ring_message(player).to_vec()),
        }
    }
}

// =============================================================================
// Public API: settings and controls
// =============================================================================

/// The serial of the node whose console the `computer` setting `choice`
/// names, if it names one.
#[must_use]
pub fn node_of(choice: &str) -> Option<&str> {
    choice
        .strip_prefix(NODE_PREFIX)
        .filter(|serial| (1..=MAX_NODE_SERIAL).contains(&serial.len()))
        .filter(|serial| serial.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// `controls` as a Pro Controller's, the face buttons as `faces` says.
#[must_use]
pub fn pad_state(controls: &State, faces: Faces) -> PadState {
    use pro_button as pro;
    let mut buttons = [
        (button::A, faces.to(button::A)),
        (button::B, faces.to(button::B)),
        (button::X, faces.to(button::X)),
        (button::Y, faces.to(button::Y)),
        (button::LB, pro::L),
        (button::RB, pro::R),
        (button::BACK, pro::MINUS),
        (button::START, pro::PLUS),
        (button::GUIDE, pro::HOME),
        (button::SHARE, pro::CAPTURE),
        (button::LEFT_STICK, pro::STICK_L),
        (button::RIGHT_STICK, pro::STICK_R),
        (button::DPAD_UP, pro::UP),
        (button::DPAD_DOWN, pro::DOWN),
        (button::DPAD_LEFT, pro::LEFT),
        (button::DPAD_RIGHT, pro::RIGHT),
    ]
    .iter()
    .filter(|(from, _)| controls.buttons & from != 0)
    .fold(0, |all, (_, to)| all | to);
    for (trigger, to) in [
        (controls.left_trigger, pro::ZL),
        (controls.right_trigger, pro::ZR),
    ] {
        if trigger >= TRIGGER_PRESSED {
            buttons |= to;
        }
    }
    PadState {
        buttons,
        left_x: stick(controls.left_x),
        left_y: stick(controls.left_y),
        right_x: stick(controls.right_x),
        right_y: stick(controls.right_y),
        motion: None,
        // A Pro Controller's are buttons.
        triggers: (faces.kind != Kind::Pro)
            .then_some([controls.left_trigger, controls.right_trigger]),
        mouse: None,
    }
}

/// Bits of [`PadState::buttons`] for the buttons of the mouse a touchpad is:
/// no controller but a Joy-Con has a button there.
#[must_use]
pub fn mouse_buttons(buttons: u8) -> u32 {
    u32::from(buttons & 3) << 4
}

/// A stick axis on the node's 12 bits.
fn stick(value: i16) -> u16 {
    let reached = i32::from(value.max(-i16::MAX)) * STICK_REACH / i32::from(i16::MAX);
    u16::try_from(STICK_CENTRE + reached).unwrap_or(0)
}

/// Whether number `a` comes after `b`, across the wrap.
fn after(a: u32, b: u32) -> bool {
    a != b && a.wrapping_sub(b) < 1 << 31
}

// =============================================================================
// What goes when
// =============================================================================

/// What the four slots hold and what of it the node has confirmed.
#[derive(Debug, Default)]
struct Sender {
    slots: [Option<PadState>; CONSOLE_SLOTS],
    /// Of the latest state; 0: none yet.
    number: u32,
    acked: u32,
    /// Button changes not confirmed, with their state's number and time.
    changes: VecDeque<(u32, ConsoleChange, Instant)>,
    /// There's a state that hasn't gone at all.
    fresh: bool,
    sent: Option<Instant>,
    repeat: Duration,
    /// Since when something that has gone isn't confirmed.
    owed: Option<Instant>,
    /// When each state's report arrived at its node, on this PC's clock.
    arrivals: VecDeque<(u32, i64)>,
    shown: u32,
    /// How far each slot's mouse has gone, for a node that is one too.
    mice: Option<[MouseTotal; CONSOLE_SLOTS]>,
}

impl Sender {
    /// `slot` holds `pad` (`None`: nobody plays there); its report arrived
    /// at `arrived` ([`Playing::hold`]).
    fn set(&mut self, slot: usize, pad: Option<PadState>, arrived: Option<i64>, now: Instant) {
        let mouse = self.mice.map(|mice| mice[slot]);
        let pad = pad.map(|pad| PadState { mouse, ..pad });
        if self.slots[slot] == pad {
            return;
        }
        let before = self.slots[slot].map_or(0, |pad| pad.buttons);
        self.slots[slot] = pad;
        self.number = self.number.wrapping_add(1).max(1);
        self.fresh = true;
        match pad {
            Some(pad) if pad.buttons != before => {
                let change = ConsoleChange {
                    behind: 0, // worked out when it goes
                    slot: u8::try_from(slot).unwrap_or(0),
                    buttons: pad.buttons,
                };
                self.changes.push_back((self.number, change, now));
                self.repeat = REPEAT_FIRST;
            }
            Some(_) => {}
            None => self
                .changes
                .retain(|(_, change, _)| usize::from(change.slot) != slot),
        }
        if let Some(arrived) = arrived {
            if self.arrivals.len() == MOST_ARRIVALS {
                self.arrivals.pop_front();
            }
            self.arrivals.push_back((self.number, arrived));
        }
    }

    /// The mouse of `slot` goes on, with the next state.
    fn moved(&mut self, slot: usize, by: MouseMove) {
        if let Some(mice) = &mut self.mice {
            let mouse = &mut mice[slot];
            mouse.x = mouse.x.wrapping_add_signed(by.x);
            mouse.y = mouse.y.wrapping_add_signed(by.y);
            mouse.wheel = mouse.wheel.wrapping_add_signed(by.wheel);
        }
    }

    /// The node has taken everything up to `number`.
    fn acked(&mut self, number: u32, now: Instant) {
        if !after(number, self.acked) || after(number, self.number) {
            return;
        }
        self.acked = number;
        self.changes.retain(|(of, _, _)| after(*of, number));
        self.owed = (number != self.number).then_some(now);
    }

    /// The console was shown state `number` at `at`: how long after its
    /// report had arrived, µs, the first time.
    fn shown(&mut self, number: u32, at: i64) -> Option<i64> {
        if number == 0 || !after(number, self.shown) {
            return None;
        }
        self.shown = number;
        let mut arrived = None;
        while let Some(&(of, when)) = self.arrivals.front() {
            if after(of, number) {
                break;
            }
            if of == number {
                arrived = Some(when);
            }
            self.arrivals.pop_front();
        }
        arrived.map(|arrived| at - arrived)
    }

    /// When the next packet is due, if ever.
    fn due(&self) -> Option<Instant> {
        if self.number == 0 {
            return None;
        }
        let Some(sent) = self.sent else {
            return Some(Instant::now());
        };
        if self.fresh {
            return Some(sent + GAP);
        }
        if !self.changes.is_empty() {
            return Some(sent + self.repeat);
        }
        let used = self.slots.iter().any(Option::is_some);
        (used || self.acked != self.number).then(|| sent + REPEAT_REST)
    }

    /// The packet to send at `now`.
    fn next(&mut self, now: Instant) -> ConsoleInput {
        self.changes
            .retain(|(_, _, at)| now.duration_since(*at) < TOO_OLD);
        while self.changes.len() > MOST_CHANGES {
            self.changes.pop_front();
        }
        if !self.fresh {
            self.repeat = (self.repeat * 2).min(REPEAT_REST);
        }
        self.fresh = false;
        self.sent = Some(now);
        if self.acked != self.number {
            self.owed.get_or_insert(now);
        }
        ConsoleInput {
            number: self.number,
            slots: self.slots,
            changes: self
                .changes
                .iter()
                .map(|(of, change, _)| ConsoleChange {
                    behind: u16::try_from(self.number.wrapping_sub(*of)).unwrap_or(u16::MAX),
                    ..*change
                })
                .collect(),
        }
    }

    /// Whether the node has confirmed nothing for too long.
    fn overdue(&self, now: Instant) -> bool {
        self.owed
            .is_some_and(|since| now.duration_since(since) >= OVERDUE)
    }
}

/// The delays since the last summary, µs.
#[derive(Debug, Default)]
struct Delays {
    all: Vec<i64>,
    next: Option<Instant>,
}

impl Delays {
    /// Adds one, and says how they were if it's time to.
    fn add(&mut self, delay: i64, now: Instant) -> Option<String> {
        let next = *self.next.get_or_insert(now + FIRST_SUMMARY);
        // As many as five minutes of play hold.
        if self.all.len() < 100_000 {
            self.all.push(delay);
        }
        if now < next {
            return None;
        }
        self.next = Some(now + NEXT_SUMMARY);
        let mut all = std::mem::take(&mut self.all);
        all.sort_unstable();
        let at = |percent: usize| all[(all.len() - 1) * percent / 100] / 1000;
        Some(format!(
            "typically {} ms, 95 % within {} ms, at worst {} ms ({} changes)",
            at(50),
            at(95),
            at(100),
            all.len()
        ))
    }
}

// =============================================================================
// Every console
// =============================================================================

/// One console's node.
#[derive(Default)]
struct Console {
    state: Mutex<ConsoleState>,
    changed: Condvar,
}

#[derive(Default)]
struct ConsoleState {
    /// Who plays in each slot, kept while the node is away.
    players: [Option<Player>; CONSOLE_SLOTS],
    sender: Sender,
    delays: Delays,
    /// What the console last asked of each slot.
    wants: [ConsoleWants; CONSOLE_SLOTS],
    /// When it last asked for any rumble; `None`: all is still.
    rumbled: Option<Instant>,
    /// The connection it's reached by now; 0: none.
    link: u64,
    links: u64,
    /// Since when there has been none, once somebody asked.
    gone: Option<Instant>,
    /// Whether it was [`Consoles::is_away`] when that was last looked at.
    was_away: bool,
    /// Whether the console is on, once its node has said.
    on: Option<bool>,
    /// Whether it reads any controller. As a Switch goes to sleep it stops
    /// that some seconds before the node notices, or loses its power.
    asks: bool,
    /// The keys of the devices all slots are taken for, once per device.
    waiting: Vec<String>,
    /// How many controllers its node is; `None`: all it can be.
    most: Option<usize>,
    /// What the console draws each in, once that's known.
    colours: Option<[[u8; 3]; CONSOLE_SLOTS]>,
    /// How many times that has changed: everyone takes a slot anew then.
    dealt: u64,
}

/// Who has a slot.
struct Player {
    /// What tells it from the others.
    key: String,
    feel: Option<Feel>,
    /// How many devices are it now: both halves of a Joy-Con pair, or none
    /// while it's away.
    hands: usize,
    /// Until when an absent player's slot is kept.
    kept: Option<Instant>,
}

/// What there is to hand on, once nothing is locked.
type Handing = Vec<(Feel, ConsoleOutput)>;

impl ConsoleState {
    fn slot_of(&self, key: &str) -> Option<usize> {
        let mine = |player: &Option<Player>| player.as_ref().is_some_and(|p| p.key == key);
        self.players.iter().position(mine)
    }

    /// Slot `wanted` if nobody has it or its player stayed away too long, else
    /// the first such one.
    fn free_slot(&self, wanted: Option<usize>, now: Instant) -> Option<usize> {
        let free = |player: &Option<Player>| {
            player
                .as_ref()
                .is_none_or(|p| p.hands == 0 && p.kept.is_none_or(|until| now >= until))
        };
        let slots = &self.players[..self.most()];
        wanted
            .filter(|slot| slots.get(*slot).is_some_and(free))
            .or_else(|| slots.iter().position(free))
    }

    fn most(&self) -> usize {
        self.most.unwrap_or(CONSOLE_SLOTS).min(CONSOLE_SLOTS)
    }

    /// Notes what the console asks now, and says what of it is news. Rumble
    /// is again and again while it lasts.
    fn asks(&mut self, wants: [ConsoleWants; CONSOLE_SLOTS], now: Instant) -> Handing {
        let mut handing = Vec::new();
        let before = self.players.iter().zip(&self.wants).zip(&wants);
        for (slot, ((player, before), wants)) in before.enumerate() {
            let feel = player.as_ref().and_then(|p| p.feel.as_ref());
            let Some(feel) = feel else { continue };
            if wants.rumble != before.rumble || rumbles(wants) {
                handing.push((feel.clone(), ConsoleOutput::Rumble(wants.rumble)));
            }
            if wants.lights != before.lights && wants.lights != 0 {
                handing.push((
                    feel.clone(),
                    ConsoleOutput::Lights(wants.lights, self.colour(slot)),
                ));
            }
        }
        self.rumbled = wants.iter().any(rumbles).then_some(now);
        self.wants = wants;
        handing
    }

    fn colour(&self, slot: usize) -> Option<[u8; 3]> {
        self.colours.map(|colours| colours[slot])
    }

    /// Stops all rumble: nothing says it goes on.
    fn still(&mut self, now: Instant) -> Handing {
        let wants = self.wants.map(|wants| ConsoleWants {
            rumble: NEUTRAL_RUMBLE,
            ..wants
        });
        if self.rumbled.is_none() {
            return Vec::new();
        }
        self.asks(wants, now)
    }

    /// As the window's state has it ([`Consoles::decorate`]); null for a
    /// node that has never been a console's.
    fn awake(&self) -> Option<bool> {
        if self.link == 0 {
            Some(false)
        } else {
            self.on.map(|on| on && self.asks)
        }
    }

    fn json(&self) -> Value {
        if self.links == 0 {
            return Value::Null;
        }
        let playing = self.players.iter().flatten().filter(|p| p.hands > 0);
        let mut waiting: Vec<&String> = self.waiting.iter().collect();
        waiting.sort();
        waiting.dedup(); // the halves of a pair are one player
        json!({
            "connected": self.link != 0,
            "on": self.on.filter(|_| self.link != 0),
            "awake": self.awake(),
            "playing": playing.count(),
            "waiting": waiting.len(),
            "most": self.most(),
        })
    }

    /// One of the devices `key` waits for a slot no longer.
    fn waits_no_more(&mut self, key: &str) {
        if let Some(at) = self.waiting.iter().position(|one| one == key) {
            self.waiting.swap_remove(at);
        }
    }

    fn away_for(&mut self, grace: Duration, now: Instant) -> bool {
        self.link == 0 && now.saturating_duration_since(*self.gone.get_or_insert(now)) > grace
    }
}

/// `wants` with its motors, if either runs, as HD rumble: what a console
/// asks goes on as that.
fn as_rumble(mut wants: ConsoleWants) -> ConsoleWants {
    let [strong, weak] = wants.motors;
    if (strong, weak) != (0, 0) {
        let [a, b, c, d] = frame(strong, weak);
        wants.rumble = [a, b, c, d, a, b, c, d];
    }
    wants
}

fn rumbles(wants: &ConsoleWants) -> bool {
    motors(wants.rumble) != (0, 0)
}

fn hand(handing: Handing) {
    for (feel, output) in handing {
        feel(output);
    }
}

impl Console {
    fn lock(&self) -> MutexGuard<'_, ConsoleState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The nodes that are plugged into consoles, and who plays there.
#[derive(Default)]
pub struct Consoles {
    all: Mutex<HashMap<String, Arc<Console>>>,
}

/// A device that plays on a console. Dropped, it lets go and its slot is
/// free.
pub struct Playing {
    console: Arc<Console>,
    serial: String,
    /// What tells it from the others.
    key: String,
    feel: Option<Feel>,
    /// It's one of its player's hands ([`Player::hands`]).
    playing: bool,
    /// The slot it takes if that's free.
    wanted: Option<usize>,
    /// How long its slot is kept once it's dropped.
    keep: Option<Duration>,
    /// Whether it has been said that all slots are taken.
    full: bool,
    /// [`ConsoleState::dealt`] when it took its slot.
    dealt: u64,
}

/// A console's node that is connected. Dropped, it isn't.
pub struct Connection {
    console: Arc<Console>,
    serial: String,
    link: u64,
}

impl fmt::Debug for Consoles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Consoles").finish_non_exhaustive()
    }
}

impl Consoles {
    fn console(&self, serial: &str) -> Arc<Console> {
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        all.entry(serial.to_owned()).or_default().clone()
    }

    /// Whether the console's node `serial` has been unreachable for longer
    /// than `grace`.
    #[must_use]
    pub fn is_away(&self, serial: &str, grace: Duration, now: Instant) -> bool {
        self.console(serial).lock().away_for(grace, now)
    }

    /// Whether that is otherwise now than when last asked, for any console.
    pub fn away_changed(&self, grace: Duration, now: Instant) -> bool {
        let all: Vec<_> = {
            let all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
            all.values().cloned().collect()
        };
        let mut changed = false;
        for console in all {
            let mut state = console.lock();
            let away = state.away_for(grace, now);
            changed |= std::mem::replace(&mut state.was_away, away) != away;
        }
        changed
    }

    /// Whether the console of node `serial` is on and reads controllers:
    /// `false` too while the node isn't connected, and `None` until it has
    /// said.
    #[must_use]
    pub fn is_awake(&self, serial: &str) -> Option<bool> {
        self.console(serial).lock().awake()
    }

    /// The nodes connected that are plugged into consoles, by serial.
    #[must_use]
    pub fn connected(&self) -> Vec<String> {
        let all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        let there = all.iter().filter(|(_, console)| console.lock().link != 0);
        there.map(|(serial, _)| serial.clone()).collect()
    }

    /// Adds what is known of the consoles to the window's `state`, of this
    /// server's own nodes and devices. `playing_at`: the serial of the
    /// console's node a device plays at, by its address.
    ///
    /// A console's node gets `console`: whether it's `connected` and the
    /// console is `on` (null: not said yet), and how many are `playing` and
    /// `waiting` for a free slot. A device there gets `plays_on` as its
    /// setting has it, `waiting` if the node is away, and `console_full` if
    /// it waits for a slot.
    pub fn decorate(&self, state: &mut Value, playing_at: impl Fn(&str) -> Option<String>) {
        let all: HashMap<String, Arc<Console>> = {
            let all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
            all.clone()
        };
        for node in state["nodes"].as_array_mut().into_iter().flatten() {
            let console = node["serial"].as_str().and_then(|serial| all.get(serial));
            // One that is a computer's again is no place to play.
            let again = node["settings"]["usb_port"] == "computer";
            node["console"] = console
                .map(|console| console.lock())
                .filter(|console| !again || console.link != 0)
                .map_or(Value::Null, |console| console.json());
            // Its devices can be sent to another server's console. A server
            // that doesn't say so is too old.
            node["any_console"] = json!(true);
        }
        for device in state["devices"].as_array_mut().into_iter().flatten() {
            if device["connected"] != true {
                continue;
            }
            let address = device["address"].as_str().unwrap_or_default();
            let Some(serial) = playing_at(address) else {
                continue;
            };
            // Sent on to the server that holds the console's node.
            if device["plays_on"].is_string() {
                device["read_by"] = device["plays_on"].take();
                device["plays_on"] = json!(format!("{NODE_PREFIX}{serial}"));
                continue;
            }
            let (away, full) = all.get(&serial).map_or((true, false), |console| {
                let console = console.lock();
                let mine = |key: &String| device["address"] == **key || device["busid"] == **key;
                (console.link == 0, console.waiting.iter().any(mine))
            });
            device["plays_on"] = json!(format!("{NODE_PREFIX}{serial}"));
            device["waiting"] = json!(away);
            device["console_full"] = json!(full && !away);
        }
    }

    /// The device `key` plays on the console of node `serial`, whether or not
    /// that is connected now. What the console asks of it goes to `feel`.
    #[must_use]
    pub fn play(&self, serial: &str, key: &str, feel: Option<Feel>) -> Playing {
        Playing {
            console: self.console(serial),
            serial: serial.to_owned(),
            key: key.to_owned(),
            feel,
            playing: false,
            wanted: None,
            keep: None,
            full: false,
            dealt: 0,
        }
    }

    /// Whether the console's node `serial` can be a mouse too, by its
    /// firmware ([`MOUSE_FIRMWARE`]).
    pub fn set_mouse(&self, serial: &str, can: bool) {
        let console = self.console(serial);
        let mut state = console.lock();
        if state.sender.mice.is_some() != can {
            state.sender.mice = can.then(Default::default);
        }
    }

    /// Whether it can, as last said.
    #[must_use]
    pub fn has_mouse(&self, serial: &str) -> bool {
        self.console(serial).lock().sender.mice.is_some()
    }

    /// The console's node `serial` is `most` controllers. If that is another
    /// number than before, everyone there takes a slot anew.
    pub fn set_most(&self, serial: &str, most: usize) {
        let known = {
            let all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
            all.contains_key(serial)
        };
        if !known && most == CONSOLE_SLOTS {
            return; // as a console's node starts
        }
        let console = self.console(serial);
        let mut state = console.lock();
        if state.most() == most {
            return;
        }
        let now = Instant::now();
        let handing = state.still(now);
        state.most = Some(most);
        state.dealt += 1;
        for slot in 0..CONSOLE_SLOTS {
            state.players[slot] = None;
            state.sender.set(slot, None, None, now);
        }
        drop(state);
        hand(handing);
        console.changed.notify_all();
    }

    /// The console draws the controllers of node `serial` in `colours`: the
    /// lights of those who play there follow.
    pub fn set_colours(&self, serial: &str, colours: [[u8; 3]; CONSOLE_SLOTS]) {
        let console = self.console(serial);
        let mut state = console.lock();
        if state.colours.replace(colours) == Some(colours) {
            return;
        }
        let lit = state.players.iter().zip(&state.wants).zip(colours);
        let handing: Handing = lit
            .filter(|((_, wants), _)| wants.lights != 0)
            .filter_map(|((player, wants), colour)| {
                let feel = player.as_ref()?.feel.clone()?;
                Some((feel, ConsoleOutput::Lights(wants.lights, Some(colour))))
            })
            .collect();
        drop(state);
        hand(handing);
    }

    /// The console's node `serial` is connected: its frames go to `outputs`,
    /// what is held also by `road`. Everything held now goes to it at once.
    #[must_use]
    pub fn connect(
        &self,
        serial: &str,
        outputs: mpsc::Sender<Message>,
        road: Option<Arc<Road>>,
    ) -> Connection {
        let console = self.console(serial);
        let mut state = console.lock();
        state.links += 1;
        state.link = state.links;
        let link = state.link;
        // The node starts afresh, and so do the numbers.
        let held = state.sender.slots;
        state.sender = Sender {
            mice: state.sender.mice,
            ..Sender::default()
        };
        state.gone = None;
        state.on = None;
        state.wants = Default::default();
        for (slot, pad) in held.into_iter().enumerate() {
            state.sender.set(slot, pad, None, Instant::now());
        }
        drop(state);
        console.changed.notify_all();
        let sending = console.clone();
        let started = thread::Builder::new()
            .name("console".into())
            .spawn(move || run_sender(&sending, link, &outputs, road.as_deref()));
        if let Err(e) = started {
            warn!("node {serial}: can't send to its console: {e}");
        }
        Connection {
            console,
            serial: serial.to_owned(),
            link,
        }
    }
}

/// Sends what is due to one console's node until its connection ends.
fn run_sender(console: &Console, link: u64, outputs: &mpsc::Sender<Message>, road: Option<&Road>) {
    let mut by_link: Option<Instant> = None;
    let mut state = console.lock();
    while state.link == link {
        let due = state.sender.due();
        let now = Instant::now(); // after `due`, which can be this moment
        let silent = state.rumbled.map(|at| at + RUMBLE_SILENCE);
        if silent.is_some_and(|at| now >= at) {
            let handing = state.still(now);
            drop(state);
            hand(handing);
            state = console.lock();
            continue;
        }
        if due.is_none_or(|due| due > now) {
            let next = due.into_iter().chain(silent).min();
            let wait = next.map_or(Duration::from_secs(60), |at| at - now);
            state = console
                .changed
                .wait_timeout(state, wait)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            continue;
        }
        let overdue = state.sender.overdue(now);
        let message = Message::ConsoleInput(Box::new(state.sender.next(now)));
        drop(state);
        let by_udp = road.is_some_and(|road| road.send(&message));
        let link_free = by_link.is_none_or(|at| now.duration_since(at) >= LINK_GAP);
        if (!by_udp && !overdue) || (overdue && link_free) {
            by_link = Some(now);
            if outputs.send(message).is_err() {
                return;
            }
        }
        state = console.lock();
    }
}

impl Playing {
    /// Whether this is `key` on the console of node `serial`.
    #[must_use]
    pub fn is(&self, serial: &str, key: &str) -> bool {
        self.serial == serial && self.key == key
    }

    /// It takes the slot of player `number` (from 1) if that's free: the one
    /// chosen for it.
    #[must_use]
    pub fn as_player(mut self, number: Option<u8>) -> Self {
        self.wanted = number.and_then(|n| usize::from(n).checked_sub(1));
        self
    }

    /// What it holds now. `arrived`: when that report came to its node, µs on
    /// this PC's clock, for the delay.
    pub fn hold(&mut self, pad: PadState, arrived: Option<i64>) {
        self.hold_and_move(pad, MouseMove::default(), arrived);
    }

    /// The same, and how far the mouse its touchpad is went meanwhile.
    pub fn hold_and_move(&mut self, pad: PadState, moved: MouseMove, arrived: Option<i64>) {
        let now = Instant::now();
        let mut state = self.console.lock();
        if state.dealt != self.dealt {
            self.dealt = state.dealt;
            self.playing = false;
        }
        let slot = match state.slot_of(&self.key) {
            Some(slot) => slot,
            None => {
                let Some(free) = state.free_slot(self.wanted, now) else {
                    if !self.full {
                        self.full = true;
                        state.waiting.push(self.key.clone());
                        let most = state.most();
                        drop(state);
                        warn!(
                            "node {}: its console has {most} player(s) already, as many as it can",
                            self.serial
                        );
                    }
                    return;
                };
                state.players[free] = Some(Player {
                    key: self.key.clone(),
                    feel: None,
                    hands: 0,
                    kept: None,
                });
                info!(
                    "node {}: {} is controller {} of its console{}",
                    self.serial,
                    self.key,
                    free + 1,
                    if state.link == 0 {
                        ", once it's connected"
                    } else {
                        ""
                    }
                );
                free
            }
        };
        if std::mem::take(&mut self.full) {
            state.waits_no_more(&self.key);
        }
        let comes = !std::mem::replace(&mut self.playing, true);
        if let Some(player) = state.players[slot].as_mut().filter(|_| comes) {
            player.hands += 1;
            player.kept = None;
            player.feel.clone_from(&self.feel);
        }
        let lights = ConsoleOutput::Lights(state.wants[slot].lights, state.colour(slot));
        let lit = state.wants[slot].lights != 0;
        state.sender.moved(slot, moved);
        state.sender.set(slot, Some(pad), arrived, now);
        drop(state);
        self.console.changed.notify_all();
        // The console set them before it came, and won't again.
        if let Some(feel) = self.feel.as_ref().filter(|_| comes && lit) {
            feel(lights);
        }
    }

    /// The device is away, not moved elsewhere: once this is dropped its slot
    /// is kept for it for `grace`.
    pub fn keep_slot(&mut self, grace: Duration) {
        self.keep = Some(grace);
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        if self.full {
            self.console.lock().waits_no_more(&self.key);
        }
        if !self.playing {
            return;
        }
        let now = Instant::now();
        let mut state = self.console.lock();
        if state.dealt != self.dealt {
            return; // its slot went then
        }
        let Some(slot) = state.slot_of(&self.key) else {
            return;
        };
        let Some(player) = &mut state.players[slot] else {
            return;
        };
        player.hands -= 1;
        if player.hands > 0 {
            return; // the other Joy-Con plays on
        }
        let feel = player.feel.take();
        if let Some(keep) = self.keep {
            player.kept = Some(now + keep);
        } else {
            state.players[slot] = None;
        }
        state.sender.set(slot, None, None, now);
        let rumbles = rumbles(&state.wants[slot]);
        drop(state);
        self.console.changed.notify_all();
        if let Some(feel) = feel.filter(|_| rumbles) {
            feel(ConsoleOutput::Rumble(NEUTRAL_RUMBLE));
        }
        info!(
            "node {}: controller {} of its console is {}",
            self.serial,
            slot + 1,
            if self.keep.is_some() {
                "kept for its player, who is away"
            } else {
                "free"
            }
        );
    }
}

impl Connection {
    /// `CONSOLE_STATUS`: whether the console is on.
    pub fn is_on(&self, on: bool) {
        let mut state = self.console.lock();
        if state.on.replace(on) != Some(on) {
            let now = if on { "on" } else { "off or asleep" };
            info!("node {}: its console is {now}", self.serial);
        }
    }

    /// `CONSOLE_STATUS`: whether it reads any controller.
    pub fn asks_for(&self, any: bool) {
        self.console.lock().asks = any;
    }

    /// `CONSOLE_OUTPUT`: what the console asks of each controller now.
    pub fn wants(&self, wants: [ConsoleWants; CONSOLE_SLOTS]) {
        let wants = wants.map(as_rumble);
        let mut state = self.console.lock();
        let quiet = state.rumbled.is_none();
        let handing = state.asks(wants, Instant::now());
        let begins = quiet && state.rumbled.is_some();
        drop(state);
        hand(handing);
        if begins {
            self.console.changed.notify_all(); // so its end isn't missed
        }
    }

    /// `CONSOLE_INPUT_ACK`: the node has everything up to `number`, and
    /// showed state `shown` at `at` (µs on this PC's clock).
    pub fn acked(&self, number: u32, shown: u32, at: Option<i64>) {
        let now = Instant::now();
        let mut state = self.console.lock();
        state.sender.acked(number, now);
        let delay = at.and_then(|at| state.sender.shown(shown, at));
        let summary = delay.and_then(|delay| state.delays.add(delay, now));
        drop(state);
        if let Some(summary) = summary {
            info!(
                "node {}: from a controller's node to the console: {summary}",
                self.serial
            );
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let mut state = self.console.lock();
        let mut handing = Vec::new();
        if state.link == self.link {
            let now = Instant::now();
            state.link = 0;
            state.gone = Some(now);
            handing = state.still(now);
        }
        drop(state);
        hand(handing);
        self.console.changed.notify_all();
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    fn held(buttons: u32) -> PadState {
        PadState {
            buttons,
            ..pad_state(&State::default(), Faces::default())
        }
    }

    #[test]
    fn the_window_is_told_who_plays_and_who_waits() {
        const NODE: &str = "28CDC10000A1";
        let consoles = Consoles::default();
        let tell = || {
            let device = |n: usize| {
                json!({"address": n.to_string(), "busid": "9-9", "connected": true,
                       "plays_on": null})
            };
            let mut state = json!({
                "nodes": [{"serial": NODE}, {"serial": "28CDC10000A2"}],
                "devices": (0..6).map(device).collect::<Vec<_>>(),
            });
            // The last one plays on this PC.
            consoles.decorate(&mut state, |address| {
                (address != "5").then(|| NODE.to_owned())
            });
            state
        };
        let state = tell();
        assert_eq!(state["nodes"][0]["console"], Value::Null, "not a console's");
        assert_eq!(state["devices"][0]["waiting"], true, "its node isn't there");

        let (outputs, _sent) = mpsc::channel();
        let connection = consoles.connect(NODE, outputs, None);
        connection.is_on(true);
        connection.asks_for(true);
        let mut players: Vec<Playing> = (0..5)
            .map(|n| consoles.play(NODE, &n.to_string(), None))
            .collect();
        for player in &mut players {
            player.hold(held(0), None);
            player.hold(held(0), None);
        }
        let state = tell();
        let console = json!({"connected": true, "on": true, "awake": true, "playing": 4, "waiting": 1, "most": 4});
        assert_eq!(state["nodes"][0]["console"], console);
        assert_eq!(state["nodes"][1]["console"], Value::Null);
        let devices = &state["devices"];
        assert_eq!(devices[0]["plays_on"], format!("node:{NODE}"));
        assert_eq!(devices[0]["waiting"], false);
        assert_eq!(devices[0]["console_full"], false);
        assert_eq!(devices[4]["console_full"], true);
        assert_eq!(devices[5]["plays_on"], Value::Null, "left as it was");

        // One goes, and the fifth has its place.
        players.remove(0);
        players[3].hold(held(0), None);
        let state = tell();
        assert_eq!(state["nodes"][0]["console"]["waiting"], 0);
        assert_eq!(state["nodes"][0]["console"]["playing"], 4);
        drop(connection);
        let console = &tell()["nodes"][0]["console"];
        assert_eq!(console["connected"], false);
        assert_eq!(console["on"], Value::Null);
    }

    #[test]
    fn a_setting_names_a_node_only_with_a_plain_serial() {
        assert_eq!(node_of("node:28CDC10000A1"), Some("28CDC10000A1"));
        for other in ["this", "node:", "node:../x", "28CDC10000A1"] {
            assert_eq!(node_of(other), None, "{other}");
        }
    }

    #[test]
    fn controls_become_a_pro_controllers() {
        let mut controls = State {
            buttons: button::A | button::X | button::DPAD_LEFT | button::GUIDE | button::SHARE,
            left_trigger: 127,
            right_trigger: 128,
            left_x: i16::MIN,
            left_y: i16::MAX,
            ..State::default()
        };
        let labels = Faces {
            by_label: true,
            ..Faces::default()
        };
        let pad = pad_state(&controls, labels);
        let others = pro_button::LEFT | pro_button::HOME | pro_button::CAPTURE | pro_button::ZR;
        assert_eq!(pad.buttons, pro_button::A | pro_button::X | others);
        assert_eq!((pad.left_x, pad.left_y), (0x200, 0xE00));
        assert_eq!((pad.right_x, pad.right_y), (0x800, 0x800));
        controls.left_trigger = 0;
        let pad = pad_state(&controls, Faces::default());
        assert_eq!(pad.buttons, pro_button::B | pro_button::Y | others);
        assert_eq!(pad.triggers, None, "a Pro Controller's are buttons");
        let xbox = Faces {
            kind: Kind::Xbox360,
            ..labels
        };
        let pad = pad_state(&controls, xbox);
        assert_eq!(pad.triggers, Some([0, 128]));
        assert_eq!(pad.buttons, pro_button::B | pro_button::Y | others);
    }

    #[test]
    fn a_node_of_fewer_controllers_has_fewer_players() {
        const NODE: &str = "28CDC10000A1";
        let consoles = Consoles::default();
        let (outputs, _sent) = mpsc::channel();
        let connection = consoles.connect(NODE, outputs, None);
        let mut players: Vec<Playing> = (0..3)
            .map(|n| consoles.play(NODE, &n.to_string(), None))
            .collect();
        let hold = |players: &mut Vec<Playing>| {
            for player in players {
                player.hold(held(0), None);
            }
        };
        let told = || {
            let json = consoles.console(NODE).lock().json();
            (json["playing"].clone(), json["waiting"].clone())
        };
        hold(&mut players);
        assert_eq!(told(), (json!(3), json!(0)));
        consoles.set_most(NODE, 1);
        assert_eq!(told(), (json!(0), json!(0)), "dealt anew");
        hold(&mut players);
        hold(&mut players);
        assert_eq!(told(), (json!(1), json!(2)));
        players.remove(0); // the one that plays
        hold(&mut players);
        assert_eq!(told(), (json!(1), json!(1)));
        consoles.set_most(NODE, 4);
        // One that goes before it has held anything again.
        players.remove(0);
        hold(&mut players);
        assert_eq!(told(), (json!(1), json!(0)));
        drop(connection);
    }

    #[test]
    fn motors_become_rumble() {
        let wants = as_rumble(ConsoleWants {
            rumble: NEUTRAL_RUMBLE,
            motors: [255, 0],
            ..ConsoleWants::default()
        });
        let (strong, weak) = motors(wants.rumble);
        assert!(strong > 250 && weak == 0, "{strong} {weak}");
        let still = ConsoleWants {
            rumble: NEUTRAL_RUMBLE,
            ..ConsoleWants::default()
        };
        assert_eq!(as_rumble(still), still);
    }

    #[test]
    fn a_press_goes_until_confirmed_and_the_state_goes_on() {
        let t = Instant::now();
        let mut sender = Sender::default();
        assert_eq!(sender.due(), None, "nobody plays");
        sender.set(0, Some(held(0)), None, t);
        sender.next(t);
        sender.set(0, Some(held(8)), Some(1_000), t + MS);
        sender.set(0, Some(held(0)), Some(3_000), t + 2 * MS);
        assert_eq!(sender.due(), Some(t + GAP), "together");
        let packet = sender.next(t + GAP);
        let changes: Vec<_> = packet
            .changes
            .iter()
            .map(|c| (c.behind, c.buttons))
            .collect();
        assert_eq!((packet.number, changes), (3, vec![(1, 8), (0, 0)]));
        assert_eq!(sender.due(), Some(t + GAP + REPEAT_FIRST));
        assert_eq!(sender.next(t + 20 * MS).changes.len(), 2);
        assert_eq!(sender.due(), Some(t + 20 * MS + 2 * REPEAT_FIRST));

        sender.acked(2, t + 21 * MS);
        assert_eq!(sender.next(t + 50 * MS).changes.len(), 1);
        sender.acked(3, t + 51 * MS);
        assert_eq!(sender.shown(2, 9_000), Some(8_000));
        assert_eq!(sender.shown(2, 9_500), None, "once");
        assert_eq!(sender.due(), Some(t + 50 * MS + REPEAT_REST));
        assert!(sender.next(t + 150 * MS).changes.is_empty());
        assert!(!sender.overdue(t + 900 * MS), "nothing is owed");

        sender.set(0, None, None, t + 200 * MS);
        assert_eq!(sender.next(t + 200 * MS).slots, [None; CONSOLE_SLOTS]);
        assert!(sender.overdue(t + 350 * MS));
        sender.acked(4, t + 351 * MS);
        assert_eq!(sender.due(), None, "all let go of, and confirmed");
    }

    #[test]
    fn old_changes_arent_pressed_and_a_packet_has_sixteen() {
        let t = Instant::now();
        let mut sender = Sender::default();
        for n in 0..20 {
            sender.set(1, Some(held(1 << (n % 2))), None, t);
        }
        assert_eq!(sender.next(t).changes.len(), MOST_CHANGES);
        let late = sender.next(t + TOO_OLD);
        assert!(late.changes.is_empty());
        assert_eq!(late.slots[1], Some(held(2)), "still held");
    }

    #[test]
    fn players_take_free_slots_and_what_they_hold_goes_to_a_node_that_returns() {
        let consoles = Consoles::default();
        let mut first = consoles.play("A1", "1-1", None);
        let mut second = consoles.play("A1", "1-2", None);
        first.hold(held(1), None);
        second.hold(held(2), None);
        let (tx, rx) = mpsc::channel();
        let connection = consoles.connect("A1", tx, None);
        let next = || match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            Message::ConsoleInput(input) => input.slots,
            other => panic!("{other:?}"),
        };
        assert_eq!(next(), [Some(held(1)), Some(held(2)), None, None]);
        drop(first);
        while next() != [None, Some(held(2)), None, None] {}
        let mut third = consoles.play("A1", "1-3", None);
        third.hold(held(4), None);
        while next() != [Some(held(4)), Some(held(2)), None, None] {}
        drop(connection);
        while rx.recv_timeout(Duration::from_secs(5)).is_ok() {}
    }

    /// The slots that are held, from the numbers alone.
    fn slots(consoles: &Consoles) -> Vec<Option<u32>> {
        let console = consoles.console("A1");
        let state = console.lock();
        let held = state.sender.slots.iter();
        held.map(|slot| slot.map(|pad| pad.buttons)).collect()
    }

    #[test]
    fn a_chosen_player_takes_its_own_slot_while_that_is_free() {
        let consoles = Consoles::default();
        let play = |key: &str, number| consoles.play("A1", key, None).as_player(number);
        let mut third = play("1-1", Some(3));
        let mut also = play("1-2", Some(3));
        let mut beyond = play("1-3", Some(8));
        third.hold(held(3), None);
        also.hold(held(1), None);
        beyond.hold(held(2), None);
        assert_eq!(slots(&consoles), [Some(1), Some(2), Some(3), None]);
    }

    #[test]
    fn a_pairs_halves_are_one_player_and_an_absent_one_keeps_its_slot() {
        let consoles = Consoles::default();
        let mut left = consoles.play("A1", "1-1", None);
        let mut right = consoles.play("A1", "1-1", None);
        left.hold(held(1), None);
        right.hold(held(3), None);
        assert_eq!(slots(&consoles), [Some(3), None, None, None]);
        drop(left);
        assert_eq!(
            slots(&consoles),
            [Some(3), None, None, None],
            "the right one"
        );

        // Out of range: whoever comes meanwhile gets another slot.
        right.keep_slot(Duration::from_secs(60));
        drop(right);
        assert_eq!(slots(&consoles), [None; 4]);
        let mut other = consoles.play("A1", "1-2", None);
        other.hold(held(4), None);
        let mut back = consoles.play("A1", "1-1", None);
        back.hold(held(8), None);
        assert_eq!(slots(&consoles), [Some(8), Some(4), None, None]);
        // Away for too long, and moved elsewhere: free.
        back.keep_slot(Duration::ZERO);
        drop(back);
        let mut more: Vec<_> = (3..7)
            .map(|n| consoles.play("A1", &format!("1-{n}"), None))
            .collect();
        for (n, player) in (0..).zip(&mut more) {
            player.hold(held(16 << n), None);
        }
        assert_eq!(
            slots(&consoles),
            [Some(16), Some(4), Some(32), Some(64)],
            "a fifth waits"
        );
        drop(other);
        more[3].hold(held(1), None);
        assert_eq!(slots(&consoles)[1], Some(1), "until one is free");
    }

    #[test]
    fn rumble_and_lights_reach_the_player_and_rumble_ends_with_silence() {
        let (told, telling) = mpsc::channel();
        let feel: Feel = Arc::new(move |output| {
            let _ = told.send(output);
        });
        let consoles = Consoles::default();
        let (tx, _rx) = mpsc::channel();
        let connection = consoles.connect("A1", tx, None);
        // The console set the lights before anybody played.
        let mut wants = [ConsoleWants::default(); CONSOLE_SLOTS];
        wants[0].lights = 0x03;
        connection.wants(wants);
        let mut player = consoles.play("A1", "1-1", Some(feel));
        player.hold(held(0), None);
        assert_eq!(telling.try_recv(), Ok(ConsoleOutput::Lights(3, None)));
        // Another colour from the window: the light follows, once.
        let mut colours = [[1, 2, 3]; CONSOLE_SLOTS];
        colours[0] = [9, 8, 7];
        consoles.set_colours("A1", colours);
        consoles.set_colours("A1", colours);
        let mine = ConsoleOutput::Lights(3, Some([9, 8, 7]));
        assert_eq!(telling.try_iter().collect::<Vec<_>>(), [mine]);
        assert_eq!(mine.light_colour(), Some([9, 8, 7]));
        connection.wants(wants);
        assert!(telling.try_recv().is_err(), "nothing new");

        wants[0].rumble = [0, 1, 0x40, 0x72, 0, 1, 0x40, 0x40];
        let began = Instant::now();
        connection.wants(wants);
        assert_eq!(
            telling.try_recv(),
            Ok(ConsoleOutput::Rumble(wants[0].rumble))
        );
        let still = Ok(ConsoleOutput::Rumble(NEUTRAL_RUMBLE));
        assert_eq!(telling.recv_timeout(Duration::from_secs(5)), still);
        assert!(began.elapsed() >= RUMBLE_SILENCE);

        // The node's connection ends, and the player leaves: both stop it.
        connection.wants(wants);
        drop(connection);
        assert_eq!(telling.try_iter().last(), still.ok());
        let connection = consoles.connect("A1", mpsc::channel().0, None);
        connection.wants(wants);
        drop(player);
        assert_eq!(
            telling.try_iter().last(),
            Some(ConsoleOutput::Rumble(NEUTRAL_RUMBLE))
        );
    }

    #[test]
    fn a_console_is_away_once_its_node_was_gone_for_the_grace_period() {
        let consoles = Consoles::default();
        let grace = Duration::from_secs(10);
        let t = Instant::now();
        assert!(!consoles.is_away("A1", grace, t), "it may be on its way");
        assert!(!consoles.away_changed(grace, t + grace));
        assert!(consoles.away_changed(grace, t + 2 * grace));
        assert!(!consoles.away_changed(grace, t + 2 * grace), "said once");
        let connection = consoles.connect("A1", mpsc::channel().0, None);
        assert!(!consoles.is_away("A1", grace, t + 3 * grace));
        assert!(consoles.away_changed(grace, t + 3 * grace));
        assert_eq!(consoles.connected(), ["A1"]);
        drop(connection);
        assert!(!consoles.is_away("A1", grace, Instant::now()));
    }

    #[test]
    fn a_mouse_goes_on_from_where_it_was() {
        const NODE: &str = "28CDC10000A1";
        let consoles = Consoles::default();
        let mut playing = consoles.play(NODE, "one", None);
        let by = |x, y, wheel| MouseMove {
            x,
            y,
            wheel,
            buttons: 0,
        };
        let total = || consoles.console(NODE).lock().sender.slots[0].unwrap().mouse;
        playing.hold_and_move(held(0), by(5, 5, 1), None);
        assert_eq!(total(), None, "an older node");
        assert!(!consoles.has_mouse(NODE));

        consoles.set_mouse(NODE, true);
        playing.hold_and_move(held(0), by(300, -2, -1), None);
        consoles.set_mouse(NODE, true);
        playing.hold_and_move(held(0), by(-1, 1, 0), None);
        let expected = MouseTotal {
            x: 299,
            y: u16::MAX,
            wheel: u8::MAX,
        };
        assert_eq!(total(), Some(expected));
        playing.hold(held(1), None);
        assert_eq!(total(), Some(expected));
        assert_eq!(mouse_buttons(3), 0x30);
    }

    #[test]
    fn what_a_console_asks_as_an_xbox_360_host_would() {
        let loud = ConsoleOutput::Rumble([0, 1, 0x40, 0x72, 0, 0xC9, 0x40, 0x40]);
        let message = loud.for_xbox360().unwrap();
        let both = Some(xbox360::Output::Rumble {
            strong: 255,
            weak: 255,
        });
        assert_eq!(xbox360::parse_output(&message), both);
        for (lights, player) in [(0x01, 1), (0x70, 3), (0x0F, 4)] {
            let ring = ConsoleOutput::Lights(lights, None).for_xbox360().unwrap();
            assert_eq!(xbox360::ring_player(ring[2]), Some(player));
        }
        for lights in [0, 0x09] {
            assert_eq!(ConsoleOutput::Lights(lights, None).for_xbox360(), None);
        }
    }
}
