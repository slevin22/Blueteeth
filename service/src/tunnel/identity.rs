//! The shared Bluetooth identity, and copying it to every node
//! (`protocol/tunnel.md` §15, docs/gui-plan.md §9).
//!
//! Every node answers to one public address with the same LE root keys (IR
//! and ER), so a device paired through one node connects to all of them.
//! The service keeps that identity here and:
//!
//! - if it has none yet, takes it from a node: of the nodes that report
//!   `IDENTITY` with keys ready, the one whose active address the most nodes
//!   share, then one that imported an identity or has bonds. A node with
//!   none of those (a fresh board on its own) is taken only after
//!   [`SETTLE`], in case a better one connects. `IDENTITY_GET` →
//!   `IDENTITY_RECORD`, stored;
//! - pushes it (`IDENTITY_PUSH`) to a node that reports another active
//!   address and has no bonds of its own, once per session. A node with bonds
//!   is left alone: the owner decides on the Nodes page
//!   ([`IdentityBook::use_shared`]), since its own pairings need pairing
//!   again afterwards;
//! - a push answered "busy pairing" (3) is sent again when that node's
//!   pairing ends;
//! - takes the cluster's identity in place of its own
//!   ([`IdentityBook::replace`]). Nodes that used the replaced one follow,
//!   bonds or not: they were sharing, and must go on doing so.
//!
//! The file, `identity.bin`, sits in the secrets folder beside the node keys
//! and `bonds.bin`, written the same way. It holds keys: nothing here logs
//! them, and the window only ever sees addresses and counts. Layout: `RMI1`,
//! then the 38 identity bytes (address, IR, ER).

// =============================================================================
// Imports
// =============================================================================

use std::collections::BTreeMap;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use log::{info, warn};
use serde_json::{json, Value};
use thiserror::Error;

use super::bonds::Address;
use super::keys::{create_dir, write_private};
use super::message::{Message, NodeIdentity, SharedIdentity, IDENTITY_LEN};
use crate::hex::address_text as text;

// =============================================================================
// Constants
// =============================================================================

/// The file's name in the secrets folder.
pub const IDENTITY_FILE: &str = "identity.bin";

const MAGIC: &[u8; 4] = b"RMI1";

/// `IDENTITY` flags bit 0: a shared identity is imported on the node.
pub const FLAG_IMPORTED: u8 = 0x01;
/// `IDENTITY` flags bit 1: IR and ER are stored (`IDENTITY_GET` answers).
pub const FLAG_KEYS: u8 = 0x02;

/// `IDENTITY_PUSHED`: stored and applied.
pub const PUSHED_APPLIED: u8 = 0;
/// `IDENTITY_PUSHED`: stored; applies when Bluetooth is switched on.
pub const PUSHED_STORED: u8 = 1;
/// `IDENTITY_PUSHED`: malformed (or flash refused it).
pub const PUSHED_MALFORMED: u8 = 2;
/// `IDENTITY_PUSHED`: a pairing is running; push again after it.
pub const PUSHED_BUSY: u8 = 3;

/// With no node that imported an identity, has bonds or shares its address
/// with another, wait this long from the first report before taking one.
pub const SETTLE: Duration = Duration::from_secs(10);

/// A node on another address than the shared one for this long is said to be:
/// a software node takes a few seconds to change it at every start.
pub const OWN_WAIT: Duration = Duration::from_secs(15);

/// An `IDENTITY_GET` with no answer this long is asked again.
const GET_RETRY: Duration = Duration::from_secs(5);

// =============================================================================
// Types
// =============================================================================

/// One connected node's identity, as it last reported it.
#[derive(Debug, Default)]
struct NodeEntry {
    /// Its last `IDENTITY` (`None` until it sends one: firmware before
    /// 0.10.1 never does).
    report: Option<NodeIdentity>,
    /// An `IDENTITY_PUSH` is on its way, unanswered.
    pushing: bool,
    /// It was pushed the identity automatically this session.
    auto_pushed: bool,
    /// Its push was answered "busy pairing": push again when that ends.
    retry_after_pair: bool,
    /// The last `IDENTITY_PUSHED` status.
    status: Option<u8>,
    /// Since when it's on another address than the shared one, with no push
    /// on its way.
    own_since: Option<Instant>,
    /// That lasted [`OWN_WAIT`]: logged, and shown in the window.
    own_address: bool,
}

/// What a change means: frames to send (node serial, message), and whether
/// the stored identity changed (so the file needs writing).
#[derive(Debug, Default)]
pub struct Outcome {
    /// Frames to send, to the node named first.
    pub sends: Vec<(String, Message)>,
    /// The shared identity was taken just now.
    pub changed: bool,
    /// A node is now known to be on its own address, or no longer is.
    pub noticed: bool,
}

/// Why the owner's "Use the shared identity" wasn't sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum UseError {
    /// The service hasn't taken a shared identity from any node yet.
    #[error("Blueteeth doesn't have the shared Bluetooth address yet; connect a node that has it")]
    NoShared,
    /// The node never reported its identity (not connected, or older firmware).
    #[error("Needs node firmware 0.10.1 — update it from the Firmware page")]
    NotReported,
    /// It uses the shared identity already.
    #[error("This node already uses the shared Bluetooth address")]
    AlreadyShared,
    /// A push is on its way.
    #[error("The node is taking the shared Bluetooth address now")]
    Pushing,
}

/// The shared identity and each connected node's.
#[derive(Debug, Default)]
pub struct IdentityBook {
    shared: Option<SharedIdentity>,
    /// The shared address the cluster's replaced, until the service stops: a
    /// node that connects later may still use it.
    replaced: Option<Address>,
    /// Connected nodes, by serial.
    nodes: BTreeMap<String, NodeEntry>,
    /// The node asked for its identity, and when.
    asked: Option<(String, Instant)>,
    /// When a node first reported an identity, for [`SETTLE`].
    first_report: Option<Instant>,
}

/// Why the file couldn't be read or written.
#[derive(Debug, Error)]
pub enum IdentityFileError {
    /// It isn't an identity file this version can read.
    #[error("{0} isn't a valid identity file")]
    Corrupt(PathBuf),
    /// Reading or writing failed.
    #[error(transparent)]
    Io(#[from] io::Error),
}

// =============================================================================
// Helpers
// =============================================================================

/// `IDENTITY_PUSHED` in plain words, for the log and the window.
#[must_use]
pub fn pushed_text(status: u8) -> &'static str {
    match status {
        PUSHED_APPLIED => "stored the shared Bluetooth address and changes to it",
        PUSHED_STORED => "takes the shared Bluetooth address when its Bluetooth is switched on",
        PUSHED_MALFORMED => "refused the shared Bluetooth address (it couldn't store it)",
        PUSHED_BUSY => "is busy pairing; it gets the shared Bluetooth address when that ends",
        _ => "answered the shared Bluetooth address with an unknown status",
    }
}

fn pushed_word(status: u8) -> &'static str {
    match status {
        PUSHED_APPLIED => "applied",
        PUSHED_STORED => "stored",
        PUSHED_MALFORMED => "refused",
        PUSHED_BUSY => "busy",
        _ => "unknown",
    }
}

// =============================================================================
// Public API
// =============================================================================

impl IdentityBook {
    /// Reads the identity from `path`; a missing file is none yet.
    ///
    /// # Errors
    /// [`IdentityFileError::Corrupt`] or an I/O error.
    pub fn load(path: &Path) -> Result<Self, IdentityFileError> {
        match crate::private_files::read(path) {
            Ok(mut bytes) => {
                let shared = Self::decode(&bytes);
                bytes.fill(0);
                std::hint::black_box(&mut bytes);
                let shared = shared.ok_or_else(|| IdentityFileError::Corrupt(path.to_owned()))?;
                Ok(Self {
                    shared: Some(shared),
                    ..Self::default()
                })
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Writes the identity to `path` (owner-only where the system allows).
    /// Nothing is written while there's none.
    ///
    /// # Errors
    /// An I/O error.
    pub fn save(&self, path: &Path) -> Result<(), IdentityFileError> {
        let Some(shared) = &self.shared else {
            return Ok(());
        };
        if let Some(dir) = path.parent() {
            create_dir(dir)?;
        }
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(shared.as_bytes());
        let result = write_private(path, &bytes);
        bytes.fill(0);
        std::hint::black_box(&mut bytes);
        Ok(result?)
    }

    /// Reads the file's bytes; `None` if they aren't an identity file.
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<SharedIdentity> {
        let rest = bytes.strip_prefix(MAGIC)?;
        if rest.len() != IDENTITY_LEN {
            return None;
        }
        SharedIdentity::from_slice(rest)
    }

    /// The shared address, once the service has the identity.
    #[must_use]
    pub fn shared_address(&self) -> Option<Address> {
        self.shared.as_ref().map(SharedIdentity::address)
    }

    /// The Bluetooth address `node` uses, once it has said so.
    #[must_use]
    pub fn active_address(&self, node: &str) -> Option<Address> {
        Some(self.nodes.get(node)?.report?.active)
    }

    /// A node sent `IDENTITY`.
    pub fn report(&mut self, node: &str, report: NodeIdentity, now: Instant) -> Outcome {
        self.first_report.get_or_insert(now);
        let shared = self.shared_address();
        let entry = self.nodes.entry(node.to_owned()).or_default();
        let before = entry.report.replace(report);
        if shared == Some(report.active) && before.is_some_and(|b| b.active != report.active) {
            info!("identity: node {node} now uses the shared Bluetooth address");
        }
        self.evaluate(now)
    }

    /// Time passed: a fresh board's identity is taken once [`SETTLE`] is
    /// over, and an unanswered `IDENTITY_GET` is asked again.
    pub fn tick(&mut self, now: Instant) -> Outcome {
        if self.shared.is_some() || self.nodes.is_empty() {
            return Outcome {
                noticed: self.watch_own(now),
                ..Outcome::default()
            };
        }
        self.evaluate(now)
    }

    /// Finds the nodes that stay on another address than the shared one, or
    /// no longer do. Returns whether either happened just now.
    fn watch_own(&mut self, now: Instant) -> bool {
        let shared = self.shared_address();
        let mut noticed = false;
        for (node, entry) in &mut self.nodes {
            let own = entry
                .report
                .filter(|r| !entry.pushing && shared.is_some_and(|s| s != r.active));
            let Some(report) = own else {
                entry.own_since = None;
                noticed |= std::mem::take(&mut entry.own_address);
                continue;
            };
            let since = *entry.own_since.get_or_insert(now);
            if !entry.own_address && now.saturating_duration_since(since) >= OWN_WAIT {
                entry.own_address = true;
                noticed = true;
                warn!(
                    "identity: node {node} uses its own Bluetooth address {}, not the shared one: devices paired on other nodes can't connect to it",
                    text(&report.active)
                );
            }
        }
        noticed
    }

    /// A node answered `IDENTITY_GET` (`None`: its keys aren't ready).
    pub fn record(
        &mut self,
        node: &str,
        identity: Option<SharedIdentity>,
        now: Instant,
    ) -> Outcome {
        if self.asked.as_ref().is_some_and(|(n, _)| n == node) {
            self.asked = None;
        }
        let Some(identity) = identity else {
            return Outcome::default(); // asked again after an IDENTITY with keys
        };
        if self.shared.is_some() || !self.nodes.contains_key(node) {
            return Outcome::default();
        }
        info!(
            "identity: the shared Bluetooth identity is {} (from node {node}); kept in the secrets folder",
            text(&identity.address())
        );
        self.shared = Some(identity);
        let mut outcome = self.evaluate(now);
        outcome.changed = true;
        outcome
    }

    /// A node answered `IDENTITY_PUSH`.
    pub fn pushed(&mut self, node: &str, status: u8) {
        let Some(entry) = self.nodes.get_mut(node) else {
            return;
        };
        entry.pushing = false;
        entry.status = Some(status);
        entry.retry_after_pair = status == PUSHED_BUSY;
        match status {
            PUSHED_APPLIED | PUSHED_STORED | PUSHED_BUSY => {
                info!("identity: node {node} {}", pushed_text(status));
            }
            _ => warn!(
                "identity: node {node} {} (status {status})",
                pushed_text(status)
            ),
        }
    }

    /// A node's pairing ended: a push it refused as busy goes again.
    pub fn pair_ended(&mut self, node: &str) -> Outcome {
        let mut outcome = Outcome::default();
        if let (Some(shared), Some(entry)) = (&self.shared, self.nodes.get_mut(node)) {
            if entry.retry_after_pair && !entry.pushing {
                entry.retry_after_pair = false;
                entry.pushing = true;
                info!("identity: node {node} finished pairing; sending the shared identity again");
                outcome
                    .sends
                    .push((node.to_owned(), Message::IdentityPush(shared.clone())));
            }
        }
        outcome
    }

    /// The owner chose "Use the shared identity" for a node with pairings of
    /// its own.
    ///
    /// # Errors
    /// [`UseError`] says why it isn't sent.
    pub fn use_shared(&mut self, node: &str) -> Result<Outcome, UseError> {
        let shared = self.shared.as_ref().ok_or(UseError::NoShared)?;
        let entry = self.nodes.get_mut(node).ok_or(UseError::NotReported)?;
        let report = entry.report.ok_or(UseError::NotReported)?;
        if report.active == shared.address() {
            return Err(UseError::AlreadyShared);
        }
        if entry.pushing {
            return Err(UseError::Pushing);
        }
        entry.pushing = true;
        entry.retry_after_pair = false;
        entry.status = None;
        Ok(Outcome {
            sends: vec![(node.to_owned(), Message::IdentityPush(shared.clone()))],
            ..Outcome::default()
        })
    }

    /// An identity from a pairings file (docs/gui-plan.md §9, "Export and
    /// import pairings"): taken only while the service has none, so nodes
    /// are never switched silently. Returns what taking it asks (pushes to
    /// nodes with no bonds of their own), or `None` if the service kept its
    /// own.
    pub fn adopt(&mut self, identity: SharedIdentity, now: Instant) -> Option<Outcome> {
        if self.shared.is_some() {
            return None;
        }
        info!(
            "identity: the shared Bluetooth identity is {} (from a pairings file); kept in the secrets folder",
            text(&identity.address())
        );
        self.shared = Some(identity);
        self.asked = None;
        let mut outcome = self.evaluate(now);
        outcome.changed = true;
        Some(outcome)
    }

    /// The cluster's identity, in place of this service's own if it has one.
    /// Returns what that asks (pushes to the nodes that used the replaced one
    /// and to those with no bonds), or `None` if it's the one already here.
    pub fn replace(&mut self, identity: SharedIdentity, now: Instant) -> Option<Outcome> {
        if self.shared.as_ref() == Some(&identity) {
            return None;
        }
        let before = self.shared_address();
        info!(
            "identity: the shared Bluetooth identity is {} (the cluster's), in place of {}; kept in the secrets folder",
            text(&identity.address()),
            before.as_ref().map_or_else(|| "none".into(), text)
        );
        self.shared = Some(identity);
        self.replaced = before;
        self.asked = None;
        for entry in self.nodes.values_mut() {
            entry.auto_pushed = false;
            entry.retry_after_pair = false;
        }
        let mut outcome = self.evaluate(now);
        outcome.changed = true;
        Some(outcome)
    }

    /// The whole shared identity, keys included: only for a pairings file.
    #[must_use]
    pub fn shared(&self) -> Option<&SharedIdentity> {
        self.shared.as_ref()
    }

    /// A node's session ended.
    pub fn gone(&mut self, node: &str) {
        self.nodes.remove(node);
        if self.asked.as_ref().is_some_and(|(n, _)| n == node) {
            self.asked = None;
        }
    }

    /// A node's `identity` for the window: its address, whether it's the
    /// shared one (`null` while the service has none), its bond count and
    /// the last push's outcome. `Null` for a node that never reported one.
    #[must_use]
    pub fn json(&self, node: &str) -> Value {
        let Some(entry) = self.nodes.get(node) else {
            return Value::Null;
        };
        let Some(report) = entry.report else {
            return Value::Null;
        };
        let shared = self.shared_address().map(|a| a == report.active);
        json!({
            "address": text(&report.active),
            "factory": text(&report.factory),
            "shared": shared,
            "own_address": entry.own_address,
            "imported": report.flags & FLAG_IMPORTED != 0,
            "keys_ready": report.flags & FLAG_KEYS != 0,
            "own_bonds": report.bonds,
            "pushing": entry.pushing,
            "push": entry.status.map(|s| json!({
                "status": pushed_word(s),
                "text": pushed_text(s),
            })),
        })
    }
}

// =============================================================================
// Helpers: choosing and pushing
// =============================================================================

impl IdentityBook {
    /// Asks for the identity if the service has none, else pushes it to
    /// nodes that need it and have no bonds or used the replaced one.
    fn evaluate(&mut self, now: Instant) -> Outcome {
        let mut outcome = Outcome::default();
        let Some(shared) = &self.shared else {
            if let Some(node) = self.source(now) {
                info!("identity: asking node {node} for the shared Bluetooth identity");
                self.asked = Some((node.clone(), now));
                outcome.sends.push((node, Message::IdentityGet));
            }
            return outcome;
        };
        let address = shared.address();
        let replaced = self.replaced;
        for (node, entry) in &mut self.nodes {
            let Some(report) = entry.report else {
                continue;
            };
            let follows = replaced == Some(report.active);
            if report.active == address
                || (report.bonds > 0 && !follows)
                || entry.pushing
                || entry.auto_pushed
                || entry.retry_after_pair
            {
                continue;
            }
            info!(
                "identity: node {node} uses {} and {}; giving it the shared identity {}",
                text(&report.active),
                if follows {
                    "that was the shared address"
                } else {
                    "has no pairings"
                },
                text(&address)
            );
            entry.pushing = true;
            entry.auto_pushed = true;
            outcome
                .sends
                .push((node.clone(), Message::IdentityPush(shared.clone())));
        }
        outcome
    }

    /// The node to take the identity from now, if any (see the module
    /// notes), unless one was asked recently.
    fn source(&self, now: Instant) -> Option<String> {
        if let Some((node, at)) = &self.asked {
            if self.nodes.contains_key(node) && now.saturating_duration_since(*at) < GET_RETRY {
                return None;
            }
        }
        let reports: Vec<(&String, NodeIdentity)> = self
            .nodes
            .iter()
            .filter_map(|(n, e)| e.report.map(|r| (n, r)))
            .collect();
        let sharers = |active: Address| reports.iter().filter(|(_, r)| r.active == active).count();
        let (node, report, sharing) = reports
            .iter()
            .filter(|(_, r)| r.flags & FLAG_KEYS != 0)
            .map(|(n, r)| (*n, *r, sharers(r.active)))
            .max_by_key(|(n, r, sharing)| {
                (
                    *sharing,
                    r.flags & FLAG_IMPORTED != 0,
                    r.bonds > 0,
                    r.bonds,
                    std::cmp::Reverse((*n).clone()),
                )
            })?;
        let strong = sharing >= 2 || report.flags & FLAG_IMPORTED != 0 || report.bonds > 0;
        let settled = self
            .first_report
            .is_some_and(|at| now.saturating_duration_since(at) >= SETTLE);
        (strong || settled).then(|| node.clone())
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use std::fs;

    const A1: Address = [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1];
    const A9: Address = [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA9];
    const C1: Address = [0x28, 0xCD, 0xC1, 0x1A, 0x00, 0xC1];

    fn report(active: Address, factory: Address, flags: u8, bonds: u8) -> NodeIdentity {
        NodeIdentity {
            active,
            factory,
            flags,
            bonds,
        }
    }

    fn identity(address: Address) -> SharedIdentity {
        let mut bytes = [0x77; IDENTITY_LEN];
        bytes[..6].copy_from_slice(&address);
        SharedIdentity::from_bytes(bytes)
    }

    fn sends(outcome: &Outcome) -> Vec<(String, u8)> {
        outcome
            .sends
            .iter()
            .map(|(n, m)| (n.clone(), m.kind()))
            .collect()
    }

    const GET: u8 = 0x47;
    const PUSH: u8 = 0x49;

    #[test]
    fn todays_nodes_give_the_address_they_share() {
        // A uses its factory address and has bonds; B imported A's.
        let now = Instant::now();
        let mut book = IdentityBook::default();
        let a = book.report("A", report(A1, A1, FLAG_KEYS, 4), now);
        assert_eq!(
            sends(&a),
            vec![("A".into(), GET)],
            "A has bonds: asked at once"
        );
        let b = book.report("B", report(A1, A9, FLAG_KEYS | FLAG_IMPORTED, 4), now);
        assert!(b.sends.is_empty(), "already asked A");
        let stored = book.record("A", Some(identity(A1)), now);
        assert!(stored.changed);
        assert!(stored.sends.is_empty(), "both use it already");
        assert_eq!(book.shared_address(), Some(A1));
        assert_eq!(book.json("B")["shared"], true);
        assert_eq!(book.json("B")["address"], "28:CD:C1:00:00:A1");

        // B first, on its own: imported, so asked at once, and its record is A1.
        let mut book = IdentityBook::default();
        let b = book.report("B", report(A1, A9, FLAG_KEYS | FLAG_IMPORTED, 2), now);
        assert_eq!(sends(&b), vec![("B".into(), GET)]);
        book.record("B", Some(identity(A1)), now);
        assert_eq!(book.shared_address(), Some(A1));
    }

    #[test]
    fn the_address_most_nodes_share_wins() {
        // C (bonds, own address) against A and B, which share A1.
        let now = Instant::now();
        let mut book = IdentityBook::default();
        book.nodes.insert(
            "C".into(),
            NodeEntry {
                report: Some(report(C1, C1, FLAG_KEYS, 9)),
                ..NodeEntry::default()
            },
        );
        book.nodes.insert(
            "A".into(),
            NodeEntry {
                report: Some(report(A1, A1, FLAG_KEYS, 0)),
                ..NodeEntry::default()
            },
        );
        let outcome = book.report("B", report(A1, A9, FLAG_KEYS, 0), now);
        assert_eq!(sends(&outcome), vec![("A".into(), GET)]);
    }

    #[test]
    fn a_fresh_board_alone_waits_and_keys_must_be_ready() {
        let t0 = Instant::now();
        let mut book = IdentityBook::default();
        assert!(book.report("N", report(C1, C1, 0, 0), t0).sends.is_empty());
        assert!(book.tick(t0 + SETTLE).sends.is_empty(), "no keys yet");
        assert!(book
            .report("N", report(C1, C1, FLAG_KEYS, 0), t0)
            .sends
            .is_empty());
        assert_eq!(
            sends(&book.tick(t0 + SETTLE)),
            vec![("N".into(), GET)],
            "taken after the settle time"
        );
        // Keys not ready after all: nothing kept; asked again later.
        assert!(!book.record("N", None, t0 + SETTLE).changed);
        assert_eq!(sends(&book.tick(t0 + SETTLE)), vec![("N".into(), GET)]);
        // Unanswered: asked again after a while, not on every tick.
        assert!(book
            .tick(t0 + SETTLE + Duration::from_secs(1))
            .sends
            .is_empty());
        assert_eq!(
            sends(&book.tick(t0 + SETTLE + GET_RETRY)),
            vec![("N".into(), GET)]
        );
    }

    #[test]
    fn only_bondless_nodes_get_it_automatically() {
        let now = Instant::now();
        let mut book = IdentityBook {
            shared: Some(identity(A1)),
            ..IdentityBook::default()
        };
        // A new node with its own address and no pairings: pushed, once.
        let new = book.report("N", report(C1, C1, FLAG_KEYS, 0), now);
        assert_eq!(sends(&new), vec![("N".into(), PUSH)]);
        assert_eq!(book.json("N")["pushing"], true);
        assert!(book
            .report("N", report(C1, C1, FLAG_KEYS, 0), now)
            .sends
            .is_empty());
        book.pushed("N", PUSHED_APPLIED);
        assert!(book
            .report("N", report(C1, C1, FLAG_KEYS, 3), now)
            .sends
            .is_empty());
        let json = book.report("N", report(A1, C1, FLAG_KEYS | FLAG_IMPORTED, 3), now);
        assert!(json.sends.is_empty());
        assert_eq!(book.json("N")["shared"], true);
        assert_eq!(book.json("N")["push"]["status"], "applied");

        // One with pairings of its own: left for the owner.
        let own = book.report("P", report(C1, C1, FLAG_KEYS, 2), now);
        assert!(own.sends.is_empty());
        let shown = book.json("P");
        assert_eq!(shown["shared"], false);
        assert_eq!(shown["own_bonds"], 2);
        assert_eq!(book.use_shared("Q").unwrap_err(), UseError::NotReported);
        assert_eq!(
            sends(&book.use_shared("P").unwrap()),
            vec![("P".into(), PUSH)]
        );
        assert_eq!(book.use_shared("P").unwrap_err(), UseError::Pushing);
        // Busy pairing: sent again when the pairing ends.
        book.pushed("P", PUSHED_BUSY);
        assert_eq!(book.json("P")["push"]["status"], "busy");
        assert_eq!(sends(&book.pair_ended("P")), vec![("P".into(), PUSH)]);
        assert!(book.pair_ended("P").sends.is_empty());
        book.pushed("P", PUSHED_STORED);
        book.report("P", report(A1, C1, FLAG_KEYS | FLAG_IMPORTED, 2), now);
        assert_eq!(book.use_shared("P").unwrap_err(), UseError::AlreadyShared);
        book.gone("P");
        assert_eq!(book.json("P"), Value::Null);

        // Without the identity, nothing to give.
        let mut empty = IdentityBook::default();
        assert_eq!(empty.use_shared("P").unwrap_err(), UseError::NoShared);
    }

    #[test]
    fn a_node_that_stays_on_its_own_address_is_noticed() {
        let t0 = Instant::now();
        let mut book = IdentityBook {
            shared: Some(identity(A1)),
            ..IdentityBook::default()
        };
        // A software node starts on its adapter's address and changes it.
        let own = report(C1, C1, FLAG_KEYS | FLAG_IMPORTED, 4);
        let shared = report(A1, C1, FLAG_KEYS | FLAG_IMPORTED, 4);
        book.report("S", own, t0);
        assert!(!book.tick(t0).noticed);
        book.report("S", shared, t0 + Duration::from_secs(3));
        assert!(!book.tick(t0 + OWN_WAIT).noticed, "it changed in time");

        // The change fails: said once, and shown until it's put right.
        book.report("S", own, t0);
        assert!(!book.tick(t0).noticed);
        assert_eq!(book.json("S")["own_address"], false);
        assert!(book.tick(t0 + OWN_WAIT).noticed);
        assert!(!book.tick(t0 + OWN_WAIT * 2).noticed, "only once");
        assert_eq!(book.json("S")["own_address"], true);

        // Pushed again: the wait starts over, whatever the node answers.
        let t1 = t0 + OWN_WAIT * 2;
        book.use_shared("S").unwrap();
        assert!(book.tick(t1).noticed);
        book.pushed("S", PUSHED_APPLIED);
        assert!(!book.tick(t1).noticed);
        assert_eq!(book.json("S")["own_address"], false);
        assert!(book.tick(t1 + OWN_WAIT).noticed, "it still didn't change");
        book.report("S", shared, t1 + OWN_WAIT);
        assert!(book.tick(t1 + OWN_WAIT).noticed);
        assert_eq!(book.json("S")["own_address"], false);
    }

    #[test]
    fn the_clusters_identity_replaces_this_ones_on_its_nodes() {
        let now = Instant::now();
        let mut book = IdentityBook {
            shared: Some(identity(C1)),
            ..IdentityBook::default()
        };
        // N gave the shared identity and has bonds; P has an address of its own.
        book.report("N", report(C1, C1, FLAG_KEYS, 6), now);
        book.report("P", report(A9, A9, FLAG_KEYS, 2), now);
        let outcome = book.replace(identity(A1), now).unwrap();
        assert!(outcome.changed, "the file is written");
        assert_eq!(
            sends(&outcome),
            vec![("N".into(), PUSH)],
            "P is left for the owner"
        );
        assert_eq!(book.shared_address(), Some(A1));
        assert!(
            book.replace(identity(A1), now).is_none(),
            "nothing to do twice"
        );

        // A node that was away still follows when it connects.
        let late = book.report("L", report(C1, C1, FLAG_KEYS, 6), now);
        assert_eq!(sends(&late), vec![("L".into(), PUSH)]);
    }

    #[test]
    fn the_file_round_trips_and_hides_keys() {
        let dir = std::env::temp_dir().join(format!("blueteeth-identity-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join(IDENTITY_FILE);
        assert!(IdentityBook::load(&path)
            .unwrap()
            .shared_address()
            .is_none());
        IdentityBook::default().save(&path).unwrap();
        assert!(!path.exists(), "nothing to write yet");
        let book = IdentityBook {
            shared: Some(identity(A1)),
            ..IdentityBook::default()
        };
        book.save(&path).unwrap();
        let bytes = fs::read(&path).unwrap();
        assert_eq!(bytes.len(), 4 + IDENTITY_LEN);
        let again = IdentityBook::load(&path).unwrap();
        assert_eq!(again.shared, book.shared);
        assert!(!format!("{again:?}").contains("77"), "no key in Debug");
        fs::write(&path, b"RMI1short").unwrap();
        assert!(matches!(
            IdentityBook::load(&path),
            Err(IdentityFileError::Corrupt(_))
        ));
        let _ = fs::remove_dir_all(&dir);
    }
}
