//! Quick switching (docs/quick-switching.md): buttons or keys held on a
//! device that move it, or a group of devices, to the next computer.
//!
//! - [`Button`]: one button or key, as the settings name it.
//! - [`Keys`]: which buttons are held on a device passed through as it is
//!   (a keyboard, a mouse), read from its reports by its descriptor.
//! - [`Detector`]: when a combination, or a hold of one, fires.
//! - [`Watch`]: the two together for one node's devices.
//! - [`release_reports`]: what lets go of every key and button.
//!
//! No I/O here. Nothing here logs what is pressed, and only the
//! devices with a quick switch (or being listened to for setting one up,
//! `crate::web::quick`) are read at all.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::str::FromStr;
use std::time::{Duration, Instant};

use crate::hid_report::{page, Field, InputMap};
use crate::xbox360::{self, button};

// =============================================================================
// Constants
// =============================================================================

/// A trigger pulled this far (of 255) counts as pressed.
const TRIGGER_DOWN: u8 = 128;

/// Controller buttons, by the Xbox name the window uses.
const PAD_BUTTONS: [(u16, &str); 15] = [
    (button::A, "A"),
    (button::B, "B"),
    (button::X, "X"),
    (button::Y, "Y"),
    (button::LB, "LB"),
    (button::RB, "RB"),
    (button::BACK, "Back"),
    (button::START, "Start"),
    (button::GUIDE, "Guide"),
    (button::LEFT_STICK, "LS"),
    (button::RIGHT_STICK, "RS"),
    (button::DPAD_UP, "Up"),
    (button::DPAD_DOWN, "Down"),
    (button::DPAD_LEFT, "Left"),
    (button::DPAD_RIGHT, "Right"),
];
/// Swipes with two fingers on a controller's touchpad (`crate::touchpad`).
const SWIPES: [&str; 4] = ["Up", "Down", "Left", "Right"];
const LEFT_TRIGGER: &str = "LT";
const RIGHT_TRIGGER: &str = "RT";

/// Keyboard usages (HID Usage Tables 1.5 §10) from the first key on: below
/// it are "no key" and a keyboard's error codes, such as too many keys.
const FIRST_KEY: u16 = 0x04;
/// "Too many keys to tell": the keys held are as they were.
const ROLL_OVER: u16 = 0x01;
/// The last usage a [`Button::Key`] can hold: the right Windows key.
const LAST_KEY: u16 = 0xE7;

/// Top-level collections whose reports hold only keys, buttons and
/// movement, so all zeros lets go of everything: pointer, mouse, keyboard,
/// keypad and system control (generic desktop), and consumer control.
const RELEASED_BY_ZEROS: [(u16, u16); 6] = [
    (page::GENERIC_DESKTOP, 0x01),
    (page::GENERIC_DESKTOP, 0x02),
    (page::GENERIC_DESKTOP, 0x06),
    (page::GENERIC_DESKTOP, 0x07),
    (page::GENERIC_DESKTOP, 0x80),
    (page::CONSUMER, 0x01),
];

// =============================================================================
// Types
// =============================================================================

/// One button or key. Its text is what the settings hold: `pad:LB`,
/// `key:E0` (a keyboard usage, hex), `media:00E9` (a consumer usage, hex),
/// `button:4` (a mouse's, or a controller's passed through as it is) or
/// `swipe:Left`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Button {
    /// A controller's, by its Xbox name.
    Pad(&'static str),
    /// A keyboard's.
    Key(u8),
    /// A media key.
    Media(u16),
    /// A numbered one, from 1.
    Numbered(u8),
    /// Two fingers swiped across a touchpad, until they let go.
    Swipe(&'static str),
}

/// Buttons held together.
pub type Held = BTreeSet<Button>;

/// The buttons held on a device passed through as it is.
#[derive(Debug, Clone, Default)]
pub struct Keys {
    map: InputMap,
    /// What each report ID last said is held.
    held: BTreeMap<u8, Held>,
}

/// A combination to watch for: its quick switch, the buttons that must be
/// down together, and for how long.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Combination {
    /// The quick switch's id.
    pub id: String,
    /// The buttons.
    pub buttons: Held,
    /// How long they must be held (zero: at once).
    pub hold: Duration,
    /// It's told too when they're let go.
    pub follows: bool,
    /// They are one key, which is kept from where the device plays.
    pub keeps: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Must be let go first: the device has just arrived, perhaps with the
    /// combination that brought it still held, or it fired.
    Waiting,
    /// Not held.
    Ready,
    /// Held since then.
    Down(Instant),
    /// It fired, and is told when they're let go.
    On,
}

/// What a combination did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fired {
    /// Its id.
    pub id: String,
    /// It went down; `false`: one that follows was let go.
    pub down: bool,
}

impl Fired {
    fn new(combination: &Combination, down: bool) -> Self {
        let id = combination.id.clone();
        Self { id, down }
    }
}

/// Watches one device's held buttons for its combinations. Each fires once
/// per press. On a device that has just arrived none does before it was let
/// go: it may be the one that brought the device here, still held.
#[derive(Debug, Clone, Default)]
pub struct Detector {
    watched: Vec<(Combination, Phase)>,
    /// What was held last, once something was heard.
    last: Held,
}

/// What [`Watch`] keeps for one device.
#[derive(Debug, Clone, Default)]
struct Watched {
    address: String,
    keys: Option<Keys>,
    detector: Detector,
}

/// The devices of one node that are watched, by the node's number.
#[derive(Debug, Default)]
pub struct Watch {
    devices: HashMap<u8, Watched>,
}

// =============================================================================
// Helpers
// =============================================================================

/// The button a control with this usage is.
fn button_of(usage_page: u16, usage: u16) -> Option<Button> {
    match usage_page {
        page::KEYBOARD if (FIRST_KEY..=LAST_KEY).contains(&usage) => {
            u8::try_from(usage).ok().map(Button::Key)
        }
        page::CONSUMER if usage != 0 => Some(Button::Media(usage)),
        page::BUTTON if usage != 0 => u8::try_from(usage).ok().map(Button::Numbered),
        _ => None,
    }
}

// =============================================================================
// Public API
// =============================================================================

impl fmt::Display for Button {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pad(name) => write!(f, "pad:{name}"),
            Self::Key(usage) => write!(f, "key:{usage:02X}"),
            Self::Media(usage) => write!(f, "media:{usage:04X}"),
            Self::Numbered(n) => write!(f, "button:{n}"),
            Self::Swipe(way) => write!(f, "swipe:{way}"),
        }
    }
}

impl FromStr for Button {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let (kind, name) = text.split_once(':').ok_or(())?;
        let hex = || u16::from_str_radix(name, 16).map_err(|_| ());
        let button = match kind {
            "pad" => PAD_BUTTONS
                .iter()
                .map(|(_, known)| *known)
                .chain([LEFT_TRIGGER, RIGHT_TRIGGER])
                .find(|known| *known == name)
                .map(Self::Pad),
            "key" => button_of(page::KEYBOARD, hex()?),
            "media" => button_of(page::CONSUMER, hex()?),
            "swipe" => SWIPES
                .iter()
                .find(|way| **way == name)
                .map(|w| Self::Swipe(w)),
            "button" => button_of(page::BUTTON, name.parse().map_err(|_| ())?),
            _ => None,
        };
        // One way to write each: equal settings are equal text.
        button.filter(|b| b.to_string() == text).ok_or(())
    }
}

/// The buttons held on a controller. Sticks are never buttons.
#[must_use]
pub fn pad_held(state: &xbox360::State) -> Held {
    let mut held: Held = PAD_BUTTONS
        .iter()
        .filter(|(bit, _)| state.buttons & bit != 0)
        .map(|(_, name)| Button::Pad(name))
        .collect();
    if state.left_trigger >= TRIGGER_DOWN {
        held.insert(Button::Pad(LEFT_TRIGGER));
    }
    if state.right_trigger >= TRIGGER_DOWN {
        held.insert(Button::Pad(RIGHT_TRIGGER));
    }
    held
}

impl Keys {
    /// For a device with this report descriptor. One that can't be read has
    /// no buttons.
    #[must_use]
    pub fn new(descriptor: &[u8]) -> Self {
        Self {
            map: InputMap::parse(descriptor).unwrap_or_default(),
            held: BTreeMap::new(),
        }
    }

    /// The buttons held after `report` (its ID first if the device uses
    /// IDs).
    pub fn input(&mut self, report: &[u8]) -> Held {
        let ids = self.map.uses_report_ids;
        let id = if ids {
            report.first().copied().unwrap_or(0)
        } else {
            0
        };
        let mut held = Held::new();
        let mut known = false;
        let mut rolled_over = false;
        for field in self.map.fields.iter().filter(|f| f.report_id == id) {
            let Some(button) = button_of(field.usage_page, field.usage) else {
                continue;
            };
            known = true;
            // Only on/off controls: a wheel or volume knob isn't a button.
            if field.bit_size == 1 && field.read(report, ids) == Some(1) {
                held.insert(button);
            }
        }
        for list in self.map.lists.iter().filter(|l| l.first.report_id == id) {
            known = true;
            for index in 0..list.count {
                let slot = Field {
                    bit_offset: list.first.bit_offset + index * list.first.bit_size,
                    ..list.first
                };
                let Some((usage_page, usage)) =
                    slot.read(report, ids).and_then(|value| list.usage(value))
                else {
                    continue;
                };
                rolled_over |= usage_page == page::KEYBOARD && usage == ROLL_OVER;
                held.extend(button_of(usage_page, usage));
            }
        }
        if known && !rolled_over {
            self.held.insert(id, held);
        }
        self.held.values().flatten().copied().collect()
    }
}

impl Keys {
    /// Lets go of `kept` in `report`.
    fn without(&self, report: &mut [u8], kept: &Held) {
        let ids = self.map.uses_report_ids;
        let id = if ids {
            report.first().copied().unwrap_or(0)
        } else {
            0
        };
        let fields = self.map.fields.iter();
        for field in fields.filter(|f| f.report_id == id && f.bit_size == 1) {
            if button_of(field.usage_page, field.usage).is_some_and(|b| kept.contains(&b)) {
                field.write(report, ids, 0);
            }
        }
        for list in self.map.lists.iter().filter(|l| l.first.report_id == id) {
            let button = |value: i64| {
                let (usage_page, usage) = list.usage(value)?;
                button_of(usage_page, usage)
            };
            // "None" is zero, unless that is one of its keys.
            let none = if button(0).is_some() { u64::MAX } else { 0 };
            for index in 0..list.count {
                let slot = Field {
                    bit_offset: list.first.bit_offset + index * list.first.bit_size,
                    ..list.first
                };
                let held = slot.read(report, ids).and_then(button);
                if held.is_some_and(|b| kept.contains(&b)) {
                    slot.write(report, ids, none);
                }
            }
        }
    }
}

/// The reports that let go of everything a device passed through may hold,
/// for the computer it leaves: all zeros, for each report that only has
/// keys, buttons and movement. A controller's aren't among them: zeros would
/// push its sticks into a corner.
#[must_use]
pub fn release_reports(descriptor: &[u8]) -> Vec<Vec<u8>> {
    let Ok(map) = InputMap::parse(descriptor) else {
        return Vec::new();
    };
    map.reports
        .iter()
        .filter(|r| {
            map.applications
                .get(usize::from(r.application))
                .is_some_and(|a| RELEASED_BY_ZEROS.contains(a))
        })
        .map(|r| {
            let bytes = usize::try_from(r.bits.div_ceil(8)).unwrap_or(0);
            let mut report = Vec::with_capacity(1 + bytes);
            if map.uses_report_ids {
                report.push(r.report_id);
            }
            report.resize(report.len() + bytes, 0);
            report
        })
        .collect()
}

impl Combination {
    /// Whether all of it is among the buttons `held`.
    fn down(&self, held: &Held) -> bool {
        !self.buttons.is_empty() && self.buttons.is_subset(held)
    }
}

impl Detector {
    /// Watches for `wanted` from now on. One watched for already goes on as
    /// it is; a new one must be let go before it can fire if the device has
    /// just `arrived`, or it's held now.
    pub fn watch_for(&mut self, wanted: Vec<Combination>, arrived: bool) {
        let before = std::mem::take(&mut self.watched);
        self.watched = wanted
            .into_iter()
            .map(|combination| {
                let phase = before
                    .iter()
                    .find(|(old, _)| *old == combination)
                    .map(|(_, phase)| *phase);
                let fresh = if arrived || combination.down(&self.last) {
                    Phase::Waiting
                } else {
                    Phase::Ready
                };
                let phase = phase.unwrap_or(fresh);
                (combination, phase)
            })
            .collect();
    }

    /// Takes in the buttons held at `now`, and returns the quick switches
    /// that fire.
    pub fn held(&mut self, held: &Held, now: Instant) -> Vec<Fired> {
        let mut fired = Vec::new();
        for (combination, phase) in &mut self.watched {
            let down = combination.down(held);
            if *phase == Phase::On && !down {
                fired.push(Fired::new(combination, false));
            }
            *phase = match (*phase, down) {
                (_, false) => Phase::Ready,
                (Phase::Ready, true) => Phase::Down(now),
                (phase, true) => phase,
            };
        }
        self.last.clone_from(held);
        fired.extend(self.due(now));
        fired
    }

    /// The quick switches whose hold is over at `now`.
    pub fn due(&mut self, now: Instant) -> Vec<Fired> {
        let mut fired = Vec::new();
        for (combination, phase) in &mut self.watched {
            if matches!(*phase, Phase::Down(since) if now >= since + combination.hold) {
                *phase = if combination.follows {
                    Phase::On
                } else {
                    Phase::Waiting
                };
                fired.push(Fired::new(combination, true));
            }
        }
        fired
    }

    /// When [`Self::due`] must be asked next, though nothing arrives: a
    /// keyboard says nothing while a key is held.
    #[must_use]
    pub fn due_at(&self) -> Option<Instant> {
        self.watched
            .iter()
            .filter_map(|(combination, phase)| match phase {
                Phase::Down(since) => Some(*since + combination.hold),
                _ => None,
            })
            .min()
    }
}

impl Watch {
    /// Watches device `dev` at `address` for `wanted`. `descriptor`: of a
    /// device passed through, whose own reports are read. `arrived`: it has
    /// just begun to play here.
    pub fn watch(
        &mut self,
        dev: u8,
        address: &str,
        descriptor: Option<&[u8]>,
        wanted: Vec<Combination>,
        arrived: bool,
    ) {
        let same =
            |w: &&mut Watched| w.address == address && w.keys.is_some() == descriptor.is_some();
        if let Some(watched) = self.devices.get_mut(&dev).filter(|w| same(w)) {
            watched.detector.watch_for(wanted, arrived);
            return;
        }
        let mut detector = Detector::default();
        detector.watch_for(wanted, arrived);
        self.devices.insert(
            dev,
            Watched {
                address: address.to_owned(),
                keys: descriptor.map(Keys::new),
                detector,
            },
        );
    }

    /// Keeps only the devices `still` says to: one that left and comes back
    /// must let go first.
    pub fn retain(&mut self, still: impl Fn(u8) -> bool) {
        self.devices.retain(|dev, _| still(*dev));
    }

    /// A report as `dev` sent it: the buttons held, if it's a device
    /// watched and passed through.
    pub fn raw(&mut self, dev: u8, report: &[u8]) -> Option<Held> {
        Some(self.devices.get_mut(&dev)?.keys.as_mut()?.input(report))
    }

    /// The buttons held on `dev` at `now`: its address, and the quick
    /// switches that fire. `None` if it isn't watched.
    pub fn held(&mut self, dev: u8, held: &Held, now: Instant) -> Option<(&str, Vec<Fired>)> {
        let watched = self.devices.get_mut(&dev)?;
        let fired = watched.detector.held(held, now);
        Some((&watched.address, fired))
    }

    /// The quick switches whose hold is over at `now`, each with the
    /// address of the device it was held on.
    pub fn due(&mut self, now: Instant) -> Vec<(String, Fired)> {
        self.devices
            .values_mut()
            .flat_map(|w| {
                let fired = w.detector.due(now);
                fired.into_iter().map(|id| (w.address.clone(), id))
            })
            .collect()
    }

    /// Those that follow and are held: address and id.
    pub fn on(&self) -> impl Iterator<Item = (&str, &str)> {
        self.devices.values().flat_map(|w| {
            let watched = w.detector.watched.iter();
            let on = watched.filter(|(_, phase)| *phase == Phase::On);
            on.map(|(combination, _)| (w.address.as_str(), combination.id.as_str()))
        })
    }

    /// Takes the keys out of `dev`'s `report` that are kept from where it
    /// plays.
    pub fn keep_back(&self, dev: u8, report: &mut [u8]) {
        let Some(watched) = self.devices.get(&dev) else {
            return;
        };
        let all = watched.detector.watched.iter();
        let kept: Held = all
            .filter(|(combination, _)| combination.keeps)
            .flat_map(|(combination, _)| combination.buttons.iter().copied())
            .collect();
        if let Some(keys) = watched.keys.as_ref().filter(|_| !kept.is_empty()) {
            keys.without(report, &kept);
        }
    }

    /// When [`Self::due`] must be asked next.
    #[must_use]
    pub fn due_at(&self) -> Option<Instant> {
        self.devices
            .values()
            .filter_map(|w| w.detector.due_at())
            .min()
    }
}

/// The computer after `from` in `order`, round again at the end, that is
/// `online`. `from` not in it: the first. `None` if there's no other.
#[must_use]
pub fn next_computer(order: &[String], online: &BTreeSet<String>, from: &str) -> Option<String> {
    let start = order
        .iter()
        .position(|id| id == from)
        .map_or(0, |at| at + 1);
    let (before, after) = order.split_at(start.min(order.len()));
    after
        .iter()
        .chain(before)
        .find(|id| *id != from && online.contains(*id))
        .cloned()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    /// A boot keyboard: modifiers, a reserved byte, six keys.
    #[rustfmt::skip]
    const KEYBOARD: [u8; 43] = [
        0x05, 0x01, 0x09, 0x06, 0xA1, 0x01,
        0x05, 0x07, 0x19, 0xE0, 0x29, 0xE7, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x08, 0x81, 0x02,
        0x95, 0x01, 0x75, 0x08, 0x81, 0x01,
        0x95, 0x06, 0x75, 0x08, 0x15, 0x00, 0x25, 0x65, 0x19, 0x00, 0x29, 0x65, 0x81, 0x00,
        0xC0,
    ];
    /// Report 2, a mouse: 3 buttons, padding, X and Y. Report 3: one media key.
    #[rustfmt::skip]
    const MOUSE: [u8; 80] = [
        0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x85, 0x02, 0x09, 0x01, 0xA1, 0x00,
        0x05, 0x09, 0x19, 0x01, 0x29, 0x03, 0x15, 0x00, 0x25, 0x01, 0x95, 0x03, 0x75, 0x01, 0x81, 0x02,
        0x95, 0x01, 0x75, 0x05, 0x81, 0x03,
        0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x02, 0x81, 0x06,
        0xC0, 0xC0,
        0x05, 0x0C, 0x09, 0x01, 0xA1, 0x01, 0x85, 0x03, 0x15, 0x00, 0x26, 0xFF, 0x02, 0x19, 0x00, 0x2A, 0xFF, 0x02, 0x75, 0x10, 0x95, 0x01, 0x81, 0x00,
        0xC0, 0xC0, 0xC0, 0xC0,
    ];

    fn buttons(texts: &[&str]) -> Held {
        texts.iter().map(|t| t.parse().unwrap()).collect()
    }

    fn combination(id: &str, texts: &[&str], hold_ms: u64) -> Combination {
        Combination {
            id: id.into(),
            buttons: buttons(texts),
            hold: Duration::from_millis(hold_ms),
            follows: false,
            keeps: false,
        }
    }

    fn went(id: &str) -> Vec<Fired> {
        vec![Fired {
            id: id.into(),
            down: true,
        }]
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn buttons_have_one_text_each() {
        for text in [
            "pad:LB",
            "pad:LT",
            "key:E0",
            "key:04",
            "media:00E9",
            "button:4",
        ] {
            assert_eq!(text.parse::<Button>().unwrap().to_string(), text);
        }
        for wrong in [
            "",
            "LB",
            "pad:",
            "pad:lb",
            "pad:Q",
            "key:e0",
            "key:4",
            "key:01",
            "key:FF",
            "key:zz",
            "media:0",
            "media:0000",
            "button:0",
            "button:01",
            "button:300",
            "stick:1",
        ] {
            assert!(wrong.parse::<Button>().is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_controllers_buttons_and_triggers_but_not_its_sticks() {
        let state = xbox360::State {
            buttons: button::LB | button::GUIDE,
            right_trigger: 200,
            left_trigger: 60,
            left_x: i16::MAX,
            ..xbox360::State::default()
        };
        assert_eq!(
            pad_held(&state),
            buttons(&["pad:LB", "pad:Guide", "pad:RT"])
        );
    }

    #[test]
    fn a_keyboards_modifiers_and_keys_are_read() {
        let mut keys = Keys::new(&KEYBOARD);
        let held = keys.input(&[0x05, 0, 0x04, 0x1E, 0, 0, 0, 0]);
        assert_eq!(held, buttons(&["key:E0", "key:E2", "key:04", "key:1E"]));
        // Too many keys: as before, not "nothing held".
        assert_eq!(keys.input(&[0x05, 0, 1, 1, 1, 1, 1, 1]), held);
        assert!(keys.input(&[0; 8]).is_empty());
        assert!(keys.input(&[]).is_empty(), "a short report holds nothing");
        assert!(Keys::new(&[0x05]).input(&[1, 2, 3]).is_empty());
    }

    #[test]
    fn a_mouses_buttons_not_its_movement_and_each_report_id_apart() {
        let mut keys = Keys::new(&MOUSE);
        assert_eq!(keys.input(&[2, 0x04, 0x7F, 0x81]), buttons(&["button:3"]));
        assert_eq!(
            keys.input(&[3, 0xE9, 0x00]),
            buttons(&["button:3", "media:00E9"]),
            "the button is still held"
        );
        assert_eq!(keys.input(&[2, 0, 5, 5]), buttons(&["media:00E9"]));
        assert!(keys.input(&[3, 0, 0]).is_empty());
    }

    #[test]
    fn letting_go_is_all_zeros_but_never_for_a_controller() {
        assert_eq!(release_reports(&KEYBOARD), [vec![0; 8]]);
        assert_eq!(
            release_reports(&MOUSE),
            [vec![2, 0, 0, 0], vec![3, 0, 0]],
            "each report, with its ID"
        );
        let gamepad = [
            0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0x09, 0x30, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75,
            0x08, 0x95, 0x01, 0x81, 0x02, 0xC0,
        ];
        assert!(release_reports(&gamepad).is_empty());
        assert!(release_reports(&[0x05]).is_empty());
    }

    #[test]
    fn a_combination_fires_once_per_press() {
        let t = Instant::now();
        let mut d = Detector::default();
        d.watch_for(vec![combination("a", &["pad:LB", "pad:RB"], 0)], false);
        assert!(d.held(&Held::new(), t).is_empty());
        assert!(d.held(&buttons(&["pad:LB"]), t).is_empty());
        let both = buttons(&["pad:LB", "pad:RB", "pad:A"]);
        assert_eq!(d.held(&both, t), went("a"), "others held too are fine");
        assert!(d.held(&both, t + ms(500)).is_empty(), "still held");
        assert!(d.held(&buttons(&["pad:LB"]), t).is_empty());
        assert_eq!(d.held(&both, t + ms(900)), went("a"), "pressed again");
        assert_eq!(d.due_at(), None);
    }

    #[test]
    fn a_hold_fires_on_time_without_another_report() {
        let t = Instant::now();
        let mut d = Detector::default();
        d.watch_for(vec![combination("a", &["key:39"], 800)], false);
        assert!(d.held(&buttons(&["key:39"]), t).is_empty());
        assert_eq!(d.due_at(), Some(t + ms(800)));
        assert!(d.due(t + ms(799)).is_empty());
        assert_eq!(d.due(t + ms(800)), went("a"));
        assert!(d.due(t + ms(5000)).is_empty(), "once");
        // Let go too soon: nothing.
        d.held(&Held::new(), t + ms(6000));
        d.held(&buttons(&["key:39"]), t + ms(6000));
        d.held(&Held::new(), t + ms(6500));
        assert_eq!(d.due_at(), None);
        assert!(d.due(t + ms(9000)).is_empty());
    }

    #[test]
    fn a_combination_held_on_arrival_must_be_let_go_first() {
        let t = Instant::now();
        let mut d = Detector::default();
        let wanted = || vec![combination("a", &["pad:Guide"], 0)];
        d.watch_for(wanted(), true);
        let held = buttons(&["pad:Guide"]);
        assert!(d.held(&held, t).is_empty());
        assert!(d.held(&held, t + ms(3000)).is_empty());
        d.held(&Held::new(), t + ms(3100));
        // A settings change that leaves it as it is doesn't start it over.
        d.watch_for(wanted(), false);
        assert_eq!(d.held(&held, t + ms(3200)), went("a"));
        // Set up while it's held: that press isn't meant.
        d.watch_for(vec![combination("b", &["pad:Guide"], 0)], false);
        assert!(d.held(&held, t + ms(3300)).is_empty());
        d.held(&Held::new(), t + ms(3400));
        // Set up while nothing is: the first press counts.
        d.watch_for(vec![combination("c", &["pad:Guide"], 0)], false);
        assert_eq!(d.held(&held, t + ms(3500)), went("c"));
    }

    #[test]
    fn a_device_that_left_and_came_back_starts_over() {
        let t = Instant::now();
        let mut w = Watch::default();
        let wanted = || vec![combination("a", &["key:04"], 0)];
        let down = [0, 0, 0x04, 0, 0, 0, 0, 0];
        w.watch(1, "K", Some(&KEYBOARD), wanted(), true);
        let held = w.raw(1, &[0; 8]).unwrap();
        assert_eq!(w.held(1, &held, t), Some(("K", vec![])));
        let held = w.raw(1, &down).unwrap();
        assert_eq!(w.held(1, &held, t), Some(("K", went("a"))));
        w.retain(|_| false);
        assert_eq!(w.raw(1, &down), None);
        w.watch(1, "K", Some(&KEYBOARD), wanted(), true);
        let held = w.raw(1, &down).unwrap();
        assert_eq!(w.held(1, &held, t), Some(("K", vec![])));
        // Another device with the same number too.
        w.watch(1, "P", None, wanted(), true);
        assert_eq!(w.raw(1, &down), None, "a controller isn't read raw");
        assert_eq!(w.held(2, &Held::new(), t), None);
    }

    #[test]
    fn a_key_sent_elsewhere_is_told_both_ways_and_kept_back() {
        let t = Instant::now();
        let mut w = Watch::default();
        let sent = |keeps| {
            vec![Combination {
                follows: true,
                keeps,
                ..combination("a", &["key:04"], 0)
            }]
        };
        w.watch(1, "K", Some(&KEYBOARD), sent(true), false);
        let mut report = [0, 0, 0x04, 0x05, 0, 0, 0, 0];
        let held = w.raw(1, &report).unwrap();
        assert_eq!(w.held(1, &held, t), Some(("K", went("a"))));
        w.keep_back(1, &mut report);
        assert_eq!(report, [0, 0, 0, 0x05, 0, 0, 0, 0]);
        assert_eq!(w.on().collect::<Vec<_>>(), [("K", "a")]);
        let held = w.raw(1, &[0; 8]).unwrap();
        let up = Fired {
            id: "a".into(),
            down: false,
        };
        assert_eq!(w.held(1, &held, t), Some(("K", vec![up])));
        assert_eq!(w.on().count(), 0);
        w.watch(1, "K", Some(&KEYBOARD), sent(false), false);
        let mut report = [0, 0, 0x04, 0, 0, 0, 0, 0];
        w.keep_back(1, &mut report);
        assert_eq!(report[2], 0x04);
        // A modifier is a bit.
        let ctrl = Combination {
            keeps: true,
            ..combination("c", &["key:E1"], 0)
        };
        w.watch(1, "K", Some(&KEYBOARD), vec![ctrl], false);
        let mut report = [0b11, 0, 0x04, 0, 0, 0, 0, 0];
        w.keep_back(1, &mut report);
        assert_eq!(report, [0b01, 0, 0x04, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn the_next_computer_goes_round_and_skips_those_offline() {
        let order: Vec<String> = ["A", "B", "C"].map(str::to_owned).to_vec();
        let online = |ids: &[&str]| ids.iter().map(|i| (*i).to_owned()).collect::<BTreeSet<_>>();
        let next = |on: &[&str], from| next_computer(&order, &online(on), from);
        assert_eq!(next(&["A", "B", "C"], "A").as_deref(), Some("B"));
        assert_eq!(next(&["A", "B", "C"], "C").as_deref(), Some("A"));
        assert_eq!(next(&["A", "C"], "A").as_deref(), Some("C"));
        assert_eq!(next(&["A"], "A"), None, "no other one is on");
        assert_eq!(
            next(&["A", "B"], "Z").as_deref(),
            Some("A"),
            "not in the list"
        );
        assert_eq!(next_computer(&[], &online(&["A"]), "A"), None);
    }
}
