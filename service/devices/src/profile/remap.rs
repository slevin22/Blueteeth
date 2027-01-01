//! Changing what a controller's buttons do (docs/button-profiles.md): each of
//! the 17 buttons a standard controller has does what the owner chose, before
//! the computer sees it.
//!
//! Works on what the controller is presented as: an Xbox 360 report
//! ([`ButtonMap::state`]), a wired `DualShock` 4 or `DualSense` report
//! ([`ButtonMap::playstation`]) or a Switch Pro Controller's button bytes
//! ([`ButtonMap::switch_pro`]). Names are the Xbox ones, by position, as the
//! window uses them everywhere (`crate::quick_switch`).
//!
//! A trigger that does another trigger's work stays analog. One that does a
//! button's work presses it from half way, and a button doing a trigger's
//! work pulls it all the way. Several buttons may do the same.

// =============================================================================
// Imports
// =============================================================================

use std::collections::BTreeMap;

use crate::xbox360::{button, State};

// =============================================================================
// Constants
// =============================================================================

/// The buttons, by name; those that aren't triggers with their Xbox 360 bit.
const BUTTONS: [(&str, u16); 17] = [
    ("A", button::A),
    ("B", button::B),
    ("X", button::X),
    ("Y", button::Y),
    ("LB", button::LB),
    ("RB", button::RB),
    ("Back", button::BACK),
    ("Start", button::START),
    ("Guide", button::GUIDE),
    ("LS", button::LEFT_STICK),
    ("RS", button::RIGHT_STICK),
    ("Up", button::DPAD_UP),
    ("Down", button::DPAD_DOWN),
    ("Left", button::DPAD_LEFT),
    ("Right", button::DPAD_RIGHT),
    ("LT", 0),
    ("RT", 0),
];
const COUNT: usize = BUTTONS.len();
const LT: usize = 15;
const RT: usize = 16;

/// What a button that does nothing is said to do.
pub const NOTHING: &str = "none";
/// The same in a [`ButtonMap`].
pub(crate) const NOWHERE: u8 = 31;
/// A touchpad's only (`crate::touchpad::SHARE`), past the buttons'.
pub(crate) const SHARE: u8 = 30;

/// A trigger pulled this far (of 255) presses the button it does the work of.
const TRIGGER_DOWN: u8 = 128;

/// How many buttons fit one half of a packed map, five bits each.
const PER_HALF: usize = 12;

/// `PlayStation` hat values from the D-pad's (up, right, down, left).
const HAT_CENTRED: u8 = 8;

/// The Switch Pro Controller's button bytes (report bytes 3-5): each
/// button's byte and bit. By position: Nintendo's B is at the bottom.
const SWITCH: [(usize, u8); COUNT] = [
    (0, 0x04), // A: B
    (0, 0x08), // B: A
    (0, 0x01), // X: Y
    (0, 0x02), // Y: X
    (2, 0x40), // LB: L
    (0, 0x40), // RB: R
    (1, 0x01), // Back: Minus
    (1, 0x02), // Start: Plus
    (1, 0x10), // Guide: Home
    (1, 0x08), // LS
    (1, 0x04), // RS
    (2, 0x02), // Up
    (2, 0x01), // Down
    (2, 0x08), // Left
    (2, 0x04), // Right
    (2, 0x80), // LT: ZL
    (0, 0x80), // RT: ZR
];

// =============================================================================
// Types
// =============================================================================

/// What each button does: for each of [`BUTTONS`], the index of the one whose
/// work it does, or [`NOWHERE`]; and the buttons a macro holds just now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ButtonMap([u8; COUNT], u32);

/// Where a wired `PlayStation` report has its controls.
#[derive(Debug, Clone, Copy)]
pub struct PlayStationLayout {
    /// The first of its three button bytes (hat and face buttons).
    pub buttons: usize,
    /// The left trigger's byte, the right one's following.
    pub triggers: usize,
}

/// The controls held: buttons as bits by index (triggers when pulled half
/// way), and how far each trigger is pulled.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Held {
    bits: u32,
    left: u8,
    right: u8,
}

// =============================================================================
// Public API
// =============================================================================

impl Default for ButtonMap {
    fn default() -> Self {
        let mut map = [0; COUNT];
        for (slot, own) in map.iter_mut().zip(0..) {
            *slot = own;
        }
        Self(map, 0)
    }
}

/// The names a button can be given: every button's, and [`NOTHING`] for one
/// that does nothing.
#[must_use]
pub fn is_target(name: &str) -> bool {
    name == NOTHING || is_button(name)
}

/// Whether `name` is a button's.
#[must_use]
pub fn is_button(name: &str) -> bool {
    BUTTONS.iter().any(|(known, _)| *known == name)
}

/// `name`'s number, as a [`ButtonMap`] has it.
pub(crate) fn number_of(name: &str) -> Option<u8> {
    if name == NOTHING {
        return Some(NOWHERE);
    }
    let at = BUTTONS.iter().position(|(known, _)| *known == name)?;
    u8::try_from(at).ok()
}

/// Buttons by name as bits, for [`super::actions::Step`]; unknown ones are
/// left out.
#[must_use]
pub fn bits_of(names: &[String]) -> u32 {
    let numbers = names.iter().filter_map(|name| number_of(name));
    numbers
        .filter(|n| *n != NOWHERE)
        .fold(0, |bits, n| bits | 1 << n)
}

/// The buttons held in `state`, as bits.
pub(super) fn held_in(state: &State) -> u32 {
    Held::of(state).bits
}

/// The buttons held in a Switch Pro Controller's three button bytes, as bits.
pub(super) fn held_in_switch(bytes: &[u8]) -> u32 {
    let held = |(byte, bit): &(usize, u8)| bytes.get(*byte).is_some_and(|b| b & bit != 0);
    let buttons = SWITCH.iter().enumerate().filter(|(_, at)| held(at));
    buttons.fold(0, |bits, (i, _)| bits | 1 << i)
}

/// What pressing button `number` does to an Xbox 360 controller: its bit,
/// and whether it pulls the left and the right trigger.
pub(crate) fn work_of(number: u8) -> (u16, bool, bool) {
    let at = usize::from(number);
    let bit = BUTTONS.get(at).map_or(0, |(_, bit)| *bit);
    (bit, at == LT, at == RT)
}

impl ButtonMap {
    /// From the settings' text: button name to the name of the one whose
    /// work it does. Names there aren't change nothing.
    #[must_use]
    pub fn new(buttons: &BTreeMap<String, String>) -> Self {
        let index = |name: &str| BUTTONS.iter().position(|(known, _)| *known == name);
        let mut map = Self::default();
        for (from, to) in buttons {
            if let (Some(from), Some(to)) = (index(from), number_of(to)) {
                map.0[from] = to;
            }
        }
        map
    }

    /// Whether every button does its own work.
    #[must_use]
    pub fn is_plain(&self) -> bool {
        *self == Self::default()
    }

    /// Button `number` does nothing.
    pub(super) fn silence(&mut self, number: u8) {
        if let Some(to) = self.0.get_mut(usize::from(number)) {
            *to = NOWHERE;
        }
    }

    /// `buttons` ([`bits_of`]) are held besides what the controller holds.
    pub(super) fn press(&mut self, buttons: u32) {
        self.1 |= buttons;
    }

    /// As two numbers, for `super::tuning::TuningCell`: without what
    /// [`Self::press`] added.
    pub(super) fn pack(self) -> [u64; 2] {
        let mut halves = [0; 2];
        for (i, to) in self.0.iter().enumerate() {
            halves[i / PER_HALF] |= u64::from(*to) << (5 * (i % PER_HALF));
        }
        halves
    }

    /// From [`Self::pack`].
    pub(super) fn unpack(halves: [u64; 2]) -> Self {
        let mut map = [0; COUNT];
        for (i, slot) in map.iter_mut().enumerate() {
            let bits = (halves[i / PER_HALF] >> (5 * (i % PER_HALF))) & 0x1F;
            *slot = u8::try_from(bits).unwrap_or(NOWHERE);
        }
        Self(map, 0)
    }

    /// An Xbox 360 controller's controls, changed.
    #[must_use]
    pub fn state(&self, state: &State) -> State {
        if self.is_plain() {
            return *state;
        }
        let out = self.apply(Held::of(state));
        let mut buttons = 0;
        for (i, (_, bit)) in BUTTONS.iter().enumerate() {
            if out.has(i) {
                buttons |= bit;
            }
        }
        let known = BUTTONS.iter().fold(0, |all, (_, bit)| all | bit);
        State {
            buttons: (state.buttons & !known) | buttons,
            left_trigger: out.left,
            right_trigger: out.right,
            ..*state
        }
    }

    /// A wired `PlayStation` input report, changed in place. `state`: the
    /// controls it holds.
    pub fn playstation(&self, report: &mut [u8], layout: PlayStationLayout, state: &State) {
        let (b, t) = (layout.buttons, layout.triggers);
        if self.is_plain() || report.len() <= b + 2 || report.len() <= t + 1 {
            return;
        }
        let out = self.apply(Held::of(state));
        let on = |i: usize, bit: u8| if out.has(i) { bit } else { 0 };
        // Cross, circle, square, triangle.
        report[b] = out.hat() | on(2, 0x10) | on(0, 0x20) | on(1, 0x40) | on(3, 0x80);
        let pulled = |value: u8, bit: u8| if value > 0 { bit } else { 0 };
        report[b + 1] = on(4, 0x01)
            | on(5, 0x02)
            | pulled(out.left, 0x04)
            | pulled(out.right, 0x08)
            | on(6, 0x10)
            | on(7, 0x20)
            | on(9, 0x40)
            | on(10, 0x80);
        // The touchpad's click and the rest stay.
        report[b + 2] = (report[b + 2] & !0x01) | on(8, 0x01);
        report[t] = out.left;
        report[t + 1] = out.right;
    }

    /// The three button bytes of a Switch Pro Controller's report, changed in
    /// place. Its triggers are buttons. Capture and a Joy-Con's SL and SR
    /// stay.
    pub fn switch_pro(&self, bytes: &mut [u8]) {
        if self.is_plain() || bytes.len() < 3 {
            return;
        }
        let mut held = Held::default();
        for (i, (byte, bit)) in SWITCH.iter().enumerate() {
            if bytes[*byte] & bit != 0 {
                held.bits |= 1 << i;
                bytes[*byte] &= !bit;
            }
        }
        if held.has(LT) {
            held.left = u8::MAX;
        }
        if held.has(RT) {
            held.right = u8::MAX;
        }
        let out = self.apply(held);
        for (i, (byte, bit)) in SWITCH.iter().enumerate() {
            if out.has(i) {
                bytes[*byte] |= bit;
            }
        }
    }

    fn apply(&self, held: Held) -> Held {
        let mut out = Held::default();
        for (i, to) in self.0.iter().enumerate() {
            let to = usize::from(*to);
            let pulled = match i {
                LT => held.left,
                RT => held.right,
                _ if held.has(i) => u8::MAX,
                _ => 0,
            };
            match to {
                LT => out.left = out.left.max(pulled),
                RT => out.right = out.right.max(pulled),
                _ if to < COUNT && held.has(i) => out.bits |= 1 << to,
                _ => {}
            }
        }
        out.bits |= self.1;
        for (trigger, pulled) in [(LT, &mut out.left), (RT, &mut out.right)] {
            if self.1 & (1 << trigger) != 0 {
                *pulled = u8::MAX;
            }
        }
        if out.left >= TRIGGER_DOWN {
            out.bits |= 1 << LT;
        }
        if out.right >= TRIGGER_DOWN {
            out.bits |= 1 << RT;
        }
        out
    }
}

// =============================================================================
// Helpers
// =============================================================================

impl Held {
    fn of(state: &State) -> Self {
        let mut bits = 0;
        for (i, (_, bit)) in BUTTONS.iter().enumerate() {
            if state.buttons & bit != 0 {
                bits |= 1 << i;
            }
        }
        if state.left_trigger >= TRIGGER_DOWN {
            bits |= 1 << LT;
        }
        if state.right_trigger >= TRIGGER_DOWN {
            bits |= 1 << RT;
        }
        Self {
            bits,
            left: state.left_trigger,
            right: state.right_trigger,
        }
    }

    fn has(self, index: usize) -> bool {
        self.bits & (1 << index) != 0
    }

    /// The D-pad as a hat value; opposite directions cancel out.
    fn hat(self) -> u8 {
        let [up, down, left, right] = [11, 12, 13, 14].map(|i| self.has(i));
        let (up, down) = (up && !down, down && !up);
        let (left, right) = (left && !right, right && !left);
        match (up, right, down, left) {
            (true, false, _, false) => 0,
            (true, true, ..) => 1,
            (_, true, false, _) => 2,
            (_, true, true, _) => 3,
            (_, _, true, false) => 4,
            (_, _, true, true) => 5,
            (false, _, _, true) => 6,
            (true, _, _, true) => 7,
            _ => HAT_CENTRED,
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::playstation::{ds4, dualsense};

    fn map(pairs: &[(&str, &str)]) -> ButtonMap {
        let pairs = pairs.iter();
        ButtonMap::new(&pairs.map(|(a, b)| ((*a).into(), (*b).into())).collect())
    }

    #[test]
    fn a_map_survives_packing_and_unknown_names_change_nothing() {
        let odd = map(&[("A", "RT"), ("RT", "none"), ("Right", "LB")]);
        assert_eq!(ButtonMap::unpack(odd.pack()), odd);
        assert_eq!(
            ButtonMap::unpack(ButtonMap::default().pack()),
            ButtonMap::default()
        );
        assert!(map(&[("Paddle", "A"), ("A", "Paddle")]).is_plain());
        assert!(is_target("none") && !is_button("none") && is_button("LT"));
    }

    #[test]
    fn xbox_buttons_swap_and_triggers_stay_analog() {
        let swapped = map(&[
            ("A", "B"),
            ("B", "A"),
            ("LT", "RT"),
            ("RT", "X"),
            ("LB", "LT"),
        ]);
        let state = State {
            buttons: button::A | button::Y,
            left_trigger: 40,
            right_trigger: 200,
            left_x: 123,
            ..State::default()
        };
        let out = swapped.state(&state);
        assert_eq!(out.buttons, button::B | button::Y | button::X);
        assert_eq!((out.left_trigger, out.right_trigger), (0, 40));
        assert_eq!(out.left_x, 123);
        let pressed = State {
            buttons: button::LB,
            ..State::default()
        };
        assert_eq!(swapped.state(&pressed).left_trigger, 255);
        assert_eq!(ButtonMap::default().state(&state), state);
    }

    #[test]
    fn playstation_reports_change_like_the_controls_in_them() {
        type Read = fn(&[u8]) -> State;
        let kinds: [(PlayStationLayout, Read); 2] = [
            (ds4::LAYOUT, ds4::usb_to_xbox),
            (dualsense::LAYOUT, dualsense::usb_to_xbox),
        ];
        let changed = map(&[
            ("A", "Up"),
            ("Up", "A"),
            ("LT", "RT"),
            ("RT", "none"),
            ("Guide", "RB"),
        ]);
        for (layout, read) in kinds {
            for (hat, face) in [(0, 0x20), (1, 0x80), (5, 0x00), (8, 0x20), (7, 0x40)] {
                let mut report = [0; 64];
                report[0] = 1;
                report[1..5].fill(128);
                report[layout.buttons] = hat | face;
                report[layout.buttons + 1] = 0x01;
                report[layout.buttons + 2] = 0x03; // PS and the touchpad
                report[layout.triggers] = 77;
                let before = read(&report);
                changed.playstation(&mut report, layout, &before);
                let after = read(&report);
                let wanted = changed.state(&before);
                assert_eq!(
                    after.buttons,
                    without_opposites(wanted.buttons),
                    "hat {hat}"
                );
                assert_eq!((after.left_trigger, after.right_trigger), (0, 77));
                assert_eq!(report[layout.buttons + 2], 0x02, "the touchpad stays");
            }
        }
    }

    fn without_opposites(buttons: u16) -> u16 {
        let mut out = buttons;
        for pair in [
            button::DPAD_UP | button::DPAD_DOWN,
            button::DPAD_LEFT | button::DPAD_RIGHT,
        ] {
            if out & pair == pair {
                out &= !pair;
            }
        }
        out
    }

    #[test]
    fn switch_buttons_go_by_position_and_the_rest_stays() {
        let changed = map(&[("A", "B"), ("LT", "Guide"), ("Down", "none")]);
        // B at the bottom, SR, Capture, ZL and Down.
        let mut bytes = [0x04 | 0x10, 0x20, 0x80 | 0x01];
        changed.switch_pro(&mut bytes);
        assert_eq!(bytes, [0x08 | 0x10, 0x20 | 0x10, 0]);
    }
}
