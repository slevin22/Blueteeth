//! The controller defaults and their per-device overrides, applied in the
//! converters (gui-plan §5.1): stick dead zone, rumble strength, Nintendo
//! face buttons on an Xbox layout, and disconnecting idle controllers.
//!
//! A device's [`Tuning`] lives in a [`TuningCell`] shared by its converter
//! and its virtual device's output handler, so a change in the window
//! applies at once, without plugging the device in again: the service
//! keeps one cell per address and sets it whenever the settings change.
//!
//! - **Dead zone** ([`radial`]): a radial dead zone on each analog stick,
//!   rescaled so full deflection still reaches full; 0 leaves the stick as
//!   it is. Not for passthrough devices, whose reports aren't read.
//! - **Rumble strength** ([`scale_motor`]): each family's output path
//!   scales the host's motor speeds before they go to the pad.
//! - **Face buttons** ([`swap_face_buttons`]): Switch and Wii U pads shown
//!   as an Xbox 360 controller go by position (Switch A, on the right, is
//!   Xbox B), or by label (A is A).
//! - **Buttons** ([`super::remap`]): what each one does.
//! - **Idle** ([`Activity`]): only real control changes count: a button,
//!   a trigger or a stick moving past a small threshold.

// =============================================================================
// Imports
// =============================================================================

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::actions::{Actions, Player};
use super::remap::ButtonMap;
use crate::console::presets::Kind;
use crate::touchpad::TouchTuning;
use crate::xbox360::{button, State};

// =============================================================================
// Constants
// =============================================================================

/// A stick axis must move this far (of 32767) to count as input, so a
/// resting stick's noise doesn't keep a controller awake.
const STICK_MOVED: i32 = 2048;
/// A trigger must move this far (of 255).
const TRIGGER_MOVED: i32 = 16;

// =============================================================================
// Types
// =============================================================================

/// How one device's controls and rumble are adjusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tuning {
    /// Stick dead zone, percent of full deflection (0: off).
    pub deadzone: u8,
    /// Rumble strength, percent (100: as the game asks).
    pub rumble: u8,
    /// Nintendo face buttons on an Xbox layout by label, not position.
    pub by_label: bool,
    /// The face buttons on a game console by label, not position.
    pub console_by_label: bool,
    /// What it shows up as there.
    pub console: Kind,
    /// Minutes without input before the controller is disconnected (0:
    /// never).
    pub idle_minutes: u8,
    /// What each button does ([`super::remap`]).
    pub buttons: ButtonMap,
    /// What its touchpad does, if it has one.
    pub touch: TouchTuning,
    /// How much sound waits at its node, if it plays sound.
    pub sound_delay: SoundDelay,
}

/// How much sound waits at the node of a pair of headphones
/// ([`crate::sound`]): more of it rides out a worse link, less is heard
/// sooner.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SoundDelay {
    /// What suits most.
    #[default]
    Normal,
    /// For games and films, on a good link.
    Short,
    /// For a link that drops out.
    Long,
    /// As little as can be, on the best link: also in smaller packets.
    Lowest,
}

impl SoundDelay {
    /// All of them.
    pub const ALL: [Self; 4] = [Self::Lowest, Self::Short, Self::Normal, Self::Long];

    /// The word settings and the window have for it.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Short => "short",
            Self::Long => "long",
            Self::Lowest => "lowest",
        }
    }

    /// The one with this word.
    #[must_use]
    pub fn of_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|delay| delay.word() == word)
    }

    /// How much sound waits, ms. A packet is 13 to 21 ms of it, or 11
    /// ([`Self::most_frames`]).
    #[must_use]
    pub fn keep_ms(self) -> u16 {
        match self {
            Self::Lowest => 15,
            Self::Short => 40,
            Self::Normal => 80,
            Self::Long => 180,
        }
    }

    /// The most frames in a packet, if fewer than fit: a packet waits for its
    /// last one, but each takes time on the radio.
    #[must_use]
    pub fn most_frames(self) -> Option<u8> {
        (self == Self::Lowest).then_some(4)
    }
}

/// A device's [`Tuning`], shared between threads and changed in place.
#[derive(Debug, Clone)]
pub struct TuningCell(Arc<Packed>);

/// A [`Tuning`] as numbers: read for every report, so without a lock. One
/// read while it changes may mix the old with the new, for that report.
#[derive(Debug)]
struct Packed {
    rest: AtomicU32,
    buttons: [AtomicU64; 2],
    touch: AtomicU64,
    /// Whether it has any turbo button or macro: only then is there a lock.
    acts: AtomicBool,
    /// The actions changed since a report was last taken with them.
    changed: AtomicBool,
    actions: Mutex<(Actions, Player)>,
}

/// When a device's controls last changed, for disconnecting it when idle.
#[derive(Debug, Clone)]
pub struct Activity {
    last: Option<State>,
    since: Instant,
}

// =============================================================================
// Public API
// =============================================================================

impl Default for Tuning {
    fn default() -> Self {
        Self {
            deadzone: 0,
            rumble: 100,
            by_label: false,
            console_by_label: false,
            console: Kind::Pro,
            idle_minutes: 0,
            buttons: ButtonMap::default(),
            touch: TouchTuning::default(),
            sound_delay: SoundDelay::default(),
        }
    }
}

impl Tuning {
    fn pack(self) -> u32 {
        u32::from(self.deadzone)
            | u32::from(self.rumble) << 8
            | u32::from(self.by_label) << 16
            | u32::from(self.console_by_label) << 17
            | u32::from(self.console as u8) << 18
            | (self.sound_delay as u32) << 21
            | u32::from(self.idle_minutes) << 24
    }

    fn unpack(bits: u32, buttons: ButtonMap, touch: TouchTuning) -> Self {
        let byte = |shift: u32| u8::try_from((bits >> shift) & 0xFF).unwrap_or(0);
        Self {
            deadzone: byte(0),
            rumble: byte(8),
            by_label: byte(16) & 1 != 0,
            console_by_label: byte(16) & 2 != 0,
            console: Kind::of_number(byte(18) & 7),
            idle_minutes: byte(24),
            buttons,
            touch,
            sound_delay: match byte(21) & 3 {
                1 => SoundDelay::Short,
                2 => SoundDelay::Long,
                3 => SoundDelay::Lowest,
                _ => SoundDelay::Normal,
            },
        }
    }

    /// A motor speed at this tuning's rumble strength.
    #[must_use]
    pub fn motor(self, speed: u8) -> u8 {
        scale_motor(speed, self.rumble)
    }
}

impl Default for TuningCell {
    fn default() -> Self {
        Self::new(Tuning::default())
    }
}

impl TuningCell {
    /// A cell holding `tuning`.
    #[must_use]
    pub fn new(tuning: Tuning) -> Self {
        Self(Arc::new(Packed {
            rest: AtomicU32::new(tuning.pack()),
            buttons: tuning.buttons.pack().map(AtomicU64::new),
            touch: AtomicU64::new(tuning.touch.pack()),
            acts: AtomicBool::new(false),
            changed: AtomicBool::new(false),
            actions: Mutex::default(),
        }))
    }

    /// The tuning now.
    #[must_use]
    pub fn get(&self) -> Tuning {
        let [one, two] = &self.0.buttons;
        let halves = [one.load(Ordering::Relaxed), two.load(Ordering::Relaxed)];
        let rest = self.0.rest.load(Ordering::Relaxed);
        let touch = TouchTuning::unpack(self.0.touch.load(Ordering::Relaxed));
        Tuning::unpack(rest, ButtonMap::unpack(halves), touch)
    }

    /// Changes it for everything sharing the cell.
    pub fn set(&self, tuning: Tuning) {
        self.0.rest.store(tuning.pack(), Ordering::Relaxed);
        for (cell, half) in self.0.buttons.iter().zip(tuning.buttons.pack()) {
            cell.store(half, Ordering::Relaxed);
        }
        self.0.touch.store(tuning.touch.pack(), Ordering::Relaxed);
    }
}

impl TuningCell {
    fn actions(&self) -> MutexGuard<'_, (Actions, Player)> {
        self.0
            .actions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes the turbo buttons and macros. One that plays ends, if they're
    /// others than before.
    pub fn set_actions(&self, actions: Actions) {
        let mut now = self.actions();
        if now.0 != actions {
            self.0.acts.store(!actions.is_empty(), Ordering::Relaxed);
            // What is held stays so: it starts no macro.
            let player = now.1.stopped();
            *now = (actions, player);
            self.0.changed.store(true, Ordering::Relaxed);
        }
    }

    /// Whether it has turbo buttons or macros.
    #[must_use]
    pub fn has_actions(&self) -> bool {
        self.0.acts.load(Ordering::Relaxed)
    }

    /// What each button does now: `map`, with its turbo buttons and macros,
    /// while `held` (bits, as [`super::remap::bits_of`]) are held.
    #[must_use]
    pub fn buttons_now(&self, map: ButtonMap, held: u32, now: Instant) -> ButtonMap {
        if !self.has_actions() {
            return map;
        }
        let (actions, player) = &mut *self.actions();
        player.map(actions, map, held, now)
    }

    /// A report is taken: it goes by the actions as they are now.
    pub fn taken(&self) {
        self.0.changed.store(false, Ordering::Relaxed);
    }

    /// When the buttons change by themselves next ([`Player::next_at`]): at
    /// once after other actions were set, which let go of what they held.
    #[must_use]
    pub fn next_at(&self, now: Instant) -> Option<Instant> {
        if self.0.changed.load(Ordering::Relaxed) {
            return Some(now);
        }
        if !self.has_actions() {
            return None;
        }
        let (actions, player) = &*self.actions();
        player.next_at(actions, now)
    }
}

/// A motor speed (0-255) at `percent` strength (0-100; more is 100).
#[must_use]
pub fn scale_motor(speed: u8, percent: u8) -> u8 {
    let scaled = (u32::from(speed) * u32::from(percent.min(100)) + 50) / 100;
    u8::try_from(scaled).unwrap_or(u8::MAX)
}

/// A stick position (each axis -1 to 1) with a radial dead zone of
/// `percent`: inside it the stick is centred; outside, the distance from
/// the edge of the dead zone is stretched so full deflection is still full.
/// Each axis stays within -1 to 1 (a square gate's corners stay full).
#[must_use]
pub fn radial(x: f32, y: f32, percent: u8) -> (f32, f32) {
    if percent == 0 {
        return (x, y);
    }
    let zone = f32::from(percent.min(95)) / 100.0;
    let distance = x.hypot(y);
    if distance <= zone {
        return (0.0, 0.0);
    }
    let gain = (distance - zone) / (1.0 - zone) / distance;
    ((x * gain).clamp(-1.0, 1.0), (y * gain).clamp(-1.0, 1.0))
}

/// [`radial`] for an Xbox 360 stick (-32768 to 32767, centre 0).
#[must_use]
pub fn radial_i16(x: i16, y: i16, percent: u8) -> (i16, i16) {
    if percent == 0 {
        return (x, y);
    }
    let from = |v: i16| f32::from(v) / if v < 0 { 32768.0 } else { 32767.0 };
    #[allow(clippy::cast_possible_truncation)] // clamped to the i16 range
    let to = |v: f32| (v * if v < 0.0 { 32768.0 } else { 32767.0 }).round() as i16;
    let (nx, ny) = radial(from(x), from(y), percent);
    (to(nx), to(ny))
}

/// [`radial`] for a PlayStation stick (0-255, centre 128).
#[must_use]
pub fn radial_u8(x: u8, y: u8, percent: u8) -> (u8, u8) {
    if percent == 0 {
        return (x, y);
    }
    let from = |v: u8| {
        let d = f32::from(v) - 128.0;
        d / if d < 0.0 { 128.0 } else { 127.0 }
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to 0-255
    let to = |v: f32| (128.0 + v * if v < 0.0 { 128.0 } else { 127.0 }).round() as u8;
    let (nx, ny) = radial(from(x), from(y), percent);
    (to(nx), to(ny))
}

/// Applies the dead zone to both sticks of an Xbox 360 state.
pub fn deadzone_state(state: &mut State, percent: u8) {
    (state.left_x, state.left_y) = radial_i16(state.left_x, state.left_y, percent);
    (state.right_x, state.right_y) = radial_i16(state.right_x, state.right_y, percent);
}

/// Xbox 360 buttons with A and B, and X and Y, swapped: a Nintendo pad
/// read by position becomes one read by label.
#[must_use]
pub fn swap_face_buttons(buttons: u16) -> u16 {
    let swap = |b: u16, one: u16, other: u16| {
        let mut out = b & !(one | other);
        if b & one != 0 {
            out |= other;
        }
        if b & other != 0 {
            out |= one;
        }
        out
    };
    swap(swap(buttons, button::A, button::B), button::X, button::Y)
}

impl Activity {
    /// Nothing seen yet; idle counts from `now`.
    #[must_use]
    pub fn new(now: Instant) -> Self {
        Self {
            last: None,
            since: now,
        }
    }

    /// The controls after an input report. Returns whether they changed
    /// enough to count as input (the first state only sets the baseline).
    pub fn input(&mut self, state: &State, now: Instant) -> bool {
        let Some(last) = &self.last else {
            self.last = Some(*state);
            return false;
        };
        if !moved(last, state) {
            return false;
        }
        self.last = Some(*state);
        self.since = now;
        true
    }

    /// It's in use in another way: its touchpad is touched.
    pub fn used(&mut self, now: Instant) {
        self.since = now;
    }

    /// How long the controls have been still.
    #[must_use]
    pub fn idle_for(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.since)
    }
}

// =============================================================================
// Helpers
// =============================================================================

/// Whether `now` differs from `before` by more than noise.
fn moved(before: &State, now: &State) -> bool {
    let far = |a: i16, b: i16| (i32::from(a) - i32::from(b)).abs() > STICK_MOVED;
    let pulled = |a: u8, b: u8| (i32::from(a) - i32::from(b)).abs() > TRIGGER_MOVED;
    before.buttons != now.buttons
        || pulled(before.left_trigger, now.left_trigger)
        || pulled(before.right_trigger, now.right_trigger)
        || far(before.left_x, now.left_x)
        || far(before.left_y, now.left_y)
        || far(before.right_x, now.right_x)
        || far(before.right_y, now.right_y)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_actions_are_due_at_once_and_start_no_macro() {
        let (cell, now) = (TuningCell::default(), Instant::now());
        let step = |button: &str| super::super::actions::Step {
            buttons: super::super::remap::bits_of(&[button.to_owned()]),
            hold: Duration::from_secs(5),
            wait: Duration::ZERO,
        };
        let plays =
            |button| Actions::new(std::iter::empty(), [("A", vec![step(button)])].into_iter());
        let map = ButtonMap::default();
        cell.set_actions(plays("X"));
        cell.taken();
        assert_eq!(cell.next_at(now), None);
        let _ = cell.buttons_now(map, 1, now);
        assert_eq!(cell.next_at(now), Some(now + Duration::from_secs(5)));
        cell.set_actions(plays("Y"));
        assert_eq!(cell.next_at(now), Some(now), "lets go of X");
        cell.taken();
        let _ = cell.buttons_now(map, 1, now);
        assert_eq!(cell.next_at(now), None, "A was held already");
        cell.set_actions(Actions::default());
        assert_eq!(cell.next_at(now), Some(now));
    }

    #[test]
    fn a_cell_keeps_every_field_and_is_shared() {
        let cell = TuningCell::default();
        assert_eq!(cell.get(), Tuning::default());
        let other = cell.clone();
        let tuning = Tuning {
            deadzone: 30,
            rumble: 0,
            by_label: true,
            console_by_label: true,
            console: Kind::PsClassic,
            idle_minutes: 120,
            buttons: ButtonMap::new(&[("A".to_owned(), "RT".to_owned())].into()),
            touch: TouchTuning {
                stick: 90,
                ..TouchTuning::default()
            },
            sound_delay: SoundDelay::Long,
        };
        other.set(tuning);
        assert_eq!(cell.get(), tuning);
        for sound_delay in SoundDelay::ALL {
            let tuning = Tuning {
                sound_delay,
                ..Tuning::default()
            };
            other.set(tuning);
            assert_eq!(cell.get(), tuning);
        }
    }

    #[test]
    fn rumble_scales_and_full_strength_changes_nothing() {
        for speed in [0u8, 1, 127, 128, 255] {
            assert_eq!(scale_motor(speed, 100), speed);
            assert_eq!(scale_motor(speed, 0), 0);
        }
        assert_eq!(scale_motor(255, 50), 128);
        assert_eq!(scale_motor(200, 25), 50);
        assert_eq!(scale_motor(255, 150), 255, "more than 100 is 100");
    }

    #[test]
    fn the_dead_zone_centres_small_moves_and_keeps_full_reach() {
        assert_eq!(radial(0.05, 0.05, 10), (0.0, 0.0));
        assert_eq!(radial(0.3, -0.2, 0), (0.3, -0.2), "0 is off");
        // Full deflection on an axis is still full.
        let (x, y) = radial(1.0, 0.0, 20);
        assert!((x - 1.0).abs() < 1e-6 && y == 0.0);
        // Halfway between the edge of the zone and full is half.
        let (x, _) = radial(0.6, 0.0, 20);
        assert!((x - 0.5).abs() < 1e-6, "{x}");
        // The direction is kept.
        let (x, y) = radial(-0.5, 0.5, 10);
        assert!((x + y).abs() < 1e-6 && x < 0.0);
        // A square gate's corner stays full on both axes.
        assert_eq!(radial(1.0, 1.0, 20), (1.0, 1.0));
    }

    #[test]
    fn xbox_and_playstation_sticks_keep_their_ends() {
        assert_eq!(radial_i16(32767, 0, 15), (32767, 0));
        assert_eq!(radial_i16(-32768, 0, 15), (-32768, 0));
        assert_eq!(radial_i16(0, -32768, 15), (0, -32768));
        assert_eq!(radial_i16(3000, -3000, 15), (0, 0));
        assert_eq!(radial_i16(3000, -3000, 0), (3000, -3000));
        assert_eq!(radial_u8(255, 128, 15), (255, 128));
        assert_eq!(radial_u8(0, 128, 15), (0, 128));
        assert_eq!(radial_u8(140, 120, 15), (128, 128));
        assert_eq!(radial_u8(140, 120, 0), (140, 120));
        let mut state = State {
            left_x: 2000,
            right_y: 32767,
            ..State::default()
        };
        deadzone_state(&mut state, 10);
        assert_eq!((state.left_x, state.right_y), (0, 32767));
    }

    #[test]
    fn by_label_swaps_a_with_b_and_x_with_y_only() {
        let held = button::A | button::Y | button::LB | button::DPAD_UP;
        assert_eq!(
            swap_face_buttons(held),
            button::B | button::X | button::LB | button::DPAD_UP
        );
        assert_eq!(swap_face_buttons(swap_face_buttons(held)), held);
        assert_eq!(
            swap_face_buttons(button::A | button::B),
            button::A | button::B
        );
    }

    #[test]
    fn only_real_input_resets_the_idle_timer() {
        let start = Instant::now();
        let mut activity = Activity::new(start);
        let resting = State {
            left_x: 300,
            left_y: -200,
            ..State::default()
        };
        let minute = Duration::from_secs(60);
        assert!(!activity.input(&resting, start), "the first is a baseline");
        // The same report again, and stick noise: still idle.
        assert!(!activity.input(&resting, start + minute));
        let noisy = State {
            left_x: 900,
            left_trigger: 10,
            ..resting
        };
        assert!(!activity.input(&noisy, start + 2 * minute));
        assert_eq!(activity.idle_for(start + 3 * minute), 3 * minute);
        // A button press counts.
        let pressed = State {
            buttons: button::A,
            ..resting
        };
        assert!(activity.input(&pressed, start + 3 * minute));
        assert_eq!(activity.idle_for(start + 4 * minute), minute);
        // So does a real stick move, and a trigger pull.
        let pushed = State {
            left_x: 12_000,
            ..pressed
        };
        assert!(activity.input(&pushed, start + 5 * minute));
        let pulled = State {
            right_trigger: 200,
            ..pushed
        };
        assert!(activity.input(&pulled, start + 6 * minute));
        assert_eq!(activity.idle_for(start + 6 * minute), Duration::ZERO);
    }
}
