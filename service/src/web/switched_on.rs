//! Headphones and speakers connect when they're switched on
//! (`protocol/tunnel.md` §25, docs/audio-plan.md).
//!
//! They don't look for a node. But many say over Bluetooth LE that they are
//! there, so each node that plays sound is told which to listen for
//! (`AUDIO_WATCH`) and reports those it hears (`AUDIO_HEARD`). The node that
//! hears them best then calls them, as it would for a wish
//! ([`super::through`]).
//!
//! They go on saying so while they're in use with a phone, and some while
//! they're connected here. So they are called only when they are heard after
//! a silence of [`SILENCE`], at most [`CALLS`] times; and if they don't
//! come, only after a silence of [`SILENCE_IN_VAIN`]. Being connected counts
//! as being heard: whoever disconnects them doesn't get them back at once.
//!
//! In a cluster the server that chooses rooms decides here too (`"room"`
//! messages `"sound_heard"` to it, and `"sound_call"` from it). Servers
//! before 1.0.1 ignore both.
//!
//! [`Signals`] has the rules (no I/O, tested directly).

// =============================================================================
// Imports
// =============================================================================

use std::collections::BTreeMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use log::{debug, info};
use serde_json::{json, Value};

use super::model::address_text;
use super::rooms::{choose_uncrowded, Heard, NodeView, Rules};
use super::{plays, Shared};
use crate::tunnel::bonds::Address;
use crate::tunnel::message::{Message, Watched, MAX_WATCHED};

// =============================================================================
// Constants
// =============================================================================

/// The first firmware that listens for headphones (§25).
pub const WATCH_FIRMWARE: [u8; 3] = [0, 29, 0];

/// Heard again after this long without a word, they were switched on.
pub const SILENCE: Duration = Duration::from_secs(20);

/// The same after calls that they didn't answer: they're likely in use with
/// something else, and a call costs the node's other devices radio time.
pub const SILENCE_IN_VAIN: Duration = Duration::from_secs(5 * 60);

/// How long the nodes listen before one of them calls.
const LISTEN_FOR: Duration = Duration::from_secs(3);

/// A node that heard them this recently still does. Nodes report once a
/// second, and hear nothing during a call of 5 seconds.
const STILL_HEARD: Duration = Duration::from_secs(8);

/// How often they are called at most.
pub const CALLS: u8 = 3;

/// From one call to the next.
const CALL_EVERY: Duration = Duration::from_secs(12);

// =============================================================================
// Types
// =============================================================================

/// The nodes that hear them: the signal, and whether others play there.
type Readings = BTreeMap<String, (i8, bool)>;

/// What a node last heard of them.
#[derive(Debug, Clone)]
struct Reading {
    rssi: i8,
    /// Others play there.
    taken: bool,
    at: Instant,
}

/// One pair of headphones.
#[derive(Debug)]
struct Signal {
    /// When they were last heard or connected.
    last: Instant,
    readings: BTreeMap<String, Reading>,
    /// When they are called next.
    call_at: Option<Instant>,
    /// How often they were, since they were switched on.
    calls: u8,
    /// Whether they were connected since.
    came: bool,
    /// For the window: the node that last heard them, and when.
    heard: Option<(String, Instant, SystemTime)>,
}

/// Every pair of headphones, and what the nodes were told.
#[derive(Debug, Default)]
pub struct Signals {
    devices: BTreeMap<Address, Signal>,
    told: BTreeMap<String, Vec<Watched>>,
}

// =============================================================================
// Public API: the rules
// =============================================================================

impl Signal {
    fn new(now: Instant) -> Self {
        Self {
            last: now,
            readings: BTreeMap::new(),
            call_at: None,
            calls: 0,
            came: false,
            heard: None,
        }
    }

    /// Whether, heard `now`, they have just been switched on.
    fn appears(&self, now: Instant) -> bool {
        let in_vain = self.calls >= CALLS && !self.came;
        let silence = if in_vain { SILENCE_IN_VAIN } else { SILENCE };
        now.saturating_duration_since(self.last) >= silence
    }
}

impl Signals {
    /// `node` heard them. `decides`: this server has them called.
    pub fn heard(
        &mut self,
        address: Address,
        node: &str,
        (rssi, taken): (i8, bool),
        decides: bool,
        now: Instant,
    ) {
        let new = !self.devices.contains_key(&address);
        let signal = self
            .devices
            .entry(address)
            .or_insert_with(|| Signal::new(now));
        if new || signal.appears(now) {
            signal.readings.clear();
            signal.calls = 0;
            signal.came = false;
            signal.call_at = decides.then(|| now + LISTEN_FOR);
        }
        signal.last = now;
        signal.heard = Some((node.to_owned(), now, SystemTime::now()));
        let reading = Reading {
            rssi,
            taken,
            at: now,
        };
        signal
            .readings
            .entry(node.to_owned())
            .and_modify(|r| {
                // Half of it new: one reading says little.
                let mean = (i16::from(r.rssi) + i16::from(rssi)) / 2;
                *r = Reading {
                    rssi: i8::try_from(mean).unwrap_or(rssi),
                    ..reading.clone()
                };
            })
            .or_insert(reading);
    }

    /// They are connected.
    pub fn connected(&mut self, address: Address, now: Instant) {
        let signal = self
            .devices
            .entry(address)
            .or_insert_with(|| Signal::new(now));
        signal.last = now;
        signal.call_at = None;
        signal.came = true;
    }

    /// Those to call now, each noted as called, with the nodes that hear
    /// them.
    pub fn due(&mut self, now: Instant) -> Vec<(Address, Readings)> {
        let mut due = Vec::new();
        for (address, signal) in &mut self.devices {
            if signal.call_at.is_none_or(|at| now < at) {
                continue;
            }
            let fresh = |r: &Reading| now.saturating_duration_since(r.at) <= STILL_HEARD;
            signal.readings.retain(|_, r| fresh(r));
            if signal.readings.is_empty() {
                signal.call_at = None; // switched off again
                continue;
            }
            signal.calls += 1;
            signal.call_at = (signal.calls < CALLS).then(|| now + CALL_EVERY);
            let readings = signal.readings.iter();
            let readings = readings.map(|(n, r)| (n.clone(), (r.rssi, r.taken)));
            due.push((*address, readings.collect()));
        }
        due
    }

    /// Nobody calls them any more, until they are switched on again.
    pub fn stop(&mut self, address: &Address) {
        if let Some(signal) = self.devices.get_mut(address) {
            signal.call_at = None;
        }
    }

    /// `node` starts anew, or is gone.
    pub fn node_gone(&mut self, node: &str) {
        self.told.remove(node);
    }

    /// What to tell `node`, if it doesn't know that `wanted` are to be
    /// listened for.
    pub fn watch(&mut self, node: &str, wanted: &[Watched]) -> Option<Message> {
        let known = self.told.get(node).map_or(&[][..], Vec::as_slice);
        if known == wanted {
            return None;
        }
        self.told.insert(node.to_owned(), wanted.to_vec());
        Some(Message::AudioWatch(wanted.to_vec()))
    }

    /// For the window: the node of this server that last heard them, and
    /// when; `null` if none did since the service started.
    #[must_use]
    pub fn json(&self, address: &Address, name: &dyn Fn(&str) -> String, now: Instant) -> Value {
        let heard = self.devices.get(address).and_then(|s| s.heard.as_ref());
        heard.map_or(Value::Null, |(node, at, wall)| {
            let ms = wall.duration_since(UNIX_EPOCH).unwrap_or_default();
            let fresh = now.saturating_duration_since(*at) <= STILL_HEARD;
            // The time only once it's over, so the state doesn't change all along.
            json!({
                "node": node, "node_name": name(node), "now": fresh,
                "at": (!fresh).then_some(ms.as_secs()),
            })
        })
    }
}

/// The node to call from: as for any device, among those that can.
fn caller(
    readings: &Readings,
    views: &BTreeMap<String, NodeView>,
    rules: &Rules,
) -> Option<String> {
    let heard: Vec<Heard> = readings
        .iter()
        .filter_map(|(node, (rssi, taken))| {
            let view = views.get(node)?;
            let skip = if *taken {
                Some("others play there")
            } else if view.bluetooth_off {
                Some("its Bluetooth is off")
            } else {
                view.full.then_some("it's full")
            };
            Some(Heard {
                node: node.clone(),
                average: i16::from(*rssi),
                corrected: i16::from(*rssi) + i16::from(view.offset_db),
                usb: view.usb,
                busy: view.busy,
                skip,
            })
        })
        .collect();
    choose_uncrowded(&heard, None, rules, None).node
}

// =============================================================================
// Public API: the service
// =============================================================================

impl Shared {
    /// A node of this server heard headphones it listens for.
    pub(super) fn headphones_heard(&self, node: &str, address: Address, rssi: i8, taken: bool) {
        let now = Instant::now();
        let text = address_text(&address);
        self.model().signal.record_advert(&text, node, rssi, now);
        let forwarded = self.computers().room_chooser().is_some_and(|chooser| {
            self.connected_view(node).is_some_and(|view| {
                let body = json!({
                    "k": "sound_heard", "node": node, "address": text,
                    "rssi": rssi, "taken": taken, "view": view,
                });
                self.computers().send_room(&chooser, &body)
            })
        });
        // Also if another server decides: this one may have to, later.
        self.signals()
            .heard(address, node, (rssi, taken), !forwarded, now);
    }

    /// Tells this server's nodes which headphones to listen for, and has
    /// those called that were switched on.
    pub(super) fn call_switched_on(&self, now: Instant, rules: &Rules) {
        let wanted = self.headphones_to_hear();
        let connected = {
            let sound = self.radio().sound_devices();
            let here = |a: &Address| self.connected_anywhere(a);
            sound.into_iter().filter(here).collect::<Vec<_>>()
        };
        let due = {
            let mut signals = self.signals();
            for address in connected {
                signals.connected(address, now);
            }
            signals.due(now)
        };
        self.tell_what_to_hear(&wanted);
        if due.is_empty() {
            return;
        }
        let views = self.node_views();
        for (address, readings) in due {
            let wished = self.rooms().wishes_for(&address, now);
            if wished
                || !self
                    .config()
                    .device(&address_text(&address))
                    .connect_when_on
            {
                self.signals().stop(&address);
                continue;
            }
            let Some(node) = caller(&readings, &views, rules) else {
                debug!("rooms: no node can call {}", self.device_label(&address));
                continue;
            };
            let name = views.get(&node).map_or(node.as_str(), |v| v.name.as_str());
            info!(
                "rooms: {} was switched on; {name} calls it",
                self.device_label(&address)
            );
            self.call_through(&node, address);
        }
    }

    /// Has `node` call the headphones at `address`, also if it's another
    /// server's.
    fn call_through(&self, node: &str, address: Address) {
        if self.send_to_node(node, Message::AudioCall { address }) {
            return;
        }
        let server = self.rooms().remote_server(node);
        let body = json!({"k": "sound_call", "node": node, "address": address_text(&address)});
        if !server.is_some_and(|s| self.computers().send_room(&s, &body)) {
            debug!("rooms: node {node} has just gone");
        }
    }

    /// The headphones that connect when they're switched on, with their own
    /// names.
    fn headphones_to_hear(&self) -> Vec<Watched> {
        let mut addresses: Vec<Address> = {
            let config = self.config();
            let wanted = config.devices.iter();
            let wanted = wanted.filter(|(_, d)| !d.sound.is_empty() && d.connect_when_on);
            wanted.filter_map(|(a, _)| crate::hex::address(a)).collect()
        };
        addresses.truncate(MAX_WATCHED);
        let named = |address: Address| {
            let known = self
                .model()
                .remembered
                .get(&address_text(&address))
                .cloned();
            let name = known.or_else(|| self.bonds().entry(&address).map(|e| e.name.clone()));
            Watched::new(address, &name.unwrap_or_default())
        };
        addresses.into_iter().map(named).collect()
    }

    fn tell_what_to_hear(&self, wanted: &[Watched]) {
        let nodes: Vec<String> = {
            let radio = self.radio();
            let outputs = self.outputs();
            let plays = |n: &&String| radio.node_has_sound(n) && !radio.is_pad(n);
            outputs.keys().filter(plays).cloned().collect()
        };
        for node in nodes {
            let firmware = {
                let model = self.model();
                let found = model.nodes.iter().find(|n| n.serial == node);
                found.and_then(|n| n.firmware)
            };
            if firmware.is_none_or(|f| f < WATCH_FIRMWARE) {
                continue;
            }
            let message = self.signals().watch(&node, wanted);
            if let Some(message) = message {
                debug!("node {node}: listens for {} headphone(s)", wanted.len());
                self.send_to_node(&node, message);
            }
        }
    }

    /// Each pair of headphones' `switched_on` for the state: when a node
    /// last heard them, of this server or another.
    pub(super) fn decorate_switched_on(&self, state: &mut Value, name: &dyn Fn(&str) -> String) {
        let Some(devices) = state["devices"].as_array_mut() else {
            return;
        };
        for device in devices {
            let sound = device["settings"]["sound"].as_str();
            let text = device["address"].as_str().unwrap_or_default().to_owned();
            let Some(address) = crate::hex::address(&text) else {
                continue;
            };
            if sound.is_none_or(str::is_empty) {
                continue;
            }
            let own = self.signals().json(&address, name, Instant::now());
            device["switched_on"] = if own.is_null() {
                self.heard_elsewhere(&text)
            } else {
                own
            };
        }
    }

    /// What another server says of that. Marked, so that it isn't passed on.
    fn heard_elsewhere(&self, address: &str) -> Value {
        let servers = self.computers().remote_status();
        let heard = servers.iter().find_map(|(_, _, status)| {
            let mut devices = plays::list(&status["devices"]).iter();
            let device = devices.find(|d| d["address"] == address)?;
            let heard = &device["switched_on"];
            (heard.is_object() && heard["elsewhere"] != true).then(|| heard.clone())
        });
        heard.map_or(Value::Null, |mut heard| {
            heard["elsewhere"] = true.into();
            heard
        })
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    const XM5: Address = [0x28, 0xCD, 0xC1, 0, 0, 0xB1];

    /// Heard each second from second `from` to `to`; the seconds they are
    /// called at.
    fn hear(signals: &mut Signals, start: Instant, (from, to): (u64, u64)) -> Vec<u64> {
        let calls = (from..=to).filter(|s| {
            let now = start + Duration::from_secs(*s);
            signals.heard(XM5, "DEN", (-60, false), true, now);
            !signals.due(now).is_empty()
        });
        calls.collect()
    }

    #[test]
    fn called_when_switched_on_a_few_times() {
        let (mut signals, start) = (Signals::default(), Instant::now());
        assert_eq!(hear(&mut signals, start, (0, 100)), [3, 15, 27]);
        // In vain: on a phone, most likely. A short silence isn't enough now.
        assert!(hear(&mut signals, start, (130, 200)).is_empty());
        let next = 200 + SILENCE_IN_VAIN.as_secs();
        assert_eq!(hear(&mut signals, start, (next, next + 10)), [next + 3]);
    }

    #[test]
    fn let_go_they_arent_taken_back_until_they_were_off() {
        let (mut signals, start) = (Signals::default(), Instant::now());
        let at = |s: u64| start + Duration::from_secs(s);
        assert_eq!(hear(&mut signals, start, (0, 5)), [3]);
        signals.connected(XM5, at(6));
        assert!(signals.due(at(20)).is_empty(), "they came");
        signals.connected(XM5, at(60));
        assert!(hear(&mut signals, start, (65, 120)).is_empty());
        assert_eq!(hear(&mut signals, start, (145, 150)), [148]);
    }

    #[test]
    fn switched_off_again_they_arent_called() {
        let (mut signals, start) = (Signals::default(), Instant::now());
        signals.heard(XM5, "DEN", (-60, false), true, start);
        assert!(signals.due(start + Duration::from_secs(12)).is_empty());
        // Another server decides: nothing is due here.
        signals.heard(XM5, "DEN", (-60, false), false, start + SILENCE * 2);
        assert!(signals.due(start + SILENCE * 2 + LISTEN_FOR).is_empty());
    }

    #[test]
    fn the_node_that_hears_them_best_calls() {
        let view = |full: bool, offset_db: i8| NodeView {
            full,
            offset_db,
            ..NodeView::default()
        };
        let mut views = BTreeMap::from([
            ("A".to_owned(), view(false, 0)),
            ("B".to_owned(), view(false, 0)),
            ("C".to_owned(), view(true, 0)),
        ]);
        let rules = Rules::from_settings(&crate::web::settings::Roaming::default());
        let mut readings = BTreeMap::from([
            ("A".to_owned(), (-70, false)),
            ("B".to_owned(), (-55, false)),
            ("C".to_owned(), (-40, false)),
            ("GONE".to_owned(), (-30, false)),
        ]);
        let best = |r: &_, v: &_| caller(r, v, &rules);
        assert_eq!(best(&readings, &views).as_deref(), Some("B"));
        readings.insert("B".to_owned(), (-55, true));
        assert_eq!(best(&readings, &views).as_deref(), Some("A"));
        views.get_mut("A").unwrap().bluetooth_off = true;
        assert_eq!(best(&readings, &views), None);
    }

    #[test]
    fn a_node_is_told_once_and_again_after_a_restart() {
        let mut signals = Signals::default();
        assert!(signals.watch("DEN", &[]).is_none(), "nothing to say");
        let list = [Watched::new(XM5, "WH-1000XM5")];
        let message = signals.watch("DEN", &list);
        assert_eq!(message, Some(Message::AudioWatch(list.to_vec())));
        assert!(signals.watch("DEN", &list).is_none());
        signals.node_gone("DEN");
        assert!(signals.watch("DEN", &list).is_some());
        assert!(signals.watch("DEN", &[]).is_some(), "none any more");
    }
}
