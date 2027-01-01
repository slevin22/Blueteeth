//! Shared state between the servers of a cluster (docs/clustering.md,
//! "Sharing: how it works"). No database: a table of items, each a key, a
//! JSON value (or a deleted marker) and a stamp from a hybrid logical clock.
//! For each item the higher stamp wins, so every server that has seen the
//! same changes holds the same table, whatever order they came in.
//!
//! - [`Stamp`] and [`Clock`]: the hybrid logical clock.
//! - [`Table`]: the items; [`Table::set`] and [`Table::delete`] make local
//!   changes, [`Table::apply`] takes one from another server, and
//!   [`Table::digest`], [`Table::index`] and [`Table::wanted`] are the
//!   catch-up comparison (`SHARE_DIGEST`, `SHARE_INDEX`, `SHARE_FETCH`).
//! - [`Table::set_fields`]: stamps what changed in a document edited here.
//! - [`flatten`] and [`unflatten`]: a JSON document (the settings file) as
//!   one item per field, and back.
//! - [`Table::load`] and [`Table::save`]: `shared.json` in the data folder,
//!   and secret items in `shared-secrets.json` in the secrets folder.
//!
//! - [`Session`]: one link's side of the exchange: what to answer each
//!   share message with, and which changes were taken (to pass on).
//!
//! Exceptions to "higher stamp wins" ([`Table::apply`]): a disabled key
//! slot stays disabled until refilled with a new key, and a removed member
//! stays removed until it joins again (a new join id).

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, ErrorKind};
use std::path::Path;

use log::warn;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub use crate::fields::{flatten, unflatten, Fields};
use crate::private_files;
use crate::tunnel::frame::MAX_PAYLOAD;
use crate::tunnel::message::{kind, Message, ShareBody};

// =============================================================================
// Constants
// =============================================================================

/// The sharing version every share message carries.
pub const SHARE_VERSION: u8 = 1;
/// Deleted markers are dropped this long after their stamp (90 days).
pub const MARKER_LIFETIME_MS: u64 = 90 * 24 * 60 * 60 * 1000;
/// The shared file in the data folder.
pub const SHARED_FILE: &str = "shared.json";
/// The secret items' file in the secrets folder.
pub const SECRETS_FILE: &str = "shared-secrets.json";
/// Key prefix of the slot table's entries (`slots/<n>`).
pub const SLOT_PREFIX: &str = "slots/";
/// Key prefix of the member list's entries (`members/<id>`).
pub const MEMBER_PREFIX: &str = "members/";
/// Key prefix of the cluster's known nodes (`nodes/<serial>`).
pub const NODE_PREFIX: &str = "nodes/";
/// Key prefix of the shared pairings (`secret/bonds/<address>`).
pub const BOND_PREFIX: &str = "secret/bonds/";
/// The shared Bluetooth identity's items (`computers::sharing`).
pub const IDENTITY_KEYS: [&str; 2] = ["secret/shared_identity", "secret/identity"];
/// Key prefix of secret items (pairings, the shared Bluetooth identity):
/// saved to [`SECRETS_FILE`], never logged.
pub const SECRET_PREFIX: &str = "secret/";
/// The most a share message's body may be once its parts are joined (a
/// large cluster's table is tens of KB).
pub const MAX_BODY: usize = 4 * 1024 * 1024;
/// The body bytes in one part: the frame's payload less version and flags.
const PART_BODY: usize = MAX_PAYLOAD - 2;

// =============================================================================
// Types
// =============================================================================

/// When and where a change was made: wall time in ms, a counter for changes
/// in the same ms, and the server's id. Ordered in that order, so every
/// server picks the same winner.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Stamp {
    /// Milliseconds since 1970 (or later, if a clock seen was ahead).
    pub ms: u64,
    /// Changes within the same `ms`.
    pub counter: u32,
    /// The server that made the change.
    pub server: String,
}

/// A hybrid logical clock: stamps follow wall time, but never go backwards
/// and always sort after every stamp seen ([`Clock::observe`]).
#[derive(Debug, Clone)]
pub struct Clock {
    server: String,
    ms: u64,
    counter: u32,
}

/// One item: its value (`None`: a deleted marker) and its stamp.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    /// The value; `None` once deleted.
    pub value: Option<Value>,
    /// The change that set it.
    pub stamp: Stamp,
}

/// A change as sent between servers (`SHARE_CHANGES`, `SHARE_FETCH`'s
/// answer): the key, and the item it now holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    /// The item's key, such as `devices/58:2F:40:00:00:D3/name`.
    pub key: String,
    /// Its value and stamp.
    #[serde(flatten)]
    pub item: Item,
}

/// What [`Table::apply`] did with a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applied {
    /// Newer than what was held: taken (pass it on).
    Taken,
    /// Already held, or older: nothing to do.
    Stale,
    /// Refused by a rule: a disabled slot or a removed member.
    Refused,
}

/// The shared items, by key.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Table {
    items: BTreeMap<String, Item>,
    /// This computer's settings may lack something the table has: they are
    /// still to be written from it, and what differs is no edit made here.
    pub(crate) unapplied: bool,
}

/// Why a server holds back its own data and takes the cluster's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Adopting {
    /// It joined a cluster: its own per-server values and pairings stay.
    Join,
    /// It is in the cluster already but lost its table: everything there is
    /// newer than what it has.
    Recover,
}

/// What the files hold: the sharing version, the items, and whether the
/// cluster's data is still to be taken (`shared.json` only; left out by, and
/// unknown to, versions before it).
#[derive(Debug, Serialize, Deserialize)]
struct File {
    version: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    adopting: Option<Adopting>,
    /// [`Table::unapplied`].
    #[serde(default)]
    unapplied: bool,
    items: BTreeMap<String, Item>,
}

/// [`File`] as it's written, borrowing the items.
#[derive(Serialize)]
struct FileOut<'a> {
    version: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    adopting: Option<Adopting>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    unapplied: bool,
    items: BTreeMap<&'a str, &'a Item>,
}

/// What [`Table::save`] last wrote, so a file that would be the same isn't
/// written again: the SHA-256 of `shared.json` and of `shared-secrets.json`.
/// Then which of them is there but couldn't be read: that one is left alone.
#[derive(Debug, Default, PartialEq)]
pub struct Written([Option<[u8; 32]>; 2], [bool; 2]);

/// What [`Table::load`] found.
#[derive(Debug, Default, PartialEq)]
pub struct Loaded {
    /// The items.
    pub table: Table,
    /// The cluster's data was still to be taken when it was saved.
    pub adopting: Option<Adopting>,
    /// Both files were there: the table is whole.
    pub complete: bool,
    /// What is in the files, for [`Table::save`].
    pub written: Written,
}

// =============================================================================
// Public API: the clock
// =============================================================================

impl Clock {
    /// A clock for `server`, starting at nothing seen.
    #[must_use]
    pub fn new(server: &str) -> Self {
        Self {
            server: server.to_owned(),
            ms: 0,
            counter: 0,
        }
    }

    /// The server this clock stamps for.
    #[must_use]
    pub fn server(&self) -> &str {
        &self.server
    }

    /// A new stamp at wall time `now_ms`: later than every stamp made or seen.
    pub fn stamp(&mut self, now_ms: u64) -> Stamp {
        if now_ms > self.ms {
            self.ms = now_ms;
            self.counter = 0;
        } else {
            self.counter = self.counter.saturating_add(1);
            if self.counter == u32::MAX {
                self.ms = self.ms.saturating_add(1);
                self.counter = 0;
            }
        }
        Stamp {
            ms: self.ms,
            counter: self.counter,
            server: self.server.clone(),
        }
    }

    /// Notes a stamp from another server: the next stamp made sorts after it.
    pub fn observe(&mut self, seen: &Stamp) {
        if (seen.ms, seen.counter) > (self.ms, self.counter) {
            self.ms = seen.ms;
            self.counter = seen.counter;
        }
    }
}

/// How far ahead of this server's clock a received stamp may be (a day:
/// clocks that are wrong by more need fixing anyway).
pub(crate) const MAX_AHEAD_MS: u64 = 24 * 60 * 60 * 1000;

/// Wall time now in ms since 1970 (0 if the clock is before 1970).
#[must_use]
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

// =============================================================================
// Public API: the table
// =============================================================================

impl Table {
    /// An empty table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The item under `key` (deleted markers too).
    #[must_use]
    pub fn item(&self, key: &str) -> Option<&Item> {
        self.items.get(key)
    }

    /// The value under `key`; `None` if there is none or it was deleted.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.items.get(key)?.value.as_ref()
    }

    /// How many items, deleted markers included.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether there are no items at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Every live (not deleted) value whose key starts with `prefix`, the
    /// prefix taken off.
    pub fn live_under<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = (&'a str, &'a Value)> {
        self.items
            .range(prefix.to_owned()..)
            .take_while(move |(k, _)| k.starts_with(prefix))
            .filter_map(move |(k, item)| Some((&k[prefix.len()..], item.value.as_ref()?)))
    }

    /// Every deleted marker whose key starts with `prefix`, the prefix taken
    /// off, with the time (Unix ms) of the stamp that deleted it.
    pub fn deleted_under<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = (&'a str, u64)> {
        self.items
            .range(prefix.to_owned()..)
            .take_while(move |(k, _)| k.starts_with(prefix))
            .filter(|(_, item)| item.value.is_none())
            .map(move |(k, item)| (&k[prefix.len()..], item.stamp.ms))
    }

    /// Sets `key` to `value` here, stamped now: the change to send on.
    /// Setting a value that's already there makes no change (`None`). Null
    /// deletes: it travels as the deleted marker, so it can't be a value.
    pub fn set(&mut self, key: &str, value: Value, clock: &mut Clock, now: u64) -> Option<Change> {
        if value.is_null() {
            return self.delete(key, clock, now);
        }
        if self.get(key) == Some(&value) {
            return None;
        }
        Some(self.put(key, Some(value), clock, now))
    }

    /// Deletes `key` here, stamped now (a deleted marker stays, §Deletions):
    /// the change to send on. `None` if there's nothing to delete.
    pub fn delete(&mut self, key: &str, clock: &mut Clock, now: u64) -> Option<Change> {
        self.get(key)?;
        Some(self.put(key, None, clock, now))
    }

    fn put(&mut self, key: &str, value: Option<Value>, clock: &mut Clock, now: u64) -> Change {
        if let Some(held) = self.items.get(key) {
            clock.observe(&held.stamp);
        }
        let item = Item {
            value,
            stamp: clock.stamp(now),
        };
        self.items.insert(key.to_owned(), item.clone());
        Change {
            key: key.to_owned(),
            item,
        }
    }

    /// Takes a change from another server if its stamp is higher than the
    /// one held and no rule refuses it. The clock observes it either way.
    pub fn apply(&mut self, change: &Change, clock: &mut Clock) -> Applied {
        // A stamp far ahead of this clock could never be replaced (and would
        // drag every later stamp with it): refused.
        if change.item.stamp.ms > now_ms().max(clock.ms).saturating_add(MAX_AHEAD_MS) {
            return Applied::Refused;
        }
        clock.observe(&change.item.stamp);
        let held = self.items.get(&change.key);
        if held.is_some_and(|held| held.stamp >= change.item.stamp) {
            return Applied::Stale;
        }
        // Nothing here to delete, and a marker this old was dropped here:
        // taking it back from a server that still has it would keep it for good.
        if held.is_none() && change.item.expired(now_ms()) {
            return Applied::Stale;
        }
        if let Some(held) = held.and_then(|h| h.value.as_ref()) {
            if refused(&change.key, held, change.item.value.as_ref()) {
                return Applied::Refused;
            }
        }
        self.items.insert(change.key.clone(), change.item.clone());
        Applied::Taken
    }

    /// A fingerprint of the whole table (every key and stamp, not values):
    /// equal digests, nothing to catch up. Without the markers that have
    /// expired: one server drops them before another.
    #[must_use]
    pub fn digest(&self) -> [u8; 32] {
        self.digest_of(|_| true)
    }

    /// [`Table::digest`] of what a client may read ([`client_may_read`]):
    /// what a server and a client compare.
    #[must_use]
    pub fn client_digest(&self) -> [u8; 32] {
        self.digest_of(client_may_read)
    }

    fn digest_of(&self, part: impl Fn(&str) -> bool) -> [u8; 32] {
        let mut hash = Sha256::new();
        let now = now_ms();
        let counted = |(key, item): &(&String, &Item)| part(key) && !item.expired(now);
        for (key, item) in self.items.iter().filter(counted) {
            for part in [key.as_bytes(), item.stamp.server.as_bytes()] {
                hash.update((part.len() as u64).to_le_bytes());
                hash.update(part);
            }
            hash.update(item.stamp.ms.to_le_bytes());
            hash.update(item.stamp.counter.to_le_bytes());
        }
        hash.finalize().into()
    }

    /// Every key with its stamp (`SHARE_INDEX`).
    #[must_use]
    pub fn index(&self) -> Vec<(String, Stamp)> {
        self.items
            .iter()
            .map(|(k, item)| (k.clone(), item.stamp.clone()))
            .collect()
    }

    /// Drops what a client may not read ([`client_may_read`]), without a
    /// marker: only this copy goes. Whether there was any.
    pub fn drop_unreadable(&mut self) -> bool {
        let before = self.items.len();
        self.items.retain(|key, _| client_may_read(key));
        before != self.items.len()
    }

    /// The keys of another server's index whose stamp is higher than this
    /// table's, or that this table lacks: what to ask it for (`SHARE_FETCH`).
    #[must_use]
    pub fn wanted(&self, theirs: &[(String, Stamp)]) -> Vec<String> {
        theirs
            .iter()
            .filter(|(key, stamp)| self.items.get(key).is_none_or(|held| held.stamp < *stamp))
            .map(|(key, _)| key.clone())
            .collect()
    }

    /// The items under `keys` that are held, as changes (the answer to a
    /// `SHARE_FETCH`).
    #[must_use]
    pub fn changes_for(&self, keys: &[String]) -> Vec<Change> {
        keys.iter()
            .filter_map(|key| {
                Some(Change {
                    key: key.clone(),
                    item: self.items.get(key)?.clone(),
                })
            })
            .collect()
    }

    /// Drops deleted markers older than [`MARKER_LIFETIME_MS`] at `now` that
    /// every other server has had: `in_step` is the last time all of them held
    /// the same table as this one. One that has been away longer may still have
    /// the item, and would bring it back. Returns how many went.
    pub fn prune(&mut self, now: u64, in_step: u64) -> usize {
        let before = self.items.len();
        self.items
            .retain(|_, item| !item.expired(now) || item.stamp.ms >= in_step);
        before - self.items.len()
    }

    /// Stamps what changed in a document since it was last looked at: `seen`
    /// are its fields then, `fields` now. A field not touched since is left to
    /// the table, whatever it holds: a value this server couldn't apply, or a
    /// field it doesn't know, is not an edit made here.
    pub fn set_fields(
        &mut self,
        seen: &Fields,
        fields: &Fields,
        clock: &mut Clock,
        now: u64,
    ) -> Vec<Change> {
        let mut changes: Vec<Change> = fields
            .iter()
            .filter(|(key, value)| seen.get(*key) != Some(value))
            .filter_map(|(key, value)| self.set(key, value.clone(), clock, now))
            .collect();
        let gone = seen.keys().filter(|key| !fields.contains_key(*key));
        changes.extend(gone.filter_map(|key| self.delete(key, clock, now)));
        changes
    }

    /// The live items under `prefix` as one document (see [`unflatten`]).
    #[must_use]
    pub fn document(&self, prefix: &str) -> Value {
        unflatten(self.live_under(prefix))
    }

    /// Reads the table from `shared.json` in `data_dir` and
    /// `shared-secrets.json` in `secrets_dir`. Missing files are an empty
    /// table; a file with a newer sharing version is still read (unknown
    /// items are kept as they are). One that isn't valid is set aside; one
    /// that can't be read, after a few tries, is never written over.
    #[must_use]
    pub fn load(data_dir: &Path, secrets_dir: &Path) -> Loaded {
        let mut loaded = Loaded {
            complete: true,
            ..Loaded::default()
        };
        let files = [(data_dir, SHARED_FILE), (secrets_dir, SECRETS_FILE)];
        for (n, (dir, name)) in files.into_iter().enumerate() {
            let path = dir.join(name);
            match read_file(&path) {
                Ok(Some(file)) => {
                    loaded.adopting = loaded.adopting.or(file.adopting);
                    loaded.table.unapplied |= file.unapplied;
                    loaded.table.items.extend(file.items);
                    continue;
                }
                Ok(None) => {}
                Err(e) if e.kind() == ErrorKind::InvalidData => {
                    warn!("sharing: {name} isn't valid ({e}); starting it afresh");
                    match private_files::keep_aside(&path) {
                        Ok(Some(aside)) => warn!("sharing: {name} kept as {}", aside.display()),
                        Ok(None) => {}
                        Err(e) => warn!("sharing: can't keep {name} aside: {e}"),
                    }
                }
                Err(e) => {
                    warn!("sharing: can't read {name} ({e}); it is left as it is");
                    loaded.written.1[n] = true;
                }
            }
            loaded.complete = false;
        }
        loaded
    }

    /// Writes the table: secret items ([`SECRET_PREFIX`]) to
    /// `shared-secrets.json` in `secrets_dir`, the rest and `adopting` to
    /// `shared.json` in `data_dir`, each through a temporary file renamed over
    /// the old one, and only if it is another than `written` says or is gone.
    ///
    /// # Errors
    /// Any I/O error.
    pub fn save(
        &self,
        data_dir: &Path,
        secrets_dir: &Path,
        adopting: Option<Adopting>,
        written: &mut Written,
    ) -> io::Result<()> {
        let (secret, shared): (BTreeMap<_, _>, BTreeMap<_, _>) = self
            .items
            .iter()
            .map(|(k, v)| (k.as_str(), v))
            .partition(|(k, _)| k.starts_with(SECRET_PREFIX));
        let files = [
            (data_dir, SHARED_FILE, shared, adopting),
            (secrets_dir, SECRETS_FILE, secret, None),
        ];
        let Written(prints, unread) = written;
        for (n, (dir, name, items, adopting)) in files.into_iter().enumerate() {
            if unread[n] {
                continue;
            }
            let written = &mut prints[n];
            let file = FileOut {
                version: SHARE_VERSION,
                adopting,
                unapplied: self.unapplied && name == SHARED_FILE,
                items,
            };
            let mut bytes = serde_json::to_vec_pretty(&file).map_err(io::Error::other)?;
            let print: [u8; 32] = Sha256::digest(&bytes).into();
            let path = dir.join(name);
            if *written != Some(print) || !path.exists() {
                private_files::create_dir(dir)?;
                private_files::write_private(&path, &bytes)?;
                *written = Some(print);
            }
            bytes.zeroize_now(); // it may hold keys
        }
        Ok(())
    }
}

impl Item {
    /// Whether this is a deleted marker past its lifetime at `now`.
    fn expired(&self, now: u64) -> bool {
        self.value.is_none() && now.saturating_sub(self.stamp.ms) >= MARKER_LIFETIME_MS
    }
}

/// One of the table's files; `None` if it isn't there. Tried a few times:
/// another program may have it open for a moment.
fn read_file(path: &Path) -> io::Result<Option<File>> {
    let mut tries = 0;
    let bytes = loop {
        match private_files::read(path) {
            Ok(bytes) => break bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) if e.kind() == ErrorKind::InvalidData || tries == 5 => return Err(e),
            Err(_) => tries += 1,
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    };
    serde_json::from_slice(&bytes).map(Some).map_err(|e| {
        // Never the contents: the secrets file holds keys.
        io::Error::new(ErrorKind::InvalidData, e.classify_name())
    })
}

/// Short name of a serde_json error's kind, for messages that mustn't quote
/// the file.
trait ClassifyName {
    fn classify_name(&self) -> &'static str;
}

impl ClassifyName for serde_json::Error {
    fn classify_name(&self) -> &'static str {
        match self.classify() {
            serde_json::error::Category::Io => "can't be read",
            serde_json::error::Category::Syntax => "isn't valid JSON",
            serde_json::error::Category::Data => "doesn't have the expected layout",
            serde_json::error::Category::Eof => "is cut short",
        }
    }
}

/// Whether a rule refuses replacing `held` under `key` with `incoming`
/// (docs/clustering.md, "Exceptions to newest wins").
/// The signing key fingerprint of a slot item (hex): worked out from its
/// `signing` key when it has one, never taken from what the sender wrote.
fn signing_print(value: &Value) -> Option<String> {
    if let Some(signing) = value.get("signing").and_then(Value::as_str) {
        let bytes: Option<Vec<u8>> = (0..signing.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(signing.get(i..i + 2)?, 16).ok())
            .collect();
        let digest = Sha256::digest(bytes?);
        return Some(digest[..8].iter().map(|b| format!("{b:02x}")).collect());
    }
    value
        .get("signing_fingerprint")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
}

fn refused(key: &str, held: &Value, incoming: Option<&Value>) -> bool {
    if key.starts_with(SLOT_PREFIX) {
        // A disabled slot stays disabled until refilled with a new key.
        return held.get("state").and_then(Value::as_str) == Some("disabled")
            && incoming.is_none_or(|v| {
                v.get("state").and_then(Value::as_str) != Some("disabled")
                    && signing_print(v).is_none_or(|p| Some(p) == signing_print(held))
            });
    }
    if key.starts_with(MEMBER_PREFIX) {
        // A removed member stays removed until it joins again (a new join id).
        return held.get("removed").and_then(Value::as_bool) == Some(true)
            && incoming.is_none_or(|v| {
                v.get("removed").and_then(Value::as_bool) != Some(true)
                    && v.get("join") == held.get("join")
            });
    }
    false
}

// =============================================================================
// Public API: one link's exchange
// =============================================================================

/// A share message, whole (its parts joined).
#[derive(Debug, Clone, PartialEq)]
pub enum Share {
    /// `SHARE_DIGEST`: the sender's [`Table::digest`].
    Digest([u8; 32]),
    /// `SHARE_INDEX`: the sender's [`Table::index`].
    Index(Vec<(String, Stamp)>),
    /// `SHARE_FETCH`: keys the sender wants.
    Fetch(Vec<String>),
    /// `SHARE_CHANGES`: items, live or as they're asked for.
    Changes(Vec<Change>),
}

/// Why a share message was refused. The link stays up; the message is
/// dropped (and logged without its body).
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ShareError {
    /// A body that isn't what its kind holds.
    #[error("a {0} message that can't be read")]
    Malformed(&'static str),
    /// Parts joined past [`MAX_BODY`].
    #[error("a share message over {MAX_BODY} bytes")]
    TooLarge,
    /// Parts of one kind interrupted by another.
    #[error("a share message's parts were interleaved with another's")]
    Interleaved,
    /// Not a share message's kind.
    #[error("not a share message")]
    NotShare,
}

/// What to do after a share message: what to send back on the same link,
/// and the changes taken, to pass on to the other links.
#[derive(Debug, Default)]
pub struct Reply {
    /// Messages to send back.
    pub send: Vec<Share>,
    /// Changes newly taken: pass each on once to the other links.
    pub taken: Vec<Change>,
    /// Changes refused by a rule (a disabled slot, a removed member).
    pub refused: usize,
    /// Changes left out: a client has no use for them ([`client_may_read`]).
    pub left_out: usize,
    /// This message brought everything asked for with the last
    /// `SHARE_FETCH`: the table has caught up with the sender's.
    pub caught_up: bool,
    /// It was the digest, or the index, of a table equal to this one; on a
    /// client's link, in what a client may read.
    pub same_table: bool,
}

/// One link's side of the sharing: joins parts and answers messages.
#[derive(Debug, Default)]
pub struct Session {
    /// The peer is a client: its id. A client's changes are taken only
    /// where [`client_may_write`] allows (`docs/clustering.md`, Clients).
    client: Option<String>,
    /// This computer is a client itself.
    own_client: bool,
    joining: Option<(u8, Vec<u8>)>,
    /// The keys last asked for with `SHARE_FETCH` and not yet answered.
    asked: Option<BTreeSet<String>>,
}

impl Share {
    fn kind(&self) -> u8 {
        match self {
            Self::Digest(_) => kind::SHARE_DIGEST,
            Self::Index(_) => kind::SHARE_INDEX,
            Self::Fetch(_) => kind::SHARE_FETCH,
            Self::Changes(_) => kind::SHARE_CHANGES,
        }
    }

    /// The message as tunnel messages: one or more parts, each within a
    /// frame, all but the last marked `more`.
    ///
    /// # Errors
    /// If it can't be written as JSON, or is over [`MAX_BODY`].
    pub fn to_parts(&self) -> Result<Vec<Message>, ShareError> {
        let body = match self {
            Self::Digest(digest) => Ok(digest.to_vec()),
            Self::Index(index) => serde_json::to_vec(index),
            Self::Fetch(keys) => serde_json::to_vec(keys),
            Self::Changes(changes) => serde_json::to_vec(changes),
        }
        .map_err(|_| ShareError::Malformed(self.name()))?;
        if body.len() > MAX_BODY {
            return Err(ShareError::TooLarge);
        }
        let kind = self.kind();
        let mut chunks: Vec<&[u8]> = body.chunks(PART_BODY).collect();
        if chunks.is_empty() {
            chunks.push(&[]);
        }
        let last = chunks.len() - 1;
        Ok(chunks
            .into_iter()
            .enumerate()
            .map(|(i, chunk)| Message::Share {
                kind,
                version: SHARE_VERSION,
                more: i < last,
                body: ShareBody(chunk.to_vec()),
            })
            .collect())
    }

    fn name(&self) -> &'static str {
        kind_name(self.kind())
    }

    fn from_body(kind: u8, body: &[u8]) -> Result<Self, ShareError> {
        let bad = || ShareError::Malformed(kind_name(kind));
        Ok(match kind {
            kind::SHARE_DIGEST => Self::Digest(body.try_into().map_err(|_| bad())?),
            kind::SHARE_INDEX => Self::Index(serde_json::from_slice(body).map_err(|_| bad())?),
            kind::SHARE_FETCH => Self::Fetch(serde_json::from_slice(body).map_err(|_| bad())?),
            kind::SHARE_CHANGES => Self::Changes(serde_json::from_slice(body).map_err(|_| bad())?),
            _ => return Err(ShareError::NotShare),
        })
    }
}

fn kind_name(kind: u8) -> &'static str {
    match kind {
        kind::SHARE_DIGEST => "SHARE_DIGEST",
        kind::SHARE_INDEX => "SHARE_INDEX",
        kind::SHARE_FETCH => "SHARE_FETCH",
        kind::SHARE_CHANGES => "SHARE_CHANGES",
        _ => "share",
    }
}

impl Session {
    /// A session with a server (`peer_is_client` false) or a client
    /// whose id isn't known yet.
    #[must_use]
    pub fn new(peer_is_client: bool) -> Self {
        Self {
            client: peer_is_client.then(String::new),
            own_client: false,
            joining: None,
            asked: None,
        }
    }

    /// Whether the peer is a client: `Some(its id)`, else a server.
    pub fn set_client(&mut self, client: Option<String>) {
        self.client = client;
    }

    /// Whether this computer is a client itself: it then takes, asks for and
    /// compares only what a client may read, whatever a server sends (one
    /// of 0.9.4 or earlier sends it everything).
    pub fn set_own_client(&mut self, client: bool) {
        self.own_client = client;
    }

    /// The first message on a new link, and every 60 s: this table's digest,
    /// between a server and a client (`client`) of what a client may read.
    #[must_use]
    pub fn greeting(table: &Table, client: bool) -> Share {
        Share::Digest(if client {
            table.client_digest()
        } else {
            table.digest()
        })
    }

    /// Whether `key` is shared on this link at all.
    fn shares(&self, key: &str) -> bool {
        !(self.own_client || self.client.is_some()) || client_may_read(key)
    }

    /// Takes one received part. `Ok(None)` while parts are still coming;
    /// then the whole message, to be answered ([`Session::answer`]).
    ///
    /// # Errors
    /// See [`ShareError`]; the part (and any joined so far) is dropped.
    pub fn join(&mut self, part: &Message) -> Result<Option<Share>, ShareError> {
        let Message::Share {
            kind, more, body, ..
        } = part
        else {
            return Err(ShareError::NotShare);
        };
        let mut joined = match self.joining.take() {
            Some((joining, _)) if joining != *kind => return Err(ShareError::Interleaved),
            Some((_, bytes)) => bytes,
            None => Vec::new(),
        };
        if joined.len() + body.0.len() > MAX_BODY {
            joined.zeroize_now();
            return Err(ShareError::TooLarge);
        }
        joined.extend_from_slice(&body.0);
        if *more {
            self.joining = Some((*kind, joined));
            return Ok(None);
        }
        let message = Share::from_body(*kind, &joined);
        joined.zeroize_now();
        message.map(Some)
    }

    /// Answers a whole message against `table`.
    pub fn answer(&mut self, message: Share, table: &mut Table, clock: &mut Clock) -> Reply {
        let mut reply = Reply::default();
        let whole = !(self.own_client || self.client.is_some());
        match message {
            Share::Digest(theirs) => {
                let own = if whole {
                    table.digest()
                } else {
                    table.client_digest()
                };
                reply.same_table = theirs == own;
                if !reply.same_table {
                    let mut index = table.index();
                    index.retain(|(key, _)| self.shares(key));
                    reply.send.push(Share::Index(index));
                }
            }
            Share::Index(mut theirs) => {
                if !whole {
                    // One of 0.9.4 or earlier compares the secrets too, so its digest
                    // never fits: whether the rest does is seen here. Once per
                    // digest, as nothing is asked for then.
                    theirs.retain(|(key, _)| self.shares(key));
                    let mut own = table.index();
                    own.retain(|(key, _)| self.shares(key));
                    theirs.sort();
                    reply.same_table = theirs == own;
                }
                let mut wanted = table.wanted(&theirs);
                reply.caught_up = wanted.is_empty() && !theirs.is_empty();
                if let Some(client) = &self.client {
                    // Only what a client may write is asked of one.
                    wanted.retain(|key| client_may_write_key(client, key));
                }
                if !wanted.is_empty() {
                    self.asked = Some(wanted.iter().cloned().collect());
                    reply.send.push(Share::Fetch(wanted));
                }
            }
            Share::Fetch(mut keys) => {
                keys.retain(|key| self.shares(key));
                reply.send.push(Share::Changes(table.changes_for(&keys)));
            }
            Share::Changes(changes) => {
                // Told apart from a live change by what it holds: every key
                // asked for that isn't here already.
                if let Some(asked) = &self.asked {
                    let sent: BTreeSet<&str> = changes.iter().map(|c| c.key.as_str()).collect();
                    reply.caught_up = asked
                        .iter()
                        .all(|key| sent.contains(key.as_str()) || table.item(key).is_some());
                    if reply.caught_up {
                        self.asked = None;
                    }
                }
                for change in changes {
                    if self.own_client && !client_may_read(&change.key) {
                        reply.left_out += 1;
                        continue;
                    }
                    if let Some(client) = &self.client {
                        if !client_may_write(client, &change, table) {
                            reply.refused += 1;
                            continue;
                        }
                    }
                    match table.apply(&change, clock) {
                        Applied::Taken => reply.taken.push(change),
                        Applied::Stale => {}
                        Applied::Refused => reply.refused += 1,
                    }
                }
            }
        }
        reply
    }
}

/// Whether a client is given `key`: everything but the secrets it doesn't
/// need. Of those it gets the pairings and the shared Bluetooth identity,
/// which its nodes work with; never the sign-in accounts, the MQTT password
/// and id key, the nodes' shared slot, or a secret this version doesn't know.
#[must_use]
pub fn client_may_read(key: &str) -> bool {
    !key.starts_with(SECRET_PREFIX) || key.starts_with(BOND_PREFIX) || IDENTITY_KEYS.contains(&key)
}

/// `parts` (whole share messages) as a client may have them: changes and
/// index entries it may not read are left out, and a message with nothing
/// left. A digest is one of the whole table, so it's left out too
/// ([`Session::greeting`] makes a client's).
#[must_use]
pub fn for_client(parts: &[Message]) -> Vec<Message> {
    let mut session = Session::new(true);
    let mut out = Vec::new();
    for part in parts {
        let left = match session.join(part) {
            Ok(Some(Share::Changes(mut changes))) => {
                changes.retain(|c| client_may_read(&c.key));
                (!changes.is_empty()).then_some(Share::Changes(changes))
            }
            Ok(Some(Share::Index(mut index))) => {
                index.retain(|(key, _)| client_may_read(key));
                Some(Share::Index(index))
            }
            Ok(Some(fetch @ Share::Fetch(_))) => Some(fetch),
            Ok(Some(Share::Digest(_)) | None) | Err(_) => None,
        };
        out.extend(
            left.and_then(|share| share.to_parts().ok())
                .into_iter()
                .flatten(),
        );
    }
    out
}

/// The longest value a client may write, as JSON.
const CLIENT_ITEM_MAX: usize = 4096;
/// How many nodes the cluster may know before a client adds no more.
const CLIENT_NODES_MAX: usize = 1000;
/// The same for the pairings, each a few items.
const CLIENT_BOND_FIELDS_MAX: usize = 10_000;

/// Whether a client may write `key` at all (see [`client_may_write`]).
fn client_may_write_key(client: &str, key: &str) -> bool {
    key.strip_prefix(MEMBER_PREFIX) == Some(client)
        || key.starts_with(SLOT_PREFIX)
        || key.starts_with(NODE_PREFIX)
        || key.starts_with(BOND_PREFIX)
}

/// Whether a change from client `client` is taken. A client manages
/// nothing (owner, 2026-12-17), so it writes only what running its own
/// nodes needs:
/// - its own member item, still a client: never as a server, also not by
///   removing itself first. One that joins again as a server is made one by
///   the server that showed the code ([`crate::computers`], `admit`);
/// - a key slot that is free, disabled, or the one its member item holds
///   and no other member's does;
/// - a node the cluster doesn't know yet, and `last` (where and when it was
///   last connected, `computers::last_seen`) of a node it holds, with its
///   own id as `server`, the rest of the item as it is;
/// - a pairing made on one of its nodes (added or updated, never deleted).
#[must_use]
pub fn client_may_write(client: &str, change: &Change, table: &Table) -> bool {
    let key = change.key.as_str();
    if client.is_empty() || !client_may_write_key(client, key) {
        return false;
    }
    let value = change.item.value.as_ref();
    let held = table.get(key);
    if key.starts_with(MEMBER_PREFIX) {
        return value.is_some_and(|v| v.get("role").and_then(Value::as_str) == Some("client"));
    }
    if let Some(n) = key.strip_prefix(SLOT_PREFIX) {
        let free = held.is_none_or(|h| h.get("state").and_then(Value::as_str) == Some("disabled"));
        let slot = n.parse::<u64>().ok();
        let has = |m: &Value| slot.is_some() && m.get("slot").and_then(Value::as_u64) == slot;
        let removed = |m: &Value| m.get("removed").and_then(Value::as_bool) == Some(true);
        let its_own = table
            .get(&format!("{MEMBER_PREFIX}{client}"))
            .is_some_and(has);
        let anothers = table
            .live_under(MEMBER_PREFIX)
            .any(|(id, m)| id != client && has(m) && !removed(m));
        return free || (its_own && !anothers);
    }
    // A client can't fill the servers' disks or memory either.
    if value.is_some_and(|v| v.to_string().len() > CLIENT_ITEM_MAX) {
        return false;
    }
    let simple = |text: &str, most: usize| {
        let fits = |c: char| c.is_ascii_alphanumeric() || "-_:".contains(c);
        !text.is_empty() && text.len() <= most && text.chars().all(fits)
    };
    if let Some(serial) = key.strip_prefix(NODE_PREFIX) {
        let room = held.is_some() || table.live_under(NODE_PREFIX).count() < CLIENT_NODES_MAX;
        return room && simple(serial, 32) && client_may_write_node(client, held, value);
    }
    // A pairing: added or updated.
    let fields = key.strip_prefix(BOND_PREFIX).unwrap_or_default();
    let named = fields
        .split_once('/')
        .is_some_and(|(address, field)| simple(address, 17) && field.len() <= 64);
    let room = held.is_some() || table.live_under(BOND_PREFIX).count() < CLIENT_BOND_FIELDS_MAX;
    value.is_some() && named && room
}

/// Whether a client may write `value` for a known node held as `held`: a
/// new node, or the known one with a newer `last` of its own (`client` as
/// the `server`). A `last` of another server's is never written.
fn client_may_write_node(client: &str, held: Option<&Value>, value: Option<&Value>) -> bool {
    let Some(value) = value else {
        return false;
    };
    let own_last = |v: &Value| {
        v.get("last")
            .is_some_and(|l| l.get("server").and_then(Value::as_str) == Some(client))
    };
    let Some(held) = held else {
        return value.get("last").is_none() || own_last(value);
    };
    let without_last = |v: &Value| {
        let mut v = v.clone();
        if let Some(object) = v.as_object_mut() {
            object.remove("last");
        }
        v
    };
    let newer = |a: &Value, b: &Value| {
        let at = |v: &Value| v.pointer("/last/at").and_then(Value::as_u64);
        at(a) >= at(b)
    };
    own_last(value) && without_last(value) == without_last(held) && newer(value, held)
}

/// Wipes a buffer that may have held shared secrets.
trait ZeroizeNow {
    fn zeroize_now(&mut self);
}

impl ZeroizeNow for Vec<u8> {
    fn zeroize_now(&mut self) {
        zeroize::Zeroize::zeroize(self);
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests fail loudly by design
mod tests;
