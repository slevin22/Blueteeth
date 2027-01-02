//! TV boxes (`docs/tv-plan.md`): what this server reaches them by, and what
//! the window asks of them.
//!
//! A box is reached through a node that is its Bluetooth remote
//! (`protocol/tunnel.md` §26), by the server holding that node, or over the
//! home network ([`crate::tv_net`]), by the server that was paired with it.
//! Bluetooth goes first, as it has a mouse and a game controller too, unless
//! the box's settings say otherwise.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use log::{info, warn};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::model::NodeState;
use super::pairing::{refused, Refused};
use super::settings::Config;
use super::{plays, quick, Shared};
use crate::tunnel::message::{Message, TvSet, TvState, MAX_TV_NAME};
use crate::tv::{Tvs, Way};
use crate::tv_net::{self, Identity, Link, Pairing, TvError};
use crate::tvs::{tv_choice, tv_of, TvBox};

// =============================================================================
// Constants
// =============================================================================

/// How long a box may pair with a node, in seconds.
const PAIR_FOR: u16 = 180;
/// How long the code it shows may be typed.
const CODE_FOR: Duration = Duration::from_secs(300);
/// The most boxes there can be.
const MAX_TVS: usize = 16;
/// What a box is called until somebody names it.
const USUAL_NAME: &str = "Google TV";

// =============================================================================
// Types
// =============================================================================

/// A box this server is connected to over the home network.
struct NetLink {
    /// Its address in the settings when this was opened.
    host: String,
    /// The one it was found at since, if it has another now.
    moved: Option<String>,
    cert: String,
    number: u64,
    /// `None`: its address or this server's certificate can't be used.
    link: Option<Link>,
}

/// A box that shows a code.
struct Typing {
    host: IpAddr,
    since: Instant,
    pairing: Pairing,
}

/// The boxes this server reaches, and what pairing with one needs.
#[derive(Default)]
pub struct TvTools {
    tvs: Tvs,
    /// Tells connections apart.
    numbers: AtomicU64,
    /// Each connected node's.
    nodes: Mutex<HashMap<String, u64>>,
    /// By box id.
    links: Mutex<HashMap<String, NetLink>>,
    /// The box a node that pairs now is to belong to, if there's one already.
    pairs_for: Mutex<HashMap<String, String>>,
    /// The other server that reaches each box, as last looked at.
    reached: Mutex<BTreeMap<String, Option<String>>>,
    typing: Mutex<Option<Typing>>,
    /// The folder of this server's certificate for boxes.
    secrets: Mutex<Option<PathBuf>>,
}

// =============================================================================
// Helpers
// =============================================================================

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A node's `tv` in the state: null if it can't be a box's remote.
pub(super) fn node_json(node: &NodeState) -> Value {
    if !node.plugged_in || !node.board.as_ref().is_some_and(|b| b.tv) {
        return Value::Null;
    }
    json!({ "state": node.tv.map(word), "full": node.tv_full })
}

fn word(state: TvState) -> &'static str {
    match state {
        TvState::None => "none",
        TvState::Pairing => "pairing",
        TvState::Away => "away",
        TvState::Connected => "connected",
        TvState::Ready => "ready",
    }
}

/// Whether a node whose box is `state` has one.
pub(super) fn in_use(state: TvState) -> bool {
    matches!(state, TvState::Away | TvState::Connected | TvState::Ready)
}

/// The id of the box that pairs with node `serial`: always the same, so two
/// servers that hold the node in turn make one box of it.
fn id_of_node(serial: &str) -> String {
    crate::hex::encode(&Sha256::digest(serial)[..4])
}

/// As much of `name` as a node can say.
fn short(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars().filter(|c| !c.is_control()) {
        if out.len() + c.len_utf8() > MAX_TV_NAME {
            break;
        }
        out.push(c);
    }
    let out = out.trim_end();
    if out.is_empty() { "Blueteeth" } else { out }.to_owned()
}

/// A name for a new box that none of `tvs` has.
fn free_name(tvs: &BTreeMap<String, TvBox>) -> String {
    let taken = |name: &str| tvs.values().any(|tv| tv.name == name);
    let more = (2..).map(|n| format!("{USUAL_NAME} {n}"));
    let mut names = std::iter::once(USUAL_NAME.to_owned()).chain(more);
    names.find(|name| !taken(name)).unwrap_or_default()
}

fn no_box() -> Refused {
    refused(404, "There is no such TV box any more")
}

impl From<TvError> for Refused {
    fn from(e: TvError) -> Self {
        let text = match &e {
            TvError::WrongCode => e.to_string(),
            TvError::Io(_) => {
                format!("The TV box didn't answer ({e}). Is it on, and on this network?")
            }
            _ => format!("The TV box can't be paired: {e}"),
        };
        refused(409, text)
    }
}

// =============================================================================
// Public API: for the devices
// =============================================================================

impl TvTools {
    /// A node is connected.
    pub(super) fn node_attached(&self, serial: &str) {
        let number = self.numbers.fetch_add(1, Ordering::Relaxed);
        lock(&self.nodes).insert(serial.to_owned(), number);
    }

    /// This server's certificate for boxes is kept in folder `secrets`.
    pub(super) fn keep_in(&self, secrets: Option<PathBuf>) {
        *lock(&self.secrets) = secrets;
    }

    fn identity(&self) -> Result<Identity, TvError> {
        let secrets = lock(&self.secrets);
        let none = || std::io::Error::other("there's no folder to keep its certificate in");
        Identity::load_or_make(secrets.as_deref().ok_or_else(none)?)
    }
}

impl Shared {
    pub(super) fn tv_tools(&self) -> &TvTools {
        &self.tv_tools
    }

    /// What devices here play on.
    #[must_use]
    pub fn tvs(&self) -> &Tvs {
        &self.tv_tools.tvs
    }

    /// The other server that reaches box `id`, `tv`, if this one doesn't: the
    /// one whose way is ready, the preferred one of two; without any, the one
    /// its node is on.
    #[must_use]
    pub fn tv_server(&self, id: &str, tv: &TvBox) -> Option<String> {
        let own = self.computers().own_id();
        if !tv.host.is_empty() && !tv.node.is_empty() {
            let here = self.outputs().contains_key(&tv.node);
            let holder = (!here)
                .then(|| self.computers().holder_of_node(&tv.node))
                .flatten();
            let of = |server: &str| self.computers().status_of(server);
            let by_network = if tv.server == own {
                let links = lock(&self.tv_tools.links);
                let link = links.get(id).and_then(|kept| kept.link.as_ref());
                link.is_some_and(Link::is_ready)
            } else {
                of(&tv.server).is_some_and(|status| status["tvs"][id]["ready"] == true)
            };
            let by_node = if here {
                self.tv_node_state(&tv.node) == Some(TvState::Ready)
            } else {
                holder.as_deref().and_then(of).is_some_and(|status| {
                    let nodes = plays::list(&status["nodes"]).iter();
                    let mut ours = nodes.filter(|n| n["serial"] == tv.node.as_str());
                    ours.any(|n| n["tv"]["state"] == "ready")
                })
            };
            if by_network && (!by_node || tv.network_first) {
                return (tv.server != own).then(|| tv.server.clone());
            }
        }
        if !tv.node.is_empty() {
            if self.outputs().contains_key(&tv.node) {
                return None;
            }
            if let Some(holder) = self.computers().holder_of_node(&tv.node) {
                return Some(holder);
            }
        }
        let by_network = !tv.host.is_empty() && tv.server != own;
        by_network.then(|| tv.server.clone())
    }

    /// A node said how it is with its box. One that has just paired becomes a
    /// box devices can play on.
    pub fn tv_status(shared: &Arc<Self>, serial: &str, state: TvState) {
        let before = {
            let mut model = shared.model();
            let node = model.nodes.iter_mut().find(|n| n.serial == serial);
            node.and_then(|n| n.tv.replace(state))
        };
        if before == Some(state) {
            return;
        }
        info!("node {serial}: TV box: {}", word(state));
        if state == TvState::None {
            lock(&shared.tv_tools.pairs_for).remove(serial);
        }
        Self::tvs_tick(shared);
        shared.state_changed();
    }

    /// Node `serial` has no room for a box's pairing.
    pub fn tv_refused(&self, serial: &str) {
        warn!(
            "node {serial}: no room for a TV box: it has all the Bluetooth LE pairings it can keep"
        );
        self.tv_full(serial, true);
        self.state_changed();
    }

    fn tv_full(&self, serial: &str, full: bool) {
        let mut model = self.model();
        if let Some(node) = model.nodes.iter_mut().find(|n| n.serial == serial) {
            node.tv_full = full;
        }
    }

    /// Nodes here that have a box of which the settings don't know: one just
    /// paired, or dropped as this server took over a cluster's settings.
    fn adopt_tvs(&self) {
        if crate::role::is_client() {
            return;
        }
        let paired: Vec<String> = {
            let model = self.model();
            let nodes = model.nodes.iter().filter(|n| n.plugged_in);
            let nodes = nodes.filter(|n| n.tv.is_some_and(in_use));
            nodes.map(|n| n.serial.clone()).collect()
        };
        for serial in paired {
            self.adopt_tv(&serial);
        }
    }

    /// Node `serial` has a box: so do the settings from now on.
    fn adopt_tv(&self, serial: &str) {
        let wanted = lock(&self.tv_tools.pairs_for).remove(serial);
        if self.config().tv_of_node(serial).is_some() {
            return;
        }
        let edited = self.edit_settings(|c| {
            let id = wanted
                .filter(|id| c.tvs.contains_key(id))
                .unwrap_or_else(|| id_of_node(serial));
            let name = free_name(&c.tvs);
            let tv = c.tvs.entry(id).or_insert_with(|| TvBox {
                name,
                ..TvBox::default()
            });
            serial.clone_into(&mut tv.node);
            Ok(())
        });
        match edited {
            Ok(_) => self.presentation_changed(),
            Err(e) => warn!("TV box of node {serial}: {}", Refused::from(e).text),
        }
    }

    /// Keeps the connections over the home network as the settings say, and
    /// has each box reached the best way there is now.
    pub fn tvs_tick(shared: &Arc<Self>) {
        shared.adopt_tvs();
        let all = {
            let config = shared.config();
            shared.tv_keys_changed(&config);
            config.tvs.clone()
        };
        shared.link_tvs(&all);
        let tools = &shared.tv_tools;
        for (id, tv) in &all {
            let way = shared.way_to(id, tv);
            let game = tv.game && matches!(way, Some(Way::Bluetooth(..)));
            tools.tvs.reach(id, way, game);
        }
        tools.tvs.retain(|id| all.contains_key(id));
        // Devices go to the server that reaches the box now.
        let reached: BTreeMap<String, Option<String>> = all
            .iter()
            .map(|(id, tv)| (id.clone(), shared.tv_server(id, tv)))
            .collect();
        let before = std::mem::replace(&mut *lock(&tools.reached), reached.clone());
        if reached
            .iter()
            .any(|(id, by)| before.get(id).is_some_and(|was| was != by))
        {
            shared.presentation_changed();
        }
    }

    /// What devices' buttons do on a box is as `config` has it.
    pub(super) fn tv_keys_changed(&self, config: &Config) {
        let each = config.devices.iter().filter_map(|(address, device)| {
            let keys = device.read_tv_keys().filter(|keys| !keys.is_empty())?;
            Some((address.clone(), Arc::new(keys)))
        });
        self.tvs().set_keys(each.collect());
    }

    fn link_tvs(self: &Arc<Self>, all: &BTreeMap<String, TvBox>) {
        let own = self.computers().own_id();
        let ours = |tv: &TvBox| tv.server == own && !tv.host.is_empty();
        let mut links = lock(&self.tv_tools.links);
        links.retain(|id, link| {
            let tv = all.get(id).filter(|tv| ours(tv));
            tv.is_some_and(|tv| {
                let there = tv.host == link.host || link.moved.as_ref() == Some(&tv.host);
                there && tv.cert == link.cert
            })
        });
        for (id, tv) in all.iter().filter(|(_, tv)| ours(tv)) {
            if links.contains_key(id) {
                continue;
            }
            let weak = Arc::downgrade(self);
            let changed = move || {
                if let Some(shared) = weak.upgrade() {
                    Self::tvs_tick(&shared);
                    shared.state_changed();
                }
            };
            let weak = Arc::downgrade(self);
            let (moved_id, cert) = (id.clone(), tv.cert.clone());
            let moved = move |to: IpAddr| {
                if let Some(shared) = weak.upgrade() {
                    shared.tv_moved(&moved_id, &cert, &to.to_string());
                }
            };
            let opened = tv.host.parse().map_err(|_| "its address isn't one".into());
            let opened = opened.and_then(|host| {
                let me = self.tv_tools.identity()?;
                Ok(Link::open(host, me, tv.cert.clone(), changed, moved)?)
            });
            let opened: Result<Link, Box<dyn std::error::Error>> = opened;
            if let Err(e) = &opened {
                warn!("TV box {id}: no connection over the home network: {e}");
            }
            let link = NetLink {
                host: tv.host.clone(),
                moved: None,
                cert: tv.cert.clone(),
                number: self.tv_tools.numbers.fetch_add(1, Ordering::Relaxed),
                link: opened.ok(),
            };
            links.insert(id.clone(), link);
        }
    }

    /// The box `id` with certificate `cert` was found at address `host`: the
    /// settings say so from now on, and its connection stays.
    fn tv_moved(&self, id: &str, cert: &str, host: &str) {
        // Before the settings: a look at both keeps the connection.
        if let Some(link) = lock(&self.tv_tools.links).get_mut(id) {
            if link.cert == cert {
                link.moved = Some(host.to_owned());
            }
        }
        self.edit_settings_anyway(|c| {
            if let Some(tv) = c.tvs.get_mut(id).filter(|tv| tv.cert == cert) {
                host.clone_into(&mut tv.host);
            }
        });
        info!("TV box {id}: its new address is saved");
    }

    /// How box `id` is reached from here now. One that isn't ready still gets
    /// what is pressed: its node waits some seconds for it.
    fn way_to(&self, id: &str, tv: &TvBox) -> Option<Way> {
        let node = self.tv_node_state(&tv.node);
        let bluetooth = || {
            let number = *lock(&self.tv_tools.nodes).get(&tv.node)?;
            let to: mpsc::Sender<Message> = self.outputs().get(&tv.node)?.clone();
            Some(Way::Bluetooth(number, to))
        };
        if node == Some(TvState::Ready) && !tv.network_first {
            return bluetooth();
        }
        let network = {
            let links = lock(&self.tv_tools.links);
            links.get(id).and_then(|kept| {
                let link = kept.link.as_ref().filter(|link| link.is_ready())?;
                Some(Way::Network(kept.number, link.sender()))
            })
        };
        network.or_else(|| matches!(node, Some(state) if in_use(state)).then(bluetooth)?)
    }

    /// How node `serial`, if it's connected here, is with its box.
    fn tv_node_state(&self, serial: &str) -> Option<TvState> {
        let model = self.model();
        let node = model.nodes.iter().find(|n| n.serial == serial)?;
        node.tv.filter(|_| node.plugged_in)
    }

    fn tv_is_ready(&self, id: &str, tv: &TvBox) -> bool {
        let links = lock(&self.tv_tools.links);
        let link = links.get(id).and_then(|kept| kept.link.as_ref());
        let by_network = link.is_some_and(Link::is_ready);
        drop(links);
        by_network || self.tv_node_state(&tv.node) == Some(TvState::Ready)
    }
}

// =============================================================================
// Public API: the state
// =============================================================================

impl Shared {
    /// What the boxes are called, by what a device's setting calls them.
    pub(super) fn tv_names(&self) -> HashMap<String, String> {
        let config = self.config();
        let all = config.tvs.iter();
        all.map(|(id, tv)| (tv_choice(id), tv.name.clone()))
            .collect()
    }

    /// The boxes paired with this server over the home network, for the other
    /// servers.
    pub(super) fn tv_links_status(&self) -> Value {
        let links = lock(&self.tv_tools.links);
        let each = links.iter().map(|(id, kept)| {
            let link = kept.link.as_ref();
            let ready = link.is_some_and(Link::is_ready);
            let problem = link.and_then(Link::problem);
            (id.clone(), json!({ "ready": ready, "problem": problem }))
        });
        Value::Object(each.collect())
    }

    /// This server's own devices that play on a box say so, as
    /// [`crate::console::Consoles::decorate`] has it for consoles.
    pub(super) fn decorate_tv_players(&self, state: &mut Value) {
        let config = self.config().clone();
        for device in plays::list_mut(&mut state["devices"]) {
            if device["connected"] != true {
                continue;
            }
            let set = device["address"].as_str().unwrap_or_default();
            let set = config.device(set).computer;
            let Some((id, tv)) = tv_of(&set).and_then(|id| config.tvs.get_key_value(id)) else {
                continue;
            };
            if device["plays_on"].is_string() {
                // Sent on to the server that reaches the box.
                device["read_by"] = device["plays_on"].take();
            } else {
                device["waiting"] = json!(!self.tv_is_ready(id, tv));
            }
            device["plays_on"] = json!(set);
        }
    }

    /// The boxes, for the window. `state`: with every server's nodes.
    pub(super) fn tvs_json(&self, state: &Value) -> Value {
        let all = self.config().tvs.clone();
        let own = self.computers().own_id();
        let remote = self.computers().remote_status();
        let ours = self.tv_links_status();
        let each = all.iter().map(|(id, tv)| {
            let node = plays::list(&state["nodes"])
                .iter()
                .find(|n| !tv.node.is_empty() && n["serial"] == tv.node.as_str());
            let node = node.filter(|n| n["plugged_in"] == true);
            let bluetooth = node.map(|n| n["tv"]["state"].clone());
            let theirs = remote.iter().find(|(server, ..)| *server == tv.server);
            let link = if tv.server == own {
                ours[id].clone()
            } else {
                theirs.map_or(Value::Null, |(.., status)| status["tvs"][id].clone())
            };
            let server_name = if tv.server == own {
                Some(self.computers().this_shown())
            } else {
                self.computers().name_of(&tv.server)
            };
            let network = (!tv.host.is_empty()).then(|| {
                json!({
                    "host": tv.host, "server": tv.server, "server_name": server_name,
                    "ready": link["ready"] == true, "problem": link["problem"],
                })
            });
            let by_node = bluetooth.as_ref().is_some_and(|state| state == "ready");
            let by_network = link["ready"] == true;
            let way = if by_node && !(tv.network_first && by_network) {
                Some("bluetooth")
            } else {
                by_network.then_some("network")
            };
            json!({
                "id": id, "name": tv.name, "game": tv.game, "node": tv.node,
                "network_first": tv.network_first,
                // Null: no node, or it isn't connected.
                "bluetooth": bluetooth, "network": network,
                "way": way, "ready": way.is_some(),
            })
        });
        each.collect()
    }
}

// =============================================================================
// Public API: the window
// =============================================================================

impl Shared {
    /// `POST /api/v1/nodes/<serial>/tv`: `{"action"}` is `pair` (with `name`,
    /// what the box lists the node as, and `tv`, the box it is if it's known
    /// already), `stop` (pairing) or `forget` (its box).
    ///
    /// # Errors
    /// [`Refused`]: 400, or 409 if the node can't now.
    pub fn node_tv(&self, serial: &str, body: &Value) -> Result<Value, Refused> {
        let message = match body["action"].as_str() {
            Some("pair") => {
                let can = {
                    let model = self.model();
                    let mut nodes = model.nodes.iter();
                    let node = nodes.find(|n| n.serial == serial && n.plugged_in);
                    node.and_then(|n| n.board.as_ref()).is_some_and(|b| b.tv)
                };
                if !can {
                    let why =
                        "This node can't be a TV box's remote. It takes a Pico or a software \
                               node with firmware 0.25.0.";
                    return Err(refused(409, why));
                }
                self.pairs_for(serial, body["tv"].as_str())?;
                self.tv_full(serial, false);
                let name = body["name"].as_str().map(str::to_owned);
                let name = name.unwrap_or_else(|| super::node_name(&self.config(), serial));
                Message::TvSet(TvSet::Pair {
                    seconds: PAIR_FOR,
                    name: short(&name),
                })
            }
            Some("stop") => Message::TvSet(TvSet::StopPairing),
            Some("forget") => Message::TvSet(TvSet::Forget),
            _ => return Err(refused(400, "say whether to pair, stop or forget")),
        };
        let forgets = message == Message::TvSet(TvSet::Forget);
        if !self.send_to_node(serial, message) {
            return Err(refused(409, "The node isn't connected"));
        }
        if forgets {
            self.tv_forgotten(serial);
            self.edit_settings(|c| {
                let Some(id) = c.tv_of_node(serial).map(str::to_owned) else {
                    return Ok(());
                };
                match c.tvs.get_mut(&id) {
                    Some(tv) if !tv.host.is_empty() => tv.node.clear(),
                    _ => {
                        c.remove_tv(&id);
                    }
                }
                Ok(())
            })?;
            self.presentation_changed();
        }
        self.state_changed();
        Ok(json!({}))
    }

    /// Node `serial` was told to forget its box: it counts as gone before the
    /// node says so.
    fn tv_forgotten(&self, serial: &str) {
        let mut model = self.model();
        if let Some(node) = model.nodes.iter_mut().find(|n| n.serial == serial) {
            node.tv = node.tv.map(|_| TvState::None);
        }
    }

    /// Node `serial` is to pair for box `tv`, or for a new one.
    fn pairs_for(&self, serial: &str, tv: Option<&str>) -> Result<(), Refused> {
        let config = self.config();
        let has = config.tv_of_node(serial);
        let mut pairs_for = lock(&self.tv_tools.pairs_for);
        pairs_for.remove(serial);
        let Some(id) = tv.filter(|id| has != Some(*id)) else {
            return Ok(());
        };
        let tv = config.tvs.get(id).ok_or_else(no_box)?;
        if let Some(other) = has.and_then(|id| config.tvs.get(id)) {
            let why = format!("This node is the remote of {} already", other.name);
            return Err(refused(409, why));
        }
        if !tv.node.is_empty() {
            let why = format!("{} has a node already. Forget that first.", tv.name);
            return Err(refused(409, why));
        }
        pairs_for.insert(serial.to_owned(), id.to_owned());
        Ok(())
    }

    /// `POST /api/v1/tvs/search`: the boxes this server finds on the home
    /// network, each with the `tv` it is if it's paired. Takes some seconds.
    ///
    /// # Errors
    /// [`Refused`]: the network can't be asked.
    pub fn find_tvs(&self) -> Result<Value, Refused> {
        let found = tv_net::search();
        let found =
            found.map_err(|e| refused(409, format!("The network can't be searched: {e}")))?;
        let config = self.config();
        let found = found.iter().map(|(host, name)| {
            let host = host.to_string();
            let known = config.tvs.iter().find(|(_, tv)| tv.host == host);
            json!({ "host": host, "name": name, "tv": known.map(|(id, _)| id) })
        });
        Ok(json!({ "tvs": found.collect::<Vec<_>>() }))
    }

    /// `POST /api/v1/tvs/pair`, over the home network: `{"host"}` has that box
    /// show a code, `{"code", "name", "tv"}` ends it (`tv`: the box it is if
    /// it's known already), `{"stop": true}` gives up.
    ///
    /// # Errors
    /// [`Refused`]: 400, or 409 for a wrong code or a box that won't.
    pub fn pair_tv(shared: &Arc<Self>, body: &Value) -> Result<Value, Refused> {
        let tools = &shared.tv_tools;
        if body["stop"] == true {
            *lock(&tools.typing) = None;
            return Ok(json!({}));
        }
        if let Some(host) = body["host"].as_str() {
            let host: IpAddr = host
                .trim()
                .parse()
                .map_err(|_| refused(400, "Give its address, such as 192.168.1.20"))?;
            *lock(&tools.typing) = None; // the last one's code goes
            let pairing =
                Pairing::start(host, &tools.identity()?, &shared.computers().this_shown())?;
            *lock(&tools.typing) = Some(Typing {
                host,
                since: Instant::now(),
                pairing,
            });
            return Ok(json!({ "code": true }));
        }
        let code = body["code"].as_str();
        let code = code.ok_or_else(|| refused(400, "Give the box's address, or its code"))?;
        // Not locked while the box is asked.
        let typing = lock(&tools.typing).take();
        let typing = typing.filter(|typing| typing.since.elapsed() < CODE_FOR);
        let again = "The TV no longer shows a code. Start again.";
        let mut typing = typing.ok_or_else(|| refused(409, again))?;
        let cert = match typing.pairing.finish(code) {
            Ok(cert) => cert,
            Err(e) => {
                if matches!(e, TvError::WrongCode) {
                    *lock(&tools.typing) = Some(typing);
                }
                return Err(e.into());
            }
        };
        let id = shared.add_net_tv(&typing.host.to_string(), &cert, body)?;
        Self::tvs_tick(shared);
        shared.presentation_changed();
        shared.state_changed();
        Ok(json!({ "id": id }))
    }

    /// The box at `host` is paired with this server. Returns its id.
    fn add_net_tv(&self, host: &str, cert: &str, body: &Value) -> Result<String, Refused> {
        let server = self.computers().own_id();
        let new = quick::new_id()?;
        let id = {
            let config = self.config();
            let same = config.tvs.iter().find(|(_, tv)| tv.cert == cert);
            match body["tv"].as_str() {
                Some(id) if config.tvs.contains_key(id) => id.to_owned(),
                Some(_) => return Err(no_box()),
                None if same.is_none() && config.tvs.len() >= MAX_TVS => {
                    return Err(refused(409, format!("There can be {MAX_TVS} TV boxes")));
                }
                None => same.map_or(new, |(id, _)| id.clone()),
            }
        };
        self.edit_settings(|c| {
            let name = free_name(&c.tvs);
            let mut tv = c.tvs.get(&id).cloned().unwrap_or(TvBox {
                name,
                ..TvBox::default()
            });
            host.clone_into(&mut tv.host);
            cert.clone_into(&mut tv.cert);
            tv.server = server;
            c.tvs.insert(id.clone(), tv);
            if body["name"].is_string() {
                // One it can't have isn't worth pairing again for.
                let _ = c.patch_tv(&id, &json!({ "name": body["name"] }));
            }
            Ok(())
        })?;
        info!("TV box {id}: paired over the home network");
        Ok(id)
    }

    /// `PATCH /api/v1/tvs/<id>`: `{"name", "game", "host",
    /// "network_first"}`.
    ///
    /// # Errors
    /// [`Refused`]: 404, or 400 for a value that isn't one.
    pub fn patch_tv(&self, id: &str, body: &Value) -> Result<Value, Refused> {
        if !self.config().tvs.contains_key(id) {
            return Err(no_box());
        }
        self.edit_settings(|c| c.patch_tv(id, body))?;
        self.state_changed();
        Ok(json!({ "id": id }))
    }

    /// `DELETE /api/v1/tvs/<id>`: what played there goes by the default again.
    /// Answers whether its node, if it has one, could be told (`told`): one
    /// that couldn't brings the box back when it's connected again.
    ///
    /// # Errors
    /// [`Refused`]: 404, or the settings can't be saved.
    pub fn remove_tv(&self, id: &str) -> Result<Value, Refused> {
        let tv = self.config().tvs.get(id).cloned().ok_or_else(no_box)?;
        let forget = json!({ "action": "forget" });
        let told = if tv.node.is_empty() {
            true
        } else if let Some(holder) = self.computers().holder_of_node(&tv.node) {
            let path = format!("/api/v1/nodes/{}/tv", tv.node);
            self.ask_server(&holder, "POST", &path, &forget).is_ok()
        } else {
            self.tv_forgotten(&tv.node);
            self.send_to_node(&tv.node, Message::TvSet(TvSet::Forget))
        };
        self.edit_settings(|c| {
            c.remove_tv(id);
            Ok(())
        })?;
        info!("TV box {id} removed");
        self.presentation_changed();
        self.state_changed();
        Ok(json!({ "told": told }))
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::web::model::{Link as NodeLink, NodeBoard};

    const NODE: &str = "N1";

    /// A server with a node that can be a box's remote.
    fn server() -> (Arc<Shared>, mpsc::Receiver<Message>) {
        let shared = Arc::new(Shared::new(Config::default(), None, Arc::default()));
        let (tx, rx) = mpsc::channel();
        shared.model().node_found(NODE, NodeLink::Usb);
        let board = NodeBoard {
            sdk: "pico2_w".into(),
            updates: true,
            sound: false,
            tv: true,
            pad: false,
        };
        shared.model().node_board(NODE, board);
        shared.node_attached(NODE, tx);
        (shared, rx)
    }

    #[test]
    fn a_box_is_read_by_the_server_whose_way_is_ready() {
        const HERE: &str = "RC0123456789ABCDEF";
        const THERE: &str = "RCFEDCBA9876543210";
        let (shared, _node) = server();
        Shared::tv_status(&shared, NODE, TvState::Away);
        let mut tv = TvBox {
            node: NODE.into(),
            host: "192.0.2.7".into(),
            server: THERE.into(),
            ..TvBox::default()
        };
        let status = |ready: bool| json!({ "tvs": { "t1": { "ready": ready } } });
        let computers = shared.computers();
        computers.linked_in_a_test(HERE, THERE, status(true));
        assert_eq!(shared.tv_server("t1", &tv).as_deref(), Some(THERE));
        Shared::tv_status(&shared, NODE, TvState::Ready);
        assert_eq!(shared.tv_server("t1", &tv), None, "Bluetooth first");
        tv.network_first = true;
        assert_eq!(shared.tv_server("t1", &tv).as_deref(), Some(THERE));
        computers.linked_in_a_test(HERE, THERE, status(false));
        assert_eq!(shared.tv_server("t1", &tv), None);
    }

    #[test]
    fn a_node_that_has_paired_makes_a_box_once() {
        let (shared, node) = server();
        let pair = json!({ "action": "pair", "name": "Den und ein langer Name" });
        shared.node_tv(NODE, &pair).unwrap();
        shared.tv_refused(NODE);
        let full = || shared.model().nodes[0].tv_full;
        assert!(full(), "the window says why");
        shared.node_tv(NODE, &pair).unwrap();
        assert!(!full(), "asked again");
        let _ = node.try_recv();
        let asked = TvSet::Pair {
            seconds: PAIR_FOR,
            name: "Den und ein langer N".into(),
        };
        assert_eq!(node.try_recv().unwrap(), Message::TvSet(asked));
        Shared::tv_status(&shared, NODE, TvState::Pairing);
        assert!(shared.config().tvs.is_empty());
        for state in [TvState::Connected, TvState::Ready, TvState::Away] {
            Shared::tv_status(&shared, NODE, state);
        }
        assert_eq!(shared.config().tvs.len(), 1);
        let tv = shared.state_now()["tvs"][0].clone();
        assert_eq!(tv["name"], USUAL_NAME);
        assert_eq!(
            (&tv["bluetooth"], &tv["ready"]),
            (&json!("away"), &json!(false))
        );
        Shared::tv_status(&shared, NODE, TvState::Ready);
        let tv = shared.state_now()["tvs"][0].clone();
        assert_eq!(
            (&tv["way"], &tv["ready"]),
            (&json!("bluetooth"), &json!(true))
        );

        let id = tv["id"].as_str().unwrap();
        assert_eq!(shared.remove_tv(id).unwrap()["told"], true);
        assert_eq!(node.try_recv().unwrap(), Message::TvSet(TvSet::Forget));
        assert!(shared.config().tvs.is_empty());
        assert!(shared.remove_tv(id).is_err());
    }

    #[test]
    fn a_node_can_join_a_box_that_is_paired_over_the_network() {
        let (shared, _node) = server();
        let id = shared.add_net_tv("192.0.2.1", "aa", &json!({"name": "Den"}));
        let id = id.unwrap();
        let again = shared.add_net_tv("192.0.2.2", "aa", &json!({})).unwrap();
        assert_eq!(id, again, "the same box at another address");
        let pair = json!({ "action": "pair", "tv": id });
        shared.node_tv(NODE, &pair).unwrap();
        Shared::tv_status(&shared, NODE, TvState::Ready);
        let tv = shared.config().tvs[&id].clone();
        assert_eq!((tv.name.as_str(), tv.node.as_str()), ("Den", NODE));
        assert_eq!(tv.host, "192.0.2.2");
        // Whichever is to go first does, while it works.
        let way = || shared.state_now()["tvs"][0]["way"].clone();
        let patch = json!({ "network_first": true });
        shared.patch_tv(&id, &patch).unwrap();
        assert_eq!(way(), "bluetooth", "the network has no connection");
        assert!(matches!(
            shared.way_to(&id, &shared.config().tvs[&id].clone()),
            Some(Way::Bluetooth(..))
        ));
        // It keeps the other way when the node forgets it.
        shared
            .node_tv(NODE, &json!({ "action": "forget" }))
            .unwrap();
        assert_eq!(shared.config().tvs[&id].node, "");
        let nowhere = json!({ "action": "pair", "tv": "ffffffff" });
        assert_eq!(shared.node_tv(NODE, &nowhere).unwrap_err().status, 404);
    }

    #[test]
    fn a_box_that_moved_keeps_its_connection() {
        let (shared, _node) = server();
        // Nothing answers there, so no thread is needed.
        let id = shared.add_net_tv("192.0.2.1", "aa", &json!({})).unwrap();
        let link = NetLink {
            host: "192.0.2.1".into(),
            moved: None,
            cert: "aa".into(),
            number: 77,
            link: None,
        };
        lock(&shared.tv_tools.links).insert(id.clone(), link);
        let number = || {
            shared.link_tvs(&shared.config().tvs.clone());
            lock(&shared.tv_tools.links)[&id].number
        };
        shared.tv_moved(&id, "bb", "192.0.2.8");
        assert_eq!(shared.config().tvs[&id].host, "192.0.2.1", "another box");
        shared.tv_moved(&id, "aa", "192.0.2.9");
        assert_eq!(shared.config().tvs[&id].host, "192.0.2.9");
        assert_eq!(number(), 77);
        // Paired again at yet another: a new connection.
        shared.add_net_tv("192.0.2.3", "aa", &json!({})).unwrap();
        assert_ne!(number(), 77);
    }

    #[test]
    fn a_node_that_cannot_is_not_asked() {
        let (shared, node) = server();
        let pair = json!({ "action": "pair" });
        assert_eq!(shared.node_tv("N2", &pair).unwrap_err().status, 409);
        assert_eq!(shared.node_tv(NODE, &json!({})).unwrap_err().status, 400);
        assert!(node.try_recv().is_err());
    }

    #[test]
    fn a_name_is_cut_between_characters() {
        assert_eq!(short("  Den  "), "Den");
        assert_eq!(short(&"é".repeat(15)), "é".repeat(10));
        assert_eq!(short(" \n"), "Blueteeth");
    }
}
