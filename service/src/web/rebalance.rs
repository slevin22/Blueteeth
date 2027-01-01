//! Rebalancing (docs/clustering.md, "Rebalance"): Wi-Fi nodes without a home
//! server move, while nothing is connected to them, to the server that suits
//! them best: one that isn't on Wi-Fi itself, if there is any, as everything
//! would go through the air twice; of those the one their devices play on most, then one that is online
//! most, then the one with the fewest nodes. A console's node goes where the
//! nodes are that the controllers played on it connect through.
//!
//! The server that chooses rooms does it for the cluster
//! ([`crate::computers::Computers::room_chooser`]). It notes every minute
//! where each node's devices play and which servers are online, and shares
//! that, so another server can go on with it:
//!
//! ```text
//! rebalance/day/<day % 31> = {"day": 20817, "all": 1440, "on": {"RC…": 1210},
//!                             "play": {"<node>": {"RC…": 95}}}
//! rebalance/moved/<node>   = {"at": <Unix ms>, "to": "RC…", "ok": true}
//! rebalance/ask            = <Unix ms>, set by "Rebalance now"
//! ```
//!
//! A node moves the way it goes to a home server, which it only has for the
//! move: `rebalance.moving` in the choosing server's status says where to. The
//! others then let it go. A server from before this would take it back, so
//! nothing moves until every server knows it.
//!
//! - `POST /api/v1/rebalance` looks at every node now.
//! - The state's `rebalance`, for an administrator: `{"moving": {"serial",
//!   "to"}, "checking", "last": {"at", "by_hand", "moved": [{"serial", "to",
//!   "ok"}]}, "too_old": [name, …], "on_wifi": [name, …]}`.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use log::{info, warn};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::pairing::{refused, Refused};
use super::time::rfc3339;
use super::{plays, Shared};
use crate::computers::is_computer_id;
use crate::computers::sharing::now_ms;

// =============================================================================
// Constants
// =============================================================================

/// Shared items, one per day of the last [`DAYS`].
const DAY: &str = "rebalance/day/";
/// Shared items, one per node that was moved: when and where to.
const MOVED: &str = "rebalance/moved/";
/// The shared item that asks for a look at every node now.
const ASK: &str = "rebalance/ask";

/// How many days count.
const DAYS: u64 = 31;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// How often it looks at who is connected.
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// How often that is counted: one count is a minute.
const COUNT_EVERY: Duration = Duration::from_secs(60);
/// How often the counts are shared; a server that stops loses that much.
const SHARE_EVERY: Duration = Duration::from_secs(600);
/// How often it looks for nodes to move.
const PASS_EVERY: Duration = Duration::from_secs(3600);
/// How long nothing was connected to a node that may be moved.
const IDLE_FOR: Duration = Duration::from_secs(15 * 60);
/// How long a move may take. The server that let the node go takes it back
/// after 30 s if it calls there.
const MOVE_FOR: Duration = Duration::from_secs(75);
/// How often this server looks whether it's on Wi-Fi itself.
const CARDS_EVERY: Duration = Duration::from_secs(60);
/// A node moved less than this ago isn't moved again by itself.
const REST_MS: u64 = DAY_MS;
/// Nor to a server it couldn't reach less than this ago.
const FAILED_MS: u64 = 7 * DAY_MS;

/// Less play than this on one server than on another isn't clearly less.
const PLAY_MARGIN: u32 = 60;
/// Nor is a share of the time online this close.
const ONLINE_MARGIN: f64 = 0.2;
/// Time online counts once it was watched for a day.
const WATCHED_ENOUGH: u32 = 24 * 60;

// =============================================================================
// Types
// =============================================================================

/// What was counted on one day, in minutes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Day {
    /// Days since 1970.
    day: u64,
    /// How long somebody watched.
    all: u32,
    /// How long each server was online meanwhile.
    on: BTreeMap<String, u32>,
    /// By node: how long its devices played on each server.
    play: BTreeMap<String, BTreeMap<String, u32>>,
}

impl Day {
    fn add(&mut self, other: &Self) {
        self.all = self.all.saturating_add(other.all);
        add_up(&mut self.on, &other.on);
        for (node, play) in &other.play {
            add_up(self.play.entry(node.clone()).or_default(), play);
        }
    }

    /// The share of the time `server` was online, once it was watched enough.
    fn online(&self, server: &str) -> Option<f64> {
        let on = self.on.get(server).copied().unwrap_or(0);
        (self.all >= WATCHED_ENOUGH).then(|| f64::from(on) / f64::from(self.all))
    }
}

fn add_up(to: &mut BTreeMap<String, u32>, from: &BTreeMap<String, u32>) {
    for (key, minutes) in from {
        let sum = to.entry(key.clone()).or_default();
        *sum = sum.saturating_add(*minutes);
    }
}

/// A node a server of the cluster holds now.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Held {
    serial: String,
    /// The server.
    by: String,
    wifi: bool,
    /// On Wi-Fi with no home server, and nobody updating it.
    may_move: bool,
    /// It has a home server: it stays there.
    has_home: bool,
    /// Something is connected to it, or plays on its console.
    in_use: bool,
}

/// A move that is going on.
#[derive(Debug, Clone)]
struct Move {
    serial: String,
    to: String,
    since: Instant,
}

/// What only the thread that moves nodes uses.
#[derive(Default)]
struct Runner {
    /// The [`ASK`] item when it last looked.
    asked: Option<Option<Value>>,
    looked: Option<Instant>,
    counted: Option<Instant>,
    shared: Option<Instant>,
    passed: Option<Instant>,
    /// Counted, not shared yet.
    count: Day,
    /// Since when nothing is connected to a node.
    idle: HashMap<String, Instant>,
    /// The nodes still to look at in this pass.
    queue: VecDeque<String>,
    by_hand: bool,
    moving: Option<Move>,
    /// What this pass has moved.
    moved: Vec<Value>,
}

/// What it says of itself: the `rebalance` of the status.
#[derive(Debug, Clone, Default)]
struct Said {
    moving: Option<(String, String)>,
    checking: bool,
    last: Value,
}

/// What [`Shared`] keeps of it. `runner` is never waited for by anything
/// that the thread holding it calls.
#[derive(Default)]
pub(super) struct Rebalance {
    runner: Mutex<Runner>,
    said: Mutex<Said>,
    /// Whether this server is on Wi-Fi itself, and when it looked.
    on_wifi: Mutex<Option<(bool, Instant)>>,
}

// =============================================================================
// Helpers
// =============================================================================

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The days of `items` that count on `today`, added up.
fn history<'a>(items: impl Iterator<Item = &'a Value>, today: u64) -> Day {
    let mut sum = Day::default();
    for item in items {
        let Ok(day) = Day::deserialize(item) else {
            continue;
        };
        // One from tomorrow is of a server whose clock is a little ahead.
        if day.day + DAYS > today && day.day <= today + 1 {
            sum.add(&day);
        }
    }
    sum
}

/// The server a node at `now_at` should move to, of the `servers` it can be
/// on, each with how many nodes it has; `None` if it's well where it is.
///
/// Each question leaves only the servers that are as good as the best, or
/// nearly, so a node isn't moved for next to nothing, nor back again.
fn better(
    now_at: &str,
    servers: &BTreeMap<String, usize>,
    played: Option<&BTreeMap<String, u32>>,
    seen: &Day,
) -> Option<(String, &'static str)> {
    let mut left: Vec<&String> = servers.keys().collect();
    let mut why = "it has fewer nodes";
    let here = |left: &[&String]| left.iter().any(|s| *s == now_at);

    let minutes = |s: &str| played.and_then(|p| p.get(s)).copied().unwrap_or(0);
    let most = left.iter().map(|s| minutes(s)).max()?;
    let total: u32 = left.iter().map(|s| minutes(s)).sum();
    let enough = most.saturating_sub(PLAY_MARGIN.max(total / 5));
    left.retain(|s| minutes(s) >= enough);
    if !here(&left) {
        why = "its devices play there most";
    }

    let online = |s: &str| seen.online(s).unwrap_or(1.0);
    let best = left.iter().map(|s| online(s)).fold(0.0, f64::max);
    let was_here = here(&left);
    left.retain(|s| online(s) >= best - ONLINE_MARGIN);
    if was_here && !here(&left) {
        why = "that server is online more";
    }

    let count = |s: &str| servers.get(s).copied().unwrap_or(0);
    let to = left.iter().min_by_key(|s| (count(s), s.as_str()))?;
    // One more there and one less here must still be better.
    (!here(&left) || count(to) + 2 <= count(now_at)).then(|| ((*to).clone(), why))
}

/// The `servers` without those `on_wifi`, unless there is no other.
fn wired_first(
    mut servers: BTreeMap<String, usize>,
    on_wifi: &BTreeSet<String>,
) -> BTreeMap<String, usize> {
    if servers.keys().any(|id| !on_wifi.contains(id)) {
        servers.retain(|id, _| !on_wifi.contains(id));
    }
    servers
}

/// Whether this computer's only way to the network is Wi-Fi. One that has a
/// cable too is not on Wi-Fi.
fn only_on_wifi() -> bool {
    let cards = crate::discovery::lan_cards();
    #[cfg(windows)]
    let wifi =
        |(_, index): &(String, Option<u32>)| index.is_some_and(blueteeth_platform::card::is_wifi);
    #[cfg(not(windows))]
    let known = crate::wifi_scan::wifi_interfaces(std::path::Path::new("/sys/class/net"));
    #[cfg(not(windows))]
    let wifi = |(name, _): &(String, Option<u32>)| known.contains(name);
    !cards.is_empty() && cards.iter().all(wifi)
}

/// Whether what was last noted of a node (`noted`, a [`MOVED`] item) keeps it
/// from moving by itself: `to` a server, or anywhere.
fn rests(noted: Option<&Value>, to: Option<&str>, now_ms: u64) -> bool {
    let Some(noted) = noted else { return false };
    // A time ahead of this clock is just now.
    let ago = now_ms.saturating_sub(noted["at"].as_u64().unwrap_or(0));
    let failed = noted["ok"] == false && to.is_some_and(|to| noted["to"] == to);
    ago < REST_MS || (failed && ago < FAILED_MS)
}

/// The nodes in the window's `state`, on the server `own`. `homes`: those
/// with a home server.
fn held(state: &Value, own: &str, homes: &BTreeSet<String>) -> Vec<Held> {
    let mut in_use: BTreeSet<String> = BTreeSet::new();
    for device in plays::list(&state["devices"]) {
        let Some(at) = plays::plays_at(device, own) else {
            continue; // not connected
        };
        in_use.extend(place_node(state, &at));
        in_use.extend(node_of(device).map(str::to_owned));
    }
    plays::list(&state["nodes"])
        .iter()
        .filter(|n| n["plugged_in"] == true)
        .filter_map(|n| {
            let serial = n["serial"].as_str().filter(|s| !is_computer_id(s))?;
            let wifi = n["link"] == "wifi";
            let updating = n["update"]["state"].as_str();
            let updating =
                updating.is_some_and(|s| ["sending", "verifying", "restarting"].contains(&s));
            Some(Held {
                serial: serial.to_owned(),
                by: n["held_by"]["id"].as_str().unwrap_or(own).to_owned(),
                wifi,
                may_move: wifi && !updating && !homes.contains(serial),
                has_home: homes.contains(serial),
                in_use: in_use.contains(serial),
            })
        })
        .collect()
}

/// The node of the console or TV box that `at` is ([`plays::plays_at`]).
fn place_node(state: &Value, at: &str) -> Option<String> {
    if let Some(serial) = crate::console::node_of(at) {
        return Some(serial.to_owned());
    }
    let id = crate::tvs::tv_of(at)?;
    let tv = plays::list(&state["tvs"]).iter().find(|t| t["id"] == id)?;
    let node = tv["node"].as_str().filter(|node| !node.is_empty());
    node.map(str::to_owned)
}

/// The node a `device` of the state is connected through, whichever server
/// holds it.
fn node_of(device: &Value) -> Option<&str> {
    let via = device["via"]["node"].as_str();
    via.or_else(|| device["node"].as_str())
}

/// Counts one minute: the servers `online`, and where the devices of the
/// `state` play. For a console's node, that is the servers holding the nodes
/// its players connect through. Those nodes follow the console instead only
/// if it has a home: else each would go where the other was.
fn count(day: &mut Day, state: &Value, online: &BTreeSet<String>, own: &str, nodes: &[Held]) {
    let mut minute = Day {
        all: 1,
        on: online.iter().map(|s| (s.clone(), 1)).collect(),
        ..Day::default()
    };
    for device in plays::list(&state["devices"]) {
        let (Some(node), Some(at)) = (node_of(device), plays::plays_at(device, own)) else {
            continue;
        };
        if is_computer_id(node) {
            continue; // a phone: no node to move
        }
        let find = |serial: &str| nodes.iter().find(|n| n.serial == serial);
        let place = place_node(state, &at);
        let (node, at) = match place.as_deref() {
            None => (node, Some(&at)),
            // Straight to the console's node: every server is as good.
            Some(console) if console == node => continue,
            Some(console) => match find(console) {
                Some(it) if it.has_home => (node, Some(&it.by)),
                _ => (console, find(node).map(|n| &n.by)),
            },
        };
        let Some(at) = at.filter(|at| online.contains(*at)) else {
            continue;
        };
        let play = minute.play.entry(node.to_owned()).or_default();
        *play.entry(at.clone()).or_default() += 1;
    }
    day.add(&minute);
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// The server node `serial` is being moved to, if it is.
    #[must_use]
    pub fn rebalanced_to(&self, serial: &str) -> Option<String> {
        let Some(chooser) = self.computers().room_chooser() else {
            let said = lock(&self.rebalance.said);
            let moving = said.moving.as_ref().filter(|(s, _)| s == serial);
            return moving.map(|(_, to)| to.clone());
        };
        let status = self.computers().status_of(&chooser)?;
        let moving = &status["rebalance"]["moving"];
        let to = moving["to"].as_str().filter(|_| moving["serial"] == serial);
        to.map(str::to_owned)
    }

    /// The `rebalance` of this server's status. Being there says that this
    /// version knows it.
    #[must_use]
    pub(super) fn rebalance_status(&self) -> Value {
        let said = lock(&self.rebalance.said).clone();
        let moving = said.moving;
        json!({
            "moving": moving.map(|(serial, to)| json!({ "serial": serial, "to": to })),
            "checking": said.checking,
            "last": said.last,
            "on_wifi": self.is_on_wifi(),
        })
    }

    /// The state's `rebalance`; null outside a cluster and on a client.
    #[must_use]
    pub(super) fn rebalance_json(&self) -> Value {
        if crate::role::is_client() || !self.computers().has_other_servers() {
            return Value::Null;
        }
        let mut json = match self.computers().room_chooser() {
            Some(id) => {
                let status = self.computers().status_of(&id);
                status.map_or(Value::Null, |s| s["rebalance"].clone())
            }
            None => self.rebalance_status(),
        };
        if !json.is_object() {
            json = json!({ "moving": null, "checking": false, "last": null });
        }
        json["too_old"] = json!(self.servers_too_old());
        let hub = self.computers();
        let on_wifi = self.servers_on_wifi();
        let names = on_wifi.iter().filter_map(|id| {
            (*id == hub.own_id())
                .then(|| hub.this_shown())
                .or_else(|| hub.name_of(id))
        });
        json["on_wifi"] = names.collect();
        json
    }

    fn is_on_wifi(&self) -> bool {
        lock(&self.rebalance.on_wifi).is_some_and(|(on, _)| on)
    }

    /// The servers that are on Wi-Fi themselves. One of a version that doesn't
    /// say so isn't among them.
    fn servers_on_wifi(&self) -> BTreeSet<String> {
        let others = self.computers().remote_status().into_iter();
        let others = others
            .filter(|(id, _, s)| {
                s["rebalance"]["on_wifi"] == true && !self.computers().is_client(id)
            })
            .map(|(id, ..)| id);
        let own = self.is_on_wifi().then(|| self.computers().own_id());
        others.chain(own).collect()
    }

    /// `POST /api/v1/rebalance`: has the server that moves nodes look at all
    /// of them now.
    ///
    /// # Errors
    /// [`Refused`]: 409 if there is nothing to move between, or it's at it.
    pub fn rebalance_now(&self) -> Result<Value, Refused> {
        if crate::role::is_client() {
            return Err(refused(409, "This PC is a client. Do it on a server"));
        }
        let now = self.rebalance_json();
        if now.is_null() {
            return Err(refused(409, "There is no other server to move nodes to"));
        }
        let old = self.servers_too_old();
        if !old.is_empty() {
            let text = format!("Upgrade Blueteeth first on {}", old.join(", "));
            return Err(refused(409, text));
        }
        if now["checking"] == true {
            return Err(refused(409, "It's looking at the nodes already"));
        }
        self.publish_rebalance(ASK, json!(now_ms()));
        info!("window: rebalance the nodes now");
        Ok(json!({ "asked": true }))
    }

    /// Counts, and moves nodes; called once a second.
    pub fn rebalance_tick(&self, now: Instant, now_ms: u64) {
        let looked = *lock(&self.rebalance.on_wifi);
        if looked.is_none_or(|(_, at)| now.saturating_duration_since(at) >= CARDS_EVERY) {
            let on = only_on_wifi();
            *lock(&self.rebalance.on_wifi) = Some((on, now));
            if looked.is_some_and(|(before, _)| before != on) {
                self.state_changed();
            }
        }
        let sharing = self.computers().sharing();
        if !sharing.started() || sharing.adopting() {
            return;
        }
        let mut runner = lock(&self.rebalance.runner);
        let ask = sharing.get(ASK);
        let before = runner.asked.replace(ask.clone());
        let asked = ask.is_some() && before.is_some_and(|before| before != ask);
        if self.computers().room_chooser().is_some() || !self.computers().has_other_servers() {
            // Another server does it, or nobody need.
            *runner = Runner {
                asked: runner.asked.take(),
                ..Runner::default()
            };
            *lock(&self.rebalance.said) = Said::default();
            return;
        }
        let due = |last: Option<Instant>, every| {
            last.is_none_or(|at| now.saturating_duration_since(at) >= every)
        };
        if !asked && !due(runner.looked, LOOK_EVERY) {
            return;
        }
        runner.looked = Some(now);

        let state = self.recent_state();
        let own = self.computers().own_id();
        let (homes, on) = {
            let config = self.config();
            let homes = config.nodes.iter().filter(|(_, n)| n.home.is_some());
            let homes: BTreeSet<String> = homes.map(|(s, _)| s.clone()).collect();
            (homes, config.settings.network.rebalance)
        };
        let nodes = held(&state, &own, &homes);
        let online: BTreeSet<String> = self
            .computers()
            .remote_status()
            .into_iter()
            .map(|(id, _, _)| id)
            .filter(|id| !self.computers().is_client(id))
            .chain([own.clone()])
            .collect();
        for node in &nodes {
            if node.in_use {
                runner.idle.remove(&node.serial);
            } else {
                runner.idle.entry(node.serial.clone()).or_insert(now);
            }
        }
        runner
            .idle
            .retain(|s, _| nodes.iter().any(|n| n.serial == *s));

        let today = now_ms / DAY_MS;
        if runner.count.day != today {
            self.share_count(&mut runner);
            runner.count.day = today;
        }
        if due(runner.counted, COUNT_EVERY) {
            // Not the first look: a minute hasn't passed.
            if runner.counted.is_some() {
                count(&mut runner.count, &state, &online, &own, &nodes);
            }
            runner.counted = Some(now);
        }
        if due(runner.shared, SHARE_EVERY) {
            self.share_count(&mut runner);
            runner.shared = Some(now);
        }

        self.follow_move(&mut runner, &nodes, now, now_ms);
        runner.passed.get_or_insert(now); // the first look is in an hour
        let by_itself = on && due(runner.passed, PASS_EVERY);
        if runner.moving.is_none() && runner.queue.is_empty() && (asked || by_itself) {
            runner.passed = Some(now);
            runner.by_hand = asked;
            runner.moved.clear();
            if self.servers_too_old().is_empty() {
                runner.queue = nodes.iter().map(|n| n.serial.clone()).collect();
                lock(&self.rebalance.said).checking = true;
            }
        }
        if runner.moving.is_none() && lock(&self.rebalance.said).checking {
            self.look_at_next(&mut runner, &nodes, &online, now, now_ms);
        }
    }

    /// Whether the move that goes on has ended.
    fn follow_move(&self, runner: &mut Runner, nodes: &[Held], now: Instant, now_ms: u64) {
        let Some(going) = runner.moving.clone() else {
            return;
        };
        let there = nodes
            .iter()
            .any(|n| n.serial == going.serial && n.by == going.to);
        if !there && now.saturating_duration_since(going.since) < MOVE_FOR {
            return;
        }
        let Move { serial, to, .. } = going;
        if there {
            info!("rebalance: node {serial} is at its new server now");
        } else {
            warn!("rebalance: node {serial} didn't reach the server it was sent to");
        }
        runner.moving = None;
        lock(&self.rebalance.said).moving = None;
        let noted = json!({ "at": now_ms, "to": to, "ok": there });
        self.publish_rebalance(&format!("{MOVED}{serial}"), noted);
        let moved = json!({ "serial": serial, "to": to, "ok": there });
        runner.moved.push(moved);
        self.state_changed();
    }

    /// Moves the next node of the pass that is better off elsewhere, or ends
    /// the pass.
    fn look_at_next(
        &self,
        runner: &mut Runner,
        nodes: &[Held],
        online: &BTreeSet<String>,
        now: Instant,
        now_ms: u64,
    ) {
        let hub = self.computers();
        let mut servers: BTreeMap<String, usize> = BTreeMap::new();
        for id in online.iter().filter(|id| hub.takes_wifi_nodes(id)) {
            let has = nodes.iter().filter(|n| n.wifi && n.by == **id).count();
            servers.insert(id.clone(), has);
        }
        let on_wifi = self.servers_on_wifi();
        let servers = wired_first(servers, &on_wifi);
        let items = hub.sharing().under(DAY);
        let mut seen = history(items.iter().map(|(_, item)| item), now_ms / DAY_MS);
        seen.add(&runner.count);

        while let Some(serial) = runner.queue.pop_front() {
            let node = nodes.iter().find(|n| n.serial == serial);
            let Some(node) = node.filter(|n| n.may_move && !n.in_use) else {
                continue;
            };
            let noted = hub.sharing().get(&format!("{MOVED}{serial}"));
            let idle = runner.idle.get(&serial);
            let idle = idle.map_or(Duration::ZERO, |at| now.saturating_duration_since(*at));
            if !runner.by_hand && (idle < IDLE_FOR || rests(noted.as_ref(), None, now_ms)) {
                continue;
            }
            let Some((to, why)) = better(&node.by, &servers, seen.play.get(&serial), &seen) else {
                continue;
            };
            if !runner.by_hand && rests(noted.as_ref(), Some(&to), now_ms) {
                continue;
            }
            let off_wifi = on_wifi.contains(&node.by) && !on_wifi.contains(&to);
            let why = if off_wifi {
                "its server is on Wi-Fi itself"
            } else {
                why
            };
            let name = hub.name_of(&to).unwrap_or_else(|| to.clone());
            info!("rebalance: node {serial} moves to {name}: {why}");
            lock(&self.rebalance.said).moving = Some((serial.clone(), to.clone()));
            runner.moving = Some(Move {
                serial,
                to,
                since: now,
            });
            self.state_changed();
            return;
        }
        let last = json!({
            "at": rfc3339(SystemTime::now()),
            "by_hand": runner.by_hand,
            "moved": std::mem::take(&mut runner.moved),
        });
        {
            let mut said = lock(&self.rebalance.said);
            said.checking = false;
            said.last = last;
        }
        self.state_changed();
    }

    /// Adds what was counted to the day's shared item.
    fn share_count(&self, runner: &mut Runner) {
        let day = runner.count.day;
        let counted = std::mem::take(&mut runner.count);
        runner.count.day = day;
        if counted.all == 0 {
            return;
        }
        let key = format!("{DAY}{}", day % DAYS);
        let before = self.computers().sharing().get(&key);
        let before = before.and_then(|item| Day::deserialize(item).ok());
        // Else it's from a month ago.
        let mut sum = before.filter(|d| d.day == day).unwrap_or_default();
        sum.day = day;
        sum.add(&counted);
        self.publish_rebalance(&key, json!(sum));
    }

    /// The names of the linked servers that don't know this yet.
    fn servers_too_old(&self) -> Vec<String> {
        self.computers()
            .remote_status()
            .into_iter()
            .filter(|(id, _, s)| !s["rebalance"].is_object() && !self.computers().is_client(id))
            .map(|(_, name, _)| name)
            .collect()
    }

    fn publish_rebalance(&self, key: &str, value: Value) {
        let parts = self.computers().sharing().set(key, Some(value));
        self.computers().share_out(&parts, None);
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::web::model::Link;
    use crate::web::settings::Config;

    const TV: &str = "RC0000000000000A";
    const DESK: &str = "RC0000000000000B";
    const LAPTOP: &str = "RC0000000000000C";
    const NODE: &str = "2307530000006681";
    const OTHER: &str = "2307530000006682";
    const TODAY: u64 = 20_817;

    fn map<V: Copy>(all: &[(&str, V)]) -> BTreeMap<String, V> {
        all.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect()
    }

    fn watched(on: &[(&str, u32)]) -> Day {
        Day {
            all: 10_000,
            on: map(on),
            ..Day::default()
        }
    }

    fn goes(
        at: &str,
        servers: &[(&str, usize)],
        played: &[(&str, u32)],
        seen: &Day,
    ) -> Option<String> {
        better(at, &map(servers), Some(&map(played)), seen).map(|(to, _)| to)
    }

    #[test]
    fn play_counts_first_then_time_online_then_the_number_of_nodes() {
        let seen = watched(&[(TV, 10_000), (DESK, 3_000), (LAPTOP, 9_500)]);
        let even = [(TV, 1), (DESK, 1), (LAPTOP, 1)];
        // Played on most, though it's the least online and has the most nodes.
        let busy = [(TV, 0), (DESK, 5), (LAPTOP, 0)];
        let to = goes(TV, &busy, &[(DESK, 600), (TV, 100)], &seen);
        assert_eq!(to.as_deref(), Some(DESK));
        // Never played on: to one that is online more, of those the emptiest.
        let to = goes(DESK, &[(TV, 3), (DESK, 1), (LAPTOP, 2)], &[], &seen);
        assert_eq!(to.as_deref(), Some(LAPTOP));
        // As good as each other: to spread them out.
        let to = goes(TV, &[(TV, 3), (LAPTOP, 1)], &[], &seen);
        assert_eq!(to.as_deref(), Some(LAPTOP));
        assert_eq!(goes(TV, &even, &[], &seen), None);
    }

    #[test]
    fn a_server_on_wifi_is_used_only_if_there_is_no_other() {
        let seen = watched(&[(TV, 10_000), (DESK, 10_000), (LAPTOP, 10_000)]);
        let all = map(&[(TV, 4), (DESK, 1), (LAPTOP, 0)]);
        let played = map(&[(LAPTOP, 5_000), (TV, 900)]);
        let wifi = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
        let to = |at: &str, on_wifi: &[&str]| {
            let servers = wired_first(all.clone(), &wifi(on_wifi));
            better(at, &servers, Some(&played), &seen).map(|(to, _)| to)
        };
        assert_eq!(to(TV, &[]).as_deref(), Some(LAPTOP), "played on most");
        assert_eq!(to(LAPTOP, &[LAPTOP]).as_deref(), Some(TV));
        assert_eq!(to(TV, &[LAPTOP]), None, "it's well there");
        assert_eq!(to(LAPTOP, &[TV, DESK, LAPTOP]), None, "all are");
    }

    #[test]
    fn it_moves_only_for_a_clear_gain_and_not_back() {
        let seen = watched(&[(TV, 10_000), (DESK, 9_000)]);
        let two = [(TV, 1), (DESK, 0)];
        assert_eq!(goes(TV, &two, &[(DESK, 50)], &seen), None, "under an hour");
        let close = [(DESK, 1_000), (TV, 700)];
        assert_eq!(goes(TV, &two, &close, &seen), None, "300 of 1700 min");
        let clear = [(DESK, 1_000), (TV, 500)];
        assert_eq!(goes(TV, &two, &clear, &seen).as_deref(), Some(DESK));
        assert_eq!(goes(DESK, &[(TV, 0), (DESK, 1)], &clear, &seen), None);
        // Watched too briefly: time online says nothing yet.
        let new = Day {
            all: 60,
            on: map(&[(TV, 60)]),
            ..Day::default()
        };
        assert_eq!(goes(DESK, &[(TV, 0), (DESK, 1)], &[], &new), None);
        // Its server is gone from the list (it takes no nodes any more).
        assert_eq!(goes(DESK, &[(TV, 0)], &[], &new).as_deref(), Some(TV));
        assert_eq!(goes(DESK, &[], &[], &new), None);
    }

    #[test]
    fn a_moved_node_rests_and_isnt_sent_where_it_couldnt_go() {
        let hours = |h: u64| h * 60 * 60 * 1000;
        let now = hours(24 * 100);
        let noted = |ago: u64, ok: bool| json!({"at": now - hours(ago), "to": TV, "ok": ok});
        assert!(!rests(None, None, now));
        assert!(rests(Some(&noted(23, true)), None, now));
        assert!(!rests(Some(&noted(25, true)), Some(TV), now));
        assert!(rests(Some(&noted(25, false)), Some(TV), now));
        assert!(!rests(Some(&noted(25, false)), Some(DESK), now));
        assert!(!rests(Some(&noted(24 * 8, false)), Some(TV), now));
        let ahead = json!({"at": now + hours(1), "to": TV, "ok": true});
        assert!(rests(Some(&ahead), None, now));
    }

    #[test]
    fn days_older_than_a_month_dont_count() {
        let day = |day: u64| json!({"day": day, "all": 10, "on": {TV: 5}});
        let items = [day(100), day(130), day(131), day(140), json!("junk")];
        let sum = history(items.iter(), 130);
        assert_eq!((sum.all, sum.on[TV]), (30, 15), "100, 130 and 131");
        assert_eq!(history(items.iter(), 131).all, 20);
    }

    /// The state as the TV PC has it: a node here with a pad that plays on
    /// the desk PC, and one there with a pad on a console the desk PC has.
    fn state() -> Value {
        json!({
            "nodes": [
                {"serial": NODE, "plugged_in": true, "link": "wifi", "settings": {}},
                {"serial": OTHER, "plugged_in": true, "link": "wifi", "settings": {},
                 "held_by": {"id": DESK, "name": "DESK-PC"}},
                {"serial": "C0", "plugged_in": true, "link": "wifi",
                 "settings": {"usb_port": "console"}, "held_by": {"id": DESK}},
                {"serial": "U0", "plugged_in": true, "link": "usb", "settings": {}},
                {"serial": "OFF", "plugged_in": false, "link": "wifi", "settings": {}},
                {"serial": DESK, "plugged_in": true, "link": "wifi", "settings": {}},
            ],
            "devices": [
                {"address": "A", "connected": true, "node": NODE, "plays_on": DESK},
                {"address": "B", "connected": true, "node": NODE, "plays_on": "node:C0"},
                {"address": "C", "connected": false, "node": OTHER, "plays_on": TV},
            ],
        })
    }

    #[test]
    fn only_idle_wifi_nodes_without_a_home_may_move() {
        let all = held(&state(), TV, &BTreeSet::new());
        let serials: Vec<&str> = all.iter().map(|n| n.serial.as_str()).collect();
        assert_eq!(serials, [NODE, OTHER, "C0", "U0"]);
        let may: Vec<bool> = all.iter().map(|n| n.may_move).collect();
        assert_eq!(may, [true, true, true, false]);
        let used: Vec<bool> = all.iter().map(|n| n.in_use).collect();
        assert_eq!(used, [true, false, true, false], "played on: the console");
        assert_eq!((all[0].by.as_str(), all[1].by.as_str()), (TV, DESK));
        let homes = BTreeSet::from([OTHER.to_owned()]);
        assert!(!held(&state(), TV, &homes)[1].may_move);
        let mut updating = state();
        updating["nodes"][1]["update"] = json!({"state": "sending"});
        assert!(!held(&updating, TV, &BTreeSet::new())[1].may_move);
    }

    #[test]
    fn a_minute_is_counted_where_devices_play_and_a_console_follows_its_players() {
        let nodes = held(&state(), TV, &BTreeSet::new());
        let online = BTreeSet::from([TV.to_owned(), DESK.to_owned()]);
        let mut day = Day::default();
        count(&mut day, &state(), &online, TV, &nodes);
        count(&mut day, &state(), &online, TV, &nodes);
        assert_eq!(day.all, 2);
        assert_eq!(day.on, map(&[(TV, 2), (DESK, 2)]));
        assert_eq!(day.play.keys().collect::<Vec<_>>(), [NODE, "C0"]);
        assert_eq!(day.play[NODE], map(&[(DESK, 2)]), "pad A only");
        assert_eq!(day.play["C0"], map(&[(TV, 2)]), "where pad B's node is");
        // With a home the console stays: its players' node goes there.
        let nodes = held(&state(), TV, &BTreeSet::from(["C0".to_owned()]));
        let mut homely = Day::default();
        count(&mut homely, &state(), &online, TV, &nodes);
        assert_eq!(homely.play.len(), 1);
        assert_eq!(homely.play[NODE], map(&[(DESK, 2)]), "pads A and B");
        // It is what the shared item says, and comes back from it.
        assert_eq!(history([json!(day)].iter(), 0).play, day.play);
    }

    /// A cluster of this server (the lowest id, so it chooses) and the desk
    /// PC, linked, with a node here whose devices have played there.
    fn cluster() -> std::sync::Arc<Shared> {
        let logs = std::sync::Arc::new(crate::web::logs::LogRing::default());
        let shared = std::sync::Arc::new(Shared::new(Config::default(), None, logs));
        shared
            .computers()
            .linked_in_a_test(TV, DESK, json!({"nodes": []}));
        shared.start_sharing_in(None, None, None);
        for (id, name) in [(TV, "TV-PC"), (DESK, "DESK-PC")] {
            shared.computers().admit(id, name);
        }
        for path in [TV, DESK] {
            let _ = shared.computers().set_per_server(
                Some(path),
                "network/wifi_nodes",
                Some(json!(true)),
            );
        }
        shared.model().node_found(NODE, Link::Wifi);
        let day = json!({"day": TODAY, "all": 600, "on": {TV: 600, DESK: 600},
                         "play": {NODE: {DESK: 300}}});
        shared.publish_rebalance(&format!("{DAY}{}", TODAY % DAYS), day);
        shared
    }

    /// The desk PC's status: whether it knows this, and holds the node.
    fn desk_says(shared: &Shared, knows: bool, holds: bool) {
        let mut status = json!({"nodes": [
            {"serial": NODE, "plugged_in": holds, "link": "wifi", "settings": {}},
        ], "devices": []});
        if knows {
            status["rebalance"] = json!({"moving": null});
        }
        shared.computers().linked_in_a_test(TV, DESK, status);
        shared.state_changed();
    }

    #[test]
    fn a_node_moves_by_itself_after_an_hour_if_that_is_on() {
        let shared = cluster();
        desk_says(&shared, true, false);
        let start = Instant::now();
        let tick = |s: u64| {
            let now = start + Duration::from_secs(s);
            shared.rebalance_tick(now, TODAY * DAY_MS + s * 1000);
            shared.rebalanced_to(NODE)
        };
        assert_eq!(tick(0), None);
        assert_eq!(tick(3600), None, "it's off");
        shared.config().settings.network.rebalance = true;
        assert_eq!(tick(3606).as_deref(), Some(DESK));
        shared.model().node_stopped(NODE);
        desk_says(&shared, true, true);
        assert_eq!(tick(3620), None, "it's there");
        let last = &shared.rebalance_status()["last"];
        assert_eq!(last["moved"][0]["ok"], true);
        assert_eq!(last["by_hand"], false);
    }

    #[test]
    fn a_node_leaves_a_server_that_is_on_wifi() {
        let shared = cluster();
        // Its devices play on the desk PC most, but that is on Wi-Fi.
        let on_wifi = |desk: bool, here: bool| {
            let status = json!({"nodes": [], "devices": [],
                                "rebalance": {"moving": null, "on_wifi": desk}});
            shared.computers().linked_in_a_test(TV, DESK, status);
            shared.state_changed();
            // Not to be looked at again in this test.
            let later = Instant::now() + Duration::from_secs(3600);
            *lock(&shared.rebalance.on_wifi) = Some((here, later));
        };
        let start = Instant::now();
        let asked = |s: u64| {
            shared.rebalance_now().unwrap();
            shared.rebalance_tick(start + Duration::from_secs(s), TODAY * DAY_MS + s * 1000);
            shared.rebalanced_to(NODE)
        };
        on_wifi(true, false);
        shared.rebalance_tick(start, TODAY * DAY_MS);
        assert_eq!(asked(1), None);
        assert_eq!(shared.rebalance_json()["on_wifi"], json!([DESK]));
        on_wifi(true, true);
        // Asks are told apart by their time.
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(asked(2).as_deref(), Some(DESK), "both are: as before");
    }

    #[test]
    fn asked_for_it_moves_at_once_and_a_failed_move_is_noted() {
        let shared = cluster();
        desk_says(&shared, false, false);
        let start = Instant::now();
        let tick = |s: u64| {
            let now = start + Duration::from_secs(s);
            shared.rebalance_tick(now, TODAY * DAY_MS + s * 1000);
        };
        tick(0);
        let refused = shared.rebalance_now().unwrap_err();
        assert_eq!(refused.status, 409, "the desk PC is too old");
        desk_says(&shared, true, false);
        shared.rebalance_now().unwrap();
        tick(1);
        assert_eq!(shared.rebalanced_to(NODE).as_deref(), Some(DESK));
        assert!(shared.node_goes_home(NODE), "it's let go");
        shared.model().update_started(NODE, [0, 24, 0], 1000);
        assert!(!shared.node_goes_home(NODE), "not during an update");
        for node in &mut shared.model().nodes {
            node.update = None;
        }
        assert_eq!(shared.rebalance_status()["checking"], true);
        // It never gets there: this server keeps it again.
        tick(60);
        assert!(shared.rebalanced_to(NODE).is_some());
        tick(80);
        assert_eq!(shared.rebalanced_to(NODE), None);
        assert!(!shared.node_goes_home(NODE));
        let last = &shared.rebalance_status()["last"];
        assert_eq!(
            last["moved"],
            json!([{"serial": NODE, "to": DESK, "ok": false}])
        );
        let noted = shared.computers().sharing().get(&format!("{MOVED}{NODE}"));
        assert_eq!(noted.unwrap()["ok"], false);
    }
}
