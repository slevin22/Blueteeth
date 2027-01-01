//! Sharing the settings between the computers of a cluster over their links
//! (docs/clustering.md, "Sharing: how it works"; the table itself is
//! `crate::share`).
//!
//! [`Sharing`] holds this computer's table. Every second [`Sharing::tick`]
//! looks whether anything changed here ([`Marks`]) and stamps what did
//! (the changes go to every linked computer); [`Sharing::receive`] takes
//! another computer's share messages and, when they change settings,
//! writes the settings file from the table.
//!
//! Settings about one server ([`LOCAL`]) have a cluster default and, per
//! server, an optional override ([`PER_SERVER`]); each server applies its
//! own override, else the default. A server joining a cluster keeps its own
//! values: those that differ from the cluster's defaults become its
//! overrides (but [`FROM_CLUSTER`]'s it takes). [`ONLY_HERE`] fields are never shared. "This computer" (`this` in `computers.default` and
//! a device's `computer`) is shared as the computer's id and read back as
//! `this` on that computer.
//!
//! **Adopting:** a computer that joins a cluster, or that is in one and lost
//! its table, takes the cluster's settings: it publishes none of its own until
//! it has caught up once from a computer already in it (the whole answer to
//! its `SHARE_FETCH`, or an equal digest). A live change that comes first
//! doesn't count: the rest of the table is still missing. Whether it is
//! adopting is saved with the table.
//!
//! **What counts as an edit here** is a field that differs from when it was
//! last looked at, never one that differs from the table: that may be a value
//! this computer couldn't apply or a file it couldn't read.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use log::{debug, info, warn};
use serde_json::Value;

use crate::private_files;
use crate::settings::Config;
use crate::share::{self, Adopting, Change, Clock, Fields, Loaded, Session, Share, Table};
use crate::sync::lock;
use crate::tunnel::message::{Message, SharedIdentity};

// =============================================================================
// Constants
// =============================================================================

/// Where the settings file's fields are in the table.
pub const SETTINGS: &str = "settings/";
/// Where the pairings are: `secret/bonds/<address>/record` (the record,
/// keys and all, as hex) and `.../name` (secret items: stored apart, never
/// logged).
pub const BONDS: &str = "secret/bonds/";
/// The devices somebody approved, by address (`crate::web::approvals`).
pub const APPROVED: &str = "approved/";
/// The shared Bluetooth identity (hex), a secret item. Written once, by the
/// first server to have one, and never replaced by a server's own.
pub const IDENTITY: &str = "secret/shared_identity";
/// Where versions up to 0.5.0 have the identity. They write their own over it,
/// so it is only read by a server joining a cluster that has no [`IDENTITY`]
/// yet, and only written while it isn't there, for them to take.
pub const OLD_IDENTITY: &str = "secret/identity";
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
/// a certificate authority to trust with the MQTT password); developer mode
/// and its link, which an older server can't read; and the nodes it has
/// borrowed. A field, or a whole section.
pub const ONLY_HERE: &[&str] = &[
    "advanced/firmware_file",
    "advanced/window_files",
    "advanced/developer",
    "advanced/progress_url",
    "mqtt/ca_file",
    "borrowed_nodes",
    "borrowed_devices",
];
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
    "network/only_local",
    "network/allow_subnets",
    "network/block_subnets",
    "network/quiet_wifi",
    "advanced/usbip_port",
    "advanced/window_port",
    "advanced/log_detail",
    "advanced/keep_logs_days",
    "advanced/firmware_file",
    "advanced/window_files",
    "advanced/developer",
    "advanced/progress_url",
    "advanced/update_url",
    "advanced/tray_only",
    "borrowed_nodes",
    "borrowed_devices",
];
/// Fields of [`LOCAL`] a joining server takes from the cluster rather than
/// keeping its own (owner, 2026-12-23): a new server has Wi-Fi nodes off, and
/// would stay off in a cluster that uses them. It can still be given its own
/// value afterwards.
const FROM_CLUSTER: &[&str] = &["network/wifi_nodes"];
/// Sections of the settings with one entry per device or node: an entry or a
/// field the table lacks was removed. Any other field is always there, so one
/// the table lacks is a server's that doesn't know it, and stays as it is.
const ENTRIES: &[&str] = &[
    "devices",
    "nodes",
    "forgotten",
    "quick_switches",
    "rooms",
    "server_rooms",
    "moved_away",
    "button_profiles",
    "console_presets",
    "console_nodes",
    "console_own",
    "console_wake",
    "node_looks",
    "gradients",
    "automations",
    "played_before",
    "automations_active",
    "server_cards",
    "solo",
    "lent",
];
/// Whether `key` (a [`SETTINGS`] item) is new in 0.9.0, so that a settings
/// file from before can't have it.
fn since_rooms(key: &str) -> bool {
    let Some(field) = key.strip_prefix(SETTINGS) else {
        return false;
    };
    let mut parts = field.split('/');
    let section = parts.next().unwrap_or_default();
    match section {
        "rooms" | "server_rooms" | "rooms_made" | "moved_away" | "button_profiles"
        | "automations" | "played_before" | "automations_active" | "server_cards"
        | "quick_popup" => true,
        // `<section>/<id>/<field>`
        "nodes" | "quick_switches" => parts.nth(1) == Some("room"),
        "devices" | "forgotten" => matches!(
            parts.nth(1),
            Some("room" | "buttons" | "buttons_on" | "buttons_now" | "player_on")
        ),
        _ => false,
    }
}
/// Whether `key` is of the console presets, which a settings file of a version
/// before 0.9.7 can't have.
fn of_console_presets(key: &str) -> bool {
    let field = key.strip_prefix(SETTINGS).unwrap_or_default();
    field.starts_with("console_presets/") || field.starts_with("console_nodes/")
}
/// Whether `key` is of `section`, which a settings file of a version before
/// 0.9.8 can't have.
fn of_section(key: &str, section: &str) -> bool {
    let field = key.strip_prefix(SETTINGS).unwrap_or_default();
    field.split('/').next() == Some(section)
}
/// This computer's data is looked at this often even when [`Marks`] say
/// nothing changed, in case they missed something.
const LOOK_EVERY_MS: u64 = 60 * 1000;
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
    /// [`keep_edits_since`]. Whether it could be saved.
    fn write(&self, base: &Config, next: Config) -> bool;
    /// What tells whether anything here changed, without reading it all;
    /// `None` if that can't be told. A change must always change it: what only
    /// might is caught by the next look ([`LOOK_EVERY_MS`]).
    fn marks(&self) -> Option<Marks> {
        None
    }
    /// What couldn't be read when the service started. It is taken from the
    /// table, and what stands in for it is never shared.
    fn unread(&self) -> Unread {
        Unread::default()
    }
    /// The pairings now: `{address: {"record": hex, "name": text}}`.
    fn read_bonds(&self) -> Value {
        Value::Object(serde_json::Map::new())
    }
    /// Another computer's pairing for `address`: `{"record", "name"}` to
    /// keep (and copy to this computer's nodes), `None` to forget. Whether it
    /// could be used.
    fn bond(&self, _address: &str, _bond: Option<&Value>) -> bool {
        true
    }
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
    /// removed) and the id key, each if it changed. Whether they were stored.
    fn mqtt(&self, _password: Option<Option<&str>>, _id_key: Option<&str>) -> bool {
        true
    }
}

/// What [`SettingsIo::marks`] compares: equal marks, nothing changed here.
#[derive(Clone, PartialEq)]
pub struct Marks {
    /// The settings.
    pub config: Config,
    /// `BondBook::revision` of the pairings.
    pub bonds: u64,
    /// The shared Bluetooth identity.
    pub identity: Option<SharedIdentity>,
    /// Each file with an MQTT secret: when it was written and its length, or
    /// `None` if it isn't there.
    pub files: Vec<Option<(std::time::SystemTime, u64)>>,
}

/// This computer's stores that weren't there or couldn't be read.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Unread {
    /// The settings file.
    pub settings: bool,
    /// The pairings.
    pub bonds: bool,
    /// The MQTT password record.
    pub mqtt_password: bool,
}

/// The MQTT secrets as kept (`crate::mqtt::secrets`).
#[derive(Default, Clone, PartialEq, Eq)]
pub struct MqttSecrets {
    /// The password record: the password and the broker it's for.
    pub password: Option<zeroize::Zeroizing<String>>,
    /// The id key, hex.
    pub id_key: Option<zeroize::Zeroizing<String>>,
    /// There is a password record, but it can't be read now: `password` is
    /// `None` without having been removed.
    pub password_unread: bool,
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

/// This computer's shared data as last looked at, and as the table's changes
/// left it since: what differs from it is an edit made here.
#[derive(Default)]
struct Seen {
    /// The settings, by table key.
    settings: Fields,
    /// The per-server fields, by path.
    per_server: Fields,
    /// The pairings, by table key.
    bonds: Fields,
    mqtt: MqttSecrets,
}

impl Seen {
    fn of(here: &Local, own_id: &str) -> Self {
        Self {
            settings: share::flatten(SETTINGS, &to_shared(&here.config, own_id)),
            per_server: per_server_fields(&here.config).into_iter().collect(),
            bonds: share::flatten(BONDS, &here.bonds),
            mqtt: here.mqtt.clone(),
        }
    }
}

struct State {
    own_id: String,
    /// This PC is a client (`crate::role`): in a cluster with a server it
    /// holds only what a client may read, and shares no MQTT secret.
    client: bool,
    table: Table,
    clock: Clock,
    /// One per link and direction (`true`: the connection this computer
    /// dialled), so two connections' parts never mix.
    sessions: HashMap<(String, bool), Session>,
    files: Option<(PathBuf, PathBuf)>,
    /// Not yet caught up from the cluster: publish nothing of its own.
    adopting: Option<Adopting>,
    /// `None` until this computer's data was first looked at.
    seen: Option<Seen>,
    /// Taken just before this computer's data was last looked at by a tick,
    /// and when that was (ms). `None`: the next tick looks.
    looked: Option<(Marks, u64)>,
    /// What the table's files hold.
    written: share::Written,
    /// When each other computer last had the same table as this one (ms).
    in_step: HashMap<String, u64>,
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
    out.retain(|(path, _)| {
        let within = |only: &str| path.strip_prefix(only).is_some_and(|r| r.starts_with('/'));
        !ONLY_HERE.iter().any(|only| path == only || within(only))
    });
    out
}

fn per_server_key(server: &str, path: &str) -> String {
    format!("{PER_SERVER}{server}/{path}")
}

/// The value of the per-server field `path` for server `own_id`: its
/// override, else the cluster default.
fn effective<'a>(table: &'a Table, own_id: &str, path: &str) -> Option<&'a Value> {
    table
        .get(&per_server_key(own_id, path))
        .or_else(|| table.get(&per_server_key(DEFAULT_ID, path)))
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
        if let Some(effective) = effective(table, own_id, &path).filter(|e| **e != value) {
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
/// fields from `current` and its own id as `this`. A field `doc` lacks or that
/// this version can't read is as in `current` (but see [`ENTRIES`]).
///
/// # Errors
/// If the result isn't a valid settings file.
pub fn from_shared(doc: &Value, current: &Config, own_id: &str) -> Result<Config, String> {
    let parse = |fields: &Fields| -> Result<Config, String> {
        let mut doc = share::unflatten(fields.iter().map(|(k, v)| (k.as_str(), v)));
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
        // A value out of range here would make the file unreadable at the next
        // start.
        let config: Config = serde_json::from_value(doc).map_err(|e| e.to_string())?;
        config.check().map_err(|e| e.to_string())?;
        Ok(config)
    };
    let own = share::flatten("", &to_shared(current, own_id));
    let mut fields: Fields = own
        .iter()
        .filter(|(key, _)| !ENTRIES.contains(&key.split('/').next().unwrap_or_default()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    fields.extend(share::flatten("", doc));
    parse(&fields).or_else(|_| {
        // Another version's: each field that can't be read alone is left out.
        fields.retain(|key, value| {
            let alone = Fields::from([(key.clone(), value.clone())]);
            if parse(&alone).is_ok() {
                return true;
            }
            debug!("sharing: this version can't use {SETTINGS}{key}");
            own.get(key).is_some_and(|mine| {
                value.clone_from(mine);
                true
            })
        });
        parse(&fields)
    })
}

fn as_parts(share: &Share) -> Vec<Message> {
    share.to_parts().unwrap_or_else(|e| {
        warn!("sharing: can't send a share message: {e}");
        Vec::new()
    })
}

/// Moves a file that can't be read out of the way of the next one saved.
fn keep_aside(file: &Path) {
    match private_files::keep_aside(file) {
        Ok(Some(aside)) => warn!("sharing: {} kept as {}", file.display(), aside.display()),
        Ok(None) => {}
        Err(e) => warn!("sharing: can't keep {} aside: {e}", file.display()),
    }
}

impl State {
    /// The exchange on computer `id`'s connection (`dialled`, or taken).
    fn session(&mut self, id: &str, dialled: bool) -> &mut Session {
        self.sessions
            .entry((id.to_owned(), dialled))
            .or_insert_with(|| Session::new(false))
    }

    /// Whether computer `id` is a client: its member item says so. One
    /// without an item is a server that hasn't caught up yet: only a code
    /// somebody typed, or a server's introduction, gives a computer a link.
    fn is_client(&self, id: &str) -> bool {
        self.table
            .get(&format!("{}{id}", share::MEMBER_PREFIX))
            .and_then(|m| m.get("role"))
            .and_then(Value::as_str)
            == Some("client")
    }

    /// Whether another member, not removed, is a server.
    fn has_another_server(&self) -> bool {
        self.table
            .live_under(share::MEMBER_PREFIX)
            .any(|(id, member)| {
                *id != self.own_id
                    && member.get("removed").and_then(Value::as_bool) != Some(true)
                    && !self.is_client(id)
            })
    }

    /// Writes the table to its files; tried again at the next tick if it
    /// can't be.
    fn save(&mut self) {
        self.dirty = false;
        if let Some((data, secrets)) = &self.files {
            if let Err(e) = self
                .table
                .save(data, secrets, self.adopting, &mut self.written)
            {
                warn!("sharing: can't save the shared table: {e}");
                self.dirty = true;
            }
        }
    }

    /// Whether a tick at `now_ms` must look at this computer's data, which
    /// has `marks` now.
    fn must_look(&self, marks: Option<&Marks>, now_ms: u64) -> bool {
        let same = self.looked.as_ref().is_some_and(|(before, at)| {
            marks == Some(before) && now_ms.abs_diff(*at) < LOOK_EVERY_MS
        });
        !same || self.seen.is_none() || self.prune_due(now_ms)
    }

    fn prune_due(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.pruned_ms) >= PRUNE_EVERY_MS
    }

    /// Every pairing and MQTT secret in the table, deleted ones too.
    fn secrets(&self) -> Vec<Change> {
        let keys: Vec<String> = self
            .table
            .index()
            .into_iter()
            .map(|(key, _)| key)
            .filter(|key| key.starts_with(share::SECRET_PREFIX))
            .collect();
        self.table.changes_for(&keys)
    }

    /// When every other computer in the cluster last had this table: 0 while
    /// one hasn't yet, no limit when there is no other.
    fn all_in_step(&self) -> u64 {
        self.table
            .live_under(share::MEMBER_PREFIX)
            .filter(|(id, member)| {
                *id != self.own_id && member.get("removed").and_then(Value::as_bool) != Some(true)
            })
            .map(|(id, _)| self.in_step.get(id).copied().unwrap_or(0))
            .min()
            .unwrap_or(u64::MAX)
    }
}

// =============================================================================
// Public API
// =============================================================================

impl Sharing {
    /// Starts sharing as computer `own_id`: reads the table from `files`
    /// (data folder, secrets folder; `None` keeps it in memory). `if_lost`
    /// says to take the cluster's data, and why, if there's no whole table
    /// there (see the module notes).
    pub fn start(
        &self,
        own_id: &str,
        files: Option<(PathBuf, PathBuf)>,
        io: Box<dyn SettingsIo>,
        if_lost: Option<Adopting>,
    ) {
        let loaded = match &files {
            Some((data, secrets)) => Table::load(data, secrets).unwrap_or_else(|e| {
                warn!("sharing: can't read the shared table ({e}); starting afresh");
                for file in [
                    data.join(share::SHARED_FILE),
                    secrets.join(share::SECRETS_FILE),
                ] {
                    keep_aside(&file);
                }
                Loaded::default()
            }),
            None => Loaded::default(),
        };
        let adopting = loaded.adopting.or(if_lost.filter(|_| !loaded.complete));
        if adopting.is_some() {
            info!("sharing: taking the cluster's settings once linked");
        }
        *lock(&self.io) = Some(Arc::from(io));
        *lock(&self.state) = Some(State {
            own_id: own_id.to_owned(),
            client: crate::role::is_client(),
            table: loaded.table,
            clock: Clock::new(own_id),
            sessions: HashMap::new(),
            files,
            adopting,
            seen: None,
            looked: None,
            written: share::Written::default(),
            in_step: HashMap::new(),
            dirty: true,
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
    /// one): the settings items go, and it adopts. Saved at once, so a restart
    /// before it has caught up doesn't share this computer's own.
    pub fn join_cluster(&self) {
        if let Some(state) = lock(&self.state).as_mut() {
            // Its devices stay approved, as they stay paired. A client can't
            // give the cluster these.
            let approved = state.table.live_under(APPROVED);
            let approved: Vec<(String, Value)> = approved
                .filter(|(address, _)| !state.client && crate::hex::address(address).is_some())
                .map(|(address, item)| (format!("{APPROVED}{address}"), item.clone()))
                .collect();
            state.table = Table::new();
            for (key, item) in approved {
                state
                    .table
                    .set(&key, item, &mut state.clock, share::now_ms());
            }
            state.adopting = Some(Adopting::Join);
            state.seen = None;
            state.looked = None;
            state.in_step.clear();
            state.save();
            info!("sharing: joined; taking the cluster's settings once linked");
        }
    }

    /// There is no cluster to take anything from any more: goes on with what
    /// is here.
    pub fn stop_adopting(&self) {
        if let Some(state) = lock(&self.state).as_mut() {
            if state.adopting.take().is_some() {
                state.seen = None;
                state.looked = None;
                state.dirty = true;
                info!("sharing: no other server left; this one's own settings stay");
            }
        }
    }

    /// The digest to greet computer `id`'s link with, as parts.
    #[must_use]
    pub fn greeting(&self, id: &str) -> Vec<Message> {
        lock(&self.state)
            .as_ref()
            .map(|state| {
                let client = state.client || state.is_client(id);
                as_parts(&Session::greeting(&state.table, client))
            })
            .unwrap_or_default()
    }

    /// `parts`, share messages of this computer's, as computer `id` may have
    /// them: a client isn't given every secret ([`share::client_may_read`]).
    #[must_use]
    pub fn parts_for<'a>(&self, id: &str, parts: &'a [Message]) -> Cow<'a, [Message]> {
        let client = lock(&self.state)
            .as_ref()
            .is_some_and(|state| state.is_client(id));
        if client {
            Cow::Owned(share::for_client(parts))
        } else {
            Cow::Borrowed(parts)
        }
    }

    /// On a client in a cluster with a server: lets go of the secrets a
    /// client isn't given, held from when this PC was a server or from 0.9.4
    /// or earlier. Only the copies here: nobody is told.
    pub fn drop_unreadable(&self) {
        let Some(io) = self.io() else {
            return;
        };
        let _turn = lock(&self.turn);
        let dropped = lock(&self.state).as_mut().is_some_and(|state| {
            let drops = state.client && state.adopting.is_none() && state.has_another_server();
            let dropped = drops && state.table.drop_unreadable();
            if dropped {
                state.save();
            }
            dropped
        });
        if dropped {
            info!("sharing: this PC is a client; let go of the secrets only servers need");
            io.mqtt(Some(None), None);
        }
    }

    /// Makes this a client's, as the role file does (tests).
    #[cfg(test)]
    fn act_as_client(&self) {
        if let Some(state) = lock(&self.state).as_mut() {
            state.client = true;
        }
    }

    /// Stamps what changed in the settings here since the last tick, saves
    /// the table if it changed, and prunes old markers now and then. Reads
    /// what's here only if [`SettingsIo::marks`] say something changed, and
    /// every [`LOOK_EVERY_MS`].
    /// Returns the changes as messages for every link.
    pub fn tick(&self, now_ms: u64) -> Vec<Message> {
        let Some(io) = self.io() else {
            return Vec::new();
        };
        let _turn = lock(&self.turn);
        // Before reading: a change made meanwhile is looked at again.
        let marks = io.marks();
        let look = lock(&self.state)
            .as_ref()
            .is_some_and(|state| state.must_look(marks.as_ref(), now_ms));
        let local = look.then(|| Local::read(&*io));
        let mut guard = lock(&self.state);
        let Some(state) = guard.as_mut() else {
            return Vec::new();
        };
        let mut effects = Effects::default();
        let mut changes = Vec::new();
        if let Some(local) = &local {
            changes = Self::stamp_local(state, local, io.unread(), &mut effects, now_ms);
            effects.identity = Self::identity_to_take(state, local);
            state.looked = marks.map(|marks| (marks, now_ms));
        }
        if let Some(local) = local.filter(|_| state.prune_due(now_ms)) {
            state.pruned_ms = now_ms;
            changes.extend(Self::drop_old_per_server(state, &local.config, now_ms));
            if state.table.prune(now_ms, state.all_in_step()) > 0 {
                state.dirty = true;
            }
        }
        if !changes.is_empty() || state.dirty {
            state.save();
        }
        drop(guard);
        self.apply(&*io, effects);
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
        // Reading what's here is for a whole message, not each of its parts.
        let message = match lock(&self.state).as_mut() {
            Some(state) => state.session(id, dialled).join(part),
            None => return Received::default(),
        };
        let message = match message {
            Ok(Some(message)) => message,
            Ok(None) => return Received::default(),
            Err(e) => {
                warn!("sharing: from {id}: {e}");
                return Received::default();
            }
        };
        let here = Local::read(&*io);
        let unread = io.unread();
        let mut effects = Effects::default();
        let received = match lock(&self.state).as_mut() {
            Some(state) => {
                Self::receive_in(state, (&here, unread), &mut effects, id, dialled, message)
            }
            None => Received::default(),
        };
        self.apply(&*io, effects);
        Received {
            replies: self.parts_for(id, &received.replies).into_owned(),
            ..received
        }
    }

    /// Does what the table's changes call for, and notes what now stands here
    /// as seen: it's the table's, not an edit. What couldn't be applied isn't
    /// noted, so it isn't mistaken for one either.
    fn apply(&self, io: &dyn SettingsIo, effects: Effects) {
        let settings = effects.settings.and_then(|(base, next)| {
            let applied = next.clone();
            io.write(&base, next).then_some(applied)
        });
        let bonds: Vec<(String, Option<Value>)> = effects
            .bonds
            .into_iter()
            .filter(|(address, bond)| io.bond(address, bond.as_ref()))
            .collect();
        if let Some(identity) = effects.identity {
            io.identity(&identity);
        }
        let (password, id_key) = (effects.mqtt_password, effects.mqtt_id_key);
        let mqtt = (password.is_some() || id_key.is_some())
            && io.mqtt(
                password.as_ref().map(|p| p.as_deref().map(String::as_str)),
                id_key.as_deref().map(String::as_str),
            );
        let mut guard = lock(&self.state);
        let Some(state) = guard.as_mut() else {
            return;
        };
        let Some(seen) = state.seen.as_mut() else {
            return;
        };
        if let Some(config) = settings {
            seen.settings = share::flatten(SETTINGS, &to_shared(&config, &state.own_id));
            seen.per_server = per_server_fields(&config).into_iter().collect();
        }
        for (address, bond) in bonds {
            let prefix = format!("{BONDS}{address}/");
            seen.bonds.retain(|key, _| !key.starts_with(&prefix));
            if let Some(bond) = bond {
                seen.bonds.extend(share::flatten(&prefix, &bond));
            }
        }
        if mqtt {
            if let Some(password) = password {
                seen.mqtt.password = password;
            }
            seen.mqtt.id_key = id_key.or(seen.mqtt.id_key.take());
        }
    }

    /// [`receive`](Self::receive) with the table locked.
    fn receive_in(
        state: &mut State,
        (here, unread): (&Local, Unread),
        effects: &mut Effects,
        id: &str,
        dialled: bool,
        message: Share,
    ) -> Received {
        // Edits made here since the last tick are stamped first, or
        // settings written from the table below would undo them.
        let local = Self::stamp_local(state, here, unread, effects, share::now_ms());
        let local = if local.is_empty() {
            Vec::new()
        } else {
            state.dirty = true;
            as_parts(&Share::Changes(local))
        };
        // A client (its member item says so) writes only what running its
        // nodes needs (`crate::share::client_may_write`).
        let is_client = state.is_client(id);
        let own_client = state.client;
        let got_changes = matches!(message, Share::Changes(_));
        let digest = matches!(message, Share::Digest(_));
        let mut session = std::mem::take(state.session(id, dialled));
        session.set_client(is_client.then(|| id.to_owned()));
        session.set_own_client(own_client);
        let mut reply = session.answer(message, &mut state.table, &mut state.clock);
        *state.session(id, dialled) = session;
        if reply.same_table {
            state.in_step.insert(id.to_owned(), share::now_ms());
        }
        if reply.refused > 0 {
            info!(
                "sharing: {} change(s) from {id} refused (a disabled slot or a removed computer)",
                reply.refused
            );
        }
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
        // The settings in the table say the cluster's are there, not only
        // items another server that is adopting has. Two that both lost their
        // tables have nothing to take from each other: once they hold the
        // same, the one with the lower id starts the settings again.
        let has_settings = state.table.live_under(SETTINGS).next().is_some();
        let caught_up = if has_settings {
            reply.same_table || reply.caught_up
        } else {
            reply.same_table && state.own_id.as_str() < id
        };
        if state.adopting.is_some() && has_settings && !caught_up {
            // Only part of the cluster's: not to be taken for the whole.
            reply.send.retain(|m| !matches!(m, Share::Index(_)));
        }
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
        if got_changes || digest {
            state.seeded.clear();
        }
        if !kept.is_empty() {
            let parts = as_parts(&Share::Changes(kept));
            received.replies.extend(parts.iter().cloned());
            received.pass_on.extend(parts);
        }
        if caught_up {
            if let Some(why) = state.adopting.take() {
                info!("sharing: caught up from {id}; settings shared from now on");
                let changes = Self::adopt(state, here, why, effects);
                if !changes.is_empty() {
                    let parts = as_parts(&Share::Changes(changes));
                    received.replies.extend(parts.iter().cloned());
                    received.pass_on.extend(parts);
                }
                return received;
            }
        }
        if state.adopting.is_none() {
            if settings_changed {
                Self::write_settings(state, &here.config, effects);
            }
            Self::apply_secrets(state, &reply.taken, effects);
            effects.identity = Self::identity_to_take(state, here);
        }
        received
    }

    /// Caught up: this computer's data becomes the cluster's. Its own
    /// pairings the cluster knows nothing of are left to be shared, and when
    /// it joined (`why`), its own per-server values: those that differ from
    /// the cluster's defaults become its overrides.
    fn adopt(state: &mut State, here: &Local, why: Adopting, effects: &mut Effects) -> Vec<Change> {
        let now_ms = share::now_ms();
        state.dirty = true;
        state.seen = None;
        state.looked = None;
        let mut changes = Vec::new();
        // A cluster from before [`IDENTITY`] has only the old one. A server
        // that joins takes it; one that was in the cluster has the cluster's
        // already, and that one may since be another's own.
        let own = here
            .identity
            .clone()
            .filter(|_| why == Adopting::Recover || state.table.get(OLD_IDENTITY).is_none());
        changes.extend(Self::settle_identity(state, own, now_ms));
        effects.identity = Self::identity_to_take(state, here);
        if state.table.live_under(SETTINGS).next().is_none() {
            return changes; // nobody has shared any yet: the next tick does
        }
        if why == Adopting::Join {
            changes.extend(Self::stamp_per_server(state, &here.config, now_ms, true));
        }
        let known = |state: &State, address: &str| {
            let prefix = format!("{BONDS}{address}/");
            state
                .table
                .index()
                .iter()
                .any(|(k, _)| k.starts_with(&prefix))
        };
        let mut seen = Seen::of(here, &state.own_id);
        seen.bonds.retain(|key, _| {
            let address = key.strip_prefix(BONDS).and_then(|k| k.split('/').next());
            address.is_some_and(|address| known(state, address))
        });
        if state.table.item(MQTT_PASSWORD).is_none() {
            seen.mqtt.password = None;
        }
        if state.table.item(MQTT_ID_KEY).is_none() {
            seen.mqtt.id_key = None;
        }
        state.seen = Some(seen);
        Self::write_settings(state, &here.config, effects);
        Self::apply_secrets(state, &state.secrets(), effects);
        changes
    }

    /// The first look at this computer's data since the service started: the
    /// table as it was left is what was last seen, so an edit made meanwhile
    /// (in the settings file) counts. What couldn't be read is taken from the
    /// table instead, if the table has it. Returns whether the settings lack
    /// some that the table has, for an update's sake: to take from it once
    /// this computer's edits are in it.
    fn first_look(state: &mut State, here: &Local, unread: Unread, effects: &mut Effects) -> bool {
        let mut updated = false;
        let mut seen = Seen::of(here, &state.own_id);
        let table = &state.table;
        let has = |prefix: &str| table.live_under(prefix).next().is_some();
        if unread.settings && has(SETTINGS) {
            info!("sharing: no settings file that can be read; restored from the shared table");
            Self::write_settings(state, &here.config, effects);
        } else if let Ok(config) =
            from_shared(&table.document(SETTINGS), &here.config, &state.own_id)
        {
            // Only what the table has: a field it lacks is shared now.
            seen.settings = share::flatten(SETTINGS, &to_shared(&config, &state.own_id));
            seen.settings.retain(|key, _| table.get(key).is_some());
            if !here.config.rooms_made && seen.settings.keys().any(|key| since_rooms(key)) {
                // Just updated from a version without them: they are missing
                // from the file, not removed. No edit, so taken from the table.
                updated = true;
                let own = share::flatten(SETTINGS, &to_shared(&here.config, &state.own_id));
                seen.settings.retain(|key, value| {
                    !since_rooms(key)
                        || own.get(key).is_some_and(|mine| {
                            value.clone_from(mine);
                            true
                        })
                });
            }
            let none =
                here.config.console_presets.is_empty() && here.config.console_nodes.is_empty();
            if none && seen.settings.keys().any(|key| of_console_presets(key)) {
                // Likewise. The last one removed from the file by hand while
                // the service was off comes back too: nothing tells the two
                // apart.
                updated = true;
                seen.settings.retain(|key, _| !of_console_presets(key));
            }
            for (section, none) in [
                ("console_own", here.config.console_own.is_empty()),
                ("console_wake", here.config.console_wake.is_empty()),
                ("node_looks", here.config.node_looks.is_empty()),
                ("gradients", here.config.gradients.is_empty()),
            ] {
                if none && seen.settings.keys().any(|key| of_section(key, section)) {
                    updated = true;
                    seen.settings.retain(|key, _| !of_section(key, section));
                }
            }
            seen.per_server = per_server_fields(&here.config)
                .into_iter()
                .filter_map(|(path, _)| {
                    let value = effective(table, &state.own_id, &path)?.clone();
                    Some((path, value))
                })
                .collect();
        }
        if unread.bonds && has(BONDS) {
            info!("sharing: no pairings file that can be read; restored from the shared table");
            Self::apply_secrets(state, &state.secrets(), effects);
        } else {
            seen.bonds = table
                .live_under(BONDS)
                .map(|(rest, value)| (format!("{BONDS}{rest}"), value.clone()))
                .collect();
        }
        let secret = |key: &str| {
            Some(zeroize::Zeroizing::new(
                table.get(key)?.as_str()?.to_owned(),
            ))
        };
        // Neither that couldn't be read is missing because it was removed.
        effects.mqtt_password = None;
        effects.mqtt_id_key = None;
        let (password, id_key) = (secret(MQTT_PASSWORD), secret(MQTT_ID_KEY));
        if unread.mqtt_password {
            effects.mqtt_password = password.map(Some);
        } else {
            seen.mqtt.password = password;
        }
        if here.mqtt.id_key.is_none() {
            effects.mqtt_id_key = id_key;
        } else {
            seen.mqtt.id_key = id_key;
        }
        state.seen = Some(seen);
        updated
    }

    /// Stamps what changed here (settings, pairings, MQTT secrets) since last
    /// looked, and the identity while the cluster has none; nothing while
    /// adopting.
    fn stamp_local(
        state: &mut State,
        here: &Local,
        unread: Unread,
        effects: &mut Effects,
        now_ms: u64,
    ) -> Vec<Change> {
        if state.adopting.is_some() {
            return Vec::new();
        }
        let updated = state.seen.is_none() && Self::first_look(state, here, unread, effects);
        let seen = state.seen.take().unwrap_or_default();
        let mut now = Seen::of(here, &state.own_id);
        if here.mqtt.password_unread {
            now.mqtt.password = seen.mqtt.password.clone();
        }
        let State {
            table,
            clock,
            client,
            ..
        } = state;
        let mut changes = table.set_fields(&seen.settings, &now.settings, clock, now_ms);
        changes.extend(table.set_fields(&seen.bonds, &now.bonds, clock, now_ms));
        let mqtt = [
            (MQTT_PASSWORD, &seen.mqtt.password, &now.mqtt.password),
            (MQTT_ID_KEY, &seen.mqtt.id_key, &now.mqtt.id_key),
        ];
        // A client's own are nobody's: the cluster's are its servers' to set.
        for (key, seen, now) in mqtt.into_iter().filter(|_| !*client) {
            changes.extend(match now {
                _ if seen == now => None,
                Some(value) => table.set(key, Value::String(value.to_string()), clock, now_ms),
                // Removed here. An id key is never removed, only replaced.
                None if key == MQTT_PASSWORD => table.delete(key, clock, now_ms),
                None => None,
            });
        }
        changes.extend(Self::settle_identity(state, here.identity.clone(), now_ms));
        state.seen = Some(seen);
        changes.extend(Self::stamp_per_server(state, &here.config, now_ms, false));
        state.seen = Some(now);
        if updated {
            Self::write_settings(state, &here.config, effects);
        }
        changes
    }

    /// Gives a cluster with no [`IDENTITY`] this server's `own`, or the one
    /// older servers left, and those the cluster's if they have none.
    fn settle_identity(state: &mut State, own: Option<String>, now_ms: u64) -> Vec<Change> {
        let State { table, clock, .. } = state;
        let mut changes = Vec::new();
        if table.get(IDENTITY).is_none() {
            let first = own.map(Value::String).or(table.get(OLD_IDENTITY).cloned());
            changes.extend(first.and_then(|v| table.set(IDENTITY, v, clock, now_ms)));
        }
        if table.get(OLD_IDENTITY).is_none() {
            let shared = table.get(IDENTITY).cloned();
            changes.extend(shared.and_then(|v| table.set(OLD_IDENTITY, v, clock, now_ms)));
        }
        changes
    }

    /// Records this server's per-server values: an edit here changes its
    /// override (made if its value now differs from the default); a field
    /// with no default yet seeds the default, except when `joining`: a
    /// server that just caught up may not have every default yet (the first
    /// changes can come before them), and its newer seed would replace the
    /// cluster's, so it makes its own override instead. It keeps nothing of
    /// its own for [`FROM_CLUSTER`].
    fn stamp_per_server(
        state: &mut State,
        config: &Config,
        now_ms: u64,
        joining: bool,
    ) -> Vec<Change> {
        let mut changes = Vec::new();
        for (path, value) in per_server_fields(config) {
            let seen = state.seen.as_ref().and_then(|s| s.per_server.get(&path));
            if !joining && seen == Some(&value) {
                continue;
            }
            if joining && FROM_CLUSTER.contains(&path.as_str()) {
                continue;
            }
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
        if state.adopting.is_some() {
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

    /// The items under `prefix` that were deleted, by what follows it, with
    /// when (Unix ms) the deleting stamp was made.
    #[must_use]
    pub fn deleted_under(&self, prefix: &str) -> Vec<(String, u64)> {
        lock(&self.state).as_ref().map_or_else(Vec::new, |state| {
            state
                .table
                .deleted_under(prefix)
                .map(|(k, ms)| (k.to_owned(), ms))
                .collect()
        })
    }

    /// Whether the item `key` is a deleted marker (there was a value once).
    #[must_use]
    pub fn is_deleted(&self, key: &str) -> bool {
        lock(&self.state)
            .as_ref()
            .and_then(|state| state.table.item(key))
            .is_some_and(|item| item.value.is_none())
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
            let here = (&here, io.unread());
            Self::set_per_server_in(state, here, &mut effects, server, path, value)
        };
        self.apply(&*io, effects);
        result
    }

    /// [`set_per_server`](Self::set_per_server) with the table locked.
    fn set_per_server_in(
        state: &mut State,
        (here, unread): (&Local, Unread),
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
        let mut changes = Self::stamp_local(state, here, unread, effects, now);
        let key = per_server_key(server.unwrap_or(DEFAULT_ID), path);
        changes.extend(match value {
            Some(value) => state.table.set(&key, value, &mut state.clock, now),
            None => state.table.delete(&key, &mut state.clock, now),
        });
        if changes.is_empty() {
            return Ok(Vec::new());
        }
        state.dirty = true;
        if state.adopting.is_none() {
            Self::write_settings(state, current, effects);
        }
        Ok(as_parts(&Share::Changes(changes)))
    }

    /// The value of the per-server field `path` for server `id`: its own, else
    /// the cluster default.
    pub(super) fn effective_for(&self, id: &str, path: &str) -> Option<Value> {
        effective(&lock(&self.state).as_ref()?.table, id, path).cloned()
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
            .is_some_and(|state| state.adopting.is_some())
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
    use crate::settings::DeviceSettings;
    use serde_json::json;
    use std::sync::Arc;

    #[derive(Clone, Default)]
    struct Store(Arc<Mutex<Config>>);

    impl SettingsIo for Store {
        fn read(&self) -> Config {
            lock(&self.0).clone()
        }
        fn write(&self, base: &Config, next: Config) -> bool {
            let mut config = lock(&self.0);
            *config = keep_edits_since(base, &config, next);
            true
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

    fn joining(adopting: bool) -> Option<Adopting> {
        adopting.then_some(Adopting::Join)
    }

    fn computer(id: &str, adopting: bool) -> (Sharing, Store) {
        let store = Store::default();
        let sharing = Sharing::default();
        sharing.start(id, None, Box::new(store.clone()), joining(adopting));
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
        deliver(a, b, a.1.greeting(b.0));
        deliver(b, a, b.1.greeting(a.0));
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
    fn quick_switches_are_added_edited_and_removed_everywhere() {
        const A: &str = "RC0000000000000A";
        const B: &str = "RC0000000000000B";
        let (a, a_store) = computer(A, false);
        let (b, b_store) = computer(B, false);
        a.tick(1_000);
        b.tick(1_000);
        link((A, &a), (B, &b));
        let send = |from: (&str, &Sharing), to: (&str, &Sharing), now: u64| {
            for part in &from.1.tick(now) {
                let _ = to.1.receive(from.0, true, part);
            }
        };
        let switch = serde_json::json!({
            "name": "Desk", "devices": ["28:CD:C1:00:00:A1"], "device": "28:CD:C1:00:00:A1",
            "buttons": ["pad:LB", "pad:RB"], "computers": [B, A],
        });
        a_store.edit(|c| c.patch_quick_switch("0000000a", &switch).unwrap());
        send((A, &a), (B, &b), 2_000);
        let on_b = b_store.get().quick_switches["0000000a"].clone();
        assert_eq!(on_b, a_store.get().quick_switches["0000000a"]);
        assert_eq!(on_b.computers, [B, A], "ids, on every server alike");

        // Two servers change different parts: both stay.
        a_store.edit(|c| c.quick_switches.get_mut("0000000a").unwrap().hold_ms = 900);
        b_store.edit(|c| c.quick_switches.get_mut("0000000a").unwrap().name = "Den".into());
        send((A, &a), (B, &b), 3_000);
        send((B, &b), (A, &a), 4_000);
        link((A, &a), (B, &b)); // what crossed on the way
        for store in [&a_store, &b_store] {
            let kept = store.get().quick_switches["0000000a"].clone();
            assert_eq!((kept.hold_ms, kept.name.as_str()), (900, "Den"));
        }

        b_store.edit(|c| c.quick_switches.clear());
        send((B, &b), (A, &a), 5_000);
        assert!(a_store.get().quick_switches.is_empty());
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
        fn write(&self, base: &Config, next: Config) -> bool {
            self.0.write(base, next)
        }
        fn read_bonds(&self) -> Value {
            Value::Object(lock(&self.1 .0).0.clone())
        }
        fn bond(&self, address: &str, bond: Option<&Value>) -> bool {
            let mut books = lock(&self.1 .0);
            match bond {
                Some(bond) => books.0.insert(address.into(), bond.clone()),
                None => books.0.remove(address),
            };
            true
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
            joining(adopting),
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
        fn write(&self, base: &Config, next: Config) -> bool {
            self.0.write(base, next)
        }
        fn read_mqtt(&self) -> MqttSecrets {
            let books = lock(&self.1 .0);
            MqttSecrets {
                password: books.0.clone().map(zeroize::Zeroizing::new),
                id_key: books.1.clone().map(zeroize::Zeroizing::new),
                password_unread: false,
            }
        }
        fn mqtt(&self, password: Option<Option<&str>>, id_key: Option<&str>) -> bool {
            let mut books = lock(&self.1 .0);
            if let Some(password) = password {
                books.0 = password.map(str::to_owned);
            }
            if let Some(key) = id_key {
                books.1 = Some(key.to_owned());
            }
            true
        }
    }

    #[test]
    fn a_password_that_cant_be_read_for_a_while_isnt_shared_as_removed() {
        let kept = Kept::default();
        kept.edit(|k| k.mqtt.password = Some("record".to_owned().into()));
        let a = server("RC0000000000000A", &kept, None, None);
        a.tick(1_000);
        assert_eq!(a.get(MQTT_PASSWORD), Some(json!("record")));
        kept.edit(|k| {
            k.mqtt.password = None;
            k.mqtt.password_unread = true;
        });
        a.tick(2_000);
        assert_eq!(a.get(MQTT_PASSWORD), Some(json!("record")), "kept");
        // Really removed, whether or not it could be read in between.
        kept.edit(|k| k.mqtt.password_unread = false);
        a.tick(3_000);
        assert_eq!(a.get(MQTT_PASSWORD), None);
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
            None,
        );
        b.start(
            B,
            None,
            Box::new(WithMqtt(b_store.clone(), b_books.clone())),
            Some(Adopting::Join),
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
    fn a_client_holds_only_what_it_needs_and_changes_none_of_the_rest() {
        const A: &str = "RC0000000000000A";
        const B: &str = "RC0000000000000B";
        let (a_mqtt, b_mqtt) = (MqttBooks::default(), MqttBooks::default());
        let start = |id: &str, mqtt: &MqttBooks| {
            let sharing = Sharing::default();
            let io = Box::new(WithMqtt(Store::default(), mqtt.clone()));
            sharing.start(id, None, io, None);
            sharing
        };
        *lock(&a_mqtt.0) = (Some("the cluster's".into()), Some("aa".into()));
        let a = start(A, &a_mqtt);
        let _ = a.set("members/RC0000000000000A", Some(json!({"name": "DESK"})));
        let _ = a.set("secret/accounts/ann", Some(json!({"hash": "x"})));
        let _ = a.set(IDENTITY, Some(json!("1d")));
        a.tick(share::now_ms());
        // B is a server, so it has it all; then it's made a client.
        let b = start(B, &b_mqtt);
        let me = json!({"name": "LAPTOP"});
        let _ = b.set("members/RC0000000000000B", Some(me));
        link((A, &a), (B, &b));
        assert!(b.get("secret/accounts/ann").is_some());
        assert_eq!(lock(&b_mqtt.0).0.as_deref(), Some("the cluster's"));
        b.act_as_client();
        let me = json!({"name": "LAPTOP", "role": "client"});
        let said = b.set("members/RC0000000000000B", Some(me));
        deliver((B, &b), (A, &a), said);
        b.drop_unreadable();
        assert_eq!(lock(&b_mqtt.0).0, None, "its password file goes too");
        // An id key of its own, made since, is nobody else's.
        lock(&b_mqtt.0).1 = Some("bb".into());
        for _ in 0..3 {
            let parts = b.tick(share::now_ms());
            deliver((B, &b), (A, &a), parts);
            link((A, &a), (B, &b));
        }
        for key in ["secret/accounts/ann", MQTT_PASSWORD, MQTT_ID_KEY] {
            assert!(b.get(key).is_none(), "{key}");
            assert!(a.get(key).is_some(), "{key} stays on the server");
        }
        assert_eq!(a.get(MQTT_ID_KEY), Some(json!("aa")));
        assert_eq!(b.get(IDENTITY), Some(json!("1d")), "its nodes use it");
        // Changed on the server: sent to servers whole, to a client without.
        let parts = a.set("secret/accounts/bob", Some(json!({"hash": "y"})));
        assert!(!parts.is_empty());
        assert!(a.parts_for(B, &parts).is_empty());
        assert_eq!(a.parts_for("RC0000000000000C", &parts).len(), parts.len());
        // The two are in step.
        let greeting = a.greeting(B);
        assert!(b.receive(A, false, &greeting[0]).replies.is_empty());
    }

    #[test]
    fn a_client_without_a_server_keeps_its_own() {
        let mqtt = MqttBooks::default();
        let sharing = Sharing::default();
        let io = Box::new(WithMqtt(Store::default(), mqtt.clone()));
        sharing.start("RC0000000000000B", None, io, None);
        sharing.act_as_client();
        lock(&mqtt.0).0 = Some("its own".into());
        let _ = sharing.set("secret/accounts/ann", Some(json!({"hash": "x"})));
        sharing.drop_unreadable();
        assert!(sharing.get("secret/accounts/ann").is_some());
        assert_eq!(lock(&mqtt.0).0.as_deref(), Some("its own"));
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
    fn a_joining_server_has_wifi_nodes_as_the_cluster_does() {
        const A: &str = "RC0000000000000A";
        const B: &str = "RC0000000000000B";
        for (cluster, own) in [(true, false), (false, true)] {
            // The defaults come at once, or after a first change without them.
            for late in [false, true] {
                let (a, a_store) = computer(A, false);
                let (b, b_store) = computer(B, true);
                a_store.edit(|c| c.settings.network.wifi_nodes = cluster);
                b_store.edit(|c| c.settings.network.wifi_nodes = own);
                a.tick(1_000);
                if late {
                    a_store.edit(|c| c.settings.controllers.rumble = 1);
                    let first = a.tick(2_000);
                    deliver((A, &a), (B, &b), first);
                }
                link((A, &a), (B, &b));
                a.tick(3_000);
                b.tick(3_000);
                link((A, &a), (B, &b));
                let on = |store: &Store| store.get().settings.network.wifi_nodes;
                assert_eq!(
                    (on(&a_store), on(&b_store)),
                    (cluster, cluster),
                    "late {late}"
                );
                let servers = &a.per_server_json()["servers"];
                assert!(
                    servers[B].get("network/wifi_nodes").is_none(),
                    "none of its own"
                );
                // Once in, it can be given its own.
                b_store.edit(|c| c.settings.network.wifi_nodes = own);
                let live = b.tick(4_000);
                deliver((B, &b), (A, &a), live);
                assert_eq!((on(&a_store), on(&b_store)), (cluster, own));
            }
        }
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

    // =========================================================================
    // Joining, restarting and older servers together
    // =========================================================================

    const A: &str = "RC0000000000000A";
    const B: &str = "RC0000000000000B";
    const PAD: &str = "AA:AA:AA:AA:AA:AA";
    const KEYS: &str = "BB:BB:BB:BB:BB:BB";

    /// Everything a server keeps, as its stores hold it, and whether they
    /// could be read and written.
    #[derive(Clone, Default)]
    struct Kept(Arc<Mutex<KeptState>>);

    #[derive(Default)]
    struct KeptState {
        config: Config,
        bonds: serde_json::Map<String, Value>,
        identity: Option<String>,
        mqtt: MqttSecrets,
        unread: Unread,
        full_disk: bool,
        /// How often everything here was read.
        reads: usize,
        /// Whether it can tell that nothing changed, by the settings only.
        marks: bool,
    }

    impl SettingsIo for Kept {
        fn read(&self) -> Config {
            let mut kept = lock(&self.0);
            kept.reads += 1;
            kept.config.clone()
        }
        fn write(&self, base: &Config, next: Config) -> bool {
            let mut kept = lock(&self.0);
            if !kept.full_disk {
                kept.config = keep_edits_since(base, &kept.config, next);
            }
            !kept.full_disk
        }
        fn unread(&self) -> Unread {
            lock(&self.0).unread
        }
        fn marks(&self) -> Option<Marks> {
            let kept = lock(&self.0);
            kept.marks.then(|| Marks {
                config: kept.config.clone(),
                bonds: 0,
                identity: None,
                files: Vec::new(),
            })
        }
        fn read_bonds(&self) -> Value {
            Value::Object(lock(&self.0).bonds.clone())
        }
        fn bond(&self, address: &str, bond: Option<&Value>) -> bool {
            let bonds = &mut lock(&self.0).bonds;
            match bond {
                Some(bond) => bonds.insert(address.into(), bond.clone()),
                None => bonds.remove(address),
            };
            true
        }
        fn read_identity(&self) -> Option<String> {
            lock(&self.0).identity.clone()
        }
        fn identity(&self, identity: &str) {
            lock(&self.0).identity = Some(identity.into());
        }
        fn read_mqtt(&self) -> MqttSecrets {
            lock(&self.0).mqtt.clone()
        }
        fn mqtt(&self, password: Option<Option<&str>>, id_key: Option<&str>) -> bool {
            let mqtt = &mut lock(&self.0).mqtt;
            if let Some(password) = password {
                mqtt.password = password.map(|p| p.to_owned().into());
            }
            if let Some(key) = id_key {
                mqtt.id_key = Some(key.to_owned().into());
            }
            true
        }
    }

    impl Kept {
        fn edit(&self, f: impl FnOnce(&mut KeptState)) {
            f(&mut lock(&self.0));
        }
        fn rumble(&self) -> u8 {
            lock(&self.0).config.settings.controllers.rumble
        }
        fn has_bond(&self, address: &str) -> bool {
            lock(&self.0).bonds.contains_key(address)
        }
        fn id(&self) -> Option<String> {
            lock(&self.0).identity.clone()
        }
    }

    fn server(id: &str, kept: &Kept, files: Option<&Path>, if_lost: Option<Adopting>) -> Sharing {
        let sharing = Sharing::default();
        let files = files.map(|dir| (dir.join("data"), dir.join("secrets")));
        sharing.start(id, files, Box::new(kept.clone()), if_lost);
        sharing
    }

    fn temporary_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("blueteeth-sharing-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// Ticks both and links them until neither has more to say.
    fn settle(a: (&str, &Sharing), b: (&str, &Sharing)) {
        for _ in 0..3 {
            let parts = a.1.tick(share::now_ms());
            deliver(a, b, parts);
            let parts = b.1.tick(share::now_ms());
            deliver(b, a, parts);
            link(a, b);
        }
        assert!(a.1.tick(share::now_ms()).is_empty(), "{} is quiet", a.0);
        assert!(b.1.tick(share::now_ms()).is_empty(), "{} is quiet", b.0);
    }

    fn bond(record: &str) -> Value {
        json!({"record": record, "name": "pad"})
    }

    #[test]
    fn a_change_that_comes_before_the_rest_of_the_table_doesnt_end_joining() {
        let (a_kept, b_kept) = (Kept::default(), Kept::default());
        a_kept.edit(|k| {
            k.config.settings.controllers.rumble = 30;
            k.identity = Some("1d".into());
        });
        b_kept.edit(|k| {
            k.config.settings.controllers.rumble = 80;
            k.identity = Some("2e".into());
            k.mqtt.id_key = Some("bb".to_owned().into());
        });
        let a = server(A, &a_kept, None, None);
        let b = server(B, &b_kept, None, None);
        a.tick(1_000);
        b.tick(1_000);
        b.join_cluster();
        // A node seen for the first time and a setting changed, sent before B
        // has asked for anything.
        let mut live = a.set("nodes/2307530000006681", Some(json!({"since": 1})));
        a_kept.edit(|k| k.config.settings.controllers.deadzone = 5);
        live.extend(a.tick(share::now_ms()));
        deliver((A, &a), (B, &b), live);
        assert!(b.adopting());
        assert!(b.tick(share::now_ms()).is_empty());
        assert_eq!(b_kept.rumble(), 80, "nothing applied from part of a table");
        settle((A, &a), (B, &b));
        assert!(!b.adopting());
        assert_eq!((a_kept.rumble(), b_kept.rumble()), (30, 30));
        assert_eq!(a_kept.id().as_deref(), Some("1d"));
        assert_eq!(b_kept.id().as_deref(), Some("1d"));
        assert_eq!(a.changes(), b.changes());
    }

    #[test]
    fn a_restart_before_catching_up_still_joins() {
        let dir = temporary_dir("join");
        let (a_kept, b_kept) = (Kept::default(), Kept::default());
        a_kept.edit(|k| k.config.settings.controllers.rumble = 30);
        b_kept.edit(|k| k.config.settings.controllers.rumble = 80);
        let a = server(A, &a_kept, None, None);
        a.tick(1_000);
        let b = server(B, &b_kept, Some(&dir), None);
        b.tick(1_000);
        b.join_cluster();
        let b = server(B, &b_kept, Some(&dir), Some(Adopting::Recover));
        assert!(b.tick(share::now_ms()).is_empty());
        settle((A, &a), (B, &b));
        assert_eq!((a_kept.rumble(), b_kept.rumble()), (30, 30));
        // Caught up: the next start goes on from the saved table.
        let b = server(B, &b_kept, Some(&dir), Some(Adopting::Recover));
        assert!(!b.adopting());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_server_of_a_cluster_without_its_table_takes_the_clusters() {
        let (a_kept, b_kept) = (Kept::default(), Kept::default());
        a_kept.edit(|k| {
            k.bonds.insert(PAD.into(), bond("a1"));
            k.bonds.insert(KEYS.into(), bond("b1"));
            k.identity = Some("1d".into());
            k.mqtt.password = Some("record".to_owned().into());
        });
        let a = server(A, &a_kept, None, None);
        a.tick(1_000);
        let b = server(B, &b_kept, None, Some(Adopting::Join));
        settle((A, &a), (B, &b));
        assert!(b_kept.has_bond(PAD) && b_kept.has_bond(KEYS));
        // B is off. On A a setting changes, a pairing and the password go, and
        // B's own window port is set.
        a_kept.edit(|k| {
            k.config.settings.controllers.rumble = 40;
            k.bonds.remove(PAD);
            k.mqtt.password = None;
        });
        a.tick(share::now_ms());
        a.set_per_server(Some(B), "network/port", Some(json!(50_001)))
            .unwrap();
        // B is back with nothing but its own files, as last left.
        let b = server(B, &b_kept, None, Some(Adopting::Recover));
        assert!(b.tick(share::now_ms()).is_empty(), "nothing of its own yet");
        settle((A, &a), (B, &b));
        for kept in [&a_kept, &b_kept] {
            assert_eq!(kept.rumble(), 40);
            assert!(!kept.has_bond(PAD), "a forgotten pairing stays forgotten");
            assert!(kept.has_bond(KEYS));
            assert!(kept.read_mqtt().password.is_none());
        }
        assert_eq!(b_kept.read().settings.network.port, 50_001);
        assert_eq!(a.changes(), b.changes());
    }

    #[test]
    fn two_servers_that_both_lost_their_tables_start_again_from_one() {
        let (a_kept, b_kept) = (Kept::default(), Kept::default());
        a_kept.edit(|k| k.config.settings.controllers.rumble = 30);
        b_kept.edit(|k| k.config.settings.controllers.rumble = 80);
        let a = server(A, &a_kept, None, Some(Adopting::Recover));
        let b = server(B, &b_kept, None, Some(Adopting::Recover));
        settle((A, &a), (B, &b));
        assert!(!a.adopting() && !b.adopting());
        assert_eq!((a_kept.rumble(), b_kept.rumble()), (30, 30));
        assert_eq!(a.changes(), b.changes());
    }

    #[test]
    fn a_server_left_alone_goes_on_with_its_own() {
        let kept = Kept::default();
        kept.edit(|k| k.config.settings.controllers.rumble = 80);
        let a = server(A, &kept, None, Some(Adopting::Recover));
        assert!(a.tick(1_000).is_empty());
        a.stop_adopting();
        assert!(!a.tick(2_000).is_empty());
        assert_eq!(kept.rumble(), 80);
    }

    #[test]
    fn what_cant_be_read_at_the_start_is_restored_and_never_shared() {
        let dir = temporary_dir("unread");
        let kept = Kept::default();
        kept.edit(|k| {
            k.config.settings.controllers.rumble = 30;
            k.config.settings.network.port = 50_001;
            k.config.devices.insert(PAD.into(), device("pad", "this"));
            k.bonds.insert(PAD.into(), bond("a1"));
            k.mqtt.password = Some("record".to_owned().into());
        });
        let before = kept.read();
        let a = server(A, &kept, Some(&dir), None);
        a.tick(share::now_ms());
        let shared = a.changes();
        // Started again with defaults in place of every file.
        let lost = Kept::default();
        lost.edit(|k| {
            k.unread = Unread {
                settings: true,
                bonds: true,
                mqtt_password: true,
            }
        });
        let a = server(A, &lost, Some(&dir), None);
        assert!(a.tick(share::now_ms()).is_empty());
        assert_eq!(lost.read(), before);
        assert!(lost.has_bond(PAD));
        assert!(lost.read_mqtt() == kept.read_mqtt());
        assert!(a.tick(share::now_ms()).is_empty());
        assert_eq!(a.changes(), shared);
        // Edits made from now on are shared as ever.
        lost.edit(|k| {
            k.bonds.remove(PAD);
        });
        assert!(!a.tick(share::now_ms()).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rooms_missing_from_an_older_versions_file_are_taken_not_removed() {
        let dir = temporary_dir("rooms");
        let kept = Kept::default();
        kept.edit(|k| {
            k.config.rooms_made = true;
            let den = json!({"0000000a": {"name": "Den"}});
            k.config.rooms = serde_json::from_value(den).unwrap();
            k.config.set_node_name("N1", Some("Shelf"));
            k.config.set_node_room("N1", Some("0000000a"));
            k.config.server_rooms.insert(A.into(), "0000000a".into());
        });
        let with_rooms = kept.read();
        let a = server(A, &kept, Some(&dir), None);
        a.tick(share::now_ms());
        let shared = a.changes();
        // The file as a version without rooms writes it.
        kept.edit(|k| {
            k.config = Config::default();
            k.config.set_node_name("N1", Some("Shelf"));
        });
        let a = server(A, &kept, Some(&dir), None);
        assert!(a.tick(share::now_ms()).is_empty());
        assert_eq!(kept.read(), with_rooms);
        assert!(a.tick(share::now_ms()).is_empty());
        assert_eq!(a.changes(), shared);
        // Removed by the owner from now on: removed everywhere.
        kept.edit(|k| k.config.rooms.clear());
        assert!(!a.tick(share::now_ms()).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_update_from_0_8_0_takes_what_its_file_cant_have() {
        let dir = temporary_dir("from-0-8");
        let kept = Kept::default();
        let automation = json!({"name": "Night", "when": [{"kind": "time", "value": "22:00"}],
                                "do": [{"kind": "notify", "value": "Bed"}]});
        kept.edit(|k| {
            let c = &mut k.config;
            c.patch_button_profile("0000000b", &json!({"name": "Swap", "buttons": {"A": "B"}}))
                .unwrap();
            c.patch_automation("0000000c", &automation).unwrap();
            c.devices.insert(PAD.into(), device("pad", "this"));
            let pad = json!({"buttons": "0000000b", "player_on": {A: "2"}});
            c.patch_device(PAD, &pad).unwrap();
            c.settings.quick_popup.corner = "bottom".into();
        });
        let whole = kept.read();
        let a = server(A, &kept, Some(&dir), None);
        a.tick(share::now_ms());
        let shared = a.changes();
        // As 0.8.0 writes it, with a setting changed while it was off.
        kept.edit(|k| {
            k.config = Config::default();
            k.config.devices.insert(PAD.into(), device("pad", "this"));
            k.config.settings.controllers.rumble = 40;
        });
        let a = server(A, &kept, Some(&dir), None);
        assert_eq!(a.tick(share::now_ms()).len(), 1, "the rumble alone");
        let mut wanted = whole;
        wanted.settings.controllers.rumble = 40;
        assert_eq!(kept.read(), wanted);
        assert!(a.tick(share::now_ms()).is_empty());
        assert_eq!(a.changes().len(), shared.len());

        // Once updated, what goes is removed everywhere, also while it's off.
        kept.edit(|k| k.config.rooms_made = true);
        a.tick(share::now_ms());
        kept.edit(|k| k.config.automations.clear());
        let a = server(A, &kept, Some(&dir), None);
        assert!(!a.tick(share::now_ms()).is_empty());
        assert!(a.under(&format!("{SETTINGS}automations/")).is_empty());
        assert!(!a.under(&format!("{SETTINGS}button_profiles/")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn console_presets_missing_from_an_older_versions_file_are_taken_not_removed() {
        let dir = temporary_dir("console-presets");
        let kept = Kept::default();
        kept.edit(|k| {
            let c = &mut k.config;
            c.rooms_made = true;
            c.patch_console_preset("switch2", &json!({"controllers": 2}))
                .unwrap();
            c.set_node_console("N1", "ps3");
            c.patch_console_own("N2", Some(&json!({"faces": "label"})))
                .unwrap();
            c.patch_node_look("N1", &json!({"icon": "sofa"})).unwrap();
            let stops = json!([{"at": 0, "color": "#ff0000"}, {"at": 100, "color": "#0000ff"}]);
            let gradient = json!({"angle": 90, "stops": stops});
            c.patch_device(PAD, &json!({ "gradient": gradient }))
                .unwrap();
        });
        let with_presets = kept.read();
        let a = server(A, &kept, Some(&dir), None);
        a.tick(share::now_ms());
        let shared = a.changes();
        // The file as a version without them writes it.
        kept.edit(|k| {
            k.config.console_presets.clear();
            k.config.console_nodes.clear();
            k.config.console_own.clear();
            k.config.node_looks.clear();
            k.config.gradients.clear();
        });
        let a = server(A, &kept, Some(&dir), None);
        assert!(a.tick(share::now_ms()).is_empty());
        assert_eq!(kept.read(), with_presets);
        assert_eq!(a.changes(), shared);
        // The file as 0.9.7 writes it.
        kept.edit(|k| {
            k.config.console_own.clear();
            k.config.node_looks.clear();
            k.config.gradients.clear();
        });
        let a = server(A, &kept, Some(&dir), None);
        assert!(a.tick(share::now_ms()).is_empty());
        assert_eq!(kept.read(), with_presets);
        // Put back by the owner from now on: put back everywhere.
        kept.edit(|k| k.config.reset_console_preset("switch2"));
        assert!(!a.tick(share::now_ms()).is_empty());
        assert!(a.under(&format!("{SETTINGS}console_presets/")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_edit_to_the_settings_file_while_the_service_was_off_is_shared() {
        let dir = temporary_dir("edited");
        let kept = Kept::default();
        kept.edit(|k| {
            k.config.devices.insert(PAD.into(), device("pad", "this"));
        });
        server(A, &kept, Some(&dir), None).tick(share::now_ms());
        kept.edit(|k| {
            k.config.settings.controllers.rumble = 30;
            k.config.devices.clear();
        });
        let a = server(A, &kept, Some(&dir), None);
        a.tick(share::now_ms());
        assert_eq!(a.get("settings/controllers/rumble"), Some(json!(30)));
        assert!(a.under("settings/devices/").is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_change_that_cant_be_saved_here_isnt_undone_elsewhere() {
        let (a_kept, b_kept) = (Kept::default(), Kept::default());
        let a = server(A, &a_kept, None, None);
        a.tick(1_000);
        let b = server(B, &b_kept, None, Some(Adopting::Join));
        settle((A, &a), (B, &b));
        b_kept.edit(|k| k.full_disk = true);
        a_kept.edit(|k| k.config.settings.controllers.rumble = 30);
        settle((A, &a), (B, &b));
        assert_eq!((a_kept.rumble(), b_kept.rumble()), (30, 100));
        assert_eq!(b.get("settings/controllers/rumble"), Some(json!(30)));
        // Room again: applied with the next change.
        b_kept.edit(|k| k.full_disk = false);
        a_kept.edit(|k| k.config.settings.controllers.deadzone = 5);
        settle((A, &a), (B, &b));
        assert_eq!(b_kept.rumble(), 30);
    }

    /// A server on a released version: it stamps its own identity over
    /// whatever is there, deletes settings it doesn't know, gives null for a
    /// name that isn't set, and can't apply settings with a field it doesn't
    /// know.
    struct Older {
        table: Table,
        clock: Clock,
        session: Session,
        settings: Fields,
        identity: String,
    }

    impl Older {
        fn stamp(&mut self, key: &str, value: Option<Value>) -> Change {
            let change = Change {
                key: key.into(),
                item: share::Item {
                    value,
                    stamp: self.clock.stamp(share::now_ms()),
                },
            };
            self.table.apply(&change, &mut self.clock);
            change
        }

        fn tick(&mut self) -> Vec<Message> {
            let mut wanted = self.settings.clone();
            wanted.insert(OLD_IDENTITY.into(), json!(self.identity));
            let mut changes = Vec::new();
            for (key, value) in &wanted {
                if self.table.get(key) != Some(value) {
                    changes.push(self.stamp(key, Some(value.clone())));
                }
            }
            let unknown: Vec<String> = self
                .table
                .live_under(SETTINGS)
                .map(|(key, _)| format!("{SETTINGS}{key}"))
                .filter(|key| !wanted.contains_key(key))
                .collect();
            for key in unknown {
                changes.push(self.stamp(&key, None));
            }
            if changes.is_empty() {
                return Vec::new();
            }
            as_parts(&Share::Changes(changes))
        }

        fn receive(&mut self, parts: &[Message]) -> Vec<Message> {
            let mut out = Vec::new();
            for part in parts {
                let reply = self
                    .session
                    .receive(part, &mut self.table, &mut self.clock)
                    .unwrap();
                out.extend(
                    reply
                        .into_iter()
                        .flat_map(|r| r.send)
                        .flat_map(|m| as_parts(&m)),
                );
            }
            out
        }

        /// Exchanges `parts` with `new`, and the answers, until quiet.
        fn exchange(&mut self, new: &Sharing, parts: Vec<Message>) {
            let mut to_new = parts;
            for _ in 0..8 {
                let mut back = Vec::new();
                for part in &to_new {
                    back.extend(new.receive(B, false, part).replies);
                }
                to_new = self.receive(&back);
            }
        }

        fn link(&mut self, new: &Sharing) {
            let greeting = as_parts(&Session::greeting(&self.table, false));
            self.exchange(new, greeting);
            let answers = self.receive(&new.greeting(B));
            self.exchange(new, answers);
        }
    }

    fn older(identity: &str) -> Older {
        let mut settings = share::flatten(SETTINGS, &to_shared(&Config::default(), B));
        settings.remove("settings/roaming/wired_mice");
        Older {
            table: Table::new(),
            clock: Clock::new(B),
            session: Session::new(false),
            settings,
            identity: identity.into(),
        }
    }

    #[test]
    fn an_older_server_never_replaces_the_identity_or_undoes_what_it_doesnt_know() {
        let kept = Kept::default();
        kept.edit(|k| {
            k.identity = Some("1d".into());
            k.config.settings.roaming.wired_mice = true;
            k.config
                .devices
                .insert(PAD.into(), DeviceSettings::default());
        });
        let a = server(A, &kept, None, None);
        a.tick(share::now_ms());
        let mut b = older("2e");
        b.link(&a);
        let mut quiet = 0;
        for _ in 0..6 {
            let parts = b.tick();
            b.exchange(&a, parts);
            let parts = a.tick(share::now_ms());
            quiet = if parts.is_empty() { quiet + 1 } else { 0 };
            let answers = b.receive(&parts);
            b.exchange(&a, answers);
            b.link(&a);
        }
        assert!(quiet >= 3, "the two don't answer each other for ever");
        assert_eq!(a.get(OLD_IDENTITY), Some(json!("2e")), "the older one's");
        assert_eq!(a.get(IDENTITY), Some(json!("1d")));
        assert_eq!(b.table.get(IDENTITY), Some(&json!("1d")), "kept for later");
        assert_eq!(kept.id().as_deref(), Some("1d"));
        assert!(kept.read().settings.roaming.wired_mice);
        // Updated, it goes on from its table and takes the cluster's.
        let b_kept = Kept::default();
        b_kept.edit(|k| k.identity = Some("2e".into()));
        let dir = temporary_dir("updated");
        b.table
            .save(
                &dir.join("data"),
                &dir.join("secrets"),
                None,
                &mut share::Written::default(),
            )
            .unwrap();
        let b = server(B, &b_kept, Some(&dir), Some(Adopting::Recover));
        settle((A, &a), (B, &b));
        assert_eq!(b_kept.id().as_deref(), Some("1d"));
        assert_eq!(kept.id().as_deref(), Some("1d"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_server_joining_older_ones_takes_their_identity() {
        let kept = Kept::default();
        kept.edit(|k| k.identity = Some("1d".into()));
        let a = server(A, &kept, None, None);
        a.tick(share::now_ms());
        a.join_cluster();
        let mut b = older("2e");
        b.tick();
        b.link(&a);
        assert!(!a.adopting());
        a.tick(share::now_ms());
        assert_eq!(kept.id().as_deref(), Some("2e"));
        assert_eq!(a.get(IDENTITY), Some(json!("2e")));
    }

    #[test]
    fn two_servers_with_an_identity_each_settle_on_one() {
        let (a_kept, b_kept) = (Kept::default(), Kept::default());
        a_kept.edit(|k| k.identity = Some("1d".into()));
        b_kept.edit(|k| k.identity = Some("2e".into()));
        let a = server(A, &a_kept, None, None);
        let b = server(B, &b_kept, None, None);
        a.tick(1_000);
        b.tick(2_000);
        settle((A, &a), (B, &b));
        assert!(a_kept.id().is_some());
        assert_eq!(a_kept.id(), b_kept.id());
    }

    #[test]
    fn a_device_without_a_name_is_shared_once() {
        let (a_kept, b_kept) = (Kept::default(), Kept::default());
        let a = server(A, &a_kept, None, None);
        a.tick(1_000);
        let b = server(B, &b_kept, None, Some(Adopting::Join));
        settle((A, &a), (B, &b));
        a_kept.edit(|k| {
            let unnamed = DeviceSettings {
                computer: B.into(),
                ..DeviceSettings::default()
            };
            k.config.devices.insert(PAD.into(), unnamed);
        });
        settle((A, &a), (B, &b));
        assert_eq!(b_kept.read().devices[PAD].computer, "this");
        // A name given and taken away again reaches the other.
        a_kept.edit(|k| k.config.devices.get_mut(PAD).unwrap().name = Some("pad".into()));
        settle((A, &a), (B, &b));
        assert_eq!(b_kept.read().devices[PAD].name.as_deref(), Some("pad"));
        a_kept.edit(|k| k.config.devices.get_mut(PAD).unwrap().name = None);
        settle((A, &a), (B, &b));
        assert_eq!(b_kept.read().devices[PAD].name, None);
    }

    #[test]
    fn a_message_in_many_parts_reads_whats_here_once() {
        let (a_kept, b_kept) = (Kept::default(), Kept::default());
        a_kept.edit(|k| {
            for n in 0..40u8 {
                let address = format!("28:CD:C1:00:00:{n:02X}");
                k.config.devices.insert(address, device("pad", "this"));
            }
        });
        let a = server(A, &a_kept, None, None);
        a.tick(1_000);
        let b = server(B, &b_kept, None, Some(Adopting::Join));
        let ask = a.receive(B, true, &b.greeting(A)[0]).replies;
        assert!(ask.len() > 5, "{} parts", ask.len());
        let before = lock(&b_kept.0).reads;
        let fetch: Vec<Message> = ask
            .iter()
            .flat_map(|part| b.receive(A, true, part).replies)
            .collect();
        assert!(!fetch.is_empty(), "answered once whole");
        assert_eq!(lock(&b_kept.0).reads, before + 1);
    }

    #[test]
    fn a_tick_reads_whats_here_only_when_it_changed_or_now_and_then() {
        let kept = Kept::default();
        kept.edit(|k| k.marks = true);
        let a = server(A, &kept, None, None);
        let now = share::now_ms();
        let reads = || lock(&kept.0).reads;
        a.tick(now);
        let first = reads();
        for n in 1..10 {
            assert!(a.tick(now + n * 1_000).is_empty());
        }
        assert_eq!(reads(), first, "nothing changed");
        kept.edit(|k| k.config.settings.controllers.rumble = 30);
        assert!(!a.tick(now + 10_000).is_empty(), "an edit is seen at once");
        assert_eq!(reads(), first + 1);
        // One the marks don't show is seen with the next look.
        kept.edit(|k| {
            k.bonds.insert(PAD.into(), bond("a1"));
        });
        assert!(a.tick(now + 11_000).is_empty());
        assert!(!a.tick(now + 10_000 + LOOK_EVERY_MS).is_empty());
        assert!(a.get(&format!("{BONDS}{PAD}/record")).is_some());
        // The clock put back a day doesn't stop the looks.
        let before = reads();
        a.tick(now - 24 * 60 * 60 * 1000);
        assert_eq!(reads(), before + 1);
    }

    #[test]
    fn what_joining_leaves_to_share_is_shared_though_nothing_changed_here() {
        let (a_kept, b_kept) = (Kept::default(), Kept::default());
        b_kept.edit(|k| {
            k.marks = true;
            k.bonds.insert(PAD.into(), bond("b1"));
        });
        let a = server(A, &a_kept, None, None);
        a.tick(1_000);
        let b = server(B, &b_kept, None, None);
        b.tick(share::now_ms());
        b.join_cluster();
        settle((A, &a), (B, &b));
        assert!(a_kept.has_bond(PAD), "its own pairing");
    }

    #[test]
    fn settings_from_a_newer_version_are_applied_but_for_what_isnt_known() {
        let mut doc = to_shared(&Config::default(), A);
        put(&mut doc, "controllers/rumble", json!(30));
        put(&mut doc, "controllers/from_a_newer_version", json!(true));
        put(&mut doc, "players/slots", json!("many"));
        let mut current = Config::default();
        current.settings.players.slots = 8;
        let next = from_shared(&doc, &current, B).unwrap();
        assert_eq!(next.settings.controllers.rumble, 30);
        assert_eq!(next.settings.players.slots, 8, "as it was here");
    }

    #[test]
    fn a_choice_from_a_newer_version_cant_spoil_the_settings_file() {
        const PAD: &str = "28:CD:C1:00:00:A1";
        let mut config = Config::default();
        config
            .patch_device(PAD, &json!({"name": "Den pad"}))
            .unwrap();
        let mut doc = to_shared(&config, A);
        put(&mut doc, "controllers/rumble", json!(30));
        put(&mut doc, "general/theme", json!("sepia"));
        doc["devices"][PAD]["computer"] = json!("somewhere new");
        let next = from_shared(&doc, &Config::default(), B).unwrap();
        next.check().unwrap();
        assert_eq!(next.settings.controllers.rumble, 30);
        assert_eq!(next.device(PAD).name.as_deref(), Some("Den pad"));
        assert_eq!(
            next.device(PAD).computer,
            Config::default().device(PAD).computer
        );
    }
}
