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
mod tests;
