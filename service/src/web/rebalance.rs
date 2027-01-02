//! Rebalancing (docs/clustering.md, "Rebalance"): Wi-Fi nodes without a home
//! server move, while nothing is connected to them, to the server that suits
//! them best. What counts, and in which order, is a setting
//! (`network.rebalance_by`); to begin with:
//!
//! 1. `path`: the most direct and stable way to where their devices play
//!    ([`path_cost`]). Worked out from who is on Wi-Fi, who passes input on
//!    and how long each server is online; no delay is measured.
//! 2. `cable`: a server that isn't on Wi-Fi itself.
//! 3. `play`: the one their devices play on most.
//! 4. `online`: one that is online most.
//! 5. `even`: the one with the fewest nodes.
//!
//! A console's node goes where the nodes are that the controllers played on
//! it connect through.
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
//! - `GET /api/v1/rebalance` says what that would do, and moves nothing:
//!   `{"moves": [{"serial", "from", "to", "why"}], "later": [the same, for
//!   nodes in use], "stays": [{"serial", "why"}]}`, where the last `why` is
//!   `usb`, `home`, `updating` or `best`.
//! - The state's `rebalance`, for an administrator: `{"moving": {"serial",
//!   "to"}, "checking", "last": {"at", "by_hand", "moved": [{"serial", "to",
//!   "ok"}]}, "too_old": [name, …], "on_wifi": [name, …]}`.
//! - Each of the state's `computers.cluster.members` has `wifi`: whether its
//!   only network connection is Wi-Fi; null where it doesn't say.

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
/// A way through the air counts as this many passings-on over a cable: it
/// takes longer, and not always as long.
const AIR: f64 = 3.0;
/// Two ways this close are as good as each other.
const PATH_MARGIN: f64 = 0.5;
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

/// What decides where a node goes.
struct Choice {
    /// The servers it can go to, each with how many Wi-Fi nodes it has.
    servers: BTreeMap<String, usize>,
    /// The servers that are on Wi-Fi themselves.
    on_wifi: BTreeSet<String>,
    /// The days that count, added up.
    seen: Day,
    /// What decides, the most important first (`network.rebalance_by`).
    goals: Vec<String>,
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

/// How long and unsteady the way is from a node on `server` to where its
/// devices play: [`AIR`] for each time it goes through the air, 1 for being
/// passed on to another server, and up to 1 for the time `server` is offline.
/// The node's own Wi-Fi is the same for every server.
fn path_cost(
    server: &str,
    on_wifi: &BTreeSet<String>,
    played: Option<&BTreeMap<String, u32>>,
    seen: &Day,
) -> f64 {
    let air = |s: &str| if on_wifi.contains(s) { AIR } else { 0.0 };
    let total: u32 = played.iter().flat_map(|p| p.values()).sum();
    let offline = 1.0 - seen.online(server).unwrap_or(1.0);
    let way = if total < PLAY_MARGIN {
        air(server) // not played enough to go by
    } else {
        let played = played.iter().flat_map(|p| p.iter());
        played
            .map(|(at, minutes)| {
                let way = if at == server {
                    air(server)
                } else {
                    // It comes in and goes out again through its own Wi-Fi.
                    2.0 * air(server) + air(at) + 1.0
                };
                way * f64::from(*minutes) / f64::from(total)
            })
            .sum()
    };
    way + offline
}

/// The server a node at `now_at` should move to, of those to choose from;
/// `None` if it's well where it is. `played`: how long its devices played on
/// each.
///
/// Each goal, in the owner's order, leaves only the servers that are as good
/// as the best, or nearly, so a node isn't moved for next to nothing, nor
/// back again.
fn better(
    now_at: &str,
    choice: &Choice,
    played: Option<&BTreeMap<String, u32>>,
) -> Option<(String, &'static str)> {
    let Choice {
        servers,
        on_wifi,
        seen,
        goals,
    } = choice;
    let mut left: Vec<&String> = servers.keys().collect();
    let here = |left: &[&String]| left.iter().any(|s| *s == now_at);
    let count = |s: &str| servers.get(s).copied().unwrap_or(0);
    let mut why = None;
    for goal in goals {
        let reason = match goal.as_str() {
            "path" => {
                let cost = |s: &str| path_cost(s, on_wifi, played, seen);
                let best = left.iter().map(|s| cost(s)).fold(f64::MAX, f64::min);
                left.retain(|s| cost(s) <= best + PATH_MARGIN);
                "the way through there is more direct and stable"
            }
            "cable" => {
                if left.iter().any(|s| !on_wifi.contains(*s)) {
                    left.retain(|s| !on_wifi.contains(*s));
                }
                "its server is on Wi-Fi itself"
            }
            "play" => {
                let minutes = |s: &str| played.and_then(|p| p.get(s)).copied().unwrap_or(0);
                let most = left.iter().map(|s| minutes(s)).max()?;
                let total: u32 = left.iter().map(|s| minutes(s)).sum();
                let enough = most.saturating_sub(PLAY_MARGIN.max(total / 5));
                left.retain(|s| minutes(s) >= enough);
                "its devices play there most"
            }
            "online" => {
                let online = |s: &str| seen.online(s).unwrap_or(1.0);
                let best = left.iter().map(|s| online(s)).fold(0.0, f64::max);
                left.retain(|s| online(s) >= best - ONLINE_MARGIN);
                "that server is online more"
            }
            "even" => {
                // One more there and one less here must still be better.
                let fewest = left.iter().map(|s| count(s)).min()?;
                if here(&left) && fewest + 2 <= count(now_at) {
                    left.retain(|s| s.as_str() != now_at);
                }
                left.retain(|s| s.as_str() == now_at || count(s) == fewest);
                "it has fewer nodes"
            }
            _ => continue, // of a newer version
        };
        if why.is_none() && !here(&left) {
            why = Some(reason);
        }
    }
    if here(&left) {
        return None;
    }
    let to = left.iter().min_by_key(|s| (count(s), s.as_str()))?;
    Some(((*to).clone(), why.unwrap_or("its server takes no nodes")))
}

/// What a look by hand would do, as `GET /api/v1/rebalance` says it: the
/// moves, one after the other, those that wait until the node is free, and
/// why each other node stays.
fn planned(nodes: &[Held], mut choice: Choice) -> Value {
    let (mut moves, mut later, mut stays) = (Vec::new(), Vec::new(), Vec::new());
    // Those in use last: they move after the others.
    let (used, free): (Vec<&Held>, Vec<&Held>) = nodes.iter().partition(|n| n.in_use);
    for node in free.into_iter().chain(used) {
        let stay = if !node.wifi {
            "usb"
        } else if node.has_home {
            "home"
        } else if !node.may_move {
            "updating"
        } else {
            "best"
        };
        let to = (stay == "best")
            .then(|| better(&node.by, &choice, choice.seen.play.get(&node.serial)))
            .flatten();
        let Some((to, why)) = to else {
            stays.push(json!({ "serial": node.serial, "why": stay }));
            continue;
        };
        let to_do = if node.in_use { &mut later } else { &mut moves };
        to_do.push(json!({ "serial": node.serial, "from": node.by, "to": to, "why": why }));
        // The next one is looked at with this one there.
        if let Some(has) = choice.servers.get_mut(&node.by) {
            *has = has.saturating_sub(1);
        }
        *choice.servers.entry(to).or_default() += 1;
    }
    json!({ "moves": moves, "later": later, "stays": stays })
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
        in_use.extend(console_node(state, device, &at));
        in_use.extend(node_of(device).map(str::to_owned));
    }
    // Looking for a device or pairing one: it would end with the link.
    let (scan, pair) = (&state["pairing"]["scan"], &state["pairing"]["pair"]);
    let looks = plays::list(&scan["nodes"]).iter();
    let mut engaged: BTreeSet<&str> = looks
        .filter(|n| scan["running"] == true && n["state"] == "scanning")
        .filter_map(|n| n["node"].as_str())
        .collect();
    engaged.extend(pair["node"].as_str().filter(|_| pair["result"].is_null()));
    plays::list(&state["nodes"])
        .iter()
        .filter(|n| n["plugged_in"] == true)
        .filter_map(|n| {
            let serial = n["serial"].as_str().filter(|s| !is_computer_id(s))?;
            let wifi = n["link"] == "wifi";
            let updating = n["update"]["state"].as_str();
            let updating =
                updating.is_some_and(|s| ["sending", "verifying", "restarting"].contains(&s));
            let pairs = engaged.contains(serial)
                || n["tv"]["state"] == "pairing"
                || n["pad"]["link"] == "pairing";
            Some(Held {
                serial: serial.to_owned(),
                by: n["held_by"]["id"].as_str().unwrap_or(own).to_owned(),
                wifi,
                may_move: wifi && !updating && !pairs && !homes.contains(serial),
                has_home: homes.contains(serial),
                in_use: in_use.contains(serial),
            })
        })
        .collect()
}

/// The node `device` plays through at `at`, its console or TV box: of a
/// console's several, the one it goes through now.
fn console_node(state: &Value, device: &Value, at: &str) -> Option<String> {
    let now = device["console_node"].as_str().map(str::to_owned);
    now.or_else(|| place_node(state, at))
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
        let place = console_node(state, device, &at);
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

    /// Adds `wifi` to the cluster's `members`: whether Wi-Fi is the
    /// computer's only way to the network; null while it isn't known, and for
    /// one of a version that doesn't say so.
    pub(super) fn say_on_wifi(&self, members: &mut Value) {
        let own = lock(&self.rebalance.on_wifi).map(|(on, _)| on);
        let others = self.computers().remote_status();
        for member in members.as_array_mut().into_iter().flatten() {
            let other = others.iter().find(|(id, ..)| member["id"] == **id);
            member["wifi"] = if member["this"] == true {
                json!(own)
            } else {
                other.map_or(Value::Null, |(.., s)| s["rebalance"]["on_wifi"].clone())
            };
        }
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

    /// `GET /api/v1/rebalance`: what [`Self::rebalance_now`] would do, as
    /// things are now.
    ///
    /// # Errors
    /// [`Refused`]: 409 as there.
    pub fn rebalance_preview(&self) -> Result<Value, Refused> {
        if self.rebalance_json().is_null() {
            return Err(refused(409, "There is no other server to move nodes to"));
        }
        let state = self.recent_state();
        let homes = self.nodes_with_home();
        let nodes = held(&state, &self.computers().own_id(), &homes);
        let choice = self.to_choose_from(&nodes, &self.servers_online(), now_ms());
        Ok(planned(&nodes, choice))
    }

    fn nodes_with_home(&self) -> BTreeSet<String> {
        let config = self.config();
        let homes = config.nodes.iter().filter(|(_, n)| n.home.is_some());
        homes.map(|(serial, _)| serial.clone()).collect()
    }

    /// The servers online, this one too.
    fn servers_online(&self) -> BTreeSet<String> {
        let hub = self.computers();
        let others = hub.remote_status().into_iter().map(|(id, _, _)| id);
        others
            .filter(|id| !hub.is_client(id))
            .chain([hub.own_id()])
            .collect()
    }

    /// What decides where a node goes.
    fn to_choose_from(&self, nodes: &[Held], online: &BTreeSet<String>, now_ms: u64) -> Choice {
        let hub = self.computers();
        let mut servers: BTreeMap<String, usize> = BTreeMap::new();
        for id in online.iter().filter(|id| hub.takes_wifi_nodes(id)) {
            let has = nodes.iter().filter(|n| n.wifi && n.by == **id).count();
            servers.insert(id.clone(), has);
        }
        let items = hub.sharing().under(DAY);
        Choice {
            servers,
            on_wifi: self.servers_on_wifi(),
            seen: history(items.iter().map(|(_, item)| item), now_ms / DAY_MS),
            goals: self.config().settings.network.rebalance_by.clone(),
        }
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
        let homes = self.nodes_with_home();
        let on = self.config().settings.network.rebalance;
        let nodes = held(&state, &own, &homes);
        let online = self.servers_online();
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
        let mut choice = self.to_choose_from(nodes, online, now_ms);
        choice.seen.add(&runner.count);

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
            let Some((to, why)) = better(&node.by, &choice, choice.seen.play.get(&serial)) else {
                continue;
            };
            if !runner.by_hand && rests(noted.as_ref(), Some(&to), now_ms) {
                continue;
            }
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
        better(at, &choice(servers, &[], seen), Some(&map(played))).map(|(to, _)| to)
    }

    fn choice(servers: &[(&str, usize)], on_wifi: &[&str], seen: &Day) -> Choice {
        Choice {
            servers: map(servers),
            on_wifi: on_wifi.iter().map(|id| (*id).to_owned()).collect(),
            seen: Day {
                all: seen.all,
                on: seen.on.clone(),
                ..Day::default()
            },
            goals: Config::default().settings.network.rebalance_by,
        }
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
    fn the_way_comes_first_then_a_cable_and_the_owner_can_change_that() {
        let seen = watched(&[(TV, 10_000), (DESK, 10_000), (LAPTOP, 10_000)]);
        let all = [(TV, 4), (DESK, 1), (LAPTOP, 0)];
        let to = |at: &str, on_wifi: &[&str], played: &[(&str, u32)], goals: Option<&[&str]>| {
            let mut choice = choice(&all, on_wifi, &seen);
            if let Some(goals) = goals {
                choice.goals = goals.iter().map(|g| (*g).to_owned()).collect();
            }
            better(at, &choice, Some(&map(played))).map(|(to, _)| to)
        };
        let mostly = [(LAPTOP, 5_000), (TV, 900)];
        let only = [(LAPTOP, 5_000)];
        assert_eq!(to(TV, &[], &mostly, None).as_deref(), Some(LAPTOP));
        // Through a laptop on Wi-Fi to another server: in and out by air.
        assert_eq!(to(LAPTOP, &[LAPTOP], &mostly, None).as_deref(), Some(TV));
        assert_eq!(to(TV, &[LAPTOP], &mostly, None), None, "it's well there");
        // All they ever play on: straight there, whatever it's on…
        assert_eq!(to(TV, &[LAPTOP], &only, None).as_deref(), Some(LAPTOP));
        // …unless a cable matters more.
        let cable = ["cable", "path"];
        let there = to(LAPTOP, &[LAPTOP], &only, Some(&cable));
        assert_eq!(there.as_deref(), Some(DESK));
        // Never played on: not to one on Wi-Fi.
        assert_eq!(to(LAPTOP, &[LAPTOP], &[], None).as_deref(), Some(DESK));
        assert_eq!(to(TV, &[], &[], Some(&[])), None, "nothing counts");
    }

    #[test]
    fn a_preview_counts_each_move_it_makes() {
        let node = |serial: &str, by: &str| Held {
            serial: serial.into(),
            by: by.into(),
            wifi: true,
            may_move: true,
            has_home: false,
            in_use: false,
        };
        let busy = Held {
            in_use: true,
            ..node("N4", TV)
        };
        let nodes = [node("N1", TV), node("N2", TV), node("N3", TV), busy];
        let choice = Choice {
            servers: map(&[(TV, 4), (DESK, 2)]),
            ..choice(&[], &[], &Day::default())
        };
        let plan = planned(&nodes, choice);
        let moves = plan["moves"].as_array().unwrap();
        // After the first, one more would be no better.
        assert_eq!(moves.len(), 1);
        assert_eq!(
            (&moves[0]["serial"], &moves[0]["to"]),
            (&json!("N1"), &json!(DESK))
        );
        assert_eq!(plan["stays"][0], json!({"serial": "N2", "why": "best"}));
        assert_eq!(plan["later"], json!([]), "nor for the one in use");
        // One more there: the one in use waits for its turn.
        let choice = Choice {
            servers: map(&[(TV, 4), (DESK, 0)]),
            ..super::tests::choice(&[], &[], &Day::default())
        };
        let plan = planned(&[nodes[3].clone(), nodes[0].clone()], choice);
        assert_eq!(plan["moves"][0]["serial"], "N1");
        assert_eq!(plan["later"][0]["serial"], "N4");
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
        let mut looking = state();
        let scan = json!({"running": true, "nodes": [{"node": OTHER, "state": "scanning"}]});
        looking["pairing"] = json!({"scan": scan, "pair": null});
        assert!(!held(&looking, TV, &BTreeSet::new())[1].may_move);
        looking["pairing"] = json!({"pair": {"node": OTHER, "result": null}});
        assert!(!held(&looking, TV, &BTreeSet::new())[1].may_move);
        looking["pairing"]["pair"]["result"] = json!("ok");
        assert!(held(&looking, TV, &BTreeSet::new())[1].may_move);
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
        // Its devices play on the desk PC most, but that is on Wi-Fi, and the
        // owner has a cable count first.
        let goals = ["cable", "path", "play", "online", "even"];
        shared.config().settings.network.rebalance_by = goals.map(str::to_owned).to_vec();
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
        let mut members = json!([{"id": "me", "this": true}, {"id": DESK}, {"id": "gone"}]);
        shared.say_on_wifi(&mut members);
        let said = [0, 1, 2].map(|n| members[n]["wifi"].clone());
        assert_eq!(said, [json!(false), json!(true), Value::Null]);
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
