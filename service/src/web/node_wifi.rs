//! Wi-Fi for many nodes at once (docs/node-wifi.md): the saved Wi-Fi that new
//! nodes are given, and changes sent to several nodes.
//!
//! - `POST /api/v1/wifi/saved` `{"ssid", "password"}` saves one, `DELETE`
//!   takes it away. It's a secret the servers of a cluster share
//!   ([`SAVED`]); the state says only its name.
//! - `POST /api/v1/wifi/change` `{"nodes": [serial, …], "test", "saved": true}`
//!   (or `"ssid"` and `"password"`) sends a change to each node, through the
//!   server that holds it: `POST /api/v1/nodes/<serial>/wifi/change`.
//! - The state's `node_wifi`, for an administrator: `{"saved": {"ssid"},
//!   "change": {"id", "ssid", "test", "running", "nodes": [{"serial",
//!   "state", "why"}]}}`.
//!
//! A node with firmware 0.21.0 takes a change over Wi-Fi too, and tests it
//! itself (`WIFI_CHANGE`, protocol/tunnel.md §8): it is out of reach
//! meanwhile, so only it can go back. What it says of a change is in its
//! `wifi_change`, whichever server it comes back to.
//!
//! A new node is one on USB without a Wi-Fi network that wasn't known when
//! the saved Wi-Fi was first set: [`GIVEN`] marks those that aren't new, so a
//! node told to forget its network isn't given one again.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use log::{info, warn};
use serde::Deserialize;
use serde_json::{json, Value};
use zeroize::Zeroizing;

use super::http::valid_serial;
use super::model::Link;
use super::pairing::{refused, Refused};
use super::{plays, Shared, WIFI_SETUP_FIRMWARE};
use crate::tunnel::message::{Message, WifiPassword, MAX_SSID, MAX_WIFI_PASSWORD};

// =============================================================================
// Constants
// =============================================================================

/// The first firmware that takes `WIFI_CHANGE`.
pub const WIFI_CHANGE_FIRMWARE: [u8; 3] = [0, 21, 0];

/// The shared item with the saved Wi-Fi: `{"ssid", "password"}`.
pub const SAVED: &str = "secret/wifi/saved";

/// Shared items, one per node that isn't new: `{}`.
const GIVEN: &str = "wifi_given/";

/// A node that hasn't said how its change went by then isn't waited for any
/// more: it tries for 90 s, then needs up to a minute to be back.
const CHANGE_WAIT: Duration = Duration::from_secs(4 * 60);

/// A new node that couldn't be given the saved Wi-Fi is tried again after
/// this.
const GIVE_AGAIN: Duration = Duration::from_secs(60);

/// The most nodes in one change.
const MAX_NODES: usize = 256;

// =============================================================================
// Types
// =============================================================================

/// A network's name and password, checked.
#[derive(Clone)]
pub struct Network {
    ssid: String,
    password: Zeroizing<String>,
}

/// What a node said of its last change (`WIFI_CHANGE_STATE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Said {
    /// The change.
    pub id: u32,
    /// How it went: `WIFI_CHANGE_STATE`'s `state`.
    pub state: u8,
    /// Why, for one refused or taken back.
    pub why: i8,
}

/// The last change sent to several nodes from this server's window.
struct Change {
    id: u32,
    ssid: String,
    test: bool,
    started: Instant,
    /// Per node, why it couldn't be sent, if it couldn't.
    nodes: Vec<(String, Option<String>)>,
}

/// This server's part of it.
#[derive(Default)]
pub struct NodeWifi {
    change: Mutex<Option<Change>>,
    /// When each new node was last tried.
    given: Mutex<HashMap<String, Instant>>,
}

#[derive(Deserialize)]
struct ChangeAsk {
    nodes: Vec<String>,
    #[serde(default = "yes")]
    test: bool,
    #[serde(default)]
    saved: bool,
    #[serde(default)]
    ssid: String,
    #[serde(default)]
    password: String,
}

/// What one node is asked, by the server its window is on.
#[derive(Deserialize)]
struct NodeAsk {
    id: u32,
    test: bool,
    ssid: String,
    password: String,
}

#[derive(Deserialize)]
struct SaveAsk {
    ssid: String,
    #[serde(default)]
    password: String,
}

// =============================================================================
// Helpers
// =============================================================================

fn yes() -> bool {
    true
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why a change was refused or taken back, in words.
fn why_text(said: Said) -> &'static str {
    match (said.state, said.why) {
        (_, -3) => "Wrong password",
        (_, -2) => "It didn't find the network. Nodes only see 2.4 GHz networks",
        (_, 2) => "It joined, but got no address from the network",
        (_, 3) => "It joined, but couldn't reach a Blueteeth server from there",
        (_, 4) => "It restarted while trying",
        (_, 5) => "It couldn't store the network",
        (_, 6) => "It didn't accept the name or password",
        (_, 7) => "It was busy: updating, or being set up from a phone",
        _ => "It couldn't join",
    }
}

/// Where one node's change is: its state for the window, and why. `node` is
/// its entry in the state, if it has one.
fn progress(change: &Change, sent: Option<&str>, node: Option<&Value>, now: Instant) -> Value {
    if let Some(why) = sent {
        return json!({ "state": "refused", "why": why });
    }
    let late = now.saturating_duration_since(change.started) >= CHANGE_WAIT;
    let waiting = |word: &str| json!({ "state": if late { "lost" } else { word }, "why": null });
    let Some(node) = node else {
        return waiting("trying");
    };
    let said = &node["wifi_change"];
    if said["id"] != change.id {
        return waiting("trying");
    }
    match said["state"].as_str() {
        Some("stored") => {
            let wifi = &node["wifi"];
            let on = node["plugged_in"] == true
                && wifi["ssid"] == change.ssid.as_str()
                && wifi["state"] == "connected";
            if on {
                json!({ "state": "kept", "why": null })
            } else {
                waiting("joining")
            }
        }
        Some(word @ ("kept" | "went_back" | "refused")) => {
            json!({ "state": word, "why": said["why"] })
        }
        _ => waiting("trying"),
    }
}

// =============================================================================
// Public API
// =============================================================================

impl Network {
    /// Checks a name and password as typed. The password is wiped when
    /// dropped, refused or not.
    ///
    /// # Errors
    /// [`Refused`] 400 says what's wrong.
    pub fn new(ssid: String, password: String) -> Result<Self, Refused> {
        let password = Zeroizing::new(password);
        if ssid.is_empty() || ssid.len() > MAX_SSID || ssid.contains('\0') {
            return Err(refused(400, "The network name must be 1 to 32 bytes"));
        }
        if !password.is_empty()
            && (!(8..=MAX_WIFI_PASSWORD).contains(&password.len()) || password.contains('\0'))
        {
            return Err(refused(
                400,
                "The password must be 8 to 63 characters (or empty for an open network)",
            ));
        }
        Ok(Self { ssid, password })
    }

    fn sealed(&self) -> WifiPassword {
        WifiPassword::new(self.password.as_bytes().to_vec())
    }

    /// The `WIFI_SETUP` that sends it to a node on USB.
    #[must_use]
    pub fn setup(&self) -> Message {
        Message::WifiSetup {
            ssid: self.ssid.clone().into_bytes(),
            password: self.sealed(),
        }
    }
}

impl Said {
    /// As the state shows it: a node's `wifi_change`.
    #[must_use]
    pub fn json(self) -> Value {
        let state = match self.state {
            0 => "refused",
            1 => "trying",
            2 => "kept",
            3 => "went_back",
            _ => "stored",
        };
        let why = matches!(self.state, 0 | 3).then(|| why_text(self));
        json!({ "id": self.id, "state": state, "why": why })
    }
}

impl Shared {
    /// The saved Wi-Fi, if there is one.
    fn saved_wifi(&self) -> Option<Network> {
        let item = self.computers().sharing().get(SAVED)?;
        let text = |key: &str| item[key].as_str().map(str::to_owned);
        Network::new(text("ssid")?, text("password")?).ok()
    }

    fn publish_wifi(&self, key: &str, value: Option<Value>) {
        let parts = self.computers().sharing().set(key, value);
        self.computers().share_out(&parts, None);
    }

    /// `POST /api/v1/wifi/saved`: every node known now without one isn't new.
    ///
    /// # Errors
    /// [`Refused`]: 400 for a name or password no network has, 409 on a
    /// client.
    pub fn save_wifi(&self, body: &[u8]) -> Result<Value, Refused> {
        let ask: SaveAsk = serde_json::from_slice(body)
            .map_err(|_| refused(400, "send {\"ssid\": \"…\", \"password\": \"…\"}"))?;
        let network = Network::new(ask.ssid, ask.password)?;
        let sharing = self.computers().sharing();
        if crate::role::is_client() {
            return Err(refused(409, "This PC is a client. Save it on a server"));
        }
        if !sharing.started() || sharing.adopting() {
            return Err(refused(
                409,
                "The servers' shared settings are still arriving. Try again in a moment",
            ));
        }
        if sharing.get(SAVED).is_none() {
            let mut known: BTreeSet<String> = self.computers().known_nodes().into_iter().collect();
            known.extend(self.config().nodes.keys().cloned());
            known.extend(self.model().nodes.iter().map(|n| n.serial.clone()));
            known.retain(|serial| !crate::computers::is_computer_id(serial));
            for serial in known {
                self.wifi_was_given(&serial);
            }
        }
        self.publish_wifi(
            SAVED,
            Some(json!({ "ssid": network.ssid, "password": *network.password })),
        );
        info!("window: saved a Wi-Fi network for new nodes");
        Ok(json!({ "saved": true }))
    }

    /// `DELETE /api/v1/wifi/saved`.
    ///
    /// # Errors
    /// [`Refused`]: 404 if none is saved, 409 on a client.
    pub fn forget_saved_wifi(&self) -> Result<Value, Refused> {
        if crate::role::is_client() {
            return Err(refused(409, "This PC is a client. Change it on a server"));
        }
        if self.computers().sharing().get(SAVED).is_none() {
            return Err(refused(404, "No Wi-Fi is saved"));
        }
        self.publish_wifi(SAVED, None);
        info!("window: removed the saved Wi-Fi network");
        Ok(json!({ "saved": false }))
    }

    /// Node `serial` isn't new any more.
    fn wifi_was_given(&self, serial: &str) {
        let key = format!("{GIVEN}{serial}");
        if self.computers().sharing().get(&key).is_none() {
            self.publish_wifi(&key, Some(json!({})));
        }
    }

    /// Node `serial` was removed: it's new if it comes back.
    pub(super) fn wifi_node_forgotten(&self, serial: &str) {
        let key = format!("{GIVEN}{serial}");
        if !crate::role::is_client() && self.computers().sharing().get(&key).is_some() {
            self.publish_wifi(&key, None);
        }
    }

    /// Gives new nodes the saved Wi-Fi: this server's own, and its clients',
    /// which don't have it. About once a second, on servers.
    pub fn new_nodes_wifi_tick(shared: &Arc<Self>, now: Instant) {
        let sharing = shared.computers().sharing();
        if sharing.adopting() || !shared.config().settings.network.wifi_nodes {
            return;
        }
        let Some(network) = shared.saved_wifi() else {
            return;
        };
        // Serial, whether it has a network, and its client if not here.
        let mut seen: Vec<(String, bool, Option<String>)> = Vec::new();
        for node in &shared.model().nodes {
            let takes = node.firmware.is_some_and(|f| f >= WIFI_SETUP_FIRMWARE);
            if let (true, true, Some(wifi)) = (node.plugged_in, takes, &node.wifi) {
                if wifi.configured || node.link == Link::Usb {
                    seen.push((node.serial.clone(), wifi.configured, None));
                }
            }
        }
        for (id, _, status) in shared.computers().remote_status() {
            if !shared.computers().is_client(&id) {
                continue; // another server sees to its own
            }
            for node in plays::list(&status["nodes"]) {
                let configured = node["wifi"]["configured"].as_bool();
                if let (Some(serial), Some(configured), Some(true)) = (
                    node["serial"].as_str(),
                    configured,
                    node["plugged_in"].as_bool(),
                ) {
                    if configured || node["link"] == "usb" {
                        seen.push((serial.to_owned(), configured, Some(id.clone())));
                    }
                }
            }
        }
        for (serial, configured, client) in seen {
            if crate::computers::is_computer_id(&serial)
                || sharing.get(&format!("{GIVEN}{serial}")).is_some()
            {
                continue;
            }
            if configured {
                shared.wifi_was_given(&serial);
                continue;
            }
            {
                let mut given = lock(&shared.node_wifi.given);
                if given
                    .get(&serial)
                    .is_some_and(|at| now.saturating_duration_since(*at) < GIVE_AGAIN)
                {
                    continue;
                }
                given.insert(serial.clone(), now);
            }
            let (shared, network) = (shared.clone(), network.clone());
            let give = move || {
                let result = match client {
                    None => shared
                        .send_wifi_setup(&serial, network.setup())
                        .map_err(|e| e.to_string()),
                    Some(id) => shared
                        .ask_server(
                            &id,
                            "POST",
                            &format!("/api/v1/nodes/{serial}/wifi"),
                            &json!({ "ssid": network.ssid, "password": *network.password }),
                        )
                        .map(drop)
                        .map_err(|e| e.text),
                };
                match result {
                    Ok(()) => {
                        info!("node {serial}: new; given the saved Wi-Fi network");
                        shared.wifi_was_given(&serial);
                    }
                    Err(why) => warn!("node {serial}: can't give it the saved Wi-Fi: {why}"),
                }
            };
            // A client is asked over the network: not on this thread.
            if let Err(e) = thread::Builder::new()
                .name("new-node-wifi".into())
                .spawn(give)
            {
                warn!("can't give a new node the saved Wi-Fi: {e}");
            }
        }
    }

    /// `POST /api/v1/nodes/<serial>/wifi/change`, for a node here.
    ///
    /// # Errors
    /// [`Refused`]: 400 for what isn't valid, 409 when it can't be sent.
    pub fn change_node_wifi(&self, serial: &str, body: &[u8]) -> Result<Value, Refused> {
        let ask: NodeAsk = serde_json::from_slice(body)
            .map_err(|_| refused(400, "send the change's id, ssid, password and test"))?;
        let network = Network::new(ask.ssid, ask.password)?;
        self.send_wifi_change(serial, ask.id, &network, ask.test)
            .map_err(|text| refused(409, text))?;
        Ok(json!({ "sent": true }))
    }

    /// Sends one node a change. Over USB, firmware that can't test takes one
    /// without a test.
    fn send_wifi_change(
        &self,
        serial: &str,
        id: u32,
        network: &Network,
        test: bool,
    ) -> Result<(), String> {
        if self.model().board_of(serial).0 == crate::firmware::SOFTWARE_BOARD {
            return Err("A software node has no Wi-Fi of its own".into());
        }
        let Some((link, firmware)) = self.model().node_link(serial) else {
            return Err("It's offline, so it still has its old network".into());
        };
        let Some(firmware) = firmware else {
            return Err("It has only just connected. Try again in a moment".into());
        };
        let message = if firmware >= WIFI_CHANGE_FIRMWARE {
            if self.model().wifi_change_running(serial, CHANGE_WAIT) {
                return Err("It's still trying another change".into());
            }
            Message::WifiChange {
                id,
                test,
                ssid: network.ssid.clone().into_bytes(),
                password: network.sealed(),
            }
        } else if link == Link::Usb && !test && firmware >= WIFI_SETUP_FIRMWARE {
            network.setup()
        } else if link == Link::Usb {
            return Err(
                "Its firmware can't test a network. Update it to 0.21.0 or newer, or change it without the test"
                    .into(),
            );
        } else {
            return Err(
                "Its firmware takes a new network only over USB. Update it to 0.21.0 or newer"
                    .into(),
            );
        };
        if matches!(message, Message::WifiSetup { .. }) {
            // It says nothing of a change by itself.
            self.model().node_wifi_change(
                serial,
                Said {
                    id,
                    state: 4,
                    why: 0,
                },
            );
        }
        self.send_to(serial, message)
            .map_err(|_| "It has just disconnected".to_owned())?;
        info!("window: asked node {serial} to change its Wi-Fi network (test: {test})");
        Ok(())
    }

    /// `POST /api/v1/wifi/change`: sends it to every node, those here at once
    /// and the others through the servers that hold them.
    ///
    /// # Errors
    /// [`Refused`]: 400 for what isn't valid, 409 while another runs or if no
    /// Wi-Fi is saved, 500 without randomness or a thread.
    pub fn change_wifi(shared: &Arc<Self>, body: &[u8]) -> Result<Value, Refused> {
        let ask: ChangeAsk = serde_json::from_slice(body)
            .map_err(|_| refused(400, "send the nodes, and saved or an ssid and password"))?;
        let network = if ask.saved {
            shared
                .saved_wifi()
                .ok_or_else(|| refused(409, "No Wi-Fi is saved"))?
        } else {
            Network::new(ask.ssid, ask.password)?
        };
        let nodes: BTreeSet<String> = ask.nodes.into_iter().collect();
        if nodes.is_empty() || nodes.len() > MAX_NODES || !nodes.iter().all(|s| valid_serial(s)) {
            return Err(refused(400, "Choose the nodes to change"));
        }
        if shared.wifi_change_json(&shared.state_now()["nodes"])["running"] == true {
            return Err(refused(409, "Another change is still running"));
        }
        let mut bytes = [0; 4];
        getrandom::fill(&mut bytes).map_err(|_| refused(500, "No random numbers for an id"))?;
        let id = u32::from_le_bytes(bytes);
        let test = ask.test;
        *lock(&shared.node_wifi.change) = Some(Change {
            id,
            ssid: network.ssid.clone(),
            test,
            started: Instant::now(),
            nodes: nodes.iter().map(|s| (s.clone(), None)).collect(),
        });
        info!("window: changing the Wi-Fi of {} node(s)", nodes.len());

        // Those that other servers hold, by server: one that doesn't answer
        // holds up only its own.
        let mut elsewhere: HashMap<String, Vec<String>> = HashMap::new();
        for serial in nodes {
            match shared.node_elsewhere(&serial) {
                Some(server) => elsewhere.entry(server).or_default().push(serial),
                None => {
                    if let Err(why) = shared.send_wifi_change(&serial, id, &network, test) {
                        shared.wifi_not_sent(id, &serial, &why);
                    }
                }
            }
        }
        for (server, serials) in elsewhere {
            let (ours, network) = (shared.clone(), network.clone());
            let ask_them = move || {
                let body = json!({
                    "id": id, "test": test, "ssid": network.ssid, "password": *network.password,
                });
                for serial in serials {
                    let path = format!("/api/v1/nodes/{serial}/wifi/change");
                    if let Err(e) = ours.ask_server(&server, "POST", &path, &body) {
                        let why = if e.status == 403 || e.status == 404 {
                            "The server it's connected to needs a newer Blueteeth".to_owned()
                        } else {
                            e.text
                        };
                        ours.wifi_not_sent(id, &serial, &why);
                    }
                }
            };
            thread::Builder::new()
                .name("wifi-change".into())
                .spawn(ask_them)
                .map_err(|e| refused(500, format!("Can't start it: {e}")))?;
        }
        Ok(json!({ "id": id }))
    }

    fn wifi_not_sent(&self, id: u32, serial: &str, why: &str) {
        let mut change = lock(&self.node_wifi.change);
        let Some(change) = change.as_mut().filter(|c| c.id == id) else {
            return;
        };
        for (node, problem) in &mut change.nodes {
            if node == serial {
                *problem = Some(why.to_owned());
            }
        }
    }

    /// The last change, with where each node is by `nodes`, the state's.
    fn wifi_change_json(&self, nodes: &Value) -> Value {
        let change = lock(&self.node_wifi.change);
        let Some(change) = change.as_ref() else {
            return Value::Null;
        };
        let now = Instant::now();
        let each: Vec<Value> = change
            .nodes
            .iter()
            .map(|(serial, sent)| {
                let node = plays::list(nodes)
                    .iter()
                    .find(|n| n["serial"] == serial.as_str());
                let mut at = progress(change, sent.as_deref(), node, now);
                at["serial"] = json!(serial);
                at
            })
            .collect();
        let running = each
            .iter()
            .any(|n| n["state"] == "trying" || n["state"] == "joining");
        json!({
            "id": change.id,
            "ssid": change.ssid,
            "test": change.test,
            "running": running,
            "nodes": each,
        })
    }

    /// The state's `node_wifi`. The password is never in it.
    #[must_use]
    pub fn node_wifi_json(&self, nodes: &Value) -> Value {
        let saved = self
            .saved_wifi()
            .map(|n| json!({ "ssid": n.ssid, "open": n.password.is_empty() }));
        json!({
            "saved": saved,
            "client": crate::role::is_client(),
            "change": self.wifi_change_json(nodes),
        })
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use std::net::Ipv4Addr;
    use std::sync::mpsc::{channel, Receiver};

    use super::*;
    use crate::tunnel::message::WifiStatus;
    use crate::web::logs::LogRing;
    use crate::web::settings::Config;

    fn shared() -> Arc<Shared> {
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        shared.start_computers(None);
        shared.start_sharing_in(None, None, None);
        shared.edit_settings_anyway(|c| c.settings.network.wifi_nodes = true);
        shared
    }

    fn connect(shared: &Shared, serial: &str, link: Link, firmware: [u8; 3]) -> Receiver<Message> {
        let (outputs, sent) = channel();
        shared.node_attached(serial, outputs);
        shared.model().node_found(serial, link);
        shared.model().node_hello(serial, firmware, 1, 5);
        sent
    }

    fn wifi(shared: &Shared, serial: &str, ssid: &str) {
        let configured = !ssid.is_empty();
        let status = WifiStatus {
            configured,
            link_status: if configured { 3 } else { 0 },
            rssi: -50,
            ipv4: Ipv4Addr::UNSPECIFIED,
            net: 0,
            ssid: ssid.into(),
            channel: 1,
        };
        shared.model().node_wifi(serial, status);
    }

    fn nodes(shared: &Shared) -> Value {
        let config = shared.config().clone();
        let now = Instant::now();
        shared.model().state_json(&config, &Value::Null, now)["nodes"].clone()
    }

    fn node_states(shared: &Shared) -> Vec<(String, String)> {
        shared.node_wifi_json(&nodes(shared))["change"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| {
                let text = |k: &str| n[k].as_str().unwrap().to_owned();
                (text("serial"), text("state"))
            })
            .collect()
    }

    fn pairs(of: &[(&str, &str)]) -> Vec<(String, String)> {
        of.iter().map(|(a, b)| ((*a).into(), (*b).into())).collect()
    }

    #[test]
    fn a_change_goes_to_each_node_and_says_how_each_went() {
        let shared = shared();
        let a = connect(&shared, "A1", Link::Wifi, WIFI_CHANGE_FIRMWARE);
        let b = connect(&shared, "B2", Link::Usb, WIFI_CHANGE_FIRMWARE);
        let old = connect(&shared, "C3", Link::Wifi, [0, 20, 3]);
        let change = |test: bool| {
            json!({"nodes": ["A1", "B2", "C3", "D4"], "test": test,
                   "ssid": "New", "password": "abcdefgh"})
            .to_string()
        };
        let id = Shared::change_wifi(&shared, change(true).as_bytes()).unwrap()["id"].clone();
        let id = u32::try_from(id.as_u64().unwrap()).unwrap();
        for sent in [&a, &b] {
            let Message::WifiChange {
                id: sent_id,
                test: true,
                ssid,
                password,
            } = sent.try_recv().unwrap()
            else {
                panic!("not a change");
            };
            assert_eq!(
                (sent_id, &ssid[..], password.text()),
                (id, &b"New"[..], Some("abcdefgh"))
            );
        }
        assert!(old.try_recv().is_err(), "it takes one only over USB");
        let refused = [("C3", "refused"), ("D4", "refused")];
        let all = |two: [(&str, &str); 2]| pairs(&[two, refused].concat());
        assert_eq!(
            node_states(&shared),
            all([("A1", "trying"), ("B2", "trying")])
        );
        let again = Shared::change_wifi(&shared, change(true).as_bytes());
        assert_eq!(again.unwrap_err().status, 409, "one at a time");

        let said = |state, why| Said { id, state, why };
        shared.model().node_wifi_change("A1", said(3, -3));
        shared.model().node_wifi_change("B2", said(2, 0));
        assert_eq!(
            node_states(&shared),
            all([("A1", "went_back"), ("B2", "kept")])
        );
        let state = shared.node_wifi_json(&nodes(&shared));
        assert_eq!(state["change"]["running"], false);
        assert_eq!(state["change"]["nodes"][0]["why"], "Wrong password");
        assert!(!state.to_string().contains("abcdefgh"));

        // Without a test: done once the node is there on the new network.
        let id = Shared::change_wifi(&shared, change(false).as_bytes()).unwrap()["id"].clone();
        let id = u32::try_from(id.as_u64().unwrap()).unwrap();
        for serial in ["A1", "B2"] {
            let stored = Said {
                id,
                state: 4,
                why: 0,
            };
            shared.model().node_wifi_change(serial, stored);
        }
        wifi(&shared, "A1", "Old");
        wifi(&shared, "B2", "New");
        assert_eq!(
            node_states(&shared),
            all([("A1", "joining"), ("B2", "kept")])
        );
    }

    #[test]
    fn a_node_that_never_says_is_given_up() {
        let change = Change {
            id: 1,
            ssid: "New".into(),
            test: true,
            started: Instant::now(),
            nodes: Vec::new(),
        };
        let at = |after| progress(&change, None, None, change.started + after)["state"].clone();
        assert_eq!(at(Duration::from_secs(100)), "trying");
        assert_eq!(at(CHANGE_WAIT), "lost");
    }

    #[test]
    fn only_new_nodes_are_given_the_saved_wifi_and_only_once() {
        let shared = shared();
        let known = connect(&shared, "A1", Link::Usb, [0, 20, 3]);
        wifi(&shared, "A1", "");
        let start = Instant::now();
        let given = |sent: &Receiver<Message>, now: Instant| {
            Shared::new_nodes_wifi_tick(&shared, now);
            sent.recv_timeout(Duration::from_millis(300)).ok()
        };
        assert!(given(&known, start).is_none(), "nothing is saved");

        let bad = shared.save_wifi(br#"{"ssid": "Home", "password": "short"}"#);
        assert_eq!(bad.unwrap_err().status, 400);
        shared
            .save_wifi(br#"{"ssid": "Home", "password": "abcdefgh"}"#)
            .unwrap();
        let state = shared.node_wifi_json(&Value::Null);
        assert_eq!(state["saved"], json!({"ssid": "Home", "open": false}));
        assert!(!state.to_string().contains("abcdefgh"));
        assert!(given(&known, start).is_none(), "it was known before");

        let new = connect(&shared, "B2", Link::Usb, [0, 20, 3]);
        assert!(
            given(&new, start).is_none(),
            "it hasn't said if it has a network"
        );
        wifi(&shared, "B2", "");
        let Some(Message::WifiSetup { ssid, password }) = given(&new, start) else {
            panic!("not given");
        };
        assert_eq!(
            (&ssid[..], password.text()),
            (&b"Home"[..], Some("abcdefgh"))
        );
        // Noted on the thread that sent it, just after.
        let noted = || {
            let sharing = shared.computers().sharing();
            sharing.get(&format!("{GIVEN}B2")).is_some()
        };
        while !noted() {
            assert!(start.elapsed() < Duration::from_secs(30), "never noted");
            thread::sleep(Duration::from_millis(5));
        }
        // Told to forget it: it isn't given it again, until it's removed.
        let later = start + GIVE_AGAIN * 2;
        assert!(given(&new, later).is_none());
        shared.wifi_node_forgotten("B2");
        assert!(given(&new, later).is_some());

        // One that came with a network of its own keeps to what it's told.
        let own = connect(&shared, "C3", Link::Usb, [0, 20, 3]);
        wifi(&shared, "C3", "Other");
        assert!(given(&own, start).is_none());
        wifi(&shared, "C3", "");
        assert!(given(&own, start).is_none());

        shared.forget_saved_wifi().unwrap();
        assert_eq!(shared.node_wifi_json(&Value::Null)["saved"], Value::Null);
    }
}
