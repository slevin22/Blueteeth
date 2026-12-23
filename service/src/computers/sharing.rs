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
//! Settings about one server ([`LOCAL`]) have a cluster default and, per
//! server, an optional override ([`PER_SERVER`]); each server applies its
//! own override, else the default. A server joining a cluster keeps its own
//! values: those that differ from the cluster's defaults become its
//! overrides. [`ONLY_HERE`] fields are never shared. "This computer" (`this` in `computers.default` and
//! a device's `computer`) is shared as the computer's id and read back as
//! `this` on that computer.
//!
//! **Adopting:** a computer that joins a cluster takes the cluster's
//! settings: it publishes none of its own until it has caught up once from
//! a computer already in it (a `SHARE_CHANGES`, or an equal digest).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use log::{debug, info, warn};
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
/// The Home Assistant (MQTT) broker password with the broker it's for, as
/// the secrets folder keeps it: one setup for the cluster (secret item).
pub const MQTT_PASSWORD: &str = "secret/mqtt/password";
/// The key device ids in MQTT topics are made with (hex), so every server
/// names devices alike (secret item).
pub const MQTT_ID_KEY: &str = "secret/mqtt/id_key";
/// Where per-server fields are in the table: `per_server/default/<field>`
/// for the cluster default, `per_server/<server id>/<field>` for a server's
/// override.
pub const PER_SERVER: &str = "per_server/";
/// The "server" holding the cluster defaults under [`PER_SERVER`].
pub const DEFAULT_ID: &str = "default";
/// Fields that were once per server and no longer are: their per-server
/// values are removed ([`Sharing::tick`]). Home Assistant became one setup
/// for the cluster on 2026-12-17.
const RETIRED: &[&str] = &["mqtt/"];

/// Per-server fields never shared at all: paths on that PC, which another
/// server could otherwise point at its own files (a firmware image to sign,
/// a certificate authority to trust with the MQTT password).
pub const ONLY_HERE: &[&str] = &["advanced/firmware_file", "mqtt/ca_file"];
/// Fields about one server (paths in the settings document, `/` between
/// levels; a whole section when it names one): shared under [`PER_SERVER`],
/// never as plain settings.
pub const LOCAL: &[&str] = &[
    "general",
    // Home Assistant is one setup for the cluster (owner, 2026-12-17); only
    // a CA file, a path on that PC, stays each server's.
    "mqtt/ca_file",
    "network/wifi_nodes",
    // Which node the Pair page looks with: each server's window its own.
    "pairing/search_node",
    "network/discovery",
    "network/port",
    "network/lan_window",
    "advanced/usbip_port",
    "advanced/window_port",
    "advanced/log_detail",
    "advanced/keep_logs_days",
    "advanced/firmware_file",
    "advanced/update_url",
    "advanced/tray_only",
];
/// Deleted markers are pruned this often.
const PRUNE_EVERY_MS: u64 = 60 * 60 * 1000;

// =============================================================================
// Types
// =============================================================================

/// Reads and writes this computer's settings (the window's store).
pub trait SettingsIo: Send + Sync {
    /// The settings now.
    ///
    /// The sharing engine never calls these while holding its table, so
    /// they may take any lock (settings, pairings, identity, nodes).
    fn read(&self) -> Config;
    /// Replaces the settings with `next` (another computer's changes): saves
    /// the file and applies them as a change from the window would. `next`
    /// was made from `base`, the settings as read before; a field edited
    /// here since (the window doesn't wait for the sharing) must be kept:
    /// [`keep_edits_since`].
    fn write(&self, base: &Config, next: Config);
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
    /// The cluster's shared Bluetooth identity (hex): use it in place of
    /// this computer's.
    fn identity(&self, _identity: &str) {}
    /// The MQTT password record and id key (hex) now, if stored.
    fn read_mqtt(&self) -> MqttSecrets {
        MqttSecrets::default()
    }
    /// Another computer's MQTT secrets: the password record (`Some(None)`:
    /// removed) and the id key, each if it changed.
    fn mqtt(&self, _password: Option<Option<&str>>, _id_key: Option<&str>) {}
}

/// The MQTT secrets as kept (`crate::mqtt::secrets`).
#[derive(Default, Clone, PartialEq, Eq)]
pub struct MqttSecrets {
    /// The password record: the password and the broker it's for.
    pub password: Option<zeroize::Zeroizing<String>>,
    /// The id key, hex.
    pub id_key: Option<zeroize::Zeroizing<String>>,
}

/// This computer's side of the sharing.
#[derive(Default)]
pub struct Sharing {
    state: Mutex<Option<State>>,
    /// The settings store: read before the table is locked and written
    /// after it's let go, never under it (2026-12-17: the window held the
    /// settings while reading the table, and the tick the other way round).
    io: Mutex<Option<Arc<dyn SettingsIo>>>,
    /// Held from reading this computer's settings to applying the table's
    /// changes, so a tick can't stamp settings read before a change from
    /// another computer over it (2026-12-17). Only these threads take it;
    /// never the window, which holds the settings while reading the table.
    turn: Mutex<()>,
}

/// This computer's settings, pairings and identity, read before the table
/// is locked.
struct Local {
    config: Config,
    bonds: Value,
    identity: Option<String>,
    mqtt: MqttSecrets,
}

impl Local {
    fn read(io: &dyn SettingsIo) -> Self {
        Self {
            config: io.read(),
            bonds: io.read_bonds(),
            identity: io.read_identity(),
            mqtt: io.read_mqtt(),
        }
    }
}

/// What the table's changes call for here, done once it's let go.
#[derive(Default)]
struct Effects {
    /// The settings as read before (the base), and the table's.
    settings: Option<(Config, Config)>,
    bonds: Vec<(String, Option<Value>)>,
    identity: Option<String>,
    /// The MQTT password record (`Some(None)`: removed), if it changed.
    mqtt_password: Option<Option<zeroize::Zeroizing<String>>>,
    mqtt_id_key: Option<zeroize::Zeroizing<String>>,
}

impl Effects {
    fn apply(self, io: &dyn SettingsIo) {
        if let Some((base, next)) = self.settings {
            io.write(&base, next);
        }
        for (address, bond) in self.bonds {
            io.bond(&address, bond.as_ref());
        }
        if let Some(identity) = self.identity {
            io.identity(&identity);
        }
        if self.mqtt_password.is_some() || self.mqtt_id_key.is_some() {
            io.mqtt(
                self.mqtt_password
                    .as_ref()
                    .map(|p| p.as_deref().map(String::as_str)),
                self.mqtt_id_key.as_deref().map(String::as_str),
            );
        }
    }
}

struct State {
    own_id: String,
    table: Table,
    clock: Clock,
    /// One per link and direction (`true`: the connection this computer
    /// dialled), so two connections' parts never mix.
    sessions: HashMap<(String, bool), Session>,
    files: Option<(PathBuf, PathBuf)>,
    /// Not yet caught up from the cluster: publish nothing of its own.
    adopting: bool,
    dirty: bool,
    pruned_ms: u64,
    /// Cluster defaults this server seeded (no default yet) and hasn't
    /// heard back about: if another server's seed wins, this server keeps
    /// its own value as an override.
    seeded: std::collections::HashSet<String>,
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

/// The settings from the table (`next`, made from `base`, the settings as
/// read then) with every field edited here since kept as `current` has it.
///
/// Without this, an edit made in the window while another computer's
/// change was being applied was lost: the window doesn't wait for the
/// sharing, and `next` replaced the settings whole (2026-12-18, the
/// container test: a device set to play on one server went back to the
/// one before, when a player pin from that server arrived in the same
/// second). The kept edits are stamped at the next tick, newer than what
/// was received, so every computer ends with them.
#[must_use]
pub fn keep_edits_since(base: &Config, current: &Config, next: Config) -> Config {
    if base == current {
        return next;
    }
    let as_value = |c: &Config| serde_json::to_value(c).ok();
    let (Some(b), Some(c), Some(n)) = (as_value(base), as_value(current), as_value(&next)) else {
        return next;
    };
    match merge_edits(Some(&b), Some(&c), Some(n)) {
        Some(merged) => serde_json::from_value(merged).unwrap_or(next),
        None => next,
    }
}

/// [`keep_edits_since`] on values (`None`: not there): `next`, except where
/// `current` differs from `base`.
fn merge_edits(
    base: Option<&Value>,
    current: Option<&Value>,
    next: Option<Value>,
) -> Option<Value> {
    if base == current {
        return next;
    }
    let (Some(Value::Object(current)), Some(Value::Object(mut next))) = (current, next.clone())
    else {
        // A leaf (or a field added or removed) edited here: kept.
        return current.cloned();
    };
    let base = base.and_then(Value::as_object);
    let mut names: Vec<String> = current.keys().cloned().collect();
    names.extend(next.keys().cloned());
    names.extend(base.into_iter().flat_map(|b| b.keys().cloned()));
    names.sort();
    names.dedup();
    for name in names {
        let merged = merge_edits(
            base.and_then(|b| b.get(&name)),
            current.get(&name),
            next.remove(&name),
        );
        if let Some(value) = merged {
            next.insert(name, value);
        }
    }
    Some(Value::Object(next))
}

/// Collects the leaf fields of `value` at `path` (objects are walked into).
fn leaves(path: &str, value: &Value, out: &mut Vec<(String, Value)>) {
    match value {
        Value::Object(fields) => {
            for (name, value) in fields {
                leaves(&format!("{path}/{name}"), value, out);
            }
        }
        _ => out.push((path.to_owned(), value.clone())),
    }
}

/// This server's per-server fields, one per leaf: (path, value), such as
/// `("advanced/window_port", 47800)`.
#[must_use]
pub fn per_server_fields(config: &Config) -> Vec<(String, Value)> {
    let doc = serde_json::to_value(config).unwrap_or(Value::Null);
    let mut out = Vec::new();
    for path in LOCAL {
        if let Some(value) = doc.pointer(&format!("/{path}")) {
            leaves(path, value, &mut out);
        }
    }
    out.retain(|(path, _)| !ONLY_HERE.iter().any(|only| path == only));
    out
}

fn per_server_key(server: &str, path: &str) -> String {
    format!("{PER_SERVER}{server}/{path}")
}

/// `config` with its per-server fields set from `table`: this server's
/// override, else the cluster default, else as it was.
///
/// # Errors
/// If the result isn't a valid settings file.
fn with_per_server(config: Config, table: &Table, own_id: &str) -> Result<Config, String> {
    let mut doc = serde_json::to_value(&config).map_err(|e| e.to_string())?;
    let mut changed = false;
    for (path, value) in per_server_fields(&config) {
        let effective = table
            .get(&per_server_key(own_id, &path))
            .or_else(|| table.get(&per_server_key(DEFAULT_ID, &path)));
        if let Some(effective) = effective.filter(|e| **e != value) {
            put(&mut doc, &path, effective.clone());
            changed = true;
        }
    }
    if !changed {
        return Ok(config);
    }
    serde_json::from_value(doc).map_err(|e| e.to_string())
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
        *lock(&self.io) = Some(Arc::from(io));
        *lock(&self.state) = Some(State {
            own_id: own_id.to_owned(),
            table,
            clock: Clock::new(own_id),
            sessions: HashMap::new(),
            files,
            adopting,
            dirty: false,
            pruned_ms: 0,
            seeded: std::collections::HashSet::new(),
        });
    }

    fn io(&self) -> Option<Arc<dyn SettingsIo>> {
        lock(&self.io).clone()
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
        let Some(io) = self.io() else {
            return Vec::new();
        };
        let _turn = lock(&self.turn);
        let local = Local::read(&*io);
        let mut guard = lock(&self.state);
        let Some(state) = guard.as_mut() else {
            return Vec::new();
        };
        let mut changes = Self::stamp_local(state, &local, now_ms);
        let effects = Effects {
            identity: Self::identity_to_take(state, &local),
            ..Effects::default()
        };
        if now_ms.saturating_sub(state.pruned_ms) >= PRUNE_EVERY_MS {
            state.pruned_ms = now_ms;
            changes.extend(Self::drop_old_per_server(state, &local.config, now_ms));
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
        drop(guard);
        effects.apply(&*io);
        if changes.is_empty() {
            Vec::new()
        } else {
            as_parts(&Share::Changes(changes))
        }
    }

    /// Deletes per-server values for fields that are no longer per server
    /// (such as the Home Assistant ones, one setup for the cluster since
    /// 2026-12-17): they were ignored, now they're gone everywhere.
    /// Only fields in [`RETIRED`] are removed, so a server on an older
    /// build never deletes a newer build's fields.
    fn drop_old_per_server(state: &mut State, config: &Config, now_ms: u64) -> Vec<Change> {
        let fields: Vec<String> = per_server_fields(config)
            .into_iter()
            .map(|(p, _)| p)
            .collect();
        let old: Vec<String> = state
            .table
            .live_under(PER_SERVER)
            .filter(|(rest, _)| {
                rest.split_once('/').is_some_and(|(_, field)| {
                    RETIRED.iter().any(|r| field.starts_with(r))
                        && !fields.iter().any(|f| f == field)
                })
            })
            .map(|(rest, _)| format!("{PER_SERVER}{rest}"))
            .collect();
        old.iter()
            .filter_map(|key| {
                debug!("sharing: {key} is no longer per server; removed");
                state.table.delete(key, &mut state.clock, now_ms)
            })
            .collect()
    }

    /// One received share message part from computer `id`, on the
    /// connection this computer dialled (`dialled`) or the one it took.
    pub fn receive(&self, id: &str, dialled: bool, part: &Message) -> Received {
        let Some(io) = self.io() else {
            return Received::default();
        };
        let _turn = lock(&self.turn);
        let here = Local::read(&*io);
        let mut effects = Effects::default();
        let received = match lock(&self.state).as_mut() {
            Some(state) => Self::receive_in(state, &here, &mut effects, id, dialled, part),
            None => Received::default(),
        };
        effects.apply(&*io);
        received
    }

    /// [`receive`](Self::receive) with the table locked.
    fn receive_in(
        state: &mut State,
        here: &Local,
        effects: &mut Effects,
        id: &str,
        dialled: bool,
        part: &Message,
    ) -> Received {
        // Edits made here since the last tick are stamped first, or
        // settings written from the table below would undo them.
        let local = Self::stamp_local(state, here, share::now_ms());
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
        // A client (its member item says so) writes only what running its
        // nodes needs (`crate::share::client_may_write`).
        let is_client = table
            .get(&format!("{}{id}", crate::share::MEMBER_PREFIX))
            .and_then(|m| m.get("role"))
            .and_then(Value::as_str)
            == Some("client");
        session.set_client(is_client.then(|| id.to_owned()));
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
        let own_prefix = per_server_key(&state.own_id, "");
        let default_prefix = per_server_key(DEFAULT_ID, "");
        let settings_changed = reply.taken.iter().any(|c| {
            c.key.starts_with(SETTINGS)
                || c.key.starts_with(&own_prefix)
                || c.key.starts_with(&default_prefix)
        });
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
        // A default this server seeded, replaced by another server's seed
        // made at the same time: this server keeps its own value.
        let own_values: HashMap<String, Value> =
            per_server_fields(&here.config).into_iter().collect();
        let mut kept = Vec::new();
        for change in &reply.taken {
            if !state.seeded.remove(&change.key) {
                continue;
            }
            let Some(path) = change.key.strip_prefix(&default_prefix) else {
                continue;
            };
            let own = per_server_key(&state.own_id, path);
            match own_values.get(path) {
                Some(value)
                    if state.table.get(&own).is_none()
                        && state.table.get(&change.key) != Some(value) =>
                {
                    kept.extend(state.table.set(
                        &own,
                        value.clone(),
                        &mut state.clock,
                        share::now_ms(),
                    ));
                }
                _ => {}
            }
        }
        // A seed race is settled in the first exchange with another server.
        let digest = matches!(part, Message::Share { kind, .. }
            if *kind == crate::tunnel::message::kind::SHARE_DIGEST);
        if got_changes || digest {
            state.seeded.clear();
        }
        if !kept.is_empty() {
            let parts = as_parts(&Share::Changes(kept));
            received.replies.extend(parts.iter().cloned());
            received.pass_on.extend(parts);
        }
        let mut just_joined = false;
        if state.adopting && (got_changes || caught_up_by_digest) {
            state.adopting = false;
            just_joined = true;
            info!("sharing: caught up from {id}; settings shared from now on");
            // This server's own values stay: those that differ from the
            // cluster's defaults become its overrides.
            let kept = Self::stamp_per_server(state, &here.config, share::now_ms(), true);
            if !kept.is_empty() {
                let parts = as_parts(&Share::Changes(kept));
                received.replies.extend(parts.iter().cloned());
                received.pass_on.extend(parts);
            }
        }
        if !state.adopting {
            if settings_changed || just_joined {
                Self::write_settings(state, &here.config, effects);
            }
            Self::apply_secrets(state, &reply.taken, effects);
            effects.identity = Self::identity_to_take(state, here);
        }
        received
    }

    /// Stamps what changed here (settings, pairings, identity) since last
    /// looked; nothing while adopting.
    fn stamp_local(state: &mut State, here: &Local, now_ms: u64) -> Vec<Change> {
        if state.adopting {
            return Vec::new();
        }
        let doc = to_shared(&here.config, &state.own_id);
        let mut changes = state
            .table
            .set_document(SETTINGS, &doc, &mut state.clock, now_ms);
        changes.extend(
            state
                .table
                .set_document(BONDS, &here.bonds, &mut state.clock, now_ms),
        );
        // Only the cluster's first: one that differs is taken from the table
        // (`identity_to_take`), never replaced by this computer's.
        let first = here
            .identity
            .as_ref()
            .filter(|_| state.table.get(IDENTITY).is_none());
        if let Some(identity) = first {
            changes.extend(state.table.set(
                IDENTITY,
                Value::String(identity.clone()),
                &mut state.clock,
                now_ms,
            ));
        }
        let mqtt = [
            (MQTT_PASSWORD, &here.mqtt.password),
            (MQTT_ID_KEY, &here.mqtt.id_key),
        ];
        for (key, value) in mqtt {
            changes.extend(match value {
                Some(value) => state.table.set(
                    key,
                    Value::String(value.to_string()),
                    &mut state.clock,
                    now_ms,
                ),
                // Removed here. An id key is never removed, only replaced.
                None if key == MQTT_PASSWORD => state.table.delete(key, &mut state.clock, now_ms),
                None => None,
            });
        }
        changes.extend(Self::stamp_per_server(state, &here.config, now_ms, false));
        changes
    }

    /// Records this server's per-server values: an edit here changes its
    /// override (made if its value now differs from the default); a field
    /// with no default yet seeds the default, except when `joining`: a
    /// server that just caught up may not have every default yet (the first
    /// changes can come before them), and its newer seed would replace the
    /// cluster's, so it makes its own override instead.
    fn stamp_per_server(
        state: &mut State,
        config: &Config,
        now_ms: u64,
        joining: bool,
    ) -> Vec<Change> {
        let mut changes = Vec::new();
        for (path, value) in per_server_fields(config) {
            let own = per_server_key(&state.own_id, &path);
            let default = per_server_key(DEFAULT_ID, &path);
            let key = match (state.table.get(&own), state.table.get(&default)) {
                (Some(o), _) if *o == value => None,
                (Some(_), _) => Some(own),
                (None, None) if joining => Some(own),
                (None, None) => Some(default),
                (None, Some(d)) if *d == value => None,
                (None, Some(_)) => Some(own),
            };
            if let Some(key) = key {
                if key.starts_with(&per_server_key(DEFAULT_ID, "")) {
                    state.seeded.insert(key.clone());
                }
                changes.extend(state.table.set(&key, value, &mut state.clock, now_ms));
            }
        }
        changes
    }

    /// The cluster's identity, if this computer uses another or none. Asked of
    /// the table rather than of the changes just taken, so a computer whose
    /// own differs for any reason comes back to the cluster's.
    fn identity_to_take(state: &State, here: &Local) -> Option<String> {
        if state.adopting {
            return None;
        }
        let theirs = state.table.get(IDENTITY)?.as_str()?;
        (here.identity.as_deref() != Some(theirs)).then(|| theirs.to_owned())
    }

    /// Hands pairings and MQTT secrets taken from another computer to this
    /// one's books.
    fn apply_secrets(state: &State, taken: &[Change], effects: &mut Effects) {
        let mut addresses: Vec<&str> = taken
            .iter()
            .filter_map(|c| c.key.strip_prefix(BONDS)?.split('/').next())
            .collect();
        addresses.dedup();
        for address in addresses {
            let bond = state.table.document(&format!("{BONDS}{address}/"));
            let has_record = bond.get("record").is_some();
            effects
                .bonds
                .push((address.to_owned(), has_record.then_some(bond)));
        }
        if taken.iter().any(|c| c.key == MQTT_PASSWORD) {
            effects.mqtt_password = Some(match state.table.get(MQTT_PASSWORD) {
                Some(Value::String(record)) => Some(zeroize::Zeroizing::new(record.clone())),
                _ => None,
            });
        }
        if taken.iter().any(|c| c.key == MQTT_ID_KEY) {
            if let Some(Value::String(key)) = state.table.get(MQTT_ID_KEY) {
                effects.mqtt_id_key = Some(zeroize::Zeroizing::new(key.clone()));
            }
        }
    }

    fn write_settings(state: &State, current: &Config, effects: &mut Effects) {
        let doc = state.table.document(SETTINGS);
        let next = from_shared(&doc, current, &state.own_id)
            .and_then(|next| with_per_server(next, &state.table, &state.own_id));
        match next {
            Ok(next) => effects.settings = Some((current.clone(), next)),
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

    /// Sets a per-server field: the cluster default (`server` `None`) or a
    /// server's override (`value` `None` clears it, back to the default),
    /// and applies it here if it changes this server's value. Returns the
    /// changes as messages for every link.
    ///
    /// # Errors
    /// An unknown field, a value of the wrong kind, clearing the default, or
    /// sharing not started (said for the window).
    pub fn set_per_server(
        &self,
        server: Option<&str>,
        path: &str,
        value: Option<Value>,
    ) -> Result<Vec<Message>, String> {
        let io = self.io().ok_or("Sharing hasn't started")?;
        let _turn = lock(&self.turn);
        let here = Local::read(&*io);
        let mut effects = Effects::default();
        let result = {
            let mut guard = lock(&self.state);
            let state = guard.as_mut().ok_or("Sharing hasn't started")?;
            Self::set_per_server_in(state, &here, &mut effects, server, path, value)
        };
        effects.apply(&*io);
        result
    }

    /// [`set_per_server`](Self::set_per_server) with the table locked.
    fn set_per_server_in(
        state: &mut State,
        here: &Local,
        effects: &mut Effects,
        server: Option<&str>,
        path: &str,
        value: Option<Value>,
    ) -> Result<Vec<Message>, String> {
        let current = &here.config;
        if !per_server_fields(current).iter().any(|(p, _)| p == path) {
            return Err(format!("{path} isn't a setting that can differ per server"));
        }
        if let Some(value) = &value {
            let mut doc = serde_json::to_value(current).map_err(|e| e.to_string())?;
            put(&mut doc, path, value.clone());
            serde_json::from_value::<Config>(doc)
                .map_err(|_| format!("That isn't a valid value for {path}"))?;
        }
        if server.is_none() && value.is_none() {
            return Err("The cluster default can't be cleared".to_owned());
        }
        let now = share::now_ms();
        // Edits here not yet stamped go first, or writing below undoes them.
        let mut changes = Self::stamp_local(state, here, now);
        let key = per_server_key(server.unwrap_or(DEFAULT_ID), path);
        changes.extend(match value {
            Some(value) => state.table.set(&key, value, &mut state.clock, now),
            None => state.table.delete(&key, &mut state.clock, now),
        });
        if changes.is_empty() {
            return Ok(Vec::new());
        }
        state.dirty = true;
        if !state.adopting {
            Self::write_settings(state, current, effects);
        }
        Ok(as_parts(&Share::Changes(changes)))
    }

    /// The per-server fields for the window: `{fields: [path, ...],
    /// defaults: {path: value}, servers: {id: {path: value}}}` (overrides
    /// only).
    #[must_use]
    pub fn per_server_json(&self) -> Value {
        let guard = lock(&self.state);
        let Some(state) = guard.as_ref() else {
            return Value::Null;
        };
        // The field list is the same in every settings file; reading this
        // server's here would wait on a caller holding the settings.
        let fields: Vec<String> = per_server_fields(&Config::default())
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        let mut defaults = serde_json::Map::new();
        let mut servers = serde_json::Map::new();
        for (key, value) in state.table.live_under(PER_SERVER) {
            let Some((server, path)) = key.split_once('/') else {
                continue;
            };
            if server == DEFAULT_ID {
                defaults.insert(path.to_owned(), value.clone());
            } else {
                let entry = servers
                    .entry(server.to_owned())
                    .or_insert_with(|| Value::Object(serde_json::Map::new()));
                if let Value::Object(fields) = entry {
                    fields.insert(path.to_owned(), value.clone());
                }
            }
        }
        serde_json::json!({ "fields": fields, "defaults": defaults, "servers": servers })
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
        fn write(&self, base: &Config, next: Config) {
            let mut config = lock(&self.0);
            *config = keep_edits_since(base, &config, next);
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
    fn a_device_moved_on_after_its_player_was_set_where_it_played() {
        // The multi-computer test: main sends a pad to desk, desk pins
        // its player, then main sends it to den.
        const MAIN: &str = "RC0000000000000A";
        const DESK: &str = "RC0000000000000B";
        const DEN: &str = "RC0000000000000C";
        let (a, a_store) = computer(MAIN, false);
        let (b, b_store) = computer(DESK, false);
        a.tick(1_000);
        b.tick(1_000);
        link((MAIN, &a), (DESK, &b));
        let send = |from: (&str, &Sharing), to: (&str, &Sharing), now: u64| {
            let live = from.1.tick(now);
            for part in &live {
                let _ = to.1.receive(from.0, true, part);
            }
        };
        a_store.edit(|c| {
            c.devices.insert("AA".into(), device("pad", DESK));
        });
        send((MAIN, &a), (DESK, &b), 2_000);
        assert_eq!(b_store.get().devices["AA"].computer, "this");
        b_store.edit(|c| c.devices.get_mut("AA").unwrap().player = "3".into());
        send((DESK, &b), (MAIN, &a), 3_000);
        assert_eq!(a_store.get().devices["AA"].player, "3");
        assert_eq!(a_store.get().devices["AA"].computer, DESK);
        a_store.edit(|c| c.devices.get_mut("AA").unwrap().computer = DEN.into());
        send((MAIN, &a), (DESK, &b), 4_000);
        assert_eq!(b_store.get().devices["AA"].computer, DEN, "desk follows");
        send((DESK, &b), (MAIN, &a), 5_000);
        send((MAIN, &a), (DESK, &b), 6_000);
        assert_eq!(a_store.get().devices["AA"].computer, DEN, "main keeps den");
        assert_eq!(a_store.get().devices["AA"].player, "3");
    }

    #[test]
    fn an_edit_made_while_a_change_is_applied_is_kept() {
        // Main read its settings, desk's player pin came in, and meanwhile
        // the window sent the pad to den: both stay.
        let mut base = Config::default();
        base.devices
            .insert("AA".into(), device("pad", "RC0000000000000B"));
        let mut current = base.clone();
        current.devices.get_mut("AA").unwrap().computer = "RC0000000000000C".into();
        let mut next = base.clone();
        next.devices.get_mut("AA").unwrap().player = "3".into();
        let merged = keep_edits_since(&base, &current, next.clone());
        assert_eq!(merged.devices["AA"].computer, "RC0000000000000C");
        assert_eq!(merged.devices["AA"].player, "3");
        // Nothing edited meanwhile: the table's settings as they are.
        assert_eq!(keep_edits_since(&base, &base, next.clone()), next);
    }

    #[test]
    fn devices_added_or_removed_meanwhile_stay_so() {
        let mut base = Config::default();
        base.devices.insert("AA".into(), device("pad", "this"));
        let mut current = base.clone();
        current
            .devices
            .insert("BB".into(), device("new pad", "this"));
        current.devices.remove("AA");
        let mut next = base.clone();
        next.devices
            .insert("CC".into(), device("their pad", "this"));
        let merged = keep_edits_since(&base, &current, next);
        assert!(merged.devices.contains_key("BB"), "added here");
        assert!(!merged.devices.contains_key("AA"), "removed here");
        assert!(merged.devices.contains_key("CC"), "added there");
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
        fn write(&self, base: &Config, next: Config) {
            self.0.write(base, next);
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
    fn a_joining_computer_gives_up_its_own_identity() {
        let (a, a_books) = computer_with_books("RC0000000000000A", false);
        let (b, b_books) = computer_with_books("RC0000000000000B", true);
        lock(&a_books.0).1 = Some("1d".into());
        lock(&b_books.0).1 = Some("2e".into());
        a.tick(1_000);
        b.tick(1_000);
        link(("RC0000000000000A", &a), ("RC0000000000000B", &b));
        for part in &b.tick(2_000) {
            a.receive("RC0000000000000B", true, part);
        }
        a.tick(3_000);
        assert_eq!(lock(&b_books.0).1.as_deref(), Some("1d"), "B took it");
        assert_eq!(lock(&a_books.0).1.as_deref(), Some("1d"), "A kept it");
    }

    #[test]
    fn an_identity_other_than_the_clusters_is_never_shared() {
        let (a, books) = computer_with_books("RC0000000000000A", false);
        lock(&books.0).1 = Some("1d".into());
        a.tick(1_000);
        lock(&books.0).1 = Some("2e".into());
        a.tick(2_000);
        assert_eq!(a.get(IDENTITY), Some(json!("1d")));
        assert_eq!(lock(&books.0).1.as_deref(), Some("1d"));
    }

    /// The MQTT secrets as a store keeps them (password record, id key).
    type MqttState = (Option<String>, Option<String>);
    #[derive(Clone, Default)]
    struct MqttBooks(Arc<Mutex<MqttState>>);

    struct WithMqtt(Store, MqttBooks);

    impl SettingsIo for WithMqtt {
        fn read(&self) -> Config {
            self.0.read()
        }
        fn write(&self, base: &Config, next: Config) {
            self.0.write(base, next);
        }
        fn read_mqtt(&self) -> MqttSecrets {
            let books = lock(&self.1 .0);
            MqttSecrets {
                password: books.0.clone().map(zeroize::Zeroizing::new),
                id_key: books.1.clone().map(zeroize::Zeroizing::new),
            }
        }
        fn mqtt(&self, password: Option<Option<&str>>, id_key: Option<&str>) {
            let mut books = lock(&self.1 .0);
            if let Some(password) = password {
                books.0 = password.map(str::to_owned);
            }
            if let Some(key) = id_key {
                books.1 = Some(key.to_owned());
            }
        }
    }

    #[test]
    fn old_home_assistant_overrides_are_removed_and_real_ones_kept() {
        let (a, _store) = computer("RC0000000000000A", false);
        let now = share::now_ms();
        a.tick(now);
        {
            let mut guard = lock(&a.state);
            let state = guard.as_mut().unwrap();
            for (key, value) in [
                ("per_server/RC0000000000000B/mqtt/base_topic", json!("old")),
                (
                    "per_server/RC0000000000000B/general/autostart",
                    json!(false),
                ),
                ("per_server/RC0000000000000B/future/thing", json!(1)),
            ] {
                state.table.set(key, value, &mut state.clock, now);
            }
        }
        let changes = a.tick(now + PRUNE_EVERY_MS);
        assert!(!changes.is_empty(), "the removal is sent on");
        let guard = lock(&a.state);
        let table = &guard.as_ref().unwrap().table;
        assert_eq!(
            table.get("per_server/RC0000000000000B/mqtt/base_topic"),
            None
        );
        assert_eq!(
            table.get("per_server/RC0000000000000B/general/autostart"),
            Some(&json!(false))
        );
        assert_eq!(
            table.get("per_server/RC0000000000000B/future/thing"),
            Some(&json!(1)),
            "a newer build's field"
        );
    }

    #[test]
    fn home_assistant_is_one_setup_for_the_cluster() {
        const A: &str = "RC0000000000000A";
        const B: &str = "RC0000000000000B";
        let (a_store, b_store) = (Store::default(), Store::default());
        let (a_books, b_books) = (MqttBooks::default(), MqttBooks::default());
        let (a, b) = (Sharing::default(), Sharing::default());
        a.start(
            A,
            None,
            Box::new(WithMqtt(a_store.clone(), a_books.clone())),
            false,
        );
        b.start(
            B,
            None,
            Box::new(WithMqtt(b_store.clone(), b_books.clone())),
            true,
        );
        a_store.edit(|c| c.settings.mqtt.host = "broker.lan".into());
        a_store.edit(|c| c.settings.mqtt.ca_file = "C:\\a.pem".into());
        *lock(&a_books.0) = (Some("record".into()), Some("aa".into()));
        // B made its own id key before joining: the cluster's wins.
        lock(&b_books.0).1 = Some("bb".into());
        a.tick(1_000);
        link((A, &a), (B, &b));
        assert_eq!(b_store.get().settings.mqtt.host, "broker.lan", "shared");
        assert_eq!(b_store.get().settings.mqtt.ca_file, "", "a path on A only");
        assert_eq!(
            *lock(&b_books.0),
            (Some("record".into()), Some("aa".into()))
        );
        // The password removed on A: removed on B.
        lock(&a_books.0).0 = None;
        for part in &a.tick(2_000) {
            b.receive(A, false, part);
        }
        assert_eq!(lock(&b_books.0).0, None);
        assert_eq!(
            lock(&b_books.0).1.as_deref(),
            Some("aa"),
            "the id key stays"
        );
        assert!(a
            .changes()
            .iter()
            .filter(|c| c.key.contains("mqtt/"))
            .filter(|c| !c.key.starts_with(SETTINGS))
            .all(|c| c.key.starts_with(crate::share::SECRET_PREFIX)));
    }

    #[test]
    fn an_adopting_computer_publishes_nothing_until_caught_up() {
        let (b, b_store) = computer("RC0000000000000B", true);
        b_store.edit(|c| c.settings.controllers.rumble = 99);
        assert!(b.tick(1_000).is_empty());
        assert!(b.changes().is_empty());
    }

    /// Delivers `parts` from `from` to each of `to`, and their replies back.
    fn to_all(from: (&str, &Sharing), to: &[(&str, &Sharing)], parts: &[Message]) {
        for other in to {
            deliver(from, *other, parts.to_vec());
        }
    }

    #[test]
    fn per_server_defaults_reach_servers_without_their_own() {
        const A: &str = "RC0000000000000A";
        const B: &str = "RC0000000000000B";
        let (a, a_store) = computer(A, false);
        let (b, b_store) = computer(B, true);
        b_store.edit(|c| c.settings.network.port = 50001);
        a.tick(1_000);
        link((A, &a), (B, &b));
        // B joined: its own port became its override; the rest match.
        let json = b.per_server_json();
        assert_eq!(json["servers"][B]["network/port"], json!(50001));
        assert_eq!(json["defaults"]["network/port"], json!(47130));
        assert!(json["fields"]
            .as_array()
            .unwrap()
            .contains(&json!("advanced/window_port")));
        assert!(!json["fields"]
            .as_array()
            .unwrap()
            .contains(&json!("advanced/firmware_file")));

        // A new default reaches A, not B (overridden).
        let parts = a
            .set_per_server(None, "network/port", Some(json!(47200)))
            .unwrap();
        to_all((A, &a), &[(B, &b)], &parts);
        assert_eq!(a_store.get().settings.network.port, 47200);
        assert_eq!(b_store.get().settings.network.port, 50001);
        // Cleared from A's window, B's override goes: B takes the default.
        let parts = a.set_per_server(Some(B), "network/port", None).unwrap();
        to_all((A, &a), &[(B, &b)], &parts);
        assert_eq!(b_store.get().settings.network.port, 47200);
        // A default for a field neither overrides reaches both.
        let parts = b
            .set_per_server(None, "advanced/log_detail", Some(json!("detailed")))
            .unwrap();
        to_all((B, &b), &[(A, &a)], &parts);
        assert_eq!(a_store.get().settings.advanced.log_detail, "detailed");
        assert_eq!(b_store.get().settings.advanced.log_detail, "detailed");
        // An edit on A's own settings page is A's override only.
        a_store.edit(|c| c.settings.general.theme = "light".into());
        let parts = a.tick(5_000);
        to_all((A, &a), &[(B, &b)], &parts);
        assert_eq!(
            b.per_server_json()["servers"][A]["general/theme"],
            json!("light")
        );
        assert_ne!(b_store.get().settings.general.theme, "light");

        assert!(
            a.set_per_server(None, "network/port", None).is_err(),
            "default can't be cleared"
        );
        assert!(
            a.set_per_server(None, "network/port", Some(json!("x")))
                .is_err(),
            "wrong kind"
        );
        assert!(
            a.set_per_server(None, "controllers/rumble", Some(json!(1)))
                .is_err(),
            "shared, not per server"
        );
    }

    #[test]
    fn a_server_joining_before_the_defaults_arrive_never_replaces_them() {
        const A: &str = "RC0000000000000A";
        const B: &str = "RC0000000000000B";
        let (a, a_store) = computer(A, false);
        let (b, b_store) = computer(B, true);
        b_store.edit(|c| c.settings.network.port = 50001);
        a.tick(1_000); // A seeds the defaults
                       // B's first news from A is one later change, without the defaults:
                       // B is caught up by it, and its own value must stay its own.
        a_store.edit(|c| c.settings.controllers.rumble = 1);
        let first = a.tick(2_000);
        deliver((A, &a), (B, &b), first);
        link((A, &a), (B, &b));
        assert_eq!(
            a_store.get().settings.network.port,
            47130,
            "A keeps its own"
        );
        assert_eq!(
            b_store.get().settings.network.port,
            50001,
            "B keeps its own"
        );
        let json = a.per_server_json();
        assert_eq!(json["defaults"]["network/port"], json!(47130));
        assert_eq!(json["servers"][B]["network/port"], json!(50001));
    }

    #[test]
    fn defaults_seeded_at_once_keep_each_servers_value() {
        const A: &str = "RC0000000000000A";
        const B: &str = "RC0000000000000B";
        let (a, a_store) = computer(A, false);
        let (b, b_store) = computer(B, false);
        a_store.edit(|c| c.settings.general.theme = "dark".into());
        b_store.edit(|c| c.settings.general.theme = "light".into());
        a.tick(1_000);
        b.tick(2_000);
        link((A, &a), (B, &b));
        link((A, &a), (B, &b));
        assert_eq!(a_store.get().settings.general.theme, "dark");
        assert_eq!(b_store.get().settings.general.theme, "light");
        assert_eq!(
            a.per_server_json(),
            b.per_server_json(),
            "both see the same"
        );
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
