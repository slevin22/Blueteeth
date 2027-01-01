//! The window's side of several Blueteeth computers (`crate::computers`,
//! docs/multi-computer.md): its routes and the `computers` state.
//!
//! Clusters (docs/clustering.md, `crate::computers::cluster`):
//!
//! - `POST /api/v1/computers/join-code` ("Add a server", on a server in the
//!   cluster): opens a join code for 10 minutes; answers `{"code",
//!   "address", "port", "expires_s"}`. This is the only answer that ever
//!   holds the code; the state says only that one is open. `DELETE` voids
//!   it.
//! - `POST /api/v1/computers` `{"code": "KQ7M-…", "address": "192.168.1.50"}`
//!   ("Join a cluster", on the new server): joins the cluster of the server
//!   at that address and takes its settings; answers `{"id", "name"}` of
//!   that server. Runs in the request (a few seconds at most).
//! - `DELETE /api/v1/computers/<id>`: removes that server from the cluster
//!   (its slot is disabled on every node).
//! - `POST /api/v1/computers/<id>/lost`: the same, for a server lost or
//!   compromised; then every server makes new keys.
//! - `POST /api/v1/computers/<id>/new-keys`: that server (or this one)
//!   makes new keys.
//! - `POST /api/v1/computers/<id>/address` `{"address"}`: how this server
//!   reaches that one (empty: automatic).
//! - `POST /api/v1/computers/<id>/name` `{"name"}`: the name shown for that
//!   server, this one or another, online or not (empty: its host name; see
//!   `crate::computers::names`).
//! - `POST /api/v1/computers/<id>/pause` `{"on": true}`: pauses that server
//!   (or this one) for the cluster; `false` resumes it
//!   ([`crate::computers::pause`]).
//! - `POST /api/v1/computers/leave`: this server leaves the cluster.
//! - `POST /api/v1/computers/settings`: `{server, path, value}` sets a
//!   setting that can differ per server: `server` `"default"` for the
//!   cluster default, `"this"` or a member's id for its own value (`value`
//!   `null`: back to the default).
//!
//! [`answer`] is a hook in [`super::http`] after the host, origin and token
//! checks, like [`super::tools::answer`].

// =============================================================================
// Imports
// =============================================================================

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use log::{info, warn};
use serde_json::{json, Value};

use super::http::{refusable, Answer};
use super::model::Link;
use super::node_wifi::CHANGE_WAIT;
use super::pairing::{refused, Refused};
use super::settings::Config;
use super::time::rfc3339;
use super::Shared;
use crate::computers::{self, Computers, JoinCode, Removed};
use crate::hex;
use crate::tunnel::bonds::Imported;
use crate::tunnel::keys::KeyStore;
use crate::tunnel::message::{BondRecord, PadLink, SharedIdentity, TvState};

// =============================================================================
// Helpers
// =============================================================================

/// The id of the server devices without a computer of their own play on.
fn default_id(config: &super::settings::Config, own_id: &str) -> String {
    let set = &config.settings.computers.default;
    if set == computers::THIS {
        own_id.to_owned()
    } else {
        set.clone()
    }
}

/// Keeps the latest of `runs`, newest first, and among them the last that did
/// something: Home Assistant shows that one.
fn latest_runs(runs: &mut Vec<Value>) {
    const LATEST: usize = 10;
    let did = runs.iter().position(crate::mqtt::snapshot::did_something);
    if let Some(at) = did.filter(|at| *at >= LATEST) {
        runs.swap(LATEST - 1, at);
    }
    runs.truncate(LATEST);
}

/// The server id in `/<id><suffix>`, if `rest` is one.
fn action_on<'a>(rest: &'a str, suffix: &str) -> Option<&'a str> {
    rest.strip_prefix('/')?
        .strip_suffix(suffix)
        .filter(|id| computers::is_computer_id(id))
}

/// `POST /api/v1/computers/settings`.
fn per_server_setting(shared: &Shared, body: &[u8]) -> Result<Value, Refused> {
    #[derive(serde::Deserialize)]
    struct Body {
        server: String,
        path: String,
        value: Value,
    }
    let Ok(body) = serde_json::from_slice::<Body>(body) else {
        return Err(refused(400, "send {\"server\", \"path\", \"value\"}"));
    };
    let own_id = shared.computers().own_id();
    let server = match body.server.as_str() {
        "default" => None,
        "this" => Some(own_id.as_str()),
        id => Some(id),
    };
    let value = (!body.value.is_null()).then_some(body.value);
    shared
        .computers()
        .set_per_server(server, &body.path, value)
        .map_err(|why| refused(409, &why))?;
    info!(
        "window: {} for {} set",
        body.path,
        server.map_or("the cluster default", |id| if id == own_id {
            "this PC"
        } else {
            id
        })
    );
    shared.presentation_changed();
    Ok(json!({ "set": true }))
}

/// `POST /api/v1/computers/<id>/name` `{"name": "..."}`: the name the owner
/// gives that server (empty: back to its host name).
fn server_name(shared: &Shared, id: &str, body: &[u8]) -> Result<Value, Refused> {
    let text = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.get("name").and_then(Value::as_str).map(str::to_owned))
        .ok_or_else(|| refused(400, "expected {\"name\": \"...\"}"))?;
    computers::names::check_name(&text).map_err(|why| refused(400, why))?;
    let shown = shared
        .computers()
        .set_server_name(id, &text)
        .map_err(|why| refused(if why == "No such server" { 404 } else { 409 }, why))?;
    shared.presentation_changed();
    Ok(json!({ "id": id, "name": shown }))
}

// =============================================================================
// Public API
// =============================================================================

/// Answers a request about computers, or `None` if `path` isn't one.
/// `path` is without the query.
#[must_use]
pub fn answer(shared: &Shared, method: &str, path: &str, body: &[u8]) -> Option<Answer> {
    let rest = path.strip_prefix("/api/v1/computers")?;
    if let Some((id, tail)) = adapters_of(rest) {
        return Some(other_adapters(shared, id, method, tail, body));
    }
    let result = match (method, rest) {
        ("POST", "") => shared.add_computer(body),
        ("POST", "/leave") => {
            shared.computers().leave();
            shared.presentation_changed();
            Ok(json!({ "left": true }))
        }
        ("POST", action) if action_on(action, "/lost").is_some() => {
            let id = action_on(action, "/lost").unwrap_or_default();
            shared.remove_server(id, true)
        }
        ("POST", action) if action_on(action, "/new-keys").is_some() => {
            let id = action_on(action, "/new-keys").unwrap_or_default();
            shared
                .computers()
                .rotate(id)
                .map(|()| json!({ "asked": id }))
                .map_err(|why| refused(409, why))
        }
        ("POST", action) if action_on(action, "/pause").is_some() => {
            let id = action_on(action, "/pause").unwrap_or_default();
            serde_json::from_slice::<Value>(body)
                .ok()
                .and_then(|v| v.get("on").and_then(Value::as_bool))
                .ok_or_else(|| refused(400, "expected {\"on\": true}"))
                .and_then(|on| {
                    shared
                        .computers()
                        .set_paused(id, on)
                        .map(|()| json!({ "paused": on }))
                        .map_err(|why| refused(409, why))
                })
        }
        ("POST", action) if action_on(action, "/plays").is_some() => {
            let id = action_on(action, "/plays").unwrap_or_default();
            serde_json::from_slice::<Value>(body)
                .ok()
                .and_then(|v| v.get("on").and_then(Value::as_bool))
                .ok_or_else(|| refused(400, "expected {\"on\": true}"))
                .and_then(|on| shared.set_server_plays(id, on))
        }
        ("POST", action) if action_on(action, "/bring-back").is_some() => {
            let id = action_on(action, "/bring-back").unwrap_or_default();
            serde_json::from_slice::<Value>(body)
                .ok()
                .and_then(|v| v.get("yes").and_then(Value::as_bool))
                .ok_or_else(|| refused(400, "expected {\"yes\": true}"))
                .and_then(|yes| shared.bring_back(id, yes))
        }
        ("POST", action) if action_on(action, "/address").is_some() => {
            let id = action_on(action, "/address").unwrap_or_default();
            serde_json::from_slice::<Value>(body)
                .ok()
                .and_then(|v| v.get("address").and_then(Value::as_str).map(str::to_owned))
                .ok_or_else(|| refused(400, "expected {\"address\": \"...\"}"))
                .and_then(|text| {
                    shared
                        .computers()
                        .set_host(id, &text)
                        .map(|()| json!({ "address": text.trim() }))
                        .map_err(|why| refused(400, why))
                })
        }
        ("POST", action) if action_on(action, "/name").is_some() => {
            let id = action_on(action, "/name").unwrap_or_default();
            server_name(shared, id, body)
        }
        ("POST", "/settings") => per_server_setting(shared, body),
        ("POST", "/join-code") => shared.open_join_code(),
        ("DELETE", "/join-code") => {
            shared.computers().cancel_code();
            Ok(json!({}))
        }
        ("DELETE", id) if id.strip_prefix('/').is_some_and(computers::is_computer_id) => {
            shared.remove_computer(&id[1..])
        }
        (_, "" | "/join-code") => Err(refused(405, "method not allowed")),
        (_, id) if id.strip_prefix('/').is_some_and(computers::is_computer_id) => {
            Err(refused(405, "method not allowed"))
        }
        _ => Err(refused(404, "not found")),
    };
    Some(refusable(result, 200))
}

/// `/<id>/adapters` and what follows, from what is after `/computers`.
fn adapters_of(rest: &str) -> Option<(&str, &str)> {
    let (id, tail) = rest.strip_prefix('/')?.split_once('/')?;
    let tail = tail.strip_prefix("adapters")?;
    (computers::is_computer_id(id) && (tail.is_empty() || tail.starts_with('/')))
        .then_some((id, tail))
}

/// `GET /api/v1/computers/<id>/adapters`, and `POST .../adapters/<key>/use`,
/// `/remove`, `/start`, `/stop` and `/restart`: another server's own
/// adapters. It is asked, and answers as `/api/v1/adapters` does there.
fn other_adapters(shared: &Shared, id: &str, method: &str, tail: &str, body: &[u8]) -> Answer {
    let hub = shared.computers();
    let path = format!("/api/v1/adapters{tail}");
    match hub.forward_request(id, method, &path, body) {
        // Before 0.6.1 a server passes on nothing about adapters.
        Ok((403, said)) if String::from_utf8_lossy(&said).contains("only node actions") => {
            let name = hub.name_of(id).unwrap_or_else(|| id.to_owned());
            refusable(
                Err(refused(
                    409,
                    format!("{name} needs Blueteeth 0.6.1 or later for this"),
                )),
                200,
            )
        }
        Ok((status, body)) => Answer {
            status,
            content_type: Some("application/json"),
            headers: Vec::new(),
            body,
        },
        Err(why) => refusable(Err(refused(502, why)), 200),
    }
}

impl Shared {
    /// The computers hub.
    #[must_use]
    pub fn computers(&self) -> &Arc<Computers> {
        &self.computers
    }

    /// Reads the computers this one is joined with from the secrets folder
    /// and starts main's links (`crate::computers::Computers::start`).
    pub fn start_computers(&self, keys: Option<Arc<KeyStore>>) {
        self.computers.set_grace(self.grace_period());
        self.computers
            .set_listen_port(self.config().settings.network.port);
        self.computers.start(keys);
        // Player numbers can be chosen for one computer: this one is known now.
        let rules = self.config().player_rules(&self.computers.own_id());
        self.model().set_player_rules(rules);
    }

    /// Starts sharing the settings with the other computers of the
    /// cluster (`crate::computers::sharing`): the table in the data folder
    /// and `secrets` (`None`: in memory only). Run after
    /// [`Shared::start_computers`].
    pub fn start_sharing(
        self: &Arc<Self>,
        secrets: Option<std::path::PathBuf>,
        signing_dir: Option<std::path::PathBuf>,
    ) {
        // Beside the settings file, on every system.
        let data = super::settings::default_path().and_then(|p| Some(p.parent()?.to_path_buf()));
        self.start_sharing_in(data.zip(secrets.clone()), secrets, signing_dir);
    }

    /// [`Self::start_sharing`] with the table in `files` (data folder,
    /// secrets folder; `None`: in memory only).
    pub fn start_sharing_in(
        self: &Arc<Self>,
        files: Option<(std::path::PathBuf, std::path::PathBuf)>,
        secrets: Option<std::path::PathBuf>,
        signing_dir: Option<std::path::PathBuf>,
    ) {
        self.tv_tools().keep_in(secrets.clone());
        let io = SharedSettings(
            Arc::downgrade(self),
            crate::mqtt::secrets::Secrets::new(secrets.clone()),
            self.unread(secrets.as_deref()),
            secrets.clone(),
        );
        let weak = Arc::downgrade(self);
        let weak_status = Arc::downgrade(self);
        self.computers.set_cluster_io(
            signing_dir,
            Arc::new(move |node, message| {
                if let Some(shared) = weak.upgrade() {
                    shared.send_to_node(node, message);
                }
            }),
            Arc::new(move |now| {
                let Some(shared) = weak_status.upgrade() else {
                    return json!({});
                };
                if now {
                    shared.state_changed();
                }
                shared.local_status()
            }),
        );
        self.computers
            .set_node_follow(Arc::new(super::node_removal::Follower(Arc::downgrade(
                self,
            ))));
        self.computers.start_sharing(files, Box::new(io));
    }

    /// Which of the stores the sharing reads weren't there, or couldn't be
    /// read, when the service started (what can't be read is moved aside, or
    /// has no file here at all).
    fn unread(&self, secrets: Option<&std::path::Path>) -> computers::sharing::Unread {
        let missing = |path: Option<&std::path::PathBuf>| path.is_none_or(|p| !p.exists());
        let bond_file = self
            .bond_file
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let password = secrets.map(|dir| dir.join(crate::mqtt::secrets::PASSWORD_FILE));
        let record = crate::mqtt::secrets::Secrets::new(secrets.map(Into::into)).password_record();
        computers::sharing::Unread {
            settings: missing(self.config_path.as_ref()),
            bonds: missing(bond_file.as_ref()),
            mqtt_password: !missing(password.as_ref()) && record.is_none(),
        }
    }

    /// Replaces the settings with `next` from another computer: saved, and
    /// applied as a change from the window would be. Edits made here since
    /// `base` was read stay (`sharing::keep_edits_since`); the next tick
    /// shares them. Whether they could be saved; nothing changes if not.
    fn settings_from_cluster(&self, base: &Config, next: Config) -> bool {
        let edited = self.edit_settings(|config| {
            *config = crate::computers::sharing::keep_edits_since(base, config, next);
            Ok(())
        });
        let Ok(edited) = edited else {
            return false;
        };
        if edited.after == edited.before {
            return true;
        }
        if *base != edited.before {
            info!("sharing: kept the edits made here meanwhile");
        }
        info!("sharing: settings changed on another computer");
        self.node_bluetooths_changed();
        self.presentation_changed();
        self.handoff_choices_changed();
        let before = &edited.before.settings.roaming;
        if *before != edited.after.settings.roaming {
            self.roaming_changed(before);
        }
        true
    }

    /// Whether `serial` is a main computer connected as a node, rather
    /// than a node.
    #[must_use]
    pub fn is_computer_link(&self, serial: &str) -> bool {
        computers::is_computer_id(serial) && self.computers.is_used_by(serial)
    }

    /// Whether `serial` is this computer's own id, which the phones that play
    /// as controllers are connected through as if it were a node.
    #[must_use]
    pub fn is_phones_link(&self, serial: &str) -> bool {
        computers::is_computer_id(serial) && self.computers.own_id() == serial
    }

    /// `POST /api/v1/computers`.
    fn add_computer(&self, body: &[u8]) -> Result<Value, Refused> {
        #[derive(serde::Deserialize)]
        struct Add {
            code: String,
            address: String,
        }
        let add: Add = serde_json::from_slice(body).map_err(|_| {
            refused(
                400,
                "send {\"code\": \"XXXX-XXXX-XXXX-XXXX-XXXX\", \"address\": \"192.168.1.50\"}",
            )
        })?;
        let code = JoinCode::parse(&add.code).ok_or_else(|| {
            refused(
                400,
                "A join code is 20 letters and digits, such as KQ7M-2XPA-9RTV-HC4D-W8NB",
            )
        })?;
        let port = self.config().settings.network.port;
        let typed = add.address.trim();
        let address = computers::resolve_address(typed, port).map_err(|found| {
            if found {
                refused(
                    409,
                    format!(
                        "No server called {typed} answers on this network. Type its address instead, as its Network page shows it"
                    ),
                )
            } else {
                refused(
                    400,
                    "Type the other server's name or address, such as DESK-PC or 192.168.1.50",
                )
            }
        })?;
        info!("window: joining the cluster of the server at {address}");
        match self.computers.join(address, &code) {
            Ok((id, name)) => {
                // Typed by name: keep reaching it by name when its address changes.
                if computers::parse_address(typed, port).is_none() {
                    if let Err(e) = self.computers.set_host(&id, typed) {
                        warn!("window: can't keep {typed} as the server's address: {e}");
                    }
                }
                Ok(json!({ "id": id, "name": name }))
            }
            Err(why) => {
                warn!("window: joining the cluster at {address} failed: {why}");
                Err(refused(409, why))
            }
        }
    }

    /// `POST /api/v1/computers/join-code`.
    fn open_join_code(&self) -> Result<Value, Refused> {
        let port = self.config().settings.network.port;
        match self.computers.open_code() {
            Ok((code, lifetime)) => Ok(json!({
                "code": code.grouped(),
                "address": crate::tunnel::net::lan_ipv4().map(|ip| ip.to_string()),
                "port": port,
                "expires_s": lifetime.as_secs(),
            })),
            Err(left) if left.is_zero() => Err(refused(500, "No random numbers for a code")),
            Err(left) => Err(refused(
                409,
                format!(
                    "Joining is locked for {} more minute(s) after too many wrong codes",
                    left.as_secs().div_ceil(60)
                ),
            )),
        }
    }

    /// `DELETE /api/v1/computers/<id>`: removes the computer, and on main
    /// sends the devices that played there back to the default.
    ///
    /// # Errors
    /// 404 if there's no such computer.
    pub fn remove_computer(&self, id: &str) -> Result<Value, Refused> {
        self.remove_server(id, false)
    }

    /// Removes server `id` from the cluster; `lost`: lost or compromised,
    /// so every server makes new keys too.
    ///
    /// # Errors
    /// 404 if there's no such server.
    pub fn remove_server(&self, id: &str, lost: bool) -> Result<Value, Refused> {
        match self.computers.remove_member(id, lost) {
            Some(Removed::Joined(id)) => {
                // Even if it can't be saved: it's gone from the cluster, so
                // nothing may still play there.
                self.edit_settings_anyway(|c| {
                    c.forget_computer(&id);
                });
                self.presentation_changed();
                Ok(json!({ "removed": id }))
            }
            Some(Removed::Main(id)) => Ok(json!({ "removed": id })),
            None => Err(refused(404, "No such computer")),
        }
    }

    /// The server node `serial` belongs on: its home, or while it's being
    /// rebalanced ([`super::rebalance`]) the one it moves to.
    fn home_of_node(&self, serial: &str) -> Option<String> {
        let home = self.config().nodes.get(serial).and_then(|n| n.home.clone());
        home.or_else(|| self.rebalanced_to(serial))
    }

    /// Whether node `serial` should go to its home server now (clusters):
    /// see [`Computers::leaves_for_home`]. Not during a firmware update, a
    /// search, a pairing or a change of its Wi-Fi, which that would cut off.
    #[must_use]
    pub fn node_goes_home(&self, serial: &str) -> bool {
        {
            let model = self.model();
            let node = model.nodes.iter().find(|n| n.serial == serial);
            let pairs = node
                .is_some_and(|n| n.tv == Some(TvState::Pairing) || n.pad == Some(PadLink::Pairing));
            if pairs
                || model.update_running(serial, Instant::now())
                || model.wifi_change_running(serial, CHANGE_WAIT)
            {
                return false;
            }
        }
        if self.radio().is_busy(serial, Instant::now()) {
            return false;
        }
        let home = self.home_of_node(serial);
        self.computers.leaves_for_home(serial, home.as_deref())
    }

    /// Node `serial` calls over Wi-Fi: whether to refuse it, so it goes to
    /// its home server; see [`Computers::node_calls`].
    #[must_use]
    pub fn node_calls(&self, serial: &str) -> bool {
        let home = self.home_of_node(serial);
        self.computers.node_calls(serial, home.as_deref())
    }

    /// This server's nodes (its own, not other servers' links) and the
    /// devices connected through them, as its window's state has them: what
    /// the other servers of the cluster show.
    #[must_use]
    pub fn local_status(&self) -> Value {
        let state = self.recent_own_state();
        let nodes: Vec<Value> = state["nodes"]
            .as_array()
            .map(|nodes| {
                nodes
                    .iter()
                    .filter(|n| {
                        n["plugged_in"] == true
                            && !n["serial"].as_str().is_some_and(computers::is_computer_id)
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let own_id = self.computers.own_id();
        let serials: Vec<&Value> = nodes.iter().map(|n| &n["serial"]).collect();
        let devices: Vec<Value> = state["devices"]
            .as_array()
            .map(|devices| {
                devices
                    .iter()
                    .filter(|d| {
                        // Its phones have no node to show.
                        let held = serials.contains(&&d["node"]) || d["node"] == own_id.as_str();
                        d["connected"] == true && held
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        // Those that play here through another server's node. Apart from
        // `devices`, whose server holds the node.
        let playing: Vec<Value> = super::plays::list(&state["devices"])
            .iter()
            .filter(|d| {
                let node = d["node"].as_str();
                let link = node.filter(|node| *node != own_id);
                d["connected"] == true && link.is_some_and(computers::is_computer_id)
            })
            .map(|d| {
                let known = PLAYER_KNOWS.iter().map(|key| (*key, &d[*key]));
                let mut entry = json!(known.collect::<BTreeMap<_, _>>());
                entry["address"] = d["address"].clone();
                entry
            })
            .collect();
        // The latest runs will do for the others: this goes out each second.
        let mut automations = self.automations_status();
        if let Some(runs) = automations["runs"].as_array_mut() {
            latest_runs(runs);
        }
        // This server's own search, pairing and asks: every window of the
        // cluster shows them (`merge_pairing`).
        json!({
            "nodes": nodes,
            "devices": devices,
            "playing": playing,
            "borrowing": self.nodes_being_borrowed(),
            "pairing": state["pairing"],
            "upgrade": self.upgrades().status_json(),
            "automations": automations,
            "players": state["players"],
            "batteries": self.batteries_status(),
            "charge": self.charge_status(),
            "rebalance": self.rebalance_status(),
            "tvs": self.tv_links_status(),
        })
    }

    /// Adds the other servers' nodes and devices to the state (clusters),
    /// each with `held_by`; this server's own entry wins while it holds
    /// the node or has the device connected.
    fn merge_remote(&self, state: &mut Value) {
        state["players_on"] = json!({});
        let remote = self.computers.remote_status();
        for (id, name, status) in &remote {
            if status["players"].is_object() {
                state["players_on"][id] = status["players"].clone();
            }
            let held_by = json!({ "id": id, "name": name });
            for (list, key, live) in [
                ("nodes", "serial", "plugged_in"),
                ("devices", "address", "connected"),
            ] {
                let Some(theirs) = status[list].as_array() else {
                    continue;
                };
                let Some(ours) = state[list].as_array_mut() else {
                    continue;
                };
                for entry in theirs {
                    let mut entry = entry.clone();
                    entry["held_by"] = held_by.clone();
                    match ours.iter_mut().find(|o| o[key] == entry[key]) {
                        // Playing here through a link from the server whose
                        // node holds it: that server knows which node that is.
                        Some(o)
                            if o[live] == true
                                && list == "devices"
                                && o["node"]
                                    .as_str()
                                    .is_some_and(crate::computers::is_computer_id) =>
                        {
                            if entry[live] == true {
                                o["via"] = json!({ "node": entry["node"], "server": name });
                                if o["rssi"].is_null() {
                                    o["rssi"] = entry["rssi"].clone();
                                }
                            }
                        }
                        Some(o) if o[live] == true => {}
                        Some(o) => *o = entry,
                        None => ours.push(entry),
                    }
                }
            }
        }
        tell_played(&mut state["devices"], &remote, &self.computers.own_id());
    }

    /// Adds the cluster's nodes that no server holds now, offline, so every
    /// server lists the same nodes.
    fn add_known_nodes(&self, state: &mut Value, now: Instant) {
        let known = self.computers.known_nodes();
        let Some(nodes) = state["nodes"].as_array() else {
            return;
        };
        let missing: Vec<String> = known
            .into_iter()
            .filter(|s| !nodes.iter().any(|n| n["serial"] == s.as_str()))
            .collect();
        if missing.is_empty() {
            return;
        }
        let config = self.config();
        let extra: Vec<Value> = missing
            .iter()
            .map(|s| super::model::offline_node_json(s, &config, now))
            .collect();
        drop(config);
        if let Some(nodes) = state["nodes"].as_array_mut() {
            nodes.extend(extra);
        }
    }

    /// Gives every node its `last_seen`: null while a server holds it, else
    /// where and when it was last connected, from the cluster's table or
    /// this server's own record, whichever is newer; and the link it had,
    /// for a node known only from the cluster.
    fn add_last_seen(&self, state: &mut Value) {
        let Some(nodes) = state["nodes"].as_array_mut() else {
            return;
        };
        let this_name = self.computers.this_shown();
        for node in nodes {
            let serial = node["serial"].as_str().unwrap_or_default().to_owned();
            if node["plugged_in"] == true || computers::is_computer_id(&serial) {
                node["last_seen"] = Value::Null;
                continue;
            }
            let theirs = self.computers.last_seen(&serial).map(|(last, name, this)| {
                let time = SystemTime::UNIX_EPOCH + Duration::from_millis(last.at);
                json!({
                    "at": rfc3339(time), "server": name, "this": this,
                    "link": last.via.link, "where": last.via.place,
                })
            });
            // RFC 3339 in UTC to the second sorts as time does.
            let newer = |a: &Value, b: &Value| a["at"].as_str() >= b["at"].as_str();
            let own = node["last_seen"].take();
            let seen = match theirs {
                Some(theirs) if own.is_null() || newer(&theirs, &own) => {
                    let wifi = theirs["link"] == "wifi";
                    node["link"] = json!(if wifi { "wifi" } else { "usb" });
                    theirs
                }
                _ if own.is_null() => Value::Null,
                _ => {
                    let mut own = own;
                    own["server"] = json!(this_name);
                    own
                }
            };
            node["last_seen"] = seen;
        }
    }

    /// Has server `id` play devices or not (`crate::computers::players`).
    /// Devices set to play on one that no longer does follow the default,
    /// which goes to another server if it was that one.
    ///
    /// # Errors
    /// [`Refused`]: 409 as [`computers::Computers::set_plays_devices`], or
    /// why the settings can't be changed.
    pub fn set_server_plays(&self, id: &str, on: bool) -> Result<Value, Refused> {
        let played = self.computers.plays_devices(id);
        let instead = self
            .computers
            .set_plays_devices(id, on)
            .map_err(|why| refused(409, why))?;
        let own_id = self.computers.own_id();
        if !on {
            let named = if id == own_id { computers::THIS } else { id };
            self.edit_settings(|c| {
                let mut moved = c.stop_playing_on(named, &instead);
                if moved.default_to == computers::THIS {
                    moved.default_to.clone_from(&own_id);
                }
                // Asked for twice: the first time's stays. What was offered
                // from an earlier time goes.
                if moved != super::settings::MovedAway::default() {
                    c.moved_away.insert(id.to_owned(), moved);
                } else if played {
                    c.moved_away.remove(id);
                }
                Ok(())
            })?;
        }
        self.presentation_changed();
        self.state_changed();
        let moved = if on { self.moved_from(id) } else { Vec::new() };
        Ok(json!({ "plays_devices": on, "moved": moved }))
    }

    /// The names of what would play on server `id` again
    /// ([`Self::bring_back`]).
    fn moved_from(&self, id: &str) -> Vec<String> {
        let config = self.config();
        let Some(moved) = config.moved_away.get(id) else {
            return Vec::new();
        };
        let away: Vec<&String> = moved
            .devices
            .iter()
            .filter(|a| config.still_away(a))
            .collect();
        let default = !moved.default_to.is_empty()
            && moved.default_to == default_id(&config, &self.computers.own_id());
        // The state's names, so not while the settings are locked.
        let away: Vec<String> = away.into_iter().cloned().collect();
        drop(config);
        let state = self.recent_state();
        let mut names: Vec<String> = away
            .iter()
            .map(|address| {
                super::plays::list(&state["devices"])
                    .iter()
                    .find(|d| d["address"] == address.as_str())
                    .and_then(|d| d["label"].as_str())
                    .unwrap_or(address)
                    .to_owned()
            })
            .collect();
        if default {
            names.push("every device without a PC of its own".into());
        }
        names
    }

    /// Has what played on server `id` before it was set to play no devices
    /// play there again (`yes`), or stay where it is. Either way it isn't
    /// offered any more.
    ///
    /// # Errors
    /// [`Refused`]: 409 if it plays no devices, or why the settings can't be
    /// changed.
    pub fn bring_back(&self, id: &str, yes: bool) -> Result<Value, Refused> {
        if yes {
            self.check_plays(id)?;
        }
        let own_id = self.computers.own_id();
        self.edit_settings(|c| {
            if let Some(moved) = c.moved_away.remove(id).filter(|_| yes) {
                let named = if id == own_id { computers::THIS } else { id };
                let default_now = default_id(c, &own_id);
                c.play_again_on(named, &moved, &default_now);
            }
            Ok(())
        })?;
        self.presentation_changed();
        self.state_changed();
        Ok(json!({}))
    }

    /// Adds `moved_away` to each of the state's cluster members that plays
    /// devices again: the names of what it could have back.
    pub(super) fn add_moved_away(&self, state: &mut Value) {
        let config = self.config();
        if config.moved_away.is_empty() {
            return;
        }
        let default_now = default_id(&config, &self.computers.own_id());
        let names: Vec<(String, String)> = super::plays::list(&state["devices"])
            .iter()
            .filter_map(|d| Some((d["address"].as_str()?.into(), d["label"].as_str()?.into())))
            .collect();
        let members = state["computers"]["cluster"]["members"].as_array_mut();
        for member in members.into_iter().flatten() {
            let moved = member["id"]
                .as_str()
                .and_then(|id| config.moved_away.get(id));
            let Some(moved) = moved.filter(|_| member["plays_devices"] != false) else {
                continue;
            };
            let mut back: Vec<&str> = names
                .iter()
                .filter(|(a, _)| moved.devices.contains(a) && config.still_away(a))
                .map(|(_, name)| name.as_str())
                .collect();
            if !moved.default_to.is_empty() && moved.default_to == default_now {
                back.push("every device without a PC of its own");
            }
            if !back.is_empty() {
                member["moved_away"] = json!(back);
            }
        }
    }

    /// Adds `computers` to the state, names main computers' links (and
    /// marks them, so the window never offers them node actions), and
    /// names where each routed device plays.
    ///
    /// Call it with the settings unlocked: it reads the shared table, whose
    /// lock the sharing tick holds while it reads the settings.
    pub fn decorate_computers(&self, state: &mut Value, port: u16, now: Instant) {
        let connected: Vec<String> = self
            .model()
            .nodes
            .iter()
            .filter(|n| n.plugged_in && n.link == Link::Computer)
            .map(|n| n.serial.clone())
            .collect();
        state["computers"] =
            self.computers
                .json(&|id| connected.iter().any(|c| c == id), port, now);
        state["computers"]["cluster"] = self.computers.cluster_json(now);
        self.say_on_wifi(&mut state["computers"]["cluster"]["members"]);
        self.merge_remote(state);
        let remote: Vec<(String, String, Value)> = self
            .computers
            .remote_status()
            .into_iter()
            .map(|(id, name, status)| (id, name, status["pairing"].clone()))
            .collect();
        let offsets: BTreeMap<String, i8> = self
            .config()
            .nodes
            .iter()
            .map(|(s, n)| (s.clone(), n.signal_offset_db))
            .collect();
        merge_pairing(&mut state["pairing"], &remote, &offsets);
        self.add_known_nodes(state, now);
        self.add_last_seen(state);
        self.decorate_node_loans(state);
        if let Some(nodes) = state["nodes"].as_array_mut() {
            for node in nodes {
                let serial = node["serial"].as_str().unwrap_or_default().to_owned();
                let is_computer = computers::is_computer_id(&serial);
                node["computer"] = json!(is_computer);
                if is_computer {
                    let name = if self.is_phones_link(&serial) {
                        Some(self.computers.this_shown())
                    } else {
                        self.computers.name_of(&serial)
                    };
                    if let Some(name) = name {
                        node["name"] = json!(name);
                    }
                    node["pairing"] = json!(false);
                    node["update"] = Value::Null;
                }
            }
        }
        let nodes = state["nodes"].take();
        let named = self.config().console_names.clone();
        let console_name = |serial: &str| {
            if let Some(name) = crate::console_names::name_in(&named, serial) {
                return Some(name);
            }
            let node = super::plays::list(&nodes)
                .iter()
                .find(|n| n["serial"] == serial)?;
            node["name"].as_str().map(str::to_owned)
        };
        let tvs = self.tv_names();
        if let Some(devices) = state["devices"].as_array_mut() {
            for device in devices {
                if let Some(id) = device["plays_on"].as_str() {
                    device["plays_on_name"] = json!(match crate::console::node_of(id) {
                        Some(serial) => console_name(serial),
                        None => tvs.get(id).cloned().or_else(|| self.computers.name_of(id)),
                    });
                }
            }
        }
        state["nodes"] = nodes;
    }
}

/// What only the server a device plays on knows of it: the halves of a
/// Joy-Con pair are one there, and it reads and drives the device.
const PLAYER_KNOWS: [&str; 7] = [
    "pair_with",
    "label",
    "family",
    "player_slot",
    "identify",
    "battery",
    "console_full",
];

/// Tells the listed `devices` what the servers they play on know of them
/// (`playing` in each one's status). After every server's own devices are
/// listed, so the servers' order makes no difference.
fn tell_played(devices: &mut Value, remote: &[(String, String, Arc<Value>)], own_id: &str) {
    for device in devices.as_array_mut().into_iter().flatten() {
        // On a console, the server that reads it for that.
        let at = device["read_by"].as_str().map(str::to_owned);
        let at = at.or_else(|| super::plays::plays_at(device, own_id));
        let Some(at) = at.filter(|at| at != own_id) else {
            continue;
        };
        let theirs = remote
            .iter()
            .filter(|(id, _, _)| *id == at)
            .flat_map(|(_, _, status)| super::plays::list(&status["playing"]))
            .find(|d| d["address"] == device["address"]);
        for key in PLAYER_KNOWS {
            if let Some(known) = theirs.map(|d| &d[key]).filter(|known| !known.is_null()) {
                device[key] = known.clone();
            }
        }
    }
}

/// The window's settings, and the MQTT secrets in the same secrets folder
/// as the shared table's, as the sharing reads and writes them; what
/// couldn't be read at the start; and that folder.
struct SharedSettings(
    std::sync::Weak<Shared>,
    crate::mqtt::secrets::Secrets,
    computers::sharing::Unread,
    Option<std::path::PathBuf>,
);

impl computers::sharing::SettingsIo for SharedSettings {
    fn read(&self) -> Config {
        self.0
            .upgrade()
            .map(|shared| shared.config().clone())
            .unwrap_or_default()
    }

    fn write(&self, base: &Config, next: Config) -> bool {
        self.0
            .upgrade()
            .is_some_and(|shared| shared.settings_from_cluster(base, next))
    }

    fn unread(&self) -> computers::sharing::Unread {
        self.2
    }

    fn file(&self) -> Arc<super::settings::FileNote> {
        self.0
            .upgrade()
            .map(|shared| shared.file_note.clone())
            .unwrap_or_default()
    }

    fn marks(&self) -> Option<computers::sharing::Marks> {
        use crate::mqtt::secrets::{ID_KEY_FILE, PASSWORD_FILE};
        let shared = self.0.upgrade()?;
        let written = |name: &str| {
            let file = std::fs::metadata(self.3.as_ref()?.join(name)).ok()?;
            Some((file.modified().ok()?, file.len()))
        };
        let config = shared.config().clone();
        let bonds = shared.bonds().revision();
        let identity = shared.identity().shared().cloned();
        Some(computers::sharing::Marks {
            config,
            bonds,
            identity,
            files: vec![written(PASSWORD_FILE), written(ID_KEY_FILE)],
        })
    }

    fn read_bonds(&self) -> Value {
        let Some(shared) = self.0.upgrade() else {
            return json!({});
        };
        let book = shared.bonds();
        let bonds: serde_json::Map<String, Value> = book
            .entries()
            .map(|(address, entry)| {
                (
                    super::model::address_text(address),
                    json!({ "record": hex::encode(entry.record.as_bytes()), "name": entry.name }),
                )
            })
            .collect();
        Value::Object(bonds)
    }

    fn bond(&self, address: &str, bond: Option<&Value>) -> bool {
        let Some(shared) = self.0.upgrade() else {
            return false;
        };
        let Some(bytes) = hex::address(address) else {
            warn!("sharing: a pairing for {address:?}, not an address; ignored");
            return false;
        };
        let mut book = shared.bonds();
        let replaced;
        let outcome = match bond {
            None => {
                if book.entry(&bytes).is_none() {
                    return true;
                }
                info!("sharing: {address} forgotten on another computer");
                let outcome = book.forget(bytes).0;
                shared.apply_bonds(&book, outcome);
                drop(book);
                shared.disapprove(&bytes);
                // Connected through one of this server's nodes: drop it.
                shared.drop_forgotten(&bytes);
                return true;
            }
            Some(bond) => {
                let record = bond
                    .get("record")
                    .and_then(Value::as_str)
                    .and_then(hex::decode)
                    .and_then(BondRecord::new)
                    .filter(|record| record.address() == bytes);
                let Some(record) = record else {
                    warn!("sharing: the pairing for {address} can't be read; ignored");
                    return false;
                };
                let name = bond.get("name").and_then(Value::as_str).unwrap_or("");
                let (mut outcome, what) = book.import(record, name);
                // The latest name heard, on any server.
                outcome.changed |= book.set_name(bytes, name);
                replaced = what == Imported::Replaced;
                if what != Imported::Same {
                    info!("sharing: {address} paired on another computer; copying it to the nodes");
                }
                outcome
            }
        };
        shared.apply_bonds(&book, outcome);
        drop(book);
        if replaced {
            // Links made with its old pairing end; it's connected elsewhere.
            shared.drop_old_links(&bytes, None);
        }
        true
    }

    fn read_identity(&self) -> Option<String> {
        let shared = self.0.upgrade()?;
        let book = shared.identity();
        book.shared()
            .map(|identity| hex::encode(identity.as_bytes()))
    }

    fn identity(&self, identity: &str) {
        let Some(shared) = self.0.upgrade() else {
            return;
        };
        let Some(identity) =
            hex::decode(identity).and_then(|bytes| SharedIdentity::from_slice(&bytes))
        else {
            warn!("sharing: the shared Bluetooth identity can't be read; kept this one");
            return;
        };
        let mut book = shared.identity();
        if let Some(outcome) = book.replace(identity, Instant::now()) {
            info!("sharing: the shared Bluetooth address is the cluster's now");
            shared.apply_identity(&book, outcome);
        }
    }

    fn read_mqtt(&self) -> computers::sharing::MqttSecrets {
        let password = self.1.password_record();
        computers::sharing::MqttSecrets {
            password_unread: password.is_none() && self.1.has_password_file(),
            password,
            id_key: self.1.id_key_hex(),
        }
    }

    fn mqtt(&self, password: Option<Option<&str>>, id_key: Option<&str>) -> bool {
        let (mut changed, mut stored) = (false, true);
        if let Some(record) = password {
            match self.1.set_password_record(record) {
                Ok(c) => changed |= c,
                Err(e) => {
                    warn!("sharing: can't keep the cluster's MQTT password: {e}");
                    stored = false;
                }
            }
        }
        if let Some(key) = id_key {
            match self.1.set_id_key_hex(key) {
                Ok(c) => changed |= c,
                Err(e) => {
                    warn!("sharing: can't keep the cluster's MQTT device-id key: {e}");
                    stored = false;
                }
            }
        }
        if changed {
            info!("sharing: the Home Assistant (MQTT) secrets are the cluster's now");
            crate::mqtt::client::password_changed();
        }
        stored
    }
}

/// Adds the other servers' searches, pairings and asks (`remote`: id, name
/// and that server's own `pairing`) to this server's `pairing`, so every
/// window of the cluster shows one search. A device heard on several
/// servers is one result with all its signals; `best` is its strongest
/// signal after each node's correction (`offsets`). A pairing elsewhere
/// is shown when none runs here, with `server`, its name: a running one
/// before one that ended.
pub fn merge_pairing(
    pairing: &mut Value,
    remote: &[(String, String, Value)],
    offsets: &BTreeMap<String, i8>,
) {
    if !pairing.is_object() {
        *pairing = json!({ "scan": null, "pair": null, "asks": [] });
    }
    let strength = |s: &Value| {
        let rssi = s["rssi"].as_i64().unwrap_or(-127);
        let node = s["node"].as_str().unwrap_or_default();
        rssi + i64::from(offsets.get(node).copied().unwrap_or(0))
    };
    for (id, name, theirs) in remote {
        if let Some(scan) = theirs.get("scan").filter(|s| s.is_object()) {
            let ours = &mut pairing["scan"];
            if ours.is_object() {
                let running = ours["running"] == true || scan["running"] == true;
                ours["running"] = json!(running);
                // Either side's, when only one has it (`Option::min` would
                // give none).
                let both = |key: &str, pick: fn(u64, u64) -> u64| match (
                    ours[key].as_u64(),
                    scan[key].as_u64(),
                ) {
                    (Some(a), Some(b)) => Some(pick(a, b)),
                    (a, b) => a.or(b),
                };
                let seconds = both("seconds", u64::max);
                let elapsed = both("elapsed_s", u64::min);
                if let Some(seconds) = seconds {
                    ours["seconds"] = json!(seconds);
                }
                if let Some(elapsed) = elapsed {
                    ours["elapsed_s"] = json!(elapsed);
                }
                if let (Some(a), Some(b)) = (ours["nodes"].as_array_mut(), scan["nodes"].as_array())
                {
                    a.extend(b.iter().cloned());
                }
                let theirs_found = scan["results"].as_array().cloned().unwrap_or_default();
                if let Some(results) = ours["results"].as_array_mut() {
                    for found in theirs_found {
                        match results
                            .iter_mut()
                            .find(|r| r["address"] == found["address"])
                        {
                            Some(r) => {
                                if let (Some(a), Some(b)) =
                                    (r["signals"].as_array_mut(), found["signals"].as_array())
                                {
                                    a.extend(b.iter().cloned());
                                }
                                for flag in ["known", "controller", "pairing_mode"] {
                                    if found[flag] == true {
                                        r[flag] = json!(true);
                                    }
                                }
                                if r["name"].is_null() {
                                    r["name"] = found["name"].clone();
                                }
                            }
                            None => results.push(found),
                        }
                    }
                }
            } else {
                *ours = scan.clone();
            }
        }
        if let Some(pair) = theirs.get("pair").filter(|p| p.is_object()) {
            let ended = pairing["pair"]["result"].is_string();
            if pairing["pair"].is_null() || (ended && pair["result"].is_null()) {
                let mut pair = pair.clone();
                pair["server"] = json!(name);
                pair["server_id"] = json!(id);
                pairing["pair"] = pair;
            }
        }
        if let Some(asks) = theirs["asks"].as_array() {
            if let Some(ours) = pairing["asks"].as_array_mut() {
                ours.extend(asks.iter().cloned());
            } else {
                pairing["asks"] = json!(asks);
            }
        }
    }
    // The best node of each result, and strongest first, over every server.
    // Read without indexing for writing: `value["key"]` on a null makes it
    // an object, and a scan of `{"results": null}` crashed the Pair page.
    if let Some(results) = pairing
        .get_mut("scan")
        .and_then(|s| s.get_mut("results"))
        .and_then(Value::as_array_mut)
    {
        for r in results.iter_mut() {
            let best = r["signals"]
                .as_array()
                .and_then(|s| s.iter().max_by_key(|s| strength(s)))
                .map(|s| s["node"].clone());
            if let Some(best) = best {
                r["best"] = best;
            }
        }
        results.sort_by_key(|r| {
            std::cmp::Reverse(
                r["signals"]
                    .as_array()
                    .and_then(|s| s.iter().map(&strength).max())
                    .unwrap_or(-127),
            )
        });
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod pairing_merge_tests {
    use super::*;

    #[test]
    fn the_last_run_that_did_something_goes_to_the_others() {
        let run = |outcome: &str, n: usize| json!({"outcome": outcome, "n": n});
        let mut runs: Vec<Value> = (0..12).map(|n| run("conditions", n)).collect();
        runs.push(run("done", 12));
        runs.push(run("done", 13));
        latest_runs(&mut runs);
        assert_eq!(runs.len(), 10);
        assert_eq!((&runs[8]["n"], &runs[9]["n"]), (&json!(8), &json!(12)));
        runs[3] = run("failed", 3);
        let same = runs.clone();
        latest_runs(&mut runs);
        assert_eq!(runs, same);
    }

    #[test]
    fn what_plays_elsewhere_is_shown_as_its_player_knows_it() {
        let half = |address: &str| {
            json!({"address": address, "connected": true, "plays_on": "B", "pair_with": null,
                "label": address, "family": "", "player_slot": null, "identify": false,
                "battery": 60, "rssi": -60})
        };
        let theirs = |address: &str, mate: &str| {
            json!({"address": address, "pair_with": mate, "label": "Joy-Con 2 (L) + (R)",
                "family": "Switch", "player_slot": 2, "identify": true, "battery": null})
        };
        let holder = json!({"playing": []});
        let player = json!({"playing": [theirs("L", "R"), theirs("R", "L"), theirs("X", "Y")]});
        let one =
            |id: &str, status: &Value| (id.to_owned(), id.to_owned(), Arc::new(status.clone()));
        let (a, b) = (one("A", &holder), one("B", &player));
        // On the node's server, and on a third, whichever is heard first.
        for remote in [vec![b.clone()], vec![a.clone(), b.clone()], vec![b, a]] {
            let mut here = half("X");
            here["plays_on"] = Value::Null;
            let mut devices = json!([half("L"), half("R"), here]);
            tell_played(&mut devices, &remote, "C");
            for (at, mate) in [(0, "R"), (1, "L")] {
                assert_eq!(devices[at]["pair_with"], mate);
                assert_eq!(devices[at]["label"], "Joy-Con 2 (L) + (R)");
                assert_eq!(devices[at]["player_slot"], 2);
                assert_eq!(devices[at]["identify"], true);
                assert_eq!(devices[at]["battery"], 60, "kept: the player has none");
            }
            assert_eq!(devices[2]["label"], "X", "plays here");
        }
    }

    #[test]
    fn every_servers_search_is_one_list() {
        let mut here = json!({
            "scan": { "running": false, "seconds": 20, "elapsed_s": 20,
                "nodes": [{ "node": "A", "state": "done" }],
                "results": [{ "address": "11:22:33:44:55:66", "name": null, "controller": true,
                    "known": false, "pairing_mode": false, "best": "A",
                    "signals": [{ "node": "A", "rssi": -70 }] }] },
            "pair": null, "asks": [],
        });
        let desk = json!({
            "scan": { "running": true, "seconds": 20, "elapsed_s": 4,
                "nodes": [{ "node": "B", "state": "scanning" }],
                "results": [
                    { "address": "11:22:33:44:55:66", "name": "Pad", "controller": true,
                      "known": false, "pairing_mode": true, "best": "B",
                      "signals": [{ "node": "B", "rssi": -60 }] },
                    { "address": "AA:BB:CC:DD:EE:FF", "name": "Mouse", "controller": false,
                      "best": "B", "signals": [{ "node": "B", "rssi": -50 }] }] },
            "pair": { "node": "B", "step": "bonding" },
            "asks": [{ "id": 7, "address": "12:34:56:78:9A:BC" }],
        });
        let offsets = BTreeMap::from([("A".to_owned(), 15_i8)]);
        merge_pairing(&mut here, &[("RC1".into(), "DESK".into(), desk)], &offsets);
        let scan = &here["scan"];
        assert_eq!(scan["running"], true);
        assert_eq!(scan["elapsed_s"], 4);
        assert_eq!(scan["nodes"].as_array().unwrap().len(), 2);
        let results = scan["results"].as_array().unwrap();
        assert_eq!(results.len(), 2);
        let pad = results
            .iter()
            .find(|r| r["address"] == "11:22:33:44:55:66")
            .unwrap();
        assert_eq!(pad["name"], "Pad");
        assert_eq!(pad["pairing_mode"], true);
        assert_eq!(pad["signals"].as_array().unwrap().len(), 2);
        // −70 + 15 beats −60.
        assert_eq!(pad["best"], "A");
        assert_eq!(here["pair"]["server"], "DESK");
        assert_eq!(here["pair"]["server_id"], "RC1");
        assert_eq!(here["asks"][0]["id"], 7);

        // Nobody searching: still no search (not an object with no results).
        let mut quiet = json!({ "scan": null, "pair": null, "asks": [] });
        let idle = json!({ "scan": null, "pair": null, "asks": [] });
        merge_pairing(
            &mut quiet,
            &[("RC1".into(), "DESK".into(), idle)],
            &BTreeMap::new(),
        );
        assert_eq!(quiet["scan"], Value::Null);
        // A server on an older version sends no pairing at all.
        merge_pairing(
            &mut quiet,
            &[("RC1".into(), "DESK".into(), Value::Null)],
            &BTreeMap::new(),
        );
        assert_eq!(quiet, json!({ "scan": null, "pair": null, "asks": [] }));

        // A pairing here wins over one elsewhere; no search here takes theirs.
        let mut mine = json!({ "scan": null, "pair": { "node": "A" }, "asks": [] });
        let theirs = json!({ "scan": { "running": true, "results": [], "nodes": [] }, "pair": { "node": "B" } });
        merge_pairing(
            &mut mine,
            &[("RC1".into(), "DESK".into(), theirs)],
            &BTreeMap::new(),
        );
        assert_eq!(mine["pair"]["node"], "A");
        assert_eq!(mine["scan"]["running"], true);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod shared_identity_tests {
    use super::*;
    use crate::computers::sharing::SettingsIo;
    use crate::tunnel::message::IDENTITY_LEN;
    use crate::web::logs::LogRing;

    fn identity(last: u8) -> SharedIdentity {
        let mut bytes = [0x77; IDENTITY_LEN];
        bytes[..6].copy_from_slice(&[0x28, 0xCD, 0xC1, 0x00, 0x00, last]);
        SharedIdentity::from_bytes(bytes)
    }

    #[test]
    fn the_clusters_identity_replaces_one_already_here() {
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        let own = identity(0xC1);
        let clusters = identity(0xA1);
        shared.identity().adopt(own, Instant::now()).unwrap();
        let io = SharedSettings(
            Arc::downgrade(&shared),
            crate::mqtt::secrets::Secrets::new(None),
            computers::sharing::Unread::default(),
            None,
        );
        io.identity(&hex::encode(clusters.as_bytes()));
        assert_eq!(shared.identity().shared(), Some(&clusters));
        assert_eq!(io.read_identity(), Some(hex::encode(clusters.as_bytes())));
    }

    /// A made-up pairing for `address`, as the table has it.
    fn pairing(address: [u8; 6], name: &str) -> Value {
        let mut record = vec![1, 0];
        record.extend_from_slice(&address);
        record.push(4);
        record.extend_from_slice(&[7; 16]);
        json!({ "record": hex::encode(&record), "name": name })
    }

    #[test]
    fn a_pairings_name_follows_the_one_heard_last_on_any_server() {
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        let io = SharedSettings(
            Arc::downgrade(&shared),
            crate::mqtt::secrets::Secrets::new(None),
            computers::sharing::Unread::default(),
            None,
        );
        let address = [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xD3];
        let text = "28:CD:C1:00:00:D3";
        for name in ["Pad", "Wireless Pad"] {
            assert!(io.bond(text, Some(&pairing(address, name))));
            assert_eq!(io.read_bonds()[text], pairing(address, name));
        }
        // No name: the one it had stays. A record that isn't one: not used.
        assert!(io.bond(text, Some(&pairing(address, ""))));
        assert_eq!(io.read_bonds()[text]["name"], "Wireless Pad");
        assert!(!io.bond(text, Some(&json!({ "record": "00" }))));
    }

    #[test]
    fn files_that_cant_be_read_are_filled_again_from_the_shared_table() {
        let dir = std::env::temp_dir().join(format!("blueteeth-restore-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let secrets = dir.join("secrets");
        std::fs::create_dir_all(&secrets).unwrap();
        let (config_path, bonds) = (dir.join("config.toml"), secrets.join("bonds.bin"));
        let address = "28:CD:C1:00:00:D3";
        let start = |config: Config| {
            let shared = Arc::new(Shared::new(
                config,
                Some(config_path.clone()),
                Arc::new(LogRing::default()),
            ));
            shared.load_bonds(Some(bonds.clone()));
            let keys = Arc::new(KeyStore::new(secrets.clone()));
            shared.start_computers(Some(keys));
            let files = Some((dir.clone(), secrets.clone()));
            shared.start_sharing_in(files, Some(secrets.clone()), None);
            shared
        };
        let wait_until = |what: &str, done: &dyn Fn() -> bool| {
            let deadline = Instant::now() + std::time::Duration::from_secs(10);
            while !done() {
                assert!(Instant::now() < deadline, "timed out waiting: {what}");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        };
        let mut config = Config::default();
        config.settings.controllers.rumble = 30;
        config.save(&config_path).unwrap();
        let shared = start(config);
        let record = pairing([0x28, 0xCD, 0xC1, 0x00, 0x00, 0xD3], "Pad");
        let io = SharedSettings(
            Arc::downgrade(&shared),
            crate::mqtt::secrets::Secrets::new(None),
            computers::sharing::Unread::default(),
            None,
        );
        assert!(io.bond(address, Some(&record)));
        wait_until("the table saved with both", &|| {
            let text = |file| std::fs::read_to_string(file).unwrap_or_default();
            text(dir.join(crate::share::SHARED_FILE)).contains("controllers/rumble")
                && text(secrets.join(crate::share::SECRETS_FILE)).contains(address)
        });

        // The settings went (as a bad file is moved aside at the start) and
        // the pairings are damaged.
        std::fs::remove_file(&config_path).unwrap();
        std::fs::write(&bonds, b"damaged").unwrap();
        let again = start(Config::default());
        wait_until("both back", &|| {
            again.config().settings.controllers.rumble == 30 && again.bonds().entries().count() == 1
        });
        assert_eq!(
            Config::load(&config_path)
                .unwrap()
                .settings
                .controllers
                .rumble,
            30
        );
        assert_eq!(
            std::fs::read(secrets.join("bonds.bin.bad")).unwrap(),
            b"damaged"
        );
        let shared_bond = again
            .computers
            .sharing()
            .get(&format!("secret/bonds/{address}/record"));
        assert_eq!(shared_bond, Some(record["record"].clone()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_change_to_any_store_shows_in_its_marks() {
        use crate::computers::sharing::Marks;
        let dir = std::env::temp_dir().join(format!("blueteeth-marks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        let secrets = crate::mqtt::secrets::Secrets::new(Some(dir.clone()));
        let io = SharedSettings(
            Arc::downgrade(&shared),
            secrets.clone(),
            computers::sharing::Unread::default(),
            Some(dir.clone()),
        );
        let marks = || -> Marks { io.marks().unwrap() };
        let changes = |what: &str, change: &dyn Fn()| {
            let before = marks();
            assert!(before == marks(), "{what}: still until it's made");
            change();
            assert!(before != marks(), "{what}");
        };
        changes("a setting", &|| {
            shared.config().settings.controllers.rumble = 30;
        });
        let address = [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xD3];
        changes("a pairing", &|| {
            assert!(io.bond("28:CD:C1:00:00:D3", Some(&pairing(address, "Pad"))));
        });
        changes("its name", &|| shared.bond_name(address, "Wireless Pad"));
        changes("the identity", &|| {
            io.identity(&hex::encode(identity(0xA1).as_bytes()))
        });
        let mut broker = crate::mqtt::MqttSettings {
            host: "broker.example".into(),
            ..crate::mqtt::MqttSettings::default()
        };
        changes("the password", &|| {
            secrets.set_password(&broker, "one").unwrap();
        });
        broker.port = 8883;
        changes("the password's broker", &|| {
            secrets.set_password(&broker, "one").unwrap();
        });
        changes("no password", &|| {
            secrets.set_password(&broker, "").unwrap();
        });
        changes("the id key", &|| {
            secrets.set_id_key_hex(&"ab".repeat(32)).unwrap();
        });
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod last_seen_tests {
    use super::*;
    use crate::computers::last_seen::{self, Last, Via};
    use crate::web::logs::LogRing;

    const NODE: &str = "2307530000006681";
    const KEY: &str = "nodes/2307530000006681";
    const DESK: &str = "RC0000000000A1B2";

    /// A server in a cluster with `DESK-PC` as one of its members.
    fn shared() -> Arc<Shared> {
        let shared = Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ));
        let io = SharedSettings(
            Arc::downgrade(&shared),
            crate::mqtt::secrets::Secrets::new(None),
            computers::sharing::Unread::default(),
            None,
        );
        shared
            .computers()
            .sharing()
            .start("RC000000000000AA", None, Box::new(io), None);
        shared.computers().admit(DESK, "DESK-PC");
        shared
    }

    /// The cluster says `NODE` was last on `link` at `place` (Unix ms `at`).
    fn say(shared: &Shared, at: u64, server: &str, link: &str, place: &str) {
        let last = Last {
            at,
            server: server.into(),
            via: Via::new(link, Some(place)),
        };
        let item = last_seen::with_last(None, &last);
        let _ = shared.computers().sharing().set(KEY, Some(item));
    }

    fn state(shared: &Shared) -> Value {
        let mut state = json!({ "nodes": shared.model().state_json(
            &Config::default(), &json!({}), Instant::now())["nodes"] });
        shared.add_known_nodes(&mut state, Instant::now());
        shared.add_last_seen(&mut state);
        state
    }

    #[test]
    fn a_node_known_only_from_the_cluster_says_where_it_was_and_keeps_its_link() {
        let shared = shared();
        say(
            &shared,
            1_798_034_700_000,
            DESK,
            "wifi",
            "192.168.1.60:51234",
        );
        let node = &state(&shared)["nodes"][0];
        assert_eq!(node["serial"], NODE);
        assert_eq!(node["plugged_in"], false);
        assert_eq!(node["link"], "wifi", "no longer 'not plugged in'");
        assert_eq!(
            node["last_seen"],
            json!({"at": "2026-12-23T14:05:00Z", "server": "DESK-PC", "this": false,
                   "link": "wifi", "where": "192.168.1.60:51234"})
        );
    }

    #[test]
    fn a_server_that_left_the_cluster_has_no_name_and_an_old_item_has_nothing() {
        let shared = shared();
        say(&shared, 1_798_034_700_000, DESK, "usb", "COM9");
        let key = format!("members/{DESK}");
        let mut member = shared.computers().sharing().get(&key).unwrap();
        member["removed"] = json!(true);
        let _ = shared.computers().sharing().set(&key, Some(member));
        let node = &state(&shared)["nodes"][0];
        assert_eq!(node["last_seen"]["server"], Value::Null);
        assert_eq!(node["last_seen"]["where"], "COM9");
        // Written before `last` existed.
        let _ = shared
            .computers()
            .sharing()
            .set(KEY, Some(json!({"since": 1})));
        let node = &state(&shared)["nodes"][0];
        assert_eq!(node["last_seen"], Value::Null);
        assert_eq!(node["link"], "usb");
    }

    #[test]
    fn a_connected_node_has_no_last_seen_and_a_stopped_one_has_its_own_record() {
        let shared = shared();
        shared.model().node_found(NODE, Link::Wifi);
        shared
            .model()
            .node_via(NODE, "wifi", Some("192.168.1.60:51234"));
        let node = &state(&shared)["nodes"][0];
        assert_eq!(node["plugged_in"], true);
        assert_eq!(node["last_seen"], Value::Null);
        assert_eq!(node["via"]["where"], "192.168.1.60:51234");
        shared.model().node_stopped(NODE);
        let node = &state(&shared)["nodes"][0];
        assert_eq!(node["via"], Value::Null);
        let seen = &node["last_seen"];
        assert_eq!(seen["this"], true);
        assert_eq!(seen["link"], "wifi");
        assert_eq!(seen["where"], "192.168.1.60:51234");
        assert!(seen["at"].as_str().unwrap().ends_with('Z'));
        assert_eq!(seen["server"], shared.computers().this().1);
        // The cluster has an older record: this server's own is newer.
        say(&shared, 1_000, DESK, "usb", "COM9");
        assert_eq!(state(&shared)["nodes"][0]["last_seen"]["link"], "wifi");
        // A newer one is the node's now (it was on another server since).
        say(
            &shared,
            crate::share::now_ms() + 60_000,
            DESK,
            "usb",
            "COM9",
        );
        let node = &state(&shared)["nodes"][0];
        assert_eq!(node["last_seen"]["server"], "DESK-PC");
        assert_eq!(node["link"], "usb");
    }
}
