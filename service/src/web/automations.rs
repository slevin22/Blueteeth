//! Automations' side of the window and the cluster (docs/automations.md;
//! what they decide is `crate::automation`):
//!
//! - `POST /api/v1/automations` adds one (answers `{"id"}`), `PATCH` and
//!   `DELETE /api/v1/automations/<id>` change and remove it. `POST
//!   /api/v1/automations/try` says what the one in its body would do, and
//!   does nothing.
//! - `POST /api/v1/automations/asks/<id>` `{"yes"}` answers a question.
//! - `POST /api/v1/programs` `{"running", "full_screen", "windows"}` is the
//!   tray's: which of the programs looked for run on this PC. `POST
//!   /api/v1/programs/<PC>` lists the programs with a window there, to
//!   choose from.
//!
//! **One server runs them** ([`Shared::runs_automations`]), another when it's
//! off. Each PC says in its status, which goes round the cluster, what its
//! tray reports; the one that runs them says there what it asks, tells and
//! did, so every tray and window sees it. What is to be put back is in the
//! settings (`Config::automations_active`), so it outlasts a restart.
//!
//! **Programs are private:** the tray is told what to look for, and says
//! nothing of others, but while the window's list is open.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use log::{info, warn};
use serde_json::{json, Value};

use super::pairing::{refused, Refused};
use super::quick::new_id;
use super::time::rfc3339;
use super::Shared;
use super::{plays, settings::Config};
use crate::automation::{
    same_program, Automation, Back, Device, Do, Event, Pc, PlayedBefore, Programs, Room, TimeOut,
    Tracker, World,
};
use crate::local_time::LocalClock;
use crate::quick_switch::Combination;
use crate::sync::lock;
use crate::traits::Traits;

// =============================================================================
// Constants
// =============================================================================

/// The most automations.
const MAX_AUTOMATIONS: usize = 64;
/// How many runs are remembered.
const MAX_RUNS: usize = 40;
/// After the service starts, the cluster comes together: nothing is news.
const SETTLE: Duration = Duration::from_secs(30);
/// The same thing sets one off again only after this.
const REST: Duration = Duration::from_secs(10);
/// What set it off has to be over this long before all is put back.
const OVER_AFTER: Duration = Duration::from_secs(5);
/// What an automation did sets none off for this long.
const QUIET: Duration = Duration::from_secs(30);
/// A PC takes this long to come on.
const QUIET_WAKE: Duration = Duration::from_secs(300);
/// A tray that reported this long ago is gone.
const PROGRAMS_FRESH: Duration = Duration::from_secs(12);
/// A battery level heard of this long ago (seconds) still counts: a steady one
/// is noted every 5 minutes.
const BATTERY_FRESH_S: u64 = 10 * 60;
/// The tray lists programs this long after the window asked.
const LIST_FOR: Duration = Duration::from_secs(20);
/// Trays show a notification that is up this long.
const TELL_FOR: Duration = Duration::from_secs(15);
/// This PC's network cards are read again after this.
const CARDS_EVERY: Duration = Duration::from_secs(3600);
/// The most of a list taken from a tray.
const MAX_PROGRAMS: usize = 200;

/// Marks an automation among the combinations a device is watched for.
const MARK: &str = "auto:";

// =============================================================================
// Types
// =============================================================================

/// What this PC's tray says of its programs.
#[derive(Debug)]
struct Reported {
    at: Instant,
    programs: Programs,
    windows: Vec<Value>,
}

/// A question on a PC's screen.
#[derive(Debug)]
struct Ask {
    id: String,
    automation: String,
    name: String,
    /// The PC it's shown on.
    pc: Option<String>,
    event: Event,
    /// The automation as it was then: what the answer is about.
    asked: Automation,
    todo: Vec<Do>,
    title: String,
    text: String,
    until: Instant,
    on_time_out: TimeOut,
}

/// A notification for trays to show.
#[derive(Debug)]
struct Tell {
    id: String,
    pc: Option<String>,
    title: String,
    text: String,
    until: Instant,
}

/// What was decided and has to be done.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Order {
    automation: String,
    name: String,
    why: String,
    todo: Vec<Do>,
    /// Why some of it isn't done.
    why_not: Vec<String>,
    /// What set it off.
    event: Event,
    undoing: bool,
}

/// What the running of automations remembers.
#[derive(Debug, Default)]
struct Runner {
    since: Option<Instant>,
    tracker: Tracker,
    asks: Vec<Ask>,
    tells: Vec<Tell>,
    runs: VecDeque<Value>,
    /// When each last ran, with what set it off.
    ran: HashMap<(String, String), Instant>,
    /// Since when what set one off has been over.
    over: HashMap<String, Instant>,
    /// Where each device is set to play, as last seen: another place since
    /// was chosen by hand, but for what these two say.
    set_to: BTreeMap<String, String>,
    before: BTreeMap<String, PlayedBefore>,
    away: BTreeMap<String, BTreeSet<String>>,
    by_hand: BTreeSet<String>,
    /// PCs, nodes, their devices and rooms (`room:<id>`) automations changed:
    /// what comes of it sets none off.
    quiet: Vec<(String, Instant)>,
}

/// Automations, beside the settings.
#[derive(Debug, Default)]
pub struct AutomationTools {
    runner: Mutex<Runner>,
    reported: Mutex<Option<Reported>>,
    list_until: Mutex<Option<Instant>>,
    cards: Mutex<Vec<String>>,
}

// =============================================================================
// Helpers
// =============================================================================

fn unknown() -> Refused {
    refused(404, "There's no such automation")
}

fn sentence(todo: &[Do], world: &World) -> String {
    let all: Vec<String> = todo.iter().map(|d| d.text(world)).collect();
    format!("{}.", all.join(". "))
}

/// Why nothing is done, for Diagnose.
fn nothing(why_not: &[String]) -> String {
    if why_not.is_empty() {
        "Everything is so already.".to_owned()
    } else {
        format!("{}.", why_not.join(". "))
    }
}

/// What a tray says of its programs, as it or a PC's status has it.
fn programs_of(said: &Value) -> Programs {
    Programs {
        running: strings(&said["running"]),
        full_screen: strings(&said["full_screen"]),
        looked_for: said["looked_for"]
            .is_array()
            .then(|| strings(&said["looked_for"])),
        looked_full: said["looked_full"].as_bool(),
    }
}

/// A connected device's battery. Only the PC it plays on reads it; from
/// another one it's the level last heard of.
fn battery_of(device: &Value) -> Option<u8> {
    let last = &device["last_battery"];
    let lately = device["connected"] == true
        && last["ago_s"]
            .as_u64()
            .is_some_and(|ago| ago <= BATTERY_FRESH_S);
    let heard = last["percent"].as_u64().filter(|_| lately);
    let percent = device["battery"].as_u64().or(heard)?;
    u8::try_from(percent).ok()
}

fn strings(value: &Value) -> BTreeSet<String> {
    plays::list(value)
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_lowercase)
        .collect()
}

/// The button profiles and player numbers that differ between two settings.
fn device_changes(before: &Config, after: &Config) -> Vec<Back> {
    let mut out = Vec::new();
    let mut differs = |what: &str, about: &str, pc: &str, was: &str, set: &str| {
        if was != set {
            out.push(Back {
                what: what.to_owned(),
                about: about.to_owned(),
                pc: pc.to_owned(),
                was: was.to_owned(),
                set: set.to_owned(),
            });
        }
    };
    for (address, now) in &after.devices {
        let was = before.device(address);
        differs("buttons", address, "", &was.buttons_now, &now.buttons_now);
        differs("player", address, "", &was.player, &now.player);
        let pcs: BTreeSet<&String> = was.player_on.keys().chain(now.player_on.keys()).collect();
        for pc in pcs {
            let on = |d: &super::settings::DeviceSettings| {
                d.player_on.get(pc).cloned().unwrap_or_default()
            };
            differs("player", address, pc, &on(&was), &on(now));
        }
    }
    out
}

impl Runner {
    /// Notes what became of an automation, for Diagnose and the log.
    fn note(&mut self, id: &str, name: &str, why: &str, outcome: &str, text: &str) {
        info!("automation {name}: {why}: {outcome}: {text}");
        self.runs.push_front(json!({
            "at": rfc3339(SystemTime::now()),
            "automation": id, "name": name, "why": why, "outcome": outcome, "text": text,
        }));
        self.runs.truncate(MAX_RUNS);
    }

    /// Devices set to play elsewhere since the last look were moved by hand,
    /// unless the settings changed with it say an automation did, on any
    /// server, or a PC that plays no devices any more, or does again.
    fn see_hands(&mut self, world: &World) -> Vec<String> {
        let mut moved = Vec::new();
        let left = |away: &BTreeMap<String, BTreeSet<String>>, address: &String| {
            away.values().any(|devices| devices.contains(address))
        };
        for (address, device) in &world.devices {
            let set_to = &device.set_to;
            let last = self.set_to.insert(address.clone(), set_to.clone());
            if last.is_none_or(|l| l == *set_to) {
                continue;
            }
            let by_one = match (world.before.get(address), self.before.get(address)) {
                (Some(now), _) => now.to == *set_to,
                (None, Some(was)) => was.computer == *set_to,
                (None, None) => false,
            };
            let from = |away: &BTreeMap<String, BTreeSet<String>>| {
                away.get(set_to).is_some_and(|d| d.contains(address))
            };
            let by_pc = (set_to == crate::computers::DEFAULT
                && left(&world.away, address)
                && !left(&self.away, address))
                || (from(&self.away) && !from(&world.away));
            if by_one {
                self.by_hand.remove(address);
            }
            if !by_one && !by_pc {
                self.by_hand.insert(address.clone());
                moved.push(address.clone());
            }
        }
        self.before.clone_from(&world.before);
        self.away.clone_from(&world.away);
        self.by_hand
            .retain(|a| moved.contains(a) || self.tracker.present(a));
        moved
    }

    /// Looks at the world, and says what to do about it now. `runs`: whether
    /// this server runs the automations.
    fn step(
        &mut self,
        all: &BTreeMap<String, Automation>,
        world: &mut World,
        now: Instant,
        runs: bool,
    ) -> Vec<Order> {
        let since = *self.since.get_or_insert(now);
        let events = self.tracker.look(world, now);
        self.quiet.retain(|(_, until)| now < *until);
        self.tells.retain(|t| now < t.until);
        self.ran.retain(|_, at| now - *at < REST);
        if !runs {
            self.asks.clear();
            self.over.clear();
            return Vec::new();
        }
        let mut orders = Vec::new();
        if now - since >= SETTLE {
            for event in &events {
                orders.extend(self.happened(all, event, world, now));
            }
        }
        orders.extend(self.unanswered(all, world, now));
        // Until then a PC that isn't heard of may just not be linked yet.
        if now - since >= SETTLE {
            orders.extend(self.over(all, world, now));
        }
        orders
    }

    /// The automations `event` sets off: asked about, or done at once.
    fn happened(
        &mut self,
        all: &BTreeMap<String, Automation>,
        event: &Event,
        world: &World,
        now: Instant,
    ) -> Vec<Order> {
        let device = event.device.as_ref().and_then(|a| world.devices.get(a));
        let node = device.and_then(|d| d.node.clone());
        // A woken PC comes on; what else happens there is news.
        let pc = event.pc.as_ref().filter(|_| event.kind.starts_with("pc_"));
        let of_room = event.kind.starts_with("room_");
        let room = event.room.as_ref().filter(|_| of_room);
        let room = room.map(|r| format!("room:{r}"));
        let places = [pc, event.device.as_ref(), node.as_ref(), room.as_ref()];
        let from_us = self
            .quiet
            .iter()
            .any(|(about, _)| places.contains(&Some(about)));
        if from_us && event.kind != "buttons" {
            return Vec::new();
        }
        let mut orders = Vec::new();
        for (id, automation) in all {
            if !automation.on || !automation.fires(id, event, world) {
                continue;
            }
            // A pair's halves are one device.
            let mate = |a: &String| world.devices.get(a).and_then(|d| d.mate.clone());
            let device = event.device.as_ref();
            let one = device.map(|a| mate(a).map_or(a.clone(), |m| m.min(a.clone())));
            let about = one.or(event.pc.clone()).unwrap_or_default();
            let key = (id.clone(), format!("{} {about}", event.kind));
            if self.ran.contains_key(&key)
                || self
                    .asks
                    .iter()
                    .any(|a| a.automation == *id && a.event == *event)
            {
                continue;
            }
            self.ran.insert(key, now);
            let why = event.text(world);
            if let Some(unmet) = automation.unmet(event, world) {
                let text = format!("Not done: it needs that {unmet}.");
                self.note(id, &automation.name, &why, "conditions", &text);
                continue;
            }
            let (todo, why_not) = automation.plan(event, world);
            if todo.is_empty() {
                self.note(id, &automation.name, &why, "nothing", &nothing(&why_not));
                continue;
            }
            if automation.ask {
                self.ask(id, automation, event, todo, world, now);
            } else {
                orders.push(Order {
                    automation: id.clone(),
                    name: automation.name.clone(),
                    why,
                    todo,
                    why_not,
                    event: event.clone(),
                    undoing: false,
                });
            }
        }
        orders
    }

    fn ask(
        &mut self,
        id: &str,
        automation: &Automation,
        event: &Event,
        todo: Vec<Do>,
        world: &World,
        now: Instant,
    ) {
        let Ok(ask) = new_id() else { return };
        // Where it happened, if that PC is on, else the one it's about.
        let on = |pc: &str| world.pcs.get(pc).is_some_and(|p| p.on);
        let pc = event
            .pc
            .as_deref()
            .into_iter()
            .chain(todo.iter().filter_map(Do::pc))
            .find(|pc| on(pc));
        self.asks.push(Ask {
            id: ask,
            automation: id.to_owned(),
            name: automation.name.clone(),
            pc: pc.map(str::to_owned),
            title: automation.name.clone(),
            text: format!("{}. {}", event.text(world), sentence(&todo, world)),
            event: event.clone(),
            asked: automation.clone(),
            todo,
            until: now + Duration::from_secs(automation.wait_s.into()),
            on_time_out: automation.on_time_out,
        });
    }

    /// The questions whose time is up, and those about something over.
    fn unanswered(
        &mut self,
        all: &BTreeMap<String, Automation>,
        world: &World,
        now: Instant,
    ) -> Vec<Order> {
        let mut orders = Vec::new();
        for ask in std::mem::take(&mut self.asks) {
            let why = ask.event.text(world);
            let Some(automation) = all.get(&ask.automation).filter(|a| a.on) else {
                continue; // removed meanwhile
            };
            let active = ask.event.active(&ask.name).filter(|_| automation.undo);
            if active.is_some_and(|a| !self.tracker.lasts(&a, now)) {
                let text = "It was over before anybody answered.";
                self.note(&ask.automation, &ask.name, &why, "over", text);
            } else if now < ask.until {
                self.asks.push(ask);
            } else if ask.on_time_out == TimeOut::Do {
                if let Some(unmet) = ask.asked.unmet(&ask.event, world) {
                    let text = format!("Not done: it needs that {unmet}.");
                    self.note(&ask.automation, &ask.name, &why, "conditions", &text);
                } else {
                    orders.extend(self.answered(ask, world));
                }
            } else {
                let text = format!("Nobody answered. {}", sentence(&ask.todo, world));
                self.note(&ask.automation, &ask.name, &why, "unanswered", &text);
            }
        }
        orders
    }

    /// What there is to do about `ask` now that it's to be done: a device
    /// moved by hand since stays, and one that's asleep by now does too.
    fn answered(&mut self, ask: Ask, world: &World) -> Option<Order> {
        let why = ask.event.text(world);
        let (todo, why_not) = ask.asked.plan(&ask.event, world);
        if todo.is_empty() {
            let text = nothing(&why_not);
            self.note(&ask.automation, &ask.name, &why, "nothing", &text);
            return None;
        }
        Some(Order {
            automation: ask.automation,
            name: ask.name,
            why,
            todo,
            why_not,
            event: ask.event,
            undoing: false,
        })
    }

    /// What to put back of automations that are over, turned off or removed.
    fn over(
        &mut self,
        all: &BTreeMap<String, Automation>,
        world: &World,
        now: Instant,
    ) -> Vec<Order> {
        let mut orders = Vec::new();
        self.over.retain(|id, _| world.active.contains_key(id));
        for (id, active) in &world.active {
            let automation = all.get(id);
            let why = match automation {
                None => "It was removed",
                Some(a) if !a.on => "It was turned off",
                Some(a) if a.undo => {
                    if self.tracker.lasts(active, now) {
                        self.over.remove(id);
                        continue;
                    }
                    if now - *self.over.entry(id.clone()).or_insert(now) < OVER_AFTER {
                        continue;
                    }
                    "It is over"
                }
                Some(_) => "It puts nothing back any more",
            };
            self.over.remove(id);
            let undo = automation.is_none_or(|a| a.undo);
            // Also with nothing to do: it isn't active any more.
            orders.push(Order {
                automation: id.clone(),
                name: automation.map_or(&active.name, |a| &a.name).clone(),
                why: why.to_owned(),
                todo: if undo {
                    active.put_back(id, world)
                } else {
                    Vec::new()
                },
                why_not: Vec::new(),
                event: Event::default(),
                undoing: true,
            });
        }
        orders
    }
}

// =============================================================================
// Public API: the settings
// =============================================================================

impl Config {
    /// Applies a patch to an automation, or adds one. A list in it replaces
    /// the whole list.
    ///
    /// # Errors
    /// [`super::settings::SettingsError`] if it's invalid; nothing changes.
    pub fn patch_automation(
        &mut self,
        id: &str,
        patch: &Value,
    ) -> Result<(), super::settings::SettingsError> {
        let current = self.automations.get(id).cloned().unwrap_or_default();
        let next: Automation = super::settings::merged(&current, patch)?;
        let next =
            next.checked()
                .map_err(|(field, problem)| super::settings::SettingsError::Value {
                    field: field.into(),
                    problem: problem.into(),
                })?;
        self.automations.insert(id.to_owned(), next);
        Ok(())
    }

    /// Gives devices the player numbers they had: not one that was given
    /// another since, nor a number another device has now.
    fn put_numbers_back(&mut self, back: &[Back]) {
        // The one that was given a number first: the others lost it to that.
        let (lost, given): (Vec<&Back>, Vec<&Back>) = back.iter().partition(|b| b.set == "auto");
        for b in given.into_iter().chain(lost) {
            let there = |d: &super::settings::DeviceSettings| {
                if b.pc.is_empty() {
                    d.player.clone()
                } else {
                    d.player_on.get(&b.pc).cloned().unwrap_or_default()
                }
            };
            let taken = |(address, d): (&String, &super::settings::DeviceSettings)| {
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

impl Shared {
    /// The automations, as the state lists them.
    #[must_use]
    pub fn automations_json(&self) -> Value {
        self.config()
            .automations
            .iter()
            .map(|(id, a)| {
                let mut value = serde_json::to_value(a).unwrap_or_default();
                value["id"] = json!(id);
                value
            })
            .collect()
    }

    /// `POST /api/v1/automations`.
    ///
    /// # Errors
    /// [`Refused`]: 400 for one that isn't valid, 409 when there are too
    /// many, 500 if it can't be saved.
    pub fn add_automation(&self, body: &Value) -> Result<Value, Refused> {
        if self.config().automations.len() >= MAX_AUTOMATIONS {
            return Err(refused(409, "There are 64 automations. Remove one first."));
        }
        let id = new_id()?;
        self.edit_settings(|c| c.patch_automation(&id, body))?;
        info!("window: automation {id} added");
        self.presentation_changed();
        Ok(json!({ "id": id }))
    }

    /// `PATCH /api/v1/automations/<id>`.
    ///
    /// # Errors
    /// [`Refused`]: 404, or as [`Self::add_automation`].
    pub fn patch_automation(&self, id: &str, body: &Value) -> Result<Value, Refused> {
        if !self.config().automations.contains_key(id) {
            return Err(unknown());
        }
        self.edit_settings(|c| c.patch_automation(id, body))?;
        info!("window: automation {id} changed");
        self.presentation_changed();
        Ok(json!({ "id": id }))
    }

    /// `DELETE /api/v1/automations/<id>`.
    ///
    /// # Errors
    /// [`Refused`]: 404, or 500 if the settings can't be saved.
    pub fn remove_automation(&self, id: &str) -> Result<Value, Refused> {
        let removed = self.edit_settings(|c| Ok(c.automations.remove(id).is_some()))?;
        if !removed.value {
            return Err(unknown());
        }
        info!("window: automation {id} removed");
        self.presentation_changed();
        Ok(json!({}))
    }

    /// `POST /api/v1/automations/try`: what the automation in `body` would
    /// do now, were it set off.
    ///
    /// # Errors
    /// [`Refused`], 400, if it isn't valid.
    pub fn try_automation(&self, body: &Value) -> Result<Value, Refused> {
        let mut draft = Config::default();
        draft
            .patch_automation("00000000", body)
            .map_err(|e| refused(400, e.to_string()))?;
        let Some(automation) = draft.automations.remove("00000000") else {
            return Err(unknown());
        };
        let mut world = self.world();
        world.time = LocalClock::default().now();
        world
            .by_hand
            .clone_from(&lock(&self.automation.runner).by_hand);
        let Some(event) = automation.example("00000000", &world) else {
            return Ok(json!({
                "why": null, "conditions": [], "do": [],
                "not": ["None of its devices has been seen yet"],
            }));
        };
        let (todo, why_not) = automation.plan(&event, &world);
        let conditions = automation.conditions(&event, &world);
        Ok(json!({
            "why": event.text(&world),
            "conditions": conditions.iter()
                .map(|(text, holds)| json!({"text": text, "holds": holds}))
                .collect::<Vec<_>>(),
            "do": todo.iter().map(|d| d.text(&world)).collect::<Vec<_>>(),
            "not": why_not,
        }))
    }
}

// =============================================================================
// Public API: programs
// =============================================================================

impl Shared {
    /// `POST /api/v1/programs`, from this PC's tray.
    pub fn programs_reported(&self, body: &Value) -> Value {
        let windows = plays::list(&body["windows"]).iter().take(MAX_PROGRAMS);
        *lock(&self.automation.reported) = Some(Reported {
            at: Instant::now(),
            programs: programs_of(body),
            windows: windows.cloned().collect(),
        });
        json!({})
    }

    /// The programs with a window on this PC, for the window to choose from:
    /// the tray lists them once it has seen the question.
    pub fn list_programs(&self) -> Value {
        *lock(&self.automation.list_until) = Some(Instant::now() + LIST_FOR);
        let reported = lock(&self.automation.reported);
        let fresh = reported
            .as_ref()
            .filter(|r| r.at.elapsed() < PROGRAMS_FRESH);
        json!({ "tray": fresh.is_some(), "programs": fresh.map_or(&[][..], |r| &r.windows) })
    }

    /// What the tray should look for: programs by name, whether for full
    /// screen, and whether to list those with a window.
    fn programs_wanted(&self) -> Value {
        let config = self.config();
        let mut names = BTreeSet::new();
        let mut full = false;
        for automation in config.automations.values() {
            full |= automation.looks_for(&mut names);
        }
        let list = lock(&self.automation.list_until).is_some_and(|until| Instant::now() < until);
        json!({ "programs": names, "full_screen": full, "list": list })
    }

    /// Adds to the tray's `status` what to look for, and what to ask and
    /// tell on this PC.
    pub fn add_automations_status(&self, status: &mut Value) {
        let own = self.computers().own_id();
        status["watch"] = self.programs_wanted();
        let here = |entry: &&Value| entry["pc"].is_null() || entry["pc"] == own.as_str();
        let all = self.automations_everywhere();
        for list in ["asks", "tells"] {
            status[list] = all
                .iter()
                .flat_map(|said| plays::list(&said[list]))
                .filter(here)
                .cloned()
                .collect();
        }
    }

    /// What every server says of automations, this one first.
    fn automations_everywhere(&self) -> Vec<Value> {
        let mut all = vec![self.automations_status()];
        let remote = self.computers().remote_status();
        all.extend(remote.iter().map(|(_, _, s)| s["automations"].clone()));
        all
    }

    /// What this PC says of automations in its status to the cluster.
    #[must_use]
    pub fn automations_status(&self) -> Value {
        let now = Instant::now();
        let programs = lock(&self.automation.reported)
            .as_ref()
            .filter(|r| r.at.elapsed() < PROGRAMS_FRESH)
            .map(|r| {
                json!({
                    "running": r.programs.running, "full_screen": r.programs.full_screen,
                    "looked_for": r.programs.looked_for, "looked_full": r.programs.looked_full,
                })
            });
        let cards = lock(&self.automation.cards).clone();
        let runner = lock(&self.automation.runner);
        let asks: Vec<Value> = runner
            .asks
            .iter()
            .map(|a| {
                let left = a.until.saturating_duration_since(now).as_secs();
                json!({
                    "id": a.id, "automation": a.automation, "pc": a.pc, "title": a.title,
                    "text": a.text, "left_s": left, "does_it": a.on_time_out == TimeOut::Do,
                })
            })
            .collect();
        let tells: Vec<Value> = runner
            .tells
            .iter()
            .map(|t| json!({ "id": t.id, "pc": t.pc, "title": t.title, "text": t.text }))
            .collect();
        json!({
            "programs": programs, "cards": cards, "asks": asks, "tells": tells,
            "runs": runner.runs,
        })
    }

    /// Adds the automations to the window's `state`, with what is asked now
    /// and what they did lately, whichever server runs them.
    pub fn add_automations(&self, state: &mut Value) {
        state["automations"] = self.automations_json();
        let all = self.automations_everywhere();
        let gather = |list: &str| -> Vec<Value> {
            all.iter()
                .flat_map(|said| plays::list(&said[list]))
                .cloned()
                .collect()
        };
        state["automation_asks"] = json!(gather("asks"));
        let mut runs = gather("runs");
        runs.sort_by(|a, b| b["at"].as_str().cmp(&a["at"].as_str()));
        runs.truncate(MAX_RUNS);
        state["automation_runs"] = json!(runs);
        // Whether each PC can be woken, and its tray sees programs.
        let own = self.computers().own_id();
        let remote = self.computers().remote_status();
        let kept = self.config().server_cards.clone();
        let members = state["computers"]["cluster"]["members"].as_array_mut();
        for member in members.into_iter().flatten() {
            let id = member["id"].as_str().unwrap_or_default().to_owned();
            let said = if id == own {
                all.first()
            } else {
                let at = remote.iter().position(|(r, _, _)| *r == id);
                at.and_then(|i| all.get(i + 1))
            };
            let cards = said.is_some_and(|s| !plays::list(&s["cards"]).is_empty());
            member["can_wake"] = json!(cards || kept.contains_key(&id));
            member["sees_programs"] = json!(said.is_some_and(|s| !s["programs"].is_null()));
        }
    }
}

// =============================================================================
// Public API: running them
// =============================================================================

impl Shared {
    /// Whether this server runs the automations of the cluster: of the servers
    /// that know them, the connected one with the lowest id.
    #[must_use]
    pub fn runs_automations(&self) -> bool {
        !crate::role::is_client() && self.computers().automation_runner().is_none()
    }

    /// Starts the thread that runs them, for the life of the service. A
    /// client's only reads its network cards.
    pub fn start_automations(shared: &Arc<Self>) {
        let shared = shared.clone();
        let spawned = thread::Builder::new()
            .name("automations".into())
            .spawn(move || {
                let mut clock = LocalClock::default();
                let mut cards_at: Option<Instant> = None;
                loop {
                    if cards_at.is_none_or(|at| at.elapsed() >= CARDS_EVERY) {
                        cards_at = Some(Instant::now());
                        *lock(&shared.automation.cards) = crate::wake::own_cards();
                    }
                    if !crate::role::is_client() {
                        shared.end_loans(Some(Instant::now()));
                        shared.node_loans_tick(Instant::now());
                        Shared::new_nodes_wifi_tick(&shared, Instant::now());
                        shared.rebalance_tick(Instant::now(), crate::computers::sharing::now_ms());
                        shared.automations_tick(&mut clock);
                    }
                    thread::sleep(Duration::from_secs(1));
                }
            });
        if let Err(e) = spawned {
            warn!("automations: can't start: {e}");
        }
    }

    fn automations_tick(&self, clock: &mut LocalClock) {
        let (all, idle) = {
            let c = self.config();
            let idle = c.played_before.is_empty() && c.automations_active.is_empty();
            (c.automations.clone(), idle)
        };
        if all.is_empty() && idle {
            // It has been running since then, whenever the first one comes.
            let mut runner = lock(&self.automation.runner);
            let since = *runner.since.get_or_insert_with(Instant::now);
            *runner = Runner {
                since: Some(since),
                runs: std::mem::take(&mut runner.runs),
                tells: std::mem::take(&mut runner.tells),
                ..Runner::default()
            };
            runner.tells.retain(|t| Instant::now() < t.until);
            return;
        }
        let mut world = self.world();
        if all.values().any(|a| {
            let parts = a.when.iter().chain(&a.only_if);
            parts
                .map(|p| p.kind.as_str())
                .any(|k| matches!(k, "time" | "time_between" | "weekday"))
        }) {
            world.time = clock.now();
        }
        self.keep_cards(&all);
        let runs = self.runs_automations();
        let orders = {
            let mut runner = lock(&self.automation.runner);
            runner.see_hands(&world);
            world.by_hand.clone_from(&runner.by_hand);
            runner.step(&all, &mut world, Instant::now(), runs)
        };
        // Moved by hand, also while another server ran them: there's no going
        // back to where it was before.
        let by_hand: BTreeSet<String> = world
            .before
            .iter()
            .filter(|(a, b)| world.by_hand.contains(*a) || !world.still_moved(a, b))
            .map(|(a, _)| a.clone())
            .collect();
        if runs && !by_hand.is_empty() {
            self.edit_settings_anyway(|c| c.played_before.retain(|a, _| !by_hand.contains(a)));
            world.before.retain(|a, _| !by_hand.contains(a));
        }
        for order in orders {
            self.run_order(&order, &world);
        }
    }

    /// Everything automations go by, now. Without the time.
    fn world(&self) -> World {
        let state = self.recent_state();
        let own = self.computers().own_id();
        let remote = self.computers().remote_status();
        let config = self.config().clone();
        let text = |v: &Value| v.as_str().map(str::to_owned);
        let away = config.moved_away.iter();
        let mut world = World {
            before: config.played_before.clone(),
            active: config.automations_active.clone(),
            away: away
                .map(|(pc, m)| (pc.clone(), m.devices.iter().cloned().collect()))
                .collect(),
            ..World::default()
        };
        for d in plays::list(&state["devices"]) {
            let Some(address) = text(&d["address"]) else {
                continue;
            };
            let settings = config.device(&address);
            let set_to = if settings.computer == crate::computers::THIS {
                own.clone()
            } else {
                settings.computer
            };
            let plays = plays::plays_at(d, &own);
            let at = plays.as_deref().unwrap_or_default();
            let player = config.device(&address).player_at(at).to_owned();
            let device = Device {
                name: text(&d["label"]).unwrap_or_else(|| address.clone()),
                connected: d["connected"] == true,
                room: text(&d["room_id"]),
                node: text(&d["via"]["node"]).or_else(|| text(&d["node"])),
                plays,
                set_to,
                battery: battery_of(d),
                mate: text(&d["pair_with"]),
                traits: Traits::of_state(d),
                player,
                buttons_now: settings.buttons_now,
            };
            world.devices.insert(address, device);
        }
        // Only the PC a pair plays on may know it: tell both halves.
        let pairs: Vec<(String, String)> = world
            .devices
            .iter()
            .filter_map(|(a, d)| Some((d.mate.clone()?, a.clone())))
            .collect();
        for (one, other) in pairs {
            if let Some(device) = world.devices.get_mut(&one) {
                device.mate.get_or_insert(other);
            }
        }
        for m in plays::list(&state["computers"]["cluster"]["members"]) {
            let Some(id) = text(&m["id"]) else { continue };
            let said = if id == own {
                Some(self.automations_status())
            } else {
                let theirs = remote.iter().find(|(r, _, _)| *r == id);
                theirs.map(|(_, _, s)| s["automations"].clone())
            };
            let programs = said.map(|s| s["programs"].clone());
            let pc = Pc {
                name: text(&m["name"]).unwrap_or_else(|| id.clone()),
                on: matches!(m["state"].as_str(), Some("this" | "connected")),
                plays: m["plays_devices"] != false,
                room: text(&m["room_id"]),
                programs: programs.filter(Value::is_object).map(|p| programs_of(&p)),
            };
            world.pcs.insert(id, pc);
        }
        for (id, room) in &config.rooms {
            let room = Room {
                name: room.name.clone(),
                pc: config.room_pc(id).map(str::to_owned),
                inside: config.room_around(id).map(str::to_owned),
            };
            world.rooms.insert(id.clone(), room);
        }
        for n in plays::list(&state["nodes"]) {
            if let Some(serial) = text(&n["serial"]) {
                let on = config.node_bluetooth(&serial);
                let name = text(&n["name"]).unwrap_or_else(|| serial.clone());
                world.nodes.insert(serial, (name, on));
            }
        }
        let profiles = config.button_profiles.iter();
        world.profiles = profiles
            .map(|(id, p)| (id.clone(), p.name.clone()))
            .collect();
        world
    }

    /// Does what was decided, and notes what became of it.
    fn run_order(&self, order: &Order, world: &World) {
        let mut failed = Vec::new();
        let mut done = Vec::new();
        let mut back = Vec::new();
        if order.undoing {
            self.edit_settings_anyway(|c| {
                if let Some(gone) = c.automations_active.remove(&order.automation) {
                    for other in c.automations_active.values_mut() {
                        other.without(&gone);
                    }
                }
            });
            if order.todo.is_empty() {
                return;
            }
        }
        for one in &order.todo {
            match self.run_one(order, one, world, &mut back) {
                Ok(()) => done.push(one.clone()),
                Err(why) => failed.push(format!("{}: {}", one.text(world), why.text)),
            }
        }
        if !order.undoing {
            let moved = done.iter().any(|d| matches!(d, Do::Play { .. }));
            self.keep_back(order, back, moved);
        }
        self.presentation_changed();
        self.state_changed();
        let mut runner = lock(&self.automation.runner);
        let mut text = if done.is_empty() {
            String::new()
        } else {
            sentence(&done, world)
        };
        for why in failed.iter().chain(&order.why_not) {
            text = format!("{text} {why}.").trim().to_owned();
        }
        let outcome = match (failed.is_empty(), order.undoing) {
            (false, _) => "failed",
            (true, true) => "undone",
            (true, false) => "done",
        };
        runner.note(&order.automation, &order.name, &order.why, outcome, &text);
    }

    /// Keeps what `order` changed, to put `back` when it's over, if its
    /// automation does that. `moved`: it moved devices too.
    fn keep_back(&self, order: &Order, back: Vec<Back>, moved: bool) {
        if back.is_empty() && !moved {
            return;
        }
        self.edit_settings_anyway(|c| {
            // One removed meanwhile puts back what it did.
            if c.automations
                .get(&order.automation)
                .is_some_and(|a| !a.undo)
            {
                return;
            }
            let id = order.automation.clone();
            if let Some(mut active) = order.event.active(&order.name) {
                if let Some(earlier) = c.automations_active.remove(&id) {
                    active.back = earlier.back;
                }
                active.add(back);
                c.automations_active.insert(id, active);
            } else if let Some(active) = c.automations_active.get_mut(&id) {
                active.add(back);
            }
        });
    }

    /// Does `one` thing. What it changed that can be put back is added to
    /// `back`.
    fn run_one(
        &self,
        order: &Order,
        one: &Do,
        world: &World,
        back: &mut Vec<Back>,
    ) -> Result<(), Refused> {
        let own = self.computers().own_id();
        // A PC as the settings of this one name it.
        let named = |id: &str| {
            if id == own {
                crate::computers::THIS.to_owned()
            } else {
                id.to_owned()
            }
        };
        let quiet = |about: &str, time: Duration| {
            let until = Instant::now() + time;
            lock(&self.automation.runner)
                .quiet
                .push((about.to_owned(), until));
        };
        match one {
            Do::Play { devices, pc } => {
                self.check_plays(&named(pc))?;
                let patch = json!({ "computer": named(pc) });
                self.edit_settings(|c| {
                    for address in devices {
                        let set = c.device(address).computer;
                        let set = if set == crate::computers::THIS {
                            own.clone()
                        } else {
                            set
                        };
                        // Moved twice, it goes back to where it first was,
                        // but not to before one that puts nothing back.
                        let first = c.played_before.remove(address).filter(|b| {
                            b.by == order.automation || c.automations_active.contains_key(&b.by)
                        });
                        let before = PlayedBefore {
                            computer: first.map_or(set, |b| b.computer),
                            by: order.automation.clone(),
                            to: pc.clone(),
                        };
                        c.played_before.insert(address.clone(), before);
                        c.patch_device(address, &patch)?;
                    }
                    Ok(())
                })?;
                self.computers().share_now(); // before the devices go
            }
            Do::SendBack { devices } => {
                self.edit_settings(|c| {
                    for address in devices {
                        let before = c.played_before.remove(address);
                        // Not one that was forgotten.
                        let known = c.devices.contains_key(address);
                        if let Some(before) = before.filter(|_| known) {
                            let patch = json!({ "computer": named(&before.computer) });
                            c.patch_device(address, &patch)?;
                        }
                    }
                    Ok(())
                })?;
                self.computers().share_now();
            }
            Do::Player { device, number } => {
                // With more PCs, only on the one it plays on.
                let at = world.devices.get(device).and_then(|d| d.plays.clone());
                let patch = match at.filter(|_| world.pcs.len() > 1) {
                    Some(pc) => json!({ "player_on": { pc: number } }),
                    None => json!({ "player": number }),
                };
                let edited = self.edit_settings(|c| c.patch_device(device, &patch))?;
                back.extend(device_changes(&edited.before, &edited.after));
            }
            Do::Numbers { back } => {
                self.edit_settings(|c| {
                    c.put_numbers_back(back);
                    Ok(())
                })?;
            }
            Do::Buttons { devices, profile } => {
                let patch = json!({ "buttons_now": profile });
                let edited = self.edit_settings(|c| {
                    devices
                        .iter()
                        .try_for_each(|a| c.patch_device(a, &patch).map(|_| ()))
                })?;
                back.extend(device_changes(&edited.before, &edited.after));
            }
            Do::Plays { pc, on } => {
                self.set_server_plays(pc, *on)?;
                back.push(Back::plays(pc, *on));
                if *on && self.config().moved_away.contains_key(pc) {
                    self.bring_back(pc, true)?;
                }
            }
            Do::Wake { pc } => {
                let cards = self.config().server_cards.get(pc).cloned();
                let cards = cards.unwrap_or_default();
                crate::wake::wake(&cards).map_err(|e| refused(500, e.to_string()))?;
                quiet(pc, QUIET_WAKE);
            }
            Do::Bluetooth { node, on } => {
                let state = self.recent_state();
                quiet(node, QUIET);
                let nodes = plays::list(&state["nodes"]).iter();
                let mut nodes = nodes.filter(|n| n["serial"] == node.as_str());
                if let Some(room) = nodes.next().and_then(|n| n["room_id"].as_str()) {
                    let config = self.config().clone();
                    for room in config.rooms_around(room) {
                        quiet(&format!("room:{room}"), QUIET);
                    }
                }
                for d in plays::list(&state["devices"]) {
                    let through = d["via"]["node"].as_str().or(d["node"].as_str());
                    if let Some(address) = d["address"].as_str().filter(|_| through == Some(node)) {
                        quiet(address, QUIET);
                    }
                }
                let holder = plays::list(&state["nodes"])
                    .iter()
                    .find(|n| n["serial"] == node.as_str())
                    .and_then(|n| n["held_by"]["id"].as_str());
                self.set_node_bluetooth(node, *on)?;
                back.push(Back::bluetooth(node, *on));
                if let Some(holder) = holder {
                    let path = format!("/api/v1/nodes/{node}/bluetooth");
                    self.ask_server(holder, "POST", &path, &json!({ "enabled": on }))?;
                }
            }
            Do::Notify { pc, text } => {
                let off = |pc: &&Pc| !pc.on;
                if let Some(pc) = pc.as_ref().and_then(|p| world.pcs.get(p)).filter(off) {
                    return Err(refused(409, format!("{} is off", pc.name)));
                }
                let id = new_id()?;
                lock(&self.automation.runner).tells.push(Tell {
                    id,
                    pc: pc.clone(),
                    title: order.name.clone(),
                    text: text.clone(),
                    until: Instant::now() + TELL_FOR,
                });
            }
        }
        Ok(())
    }

    /// Keeps the network cards of the PCs that are on, once an automation
    /// wakes one: it can't be asked while it's off.
    fn keep_cards(&self, all: &BTreeMap<String, Automation>) {
        if !all.values().any(Automation::wakes) || !self.runs_automations() {
            return;
        }
        let own = (self.computers().own_id(), self.automations_status());
        let remote = self.computers().remote_status();
        let said = remote
            .iter()
            .map(|(id, _, s)| (id.clone(), s["automations"].clone()));
        let mut news = BTreeMap::new();
        for (id, said) in said.chain([own]) {
            let cards: Vec<String> = plays::list(&said["cards"])
                .iter()
                .filter_map(|c| crate::wake::card(c.as_str()?))
                .take(8)
                .collect();
            if !cards.is_empty() && self.config().server_cards.get(&id) != Some(&cards) {
                news.insert(id, cards);
            }
        }
        if !news.is_empty() {
            self.edit_settings_anyway(|c| c.server_cards.extend(news));
        }
    }

    /// `POST /api/v1/automations/asks/<id>`: Yes or No, from this PC, a
    /// window, or another server.
    ///
    /// # Errors
    /// [`Refused`], 404, if it isn't asked any more.
    pub fn answer_automation(
        &self,
        id: &str,
        yes: bool,
        passed_on: bool,
    ) -> Result<Value, Refused> {
        let ask = {
            let mut runner = lock(&self.automation.runner);
            let at = runner.asks.iter().position(|a| a.id == id);
            at.map(|at| runner.asks.remove(at))
        };
        let Some(ask) = ask else {
            let remote = self.computers().remote_status();
            let asks = |s: &Value| {
                let asks = plays::list(&s["automations"]["asks"]);
                asks.iter().any(|a| a["id"] == id)
            };
            if let Some((server, _, _)) = remote.iter().find(|(_, _, s)| !passed_on && asks(s)) {
                let path = format!("/api/v1/automations/asks/{id}");
                return self.ask_server(server, "POST", &path, &json!({ "yes": yes }));
            }
            return Err(refused(404, "It isn't asked any more"));
        };
        let mut world = self.world();
        if yes {
            let order = {
                let mut runner = lock(&self.automation.runner);
                world.by_hand.clone_from(&runner.by_hand);
                runner.answered(ask, &world)
            };
            if let Some(order) = order {
                self.run_order(&order, &world);
            }
            self.state_changed();
        } else {
            let text = format!("Refused. {}", sentence(&ask.todo, &world));
            let why = ask.event.text(&world);
            let mut runner = lock(&self.automation.runner);
            runner.note(&ask.automation, &ask.name, &why, "refused", &text);
            drop(runner);
            self.state_changed();
        }
        Ok(json!({}))
    }

    /// What to watch the device at `address`, which plays here, for.
    #[must_use]
    pub fn automations_wanted(&self, address: &str, traits: &Traits) -> Vec<Combination> {
        let config = self.config();
        let all = config.automations.iter();
        all.flat_map(|(id, a)| {
            a.watches(address, traits)
                .into_iter()
                .map(move |(buttons, hold)| Combination {
                    id: format!("{MARK}{id}"),
                    buttons,
                    hold,
                })
        })
        .collect()
    }

    /// Whether `id`, a combination's, is an automation's.
    #[must_use]
    pub fn is_automation(id: &str) -> bool {
        id.starts_with(MARK)
    }

    /// An automation's buttons (`id`, marked) were pressed on the device at
    /// `address`, here or on `from`: runs it, or passes it on to the server
    /// that does.
    pub fn automation_pressed(&self, id: &str, address: &str) {
        if let Some(server) = self.computers().automation_runner() {
            self.computers().ask_quick_of(&server, id, address);
            return;
        }
        if crate::role::is_client() {
            warn!("{id}: no server is connected to run it");
            return;
        }
        let Some(id) = id.strip_prefix(MARK) else {
            return;
        };
        let all = self.config().automations.clone();
        let mut world = self.world();
        world.time = LocalClock::default().now();
        let Some(device) = world.devices.get(address) else {
            return;
        };
        let event = Event {
            kind: "buttons",
            device: Some(address.to_owned()),
            pc: device.plays.clone(),
            room: device.room.clone(),
            pressed: Some(id.to_owned()),
            ..Event::default()
        };
        let orders = {
            let mut runner = lock(&self.automation.runner);
            world.by_hand.clone_from(&runner.by_hand);
            runner.happened(&all, &event, &world, Instant::now())
        };
        for order in orders {
            self.run_order(&order, &world);
        }
        self.state_changed();
    }
}

/// Whether `wanted` has a program that is `running`, for the tray's part.
#[must_use]
pub fn wants(wanted: &[String], running: &str) -> bool {
    wanted.iter().any(|w| same_program(w, running))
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
    const DESK: &str = "RC00000000000001";
    const TV: &str = "RC00000000000002";

    fn world() -> World {
        let pc = |name: &str| Pc {
            name: name.into(),
            on: true,
            plays: true,
            programs: Some(Programs::default()),
            ..Pc::default()
        };
        let pad = Device {
            name: "Pad".into(),
            connected: true,
            room: None,
            node: None,
            plays: Some(DESK.into()),
            set_to: "default".into(),
            battery: None,
            mate: None,
            traits: Traits::new("Pad", Kind::Controller, 0),
            player: "auto".into(),
            buttons_now: String::new(),
        };
        World {
            devices: BTreeMap::from([(PAD.into(), pad)]),
            pcs: BTreeMap::from([(DESK.into(), pc("DESK-PC")), (TV.into(), pc("TV-PC"))]),
            ..World::default()
        }
    }

    fn game(on: bool, world: &mut World) {
        let pc = world.pcs.get_mut(TV).unwrap();
        let running = on.then(|| "game.exe".to_owned());
        pc.programs.as_mut().unwrap().running = running.into_iter().collect();
    }

    fn follow(more: &Value) -> BTreeMap<String, Automation> {
        let mut config = Config::default();
        let body = json!({
            "name": "Follow the game", "undo": true,
            "when": [{"kind": "program_starts", "program": "game.exe"}],
            "do": [{"kind": "play_on", "devices": ["type:controller"], "pc": "here"}],
        });
        config.patch_automation("0000000a", &body).unwrap();
        config.patch_automation("0000000a", more).unwrap();
        config.automations
    }

    /// A runner that has settled, and when.
    fn settled(all: &BTreeMap<String, Automation>, world: &mut World) -> (Runner, Instant) {
        let (mut runner, start) = (Runner::default(), Instant::now());
        assert_eq!(runner.step(all, world, start, true), []);
        (runner, start + SETTLE)
    }

    #[test]
    fn it_asks_first_and_a_time_out_does_nothing_unless_told_to() {
        for (choice, orders) in [("nothing", 0), ("do", 1)] {
            let all = follow(&json!({"on_time_out": choice}));
            let mut world = world();
            let (mut runner, now) = settled(&all, &mut world);
            game(true, &mut world);
            assert_eq!(runner.step(&all, &mut world, now, true), []);
            assert_eq!(runner.asks.len(), 1);
            assert_eq!(runner.asks[0].pc.as_deref(), Some(TV));
            assert_eq!(
                runner.asks[0].text,
                "Game started on TV-PC. Play Pad on TV-PC."
            );
            let before = now + Duration::from_secs(29);
            assert_eq!(runner.step(&all, &mut world, before, true), []);
            let after = now + Duration::from_secs(30);
            let done = runner.step(&all, &mut world, after, true);
            assert_eq!(done.len(), orders);
            assert!(runner.asks.is_empty());
        }
    }

    #[test]
    fn a_device_moved_by_hand_while_it_asks_stays() {
        let night = json!([{"kind": "time_between", "value": "20:00-23:00"}]);
        let all = follow(&json!({"on_time_out": "do", "only_if": night}));
        let ask = || {
            let mut world = world();
            world.time = Some((22 * 60, 3));
            let (mut runner, now) = settled(&all, &mut world);
            game(true, &mut world);
            assert_eq!(runner.step(&all, &mut world, now, true), []);
            assert_eq!(runner.asks.len(), 1);
            (world, runner, now + Duration::from_secs(30))
        };
        let (mut world, mut runner, later) = ask();
        assert_eq!(runner.step(&all, &mut world, later, true).len(), 1);

        let (mut world, mut runner, later) = ask();
        world.by_hand.insert(PAD.into());
        assert_eq!(runner.step(&all, &mut world, later, true), []);
        assert_eq!(runner.runs[0]["outcome"], "nothing");

        let (mut world, mut runner, _) = ask();
        world.time = Some((23 * 60, 3));
        let yes = runner.asks.remove(0);
        assert!(runner.answered(yes, &world).is_some(), "they decided");
        let (_, mut runner, later) = ask();
        assert_eq!(runner.step(&all, &mut world, later, true), []);
        assert_eq!(runner.runs[0]["outcome"], "conditions");
    }

    #[test]
    fn a_woken_pc_is_quiet_only_about_coming_on() {
        let body = json!({"name": "News", "ask": false,
                          "when": [{"kind": "pc_on"}, {"kind": "room_empty"}],
                          "do": [{"kind": "notify", "value": "News"}]});
        let mut config = Config::default();
        config.patch_automation("0000000a", &body).unwrap();
        let (world, now) = (world(), Instant::now());
        let mut runner = Runner::default();
        runner.quiet.push((TV.into(), now + QUIET_WAKE));
        for (kind, orders) in [("pc_on", 0), ("room_empty", 1)] {
            let event = Event {
                kind,
                pc: Some(TV.into()),
                ..Event::default()
            };
            let done = runner.happened(&config.automations, &event, &world, now);
            assert_eq!(done.len(), orders, "{kind}");
        }
    }

    #[test]
    fn a_battery_is_also_known_where_the_device_doesnt_play() {
        let last = |ago: u64| json!({"percent": 15, "ago_s": ago});
        let at = |battery: Value, connected: bool, ago: u64| {
            battery_of(&json!({"battery": battery, "connected": connected,
                               "last_battery": last(ago)}))
        };
        assert_eq!(at(json!(60), true, 5), Some(60));
        assert_eq!(at(Value::Null, true, 300), Some(15));
        assert_eq!(at(Value::Null, true, 3600), None, "from before it slept");
        assert_eq!(at(Value::Null, false, 5), None);
        assert_eq!(battery_of(&json!({"connected": true})), None);
    }

    #[test]
    fn whats_moved_by_hand_isnt_put_back_after_another_server_took_over() {
        let mut world = world();
        let before = PlayedBefore {
            computer: DESK.into(),
            by: "0000000a".into(),
            to: TV.into(),
        };
        world.before.insert(PAD.into(), before);
        let active = crate::automation::Active::default();
        let mut back = |set_to: &str, plays: bool, by_hand: bool| {
            world.devices.get_mut(PAD).unwrap().set_to = set_to.into();
            world.pcs.get_mut(TV).unwrap().plays = plays;
            world.by_hand = by_hand.then(|| PAD.to_owned()).into_iter().collect();
            active.put_back("0000000a", &world).len()
        };
        assert_eq!(back(TV, true, false), 1);
        assert_eq!(back("default", false, false), 1, "its PC plays none");
        assert_eq!(back("default", true, false), 0);
        assert_eq!(back(DESK, true, false), 0);
        assert_eq!(back(TV, true, true), 0);
    }

    #[test]
    fn a_notification_for_a_pc_that_is_off_is_shown_nowhere() {
        let shared = Shared::new(Config::default(), None, Arc::default());
        let mut world = world();
        world.pcs.get_mut(TV).unwrap().on = false;
        let order = |pc: &str| Order {
            automation: "0000000a".into(),
            name: "Say".into(),
            why: "Test".into(),
            todo: vec![Do::Notify {
                pc: Some(pc.into()),
                text: "Bed".into(),
            }],
            why_not: Vec::new(),
            event: Event::default(),
            undoing: false,
        };
        shared.run_order(&order(TV), &world);
        let said = shared.automations_status();
        assert_eq!(said["tells"], json!([]));
        assert_eq!(said["runs"][0]["outcome"], "failed");
        let text = said["runs"][0]["text"].as_str().unwrap().to_owned();
        assert!(text.contains("TV-PC is off"), "{text}");
        shared.run_order(&order(DESK), &world);
        assert_eq!(shared.automations_status()["tells"][0]["pc"], DESK);
    }

    #[test]
    fn it_runs_once_on_one_server_and_a_question_ends_with_the_game() {
        let all = follow(&json!({"ask": false}));
        let mut world = world();
        let (mut runner, now) = settled(&all, &mut world);
        game(true, &mut world);
        assert_eq!(runner.step(&all, &mut world, now, true).len(), 1);
        for on in [false, true] {
            game(on, &mut world);
            assert_eq!(runner.step(&all, &mut world, now, true), [], "it rests");
        }
        let (mut other, now) = settled(&all, &mut world);
        game(false, &mut world);
        other.step(&all, &mut world, now, false);
        game(true, &mut world);
        assert_eq!(other.step(&all, &mut world, now, false), []);

        let all = follow(&json!({}));
        game(false, &mut world);
        let (mut runner, now) = settled(&all, &mut world);
        game(true, &mut world);
        runner.step(&all, &mut world, now, true);
        game(false, &mut world);
        assert_eq!(runner.step(&all, &mut world, now, true), []);
        assert!(runner.asks.is_empty());
        assert_eq!(runner.runs[0]["outcome"], "over");
    }

    #[test]
    fn what_was_moved_goes_back_when_the_game_ends() {
        let all = follow(&json!({"ask": false}));
        let mut world = world();
        let (mut runner, now) = settled(&all, &mut world);
        game(true, &mut world);
        let orders = runner.step(&all, &mut world, now, true);
        let before = PlayedBefore {
            computer: "default".into(),
            by: "0000000a".into(),
            to: TV.into(),
        };
        world.before.insert(PAD.into(), before);
        world.devices.get_mut(PAD).unwrap().set_to = TV.into();
        let active = orders[0].event.active("Follow the game").unwrap();
        world.active.insert("0000000a".into(), active);
        assert_eq!(runner.step(&all, &mut world, now, true), []);
        game(false, &mut world);
        assert_eq!(runner.step(&all, &mut world, now, true), []);
        let orders = runner.step(&all, &mut world, now + OVER_AFTER, true);
        let devices = vec![PAD.to_owned()];
        assert_eq!(orders[0].todo, [Do::SendBack { devices }]);
        assert!(orders[0].undoing);

        // The game goes on: put back when it's turned off or removed, but
        // not in the first moments after a start.
        game(true, &mut world);
        let off = follow(&json!({"on": false}));
        for (all, why) in [(off, "turned off"), (BTreeMap::new(), "removed")] {
            let mut runner = Runner::default();
            assert_eq!(runner.step(&all, &mut world, now, true), []);
            let orders = runner.step(&all, &mut world, now + SETTLE, true);
            assert!(orders[0].why.contains(why) && orders[0].todo.len() == 1);
        }
    }

    #[test]
    fn what_automations_and_pcs_move_isnt_moved_by_hand() {
        let mut world = world();
        let mut runner = Runner::default();
        runner.see_hands(&world);
        // Another server's automation moves it, and it goes back.
        let before = PlayedBefore {
            computer: "default".into(),
            by: "0000000a".into(),
            to: TV.into(),
        };
        world.before.insert(PAD.into(), before);
        world.devices.get_mut(PAD).unwrap().set_to = TV.into();
        assert!(runner.see_hands(&world).is_empty());
        world.before.clear();
        world.devices.get_mut(PAD).unwrap().set_to = "default".into();
        assert!(runner.see_hands(&world).is_empty());
        // Its PC plays no devices, and does again.
        world.devices.get_mut(PAD).unwrap().set_to = TV.into();
        assert_eq!(runner.see_hands(&world), [PAD]);
        world.away.insert(TV.into(), BTreeSet::from([PAD.into()]));
        world.devices.get_mut(PAD).unwrap().set_to = "default".into();
        assert!(runner.see_hands(&world).is_empty());
        world.away.clear();
        world.devices.get_mut(PAD).unwrap().set_to = TV.into();
        assert!(runner.see_hands(&world).is_empty());
    }

    #[test]
    fn what_a_nodes_bluetooth_brings_about_sets_none_off() {
        let body = json!({"name": "Empty", "ask": false, "when": [{"kind": "room_empty"}],
                          "do": [{"kind": "notify", "value": "Empty"}]});
        let mut config = Config::default();
        config.patch_automation("0000000a", &body).unwrap();
        let (world, now) = (world(), Instant::now());
        let event = Event {
            kind: "room_empty",
            room: Some("0000000d".into()),
            ..Event::default()
        };
        let mut runner = Runner::default();
        runner.quiet.push(("room:0000000d".into(), now + QUIET));
        let mut happened = || {
            runner
                .happened(&config.automations, &event, &world, now)
                .len()
        };
        assert_eq!(happened(), 0);
        runner.quiet.clear();
        assert_eq!(
            runner
                .happened(&config.automations, &event, &world, now)
                .len(),
            1
        );
    }

    #[test]
    fn numbers_and_profiles_are_kept_in_the_settings_and_put_back() {
        const OTHER: &str = "28:CD:C1:00:00:A2";
        let shared = Shared::new(Config::default(), None, Arc::default());
        let body = json!({"name": "Swap", "buttons": {"A": "B"}});
        let swap = shared.add_button_profile(&body).unwrap()["id"].clone();
        let swap = swap.as_str().unwrap();
        shared.edit_settings_anyway(|c| {
            c.automations = follow(&json!({}));
            c.patch_device(PAD, &json!({"player": "2"})).unwrap();
            c.patch_device(OTHER, &json!({"player": "1"})).unwrap();
        });
        let start = shared.config().clone();
        let mut world = world();
        let devices = vec![PAD.to_owned()];
        let mut order = Order {
            automation: "0000000a".into(),
            name: "Follow".into(),
            why: "Test".into(),
            todo: vec![
                Do::Player {
                    device: PAD.into(),
                    number: "1".into(),
                },
                Do::Buttons {
                    devices,
                    profile: swap.into(),
                },
            ],
            event: Event {
                kind: "program_starts",
                pc: Some(TV.into()),
                program: Some("game.exe".into()),
                ..Event::default()
            },
            why_not: Vec::new(),
            undoing: false,
        };
        shared.run_order(&order, &world);
        let config = shared.config().clone();
        assert_eq!(config.device(PAD).player_at(DESK), "1");
        assert_eq!(config.device(OTHER).player_at(DESK), "auto");
        let text = toml::to_string_pretty(&config).unwrap();
        assert_eq!(Config::from_toml(&text).unwrap(), config);

        let active = &config.automations_active["0000000a"];
        world.devices.get_mut(PAD).unwrap().buttons_now = swap.into();
        let mut other = world.devices[PAD].clone();
        other.buttons_now.clear();
        world.devices.insert(OTHER.into(), other);
        order.todo = active.put_back("0000000a", &world);
        order.undoing = true;
        shared.run_order(&order, &world);
        assert_eq!(*shared.config(), start);
    }

    #[test]
    fn a_device_set_elsewhere_by_hand_is_left_alone() {
        let mut world = world();
        let mut runner = Runner::default();
        let now = Instant::now();
        runner.tracker.look(&world, now);
        assert!(runner.see_hands(&world).is_empty());
        world.devices.get_mut(PAD).unwrap().set_to = TV.into();
        assert_eq!(runner.see_hands(&world), [PAD]);
        assert!(runner.see_hands(&world).is_empty());
        assert!(runner.by_hand.contains(PAD), "until it sleeps");
        world.devices.get_mut(PAD).unwrap().connected = false;
        runner.tracker.look(&world, now);
        runner.tracker.look(&world, now + Duration::from_secs(11));
        runner.see_hands(&world);
        assert!(runner.by_hand.is_empty());
    }

    #[test]
    fn moving_and_sending_back_change_the_settings() {
        let shared = Shared::new(Config::default(), None, Arc::default());
        let own = shared.computers().own_id();
        shared.edit_settings_anyway(|c| {
            c.patch_device(PAD, &json!({"computer": TV})).unwrap();
        });
        let mut world = world();
        world.pcs.insert(own.clone(), Pc::default());
        let order = |todo| Order {
            automation: "0000000a".into(),
            name: "Couch".into(),
            why: "Test".into(),
            todo: vec![todo],
            why_not: Vec::new(),
            event: Event::default(),
            undoing: false,
        };
        let devices = vec![PAD.to_owned()];
        let play = Do::Play {
            devices: devices.clone(),
            pc: own.clone(),
        };
        shared.run_order(&order(play), &world);
        assert_eq!(shared.config().device(PAD).computer, "this");
        assert_eq!(shared.config().played_before[PAD].computer, TV);
        // Another one's, later: from where it plays now.
        let mut later = order(Do::Play {
            devices: devices.clone(),
            pc: DESK.into(),
        });
        later.automation = "0000000b".into();
        shared.run_order(&later, &world);
        assert_eq!(shared.config().played_before[PAD].computer, own);
        shared.edit_settings_anyway(|c| {
            c.played_before.get_mut(PAD).unwrap().computer = TV.into();
        });
        shared.run_order(&order(Do::SendBack { devices }), &world);
        assert_eq!(shared.config().device(PAD).computer, TV);
        assert!(shared.config().played_before.is_empty());
        let runs = shared.automations_status()["runs"].clone();
        assert_eq!(runs[0]["outcome"], "done");
        let gone = shared.answer_automation("0000000b", true, false);
        assert_eq!(gone.unwrap_err().status, 404);
    }

    #[test]
    fn the_tray_looks_only_for_what_automations_need() {
        let shared = Shared::new(Config::default(), None, Arc::default());
        assert_eq!(
            shared.programs_wanted(),
            json!({"programs": [], "full_screen": false, "list": false})
        );
        shared.edit_settings_anyway(|c| c.automations = follow(&json!({})));
        assert_eq!(shared.list_programs()["tray"], false);
        shared.programs_reported(&json!({"running": ["Game.exe"], "windows": [{"name": "a.exe"}]}));
        assert_eq!(shared.list_programs()["programs"][0]["name"], "a.exe");
        let wanted = shared.programs_wanted();
        assert_eq!(wanted["programs"], json!(["game.exe"]));
        assert_eq!(wanted["list"], true);
        let said = shared.automations_status();
        assert_eq!(said["programs"]["running"], json!(["game.exe"]));
        assert!(said["programs"].get("windows").is_none());
        let tried = json!({"name": "T", "when": [{"kind": "device_connects"}],
                           "do": [{"kind": "notify", "value": "Hello"}]});
        let tried = shared.try_automation(&tried).unwrap();
        assert_eq!(tried["do"], json!([]), "no device was ever seen");
        let tried = json!({"name": "T", "when": [{"kind": "time", "value": "20:00"}],
                           "only_if": [{"kind": "weekday", "value": "1,2,3,4,5,6,7"}],
                           "do": [{"kind": "notify", "value": "Hello"}]});
        let tried = shared.try_automation(&tried).unwrap();
        assert_eq!(tried["conditions"][0]["holds"], true, "the time is known");
    }
}
