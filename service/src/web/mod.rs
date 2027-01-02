//! The Blueteeth window's service side (docs/gui-plan.md): the settings file,
//! what the service knows live, the log lines, and the local web server
//! that serves the page (`service/web/`) and its JSON API.
//!
//! - [`settings`]: the settings model and `config.toml`.
//! - [`model`]: nodes and devices as the node threads report them.
//! - [`live`]: the state the window, MQTT and other servers show, built once.
//! - [`logs`]: the logger that also keeps lines for the Log page.
//! - [`http`]: the web server on `127.0.0.1:47800`.
//! - [`front`]: the strict HTTP/1.1 reader both of its listeners use.
//! - [`token`]: the window token the tray hands to the page.
//! - [`caller`]: whether a program on this PC is an administrator's.
//! - [`limited`]: what those who aren't administrators don't get to see.
//! - [`assets`]: the page's files, built in.
//! - [`boards`]: boards in boot mode, and flashing Blueteeth onto them.
//! - [`signal`]: each device's signal over the last ten minutes.
//! - [`pairing`]: pairing from the window, forgetting, bond sync and node
//!   settings.
//! - [`edit`]: changing the settings and saving them.
//! - [`cluster_pairing`]: looking and pairing over every server of a cluster.
//! - [`identity`]: the shared Bluetooth identity, copied to every node.
//! - [`rooms`]: choosing which node a device connects through, by signal.
//! - [`reconnect`]: the Devices page's Reconnect and Reconnect Bluetooth,
//!   and presentation changes that take effect at once.
//! - [`tools`]: the file tools' routes and where their files go:
//!   [`backup`] (export and import pairings), [`diagnostics`] (the
//!   diagnostics file) and [`reset`] (settings back to defaults).
//! - [`computers`]: several Blueteeth computers: joining, removing, and the
//!   `computers` state (`crate::computers`).
//! - [`node_removal`]: removing a node from the whole cluster.
//! - [`time`]: RFC 3339 times.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Instant, SystemTime};

use log::{info, warn};

use crate::firmware::{self, FirmwareImage};
use crate::ota::{UpdateRequest, GO_BACK_FIRMWARE, GO_BACK_FLOOR, OTA_FIRMWARE};
use crate::profile::Choices;
use crate::signing::{self, SigningError, SIGNED_FIRMWARE, SLOTS_FIRMWARE};
use crate::tunnel::bonds::BondBook;
use crate::tunnel::identity::IdentityBook;
use crate::tunnel::message::{DevConnected, Message};

pub mod accounts;
pub mod adapters;
pub mod approvals;
pub mod assets;
pub mod automations;
pub mod backup;
pub mod batteries;
pub mod boards;
mod busy;
mod buttons;
pub mod caller;
pub mod capture;
pub mod cluster_pairing;
pub mod computers;
pub mod console_names;
pub mod console_presets;
pub mod console_wake;
pub mod console_ways;
pub mod coverage;
pub mod devtools;
pub mod diagnostics;
pub mod edit;
pub mod fitted_light;
mod floor_plan;
mod forecast;
pub mod front;
pub mod guests;
pub mod http;
pub mod identity;
pub mod lan;
pub mod lan_cert;
pub mod lan_tls;
pub mod last_paths;
pub mod ldap;
pub mod limited;
pub mod live;
pub mod logs;
pub mod looks;
pub mod model;
pub mod node_loans;
pub mod node_removal;
pub mod node_wifi;
pub mod oidc;
pub mod pads;
pub mod pairing;
pub mod pbkdf2;
pub mod places;
pub mod plays;
pub mod popup;
pub mod quick;
pub mod radio;
pub mod reach;
pub mod rebalance;
pub mod reconnect;
pub mod reset;
pub mod rooms;
pub mod sent_keys;
pub mod serial_flash;
pub use blueteeth_config::settings;
pub mod signal;
pub mod standing;
mod switched_on;
pub mod testing;
pub mod through;
pub mod time;
pub mod token;
pub mod tools;
pub mod tvs;
pub mod upgrade;
pub mod window_files;

use boards::Boards;
use logs::LogRing;
use model::{address_text, Link, Model};
use pairing::{Radio, Refused};
use settings::Config;

// =============================================================================
// Types
// =============================================================================

/// The first firmware that takes `WIFI_SETUP`.
pub const WIFI_SETUP_FIRMWARE: [u8; 3] = [0, 8, 2];

/// The first firmware that takes `WIFI_SCAN`.
pub const WIFI_SCAN_FIRMWARE: [u8; 3] = [0, 8, 3];
/// The first firmware that takes `WIFI_SCAN` over Wi-Fi.
pub const WIFI_SCAN_OVER_WIFI: [u8; 3] = [0, 21, 1];

/// The last firmware without `SETUP_NETWORK_GET`: later ones are asked for
/// their phone set-up network when they connect.
pub const LAST_OPEN_SETUP_FIRMWARE: [u8; 3] = [0, 15, 0];

/// Why a message for a node's Wi-Fi wasn't sent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NodeWifiError {
    /// The node isn't connected by USB (Wi-Fi is set up only over USB).
    #[error("Plug the node into this PC by USB to set up Wi-Fi")]
    NotOnUsb,
    /// The node hasn't said `HELLO` yet.
    #[error("The node hasn't said which firmware it runs yet; try again in a moment")]
    FirmwareUnknown,
    /// The node's firmware is too old.
    #[error(
        "This node's firmware ({}.{}.{}) can't set up Wi-Fi; update it to 0.8.2 or later",
        .0[0], .0[1], .0[2]
    )]
    OldFirmware([u8; 3]),
    /// The node's firmware is too old to scan for networks.
    #[error("Update the node to firmware 0.8.3 to scan")]
    OldScanFirmware,
    /// The node is on Wi-Fi, with firmware that scans only over USB.
    #[error("Update the node to firmware 0.21.1 to scan over Wi-Fi, or plug it in by USB")]
    OldWifiScanFirmware,
    /// The node isn't connected, so it can't scan.
    #[error("The node isn't connected")]
    NotConnected,
    /// A software node: it runs on a PC and has no Wi-Fi of its own.
    #[error("A software node runs on its PC and has no Wi-Fi to set up")]
    Software,
}

/// Why a firmware update wasn't started.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NodeUpdateError {
    /// There's no firmware file to send, or it isn't a valid image.
    #[error("No node firmware to install: {0}")]
    NoFirmware(String),
    /// The node isn't connected.
    #[error("The node isn't connected")]
    NotConnected,
    /// The node hasn't said `HELLO` yet.
    #[error("The node hasn't said which firmware it runs yet; try again in a moment")]
    FirmwareUnknown,
    /// The node's firmware can't take updates over the link.
    #[error(
        "This node's firmware ({}.{}.{}) can't update over the link; flash 0.9.0 or later by USB once",
        .0[0], .0[1], .0[2]
    )]
    OldFirmware([u8; 3]),
    /// An update is already running for it.
    #[error("An update is already running for this node")]
    Running,
    /// The node's board takes no updates over the link (the Pico W).
    #[error("{0}")]
    BoardNoUpdates(&'static str),
    /// Blueteeth has no firmware for the node's board.
    #[error("Blueteeth has no firmware for this node's board ({0})")]
    UnknownBoard(String),
    /// The firmware on this PC is older than the node's, and going back
    /// wasn't confirmed.
    #[error(
        "The firmware on this PC ({}.{}.{}) is older than the node's ({}.{}.{}); confirm going back first",
        .image[0], .image[1], .image[2], .node[0], .node[1], .node[2]
    )]
    Older {
        /// The version that would be sent.
        image: [u8; 3],
        /// The node's.
        node: [u8; 3],
    },
    /// The node's firmware can't go back over the link.
    #[error(
        "This node's firmware ({}.{}.{}) can't go back to an older version over the link; update it to 0.11.25 or later first, or flash the older one by USB drive (BOOTSEL)",
        .0[0], .0[1], .0[2]
    )]
    CantGoBack([u8; 3]),
    /// Going back below the first firmware that checks signatures.
    #[error(
        "Nodes don't go back below 0.11.13 over the link (older firmware takes unsigned updates); this PC has {}.{}.{}",
        .0[0], .0[1], .0[2]
    )]
    BelowFloor([u8; 3]),
    /// The node takes only signed updates and there's no signing key.
    #[error("Make a signing key first: run `{command}` on this PC ({0})", command = signing::MAKE_COMMAND)]
    NoSigningKey(String),
}

/// The firmware file as last read: what it was (path, size, modified) and
/// what it held.
#[derive(Default)]
struct FirmwareCache {
    seen: Option<(PathBuf, Option<(u64, SystemTime)>)>,
    image: Option<Arc<FirmwareImage>>,
    /// Why there's no image.
    problem: String,
}

/// The signing folder, its key files' length and time, and the fingerprint
/// of the key they held.
type SigningSeen = (PathBuf, [Option<(u64, SystemTime)>; 2], Option<String>);

/// Everything the window and the node threads share.
pub struct Shared {
    model: Mutex<Model>,
    /// Each running node's channel for frames to it, by serial.
    node_outputs: Mutex<HashMap<String, Sender<Message>>>,
    /// Updates asked for and not yet started by the node's thread, by serial.
    update_requests: Mutex<HashMap<String, UpdateRequest>>,
    /// The firmware signing key's folder (`crate::signing`).
    signing_dir: Mutex<Option<PathBuf>>,
    /// The firmware file, read when it changes.
    firmware: Mutex<FirmwareCache>,
    /// The signing key's fingerprint, worked out when its file changes.
    signing_seen: Mutex<Option<SigningSeen>>,
    /// Boards in boot mode and the flash of one.
    boards: Mutex<Boards>,
    /// USB-serial ports (ESP32 boards), their nodes, and the flash of one.
    serial_ports: Mutex<serial_flash::SerialPorts>,
    /// The scan, the pairing, and each node's pairing support and settings.
    radio: Mutex<Radio>,
    /// The devices somebody approved, as far as the shared table lacks them.
    approvals: Mutex<approvals::Approvals>,
    /// The master copy of the Bluetooth bonds.
    bonds: Mutex<BondBook>,
    /// Where the bonds are kept (`None`: in memory only).
    bond_file: Mutex<Option<PathBuf>>,
    /// The shared Bluetooth identity and each node's.
    identity: Mutex<IdentityBook>,
    /// Where the identity is kept (`None`: in memory only).
    identity_file: Mutex<Option<PathBuf>>,
    /// Choosing a room: readings, decisions, refusals (§14).
    rooms: Mutex<rooms::Rooms>,
    /// The headphones that nodes hear, and have heard.
    signals: Mutex<switched_on::Signals>,
    /// Held while a node's room settings are worked out and sent, so two
    /// threads can't send theirs in the wrong order.
    room_sending: Mutex<()>,
    /// Wakes the room chooser's thread when a burst starts.
    room_wake: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    /// Reconnects asked for from the window, and Bluetooth drops under way.
    reconnects: Mutex<reconnect::Reconnects>,
    /// Each device's tuning cell, and Identify requests.
    device_tools: Mutex<devtools::DeviceTools>,
    /// The devices listened to for a quick switch's buttons.
    popups: popup::Popups,
    /// The nodes plugged into game consoles.
    consoles: crate::console::Consoles,
    /// The nodes that are Bluetooth controllers.
    pads: crate::pads::Pads,
    /// When HOME last woke each.
    woken: console_wake::Woken,
    ways: console_ways::Ways,
    /// The TV boxes this server reaches.
    tv_tools: tvs::TvTools,
    quick: quick::QuickTools,
    /// Keys pressed here or on its TV boxes, wherever the device plays.
    sent: sent_keys::SentTools,
    /// The battery level each device last said.
    batteries: batteries::Batteries,
    last_paths: last_paths::LastPaths,
    /// The coverage map.
    coverage: coverage::Coverage,
    /// Who on the network may connect.
    gate: crate::subnets::Gate,
    /// Who plays from a phone.
    guests: Arc<guests::Guests>,
    /// The devices on a Test page now.
    testing: testing::Testing,
    /// Running the automations, and the programs this PC's tray sees.
    automation: automations::AutomationTools,
    /// What "Steal device" took, to give back.
    stolen: Mutex<plays::Stolen>,
    /// Of those, what the Test page borrowed.
    loans: Mutex<plays::Loans>,
    node_loans: Mutex<node_loans::NodeLoans>,
    /// The last change of Wi-Fi sent to several nodes.
    node_wifi: node_wifi::NodeWifi,
    /// Moving idle Wi-Fi nodes to the server that suits them.
    rebalance: rebalance::Rebalance,
    /// Counts changes to the settings that decide how devices are
    /// presented; node threads compare it to rebuild what changed.
    presentation_epoch: AtomicU64,
    /// The state as last built for everyone ([`live`]).
    live: Mutex<live::Live>,
    /// Counts the owner's changes, so a state from before one isn't shown.
    state_changes: AtomicU64,
    /// The model's count of player slot changes ([`Model::players_epoch`]),
    /// read without locking the model.
    players_epoch: Arc<AtomicU64>,
    config: Mutex<Config>,
    /// Where the settings are saved; `None` keeps them in memory only.
    pub config_path: Option<PathBuf>,
    /// What that file held at the start, for the sharing.
    file_note: Arc<settings::FileNote>,
    /// The kept log lines.
    pub logs: Arc<LogRing>,
    /// The last capture of connections.
    capture: capture::Capture,
    /// When the service started.
    pub started: SystemTime,
    /// Several Blueteeth computers: this one's joins and routed devices.
    computers: Arc<crate::computers::Computers>,
    /// Where the tray last sent this PC's window: how often, and to which
    /// page ([`Shared::send_window`]).
    sent_to: Mutex<(u64, String)>,
    /// The window's files from a folder (`advanced.window_files`).
    window_files: window_files::WindowFiles,
    /// Whether this PC's Wi-Fi scans are held off ([`crate::wifi_quiet`]).
    wifi_quiet: Mutex<crate::wifi_quiet::Status>,
    /// Upgrading Blueteeth from the window.
    upgrades: Arc<crate::upgrade::Upgrades>,
    /// Ends a node's session (set by the service, which runs them).
    node_stopper: Mutex<Option<node_removal::NodeStopper>>,
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// Has the window that is open on this PC go to page `route`, such as `/`
    /// or `/pair`: the tray has just brought it to the front. `false` if it's
    /// no page.
    pub fn send_window(&self, route: &str) -> bool {
        let rest = route.strip_prefix('/');
        let page =
            |r: &str| r.len() <= 40 && r.bytes().all(|b| b.is_ascii_lowercase() || b == b'-');
        if !rest.is_some_and(page) {
            return false;
        }
        let mut sent = self.sent_to.lock().unwrap_or_else(PoisonError::into_inner);
        *sent = (sent.0 + 1, route.to_owned());
        drop(sent);
        self.state_changed();
        true
    }

    /// The state's `service.go`: `{"n", "route"}`.
    #[must_use]
    pub fn sent_window(&self) -> serde_json::Value {
        let sent = self.sent_to.lock().unwrap_or_else(PoisonError::into_inner);
        serde_json::json!({ "n": sent.0, "route": sent.1 })
    }

    /// Whether this PC's Wi-Fi scans are held off, for the window.
    #[must_use]
    pub fn wifi_quiet(&self) -> crate::wifi_quiet::Status {
        self.wifi_quiet
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Sets it ([`crate::wifi_quiet::supervise`]).
    pub fn set_wifi_quiet(&self, status: crate::wifi_quiet::Status) {
        *self
            .wifi_quiet
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = status;
        self.state_changed();
    }

    /// Shared state with these settings, saved to `config_path`.
    #[must_use]
    pub fn new(config: Config, config_path: Option<PathBuf>, logs: Arc<LogRing>) -> Self {
        let mut model = Model {
            remembered: names_path(config_path.as_deref())
                .map(|p| load_names(&p))
                .unwrap_or_default(),
            ..Model::default()
        };
        model.set_player_rules(config.player_rules(""));
        let players_epoch = model.players_epoch.clone();
        let noted = config_path.as_deref().map(Config::load_noting);
        let file_note = noted.and_then(Result::ok).unwrap_or_default().1;
        let shared = Self {
            model: Mutex::new(model),
            node_outputs: Mutex::new(HashMap::new()),
            update_requests: Mutex::new(HashMap::new()),
            signing_dir: Mutex::new(signing::default_dir()),
            firmware: Mutex::new(FirmwareCache::default()),
            signing_seen: Mutex::new(None),
            boards: Mutex::new(Boards::default()),
            serial_ports: Mutex::new(serial_flash::SerialPorts::default()),
            radio: Mutex::new(Radio::default()),
            approvals: Mutex::default(),
            bonds: Mutex::new(BondBook::default()),
            bond_file: Mutex::new(None),
            identity: Mutex::new(IdentityBook::default()),
            identity_file: Mutex::new(None),
            rooms: Mutex::new(rooms::Rooms::default()),
            signals: Mutex::new(switched_on::Signals::default()),
            room_sending: Mutex::new(()),
            room_wake: Mutex::new(None),
            sent_to: Mutex::default(),
            window_files: window_files::WindowFiles::default(),
            wifi_quiet: Mutex::default(),
            upgrades: Arc::default(),
            reconnects: Mutex::new(reconnect::Reconnects::default()),
            device_tools: Mutex::new(devtools::DeviceTools::default()),
            popups: popup::Popups::default(),
            consoles: crate::console::Consoles::default(),
            pads: crate::pads::Pads::default(),
            woken: console_wake::Woken::default(),
            ways: console_ways::Ways::default(),
            tv_tools: tvs::TvTools::default(),
            quick: quick::QuickTools::default(),
            sent: sent_keys::SentTools::default(),
            batteries: batteries::Batteries::default(),
            last_paths: last_paths::LastPaths::default(),
            coverage: coverage::Coverage::default(),
            gate: crate::subnets::Gate::default(),
            guests: Arc::default(),
            testing: testing::Testing::default(),
            automation: automations::AutomationTools::default(),
            stolen: Mutex::default(),
            loans: Mutex::default(),
            node_loans: Mutex::default(),
            node_wifi: node_wifi::NodeWifi::default(),
            rebalance: rebalance::Rebalance::default(),
            presentation_epoch: AtomicU64::new(0),
            live: Mutex::new(live::Live::default()),
            state_changes: AtomicU64::new(0),
            players_epoch,
            config: Mutex::new(config),
            config_path,
            file_note: Arc::new(file_note),
            logs,
            capture: capture::Capture::default(),
            started: SystemTime::now(),
            computers: Arc::default(),
            node_stopper: Mutex::new(None),
        };
        shared.apply_log_settings(&shared.config());
        shared
    }

    /// Remembers a connected device's own name, and saves the names file
    /// only when the name is new or changed.
    pub fn remember_device_name(&self, address: &str, name: &str) {
        if crate::phone::is_phone_text(address) {
            return; // not here to stay
        }
        let saved = {
            let mut model = self.model();
            model
                .remember_name(address, name)
                .then(|| model.remembered.clone())
        };
        if let Some(names) = saved {
            self.save_device_names(&names);
        }
    }

    /// Forgets the name a device gave itself: nothing is kept of it any more.
    pub fn forget_device_name(&self, address: &str) {
        let saved = {
            let mut model = self.model();
            let known = model.remembered.remove(address).is_some();
            known.then(|| model.remembered.clone())
        };
        if let Some(names) = saved {
            self.save_device_names(&names);
        }
    }

    fn save_device_names(&self, names: &BTreeMap<String, String>) {
        let Some(path) = names_path(self.config_path.as_deref()) else {
            return;
        };
        if let Err(e) = save_names(&path, names) {
            warn!("can't save {}: {e}", path.display());
        }
    }

    /// The live model, locked. A panic elsewhere can't leave it
    /// inconsistent enough to matter, so a poisoned lock is used anyway.
    pub fn model(&self) -> MutexGuard<'_, Model> {
        self.model.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The live model if nobody holds it now: for what can wait rather than
    /// stand in the way of input ([`model::Later`]).
    pub fn model_if_free(&self) -> Option<MutexGuard<'_, Model>> {
        match self.model.try_lock() {
            Ok(model) => Some(model),
            Err(std::sync::TryLockError::Poisoned(held)) => Some(held.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    /// Changes a device's settings (`patch`, as the window's
    /// `PATCH /api/v1/devices/<address>` takes it), saves them and applies
    /// them at once. `who` names the asker in the log ("window", "mqtt").
    /// The answer: `{"device", "applies"}`.
    ///
    /// # Errors
    /// [`Refused`]: 400 for a setting refused, 500 if the settings can't be
    /// saved.
    pub fn patch_device(
        &self,
        address: &str,
        patch: &serde_json::Value,
        who: &str,
    ) -> Result<serde_json::Value, Refused> {
        if let Some(computer) = patch["computer"].as_str() {
            self.check_plays(computer)?;
        }
        if patch["microphone"] == true {
            self.check_microphone(address, patch)?;
        }
        let mates = self.mates_to_patch(address, patch);
        let edited = self.edit_settings(|c| {
            let edited = c.patch_device(address, patch)?;
            for (mate, patch) in &mates {
                c.patch_device(mate, patch)?;
            }
            Ok(edited)
        })?;
        let (_, applies) = edited.value;
        let keys: Vec<&str> = patch
            .as_object()
            .map(|o| o.keys().map(String::as_str).collect())
            .unwrap_or_default();
        log::info!("{who}: settings of {address} changed ({})", keys.join(", "));
        if patch.get("computer").is_some() {
            self.computers().share_now(); // before it goes there
        }
        // Connected devices whose presentation changed are rebuilt now.
        self.presentation_changed();
        let device =
            self.model()
                .device_json_by_address(address, &edited.after, std::time::Instant::now());
        if patch.get("handoff").is_some() {
            // Its own choice for moving mid-session goes to the nodes.
            self.handoff_choices_changed();
        }
        Ok(serde_json::json!({ "device": device, "applies": applies }))
    }

    /// The other half of the Joy-Con pair `address` is in, with what
    /// `patch` changes there.
    fn mates_to_patch(
        &self,
        address: &str,
        patch: &serde_json::Value,
    ) -> Vec<(String, serde_json::Value)> {
        let mut mates = Vec::new();
        let for_mate = mates_patch(patch);
        if for_mate.as_object().is_some_and(|o| !o.is_empty()) {
            let both = self.whole_pair(address).into_iter();
            mates.extend(both.filter(|a| a != address).map(|a| (a, for_mate.clone())));
        }
        // Together again: the one it's set to be with too.
        if mates.is_empty() && patch["joycon"] == "pair" {
            let partner = self.config().device(address).joycon_partner;
            if !partner.is_empty() {
                mates.push((partner, serde_json::json!({"joycon": "pair"})));
            }
        }
        mates
    }

    /// Removes a node that is gone for good (a software node whose adapter
    /// went back to Windows, or one the owner removed, its session ended):
    /// off the Nodes page and out of the settings here, its link keys
    /// deleted, and out of the cluster's list of nodes with a marker every
    /// other server follows (docs/clustering.md, "Removing a node").
    pub fn forget_node(&self, serial: &str) {
        self.drop_node_here(serial);
        self.bonds_without(serial);
        self.computers.forget_node(serial);
        self.wifi_node_forgotten(serial);
        log::info!("node {serial}: removed");
    }

    /// The nodes plugged into game consoles, and who plays there.
    #[must_use]
    pub fn consoles(&self) -> &crate::console::Consoles {
        &self.consoles
    }

    /// Boards in boot mode and the flash, locked.
    pub fn boards(&self) -> MutexGuard<'_, Boards> {
        self.boards.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The settings, locked.
    pub fn config(&self) -> MutexGuard<'_, Config> {
        self.config.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How to present a device that just connected: the command line's
    /// choices, the pass-through list from the settings, and pass-through
    /// for this device's VID:PID when its own settings ask for it.
    #[must_use]
    pub fn choices_for(&self, cli: &Choices, dev: &DevConnected) -> Choices {
        self.choices_as(cli, dev, &dev.address)
    }

    /// [`Self::choices_for`] a device that plays where `owner`'s setting says:
    /// a Joy-Con (L) goes by its right half's.
    #[must_use]
    pub fn choices_as(&self, cli: &Choices, dev: &DevConnected, owner: &[u8; 6]) -> Choices {
        let console = self.console_for(&address_text(owner));
        let config = self.config();
        let tv = tv_for(&config, &address_text(owner));
        let mut choices = choices_with(&config, cli, dev, console, tv);
        choices.tuning = self.tuning_cell(&address_text(&dev.address), &config);
        choices
    }

    /// The console the device at `address` plays on: the one it's set to,
    /// unless that has been away for the grace period and it then plays here
    /// (`computers.when_away`), as for a server that is. Another server's
    /// console is that server's to judge.
    fn console_for(&self, address: &str) -> Option<String> {
        let (serial, falls_back, passed_on) = {
            let config = self.config();
            let set = config.device(address).computer;
            let serial = self.console_way(&config, crate::console::node_of(&set)?);
            let waits = config.settings.computers.when_away == "wait";
            (serial.clone(), !waits, config.passes_on(&serial, address))
        };
        // One passed on as it is calls its receiver: it stays while its node
        // is there.
        let falls_back = falls_back && !(passed_on && self.outputs().contains_key(&serial));
        let elsewhere = self.computers().holder_of_console(&serial).is_some();
        let gone = !elsewhere
            && falls_back
            && self
                .consoles
                .is_away(&serial, self.grace_period(), Instant::now())
            && self.computers().plays_devices(crate::computers::THIS);
        (!gone).then_some(serial)
    }

    /// Has devices presented again whose console went away for good, or came
    /// back.
    pub fn consoles_tick(&self, now: Instant) {
        self.console_ways_tick(now);
        if self.consoles.away_changed(self.grace_period(), now) {
            self.presentation_changed();
        }
    }

    /// A node's thread is running: frames for it go to `outputs`.
    pub fn node_attached(&self, serial: &str, outputs: Sender<Message>) {
        self.pads.attached(serial, outputs.clone());
        self.outputs().insert(serial.to_owned(), outputs);
        self.tv_tools.node_attached(serial);
    }

    /// A node's thread stopped.
    pub fn node_detached(&self, serial: &str) {
        self.outputs().remove(serial);
        self.pads.detached(serial);
        self.requests().remove(serial);
        let _ = self.take_reconnects(serial); // its devices are unplugged anyway
        self.radio_gone(serial);
    }

    fn requests(&self) -> MutexGuard<'_, HashMap<String, UpdateRequest>> {
        self.update_requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The firmware file the service would install: the
    /// `advanced.firmware_file` setting, else [`default_firmware_path`].
    #[must_use]
    pub fn firmware_path(&self) -> Option<PathBuf> {
        let configured = self.config().settings.advanced.firmware_file.clone();
        configured_firmware_path(&configured)
    }

    /// The firmware the service would install, read again whenever the
    /// file changes.
    ///
    /// # Errors
    /// Why there's none, as the window shows it.
    pub fn firmware(&self) -> Result<Arc<FirmwareImage>, String> {
        self.firmware_at(self.firmware_path())
    }

    /// [`Shared::firmware`] from `path`, for callers that have it.
    fn firmware_at(&self, path: Option<PathBuf>) -> Result<Arc<FirmwareImage>, String> {
        let Some(path) = path else {
            return Err("no home folder to find the firmware in".into());
        };
        let stamp = fs::metadata(&path)
            .ok()
            .map(|m| (m.len(), m.modified().unwrap_or(SystemTime::UNIX_EPOCH)));
        let mut cache = self.firmware.lock().unwrap_or_else(PoisonError::into_inner);
        let seen = Some((path.clone(), stamp));
        if cache.seen != seen {
            cache.seen = seen;
            (cache.image, cache.problem) = read_firmware(&path, stamp.is_some());
        }
        cache.image.clone().ok_or_else(|| cache.problem.clone())
    }

    /// Starts a firmware update of a node: notes it in the model and leaves
    /// it for the node's thread to send. Returns the version.
    ///
    /// # Errors
    /// [`NodeUpdateError`] says why it wasn't started.
    ///
    /// `older`: the owner confirmed going back, if the firmware on this PC
    /// is older than the node's (ignored otherwise).
    pub fn start_update(&self, serial: &str, older: bool) -> Result<[u8; 3], NodeUpdateError> {
        // Its board's firmware (docs/boards.md); the Pico W takes none.
        let (sdk, updates) = self.model().board_of(serial);
        let board = firmware::board(&sdk).ok_or(NodeUpdateError::UnknownBoard(sdk))?;
        if !updates || !board.updates {
            return Err(NodeUpdateError::BoardNoUpdates(firmware::NO_UPDATES_WHY));
        }
        let image = self
            .firmware_for(board)
            .map_err(NodeUpdateError::NoFirmware)?;
        let mut model = self.model();
        let firmware = match model.node_link(serial) {
            Some((Link::Computer, _)) | None => return Err(NodeUpdateError::NotConnected),
            Some((_, firmware)) => firmware,
        };
        let firmware = firmware.ok_or(NodeUpdateError::FirmwareUnknown)?;
        if firmware < OTA_FIRMWARE {
            return Err(NodeUpdateError::OldFirmware(firmware));
        }
        // Going back: only when confirmed, only for nodes that can, and
        // never below the first firmware that checks signatures.
        let going_back = image.version < firmware;
        if going_back {
            if !older {
                return Err(NodeUpdateError::Older {
                    image: image.version,
                    node: firmware,
                });
            }
            if firmware < GO_BACK_FIRMWARE {
                return Err(NodeUpdateError::CantGoBack(firmware));
            }
            if image.version < GO_BACK_FLOOR {
                return Err(NodeUpdateError::BelowFloor(image.version));
            }
        }
        if model.update_running(serial, Instant::now()) {
            return Err(NodeUpdateError::Running);
        }
        if !self.outputs().contains_key(serial) {
            return Err(NodeUpdateError::NotConnected); // it has just stopped
        }
        // Signed at send time, for nodes that check (docs/ota.md §9);
        // older ones take only the unsigned form.
        let signature = if firmware >= SIGNED_FIRMWARE {
            let key = self
                .signing_dir()
                .ok_or(SigningError::NoFolder)
                .and_then(|dir| {
                    // Without key slots a node checks the key built into it.
                    if firmware >= SLOTS_FIRMWARE {
                        signing::load(&dir)
                    } else {
                        signing::load_release(&dir)
                    }
                })
                .map_err(|e| NodeUpdateError::NoSigningKey(e.to_string()))?;
            Some(key.sign(image.version, image.size(), &image.sha256))
        } else {
            None
        };
        model.update_started(serial, image.version, image.size());
        let version = image.version;
        if signature.is_some() {
            info!(
                "node {serial}: firmware {} signed by this PC",
                image.version_text()
            );
        }
        self.requests().insert(
            serial.to_owned(),
            UpdateRequest {
                image,
                signature,
                older: going_back,
                // The service's own slot is filled in where it sends.
                slot: None,
            },
        );
        Ok(version)
    }

    /// The update asked for a node, if any, for its thread to start.
    #[must_use]
    pub fn take_update_request(&self, serial: &str) -> Option<UpdateRequest> {
        self.requests().remove(serial)
    }

    /// The firmware signing key's folder.
    #[must_use]
    pub fn signing_dir(&self) -> Option<PathBuf> {
        self.signing_dir
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The fingerprint of this PC's signing key, if it has one. The key is
    /// read only when its file changed: the state asks every second.
    #[must_use]
    pub fn signing_fingerprint(&self) -> Option<String> {
        let dir = self.signing_dir()?;
        let stamp = signing::stamp(&dir);
        let mut seen = self
            .signing_seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some((_, _, fingerprint)) = seen.as_ref().filter(|s| s.0 == dir && s.1 == stamp) {
            return fingerprint.clone();
        }
        let fingerprint = signing::public_key(&dir).map(|key| signing::fingerprint(&key));
        *seen = Some((dir, stamp, fingerprint.clone()));
        fingerprint
    }

    /// Uses another folder for the signing key (tests).
    pub fn set_signing_dir(&self, dir: Option<PathBuf>) {
        *self
            .signing_dir
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = dir;
    }

    /// Adds `firmware_signing` to the state: whether this PC has a
    /// signing key (`key`), its `fingerprint`, the `first_signed` firmware
    /// and the `command` that makes the key.
    pub fn decorate_signing(state: &mut serde_json::Value, files: &live::Files) {
        state["firmware_signing"] = serde_json::json!({
            "key": files.signing.is_some(),
            "fingerprint": files.signing,
            "first_signed": firmware::version_text(SIGNED_FIRMWARE),
            "command": signing::MAKE_COMMAND,
        });
    }

    fn outputs(&self) -> MutexGuard<'_, HashMap<String, Sender<Message>>> {
        self.node_outputs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends a `WIFI_SETUP` to a node, if it's on USB with firmware that
    /// takes it. The message (and the password in it) is dropped, zeroed,
    /// once sent or refused.
    ///
    /// # Errors
    /// [`NodeWifiError`] says why it wasn't sent.
    pub fn send_wifi_setup(&self, serial: &str, message: Message) -> Result<(), NodeWifiError> {
        let firmware = self.usb_firmware(serial)?;
        if firmware < WIFI_SETUP_FIRMWARE {
            return Err(NodeWifiError::OldFirmware(firmware));
        }
        self.send_to(serial, message)
    }

    /// Sends a `WIFI_SCAN` to a node, if its firmware takes it over the
    /// link it's on, and notes in the model that a scan is running.
    ///
    /// # Errors
    /// [`NodeWifiError`] says why it wasn't sent.
    pub fn send_wifi_scan(&self, serial: &str) -> Result<(), NodeWifiError> {
        let (link, firmware) = self.link_and_firmware(serial)?;
        if firmware < WIFI_SCAN_FIRMWARE {
            return Err(NodeWifiError::OldScanFirmware);
        }
        if link == Link::Wifi && firmware < WIFI_SCAN_OVER_WIFI {
            return Err(NodeWifiError::OldWifiScanFirmware);
        }
        // Noted first, so a quick result can't arrive before it.
        self.model()
            .node_scan_started(serial, Instant::now(), SystemTime::now());
        self.send_to(serial, Message::WifiScan)
            .map_err(|_| NodeWifiError::NotConnected)
    }

    /// The firmware of a node that's on USB.
    fn usb_firmware(&self, serial: &str) -> Result<[u8; 3], NodeWifiError> {
        match self.link_and_firmware(serial) {
            Ok((Link::Usb, firmware)) => Ok(firmware),
            Ok(_) | Err(NodeWifiError::NotConnected) => Err(NodeWifiError::NotOnUsb),
            Err(e) => Err(e),
        }
    }

    /// How a connected node with a Wi-Fi of its own is linked, and its firmware.
    fn link_and_firmware(&self, serial: &str) -> Result<(Link, [u8; 3]), NodeWifiError> {
        let (board, _) = self.model().board_of(serial);
        if board == crate::firmware::SOFTWARE_BOARD {
            return Err(NodeWifiError::Software);
        }
        let (link, firmware) = self
            .model()
            .node_link(serial)
            .ok_or(NodeWifiError::NotConnected)?;
        Ok((link, firmware.ok_or(NodeWifiError::FirmwareUnknown)?))
    }

    fn send_to(&self, serial: &str, message: Message) -> Result<(), NodeWifiError> {
        let outputs = self.outputs().get(serial).cloned();
        match outputs.map(|o| o.send(message)) {
            Some(Ok(())) => Ok(()),
            _ => Err(NodeWifiError::NotOnUsb), // it has just stopped
        }
    }

    /// Sends `BLUETOOTH_SET` to a node if it's connected with firmware that
    /// takes it (0.9.2), by USB or Wi-Fi. Returns whether it was sent; if
    /// not, the wish in the settings is applied when the node next says
    /// its `BLUETOOTH_STATE`.
    pub fn send_bluetooth(&self, serial: &str, enabled: bool) -> bool {
        let mut model = self.model();
        if !model.bluetooth_reachable(serial) {
            return false;
        }
        let Some(outputs) = self.outputs().get(serial).cloned() else {
            return false;
        };
        model.bluetooth_asked(serial, enabled);
        outputs.send(Message::BluetoothSet { enabled }).is_ok()
    }

    /// Keeps the owner's wish for a node's Bluetooth, and sends it at once if
    /// the node is connected; otherwise it's applied when it connects.
    /// Whether it was sent.
    ///
    /// # Errors
    /// [`Refused`]: 409 for a node that can't turn it off, 500 if the settings
    /// can't be saved.
    pub fn set_node_bluetooth(&self, serial: &str, enabled: bool) -> Result<bool, Refused> {
        if !enabled && self.model().bluetooth_supported(serial) == Some(false) {
            return Err(Refused {
                status: 409,
                text: "Needs node firmware 0.9.2 — update it under Nodes".into(),
            });
        }
        self.edit_settings(|c| {
            c.set_node_bluetooth(serial, enabled);
            Ok(())
        })?;
        let sent = self.send_bluetooth(serial, enabled);
        self.node_bluetooths_changed(); // the others', if one was soloing
        Ok(sent)
    }

    /// `POST /api/v1/nodes/<serial>/solo`: `on`, whether the node solos (its
    /// Bluetooth on, every other node's off). One does at a time; nothing
    /// changes in the nodes' own settings, so ending it brings those back.
    ///
    /// # Errors
    /// [`Refused`]: 400, 404 for a node nobody knows, 409 for one that can't
    /// turn its Bluetooth on, 500 if the settings can't be saved.
    pub fn solo_node(
        &self,
        serial: &str,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value, Refused> {
        let refused = |status, text: &str| Refused {
            status,
            text: text.into(),
        };
        let Some(on) = body["on"].as_bool() else {
            return Err(refused(400, "send {\"on\": true} or {\"on\": false}"));
        };
        let known = self.model().nodes.iter().any(|n| n.serial == serial)
            || self.node_elsewhere(serial).is_some()
            || self.computers().known_nodes().iter().any(|n| n == serial);
        if on && !known {
            return Err(refused(404, "No such node"));
        }
        self.edit_settings(|c| {
            if on {
                serial.clone_into(&mut c.solo);
            } else if c.solo == serial {
                c.solo.clear();
            }
            Ok(())
        })?;
        log::info!(
            "node {serial}: {} soloing",
            if on { "now" } else { "no longer" }
        );
        self.node_bluetooths_changed();
        self.state_changed();
        Ok(serde_json::json!({ "solo": on }))
    }

    /// The settings changed: the nodes connected here are asked to turn
    /// Bluetooth on or off where they differ.
    pub(crate) fn node_bluetooths_changed(&self) {
        let config = self.config().clone();
        let ask = self.model().bluetooth_to_ask(&config);
        for (serial, enabled) in ask {
            self.send_bluetooth(&serial, enabled);
        }
    }

    /// A node sent its `BLUETOOTH_STATE`: notes it, and returns the
    /// `BLUETOOTH_SET` to send when it disagrees with the owner's wish (once
    /// per disagreement).
    #[must_use]
    pub fn bluetooth_state(&self, serial: &str, enabled: bool) -> Option<Message> {
        let wanted = self.config().node_bluetooth(serial);
        let send = self.model().node_bluetooth_state(serial, enabled, wanted);
        self.room_nodes_changed();
        send.then_some(Message::BluetoothSet { enabled: wanted })
    }

    /// The settings changed: the player slots follow the new rules (slot
    /// count, the rules, pinned devices), and so do the controller tuning,
    /// log detail and log files ([`Self::live_settings_changed`]). Takes the
    /// settings already locked, as the caller has them.
    pub fn player_rules_changed(&self, config: &Config) {
        let rules = config.player_rules(&self.computers().own_id());
        self.model().set_player_rules(rules);
        // Their colours may have too.
        self.players_epoch.fetch_add(1, Ordering::Relaxed);
        self.live_settings_changed(config);
    }

    /// How many times the player slots have changed: node threads compare
    /// it to show new numbers on the devices' lights.
    #[must_use]
    pub fn players_epoch(&self) -> u64 {
        self.players_epoch.load(Ordering::Relaxed)
    }

    /// The player slot of the device at `address`, if it has one.
    #[must_use]
    pub fn player_slot(&self, address: &str) -> Option<u8> {
        self.model().player_slot(address)
    }

    /// The player slot of the connected device exported on `busid`, if it
    /// has one: the order virtual devices are attached in.
    #[must_use]
    pub fn player_slot_of_busid(&self, busid: &str) -> Option<u8> {
        self.model().player_slot_of_busid(busid)
    }

    /// Whether the settings ask for every report to be read at connect.
    #[must_use]
    pub fn read_reports(&self) -> bool {
        self.config().settings.advanced.read_reports
    }
}

/// The firmware file the `advanced.firmware_file` setting gives, else
/// [`default_firmware_path`].
fn configured_firmware_path(setting: &str) -> Option<PathBuf> {
    let configured = setting.trim();
    if configured.is_empty() {
        default_firmware_path()
    } else {
        Some(PathBuf::from(configured))
    }
}

/// The firmware to offer: the development build's,
/// `%USERPROFILE%\.cache\blueteeth\firmware\pimoroni\blueteeth_m4.uf2` on
/// Windows, `~/.cache/blueteeth/firmware/pimoroni/blueteeth_m4.uf2` elsewhere
/// (docs/ota.md §5), when there is one; otherwise the copy the installer
/// put beside the service (docs/packaging.md): `firmware\pimoroni\` next to
/// `blueteeth-service.exe` on Windows, `../share/blueteeth/firmware/pimoroni/`
/// from the program's folder elsewhere (`/usr/share/blueteeth/…`).
#[must_use]
pub fn default_firmware_path() -> Option<PathBuf> {
    let home = if cfg!(windows) {
        std::env::var_os("USERPROFILE")
    } else {
        std::env::var_os("HOME")
    };
    let development = home.filter(|h| !h.is_empty()).map(|home| {
        PathBuf::from(home)
            .join(".cache")
            .join("blueteeth")
            .join("firmware")
            .join("pimoroni")
            .join("blueteeth_m4.uf2")
    });
    if development.as_ref().is_some_and(|path| path.is_file()) {
        return development;
    }
    let installed = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(installed_firmware_path));
    installed.filter(|path| path.is_file()).or(development)
}

/// The installed firmware for the service in `program_dir` (see
/// [`default_firmware_path`]).
#[must_use]
pub fn installed_firmware_path(program_dir: &Path) -> PathBuf {
    let base = if cfg!(windows) {
        program_dir.join("firmware")
    } else {
        program_dir
            .join("..")
            .join("share")
            .join("blueteeth")
            .join("firmware")
    };
    base.join("pimoroni").join("blueteeth_m4.uf2")
}

/// Where the remembered device names live: beside the settings file.
/// They are kept apart from it so that remembering a name never adds a
/// settings entry (which would freeze the global defaults for that device).
fn names_path(config_path: Option<&Path>) -> Option<PathBuf> {
    config_path.map(|p| p.with_file_name("device-names.toml"))
}

/// Reads the names file; missing or unreadable gives none.
fn load_names(path: &Path) -> BTreeMap<String, String> {
    match crate::private_files::read_to_string(path) {
        Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
            warn!("ignoring {}: {e}", path.display());
            BTreeMap::new()
        }),
        Err(_) => BTreeMap::new(),
    }
}

/// Writes the names file through a new temporary file.
fn save_names(path: &Path, names: &BTreeMap<String, String>) -> Result<(), String> {
    let text = toml::to_string(names).map_err(|e| e.to_string())?;
    crate::private_files::write_private(path, text.as_bytes()).map_err(|e| e.to_string())
}

/// Reads the firmware file, logging what was found.
fn read_firmware(path: &Path, exists: bool) -> (Option<Arc<FirmwareImage>>, String) {
    if !exists {
        info!("firmware: no file at {}", path.display());
        return (None, format!("no file at {}", path.display()));
    }
    match firmware::load(path) {
        Ok(image) => {
            info!(
                "firmware: {} {} ({} bytes) at {}",
                image.name,
                image.version_text(),
                image.data.len(),
                path.display()
            );
            (Some(Arc::new(image)), String::new())
        }
        Err(e) => {
            warn!("firmware: {} can't be installed: {e}", path.display());
            (None, e.to_string())
        }
    }
}

/// See [`Shared::choices_for`].
#[must_use]
pub fn choices_for(config: &Config, cli: &Choices, dev: &DevConnected) -> Choices {
    let set = config.device(&address_text(&dev.address)).computer;
    let console = crate::console::node_of(&set).map(str::to_owned);
    let tv = tv_for(config, &address_text(&dev.address));
    choices_with(config, cli, dev, console, tv)
}

/// The TV box the device at `address` is set to play on, if there is one.
fn tv_for(config: &Config, address: &str) -> Option<String> {
    let set = config.device(address).computer;
    let id = crate::tvs::tv_of(&set)?;
    config.tvs.contains_key(id).then(|| id.to_owned())
}

/// [`choices_for`] a device that plays on `console` or TV box `tv`, if either.
fn choices_with(
    config: &Config,
    cli: &Choices,
    dev: &DevConnected,
    console: Option<String>,
    tv: Option<String>,
) -> Choices {
    let mut choices = cli.clone();
    for ids in config.passthrough_ids() {
        if !choices.passthrough.contains(&ids) {
            choices.passthrough.push(ids);
        }
    }
    let ids = (dev.vendor_id, dev.product_id);
    let settings = config.device(&address_text(&dev.address));
    choices.joycon_single = settings.joycon == "single";
    choices.joycon_partner = crate::hex::address(&settings.joycon_partner);
    // Only PlayStation and Switch controllers act on it; profile::build
    // ignores it for everything else (keyboards and mice stay native).
    choices.xbox360 = settings.presentation == "xbox360";
    if settings.presentation == "passthrough" && !choices.passthrough.contains(&ids) {
        choices.passthrough.push(ids);
    }
    let passes = |node: &String| config.passes_on(node, &address_text(&dev.address));
    choices.as_is = !crate::sound::matches(dev) && console.as_ref().is_some_and(passes);
    if choices.as_is
        || crate::profile::xbox360_option(dev) != crate::profile::Xbox360Option::NotApplicable
    {
        choices.console = console;
    }
    choices.microphone = settings.microphone && crate::attach_driver::carries_microphone();
    // Headphones play the sound of a computer.
    if !crate::sound::matches(dev) {
        choices.tv = tv;
    }
    if !choices.on_computer() {
        // Only its controls count there: read, and all the same way.
        choices.passthrough.clear();
        choices.xbox360 = true;
    }
    choices
}

/// The name shown for a node: the owner's, else `Node` and the serial's
/// last four characters.
#[must_use]
pub fn node_name(config: &Config, serial: &str) -> String {
    config.node_name(serial).unwrap_or_else(|| {
        let start = serial
            .char_indices()
            .rev()
            .nth(3)
            .map_or(0, |(index, _)| index);
        format!("Node {}", &serial[start..])
    })
}

/// What of a device's settings `patch` counts for both halves of a Joy-Con
/// pair: all but its name and partner, and a player number is one half's
/// only, as no two devices have the same.
fn mates_patch(patch: &serde_json::Value) -> serde_json::Value {
    const BOTH: [&str; 16] = [
        "nintendo_layout",
        "battery_warning",
        "presentation",
        "deadzone",
        "rumble",
        "idle_minutes",
        "computer",
        "handoff",
        "room",
        "buttons",
        "buttons_on",
        "tv_keys",
        "icon",
        "color",
        "gradient",
        "joycon",
    ];
    let mut mates = serde_json::Map::new();
    for (key, value) in patch.as_object().into_iter().flatten() {
        if BOTH.contains(&key.as_str()) {
            mates.insert(key.clone(), value.clone());
        } else if key == "player" {
            mates.insert(key.clone(), "auto".into());
        } else if key == "player_on" {
            let on = value.as_object().into_iter().flatten();
            let on = on.map(|(computer, player)| {
                let auto = if player == "" { "" } else { "auto" };
                (computer.clone(), serde_json::json!(auto))
            });
            mates.insert(key.clone(), on.collect());
        }
    }
    mates.into()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {

    #[test]
    fn the_installed_firmware_is_beside_the_program() {
        let path = super::installed_firmware_path(Path::new("program"));
        let parts: Vec<String> = path
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        let expected: &[&str] = if cfg!(windows) {
            &["program", "firmware", "pimoroni", "blueteeth_m4.uf2"]
        } else {
            &[
                "program",
                "..",
                "share",
                "blueteeth",
                "firmware",
                "pimoroni",
                "blueteeth_m4.uf2",
            ]
        };
        assert_eq!(parts, expected);
    }

    #[test]
    fn a_name_is_stored_on_first_connect_and_only_rewritten_when_it_changes() {
        let dir = std::env::temp_dir().join(format!("blueteeth-names-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let config_path = dir.join("config.toml");
        let names = dir.join("device-names.toml");
        let shared = Shared::new(
            Config::default(),
            Some(config_path.clone()),
            Arc::new(LogRing::default()),
        );
        shared.remember_device_name("AA:BB:CC:DD:EE:01", "Xbox Wireless Controller");
        assert!(fs::read_to_string(&names)
            .unwrap()
            .contains("Xbox Wireless Controller"));
        assert!(!config_path.exists(), "settings are not touched");
        // Unchanged: not rewritten (the file is gone, so a write would show).
        fs::remove_file(&names).unwrap();
        shared.remember_device_name("AA:BB:CC:DD:EE:01", "Xbox Wireless Controller");
        assert!(!names.exists());
        // Changed: rewritten, and a restart reads it back.
        shared.remember_device_name("AA:BB:CC:DD:EE:01", "DualSense");
        let again = Shared::new(
            Config::default(),
            Some(config_path),
            Arc::new(LogRing::default()),
        );
        assert_eq!(
            again
                .model()
                .remembered
                .get("AA:BB:CC:DD:EE:01")
                .map(String::as_str),
            Some("DualSense")
        );
        let _ = fs::remove_dir_all(&dir);
    }
    use super::*;
    use crate::tunnel::message::{IdSource, Transport};
    use serde_json::json;

    #[test]
    fn updates_are_signed_for_nodes_that_check() {
        use crate::firmware::test_images::{image, uf2};
        use crate::web::model::Link;
        let dir =
            std::env::temp_dir().join(format!("blueteeth-sign-update-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("blueteeth_m4.uf2");
        fs::write(&file, uf2(&image("blueteeth_m4", Some("0.11.14"), 3000))).unwrap();
        let shared = Shared::new(Config::default(), None, Arc::new(LogRing::default()));
        let path = file.to_string_lossy().into_owned();
        shared
            .config()
            .patch_settings(&json!({"advanced": {"firmware_file": path}}))
            .unwrap();
        let keys = dir.join("signing");
        shared.set_signing_dir(Some(keys.clone()));
        let (outputs, _sent) = std::sync::mpsc::channel();
        shared.node_attached("N1", outputs);
        shared.model().node_found("N1", Link::Usb);

        // An old node: the unsigned form, key or not.
        shared.model().node_hello("N1", [0, 11, 12], 1, 5);
        assert_eq!(shared.start_update("N1", false), Ok([0, 11, 14]));
        let request = shared.take_update_request("N1").unwrap();
        assert_eq!(request.signature, None);
        shared.model().update_failed("N1", "test");

        // A node that checks: no key, no update, and the window says how.
        shared.model().node_hello("N1", [0, 11, 13], 1, 5);
        let mut state = json!({});
        Shared::decorate_signing(&mut state, &shared.files());
        assert_eq!(state["firmware_signing"]["key"], false);
        assert_eq!(state["firmware_signing"]["first_signed"], "0.11.13");
        let e = shared.start_update("N1", false).unwrap_err();
        assert!(matches!(e, NodeUpdateError::NoSigningKey(_)));
        assert!(e
            .to_string()
            .starts_with("Make a signing key first: run `blueteeth-service --make-signing-key`"));

        // With a key: signed, and the signature checks out.
        let created = signing::create(&keys).unwrap();
        Shared::decorate_signing(&mut state, &shared.files());
        assert_eq!(state["firmware_signing"]["key"], true);
        assert_eq!(
            state["firmware_signing"]["fingerprint"],
            signing::fingerprint(&created.public)
        );
        assert_eq!(shared.start_update("N1", false), Ok([0, 11, 14]));
        let request = shared.take_update_request("N1").unwrap();
        let signature = request.signature.unwrap();
        assert!(signing::verify(
            &created.public,
            request.version,
            request.size(),
            &request.sha256,
            &signature
        ));
        assert!(!request.older);
        shared.model().update_failed("N1", "test");

        // A newer node: going back only when confirmed, and only from
        // firmware that can.
        shared.model().node_hello("N1", [0, 11, 25], 1, 5);
        let e = shared.start_update("N1", false).unwrap_err();
        assert!(matches!(e, NodeUpdateError::Older { .. }));
        assert!(e.to_string().contains("confirm going back"));
        assert_eq!(shared.start_update("N1", true), Ok([0, 11, 14]));
        assert!(shared.take_update_request("N1").unwrap().older);
        shared.model().update_failed("N1", "test");
        shared.model().node_hello("N1", [0, 11, 24], 1, 5);
        assert!(matches!(
            shared.start_update("N1", true),
            Err(NodeUpdateError::CantGoBack([0, 11, 24]))
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn node_names_default_to_the_serial_end() {
        let config = Config::default();
        assert_eq!(node_name(&config, "2307530000006681"), "Node 6681");
        assert_eq!(node_name(&config, "AB"), "Node AB");
    }

    #[test]
    fn a_software_node_is_named_after_its_pc_unless_the_owner_named_it() {
        let shared = Shared::new(Config::default(), None, Arc::new(LogRing::default()));
        let host = crate::computers::host_name();
        let board = |sdk: &str| model::NodeBoard {
            sdk: sdk.into(),
            updates: false,
            sound: false,
            microphone: false,
            tv: false,
            pad: false,
        };
        for (serial, sdk) in [("S1", "pc"), ("S2", "pc"), ("S3", "pc"), ("P1", "pico_w")] {
            shared.model().node_board(serial, board(sdk));
        }
        shared.config().set_node_name("S3", Some("Den"));
        for serial in ["S1", "S2", "S3", "P1", "unheard"] {
            shared.name_software_node(serial);
        }
        assert_eq!(shared.config().node_name("S1"), Some(host.clone()));
        assert_eq!(shared.config().node_name("S2"), Some(format!("{host} 2")));
        assert_eq!(shared.config().node_name("S3").as_deref(), Some("Den"));
        assert_eq!(shared.config().node_name("P1"), None, "not a software node");
        assert_eq!(shared.config().node_name("unheard"), None);

        // The owner clears a name: back to the PC's.
        shared.config().set_node_name("S3", None);
        shared.name_software_node("S3");
        assert_eq!(shared.config().node_name("S3"), Some(format!("{host} 3")));
    }

    #[test]
    fn what_is_done_to_a_joycon_pair_is_done_to_both_halves() {
        const LEFT: &str = "28:CD:C1:00:00:A2";
        const RIGHT: &str = "28:CD:C1:00:00:A3";
        let shared = Shared::new(Config::default(), None, Arc::new(LogRing::default()));
        shared.model().node_found("N1", model::Link::Usb);
        for (dev, last) in [(0, 0xA2), (1, 0xA3)] {
            let joycon = DevConnected {
                dev,
                transport: Transport::Classic,
                address_type: 0,
                address: [0x28, 0xCD, 0xC1, 0, 0, last],
                id_source: IdSource::UsbIf,
                vendor_id: 0x057E,
                product_id: 0x2006 + u16::from(dev),
                version: 0,
                name: "Joy-Con".into(),
                descriptor: Vec::new(),
            };
            let presented = model::Presented {
                dev: &joycon,
                family: "Switch",
                busid: "1-1",
            };
            shared.model().device_connected("N1", &presented);
        }
        let set = |address: &str| shared.config().device(address);
        let patch = |address: &str, patch: serde_json::Value| {
            shared.patch_device(address, &patch, "test").unwrap();
        };
        patch(LEFT, json!({"player": "2"}));
        let all = json!({"presentation": "xbox360", "color": "#112233", "player": "3",
            "name": "Mine", "joycon": "single"});
        patch(RIGHT, all);
        for half in [LEFT, RIGHT] {
            assert_eq!(set(half).presentation, "xbox360");
            assert_eq!(set(half).color, "#112233");
            assert_eq!(set(half).joycon, "single");
        }
        // One number for the pair, and each half's own name.
        assert_eq!(
            (set(RIGHT).player, set(LEFT).player),
            ("3".into(), "auto".into())
        );
        assert_eq!(set(LEFT).name, None);

        shared.forget_whole([0x28, 0xCD, 0xC1, 0, 0, 0xA3], true);
        assert!(shared.config().devices.is_empty(), "both are forgotten");
    }

    #[test]
    fn choices_combine_cli_settings_and_device() {
        let dev = DevConnected {
            dev: 0,
            transport: Transport::Classic,
            address_type: 0,
            address: [1, 2, 3, 4, 5, 6],
            id_source: IdSource::Unknown,
            vendor_id: 0x054C,
            product_id: 0x0CE6,
            version: 0,
            name: "Pad".into(),
            descriptor: Vec::new(),
        };
        let cli = Choices {
            passthrough: vec![(1, 2)],
            ..Choices::default()
        };
        let mut config = Config::default();
        assert_eq!(choices_for(&config, &cli, &dev).passthrough, vec![(1, 2)]);
        config
            .patch_settings(&json!({"advanced": {"passthrough": ["0001:0002", "2dc8:6006"]}}))
            .unwrap();
        config
            .patch_device("01:02:03:04:05:06", &json!({"presentation": "passthrough"}))
            .unwrap();
        assert_eq!(
            choices_for(&config, &cli, &dev).passthrough,
            vec![(1, 2), (0x2DC8, 0x6006), (0x054C, 0x0CE6)]
        );
    }

    #[test]
    fn xbox360_is_chosen_per_device_or_by_the_default() {
        let dev = DevConnected {
            dev: 1,
            transport: Transport::Classic,
            address_type: 0,
            address: [1, 2, 3, 4, 5, 6],
            id_source: IdSource::UsbIf,
            vendor_id: 0x054C,
            product_id: 0x0CE6,
            version: 0,
            name: "Pad".into(),
            descriptor: Vec::new(),
        };
        let cli = Choices::default();
        let mut config = Config::default();
        assert!(!choices_for(&config, &cli, &dev).xbox360);
        config
            .patch_settings(&json!({"controllers": {"presentation": "xbox360"}}))
            .unwrap();
        assert!(choices_for(&config, &cli, &dev).xbox360);
        config
            .patch_device("01:02:03:04:05:06", &json!({"presentation": "native"}))
            .unwrap();
        assert!(!choices_for(&config, &cli, &dev).xbox360);
        config
            .patch_device("01:02:03:04:05:06", &json!({"presentation": "xbox360"}))
            .unwrap();
        let choices = choices_for(&config, &cli, &dev);
        assert!(choices.xbox360 && choices.passthrough.is_empty());
    }
}
