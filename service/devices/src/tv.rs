//! Playing on a TV box (`docs/tv-plan.md`): what the devices set to one hold
//! becomes a remote's keys, a mouse, or a game controller there.
//!
//! - [`Reader`] reads a keyboard, mouse or remote passed through as it is;
//!   [`from_pad`] takes a controller's buttons as a remote's.
//! - [`Tvs`] is every box a device here plays on. All its devices together
//!   are one remote: what any of them holds is held.
//! - [`Way`] is how a box is reached: its node, over Bluetooth
//!   (`protocol/tunnel.md` §26), or this server, over the home network.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, HashMap};
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use crate::hid_report::{page, Field, InputMap};
use crate::quick_switch::{pad_held, Button, Held, Keys};
use crate::touchpad::MouseMove;
use crate::tunnel::message::{tv_report, Message};
use crate::xbox360::{button, State};

// =============================================================================
// Constants
// =============================================================================

/// What is held is said again this often: the node lets go after a second.
const AGAIN: Duration = Duration::from_millis(300);

/// Consumer usages (HID Usage Tables 1.5 §15).
#[allow(missing_docs)] // the names are the documentation
pub mod media {
    pub const POWER: u16 = 0x30;
    pub const MENU: u16 = 0x40;
    pub const SELECT: u16 = 0x41;
    pub const CHANNEL_UP: u16 = 0x9C;
    pub const CHANNEL_DOWN: u16 = 0x9D;
    pub const FORWARD: u16 = 0xB3;
    pub const REWIND: u16 = 0xB4;
    pub const PLAY_PAUSE: u16 = 0xCD;
    pub const MUTE: u16 = 0xE2;
    pub const VOLUME_UP: u16 = 0xE9;
    pub const VOLUME_DOWN: u16 = 0xEA;
    pub const SEARCH: u16 = 0x221;
    pub const HOME: u16 = 0x223;
    pub const BACK: u16 = 0x224;
}
/// The most the node's report takes.
const LAST_MEDIA: u16 = 0x3FF;

/// Keyboard usages (§10).
const KEY_ENTER: u8 = 0x28;
const KEY_ESCAPE: u8 = 0x29;
const KEY_RIGHT: u8 = 0x4F;
const KEY_LEFT: u8 = 0x50;
const KEY_DOWN: u8 = 0x51;
const KEY_UP: u8 = 0x52;
const KEY_LEFT_CTRL: u8 = 0xE0;
const KEY_LEFT_WIN: u8 = 0xE3;
const KEY_RIGHT_WIN: u8 = 0xE7;

/// A controller's buttons as a remote's, unless its settings say otherwise.
const REMOTE: [(&str, Button); 15] = [
    ("A", Button::Media(media::SELECT)),
    ("B", Button::Media(media::BACK)),
    ("X", Button::Media(media::SEARCH)),
    ("Y", Button::Media(media::MUTE)),
    ("Guide", Button::Media(media::HOME)),
    ("Start", Button::Media(media::PLAY_PAUSE)),
    ("Back", Button::Media(media::MENU)),
    ("LB", Button::Media(media::REWIND)),
    ("RB", Button::Media(media::FORWARD)),
    ("LT", Button::Media(media::VOLUME_DOWN)),
    ("RT", Button::Media(media::VOLUME_UP)),
    ("Up", Button::Key(KEY_UP)),
    ("Down", Button::Key(KEY_DOWN)),
    ("Left", Button::Key(KEY_LEFT)),
    ("Right", Button::Key(KEY_RIGHT)),
];
/// The buttons of a phone that is a remote (docs/phone-controller.md).
pub const PHONE_REMOTE: [(&str, Button); 18] = [
    ("Up", Button::Key(KEY_UP)),
    ("Down", Button::Key(KEY_DOWN)),
    ("Left", Button::Key(KEY_LEFT)),
    ("Right", Button::Key(KEY_RIGHT)),
    ("Select", Button::Media(media::SELECT)),
    ("Back", Button::Media(media::BACK)),
    ("Home", Button::Media(media::HOME)),
    ("Menu", Button::Media(media::MENU)),
    ("Search", Button::Media(media::SEARCH)),
    ("PlayPause", Button::Media(media::PLAY_PAUSE)),
    ("Rewind", Button::Media(media::REWIND)),
    ("Forward", Button::Media(media::FORWARD)),
    ("VolumeUp", Button::Media(media::VOLUME_UP)),
    ("VolumeDown", Button::Media(media::VOLUME_DOWN)),
    ("Mute", Button::Media(media::MUTE)),
    ("Power", Button::Media(media::POWER)),
    ("ChannelUp", Button::Media(media::CHANNEL_UP)),
    ("ChannelDown", Button::Media(media::CHANNEL_DOWN)),
];
/// A trigger is a button from here on (of 255).
const TRIGGER_DOWN: u8 = 128;
/// The left stick is an arrow from here on, until it's back within the other.
const STICK_ON: u16 = 18_000;
const STICK_OFF: u16 = 11_000;

/// The box's game controller: its buttons, from bit 0 (§26).
const GAME: [(u16, u16); 11] = [
    (button::A, 1 << 0),
    (button::B, 1 << 1),
    (button::X, 1 << 3),
    (button::Y, 1 << 4),
    (button::LB, 1 << 6),
    (button::RB, 1 << 7),
    (button::BACK, 1 << 10),
    (button::START, 1 << 11),
    (button::GUIDE, 1 << 12),
    (button::LEFT_STICK, 1 << 13),
    (button::RIGHT_STICK, 1 << 14),
];
const GAME_LEFT_TRIGGER: u16 = 1 << 8;
const GAME_RIGHT_TRIGGER: u16 = 1 << 9;
/// The hat with nothing pressed.
const HAT_NONE: u8 = 8;

/// The mouse's axes (generic desktop).
const AXIS_X: u16 = 0x30;
const AXIS_Y: u16 = 0x31;
const WHEEL: u16 = 0x38;
/// Top-level collections that are a mouse.
const MICE: [(u16, u16); 2] = [(page::GENERIC_DESKTOP, 0x01), (page::GENERIC_DESKTOP, 0x02)];

// =============================================================================
// Types
// =============================================================================

/// What a device's buttons do on a box instead of their usual work; `None`:
/// nothing.
pub type KeyMap = BTreeMap<Button, Option<Button>>;

/// What one device holds.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Holding {
    /// Keys and media keys; nothing else counts.
    pub keys: Held,
    /// The mouse's buttons, the left one in bit 0.
    pub mouse: u8,
    /// A controller, where it is one.
    pub pad: Option<State>,
}

/// Reads a device passed through as it is.
#[derive(Debug, Clone, Default)]
pub struct Reader {
    map: InputMap,
    keys: Keys,
    /// Whether its numbered buttons are a mouse's.
    mouse: bool,
}

/// How a box is reached. Each connection has a number of its own.
#[derive(Debug, Clone)]
pub enum Way {
    /// Messages for the node that is its remote.
    Bluetooth(u64, mpsc::Sender<Message>),
    /// The keys held, whenever that changes, for the connection to it.
    Network(u64, mpsc::Sender<Held>),
}

/// What a box takes of a controller and of keys.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Takes {
    /// Controllers are remotes.
    #[default]
    Remote,
    /// Controllers are game controllers.
    Games,
    /// An Apple TV's Bluetooth keyboard: keys only, and its own for some of a
    /// remote's.
    AppleKeys,
}

#[derive(Default)]
struct Player {
    key: String,
    /// Which [`Playing`] it is: a device that roams is there twice for a
    /// moment, and the one before mustn't take the new one away.
    number: u64,
    holds: Holding,
    /// Which way its stick points, as a remote's arrow.
    arrow: Option<u8>,
}

#[derive(Default)]
struct Tv {
    players: Vec<Player>,
    /// How many there have been.
    numbers: u64,
    takes: Takes,
    way: Option<Way>,
    /// Each report as it last went over Bluetooth, by its id less one.
    sent: [Vec<u8>; 4],
    /// The keys as they last went over the network.
    told: Held,
}

#[derive(Default)]
struct Shared {
    tvs: Mutex<HashMap<String, Tv>>,
    /// By the device's address; most have none.
    keys: Mutex<HashMap<String, Arc<KeyMap>>>,
    held: Condvar,
}

/// Every box a device here plays on.
#[derive(Clone)]
pub struct Tvs(Arc<Shared>);

/// A device that plays on a box, until it's dropped.
pub struct Playing {
    tvs: Tvs,
    id: String,
    key: String,
    number: u64,
    keys: Arc<KeyMap>,
}

// =============================================================================
// Helpers
// =============================================================================

/// The keys a controller is as a remote. `arrow`: where its left stick
/// pointed before. `map`: its settings.
fn remote_keys(pad: &State, arrow: &mut Option<u8>, map: &KeyMap) -> Held {
    let (x, y) = (pad.left_x, pad.left_y);
    let far = x.unsigned_abs().max(y.unsigned_abs());
    let least = if arrow.is_some() { STICK_OFF } else { STICK_ON };
    *arrow = (far >= least).then_some(if x.unsigned_abs() > y.unsigned_abs() {
        if x < 0 {
            KEY_LEFT
        } else {
            KEY_RIGHT
        }
    } else if y < 0 {
        KEY_DOWN
    } else {
        KEY_UP
    });
    let pressed = pad_held(pad).into_iter();
    let does = pressed.filter_map(|button| match map.get(&button) {
        Some(to) => *to,
        None => usual(button),
    });
    does.chain(arrow.map(Button::Key)).collect()
}

/// What a controller's `button` does on a remote.
fn usual(button: Button) -> Option<Button> {
    let all = REMOTE.iter();
    let mut same = all.filter(|(name, _)| button == Button::Pad(name));
    same.next().map(|(_, to)| *to)
}

/// Whether the settings can have a button do `button` on a box.
#[must_use]
pub fn can_do(button: Button) -> bool {
    match button {
        Button::Key(_) => true,
        Button::Media(usage) => usage <= LAST_MEDIA,
        _ => false,
    }
}

/// A keyboard's Escape and Windows keys are a remote's Back and Home.
fn as_remote(button: Button) -> Option<Button> {
    match button {
        Button::Key(KEY_ESCAPE) => Some(Button::Media(media::BACK)),
        Button::Key(KEY_LEFT_WIN | KEY_RIGHT_WIN) => Some(Button::Media(media::HOME)),
        Button::Key(_) => Some(button),
        Button::Media(usage) => (usage <= LAST_MEDIA).then_some(button),
        _ => None,
    }
}

/// The same keys as an Apple TV takes them from a keyboard, which has no keys
/// of its own for moving about and choosing.
fn for_apple(keys: &Held) -> Held {
    let each = keys.iter().map(|key| match key {
        Button::Media(media::SELECT) => Button::Key(KEY_ENTER),
        Button::Media(media::BACK | media::MENU | 0x46) => Button::Key(KEY_ESCAPE),
        Button::Media(0x42) => Button::Key(KEY_UP),
        Button::Media(0x43) => Button::Key(KEY_DOWN),
        Button::Media(0x44) => Button::Key(KEY_LEFT),
        Button::Media(0x45) => Button::Key(KEY_RIGHT),
        _ => *key,
    });
    each.collect()
}

fn keyboard_report(keys: &Held) -> Vec<u8> {
    let mut report = vec![0; 8];
    let mut at = 2;
    for key in keys {
        match key {
            Button::Key(key) if *key >= KEY_LEFT_CTRL => report[0] |= 1 << (key - KEY_LEFT_CTRL),
            Button::Key(key) if at < report.len() => {
                report[at] = *key;
                at += 1;
            }
            _ => {}
        }
    }
    report
}

fn media_report(keys: &Held) -> Vec<u8> {
    let usages = keys.iter().filter_map(|key| match key {
        Button::Media(usage) => Some(*usage),
        _ => None,
    });
    let two = usages.chain([0, 0]).take(2);
    two.flat_map(u16::to_le_bytes).collect()
}

fn hat(buttons: u16) -> u8 {
    let down = |bit: u16| buttons & bit != 0;
    let x = i8::from(down(button::DPAD_RIGHT)) - i8::from(down(button::DPAD_LEFT));
    let y = i8::from(down(button::DPAD_DOWN)) - i8::from(down(button::DPAD_UP));
    match (x, y) {
        (0, -1) => 0,
        (1, -1) => 1,
        (1, 0) => 2,
        (1, 1) => 3,
        (0, 1) => 4,
        (-1, 1) => 5,
        (-1, 0) => 6,
        (-1, -1) => 7,
        _ => HAT_NONE,
    }
}

fn pad_report(pad: &State) -> Vec<u8> {
    let held = GAME.iter().filter(|(bit, _)| pad.buttons & bit != 0);
    let mut buttons = held.fold(0, |all, (_, to)| all | to);
    if pad.left_trigger >= TRIGGER_DOWN {
        buttons |= GAME_LEFT_TRIGGER;
    }
    if pad.right_trigger >= TRIGGER_DOWN {
        buttons |= GAME_RIGHT_TRIGGER;
    }
    let mut report = buttons.to_le_bytes().to_vec();
    report.push(hat(pad.buttons));
    // Ours go up, a report's go down.
    let down = |axis: i16| axis.saturating_neg();
    for axis in [pad.left_x, down(pad.left_y), pad.right_x, down(pad.right_y)] {
        report.extend((u16::from_le_bytes(axis.to_le_bytes()) ^ 0x8000).to_le_bytes());
    }
    report.extend([pad.left_trigger, pad.right_trigger]);
    report
}

fn mouse_report(buttons: u8, moved: MouseMove) -> Vec<u8> {
    let mut report = vec![buttons];
    report.extend(moved.x.to_le_bytes());
    report.extend(moved.y.to_le_bytes());
    report.extend(moved.wheel.to_le_bytes());
    report
}

/// Each report with nothing held, by its id less one.
fn at_rest() -> [Vec<u8>; 4] {
    [
        keyboard_report(&Held::new()),
        media_report(&Held::new()),
        mouse_report(0, MouseMove::default()),
        pad_report(&State::default()),
    ]
}

impl Tv {
    /// What all its devices hold together. One game controller is all the
    /// node is: the one used last.
    fn held(&self) -> Holding {
        let mut all = Holding::default();
        for player in &self.players {
            all.keys.extend(player.holds.keys.iter().copied());
            all.mouse |= player.holds.mouse;
            all.pad = player.holds.pad.or(all.pad);
        }
        all
    }

    /// Tells the box what is held now; with `again`, what it knows too.
    fn tell(&mut self, moved: MouseMove, again: bool) {
        let all = self.held();
        match &self.way {
            None => {}
            Some(Way::Network(_, to)) => {
                if all.keys != self.told {
                    let _ = to.send(all.keys.clone());
                    self.told = all.keys;
                }
            }
            Some(Way::Bluetooth(_, to)) => {
                let mut all = all;
                let mut moved = moved;
                if self.takes == Takes::AppleKeys {
                    all = Holding {
                        keys: for_apple(&all.keys),
                        ..Holding::default()
                    };
                    moved = MouseMove::default(); // it has no pointer
                }
                let now = [
                    keyboard_report(&all.keys),
                    media_report(&all.keys),
                    mouse_report(all.mouse, MouseMove::default()),
                    pad_report(&all.pad.unwrap_or_default()),
                ];
                let rest = at_rest();
                let has_moved = (moved.x, moved.y, moved.wheel) != (0, 0, 0);
                let ids = tv_report::KEYBOARD..=tv_report::PAD;
                for (at, (id, report)) in ids.zip(now).enumerate() {
                    let goes = report != self.sent[at] || (again && report != rest[at]);
                    self.sent[at].clone_from(&report);
                    let data = if id == tv_report::MOUSE && has_moved {
                        mouse_report(all.mouse, moved)
                    } else if goes {
                        report
                    } else {
                        continue;
                    };
                    let _ = to.send(Message::TvInput { report: id, data });
                }
            }
        }
    }

    /// Lets go of everything the way it's reached now.
    fn let_go(&mut self) {
        let players = std::mem::take(&mut self.players);
        self.tell(MouseMove::default(), false);
        self.players = players;
    }

    fn holds_anything(&self) -> bool {
        matches!(self.way, Some(Way::Bluetooth(..))) && self.sent != at_rest()
    }
}

// =============================================================================
// Public API
// =============================================================================

/// A controller that holds `pad`.
#[must_use]
pub fn from_pad(pad: State, mouse: u8) -> Holding {
    Holding {
        keys: Held::new(),
        mouse,
        pad: Some(pad),
    }
}

impl Reader {
    /// For a device with this report descriptor.
    #[must_use]
    pub fn new(descriptor: &[u8]) -> Self {
        let map = InputMap::parse(descriptor).unwrap_or_default();
        Self {
            mouse: map.applications.iter().any(|a| MICE.contains(a)),
            keys: Keys::new(descriptor),
            map,
        }
    }

    /// What it holds after `report`, and how far its mouse went. `map`: its
    /// settings.
    pub fn input(&mut self, report: &[u8], map: &KeyMap) -> (Holding, MouseMove) {
        let held = self.keys.input(report);
        let mut holding = Holding::default();
        for button in held {
            if let Some(to) = map.get(&button) {
                holding.keys.extend(*to);
                continue;
            }
            match button {
                Button::Numbered(n @ 1..=5) if self.mouse => holding.mouse |= 1 << (n - 1),
                _ => holding.keys.extend(as_remote(button)),
            }
        }
        (holding, self.moved(report))
    }

    fn moved(&self, report: &[u8]) -> MouseMove {
        let ids = self.map.uses_report_ids;
        let id = report.first().copied().filter(|_| ids).unwrap_or(0);
        let of_mouse = |f: &&Field| {
            let application = self.map.applications.get(usize::from(f.application));
            f.report_id == id
                && f.usage_page == page::GENERIC_DESKTOP
                && application.is_some_and(|a| MICE.contains(a))
        };
        let mut moved = MouseMove::default();
        for field in self.map.fields.iter().filter(of_mouse) {
            let value = field.read(report, ids).unwrap_or(0);
            let far = i16::try_from(value.clamp(-32_767, 32_767)).unwrap_or(0);
            match field.usage {
                AXIS_X => moved.x = far,
                AXIS_Y => moved.y = far,
                WHEEL => moved.wheel = i8::try_from(far.clamp(-127, 127)).unwrap_or(0),
                _ => {}
            }
        }
        moved
    }
}

impl Default for Tvs {
    fn default() -> Self {
        let shared = Arc::new(Shared::default());
        let weak = Arc::downgrade(&shared);
        // Says what is held again and again; asleep while nothing is.
        let again = move || {
            while let Some(shared) = weak.upgrade() {
                let mut tvs = lock(&shared);
                if tvs.values().any(Tv::holds_anything) {
                    for tv in tvs.values_mut() {
                        tv.tell(MouseMove::default(), true);
                    }
                    drop(tvs);
                    drop(shared);
                    thread::sleep(AGAIN);
                } else {
                    // Not for ever: the program may be ending.
                    let wait = shared.held.wait_timeout(tvs, Duration::from_secs(5));
                    drop(wait);
                }
            }
        };
        if let Err(e) = thread::Builder::new().name("tvs".into()).spawn(again) {
            log::error!("TV boxes: no thread to hold keys with: {e}");
        }
        Self(shared)
    }
}

fn lock(shared: &Shared) -> MutexGuard<'_, HashMap<String, Tv>> {
    shared.tvs.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Tvs {
    /// The device `key` plays on box `id` from now on.
    #[must_use]
    pub fn play(&self, id: &str, key: &str) -> Playing {
        let mut tvs = lock(&self.0);
        let tv = tvs.entry(id.to_owned()).or_default();
        tv.players.retain(|p| p.key != key);
        tv.numbers += 1;
        let number = tv.numbers;
        tv.players.push(Player {
            key: key.to_owned(),
            number,
            ..Player::default()
        });
        Playing {
            tvs: self.clone(),
            id: id.to_owned(),
            key: key.to_owned(),
            number,
            keys: Arc::default(),
        }
    }

    /// What the settings have the buttons of each device do, by its address.
    pub fn set_keys(&self, all: HashMap<String, Arc<KeyMap>>) {
        *self.0.keys.lock().unwrap_or_else(PoisonError::into_inner) = all;
    }

    /// The same of the device at `address`.
    #[must_use]
    pub fn keys_of(&self, address: &str) -> Arc<KeyMap> {
        let all = self.0.keys.lock().unwrap_or_else(PoisonError::into_inner);
        all.get(address).cloned().unwrap_or_default()
    }

    /// Box `id` is reached this `way` now (`None`: not at all), and `takes`
    /// that of what is pressed. Another way than before
    /// takes over what is held.
    pub fn reach(&self, id: &str, way: Option<Way>, takes: Takes) {
        let mut tvs = lock(&self.0);
        let tv = tvs.entry(id.to_owned()).or_default();
        let same = match (&tv.way, &way) {
            (None, None) => true,
            (Some(Way::Bluetooth(a, _)), Some(Way::Bluetooth(b, _)))
            | (Some(Way::Network(a, _)), Some(Way::Network(b, _))) => a == b,
            _ => false,
        };
        if same && tv.takes == takes {
            return;
        }
        tv.let_go();
        if !same {
            tv.sent = at_rest();
            tv.told = Held::new();
        }
        tv.way = way;
        tv.takes = takes;
        // Held for what it was before, not for this.
        for player in &mut tv.players {
            player.holds = Holding::default();
        }
    }

    /// Only the boxes `still` says to are kept.
    pub fn retain(&self, still: impl Fn(&str) -> bool) {
        lock(&self.0).retain(|id, tv| {
            let keep = still(id);
            if !keep {
                tv.let_go();
            }
            keep
        });
    }
}

impl Playing {
    /// Whether this is `key` on box `id`.
    #[must_use]
    pub fn is(&self, id: &str, key: &str) -> bool {
        self.id == id && self.key == key
    }

    /// What its buttons do from its next report on, if it's a controller that
    /// is a remote.
    pub fn set_keys(&mut self, keys: Arc<KeyMap>) {
        self.keys = keys;
    }

    /// The device holds this now, and its mouse went on by `moved`.
    pub fn hold(&self, holding: Holding, moved: MouseMove) {
        let mut tvs = lock(&self.tvs.0);
        let Some(tv) = tvs.get_mut(&self.id) else {
            return;
        };
        let Some(at) = tv.players.iter().position(|p| p.number == self.number) else {
            return;
        };
        let player = &mut tv.players[at];
        let mut holds = holding;
        if let Some(pad) = holds.pad.filter(|_| tv.takes != Takes::Games) {
            holds
                .keys
                .extend(remote_keys(&pad, &mut player.arrow, &self.keys));
            holds.pad = None;
        }
        let used = holds.pad.is_some() && holds.pad != player.holds.pad;
        player.holds = holds;
        if used {
            let last = tv.players.remove(at);
            tv.players.push(last);
        }
        tv.tell(moved, false);
        if tv.holds_anything() {
            self.tvs.0.held.notify_one();
        }
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        if let Some(tv) = lock(&self.tvs.0).get_mut(&self.id) {
            tv.players.retain(|p| p.number != self.number);
            tv.tell(MouseMove::default(), false);
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const ID: &str = "0123abcd";
    /// A mouse with three buttons, X, Y and a wheel.
    const MOUSE: [u8; 52] = [
        0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x09, 0x01, 0xA1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29,
        0x03, 0x15, 0x00, 0x25, 0x01, 0x95, 0x03, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x05,
        0x81, 0x01, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7F, 0x75,
        0x08, 0x95, 0x03, 0x81, 0x06, 0xC0, 0xC0,
    ];

    fn pad(buttons: u16) -> Holding {
        let state = State {
            buttons,
            ..State::default()
        };
        from_pad(state, 0)
    }

    /// The reports that went, each as (id, bytes).
    fn went(from: &mpsc::Receiver<Message>) -> Vec<(u8, Vec<u8>)> {
        let all = from.try_iter().map(|message| match message {
            Message::TvInput { report, data } => (report, data),
            other => panic!("{other:?}"),
        });
        all.collect()
    }

    /// A box that is told only what changes: nothing says again what is held,
    /// which could come between two looks at what went.
    fn bluetooth(game: bool) -> (Tvs, mpsc::Receiver<Message>) {
        reached(Tvs(Arc::default()), game)
    }

    fn reached(tvs: Tvs, game: bool) -> (Tvs, mpsc::Receiver<Message>) {
        let (tx, rx) = mpsc::channel();
        let takes = if game { Takes::Games } else { Takes::Remote };
        tvs.reach(ID, Some(Way::Bluetooth(1, tx)), takes);
        (tvs, rx)
    }

    #[test]
    fn an_apple_tv_gets_a_keyboards_keys_and_no_mouse() {
        let tvs = Tvs(Arc::default());
        let (tx, node) = mpsc::channel();
        tvs.reach(ID, Some(Way::Bluetooth(1, tx)), Takes::AppleKeys);
        let player = tvs.play(ID, "a");
        player.hold(pad(button::A), MouseMove::default());
        assert_eq!(went(&node), [(1, vec![0, 0, KEY_ENTER, 0, 0, 0, 0, 0])]);
        player.hold(pad(button::B), MouseMove::default());
        assert_eq!(went(&node), [(1, vec![0, 0, KEY_ESCAPE, 0, 0, 0, 0, 0])]);
        player.hold(pad(button::GUIDE), MouseMove::default());
        let home = (2, vec![0x23, 2, 0, 0]);
        assert_eq!(went(&node), [(1, vec![0; 8]), home]);
        let mouse = Holding {
            mouse: 1,
            ..Holding::default()
        };
        let far = MouseMove {
            x: 9,
            ..MouseMove::default()
        };
        player.hold(mouse, far);
        assert_eq!(went(&node), [(2, vec![0; 4])]);
    }

    #[test]
    fn a_controller_is_a_remote() {
        let (tvs, node) = bluetooth(false);
        let player = tvs.play(ID, "a");
        player.hold(pad(button::A | button::DPAD_UP), MouseMove::default());
        let up = vec![0, 0, KEY_UP, 0, 0, 0, 0, 0];
        assert_eq!(went(&node), [(1, up), (2, vec![0x41, 0, 0, 0])]);
        player.hold(pad(button::A | button::DPAD_UP), MouseMove::default());
        assert_eq!(went(&node), [], "nothing new");
        drop(player);
        assert_eq!(went(&node), [(1, vec![0; 8]), (2, vec![0; 4])]);
    }

    #[test]
    fn buttons_do_what_the_settings_say() {
        let (tvs, node) = bluetooth(false);
        let channel_up = Button::Media(0x9C);
        let map = KeyMap::from([
            (Button::Pad("LB"), Some(channel_up)),
            (Button::Pad("RS"), Some(Button::Key(KEY_UP))),
            (Button::Pad("Y"), None),
        ]);
        tvs.set_keys(HashMap::from([("a".to_owned(), Arc::new(map))]));
        let mut player = tvs.play(ID, "a");
        player.set_keys(tvs.keys_of("a"));
        let held = button::LB | button::Y | button::RIGHT_STICK;
        player.hold(pad(held), MouseMove::default());
        let up = vec![0, 0, KEY_UP, 0, 0, 0, 0, 0];
        assert_eq!(went(&node), [(1, up), (2, vec![0x9C, 0, 0, 0])]);
        assert!(tvs.keys_of("b").is_empty());

        // A button a remote wouldn't have, and a mouse's wheel button.
        let mut reader = Reader::new(&MOUSE);
        let map = KeyMap::from([(Button::Numbered(3), Some(Button::Media(media::HOME)))]);
        let (held, _) = reader.input(&[0b101, 0, 0, 0], &map);
        assert_eq!((held.mouse, held.keys.len()), (1, 1));
    }

    #[test]
    fn the_stick_is_an_arrow_until_it_is_well_back() {
        let mut arrow = None;
        let mut at = |left_x, left_y| {
            let state = State {
                left_x,
                left_y,
                ..State::default()
            };
            remote_keys(&state, &mut arrow, &KeyMap::new())
                .into_iter()
                .next()
        };
        assert_eq!(at(15_000, 0), None);
        assert_eq!(at(20_000, -19_000), Some(Button::Key(KEY_RIGHT)));
        assert_eq!(at(15_000, 0), Some(Button::Key(KEY_RIGHT)));
        assert_eq!(at(0, i16::MIN), Some(Button::Key(KEY_DOWN)));
        assert_eq!(at(0, 5_000), None);
    }

    #[test]
    fn a_controller_is_a_game_controller_if_that_is_chosen() {
        let (tvs, node) = bluetooth(true);
        let player = tvs.play(ID, "a");
        let state = State {
            buttons: button::X | button::DPAD_DOWN | button::DPAD_LEFT,
            right_trigger: 200,
            left_y: i16::MAX,
            ..State::default()
        };
        player.hold(from_pad(state, 0), MouseMove::default());
        let report = vec![0x08, 0x02, 5, 0, 0x80, 1, 0, 0, 0x80, 0, 0x80, 0, 200];
        assert_eq!(went(&node), [(4, report)]);
    }

    #[test]
    fn a_mouse_moves_and_clicks() {
        let (tvs, node) = bluetooth(false);
        let mut reader = Reader::new(&MOUSE);
        let player = tvs.play(ID, "m");
        let (holds, moved) = reader.input(&[0b001, 5, 0xFE, 0xFF], &KeyMap::new());
        player.hold(holds, moved);
        assert_eq!(went(&node), [(3, vec![1, 5, 0, 0xFE, 0xFF, 0xFF])]);
        let (holds, moved) = reader.input(&[0, 0, 0, 0], &KeyMap::new());
        player.hold(holds, moved);
        assert_eq!(went(&node), [(3, vec![0; 6])]);
    }

    #[test]
    fn a_keyboards_escape_and_windows_keys_are_back_and_home() {
        let keys = [
            Button::Key(KEY_ESCAPE),
            Button::Key(KEY_LEFT_WIN),
            Button::Key(0xE1),
            Button::Key(4),
            Button::Media(0xFFF),
            Button::Numbered(1),
        ];
        let held: Held = keys.into_iter().filter_map(as_remote).collect();
        assert_eq!(keyboard_report(&held), [0b10, 0, 4, 0, 0, 0, 0, 0]);
        assert_eq!(media_report(&held), [0x23, 2, 0x24, 2]);
    }

    #[test]
    fn what_is_held_goes_again_until_it_is_let_go() {
        let (tvs, node) = reached(Tvs::default(), false);
        let player = tvs.play(ID, "a");
        player.hold(pad(button::B), MouseMove::default());
        assert!(!went(&node).is_empty());
        let wait = Duration::from_secs(5);
        for _ in 0..2 {
            let Ok(Message::TvInput { report: 2, .. }) = node.recv_timeout(wait) else {
                panic!("not said again");
            };
        }
        drop(player);
        assert_eq!(went(&node).pop(), Some((2, vec![0; 4])));
    }

    #[test]
    fn devices_share_the_box_and_another_way_starts_clean() {
        let (tvs, node) = bluetooth(false);
        let (one, two) = (tvs.play(ID, "a"), tvs.play(ID, "b"));
        one.hold(pad(button::A), MouseMove::default());
        two.hold(pad(button::A | button::B), MouseMove::default());
        drop(one);
        assert_eq!(went(&node).pop(), Some((2, vec![0x41, 0, 0x24, 2])));
        let (tx, network) = mpsc::channel();
        tvs.reach(ID, Some(Way::Network(2, tx)), Takes::Remote);
        assert_eq!(went(&node).pop(), Some((2, vec![0; 4])), "let go there");
        two.hold(pad(button::B), MouseMove::default());
        assert_eq!(
            network.try_recv(),
            Ok(Held::from([Button::Media(media::BACK)]))
        );
        tvs.retain(|_| false);
        assert_eq!(network.try_recv(), Ok(Held::new()));
    }

    #[test]
    fn a_device_that_roamed_keeps_playing_when_its_old_link_ends() {
        let (tvs, node) = bluetooth(false);
        let old = tvs.play(ID, "a");
        let new = tvs.play(ID, "a");
        drop(old);
        new.hold(pad(button::A), MouseMove::default());
        assert!(!went(&node).is_empty());
    }
}
