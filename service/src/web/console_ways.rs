//! Which way a console is reached that has two: a Switch with a node in its
//! dock by USB, and others by Bluetooth for when it's out of it
//! ([`crate::console_names::ConsoleName::usb`]).
//!
//! A device is set to one of the Bluetooth nodes, as a player. Here it's
//! decided, a few times a second, which node each player goes through: the
//! way that goes first if the console is there, else the other. Every server
//! decides for itself, from what the others say of their nodes, and comes to
//! the same. A node that passes a device on as it is keeps it: by USB that
//! device would be another one.
//!
//! The nodes here are told, too: one nobody plays through any more leaves the
//! console, which would else take it for a player, and one that goes first
//! calls it while it's reached by USB.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use log::info;
use serde_json::{json, Value};

use super::plays::list;
use super::settings::Config;
use super::Shared;
use crate::console::node_of;
use crate::console_names::ConsoleName;
use crate::tunnel::message::{Message, PadLink, PadSet};

// =============================================================================
// Constants
// =============================================================================

/// The first node firmware that leaves its console when told to.
pub const LEAVE_FIRMWARE: [u8; 3] = [0, 27, 0];

/// How often it's looked at.
const LOOK_EVERY: Duration = Duration::from_millis(400);
/// A way counts as there this long after it was last: consoles stop reading
/// their controllers for moments.
const HOLD: Duration = Duration::from_secs(2);
/// A node nobody plays through stays connected this long, and is told no
/// sooner again.
const LEAVE_AFTER: Duration = Duration::from_secs(5);
/// A node that goes first calls a console reached by USB this often.
const CALL_EVERY: Duration = Duration::from_secs(30);

// =============================================================================
// Types
// =============================================================================

/// The ways chosen.
#[derive(Debug, Default)]
pub struct Ways(Mutex<State>);

#[derive(Debug, Default)]
struct State {
    looked: Option<Instant>,
    /// When the console was last there by each node.
    seen: HashMap<String, Instant>,
    /// The node each player goes through, where that isn't its own.
    chosen: HashMap<String, String>,
    /// Since when a node here is connected for nobody.
    unused: HashMap<String, Instant>,
    called: HashMap<String, Instant>,
}

/// What is known of one node.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Node {
    /// It's connected to a server.
    there: bool,
    /// The console is there by it, and on.
    live: bool,
}

// =============================================================================
// Helpers
// =============================================================================

impl Ways {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The node that player `serial` goes through now.
    pub(super) fn of(&self, serial: &str) -> String {
        let state = self.lock();
        state.chosen.get(serial).map_or(serial, |n| n).to_owned()
    }

    /// The players that go through another node than their own.
    pub(super) fn moved(&self) -> Vec<String> {
        self.lock().chosen.keys().cloned().collect()
    }
}

/// The node `player` of `console` goes through. With the console there by
/// neither way it's the player's own, which can call it; by the cable only if
/// that node is gone.
fn choose<'a>(
    console: &'a ConsoleName,
    player: &'a str,
    node: impl Fn(&str) -> Node,
) -> &'a String {
    let own = console.nodes.iter().find(|n| *n == player);
    let own = own.unwrap_or(&console.nodes[0]);
    let own_is = node(own);
    let plugged = console.usb.iter().find(|n| node(n).live);
    if let Some(plugged) = plugged.filter(|_| !(console.bluetooth_first && own_is.live)) {
        return plugged;
    }
    if own_is.there {
        return own;
    }
    console.usb.iter().find(|n| node(n).there).unwrap_or(own)
}

/// What another server says of its node `n`.
fn remote(n: &Value) -> Node {
    let console = &n["console"];
    let awake = console["awake"].as_bool().or(console["on"].as_bool());
    Node {
        there: true,
        live: match n["pad"]["link"].as_str() {
            Some(link) => link == "connected",
            None => awake == Some(true),
        },
    }
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// The node a device set to `serial` plays through now.
    #[must_use]
    pub fn console_way(&self, config: &Config, serial: &str) -> String {
        self.ways.of(config.player_node(serial))
    }

    /// A device on a console with two ways plays, in the window's `state`, as
    /// the player it's set to be; `console_node` is the one it goes through.
    pub(super) fn name_players(&self, state: &mut Value) {
        let config = self.config();
        for device in super::plays::list_mut(&mut state["devices"]) {
            let Some(through) = device["plays_on"].as_str().and_then(node_of) else {
                continue;
            };
            let Some(console) = config.console_of_ways(through) else {
                continue;
            };
            let through = through.to_owned();
            let set = device["address"]
                .as_str()
                .map(|a| config.device(a).computer);
            let set = set.as_deref().and_then(node_of);
            let player = config.player_node(set.unwrap_or(&through));
            let player = Some(player).filter(|p| console.nodes.iter().any(|n| n == p));
            let player = player.unwrap_or_else(|| config.player_node(&through));
            device["plays_on"] = json!(format!("node:{player}"));
            device["console_node"] = json!(through);
        }
    }

    /// Looks again which way each console is reached.
    pub(super) fn console_ways_tick(&self, now: Instant) {
        {
            let mut state = self.ways.lock();
            let lately = |at: Instant| now.saturating_duration_since(at) < LOOK_EVERY;
            if state.looked.is_some_and(lately) {
                return;
            }
            state.looked = Some(now);
        }
        let (consoles, as_is) = {
            let config = self.config();
            let both = config.console_names.values().filter(|c| !c.usb.is_empty());
            let both: Vec<ConsoleName> = both.cloned().collect();
            let as_is: HashSet<String> = config.pads.keys().cloned().collect();
            (both, as_is)
        };
        if consoles.is_empty() && self.ways.lock().chosen.is_empty() {
            return;
        }
        let nodes = self.nodes_of(&consoles);
        let mut state = self.ways.lock();
        for (serial, node) in &nodes {
            if node.live {
                state.seen.insert(serial.clone(), now);
            }
        }
        state
            .seen
            .retain(|_, at| now.saturating_duration_since(*at) < HOLD);
        let held = |serial: &str| Node {
            live: state.seen.contains_key(serial),
            ..nodes.get(serial).copied().unwrap_or_default()
        };
        let mut chosen = HashMap::new();
        for console in &consoles {
            for player in console.nodes.iter().filter(|n| !as_is.contains(*n)) {
                let node = choose(console, player, held);
                if node != player {
                    chosen.insert(player.clone(), node.clone());
                }
            }
        }
        let changed = state.chosen != chosen;
        if changed {
            for console in &consoles {
                let of = |all: &HashMap<String, String>, p: &String| all.get(p).cloned();
                for player in &console.nodes {
                    let to = of(&chosen, player);
                    if to != of(&state.chosen, player) {
                        info!(
                            "node {player}: who plays there goes through {} now",
                            to.as_deref().unwrap_or("it")
                        );
                    }
                }
            }
            state.chosen = chosen;
        }
        drop(state);
        if changed {
            self.presentation_changed();
            self.state_changed();
        }
        self.tell_pads(&consoles, &nodes, now);
    }

    /// What is known of every node of `consoles`, here and on other servers.
    fn nodes_of(&self, consoles: &[ConsoleName]) -> HashMap<String, Node> {
        let mut nodes = HashMap::new();
        let others = self.computers().remote_status();
        for console in consoles {
            for serial in console.all() {
                let plugged = console.usb.contains(serial);
                let node = if self.outputs().contains_key(serial) {
                    Node {
                        there: true,
                        live: if plugged {
                            self.consoles().is_awake(serial) == Some(true)
                        } else {
                            self.pads().link(serial) == Some(PadLink::Connected)
                        },
                    }
                } else {
                    let mut all = others.iter().flat_map(|(_, _, s)| list(&s["nodes"]));
                    let it =
                        all.find(|n| n["serial"] == serial.as_str() && n["plugged_in"] == true);
                    it.map(remote).unwrap_or_default()
                };
                nodes.insert(serial.clone(), node);
            }
        }
        nodes
    }

    /// Has the Bluetooth nodes here leave a console nobody reaches by them,
    /// and call one they go first for.
    fn tell_pads(&self, consoles: &[ConsoleName], nodes: &HashMap<String, Node>, now: Instant) {
        for console in consoles {
            for player in &console.nodes {
                let unused = self.ways.of(player) != *player;
                let link = self.pads().link(player);
                if unused && link == Some(PadLink::Connected) {
                    self.leave_console_by(player, now);
                    continue;
                }
                self.ways.lock().unused.remove(player);
                let by_usb = console
                    .usb
                    .iter()
                    .any(|n| nodes.get(n).is_some_and(|n| n.live));
                let calls = unused && console.bluetooth_first && by_usb;
                if calls && link == Some(PadLink::Away) && self.call_due(player, now) {
                    self.pads().call(player, now);
                }
            }
        }
    }

    fn leave_console_by(&self, serial: &str, now: Instant) {
        {
            let mut state = self.ways.lock();
            let since = *state.unused.entry(serial.to_owned()).or_insert(now);
            if now.saturating_duration_since(since) < LEAVE_AFTER {
                return;
            }
            state.unused.insert(serial.to_owned(), now);
        }
        let can = {
            let model = self.model();
            let node = model.nodes.iter().find(|n| n.serial == serial);
            node.and_then(|n| n.firmware)
                .is_some_and(|f| f >= LEAVE_FIRMWARE)
        };
        if can && self.send_to_node(serial, Message::PadSet(PadSet::Leave)) {
            info!("node {serial}: leaves its console, which is reached by USB");
        }
    }

    /// Whether node `player` is to call its console: a connected device is
    /// set to play there, and it hasn't called lately.
    fn call_due(&self, player: &str, now: Instant) -> bool {
        {
            let state = self.ways.lock();
            let lately = |at: &Instant| now.saturating_duration_since(*at) < CALL_EVERY;
            if state.called.get(player).is_some_and(lately) {
                return false;
            }
        }
        self.ways.lock().called.insert(player.to_owned(), now);
        let state = self.recent_state();
        let mut devices = list(&state["devices"]).iter();
        devices.any(|d| {
            d["connected"] == true && d["plays_on"].as_str().and_then(node_of) == Some(player)
        })
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::{mpsc, Arc};

    use super::*;
    use crate::web::model::Link;

    const PAD: &str = "B1";
    const DOCK: &str = "U1";

    fn console(bluetooth_first: bool) -> ConsoleName {
        ConsoleName {
            nodes: vec![PAD.into(), "B2".into()],
            usb: vec![DOCK.into()],
            bluetooth_first,
            ..ConsoleName::default()
        }
    }

    #[test]
    fn the_first_way_there_is_taken() {
        let [gone, idle, live] =
            [(false, false), (true, false), (true, true)].map(|(there, live)| Node { there, live });
        for (bluetooth_first, pad, dock, want) in [
            (false, live, live, DOCK),
            (true, live, live, PAD),
            (false, live, idle, PAD),
            (true, idle, live, DOCK),
            (false, idle, idle, PAD), // it can call; the cable can't
            (false, gone, idle, DOCK),
            (true, gone, gone, PAD),
        ] {
            let console = console(bluetooth_first);
            let node = |serial: &str| if serial == DOCK { dock } else { pad };
            assert_eq!(choose(&console, PAD, node), want, "{pad:?} {dock:?}");
        }
        let console = console(false);
        assert_eq!(choose(&console, "B2", |_| idle), "B2", "its own player");
    }

    #[test]
    fn another_servers_nodes_say_how_they_are() {
        let pad = json!({"pad": {"link": "away"}, "console": {"awake": true}});
        assert!(!remote(&pad).live, "the pad's own word counts");
        assert!(remote(&json!({"pad": null, "console": {"awake": true}})).live);
        assert!(!remote(&json!({"console": {"awake": false, "on": true}})).live);
    }

    #[test]
    fn a_pad_leaves_once_the_console_is_docked() {
        let shared = Shared::new(Config::default(), None, Arc::default());
        let both = json!({"name": "Switch", "nodes": [PAD], "usb": [DOCK]});
        shared.add_console_name(&both).unwrap();
        let (to_pad, pad) = mpsc::channel();
        let (to_dock, _dock) = mpsc::channel();
        for (serial, to) in [(PAD, &to_pad), (DOCK, &to_dock)] {
            shared.model().node_found(serial, Link::Wifi);
            shared.node_attached(serial, to.clone());
        }
        for node in &mut shared.model().nodes {
            node.firmware = Some(LEAVE_FIRMWARE);
        }
        shared.pads().status(PAD, PadLink::Connected);
        let way = |at: Instant| {
            shared.console_ways_tick(at);
            shared.console_way(&shared.config(), DOCK)
        };
        let start = Instant::now();
        let after = |ms: u64| start + Duration::from_millis(ms);
        assert_eq!(way(start), PAD);

        // Docked: by the cable, and the pad leaves, once.
        let dock = shared.consoles().connect(DOCK, to_dock.clone(), None);
        dock.is_on(true);
        dock.asks_for(true);
        let epoch = shared.presentation_epoch();
        assert_eq!(way(after(500)), DOCK);
        assert!(shared.presentation_epoch() > epoch);
        let left = || {
            let leave = Message::PadSet(PadSet::Leave);
            pad.try_iter().filter(|m| *m == leave).count()
        };
        assert_eq!(left(), 0, "not at once");
        way(after(6000));
        assert_eq!(left(), 1);
        shared.pads().status(PAD, PadLink::Away);

        // A moment without a word changes nothing; taken out does.
        dock.is_on(false);
        assert_eq!(way(after(7000)), DOCK);
        assert_eq!(way(after(9000)), PAD);
    }
}
