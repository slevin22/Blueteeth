//! What a PlayStation controller's touchpad does while the controller isn't
//! presented as itself: as an Xbox 360 controller, or on a console
//! (docs/touchpad.md).
//!
//! - [`Pad`]: where it's touched, from the controller's report.
//! - [`TouchTuning`]: what the owner chose, for a computer and for a console.
//! - [`Reader`]: turns touches into [`Effects`]: buttons, a stick, a mouse.
//!
//! Two fingers swiped together are a quick switch's to use
//! (`crate::quick_switch`), whatever else the touchpad does, also on a
//! controller presented as itself.
//!
//! No I/O and no clock here: time comes with the reports, as the node
//! stamped them, so a delay on the way doesn't bend a movement.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, VecDeque};

use crate::console::presets::Kind;
use crate::profile::remap;
use crate::xbox360::{button, State};

// =============================================================================
// Constants
// =============================================================================

/// The touchpad's width in its own units; its height differs per controller.
const WIDTH: f32 = 1920.0;
/// Set in a finger's first byte while it isn't touching.
const NOT_TOUCHING: u8 = 0x80;

/// A finger that stays within this distance hasn't moved: about 0.5 mm.
const SLOP: f32 = 20.0;
/// How far one that presses the touchpad may slip before the pointer moves.
const CLICK_SLOP: f32 = 45.0;
/// A tap is over within this, µs, and its button is held this long.
const TAP: u64 = 220_000;
const TAP_HELD: u64 = 60_000;

/// A swipe goes this far across, or up or down, within this many µs.
const SWIPE_ACROSS: f32 = 300.0;
const SWIPE_ALONG: f32 = 200.0;
const SWIPE_WITHIN: u64 = 700_000;
/// How long a swipe holds its button, µs.
const SWIPE_HELD: u64 = 90_000;

/// The stick goes by how fast the finger was over this long, µs.
const SPEED_OVER: u64 = 50_000;
/// This fast, in units a second, pushes the stick all the way at the usual
/// sensitivity; slower than the other, not at all.
const FULL_SPEED: f32 = 3200.0;
const STILL_SPEED: f32 = 50.0;
/// The least a moving finger pushes it: past the dead zone games have.
const LEAST_PUSH: f32 = 0.24;

/// Pointer steps per unit at the usual sensitivity, slow and fast, and the speed
/// from which it's fast.
const POINTER_SLOW: f32 = 0.45;
const POINTER_FAST: f32 = 1.5;
const POINTER_FAST_FROM: f32 = 5000.0;
/// Units two fingers move for one step of the wheel.
const WHEEL_STEP: f32 = 90.0;

/// The least and most sensitive settings, percent, and the steps between.
pub const SENSITIVITY: (u8, u8) = (5, 100);
/// Settings are a multiple of this.
pub const SENSITIVITY_STEP: u8 = 5;
/// The usual sensitivity, for which the figures above are.
pub const USUAL_SENSITIVITY: u8 = 50;
/// The most a low sensitivity lengthens a swipe: it must fit on the pad.
const LONGEST_SWIPE: f32 = 3.5;

/// The widest edge a finger can glide at, percent of the pad on each side.
pub const WIDEST_EDGE: u8 = 40;
/// How fast a gliding finger counts as going, units a second: as it came to
/// the edge, but at least and at most this, and no more than that as a mouse.
const GLIDE_SPEEDS: (f32, f32) = (1200.0, 3200.0);
const GLIDE_POINTER: f32 = 2000.0;
/// Slower than this at the edge, a finger is held still.
const GLIDE_HELD: f32 = 200.0;
/// The longest one report's glide counts, seconds: reports can be late.
const GLIDE_STEP: f32 = 0.05;

/// The button only a touchpad can be given: an Xbox controller's Share, a
/// Switch's Capture.
pub const SHARE: &str = "Share";

/// The touchpad's corners, by name, in [`TouchTuning::corners`]' order.
pub const CORNERS: [&str; 4] = ["top_left", "top_right", "bottom_left", "bottom_right"];
/// The ways to swipe, by name, in [`Direction`]'s order.
pub const WAYS: [&str; 4] = ["up", "down", "left", "right"];

// =============================================================================
// Types
// =============================================================================

/// What the touchpad does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum Use {
    /// Pressing it is View (Create, −). Touching it does nothing.
    #[default]
    Button = 0,
    /// Sliding pushes the right stick; pressing is as [`Self::Button`].
    Stick = 1,
    /// A mouse: slide, tap, press, and two fingers to scroll.
    Mouse = 2,
    /// Pressing each corner is a button of its own.
    Corners = 3,
    /// Swiping each way is a button; pressing is as [`Self::Button`].
    Swipes = 4,
    /// Nothing at all.
    Off = 5,
}

/// Their names in the settings, in order.
const USES: [(&str, Use); 6] = [
    ("button", Use::Button),
    ("stick", Use::Stick),
    ("mouse", Use::Mouse),
    ("corners", Use::Corners),
    ("swipes", Use::Swipes),
    ("off", Use::Off),
];

/// Which way a swipe goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)] // the names are the documentation
pub enum Direction {
    Up = 0,
    Down = 1,
    Left = 2,
    Right = 3,
}

/// A button a corner or swipe presses: its place in `remap`'s list, or one
/// of the two after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target(u8);

/// How the touchpad is set, for one device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TouchTuning {
    /// On a computer, and on a node that is a computer's controllers.
    pub computer: Use,
    /// On any other console.
    pub console: Use,
    /// How sensitive it is, percent, as a mouse, a stick and for swipes.
    pub mouse: u8,
    /// As [`Self::mouse`].
    pub stick: u8,
    /// As [`Self::mouse`]: how short a swipe may be.
    pub swipe: u8,
    /// How much of the pad, percent from each edge, keeps the pointer or the
    /// stick going while a finger that slid there rests; 0 for none.
    pub glide: u8,
    /// What each of [`CORNERS`] presses.
    pub corners: [Target; 4],
    /// What a swipe each of [`WAYS`] presses.
    pub swipes: [Target; 4],
    /// What it does where the device plays now ([`Self::settle`]). Not kept.
    pub now: Use,
}

/// A finger on the touchpad, in its units.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Finger {
    /// Another one for each touch.
    id: u8,
    x: f32,
    y: f32,
}

/// The touchpad in one report.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pad {
    fingers: [Option<Finger>; 2],
    height: f32,
    /// It's pressed.
    pub click: bool,
    /// ...and Create (Share), which is the same button of an Xbox 360
    /// controller, isn't.
    pub only_click: bool,
}

/// What a mouse does: how far it went since the last report, and its
/// buttons.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MouseMove {
    /// To the right.
    pub x: i16,
    /// Down.
    pub y: i16,
    /// The wheel, away from the hand.
    pub wheel: i8,
    /// Bit 0 the left button, bit 1 the right.
    pub buttons: u8,
}

/// What the touchpad does as of one report.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Effects {
    buttons: u16,
    triggers: [bool; 2],
    /// What the right stick is pushed by, right and up.
    stick: Option<(f32, f32)>,
    /// What the mouse does; `None` if the touchpad isn't one.
    pub mouse: Option<MouseMove>,
    /// Two fingers were swiped this way, and haven't let go yet.
    pub swipe: Option<Direction>,
    /// It's touched.
    pub touched: bool,
}

/// From the first finger down until the last is up.
#[derive(Debug, Clone, Copy)]
struct Stroke {
    began: u64,
    /// Since when it has as many fingers as it ever had.
    whole: u64,
    /// Where the fingers were then.
    from: [Option<Finger>; 2],
    fingers: usize,
    /// It isn't a tap: a finger moved, or pressed.
    moved: bool,
    /// Swiped already: one stroke, one swipe.
    swiped: Option<Direction>,
    /// It has been off the edge, so it glides once it's there.
    glides: bool,
    /// Which way its finger last went (one long), and how fast.
    way: (f32, f32),
    pace: f32,
}

/// Follows one touchpad from report to report.
#[derive(Debug, Default)]
pub struct Reader {
    /// The reports' time, µs, and the last one's stamp.
    clock: u64,
    stamp: Option<u32>,
    /// How long after the one before it the last came, seconds.
    passed: f32,
    last: Pad,
    stroke: Option<Stroke>,
    /// Where one finger was lately.
    trail: VecDeque<(u64, Finger)>,
    /// What of the pointer's and the wheel's movement is less than a step.
    rest: (f32, f32, f32),
    /// Where the press began, until the finger has moved away from there.
    pressed_at: Option<Finger>,
    /// What the press does, while it lasts.
    pressing: Press,
    /// Until when a tap or a swipe holds what.
    pulse: Option<(u64, Press)>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Press {
    #[default]
    Nothing,
    Mouse(u8),
    Button(Target),
}

// =============================================================================
// Public API
// =============================================================================

impl Use {
    /// By its name in the settings.
    #[must_use]
    pub fn of_name(name: &str) -> Option<Self> {
        USES.iter().find(|(n, _)| *n == name).map(|(_, u)| *u)
    }

    fn of_number(number: u64) -> Self {
        let mut all = USES.iter().map(|(_, u)| *u);
        all.find(|u| *u as u64 == number).unwrap_or_default()
    }

    /// Whether pressing the touchpad is View, as it is on its own.
    #[must_use]
    pub fn press_is_back(self) -> bool {
        matches!(self, Self::Button | Self::Stick | Self::Swipes)
    }
}

impl Direction {
    /// As a quick switch names it.
    #[must_use]
    pub fn name(self) -> &'static str {
        ["Up", "Down", "Left", "Right"][self as usize]
    }
}

impl Target {
    /// By its name in the settings: a button's, [`SHARE`] or
    /// [`remap::NOTHING`].
    #[must_use]
    pub fn of_name(name: &str) -> Option<Self> {
        if name == SHARE {
            return Some(Self(remap::SHARE));
        }
        remap::number_of(name).map(Self)
    }
}

impl Default for TouchTuning {
    /// As it was before there was a choice.
    fn default() -> Self {
        let nothing = Target(remap::NOWHERE);
        Self {
            computer: Use::Button,
            console: Use::Button,
            mouse: USUAL_SENSITIVITY,
            stick: USUAL_SENSITIVITY,
            swipe: USUAL_SENSITIVITY,
            glide: 0,
            corners: [nothing; 4],
            swipes: [nothing; 4],
            now: Use::Button,
        }
    }
}

impl TouchTuning {
    /// What each of `names` (corners or ways) presses, from the settings.
    #[must_use]
    pub fn targets(names: &[&str; 4], chosen: &BTreeMap<String, String>) -> [Target; 4] {
        names.map(|name| {
            let target = chosen.get(name).and_then(|to| Target::of_name(to));
            target.unwrap_or(Target(remap::NOWHERE))
        })
    }

    /// Decides what it does now. `plays`: what the console shows it as, if it
    /// plays on one; `mouse`: that console's node can be a mouse too.
    #[must_use]
    pub fn settle(mut self, plays: Option<Kind>, mouse: bool) -> Self {
        self.now = match plays {
            None => self.computer,
            Some(Kind::Xbox360) if self.computer != Use::Mouse || mouse => self.computer,
            Some(Kind::Xbox360) => Use::Stick,
            Some(_) if self.console == Use::Mouse => Use::Stick,
            Some(_) => self.console,
        };
        self
    }

    /// As one number, for `crate::profile::tuning::TuningCell`.
    pub(crate) fn pack(self) -> u64 {
        let targets = self.corners.iter().chain(&self.swipes);
        let packed = targets.fold(0, |all, t| all << 5 | u64::from(t.0 & 0x1F));
        let percents = [self.mouse, self.stick, self.swipe, self.glide];
        let steps = percents.iter().fold(0, |all, percent| {
            all * PERCENTS + u64::from(percent / SENSITIVITY_STEP) % PERCENTS
        });
        packed << 24 | steps << 6 | (self.console as u64) << 3 | self.computer as u64
    }

    /// From [`Self::pack`].
    pub(crate) fn unpack(bits: u64) -> Self {
        #[allow(clippy::cast_possible_truncation)] // five bits
        let target = |i: usize| Target((bits >> (24 + 5 * (7 - i)) & 0x1F) as u8);
        let steps = bits >> 6 & 0x3_FFFF;
        #[allow(clippy::cast_possible_truncation)] // less than PERCENTS
        let percent = |at: u32| (steps / PERCENTS.pow(at) % PERCENTS) as u8 * SENSITIVITY_STEP;
        Self {
            computer: Use::of_number(bits & 7),
            console: Use::of_number(bits >> 3 & 7),
            mouse: percent(3),
            stick: percent(2),
            swipe: percent(1),
            glide: percent(0),
            corners: [0, 1, 2, 3].map(target),
            swipes: [4, 5, 6, 7].map(target),
            now: Use::Button,
        }
    }
}

/// Percents in steps of [`SENSITIVITY_STEP`], 0 to 100: four fit in 18 bits.
const PERCENTS: u64 = 21;

/// How much a sensitivity multiplies what the finger does: 1 at the usual one.
fn times(percent: u8) -> f32 {
    f32::from(percent.clamp(SENSITIVITY.0, SENSITIVITY.1)) / f32::from(USUAL_SENSITIVITY)
}

impl Pad {
    /// From a USB report: `touches` has its two fingers, four bytes each;
    /// `create`: that button is held.
    #[must_use]
    pub fn read(touches: Option<&[u8]>, height: f32, click: bool, create: bool) -> Self {
        let finger = |i: usize| {
            let at = touches?.get(4 * i..4 * i + 4)?;
            let x = u16::from(at[1]) | u16::from(at[2] & 0x0F) << 8;
            let y = u16::from(at[2] >> 4) | u16::from(at[3]) << 4;
            (at[0] & NOT_TOUCHING == 0).then(|| Finger {
                id: at[0],
                x: f32::from(x),
                y: f32::from(y),
            })
        };
        Self {
            fingers: [finger(0), finger(1)],
            height,
            click,
            only_click: click && !create,
        }
    }

    /// The same touches with the buttons of `other`: a report that says
    /// nothing new of them.
    #[must_use]
    pub fn with_buttons_of(mut self, other: Self) -> Self {
        (self.click, self.only_click) = (other.click, other.only_click);
        self
    }

    fn count(&self) -> usize {
        self.fingers.iter().flatten().count()
    }

    /// The finger in this report that `id` was in the last.
    fn same(&self, id: u8) -> Option<Finger> {
        self.fingers.iter().flatten().find(|f| f.id == id).copied()
    }

    fn first(&self) -> Option<Finger> {
        self.fingers.iter().flatten().next().copied()
    }
}

impl Effects {
    /// Adds what the touchpad does to a controller's `state`.
    pub fn apply(&self, state: &mut State) {
        state.buttons |= self.buttons;
        for (pulled, trigger) in self
            .triggers
            .iter()
            .zip([&mut state.left_trigger, &mut state.right_trigger])
        {
            if *pulled {
                *trigger = u8::MAX;
            }
        }
        if let Some((x, y)) = self.stick {
            #[allow(clippy::cast_possible_truncation)] // `as` stops at the ends
            let push = |axis: i16, by: f32| (f32::from(axis) + by * 32767.0) as i16;
            state.right_x = push(state.right_x, x);
            state.right_y = push(state.right_y, y);
        }
    }

    /// Whether that changes nothing.
    #[must_use]
    pub fn leaves_controls(&self) -> bool {
        self.buttons == 0 && self.triggers == [false; 2] && self.stick.is_none()
    }

    fn press(&mut self, press: Press) {
        match press {
            Press::Nothing => {}
            Press::Mouse(buttons) => {
                if let Some(mouse) = &mut self.mouse {
                    mouse.buttons |= buttons;
                }
            }
            Press::Button(Target(remap::SHARE)) => self.buttons |= button::SHARE,
            Press::Button(Target(number)) => {
                let (bit, left, right) = remap::work_of(number);
                self.buttons |= bit;
                self.triggers[0] |= left;
                self.triggers[1] |= right;
            }
        }
    }
}

impl Reader {
    /// What the touchpad does as of `pad`, in a report its node stamped
    /// `stamp` µs. `own`: the controller is presented as itself, so the
    /// touchpad is the game's and only a two-finger swipe counts.
    pub fn read(&mut self, pad: Pad, tuning: &TouchTuning, own: bool, stamp: u32) -> Effects {
        let passed = self.stamp.map_or(0, |last| stamp.wrapping_sub(last));
        self.stamp = Some(stamp);
        // One from before another, or a node's clock that began again.
        if passed < 1 << 31 {
            self.clock += u64::from(passed);
            #[allow(clippy::cast_precision_loss)] // it is cut short
            let seconds = passed as f32 / 1_000_000.0;
            self.passed = seconds.min(GLIDE_STEP);
        }
        let does = if own { Use::Off } else { tuning.now };
        let mut effects = Effects {
            mouse: (does == Use::Mouse).then(MouseMove::default),
            touched: pad.count() > 0,
            ..Effects::default()
        };
        self.follow(&pad);
        self.press(&pad, does, tuning);
        match does {
            Use::Mouse => self.point(&pad, tuning, &mut effects),
            Use::Stick => effects.stick = self.push(&pad, tuning),
            _ => {}
        }
        self.swipe(&pad, does, tuning);
        effects.swipe = self
            .stroke
            .filter(|s| s.fingers == 2 && effects.touched)
            .and_then(|s| s.swiped);
        if pad.count() == 0 {
            self.lift(does);
        }

        effects.press(self.pressing);
        if let Some((until, press)) = self.pulse {
            if self.clock < until {
                effects.press(press);
            } else {
                self.pulse = None;
            }
        }
        self.last = pad;
        effects
    }

    /// Begins a stroke, and notes how many fingers it has and whether they
    /// moved.
    fn follow(&mut self, pad: &Pad) {
        let count = pad.count();
        if count == 0 {
            return;
        }
        let clock = self.clock;
        let stroke = self.stroke.get_or_insert(Stroke {
            began: clock,
            whole: clock,
            from: pad.fingers,
            fingers: count,
            moved: false,
            swiped: None,
            glides: false,
            way: (0.0, 0.0),
            pace: 0.0,
        });
        if count > stroke.fingers {
            (stroke.fingers, stroke.whole, stroke.from) = (count, clock, pad.fingers);
        }
        let far = stroke
            .from
            .iter()
            .flatten()
            .filter_map(|from| Some((from, pad.same(from.id)?)))
            .any(|(from, to)| (to.x - from.x).hypot(to.y - from.y) > SLOP);
        stroke.moved |= far || pad.click;
    }

    /// The touchpad goes down or comes up.
    fn press(&mut self, pad: &Pad, does: Use, tuning: &TouchTuning) {
        if !pad.click {
            self.pressing = Press::Nothing;
            self.pressed_at = None;
            return;
        }
        if self.last.click {
            return;
        }
        let at = pad.first().or(self.last.first());
        self.pressed_at = at;
        self.pressing = match (does, at) {
            (Use::Mouse, _) => Press::Mouse(if pad.count() == 2 { 2 } else { 1 }),
            (Use::Corners, Some(at)) => {
                let right = usize::from(at.x >= WIDTH / 2.0);
                let bottom = usize::from(at.y >= pad.height / 2.0);
                Press::Button(tuning.corners[2 * bottom + right])
            }
            // View is with the controller's own buttons.
            _ => Press::Nothing,
        };
    }

    /// Moves the pointer or turns the wheel.
    fn point(&mut self, pad: &Pad, tuning: &TouchTuning, effects: &mut Effects) {
        if let Some(at) = self.pressed_at {
            let slipped = pad
                .same(at.id)
                .is_some_and(|to| (to.x - at.x).hypot(to.y - at.y) > CLICK_SLOP);
            if !slipped {
                return;
            }
            self.pressed_at = None;
        }
        if !self.stroke.is_some_and(|s| s.moved) {
            return;
        }
        let moved: Vec<(f32, f32)> = self
            .last
            .fingers
            .iter()
            .flatten()
            .filter_map(|was| pad.same(was.id).map(|now| (now.x - was.x, now.y - was.y)))
            .collect();
        let Some(mouse) = &mut effects.mouse else {
            return;
        };
        let whole = |rest: &mut f32| {
            let steps = rest.trunc();
            *rest -= steps;
            steps
        };
        if pad.count() == 2 && !pad.click {
            if let [(_, one), (_, two)] = moved[..] {
                self.rest.2 += (one + two) / 2.0 / WHEEL_STEP;
                #[allow(clippy::cast_possible_truncation)] // `as` stops at the ends
                let steps = whole(&mut self.rest.2) as i8;
                mouse.wheel = steps;
            }
            return;
        }
        // Dragging with a second finger while the first presses: the one that
        // goes further.
        let far = |(x, y): &(f32, f32)| x.hypot(*y);
        let Some((x, y)) = moved.into_iter().max_by(|a, b| far(a).total_cmp(&far(b))) else {
            return;
        };
        self.note(pad);
        let (vx, vy) = self.velocity();
        let gain = |speed: f32| {
            let fast = (speed / POINTER_FAST_FROM).min(1.0);
            (POINTER_SLOW + (POINTER_FAST - POINTER_SLOW) * fast) * times(tuning.mouse)
        };
        let (x, y) = if let Some(((right, down), pace)) = self.glide(pad, tuning.glide, (vx, vy)) {
            let pace = pace.min(GLIDE_POINTER);
            let far = pace * gain(pace) * self.passed;
            (right * far, down * far)
        } else {
            let gain = gain(vx.hypot(vy));
            (x * gain, y * gain)
        };
        self.rest.0 += x;
        self.rest.1 += y;
        #[allow(clippy::cast_possible_truncation)] // `as` stops at the ends
        {
            mouse.x = whole(&mut self.rest.0) as i16;
            mouse.y = whole(&mut self.rest.1) as i16;
        }
    }

    /// How far the right stick is pushed.
    fn push(&mut self, pad: &Pad, tuning: &TouchTuning) -> Option<(f32, f32)> {
        self.note(pad);
        if !self.stroke.is_some_and(|s| s.moved) || pad.count() != 1 {
            return None;
        }
        let (x, y) = self.velocity();
        let fast = x.hypot(y);
        let ((right, down), fast) = match self.glide(pad, tuning.glide, (x, y)) {
            Some(glide) => glide,
            None if fast < STILL_SPEED => return None,
            None => ((x / fast, y / fast), fast),
        };
        let push = LEAST_PUSH + (1.0 - LEAST_PUSH) * fast * times(tuning.stick) / FULL_SPEED;
        let push = push.min(1.0);
        Some((right * push, -down * push))
    }

    /// Which way (one long) and how fast one finger glides, if it slid to the
    /// edge, `percent` of the pad wide, and is held there or goes on slower.
    /// It keeps the way it came, if that leads to the edge.
    fn glide(&mut self, pad: &Pad, percent: u8, went: (f32, f32)) -> Option<((f32, f32), f32)> {
        let finger = pad.first().filter(|_| pad.count() == 1)?;
        let stroke = self.stroke.as_mut()?;
        let fast = went.0.hypot(went.1);
        let part = f32::from(percent.min(WIDEST_EDGE)) / 100.0;
        // -1 at the near edge, 1 at the far one.
        let side = |at: f32, size: f32| {
            if at < size * part {
                -1.0
            } else if at > size * (1.0 - part) {
                1.0
            } else {
                0.0
            }
        };
        let out: (f32, f32) = (side(finger.x, WIDTH), side(finger.y, pad.height));
        if percent == 0 || out == (0.0, 0.0) {
            stroke.glides = true;
            if fast >= STILL_SPEED {
                stroke.way = (went.0 / fast, went.1 / fast);
                stroke.pace = fast;
            }
            return None;
        }
        if !stroke.glides {
            return None;
        }
        // How much of a way leads out: 1 straight, less than 0 back.
        let long = out.0.hypot(out.1);
        let out = (out.0 / long, out.1 / long);
        let leads = |way: (f32, f32)| way.0 * out.0 + way.1 * out.1;
        if fast >= GLIDE_HELD {
            let way = (went.0 / fast, went.1 / fast);
            if leads(way) < -0.3 {
                return None;
            }
            if leads(way) > 0.3 {
                stroke.way = way;
            }
        }
        if leads(stroke.way) <= 0.3 {
            stroke.way = out;
        }
        let pace = stroke.pace.clamp(GLIDE_SPEEDS.0, GLIDE_SPEEDS.1);
        (fast < pace).then_some((stroke.way, pace))
    }

    /// Adds where the first finger is to the trail, which begins again with
    /// another finger.
    fn note(&mut self, pad: &Pad) {
        let Some(finger) = pad.first() else {
            self.trail.clear();
            return;
        };
        if self.trail.back().is_some_and(|(_, f)| f.id != finger.id) {
            self.trail.clear();
        }
        self.trail.push_back((self.clock, finger));
        // Keeps the last one from before, to measure from.
        while self
            .trail
            .get(1)
            .is_some_and(|(at, _)| self.clock - at >= SPEED_OVER)
        {
            self.trail.pop_front();
        }
    }

    /// How fast the finger goes, units a second.
    fn velocity(&self) -> (f32, f32) {
        let (Some((since, from)), Some((until, to))) = (self.trail.front(), self.trail.back())
        else {
            return (0.0, 0.0);
        };
        // Never over less than that: the first two reports say little.
        let micros = (until - since).clamp(SPEED_OVER / 2, SPEED_OVER * 4);
        #[allow(clippy::cast_precision_loss)] // some thousands
        let seconds = micros as f32 / 1_000_000.0;
        ((to.x - from.x) / seconds, (to.y - from.y) / seconds)
    }

    /// Whether the stroke has become a swipe, and what one finger's presses.
    fn swipe(&mut self, pad: &Pad, does: Use, tuning: &TouchTuning) {
        let Some(stroke) = &mut self.stroke else {
            return;
        };
        let over = self.clock - stroke.whole > SWIPE_WITHIN;
        if stroke.swiped.is_some() || over || pad.count() != stroke.fingers || pad.click {
            return;
        }
        let from = stroke.from.iter().flatten();
        let went: Vec<(f32, f32)> = from
            .filter_map(|from| pad.same(from.id).map(|to| (to.x - from.x, to.y - from.y)))
            .collect();
        // One finger's. Two fingers' are the same in every mode.
        let longer = if stroke.fingers == 1 {
            (1.0 / times(tuning.swipe)).min(LONGEST_SWIPE)
        } else {
            1.0
        };
        let way = |(x, y): &(f32, f32)| {
            if x.abs() >= SWIPE_ACROSS * longer && x.abs() > 2.0 * y.abs() {
                Some(if *x > 0.0 {
                    Direction::Right
                } else {
                    Direction::Left
                })
            } else if y.abs() >= SWIPE_ALONG * longer && y.abs() > 2.0 * x.abs() {
                Some(if *y > 0.0 {
                    Direction::Down
                } else {
                    Direction::Up
                })
            } else {
                None
            }
        };
        let ways: Vec<Option<Direction>> = went.iter().map(way).collect();
        let swiped = match (ways[..].first(), stroke.fingers) {
            (Some(Some(one)), 1) => (does == Use::Swipes).then_some(*one),
            // Both the same way; a mouse scrolls up and down.
            (Some(Some(one)), 2) if ways.len() == 2 && ways[1] == Some(*one) => {
                Some(*one).filter(|way| {
                    does != Use::Mouse || matches!(way, Direction::Left | Direction::Right)
                })
            }
            _ => None,
        };
        stroke.swiped = swiped;
        if let Some(way) = swiped.filter(|_| stroke.fingers == 1) {
            let target = tuning.swipes[way as usize];
            self.pulse = Some((self.clock + SWIPE_HELD, Press::Button(target)));
        }
    }

    /// No finger is left: a short touch that stayed in place is a tap.
    fn lift(&mut self, does: Use) {
        self.trail.clear();
        self.rest = (0.0, 0.0, 0.0);
        let Some(stroke) = self.stroke.take() else {
            return;
        };
        if does == Use::Mouse && !stroke.moved && self.clock - stroke.began <= TAP {
            let buttons = if stroke.fingers == 2 { 2 } else { 1 };
            self.pulse = Some((self.clock + TAP_HELD, Press::Mouse(buttons)));
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// One controller's touchpad, a report every 4 ms.
    struct Hand {
        reader: Reader,
        tuning: TouchTuning,
        stamp: u32,
        own: bool,
    }

    fn target(name: &str) -> Target {
        Target::of_name(name).unwrap()
    }

    fn hand(now: Use) -> Hand {
        Hand {
            reader: Reader::default(),
            tuning: TouchTuning {
                corners: ["Back", SHARE, "LT", "none"].map(target),
                swipes: ["Up", "Down", "Left", "Right"].map(target),
                now,
                ..TouchTuning::default()
            },
            stamp: u32::MAX - 10_000, // it wraps meanwhile
            own: false,
        }
    }

    fn pad(fingers: &[(f32, f32)], click: bool) -> Pad {
        let finger = |i: usize| {
            fingers.get(i).map(|(x, y)| Finger {
                id: u8::try_from(i).unwrap(),
                x: *x,
                y: *y,
            })
        };
        Pad {
            fingers: [finger(0), finger(1)],
            height: 1080.0,
            click,
            only_click: click,
        }
    }

    impl Hand {
        fn at(&mut self, fingers: &[(f32, f32)], click: bool) -> Effects {
            self.stamp = self.stamp.wrapping_add(4_000);
            let pad = pad(fingers, click);
            self.reader.read(pad, &self.tuning, self.own, self.stamp)
        }

        /// Slides the fingers by `by` in `steps` reports; what each did.
        fn slide(&mut self, from: &[(f32, f32)], by: (f32, f32), steps: u16) -> Vec<Effects> {
            (0..=steps)
                .map(|step| {
                    let part = f32::from(step) / f32::from(steps);
                    let to = from.iter().map(|(x, y)| (x + by.0 * part, y + by.1 * part));
                    self.at(&to.collect::<Vec<_>>(), false)
                })
                .collect()
        }

        fn rest(&mut self, reports: usize) -> Vec<Effects> {
            (0..reports).map(|_| self.at(&[], false)).collect()
        }
    }

    fn went(all: &[Effects]) -> (i32, i32, i32) {
        all.iter()
            .filter_map(|e| e.mouse)
            .fold((0, 0, 0), |sum, m| {
                (
                    sum.0 + i32::from(m.x),
                    sum.1 + i32::from(m.y),
                    sum.2 + i32::from(m.wheel),
                )
            })
    }

    /// How many reports in a row had `buttons` of the mouse, and whether it
    /// was let go after.
    fn clicked(all: &[Effects], buttons: u8) -> bool {
        let held = |e: &&Effects| e.mouse.unwrap().buttons == buttons;
        all.iter().filter(held).count() >= 10 && all.last().unwrap().mouse.unwrap().buttons == 0
    }

    #[test]
    fn a_report_says_where_it_is_touched() {
        // Finger 3 at 960, 540, and one that has gone.
        let touches = [0x03, 0xC0, 0xC3, 0x21, 0x82, 1, 2, 3];
        let read = Pad::read(Some(&touches), 1080.0, true, true);
        let only = read.fingers[0].unwrap();
        assert_eq!((only.id, only.x, only.y), (3, 960.0, 540.0));
        assert_eq!((read.fingers[1], read.count()), (None, 1));
        assert!(read.click && !read.only_click, "Create is held too");
        assert_eq!(Pad::read(None, 1080.0, false, false).count(), 0);
    }

    #[test]
    fn what_it_does_goes_by_where_the_device_plays() {
        let tuning = TouchTuning {
            computer: Use::Mouse,
            console: Use::Stick,
            ..TouchTuning::default()
        };
        let does = |plays, mouse| tuning.settle(plays, mouse).now;
        assert_eq!(does(None, false), Use::Mouse);
        assert_eq!(does(Some(Kind::Pro), true), Use::Stick);
        assert_eq!(does(Some(Kind::Xbox360), true), Use::Mouse);
        assert_eq!(does(Some(Kind::Xbox360), false), Use::Stick, "older node");
        let mouse = TouchTuning {
            console: Use::Mouse,
            ..tuning
        };
        assert_eq!(mouse.settle(Some(Kind::Pro), true).now, Use::Stick);
    }

    #[test]
    fn a_tuning_packs_and_comes_back() {
        let tuning = TouchTuning {
            computer: Use::Off,
            console: Use::Swipes,
            mouse: 5,
            stick: 100,
            swipe: 65,
            glide: 40,
            corners: ["RT", SHARE, "none", "A"].map(target),
            swipes: ["Right", "LT", "Guide", "Back"].map(target),
            now: Use::Button,
        };
        assert_eq!(TouchTuning::unpack(tuning.pack()), tuning);
        let usual = TouchTuning::default();
        assert_eq!(TouchTuning::unpack(usual.pack()), usual);
        for (name, does) in USES {
            assert_eq!(Use::of_name(name), Some(does));
            assert_eq!(Use::of_number(does as u64), does);
        }
        assert_eq!(Target::of_name("Q"), None);
    }

    #[test]
    fn a_mouse_moves_taps_presses_and_scrolls() {
        let mut hand = hand(Use::Mouse);
        let (x, y, wheel) = went(&hand.slide(&[(400.0, 500.0)], (800.0, -200.0), 50));
        assert!(x > 500 && y < -100 && wheel == 0, "{x} {y} {wheel}");
        assert!(!clicked(&hand.rest(40), 1), "a slide is no tap");

        hand.at(&[(500.0, 500.0)], false);
        hand.at(&[(505.0, 500.0)], false);
        let after = hand.rest(40);
        assert!(clicked(&after, 1) && went(&after) == (0, 0, 0));
        hand.at(&[(500.0, 500.0), (900.0, 500.0)], false);
        assert!(clicked(&hand.rest(40), 2), "two fingers");
        for _ in 0..100 {
            hand.at(&[(500.0, 500.0)], false);
        }
        assert!(!clicked(&hand.rest(40), 1), "too long for a tap");

        let pressed = hand.at(&[(500.0, 500.0)], true);
        let slipped = hand.at(&[(520.0, 500.0)], true).mouse.unwrap();
        assert_eq!(pressed.mouse.unwrap().buttons, 1);
        assert_eq!(
            (slipped.x, slipped.buttons),
            (0, 1),
            "pressing isn't moving"
        );
        hand.at(&[(560.0, 500.0)], true);
        assert!(
            hand.at(&[(600.0, 500.0)], true).mouse.unwrap().x > 0,
            "dragging"
        );
        assert_eq!(hand.at(&[(600.0, 500.0)], false).mouse.unwrap().buttons, 0);
        hand.rest(1);

        let scrolled = hand.slide(&[(500.0, 200.0), (900.0, 200.0)], (0.0, 500.0), 40);
        let (x, y, wheel) = went(&scrolled);
        assert!(
            (x, y) == (0, 0) && (4..=6).contains(&wheel),
            "{x} {y} {wheel}"
        );
        assert!(scrolled.iter().all(|e| e.swipe.is_none()), "that scrolls");
    }

    #[test]
    fn a_slide_pushes_the_right_stick_as_fast_as_it_goes() {
        let mut hand = hand(Use::Stick);
        let push = |e: &Effects| {
            let mut state = State::default();
            e.apply(&mut state);
            (state.right_x, state.right_y)
        };
        let slow = hand.slide(&[(300.0, 500.0)], (200.0, 0.0), 100);
        let (x, y) = push(slow.last().unwrap());
        assert!((8_000..16_000).contains(&x) && y == 0, "{x} {y}");
        hand.rest(1);
        let fast = hand.slide(&[(300.0, 900.0)], (0.0, -800.0), 25);
        assert_eq!(push(fast.last().unwrap()), (0, 32767), "up is up");
        // Held still, the camera stops.
        let still: Vec<Effects> = (0..20).map(|_| hand.at(&[(300.0, 100.0)], false)).collect();
        assert_eq!(push(still.last().unwrap()), (0, 0));
        assert!(still.last().unwrap().touched);
        // With the stick itself, no further than it goes.
        let mut state = State {
            right_y: 20_000,
            ..State::default()
        };
        fast.last().unwrap().apply(&mut state);
        assert_eq!(state.right_y, i16::MAX);
    }

    #[test]
    fn each_corner_is_a_button_while_its_pressed() {
        let mut hand = hand(Use::Corners);
        let mut press = |x, y| {
            let mut state = State::default();
            hand.at(&[(x, y)], true);
            hand.at(&[(960.0, 540.0)], true).apply(&mut state); // slides on
            assert!(hand.at(&[], false).leaves_controls());
            (state.buttons, state.left_trigger)
        };
        assert_eq!(press(100.0, 100.0), (button::BACK, 0));
        assert_eq!(press(1800.0, 100.0), (button::SHARE, 0));
        assert_eq!(press(100.0, 1000.0), (0, 255));
        assert_eq!(press(1800.0, 1000.0), (0, 0), "nothing");
    }

    #[test]
    fn each_mode_goes_by_its_own_sensitivity() {
        let at = |does: Use, percent: u8| {
            let mut hand = hand(does);
            match does {
                Use::Mouse => hand.tuning.mouse = percent,
                Use::Stick => hand.tuning.stick = percent,
                _ => hand.tuning.swipe = percent,
            }
            hand
        };
        let pointer = |percent| -> i32 {
            let all = at(Use::Mouse, percent).slide(&[(600.0, 540.0)], (600.0, 0.0), 50);
            all.iter()
                .filter_map(|e| e.mouse)
                .map(|m| i32::from(m.x))
                .sum()
        };
        let usual = pointer(USUAL_SENSITIVITY);
        assert!((pointer(100) - 2 * usual).abs() <= 2 && (pointer(25) - usual / 2).abs() <= 2);
        let pushed = |percent| {
            let all = at(Use::Stick, percent).slide(&[(600.0, 540.0)], (300.0, 0.0), 50);
            all.last().and_then(|e| e.stick).unwrap().0
        };
        assert!(pushed(100) > pushed(50) && pushed(50) > pushed(5));
        let swipes = |percent, by| {
            let all = at(Use::Swipes, percent).slide(&[(600.0, 540.0)], (0.0, by), 30);
            all.iter().any(|e| e.buttons == button::DPAD_DOWN)
        };
        assert!(swipes(100, 130.0) && !swipes(50, 130.0));
        assert!(swipes(50, 300.0) && !swipes(25, 300.0) && swipes(5, 800.0));
    }

    #[test]
    fn a_finger_held_at_the_edge_glides_until_it_leaves() {
        let stay = |hand: &mut Hand, at: (f32, f32)| -> Vec<Effects> {
            (0..100).map(|_| hand.at(&[at], false)).collect()
        };
        let stick = |all: &[Effects]| all.last().unwrap().stick;
        let gliding = |does: Use| {
            let mut hand = hand(does);
            hand.tuning.glide = 10;
            hand
        };
        // Off, and on.
        let mut off = hand(Use::Stick);
        off.slide(&[(900.0, 500.0)], (950.0, 0.0), 80);
        assert_eq!(stick(&stay(&mut off, (1850.0, 500.0))), None);
        let mut hand = gliding(Use::Stick);
        hand.slide(&[(900.0, 500.0)], (950.0, 0.0), 80);
        let (x, y) = stick(&stay(&mut hand, (1850.0, 500.0))).unwrap();
        assert!(x > 0.5 && y == 0.0, "{x} {y}");
        // Back from the edge it stops, and so it does let go.
        hand.slide(&[(1850.0, 500.0)], (-300.0, 0.0), 20);
        assert_eq!(stick(&stay(&mut hand, (1550.0, 500.0))), None);
        hand.slide(&[(1550.0, 500.0)], (300.0, 0.0), 20);
        assert!(stick(&stay(&mut hand, (1850.0, 500.0))).is_some());
        assert_eq!(stick(&hand.rest(1)), None);
        // The way it came, at an angle: up and to the left.
        hand.slide(&[(700.0, 600.0)], (-600.0, -300.0), 50);
        let (x, y) = stick(&stay(&mut hand, (100.0, 300.0))).unwrap();
        assert!(x < -0.4 && y > 0.2 && y < -x, "{x} {y}");
        // One that lands at the edge, or begins to slide there, doesn't.
        hand.rest(1);
        assert_eq!(stick(&stay(&mut hand, (1900.0, 500.0))), None);
        hand.slide(&[(1900.0, 500.0)], (0.0, 200.0), 40);
        assert_eq!(stick(&stay(&mut hand, (1900.0, 700.0))), None);

        // The pointer goes on evenly, faster when it came faster.
        let pointer = |steps| {
            let mut hand = gliding(Use::Mouse);
            hand.slide(&[(900.0, 200.0)], (0.0, 850.0), steps);
            stay(&mut hand, (900.0, 1050.0));
            went(&stay(&mut hand, (900.0, 1050.0)))
        };
        let (slow, fast) = (pointer(200), pointer(40));
        // 0.4 s of it.
        assert!(slow.0 == 0 && (200..500).contains(&slow.1), "{slow:?}");
        assert!(fast.1 > slow.1 && fast.1 < 1000, "{fast:?}");
    }

    #[test]
    fn a_swipe_presses_its_button_once() {
        let mut hand = hand(Use::Swipes);
        for (by, bit) in [
            ((600.0, 50.0), button::DPAD_RIGHT),
            ((-600.0, 0.0), button::DPAD_LEFT),
            ((0.0, -400.0), button::DPAD_UP),
            ((30.0, 400.0), button::DPAD_DOWN),
        ] {
            let mut all = hand.slide(&[(900.0, 540.0)], by, 30);
            all.extend(hand.rest(40));
            let held: Vec<u16> = all.iter().map(|e| e.buttons).collect();
            assert!(held.iter().filter(|b| **b == bit).count() > 15, "{by:?}");
            assert!(held.iter().all(|b| *b == bit || *b == 0), "{by:?}");
            let presses = held.windows(2).filter(|w| w[0] == 0 && w[1] != 0);
            assert_eq!((presses.count(), held.last()), (1, Some(&0)));
        }
        let slow = hand.slide(&[(300.0, 540.0)], (600.0, 0.0), 400);
        assert!(slow.iter().all(Effects::leaves_controls));
    }

    #[test]
    fn two_fingers_swiped_count_everywhere_until_they_let_go() {
        for (does, own) in [
            (Use::Mouse, false),
            (Use::Stick, false),
            (Use::Swipes, false),
            (Use::Off, false),
            (Use::Mouse, true),
        ] {
            let mut hand = hand(does);
            hand.own = own;
            hand.at(&[(900.0, 500.0)], false); // one lands first
            let all = hand.slide(&[(900.0, 500.0), (1200.0, 500.0)], (-500.0, 20.0), 30);
            assert_eq!(all.last().unwrap().swipe, Some(Direction::Left));
            assert!(all.iter().all(|e| e.buttons == 0), "no button too");
            assert_eq!(
                all.last().unwrap().mouse.is_some(),
                does == Use::Mouse && !own
            );
            assert_eq!(hand.rest(1)[0].swipe, None);
        }
        // Pinching isn't a swipe.
        let mut hand = hand(Use::Stick);
        hand.at(&[(200.0, 500.0), (1700.0, 500.0)], false);
        assert_eq!(
            hand.at(&[(700.0, 500.0), (1200.0, 500.0)], false).swipe,
            None
        );
    }
}
