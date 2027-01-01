//! A Pro Controller, a Joy-Con pair or a single sideways Joy-Con presented
//! as an Xbox 360 controller (the owner's `presentation = "xbox360"`).
//!
//! - **Controls** are merged as for the Pro Controller (each Joy-Con gives
//!   its own buttons and stick; a single Joy-Con is turned sideways first),
//!   then mapped by position: B (south) is Xbox A, A (east) B, Y (west) X,
//!   X (north) Y; L and R are the bumpers, ZL and ZR the triggers (fully in
//!   or out); Minus is Back, Plus Start, Home Guide. Capture has no Xbox
//!   360 button: it only counts on a game console (a single left Joy-Con's Capture is Home,
//!   so Guide, as in its Pro Controller form). SL and SR of a pair are
//!   dropped.
//! - **Sticks** are scaled with each stick's own calibration (user
//!   calibration if set, else factory), so full travel is full scale.
//! - **Rumble**: the low-frequency motor drives the 160 Hz band and the
//!   high-frequency one the 320 Hz band ([`super::super::rumble`]), the
//!   same frame on every actuator. While it's on it's given again every
//!   [`RUMBLE_REFRESH`], as SDL does: the host only says when it changes.
//! - **Player ring** becomes the player lights (player n lights the first
//!   n, as a Switch does).

// =============================================================================
// Imports
// =============================================================================

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::super::{rumble, sub, unpack, Role};
use super::{sideways, Half, Pad, StickCal, LEFT_SHARED, RIGHT_SHARED, SIDE_BUTTONS};
use crate::console::ConsoleOutput;
use crate::descriptors::DescriptorError;
use crate::device::{DeviceHandler, VirtualDevice};
use crate::passthrough;
use crate::sync::lock;
use crate::tunnel::message::DevConnected;
use crate::xbox360::{self, button, Output, State};

// =============================================================================
// Constants
// =============================================================================

/// One actuator's frame with the motors stopped.
pub(super) const RUMBLE_OFF: [u8; 4] = [0x00, 0x01, 0x40, 0x40];
/// How often rumble that is on is given to the controller again.
const RUMBLE_REFRESH: Duration = Duration::from_millis(50);

// =============================================================================
// Types
// =============================================================================

/// The virtual Xbox 360 controller's host side: rumble and player ring.
struct XboxHandler {
    pad: Arc<Mutex<Pad>>,
}

// =============================================================================
// Public API
// =============================================================================

/// The virtual Xbox 360 controller, driven by `pad` (made with
/// [`Pad::into_xbox360`]).
///
/// # Errors
/// [`DescriptorError`] only if the built-in descriptors are inconsistent.
pub fn xbox_device(
    dev: &DevConnected,
    pad: Arc<Mutex<Pad>>,
    product: &str,
) -> Result<VirtualDevice, DescriptorError> {
    xbox360::device(
        product,
        &passthrough::serial(dev),
        Box::new(XboxHandler { pad }),
    )
}

impl Pad {
    /// The presented controls as an Xbox 360 controller's.
    pub(in crate::profile::switch) fn xbox_state(&self) -> State {
        let full = |role| self.half(role).and_then(|h| h.link.full().map(|f| (h, f)));
        // Report bytes 3, 4 and 5, and the sticks from -1 to 1.
        let mut bytes = [0u8; 3];
        let mut left = [0.0; 2];
        let mut right = [0.0; 2];
        if self.single {
            if let Some((half, f)) = self
                .halves
                .first()
                .and_then(|h| h.link.full().map(|f| (h, f)))
            {
                let mut state = [0u8; 11];
                let cal = self.stick_cal(half, half.role == Role::Right);
                sideways(&mut state, half.role, &f, cal);
                bytes.copy_from_slice(&state[1..4]);
                left = normalised(&StickCal::default(), &state[4..7]);
            }
        } else if !self.pair {
            if let Some((half, f)) = full(Role::Whole) {
                bytes.copy_from_slice(&f[3..6]);
                left = normalised(&self.stick_cal(half, false), &f[6..9]);
                right = normalised(&self.stick_cal(half, true), &f[9..12]);
            }
        } else {
            if let Some((half, r)) = full(Role::Right) {
                bytes[0] = r[3] & !SIDE_BUTTONS;
                bytes[1] |= r[4] & RIGHT_SHARED;
                right = normalised(&self.stick_cal(half, true), &r[9..12]);
            }
            if let Some((half, l)) = full(Role::Left) {
                bytes[1] |= l[4] & LEFT_SHARED;
                bytes[2] = l[5] & !SIDE_BUTTONS;
                left = normalised(&self.stick_cal(half, false), &l[6..9]);
            }
        }
        state(bytes, left, right)
    }

    /// A message from the Xbox 360 host: rumble or the player ring.
    fn xbox_output(&mut self, data: &[u8], now: Instant) {
        match xbox360::parse_output(data) {
            Some(Output::Rumble { strong, weak }) => {
                let tuning = self.tuning();
                let frame = rumble::frame(tuning.motor(strong), tuning.motor(weak));
                self.xbox_rumble = frame;
                for half in &mut self.halves {
                    give_rumble(half, frame, now);
                }
            }
            Some(Output::Led(pattern)) => {
                if let Some(lights) = player_lights(pattern) {
                    self.lights = Some(lights);
                    for half in &mut self.halves {
                        half.link.request_latest(sub::PLAYER_LIGHTS, &[lights]);
                    }
                }
            }
            None => {}
        }
        for half in &mut self.halves {
            half.link.pump(now);
        }
    }
}

impl Pad {
    /// Stops the Xbox 360 host's rumble if it's on.
    pub(super) fn stop_xbox_rumble(&mut self, now: Instant) {
        if std::mem::replace(&mut self.xbox_rumble, RUMBLE_OFF) != RUMBLE_OFF {
            for half in &mut self.halves {
                give_rumble(half, RUMBLE_OFF, now);
            }
        }
    }
}

/// Gives `half` the rumble again if it's on and due.
pub(super) fn refresh_rumble(half: &mut Half, rumble: [u8; 4], now: Instant) {
    let due = half
        .rumble_at
        .is_none_or(|at| now.duration_since(at) >= RUMBLE_REFRESH);
    if rumble != RUMBLE_OFF && due {
        give_rumble(half, rumble, now);
    }
}

/// When `half` next needs the rumble again, if it's on.
pub(super) fn rumble_refresh_at(half: &Half, rumble: [u8; 4]) -> Option<Instant> {
    if rumble == RUMBLE_OFF {
        return None;
    }
    Some(
        half.rumble_at
            .map_or_else(Instant::now, |at| at + RUMBLE_REFRESH),
    )
}

// =============================================================================
// Helpers
// =============================================================================

/// Report bytes 3-5 (see [`sideways`] for the bits) and sticks as an Xbox
/// 360 state.
fn state(bytes: [u8; 3], left: [f32; 2], right: [f32; 2]) -> State {
    #[rustfmt::skip]
    let map: [(usize, u8, u16); 16] = [
        (0, 0x04, button::A),           // B, south
        (0, 0x08, button::B),           // A, east
        (0, 0x01, button::X),           // Y, west
        (0, 0x02, button::Y),           // X, north
        (0, 0x40, button::RB),          // R
        (1, 0x01, button::BACK),        // Minus
        (1, 0x02, button::START),       // Plus
        (1, 0x04, button::RIGHT_STICK),
        (1, 0x08, button::LEFT_STICK),
        (1, 0x10, button::GUIDE),       // Home
        (1, 0x20, button::SHARE),       // Capture
        (2, 0x01, button::DPAD_DOWN),
        (2, 0x02, button::DPAD_UP),
        (2, 0x04, button::DPAD_RIGHT),
        (2, 0x08, button::DPAD_LEFT),
        (2, 0x40, button::LB),          // L
    ];
    let buttons = map
        .iter()
        .filter(|(byte, bit, _)| bytes[*byte] & bit != 0)
        .fold(0, |acc, (_, _, b)| acc | b);
    let trigger = |byte: u8| if byte & 0x80 != 0 { 255 } else { 0 };
    State {
        buttons,
        left_trigger: trigger(bytes[2]),  // ZL
        right_trigger: trigger(bytes[0]), // ZR
        left_x: axis(left[0]),
        left_y: axis(left[1]),
        right_x: axis(right[0]),
        right_y: axis(right[1]),
    }
}

/// A packed stick, -1 to 1 on each axis with `cal`.
fn normalised(cal: &StickCal, packed: &[u8]) -> [f32; 2] {
    let raw = unpack(packed);
    [cal.normalise(0, raw[0]), cal.normalise(1, raw[1])]
}

/// -1 to 1 as an Xbox 360 axis. Up is positive on both.
fn axis(value: f32) -> i16 {
    (value.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

fn give_rumble(half: &mut Half, frame: [u8; 4], now: Instant) {
    let mut both = [0u8; 8];
    both[..4].copy_from_slice(&frame);
    both[4..].copy_from_slice(&frame);
    half.link.set_rumble(both, true);
    half.rumble_at = Some(now);
}

/// The player lights for an Xbox 360 ring pattern that names a player
/// (flashing then on, or on): player n lights the first n.
fn player_lights(pattern: u8) -> Option<u8> {
    xbox360::ring_player(pattern).map(|player| (1u8 << player) - 1)
}

impl DeviceHandler for XboxHandler {
    fn interrupt_out(&mut self, _endpoint: u8, data: &[u8]) {
        lock(&self.pad).xbox_output(data, Instant::now());
    }

    fn detached(&mut self) {
        lock(&self.pad).host_gone(Instant::now());
    }

    /// Its own kind of rumble and lights: as they are.
    fn console_output(&mut self, output: ConsoleOutput) {
        lock(&self.pad).console_output(output, Instant::now());
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use crate::profile::test_support::sent;
    use std::sync::mpsc;

    use super::super::super::link::{answer, Link};
    use super::super::super::pack;
    use super::super::super::Backend;
    use super::*;
    use crate::tunnel::message::Message;

    type Played = (Role, mpsc::Receiver<Message>);

    struct Rig {
        pad: Pad,
        now: Instant,
        links: Vec<Played>,
    }

    /// Flash with stick calibration: the left stick (0x603D, order above,
    /// centre, below) reaches 0x500 up, 0x400 down from 0x7F0/0x810; the
    /// right (0x6046, order centre, below, above) 0x700 up, 0x600 down
    /// from 0x800. No user calibration.
    fn flash(a: u32) -> u8 {
        let left = [
            pack([0x500, 0x500]),
            pack([0x7F0, 0x810]),
            pack([0x400, 0x400]),
        ]
        .concat();
        let right = [
            pack([0x800, 0x800]),
            pack([0x600, 0x600]),
            pack([0x700, 0x700]),
        ]
        .concat();
        match a {
            0x603D..=0x6045 => left[(a - 0x603D) as usize],
            0x6046..=0x604E => right[(a - 0x6046) as usize],
            _ => 0xFF,
        }
    }

    impl Rig {
        fn new(pad: Pad) -> Self {
            Self {
                pad: pad.into_xbox360(),
                now: Instant::now(),
                links: Vec::new(),
            }
        }

        fn add(&mut self, role: Role, dev: u8) {
            let (tx, rx) = mpsc::channel();
            let link = Backend::One(Link::new(dev, tx));
            let address = [0x98, 0xB6, 0xE9, 0x00, 0x00, dev];
            self.pad.join(role, address, link, self.now);
            self.links.push((role, rx));
        }

        /// Plays the controllers through their init.
        fn run(&mut self) {
            for _ in 0..40 {
                for (role, rx) in &self.links {
                    for bt in sent(rx) {
                        if let Some(reply) = answer(&bt, flash, 0x03) {
                            self.pad.input(*role, &reply, self.now);
                        }
                    }
                }
                self.step(Duration::from_millis(50));
            }
        }

        fn step(&mut self, by: Duration) {
            self.now += by;
            for (role, _) in &self.links {
                self.pad.pump(*role, self.now);
            }
        }

        fn outputs(&self, role: Role) -> Vec<Vec<u8>> {
            sent(&self.links.iter().find(|l| l.0 == role).unwrap().1)
        }

        /// The Xbox 360 report for a 0x30 report with bytes 3-11 (buttons,
        /// left stick, right stick) from `role`.
        fn full(&mut self, role: Role, buttons: [u8; 3], left: [u16; 2], right: [u16; 2]) -> State {
            let mut bt = vec![0u8; 49];
            bt[0] = 0x30;
            bt[2] = 0x80;
            bt[3..6].copy_from_slice(&buttons);
            bt[6..9].copy_from_slice(&pack(left));
            bt[9..12].copy_from_slice(&pack(right));
            let report = self.pad.input(role, &bt, self.now).unwrap();
            assert_eq!(report.len(), xbox360::REPORT_LEN);
            parse(&report)
        }
    }

    fn parse(report: &[u8]) -> State {
        let word = |at: usize| i16::from_le_bytes([report[at], report[at + 1]]);
        State {
            buttons: u16::from_le_bytes([report[2], report[3]]),
            left_trigger: report[4],
            right_trigger: report[5],
            left_x: word(6),
            left_y: word(8),
            right_x: word(10),
            right_y: word(12),
        }
    }

    const CENTRE: [u16; 2] = [0x800, 0x800];

    #[test]
    fn a_pro_controller_maps_by_position_and_scales_both_sticks() {
        let mut rig = Rig::new(Pad::new(false));
        rig.add(Role::Whole, 4);
        rig.run();
        // B, ZR; Minus, Home, Capture; Up, L. Left stick full right and
        // down, right stick full up, each by its own calibration.
        let state = rig.full(
            Role::Whole,
            [0x04 | 0x80, 0x01 | 0x10 | 0x20, 0x02 | 0x40],
            [0x7F0 + 0x500, 0x810 - 0x400],
            [0x800, 0x800 + 0x700],
        );
        assert_eq!(
            state,
            State {
                buttons: button::A
                    | button::BACK
                    | button::GUIDE
                    | button::SHARE
                    | button::DPAD_UP
                    | button::LB,
                right_trigger: 255,
                left_x: 32767,
                left_y: -32767,
                right_y: 32767,
                ..State::default()
            }
        );
        // A, Y, X, R; Plus, both stick clicks; ZL, Down, Left, Right.
        // Halfway down on the right stick is half of its own reach.
        let state = rig.full(
            Role::Whole,
            [
                0x08 | 0x01 | 0x02 | 0x40,
                0x02 | 0x04 | 0x08,
                0x80 | 0x01 | 0x08 | 0x04,
            ],
            [0x7F0, 0x810],
            [0x800 - 0x300, 0x800],
        );
        assert_eq!(
            state.buttons,
            button::B
                | button::X
                | button::Y
                | button::RB
                | button::START
                | button::RIGHT_STICK
                | button::LEFT_STICK
                | button::DPAD_DOWN
                | button::DPAD_LEFT
                | button::DPAD_RIGHT
        );
        assert_eq!((state.left_trigger, state.right_trigger), (255, 0));
        assert_eq!((state.left_x, state.left_y), (0, 0));
        assert_eq!((state.right_x, state.right_y), (-16384, 0));
    }

    #[test]
    fn a_joycon_pair_merges_each_side_with_its_own_calibration() {
        let mut rig = Rig::new(Pad::new(true));
        rig.add(Role::Left, 1);
        rig.add(Role::Right, 2);
        rig.run();
        // Right: A, SR (dropped); Plus, Home; its stick full up.
        rig.full(
            Role::Right,
            [0x08 | 0x10, 0x02 | 0x10, 0],
            CENTRE,
            [0x800, 0x800 + 0x700],
        );
        // Left: Minus, Capture; Left, ZL, SL (dropped); its stick
        // full left.
        let state = rig.full(
            Role::Left,
            [0, 0x01 | 0x20, 0x08 | 0x80 | 0x20],
            [0x7F0 - 0x400, 0x810],
            CENTRE,
        );
        assert_eq!(
            state,
            State {
                buttons: button::B
                    | button::START
                    | button::GUIDE
                    | button::BACK
                    | button::SHARE
                    | button::DPAD_LEFT,
                left_trigger: 255,
                left_x: -32767,
                right_y: 32767,
                ..State::default()
            }
        );
    }

    #[test]
    fn a_single_joycon_turns_sideways_onto_the_left_stick() {
        let mut rig = Rig::new(Pad::new_single());
        rig.add(Role::Right, 2);
        rig.run();
        // A is south when a right Joy-Con is held sideways: Xbox A. Its
        // stick pushed to full +x (its own calibration) is down. Plus is
        // Start; SR is R.
        let state = rig.full(
            Role::Right,
            [0x08 | 0x10, 0x02, 0],
            CENTRE,
            [0x800 + 0x700, 0x800],
        );
        assert_eq!(
            state,
            State {
                buttons: button::A | button::START | button::RB,
                left_y: -32767,
                ..State::default()
            }
        );
    }

    #[test]
    fn rumble_goes_to_both_halves_and_is_refreshed_while_on() {
        let mut rig = Rig::new(Pad::new(true));
        rig.add(Role::Left, 1);
        rig.add(Role::Right, 2);
        rig.run();
        rig.outputs(Role::Left);
        rig.outputs(Role::Right);
        assert!(rig.pad.wake_at(Role::Left).is_none());

        rig.now += Duration::from_millis(50);
        rig.pad
            .xbox_output(&[0x00, 0x08, 0x00, 0xFF, 0x80, 0, 0, 0], rig.now);
        let frame = rumble::frame(0xFF, 0x80);
        let both = [frame, frame].concat();
        for role in [Role::Left, Role::Right] {
            let out = rig.outputs(role);
            assert_eq!(out.len(), 1);
            assert_eq!((out[0][0], &out[0][2..10]), (0x10, &both[..]));
        }
        assert!(rig.pad.wake_at(Role::Left).is_some());
        // Given again while on.
        rig.step(Duration::from_millis(60));
        assert_eq!(&rig.outputs(Role::Left)[0][2..10], &both[..]);
        assert_eq!(&rig.outputs(Role::Right)[0][2..10], &both[..]);

        // Stopped: neutral once, then nothing more.
        rig.now += Duration::from_millis(60);
        rig.pad
            .xbox_output(&[0x00, 0x08, 0x00, 0, 0, 0, 0, 0], rig.now);
        let out = rig.outputs(Role::Left);
        assert_eq!(&out[0][2..10], &crate::profile::switch::NEUTRAL_RUMBLE);
        rig.step(Duration::from_millis(60));
        rig.step(Duration::from_millis(60));
        assert!(rig.outputs(Role::Left).is_empty());
        assert!(rig.pad.wake_at(Role::Left).is_none());

        // On again, and the host goes: the same.
        rig.pad
            .xbox_output(&[0x00, 0x08, 0x00, 0xFF, 0x80, 0, 0, 0], rig.now);
        rig.step(Duration::from_millis(60));
        rig.now += Duration::from_millis(60);
        rig.outputs(Role::Left);
        rig.pad.host_gone(rig.now);
        let out = rig.outputs(Role::Left);
        assert_eq!(
            &out.last().unwrap()[2..10],
            &crate::profile::switch::NEUTRAL_RUMBLE
        );
        rig.step(Duration::from_millis(60));
        assert!(rig.pad.wake_at(Role::Left).is_none());
    }

    #[test]
    fn a_pro_controllers_rumble_ends_with_its_host() {
        let mut rig = Rig::new(Pad::new(false));
        rig.pad.xbox360 = false;
        rig.add(Role::Whole, 4);
        rig.run();
        rig.now += Duration::from_millis(60);
        rig.outputs(Role::Whole);
        let frame = rumble::frame(200, 200);
        let on = [&[0x10, 0][..], &frame, &frame].concat();
        rig.pad.host_output(&on, rig.now);
        assert_eq!(&rig.outputs(Role::Whole)[0][2..10], &on[2..]);
        rig.now += Duration::from_millis(60);
        rig.pad.host_gone(rig.now);
        let out = rig.outputs(Role::Whole);
        assert_eq!(&out[0][2..10], &crate::profile::switch::NEUTRAL_RUMBLE);
        // Not on: nothing to stop.
        rig.now += Duration::from_millis(60);
        rig.pad.host_gone(rig.now);
        assert!(rig.outputs(Role::Whole).is_empty());
    }

    #[test]
    fn rumble_strength_scales_the_frame_and_identify_rumbles_at_its_own() {
        use crate::profile::tuning::{Tuning, TuningCell};
        let cell = TuningCell::new(Tuning {
            rumble: 50,
            ..Tuning::default()
        });
        let mut rig = Rig::new(Pad::new(true).with_tuning(cell.clone()));
        rig.add(Role::Left, 1);
        rig.add(Role::Right, 2);
        rig.run();
        rig.outputs(Role::Left);
        rig.outputs(Role::Right);
        rig.now += Duration::from_millis(50);
        rig.pad
            .xbox_output(&[0x00, 0x08, 0x00, 0xFF, 0x80, 0, 0, 0], rig.now);
        let half = rumble::frame(0x80, 0x40);
        assert_eq!(&rig.outputs(Role::Left)[0][2..6], &half[..]);
        rig.outputs(Role::Right);
        // Off at 0 %.
        cell.set(Tuning {
            rumble: 0,
            ..Tuning::default()
        });
        rig.now += Duration::from_millis(60);
        rig.pad
            .xbox_output(&[0x00, 0x08, 0x00, 0xFF, 0x80, 0, 0, 0], rig.now);
        let out = rig.outputs(Role::Left);
        assert_eq!(&out[0][2..6], &rumble::frame(0, 0)[..]);
        rig.outputs(Role::Right);

        // Identify: both halves, at the identify speed whatever the
        // strength, given again while it lasts, then stopped.
        rig.now += Duration::from_millis(60);
        rig.pad.identify(true, rig.now);
        let frame = rumble::frame(200, 200);
        let both = [frame, frame].concat();
        for role in [Role::Left, Role::Right] {
            let out = rig.outputs(role);
            assert_eq!(&out[0][2..10], &both[..], "{role:?}");
        }
        rig.step(Duration::from_millis(60));
        assert_eq!(&rig.outputs(Role::Left)[0][2..10], &both[..]);
        rig.outputs(Role::Right);
        rig.now += Duration::from_millis(10);
        rig.pad.identify(false, rig.now);
        rig.step(Duration::from_millis(60));
        let out = rig.outputs(Role::Left);
        assert_eq!(&out[0][2..10], &crate::profile::switch::NEUTRAL_RUMBLE);
        rig.step(Duration::from_millis(60));
        assert!(rig.outputs(Role::Left).is_empty(), "not given again");

        // Identified again, and one half goes: the other stops.
        rig.pad.identify(true, rig.now);
        let right = rig.pad.half(Role::Right).unwrap().token;
        rig.pad.leave(right);
        assert!(!rig.pad.identifying);
        rig.step(Duration::from_millis(60));
        rig.step(Duration::from_millis(60));
        let out = rig.outputs(Role::Left);
        let last = out.last().unwrap();
        assert_eq!(&last[2..10], &crate::profile::switch::NEUTRAL_RUMBLE);
    }

    #[test]
    fn the_player_ring_sets_the_player_lights() {
        let mut rig = Rig::new(Pad::new(false));
        rig.add(Role::Whole, 4);
        rig.run();
        rig.outputs(Role::Whole);
        rig.pad.xbox_output(&[0x01, 0x03, 0x07], rig.now); // player 2, on
        rig.step(Duration::from_millis(60));
        let out = rig.outputs(Role::Whole);
        assert_eq!((out[0][0], out[0][10], out[0][11]), (0x01, 0x30, 0x03));
        // Back after a gap, it's told again: the host won't say it twice.
        rig.links.clear();
        rig.add(Role::Whole, 4);
        rig.run();
        rig.step(Duration::from_millis(60));
        assert_eq!(rig.pad.lights, Some(0x03));
        assert_eq!(player_lights(2), Some(0x01));
        assert_eq!(player_lights(9), Some(0x0F));
        assert_eq!(player_lights(0), None);
    }

    #[test]
    fn the_neutral_report_is_an_xbox_360_one() {
        let mut pad = Pad::new(false).into_xbox360();
        assert_eq!(
            pad.neutral_report(),
            Some(State::default().report().to_vec())
        );
    }
}
