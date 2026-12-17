//! Sharing the settings between the computers of a cluster over their links
//! (docs/clustering.md, "Sharing: how it works"; the table itself is
//! `crate::share`).
//!
//! [`Sharing`] holds this computer's table. Every second [`Sharing::tick`]
//! compares the settings file with the table and stamps what changed here
//! (the changes go to every linked computer); [`Sharing::receive`] takes
//! another computer's share messages and, when they change settings,
//! writes the settings file from the table.
//!
//! Settings about one computer stay on it ([`LOCAL`]) until per-computer
//! overrides are built. "This computer" (`this` in `computers.default` and
//! a device's `computer`) is shared as the computer's id and read back as
//! `this` on that computer.
//!
//! **Adopting:** a computer that joins a cluster takes the cluster's
//! settings: it publishes none of its own until it has caught up once from
//! a computer already in it (a `SHARE_CHANGES`, or an equal digest).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use log::{info, warn};
use serde_json::Value;

use crate::share::{self, Change, Clock, Session, Share, Table};
use crate::tunnel::message::Message;
use crate::web::settings::Config;

// =============================================================================
// Constants
// =============================================================================

/// Where the settings file's fields are in the table.
pub const SETTINGS: &str = "settings/";
/// Where the pairings are: `secret/bonds/<address>/record` (the record,
/// keys and all, as hex) and `.../name` (secret items: stored apart, never
/// logged).
pub const BONDS: &str = "secret/bonds/";
/// The shared Bluetooth identity (hex), a secret item.
pub const IDENTITY: &str = "secret/identity";
/// Fields about one computer, kept off the table (paths in the settings
/// document, `/` between levels; a whole section when it names one).
pub const LOCAL: &[&str] = &[
    "general",
    "mqtt",
    "network/wifi_nodes",
    "network/discovery",
    "network/port",
    "network/lan_window",
    "advanced/usbip_port",
    "advanced/window_port",
    "advanced/log_detail",
    "advanced/keep_logs_days",
    "advanced/firmware_file",
    "advanced/update_url",
];
/// Deleted markers are pruned this often.
const PRUNE_EVERY_MS: u64 = 60 * 60 * 1000;

// =============================================================================
// Types
// =============================================================================

/// Reads and writes this computer's settings (the window's store).
pub trait SettingsIo: Send + Sync {
    /// The settings now.
    fn read(&self) -> Config;
    /// Replaces the settings with `next` (another computer's changes): saves
    /// the file and applies them as a change from the window would.
    fn write(&self, next: Config);
    /// The pairings now: `{address: {"record": hex, "name": text}}`.
    fn read_bonds(&self) -> Value {
        Value::Object(serde_json::Map::new())
    }
    /// Another computer's pairing for `address`: `{"record", "name"}` to
    /// keep (and copy to this computer's nodes), `None` to forget.
    fn bond(&self, _address: &str, _bond: Option<&Value>) {}
    /// The shared Bluetooth identity now (hex), if there is one.
    fn read_identity(&self) -> Option<String> {
        None
    }
    /// Another computer's shared Bluetooth identity (hex): adopt it.
    fn identity(&self, _identity: &str) {}
}

/// This computer's side of the sharing.
#[derive(Default)]
pub struct Sharing {
    state: Mutex<Option<State>>,
}

struct State {
    own_id: String,
    table: Table,
    clock: Clock,
    /// One per link and direction (`true`: the connection this computer
    /// dialled), so two connections' parts never mix.
    sessions: HashMap<(String, bool), Session>,
    io: Box<dyn SettingsIo>,
    files: Option<(PathBuf, PathBuf)>,
    /// Not yet caught up from the cluster: publish nothing of its own.
    adopting: bool,
    dirty: bool,
    pruned_ms: u64,
}

/// What a received share message calls for.
#[derive(Debug, Default)]
pub struct Received {
    /// Messages to send back on the same connection.
    pub replies: Vec<Message>,
    /// Changes newly taken, as messages: send on to the other computers.
    pub pass_on: Vec<Message>,
}

// =============================================================================
// Helpers
// =============================================================================

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The field at `path` in `doc`, removed.
fn take(doc: &mut Value, path: &str) -> Option<Value> {
    let (parent, last) = match path.rsplit_once('/') {
        Some((parent, last)) => (doc.pointer_mut(&format!("/{parent}"))?, last),
        None => (doc, path),
    };
    parent.as_object_mut()?.remove(last)
}

/// Puts `value` at `path` in `doc`, making objects on the way.
fn put(doc: &mut Value, path: &str, value: Value) {
    let mut at = doc;
    let parts: Vec<&str> = path.split('/').collect();
    for (i, part) in parts.iter().enumerate() {
        if !at.is_object() {
            *at = Value::Object(serde_json::Map::new());
        }
        let Value::Object(fields) = at else {
            return;
        };
        if i + 1 == parts.len() {
            fields.insert((*part).to_owned(), value);
            return;
        }
        at = fields
            .entry((*part).to_owned())
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
    }
}

/// Every place "this computer" can be named: `computers.default` and each
/// device's `computer`.
fn each_computer_field(doc: &mut Value, mut f: impl FnMut(&mut Value)) {
    if let Some(default) = doc.pointer_mut("/computers/default") {
        f(default);
    }
    if let Some(Value::Object(devices)) = doc.get_mut("devices") {
        for device in devices.values_mut() {
            if let Some(computer) = device.get_mut("computer") {
                f(computer);
            }
        }
    }
}

/// The settings as shared: without [`LOCAL`] fields, `this` as `own_id`.
#[must_use]
pub fn to_shared(config: &Config, own_id: &str) -> Value {
    let mut doc = serde_json::to_value(config).unwrap_or(Value::Null);
    for path in LOCAL {
        take(&mut doc, path);
    }
    each_computer_field(&mut doc, |value| {
        if value.as_str() == Some("this") {
            *value = Value::String(own_id.to_owned());
        }
    });
    doc
}

/// The settings from the shared `doc`, with this computer's [`LOCAL`]
/// fields from `current` and its own id as `this`.
///
/// # Errors
/// If the result isn't a valid settings file (another version's fields).
pub fn from_shared(doc: &Value, current: &Config, own_id: &str) -> Result<Config, String> {
    let mut doc = doc.clone();
    let mut local = serde_json::to_value(current).map_err(|e| e.to_string())?;
    for path in LOCAL {
        take(&mut doc, path);
        if let Some(value) = take(&mut local, path) {
            put(&mut doc, path, value);
        }
    }
    each_computer_field(&mut doc, |value| {
        if value.as_str() == Some(own_id) {
            *value = Value::String("this".into());
        }
    });
    serde_json::from_value(doc).map_err(|e| e.to_string())
}

fn as_parts(share: &Share) -> Vec<Message> {
    share.to_parts().unwrap_or_else(|e| {
        warn!("sharing: can't send a share message: {e}");
        Vec::new()
    })
}

// =============================================================================
// Public API
// =============================================================================

impl Sharing {
    /// Starts sharing as computer `own_id`: reads the table from `files`
    /// (data folder, secrets folder; `None` keeps it in memory), and
    /// `adopting` when this computer is to take the cluster's settings
    /// (see the module notes; only if the table is new).
    pub fn start(
        &self,
        own_id: &str,
        files: Option<(PathBuf, PathBuf)>,
        io: Box<dyn SettingsIo>,
        adopting: bool,
    ) {
        let table = match &files {
            Some((data, secrets)) => Table::load(data, secrets).unwrap_or_else(|e| {
                warn!("sharing: can't read the shared table ({e}); starting afresh");
                Table::new()
            }),
            None => Table::new(),
        };
        let adopting = adopting && table.is_empty();
        if adopting {
            info!("sharing: taking the cluster's settings once linked");
        }
        *lock(&self.state) = Some(State {
            own_id: own_id.to_owned(),
            table,
            clock: Clock::new(own_id),
            sessions: HashMap::new(),
            io,
            files,
            adopting,
            dirty: false,
            pruned_ms: 0,
        });
    }

    /// Whether [`Sharing::start`] ran.
    #[must_use]
    pub fn started(&self) -> bool {
        lock(&self.state).is_some()
    }

    /// Drops what's held for a computer's links (removed, or reconnecting).
    pub fn forget_link(&self, id: &str, dialled: bool) {
        if let Some(state) = lock(&self.state).as_mut() {
            state.sessions.remove(&(id.to_owned(), dialled));
        }
    }

    /// Takes everything from the cluster afresh (this computer just joined
    /// one): the settings items go, and it adopts.
    pub fn join_cluster(&self) {
        if let Some(state) = lock(&self.state).as_mut() {
            state.table = Table::new();
            state.adopting = true;
            state.dirty = true;
            info!("sharing: joined; taking the cluster's settings once linked");
        }
    }

    /// The digest to greet a link with, as parts.
    #[must_use]
    pub fn greeting(&self) -> Vec<Message> {
        lock(&self.state)
            .as_ref()
            .map(|state| as_parts(&Session::greeting(&state.table)))
            .unwrap_or_default()
    }

    /// Stamps what changed in the settings here since the last tick, saves
    /// the table if it changed, and prunes old markers now and then.
    /// Returns the changes as messages for every link.
    pub fn tick(&self, now_ms: u64) -> Vec<Message> {
        let mut guard = lock(&self.state);
        let Some(state) = guard.as_mut() else {
            return Vec::new();
        };
        let changes = Self::stamp_local(state, now_ms);
        if now_ms.saturating_sub(state.pruned_ms) >= PRUNE_EVERY_MS {
            state.pruned_ms = now_ms;
            if state.table.prune(now_ms) > 0 {
                state.dirty = true;
            }
        }
        if !changes.is_empty() || state.dirty {
            state.dirty = false;
            if let Some((data, secrets)) = &state.files {
                if let Err(e) = state.table.save(data, secrets) {
                    warn!("sharing: can't save the shared table: {e}");
                    state.dirty = true;
                }
            }
        }
        if changes.is_empty() {
            Vec::new()
        } else {
            as_parts(&Share::Changes(changes))
        }
    }

    /// One received share message part from computer `id`, on the
    /// connection this computer dialled (`dialled`) or the one it took.
    pub fn receive(&self, id: &str, dialled: bool, part: &Message) -> Received {
        let mut guard = lock(&self.state);
        let Some(state) = guard.as_mut() else {
            return Received::default();
        };
        // Edits made here since the last tick are stamped first, or
        // settings written from the table below would undo them.
        let local = Self::stamp_local(state, share::now_ms());
        let local = if local.is_empty() {
            Vec::new()
        } else {
            state.dirty = true;
            as_parts(&Share::Changes(local))
        };
        let State {
            table,
            clock,
            sessions,
            ..
        } = state;
        let session = sessions
            .entry((id.to_owned(), dialled))
            .or_insert_with(|| Session::new(false));
        let caught_up_by_digest = matches!(part, Message::Share { kind, more: false, body, .. }
                if *kind == crate::tunnel::message::kind::SHARE_DIGEST && body.0 == table.digest());
        let reply = match session.receive(part, table, clock) {
            Ok(Some(reply)) => reply,
            Ok(None) => {
                return Received {
                    replies: local.clone(),
                    pass_on: local,
                }
            }
            Err(e) => {
                warn!("sharing: from {id}: {e}");
                return Received {
                    replies: local.clone(),
                    pass_on: local,
                };
            }
        };
        if reply.refused > 0 {
            info!(
                "sharing: {} change(s) from {id} refused (a disabled slot or a removed computer)",
                reply.refused
            );
        }
        let got_changes = matches!(part, Message::Share { kind, .. }
            if *kind == crate::tunnel::message::kind::SHARE_CHANGES);
        let settings_changed = reply.taken.iter().any(|c| c.key.starts_with(SETTINGS));
        let mut received = Received {
            replies: local.clone(),
            pass_on: local,
        };
        received
            .replies
            .extend(reply.send.iter().flat_map(as_parts));
        if !reply.taken.is_empty() {
            state.dirty = true;
            received
                .pass_on
                .extend(as_parts(&Share::Changes(reply.taken.clone())));
        }
        if state.adopting && (got_changes || caught_up_by_digest) {
            state.adopting = false;
            info!("sharing: caught up from {id}; settings shared from now on");
        }
        if !state.adopting {
            if settings_changed {
                Self::write_settings(state);
            }
            Self::apply_secrets(state, &reply.taken);
        }
        received
    }

    /// Stamps what changed here (settings, pairings, identity) since last
    /// looked; nothing while adopting.
    fn stamp_local(state: &mut State, now_ms: u64) -> Vec<Change> {
        if state.adopting {
            return Vec::new();
        }
        let doc = to_shared(&state.io.read(), &state.own_id);
        let mut changes = state
            .table
            .set_document(SETTINGS, &doc, &mut state.clock, now_ms);
        let bonds = state.io.read_bonds();
        changes.extend(
            state
                .table
                .set_document(BONDS, &bonds, &mut state.clock, now_ms),
        );
        if let Some(identity) = state.io.read_identity() {
            changes.extend(state.table.set(
                IDENTITY,
                Value::String(identity),
                &mut state.clock,
                now_ms,
            ));
        }
        changes
    }

    /// Hands pairings and the identity taken from another computer to this
    /// one's books.
    fn apply_secrets(state: &State, taken: &[Change]) {
        let mut addresses: Vec<&str> = taken
            .iter()
            .filter_map(|c| c.key.strip_prefix(BONDS)?.split('/').next())
            .collect();
        addresses.dedup();
        for address in addresses {
            let bond = state.table.document(&format!("{BONDS}{address}/"));
            let has_record = bond.get("record").is_some();
            state.io.bond(address, has_record.then_some(&bond));
        }
        if taken.iter().any(|c| c.key == IDENTITY) {
            if let Some(Value::String(identity)) = state.table.get(IDENTITY) {
                state.io.identity(identity);
            }
        }
    }

    fn write_settings(state: &mut State) {
        let doc = state.table.document(SETTINGS);
        match from_shared(&doc, &state.io.read(), &state.own_id) {
            Ok(next) => state.io.write(next),
            Err(e) => warn!("sharing: the shared settings don't fit this version ({e}); kept"),
        }
    }

    /// One item's value, if it's there and not deleted.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<Value> {
        lock(&self.state).as_ref()?.table.get(key).cloned()
    }

    /// The live items under `prefix`, keyed by what follows it.
    #[must_use]
    pub fn under(&self, prefix: &str) -> Vec<(String, Value)> {
        lock(&self.state).as_ref().map_or_else(Vec::new, |state| {
            state
                .table
                .live_under(prefix)
                .map(|(k, v)| (k.to_owned(), v.clone()))
                .collect()
        })
    }

    /// Sets (or with `None` deletes) one item here; returns the change as
    /// messages for every link (empty if nothing changed or not started).
    pub fn set(&self, key: &str, value: Option<Value>) -> Vec<Message> {
        let mut guard = lock(&self.state);
        let Some(state) = guard.as_mut() else {
            return Vec::new();
        };
        let now = share::now_ms();
        let change = match value {
            Some(value) => state.table.set(key, value, &mut state.clock, now),
            None => state.table.delete(key, &mut state.clock, now),
        };
        match change {
            Some(change) => {
                state.dirty = true;
                as_parts(&Share::Changes(vec![change]))
            }
            None => Vec::new(),
        }
    }

    /// Whether this computer is still taking the cluster's state (joined,
    /// not yet caught up): it publishes nothing of its own until then.
    #[must_use]
    pub fn adopting(&self) -> bool {
        lock(&self.state)
            .as_ref()
            .is_some_and(|state| state.adopting)
    }

    /// The table's items (for tests and the window).
    #[must_use]
    pub fn changes(&self) -> Vec<Change> {
        lock(&self.state)
            .as_ref()
            .map(|state| {
                let keys: Vec<String> = state.table.index().into_iter().map(|(k, _)| k).collect();
                state.table.changes_for(&keys)
            })
            .unwrap_or_default()
    }
}

/// Wall time for [`Sharing::tick`].
#[must_use]
pub fn now_ms() -> u64 {
    share::now_ms()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::web::settings::DeviceSettings;
    use serde_json::json;
    use std::sync::Arc;

    #[derive(Clone, Default)]
    struct Store(Arc<Mutex<Config>>);

    impl SettingsIo for Store {
        fn read(&self) -> Config {
            lock(&self.0).clone()
        }
        fn write(&self, next: Config) {
            *lock(&self.0) = next;
        }
    }

    impl Store {
        fn edit(&self, f: impl FnOnce(&mut Config)) {
            f(&mut lock(&self.0));
        }
        fn get(&self) -> Config {
            lock(&self.0).clone()
        }
    }

    fn computer(id: &str, adopting: bool) -> (Sharing, Store) {
        let store = Store::default();
        let sharing = Sharing::default();
        sharing.start(id, None, Box::new(store.clone()), adopting);
        (sharing, store)
    }

    /// Delivers `parts` from `from` to `to`, and the answers back, until
    /// quiet; pass-ons are dropped (two computers).
    fn deliver(from: (&str, &Sharing), to: (&str, &Sharing), parts: Vec<Message>) {
        let mut back = Vec::new();
        for part in &parts {
            back.extend(to.1.receive(from.0, false, part).replies);
        }
        if !back.is_empty() {
            deliver(to, from, back);
        }
    }

    fn link(a: (&str, &Sharing), b: (&str, &Sharing)) {
        deliver(a, b, a.1.greeting());
        deliver(b, a, b.1.greeting());
    }

    fn device(name: &str, computer: &str) -> DeviceSettings {
        DeviceSettings {
            name: Some(name.into()),
            computer: computer.into(),
            ..DeviceSettings::default()
        }
    }

    #[test]
    fn local_fields_stay_and_this_travels_as_the_id() {
        let mut config = Config::default();
        config.settings.network.port = 50000;
        config.settings.computers.default = "this".into();
        config.devices.insert("AA".into(), device("pad", "this"));
        let doc = to_shared(&config, "RC0000000000000A");
        assert!(doc.pointer("/network/port").is_none());
        assert!(doc.get("general").is_none());
        assert_eq!(
            doc.pointer("/computers/default"),
            Some(&json!("RC0000000000000A"))
        );
        assert_eq!(
            doc.pointer("/devices/AA/computer"),
            Some(&json!("RC0000000000000A"))
        );
        let mut other = Config::default();
        other.settings.network.port = 47130;
        let there = from_shared(&doc, &other, "RC0000000000000B").unwrap();
        assert_eq!(there.settings.network.port, 47130, "its own port");
        assert_eq!(there.devices["AA"].computer, "RC0000000000000A");
        let back = from_shared(&doc, &config, "RC0000000000000A").unwrap();
        assert_eq!(back, config, "round trip at home");
    }

    #[test]
    fn a_change_on_one_computer_reaches_the_other() {
        let (a, a_store) = computer("RC0000000000000A", false);
        let (b, b_store) = computer("RC0000000000000B", true);
        a_store.edit(|c| c.settings.controllers.rumble = 30);
        b_store.edit(|c| c.settings.controllers.rumble = 99);
        b_store.edit(|c| c.settings.network.port = 50001);
        a.tick(1_000);
        b.tick(2_000);
        link(("RC0000000000000A", &a), ("RC0000000000000B", &b));
        assert_eq!(
            b_store.get().settings.controllers.rumble,
            30,
            "B adopted A's"
        );
        assert_eq!(
            b_store.get().settings.network.port,
            50001,
            "but kept its port"
        );
        // From now on B shares too: its edit reaches A as a live change.
        b_store.edit(|c| {
            c.devices.insert("AA".into(), device("den pad", "this"));
        });
        let live = b.tick(3_000);
        assert!(!live.is_empty());
        let mut pass = Vec::new();
        for part in &live {
            pass.extend(a.receive("RC0000000000000B", true, part).pass_on);
        }
        assert!(!pass.is_empty(), "taken: passed on to others");
        let on_a = a_store.get();
        assert_eq!(on_a.devices["AA"].name.as_deref(), Some("den pad"));
        assert_eq!(
            on_a.devices["AA"].computer, "RC0000000000000B",
            "B's id on A"
        );
        // Nothing echoes back: A's next tick has nothing new.
        assert!(a.tick(4_000).is_empty());
    }

    #[test]
    fn an_edit_not_yet_ticked_survives_a_change_from_elsewhere() {
        let (a, a_store) = computer("RC0000000000000A", false);
        let (b, b_store) = computer("RC0000000000000B", false);
        a.tick(1_000);
        b.tick(1_000);
        link(("RC0000000000000A", &a), ("RC0000000000000B", &b));
        // A edits, and before its next tick a change from B arrives.
        a_store.edit(|c| c.settings.players.on_leave = "close".into());
        b_store.edit(|c| c.settings.controllers.rumble = 5);
        let from_b = b.tick(2_000);
        let mut back = Vec::new();
        for part in &from_b {
            back.extend(a.receive("RC0000000000000B", true, part).replies);
        }
        let on_a = a_store.get();
        assert_eq!(on_a.settings.players.on_leave, "close", "A's edit kept");
        assert_eq!(on_a.settings.controllers.rumble, 5, "B's change taken");
        // A's edit went back to B with the answer.
        for part in &back {
            b.receive("RC0000000000000A", false, part);
        }
        assert_eq!(b_store.get().settings.players.on_leave, "close");
    }

    /// A store with pairings and an identity, as the window's books hold
    /// them.
    type BookState = (serde_json::Map<String, Value>, Option<String>);
    #[derive(Clone, Default)]
    struct Books(Arc<Mutex<BookState>>);

    struct WithBooks(Store, Books);

    impl SettingsIo for WithBooks {
        fn read(&self) -> Config {
            self.0.read()
        }
        fn write(&self, next: Config) {
            self.0.write(next);
        }
        fn read_bonds(&self) -> Value {
            Value::Object(lock(&self.1 .0).0.clone())
        }
        fn bond(&self, address: &str, bond: Option<&Value>) {
            let mut books = lock(&self.1 .0);
            match bond {
                Some(bond) => books.0.insert(address.into(), bond.clone()),
                None => books.0.remove(address),
            };
        }
        fn read_identity(&self) -> Option<String> {
            lock(&self.1 .0).1.clone()
        }
        fn identity(&self, identity: &str) {
            lock(&self.1 .0).1 = Some(identity.into());
        }
    }

    fn computer_with_books(id: &str, adopting: bool) -> (Sharing, Books) {
        let books = Books::default();
        let sharing = Sharing::default();
        sharing.start(
            id,
            None,
            Box::new(WithBooks(Store::default(), books.clone())),
            adopting,
        );
        (sharing, books)
    }

    #[test]
    fn pairings_and_the_identity_are_shared_and_merged_on_joining() {
        let (a, a_books) = computer_with_books("RC0000000000000A", false);
        let (b, b_books) = computer_with_books("RC0000000000000B", true);
        lock(&a_books.0).0.insert(
            "AA:AA:AA:AA:AA:AA".into(),
            json!({"record": "a1", "name": "pad"}),
        );
        lock(&a_books.0).1 = Some("1d".into());
        // B, joining, has a pairing of its own: kept, and shared once caught up.
        lock(&b_books.0).0.insert(
            "BB:BB:BB:BB:BB:BB".into(),
            json!({"record": "b1", "name": ""}),
        );
        a.tick(1_000);
        b.tick(1_000);
        link(("RC0000000000000A", &a), ("RC0000000000000B", &b));
        assert_eq!(lock(&b_books.0).0["AA:AA:AA:AA:AA:AA"]["record"], "a1");
        assert_eq!(
            lock(&b_books.0).1.as_deref(),
            Some("1d"),
            "the cluster's identity"
        );
        let from_b = b.tick(2_000);
        for part in &from_b {
            a.receive("RC0000000000000B", true, part);
        }
        assert_eq!(lock(&a_books.0).0["BB:BB:BB:BB:BB:BB"]["record"], "b1");
        // Forgotten on A: forgotten on B.
        lock(&a_books.0).0.remove("AA:AA:AA:AA:AA:AA");
        for part in &a.tick(3_000) {
            b.receive("RC0000000000000A", false, part);
        }
        assert!(!lock(&b_books.0).0.contains_key("AA:AA:AA:AA:AA:AA"));
        // The records live only under the secret prefix.
        assert!(a
            .changes()
            .iter()
            .filter(|c| c.key.contains("record"))
            .all(|c| c.key.starts_with(crate::share::SECRET_PREFIX)));
    }

    #[test]
    fn an_adopting_computer_publishes_nothing_until_caught_up() {
        let (b, b_store) = computer("RC0000000000000B", true);
        b_store.edit(|c| c.settings.controllers.rumble = 99);
        assert!(b.tick(1_000).is_empty());
        assert!(b.changes().is_empty());
    }

    #[test]
    fn joining_a_cluster_drops_this_computers_items() {
        let (a, a_store) = computer("RC0000000000000A", false);
        a_store.edit(|c| c.settings.controllers.rumble = 1);
        a.tick(1_000);
        assert!(!a.changes().is_empty());
        a.join_cluster();
        assert!(a.changes().is_empty());
        assert!(a.tick(2_000).is_empty(), "adopting");
    }
}
