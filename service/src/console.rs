//! Playing on a game console: what the server sends a node whose USB port is
//! a console's (`protocol/tunnel.md` §23, `docs/console-usb-plan.md`).
//!
//! Each such node has four controllers, its slots. A device plays there when
//! its `computer` setting is `node:<serial>`: the thread of the node it's
//! connected to says what it holds ([`Consoles::play`], [`Playing::hold`]),
//! and it takes the first slot free. One thread per console's node sends
//! that, by UDP where it gets through, so a lost packet holds nothing up.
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

use crate::tunnel::input::Road;
use crate::tunnel::message::{
    ConsoleChange, ConsoleInput, Message, PadState, CONSOLE_SLOTS, MAX_NODE_SERIAL,
};
use crate::xbox360::{button, State};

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

/// States remembered for the delay worked out when the node shows them.
const MOST_ARRIVALS: usize = 256;
/// The delay is logged this long after playing began, then this often.
const FIRST_SUMMARY: Duration = Duration::from_secs(10);
const NEXT_SUMMARY: Duration = Duration::from_secs(300);

/// A stick's centre and reach on the node's controllers
/// (`firmware/src/pro_pad.h`).
const STICK_CENTRE: i32 = 0x800;
const STICK_REACH: i32 = 0x600;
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
    pub const DOWN   : u32 = 1 << 16;
    pub const UP     : u32 = 1 << 17;
    pub const RIGHT  : u32 = 1 << 18;
    pub const LEFT   : u32 = 1 << 19;
    pub const L      : u32 = 1 << 22;
    pub const ZL     : u32 = 1 << 23;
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

/// `controls` as a Pro Controller's. `by_label`: A is A, wherever it is on
/// the controller; else each face button is the one in its place (an Xbox
/// controller's A, at the bottom, is B). The same goes for a Nintendo
/// controller, whose controls come with its buttons already placed so.
#[must_use]
pub fn pad_state(controls: &State, by_label: bool) -> PadState {
    use pro_button as pro;
    let (a, b, x, y) = if by_label {
        (pro::A, pro::B, pro::X, pro::Y)
    } else {
        (pro::B, pro::A, pro::Y, pro::X)
    };
    let mut buttons = [
        (button::A, a),
        (button::B, b),
        (button::X, x),
        (button::Y, y),
        (button::LB, pro::L),
        (button::RB, pro::R),
        (button::BACK, pro::MINUS),
        (button::START, pro::PLUS),
        (button::GUIDE, pro::HOME),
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
    }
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
}

impl Sender {
    /// `slot` holds `pad` (`None`: nobody plays there); its report arrived
    /// at `arrived` ([`Playing::hold`]).
    fn set(&mut self, slot: usize, pad: Option<PadState>, arrived: Option<i64>, now: Instant) {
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
    players: [Option<String>; CONSOLE_SLOTS],
    sender: Sender,
    delays: Delays,
    /// The connection it's reached by now; 0: none.
    link: u64,
    links: u64,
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
    /// Whether it has been said that all slots are taken.
    full: bool,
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

    /// The device `key` plays on the console of node `serial`, whether or not
    /// that is connected now.
    #[must_use]
    pub fn play(&self, serial: &str, key: &str) -> Playing {
        Playing {
            console: self.console(serial),
            serial: serial.to_owned(),
            key: key.to_owned(),
            full: false,
        }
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
        state.sender = Sender::default();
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
        let now = Instant::now();
        let wait = state.sender.due().map(|due| due.duration_since(now));
        if wait != Some(Duration::ZERO) {
            let wait = wait.unwrap_or(Duration::from_secs(60));
            state = console
                .changed
                .wait_timeout(state, wait)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            continue;
        }
        let overdue = state.sender.overdue(now);
        let message = Message::ConsoleInput(state.sender.next(now));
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

    /// What it holds now. `arrived`: when that report came to its node, µs on
    /// this PC's clock, for the delay.
    pub fn hold(&mut self, pad: PadState, arrived: Option<i64>) {
        let mut state = self.console.lock();
        let mine = |player: &Option<String>| player.as_ref() == Some(&self.key);
        let slot = match state.players.iter().position(mine) {
            Some(slot) => slot,
            None => {
                let Some(free) = state.players.iter().position(Option::is_none) else {
                    drop(state);
                    if !self.full {
                        self.full = true;
                        warn!("node {}: its console has four players already", self.serial);
                    }
                    return;
                };
                state.players[free] = Some(self.key.clone());
                self.full = false;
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
        state.sender.set(slot, Some(pad), arrived, Instant::now());
        drop(state);
        self.console.changed.notify_all();
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        let mut state = self.console.lock();
        let mine = |player: &Option<String>| player.as_ref() == Some(&self.key);
        if let Some(slot) = state.players.iter().position(mine) {
            state.players[slot] = None;
            state.sender.set(slot, None, None, Instant::now());
            info!(
                "node {}: controller {} of its console is free",
                self.serial,
                slot + 1
            );
        }
        drop(state);
        self.console.changed.notify_all();
    }
}

impl Connection {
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
        if state.link == self.link {
            state.link = 0;
        }
        drop(state);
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
            ..pad_state(&State::default(), true)
        }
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
            buttons: button::A | button::X | button::DPAD_LEFT | button::GUIDE,
            left_trigger: 127,
            right_trigger: 128,
            left_x: i16::MIN,
            left_y: i16::MAX,
            ..State::default()
        };
        let pad = pad_state(&controls, true);
        let others = pro_button::LEFT | pro_button::HOME | pro_button::ZR;
        assert_eq!(pad.buttons, pro_button::A | pro_button::X | others);
        assert_eq!((pad.left_x, pad.left_y), (0x200, 0xE00));
        assert_eq!((pad.right_x, pad.right_y), (0x800, 0x800));
        controls.left_trigger = 0;
        let pad = pad_state(&controls, false);
        assert_eq!(pad.buttons, pro_button::B | pro_button::Y | others);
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
        let mut first = consoles.play("A1", "1-1");
        let mut second = consoles.play("A1", "1-2");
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
        let mut third = consoles.play("A1", "1-3");
        third.hold(held(4), None);
        while next() != [Some(held(4)), Some(held(2)), None, None] {}
        drop(connection);
        while rx.recv_timeout(Duration::from_secs(5)).is_ok() {}
    }
}
