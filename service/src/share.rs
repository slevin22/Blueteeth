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

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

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
}

/// The fields of a document by key, as [`flatten`] gives them.
pub type Fields = BTreeMap<String, Value>;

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
    items: BTreeMap<String, Item>,
}

/// [`File`] as it's written, borrowing the items.
#[derive(Serialize)]
struct FileOut<'a> {
    version: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    adopting: Option<Adopting>,
    items: BTreeMap<&'a str, &'a Item>,
}

/// What [`Table::save`] last wrote, so a file that would be the same isn't
/// written again: the SHA-256 of `shared.json` and of `shared-secrets.json`.
#[derive(Debug, Default)]
pub struct Written([Option<[u8; 32]>; 2]);

/// What [`Table::load`] found.
#[derive(Debug, Default, PartialEq)]
pub struct Loaded {
    /// The items.
    pub table: Table,
    /// The cluster's data was still to be taken when it was saved.
    pub adopting: Option<Adopting>,
    /// Both files were there: the table is whole.
    pub complete: bool,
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
const MAX_AHEAD_MS: u64 = 24 * 60 * 60 * 1000;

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
    /// equal digests, nothing to catch up.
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
        for (key, item) in self.items.iter().filter(|(key, _)| part(key)) {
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
    /// items are kept as they are).
    ///
    /// # Errors
    /// An I/O error other than not found, or a file that isn't valid.
    pub fn load(data_dir: &Path, secrets_dir: &Path) -> io::Result<Loaded> {
        let mut loaded = Loaded {
            complete: true,
            ..Loaded::default()
        };
        for (dir, name) in [(data_dir, SHARED_FILE), (secrets_dir, SECRETS_FILE)] {
            let bytes = match private_files::read(&dir.join(name)) {
                Ok(bytes) => bytes,
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    loaded.complete = false;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let file: File = serde_json::from_slice(&bytes).map_err(|e| {
                // Never the contents: the secrets file holds keys.
                io::Error::new(
                    ErrorKind::InvalidData,
                    format!("{name}: {}", e.classify_name()),
                )
            })?;
            loaded.adopting = loaded.adopting.or(file.adopting);
            loaded.table.items.extend(file.items);
        }
        Ok(loaded)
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
        for ((dir, name, items, adopting), written) in files.into_iter().zip(&mut written.0) {
            let file = FileOut {
                version: SHARE_VERSION,
                adopting,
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
// Public API: documents as items
// =============================================================================

/// Every leaf of `document` as an item: objects are walked, each field's
/// key appended to `prefix` with `/` between levels; anything else (a
/// string, number, bool or a list) is one item. Keys with `/` in
/// them are escaped (`~1`, and `~` as `~0`, as JSON Pointer does). An empty
/// object is one item, so it isn't lost. A null field has no item, as if it
/// weren't there ([`Table::set`]).
#[must_use]
pub fn flatten(prefix: &str, document: &Value) -> Fields {
    let mut out = BTreeMap::new();
    walk(prefix, document, &mut out);
    out
}

fn walk(path: &str, value: &Value, out: &mut BTreeMap<String, Value>) {
    match value {
        Value::Object(fields) if !fields.is_empty() => {
            for (name, inner) in fields {
                let name = name.replace('~', "~0").replace('/', "~1");
                let joined = if path.is_empty() || path.ends_with('/') {
                    format!("{path}{name}")
                } else {
                    format!("{path}/{name}")
                };
                walk(&joined, inner, out);
            }
        }
        Value::Null => {}
        other => {
            out.insert(path.to_owned(), other.clone());
        }
    }
}

/// The document [`flatten`] made `items` from (keys without the prefix).
#[must_use]
pub fn unflatten<'a>(items: impl IntoIterator<Item = (&'a str, &'a Value)>) -> Value {
    let mut root = Value::Object(Map::new());
    for (key, value) in items {
        let parts: Vec<String> = key
            .split('/')
            .map(|p| p.replace("~1", "/").replace("~0", "~"))
            .collect();
        let mut at = &mut root;
        for (i, part) in parts.iter().enumerate() {
            if !at.is_object() {
                *at = Value::Object(Map::new());
            }
            let Value::Object(fields) = at else {
                break;
            };
            if i + 1 == parts.len() {
                // An empty object (one item) must not replace fields
                // already filled in under it.
                let keep = value.as_object().is_some_and(Map::is_empty)
                    && fields.get(part).is_some_and(Value::is_object);
                if !keep {
                    fields.insert(part.clone(), value.clone());
                }
                break;
            }
            at = fields
                .entry(part.clone())
                .or_insert_with(|| Value::Object(Map::new()));
        }
    }
    root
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
    if key.starts_with(NODE_PREFIX) {
        return client_may_write_node(client, held, value);
    }
    // A pairing: added or updated.
    value.is_some()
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
mod tests {
    use super::*;

    impl Session {
        /// A part joined, and the message answered once it's whole.
        pub(crate) fn receive(
            &mut self,
            part: &Message,
            table: &mut Table,
            clock: &mut Clock,
        ) -> Result<Option<Reply>, ShareError> {
            let message = self.join(part)?;
            Ok(message.map(|message| self.answer(message, table, clock)))
        }
    }
    use serde_json::json;

    fn stamp(ms: u64, counter: u32, server: &str) -> Stamp {
        Stamp {
            ms,
            counter,
            server: server.into(),
        }
    }

    fn change(key: &str, value: Option<Value>, s: Stamp) -> Change {
        Change {
            key: key.into(),
            item: Item { value, stamp: s },
        }
    }

    #[test]
    fn stamps_order_by_time_then_counter_then_server() {
        assert!(stamp(1, 9, "z") < stamp(2, 0, "a"));
        assert!(stamp(2, 0, "z") < stamp(2, 1, "a"));
        assert!(stamp(2, 1, "a") < stamp(2, 1, "b"));
    }

    #[test]
    fn the_clock_never_goes_back_and_passes_what_it_sees() {
        let mut clock = Clock::new("A");
        let first = clock.stamp(100);
        let same_ms = clock.stamp(100);
        let wall_went_back = clock.stamp(50);
        assert!(first < same_ms && same_ms < wall_went_back);
        // A slow clock still sorts after a change it has seen.
        clock.observe(&stamp(5_000, 3, "B"));
        let after = clock.stamp(200);
        assert!(after > stamp(5_000, 3, "B"), "{after:?}");
        assert_eq!(after.server, "A");
    }

    #[test]
    fn the_higher_stamp_wins_in_any_order() {
        let a = change("general/theme", Some(json!("dark")), stamp(10, 0, "A"));
        let b = change("general/theme", Some(json!("light")), stamp(10, 0, "B"));
        for order in [[&a, &b], [&b, &a]] {
            let mut table = Table::new();
            let mut clock = Clock::new("C");
            for c in order {
                table.apply(c, &mut clock);
            }
            assert_eq!(table.get("general/theme"), Some(&json!("light")));
        }
        let mut table = Table::new();
        let mut clock = Clock::new("C");
        assert_eq!(table.apply(&b, &mut clock), Applied::Taken);
        assert_eq!(table.apply(&b, &mut clock), Applied::Stale, "duplicate");
        assert_eq!(table.apply(&a, &mut clock), Applied::Stale, "older");
    }

    #[test]
    fn a_change_made_after_seeing_another_wins_even_with_a_slow_clock() {
        let mut fast = Table::new();
        let mut fast_clock = Clock::new("A");
        let first = fast.set("x", json!(1), &mut fast_clock, 1_000_000).unwrap();
        let mut slow = Table::new();
        let mut slow_clock = Clock::new("B");
        slow.apply(&first, &mut slow_clock);
        let second = slow.set("x", json!(2), &mut slow_clock, 10).unwrap();
        assert_eq!(fast.apply(&second, &mut fast_clock), Applied::Taken);
        assert_eq!(fast.get("x"), Some(&json!(2)));
    }

    #[test]
    fn setting_the_same_value_or_deleting_nothing_makes_no_change() {
        let mut table = Table::new();
        let mut clock = Clock::new("A");
        assert!(table.set("x", json!(1), &mut clock, 5).is_some());
        assert!(table.set("x", json!(1), &mut clock, 6).is_none());
        assert!(table.delete("y", &mut clock, 7).is_none());
    }

    #[test]
    fn deleted_markers_keep_items_deleted_then_go_after_90_days() {
        let mut a = Table::new();
        let mut a_clock = Clock::new("A");
        let set = a
            .set("devices/X/name", json!("pad"), &mut a_clock, 1_000)
            .unwrap();
        let gone = a.delete("devices/X/name", &mut a_clock, 2_000).unwrap();
        // A server that was off still has the old value: it doesn't come back.
        let mut b = Table::new();
        let mut b_clock = Clock::new("B");
        b.apply(&set, &mut b_clock);
        b.apply(&gone, &mut b_clock);
        assert_eq!(b.get("devices/X/name"), None);
        assert_eq!(b.apply(&set, &mut b_clock), Applied::Stale);
        assert_eq!(a.prune(2_000 + MARKER_LIFETIME_MS - 1, u64::MAX), 0);
        assert_eq!(a.prune(2_000 + MARKER_LIFETIME_MS, u64::MAX), 1);
        assert!(a.is_empty());
    }

    #[test]
    fn a_slot_cant_come_back_with_its_old_key_under_a_false_fingerprint() {
        let old = "04".to_owned() + &"ab".repeat(64);
        let print: String = Sha256::digest(unhex_for_test(&old))[..8]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let mut table = Table::new();
        let mut clock = Clock::new("A");
        table.set(
            "slots/3",
            json!({"state": "disabled", "signing_fingerprint": print}),
            &mut clock,
            10,
        );
        let sneaky = change(
            "slots/3",
            Some(
                json!({"state": "in_use", "signing": old, "signing_fingerprint": "0000000000000000"}),
            ),
            stamp(99, 0, "B"),
        );
        assert_eq!(table.apply(&sneaky, &mut clock), Applied::Refused);
    }

    fn unhex_for_test(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn stamps_far_in_the_future_are_refused() {
        let mut table = Table::new();
        let mut clock = Clock::new("A");
        let ahead = now_ms() + 2 * MAX_AHEAD_MS;
        let far = change(
            "members/X",
            Some(json!({"name": "x"})),
            stamp(ahead, 0, "B"),
        );
        assert_eq!(table.apply(&far, &mut clock), Applied::Refused);
        let near = change(
            "members/X",
            Some(json!({"name": "x"})),
            stamp(now_ms() + 1000, 0, "B"),
        );
        assert_eq!(table.apply(&near, &mut clock), Applied::Taken);
        let mut worn = Clock::new("C");
        worn.observe(&stamp(u64::MAX, u32::MAX - 1, "B"));
        let _ = worn.stamp(0);
        let last = worn.stamp(0);
        assert_eq!(last.ms, u64::MAX, "no overflow");
    }

    #[test]
    fn a_disabled_slot_stays_disabled_until_refilled_with_a_new_key() {
        let mut table = Table::new();
        let mut clock = Clock::new("A");
        let disabled = json!({"state": "disabled", "signing_fingerprint": "0011"});
        table.set("slots/2", disabled, &mut clock, 10);
        let back = change(
            "slots/2",
            Some(json!({"state": "in_use", "signing_fingerprint": "0011"})),
            stamp(99, 0, "B"),
        );
        assert_eq!(table.apply(&back, &mut clock), Applied::Refused);
        let removed = change("slots/2", None, stamp(99, 1, "B"));
        assert_eq!(table.apply(&removed, &mut clock), Applied::Refused);
        let refilled = change(
            "slots/2",
            Some(json!({"state": "in_use", "signing_fingerprint": "2233"})),
            stamp(99, 2, "B"),
        );
        assert_eq!(table.apply(&refilled, &mut clock), Applied::Taken);
    }

    #[test]
    fn a_removed_member_stays_removed_until_it_joins_again() {
        let mut table = Table::new();
        let mut clock = Clock::new("A");
        table.set(
            "members/S2",
            json!({"removed": true, "join": "j1"}),
            &mut clock,
            10,
        );
        let stale = change(
            "members/S2",
            Some(json!({"name": "Den", "join": "j1"})),
            stamp(99, 0, "S2"),
        );
        assert_eq!(table.apply(&stale, &mut clock), Applied::Refused);
        let rejoined = change(
            "members/S2",
            Some(json!({"name": "Den", "join": "j2"})),
            stamp(99, 1, "A"),
        );
        assert_eq!(table.apply(&rejoined, &mut clock), Applied::Taken);
    }

    #[test]
    fn catching_up_by_digest_index_and_fetch() {
        let mut a = Table::new();
        let mut a_clock = Clock::new("A");
        let mut b = Table::new();
        let mut b_clock = Clock::new("B");
        for (i, key) in ["k1", "k2", "k3"].iter().enumerate() {
            let c = a.set(key, json!(i), &mut a_clock, 10).unwrap();
            b.apply(&c, &mut b_clock);
        }
        assert_eq!(a.digest(), b.digest());
        // B is off; A changes k2 and adds k4; B changes k3 (later).
        a.set("k2", json!("new"), &mut a_clock, 20);
        a.set("k4", json!(4), &mut a_clock, 21);
        b.set("k3", json!("b's"), &mut b_clock, 30);
        assert_ne!(a.digest(), b.digest());
        let b_wants = b.wanted(&a.index());
        let a_wants = a.wanted(&b.index());
        assert_eq!(b_wants, ["k2", "k4"]);
        assert_eq!(a_wants, ["k3"]);
        for c in a.changes_for(&b_wants) {
            b.apply(&c, &mut b_clock);
        }
        for c in b.changes_for(&a_wants) {
            a.apply(&c, &mut a_clock);
        }
        assert_eq!(a, b);
        assert_eq!(a.digest(), b.digest());
    }

    #[test]
    fn a_split_cluster_merges_by_the_rules() {
        // Both halves edit the same field and different fields while split.
        let mut a = Table::new();
        let mut a_clock = Clock::new("A");
        let mut b = Table::new();
        let mut b_clock = Clock::new("B");
        let base = a
            .set("devices/X/name", json!("pad"), &mut a_clock, 1)
            .unwrap();
        b.apply(&base, &mut b_clock);
        a.set("devices/X/name", json!("from A"), &mut a_clock, 100);
        a.set("devices/X/player", json!("1"), &mut a_clock, 101);
        b.set("devices/X/name", json!("from B"), &mut b_clock, 200);
        let (a_before, b_before) = (a.clone(), b.clone());
        for c in a_before.changes_for(&b.wanted(&a_before.index())) {
            b.apply(&c, &mut b_clock);
        }
        for c in b_before.changes_for(&a.wanted(&b_before.index())) {
            a.apply(&c, &mut a_clock);
        }
        assert_eq!(a, b);
        assert_eq!(
            a.get("devices/X/name"),
            Some(&json!("from B")),
            "later edit"
        );
        assert_eq!(
            a.get("devices/X/player"),
            Some(&json!("1")),
            "other field kept"
        );
    }

    #[test]
    fn documents_flatten_to_one_item_per_field_and_back() {
        let doc = json!({
            "general": {"theme": "dark", "start_with_pc": true},
            "devices": {"58:2F:40:00:00:D3": {"name": "pad", "player": "auto"}},
            "odd": {"a/b": 1, "c~d": [1, 2]},
            "empty": {},
        });
        let items = flatten("settings/", &doc);
        assert_eq!(items.get("settings/general/theme"), Some(&json!("dark")));
        assert_eq!(
            items.get("settings/devices/58:2F:40:00:00:D3/player"),
            Some(&json!("auto"))
        );
        assert_eq!(items.get("settings/odd/a~1b"), Some(&json!(1)));
        assert_eq!(items.get("settings/odd/c~0d"), Some(&json!([1, 2])));
        assert_eq!(items.get("settings/empty"), Some(&json!({})));
        let mut table = Table::new();
        let mut clock = Clock::new("A");
        table.set_fields(&Fields::new(), &items, &mut clock, 5);
        assert_eq!(table.document("settings/"), doc);
    }

    #[test]
    fn the_settings_file_round_trips_through_items() {
        use crate::web::settings::{Config, DeviceSettings};
        let mut config = Config::default();
        config.devices.insert(
            "58:2F:40:00:00:D3".into(),
            DeviceSettings {
                name: Some("Den pad".into()),
                ..DeviceSettings::default()
            },
        );
        config.set_node_name("2307530000006681", Some("Den"));
        let doc = serde_json::to_value(&config).unwrap();
        let mut table = Table::new();
        let mut clock = Clock::new("A");
        let fields = flatten("settings/", &doc);
        let changes = table.set_fields(&Fields::new(), &fields, &mut clock, 5);
        assert!(changes.len() > 20, "one item per field: {}", changes.len());
        let back: Config = serde_json::from_value(table.document("settings/")).unwrap();
        assert_eq!(back, config);
    }

    #[test]
    fn only_fields_edited_since_the_last_look_are_stamped() {
        let mut table = Table::new();
        let mut clock = Clock::new("A");
        let fields = |doc: Value| flatten("s/", &doc);
        let first = fields(json!({"a": 1, "b": {"c": 2, "d": 3}}));
        let none = Fields::new();
        assert_eq!(table.set_fields(&none, &first, &mut clock, 5).len(), 3);
        let next = fields(json!({"a": 1, "b": {"c": 9}}));
        let changes = table.set_fields(&first, &next, &mut clock, 6);
        let keys: Vec<_> = changes
            .iter()
            .map(|c| (c.key.as_str(), c.item.value.is_some()))
            .collect();
        assert_eq!(keys, [("s/b/c", true), ("s/b/d", false)]);
        // A newer server's field, and a value not applied here: left alone.
        table.set("s/from_a_newer_version", json!(1), &mut clock, 7);
        table.set("s/a", json!(5), &mut clock, 7);
        assert!(table.set_fields(&next, &next, &mut clock, 8).is_empty());
        assert_eq!(table.get("s/a"), Some(&json!(5)));
        assert_eq!(table.get("s/from_a_newer_version"), Some(&json!(1)));
    }

    #[test]
    fn a_field_with_no_value_is_the_same_as_no_field_on_both_ends() {
        let doc = json!({"pad": {"name": null, "player": "2"}});
        let fields = flatten("devices/", &doc);
        assert_eq!(fields.len(), 1, "{fields:?}");
        let (mut a, mut a_clock) = (Table::new(), Clock::new("A"));
        let sent = a.set_fields(&Fields::new(), &fields, &mut a_clock, 5);
        let wire = Share::Changes(sent).to_parts().unwrap();
        let mut b = (Table::new(), Clock::new("B"), Session::new(false));
        for part in &wire {
            b.2.receive(part, &mut b.0, &mut b.1).unwrap();
        }
        assert_eq!(a.digest(), b.0.digest());
        assert!(b
            .0
            .set_fields(&Fields::new(), &fields, &mut b.1, 6)
            .is_empty());
        assert!(a
            .set("devices/pad/name", Value::Null, &mut a_clock, 7)
            .is_none());
    }

    #[test]
    fn a_marker_stays_until_every_server_has_had_it_and_then_stays_gone() {
        let old = 1_000;
        let mut a = (Table::new(), Clock::new("A"));
        let set = a.0.set("x", json!(1), &mut a.1, old).unwrap();
        let gone = a.0.delete("x", &mut a.1, old + 1).unwrap();
        let later = old + 2 * MARKER_LIFETIME_MS;
        assert_eq!(a.0.prune(later, old), 0, "one was last in step before it");
        // That one, back with the item, takes the marker however old it is.
        let mut away = (Table::new(), Clock::new("C"));
        away.0.apply(&set, &mut away.1);
        assert_eq!(away.0.apply(&gone, &mut away.1), Applied::Taken);
        assert_eq!(away.0.get("x"), None);
        // Dropped once all have it, and not taken back from one that hasn't
        // dropped it yet.
        assert_eq!(a.0.prune(later, later), 1);
        assert_eq!(a.0.apply(&gone, &mut a.1), Applied::Stale);
        assert!(a.0.is_empty());
    }

    #[test]
    fn a_live_change_is_not_taken_for_the_answer_to_a_fetch() {
        let mut a = (Table::new(), Clock::new("A"));
        a.0.set("k1", json!(1), &mut a.1, 10);
        a.0.set("k2", json!(2), &mut a.1, 10);
        let mut b = (Table::new(), Clock::new("B"), Session::new(false));
        let mut answer = |message| b.2.answer(message, &mut b.0, &mut b.1);
        let live = a.0.set("k3", json!(3), &mut a.1, 11).unwrap();
        assert!(
            !answer(Share::Changes(vec![live])).caught_up,
            "before asking"
        );
        let asked = answer(Share::Index(a.0.index()));
        let live = a.0.set("k4", json!(4), &mut a.1, 12).unwrap();
        assert!(
            !answer(Share::Changes(vec![live])).caught_up,
            "while waiting"
        );
        let [Share::Fetch(keys)] = asked.send.as_slice() else {
            panic!("{asked:?}")
        };
        assert!(answer(Share::Changes(a.0.changes_for(keys))).caught_up);
    }

    #[test]
    fn unknown_items_survive_and_files_round_trip_with_secrets_apart() {
        let dir = std::env::temp_dir().join(format!("blueteeth-share-{}", now_ms()));
        let data = dir.join("data");
        let secrets = dir.join("secrets");
        let mut table = Table::new();
        let mut clock = Clock::new("A");
        table.set("settings/general/theme", json!("dark"), &mut clock, 1);
        table.set(
            "secret/bonds/58:2F:40:00:00:D3",
            json!("c2VjcmV0"),
            &mut clock,
            2,
        );
        table.set("from_a_newer_version/x", json!({"y": 1}), &mut clock, 3);
        table.set("gone", json!(1), &mut clock, 4);
        table.delete("gone", &mut clock, 5);
        let mut written = Written::default();
        table
            .save(&data, &secrets, Some(Adopting::Join), &mut written)
            .unwrap();
        let shared = std::fs::read_to_string(data.join(SHARED_FILE)).unwrap();
        let secret = std::fs::read_to_string(secrets.join(SECRETS_FILE)).unwrap();
        assert!(
            !shared.contains("c2VjcmV0"),
            "secrets stay out of shared.json"
        );
        assert!(secret.contains("c2VjcmV0") && !secret.contains("theme"));
        let loaded = Table::load(&data, &secrets).unwrap();
        assert_eq!(loaded.table, table);
        assert_eq!(loaded.adopting, Some(Adopting::Join));
        assert!(loaded.complete);
        assert!(!Table::load(&data, &dir.join("none")).unwrap().complete);
        assert_eq!(
            Table::load(&dir.join("none"), &dir.join("none")).unwrap(),
            Loaded::default()
        );
        std::fs::write(
            secrets.join(SECRETS_FILE),
            b"{\"version\":1,\"items\":{\"secret/k\":\"c2VjcmV0",
        )
        .unwrap();
        let error = Table::load(&data, &secrets).unwrap_err().to_string();
        assert!(!error.contains("c2VjcmV0"), "{error}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_the_file_that_changed_is_written() {
        let dir = std::env::temp_dir().join(format!("blueteeth-written-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (data, secrets) = (dir.join("data"), dir.join("secrets"));
        let files = [data.join(SHARED_FILE), secrets.join(SECRETS_FILE)];
        let (mut table, mut clock) = (Table::new(), Clock::new("A"));
        let mut written = Written::default();
        table.set("x", json!(1), &mut clock, 1);
        table.set("secret/x", json!(1), &mut clock, 1);
        // Which files a save writes: a mark put in each is gone from those.
        let mut wrote = |table: &Table, adopting| {
            for file in &files {
                if file.exists() {
                    std::fs::write(file, "mark").unwrap();
                }
            }
            table.save(&data, &secrets, adopting, &mut written).unwrap();
            [0, 1].map(|n| std::fs::read(&files[n]).unwrap() != b"mark")
        };
        assert_eq!(wrote(&table, None), [true, true]);
        assert_eq!(wrote(&table, None), [false, false]);
        table.set("x", json!(2), &mut clock, 2);
        assert_eq!(wrote(&table, None), [true, false]);
        table.set("secret/x", json!(2), &mut clock, 3);
        assert_eq!(wrote(&table, None), [false, true]);
        assert_eq!(wrote(&table, Some(Adopting::Recover)), [true, false]);
        std::fs::remove_file(&files[1]).unwrap();
        assert_eq!(
            wrote(&table, Some(Adopting::Recover)),
            [false, true],
            "gone"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Runs the exchange between two tables until neither has more to say,
    /// as two linked servers would: greetings first, answers sent back,
    /// every message split into parts and joined again.
    fn sync(a: &mut (Table, Clock, Session), b: &mut (Table, Clock, Session)) -> usize {
        let mut to_b: Vec<Share> = vec![Session::greeting(&a.0, !a.2.shares("secret/x"))];
        let mut to_a: Vec<Share> = vec![Session::greeting(&b.0, !b.2.shares("secret/x"))];
        let mut rounds = 0;
        while !(to_a.is_empty() && to_b.is_empty()) {
            rounds += 1;
            assert!(rounds < 10, "the exchange ends");
            let mut next_a = Vec::new();
            let mut next_b = Vec::new();
            for message in to_b.drain(..) {
                for part in message.to_parts().unwrap() {
                    if let Some(reply) = b.2.receive(&part, &mut b.0, &mut b.1).unwrap() {
                        next_a.extend(reply.send);
                    }
                }
            }
            for message in to_a.drain(..) {
                for part in message.to_parts().unwrap() {
                    if let Some(reply) = a.2.receive(&part, &mut a.0, &mut a.1).unwrap() {
                        next_b.extend(reply.send);
                    }
                }
            }
            to_a = next_a;
            to_b = next_b;
        }
        rounds
    }

    #[test]
    fn two_servers_catch_up_through_messages_split_into_parts() {
        let mut a = (Table::new(), Clock::new("A"), Session::new(false));
        let mut b = (Table::new(), Clock::new("B"), Session::new(false));
        // Enough items that every message needs several parts.
        for i in 0..400 {
            a.0.set(
                &format!("settings/devices/{i:04}/name"),
                json!(format!("pad {i}")),
                &mut a.1,
                10,
            );
        }
        b.0.set("settings/general/theme", json!("dark"), &mut b.1, 20);
        assert!(Share::Index(a.0.index()).to_parts().unwrap().len() > 2);
        sync(&mut a, &mut b);
        assert_eq!(a.0, b.0);
        assert_eq!(a.0.len(), 401);
        // In step, the greeting is the whole exchange.
        assert_eq!(sync(&mut a, &mut b), 1);
    }

    #[test]
    fn three_servers_spread_a_change_and_catch_up_one_that_was_off() {
        let mut a = (Table::new(), Clock::new("A"), Session::new(false));
        let mut b = (Table::new(), Clock::new("B"), Session::new(false));
        let mut c = (Table::new(), Clock::new("C"), Session::new(false));
        // C is off. A change on A goes live to B, which passes it on (to C
        // when C is back: here, by catching up from B alone).
        let change =
            a.0.set("settings/general/theme", json!("dark"), &mut a.1, 5)
                .unwrap();
        let reply =
            b.2.answer(Share::Changes(vec![change.clone()]), &mut b.0, &mut b.1);
        assert_eq!(
            reply.taken,
            std::slice::from_ref(&change),
            "taken: pass it on"
        );
        let again = b.2.answer(Share::Changes(vec![change]), &mut b.0, &mut b.1);
        assert!(again.taken.is_empty(), "a duplicate isn't passed on again");
        sync(&mut b, &mut c);
        assert_eq!(c.0.get("settings/general/theme"), Some(&json!("dark")));
        assert_eq!(a.0, c.0);
    }

    #[test]
    fn a_client_catches_up_from_a_server_but_never_changes_it() {
        let mut server = (Table::new(), Clock::new("S"), Session::new(true));
        // The client's session sees a server: the default rules.
        let mut client = (Table::new(), Clock::new("C"), Session::new(false));
        server
            .0
            .set("settings/general/theme", json!("dark"), &mut server.1, 5);
        client.0.set(
            "settings/general/theme",
            json!("its own"),
            &mut client.1,
            99,
        );
        client.0.set("client/only", json!(1), &mut client.1, 99);
        let before = server.0.clone();
        sync(&mut server, &mut client);
        assert_eq!(server.0, before, "the server took nothing");
        assert_eq!(
            client.0.get("settings/general/theme"),
            Some(&json!("its own")),
            "newer stays"
        );
    }

    /// Secrets a client has no use for, and what its nodes work with.
    const KEPT_BACK: [&str; 5] = [
        "secret/accounts/ann",
        "secret/mqtt/password",
        "secret/mqtt/id_key",
        "secret/shared_slot",
        "secret/not_known_yet",
    ];
    const GIVEN: [&str; 4] = [
        "settings/general/theme",
        "secret/bonds/28:CD:C1:00:00:A1/record",
        "secret/shared_identity",
        "secret/identity",
    ];

    fn server_with_secrets(client: bool) -> (Table, Clock, Session) {
        let mut server = (Table::new(), Clock::new("S"), Session::new(client));
        for key in KEPT_BACK.iter().chain(&GIVEN) {
            server.0.set(key, json!(key), &mut server.1, 5);
        }
        server
    }

    #[test]
    fn a_client_is_never_given_the_secrets_it_doesnt_need() {
        // One that asks for them, as 0.9.4 does.
        let mut server = server_with_secrets(true);
        let mut client = (Table::new(), Clock::new("C"), Session::new(false));
        sync(&mut server, &mut client);
        let has: Vec<String> = client.0.index().into_iter().map(|(key, _)| key).collect();
        for key in GIVEN {
            assert!(has.iter().any(|k| k == key), "{key}");
        }
        assert_eq!(has.len(), GIVEN.len(), "{has:?}");
        // By name, however it knows it.
        let keys = KEPT_BACK.map(String::from).to_vec();
        let reply = server
            .2
            .answer(Share::Fetch(keys), &mut server.0, &mut server.1);
        assert_eq!(reply.send, [Share::Changes(vec![])]);
        // In step: the greeting is the whole exchange, on both sides.
        assert_eq!(sync(&mut server, &mut client), 1);
        // Live changes, and an index on its way.
        let all: Vec<String> = KEPT_BACK
            .iter()
            .chain(&GIVEN)
            .map(|k| (*k).into())
            .collect();
        let changes = server.0.changes_for(&all);
        let mut parts = Share::Changes(changes).to_parts().unwrap();
        parts.extend(Share::Index(server.0.index()).to_parts().unwrap());
        parts.extend(Session::greeting(&server.0, false).to_parts().unwrap());
        let mut session = Session::new(false);
        let given: Vec<Share> = for_client(&parts)
            .iter()
            .filter_map(|part| session.join(part).unwrap())
            .collect();
        let [Share::Changes(changes), Share::Index(index)] = given.as_slice() else {
            panic!("{given:?}");
        };
        assert_eq!((changes.len(), index.len()), (GIVEN.len(), GIVEN.len()));
        assert!(changes.iter().all(|c| client_may_read(&c.key)));
        assert!(index.iter().all(|(key, _)| client_may_read(key)));
    }

    #[test]
    fn a_client_and_a_server_of_different_versions_settle() {
        // A 0.9.4 client that holds the secrets already: one index each way
        // per digest, nothing asked for, and seen to be in step.
        let mut server = server_with_secrets(true);
        let mut old_client = server_with_secrets(false);
        assert!(sync(&mut server, &mut old_client) <= 3);
        let index = Share::Index(old_client.0.index());
        let reply = server.2.answer(index, &mut server.0, &mut server.1);
        assert!(reply.same_table && reply.send.is_empty());

        // A client of this version and a 0.9.4 server, which sends it all.
        let mut old_server = server_with_secrets(false);
        let mut client = (Table::new(), Clock::new("C"), Session::new(false));
        client.2.set_own_client(true);
        sync(&mut old_server, &mut client);
        assert_eq!(client.0.len(), GIVEN.len());
        assert!(sync(&mut old_server, &mut client) <= 3);
        let index = Share::Index(old_server.0.index());
        let reply = client.2.answer(index, &mut client.0, &mut client.1);
        assert!(reply.same_table && reply.caught_up && reply.send.is_empty());
        let secret = old_server.0.changes_for(&["secret/shared_slot".into()]);
        let reply = client
            .2
            .answer(Share::Changes(secret), &mut client.0, &mut client.1);
        assert_eq!((reply.left_out, reply.taken.len()), (1, 0));

        // A server that became a client: its copies go, without a marker.
        let mut was_server = server_with_secrets(false).0;
        assert!(was_server.drop_unreadable());
        assert!(!was_server.drop_unreadable());
        assert_eq!(was_server.len(), GIVEN.len());
        assert_eq!(was_server.client_digest(), old_server.0.client_digest());
    }

    #[test]
    fn clients_receive_but_never_send_changes() {
        let mut server = (Table::new(), Clock::new("S"), Session::new(true));
        let change = change(
            "settings/general/theme",
            Some(json!("x")),
            stamp(9, 0, "client"),
        );
        let reply = server
            .2
            .answer(Share::Changes(vec![change]), &mut server.0, &mut server.1);
        assert_eq!(reply.refused, 1);
        assert!(server.0.is_empty());
    }

    #[test]
    fn a_client_writes_only_what_running_its_nodes_needs() {
        let mut table = Table::new();
        let mut clock = Clock::new("S");
        table.set(
            "slots/0",
            json!({"state": "in_use", "signing": "aa"}),
            &mut clock,
            1,
        );
        let c = |key: &str, value: Option<Value>| change(key, value, stamp(9, 0, "client"));
        let may = |change: &Change, table: &Table| client_may_write("RC01", change, table);
        // Its own member item, as a client only.
        let me = json!({"name": "LAPTOP", "role": "client", "join": "j1", "slot": 2});
        assert!(may(&c("members/RC01", Some(me.clone())), &table));
        assert!(
            !may(
                &c(
                    "members/RC01",
                    Some(json!({"name": "LAPTOP", "join": "j1"}))
                ),
                &table
            ),
            "not a server"
        );
        assert!(
            !may(&c("members/RC02", Some(me.clone())), &table),
            "not another's"
        );
        table.set("members/RC01", me, &mut clock, 2);
        // Slots: free, or its own; never another server's.
        assert!(
            may(&c("slots/2", Some(json!({"state": "in_use"}))), &table),
            "its own"
        );
        assert!(
            may(&c("slots/5", Some(json!({"state": "in_use"}))), &table),
            "free"
        );
        assert!(!may(
            &c("slots/0", Some(json!({"state": "in_use", "signing": "bb"}))),
            &table
        ));
        assert!(!may(
            &c("slots/0", Some(json!({"state": "disabled"}))),
            &table
        ));
        // Nodes: new ones only. Pairings: added, not deleted.
        assert!(may(&c("nodes/N1", Some(json!({"since": 1}))), &table));
        table.set("nodes/N1", json!({"since": 1}), &mut clock, 3);
        assert!(!may(&c("nodes/N1", None), &table));
        // Where and when a node was last connected: its own, as the server.
        let last = |server: &str, at: u64| {
            json!({"since": 1, "last": {"at": at, "server": server, "link": "wifi",
                                        "where": "192.168.1.60:51234"}})
        };
        assert!(may(&c("nodes/N2", Some(last("RC01", 5))), &table), "new");
        assert!(!may(&c("nodes/N2", Some(last("RC02", 5))), &table));
        assert!(
            may(&c("nodes/N1", Some(last("RC01", 5))), &table),
            "its own"
        );
        assert!(!may(&c("nodes/N1", Some(last("RC02", 5))), &table));
        assert!(!may(&c("nodes/N1", Some(json!({"since": 2}))), &table));
        assert!(!may(
            &c("nodes/N1", Some(json!({"since": 1, "x": 1}))),
            &table
        ));
        table.set("nodes/N1", last("RC01", 5), &mut clock, 4);
        assert!(may(&c("nodes/N1", Some(last("RC01", 9))), &table), "newer");
        assert!(!may(&c("nodes/N1", Some(last("RC01", 4))), &table), "older");
        assert!(!may(&c("nodes/N1", Some(json!({"since": 1}))), &table));
        assert!(!may(&c("nodes/N1", None), &table));
        table.set("nodes/N1", last("RC02", 7), &mut clock, 5);
        assert!(may(&c("nodes/N1", Some(last("RC01", 9))), &table), "moved");
        assert!(may(&c("secret/bonds/AA", Some(json!("k"))), &table));
        assert!(!may(&c("secret/bonds/AA", None), &table));
        // Nothing else.
        for key in [
            "settings/general/theme",
            "per_server/RC01/general/autostart",
            "secret/identity",
        ] {
            assert!(!may(&c(key, Some(json!(1))), &table), "{key}");
        }
        // Not a slot another member has, though it says it's its own.
        table.set("members/RC02", json!({"slot": 0}), &mut clock, 6);
        let mine = json!({"name": "LAPTOP", "role": "client", "join": "j1", "slot": 0});
        table.set("members/RC01", mine, &mut clock, 6);
        assert!(!may(
            &c("slots/0", Some(json!({"state": "in_use"}))),
            &table
        ));
        // A client never makes itself a server, whatever it wrote before: one
        // that is let in again is made one by the server that did.
        table.set(
            "members/RC01",
            json!({"name": "LAPTOP", "role": "client", "join": "j1", "removed": true}),
            &mut clock,
            4,
        );
        for item in [
            json!({"name": "LAPTOP", "join": "j2"}),
            json!({"name": "LAPTOP", "join": "j2", "role": "server"}),
        ] {
            assert!(!may(&c("members/RC01", Some(item)), &table));
        }
        assert!(!may(
            &c(
                "members/RC01",
                Some(json!({"name": "LAPTOP", "join": "j1"}))
            ),
            &table
        ));
    }

    #[test]
    fn bad_parts_are_refused() {
        let mut table = Table::new();
        let mut clock = Clock::new("A");
        let mut session = Session::new(false);
        let part = |kind, more, body: &[u8]| Message::Share {
            kind,
            version: SHARE_VERSION,
            more,
            body: ShareBody(body.to_vec()),
        };
        assert_eq!(
            session
                .receive(
                    &part(kind::SHARE_DIGEST, false, &[1; 31]),
                    &mut table,
                    &mut clock
                )
                .unwrap_err(),
            ShareError::Malformed("SHARE_DIGEST")
        );
        assert!(session
            .receive(&part(kind::SHARE_INDEX, true, b"["), &mut table, &mut clock)
            .unwrap()
            .is_none());
        assert_eq!(
            session
                .receive(
                    &part(kind::SHARE_FETCH, false, b"]"),
                    &mut table,
                    &mut clock
                )
                .unwrap_err(),
            ShareError::Interleaved
        );
        let big = vec![b' '; PART_BODY];
        let mut result = Ok(None);
        for _ in 0..=MAX_BODY / PART_BODY {
            result = session.receive(
                &part(kind::SHARE_CHANGES, true, &big),
                &mut table,
                &mut clock,
            );
            if result.is_err() {
                break;
            }
        }
        assert_eq!(result.unwrap_err(), ShareError::TooLarge);
        assert!(session
            .receive(&Message::Ping { cookie: 1 }, &mut table, &mut clock)
            .is_err());
    }
}
