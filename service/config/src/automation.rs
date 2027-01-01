//! Automations (docs/automations.md): **when** something happens, **only if**
//! conditions hold, **do** one or more things. This is what they are and what
//! they decide, from a [`World`] built each second; `crate::web::automations`
//! builds it, asks first, and does what was decided.
//!
//! - [`Tracker`] turns two looks at the world into [`Event`]s.
//! - [`Automation::fires`] says whether an event sets one off, and
//!   [`Automation::unmet`] which condition doesn't hold.
//! - [`Automation::plan`] turns its actions into [`Do`]s: nothing that is so
//!   already, and nothing for a device moved by hand.
//!
//! Every part names what it is about the same way: devices by address, by
//! [`Rule`], by room (`room:<id>`), or `it`, the device that set it off; a PC
//! by id, as a room's PC (`room:<id>`), or `here`, the PC where it happened;
//! `room:here` is the room where it happened.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::quick_switch::{Button, Held};
use crate::settings::Config;
use crate::traits::{Rule, Traits};

// =============================================================================
// Constants
// =============================================================================

/// A device gone this long went to sleep: shorter, and it changed nodes.
const ASLEEP_AFTER: Duration = Duration::from_secs(10);
/// A PC gone this long is off: shorter, and its link was cut.
const OFF_AFTER: Duration = Duration::from_secs(30);
/// Minutes caught up with after a pause, for set times.
const CATCH_UP: u16 = 5;
/// A clock set back by up to this many minutes doesn't bring set times again.
const SET_BACK: u16 = 60;
/// The most parts of each sort in one automation.
const MAX_PARTS: usize = 8;
/// The most devices or rules one part names.
const MAX_SELECTORS: usize = 16;
/// The longest a pop-up waits, s.
const MAX_WAIT_S: u16 = 600;
/// Linux keeps this much of a program's name.
const SHORT_NAME: usize = 15;

/// The room or PC where it happened.
pub const HERE: &str = "here";
/// The device that set it off.
pub const IT: &str = "it";
const ROOM: &str = "room:";

/// What can set one off.
const WHEN: &[&str] = &[
    "program_starts",
    "program_ends",
    "full_screen",
    "device_connects",
    "device_sleeps",
    "device_changes_room",
    "room_first",
    "room_empty",
    "pc_on",
    "pc_off",
    "buttons",
    "battery_low",
    "time",
];
const ONLY_IF: &[&str] = &[
    "room_has_devices",
    "pc_on",
    "program_runs",
    "device_in_room",
    "device_plays_on",
    "time_between",
    "weekday",
];
const DO: &[&str] = &[
    "play_on",
    "send_back",
    "player",
    "buttons",
    "plays",
    "wake",
    "bluetooth",
    "notify",
];
/// Those that are over at some time, so what was done can be put back.
pub const LASTING: &[&str] = &["program_starts", "full_screen", "room_first"];

// =============================================================================
// Types: what the settings keep
// =============================================================================

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference
fn is_false(value: &bool) -> bool {
    !*value
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference
fn is_zero(value: &u16) -> bool {
    *value == 0
}

/// One trigger, condition or action. Which fields count depends on `kind`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Part {
    /// One of [`WHEN`], [`ONLY_IF`] or [`DO`].
    pub kind: String,
    /// The condition the other way round.
    #[serde(skip_serializing_if = "is_false")]
    pub not: bool,
    /// The devices it is about; empty: any.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
    /// The PC it is about; empty: any.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pc: String,
    /// The room it is about, by id, or `here`; empty: any.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub room: String,
    /// The program's file name; empty: any.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub program: String,
    /// The node it is about, by serial.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub node: String,
    /// The buttons held together, as quick switches keep them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub buttons: Vec<String>,
    /// How long, ms.
    #[serde(skip_serializing_if = "is_zero")]
    pub hold_ms: u16,
    /// A time `21:30`, times `18:00-23:00`, weekdays `1,2,3` (Monday 1), a
    /// percentage, a player number, a button profile's id, `on` or `off`, or
    /// what a notification says.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub value: String,
}

/// What happens when nobody answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeOut {
    /// Nothing.
    #[default]
    Nothing,
    /// What was asked about.
    Do,
}

/// One automation, keyed by its id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Automation {
    /// The owner's name for it.
    pub name: String,
    /// Off: it's kept, and does nothing.
    pub on: bool,
    /// Asks before it does anything.
    pub ask: bool,
    /// How long it waits for the answer, s.
    pub wait_s: u16,
    /// What it does without one.
    pub on_time_out: TimeOut,
    /// Puts back what it changed when what set it off is over.
    pub undo: bool,
    /// Any of these sets it off.
    pub when: Vec<Part>,
    /// All of these have to hold.
    pub only_if: Vec<Part>,
    /// Done in this order.
    #[serde(rename = "do")]
    pub actions: Vec<Part>,
}

/// Where a device was set to play before an automation moved it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PlayedBefore {
    /// Its setting then: a PC's id, or `default`.
    pub computer: String,
    /// The automation that moved it.
    pub by: String,
    /// The PC it moved it to, by id: a device set to play elsewhere since was
    /// moved by hand.
    pub to: String,
}

/// Something an automation changed, to put back when it's over.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Back {
    /// `plays`, `bluetooth`, `buttons` or `player`, as in [`DO`].
    pub what: String,
    /// The PC, node or device.
    pub about: String,
    /// For `player`: the PC it's for; empty: every one.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pc: String,
    /// What it was.
    pub was: String,
    /// What the automation made it: anything else now was chosen since, and
    /// stays.
    pub set: String,
}

/// An automation that puts back what it did: what set it off, until that is
/// over. Kept in the settings, so another server or a restart knows.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Active {
    /// The automation's name.
    pub name: String,
    /// What set it off, one of [`LASTING`].
    pub kind: String,
    /// The PC where, by id.
    pub pc: String,
    /// The room, by id.
    pub room: String,
    /// The program.
    pub program: String,
    /// What to put back. Devices it moved are in [`PlayedBefore`].
    pub back: Vec<Back>,
}

// =============================================================================
// Types: the world
// =============================================================================

/// A device now.
#[derive(Debug, Clone)]
pub struct Device {
    /// The name the window shows.
    pub name: String,
    /// Whether it is connected.
    pub connected: bool,
    /// The room it's in, connected or by its home room.
    pub room: Option<String>,
    /// The node it's connected through, by serial.
    pub node: Option<String>,
    /// The PC it plays on, while connected.
    pub plays: Option<String>,
    /// The PC it is set to play on, by id, or `default`.
    pub set_to: String,
    /// Its battery, percent.
    pub battery: Option<u8>,
    /// The other half of its Joy-Con pair.
    pub mate: Option<String>,
    /// What it is.
    pub traits: Traits,
    /// Its player number, as set (`auto`, `1`…).
    pub player: String,
    /// The button profile an automation gave it.
    pub buttons_now: String,
}

/// The programs that matter on a PC, in small letters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Programs {
    /// Those running.
    pub running: BTreeSet<String>,
    /// Those in full screen.
    pub full_screen: BTreeSet<String>,
    /// Those looked for; `None` from a tray that doesn't say.
    pub looked_for: Option<BTreeSet<String>>,
    /// Whether full screen was looked for; `None` the same.
    pub looked_full: Option<bool>,
}

/// A PC of the cluster now.
#[derive(Debug, Clone, Default)]
pub struct Pc {
    /// Its name.
    pub name: String,
    /// Whether it is on.
    pub on: bool,
    /// Whether devices may play there.
    pub plays: bool,
    /// The room, by id.
    pub room: Option<String>,
    /// `None`: its tray says nothing.
    pub programs: Option<Programs>,
}

/// A room now.
#[derive(Debug, Clone, Default)]
pub struct Room {
    /// Its name.
    pub name: String,
    /// The PC, by id: of the room around it, if it has none.
    pub pc: Option<String>,
    /// The room it is in, by id.
    pub inside: Option<String>,
}

/// Everything automations go by, at one moment.
#[derive(Debug, Clone, Default)]
pub struct World {
    /// The devices, by address.
    pub devices: BTreeMap<String, Device>,
    /// The PCs, by id.
    pub pcs: BTreeMap<String, Pc>,
    /// The rooms, by id.
    pub rooms: BTreeMap<String, Room>,
    /// Nodes by serial: the name, and whether their Bluetooth is on.
    pub nodes: BTreeMap<String, (String, bool)>,
    /// Button profiles, by id.
    pub profiles: BTreeMap<String, String>,
    /// Minutes since midnight here, and the weekday (Monday 1).
    pub time: Option<(u16, u8)>,
    /// Devices automations moved, and from where.
    pub before: BTreeMap<String, PlayedBefore>,
    /// The automations that have something to put back, by id.
    pub active: BTreeMap<String, Active>,
    /// Devices that left a PC when it was set to play none, by its id.
    pub away: BTreeMap<String, BTreeSet<String>>,
    /// Devices moved by hand since they connected.
    pub by_hand: BTreeSet<String>,
}

/// Something that happened, and where.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Event {
    /// One of [`WHEN`].
    pub kind: &'static str,
    /// The device, by address.
    pub device: Option<String>,
    /// The PC, by id.
    pub pc: Option<String>,
    /// The room, by id.
    pub room: Option<String>,
    /// For `device_changes_room`: the room it came from.
    pub left: Option<String>,
    /// For `room_first` and `room_empty`: the devices are in rooms in it, so
    /// "any room" means one of those.
    pub outer: bool,
    /// The program.
    pub program: Option<String>,
    /// The minute, for `time`; the battery, for `battery_low`.
    pub at: Option<u16>,
    /// The battery before.
    pub from: Option<u16>,
    /// For `buttons`: the automation whose buttons were pressed.
    pub pressed: Option<String>,
}

/// One thing to do, about certain devices and PCs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Do {
    /// Devices play on a PC.
    Play {
        /// The devices, by address.
        devices: Vec<String>,
        /// The PC, by id.
        pc: String,
    },
    /// Devices play where they did before.
    SendBack {
        /// The devices, by address.
        devices: Vec<String>,
    },
    /// A device gets a player number.
    Player {
        /// The device, by address.
        device: String,
        /// The number, or `auto`.
        number: String,
    },
    /// Devices get a button profile.
    Buttons {
        /// The devices, by address.
        devices: Vec<String>,
        /// The profile's id, `none`, or empty for its usual one.
        profile: String,
    },
    /// Devices get back the player numbers they had.
    Numbers {
        /// What was changed.
        back: Vec<Back>,
    },
    /// A PC plays devices, or none.
    Plays {
        /// The PC, by id.
        pc: String,
        /// Whether it is on.
        on: bool,
    },
    /// A PC is woken.
    Wake {
        /// The PC, by id.
        pc: String,
    },
    /// A node's Bluetooth goes on or off.
    Bluetooth {
        /// The node, by serial.
        node: String,
        /// Whether it is on.
        on: bool,
    },
    /// A notification.
    Notify {
        /// The PC, by id; `None`: every one.
        pc: Option<String>,
        /// What it says.
        text: String,
    },
}

// =============================================================================
// Types: the tracker
// =============================================================================

#[derive(Debug, Default)]
struct SeenDevice {
    present: bool,
    gone: Option<Instant>,
    room: Option<String>,
    battery: Option<u8>,
}

#[derive(Debug, Default)]
struct SeenPc {
    on: bool,
    gone: Option<Instant>,
    programs: Option<Programs>,
    /// When its tray last said so.
    heard: Option<Instant>,
}

/// What was so at the last look.
#[derive(Debug, Default)]
pub struct Tracker {
    begun: bool,
    devices: BTreeMap<String, SeenDevice>,
    pcs: BTreeMap<String, SeenPc>,
    occupied: BTreeSet<String>,
    /// Those of them that hold a device themselves, not only in a room in them.
    direct: BTreeSet<String>,
    minute: Option<u16>,
}

// =============================================================================
// Helpers
// =============================================================================

/// Whether `asked`, a program's file name, is `running`: without `.exe`, and
/// on Linux perhaps cut short.
#[must_use]
pub fn same_program(asked: &str, running: &str) -> bool {
    let bare = |name: &str| {
        let name = name.trim().to_lowercase();
        name.strip_suffix(".exe")
            .map_or(name.clone(), str::to_owned)
    };
    let (asked, running) = (asked.trim().to_lowercase(), running.trim().to_lowercase());
    bare(&asked) == bare(&running)
        || (running.len() == SHORT_NAME && asked.len() > SHORT_NAME && asked.starts_with(&running))
}

fn on_off(on: bool) -> &'static str {
    if on {
        "on"
    } else {
        "off"
    }
}

/// Whether `program` is among `all`, whichever way it's named.
fn among(all: &BTreeSet<String>, program: &str) -> bool {
    all.iter()
        .any(|p| same_program(p, program) || same_program(program, p))
}

fn any_program<'a>(wanted: &str, mut all: impl Iterator<Item = &'a String>) -> bool {
    all.any(|p| wanted.is_empty() || same_program(wanted, p))
}

/// `21:30` as minutes.
fn minutes(text: &str) -> Option<u16> {
    let (h, m) = text.trim().split_once(':')?;
    let (h, m): (u16, u16) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

fn span(text: &str) -> Option<(u16, u16)> {
    let (from, to) = text.split_once('-')?;
    Some((minutes(from)?, minutes(to)?))
}

fn weekdays(text: &str) -> Option<BTreeSet<u8>> {
    text.split(',')
        .map(|d| d.trim().parse().ok().filter(|d| (1..=7).contains(d)))
        .collect()
}

/// "A", "A and B" or "A, B and C".
fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// A program's name for people.
#[must_use]
pub fn program_name(file: &str) -> String {
    let bare = file.strip_suffix(".exe").unwrap_or(file);
    let mut letters = bare.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

impl Programs {
    /// Whether it would have said that `program` runs.
    fn looked_for(&self, program: &str) -> bool {
        self.looked_for.as_ref().is_none_or(|l| among(l, program))
    }

    /// What started, ended or went full screen between `before` and this. A
    /// program that's only looked for from now on, or no longer, did neither.
    fn news(&self, before: &Self) -> Vec<(&'static str, String)> {
        let more = |now: &BTreeSet<String>, then: &BTreeSet<String>| -> Vec<String> {
            now.iter().filter(|p| !among(then, p)).cloned().collect()
        };
        let mut started = more(&self.running, &before.running);
        started.retain(|p| before.looked_for(p));
        let mut ended = more(&before.running, &self.running);
        ended.retain(|p| self.looked_for(p));
        let mut full = more(&self.full_screen, &before.full_screen);
        full.retain(|_| before.looked_full != Some(false));
        let all = [
            ("program_starts", started),
            ("program_ends", ended),
            ("full_screen", full),
        ];
        all.into_iter()
            .flat_map(|(kind, programs)| programs.into_iter().map(move |p| (kind, p)))
            .collect()
    }
}

impl World {
    /// Whether the device at `address` is still where an automation set it to
    /// play (`before`), or where that PC left it when it was set to play no
    /// devices. Else it was moved by hand since.
    #[must_use]
    pub fn still_moved(&self, address: &str, before: &PlayedBefore) -> bool {
        let Some(device) = self.devices.get(address) else {
            return true; // it can't be told
        };
        let left = || {
            let away = self.away.get(&before.to);
            away.is_some_and(|d| d.contains(address))
                || self.pcs.get(&before.to).is_none_or(|p| !p.plays)
        };
        device.set_to == before.to || (device.set_to == crate::computer_id::DEFAULT && left())
    }

    fn device_name(&self, address: &str) -> String {
        self.devices
            .get(address)
            .map_or_else(|| address.to_owned(), |d| d.name.clone())
    }

    /// The names of `devices`, a Joy-Con pair once.
    fn device_names(&self, devices: &[String]) -> String {
        let mut names: Vec<String> = Vec::new();
        for address in devices {
            let mate = self.devices.get(address).and_then(|d| d.mate.as_ref());
            if mate.is_some_and(|m| m < address && devices.contains(m)) {
                continue;
            }
            names.push(self.device_name(address));
        }
        listed(&names)
    }

    fn pc_name(&self, id: &str) -> String {
        self.pcs
            .get(id)
            .map_or_else(|| "a PC that is gone".to_owned(), |p| p.name.clone())
    }

    fn room_name(&self, id: &str) -> String {
        self.rooms
            .get(id)
            .map_or_else(|| "a room that is gone".to_owned(), |r| r.name.clone())
    }

    /// The room a part means.
    fn room<'a>(&self, said: &'a str, event: &'a Event) -> Option<&'a str> {
        if said == HERE {
            event.room.as_deref()
        } else {
            Some(said).filter(|id| self.rooms.contains_key(*id))
        }
    }

    /// Room `id` and those around it, outwards.
    fn around<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a str> {
        let outer = |id: &&str| self.rooms.get(*id)?.inside.as_deref();
        std::iter::successors(Some(id), outer).take(self.rooms.len().max(1))
    }

    /// Whether `room` is `outer` or somewhere in it.
    fn within(&self, room: Option<&str>, outer: &str) -> bool {
        room.is_some_and(|room| self.around(room).any(|r| r == outer))
    }

    /// `rooms` and those around them.
    fn with_outer(&self, rooms: &BTreeSet<String>) -> BTreeSet<String> {
        let all = rooms.iter().flat_map(|r| self.around(r));
        all.map(str::to_owned).collect()
    }

    /// The PC a part means, by id.
    fn pc(&self, said: &str, event: &Event) -> Option<String> {
        if let Some(room) = said.strip_prefix(ROOM) {
            return self.rooms.get(self.room(room, event)?)?.pc.clone();
        }
        let id = if said == HERE {
            event.pc.as_deref()?
        } else {
            said
        };
        self.pcs.contains_key(id).then(|| id.to_owned())
    }

    /// Whether one of `selectors` means the device at `address`.
    fn means(&self, selectors: &[String], address: &str, event: &Event) -> bool {
        let Some(device) = self.devices.get(address) else {
            return false;
        };
        selectors.iter().any(|s| {
            if s == IT {
                let it = event.device.as_deref();
                it == Some(address) || (it.is_some() && device.mate.as_deref() == it)
            } else if let Some(room) = s.strip_prefix(ROOM) {
                let room = self.room(room, event);
                device.connected && room.is_some_and(|r| self.within(device.room.as_deref(), r))
            } else if let Ok(rule) = s.parse::<Rule>() {
                device.connected && rule.matches(&device.traits)
            } else {
                s == address || device.mate.as_ref() == Some(s)
            }
        })
    }

    /// The same for the device at `address` that something happened to: it may
    /// be asleep by now.
    fn is_about(&self, selectors: &[String], address: &str, event: &Event) -> bool {
        let kind = |s: &String| {
            let device = self.devices.get(address);
            device.is_some_and(|d| s.parse::<Rule>().is_ok_and(|r| r.matches(&d.traits)))
        };
        selectors.iter().any(kind) || self.means(selectors, address, event)
    }

    /// The devices `selectors` mean, pairs whole.
    fn chosen(&self, selectors: &[String], event: &Event) -> Vec<String> {
        self.devices
            .keys()
            .filter(|a| self.means(selectors, a, event))
            .cloned()
            .collect()
    }

    /// Whether a device is connected in `room` or a room in it.
    fn occupied(&self, room: &str) -> bool {
        let mut devices = self.devices.values().filter(|d| d.connected);
        devices.any(|d| self.within(d.room.as_deref(), room))
    }
}

// =============================================================================
// Public API: events
// =============================================================================

impl Tracker {
    /// What happened between the last look and `world`. The first look is
    /// where it begins: nothing has happened yet.
    pub fn look(&mut self, world: &World, now: Instant) -> Vec<Event> {
        let mut events = Vec::new();
        self.devices(world, now, &mut events);
        self.rooms(world, &mut events);
        self.pcs(world, now, &mut events);
        self.time(world, &mut events);
        if self.begun {
            events
        } else {
            self.begun = true;
            Vec::new()
        }
    }

    fn devices(&mut self, world: &World, now: Instant, events: &mut Vec<Event>) {
        self.devices.retain(|a, _| world.devices.contains_key(a));
        for (address, device) in &world.devices {
            let seen = self.devices.entry(address.clone()).or_default();
            let event = |kind| Event {
                kind,
                device: Some(address.clone()),
                pc: device.plays.clone(),
                room: device.room.clone(),
                ..Event::default()
            };
            if !device.connected {
                if seen.present && now - *seen.gone.get_or_insert(now) >= ASLEEP_AFTER {
                    seen.present = false;
                    events.push(Event {
                        room: seen.room.take(),
                        ..event("device_sleeps")
                    });
                }
                continue;
            }
            seen.gone = None;
            if !seen.present {
                seen.present = true;
                events.push(event("device_connects"));
            } else if device.room.is_some() && seen.room.is_some() && device.room != seen.room {
                events.push(Event {
                    left: seen.room.clone(),
                    ..event("device_changes_room")
                });
            }
            if device.room.is_some() {
                seen.room.clone_from(&device.room);
            }
            let Some(battery) = device.battery else {
                continue;
            };
            let from = seen.battery.unwrap_or(101);
            if battery < from {
                events.push(Event {
                    at: Some(battery.into()),
                    from: Some(from.into()),
                    ..event("battery_low")
                });
            }
            // Readings go up and down by a little; charging is more.
            if battery < from || battery >= from.saturating_add(5) {
                seen.battery = Some(battery);
            }
        }
    }

    fn rooms(&mut self, world: &World, events: &mut Vec<Event>) {
        // One gone for a moment is still there.
        let direct: BTreeSet<String> = self
            .devices
            .values()
            .filter(|d| d.present)
            .filter_map(|d| d.room.clone())
            .collect();
        let occupied = world.with_outer(&direct);
        let event = |kind, room: &String, of: &BTreeSet<String>| Event {
            kind,
            room: Some(room.clone()),
            outer: !of.contains(room),
            pc: world.rooms.get(room).and_then(|r| r.pc.clone()),
            device: world
                .devices
                .iter()
                .find(|(_, d)| d.connected && world.within(d.room.as_deref(), room))
                .map(|(a, _)| a.clone()),
            ..Event::default()
        };
        events.extend(
            occupied
                .difference(&self.occupied)
                .map(|r| event("room_first", r, &direct)),
        );
        events.extend(
            self.occupied
                .difference(&occupied)
                .map(|r| event("room_empty", r, &self.direct)),
        );
        self.occupied = occupied;
        self.direct = direct;
    }

    fn pcs(&mut self, world: &World, now: Instant, events: &mut Vec<Event>) {
        self.pcs.retain(|id, _| world.pcs.contains_key(id));
        for (id, pc) in &world.pcs {
            let seen = self.pcs.entry(id.clone()).or_default();
            let event = |kind| Event {
                kind,
                pc: Some(id.clone()),
                room: pc.room.clone(),
                ..Event::default()
            };
            let mut programs = pc.programs.clone();
            let mut off = false;
            if programs.is_some() {
                seen.heard = Some(now);
            }
            if pc.on {
                seen.gone = None;
                if !seen.on {
                    seen.on = true;
                    events.push(event("pc_on"));
                }
            } else if seen.on && now - *seen.gone.get_or_insert(now) >= OFF_AFTER {
                seen.on = false;
                off = true;
                events.push(event("pc_off"));
                programs = Some(Programs::default()); // they ended with it
            }
            let Some(programs) = programs else { continue };
            // What ran when it was first heard didn't start now.
            let before = seen.programs.replace(programs.clone());
            let before = before.as_ref().unwrap_or(&programs);
            let news = programs.news(before).into_iter();
            events.extend(news.map(|(kind, program)| Event {
                program: Some(program),
                ..event(kind)
            }));
            if off {
                seen.programs = None;
            }
        }
    }

    fn time(&mut self, world: &World, events: &mut Vec<Event>) {
        let Some((now, _)) = world.time else { return };
        let last = *self.minute.get_or_insert(now);
        // Set back, by a little or for the end of summer time: those minutes
        // have been.
        if (1..=SET_BACK).contains(&((last + 1440 - now) % 1440)) {
            return;
        }
        self.minute = Some(now);
        let passed = (now + 1440 - last) % 1440;
        // After a sleep or a change of the clock, what was missed stays so.
        for back in (0..passed.min(CATCH_UP)).rev() {
            events.push(Event {
                kind: "time",
                at: Some((now + 1440 - back) % 1440),
                ..Event::default()
            });
        }
    }

    /// Whether the device at `address` is there, or was a moment ago.
    #[must_use]
    pub fn present(&self, address: &str) -> bool {
        self.devices.get(address).is_some_and(|d| d.present)
    }

    /// Whether what set `active` off is still so. A PC that isn't heard of
    /// for a moment (its link was cut, its tray started again) is as it was.
    #[must_use]
    pub fn lasts(&self, active: &Active, now: Instant) -> bool {
        let programs = || {
            let seen = self.pcs.get(&active.pc)?;
            let lately = seen.heard.is_some_and(|at| now - at < OFF_AFTER);
            seen.programs.as_ref().filter(|_| lately)
        };
        match active.kind.as_str() {
            "program_starts" => programs().is_some_and(|p| among(&p.running, &active.program)),
            "full_screen" => programs().is_some_and(|p| among(&p.full_screen, &active.program)),
            "room_first" => self.occupied.contains(&active.room),
            _ => false,
        }
    }
}

// =============================================================================
// Public API: deciding
// =============================================================================

impl Default for Automation {
    fn default() -> Self {
        Self {
            name: String::new(),
            on: true,
            ask: true,
            wait_s: 30,
            on_time_out: TimeOut::Nothing,
            undo: false,
            when: Vec::new(),
            only_if: Vec::new(),
            actions: Vec::new(),
        }
    }
}

impl Part {
    fn is(&self, event: &Event, id: &str, world: &World) -> bool {
        if self.kind != event.kind {
            return false;
        }
        let same =
            |said: &str, was: &Option<String>| said.is_empty() || Some(said) == was.as_deref();
        let program = event
            .program
            .as_ref()
            .is_none_or(|p| self.program.is_empty() || same_program(&self.program, p));
        let device = self.devices.is_empty()
            || event
                .device
                .as_ref()
                .is_some_and(|a| world.is_about(&self.devices, a, event));
        let at = match self.kind.as_str() {
            "time" => minutes(&self.value) == event.at,
            "battery_low" => {
                let limit: u16 = self.value.parse().unwrap_or(20);
                event.at.is_some_and(|b| b <= limit) && event.from.is_some_and(|b| b > limit)
            }
            "buttons" => event.pressed.as_deref() == Some(id),
            _ => true,
        };
        // A room counts what is in its rooms; going from one of those to
        // another isn't coming to it.
        let room = match event.kind {
            _ if self.room.is_empty() => !event.outer,
            "room_first" | "room_empty" => same(&self.room, &event.room),
            _ => {
                world.within(event.room.as_deref(), &self.room)
                    && !world.within(event.left.as_deref(), &self.room)
            }
        };
        // A room's PC is one PC.
        let pc = if self.pc.starts_with(ROOM) {
            world
                .pc(&self.pc, event)
                .is_some_and(|pc| Some(pc) == event.pc)
        } else {
            same(&self.pc, &event.pc)
        };
        pc && room && program && device && at
    }

    /// Whether the condition holds; one that can't be told doesn't, either
    /// way round.
    fn holds(&self, event: &Event, world: &World) -> bool {
        self.truth(event, world).is_some_and(|t| t != self.not)
    }

    fn truth(&self, event: &Event, world: &World) -> Option<bool> {
        let devices = || {
            let chosen = world.chosen(&self.devices, event);
            chosen
                .into_iter()
                .filter_map(|a| world.devices.get(&a))
                .filter(|d| d.connected)
        };
        Some(match self.kind.as_str() {
            "room_has_devices" => world.occupied(world.room(&self.room, event)?),
            "pc_on" => world.pcs.get(&world.pc(&self.pc, event)?)?.on,
            "program_runs" => {
                let pc = world.pcs.get(&world.pc(&self.pc, event)?)?;
                if !pc.on {
                    return Some(false);
                }
                any_program(&self.program, pc.programs.as_ref()?.running.iter())
            }
            "device_in_room" => {
                let room = world.room(&self.room, event)?;
                devices().any(|d| world.within(d.room.as_deref(), room))
            }
            "device_plays_on" => {
                let pc = world.pc(&self.pc, event)?;
                devices().any(|d| d.plays.as_ref() == Some(&pc))
            }
            "time_between" => {
                let (from, to) = span(&self.value)?;
                let (now, _) = world.time?;
                if from <= to {
                    (from..to).contains(&now)
                } else {
                    now >= from || now < to
                }
            }
            "weekday" => weekdays(&self.value)?.contains(&world.time?.1),
            _ => return None,
        })
    }

    /// The condition in words, as it would have to be.
    fn condition_text(&self, event: &Event, world: &World) -> String {
        let not = if self.not { "not " } else { "" };
        let room = || {
            world
                .room(&self.room, event)
                .map_or_else(|| "the room".to_owned(), |r| world.room_name(r))
        };
        let pc = || {
            world
                .pc(&self.pc, event)
                .map_or_else(|| "the PC".to_owned(), |p| world.pc_name(&p))
        };
        match self.kind.as_str() {
            "room_has_devices" if self.not => format!("no device is in {}", room()),
            "room_has_devices" => format!("a device is in {}", room()),
            "pc_on" => format!("{} is {}", pc(), if self.not { "offline" } else { "on" }),
            "program_runs" => format!("{} is {not}running {}", pc(), program_name(&self.program)),
            "device_in_room" => format!("the device is {not}in {}", room()),
            "device_plays_on" => {
                format!("the device does {not}play on {}", pc()).replace("does play", "plays")
            }
            "time_between" => format!("it is {not}between {}", self.value.replace('-', " and ")),
            "weekday" => format!("it is {not}one of its days"),
            _ => "something this version doesn't know".to_owned(),
        }
    }

    fn plan(&self, event: &Event, world: &World, out: &mut Vec<Do>, why_not: &mut Vec<String>) {
        let mut devices = world.chosen(&self.devices, event);
        let mut skip = |text: String| {
            if !why_not.contains(&text) {
                why_not.push(text);
            }
        };
        if matches!(self.kind.as_str(), "play_on" | "send_back") {
            let by_hand: Vec<String> = devices
                .iter()
                .filter(|a| world.by_hand.contains(*a))
                .cloned()
                .collect();
            if !by_hand.is_empty() {
                skip(format!(
                    "{} was moved by hand, so it stays until it has slept",
                    world.device_names(&by_hand)
                ));
                devices.retain(|a| !by_hand.contains(a));
            }
        }
        let mut pc = || {
            let found = world.pc(&self.pc, event);
            if found.is_none() {
                skip(if self.pc.starts_with(ROOM) {
                    "The room has no PC".to_owned()
                } else if self.pc == HERE {
                    "It didn't happen on a PC".to_owned()
                } else {
                    "There's no such PC".to_owned()
                });
            }
            found
        };
        match self.kind.as_str() {
            "play_on" => {
                let Some(pc) = pc() else { return };
                if !world.pcs[&pc].plays {
                    skip(format!("{} is set to play no devices", world.pc_name(&pc)));
                    return;
                }
                if devices.is_empty() {
                    skip("None of its devices is connected".to_owned());
                    return;
                }
                devices.retain(|a| {
                    let device = &world.devices[a];
                    let plays = device.plays.as_ref() == Some(&pc);
                    device.set_to != pc && !(plays && device.connected)
                });
                if devices.is_empty() {
                    skip(format!(
                        "Its devices play on {} already",
                        world.pc_name(&pc)
                    ));
                    return;
                }
                out.push(Do::Play { devices, pc });
            }
            "send_back" => {
                devices.retain(|a| world.before.contains_key(a));
                if devices.is_empty() {
                    skip("No automation has moved those devices".to_owned());
                    return;
                }
                out.push(Do::SendBack { devices });
            }
            "player" => {
                let first = devices.into_iter().find(|a| {
                    let mate = world.devices[a].mate.as_ref();
                    mate.is_none_or(|m| m > a)
                });
                if let Some(device) = first.filter(|a| world.devices[a].player != self.value) {
                    let number = self.value.clone();
                    out.push(Do::Player { device, number });
                }
            }
            "buttons" => {
                devices.retain(|a| world.devices[a].buttons_now != self.value);
                if !devices.is_empty() {
                    let profile = self.value.clone();
                    out.push(Do::Buttons { devices, profile });
                }
            }
            "plays" => {
                let Some(pc) = pc() else { return };
                let on = self.value == "on";
                if world.pcs[&pc].plays != on {
                    out.push(Do::Plays { pc, on });
                }
            }
            "wake" => {
                let Some(pc) = pc() else { return };
                if !world.pcs[&pc].on {
                    out.push(Do::Wake { pc });
                }
            }
            "bluetooth" => {
                let on = self.value == "on";
                match world.nodes.get(&self.node) {
                    Some((_, now)) if *now != on => out.push(Do::Bluetooth {
                        node: self.node.clone(),
                        on,
                    }),
                    Some(_) => {}
                    None => skip("Its node is gone".to_owned()),
                }
            }
            "notify" => {
                let pc = if self.pc.is_empty() {
                    None
                } else {
                    let Some(pc) = pc() else { return };
                    Some(pc)
                };
                out.push(Do::Notify {
                    pc,
                    text: self.value.clone(),
                });
            }
            _ => skip("It does something this version doesn't know".to_owned()),
        }
    }
}

impl Do {
    /// What it does, as a sentence without its full stop.
    #[must_use]
    pub fn text(&self, world: &World) -> String {
        match self {
            Self::Play { devices, pc } => format!(
                "Play {} on {}",
                world.device_names(devices),
                world.pc_name(pc)
            ),
            Self::SendBack { devices } => format!(
                "Send {} back to where {} played before",
                world.device_names(devices),
                if devices.len() == 1 { "it" } else { "they" }
            ),
            Self::Player { device, number } if number == "auto" => {
                format!("Let {} take any player number", world.device_name(device))
            }
            Self::Player { device, number } => {
                format!("Make {} player {number}", world.device_name(device))
            }
            Self::Buttons { devices, profile } if profile.is_empty() => {
                format!("Give {} its usual buttons", world.device_names(devices))
            }
            Self::Buttons { devices, profile } => format!(
                "Use the button profile {} on {}",
                world.profiles.get(profile).map_or("", String::as_str),
                world.device_names(devices)
            ),
            Self::Numbers { .. } => "Give back the player numbers".to_owned(),
            Self::Plays { pc, on: true } => format!("Play devices on {} again", world.pc_name(pc)),
            Self::Plays { pc, on: false } => format!("Play no devices on {}", world.pc_name(pc)),
            Self::Wake { pc } => format!("Wake {}", world.pc_name(pc)),
            Self::Bluetooth { node, on } => format!(
                "Turn the Bluetooth of {} {}",
                world.nodes.get(node).map_or("a node", |(n, _)| n),
                on_off(*on)
            ),
            Self::Notify { text, .. } => format!("Say \u{201c}{text}\u{201d}"),
        }
    }

    /// The PC it is about.
    #[must_use]
    pub fn pc(&self) -> Option<&str> {
        match self {
            Self::Play { pc, .. } | Self::Plays { pc, .. } => Some(pc),
            _ => None,
        }
    }
}

impl Event {
    /// This as what set the automation `name` off, if it's over at some time.
    #[must_use]
    pub fn active(&self, name: &str) -> Option<Active> {
        LASTING.contains(&self.kind).then(|| Active {
            name: name.to_owned(),
            kind: self.kind.to_owned(),
            pc: self.pc.clone().unwrap_or_default(),
            room: self.room.clone().unwrap_or_default(),
            program: self.program.clone().unwrap_or_default(),
            back: Vec::new(),
        })
    }

    /// What happened, as a sentence without its full stop.
    #[must_use]
    pub fn text(&self, world: &World) -> String {
        let device = || {
            let name = self.device.as_ref().map(|a| world.device_name(a));
            name.unwrap_or_else(|| "A device".to_owned())
        };
        let room = || {
            let name = self.room.as_ref().map(|r| world.room_name(r));
            name.unwrap_or_else(|| "a room".to_owned())
        };
        let pc = || {
            let name = self.pc.as_ref().map(|p| world.pc_name(p));
            name.unwrap_or_else(|| "a PC".to_owned())
        };
        let program = || program_name(self.program.as_deref().unwrap_or("a program"));
        match self.kind {
            "program_starts" => format!("{} started on {}", program(), pc()),
            "program_ends" => format!("{} ended on {}", program(), pc()),
            "full_screen" => format!("{} went full screen on {}", program(), pc()),
            "device_connects" => format!("{} connected", device()),
            "device_sleeps" => format!("{} went to sleep", device()),
            "device_changes_room" => format!("{} is in {} now", device(), room()),
            "room_first" => format!("{} is the first device in {}", device(), room()),
            "room_empty" => format!("The last device left {}", room()),
            "pc_on" => format!("{} came on", pc()),
            "pc_off" => format!("{} went offline", pc()),
            "buttons" => format!("Its buttons were pressed on {}", device()),
            "battery_low" => format!(
                "The battery of {} is at {}%",
                device(),
                self.at.unwrap_or(0)
            ),
            "time" => {
                let at = self.at.unwrap_or(0);
                format!("It is {:02}:{:02}", at / 60, at % 60)
            }
            _ => "Something happened".to_owned(),
        }
    }
}

impl Back {
    /// PC `pc` played devices, or didn't, until it was turned `on` or off.
    #[must_use]
    pub fn plays(pc: &str, on: bool) -> Self {
        Self::switch("plays", pc, on)
    }

    /// The same for the Bluetooth of `node`.
    #[must_use]
    pub fn bluetooth(node: &str, on: bool) -> Self {
        Self::switch("bluetooth", node, on)
    }

    fn switch(what: &str, about: &str, on: bool) -> Self {
        Self {
            what: what.to_owned(),
            about: about.to_owned(),
            pc: String::new(),
            was: on_off(!on).to_owned(),
            set: on_off(on).to_owned(),
        }
    }

    fn same(&self, other: &Self) -> bool {
        (&self.what, &self.about, &self.pc) == (&other.what, &other.about, &other.pc)
    }
}

impl Active {
    /// More was changed: what was so first is what comes back.
    pub fn add(&mut self, more: Vec<Back>) {
        for new in more {
            if let Some(old) = self.back.iter_mut().find(|b| b.same(&new)) {
                old.set = new.set;
            } else {
                self.back.push(new);
            }
        }
        self.back.retain(|b| b.was != b.set);
    }

    /// `gone` is over: what it had made so isn't what this one goes back to.
    pub fn without(&mut self, gone: &Self) {
        for back in &mut self.back {
            let theirs = gone.back.iter().find(|b| b.same(back) && b.set == back.was);
            if let Some(theirs) = theirs {
                back.was.clone_from(&theirs.was);
            }
        }
    }

    /// What there is to put back in `world`, of what is still as automation
    /// `id` made it.
    #[must_use]
    pub fn put_back(&self, id: &str, world: &World) -> Vec<Do> {
        let mut out = Vec::new();
        let moved = world
            .before
            .iter()
            .filter(|(a, b)| b.by == id && !world.by_hand.contains(*a) && world.still_moved(a, b));
        let devices: Vec<String> = moved.map(|(a, _)| a.clone()).collect();
        if !devices.is_empty() {
            out.push(Do::SendBack { devices });
        }
        let mut buttons: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut numbers = Vec::new();
        for back in &self.back {
            let (about, on) = (back.about.clone(), back.was == "on");
            match back.what.as_str() {
                "plays" if world.pcs.get(&about).is_some_and(|p| p.plays != on) => {
                    out.push(Do::Plays { pc: about, on });
                }
                "bluetooth" if world.nodes.get(&about).is_some_and(|(_, now)| *now != on) => {
                    out.push(Do::Bluetooth { node: about, on });
                }
                "buttons" => {
                    let now = world.devices.get(&about).map(|d| &d.buttons_now);
                    if now == Some(&back.set) {
                        let there = back.was == "none" || world.profiles.contains_key(&back.was);
                        let profile = if there { back.was.as_str() } else { "" };
                        buttons.entry(profile.to_owned()).or_default().push(about);
                    }
                }
                "player" if world.devices.contains_key(&about) => numbers.push(back.clone()),
                _ => {}
            }
        }
        for (profile, devices) in buttons {
            out.push(Do::Buttons { devices, profile });
        }
        if !numbers.is_empty() {
            out.push(Do::Numbers { back: numbers });
        }
        out
    }
}

impl Automation {
    /// Whether `event` sets it, `id`, off.
    #[must_use]
    pub fn fires(&self, id: &str, event: &Event, world: &World) -> bool {
        self.when.iter().any(|w| w.is(event, id, world))
    }

    /// Each condition in words, and whether it holds.
    #[must_use]
    pub fn conditions(&self, event: &Event, world: &World) -> Vec<(String, bool)> {
        self.only_if
            .iter()
            .map(|c| (c.condition_text(event, world), c.holds(event, world)))
            .collect()
    }

    /// The first condition that doesn't hold, in words.
    #[must_use]
    pub fn unmet(&self, event: &Event, world: &World) -> Option<String> {
        let all = self.conditions(event, world);
        all.into_iter().find(|(_, holds)| !holds).map(|(t, _)| t)
    }

    /// What there is to do, and why some of it isn't done.
    #[must_use]
    pub fn plan(&self, event: &Event, world: &World) -> (Vec<Do>, Vec<String>) {
        let (mut out, mut why_not) = (Vec::new(), Vec::new());
        // A PC that plays devices again can have some played on it next.
        let mut then: Option<World> = None;
        for action in &self.actions {
            let before = out.len();
            let now = then.as_ref().unwrap_or(world);
            action.plan(event, now, &mut out, &mut why_not);
            if let Some(Do::Plays { pc, on }) = out.get(before) {
                let next = then.get_or_insert_with(|| world.clone());
                if let Some(pc) = next.pcs.get_mut(pc) {
                    pc.plays = *on;
                }
            }
        }
        (out, why_not)
    }

    /// Something that would set it off, for trying it: with the first device,
    /// room and PC that fit, if there are any.
    #[must_use]
    pub fn example(&self, id: &str, world: &World) -> Option<Event> {
        let when = self.when.first()?;
        let kind = WHEN.iter().find(|k| **k == when.kind)?;
        let mut event = Event {
            kind,
            pressed: Some(id.to_owned()),
            at: minutes(&when.value).or_else(|| when.value.parse().ok()),
            from: Some(101),
            ..Event::default()
        };
        event.room = Some(when.room.clone()).filter(|r| !r.is_empty());
        let about_device = kind.starts_with("device_")
            || matches!(*kind, "buttons" | "battery_low" | "room_first");
        if about_device {
            let fits = |(address, d): &(&String, &Device)| {
                (when.devices.is_empty() || world.is_about(&when.devices, address, &event))
                    && (when.room.is_empty()
                        || world.within(d.room.as_deref(), &when.room)
                        || !d.connected)
            };
            // One that's connected first.
            let mut all: Vec<_> = world.devices.iter().filter(fits).collect();
            all.sort_by_key(|(_, d)| !d.connected);
            let (address, device) = all.first()?;
            event.device = Some((*address).clone());
            event.pc.clone_from(&device.plays);
            if event.room.is_none() {
                event.room.clone_from(&device.room);
            }
        }
        if !when.program.is_empty() || kind.starts_with("program_") || *kind == "full_screen" {
            event.program = Some(if when.program.is_empty() {
                "a game".to_owned()
            } else {
                when.program.to_lowercase()
            });
        }
        if kind.starts_with("pc_") || event.program.is_some() {
            event.pc = if when.pc.is_empty() {
                let mut pcs = world.pcs.iter().filter(|(_, p)| p.on && p.plays);
                pcs.next().map(|(id, _)| id.clone())
            } else {
                world.pc(&when.pc, &event)
            };
            let pc = event.pc.as_ref().and_then(|pc| world.pcs.get(pc));
            event.room = pc.and_then(|pc| pc.room.clone());
        } else if *kind == "room_first" || *kind == "room_empty" {
            let room = event.room.as_ref().and_then(|r| world.rooms.get(r));
            event.pc = room.and_then(|r| r.pc.clone());
        }
        Some(event)
    }

    /// The buttons to watch the device at `address` for, and how long each
    /// is held.
    #[must_use]
    pub fn watches(&self, address: &str, traits: &Traits) -> Vec<(Held, Duration)> {
        if !self.on {
            return Vec::new();
        }
        let on_it = |part: &&Part| {
            part.kind == "buttons"
                && !part.buttons.is_empty()
                && (part.devices.is_empty()
                    || part.devices.iter().any(|s| {
                        s == address || s.parse::<Rule>().is_ok_and(|r| r.matches(traits))
                    }))
        };
        self.when
            .iter()
            .filter(on_it)
            .map(|p| {
                let held = p.buttons.iter().filter_map(|b| b.parse().ok()).collect();
                (held, Duration::from_millis(p.hold_ms.into()))
            })
            .collect()
    }

    /// The programs its PC has to look for, and whether for full screen too.
    pub fn looks_for<'a>(&'a self, out: &mut BTreeSet<&'a str>) -> bool {
        if !self.on {
            return false;
        }
        let mut full = false;
        for part in self.when.iter().chain(&self.only_if) {
            if !part.program.is_empty() {
                out.insert(&part.program);
            }
            full |= part.kind == "full_screen";
        }
        full
    }

    /// Whether it wakes a PC.
    #[must_use]
    pub fn wakes(&self) -> bool {
        self.actions.iter().any(|a| a.kind == "wake")
    }

    /// What is kept of `id`, a PC that's gone, goes too: the parts about it.
    /// Returns whether anything changed.
    pub fn forget_pc(&mut self, id: &str) -> bool {
        let count = |a: &Self| a.when.len() + a.only_if.len() + a.actions.len();
        let before = count(self);
        for parts in [&mut self.when, &mut self.only_if, &mut self.actions] {
            parts.retain(|p| p.pc != id);
        }
        let changed = count(self) != before;
        // Without its trigger, its condition or its action it's another one.
        if changed {
            self.on = false;
        }
        changed
    }

    /// Itself, if it's valid; else the field and what is wrong with it.
    ///
    /// # Errors
    /// The field, and what it must be.
    pub fn checked(mut self) -> Result<Self, (&'static str, &'static str)> {
        self.name = self.name.trim().to_owned();
        if self.name.is_empty()
            || self.name.chars().count() > 64
            || self.name.chars().any(char::is_control)
        {
            return Err(("name", "must be 1 to 64 characters"));
        }
        if !(5..=MAX_WAIT_S).contains(&self.wait_s) {
            return Err(("wait_s", "must be 5 to 600 seconds"));
        }
        for (field, parts, kinds, least) in [
            ("when", &mut self.when, WHEN, 1),
            ("only_if", &mut self.only_if, ONLY_IF, 0),
            ("do", &mut self.actions, DO, 1),
        ] {
            if parts.len() > MAX_PARTS {
                return Err((field, "has too many parts"));
            }
            // One that lost a part to a removed PC can stay, off.
            if parts.len() < least && self.on {
                return Err((field, "needs at least one part"));
            }
            for part in parts {
                if !kinds.contains(&part.kind.as_str()) {
                    return Err((field, "has a part this version doesn't know"));
                }
                part.check(field == "do")?;
            }
        }
        if !self.when.iter().any(|w| LASTING.contains(&w.kind.as_str())) {
            self.undo = false; // it is over at once
        }
        Ok(self)
    }
}

impl Part {
    fn check(&mut self, action: bool) -> Result<(), (&'static str, &'static str)> {
        let kind = self.kind.as_str();
        if self.devices.len() > MAX_SELECTORS {
            return Err(("devices", "are too many"));
        }
        let known = |s: &String| {
            s == IT
                || s.starts_with(ROOM)
                || s.parse::<Rule>().is_ok()
                || crate::hex::parse_address(s).is_some()
        };
        if !self.devices.iter().all(known) {
            return Err(("devices", "must be addresses, kinds, rooms or \"it\""));
        }
        let about_devices = matches!(kind, "play_on" | "send_back" | "player")
            || matches!(kind, "device_in_room" | "device_plays_on")
            || (action && kind == "buttons");
        if about_devices && self.devices.is_empty() {
            return Err(("devices", "must be chosen"));
        }
        let about_pc = matches!(kind, "play_on" | "plays" | "wake" | "device_plays_on")
            || kind == "program_runs";
        if about_pc && self.pc.is_empty() {
            return Err(("pc", "must be chosen"));
        }
        if matches!(kind, "room_has_devices" | "device_in_room") && self.room.is_empty() {
            return Err(("room", "must be chosen"));
        }
        self.program = self.program.trim().to_lowercase();
        if self.program.len() > 128 || self.program.contains(['/', '\\']) {
            return Err(("program", "must be a file name, such as game.exe"));
        }
        if matches!(kind, "program_starts" | "program_ends" | "program_runs")
            && self.program.is_empty()
        {
            return Err(("program", "must be chosen"));
        }
        if kind == "bluetooth" && self.node.is_empty() {
            return Err(("node", "must be chosen"));
        }
        if kind == "buttons" && !action {
            let held: Option<Held> = self
                .buttons
                .iter()
                .map(|b| b.parse::<Button>().ok())
                .collect();
            let few = (1..=crate::settings::MAX_BUTTONS).contains(&self.buttons.len());
            if !few || held.is_none_or(|h| h.len() != self.buttons.len()) || self.hold_ms > 5000 {
                return Err(("buttons", "must be 1 to 4 buttons"));
            }
        }
        self.value = self.value.trim().to_owned();
        let value = self.value.as_str();
        let good = match kind {
            "time" => minutes(value).is_some(),
            "time_between" => span(value).is_some_and(|(from, to)| from != to),
            "weekday" => weekdays(value).is_some(),
            "battery_low" => value.parse::<u8>().is_ok_and(|v| (1..=99).contains(&v)),
            "plays" | "bluetooth" => matches!(value, "on" | "off"),
            "player" => value == "auto" || value.parse::<u8>().is_ok_and(|n| (1..=8).contains(&n)),
            "buttons" if action => {
                value.is_empty() || value == "none" || crate::id::valid_id(value)
            }
            "notify" => (1..=200).contains(&value.chars().count()),
            _ => {
                self.value.clear();
                return Ok(());
            }
        };
        good.then_some(()).ok_or(("value", "isn't right for this"))
    }
}

impl Config {
    /// Applies a patch to an automation, or adds one. A list in it replaces
    /// the whole list.
    ///
    /// # Errors
    /// [`crate::settings::SettingsError`] if it's invalid; nothing changes.
    pub fn patch_automation(
        &mut self,
        id: &str,
        patch: &Value,
    ) -> Result<(), crate::settings::SettingsError> {
        let current = self.automations.get(id).cloned().unwrap_or_default();
        let next: Automation = crate::settings::merged(&current, patch)?;
        let next =
            next.checked()
                .map_err(|(field, problem)| crate::settings::SettingsError::Value {
                    field: field.into(),
                    problem: problem.into(),
                })?;
        self.automations.insert(id.to_owned(), next);
        Ok(())
    }

    /// Gives devices the player numbers they had: not one that was given
    /// another since, nor a number another device has now.
    pub fn put_numbers_back(&mut self, back: &[Back]) {
        // The one that was given a number first: the others lost it to that.
        let (lost, given): (Vec<&Back>, Vec<&Back>) = back.iter().partition(|b| b.set == "auto");
        for b in given.into_iter().chain(lost) {
            let there = |d: &crate::settings::DeviceSettings| {
                if b.pc.is_empty() {
                    d.player.clone()
                } else {
                    d.player_on.get(&b.pc).cloned().unwrap_or_default()
                }
            };
            let taken = |(address, d): (&String, &crate::settings::DeviceSettings)| {
                let has = if b.pc.is_empty() {
                    &d.player
                } else {
                    d.player_at(&b.pc)
                };
                *address != b.about && has == b.was
            };
            let free = matches!(b.was.as_str(), "" | "auto") || !self.devices.iter().any(taken);
            let Some(device) = self.devices.get_mut(&b.about) else {
                continue;
            };
            if !free || there(device) != b.set {
                continue;
            }
            if b.pc.is_empty() {
                device.player.clone_from(&b.was);
            } else if b.was.is_empty() {
                device.player_on.remove(&b.pc);
            } else {
                device.player_on.insert(b.pc.clone(), b.was.clone());
            }
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::hid_kind::Kind;

    const PAD: &str = "28:CD:C1:00:00:A1";
    const KEYS: &str = "28:CD:C1:00:00:A2";
    const DESK: &str = "RC00000000000001";
    const TV: &str = "RC00000000000002";

    fn device(name: &str, kind: Kind, room: &str, plays: &str) -> Device {
        Device {
            name: name.into(),
            connected: true,
            room: Some(room.into()),
            node: None,
            plays: Some(plays.into()),
            set_to: "default".into(),
            battery: None,
            mate: None,
            traits: Traits::new(name, kind, 0),
            player: "auto".into(),
            buttons_now: String::new(),
        }
    }

    fn world() -> World {
        let pc = |name: &str, room: &str| Pc {
            name: name.into(),
            on: true,
            plays: true,
            room: Some(room.into()),
            programs: Some(Programs::default()),
        };
        let room = |name: &str, pc: &str| Room {
            name: name.into(),
            pc: Some(pc.into()),
            inside: None,
        };
        World {
            devices: BTreeMap::from([
                (PAD.into(), device("Pad", Kind::Controller, "office", DESK)),
                (KEYS.into(), device("Keys", Kind::Keyboard, "office", DESK)),
            ]),
            pcs: BTreeMap::from([
                (DESK.into(), pc("DESK-PC", "office")),
                (TV.into(), pc("TV-PC", "living")),
            ]),
            rooms: BTreeMap::from([
                ("office".into(), room("Office", DESK)),
                ("living".into(), room("Living room", TV)),
            ]),
            time: Some((20 * 60, 3)),
            ..World::default()
        }
    }

    fn part(kind: &str) -> Part {
        Part {
            kind: kind.into(),
            ..Part::default()
        }
    }

    fn follow_the_game() -> Automation {
        Automation {
            name: "Follow the game".into(),
            undo: true,
            when: vec![Part {
                program: "Game.exe".into(),
                ..part("program_starts")
            }],
            actions: vec![Part {
                devices: vec!["type:controller".into()],
                pc: HERE.into(),
                ..part("play_on")
            }],
            ..Automation::default()
        }
        .checked()
        .unwrap()
    }

    #[test]
    fn a_game_takes_the_controllers_along_and_is_over_when_it_ends() {
        let (mut world, mut tracker) = (world(), Tracker::default());
        let now = Instant::now();
        assert_eq!(tracker.look(&world, now), []);
        let running = |world: &mut World, on: bool| {
            let programs = world.pcs.get_mut(TV).unwrap().programs.as_mut().unwrap();
            programs.running = on.then(|| "game.exe".to_owned()).into_iter().collect();
        };
        let automation = follow_the_game();
        running(&mut world, true);
        let events = tracker.look(&world, now);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].text(&world), "Game started on TV-PC");
        assert!(automation.fires("a", &events[0], &world));
        let active = events[0].active("Follow").unwrap();
        assert!(tracker.lasts(&active, now));
        let (plan, why_not) = automation.plan(&events[0], &world);
        assert_eq!(why_not, [""; 0]);
        let wanted = Do::Play {
            devices: vec![PAD.into()],
            pc: TV.into(),
        };
        assert_eq!(plan, [wanted]);
        assert_eq!(plan[0].text(&world), "Play Pad on TV-PC");

        // Moved by hand, it stays; there already, there's nothing to do.
        world.by_hand.insert(PAD.into());
        assert_eq!(automation.plan(&events[0], &world).0, []);
        world.by_hand.clear();
        world.devices.get_mut(PAD).unwrap().plays = Some(TV.into());
        let (plan, why_not) = automation.plan(&events[0], &world);
        assert!(plan.is_empty());
        assert_eq!(why_not, ["Its devices play on TV-PC already"]);

        running(&mut world, false);
        assert_eq!(tracker.look(&world, now)[0].kind, "program_ends");
        assert!(!tracker.lasts(&active, now));
    }

    #[test]
    fn a_game_goes_on_while_its_pc_isnt_heard_of_for_a_moment() {
        let (mut world, mut tracker) = (world(), Tracker::default());
        let now = Instant::now();
        let at = |s| now + Duration::from_secs(s);
        tracker.look(&world, now);
        let game = Programs {
            running: BTreeSet::from(["game.exe".to_owned()]),
            ..Programs::default()
        };
        world.pcs.get_mut(TV).unwrap().programs = Some(game.clone());
        let active = tracker.look(&world, now)[0].active("Follow").unwrap();
        // The link is cut: the last status is still there, then it isn't.
        world.pcs.get_mut(TV).unwrap().on = false;
        assert_eq!(tracker.look(&world, at(2)), []);
        world.pcs.get_mut(TV).unwrap().programs = None;
        assert_eq!(tracker.look(&world, at(20)), []);
        assert!(tracker.lasts(&active, at(20)));
        let tv = world.pcs.get_mut(TV).unwrap();
        (tv.on, tv.programs) = (true, Some(game));
        assert_eq!(tracker.look(&world, at(25)), [], "it didn't start again");
        world.pcs.get_mut(TV).unwrap().on = false;
        world.pcs.get_mut(TV).unwrap().programs = None;
        tracker.look(&world, at(26));
        tracker.look(&world, at(57));
        assert!(!tracker.lasts(&active, at(57)), "it's really off");
    }

    #[test]
    fn a_program_that_ran_before_it_was_looked_for_didnt_start() {
        let (mut world, mut tracker) = (world(), Tracker::default());
        let now = Instant::now();
        let mut said = |running: &[&str], looked_for: &[&str], full: bool| {
            let set = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect();
            world.pcs.get_mut(TV).unwrap().programs = Some(Programs {
                running: set(running),
                full_screen: BTreeSet::from(["video.exe".to_owned()]),
                looked_for: Some(set(looked_for)),
                looked_full: Some(full),
            });
            let events = tracker.look(&world, now);
            events.iter().map(|e| e.kind).collect::<Vec<_>>()
        };
        assert_eq!(said(&[], &["other.exe"], false), [""; 0]);
        let both = ["other.exe", "game.exe"];
        assert_eq!(said(&["game.exe"], &both, true), [""; 0]);
        assert_eq!(said(&[], &both, true), ["program_ends"]);
        assert_eq!(said(&["game.exe"], &both, true), ["program_starts"]);
        let again = ["other.exe", "game.exe", "game"];
        assert_eq!(said(&["game.exe", "game"], &again, true), [""; 0]);
        assert_eq!(said(&[], &["other.exe"], true), [""; 0], "not looked for");
    }

    #[test]
    fn a_pc_that_plays_again_can_have_devices_played_on_it_next() {
        let mut world = world();
        world.pcs.get_mut(TV).unwrap().plays = false;
        let mut automation = follow_the_game();
        automation.actions[0].pc = TV.into();
        let event = Event {
            kind: "program_starts",
            pc: Some(DESK.into()),
            ..Event::default()
        };
        assert_eq!(automation.plan(&event, &world).0, []);
        let on = Part {
            pc: TV.into(),
            value: "on".into(),
            ..part("plays")
        };
        automation.actions.insert(0, on);
        let (plan, why_not) = automation.plan(&event, &world);
        assert_eq!(plan.len(), 2);
        assert_eq!(why_not, [""; 0]);
    }

    #[test]
    fn a_kind_of_device_goes_to_sleep() {
        let mut world = world();
        world.devices.get_mut(PAD).unwrap().connected = false;
        let slept = Event {
            kind: "device_sleeps",
            device: Some(PAD.into()),
            ..Event::default()
        };
        let when = |kind: &str| Part {
            devices: vec![kind.into()],
            ..part("device_sleeps")
        };
        assert!(when("type:controller").is(&slept, "a", &world));
        assert!(!when("type:keyboard").is(&slept, "a", &world));
        assert!(world.chosen(&["type:controller".into()], &slept).is_empty());
    }

    #[test]
    fn what_one_made_so_isnt_what_another_goes_back_to() {
        let back = |was: &str, set: &str| Back {
            what: "buttons".into(),
            about: PAD.into(),
            was: was.into(),
            set: set.into(),
            ..Back::default()
        };
        let (mut one, mut two) = (Active::default(), Active::default());
        one.add(vec![back("", "0000000a")]);
        two.add(vec![back("0000000a", "0000000b")]);
        let mut world = world();
        world.devices.get_mut(PAD).unwrap().buttons_now = "0000000b".into();
        assert_eq!(one.put_back("1", &world), [], "it's the other's now");
        two.without(&one);
        let usual = Do::Buttons {
            devices: vec![PAD.into()],
            profile: String::new(),
        };
        assert_eq!(two.put_back("2", &world), [usual]);
    }

    #[test]
    fn walking_to_another_room_and_a_short_gap_are_told_apart() {
        let (mut world, mut tracker) = (world(), Tracker::default());
        let now = Instant::now();
        let kinds = |events: Vec<Event>| events.iter().map(|e| e.kind).collect::<Vec<_>>();
        world.devices.remove(KEYS);
        tracker.look(&world, now);
        let pad = |world: &mut World, connected: bool, room: &str| {
            let pad = world.devices.get_mut(PAD).unwrap();
            pad.connected = connected;
            pad.room = Some(room.into());
        };
        pad(&mut world, false, "office");
        assert_eq!(tracker.look(&world, now), []);
        pad(&mut world, true, "living");
        let events = tracker.look(&world, now + Duration::from_secs(3));
        assert_eq!(events[0].room.as_deref(), Some("living"));
        assert_eq!(
            kinds(events),
            ["device_changes_room", "room_first", "room_empty"]
        );
        pad(&mut world, false, "office");
        tracker.look(&world, now + Duration::from_secs(4));
        let events = tracker.look(&world, now + Duration::from_secs(20));
        assert_eq!(events[0].room.as_deref(), Some("living"));
        assert_eq!(kinds(events), ["device_sleeps", "room_empty"]);
        assert!(!tracker.present(PAD));
        pad(&mut world, true, "office");
        let events = tracker.look(&world, now + Duration::from_secs(21));
        assert_eq!(kinds(events), ["device_connects", "room_first"]);
    }

    #[test]
    fn a_room_counts_the_devices_in_its_rooms() {
        let (mut world, mut tracker) = (world(), Tracker::default());
        let now = Instant::now();
        world.devices.remove(KEYS);
        let flat = Room {
            name: "Flat".into(),
            ..Room::default()
        };
        world.rooms.insert("flat".into(), flat);
        for room in ["office", "living"] {
            world.rooms.get_mut(room).unwrap().inside = Some("flat".into());
        }
        let fires = |events: &[Event], world: &World, kind: &str, room: &str| {
            let when = Part {
                room: room.into(),
                ..part(kind)
            };
            events.iter().filter(|e| when.is(e, "1", world)).count()
        };
        world.devices.get_mut(PAD).unwrap().connected = false;
        tracker.look(&world, now);
        world.devices.get_mut(PAD).unwrap().connected = true;
        let events = tracker.look(&world, now);
        assert_eq!(fires(&events, &world, "device_connects", "flat"), 1);
        assert_eq!(fires(&events, &world, "room_first", "flat"), 1);
        assert_eq!(fires(&events, &world, "room_first", ""), 1, "not twice");
        // From one of its rooms to the other: not news to the flat.
        world.devices.get_mut(PAD).unwrap().room = Some("living".into());
        let events = tracker.look(&world, now);
        for (kind, room, times) in [
            ("device_changes_room", "living", 1),
            ("device_changes_room", "flat", 0),
            ("room_empty", "office", 1),
            ("room_empty", "flat", 0),
        ] {
            assert_eq!(fires(&events, &world, kind, room), times, "{kind} {room}");
        }
        let here = Event::default();
        let has = |kind: &str| Part {
            room: "flat".into(),
            devices: vec!["room:flat".into()],
            ..part(kind)
        };
        assert!(has("room_has_devices").holds(&here, &world));
        assert!(has("device_in_room").holds(&here, &world));
        world.devices.get_mut(PAD).unwrap().connected = false;
        tracker.look(&world, now);
        let events = tracker.look(&world, now + ASLEEP_AFTER);
        assert_eq!(fires(&events, &world, "room_empty", "flat"), 1);
        assert_eq!(fires(&events, &world, "room_empty", ""), 1, "not twice");
        assert!(!has("room_has_devices").holds(&here, &world));
    }

    #[test]
    fn a_pc_is_off_after_a_while_and_a_battery_is_low_once() {
        let (mut world, mut tracker) = (world(), Tracker::default());
        let now = Instant::now();
        world.devices.get_mut(PAD).unwrap().battery = Some(30);
        tracker.look(&world, now);
        world.pcs.get_mut(TV).unwrap().on = false;
        assert_eq!(tracker.look(&world, now), []);
        let later = now + Duration::from_secs(31);
        assert_eq!(tracker.look(&world, later)[0].kind, "pc_off");
        world.pcs.get_mut(TV).unwrap().on = true;
        assert_eq!(tracker.look(&world, later)[0].kind, "pc_on");

        let low = Automation {
            when: vec![Part {
                value: "20".into(),
                ..part("battery_low")
            }],
            ..follow_the_game()
        };
        let mut fired = |percent| {
            world.devices.get_mut(PAD).unwrap().battery = Some(percent);
            let events = tracker.look(&world, later);
            events.iter().filter(|e| low.fires("a", e, &world)).count()
        };
        let levels = [25, 20, 21, 20, 10, 90, 15];
        assert_eq!(levels.map(&mut fired), [0, 1, 0, 0, 0, 0, 1]);
    }

    #[test]
    fn conditions_hold_either_way_round_but_not_when_unknown() {
        let world = world();
        let event = Event {
            kind: "device_connects",
            device: Some(PAD.into()),
            pc: Some(DESK.into()),
            room: Some("office".into()),
            ..Event::default()
        };
        let holds = |part: &Part| {
            let other = Part {
                not: true,
                ..part.clone()
            };
            (part.holds(&event, &world), other.holds(&event, &world))
        };
        let value = |kind: &str, value: &str| Part {
            value: value.into(),
            ..part(kind)
        };
        assert_eq!(holds(&value("time_between", "19:00-21:00")), (true, false));
        assert_eq!(holds(&value("time_between", "22:00-07:00")), (false, true));
        assert_eq!(holds(&value("weekday", "3,4")), (true, false));
        let room = |room: &str| Part {
            room: room.into(),
            ..part("room_has_devices")
        };
        assert_eq!(holds(&room(HERE)), (true, false));
        assert_eq!(holds(&room("living")), (false, true));
        assert_eq!(holds(&room("gone")), (false, false));
        let plays = |pc: &str| Part {
            devices: vec![IT.into()],
            pc: pc.into(),
            ..part("device_plays_on")
        };
        assert_eq!(holds(&plays("room:here")), (true, false));
        assert_eq!(holds(&plays(TV)), (false, true));
    }

    #[test]
    fn a_set_time_comes_once_also_over_midnight() {
        let (mut world, mut tracker) = (world(), Tracker::default());
        let now = Instant::now();
        let mut at = |minute| {
            world.time = Some((minute, 1));
            let events = tracker.look(&world, now);
            events.iter().filter_map(|e| e.at).collect::<Vec<_>>()
        };
        assert_eq!(at(1438), [0; 0]);
        assert_eq!(at(1438), [0; 0]);
        assert_eq!(at(1), [1439, 0, 1]);
        assert_eq!(at(700).len(), 5, "asleep since: only the last few");
        assert_eq!(at(699), [0; 0], "set back");
        assert_eq!(at(700), [0; 0], "it has been");
        assert_eq!(at(701), [701]);
        assert_eq!(at(641), [0; 0], "summer time is over");
        assert_eq!(at(702), [702]);
    }

    #[test]
    fn only_whole_automations_are_kept_and_trying_one_finds_an_example() {
        let good = follow_the_game();
        let with = |change: &dyn Fn(&mut Automation)| {
            let mut a = good.clone();
            change(&mut a);
            a.checked().map_err(|(field, _)| field)
        };
        assert_eq!(with(&|a| a.name = " ".into()), Err("name"));
        assert_eq!(with(&|a| a.when.clear()), Err("when"));
        assert_eq!(with(&|a| a.actions[0].devices.clear()), Err("devices"));
        assert_eq!(with(&|a| a.actions[0].kind = "run".into()), Err("do"));
        assert_eq!(
            with(&|a| a.when[0].program = "C:\\x".into()),
            Err("program")
        );
        let timed = with(&|a| {
            a.when = vec![Part {
                value: "21:30".into(),
                ..part("time")
            }];
        });
        assert!(!timed.unwrap().undo);

        let world = world();
        let event = good.example("a", &world).unwrap();
        assert!(good.fires("a", &event, &world));
        assert_eq!(event.pc.as_deref(), Some(DESK));
        assert!(same_program("eldenring_launcher.exe", "eldenring_launc"));
        assert!(same_program("Game", "game.exe") && !same_program("game", "gamer.exe"));

        // As the settings file keeps it.
        let kept = BTreeMap::from([("a".to_owned(), good.clone())]);
        let text = toml::to_string_pretty(&kept).unwrap();
        assert_eq!(
            toml::from_str::<BTreeMap<String, Automation>>(&text).unwrap(),
            kept
        );
        let mut without = good;
        without.when[0].pc = TV.into();
        assert!(without.forget_pc(TV) && !without.on);
        assert!(without.checked().is_ok());
    }
}
