//! Cluster membership and key slots (docs/clustering.md, "Membership and
//! trust", "Key slots"; build step 5).
//!
//! Two kinds of shared items (see [`super::sharing`]) describe the cluster:
//!
//! - `members/<id>`: `{name, slot, since, join, removed}`. `slot` is the key
//!   slot the server uses; `since` orders claims (0 for a server that held
//!   nodes before clusters); `join` is a random id that changes each time the
//!   server joins, so a removed member can come back only by joining again
//!   (the sharing engine's rule).
//! - `slots/<n>`: `{state: "in_use", signing: hex, signing_fingerprint}` or
//!   `{state: "disabled", signing_fingerprint}`. `signing` is the slot's
//!   firmware signing public key; no secret is ever shared here.
//!
//! Each server claims a slot with its own signing key. On a clash (two
//! servers that both default to slot 0, or two joining at once) the earlier
//! claim keeps the slot and the other moves to a free one.
//!
//! **Nodes.** After every `SYNC` a node reports its slots (`SLOTS`). The
//! server holding it compares them with the cluster: a slot disabled in the
//! cluster is disabled on the node; a slot in use whose signing key the node
//! lacks is filled. A server fills its own slot itself (the link key for the
//! node is in its key store); for another server's slot it asks that server
//! (`check`), which answers with the keys (`fill`), which the holder passes
//! to the node and forgets. The holder sees those link keys in passing: the
//! owner accepted this (they're sealed in the link like every other frame).
//!
//! **Requests between servers** (`CLUSTER`, `protocol/tunnel.md` §21.5): a
//! JSON object with `t`: `check`, `fill`, `code_for`, `code`, `introduce`,
//! `busy`, `rotate`. Never logged: `fill` holds keys, `code` a join code.
//!
//! **Joining.** A member shows a code ("Add a server"); the new server
//! types it and that member's address ("Join a cluster"), links to it and
//! takes the cluster's settings and shared data. The member then asks the
//! new server for a join code for each other member in turn (`code_for` →
//! `code`) and hands each member its code (`introduce`); each member links
//! to the new server with it, so every pair has its own link key.
//!
//! **Removing.** `members/<id>` is marked removed, and if no other member
//! shares its slot, the slot is disabled (nodes follow as above). Every
//! member drops its links and keys for a removed member when it sees it.
//!
//! **New keys.** A server rotates by making a new signing key and moving to a
//! free slot (or refilling its own); the old slot is disabled. A server whose
//! slot another disabled rotates itself. A node's link key from before stays
//! good for this server until the node says it has the new one
//! ([`crate::tunnel::keys`]), and only then does this server disable the old
//! slot on it: a node that is away, or misses a change, is never cut off.
//!
//! **Lost or compromised.** As removing, and then every remaining member
//! makes new keys: a holder sees other slots' link keys in passing, so a
//! compromised member may have kept some.
//!
//! **Telling nodes.** A node reports its slots only when a session starts, so
//! when the slot table or this server's keys change, every node held here is
//! asked for them (`SLOTS_GET`), and again every [`ASK_AGAIN`] while it lacks
//! something.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use log::{info, warn};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::last_seen::{self, Last, Via};
use super::mend::{self, Mending};
use super::pause::{self, Pauses};
use super::shared_slot::{self, SharedSlot, SHARED_SLOT};
use super::{is_computer_id, lock, Computers, JoinCode, LinkState, Out};
use crate::hex::{decode as unhex, encode as hex};
use crate::signing;
use crate::tunnel::keys::KeyStore;
use crate::tunnel::message::{Message, ShareBody, SlotInfo, SlotKeys, SLOT_COUNT};
use crate::tunnel::net::NodeKey;

/// Where the members are in the shared table.
pub const MEMBERS: &str = "members/";
/// Where the slot table is.
pub const SLOTS: &str = "slots/";
/// Every node a server of the cluster has seen: `nodes/<serial>`, so each
/// server lists it, offline if none holds it now.
pub const KNOWN_NODES: &str = "nodes/";
/// The cluster request version.
pub const VERSION: u8 = 1;
/// How long an introduction waits for the new server's join code.
const CODE_WAIT: Duration = Duration::from_secs(10);
/// How long a holder waits before asking again about the same slot, and a
/// node that lacks one for its slots.
const ASK_AGAIN: Duration = Duration::from_secs(10);
/// Slot states in `SLOTS` (§20.4).
const NODE_IN_USE: u8 = 1;

// =============================================================================
// The tables
// =============================================================================

/// One cluster slot, as the shared table says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotUse {
    /// No server uses it.
    Empty,
    /// In use, with this signing public key.
    InUse {
        /// The slot's firmware signing public key.
        signing: [u8; 65],
    },
    /// Disabled; it had this signing key.
    Disabled {
        /// The first 8 bytes of SHA-256 of the signing key it had.
        signing_fingerprint: [u8; 8],
    },
}

impl SlotUse {
    fn from_value(value: &Value) -> Self {
        let text = |field: &str| value.get(field).and_then(Value::as_str);
        match text("state") {
            Some("in_use") => text("signing")
                .and_then(unhex)
                .and_then(|b| <[u8; 65]>::try_from(b.as_slice()).ok())
                .map_or(Self::Empty, |signing| Self::InUse { signing }),
            Some("disabled") => Self::Disabled {
                signing_fingerprint: text("signing_fingerprint")
                    .and_then(unhex)
                    .and_then(|b| <[u8; 8]>::try_from(b.as_slice()).ok())
                    .unwrap_or_default(),
            },
            _ => Self::Empty,
        }
    }

    /// The item's value.
    #[must_use]
    pub fn to_value(&self) -> Option<Value> {
        match self {
            Self::Empty => None,
            Self::InUse { signing } => Some(json!({
                "state": "in_use",
                "signing": hex(signing),
                "signing_fingerprint": hex(&fingerprint(signing)),
            })),
            Self::Disabled {
                signing_fingerprint,
            } => Some(json!({
                "state": "disabled",
                "signing_fingerprint": hex(signing_fingerprint),
            })),
        }
    }
}

/// A member of the cluster, as the shared table says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// Its computer id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// The key slot it uses, once it has claimed one.
    pub slot: Option<u8>,
    /// When it claimed its place (ms; 0: it held nodes before clusters).
    pub since: u64,
    /// Changes each time it joins.
    pub join: String,
    /// Removed from the cluster.
    pub removed: bool,
    /// A client: manages nothing, and its changes are limited
    /// (`crate::share::client_may_write`).
    pub client: bool,
}

impl Member {
    fn from_value(id: &str, value: &Value) -> Self {
        Self {
            id: id.to_owned(),
            name: value
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            slot: value
                .get("slot")
                .and_then(Value::as_u64)
                .and_then(|s| u8::try_from(s).ok())
                .filter(|s| usize::from(*s) < SLOT_COUNT),
            since: value
                .get("since")
                .and_then(Value::as_u64)
                .unwrap_or(u64::MAX),
            join: value
                .get("join")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            removed: value.get("removed").and_then(Value::as_bool) == Some(true),
            client: value.get("role").and_then(Value::as_str) == Some("client"),
        }
    }

    fn to_value(&self) -> Value {
        let mut value = json!({
            "name": self.name,
            "slot": self.slot,
            "since": self.since,
            "join": self.join,
            "removed": self.removed,
        });
        if self.client {
            value["role"] = json!("client");
        }
        value
    }

    /// Whether this member's claim comes before `other`'s.
    fn earlier_than(&self, other: &Self) -> bool {
        (self.since, &self.id) < (other.since, &other.id)
    }
}

/// The slot table from the shared items under [`SLOTS`].
#[must_use]
pub fn slot_uses(items: &[(String, Value)]) -> [SlotUse; SLOT_COUNT] {
    let mut uses: [SlotUse; SLOT_COUNT] = std::array::from_fn(|_| SlotUse::Empty);
    for (key, value) in items {
        if let Ok(n) = key.parse::<usize>() {
            if let Some(slot) = uses.get_mut(n) {
                *slot = SlotUse::from_value(value);
            }
        }
    }
    uses
}

/// The members from the shared items under [`MEMBERS`].
#[must_use]
pub fn members(items: &[(String, Value)]) -> BTreeMap<String, Member> {
    items
        .iter()
        .filter(|(id, _)| is_computer_id(id))
        .map(|(id, value)| (id.clone(), Member::from_value(id, value)))
        .collect()
}

/// Whether a message of kind `t` is taken from the cluster's servers only,
/// not from a client. An introduction, and the code for one, link a server
/// nobody has typed a code for, which would be given every secret; new keys
/// are a server's to ask for; pop-ups say what only servers do.
fn for_servers_only(t: &str) -> bool {
    matches!(t, "introduce" | "code_for" | "rotate" | "popup")
}

/// The ids of the servers of the cluster: members that are neither removed
/// nor clients.
fn servers_of(all: &BTreeMap<String, Member>) -> BTreeSet<String> {
    all.values()
        .filter(|m| !m.removed && !m.client)
        .map(|m| m.id.clone())
        .collect()
}

/// A slot no server uses, other than `except`: the first empty one, else the
/// first disabled one (it is filled with new keys, which nodes and the shared
/// table take). Never the one every server shares ([`SHARED_SLOT`]).
#[must_use]
pub fn free_slot(uses: &[SlotUse; SLOT_COUNT], except: Option<u8>) -> Option<u8> {
    let first = |wanted: fn(&SlotUse) -> bool| {
        (0..SHARED_SLOT).find(|n| Some(*n) != except && wanted(&uses[usize::from(*n)]))
    };
    first(|slot| *slot == SlotUse::Empty)
        .or_else(|| first(|slot| matches!(slot, SlotUse::Disabled { .. })))
}

/// The first 8 bytes of SHA-256 of `bytes` (§20.4's fingerprints).
#[must_use]
pub fn fingerprint(bytes: &[u8]) -> [u8; 8] {
    let digest = Sha256::digest(bytes);
    let mut out = [0u8; 8];
    out.copy_from_slice(&digest[..8]);
    out
}

// =============================================================================
// Nodes
// =============================================================================

/// What a node's slots need, by what the cluster says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeAction {
    /// The slot is in use in the cluster with a signing key the node lacks:
    /// ask its server for the keys (with what the node has now).
    Fill {
        /// The slot.
        slot: u8,
        /// What the node reports for it.
        node: SlotInfo,
    },
    /// The slot is disabled in the cluster but in use on the node.
    Disable(u8),
}

/// What a node with `node` slots needs (fills first, then disables, so a
/// server moving slots never cuts itself off).
#[must_use]
pub fn reconcile(
    node: &[SlotInfo; SLOT_COUNT],
    cluster: &[SlotUse; SLOT_COUNT],
) -> Vec<NodeAction> {
    let mut fills = Vec::new();
    let mut disables = Vec::new();
    for (n, (info, slot)) in node.iter().zip(cluster).enumerate() {
        let n = n as u8;
        match slot {
            SlotUse::InUse { signing } => {
                if info.state != NODE_IN_USE || info.signing_fingerprint != fingerprint(signing) {
                    fills.push(NodeAction::Fill {
                        slot: n,
                        node: *info,
                    });
                }
            }
            SlotUse::Disabled { .. } if info.state == NODE_IN_USE => {
                disables.push(NodeAction::Disable(n));
            }
            _ => {}
        }
    }
    fills.extend(disables);
    fills
}

/// The keys to fill a slot this server uses, for a node that reports
/// `node` for it: `None` if it has them already. `stored` is this server's
/// link key for the node; a new one is made (and must be stored) when there
/// is none, or when the node's slot was disabled with it.
fn fill_keys(
    stored: Option<NodeKey>,
    node: &SlotInfo,
    signing: &[u8; 65],
) -> Result<Option<(NodeKey, bool)>, String> {
    let has_signing = node.signing_fingerprint == fingerprint(signing);
    if let Some(key) = &stored {
        let same_link = node.link_fingerprint == fingerprint(key.as_bytes());
        if node.state == NODE_IN_USE && has_signing && same_link {
            return Ok(None);
        }
        // A disabled slot takes only a new link key (§20.4).
        if !(node.state != NODE_IN_USE && same_link) {
            return Ok(Some((key.clone(), false)));
        }
    }
    NodeKey::generate()
        .map(|key| Some((key, true)))
        .map_err(|e| e.to_string())
}

// =============================================================================
// The hub's side
// =============================================================================

/// The servers a server is paused towards.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct PausedLinks {
    /// It is paused itself.
    all: bool,
    pauses: Pauses,
    /// Those with a version that doesn't fit.
    unfit: BTreeSet<String>,
}

impl PausedLinks {
    pub(super) fn has(&self, id: &str) -> bool {
        self.all || self.pauses.on(id) || self.unfit.contains(id)
    }
}

/// Whether the server that sent `status` fits this version.
fn status_fits(status: &Value) -> bool {
    pause::fits(
        (pause::VERSION, pause::OLDEST),
        status["version"].as_str(),
        status["oldest"].as_str(),
    )
}

/// Sends a message to a node this computer holds.
pub type NodeOut = Arc<dyn Fn(&str, Message) + Send + Sync>;
/// This server's nodes and devices for the others: `{"nodes": [...],
/// "devices": [...]}`, as its window's state has them.
pub type StatusOut = Arc<dyn Fn(bool) -> Value + Send + Sync>;
/// Runs a window request passed on from another server: (from a client,
/// method, path, body) → (HTTP status, body). Few are taken from a client.
pub type Forwarded = Arc<dyn Fn(bool, &str, &str, Vec<u8>) -> (u16, Vec<u8>) + Send + Sync>;

/// Where a client's quick switch requests go: the member asking, and the
/// quick switch's id (`crate::web::quick`).
pub type QuickAsked = Arc<dyn Fn(&str, &str, &str) + Send + Sync>;

/// Where the pop-ups other servers send for this computer's tray go
/// (`crate::web::popup`).
pub type PopupShown = Arc<dyn Fn(&Value) + Send + Sync>;

/// Where "room" messages from other servers go (choosing a room across the
/// cluster, `crate::web::rooms`): the sender's id and the message.
pub type RoomHandler = Arc<dyn Fn(&str, &Value) + Send + Sync>;

/// Where a passed-on request's answer goes: (HTTP status, body).
type AnswerTx = mpsc::Sender<(u16, Vec<u8>)>;

/// The most a joined cluster message may be.
const MAX_JOINED: usize = 1 << 20;
/// A part's body: the most a frame carries, less version and flags.
const PART: usize = 2048 - 2;
/// How often, at most, a server sends the others its nodes and devices; and
/// how often it does to a server that doesn't say [`KEEPS_STATUS`] (0.8.0
/// and 0.9.0 forget a server 6 s after its last status).
const STATUS_EVERY: Duration = Duration::from_secs(2);
/// How often a status goes, unchanged, to a server that keeps it: nothing
/// depends on it, it only bounds how long a mistake here could last.
const STATUS_AGAIN: Duration = Duration::from_secs(30);

/// Servers' clocks this far apart are said, s: nodes hold their beacons
/// against each other (`protocol/tunnel.md` §18), and logs don't line up.
const CLOCKS_APART: i64 = 10;
/// In a status: its server's clock as it was sent, ms since 1970; and as it's
/// kept here, how far that is ahead of this PC's, s (from 0.9.7).
const CLOCK: &str = "clock_ms";
const CLOCK_AHEAD: &str = "clock_ahead_s";

/// This PC's clock, ms since 1970.
fn clock_ms() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.map_or(0, |t| i64::try_from(t.as_millis()).unwrap_or(i64::MAX))
}

/// How far the clock of the server that sent `status` is ahead, s, if it says
/// and that's worth telling.
fn clock_ahead(status: &Value, now_ms: i64) -> Option<i64> {
    let ahead = status[CLOCK].as_i64()?.saturating_sub(now_ms) / 1000;
    (ahead.unsigned_abs() >= CLOCKS_APART.unsigned_abs()).then_some(ahead)
}
/// In a status: this server keeps the sender's last status for as long as
/// the link is up, so it need only be sent when it changes. Whether the
/// other server is there is the link's to say (a link that hears nothing
/// for 5 s is taken down), not a timer's on its statuses.
const KEEPS_STATUS: &str = "keeps_status";
/// In a status: this server gives clients no secret but those they need
/// ([`crate::share::client_may_read`]).
const CLIENTS_APART: &str = "clients_apart";
/// In the status kept of a server whose link went down: its nodes and
/// devices are no longer known, only what kind of server it is.
const GONE: &str = "gone";
/// How often the share digest is sent after a pause begins or ends, once a
/// second: longer than a status takes to be heard.
const GREETINGS: u8 = 6;
/// How long a passed-on window request waits for its answer.
const FORWARD_WAIT: Duration = Duration::from_secs(15);
/// The most window requests from other servers run here at once.
const MAX_FORWARDED: usize = 4;
/// How long after making new keys for another server a new ask is ignored.
const ROTATE_AGAIN: Duration = Duration::from_secs(600);
/// How long a node let go to its home server may take to show up there.
const HOME_WAIT: Duration = Duration::from_secs(30);
/// How long a node that didn't reach its home server stays where it is
/// before it's let go again.
const HOME_RETRY: Duration = Duration::from_secs(600);

/// A node whose home is another server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Homing {
    /// Let go (no beacons, its Wi-Fi link closed) at this time. `called`: it
    /// has called this server since, so it's on and hasn't found its home yet.
    Released { at: Instant, called: bool },
    /// Not heard of since it was let go: off, or out of reach. This server
    /// sends beacons for it again, and lets it go to its home when it calls.
    Away,
    /// It didn't reach its home: kept until this time.
    Held(Instant),
}

/// What a node's slots depend on: the slot table, which member is in which
/// slot, and this server's own.
#[derive(Debug, PartialEq, Eq)]
struct SlotsFor {
    uses: [SlotUse; SLOT_COUNT],
    members: Vec<(String, Option<u8>)>,
    own_slot: u8,
}

/// What the hub keeps for the cluster.
#[derive(Default)]
pub(crate) struct State {
    signing_dir: Option<PathBuf>,
    /// Sends a message to a node this computer holds.
    node_out: Option<NodeOut>,
    /// Introductions waiting for a join code: by the new member it's asked
    /// of and the member it's for.
    codes: HashMap<(String, String), mpsc::Sender<(String, u16)>>,
    /// Pairs of other servers without a link, whether one is being
    /// introduced now, and how long a new one waits (`None`:
    /// [`mend::MEND_AFTER`]).
    mending: Mending,
    introducing: bool,
    mend_after: Option<Duration>,
    /// Fills asked for: (node, slot, what it reported) and when.
    asked: HashMap<(String, u8, [u8; 8], [u8; 8]), Instant>,
    /// The nodes that reported their slots since the service started, and
    /// whether each still lacks something the cluster has.
    slot_nodes: BTreeMap<String, bool>,
    /// What those nodes' slots depend on when they were last asked for them,
    /// and when.
    slots_asked: Option<(SlotsFor, Instant)>,
    /// Said once: no signing key, removed from the cluster.
    warned_no_key: bool,
    warned_removed: bool,
    /// Parts received so far, per link and direction.
    parts: HashMap<(String, bool), Vec<u8>>,
    status_out: Option<StatusOut>,
    forward: Option<Forwarded>,
    quick: Option<QuickAsked>,
    popup: Option<PopupShown>,
    room: Option<RoomHandler>,
    /// The other servers' nodes and devices, and when they came. Of one
    /// whose link went down, only what kind of server it is ([`GONE`]).
    pub(super) remote: HashMap<String, (Instant, Arc<Value>)>,
    /// This server's status as last sent to anyone (less what says how the
    /// links are), and how many times it has changed.
    status_text: (String, u64),
    /// What each server was last sent: on which link (when it came up),
    /// when, and which change of the status.
    status_told: HashMap<String, (Instant, Instant, u64)>,
    /// Whom this server was paused towards at the last look.
    paused_links: Option<PausedLinks>,
    /// Times the share digest is still to be sent after a pause changed.
    greetings: u8,
    status_sent: Option<Instant>,
    /// Passed-on window requests waiting for their answer, by number.
    waiting: HashMap<u64, (String, AnswerTx)>,
    /// Passed-on window requests running here now.
    running: usize,
    /// When another server last had this one make new keys.
    rotated_for: Option<Instant>,
    next_request: u64,
    /// Nodes whose home is another server, by serial.
    homing: HashMap<String, Homing>,
    /// What this server last wrote as each node's `last`.
    seen: last_seen::Recorder,
    /// How the window layer follows a node's removal ([`super::removal`]).
    pub(super) follow: Option<Arc<dyn super::removal::NodeFollow>>,
    /// Nodes whose removal this server has followed, by serial, with the
    /// time of the deleting stamp.
    pub(super) followed: HashMap<String, u64>,
    /// Nodes this server just removed, so a status made a moment earlier
    /// doesn't put them back.
    pub(super) just_removed: HashMap<String, Instant>,
}

/// Of this server (`own_id`, `own_slot`) and the others not offline
/// (id, slot, name), the one that connects to the MQTT broker: the lowest
/// key slot, then id. Its name, or `None` when it's this one.
fn mqtt_pick(
    own_id: &str,
    own_slot: Option<u8>,
    others: &[(&str, Option<u8>, &str)],
) -> Option<String> {
    let rank = |slot: Option<u8>, id: &str| (slot.unwrap_or(u8::MAX), id.to_owned());
    let mine = rank(own_slot, own_id);
    others
        .iter()
        .filter(|(id, slot, _)| rank(*slot, id) < mine)
        .min_by_key(|(id, slot, _)| rank(*slot, id))
        .map(|(_, _, name)| (*name).to_owned())
}

/// A node serial fit to list: what the window accepts, never a server.
pub(super) fn known_serial(serial: &str) -> bool {
    (1..=32).contains(&serial.len())
        && serial.bytes().all(|b| b.is_ascii_alphanumeric())
        && !is_computer_id(serial)
}

/// A cluster message as parts, each small enough for one frame.
fn request(body: &Value) -> Vec<Message> {
    let text = body.to_string().into_bytes();
    let chunks: Vec<&[u8]> = if text.is_empty() {
        vec![&[]]
    } else {
        text.chunks(PART).collect()
    };
    let last = chunks.len() - 1;
    chunks
        .into_iter()
        .enumerate()
        .map(|(i, chunk)| Message::Cluster {
            version: VERSION,
            more: i < last,
            body: ShareBody(chunk.to_vec()),
        })
        .collect()
}

/// The serials of the nodes in a server's `status` that it holds now and that
/// are plugged into game consoles.
fn consoles_in(status: &Value) -> Vec<String> {
    let nodes = status["nodes"].as_array().map_or(&[][..], Vec::as_slice);
    nodes
        .iter()
        .filter(|n| n["plugged_in"] == true && n["console"].is_object())
        .filter_map(|n| n["serial"].as_str().map(str::to_owned))
        .collect()
}

impl Computers {
    /// Where this computer's signing key is, and how to reach the nodes it
    /// holds. Run before sharing starts.
    pub fn set_cluster_io(
        &self,
        signing_dir: Option<PathBuf>,
        node_out: NodeOut,
        status_out: StatusOut,
    ) {
        let mut cluster = lock(&self.cluster);
        cluster.signing_dir = signing_dir;
        cluster.node_out = Some(node_out);
        cluster.status_out = Some(status_out);
    }

    /// Where "room" messages from other servers go.
    pub fn set_room_handler(&self, handler: RoomHandler) {
        lock(&self.cluster).room = Some(handler);
    }

    /// Sends a "room" message to server `id`; whether it went.
    pub fn send_room(&self, id: &str, body: &Value) -> bool {
        let mut body = body.clone();
        body["t"] = json!("room");
        self.send_to(id, request(&body))
    }

    /// The server that chooses rooms for the whole cluster, if it isn't
    /// this one: of this server and the servers connected to it now, the
    /// one with the lowest id (clients never choose). `None` outside a
    /// cluster, or when this server chooses. Every server works it out the
    /// same way, so one chooses; while two servers can't reach each other,
    /// each chooses for its own nodes, as before clusters.
    #[must_use]
    pub fn room_chooser(&self) -> Option<String> {
        let (own, mut linked) = {
            let inner = self.inner();
            let linked: Vec<String> = inner
                .joined
                .iter()
                .filter(|(_, peer)| peer.state == LinkState::Connected)
                .map(|(id, _)| id.clone())
                .collect();
            (inner.id.clone(), linked)
        };
        let paused = self.paused_links();
        linked.retain(|id| *id < own && !paused.has(id));
        // In order of id: the first that may choose does.
        linked
            .into_iter()
            .find(|id| self.current_member(id).is_some_and(|m| !m.client))
    }

    /// The server that runs the automations for the cluster, if it isn't this
    /// one: as [`Self::room_chooser`], of those that know automations (0.9.0
    /// and later). A client is told which one of them all.
    #[must_use]
    pub fn automation_runner(&self) -> Option<String> {
        self.runner_for(crate::role::is_client())
    }

    fn runner_for(&self, client: bool) -> Option<String> {
        let (own, mut linked) = {
            let inner = self.inner();
            let linked: Vec<String> = inner
                .joined
                .iter()
                .filter(|(_, peer)| peer.state == LinkState::Connected)
                .map(|(id, _)| id.clone())
                .collect();
            (inner.id.clone(), linked)
        };
        let paused = self.paused_links();
        linked.retain(|id| (client || *id < own) && !paused.has(id));
        linked.sort();
        // One that hasn't said anything yet will do: two never run them.
        let knows = |id: &String| {
            let cluster = lock(&self.cluster);
            let said = cluster.remote.get(id);
            said.is_none_or(|(_, status)| status["automations"].is_object())
        };
        linked
            .into_iter()
            .filter(knows)
            .find(|id| self.current_member(id).is_some_and(|m| !m.client))
    }

    /// What a client's request to move a quick switch's devices goes to:
    /// the member asking, and the quick switch's id.
    pub fn set_quick(&self, quick: QuickAsked) {
        lock(&self.cluster).quick = Some(quick);
    }

    /// What a pop-up another server sends goes to.
    pub fn set_popup(&self, popup: PopupShown) {
        lock(&self.cluster).popup = Some(popup);
    }

    /// Has computer `id` show `popup` (`crate::web::popup`); one before
    /// 0.9.0 ignores it.
    pub fn tell_popup(&self, id: &str, popup: &Value) {
        self.send_to(id, request(&json!({"t": "popup", "popup": popup})));
    }

    /// Asks a server connected now to move quick switch `id`'s devices, as
    /// a client can't: its buttons were pressed on the device at `address`.
    /// Whether one was asked.
    pub fn ask_quick(&self, id: &str, address: &str) -> bool {
        let ask = json!({"t": "quick", "id": id, "device": address});
        let linked: Vec<String> = {
            let inner = self.inner();
            inner
                .joined
                .iter()
                .filter(|(_, peer)| peer.state == LinkState::Connected)
                .map(|(id, _)| id.clone())
                .collect()
        };
        linked
            .into_iter()
            .filter(|server| self.current_member(server).is_some_and(|m| !m.client))
            .any(|server| self.send_to(&server, request(&ask)))
    }

    /// Asks `server` the same.
    pub fn ask_quick_of(&self, server: &str, id: &str, address: &str) -> bool {
        let ask = json!({"t": "quick", "id": id, "device": address});
        self.send_to(server, request(&ask))
    }

    /// Where window requests passed on from other servers are run (the
    /// window, once it's up).
    pub fn set_forwarded(&self, forward: Forwarded) {
        lock(&self.cluster).forward = Some(forward);
    }

    /// The other servers' last status, of those that are there: the link to
    /// them is up, and they have said how they are since it came up. By
    /// server id. Not copied: a window or a status message may still hold
    /// one. A server removed since may be among them.
    fn fresh_status(&self) -> Vec<(String, Arc<Value>)> {
        let linked = self.linked();
        let mut out: Vec<(String, Arc<Value>)> = lock(&self.cluster)
            .remote
            .iter()
            .filter(|(id, (_, status))| status[GONE] != true && linked.contains(id))
            .map(|(id, (_, status))| (id.clone(), status.clone()))
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// The servers and clients the link is up to now, by id.
    fn linked(&self) -> Vec<String> {
        let inner = self.inner();
        inner
            .joined
            .iter()
            .filter(|(_, peer)| peer.state == LinkState::Connected)
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// The members of the cluster the link is up to now, by id: who a
    /// message can be sent to, whether or not it has sent its status yet.
    #[must_use]
    pub fn linked_members(&self) -> Vec<String> {
        let mut linked = self.linked();
        linked.retain(|id| self.current_member(id).is_some());
        linked.sort();
        linked
    }

    /// The link to `id` went down: what it said of its nodes and devices
    /// counts no longer, and the next link starts with a status to it.
    pub(super) fn status_gone(&self, id: &str) {
        let mut cluster = lock(&self.cluster);
        cluster.status_told.remove(id);
        if let Some((_, status)) = cluster.remote.get_mut(id) {
            let mut kept = json!({ GONE: true });
            for fact in [
                "version",
                "oldest",
                "automations",
                KEEPS_STATUS,
                CLIENTS_APART,
            ] {
                if !status[fact].is_null() {
                    kept[fact] = status[fact].clone();
                }
            }
            *status = Arc::new(kept);
        }
    }

    /// The link to a server came up: it is told how this one is at once.
    pub(super) fn status_wanted(&self) {
        lock(&self.cluster).status_sent = None;
    }

    /// The other servers' nodes and devices, fresh ones only: (server id,
    /// server name, `{"nodes", "devices"}`).
    #[must_use]
    pub fn remote_status(&self) -> Vec<(String, String, Arc<Value>)> {
        let given = self.server_names();
        self.fresh_status()
            .into_iter()
            .filter_map(|(id, status)| {
                let member = self.current_member(&id)?;
                let name = given.get(&id).cloned().unwrap_or(member.name);
                Some((id, name, status))
            })
            .collect()
    }

    /// Tests of other modules: this server is `own`, linked to member `id`,
    /// which says `status`.
    #[cfg(test)]
    pub(crate) fn linked_in_a_test(&self, own: &str, id: &str, status: Value) {
        let address = std::net::SocketAddr::from(([127, 0, 0, 1], 1));
        let mut peer = Self::new_peer(id.into(), address);
        peer.state = LinkState::Connected;
        let mut inner = self.inner();
        inner.id = own.into();
        inner.joined.insert(id.into(), peer);
        drop(inner);
        let said = (Instant::now(), Arc::new(status));
        lock(&self.cluster).remote.insert(id.into(), said);
    }

    /// The status of server `id`, while it's linked.
    #[must_use]
    pub fn status_of(&self, id: &str) -> Option<Arc<Value>> {
        let all = self.fresh_status().into_iter();
        all.filter(|(from, _)| from == id).map(|(_, s)| s).next()
    }

    /// Whether the cluster has another server than this one, linked or not;
    /// clients aren't servers.
    #[must_use]
    pub fn has_other_servers(&self) -> bool {
        let own = self.own_id();
        let members = self.members();
        members
            .values()
            .any(|m| !m.removed && !m.client && m.id != own)
    }

    /// Whether server `id` (this one or another) takes nodes over Wi-Fi: not
    /// paused, and with Wi-Fi nodes on.
    #[must_use]
    pub fn takes_wifi_nodes(&self, id: &str) -> bool {
        !self.pauses().on(id)
            && self.current_member(id).is_some_and(|m| !m.client)
            && self.sharing.effective_for(id, "network/wifi_nodes") == Some(json!(true))
    }

    /// The first other server with an entry in `list` of its status that has
    /// `value` for `key` and is `live`.
    fn holder(&self, list: &str, key: &str, value: &str, live: &str) -> Option<String> {
        self.fresh_status()
            .into_iter()
            .find(|(id, status)| {
                let has = status[list]
                    .as_array()
                    .is_some_and(|all| all.iter().any(|e| e[key] == value && e[live] == true));
                has && self.current_member(id).is_some()
            })
            .map(|(id, _)| id)
    }

    /// The other server holding node `serial` now, if one does.
    #[must_use]
    pub fn holder_of_node(&self, serial: &str) -> Option<String> {
        self.holder("nodes", "serial", serial, "plugged_in")
    }

    /// The other server holding node `serial` now, if one does and the node
    /// is plugged into a game console.
    #[must_use]
    pub fn holder_of_console(&self, serial: &str) -> Option<String> {
        self.remote_consoles()
            .into_iter()
            .find_map(|(console, holder)| (console == serial).then_some(holder))
    }

    /// The other servers' nodes that are plugged into game consoles, by
    /// serial, each with the server holding it.
    #[must_use]
    pub fn remote_consoles(&self) -> Vec<(String, String)> {
        let mut found = Vec::new();
        for (id, status) in self.fresh_status() {
            let consoles = consoles_in(&status);
            if !consoles.is_empty() && self.current_member(&id).is_some() {
                found.extend(consoles.into_iter().map(|serial| (serial, id.clone())));
            }
        }
        found
    }

    /// The other server holding the node device `address` is connected
    /// through, if one does.
    #[must_use]
    pub fn holder_of_device(&self, address: &str) -> Option<String> {
        self.holder("devices", "address", address, "connected")
    }

    /// Passes a window request on to server `id` and waits for its answer.
    ///
    /// # Errors
    /// Why it couldn't be asked or didn't answer, for the window.
    pub fn forward_request(
        &self,
        id: &str,
        method: &str,
        path: &str,
        body: &[u8],
    ) -> Result<(u16, Vec<u8>), String> {
        let (tx, rx) = mpsc::channel();
        let number = {
            let mut cluster = lock(&self.cluster);
            cluster.next_request += 1;
            let number = cluster.next_request;
            cluster.waiting.insert(number, (id.to_owned(), tx));
            number
        };
        let name = self.name_of(id).unwrap_or_else(|| id.to_owned());
        let sent = self.send_to(
            id,
            request(&json!({
                "t": "http", "n": number, "method": method, "path": path,
                "body": String::from_utf8_lossy(body),
            })),
        );
        let answer = if sent {
            rx.recv_timeout(FORWARD_WAIT)
                .map_err(|_| format!("{name} didn't answer in time"))
        } else {
            Err(format!("{name} isn't connected"))
        };
        lock(&self.cluster).waiting.remove(&number);
        answer
    }

    /// Sends this server's nodes and devices to every connected member,
    /// every [`STATUS_EVERY`].
    ///
    /// `now`: as it is this moment, not as up to a second ago.
    fn send_status(&self, now: bool) {
        let status_out = {
            let mut cluster = lock(&self.cluster);
            let now = Instant::now();
            if cluster
                .status_sent
                .is_some_and(|at| now.duration_since(at) < STATUS_EVERY)
            {
                return;
            }
            cluster.status_sent = Some(now);
            cluster.status_out.clone()
        };
        let Some(status_out) = status_out else { return };
        let all = self.members();
        if all.values().filter(|m| !m.removed).count() < 2 {
            return; // no cluster
        }
        let mut status = status_out(now);
        self.remember_nodes(&status);
        // Each with when its link came up.
        let ids: Vec<(String, Instant)> = {
            let inner = self.inner();
            inner
                .joined
                .iter()
                .filter(|(_, p)| p.state == LinkState::Connected)
                .map(|(id, p)| (id.clone(), p.since))
                .collect()
        };
        if ids.is_empty() {
            return;
        }
        status["t"] = json!("status");
        status["version"] = json!(pause::VERSION);
        status["oldest"] = json!(pause::OLDEST);
        status[KEEPS_STATUS] = json!(true);
        status[CLIENTS_APART] = json!(true);
        status["paused"] = self.pauses().say();
        status["links"] = {
            let inner = self.inner();
            let up = |peer: &super::Peer| json!(peer.state == LinkState::Connected);
            inner
                .joined
                .iter()
                .map(|(id, peer)| (id.clone(), up(peer)))
                .collect::<serde_json::Map<_, _>>()
                .into()
        };
        let due = self.status_due(&status.to_string(), &ids, Instant::now());
        if due.is_empty() {
            return;
        }
        status[CLOCK] = json!(clock_ms()); // not a change worth sending
        let parts = request(&status);
        for id in due {
            if !self.send_to(&id, parts.clone()) {
                lock(&self.cluster).status_told.remove(&id);
            }
        }
    }

    /// Which of `linked` (each with when its link came up) get this
    /// server's status, `text`, now: one that keeps it ([`KEEPS_STATUS`])
    /// only when it changed, on a new link, or after [`STATUS_AGAIN`]; any
    /// other, every time. Notes them as told.
    fn status_due(&self, text: &str, linked: &[(String, Instant)], now: Instant) -> Vec<String> {
        let mut cluster = lock(&self.cluster);
        if cluster.status_text.0 != text {
            cluster.status_text = (text.to_owned(), cluster.status_text.1.wrapping_add(1));
        }
        let change = cluster.status_text.1;
        let mut due = Vec::new();
        for (id, since) in linked {
            let keeps = cluster
                .remote
                .get(id)
                .is_some_and(|(_, said)| said[KEEPS_STATUS] == true && said[GONE] != true);
            let told = cluster.status_told.get(id).is_some_and(|told| {
                told.0 == *since
                    && told.2 == change
                    && now.saturating_duration_since(told.1) < STATUS_AGAIN
            });
            if !(keeps && told) {
                cluster
                    .status_told
                    .insert(id.clone(), (*since, now, change));
                due.push(id.clone());
            }
        }
        due
    }

    /// Records the nodes in `status` (this server's) that the cluster
    /// doesn't know yet, and where and when each was last connected here
    /// ([`last_seen`]).
    ///
    /// Called with no lock held: the recorder's turn is taken and given
    /// back before the shared table is touched.
    pub(super) fn remember_nodes(&self, status: &Value) {
        if self.sharing.adopting() {
            return;
        }
        let removed = self.recently_removed();
        let here: BTreeMap<String, Via> = status["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|n| n["plugged_in"] != false)
            .filter_map(|n| Some((n["serial"].as_str()?, n)))
            .filter(|(serial, _)| known_serial(serial) && !removed.contains(*serial))
            .map(|(serial, n)| (serial.to_owned(), Via::of_node(n)))
            // A removed node still in reach over Wi-Fi may link once more
            // before every server knows: only a cable brings it back.
            .filter(|(serial, via)| {
                via.link != "wifi" || !self.sharing.is_deleted(&format!("{KNOWN_NODES}{serial}"))
            })
            .collect();
        let writes = lock(&self.cluster).seen.tick(Instant::now(), &here);
        let own = self.own_id();
        let now = crate::share::now_ms();
        for write in writes {
            let key = format!("{KNOWN_NODES}{}", write.serial);
            let held = self.sharing.get(&key);
            let last = Last {
                at: now,
                server: own.clone(),
                via: write.via,
            };
            // A node that stopped only updates the item it has, and only
            // while it's this server's: it never brings back a forgotten
            // node, and never writes over the server it moved to.
            if !write.connected
                && !held
                    .as_ref()
                    .is_some_and(|item| Last::of_item(item).is_none_or(|l| l.server == own))
            {
                continue;
            }
            self.publish(&key, Some(last_seen::with_last(held.as_ref(), &last)));
        }
        for (serial, via) in here {
            let key = format!("{KNOWN_NODES}{serial}");
            if self.sharing.get(&key).is_none() {
                let last = Last {
                    at: now,
                    server: own.clone(),
                    via,
                };
                self.publish(&key, Some(last_seen::with_last(None, &last)));
            }
        }
    }

    /// Where and when node `serial` was last connected, from the cluster's
    /// table, with the name of the server (`None`: it's gone from the
    /// cluster) and whether that was this one.
    #[must_use]
    pub fn last_seen(&self, serial: &str) -> Option<(Last, Option<String>, bool)> {
        let last = Last::of_item(&self.sharing.get(&format!("{KNOWN_NODES}{serial}"))?)?;
        let this = last.server == self.own_id();
        let name = self
            .current_member(&last.server)
            .map(|m| self.given_name(&m.id).unwrap_or(m.name));
        Some((last, name, this))
    }

    /// In a cluster, the name of the server that connects to the MQTT
    /// broker instead of this one (Home Assistant is one setup for the
    /// cluster; owner, 2026-12-17): of this server and the others not
    /// offline, the one with the lowest key slot. `None`: this one connects.
    ///
    /// A server that goes offline (its link down past the grace period) is
    /// passed over, so the next takes over; when it's back, it takes over
    /// again and the other stands by. A client never connects in a cluster
    /// with a server, also while none is online: it has neither the broker's
    /// password nor the key that names the devices there.
    #[must_use]
    pub fn mqtt_elsewhere(&self) -> Option<String> {
        let now = Instant::now();
        let grace = self.grace();
        let all = self.members();
        let given = self.server_names();
        let paused = self.paused_links();
        let inner = self.inner();
        let own_id = inner.id.clone();
        if all.get(&own_id).is_none_or(|m| m.removed) {
            return None;
        }
        let shown = |m: &Member| given.get(&m.id).cloned().unwrap_or_else(|| m.name.clone());
        let online: Vec<&Member> = all
            .values()
            .filter(|m| !m.removed && m.id != own_id)
            .filter(|m| {
                inner
                    .joined
                    .get(&m.id)
                    .is_some_and(|p| p.state != LinkState::Refused && !p.away(now, grace))
            })
            .collect();
        // A paused server leaves it to the others, and they to each other.
        if paused.all {
            let others = online.iter().filter(|m| !paused.pauses.on(&m.id));
            let first = others.min_by_key(|m| (m.slot.unwrap_or(u8::MAX), m.id.clone()));
            return first.map(|m| m.name.clone());
        }
        let online: Vec<&Member> = online.into_iter().filter(|m| !paused.has(&m.id)).collect();
        let own_client = all.get(&own_id).is_some_and(|m| m.client);
        if own_client {
            let servers = all.values().filter(|m| !m.removed && !m.client);
            let first = servers.min_by_key(|m| {
                let there = online.iter().any(|o| o.id == m.id);
                (!there, m.slot.unwrap_or(u8::MAX), m.id.clone())
            });
            if let Some(first) = first {
                return Some(shown(first));
            }
        }
        let named: Vec<(&Member, String)> = online
            .iter()
            .filter(|m| own_client || !m.client)
            .map(|m| (*m, shown(m)))
            .collect();
        let others: Vec<(&str, Option<u8>, &str)> = named
            .iter()
            .map(|(m, name)| (m.id.as_str(), m.slot, name.as_str()))
            .collect();
        mqtt_pick(&own_id, all.get(&own_id).and_then(|m| m.slot), &others)
    }

    /// Takes a node out of the cluster's list of nodes (it's gone for good).
    pub fn forget_known_node(&self, serial: &str) {
        let key = format!("{KNOWN_NODES}{serial}");
        if self.sharing.get(&key).is_some() {
            self.publish(&key, None);
        }
    }

    /// Every node the cluster has seen, by serial.
    #[must_use]
    pub fn known_nodes(&self) -> Vec<String> {
        self.sharing
            .under(KNOWN_NODES)
            .into_iter()
            .map(|(serial, _)| serial)
            .filter(|s| known_serial(s))
            .collect()
    }

    /// Whether computer `id` is a client of the cluster.
    #[must_use]
    pub fn is_client(&self, id: &str) -> bool {
        self.current_member(id).is_some_and(|m| m.client)
    }

    /// The local sign-in accounts (`crate::web::accounts`), by user.
    #[must_use]
    pub fn accounts(&self) -> Vec<(String, Value)> {
        self.sharing.under(crate::web::accounts::PREFIX)
    }

    /// Whether accounts can be kept: the shared table is running.
    #[must_use]
    pub fn accounts_ready(&self) -> bool {
        self.sharing.started()
    }

    /// Adds, replaces or (with `None`) removes a local sign-in account,
    /// for every server of the cluster.
    pub fn set_account(&self, user: &str, item: Option<Value>) {
        self.publish(&format!("{}{user}", crate::web::accounts::PREFIX), item);
    }

    fn signing_public(&self) -> Option<[u8; 65]> {
        let dir = lock(&self.cluster).signing_dir.clone()?;
        signing::public_key(&dir)
    }

    /// The members, as the shared table says.
    #[must_use]
    pub fn members(&self) -> BTreeMap<String, Member> {
        members(&self.sharing.under(MEMBERS))
    }

    /// The cluster's other servers (not its clients), connected or not.
    #[must_use]
    pub fn other_servers(&self) -> Vec<String> {
        let own = self.own_id();
        let members = self.members().into_values();
        members
            .filter(|m| !m.removed && !m.client && m.id != own)
            .map(|m| m.id)
            .collect()
    }

    /// Member `id`, as the shared table says, unless it isn't one or was
    /// removed.
    pub(super) fn current_member(&self, id: &str) -> Option<Member> {
        if !is_computer_id(id) {
            return None;
        }
        let value = self.sharing.get(&format!("{MEMBERS}{id}"))?;
        Some(Member::from_value(id, &value)).filter(|m| !m.removed)
    }

    /// The slot table, as the shared table says.
    #[must_use]
    pub fn slot_uses(&self) -> [SlotUse; SLOT_COUNT] {
        slot_uses(&self.sharing.under(SLOTS))
    }

    pub(super) fn publish(&self, key: &str, value: Option<Value>) {
        let parts = self.sharing.set(key, value);
        self.share_out(&parts, None);
    }

    /// Waits up to 10 s for this computer's link to `id` to be up.
    fn wait_connected(&self, id: &str) -> bool {
        let deadline = Instant::now() + CODE_WAIT;
        loop {
            let up = self
                .inner()
                .joined
                .get(id)
                .is_some_and(|peer| peer.state == LinkState::Connected);
            if up {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    fn send_to(&self, id: &str, parts: Vec<Message>) -> bool {
        let inner = self.inner();
        match inner.joined.get(id) {
            Some(peer) if peer.state == LinkState::Connected => parts
                .into_iter()
                .all(|part| peer.tx.send(Out::Share(part)).is_ok()),
            _ => false,
        }
    }

    /// Once a second, after sharing's own tick: takes in removals, keeps
    /// this computer's member item and slot claim, and moves or rotates
    /// when its slot is taken or disabled.
    pub(crate) fn cluster_tick(self: &Arc<Self>) {
        if !self.sharing.started() {
            return;
        }
        self.send_status(false);
        self.follow_pauses();
        self.follow_players();
        if self.sharing.adopting() {
            let alone = {
                let inner = self.inner();
                inner.joined.is_empty() && inner.used_by.is_empty()
            };
            if !alone {
                return;
            }
            self.sharing.stop_adopting();
        }
        let (own_id, own_name, keys) = {
            let inner = self.inner();
            (inner.id.clone(), inner.name.clone(), inner.keys.clone())
        };
        let Some(keys) = keys else { return };
        let all = self.members();
        if crate::role::is_client() {
            self.keep_to_a_clients_secrets(&keys, &all);
        }
        self.keep_shared_slot(&keys, &all);
        self.keep_own_name();
        self.follow_node_removals(&keys);
        // Removals made elsewhere.
        for member in all.values().filter(|m| m.removed && m.id != own_id) {
            let known = {
                let inner = self.inner();
                inner.joined.contains_key(&member.id) || inner.used_by.contains_key(&member.id)
            };
            if known {
                info!(
                    "cluster: {} ({}) was removed on another server",
                    member.name, member.id
                );
                self.remove(&member.id);
            }
        }
        self.mend_links();
        let own = all.get(&own_id);
        if own.is_some_and(|m| m.removed) {
            let mut cluster = lock(&self.cluster);
            if !cluster.warned_removed {
                cluster.warned_removed = true;
                warn!("cluster: another server removed this PC from the cluster");
            }
            return;
        }
        let Some(public) = self.signing_public() else {
            let mut cluster = lock(&self.cluster);
            if !cluster.warned_no_key {
                cluster.warned_no_key = true;
                warn!("cluster: no firmware signing key on this PC, so it has no key slot");
            }
            return;
        };
        let mut me = own.cloned().unwrap_or_else(|| Member {
            id: own_id.clone(),
            name: own_name.clone(),
            slot: None,
            // A server that held nodes before clusters keeps their slot.
            since: if keys.node_serials().is_empty() {
                crate::share::now_ms()
            } else {
                0
            },
            join: new_join_id(),
            removed: false,
            client: crate::role::is_client(),
        });
        me.name.clone_from(&own_name);
        me.client = crate::role::is_client();
        let uses = self.slot_uses();
        let mut slot = keys.own_slot();
        match &uses[usize::from(slot)] {
            SlotUse::InUse { signing } if *signing == public => {}
            SlotUse::Disabled {
                signing_fingerprint,
            } if *signing_fingerprint == fingerprint(&public) => {
                warn!("cluster: this PC's key slot {slot} was disabled on another server; making new keys");
                if let Err(e) = self.rotate_own() {
                    warn!("cluster: can't make new keys: {e}");
                }
                return;
            }
            SlotUse::InUse { .. } => {
                let holder = all
                    .values()
                    .find(|m| m.id != own_id && !m.removed && m.slot == Some(slot));
                if holder.is_some_and(|h| h.earlier_than(&me)) {
                    let Some(free) = free_slot(&uses, Some(slot)) else {
                        warn!("cluster: all 7 key slots for servers are in use; this PC has none of its own");
                        return;
                    };
                    info!(
                        "cluster: key slot {slot} is another server's; this PC takes slot {free}"
                    );
                    // The nodes have this PC's key in the slot it leaves.
                    let moved = keys
                        .keep_old_keys(slot, false)
                        .map_err(|e| e.to_string())
                        .and_then(|()| keys.set_own_slot(free).map_err(|e| e.to_string()));
                    if let Err(e) = moved {
                        warn!("cluster: can't keep this PC's slot: {e}");
                        return;
                    }
                    slot = free;
                }
                self.publish(
                    &format!("{SLOTS}{slot}"),
                    SlotUse::InUse { signing: public }.to_value(),
                );
            }
            SlotUse::Empty | SlotUse::Disabled { .. } => {
                if !keys.has_own_slot() {
                    let _ = keys.set_own_slot(slot);
                }
                info!("cluster: this PC uses key slot {slot}");
                self.publish(
                    &format!("{SLOTS}{slot}"),
                    SlotUse::InUse { signing: public }.to_value(),
                );
            }
        }
        me.slot = Some(slot);
        self.publish(&format!("{MEMBERS}{own_id}"), Some(me.to_value()));
    }

    /// The shared slot, as the table has it.
    fn shared_slot(&self) -> Option<SharedSlot> {
        SharedSlot::from_value(&self.sharing.get(shared_slot::ITEM)?)
    }

    fn publish_shared_slot(&self, slot: &SharedSlot) {
        self.publish(shared_slot::ITEM, Some(slot.to_value()));
        self.publish(
            &format!("{SLOTS}{SHARED_SLOT}"),
            SlotUse::InUse {
                signing: slot.signing,
            }
            .to_value(),
        );
    }

    /// On a client: lets go of the secrets only servers need
    /// ([`sharing::Sharing::drop_unreadable`](super::sharing::Sharing::drop_unreadable)).
    /// The shared slot's is among them, and a node this PC last held may have
    /// no other key of it yet, so that node's own is kept until it has one.
    fn keep_to_a_clients_secrets(&self, keys: &KeyStore, all: &BTreeMap<String, Member>) {
        if servers_of(all).is_empty() {
            return; // alone: nobody else keeps them
        }
        if let Some(shared) = self.shared_slot() {
            let own_id = self.own_id();
            for (serial, item) in self.sharing.under(KNOWN_NODES) {
                if !known_serial(&serial) || Last::of_item(&item).is_none_or(|l| l.server != own_id)
                {
                    continue;
                }
                for secret in &shared.secrets {
                    let key = shared_slot::node_key(secret, &serial);
                    if let Err(e) = keys.keep_old_key(&serial, SHARED_SLOT, &key) {
                        warn!("node {serial}: can't keep its shared key: {e}; tried again");
                        return;
                    }
                }
            }
        }
        self.sharing.drop_unreadable();
    }

    /// Whether every other server gives clients no secret they don't need, as
    /// far as they have said.
    fn clients_apart(&self, servers: &BTreeSet<String>) -> bool {
        let own = self.own_id();
        let cluster = lock(&self.cluster);
        servers.iter().filter(|id| **id != own).all(|id| {
            let said = cluster.remote.get(id);
            said.is_some_and(|(_, status)| status[CLIENTS_APART] == true)
        })
    }

    /// Hands the shared slot's keys to `keys`, for links and beacons, and
    /// keeps the slot right for `all` the members. One server does the
    /// latter: of this one and those linked to it, the one with the lowest
    /// id. Should two do it at once, the later change wins everywhere.
    fn keep_shared_slot(&self, keys: &KeyStore, all: &BTreeMap<String, Member>) {
        let slot = self.shared_slot();
        // Not those on a PC's own adapter: they have no Wi-Fi.
        let nodes = self.sharing.under(KNOWN_NODES).into_iter();
        let nodes = nodes
            .filter(|(serial, item)| {
                known_serial(serial) && Last::of_item(item).is_none_or(|l| l.via.link != "adapter")
            })
            .map(|(serial, _)| serial)
            .collect();
        let secrets = slot.as_ref().map(|s| s.secrets.clone());
        keys.set_shared(secrets.unwrap_or_default(), nodes);

        let members = servers_of(all);
        // A client that has known the secret (0.9.4 gave it to them, and a
        // PC that joins is a server until it says it isn't) counts as gone:
        // the next one is the servers' alone. Not while a server of 0.9.4 or
        // earlier would hand that to the clients too.
        let apart = self.clients_apart(&members);
        let gone = all.values().filter(|m| m.removed || (m.client && apart));
        let gone: BTreeSet<String> = gone.map(|m| m.id.clone()).collect();
        let own_id = self.own_id();
        let paused = self.paused_links();
        if !members.contains(&own_id) || crate::role::is_client() || paused.all {
            return;
        }
        let another_first = {
            let inner = self.inner();
            inner.joined.iter().any(|(id, peer)| {
                *id < own_id
                    && peer.state == LinkState::Connected
                    && !paused.has(id)
                    && all.get(id).is_some_and(|m| !m.removed && !m.client)
            })
        };
        if another_first {
            return;
        }
        let use_now = &self.slot_uses()[usize::from(SHARED_SLOT)];
        let made = match &slot {
            None => {
                // A cluster from before this can have a server in it.
                if all
                    .values()
                    .any(|m| !m.removed && m.slot == Some(SHARED_SLOT))
                {
                    return;
                }
                info!("cluster: making the key every server shares for the nodes");
                SharedSlot::new(None, members).map(Some)
            }
            Some(slot) => slot.follow(&members, &gone).map(|next| {
                let signing = slot.signing;
                next.or_else(|| (*use_now != SlotUse::InUse { signing }).then(|| slot.clone()))
            }),
        };
        match made {
            Ok(Some(next)) => {
                if slot.is_some_and(|s| s.signing != next.signing) {
                    info!("cluster: a server has gone; new shared key for the nodes");
                }
                self.publish_shared_slot(&next);
            }
            Ok(None) => {}
            Err(e) => warn!("cluster: can't make a shared key for the nodes: {e}"),
        }
    }

    fn pauses(&self) -> Pauses {
        Pauses::of_items(&self.sharing.under(pause::PREFIX))
    }

    /// Which servers this one is paused towards now.
    pub(super) fn paused_links(&self) -> PausedLinks {
        let pauses = self.pauses();
        let unfit = lock(&self.cluster)
            .remote
            .iter()
            .filter(|(_, (_, status))| !status_fits(status))
            .map(|(id, _)| id.clone())
            .collect();
        PausedLinks {
            all: pauses.on(&self.own_id()),
            pauses,
            unfit,
        }
    }

    /// Whether this server and `id` are paused towards each other: one of
    /// them is paused, or their versions don't fit.
    #[must_use]
    pub fn link_paused(&self, id: &str) -> bool {
        self.paused_links().has(id)
    }

    /// Whether this server is paused.
    #[must_use]
    pub fn paused(&self) -> bool {
        self.pauses().on(&self.own_id())
    }

    /// Pauses server `id` (this one, or another member), or resumes it, for
    /// every server.
    ///
    /// # Errors
    /// If it isn't in the cluster.
    pub fn set_paused(&self, id: &str, on: bool) -> Result<(), String> {
        let Some(member) = self.current_member(id) else {
            return Err("That server isn't in the cluster".to_owned());
        };
        let pauses = self.pauses();
        if pauses.on(id) != on {
            let change = pauses.change(id, on, crate::share::now_ms());
            let name = member.name;
            info!("cluster: {name} {}", if on { "paused" } else { "resumed" });
            // Told by the table to those not paused, and by the status, now,
            // to all.
            self.publish(&format!("{}{id}", pause::PREFIX), Some(change.to_value()));
        }
        lock(&self.cluster).status_sent = None;
        self.send_status(false);
        self.follow_pauses();
        Ok(())
    }

    /// Takes in what the others' statuses say of pauses, and once something
    /// changed, places devices again and shares what was missed.
    fn follow_pauses(&self) {
        let said: Vec<Value> = self
            .fresh_status()
            .into_iter()
            .map(|(_, status)| status["paused"].clone())
            .collect();
        for said in said {
            for (id, pause) in self.pauses().news(&said) {
                self.publish(&format!("{}{id}", pause::PREFIX), Some(pause.to_value()));
            }
        }
        let now = self.paused_links();
        let (before, greet) = {
            let mut cluster = lock(&self.cluster);
            let before = cluster.paused_links.replace(now.clone());
            let same = before.as_ref().unwrap_or(&PausedLinks::default()) == &now;
            if !same {
                cluster.greetings = GREETINGS;
            }
            let greet = cluster.greetings > 0;
            cluster.greetings = cluster.greetings.saturating_sub(1);
            (before, greet.then_some(same))
        };
        let Some(same) = greet else {
            return;
        };
        // More than once: the other side may not have heard yet that the
        // pause is over, and then takes nothing. Not to those still paused.
        self.greet_all();
        if same {
            return;
        }
        for id in &now.unfit {
            if before.as_ref().is_none_or(|b| !b.unfit.contains(id)) {
                let name = self.name_of(id).unwrap_or_else(|| id.clone());
                warn!("cluster: {name} runs a version that doesn't fit this one ({}); paused until the older is updated", pause::VERSION);
            }
        }
        self.bump();
    }

    /// Whether another server takes the nodes on Wi-Fi while this one is
    /// paused: linked, not paused itself, with Wi-Fi nodes on.
    fn another_takes_nodes(&self) -> bool {
        let pauses = self.pauses();
        let linked: Vec<String> = {
            let inner = self.inner();
            let up = inner.joined.iter();
            up.filter(|(_, peer)| peer.state == LinkState::Connected)
                .map(|(id, _)| id.clone())
                .collect()
        };
        linked.iter().any(|id| {
            !pauses.on(id)
                && self.current_member(id).is_some()
                && self.sharing.effective_for(id, "network/wifi_nodes") == Some(json!(true))
        })
    }

    /// See [`Computers::forget_link`].
    pub(super) fn forget_parts(&self, id: &str, dialled: bool) {
        lock(&self.cluster).parts.remove(&(id.to_owned(), dialled));
    }

    /// Asks the nodes held here for their slots when the slot table or this
    /// server's slot changed since they last reported them, or now and then
    /// while one lacks something ([`Computers::node_slots`] does the rest).
    pub(crate) fn ask_nodes_for_slots(&self) {
        let own_id = self.own_id();
        let all = self.members();
        if self.sharing.adopting() || all.get(&own_id).is_none_or(|m| m.removed) {
            return;
        }
        let Some(keys) = self.inner().keys.clone() else {
            return;
        };
        let wanted = SlotsFor {
            uses: self.slot_uses(),
            members: all
                .into_values()
                .filter(|m| !m.removed)
                .map(|m| (m.id, m.slot))
                .collect(),
            own_slot: keys.own_slot(),
        };
        let now = Instant::now();
        let (nodes, node_out) = {
            let mut cluster = lock(&self.cluster);
            let last = cluster.slots_asked.as_ref();
            let changed = last.is_none_or(|(before, _)| *before != wanted);
            if !changed && last.is_some_and(|(_, at)| now.duration_since(*at) < ASK_AGAIN) {
                return;
            }
            cluster.slots_asked = Some((wanted, now));
            let nodes: Vec<String> = cluster
                .slot_nodes
                .iter()
                .filter(|(_, lacks)| changed || **lacks)
                .map(|(node, _)| node.clone())
                .collect();
            (nodes, cluster.node_out.clone())
        };
        let Some(node_out) = node_out else { return };
        for node in nodes {
            // Nothing is sent to one that isn't held here now.
            node_out(&node, Message::SlotsGet);
        }
    }

    /// Makes new keys for this computer: a new signing key, new link keys
    /// for its nodes (as the nodes are filled; the ones from before are kept
    /// until then), and a free slot if there is one (else its own, refilled).
    /// The old slot is disabled.
    ///
    /// # Errors
    /// Why not (no key folder, no slot, a file error).
    pub fn rotate_own(&self) -> Result<u8, String> {
        let dir = lock(&self.cluster)
            .signing_dir
            .clone()
            .ok_or("no folder for the signing key")?;
        let keys = self.inner().keys.clone().ok_or("no key folder")?;
        let own_id = self.inner().id.clone();
        let old = keys.own_slot();
        let old_public = signing::public_key(&dir);
        let uses = self.slot_uses();
        let slot = free_slot(&uses, Some(old)).unwrap_or(old);
        keys.keep_old_keys(old, true).map_err(|e| e.to_string())?;
        let public = signing::replace(&dir).map_err(|e| e.to_string())?;
        keys.set_own_slot(slot).map_err(|e| e.to_string())?;
        if slot != old {
            if let Some(old_public) = old_public {
                self.publish(
                    &format!("{SLOTS}{old}"),
                    SlotUse::Disabled {
                        signing_fingerprint: fingerprint(&old_public),
                    }
                    .to_value(),
                );
            }
        }
        self.publish(
            &format!("{SLOTS}{slot}"),
            SlotUse::InUse { signing: public }.to_value(),
        );
        if let Some(mut me) = self.members().remove(&own_id) {
            me.slot = Some(slot);
            self.publish(&format!("{MEMBERS}{own_id}"), Some(me.to_value()));
        }
        info!("cluster: new keys made; this PC uses key slot {slot} now");
        Ok(slot)
    }

    /// Asks member `id` to make new keys for itself (the window's "New
    /// keys"); this computer's own id rotates here.
    ///
    /// # Errors
    /// Why not.
    pub fn rotate(&self, id: &str) -> Result<(), String> {
        if id == self.inner().id {
            return self.rotate_own().map(|_| ());
        }
        if self.send_to(id, request(&json!({"t": "rotate"}))) {
            Ok(())
        } else {
            Err("That server isn't connected".into())
        }
    }

    /// Removes member `id` from the cluster (the window's "Remove", and
    /// "Lost or compromised"): marked removed for every member, its slot
    /// disabled if no other member uses it, and its links and keys dropped
    /// here.
    pub fn remove_member(&self, id: &str, compromised: bool) -> Option<super::Removed> {
        if let Some(mut member) = self.members().remove(id) {
            member.removed = true;
            self.publish(&format!("{MEMBERS}{id}"), Some(member.to_value()));
            let shared = self
                .members()
                .values()
                .any(|m| m.id != id && !m.removed && m.slot == member.slot);
            if let (Some(slot), false) = (member.slot, shared) {
                if let SlotUse::InUse { signing } = &self.slot_uses()[usize::from(slot)] {
                    self.publish(
                        &format!("{SLOTS}{slot}"),
                        SlotUse::Disabled {
                            signing_fingerprint: fingerprint(signing),
                        }
                        .to_value(),
                    );
                    info!(
                        "cluster: key slot {slot} disabled for every node{}",
                        if compromised {
                            " (lost or compromised)"
                        } else {
                            ""
                        }
                    );
                }
            }
        }
        let removed = self.remove(id);
        if compromised {
            // It may have collected other slots' link keys (holders see
            // them in passing): every remaining member makes new keys.
            let own_id = self.inner().id.clone();
            for member in self.members().into_values() {
                if member.removed || member.id == own_id {
                    continue;
                }
                if !self.send_to(&member.id, request(&json!({"t": "rotate"}))) {
                    warn!(
                        "cluster: {} isn't connected; make new keys there when it's back",
                        member.name
                    );
                }
            }
            if let Err(e) = self.rotate_own() {
                warn!("cluster: can't make new keys: {e}");
            }
            // The shared one too, now, and without the one from before: it
            // knows that. (After a plain removal the next tick does it.)
            match SharedSlot::new(None, servers_of(&self.members())) {
                Ok(slot) if self.shared_slot().is_some() => self.publish_shared_slot(&slot),
                Ok(_) => {}
                Err(e) => warn!("cluster: can't make a new shared key: {e}"),
            }
        }
        removed
    }

    /// Joins the cluster of the server at `address`, with the code it shows
    /// (the window's "Join a cluster"): links to it and takes the cluster's
    /// settings and shared data. Refused while this server is in a cluster.
    ///
    /// # Errors
    /// Why not, for the window.
    pub fn join(
        self: &Arc<Self>,
        address: SocketAddr,
        code: &JoinCode,
    ) -> Result<(String, String), String> {
        {
            let inner = self.inner();
            if !inner.joined.is_empty() || !inner.used_by.is_empty() {
                return Err("This PC is in a cluster already. Leave it first".into());
            }
        }
        let joined = self.add_member(address, code, false)?;
        self.sharing.join_cluster();
        lock(&self.cluster).warned_removed = false;
        Ok(joined)
    }

    /// Leaves the cluster (the window's "Leave the cluster"): marked
    /// removed and its slot disabled for the others, its links and keys to
    /// them dropped; it then goes on alone, and makes new keys.
    pub fn leave(&self) {
        let own_id = self.inner().id.clone();
        if let Some(mut me) = self.members().remove(&own_id) {
            me.removed = true;
            self.publish(&format!("{MEMBERS}{own_id}"), Some(me.to_value()));
            if let Some(slot) = me.slot {
                if let SlotUse::InUse { signing } = &self.slot_uses()[usize::from(slot)] {
                    self.publish(
                        &format!("{SLOTS}{slot}"),
                        SlotUse::Disabled {
                            signing_fingerprint: fingerprint(signing),
                        }
                        .to_value(),
                    );
                }
            }
            // Let the changes go out before the links close.
            thread::sleep(Duration::from_millis(1500));
        }
        let ids: Vec<String> = {
            let inner = self.inner();
            inner
                .joined
                .keys()
                .chain(inner.used_by.keys())
                .cloned()
                .collect()
        };
        for id in ids {
            self.remove(&id);
        }
        // Alone now: forget the others; this PC's item and slot are made
        // afresh by the next tick (new keys, as its slot was disabled).
        for (id, _) in self.sharing.under(MEMBERS) {
            let _ = self.sharing.set(&format!("{MEMBERS}{id}"), None);
        }
        for (n, _) in self.sharing.under(SLOTS) {
            let _ = self.sharing.set(&format!("{SLOTS}{n}"), None);
        }
        let _ = self.sharing.set(shared_slot::ITEM, None);
        lock(&self.cluster).warned_removed = false;
        if let Err(e) = self.rotate_own() {
            warn!("cluster: can't make new keys after leaving: {e}");
        }
        info!("cluster: this PC left the cluster");
    }

    /// The `cluster` object of the window's state: every member with its
    /// link and slot, and the 8 slots.
    #[must_use]
    pub fn cluster_json(&self, now: Instant) -> Value {
        let own_id = self.inner().id.clone();
        let all = self.members();
        let given = self.server_names();
        let uses = self.slot_uses();
        let removed_here = all.get(&own_id).is_some_and(|m| m.removed);
        let paused = self.paused_links();
        let idle = self.idle_servers();
        let statuses = self.fresh_status();
        let version_of = |id: &str| {
            let status = statuses.iter().find(|(from, _)| from == id);
            status.map_or(Value::Null, |(_, status)| status["version"].clone())
        };
        let ahead_of = |id: &str| {
            let status = statuses.iter().find(|(from, _)| from == id);
            status.map_or(Value::Null, |(_, status)| status[CLOCK_AHEAD].clone())
        };
        let members: Vec<Value> = all
            .values()
            .filter(|m| !m.removed)
            .map(|m| {
                let this = m.id == own_id;
                let inner = self.inner();
                let peer = inner.joined.get(&m.id);
                let state = if this {
                    "this"
                } else {
                    match peer {
                        Some(p) if p.away(now, self.grace()) => "away",
                        Some(p) => match p.state {
                            LinkState::Connected => "connected",
                            LinkState::Connecting => "connecting",
                            LinkState::Refused => "refused",
                        },
                        None => "not_linked",
                    }
                };
                // The host name is what the other servers find it by.
                let host = if this {
                    inner.name.clone()
                } else {
                    m.name.clone()
                };
                json!({
                    "id": m.id,
                    "name": given.get(&m.id).cloned().unwrap_or_else(|| host.clone()),
                    "host_name": host,
                    "this": this,
                    "role": if m.client { "client" } else { "server" },
                    "paused": paused.pauses.on(&m.id),
                    "unfit": paused.unfit.contains(&m.id),
                    "plays_devices": !idle.contains(&m.id),
                    "version": if this { json!(pause::VERSION) } else { version_of(&m.id) },
                    "clock_ahead_s": if this { Value::Null } else { ahead_of(&m.id) },
                    "slot": m.slot,
                    "state": state,
                    "address": peer.map(|p| p.address.to_string()),
                    "host": peer.and_then(|p| p.host.clone()),
                    "round_trip_ms": peer
                        .filter(|p| p.state == LinkState::Connected)
                        .and_then(|p| p.round_trip_us)
                        .map(|us| (us as f64) / 1000.0),
                })
            })
            .collect();
        let slots: Vec<Value> = uses
            .iter()
            .enumerate()
            .map(|(n, slot)| {
                let servers: Vec<&str> = all
                    .values()
                    .filter(|m| !m.removed && m.slot == Some(n as u8))
                    .map(|m| given.get(&m.id).unwrap_or(&m.name).as_str())
                    .collect();
                let (state, print) = match slot {
                    SlotUse::Empty => ("empty", None),
                    SlotUse::InUse { signing } => ("in_use", Some(hex(&fingerprint(signing)))),
                    SlotUse::Disabled {
                        signing_fingerprint,
                    } => ("disabled", Some(hex(signing_fingerprint))),
                };
                json!({"slot": n, "state": state, "fingerprint": print, "servers": servers})
            })
            .collect();
        let in_cluster = all.values().any(|m| !m.removed && m.id != own_id);
        json!({
            "members": members,
            "slots": slots,
            "shared_slot": self.shared_slot().is_some().then_some(SHARED_SLOT),
            "removed": removed_here,
            "in_cluster": in_cluster,
            "per_server": if in_cluster { self.sharing.per_server_json() } else { Value::Null },
        })
    }

    /// Whether this server should let node `serial` go to its `home`
    /// server now: home is another member, connected. Let go, the node
    /// gets no beacons here and its Wi-Fi link closes. If it hasn't shown up
    /// at home within [`HOME_WAIT`] but called here ([`Self::node_calls`]),
    /// it can't reach its home and is kept here for [`HOME_RETRY`].
    #[must_use]
    pub fn leaves_for_home(&self, serial: &str, home: Option<&str>) -> bool {
        if self.paused() && self.another_takes_nodes() {
            return true;
        }
        let home = home.filter(|h| !self.link_paused(h));
        // Asked for every Wi-Fi node several times a second: most have none.
        let home_up = home.filter(|h| {
            let linked = {
                let inner = self.inner();
                let peer = inner.joined.get(*h).filter(|_| *h != inner.id);
                peer.is_some_and(|p| p.state == LinkState::Connected)
            };
            linked && self.current_member(h).is_some()
        });
        let Some(home) = home_up else {
            lock(&self.cluster).homing.remove(serial);
            return false;
        };
        let arrived = self.holder_of_node(serial).as_deref() == Some(home);
        let name = self.name_of(home).unwrap_or_else(|| home.to_owned());
        let now = Instant::now();
        let mut cluster = lock(&self.cluster);
        match cluster.homing.get_mut(serial) {
            Some(Homing::Held(until)) if now < *until => false,
            Some(Homing::Away) if !arrived => false,
            Some(Homing::Released { at, called: false })
                if !arrived && now.duration_since(*at) > HOME_WAIT =>
            {
                cluster.homing.insert(serial.to_owned(), Homing::Away);
                false
            }
            Some(Homing::Released { at, .. })
                if !arrived && now.duration_since(*at) > HOME_WAIT =>
            {
                warn!("node {serial}: it didn't reach its home server {name}; it stays with this PC for 10 minutes");
                cluster
                    .homing
                    .insert(serial.to_owned(), Homing::Held(now + HOME_RETRY));
                false
            }
            Some(Homing::Released { at, called }) => {
                // While it's there, the wait counts from now: it isn't
                // called back when it restarts at home.
                if arrived {
                    *at = now;
                    *called = false;
                }
                true
            }
            _ => {
                if !arrived {
                    info!("node {serial}: its home server {name} is connected; letting the node go there");
                }
                let released = Homing::Released {
                    at: now,
                    called: false,
                };
                cluster.homing.insert(serial.to_owned(), released);
                true
            }
        }
    }

    /// Node `serial` calls this server over Wi-Fi: whether to refuse it, so
    /// that it goes to its `home` ([`Self::leaves_for_home`]). One not heard
    /// of for a while gets [`HOME_WAIT`] from now to find its home.
    #[must_use]
    pub fn node_calls(&self, serial: &str, home: Option<&str>) -> bool {
        {
            let mut cluster = lock(&self.cluster);
            if cluster.homing.get(serial) == Some(&Homing::Away) {
                cluster.homing.remove(serial);
            }
        }
        let leaves = self.leaves_for_home(serial, home);
        if let Some(Homing::Released { called, .. }) = lock(&self.cluster).homing.get_mut(serial) {
            *called = true;
        }
        leaves
    }

    /// This server's id.
    #[must_use]
    pub fn own_id(&self) -> String {
        self.inner().id.clone()
    }

    /// Sets a per-server setting from a window: the cluster default
    /// (`server` `None`) or a member's own value (`value` `None`: back to
    /// the default), sent on to the others.
    ///
    /// # Errors
    /// Why it can't be set, for the window.
    pub fn set_per_server(
        &self,
        server: Option<&str>,
        path: &str,
        value: Option<Value>,
    ) -> Result<(), String> {
        if let Some(id) = server {
            if self.current_member(id).is_none() {
                return Err("That server isn't in the cluster".to_owned());
            }
        }
        let parts = self.sharing.set_per_server(server, path, value)?;
        self.share_out(&parts, None);
        Ok(())
    }

    /// A new member is being added here (the window's "Add a server"): makes
    /// it known. Before its link is kept: one that was removed earlier would
    /// have it dropped again ([`Computers::cluster_tick`]).
    pub(crate) fn admit(&self, id: &str, name: &str) {
        let existing = self.members().remove(id);
        if existing.as_ref().is_none_or(|m| m.removed) {
            let member = Member {
                id: id.to_owned(),
                name: name.to_owned(),
                slot: None,
                since: crate::share::now_ms(),
                join: new_join_id(),
                removed: false,
                // It says itself, in its own item.
                client: false,
            };
            self.publish(&format!("{MEMBERS}{id}"), Some(member.to_value()));
        }
    }

    /// Introduces a member added here to every other, in the background.
    pub(crate) fn welcome(self: &Arc<Self>, id: &str, name: &str, address: SocketAddr) {
        let hub = self.clone();
        let (id, name) = (id.to_owned(), name.to_owned());
        let spawned = thread::Builder::new()
            .name("introductions".into())
            .spawn(move || hub.introduce(&id, &name, address));
        if let Err(e) = spawned {
            warn!("cluster: can't start introductions: {e}");
        }
    }

    fn introduce(&self, new_id: &str, new_name: &str, address: SocketAddr) {
        let own_id = self.inner().id.clone();
        let others: Vec<String> = self
            .members()
            .into_values()
            .filter(|m| !m.removed && m.id != own_id && m.id != new_id)
            .map(|m| m.id)
            .collect();
        for other in others {
            self.introduce_to(new_id, new_name, address, &other);
        }
    }

    /// Introduces member `new_id`, at `address`, to `other`, which then
    /// connects to it. What fails is tried again later
    /// ([`Computers::mend_links`]).
    fn introduce_to(&self, new_id: &str, new_name: &str, address: SocketAddr, other: &str) {
        for id in [new_id, other] {
            if !self.wait_connected(id) {
                warn!("cluster: {id} isn't connected; introducing {new_name} to {other} later");
                return;
            }
        }
        let mut code = None;
        let waiting = (new_id.to_owned(), other.to_owned());
        for _ in 0..10 {
            let (tx, rx) = mpsc::channel();
            lock(&self.cluster).codes.insert(waiting.clone(), tx);
            if !self.send_to(new_id, request(&json!({"t": "code_for", "for": other}))) {
                break;
            }
            match rx.recv_timeout(CODE_WAIT) {
                Ok(answer) if !answer.0.is_empty() => {
                    code = Some(answer);
                    break;
                }
                // Busy with another member's code: try again soon.
                Ok(_) => thread::sleep(Duration::from_secs(2)),
                Err(_) => break,
            }
        }
        lock(&self.cluster).codes.remove(&waiting);
        let Some((code, port)) = code else {
            warn!("cluster: {new_name} gave no code to introduce it to {other} with; later");
            return;
        };
        let address = SocketAddr::new(address.ip(), if port == 0 { address.port() } else { port });
        let sent = self.send_to(
            other,
            request(&json!({
                "t": "introduce", "id": new_id, "name": new_name,
                "address": address.to_string(), "code": code,
            })),
        );
        if sent {
            info!("cluster: introducing {new_name} to {other}");
            // The code is used once; let it be used before the next.
            thread::sleep(Duration::from_secs(3));
        }
    }

    /// Introduces two other servers that have no link with each other, if a
    /// try is due ([`mend`]): one at a time, in the background.
    fn mend_links(self: &Arc<Self>) {
        let own_id = self.own_id();
        let connected: BTreeMap<String, (String, SocketAddr)> = self
            .inner()
            .joined
            .iter()
            .filter(|(_, peer)| peer.state == LinkState::Connected)
            .map(|(id, peer)| (id.clone(), (peer.name.clone(), peer.address)))
            .collect();
        let servers: BTreeMap<String, mend::Links> = self
            .fresh_status()
            .into_iter()
            .filter(|(id, _)| connected.contains_key(id) && self.current_member(id).is_some())
            .map(|(id, status)| (id, mend::links_in(&status)))
            .collect();
        let is_client = |id: &&String| self.current_member(id).is_some_and(|m| m.client);
        let clients = servers.keys().filter(is_client).cloned().collect();
        let pairs = mend::unlinked(&own_id, &servers, &clients);
        let (pair, number) = {
            let mut cluster = lock(&self.cluster);
            if cluster.introducing {
                return;
            }
            let after = cluster.mend_after.unwrap_or(mend::MEND_AFTER);
            let Some(due) = cluster.mending.next(&pairs, after, Instant::now()) else {
                return;
            };
            cluster.introducing = true;
            due
        };
        let (told, new_id) = pair.turn(number);
        let (told, new_id) = (told.to_owned(), new_id.to_owned());
        let (name, address) = connected[&new_id].clone();
        info!("cluster: {told} has no link with {name} ({new_id}); introducing them again");
        let hub = self.clone();
        let spawned = thread::Builder::new()
            .name("introductions".into())
            .spawn(move || {
                hub.introduce_to(&new_id, &name, address, &told);
                lock(&hub.cluster).introducing = false;
            });
        if let Err(e) = spawned {
            lock(&self.cluster).introducing = false;
            warn!("cluster: can't start introductions: {e}");
        }
    }

    /// How long two servers are seen without a link before they are
    /// introduced again (for tests). Counts from now, also for a pair seen
    /// unlinked before: its next try was set by the wait until then.
    pub fn set_mend_after(&self, after: Duration) {
        let mut cluster = lock(&self.cluster);
        cluster.mend_after = Some(after);
        cluster.mending = mend::Mending::default();
    }

    /// A node this computer holds reported its slots: what to send it now
    /// (fills of this computer's own slot, then disables). Fills of other
    /// servers' slots are asked of them and sent when they answer.
    pub fn node_slots(&self, node: &str, slots: &[SlotInfo; SLOT_COUNT]) -> Vec<Message> {
        if is_computer_id(node) || !self.sharing.started() {
            return Vec::new();
        }
        let uses = self.slot_uses();
        let (own_id, keys) = {
            let inner = self.inner();
            (inner.id.clone(), inner.keys.clone())
        };
        let Some(keys) = keys else { return Vec::new() };
        let own_slot = keys.own_slot();
        let public = self.signing_public();
        let all = self.members();
        let mut out = Vec::new();
        let mut status_sent = false;
        self.settle_node(node, &slots[usize::from(own_slot)], &keys, public.as_ref());
        // A slot this server's earlier key for the node is in: left as it is
        // until the node has the new one (it reports again after each change).
        let kept: Vec<u8> = keys
            .old_keys(node)
            .into_iter()
            .map(|(slot, _)| slot)
            .filter(|slot| *slot != own_slot)
            .collect();
        let shared = self.shared_slot();
        let actions = reconcile(slots, &uses);
        lock(&self.cluster)
            .slot_nodes
            .insert(node.to_owned(), !actions.is_empty());
        for action in actions {
            let (NodeAction::Fill { slot, .. } | NodeAction::Disable(slot)) = &action;
            if kept.contains(slot) {
                continue;
            }
            match action {
                NodeAction::Disable(slot) => {
                    info!("node {node}: disabling key slot {slot}, as the cluster has it");
                    out.push(Message::SlotDisable { slot });
                }
                // Every server has this one's keys: no other need be asked.
                NodeAction::Fill {
                    slot: SHARED_SLOT, ..
                } if shared.as_ref().is_some_and(|s| {
                    uses[usize::from(SHARED_SLOT)] == SlotUse::InUse { signing: s.signing }
                }) =>
                {
                    if let Some(shared) = &shared {
                        info!("node {node}: filling key slot {SHARED_SLOT} (every server's)");
                        let key = shared_slot::node_key(&shared.secrets[0], node);
                        out.push(Message::SlotSet {
                            slot: SHARED_SLOT,
                            keys: Box::new(SlotKeys::new(*key.as_bytes(), shared.signing)),
                        });
                    }
                }
                NodeAction::Fill { slot, node: info } => {
                    let ours = matches!(&uses[usize::from(slot)],
                        SlotUse::InUse { signing } if Some(*signing) == public);
                    if slot == own_slot && ours {
                        if let Some(message) = self.own_fill(node, &info) {
                            info!("node {node}: filling key slot {slot} (this PC's)");
                            out.push(message);
                        }
                        continue;
                    }
                    let key = (
                        node.to_owned(),
                        slot,
                        info.link_fingerprint,
                        info.signing_fingerprint,
                    );
                    let now = Instant::now();
                    let asked = {
                        let mut cluster = lock(&self.cluster);
                        cluster
                            .asked
                            .retain(|_, at| now.duration_since(*at) < ASK_AGAIN);
                        cluster.asked.contains_key(&key)
                    };
                    if asked {
                        continue;
                    }
                    let server = all
                        .values()
                        .find(|m| !m.removed && m.id != own_id && m.slot == Some(slot))
                        // The shared one, on a client: any server has its key.
                        .or_else(|| {
                            let linked = self.linked();
                            let is_shared = slot == SHARED_SLOT && crate::role::is_client();
                            all.values().filter(|_| is_shared).find(|m| {
                                !m.removed && !m.client && m.id != own_id && linked.contains(&m.id)
                            })
                        });
                    if let Some(server) = server {
                        // The slot's server fills only for the node's holder:
                        // send this server's status first, so it knows
                        // (the node may have come a moment ago).
                        if !status_sent {
                            status_sent = true;
                            lock(&self.cluster).status_sent = None;
                            self.send_status(true);
                        }
                        let asked = self.send_to(
                            &server.id,
                            request(&json!({
                                "t": "check", "node": node, "slot": slot,
                                "state": info.state,
                                "link_fingerprint": hex(&info.link_fingerprint),
                                "signing_fingerprint": hex(&info.signing_fingerprint),
                            })),
                        );
                        if asked {
                            lock(&self.cluster).asked.insert(key, now);
                            info!("node {node}: asking {} for key slot {slot}", server.name);
                        }
                    }
                }
            }
        }
        out
    }

    /// Deletes this server's earlier keys for `node` once the node reports
    /// (`info`) the current one in this server's slot.
    fn settle_node(&self, node: &str, info: &SlotInfo, keys: &KeyStore, public: Option<&[u8; 65]>) {
        let has_signing = public.is_some_and(|p| info.signing_fingerprint == fingerprint(p));
        let current = keys
            .key(node)
            .ok()
            .flatten()
            .filter(|key| info.link_fingerprint == fingerprint(key.as_bytes()));
        let Some(current) = current.filter(|_| info.state == NODE_IN_USE && has_signing) else {
            return;
        };
        // Its next link is with this one, whichever this one is with.
        keys.note_proven(node, &current);
        match keys.settle(node) {
            Ok(true) => info!("node {node}: has this PC's new keys; the earlier ones are deleted"),
            Ok(false) => {}
            Err(e) => warn!("node {node}: can't delete its earlier link key: {e}"),
        }
    }

    /// The `SLOT_SET` for this computer's own slot on `node`, if it needs one.
    fn own_fill(&self, node: &str, info: &SlotInfo) -> Option<Message> {
        let keys = self.inner().keys.clone()?;
        let public = self.signing_public()?;
        let stored = match keys.key(node) {
            Ok(stored) => stored,
            Err(e) => {
                warn!("node {node}: can't read its link key: {e}");
                return None;
            }
        };
        match fill_keys(stored, info, &public) {
            Ok(None) => None,
            Ok(Some((key, new))) => {
                if new {
                    if let Err(e) = keys.set_slot_key(node, &key) {
                        warn!("node {node}: can't keep a new link key: {e}");
                        return None;
                    }
                }
                Some(Message::SlotSet {
                    slot: keys.own_slot(),
                    keys: Box::new(SlotKeys::new(*key.as_bytes(), public)),
                })
            }
            Err(e) => {
                warn!("node {node}: can't make a link key: {e}");
                None
            }
        }
    }

    /// A cluster request or answer from member `from`: what to send back on
    /// the same connection.
    pub fn cluster_in(
        self: &Arc<Self>,
        from: &str,
        dialled: bool,
        message: &Message,
    ) -> Vec<Message> {
        let Message::Cluster {
            version,
            more,
            body: part,
        } = message
        else {
            return Vec::new();
        };
        if *version != VERSION {
            return Vec::new();
        }
        let whole = {
            let mut cluster = lock(&self.cluster);
            let key = (from.to_owned(), dialled);
            let buffer = cluster.parts.entry(key.clone()).or_default();
            buffer.extend_from_slice(&part.0);
            if buffer.len() > MAX_JOINED {
                cluster.parts.remove(&key);
                warn!("cluster: a message from {from} over 1 MiB; dropped");
                return Vec::new();
            }
            if *more {
                return Vec::new();
            }
            ShareBody(cluster.parts.remove(&key).unwrap_or_default())
        };
        let Ok(body) = serde_json::from_slice::<Value>(&whole.0) else {
            warn!("cluster: a request from {from} that isn't JSON; ignored");
            return Vec::new();
        };
        let text = |field: &str| body.get(field).and_then(Value::as_str).unwrap_or_default();
        let number = |field: &str| {
            body.get(field)
                .and_then(Value::as_u64)
                .and_then(|n| u8::try_from(n).ok())
        };
        // Only current members are answered (a removed or unknown server
        // gets nothing); a joining server that hasn't caught up yet asks
        // its introducer to try again.
        let kind = text("t");
        if self.current_member(from).is_none() {
            if kind == "code_for" && self.sharing.adopting() {
                return request(&json!({"t": "busy", "for": text("for")}));
            }
            log::debug!("cluster: {kind} from {from}, not a member; ignored");
            return Vec::new();
        }
        let server = self.current_member(from).is_some_and(|m| !m.client);
        if !server && for_servers_only(kind) {
            log::debug!("cluster: {kind} from {from}, a client; ignored");
            return Vec::new();
        }
        // Management goes on; what makes the servers one is paused.
        if matches!(kind, "check" | "fill" | "room" | "quick" | "popup") && self.link_paused(from) {
            return Vec::new();
        }
        match kind {
            "check" => {
                let (Some(slot), Some(state)) = (number("slot"), number("state")) else {
                    return Vec::new();
                };
                let node = text("node");
                let info = SlotInfo {
                    state,
                    counter: 0,
                    changed_by: 0,
                    link_fingerprint: fixed(text("link_fingerprint")),
                    signing_fingerprint: fixed(text("signing_fingerprint")),
                };
                self.answer_check(from, node, slot, &info)
                    .unwrap_or_default()
            }
            "fill" => {
                self.take_fill(from, &body);
                Vec::new()
            }
            "code_for" => {
                let for_id = text("for");
                let known = self.current_member(for_id).is_some();
                if !known && !self.sharing.adopting() {
                    warn!("cluster: {from} asked for a code for {for_id}, which isn't a member; refused");
                    return Vec::new();
                }
                // A code left from an introduction of the same member that
                // failed doesn't hold up the next; any other does.
                let open = lock(&self.desk).open_for(Instant::now()).is_some();
                let left = lock(&self.intro_for).as_deref() == Some(for_id);
                let busy = !known || (open && !left);
                let answer = if busy {
                    json!({"t": "busy", "for": text("for")})
                } else {
                    match self.open_intro_code(for_id) {
                        Ok(code) => json!({
                            "t": "code", "for": text("for"), "code": code.grouped(),
                            "port": self.inner().listen_port,
                        }),
                        Err(_) => json!({"t": "busy", "for": text("for")}),
                    }
                };
                request(&answer)
            }
            "code" | "busy" => {
                let answer = if text("t") == "code" {
                    (text("code").to_owned(), number_u16(&body, "port"))
                } else {
                    (String::new(), 0)
                };
                // Only from the server the code was asked of.
                let asked = (from.to_owned(), text("for").to_owned());
                if let Some(tx) = lock(&self.cluster).codes.get(&asked) {
                    let _ = tx.send(answer);
                }
                Vec::new()
            }
            "introduce" => {
                self.introduced(from, &body);
                Vec::new()
            }
            "status" => {
                let mut body = body;
                let ahead = clock_ahead(&body, clock_ms());
                body[CLOCK_AHEAD] = json!(ahead);
                let kept = (Instant::now(), Arc::new(body));
                let consoles = consoles_in(&kept.1);
                let before = lock(&self.cluster).remote.insert(from.to_owned(), kept);
                let had = before.as_ref().map(|(_, status)| consoles_in(status));
                if had.unwrap_or_default() != consoles {
                    self.bump(); // devices set to one play there now, or don't
                }
                let said = before.is_some_and(|(_, status)| !status[CLOCK_AHEAD].is_null());
                if let Some(ahead) = ahead.filter(|_| !said) {
                    let name = self.name_of(from).unwrap_or_else(|| from.to_owned());
                    warn!("cluster: the clock of {name} is {} s {} this PC's: one of them is wrong, and nodes can miss their home server", ahead.abs(), if ahead > 0 { "ahead of" } else { "behind" });
                }
                Vec::new()
            }
            "http" => {
                self.run_forwarded(from, &body);
                Vec::new()
            }
            "room" => {
                let handler = lock(&self.cluster).room.clone();
                if let Some(handler) = handler {
                    handler(from, &body);
                }
                Vec::new()
            }
            "quick" => {
                let handler = lock(&self.cluster).quick.clone();
                // Asked of a server only: a client changes nothing.
                if let Some(handler) = handler.filter(|_| !crate::role::is_client()) {
                    handler(from, text("id"), text("device"));
                }
                Vec::new()
            }
            "popup" => {
                let handler = lock(&self.cluster).popup.clone();
                if let Some(handler) = handler {
                    handler(&body["popup"]);
                }
                Vec::new()
            }
            "http_answer" => {
                let number = body.get("n").and_then(Value::as_u64).unwrap_or(0);
                let status = body
                    .get("status")
                    .and_then(Value::as_u64)
                    .and_then(|s| u16::try_from(s).ok())
                    .unwrap_or(502);
                let answer = text("body").as_bytes().to_vec();
                // Only from the server the request went to.
                if let Some((asked, tx)) = lock(&self.cluster).waiting.get(&number) {
                    if asked == from {
                        let _ = tx.send((status, answer));
                    }
                }
                Vec::new()
            }
            "rotate" => {
                {
                    let mut cluster = lock(&self.cluster);
                    let now = Instant::now();
                    if cluster
                        .rotated_for
                        .is_some_and(|at| now.duration_since(at) < ROTATE_AGAIN)
                    {
                        warn!(
                            "cluster: {from} asked for new keys again within 10 minutes; ignored"
                        );
                        return Vec::new();
                    }
                    cluster.rotated_for = Some(now);
                }
                info!("cluster: {from} asked this PC to make new keys");
                if let Err(e) = self.rotate_own() {
                    warn!("cluster: can't make new keys: {e}");
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn answer_check(
        &self,
        from: &str,
        node: &str,
        slot: u8,
        info: &SlotInfo,
    ) -> Option<Vec<Message>> {
        // Keys go only to the server holding the node now (its status says).
        let holds = self.fresh_status().iter().any(|(id, status)| {
            id == from
                && status["nodes"].as_array().is_some_and(|n| {
                    n.iter()
                        .any(|n| n["serial"] == node && n["plugged_in"] == true)
                })
        });
        if !holds {
            warn!("cluster: {from} asked for key slot {slot} of node {node}, which it doesn't hold; refused");
            return None;
        }
        // A client's word isn't enough for a node that is linked elsewhere.
        if self.current_member(from).is_none_or(|m| m.client) && self.held_besides(from, node) {
            warn!("cluster: {from}, a client, asked for key slot {slot} of node {node}, which another server holds; refused");
            return None;
        }
        if slot == SHARED_SLOT {
            return self.answer_shared_check(from, node, info);
        }
        let keys = self.inner().keys.clone()?;
        let public = self.signing_public()?;
        let ours = matches!(&self.slot_uses()[usize::from(slot).min(SLOT_COUNT - 1)],
            SlotUse::InUse { signing } if *signing == public);
        if keys.own_slot() != slot || !ours || is_computer_id(node) {
            return None;
        }
        let stored = keys.key(node).ok()?;
        let (key, new) = fill_keys(stored, info, &public).ok()??;
        if new && keys.set_slot_key(node, &key).is_err() {
            return None;
        }
        info!("node {node}: sending key slot {slot} to its holder");
        Some(request(&json!({
            "t": "fill", "node": node, "slot": slot,
            "link_key": hex(key.as_bytes()), "signing": hex(&public),
        })))
    }

    /// Whether this server, or another than `from`, holds `node` now.
    fn held_besides(&self, from: &str, node: &str) -> bool {
        let has = |status: &Value| {
            status["nodes"].as_array().is_some_and(|n| {
                n.iter()
                    .any(|n| n["serial"] == node && n["plugged_in"] == true)
            })
        };
        let status_out = lock(&self.cluster).status_out.clone();
        status_out.is_some_and(|status| has(&status(true)))
            || self
                .fresh_status()
                .iter()
                .any(|(id, status)| id != from && has(status))
    }

    /// The shared slot's keys for `node`, for a client that holds it: made
    /// for that node alone, unlike the secret.
    fn answer_shared_check(&self, from: &str, node: &str, info: &SlotInfo) -> Option<Vec<Message>> {
        self.current_member(from).filter(|m| m.client)?;
        let shared = self.shared_slot()?;
        let signing = shared.signing;
        if self.slot_uses()[usize::from(SHARED_SLOT)] != (SlotUse::InUse { signing }) {
            return None;
        }
        let key = shared_slot::node_key(shared.secrets.first()?, node);
        let has = info.state == NODE_IN_USE
            && info.signing_fingerprint == fingerprint(&signing)
            && info.link_fingerprint == fingerprint(key.as_bytes());
        if has || !known_serial(node) {
            return None;
        }
        info!("node {node}: sending the shared key slot to its holder");
        Some(request(&json!({
            "t": "fill", "node": node, "slot": SHARED_SLOT,
            "link_key": hex(key.as_bytes()), "signing": hex(&signing),
        })))
    }

    fn take_fill(&self, from: &str, body: &Value) {
        let text = |field: &str| body.get(field).and_then(Value::as_str).unwrap_or_default();
        let Some(slot) = body
            .get("slot")
            .and_then(Value::as_u64)
            .and_then(|n| u8::try_from(n).ok())
            .filter(|n| usize::from(*n) < SLOT_COUNT)
        else {
            return;
        };
        // Only the slot's own server may fill it, with the slot's key; the
        // shared one, any server.
        let from_member = self.current_member(from);
        let signing = unhex(text("signing")).and_then(|b| <[u8; 65]>::try_from(b.as_slice()).ok());
        let link = unhex(text("link_key")).and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok());
        let (Some(signing), Some(link)) = (signing, link) else {
            return;
        };
        let matches_table = self.slot_uses()[usize::from(slot)] == SlotUse::InUse { signing };
        // A client says itself which slot is its own.
        let anothers = || {
            let all = self.members();
            all.values()
                .any(|m| m.id != from && !m.removed && m.slot == Some(slot))
        };
        let may = from_member.is_some_and(|m| {
            (m.slot == Some(slot) && !(m.client && anothers()))
                || (slot == SHARED_SLOT && !m.client)
        });
        if !may || !matches_table {
            warn!("cluster: {from} sent keys for key slot {slot}, which isn't its own; ignored");
            return;
        }
        let node = text("node").to_owned();
        let message = Message::SlotSet {
            slot,
            keys: Box::new(SlotKeys::new(link, signing)),
        };
        let out = lock(&self.cluster).node_out.clone();
        if let Some(out) = out {
            info!("node {node}: filling key slot {slot} for {from}");
            out(&node, message);
        }
    }

    /// Runs a window request another server passed on (in its own thread:
    /// it may take a while), and sends the answer back.
    fn run_forwarded(self: &Arc<Self>, from: &str, body: &Value) {
        let Some(forward) = lock(&self.cluster).forward.clone() else {
            return;
        };
        let text = |field: &str| {
            body.get(field)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let number = body.get("n").and_then(Value::as_u64).unwrap_or(0);
        let (method, path, request_body) = (text("method"), text("path"), text("body"));
        let client = self.current_member(from).is_none_or(|m| m.client);
        {
            let mut cluster = lock(&self.cluster);
            if cluster.running >= MAX_FORWARDED {
                drop(cluster);
                self.send_to(
                    from,
                    request(&json!({"t": "http_answer", "n": number, "status": 503,
                        "body": "{\"error\":\"busy; try again\"}"})),
                );
                return;
            }
            cluster.running += 1;
        }
        let (hub, from) = (self.clone(), from.to_owned());
        let spawned = thread::Builder::new()
            .name("forwarded".into())
            .spawn(move || {
                // Reading is done many times a second.
                let level = if method == "GET" {
                    log::Level::Debug
                } else {
                    log::Level::Info
                };
                // Not the log's own reading: with debug lines kept, each read
                // of it would add a line to it.
                if !path.starts_with("/api/v1/log") {
                    log::log!(level, "window: {method} {path}, passed on from {from}");
                }
                let (status, answer) = forward(client, &method, &path, request_body.into_bytes());
                {
                    let mut cluster = lock(&hub.cluster);
                    cluster.running = cluster.running.saturating_sub(1);
                }
                hub.send_to(
                    &from,
                    request(&json!({
                        "t": "http_answer", "n": number, "status": status,
                        "body": String::from_utf8_lossy(&answer),
                    })),
                );
            });
        if let Err(e) = spawned {
            let mut cluster = lock(&self.cluster);
            cluster.running = cluster.running.saturating_sub(1);
            warn!("cluster: can't run a request from another server: {e}");
        }
    }

    fn introduced(self: &Arc<Self>, from: &str, body: &Value) {
        let text = |field: &str| body.get(field).and_then(Value::as_str).unwrap_or_default();
        let id = text("id").to_owned();
        if !is_computer_id(&id) || self.inner().joined.contains_key(&id) {
            return;
        }
        let (Some(code), Ok(address)) = (
            JoinCode::parse(text("code")),
            text("address").parse::<SocketAddr>(),
        ) else {
            warn!("cluster: an introduction from {from} that can't be read; ignored");
            return;
        };
        let name = text("name").to_owned();
        info!("cluster: {from} introduced {name} ({id}); linking to it");
        let hub = self.clone();
        let spawned = thread::Builder::new()
            .name("introduced".into())
            .spawn(move || {
                if let Err(e) = hub.add_member(address, &code, false) {
                    warn!("cluster: couldn't link to {name}: {e}");
                }
            });
        if let Err(e) = spawned {
            warn!("cluster: can't start linking: {e}");
        }
    }
}

fn fixed(text: &str) -> [u8; 8] {
    unhex(text)
        .and_then(|b| <[u8; 8]>::try_from(b.as_slice()).ok())
        .unwrap_or_default()
}

fn number_u16(body: &Value, field: &str) -> u16 {
    body.get(field)
        .and_then(Value::as_u64)
        .and_then(|n| u16::try_from(n).ok())
        .unwrap_or(0)
}

fn new_join_id() -> String {
    NodeKey::generate().map_or_else(
        |_| format!("{:x}", crate::share::now_ms()),
        |key| hex(&key.as_bytes()[..8]),
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests fail loudly by design
mod tests {
    use super::*;

    #[test]
    fn the_lowest_key_slot_not_offline_connects_to_the_broker() {
        // Slot 0 connects; slot 1 stands by while slot 0 is there.
        assert_eq!(mqtt_pick("A", Some(0), &[("B", Some(1), "Desk")]), None);
        assert_eq!(
            mqtt_pick("B", Some(1), &[("A", Some(0), "Laptop")]),
            Some("Laptop".into())
        );
        // Slot 0 offline (not listed): slot 1 takes over.
        assert_eq!(mqtt_pick("B", Some(1), &[]), None);
        // No slot yet ranks last; the same slot falls to the id.
        assert_eq!(
            mqtt_pick("C", None, &[("B", Some(3), "Den"), ("A", Some(2), "Hall")]),
            Some("Hall".into())
        );
        assert_eq!(mqtt_pick("A", None, &[("B", None, "Den")]), None);
    }

    #[test]
    fn only_node_serials_are_listed_as_known_nodes() {
        assert!(known_serial("E6614C311B7A8E2D"));
        assert!(!known_serial(""));
        assert!(!known_serial("../settings"));
        assert!(!known_serial(&"A".repeat(33)));
    }

    fn key(byte: u8) -> [u8; 65] {
        [byte; 65]
    }

    fn info(state: u8, link: [u8; 8], signing: [u8; 8]) -> SlotInfo {
        SlotInfo {
            state,
            counter: 1,
            changed_by: 0,
            link_fingerprint: link,
            signing_fingerprint: signing,
        }
    }

    #[test]
    fn long_requests_go_as_parts_that_join_back() {
        let long = json!({ "t": "status", "x": "y".repeat(PART * 2) });
        let parts = request(&long);
        assert_eq!(parts.len(), 3);
        let mut joined = Vec::new();
        for (i, part) in parts.iter().enumerate() {
            let Message::Cluster { more, body, .. } = part else {
                panic!()
            };
            assert_eq!(*more, i < 2);
            assert!(body.0.len() <= PART);
            assert!(part.encode().is_ok(), "fits one frame");
            joined.extend_from_slice(&body.0);
        }
        assert_eq!(serde_json::from_slice::<Value>(&joined).unwrap(), long);
        assert_eq!(request(&json!({})).len(), 1);
    }

    #[test]
    fn slot_items_round_trip() {
        for slot in [
            SlotUse::InUse { signing: key(4) },
            SlotUse::Disabled {
                signing_fingerprint: fingerprint(&key(4)),
            },
        ] {
            let value = slot.to_value().unwrap();
            assert_eq!(SlotUse::from_value(&value), slot);
        }
        let uses = slot_uses(&[
            (
                "1".into(),
                SlotUse::InUse { signing: key(1) }.to_value().unwrap(),
            ),
            ("9".into(), json!({})),
        ]);
        assert_eq!(uses[1], SlotUse::InUse { signing: key(1) });
        assert_eq!(free_slot(&uses, None), Some(0));
        assert_eq!(free_slot(&uses, Some(0)), Some(2));
        // None empty: a disabled one is filled again, one in use never.
        let mut full: [SlotUse; SLOT_COUNT] = std::array::from_fn(|n| SlotUse::InUse {
            signing: key(n as u8),
        });
        assert_eq!(free_slot(&full, None), None);
        for n in [3, 5] {
            full[n] = SlotUse::Disabled {
                signing_fingerprint: [0; 8],
            };
        }
        assert_eq!(free_slot(&full, None), Some(3));
        assert_eq!(free_slot(&full, Some(3)), Some(5));
    }

    #[test]
    fn nodes_are_filled_first_then_disabled() {
        let mut cluster: [SlotUse; SLOT_COUNT] = std::array::from_fn(|_| SlotUse::Empty);
        cluster[0] = SlotUse::Disabled {
            signing_fingerprint: fingerprint(&key(1)),
        };
        cluster[1] = SlotUse::InUse { signing: key(2) };
        cluster[2] = SlotUse::InUse { signing: key(3) };
        let mut node = [SlotInfo::EMPTY; SLOT_COUNT];
        node[0] = info(1, [1; 8], fingerprint(&key(1)));
        node[2] = info(1, [3; 8], fingerprint(&key(3)));
        // A slot the cluster doesn't know is left alone.
        node[5] = info(1, [5; 8], [5; 8]);
        let actions = reconcile(&node, &cluster);
        assert_eq!(
            actions,
            vec![
                NodeAction::Fill {
                    slot: 1,
                    node: SlotInfo::EMPTY
                },
                NodeAction::Disable(0)
            ]
        );
    }

    #[test]
    fn fills_reuse_the_key_unless_the_slot_was_disabled_with_it() {
        let signing = key(7);
        let stored = NodeKey::from_bytes([9; 32]);
        let stored_fp = fingerprint(stored.as_bytes());
        // Has it all: nothing.
        let full = info(1, stored_fp, fingerprint(&signing));
        assert!(fill_keys(Some(stored.clone()), &full, &signing)
            .unwrap()
            .is_none());
        // Empty: the stored key.
        let (k, new) = fill_keys(Some(stored.clone()), &SlotInfo::EMPTY, &signing)
            .unwrap()
            .unwrap();
        assert_eq!((k.as_bytes(), new), (stored.as_bytes(), false));
        // Disabled with the stored key: a new one.
        let disabled = info(2, stored_fp, [0; 8]);
        let (k, new) = fill_keys(Some(stored.clone()), &disabled, &signing)
            .unwrap()
            .unwrap();
        assert!(new && k.as_bytes() != stored.as_bytes());
        // None stored: a new one.
        assert!(
            fill_keys(None, &SlotInfo::EMPTY, &signing)
                .unwrap()
                .unwrap()
                .1
        );
    }

    #[test]
    fn members_order_claims_by_since_then_id() {
        let a = Member::from_value("RC000000000000AA", &json!({"since": 0, "slot": 0}));
        let b = Member::from_value("RC000000000000BB", &json!({"since": 5, "slot": 0}));
        assert!(a.earlier_than(&b) && !b.earlier_than(&a));
        let round = Member::from_value(&a.id, &a.to_value());
        assert_eq!(round, a);
        assert_eq!(a.slot, Some(0));
    }

    const NEW: &str = "RC00000000000001";
    const OTHER: &str = "RC00000000000002";
    const FOR: &str = "RC00000000000003";

    struct NoStore;

    impl super::super::sharing::SettingsIo for NoStore {
        fn read(&self) -> crate::web::settings::Config {
            crate::web::settings::Config::default()
        }
        fn write(&self, _: &crate::web::settings::Config, _: crate::web::settings::Config) -> bool {
            true
        }
    }

    /// A hub in a cluster with [`NEW`], [`OTHER`] and [`FOR`], no links.
    fn member_hub() -> Arc<Computers> {
        let hub = Arc::new(Computers::default());
        hub.sharing
            .start("RC000000000000AA", None, Box::new(NoStore), None);
        for id in [NEW, OTHER, FOR] {
            hub.admit(id, id);
        }
        hub
    }

    /// One server of the hub's cluster: it alone keeps the shared slot, as
    /// none is linked.
    fn hub_with_keys(name: &str) -> (Arc<Computers>, KeyStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!("blueteeth-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let hub = member_hub();
        hub.inner().id = "RC000000000000AA".into();
        hub.admit("RC000000000000AA", "ME");
        (hub, KeyStore::new(dir.clone()), dir)
    }

    #[test]
    fn a_server_reaches_a_node_it_never_held() {
        const NODE: &str = "2307530000006681";
        let (hub, keys, dir) = hub_with_keys("shared-slot");
        hub.keep_shared_slot(&keys, &hub.members());
        let slot = hub.shared_slot().unwrap();
        assert_eq!(
            slot.known_to,
            hub.members().into_keys().collect(),
            "every member has it"
        );
        let uses = hub.slot_uses();
        assert!(
            uses[7]
                == SlotUse::InUse {
                    signing: slot.signing
                }
        );
        // Linked to another server once: known, and with no key file here.
        assert!(
            keys.link_keys(NODE).unwrap().is_empty(),
            "nor for strangers"
        );
        hub.publish(&format!("{KNOWN_NODES}{NODE}"), Some(json!({"since": 1})));
        hub.keep_shared_slot(&keys, &hub.members());
        let found = keys.link_keys(NODE).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].slot, found[0].current), (7, false));
        assert!(found[0].key == shared_slot::node_key(&slot.secrets[0], NODE));
        // It hears this server's beacons.
        assert_eq!(crate::discovery::store_beacon_keys(&keys).len(), 1);

        // Nothing to do again, until a member goes.
        hub.keep_shared_slot(&keys, &hub.members());
        assert!(hub.shared_slot().unwrap() == slot);
        hub.remove_member(OTHER, false);
        hub.keep_shared_slot(&keys, &hub.members());
        let after = hub.shared_slot().unwrap();
        assert!(after.secrets[0] != slot.secrets[0] && after.secrets[1] == slot.secrets[0]);
        assert!(!after.known_to.contains(OTHER));
        assert!(
            hub.slot_uses()[7]
                == SlotUse::InUse {
                    signing: after.signing
                }
        );
        hub.keep_shared_slot(&keys, &hub.members());
        assert_eq!(keys.link_keys(NODE).unwrap().len(), 2, "new, and before");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_node_held_here_gets_the_shared_key_at_once() {
        const NODE: &str = "2307530000006681";
        let (hub, keys, dir) = hub_with_keys("shared-fill");
        hub.inner().keys = Some(Arc::new(keys.clone()));
        hub.keep_shared_slot(&keys, &hub.members());
        let slot = hub.shared_slot().unwrap();
        let filled = |slots: &[SlotInfo; SLOT_COUNT]| -> Vec<SlotKeys> {
            let sent = hub.node_slots(NODE, slots).into_iter();
            sent.filter_map(|m| match m {
                Message::SlotSet { slot: 7, keys } => Some(*keys),
                _ => None,
            })
            .collect()
        };
        let mut slots = [info(0, [0; 8], [0; 8]); SLOT_COUNT];
        let key = shared_slot::node_key(&slot.secrets[0], NODE);
        assert!(filled(&slots) == [SlotKeys::new(*key.as_bytes(), slot.signing)]);
        slots[7] = info(1, fingerprint(key.as_bytes()), fingerprint(&slot.signing));
        assert!(filled(&slots).is_empty(), "it has it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_server_in_the_last_slot_keeps_it() {
        let (hub, keys, dir) = hub_with_keys("shared-taken");
        let mut other = hub.members().remove(OTHER).unwrap();
        other.slot = Some(7);
        hub.publish(&format!("{MEMBERS}{OTHER}"), Some(other.to_value()));
        hub.keep_shared_slot(&keys, &hub.members());
        assert!(hub.shared_slot().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_message_cut_off_by_a_lost_link_doesnt_spoil_the_next() {
        let hub = member_hub();
        let ask = json!({"t": "code_for", "for": FOR, "x": "y".repeat(PART)});
        let parts = request(&ask);
        assert!(hub.cluster_in(NEW, true, &parts[0]).is_empty());
        hub.forget_link(NEW, true);
        let answers: Vec<Message> = parts
            .iter()
            .flat_map(|part| hub.cluster_in(NEW, true, part))
            .collect();
        assert_eq!(answers.len(), 1, "answered with a code");
    }

    #[test]
    fn two_servers_added_at_once_each_get_their_own_introduction() {
        let hub = member_hub();
        let waiting: Vec<_> = [NEW, OTHER]
            .map(|id| {
                let (tx, rx) = mpsc::channel();
                let key = (id.to_owned(), FOR.to_owned());
                lock(&hub.cluster).codes.insert(key, tx);
                (id, rx)
            })
            .into();
        for (id, _) in &waiting {
            for part in request(&json!({"t": "code", "for": FOR, "code": id, "port": 1})) {
                hub.cluster_in(id, true, &part);
            }
        }
        for (id, rx) in &waiting {
            assert_eq!(rx.try_recv().unwrap().0, *id);
        }
    }

    #[test]
    fn a_removed_server_let_in_again_is_a_member_before_its_link_is_kept() {
        let hub = member_hub();
        let key = format!("{MEMBERS}{NEW}");
        let mut member = hub.members().remove(NEW).unwrap();
        member.removed = true;
        hub.publish(&key, Some(member.to_value()));
        hub.admit(NEW, "Desk");
        let again = hub.members().remove(NEW).unwrap();
        assert!(!again.removed);
        assert_ne!(again.join, member.join);
    }

    #[test]
    fn the_old_slot_stays_on_a_node_until_it_reports_the_new_keys() {
        const NODE: &str = "2307530000006681";
        let dir = std::env::temp_dir().join(format!("blueteeth-oldslot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let keys = Arc::new(KeyStore::new(dir.clone()));
        let signing_dir = dir.join("signing");
        let old_public = signing::create(&signing_dir).unwrap().public;
        let old_key = keys.key_or_new(NODE).unwrap();
        let hub = Arc::new(Computers::default());
        hub.start(Some(keys.clone()));
        hub.set_cluster_io(
            Some(signing_dir),
            Arc::new(|_, _| {}),
            Arc::new(|_| json!({})),
        );
        let own_id = hub.own_id();
        hub.sharing.start(&own_id, None, Box::new(NoStore), None);
        hub.cluster_tick();
        let mut report = [SlotInfo::EMPTY; SLOT_COUNT];
        report[0] = info(1, fingerprint(old_key.as_bytes()), fingerprint(&old_public));
        assert!(hub.node_slots(NODE, &report).is_empty(), "has it all");

        let slot = hub.rotate_own().unwrap();
        // However often the node says it hasn't the new keys, as after
        // refusing them, it gets those and keeps the old ones.
        for _ in 0..2 {
            let sent = hub.node_slots(NODE, &report);
            assert!(
                matches!(sent.as_slice(), [Message::SlotSet { slot: s, .. }] if *s == slot),
                "{sent:?}"
            );
            assert_eq!(keys.old_keys(NODE), [(0, old_key.clone())]);
        }
        let new_key = keys.key(NODE).unwrap().unwrap();
        let public = hub.signing_public().unwrap();
        report[usize::from(slot)] = info(1, fingerprint(new_key.as_bytes()), fingerprint(&public));
        let sent = hub.node_slots(NODE, &report);
        assert_eq!(sent, [Message::SlotDisable { slot: 0 }]);
        assert!(keys.old_keys(NODE).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Server `id`'s status, as it arrives: on a link that is up.
    fn say_status(hub: &Arc<Computers>, id: &str, status: &Value) {
        if !hub.inner().joined.contains_key(id) {
            let mut peer = Computers::new_peer(id.into(), "127.0.0.1:1".parse().unwrap());
            peer.state = LinkState::Connected;
            hub.inner().joined.insert(id.into(), peer);
        }
        let mut status = status.clone();
        status["t"] = json!("status");
        for part in request(&status) {
            hub.cluster_in(id, true, &part);
        }
    }

    #[test]
    fn a_server_whose_clock_is_off_is_shown() {
        let hub = member_hub();
        let ahead = |status: Value| {
            say_status(&hub, OTHER, &status);
            let all = hub.cluster_json(Instant::now());
            let members = all["members"].as_array().cloned().unwrap_or_default();
            let member = members.into_iter().find(|m| m["id"] == OTHER);
            member.map_or(json!("no member"), |m| m["clock_ahead_s"].clone())
        };
        assert_eq!(ahead(json!({})), Value::Null, "an older server doesn't say");
        assert_eq!(ahead(json!({ CLOCK: clock_ms() + 2_000 })), Value::Null);
        let slow = ahead(json!({ CLOCK: clock_ms() - 32_000 }));
        assert!(slow.as_i64().is_some_and(|s| (-34..=-32).contains(&s)));
        assert_eq!(
            ahead(json!({ CLOCK: clock_ms() })),
            Value::Null,
            "put right"
        );
    }

    #[test]
    fn a_holder_is_the_first_server_that_says_so_and_is_still_a_member() {
        const NODE: &str = "2307530000006681";
        const PAD: &str = "28:CD:C1:00:00:D3";
        let hub = member_hub();
        let status = |live: bool| {
            json!({
                "nodes": [{"serial": NODE, "plugged_in": live}],
                "devices": [{"address": PAD, "connected": live}],
            })
        };
        say_status(&hub, NEW, &status(false));
        assert_eq!(hub.holder_of_node(NODE), None, "listed, not held");
        assert_eq!(hub.holder_of_device(PAD), None);
        say_status(&hub, FOR, &status(true));
        say_status(&hub, OTHER, &status(true));
        assert_eq!(hub.holder_of_node(NODE).as_deref(), Some(OTHER));
        assert_eq!(hub.holder_of_device(PAD).as_deref(), Some(OTHER));
        let mut gone = hub.members().remove(OTHER).unwrap();
        gone.removed = true;
        hub.publish(&format!("{MEMBERS}{OTHER}"), Some(gone.to_value()));
        assert_eq!(hub.holder_of_node(NODE).as_deref(), Some(FOR));
        let ids: Vec<String> = hub.remote_status().into_iter().map(|s| s.0).collect();
        assert_eq!(ids, [NEW, FOR]);
    }

    #[test]
    fn a_device_set_to_a_console_plays_on_the_server_holding_its_node() {
        const NODE: &str = "28CDC10000A1";
        use crate::computers::Target;
        const PAD: [u8; 6] = [0x28, 0xCD, 0xC1, 0, 0, 0xD3];
        let hub = member_hub();
        let status = |console: Value| json!({"nodes": [{"serial": NODE, "plugged_in": true, "console": console}]});
        let mut config = crate::web::settings::Config::default();
        let text = crate::web::model::address_text(&PAD);
        config.devices.entry(text).or_default().computer = format!("node:{NODE}");
        let target = || hub.target(&config, &PAD, Instant::now());
        assert_eq!(target(), Target::Here, "nobody has it");
        say_status(&hub, OTHER, &status(Value::Null));
        assert_eq!(target(), Target::Here, "a PC's node");
        let before = hub.epoch();
        say_status(&hub, OTHER, &status(json!({"connected": true})));
        assert_ne!(hub.epoch(), before, "devices are placed again");
        assert_eq!(target(), Target::On(OTHER.into()));
        let before = hub.epoch();
        say_status(
            &hub,
            OTHER,
            &status(json!({"connected": true, "playing": 1})),
        );
        assert_eq!(hub.epoch(), before, "nothing to move for");
        say_status(&hub, OTHER, &json!({"nodes": []}));
        assert_eq!(target(), Target::Here);
    }

    #[test]
    fn a_quick_switch_request_comes_with_the_member_that_sent_it() {
        let hub = member_hub();
        let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let kept = asked.clone();
        hub.set_quick(Arc::new(move |from, id, device| {
            assert_eq!(device, "28:CD:C1:00:00:A1");
            lock(&kept).push((from.to_owned(), id.to_owned()));
        }));
        // Who asks is who the link is with, whatever the message says.
        for part in request(&json!({"t": "quick", "id": "0000000a", "from": OTHER,
                                         "device": "28:CD:C1:00:00:A1"}))
        {
            assert!(hub.cluster_in(NEW, true, &part).is_empty());
        }
        for part in request(&json!({"t": "quick", "id": "0000000b"})) {
            hub.cluster_in("RC00000000000099", true, &part); // not a member
        }
        assert_eq!(*lock(&asked), [(NEW.to_owned(), "0000000a".to_owned())]);
    }

    #[test]
    fn asking_for_the_others_status_doesnt_copy_it() {
        let hub = member_hub();
        say_status(&hub, NEW, &json!({"nodes": [], "devices": []}));
        let (first, second) = (hub.remote_status(), hub.remote_status());
        assert!(Arc::ptr_eq(&first[0].2, &second[0].2));
    }

    #[test]
    fn a_client_links_nobody_and_asks_for_no_new_keys() {
        let (hub, keys, dir) = hub_with_keys("client-asks");
        hub.inner().keys = Some(Arc::new(keys));
        let mut client = hub.members().remove(NEW).unwrap();
        client.client = true;
        hub.publish(&format!("{MEMBERS}{NEW}"), Some(client.to_value()));
        let ask = |from: &str, body: &Value| {
            let parts = request(body);
            parts
                .iter()
                .flat_map(|part| hub.cluster_in(from, true, part))
                .count()
        };
        // A code lets the member it's for link here, as whoever it says.
        let code = json!({"t": "code_for", "for": FOR});
        assert_eq!(ask(NEW, &code), 0);
        assert!(lock(&hub.desk).open_for(Instant::now()).is_none());
        assert_eq!(ask(OTHER, &code), 1, "a server is given one");
        assert_eq!(ask(NEW, &json!({"t": "rotate"})), 0);
        assert!(lock(&hub.cluster).rotated_for.is_none());
        assert_eq!(
            ask(NEW, &json!({"t": "introduce", "id": "RC00000000000099"})),
            0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_shared_secret_is_the_servers_and_a_client_gets_a_nodes_key_only_from_them() {
        const NODE: &str = "2307530000006681";
        let (hub, keys, dir) = hub_with_keys("shared-clients");
        hub.keep_shared_slot(&keys, &hub.members());
        let first = hub.shared_slot().unwrap();
        assert!(first.known_to.contains(NEW));
        let mut client = hub.members().remove(NEW).unwrap();
        client.client = true;
        hub.publish(&format!("{MEMBERS}{NEW}"), Some(client.to_value()));
        // A server of 0.9.4 would give clients the next one too: not yet.
        say_status(&hub, OTHER, &json!({CLIENTS_APART: true}));
        say_status(&hub, FOR, &json!({}));
        hub.inner().id = "RC00000000000000".into(); // the first, which does it
        hub.admit("RC00000000000000", "ME");
        hub.keep_shared_slot(&keys, &hub.members());
        assert!(hub.shared_slot().unwrap().secrets == first.secrets);
        say_status(&hub, FOR, &json!({CLIENTS_APART: true}));
        say_status(&hub, "RC000000000000AA", &json!({CLIENTS_APART: true}));
        hub.keep_shared_slot(&keys, &hub.members());
        let second = hub.shared_slot().unwrap();
        assert!(second.secrets[0] != first.secrets[0] && !second.known_to.contains(NEW));
        assert!(
            second.secrets[1] == first.secrets[0],
            "for nodes that are off"
        );
        hub.keep_shared_slot(&keys, &hub.members());
        assert!(hub.shared_slot().unwrap() == second, "once");

        // The client holds a node: its key in that slot, not the secret.
        let check = |from: &str| {
            let body = json!({"t": "check", "node": NODE, "slot": SHARED_SLOT, "state": 0});
            let parts = request(&body);
            parts
                .iter()
                .flat_map(|part| hub.cluster_in(from, true, part))
                .collect::<Vec<_>>()
        };
        assert!(check(NEW).is_empty(), "it holds none");
        let holds = json!({"nodes": [{"serial": NODE, "plugged_in": true}]});
        say_status(&hub, NEW, &holds);
        let [Message::Cluster { body, .. }] = &check(NEW)[..] else {
            panic!("no answer");
        };
        let fill: Value = serde_json::from_slice(&body.0).unwrap();
        let key = shared_slot::node_key(&second.secrets[0], NODE);
        assert_eq!(fill["link_key"], hex(key.as_bytes()));
        // Not for one another server holds, whatever the client says.
        say_status(&hub, OTHER, &holds);
        assert!(check(NEW).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_server_is_there_while_its_link_is_up_not_while_its_statuses_are_new() {
        let hub = member_hub();
        let mut peer = Computers::new_peer(OTHER.into(), "127.0.0.1:1".parse().unwrap());
        peer.state = LinkState::Connecting;
        hub.inner().joined.insert(OTHER.into(), peer);
        let said = json!({"nodes": [{"serial": "N1", "plugged_in": true}], "devices": [],
            "version": "0.9.0", "automations": {}, KEEPS_STATUS: true});
        // Said long ago: 0.9.0 forgot a server 6 s after its last status.
        let long_ago = Instant::now()
            .checked_sub(Duration::from_secs(60))
            .unwrap_or_else(Instant::now);
        lock(&hub.cluster)
            .remote
            .insert(OTHER.into(), (long_ago, Arc::new(said)));
        assert!(hub.fresh_status().is_empty(), "no link yet");
        hub.set_state(OTHER, LinkState::Connected);
        let fresh = hub.fresh_status();
        assert_eq!(fresh.len(), 1, "the link is up, however old the status");
        assert_eq!(fresh[0].1["nodes"][0]["serial"], "N1");
        // The link goes: its nodes go with it, what kind of server it is stays.
        hub.set_state(OTHER, LinkState::Connecting);
        assert!(hub.fresh_status().is_empty());
        hub.set_state(OTHER, LinkState::Connected);
        assert!(
            hub.fresh_status().is_empty(),
            "what it said on the last link says nothing of now"
        );
        let cluster = lock(&hub.cluster);
        let kept = &cluster.remote[OTHER].1;
        assert_eq!(kept["version"], "0.9.0");
        assert!(kept["automations"].is_object());
        assert!(kept["nodes"].is_null());
    }

    #[test]
    fn a_status_goes_every_time_to_an_older_server_and_on_change_to_one_that_keeps_it() {
        let hub = member_hub();
        let up = Instant::now();
        let linked = vec![(OTHER.to_owned(), up), (NEW.to_owned(), up)];
        let says = |id: &str, status: Value| {
            let said = (Instant::now(), Arc::new(status));
            lock(&hub.cluster).remote.insert(id.into(), said);
        };
        // Neither has said anything yet: both are told.
        assert_eq!(hub.status_due("a", &linked, up), [OTHER, NEW]);
        says(OTHER, json!({"version": "0.9.0"}));
        says(NEW, json!({"version": "0.9.1", KEEPS_STATUS: true}));
        let t = |secs| up + Duration::from_secs(secs);
        // Unchanged: only the older one, which would forget this server.
        assert_eq!(hub.status_due("a", &linked, t(2)), [OTHER]);
        assert_eq!(hub.status_due("a", &linked, t(4)), [OTHER]);
        // Changed: both; and unchanged again.
        assert_eq!(hub.status_due("b", &linked, t(6)), [OTHER, NEW]);
        assert_eq!(hub.status_due("b", &linked, t(8)), [OTHER]);
        // A new link to the one that keeps it: it has nothing of this one.
        let again = vec![(OTHER.to_owned(), up), (NEW.to_owned(), t(9))];
        assert_eq!(hub.status_due("b", &again, t(10)), [OTHER, NEW]);
        assert_eq!(hub.status_due("b", &again, t(12)), [OTHER]);
        // Now and then all the same.
        let late = t(12) + STATUS_AGAIN;
        assert_eq!(hub.status_due("b", &again, late), [OTHER, NEW]);
        // Its link went down: until it speaks on the next, it's told each time.
        hub.status_gone(NEW);
        assert_eq!(
            hub.status_due("b", &again, late + Duration::from_secs(2)),
            [OTHER, NEW]
        );
        assert_eq!(
            hub.status_due("b", &again, late + Duration::from_secs(4)),
            [OTHER, NEW]
        );
    }

    #[test]
    fn the_linked_server_with_the_lowest_id_that_isnt_a_client_chooses_rooms() {
        let hub = member_hub();
        hub.inner().id = "RC000000000000AA".into();
        let link = |id: &str, state| {
            let mut peer = Computers::new_peer(id.into(), "127.0.0.1:1".parse().unwrap());
            peer.state = state;
            hub.inner().joined.insert(id.into(), peer);
        };
        assert_eq!(hub.room_chooser(), None, "alone");
        link(OTHER, LinkState::Connected);
        link(NEW, LinkState::Connecting);
        assert_eq!(hub.room_chooser().as_deref(), Some(OTHER));
        link(NEW, LinkState::Connected);
        assert_eq!(hub.room_chooser().as_deref(), Some(NEW));
        // Automations: not one from before them.
        assert_eq!(hub.runner_for(false).as_deref(), Some(NEW));
        let says = |status: Value| {
            let said = (Instant::now(), Arc::new(status));
            lock(&hub.cluster).remote.insert(NEW.into(), said);
        };
        says(json!({"nodes": []}));
        assert_eq!(hub.runner_for(false).as_deref(), Some(OTHER));
        assert_eq!(hub.room_chooser().as_deref(), Some(NEW));
        says(json!({"automations": {}}));
        assert_eq!(hub.runner_for(true).as_deref(), Some(NEW));
        let mut client = hub.members().remove(NEW).unwrap();
        client.client = true;
        hub.publish(&format!("{MEMBERS}{NEW}"), Some(client.to_value()));
        assert_eq!(hub.room_chooser().as_deref(), Some(OTHER));
        // This one, when its id is lower than theirs.
        hub.inner().id = "RC00000000000000".into();
        assert_eq!(hub.room_chooser(), None);
    }

    const SEEN_NODE: &str = "2307530000006681";
    const SEEN_KEY: &str = "nodes/2307530000006681";

    fn status_of_node(live: bool) -> Value {
        let nodes = if live {
            json!([{"serial": SEEN_NODE, "plugged_in": true, "link": "wifi",
                    "via": {"link": "wifi", "where": "192.168.1.60:51234"}}])
        } else {
            json!([])
        };
        json!({ "nodes": nodes, "devices": [] })
    }

    /// The node's `last` in the table.
    fn last_of(hub: &Computers) -> Option<Last> {
        Last::of_item(&hub.sharing.get(SEEN_KEY)?)
    }

    #[test]
    fn a_node_is_recorded_when_it_connects_again_only_after_ten_minutes_and_when_it_stops() {
        let hub = member_hub();
        hub.inner().id = "RC000000000000AA".into();
        hub.remember_nodes(&status_of_node(true));
        let first = last_of(&hub).unwrap();
        assert_eq!(first.server, "RC000000000000AA");
        assert_eq!(first.via.link, "wifi");
        assert_eq!(first.via.place.as_deref(), Some("192.168.1.60:51234"));
        assert_eq!(hub.sharing.get(SEEN_KEY).unwrap()["since"], first.at);
        // Connected on: not written again.
        thread::sleep(Duration::from_millis(5));
        hub.remember_nodes(&status_of_node(true));
        assert_eq!(last_of(&hub).unwrap().at, first.at);
        // Gone: the time it stopped.
        hub.remember_nodes(&status_of_node(false));
        let stopped = last_of(&hub).unwrap();
        assert!(stopped.at > first.at);
        assert_eq!(stopped.via, first.via);
        assert_eq!(hub.sharing.get(SEEN_KEY).unwrap()["since"], first.at);
    }

    #[test]
    fn a_node_that_was_forgotten_or_moved_on_isnt_written_when_it_stops() {
        let hub = member_hub();
        hub.inner().id = "RC000000000000AA".into();
        hub.remember_nodes(&status_of_node(true));
        hub.forget_known_node(SEEN_NODE);
        hub.remember_nodes(&status_of_node(false));
        assert!(hub.sharing.get(SEEN_KEY).is_none(), "not brought back");
        // Held by another server by the time this one sees it stop.
        hub.remember_nodes(&status_of_node(true));
        let theirs = Last {
            at: crate::share::now_ms() + 1000,
            server: OTHER.into(),
            via: Via::new("usb", Some("USB")),
        };
        hub.publish(SEEN_KEY, Some(last_seen::with_last(None, &theirs)));
        hub.remember_nodes(&status_of_node(false));
        assert_eq!(last_of(&hub), Some(theirs));
    }

    #[test]
    fn a_nodes_last_names_its_server_unless_it_left_the_cluster() {
        let hub = member_hub();
        hub.inner().id = "RC000000000000AA".into();
        // From before `last` existed: nothing to say.
        hub.publish(SEEN_KEY, Some(json!({"since": 1})));
        assert_eq!(hub.last_seen(SEEN_NODE), None);
        let last = |server: &str| Last {
            at: 1_766_500_300_000,
            server: server.into(),
            via: Via::new("wifi", Some("192.168.1.60:51234")),
        };
        hub.publish(SEEN_KEY, Some(last_seen::with_last(None, &last(OTHER))));
        let (seen, name, this) = hub.last_seen(SEEN_NODE).unwrap();
        assert_eq!(
            (seen, name.as_deref(), this),
            (last(OTHER), Some(OTHER), false)
        );
        hub.publish(
            SEEN_KEY,
            Some(last_seen::with_last(None, &last("RC000000000000AA"))),
        );
        assert!(hub.last_seen(SEEN_NODE).unwrap().2, "this one");
        // The server was removed.
        hub.publish(SEEN_KEY, Some(last_seen::with_last(None, &last(OTHER))));
        let mut gone = hub.members().remove(OTHER).unwrap();
        gone.removed = true;
        hub.publish(&format!("{MEMBERS}{OTHER}"), Some(gone.to_value()));
        let (_, name, this) = hub.last_seen(SEEN_NODE).unwrap();
        assert_eq!((name, this), (None, false));
    }

    #[test]
    fn a_node_with_no_home_stays_and_one_going_home_is_let_go() {
        const NODE: &str = "2307530000006681";
        let hub = member_hub();
        hub.inner().id = "RC000000000000AA".into();
        assert!(!hub.leaves_for_home(NODE, None));
        assert!(
            !hub.leaves_for_home(NODE, Some(NEW)),
            "its home isn't linked"
        );
        let mut peer = Computers::new_peer("Desk".into(), "127.0.0.1:1".parse().unwrap());
        peer.state = LinkState::Connected;
        hub.inner().joined.insert(NEW.into(), peer);
        assert!(hub.leaves_for_home(NODE, Some(NEW)));
        assert!(lock(&hub.cluster).homing.contains_key(NODE));
        // At home for long, it isn't called back when it restarts there.
        let long_ago = Instant::now().checked_sub(HOME_WAIT * 2).unwrap();
        let let_go = |called| {
            let let_go = Homing::Released {
                at: long_ago,
                called,
            };
            lock(&hub.cluster).homing.insert(NODE.into(), let_go);
        };
        let_go(true);
        let holds = |plugged_in: bool| {
            let status = json!({"nodes": [{"serial": NODE, "plugged_in": plugged_in}]});
            let entry = (Instant::now(), Arc::new(status));
            lock(&hub.cluster).remote.insert(NEW.into(), entry);
        };
        holds(true);
        assert!(hub.leaves_for_home(NODE, Some(NEW)));
        holds(false);
        assert!(hub.leaves_for_home(NODE, Some(NEW)), "restarting there");
        assert!(!hub.leaves_for_home(NODE, None), "its home was taken away");
        assert!(lock(&hub.cluster).homing.is_empty(), "and starts afresh");
        // Unplugged: this server may call it again, but sends it home when it
        // turns up, however long that took.
        let_go(false);
        assert!(!hub.leaves_for_home(NODE, Some(NEW)), "not heard of");
        assert!(!hub.leaves_for_home(NODE, Some(NEW)), "still not");
        assert!(hub.node_calls(NODE, Some(NEW)), "plugged in again");
        assert!(hub.leaves_for_home(NODE, Some(NEW)), "no beacons meanwhile");
        // On, but its home can't be reached: it's kept for a while.
        let_go(true);
        assert!(!hub.leaves_for_home(NODE, Some(NEW)));
        assert!(!hub.node_calls(NODE, Some(NEW)), "taken when it calls");
    }
}
