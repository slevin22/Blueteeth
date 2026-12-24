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
//! did, so every tray and window sees it.
//!
//! **Programs are private:** the tray is told what to look for, and says
//! nothing of others, but while the window's list is open.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use log::{info, warn};
use serde_json::{json, Value};

use super::pairing::Refused;
use super::quick::new_id;
use super::time::rfc3339;
use super::Shared;
use super::{plays, settings::Config};
use crate::automation::{
    same_program, Automation, Device, Do, Event, Pc, PlayedBefore, Programs, Room, TimeOut,
    Tracker, World,
};
use crate::local_time::LocalClock;
use crate::quick_switch::Combination;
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
    /// What each did that can be put back, and isn't told from the settings.
    did: HashMap<String, Vec<Do>>,
    /// Since when what set one off has been over.
    over: HashMap<String, Instant>,
    /// Where each device is set to play, as last seen: another place since
    /// was chosen by hand.
    set_to: BTreeMap<String, String>,
    by_hand: BTreeSet<String>,
    /// PCs and nodes automations changed: what comes of it sets none off.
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

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// =============================================================================
// Helpers
// =============================================================================

fn refused(status: u16, text: impl Into<String>) -> Refused {
    Refused {
        status,
        text: text.into(),
    }
}

fn unknown() -> Refused {
    refused(404, "There's no such automation")
}

fn sentence(todo: &[Do], world: &World) -> String {
    let all: Vec<String> = todo.iter().map(|d| d.text(world)).collect();
    format!("{}.", all.join(". "))
}

fn strings(value: &Value) -> BTreeSet<String> {
    plays::list(value)
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_lowercase)
        .collect()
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

    /// Devices set to play elsewhere since the last look were moved by hand.
    fn see_hands(&mut self, world: &World) -> Vec<String> {
        let mut moved = Vec::new();
        for (address, device) in &world.devices {
            let before = self.set_to.insert(address.clone(), device.set_to.clone());
            if before.is_some_and(|b| b != device.set_to) {
                self.by_hand.insert(address.clone());
                moved.push(address.clone());
            }
        }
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
        orders.extend(self.over(all, world, now));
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
        let node_or_pc = [&event.pc, &event.device];
        let from_us = self
            .quiet
            .iter()
            .any(|(about, _)| node_or_pc.iter().any(|a| a.as_ref() == Some(about)));
        if from_us && !matches!(event.kind, "buttons" | "time") && !event.kind.contains("program") {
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
                let text = if why_not.is_empty() {
                    "Everything is so already.".to_owned()
                } else {
                    format!("{}.", why_not.join(". "))
                };
                self.note(id, &automation.name, &why, "nothing", &text);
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
            if automation.undo && !automation.lasts(world) {
                let text = "It was over before anybody answered.";
                self.note(&ask.automation, &ask.name, &why, "over", text);
            } else if now < ask.until {
                self.asks.push(ask);
            } else if ask.on_time_out == TimeOut::Do {
                orders.push(ask.order(world));
            } else {
                let text = format!("Nobody answered. {}", sentence(&ask.todo, world));
                self.note(&ask.automation, &ask.name, &why, "unanswered", &text);
            }
        }
        orders
    }

    /// What to put back of automations whose trigger is over.
    fn over(
        &mut self,
        all: &BTreeMap<String, Automation>,
        world: &World,
        now: Instant,
    ) -> Vec<Order> {
        let mut orders = Vec::new();
        for (id, automation) in all {
            if !automation.undo || automation.lasts(world) {
                self.over.remove(id);
                continue;
            }
            if now - *self.over.entry(id.clone()).or_insert(now) < OVER_AFTER {
                continue;
            }
            let mut todo = Vec::new();
            let moved: Vec<String> = world
                .before
                .iter()
                .filter(|(_, b)| b.by == *id)
                .map(|(a, _)| a.clone())
                .collect();
            if !moved.is_empty() {
                todo.push(Do::SendBack { devices: moved });
            }
            for done in self.did.remove(id).unwrap_or_default() {
                todo.extend(match done {
                    Do::Plays { pc, on } => Some(Do::Plays { pc, on: !on }),
                    Do::Bluetooth { node, on } => Some(Do::Bluetooth { node, on: !on }),
                    _ => None,
                });
            }
            // Told from the devices: it holds across a restart.
            for action in &automation.actions {
                if action.kind != "buttons" || action.value.is_empty() {
                    continue;
                }
                let devices = world.devices.iter();
                let devices: Vec<String> = devices
                    .filter(|(_, d)| d.buttons_now == action.value)
                    .map(|(a, _)| a.clone())
                    .collect();
                if !devices.is_empty() {
                    let profile = String::new();
                    todo.push(Do::Buttons { devices, profile });
                }
            }
            if !todo.is_empty() {
                orders.push(Order {
                    automation: id.clone(),
                    name: automation.name.clone(),
                    why: "It is over".to_owned(),
                    todo,
                    undoing: true,
                });
            }
        }
        self.over.retain(|id, _| all.contains_key(id));
        self.did.retain(|id, _| all.contains_key(id));
        orders
    }
}

impl Ask {
    fn order(self, world: &World) -> Order {
        Order {
            why: self.event.text(world),
            automation: self.automation,
            name: self.name,
            todo: self.todo,
            undoing: false,
        }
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
        let world = self.world();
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
            programs: Programs {
                running: strings(&body["running"]),
                full_screen: strings(&body["full_screen"]),
            },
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
            .map(
                |r| json!({ "running": r.programs.running, "full_screen": r.programs.full_screen }),
            );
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
    /// Whether this server runs the automations of the cluster: the one that
    /// chooses rooms.
    #[must_use]
    pub fn runs_automations(&self) -> bool {
        !crate::role::is_client() && self.computers().room_chooser().is_none()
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
        let all = self.config().automations.clone();
        if all.is_empty() && self.config().played_before.is_empty() {
            *lock(&self.automation.runner) = Runner::default();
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
        let (orders, by_hand) = {
            let mut runner = lock(&self.automation.runner);
            let moved = runner.see_hands(&world);
            world.by_hand.clone_from(&runner.by_hand);
            (runner.step(&all, &mut world, Instant::now(), runs), moved)
        };
        // Moved by hand: there's no going back to where it was before.
        if runs && by_hand.iter().any(|a| world.before.contains_key(a)) {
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
        let mut world = World {
            before: config.played_before.clone(),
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
                plays,
                set_to,
                battery: d["battery"].as_u64().and_then(|b| u8::try_from(b).ok()),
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
                programs: programs.filter(Value::is_object).map(|p| Programs {
                    running: strings(&p["running"]),
                    full_screen: strings(&p["full_screen"]),
                }),
            };
            world.pcs.insert(id, pc);
        }
        for (id, room) in &config.rooms {
            let room = Room {
                name: room.name.clone(),
                pc: config.room_pc(id).map(str::to_owned),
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
        for one in &order.todo {
            match self.run_one(order, one, world) {
                Ok(()) => done.push(one.clone()),
                Err(why) => failed.push(format!("{}: {}", one.text(world), why.text)),
            }
        }
        self.presentation_changed();
        self.state_changed();
        let own = self.computers().own_id();
        let config = self.config().clone();
        let mut runner = lock(&self.automation.runner);
        // What changed now was no hand's doing.
        for (address, set_to) in &mut runner.set_to {
            let set = config.device(address).computer;
            *set_to = if set == crate::computers::THIS {
                own.clone()
            } else {
                set
            };
        }
        let mut text = if done.is_empty() {
            String::new()
        } else {
            sentence(&done, world)
        };
        if !order.undoing {
            let kept = runner.did.entry(order.automation.clone()).or_default();
            kept.extend(done);
        }
        for why in &failed {
            text = format!("{text} {why}.").trim().to_owned();
        }
        let outcome = match (failed.is_empty(), order.undoing) {
            (false, _) => "failed",
            (true, true) => "undone",
            (true, false) => "done",
        };
        runner.note(&order.automation, &order.name, &order.why, outcome, &text);
    }

    fn run_one(&self, order: &Order, one: &Do, world: &World) -> Result<(), Refused> {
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
                        // Moved twice, it goes back to where it first was.
                        c.played_before
                            .entry(address.clone())
                            .or_insert(PlayedBefore {
                                computer: set,
                                by: String::new(),
                            })
                            .by
                            .clone_from(&order.automation);
                        c.patch_device(address, &patch)?;
                    }
                    Ok(())
                })?;
            }
            Do::SendBack { devices } => {
                self.edit_settings(|c| {
                    for address in devices {
                        if let Some(before) = c.played_before.remove(address) {
                            let patch = json!({ "computer": named(&before.computer) });
                            c.patch_device(address, &patch)?;
                        }
                    }
                    Ok(())
                })?;
            }
            Do::Player { device, number } => {
                // With more PCs, only on the one it plays on.
                let at = world.devices.get(device).and_then(|d| d.plays.clone());
                let patch = match at.filter(|_| world.pcs.len() > 1) {
                    Some(pc) => json!({ "player_on": { pc: number } }),
                    None => json!({ "player": number }),
                };
                self.edit_settings(|c| c.patch_device(device, &patch))?;
            }
            Do::Buttons { devices, profile } => {
                let patch = json!({ "buttons_now": profile });
                self.edit_settings(|c| {
                    devices
                        .iter()
                        .try_for_each(|a| c.patch_device(a, &patch).map(|_| ()))
                })?;
            }
            Do::Plays { pc, on } => {
                self.set_server_plays(pc, *on)?;
                if *on && self.config().moved_away.contains_key(pc) {
                    self.bring_back(pc, true)?;
                }
            }
            Do::Wake { pc } => {
                quiet(pc, QUIET_WAKE);
                let cards = self.config().server_cards.get(pc).cloned();
                let cards = cards.unwrap_or_default();
                crate::wake::wake(&cards).map_err(|e| refused(500, e.to_string()))?;
            }
            Do::Bluetooth { node, on } => {
                let state = self.recent_state();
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
                if let Some(holder) = holder {
                    let path = format!("/api/v1/nodes/{node}/bluetooth");
                    self.ask_server(holder, "POST", &path, &json!({ "enabled": on }))?;
                }
            }
            Do::Notify { pc, text } => {
                let id = new_id()?;
                let on = |pc: &String| world.pcs.get(pc).is_some_and(|p| p.on);
                lock(&self.automation.runner).tells.push(Tell {
                    id,
                    pc: pc.clone().filter(on),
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
        let world = self.world();
        if yes {
            self.run_order(&ask.order(&world), &world);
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
        if crate::role::is_client() {
            if !self.computers().ask_quick(id, address) {
                warn!("{id}: no server is connected to run it");
            }
            return;
        }
        if let Some(server) = self.computers().room_chooser() {
            self.computers().ask_quick_of(&server, id, address);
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
        runner.step(&all, &mut world, now, true);
        let before = PlayedBefore {
            computer: "default".into(),
            by: "0000000a".into(),
        };
        world.before.insert(PAD.into(), before);
        assert_eq!(runner.step(&all, &mut world, now, true), []);
        game(false, &mut world);
        assert_eq!(runner.step(&all, &mut world, now, true), []);
        let orders = runner.step(&all, &mut world, now + OVER_AFTER, true);
        let devices = vec![PAD.to_owned()];
        assert_eq!(orders[0].todo, [Do::SendBack { devices }]);
        assert!(orders[0].undoing);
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
            undoing: false,
        };
        let devices = vec![PAD.to_owned()];
        let play = Do::Play {
            devices: devices.clone(),
            pc: own,
        };
        shared.run_order(&order(play), &world);
        assert_eq!(shared.config().device(PAD).computer, "this");
        assert_eq!(shared.config().played_before[PAD].computer, TV);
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
    }
}
