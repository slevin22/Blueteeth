//! Several Blueteeth computers (docs/multi-computer.md): one **main** computer
//! owns the nodes; other computers **join** it, and each device can be
//! routed to play on one of them.
//!
//! Main reaches each joined computer as if it were a node: it connects to
//! that computer's node listener (§8) with the 16-character id it gave
//! itself (`RC` + 14 hex) as its serial and the link key made when they
//! joined ([`join`], §19), and speaks the ordinary tunnel protocol over it
//! ([`peer`]): `HELLO`, answers to `PING` and `SYNC`, and `DEV_CONNECTED`,
//! input reports and `DEV_DISCONNECTED` for the devices routed there. The
//! joined computer presents them with its own code (profiles, Joy-Con
//! pairs, player numbers). What it sends back for those devices (output
//! and feature reports, `GET_REPORT`, `DEV_DROP`) main forwards to the
//! real node; anything else, or for any other device, is refused.
//!
//! [`Computers`] is the hub both sides share: this computer's id and name,
//! the computers joined to it (main side) and the mains using it (joined
//! side), the open join code, each link's state, and the routed devices.
//! The node threads ask it where each device plays ([`Computers::target`])
//! and hand routed devices to it; they compare [`Computers::epoch`] to move
//! devices when a link comes or goes or the routing changes.
//!
//! Kept in the secrets folder ([`KeyStore`]): `computers.json` (ids, names
//! and addresses, no secrets) and the keys (see `tunnel::keys`).

// =============================================================================
// Imports
// =============================================================================

pub use blueteeth_core::computer_id::{is_computer_id, DEFAULT, THIS};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use log::{info, warn};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::settings::Config;
use crate::share::Adopting;
use crate::sync::lock;
use crate::tunnel::keys::KeyStore;
use crate::tunnel::message::{DevConnected, Message};
use crate::tunnel::net::{self, NodeKey};

pub mod cluster;
pub mod join;
pub mod last_seen;
mod mend;
pub mod names;
pub mod pause;
pub mod peer;
pub mod players;
pub mod removal;
pub use blueteeth_core::tunnel::shared_slot;
pub mod sharing;

pub use join::{JoinCode, JoinDesk, JoinError};

// =============================================================================
// Constants
// =============================================================================

/// The most devices routed to one joined computer at once.
pub const MAX_ROUTED: usize = 32;

/// The firmware main says it runs in its `HELLO` as a node: new enough for
/// everything a device needs (`GET_REPORT`, `DEV_DROP`). The joined
/// computer knows a main by its id and never offers it node actions.
pub const COMPUTER_FIRMWARE: [u8; 3] = [0, 11, 11];

/// The file of computers in the secrets folder.
pub const COMPUTERS_FILE: &str = "computers.json";

// =============================================================================
// Types
// =============================================================================

/// Where a device plays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// On this computer: presented here.
    Here,
    /// On a joined computer (its link may be down for less than the grace
    /// period).
    On(String),
    /// Nowhere: its computer is away and `computers.when_away` is `wait`.
    Waiting(String),
}

/// A joined computer's link, from main's side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    /// Not connected yet, or reconnecting.
    Connecting,
    /// Connected.
    Connected,
    /// It closed the connection without letting this computer in: it
    /// doesn't have this computer's key (removed there?).
    Refused,
}

/// What a peer link thread is asked to do (see [`peer`]).
#[derive(Debug)]
pub(crate) enum Out {
    /// A frame of the device stream, numbered so a `SYNC` answered later
    /// can skip what it already covers.
    Frame(u64, Message),
    /// Answer a `PING` from the joined computer (connection `.0`).
    Pong(u64, u32, u32),
    /// The joined computer asked for `SYNC` (connection `.0`).
    Sync(u64),
    /// Send this outside the device stream (an `ERROR`; connection `.0`).
    Control(u64, Message),
    /// The reader of connection `.0` stopped.
    Closed(u64),
    /// A share message part (clusters): sent once the link is synced.
    Share(Message),
    /// The computer was removed: stop.
    Stop,
}

/// Why a join is refused when the joined computer is joined already.
const ALREADY_JOINED: &str = "That computer is already joined; remove it first";

/// A device routed to a joined computer, as the node thread holds it.
#[derive(Debug, Clone)]
pub struct Route {
    /// The joined computer's id.
    pub peer: String,
    /// Its number for the device on the link (its "dev").
    pub vdev: u8,
    /// Which routing this is: `vdev` is reused once the device leaves, so
    /// a late `unroute` or message from an old route must not touch the
    /// entry now under that number.
    token: u64,
    tx: Sender<Out>,
}

/// A routed device, as the hub holds it.
#[derive(Debug, Clone)]
struct Routed {
    /// The node's number for it.
    dev: u8,
    /// What it announced, with `dev` set to the link's number.
    announced: DevConnected,
    /// The node thread's channel to its node.
    outputs: Sender<Message>,
    /// The [`Route::token`] it was routed with.
    token: u64,
}

/// A computer joined to this one.
struct Peer {
    name: String,
    /// Where it was last reached (or joined at).
    address: SocketAddr,
    /// The address the owner typed for it, a host name or an IP address
    /// with `:port` or not; `None` is automatic ([`dial_order`]).
    host: Option<String>,
    state: LinkState,
    /// Since when it's in `state`.
    since: Instant,
    /// Whether it was last seen away (for [`Computers::epoch`]).
    away_seen: bool,
    round_trip_us: Option<u64>,
    tx: Sender<Out>,
    rx: Option<Receiver<Out>>,
    stop: Arc<AtomicBool>,
    devices: BTreeMap<u8, Routed>,
}

/// `computers.json`.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    id: String,
    joined: Vec<SavedJoined>,
    used_by: Vec<SavedMain>,
    /// The name the owner gave this computer ([`names`]), kept so one given
    /// before it joined a cluster isn't lost.
    #[serde(skip_serializing_if = "Option::is_none")]
    given_name: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct SavedJoined {
    id: String,
    name: String,
    address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct SavedMain {
    id: String,
    name: String,
}

#[derive(Default)]
struct Inner {
    keys: Option<Arc<KeyStore>>,
    id: String,
    /// This computer's host name, which the other servers find it by.
    name: String,
    /// The name the owner gave it, shown instead of `name` ([`names`]).
    given: Option<String>,
    joined: BTreeMap<String, Peer>,
    used_by: BTreeMap<String, String>,
    /// Right Joy-Cons connected now, with when (a left half follows one).
    rights: Vec<([u8; 6], Instant)>,
    /// Whether peer threads may start (not in tests that don't want them).
    running: bool,
    /// At start: whose settings count if this computer has no shared table.
    /// The cluster's when it is in one, or only computers use this one (it
    /// was joined to a main before clusters, and still is to be linked both
    /// ways); its own when it is alone, or that main.
    if_table_lost: Option<Adopting>,
    /// The port this computer's node listener is on: where a computer that
    /// joined this one is dialled back (`network.port`, the same default
    /// on every computer).
    listen_port: u16,
    /// Counts the lists made for `computers.json` ([`Inner::list`]).
    lists: u64,
}

/// The list of computers as `computers.json` is to have it, made while
/// [`Inner`] is locked and written once it's let go ([`Computers::save`]).
#[must_use = "it isn't written yet"]
struct List {
    /// Its place among those made: a later one is never replaced by it.
    number: u64,
    file: PathBuf,
    text: serde_json::Result<Vec<u8>>,
}

/// What [`Computers::remove`] removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Removed {
    /// A computer joined to this one (its routing entries go back to the
    /// default).
    Joined(String),
    /// A main computer using this one.
    Main(String),
}

/// The hub (see the module notes).
pub struct Computers {
    /// Forwarding a device's reports needs it, so it isn't held while the list
    /// of computers is written.
    inner: Mutex<Inner>,
    /// The number of the [`List`] last written, held while one is, so they
    /// are written in order. Only [`Computers::save`] takes it, with no other
    /// lock held.
    saved: Mutex<u64>,
    desk: Mutex<JoinDesk>,
    epoch: AtomicU64,
    seq: AtomicU64,
    /// The last [`Route::token`] handed out.
    tokens: AtomicU64,
    grace_ms: AtomicU64,
    /// The shared settings (clusters).
    sharing: sharing::Sharing,
    /// Membership and key slots (clusters).
    cluster: Mutex<cluster::State>,
    /// The open code admits a server joining this one's cluster (the
    /// window's "Add a server"); otherwise it lets a member link to this one
    /// (an introduction).
    code_admits: AtomicBool,
    /// With an introduction code open: the only member it lets in.
    intro_for: Mutex<Option<String>>,
    /// The servers that played no devices at the last look ([`players`]).
    idle_seen: Mutex<BTreeSet<String>>,
}

// =============================================================================
// Helpers
// =============================================================================

/// This computer's name: `COMPUTERNAME` on Windows, else `HOSTNAME` or
/// `/etc/hostname`, else "This PC".
#[must_use]
pub fn host_name() -> String {
    let from_env = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    let name = if cfg!(windows) {
        from_env("COMPUTERNAME")
    } else {
        from_env("HOSTNAME").or_else(|| {
            fs::read_to_string("/etc/hostname")
                .ok()
                .filter(|n| !n.trim().is_empty())
        })
    };
    let name = join::clean_name(&name.unwrap_or_default());
    if name.is_empty() {
        "This PC".into()
    } else {
        name
    }
}

/// What a link thread needs to dial a joined computer.
pub(crate) struct Dial {
    /// Where it was last reached.
    pub last: SocketAddr,
    /// The address the owner typed for it, if any.
    pub host: Option<String>,
    /// Its name (often its host name too).
    pub name: String,
    /// This computer's id, its serial on the link.
    pub serial: String,
    /// The link key.
    pub key: Option<NodeKey>,
}

/// Where to try a joined computer, in order (owner, 2026-12-17: "DNS and
/// mDNS if DNS fails"): with an address typed for it, that address, looked
/// up as a name by DNS, then as `<name>.local` (mDNS; Windows' own name
/// lookup answers `.local`); without one, where it was last reached, then
/// its name the same two ways. Names are given as `name:port`, looked up
/// when they're tried. The port is the typed one, else the last one.
#[must_use]
pub fn dial_order(last: SocketAddr, host: Option<&str>, name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let by_name = |text: &str, port: u16, out: &mut Vec<String>| {
        if let Some(address) = parse_address(text, port) {
            out.push(address.to_string());
            return;
        }
        let (host, port) = split_port(text, port);
        if !valid_host(host) {
            return;
        }
        out.push(format!("{host}:{port}"));
        if !host.contains('.') {
            out.push(format!("{host}.local:{port}"));
        }
    };
    match host {
        Some(host) => by_name(host, last.port(), &mut out),
        None => {
            out.push(last.to_string());
            by_name(name, last.port(), &mut out);
        }
    }
    out.dedup();
    out
}

/// A server as typed in "Join a cluster": an IP address (a port optional),
/// or its name, looked up by DNS, then as `<name>.local` (mDNS), IPv4
/// first. `Err(false)` if it's neither, `Err(true)` if the name isn't found.
///
/// # Errors
/// As above.
pub fn resolve_address(text: &str, port: u16) -> Result<SocketAddr, bool> {
    use std::net::ToSocketAddrs;
    if let Some(address) = parse_address(text, port) {
        return Ok(address);
    }
    let (host, port) = split_port(text.trim(), port);
    if !valid_host(host) {
        return Err(false);
    }
    let mut tries = vec![format!("{host}:{port}")];
    if !host.contains('.') {
        tries.push(format!("{host}.local:{port}"));
    }
    tries
        .iter()
        .find_map(|t| {
            let mut found: Vec<SocketAddr> = t.to_socket_addrs().ok()?.collect();
            found.sort_by_key(|a| !a.is_ipv4()); // the LAN is IPv4 first
            found.into_iter().next()
        })
        .ok_or(true)
}

/// `text` as `host` and port: a trailing `:digits` is the port, else `port`.
fn split_port(text: &str, port: u16) -> (&str, u16) {
    match text.rsplit_once(':') {
        Some((host, p)) if !host.contains(':') => match p.parse::<u16>() {
            Ok(p) if p != 0 => (host, p),
            _ => (text, port),
        },
        _ => (text, port),
    }
}

/// A DNS host name: labels of letters, digits and `-`, not starting or
/// ending with `-`, at most 253 characters.
#[must_use]
pub fn valid_host(text: &str) -> bool {
    let text = text.strip_suffix('.').unwrap_or(text);
    !text.is_empty()
        && text.len() <= 253
        && text.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// Whether `text` can be typed as a computer's address: an IP address or a
/// host name, with `:port` or not.
#[must_use]
pub fn valid_address(text: &str) -> bool {
    parse_address(text, 1).is_some() || {
        let (host, _) = split_port(text, 1);
        valid_host(host) && host.bytes().any(|b| !b.is_ascii_digit() && b != b'.')
    }
}

/// A computer's address as typed: an IP address, with `:port` or not
/// (`port` then). Names aren't looked up here ([`dial_order`]).
#[must_use]
pub fn parse_address(text: &str, port: u16) -> Option<SocketAddr> {
    let text = text.trim();
    if let Ok(address) = text.parse::<SocketAddr>() {
        return (address.port() != 0).then_some(address);
    }
    let ip: std::net::IpAddr = text.trim_matches(['[', ']']).parse().ok()?;
    Some(SocketAddr::new(ip, port))
}

/// `message` with its device number set to `dev`, for the messages of a
/// device's stream; `None` for anything else.
fn with_dev(message: Message, dev: u8) -> Option<Message> {
    Some(match message {
        Message::DevConnected(mut d) => {
            d.dev = dev;
            Message::DevConnected(d)
        }
        Message::DevDisconnected { reason, .. } => Message::DevDisconnected { dev, reason },
        Message::InputReport { report, .. } => Message::InputReport { dev, report },
        Message::OutputReport {
            report_type,
            report,
            ..
        } => Message::OutputReport {
            dev,
            report_type,
            report,
        },
        Message::GetReport {
            report_type,
            report_id,
            request,
            ..
        } => Message::GetReport {
            dev,
            report_type,
            report_id,
            request,
        },
        Message::ReportReply {
            request,
            status,
            report_type,
            report,
            ..
        } => Message::ReportReply {
            dev,
            request,
            status,
            report_type,
            report,
        },
        Message::LinkQuality { rssi, .. } => Message::LinkQuality { dev, rssi },
        _ => return None,
    })
}

impl Inner {
    /// The list to save, as it is now. `None` with nowhere to keep it.
    fn list(&mut self) -> Option<List> {
        let file = self.keys.as_ref()?.dir().join(COMPUTERS_FILE);
        let saved = Saved {
            id: self.id.clone(),
            given_name: self.given.clone(),
            joined: self
                .joined
                .iter()
                .map(|(id, p)| SavedJoined {
                    id: id.clone(),
                    name: p.name.clone(),
                    address: p.address.to_string(),
                    host: p.host.clone(),
                })
                .collect(),
            used_by: self
                .used_by
                .iter()
                .map(|(id, name)| SavedMain {
                    id: id.clone(),
                    name: name.clone(),
                })
                .collect(),
        };
        self.lists += 1;
        Some(List {
            number: self.lists,
            file,
            text: serde_json::to_vec_pretty(&saved),
        })
    }
}

impl Peer {
    fn away(&self, now: Instant, grace: Duration) -> bool {
        self.state != LinkState::Connected && now.saturating_duration_since(self.since) > grace
    }
}

// =============================================================================
// Public API: setting up
// =============================================================================

impl Default for Computers {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner {
                name: host_name(),
                ..Inner::default()
            }),
            saved: Mutex::new(0),
            desk: Mutex::new(JoinDesk::default()),
            epoch: AtomicU64::new(0),
            seq: AtomicU64::new(0),
            tokens: AtomicU64::new(0),
            grace_ms: AtomicU64::new(5000),
            sharing: sharing::Sharing::default(),
            cluster: Mutex::default(),
            code_admits: AtomicBool::new(true),
            intro_for: Mutex::new(None),
            idle_seen: Mutex::new(BTreeSet::new()),
        }
    }
}

impl Computers {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        lock(&self.inner)
    }

    /// Reads `computers.json` from the key store's folder (if there is
    /// one), makes this computer's id if it has none, and starts a link
    /// thread for each joined computer.
    pub fn start(self: &Arc<Self>, keys: Option<Arc<KeyStore>>) {
        let mut inner = self.inner();
        inner.running = true;
        if let Some(store) = &keys {
            let path = store.dir().join(COMPUTERS_FILE);
            let saved: Saved = match crate::private_files::read_to_string(&path) {
                Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                    warn!(
                        "computers: {} isn't valid ({e}); starting afresh",
                        path.display()
                    );
                    Saved::default()
                }),
                Err(_) => Saved::default(),
            };
            if is_computer_id(&saved.id) {
                inner.id = saved.id;
            }
            inner.given = saved
                .given_name
                .and_then(|name| names::check_name(&name).ok())
                .filter(|name| !name.is_empty());
            for main in saved.used_by {
                if is_computer_id(&main.id) {
                    inner.used_by.insert(main.id, join::clean_name(&main.name));
                }
            }
            for joined in saved.joined {
                let address = joined.address.parse::<SocketAddr>();
                if let (true, Ok(address)) = (is_computer_id(&joined.id), address) {
                    let mut peer = Self::new_peer(join::clean_name(&joined.name), address);
                    peer.host = joined.host.filter(|h| valid_address(h));
                    inner.joined.insert(joined.id, peer);
                }
            }
        }
        inner.keys = keys;
        inner.if_table_lost = match (inner.used_by.is_empty(), inner.joined.is_empty()) {
            (false, true) => Some(Adopting::Join),
            (false, false) => Some(Adopting::Recover),
            (true, _) => None,
        };
        Self::both_ways(&mut inner);
        if inner.id.is_empty() {
            match join::new_computer_id() {
                Ok(id) => inner.id = id,
                Err(e) => warn!("computers: no id for this computer: {e}"),
            }
        }
        let ids: Vec<String> = inner.joined.keys().cloned().collect();
        let list = inner.list();
        drop(inner);
        self.save(list);
        for id in ids {
            self.spawn_peer(&id);
        }
    }

    /// Clusters (docs/clustering.md): every pair of computers links both
    /// ways. A computer joined from here is also let in as a node (its key
    /// kept as a node key too); one that joined this one gets dialled back
    /// once its address is known ([`Computers::note_incoming`]).
    fn both_ways(inner: &mut Inner) {
        let Some(keys) = inner.keys.clone() else {
            return;
        };
        let joined: Vec<(String, String)> = inner
            .joined
            .iter()
            .map(|(id, peer)| (id.clone(), peer.name.clone()))
            .collect();
        for (id, name) in joined {
            let std::collections::btree_map::Entry::Vacant(slot) = inner.used_by.entry(id.clone())
            else {
                continue;
            };
            match keys.computer_key(&id) {
                Ok(Some(key)) => match keys.set_key(&id, &key) {
                    Ok(()) => {
                        slot.insert(name);
                    }
                    Err(e) => warn!("computers: can't let {id} link back: {e}"),
                },
                Ok(None) => {}
                Err(e) => warn!("computers: the key for {id}: {e}"),
            }
        }
        let mains: Vec<String> = inner.used_by.keys().cloned().collect();
        for id in mains {
            if inner.joined.contains_key(&id) {
                continue;
            }
            match (keys.computer_key(&id), keys.key(&id)) {
                (Ok(Some(_)), _) => {}
                (_, Ok(Some(key))) => {
                    if let Err(e) = keys.set_computer_key(&id, &key) {
                        warn!("computers: can't keep the key to link to {id}: {e}");
                    }
                }
                _ => {}
            }
        }
    }

    /// Starts sharing the settings with the other computers (see
    /// [`sharing`]): the table in `files` (data folder, secrets folder),
    /// the settings through `io`, and a thread that stamps local changes
    /// every second and sends them on. Run after [`Computers::start`].
    pub fn start_sharing(
        self: &Arc<Self>,
        files: Option<(std::path::PathBuf, std::path::PathBuf)>,
        io: Box<dyn sharing::SettingsIo>,
    ) {
        let (id, if_lost) = {
            let inner = self.inner();
            (inner.id.clone(), inner.if_table_lost)
        };
        if !is_computer_id(&id) || self.sharing.started() {
            return;
        }
        self.sharing.start(&id, files, io, if_lost);
        let hub = self.clone();
        let spawned = thread::Builder::new()
            .name("sharing".into())
            .spawn(move || loop {
                hub.share_now();
                hub.cluster_tick();
                hub.ask_nodes_for_slots();
                thread::sleep(Duration::from_secs(1));
            });
        if let Err(e) = spawned {
            warn!("sharing: can't start its thread: {e}");
        }
    }

    /// Sends what changed here to the other servers now, not at the next look
    /// up to a second later. For a device that moves: they must know where
    /// it plays before it gets there. One moved on from there at once, by a
    /// server that still had the old setting, was left behind (2026-12-29).
    /// Not with the settings locked.
    pub fn share_now(&self) {
        let parts = self.sharing.tick(sharing::now_ms());
        self.share_out(&parts, None);
    }

    /// The shared settings.
    #[must_use]
    pub fn sharing(&self) -> &sharing::Sharing {
        &self.sharing
    }

    /// A link to `id` starts afresh, or the computer was removed: drops the
    /// messages it had begun on the connection this computer dialled
    /// (`dialled`) or the one it took.
    pub fn forget_link(&self, id: &str, dialled: bool) {
        self.sharing.forget_link(id, dialled);
        self.forget_parts(id, dialled);
    }

    /// Sends share message parts to every linked computer but `except`.
    pub fn share_out(&self, parts: &[Message], except: Option<&str>) {
        if parts.is_empty() {
            return;
        }
        let paused = self.paused_links();
        let inner = self.inner();
        for (id, peer) in &inner.joined {
            if Some(id.as_str()) == except || paused.has(id) {
                continue;
            }
            // Not every item is for a client.
            for part in self.sharing.parts_for(id, parts).iter() {
                let _ = peer.tx.send(Out::Share(part.clone()));
            }
        }
    }

    /// Sends every linked computer the share digest, each its own.
    pub(crate) fn greet_all(&self) {
        let paused = self.paused_links();
        let inner = self.inner();
        for (id, peer) in inner.joined.iter().filter(|(id, _)| !paused.has(id)) {
            for part in self.sharing.greeting(id) {
                let _ = peer.tx.send(Out::Share(part));
            }
        }
    }

    /// A share message part from computer `id`, on the connection this
    /// computer dialled (`dialled`) or the one it took: passes on what it
    /// changed to the others, and returns what to send back on the same
    /// connection.
    pub fn share_in(&self, id: &str, dialled: bool, part: &Message) -> Vec<Message> {
        if self.link_paused(id) {
            return Vec::new(); // a server from before pausing may still send
        }
        let received = self.sharing.receive(id, dialled, part);
        self.share_out(&received.pass_on, Some(id));
        received.replies
    }

    /// The port this computer's node listener is on (see `listen_port`).
    pub fn set_listen_port(&self, port: u16) {
        self.inner().listen_port = port;
    }

    /// A computer linked in as a node from `ip`: dials it back if this
    /// computer doesn't yet (one that joined this one, before clusters), or
    /// follows it to a new address.
    pub fn note_incoming(self: &Arc<Self>, id: &str, ip: std::net::IpAddr) {
        self.link_back(id, ip, None);
    }

    /// [`Computers::note_incoming`], with the port it listens on if known;
    /// else the one it was dialled on before, else this computer's own
    /// (the same default everywhere).
    fn link_back(self: &Arc<Self>, id: &str, ip: std::net::IpAddr, port: Option<u16>) {
        let mut inner = self.inner();
        let Some(name) = inner.used_by.get(id).cloned() else {
            return;
        };
        let known = inner.joined.get(id).map(|peer| peer.address.port());
        let Some(port) = port
            .or(known)
            .or(Some(inner.listen_port))
            .filter(|p| *p != 0)
        else {
            return;
        };
        let address = SocketAddr::new(ip, port);
        match inner.joined.get_mut(id) {
            Some(peer) if peer.address == address => return,
            Some(peer) => {
                info!("computers: {name} ({id}) is at {address} now");
                peer.address = address;
            }
            None => {
                info!("computers: linking back to {name} ({id}) at {address}");
                inner
                    .joined
                    .insert(id.to_owned(), Self::new_peer(name, address));
            }
        }
        let list = inner.list();
        drop(inner);
        self.save(list);
        self.spawn_peer(id);
        self.bump();
    }

    /// Where the other servers were last reached.
    #[must_use]
    pub fn server_ips(&self) -> Vec<IpAddr> {
        let inner = self.inner();
        inner.joined.values().map(|p| p.address.ip()).collect()
    }

    fn new_peer(name: String, address: SocketAddr) -> Peer {
        let (tx, rx) = mpsc::channel();
        Peer {
            name,
            address,
            host: None,
            state: LinkState::Connecting,
            since: Instant::now(),
            away_seen: false,
            round_trip_us: None,
            tx,
            rx: Some(rx),
            stop: Arc::new(AtomicBool::new(false)),
            devices: BTreeMap::new(),
        }
    }

    fn spawn_peer(self: &Arc<Self>, id: &str) {
        let mut inner = self.inner();
        if !inner.running {
            return;
        }
        let Some(peer) = inner.joined.get_mut(id) else {
            return;
        };
        let Some(rx) = peer.rx.take() else {
            return; // already running
        };
        let (tx, stop) = (peer.tx.clone(), peer.stop.clone());
        drop(inner);
        let (hub, id) = (self.clone(), id.to_owned());
        let spawned = thread::Builder::new()
            .name(format!("computer {id}"))
            .spawn(move || peer::run(&hub, &id, &rx, &tx, &stop));
        if let Err(e) = spawned {
            warn!("computers: can't start a link thread: {e}");
        }
    }

    /// Writes a list made while `inner` was locked, unless a later one has
    /// been: call it with `inner` unlocked.
    fn save(&self, list: Option<List>) {
        let Some(List { number, file, text }) = list else {
            return;
        };
        let mut saved = lock(&self.saved);
        if number <= *saved {
            return;
        }
        let written = text.map_err(std::io::Error::other).and_then(|text| {
            if let Some(dir) = file.parent() {
                crate::private_files::create_dir(dir)?;
            }
            crate::private_files::write_private(&file, &text)
        });
        match written {
            Ok(()) => *saved = number,
            Err(e) => warn!("computers: can't save the list: {e}"),
        }
    }

    /// The grace period: a joined computer whose link is down longer is
    /// away.
    pub fn set_grace(&self, grace: Duration) {
        let ms = u64::try_from(grace.as_millis()).unwrap_or(u64::MAX);
        if self.grace_ms.swap(ms, Ordering::Relaxed) != ms {
            self.bump();
        }
    }

    fn grace(&self) -> Duration {
        Duration::from_millis(self.grace_ms.load(Ordering::Relaxed))
    }

    fn bump(&self) {
        self.epoch.fetch_add(1, Ordering::Relaxed);
    }

    /// Counts changes that can move devices: a link up or away, a computer
    /// added or removed, a right Joy-Con coming or going. Node threads
    /// compare it to place their devices again.
    #[must_use]
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Relaxed)
    }

    /// This computer's id and host name (what the others find it by).
    #[must_use]
    pub fn this(&self) -> (String, String) {
        let inner = self.inner();
        (inner.id.clone(), inner.name.clone())
    }

    /// This computer's name as it is shown: the one the owner gave it, else
    /// its host name.
    #[must_use]
    pub fn this_shown(&self) -> String {
        let (id, host) = self.this();
        self.given_name(&id).unwrap_or(host)
    }

    /// A joined computer's name as it is shown: the one the owner gave it,
    /// else its host name.
    #[must_use]
    pub fn name_of(&self, id: &str) -> Option<String> {
        if let Some(given) = self.given_name(id) {
            return Some(given);
        }
        let inner = self.inner();
        inner
            .joined
            .get(id)
            .map(|p| p.name.clone())
            .or_else(|| inner.used_by.get(id).cloned())
    }

    /// Whether `id` is a computer joined to this one.
    #[must_use]
    pub fn is_joined(&self, id: &str) -> bool {
        self.inner().joined.contains_key(id)
    }
}

// =============================================================================
// Public API: main's side
// =============================================================================

impl Computers {
    /// Where the device whose setting decides (`owner`: the device, or for
    /// a Joy-Con in a pair its right half) plays: its `computer` setting,
    /// else `computers.default`; a computer that isn't joined (removed)
    /// means here. A joined computer whose link has been down longer than
    /// the grace period is away: then here (`computers.when_away` =
    /// `fallback`) or nowhere (`wait`). Never on a server that plays no
    /// devices ([`players`]): one that would falls to the default or another
    /// that plays, and here only waits.
    #[must_use]
    pub fn target(&self, config: &Config, owner: &[u8; 6], now: Instant) -> Target {
        let own = config.device(&crate::hex::address_text(owner)).computer;
        let default = &config.settings.computers.default;
        let console = crate::console::node_of(&own).map(|serial| self.holder_of_console(serial));
        // Read by the server that holds the console's node, which plays it there.
        let mut wanted = match console {
            Some(Some(holder)) => return self.reach(config, holder, true, now),
            Some(None) => return Target::Here,
            None if own == DEFAULT => default.clone(),
            None => own,
        };
        let idle = self.idle_servers();
        let own_id = self.own_id();
        let plays_here = !idle.contains(&own_id);
        if !idle.is_empty() {
            let plays = |id: &str| {
                if id == THIS {
                    plays_here
                } else {
                    !idle.contains(id) && self.is_joined(id)
                }
            };
            // A removed computer means here, if this server plays.
            if !plays(&wanted) && (!plays_here || idle.contains(&wanted)) {
                let other = plays(default).then(|| default.clone());
                wanted = other
                    .or_else(|| self.other_player(&wanted))
                    .unwrap_or_else(|| THIS.to_owned());
            }
        }
        self.reach(config, wanted, plays_here, now)
    }

    /// [`Self::target`] once it's settled that the device belongs on server
    /// `wanted`: there, or what's done while that is away.
    fn reach(&self, config: &Config, wanted: String, plays_here: bool, now: Instant) -> Target {
        if wanted == THIS {
            return Target::Here;
        }
        let paused = self.link_paused(&wanted);
        let inner = self.inner();
        let Some(peer) = inner.joined.get(&wanted) else {
            return Target::Here;
        };
        if !paused && !peer.away(now, self.grace()) {
            Target::On(wanted)
        } else if config.settings.computers.when_away == "wait" || !plays_here {
            Target::Waiting(wanted)
        } else {
            Target::Here
        }
    }

    /// Routes a device that `node` announced (`dev`) to the joined
    /// computer `peer`: gives it a number on that link and announces it
    /// there (now, or when the link next syncs). Outputs for it from the
    /// joined computer go to `outputs`. `None` if the computer isn't joined
    /// or has [`MAX_ROUTED`] devices.
    #[must_use]
    pub fn route(
        &self,
        peer: &str,
        node: &str,
        dev: &DevConnected,
        outputs: &Sender<Message>,
    ) -> Option<Route> {
        let mut inner = self.inner();
        let entry = inner.joined.get_mut(peer)?;
        // The same device announced again (another node): the old entry goes.
        let old: Vec<u8> = entry
            .devices
            .iter()
            .filter(|(_, r)| r.announced.address == dev.address)
            .map(|(vdev, _)| *vdev)
            .collect();
        for vdev in old {
            entry.devices.remove(&vdev);
            let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
            let _ = entry.tx.send(Out::Frame(
                seq,
                Message::DevDisconnected {
                    dev: vdev,
                    reason: 0x08,
                },
            ));
        }
        if entry.devices.len() >= MAX_ROUTED {
            warn!("computers: {} already has {MAX_ROUTED} devices", entry.name);
            return None;
        }
        let vdev = (0..=u8::MAX).find(|v| !entry.devices.contains_key(v))?;
        let mut announced = dev.clone();
        announced.dev = vdev;
        let token = self.tokens.fetch_add(1, Ordering::Relaxed) + 1;
        entry.devices.insert(
            vdev,
            Routed {
                dev: dev.dev,
                announced: announced.clone(),
                outputs: outputs.clone(),
                token,
            },
        );
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = entry
            .tx
            .send(Out::Frame(seq, Message::DevConnected(announced)));
        log::debug!(
            "computers: node {node} dev {} is dev {vdev} to {peer}",
            dev.dev
        );
        Some(Route {
            peer: peer.to_owned(),
            vdev,
            token,
            tx: entry.tx.clone(),
        })
    }

    /// Whether `route` is still the routing of its number (not replaced by
    /// the same device announced through another node, nor gone).
    fn is_current(inner: &Inner, route: &Route) -> bool {
        inner
            .joined
            .get(&route.peer)
            .and_then(|p| p.devices.get(&route.vdev))
            .is_some_and(|r| r.token == route.token)
    }

    /// A routed device left (or moves): `DEV_DISCONNECTED` with `reason`
    /// goes to its computer, its outputs are no longer taken, and the
    /// epoch moves on (see [`Self::epoch`]). Nothing
    /// if the route was replaced already (the device announced through
    /// another node first; [`Self::route`] said `DEV_DISCONNECTED` then).
    pub fn unroute(&self, route: &Route, reason: u8) {
        let mut inner = self.inner();
        let Some(peer) = inner.joined.get_mut(&route.peer) else {
            return;
        };
        if peer
            .devices
            .get(&route.vdev)
            .is_none_or(|r| r.token != route.token)
        {
            return;
        }
        peer.devices.remove(&route.vdev);
        // Before another device can be given the number.
        self.send_routed(route, Message::DevDisconnected { dev: 0, reason });
        drop(inner);
        // Room on that computer again: devices left waiting because it was
        // full are placed again (node threads compare the epoch).
        self.bump();
    }

    /// Sends a message of a routed device's stream from its node (input
    /// report, `REPORT_REPLY`, `LINK_QUALITY`, `DEV_DROPPED`) to its
    /// computer, renumbered for the link. Anything else is dropped, and so
    /// is anything from a route that was replaced or ended.
    pub fn forward(&self, route: &Route, message: Message) {
        let inner = self.inner();
        if Self::is_current(&inner, route) {
            self.send_routed(route, message);
        }
    }

    fn send_routed(&self, route: &Route, message: Message) {
        let message = match message {
            Message::DevDropped { .. } => Some(message),
            other => with_dev(other, route.vdev),
        };
        if let Some(message) = message {
            let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
            let _ = route.tx.send(Out::Frame(seq, message));
        }
    }

    /// A Joy-Con (R) in pair mode connected (or left) through any node: a
    /// left half with no partner follows the most recent one.
    pub fn joycon_right(&self, address: [u8; 6], connected: bool) {
        let mut inner = self.inner();
        inner.rights.retain(|(a, _)| *a != address);
        if connected {
            inner.rights.push((address, Instant::now()));
        }
        drop(inner);
        self.bump();
    }

    /// The right Joy-Con that connected last, if one is connected.
    #[must_use]
    pub fn latest_right_joycon(&self) -> Option<[u8; 6]> {
        self.inner()
            .rights
            .iter()
            .max_by_key(|(_, at)| *at)
            .map(|(a, _)| *a)
    }

    /// Joins the computer at `address` with the join code it shows, and
    /// keeps it. Returns its id and name.
    ///
    /// # Errors
    /// Why not, as the window says it.
    pub fn add(
        self: &Arc<Self>,
        address: SocketAddr,
        code: &JoinCode,
    ) -> Result<(String, String), String> {
        self.add_member(address, code, true)
    }

    /// [`Computers::add`]; `welcome`: this computer introduces the new one
    /// to the cluster's other members (not when it was itself introduced).
    pub(crate) fn add_member(
        self: &Arc<Self>,
        address: SocketAddr,
        code: &JoinCode,
        welcome: bool,
    ) -> Result<(String, String), String> {
        let (keys, id, name, port) = {
            let inner = self.inner();
            (
                inner.keys.clone(),
                inner.id.clone(),
                inner.name.clone(),
                inner.listen_port,
            )
        };
        let Some(keys) = keys else {
            return Err("This PC has no place to keep the link key".into());
        };
        if !is_computer_id(&id) {
            return Err("This PC has no id yet; try again".into());
        }
        let key = NodeKey::generate().map_err(|e| e.to_string())?;
        let offer = join::Offer {
            id: id.clone(),
            key: key.clone(),
            name,
            port: Some(port).filter(|p| *p != 0),
        };
        let accepted = join::join(address, code, &offer).map_err(|e| e.to_string())?;
        if accepted.id == id {
            return Err("That is this PC".into());
        }
        let welcome = welcome && self.sharing.started();
        if welcome && !self.is_joined(&accepted.id) {
            self.admit(&accepted.id, &accepted.name);
        }
        // An answer with the id of a computer joined already would replace
        // it (its key, its address) unseen: refused, whoever answered.
        let mut inner = self.inner();
        if inner.joined.contains_key(&accepted.id) {
            drop(inner);
            warn!(
                "computers: {address} answered as {}, which is already joined; refused",
                accepted.id
            );
            return Err(ALREADY_JOINED.into());
        }
        keys.set_computer_key(&accepted.id, &key)
            .and_then(|()| keys.set_key(&accepted.id, &key))
            .map_err(|e| format!("can't keep the link key: {e}"))?;
        inner.joined.insert(
            accepted.id.clone(),
            Self::new_peer(accepted.name.clone(), address),
        );
        // Both ways (clusters): it links to this computer as well.
        inner
            .used_by
            .insert(accepted.id.clone(), accepted.name.clone());
        let list = inner.list();
        drop(inner);
        self.save(list);
        info!(
            "computers: {} ({}) at {address} joined; devices can play there now",
            accepted.name, accepted.id
        );
        self.spawn_peer(&accepted.id);
        self.bump();
        if welcome {
            self.welcome(&accepted.id, &accepted.name, address);
        }
        Ok((accepted.id, accepted.name))
    }
}

// =============================================================================
// Public API: the joined side
// =============================================================================

impl Computers {
    /// Whether `id` is a main computer using this one (it connects as a
    /// node with that id).
    #[must_use]
    pub fn is_used_by(&self, id: &str) -> bool {
        self.inner().used_by.contains_key(id)
    }

    /// Whether the node listener is needed for computers: a main uses this
    /// computer, or a join code is open.
    #[must_use]
    pub fn wants_listener(&self) -> bool {
        let used = !self.inner().used_by.is_empty();
        used || lock(&self.desk).open_for(Instant::now()).is_some()
    }

    /// Opens a join code. Returns it: shown once, never again.
    ///
    /// # Errors
    /// How long joining stays locked.
    pub fn open_code(&self) -> Result<(JoinCode, Duration), Duration> {
        let code = lock(&self.desk).open(Instant::now())?;
        self.code_admits.store(true, Ordering::Relaxed);
        *lock(&self.intro_for) = None;
        info!("computers: a join code is open for 10 minutes");
        Ok((code, join::CODE_LIFETIME))
    }

    /// Opens a join code for member `for_id` introducing itself
    /// (clusters): it lets in that member only.
    pub(crate) fn open_intro_code(&self, for_id: &str) -> Result<JoinCode, Duration> {
        let code = lock(&self.desk).open(Instant::now())?;
        self.code_admits.store(false, Ordering::Relaxed);
        *lock(&self.intro_for) = Some(for_id.to_owned());
        Ok(code)
    }

    /// Voids the open join code.
    pub fn cancel_code(&self) {
        lock(&self.desk).cancel();
    }

    /// A main computer is joining (the listener read `RMBJ` from `stream`):
    /// runs the exchange, and on a right code keeps main's key as a node
    /// key, so it can connect as a node from now on.
    pub fn serve_join(self: &Arc<Self>, stream: TcpStream, from: SocketAddr) {
        let (keys, this_id, this_name) = {
            let inner = self.inner();
            (inner.keys.clone(), inner.id.clone(), inner.name.clone())
        };
        let offered_port = Mutex::new(None);
        // A code from "Add a server" admits a server into this cluster; any
        // other is an introduction from a member.
        let admits = self.code_admits.load(Ordering::Relaxed);
        let intro_for = lock(&self.intro_for).clone();
        let result = join::serve(stream, &self.desk, |offer| {
            let Some(keys) = &keys else {
                return Err(JoinError::Malformed);
            };
            if offer.id == this_id {
                return Err(JoinError::Malformed);
            }
            // An introduction code lets in only the member it was made for.
            if !admits && intro_for.as_deref() != Some(offer.id.as_str()) {
                return Err(JoinError::Malformed);
            }
            keys.set_key(&offer.id, &offer.key)
                .and_then(|()| keys.set_computer_key(&offer.id, &offer.key))
                .map_err(|e| JoinError::Io(std::io::Error::other(e.to_string())))?;
            *lock(&offered_port) = offer.port;
            Ok(join::Accepted {
                id: this_id.clone(),
                name: this_name.clone(),
            })
        });
        match result {
            Ok((id, name)) => {
                info!("computers: {name} ({id}) at {from} can use this PC now");
                let admits = admits && self.sharing.started();
                if admits {
                    self.admit(&id, &name);
                }
                let mut inner = self.inner();
                inner.used_by.insert(id.clone(), name);
                let list = inner.list();
                drop(inner);
                self.save(list);
                // Both ways (clusters): link back to it, on the port it
                // gave.
                let port = *lock(&offered_port);
                self.link_back(&id, from.ip(), port);
                self.bump();
                if admits {
                    let port = port.unwrap_or_else(|| self.inner().listen_port);
                    let name = self.name_of(&id).unwrap_or_default();
                    self.welcome(&id, &name, SocketAddr::new(from.ip(), port));
                }
            }
            Err(JoinError::WrongCode) => crate::tunnel::net::warn_refused(
                from.ip(),
                &format!("computers: a wrong join code from {from}"),
            ),
            Err(e) => crate::tunnel::net::warn_refused(
                from.ip(),
                &format!("computers: join from {from} failed: {e}"),
            ),
        }
    }
}

// =============================================================================
// Public API: both sides
// =============================================================================

impl Computers {
    /// Removes a computer joined to this one, or a main using this one:
    /// deletes its key and stops its link. `None` if there's no such
    /// computer.
    pub fn remove(&self, id: &str) -> Option<Removed> {
        let mut inner = self.inner();
        let keys = inner.keys.clone();
        let removed = if let Some(peer) = inner.joined.remove(id) {
            peer.stop.store(true, Ordering::Relaxed);
            let _ = peer.tx.send(Out::Stop);
            // Both ways: it can't link in any more either.
            inner.used_by.remove(id);
            if let Some(keys) = &keys {
                if let Err(e) = keys.forget_computer(id).and_then(|()| keys.forget(id)) {
                    warn!("computers: can't delete the key for {id}: {e}");
                }
            }
            info!("computers: {} ({id}) removed", peer.name);
            Removed::Joined(id.to_owned())
        } else {
            let name = inner.used_by.remove(id)?;
            if let Some(keys) = &keys {
                if let Err(e) = keys.forget(id).and_then(|()| keys.forget_computer(id)) {
                    warn!("computers: can't delete the key for {id}: {e}");
                }
            }
            info!("computers: {name} ({id}) can no longer use this PC");
            Removed::Main(id.to_owned())
        };
        let list = inner.list();
        drop(inner);
        self.save(list);
        self.forget_link(id, true);
        self.forget_link(id, false);
        self.bump();
        Some(removed)
    }

    /// The `computers` object of the state. `mains_connected` says which
    /// mains using this computer are connected now.
    #[must_use]
    pub fn json(&self, mains_connected: &dyn Fn(&str) -> bool, port: u16, now: Instant) -> Value {
        // Before the hub is locked: the shared table has its own lock.
        let given = self.server_names();
        let shown =
            |id: &str, host: &str| given.get(id).cloned().unwrap_or_else(|| host.to_owned());
        let inner = self.inner();
        let grace = self.grace();
        let joined: Vec<Value> = inner
            .joined
            .iter()
            .map(|(id, p)| {
                let state = match p.state {
                    LinkState::Connected => "connected",
                    LinkState::Refused => "refused",
                    LinkState::Connecting if p.away(now, grace) => "away",
                    LinkState::Connecting => "connecting",
                };
                json!({
                    "id": id,
                    "name": shown(id, &p.name),
                    "host_name": p.name,
                    "address": p.address.to_string(),
                    "host": p.host,
                    "state": state,
                    "since_s": now.saturating_duration_since(p.since).as_secs(),
                    "round_trip_ms": p.round_trip_us.map(|us| (us as f64 / 100.0).round() / 10.0),
                    "devices": p.devices.len(),
                })
            })
            .collect();
        let used_by: Vec<Value> = inner
            .used_by
            .iter()
            .map(|(id, name)| {
                json!({"id": id, "name": shown(id, name), "connected": mains_connected(id)})
            })
            .collect();
        let role = match (inner.joined.is_empty(), inner.used_by.is_empty()) {
            (true, true) => "alone",
            (false, true) => "main",
            (true, false) => "joined",
            (false, false) => "both",
        };
        let (id, host) = (inner.id.clone(), inner.name.clone());
        drop(inner);
        let name = shown(&id, &host);
        let desk = lock(&self.desk);
        json!({
            "this": {"id": id, "name": name, "host_name": host, "role": role},
            "joined": joined,
            "used_by": used_by,
            "join": {
                "open_s": desk.open_for(now).map(|d| d.as_secs()),
                "locked_s": desk.locked_for(now).map(|d| d.as_secs()),
                "address": net::lan_ipv4().map(|ip| ip.to_string()),
                "port": port,
            },
        })
    }
}

// =============================================================================
// For the peer link threads
// =============================================================================

impl Computers {
    /// What a link thread needs to connect: the address, this computer's
    /// id and the link key. `None` if the computer was removed.
    pub(crate) fn dial(&self, id: &str) -> Option<Dial> {
        let (mut dial, keys) = {
            let inner = self.inner();
            let peer = inner.joined.get(id)?;
            let dial = Dial {
                last: peer.address,
                host: peer.host.clone(),
                name: peer.name.clone(),
                serial: inner.id.clone(),
                key: None,
            };
            (dial, inner.keys.clone())
        };
        dial.key = keys.and_then(|keys| keys.computer_key(id).ok().flatten());
        Some(dial)
    }

    /// The link to `id` got through at `address`: kept, so it's tried first
    /// next time.
    pub(crate) fn reached_at(&self, id: &str, address: SocketAddr) {
        let mut inner = self.inner();
        let Some(peer) = inner.joined.get_mut(id) else {
            return;
        };
        if peer.address == address {
            return;
        }
        info!("computers: {} ({id}) is at {address} now", peer.name);
        peer.address = address;
        let list = inner.list();
        drop(inner);
        self.save(list);
        self.bump();
    }

    /// Sets the address the owner typed for `id` (a host name or an IP
    /// address, with `:port` or not); empty goes back to automatic.
    ///
    /// # Errors
    /// If `id` isn't joined or the address can't be one.
    pub fn set_host(&self, id: &str, text: &str) -> Result<(), String> {
        let text = text.trim();
        if !text.is_empty() && !valid_address(text) {
            return Err(format!("{text:?} isn't an IP address or a host name"));
        }
        let mut inner = self.inner();
        let Some(peer) = inner.joined.get_mut(id) else {
            return Err("no such server".into());
        };
        peer.host = (!text.is_empty()).then(|| text.to_owned());
        info!(
            "computers: {} ({id}) is reached at {}",
            peer.name,
            peer.host
                .as_deref()
                .unwrap_or("its last address, else its name")
        );
        let list = inner.list();
        drop(inner);
        self.save(list);
        self.bump();
        Ok(())
    }

    /// The link's state changed.
    pub(crate) fn set_state(&self, id: &str, state: LinkState) {
        let mut inner = self.inner();
        let Some(peer) = inner.joined.get_mut(id) else {
            return;
        };
        if peer.state == state {
            return;
        }
        let was_connected = peer.state == LinkState::Connected;
        // Refused after Connecting keeps counting from when it went down.
        if was_connected || state == LinkState::Connected {
            peer.since = Instant::now();
        }
        peer.state = state;
        if state != LinkState::Connected {
            peer.round_trip_us = None;
        }
        let name = peer.name.clone();
        drop(inner);
        // What it said of its nodes and devices goes with the link.
        if was_connected {
            self.status_gone(id);
        } else if state == LinkState::Connected {
            self.status_wanted();
        }
        match state {
            LinkState::Connected => info!("computers: linked to {name}"),
            _ if was_connected => info!("computers: the link to {name} is down; reconnecting"),
            LinkState::Refused => {
                warn!("computers: {name} refused this PC's link key (removed there?)")
            }
            LinkState::Connecting => {}
        }
        self.check_away(id, Instant::now());
        self.bump();
    }

    /// Notes a change between away and not, for [`Self::epoch`].
    pub(crate) fn check_away(&self, id: &str, now: Instant) {
        let grace = self.grace();
        let mut inner = self.inner();
        let Some(peer) = inner.joined.get_mut(id) else {
            return;
        };
        let away = peer.away(now, grace);
        if away != peer.away_seen {
            peer.away_seen = away;
            if away {
                info!("computers: {} is away", peer.name);
            }
            drop(inner);
            self.bump();
        }
    }

    pub(crate) fn round_trip(&self, id: &str, micros: u64) {
        if let Some(peer) = self.inner().joined.get_mut(id) {
            peer.round_trip_us = Some(micros);
        }
    }

    /// `HELLO` and every device routed to `id`, and the sequence number
    /// they cover.
    pub(crate) fn snapshot(&self, id: &str) -> (u64, Vec<Message>) {
        let inner = self.inner();
        let seq = self.seq.load(Ordering::Relaxed);
        let devices = inner
            .joined
            .get(id)
            .map(|p| {
                p.devices
                    .values()
                    .map(|r| Message::DevConnected(r.announced.clone()))
                    .collect()
            })
            .unwrap_or_default();
        (seq, devices)
    }

    /// A message from the joined computer `id` (see [`peer`]): an output
    /// for one of the devices routed there goes to its node; anything else
    /// is refused. Returns the `ERROR` to answer with, if any.
    pub(crate) fn output_of_joined(&self, id: &str, message: Message) -> Result<(), Option<u8>> {
        const NO_SUCH_DEVICE: u8 = 3;
        let vdev = match &message {
            Message::OutputReport { dev, .. } | Message::GetReport { dev, .. } => Some(*dev),
            Message::DevDrop { .. } => None,
            _ => return Err(Some(1)), // unknown type, as a node says it
        };
        let inner = self.inner();
        let Some(peer) = inner.joined.get(id) else {
            return Err(None);
        };
        let routed = match (&message, vdev) {
            (_, Some(vdev)) => peer.devices.get(&vdev),
            (Message::DevDrop { address }, None) => peer
                .devices
                .values()
                .find(|r| r.announced.address == *address),
            _ => None,
        };
        let Some(routed) = routed else {
            return Err(Some(NO_SUCH_DEVICE));
        };
        let message = match message {
            drop @ Message::DevDrop { .. } => drop,
            other => with_dev(other, routed.dev).ok_or(Some(1))?,
        };
        let _ = routed.outputs.send(message);
        Ok(())
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::tunnel::message::{IdSource, Transport};
    use serde_json::json;

    fn pad(dev: u8) -> DevConnected {
        DevConnected {
            dev,
            transport: Transport::Classic,
            address_type: 0,
            address: [0x28, 0xCD, 0xC1, 0x00, 0x00, dev],
            id_source: IdSource::UsbIf,
            vendor_id: 0x054C,
            product_id: 0x09CC,
            version: 0x0100,
            name: "Wireless Controller".into(),
            descriptor: vec![0x05, 0x01],
        }
    }

    const DESK: &str = "RC00000000000001";

    /// A hub with one joined computer and no threads.
    fn hub() -> Computers {
        let hub = Computers::default();
        hub.inner().joined.insert(
            DESK.into(),
            Computers::new_peer("Desk".into(), "127.0.0.1:47130".parse().unwrap()),
        );
        hub
    }

    fn drain(hub: &Computers) -> Vec<Message> {
        let mut inner = hub.inner();
        let rx = inner.joined.get_mut(DESK).unwrap().rx.take().unwrap();
        let got = rx
            .try_iter()
            .filter_map(|o| match o {
                Out::Frame(_, m) => Some(m),
                _ => None,
            })
            .collect();
        inner.joined.get_mut(DESK).unwrap().rx = Some(rx);
        got
    }

    #[test]
    fn targets_follow_the_setting_the_default_and_away() {
        let hub = hub();
        let mut config = Config::default();
        let address = pad(0).address;
        let now = Instant::now();
        assert_eq!(hub.target(&config, &address, now), Target::Here);
        config
            .patch_settings(&json!({"computers": {"default": DESK}}))
            .unwrap();
        assert_eq!(hub.target(&config, &address, now), Target::On(DESK.into()));
        config
            .patch_device("28:CD:C1:00:00:00", &json!({"computer": "this"}))
            .unwrap();
        assert_eq!(hub.target(&config, &address, now), Target::Here);
        config
            .patch_device(
                "28:CD:C1:00:00:00",
                &json!({"computer": "RC00000000000002"}),
            )
            .unwrap();
        assert_eq!(
            hub.target(&config, &address, now),
            Target::Here,
            "not joined"
        );
        config
            .patch_device("28:CD:C1:00:00:00", &json!({"computer": "default"}))
            .unwrap();

        // Down for longer than the grace period: away.
        hub.set_grace(Duration::from_secs(5));
        let later = now + Duration::from_secs(6);
        assert_eq!(
            hub.target(&config, &address, later),
            Target::Here,
            "fallback"
        );
        config
            .patch_settings(&json!({"computers": {"when_away": "wait"}}))
            .unwrap();
        assert_eq!(
            hub.target(&config, &address, later),
            Target::Waiting(DESK.into())
        );
        hub.set_state(DESK, LinkState::Connected);
        assert_eq!(
            hub.target(&config, &address, Instant::now() + Duration::from_secs(60)),
            Target::On(DESK.into()),
            "connected is never away"
        );
    }

    #[test]
    fn routed_devices_are_numbered_announced_and_outputs_go_only_to_their_node() {
        let hub = hub();
        let (outputs, sent) = mpsc::channel();
        let route = hub.route(DESK, "N1", &pad(3), &outputs).unwrap();
        assert_eq!(route.vdev, 0);
        let other = hub.route(DESK, "N1", &pad(5), &outputs).unwrap();
        assert_eq!(other.vdev, 1);
        hub.forward(
            &route,
            Message::InputReport {
                dev: 3,
                report: vec![1, 2],
            },
        );
        hub.forward(&route, Message::Sync); // not a device message: dropped
        let got = drain(&hub);
        assert!(
            matches!(&got[0], Message::DevConnected(d) if d.dev == 0 && d.address == pad(3).address)
        );
        assert!(matches!(&got[1], Message::DevConnected(d) if d.dev == 1));
        assert_eq!(
            got[2],
            Message::InputReport {
                dev: 0,
                report: vec![1, 2]
            }
        );
        assert_eq!(got.len(), 3);

        // An output for link dev 1 goes to node dev 5.
        let output = Message::OutputReport {
            dev: 1,
            report_type: 2,
            report: vec![9],
        };
        assert_eq!(hub.output_of_joined(DESK, output), Ok(()));
        assert_eq!(
            sent.try_recv().unwrap(),
            Message::OutputReport {
                dev: 5,
                report_type: 2,
                report: vec![9]
            }
        );
        // For a device not routed there, or anything else: refused.
        let stray = Message::OutputReport {
            dev: 7,
            report_type: 2,
            report: vec![9],
        };
        assert_eq!(hub.output_of_joined(DESK, stray), Err(Some(3)));
        for refused in [
            Message::DevConnected(pad(9)),
            Message::InputReport {
                dev: 0,
                report: vec![1],
            },
            Message::BluetoothSet { enabled: false },
            Message::WifiScan,
            Message::WifiChange {
                id: 1,
                test: true,
                ssid: b"New".to_vec(),
                password: crate::tunnel::message::WifiPassword::new(Vec::new()),
            },
            Message::ScanStop,
            Message::NetSetup {
                key: NodeKey::from_bytes([1; 32]),
                address: std::net::Ipv4Addr::new(10, 0, 0, 1),
                port: 47130,
                slot: None,
            },
            Message::UpdateEnd,
            Message::BondsGet,
            Message::IdentityGet,
        ] {
            assert_eq!(hub.output_of_joined(DESK, refused), Err(Some(1)));
        }
        let drop_other = Message::DevDrop { address: [1; 6] };
        assert_eq!(hub.output_of_joined(DESK, drop_other), Err(Some(3)));
        let drop_own = Message::DevDrop {
            address: pad(3).address,
        };
        assert_eq!(hub.output_of_joined(DESK, drop_own.clone()), Ok(()));
        assert_eq!(sent.try_recv().unwrap(), drop_own);
        assert_eq!(
            hub.output_of_joined(
                "RC00000000000009",
                Message::GetReport {
                    dev: 0,
                    report_type: 1,
                    report_id: 0,
                    request: 1
                }
            ),
            Err(None)
        );

        // Gone: its outputs are refused.
        hub.unroute(&route, 0x13);
        assert_eq!(
            drain(&hub),
            vec![Message::DevDisconnected {
                dev: 0,
                reason: 0x13
            }]
        );
        let late = Message::OutputReport {
            dev: 0,
            report_type: 2,
            report: vec![9],
        };
        assert_eq!(hub.output_of_joined(DESK, late), Err(Some(3)));
        assert!(sent.try_recv().is_err());
    }

    #[test]
    fn the_snapshot_covers_what_was_routed() {
        let hub = hub();
        let (outputs, _sent) = mpsc::channel();
        let _a = hub.route(DESK, "N1", &pad(3), &outputs).unwrap();
        let (seq, devices) = hub.snapshot(DESK);
        assert_eq!(devices.len(), 1);
        let _b = hub.route(DESK, "N2", &pad(4), &outputs).unwrap();
        let mut inner = hub.inner();
        let rx = inner.joined.get_mut(DESK).unwrap().rx.take().unwrap();
        let after: Vec<u64> = rx
            .try_iter()
            .filter_map(|o| match o {
                Out::Frame(s, _) => Some(s),
                _ => None,
            })
            .filter(|s| *s > seq)
            .collect();
        assert_eq!(after.len(), 1, "only the device routed after it");
    }

    #[test]
    fn the_same_device_on_another_node_replaces_its_entry() {
        let hub = hub();
        let (outputs, _sent) = mpsc::channel();
        let _first = hub.route(DESK, "N1", &pad(3), &outputs).unwrap();
        let mut moved = pad(3);
        moved.dev = 0;
        let second = hub.route(DESK, "N2", &moved, &outputs).unwrap();
        let got = drain(&hub);
        assert_eq!(
            got[1],
            Message::DevDisconnected {
                dev: 0,
                reason: 0x08
            }
        );
        assert!(matches!(&got[2], Message::DevConnected(d) if d.dev == second.vdev));
        assert_eq!(hub.inner().joined[DESK].devices.len(), 1);
    }

    #[test]
    fn a_late_unroute_from_the_old_node_leaves_the_new_route_alone() {
        let hub = hub();
        let (outputs, _sent) = mpsc::channel();
        let via_a = hub.route(DESK, "A", &pad(3), &outputs).unwrap();
        assert_eq!(via_a.vdev, 0);
        // The device roams: node B announces it before A notices it left.
        let mut moved = pad(3);
        moved.dev = 7;
        let via_b = hub.route(DESK, "B", &moved, &outputs).unwrap();
        assert_eq!(via_b.vdev, 0, "the number just freed");
        let _ = drain(&hub);
        // A's late report and its DEV_DISCONNECTED change nothing.
        hub.forward(
            &via_a,
            Message::InputReport {
                dev: 3,
                report: vec![1],
            },
        );
        hub.unroute(&via_a, 0x08);
        assert_eq!(drain(&hub), vec![], "nothing sent for the old route");
        assert_eq!(
            hub.inner().joined[DESK].devices[&0].dev,
            7,
            "B's entry stays"
        );
        hub.forward(
            &via_b,
            Message::InputReport {
                dev: 7,
                report: vec![2],
            },
        );
        assert_eq!(
            drain(&hub),
            vec![Message::InputReport {
                dev: 0,
                report: vec![2]
            }]
        );
        hub.unroute(&via_b, 0x13);
        assert!(hub.inner().joined[DESK].devices.is_empty());
    }

    #[test]
    fn a_device_leaving_a_full_computer_moves_the_epoch_on() {
        let hub = hub();
        let (outputs, _sent) = mpsc::channel();
        let routes: Vec<Route> = (0..MAX_ROUTED)
            .map(|i| {
                let mut dev = pad(0);
                dev.dev = u8::try_from(i).unwrap();
                dev.address[4] = u8::try_from(i).unwrap();
                hub.route(DESK, "N1", &dev, &outputs).unwrap()
            })
            .collect();
        let mut extra = pad(0);
        extra.address[4] = 0xEE;
        assert!(hub.route(DESK, "N1", &extra, &outputs).is_none(), "full");
        let before = hub.epoch();
        hub.unroute(&routes[0], 0x13);
        assert!(hub.epoch() > before, "the waiting device is placed again");
        assert!(hub.route(DESK, "N1", &extra, &outputs).is_some());
    }

    #[test]
    fn a_left_joycon_follows_the_latest_right() {
        let hub = Computers::default();
        let before = hub.epoch();
        assert_eq!(hub.latest_right_joycon(), None);
        hub.joycon_right([1; 6], true);
        std::thread::sleep(Duration::from_millis(2));
        hub.joycon_right([2; 6], true);
        assert_eq!(hub.latest_right_joycon(), Some([2; 6]));
        hub.joycon_right([2; 6], false);
        assert_eq!(hub.latest_right_joycon(), Some([1; 6]));
        assert!(hub.epoch() > before);
    }

    #[test]
    fn removal_deletes_the_key_and_the_entry() {
        let dir = std::env::temp_dir().join(format!("blueteeth-computers-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = Arc::new(KeyStore::new(dir.clone()));
        let hub = Arc::new(Computers::default());
        hub.start(Some(store.clone()));
        let (id, _) = hub.this();
        assert!(is_computer_id(&id));
        let key = NodeKey::from_bytes([3; 32]);
        store.set_computer_key(DESK, &key).unwrap();
        hub.inner().joined.insert(
            DESK.into(),
            Computers::new_peer("Desk".into(), "127.0.0.1:1".parse().unwrap()),
        );
        store.set_key("RC00000000000002", &key).unwrap();
        hub.inner()
            .used_by
            .insert("RC00000000000002".into(), "Main".into());
        let list = hub.inner().list();
        hub.save(list);
        let saved: Saved =
            serde_json::from_str(&fs::read_to_string(dir.join(COMPUTERS_FILE)).unwrap()).unwrap();
        assert_eq!(saved.id, id);
        assert_eq!(saved.joined.len(), 1);
        assert_eq!(saved.used_by[0].name, "Main");

        assert_eq!(hub.remove(DESK), Some(Removed::Joined(DESK.into())));
        assert_eq!(store.computer_key(DESK).unwrap(), None);
        assert_eq!(
            hub.remove("RC00000000000002"),
            Some(Removed::Main("RC00000000000002".into()))
        );
        assert_eq!(store.key("RC00000000000002").unwrap(), None);
        assert!(!hub.is_used_by("RC00000000000002"));
        assert_eq!(hub.remove(DESK), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_earlier_list_never_replaces_a_later_one() {
        let dir = std::env::temp_dir().join(format!("blueteeth-lists-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let hub = hub();
        hub.inner().keys = Some(Arc::new(KeyStore::new(dir.clone())));
        let earlier = hub.inner().list();
        hub.inner().used_by.insert(DESK.into(), "Desk".into());
        let later = hub.inner().list();
        // As when the thread that made the later one writes first.
        hub.save(later);
        hub.save(earlier);
        let saved: Saved =
            serde_json::from_str(&fs::read_to_string(dir.join(COMPUTERS_FILE)).unwrap()).unwrap();
        assert_eq!(saved.used_by.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_server_to_join_is_typed_as_an_address_or_a_name() {
        assert_eq!(
            resolve_address("10.0.0.9", 47130),
            Ok("10.0.0.9:47130".parse().unwrap())
        );
        assert_eq!(
            resolve_address(" 10.0.0.9:9000 ", 47130),
            Ok("10.0.0.9:9000".parse().unwrap())
        );
        // A name: looked up (localhost needs no network).
        let local = resolve_address("localhost:9000", 47130).unwrap();
        assert!(local.ip().is_loopback() && local.port() == 9000);
        assert!(local.is_ipv4(), "IPv4 first");
        assert_eq!(resolve_address("desk pc", 47130), Err(false));
        assert_eq!(resolve_address("", 47130), Err(false));
        assert_eq!(
            resolve_address("no-such-server.invalid", 47130),
            Err(true),
            "found by neither DNS nor mDNS"
        );
    }

    #[test]
    fn a_server_is_tried_where_it_was_then_by_name_through_dns_then_mdns() {
        let last: SocketAddr = "10.0.0.5:47130".parse().unwrap();
        assert_eq!(
            dial_order(last, None, "DESK-PC"),
            ["10.0.0.5:47130", "DESK-PC:47130", "DESK-PC.local:47130"]
        );
        // A name that can't be a host name is only where it was.
        assert_eq!(dial_order(last, None, "Living room PC"), ["10.0.0.5:47130"]);
        // A typed address replaces the rest; a dotted name skips .local.
        assert_eq!(
            dial_order(last, Some("10.0.0.9"), "DESK-PC"),
            ["10.0.0.9:47130"]
        );
        assert_eq!(
            dial_order(last, Some("desk.home.arpa:9000"), "DESK-PC"),
            ["desk.home.arpa:9000"]
        );
        assert_eq!(
            dial_order(last, Some("desk"), "DESK-PC"),
            ["desk:47130", "desk.local:47130"]
        );
        for good in [
            "DESK-PC",
            "desk.home.arpa:9000",
            "10.0.0.9",
            "10.0.0.9:1",
            "[fe80::1]:5",
        ] {
            assert!(valid_address(good), "{good}");
        }
        for bad in [
            "",
            "desk pc",
            "-desk",
            "desk_pc",
            "10.0.0.999",
            "a:b:c",
            "1.2.3",
        ] {
            assert!(!valid_address(bad), "{bad}");
        }
    }

    #[test]
    fn addresses_parse_with_or_without_a_port() {
        assert_eq!(
            parse_address("192.168.1.50", 47130),
            Some("192.168.1.50:47130".parse().unwrap())
        );
        assert_eq!(
            parse_address(" 192.168.1.50:5000 ", 47130),
            Some("192.168.1.50:5000".parse().unwrap())
        );
        assert_eq!(
            parse_address("[::1]:5000", 1),
            Some("[::1]:5000".parse().unwrap())
        );
        assert_eq!(parse_address("::1", 7), Some("[::1]:7".parse().unwrap()));
        assert_eq!(
            parse_address("desk.local", 1),
            None,
            "names aren't looked up"
        );
        assert_eq!(parse_address("192.168.1.50:0", 1), None);
    }
}
