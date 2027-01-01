//! The owner's settings: what the window shows and changes, kept in
//! `config.toml` (plan §2, §5).
//!
//! Every field has a default, so an old or partial file still loads. A
//! change arrives as a JSON patch (a nested subset); it is merged, checked
//! and only then kept, so a bad value never reaches the file.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::automation::{Active, Automation, PlayedBefore};
use crate::console::presets::{self, ConsolePreset};
use crate::console_wake::ConsoleWake;
use crate::looks::{Gradient, NodeLook};
use crate::profile::actions::{self, Actions, Step};
use crate::profile::remap::{self, ButtonMap};
use crate::profile::tuning::Tuning;
use crate::subnets::Subnet;
use crate::touchpad::{self, Target, TouchTuning, Use};
use crate::traits::{Rule, Traits};

// =============================================================================
// Types: global settings
// =============================================================================

/// General settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct General {
    /// Start the tray with Windows.
    pub autostart: bool,
    /// When the window opens by itself: `always`, `first_run` or `never`.
    pub open_on_start: String,
    /// `app` (an app window) or `browser`.
    pub window: String,
    /// The tray icon shows the window that is open already, if there is
    /// one, instead of opening another (Windows only).
    pub reuse_window: bool,
    /// `dark`, `light` or `system`.
    pub theme: String,
    /// Which notifications the tray shows.
    pub notifications: Notifications,
    /// Look for new versions of Blueteeth once a day at
    /// `advanced.update_url` (`crate::updates`). Nothing is installed until
    /// somebody asks for it (`crate::upgrade`).
    pub check_updates: bool,
    /// Which versions are looked for while `advanced.update_url` is empty:
    /// `release` or `dev` (test builds with the newest changes).
    pub update_channel: String,
}

/// Which notifications the tray icon shows (owner, 2026-12-17): a master
/// switch and one per kind, all off by default. A settings file from before
/// (one word: `connections`, `battery`, `problems` or `off`) reads as all
/// off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Notifications {
    /// The master switch: none are shown while it's off.
    pub on: bool,
    /// A device connects or disconnects.
    pub connections: bool,
    /// A device's battery runs low (below `controllers.battery_warning`).
    pub battery: bool,
    /// The evening before a device is usually played, if its battery won't
    /// last.
    pub charge: bool,
    /// A node's firmware update fails.
    pub update_failed: bool,
    /// The service stops answering.
    pub service_stopped: bool,
    /// A phone or tablet signs in to the window.
    pub sign_ins: bool,
    /// A new version of Blueteeth is out.
    pub new_version: bool,
}

impl<'de> Deserialize<'de> for Notifications {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize, Default)]
        #[serde(default, deny_unknown_fields)]
        struct Kinds {
            on: bool,
            connections: bool,
            battery: bool,
            charge: bool,
            update_failed: bool,
            service_stopped: bool,
            sign_ins: bool,
            new_version: bool,
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Either {
            Kinds(Kinds),
            Before(#[allow(dead_code)] String),
        }
        Ok(match Either::deserialize(deserializer)? {
            Either::Before(_) => Self::default(),
            Either::Kinds(k) => Self {
                on: k.on,
                connections: k.connections,
                battery: k.battery,
                charge: k.charge,
                update_failed: k.update_failed,
                service_stopped: k.service_stopped,
                sign_ins: k.sign_ins,
                new_version: k.new_version,
            },
        })
    }
}

/// Defaults for every controller.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Controllers {
    /// `native`, `xbox360` or `passthrough`.
    pub presentation: String,
    /// Nintendo face buttons by `position` or by `label`.
    pub nintendo_layout: String,
    /// Not used: a console's preset has it (`crate::console::presets`). Kept
    /// so files and servers of before those can be read.
    #[serde(skip_serializing)]
    pub console_layout: String,
    /// Joy-Con as a `pair` or `single`.
    pub joycon: String,
    /// Stick dead zone, percent.
    pub deadzone: u8,
    /// Rumble strength, percent.
    pub rumble: u8,
    /// Battery warning level, percent (0: off).
    pub battery_warning: u8,
    /// Minutes without input before a controller is disconnected (0:
    /// never).
    pub idle_minutes: u16,
    /// Players' own colours, `#rrggbb`, by player number: their light bars',
    /// and the first four's grips on a console. The others have their
    /// controller's ([`DeviceSettings::color`]), else the usual one.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub player_colours: BTreeMap<String, String>,
    /// What a PlayStation controller's touchpad does.
    pub touchpad: Touchpad,
}

/// What the touchpad of a PlayStation controller does while it isn't
/// presented as itself (docs/touchpad.md).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "TouchpadRead")]
pub struct Touchpad {
    /// On a computer, and on a node that is a computer's controllers: one of
    /// [`TOUCHPAD_USES`] or `mouse`.
    pub computer: String,
    /// On any other console: one of [`TOUCHPAD_USES`].
    pub console: String,
    /// How sensitive it is, for the uses that go by how the finger moves.
    pub sensitivity: Sensitivity,
    /// Percent of the pad from each edge where a finger that slid there keeps
    /// the pointer or the right stick going: 0 (off) to 40 in steps of 5.
    pub glide: u8,
    /// The button each corner presses, for `corners`: `top_left`,
    /// `top_right`, `bottom_left` and `bottom_right`.
    pub corners: BTreeMap<String, String>,
    /// The button a swipe `up`, `down`, `left` or `right` presses, for
    /// `swipes`.
    pub swipes: BTreeMap<String, String>,
}

/// How sensitive a touchpad is, percent: 5 to 100 in steps of 5.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Sensitivity {
    /// How fast the pointer goes.
    pub mouse: u8,
    /// How fast the right stick is pushed all the way.
    pub stick: u8,
    /// How short a swipe with one finger may be.
    pub swipes: u8,
}

/// What of [`Touchpad`] one device has of its own, besides its uses; what
/// isn't set follows the settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TouchpadOwn {
    /// How sensitive it is.
    #[serde(skip_serializing_if = "SensitivityOwn::is_empty")]
    pub sensitivity: SensitivityOwn,
    /// Percent of the pad that is its edge.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glide: Option<u8>,
    /// The buttons of some corners.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub corners: BTreeMap<String, String>,
    /// The buttons of some swipes.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub swipes: BTreeMap<String, String>,
}

/// What of [`Sensitivity`] one device has of its own.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)] // as Sensitivity's
pub struct SensitivityOwn {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mouse: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stick: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub swipes: Option<u8>,
}

/// [`Touchpad`] as it's read: 0.9.8-dev.52 had a `speed` of 1 to 10 for the
/// mouse and the stick together.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct TouchpadRead {
    computer: String,
    console: String,
    speed: Option<u8>,
    sensitivity: Option<Sensitivity>,
    glide: u8,
    corners: BTreeMap<String, String>,
    swipes: BTreeMap<String, String>,
}

/// What a touchpad can do anywhere (`crate::touchpad::Use`).
const TOUCHPAD_USES: &[&str] = &["button", "stick", "corners", "swipes", "off"];
/// ...and on a computer.
const TOUCHPAD_USES_COMPUTER: &[&str] = &["button", "stick", "mouse", "corners", "swipes", "off"];

/// Player numbers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Players {
    /// How many player slots there are.
    pub slots: u8,
    /// When a controller leaves: `keep` its number or `close` the gap.
    pub on_leave: String,
    /// A pinned controller that is away: `hold` its number or `lend` it.
    pub pinned_away: String,
}

/// Pairing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Pairing {
    /// How long a scan runs.
    pub scan_seconds: u8,
    /// A short press of a node's BOOTSEL button starts pairing (node
    /// setting 0x09, firmware 0.11.10).
    pub bootsel_pairing: bool,
    /// Unknown devices that try to connect: `refuse` or `ask` (node setting
    /// 0x0A; `ask` shows them in the window).
    pub unknown: String,
    /// The node the Pair page looks with, by serial; empty for every node
    /// of the cluster. Each server's own (its window remembers its pick).
    pub search_node: String,
}

/// Choosing a room: which node a device connects through (docs/room-choosing.md,
/// `protocol/tunnel.md` §14). `weak_dbm`, `deny_s` and the handoff fields
/// are sent to nodes on firmware 0.11 as node settings 0x04-0x08.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Roaming {
    /// Pick the node by signal (LE devices; nodes on 0.11). Off: the first
    /// node to hear a device connects it.
    pub by_signal: bool,
    /// How long nodes' readings are collected before choosing, ms (50-500).
    pub window_ms: u16,
    /// How much longer a node that hasn't reported is waited for while the
    /// device is heard only weakly, ms (0-3000; 0: not).
    pub weak_wait_ms: u16,
    /// "Weakly" there: the best signal is below this, dBm (-100 to -40).
    pub weak_wait_dbm: i8,
    /// How much better another node must be than the last one, dB (0-20).
    pub margin_db: u8,
    /// Prefer the node a device used last.
    pub prefer_last: bool,
    /// A Classic device's new link below this is dropped, dBm (-127 to 0;
    /// 0: never). Node setting 0x04.
    pub weak_dbm: i8,
    /// How long the link is measured after connecting, ms. Kept; the
    /// firmware measures for 1.5 s.
    pub check_ms: u16,
    /// How long a node refuses a device it dropped, s (1-255). Node setting
    /// 0x05; the service skips a node that refused for the same time.
    pub deny_s: u8,
    /// Move devices mid-session (experimental): a node lets go of a device
    /// whose link stays weak.
    pub handoff: bool,
    /// Hand off below this, dBm (-127 to -1). Node setting 0x06 (0 while
    /// `handoff` is off).
    pub handoff_dbm: i8,
    /// For this long, s (1-60). Node setting 0x07.
    pub handoff_s: u8,
    /// Not again for this long, s (1-255). Node setting 0x08.
    pub handoff_cooldown_s: u8,
    /// Which kinds of device move (`crate::hid_kind`); each device's own
    /// `handoff` can override its kind's. Node setting 0x0E (firmware
    /// 0.11.18). All on by default, so turning `handoff` on moves every
    /// device.
    pub handoff_mice: bool,
    /// Keyboards (and keyboards with a touchpad) move.
    pub handoff_keyboards: bool,
    /// Controllers move.
    pub handoff_controllers: bool,
    /// Other devices (remotes, vendor devices) move.
    pub handoff_other: bool,
    /// A device that drops unexpectedly or is handed off keeps its virtual
    /// USB device this long, s (0-30), so a reconnect anywhere carries on.
    pub grace_s: u8,
    /// Prefer a node plugged into a computer (USB) over a Wi-Fi node for
    /// controllers, while one hears it at `wired_controllers_dbm` or better.
    pub wired_controllers: bool,
    /// That level, dBm (-100 to -30).
    pub wired_controllers_dbm: i8,
    /// Prefer a node plugged into a computer (USB) over a Wi-Fi node for
    /// mice, while one hears it at `wired_mice_dbm` or better.
    pub wired_mice: bool,
    /// That level, dBm (-100 to -30).
    pub wired_mice_dbm: i8,
    /// Prefer a node plugged into a computer (USB) over a Wi-Fi node for
    /// keyboards, while one hears it at `wired_keyboards_dbm` or better.
    pub wired_keyboards: bool,
    /// That level, dBm (-100 to -30).
    pub wired_keyboards_dbm: i8,
    /// Prefer a node plugged into a computer (USB) over a Wi-Fi node for
    /// other, while one hears it at `wired_other_dbm` or better.
    pub wired_other: bool,
    /// That level, dBm (-100 to -30).
    pub wired_other_dbm: i8,
}

/// Nodes over the network (gui-plan §7.1). `wifi_nodes` and `port` are
/// used; the rest is kept for later.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Network {
    /// Let nodes connect over Wi-Fi.
    pub wifi_nodes: bool,
    /// How nodes are found: `mdns` or `manual`.
    pub discovery: String,
    /// The port nodes connect to.
    pub port: u16,
    /// How long a lost node's devices are kept, s.
    pub keep_devices_s: u8,
    /// Latency above this is shown as a problem, ms.
    pub latency_warn_ms: u16,
    /// Open the window to other devices on the network, over HTTPS with
    /// a sign-in (`super::lan_tls`; docs/lan-window.md).
    pub lan_window: bool,
    /// Let in only connections from the subnets this PC is on
    /// (`crate::subnets`; docs/network-access.md), else from any private
    /// address.
    pub only_local: bool,
    /// Subnets also let in.
    pub allow_subnets: Vec<Subnet>,
    /// Subnets never let in, whatever else says so.
    pub block_subnets: Vec<Subnet>,
    /// While someone plays over the network, keep this PC's Wi-Fi from
    /// looking for other access points by itself (`crate::wifi_quiet`;
    /// docs/wifi-quiet.md).
    pub quiet_wifi: bool,
    /// Now and then, move idle Wi-Fi nodes without a home server to the
    /// server that suits them (`super::rebalance`). One for the cluster.
    pub rebalance: bool,
}

/// Several Blueteeth computers (`crate::computers`): where devices play by
/// default, and what happens while their computer is away.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Computers {
    /// Where a device whose own `computer` is `default` plays: `this` or a
    /// joined computer's id.
    pub default: String,
    /// While a device's computer is away (its link down longer than the
    /// grace period): `fallback` (play here until it's back) or `wait`
    /// (stay connected, played nowhere).
    pub when_away: String,
}

/// Advanced.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Advanced {
    /// The USB/IP server's port on 127.0.0.1 (usbip-win2 attaches from
    /// it). Used when the service starts.
    pub usbip_port: u16,
    /// The window's port on 127.0.0.1; phones and tablets use the next one.
    /// Used when the service starts.
    pub window_port: u16,
    /// Devices passed through as they are, `VID:PID` in hex.
    pub passthrough: Vec<String>,
    /// Read every report a device declares when it connects.
    pub read_reports: bool,
    /// `normal` or `detailed`.
    pub log_detail: String,
    /// Days of daily log files to keep (0: write none).
    pub keep_logs_days: u16,
    /// The node firmware (`.uf2`) offered as an update; empty for the one
    /// the service ships with (for now the development build).
    pub firmware_file: String,
    /// Where Blueteeth looks for new versions: an `https://` address of a
    /// signed release manifest; empty: Blueteeth's own (`crate::updates`).
    pub update_url: String,
    /// The window on this PC needs the token the tray icon opens it with
    /// (owner, 2026-12-17: optional). Off: `http://127.0.0.1:<port>` opens
    /// in any browser on this PC; the `Host`, `Origin` and
    /// `Sec-Fetch-Site` checks still keep other sites out. Phones and
    /// tablets sign in either way.
    pub tray_only: bool,
    /// A folder on this PC with the window's files, given to the window on
    /// this PC instead of those built in; empty: off
    /// ([`super::window_files`]). Left out while off, as an older version
    /// can't read it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub window_files: String,
    /// The window shows what's for working on Blueteeth itself: the two
    /// fields around this one. Left out while off, as `window_files` is.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub developer: bool,
    /// An `https://` address the window's sidebar links to as Progress,
    /// while `developer` is on; empty: no link.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub progress_url: String,
}

/// Every global setting, as `GET /api/v1/settings` returns them.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// General.
    pub general: General,
    /// Controller defaults.
    pub controllers: Controllers,
    /// Player numbers.
    pub players: Players,
    /// Pairing.
    pub pairing: Pairing,
    /// Roaming.
    pub roaming: Roaming,
    /// Network.
    pub network: Network,
    /// Several Blueteeth computers.
    pub computers: Computers,
    /// The pop-up of a quick switch (`super::popup`).
    pub quick_popup: PopupSettings,
    /// Advanced.
    pub advanced: Advanced,
    /// MQTT control and Home Assistant discovery (`crate::mqtt`).
    pub mqtt: crate::mqtt::MqttSettings,
    /// Signing in other devices with an account (`docs/sign-in.md`).
    pub access: Access,
}

/// The pop-up of a quick switch (`super::popup`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PopupSettings {
    /// The computers that show it: `all`, `ends` (the one the devices leave
    /// and the one they go to), `from`, `to`, `list` or `off`.
    pub show_on: String,
    /// For `list`: their ids.
    pub computers: Vec<String>,
    /// Where on the screen.
    pub corner: String,
}

impl Default for PopupSettings {
    fn default() -> Self {
        Self {
            show_on: "all".into(),
            computers: Vec::new(),
            corner: "top".into(),
        }
    }
}

/// `access.local`: local sign-in accounts.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LocalAccounts {
    /// Offered on the sign-in page.
    pub on: bool,
}

/// Signing in other devices with an account (`docs/sign-in.md`): changed
/// only on this PC, shared with the cluster.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Access {
    /// Local accounts (`super::accounts`; the accounts themselves are
    /// shared secret items).
    pub local: LocalAccounts,
    /// OpenID Connect.
    pub oidc: crate::oidc::OidcSettings,
    /// LDAP.
    pub ldap: crate::ldap::LdapSettings,
    /// What each account may do once signed in (`docs/sign-in.md`
    /// "Roles").
    pub roles: Roles,
}

/// Who is an admin and who is an operator, by account or `group:<name>`,
/// as "who may sign in" names them. Anyone else who may sign in only
/// looks. Both empty: everyone is an admin (as before roles).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Roles {
    /// Full control.
    pub admins: Vec<String>,
    /// Full control of devices: their settings and buttons, pairing and
    /// forgetting; not nodes, settings, computers or accounts.
    pub operators: Vec<String>,
}

impl Roles {
    /// The role of an account `is_in` says is in a list.
    #[must_use]
    pub fn role_for(&self, is_in: &dyn Fn(&[String]) -> bool) -> crate::access::Role {
        use crate::access::Role;
        if (self.admins.is_empty() && self.operators.is_empty()) || is_in(&self.admins) {
            Role::Admin
        } else if is_in(&self.operators) {
            Role::Operator
        } else {
            Role::ReadOnly
        }
    }

    /// Whether either list names a group (`group:<name>`), so a sign-in
    /// needs the account's groups.
    #[must_use]
    pub fn names_groups(&self) -> bool {
        self.admins
            .iter()
            .chain(&self.operators)
            .any(|a| a.trim().starts_with("group:"))
    }

    fn check(&self) -> Result<(), SettingsError> {
        for (field, list) in [
            ("access.roles.admins", &self.admins),
            ("access.roles.operators", &self.operators),
        ] {
            if list.len() > 64 || list.iter().any(|a| a.trim().is_empty() || a.len() > 256) {
                return Err(SettingsError::Value {
                    field: field.into(),
                    problem: "at most 64 accounts or groups, none empty".into(),
                });
            }
        }
        Ok(())
    }
}

// =============================================================================
// Types: per-device and per-node settings
// =============================================================================

/// One device's settings, keyed by its Bluetooth address.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeviceSettings {
    /// The owner's name for it; `None` uses the device's own name.
    pub name: Option<String>,
    /// `native`, `xbox360` or `passthrough`.
    pub presentation: String,
    /// `auto` or a player number, `1` to `8`.
    pub player: String,
    /// The same on a certain computer, by that one's id, instead of
    /// `player`. Only written when set.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub player_on: BTreeMap<String, String>,
    /// For a Joy-Con: `pair` or `single`.
    pub joycon: String,
    /// For a Joy-Con in pair mode: the address of the other Joy-Con it
    /// pairs with, or empty to pair automatically (with the most recently
    /// connected; `blueteeth::profile::switch::partners`). Only written when
    /// set.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub joycon_partner: String,
    /// Stick dead zone, percent (0-30), overriding
    /// `controllers.deadzone`; `None` follows it. Only written when set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deadzone: Option<u8>,
    /// Rumble strength, percent (0-100), overriding `controllers.rumble`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rumble: Option<u8>,
    /// Minutes idle before it's disconnected (0: never; up to 120),
    /// overriding `controllers.idle_minutes`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_minutes: Option<u16>,
    /// What its touchpad does on a computer, overriding
    /// `controllers.touchpad.computer`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub touchpad: Option<String>,
    /// What it does on a console, overriding `controllers.touchpad.console`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub touchpad_console: Option<String>,
    /// The rest of its touchpad's settings, overriding those of
    /// `controllers.touchpad`. Only written when set.
    #[serde(skip_serializing_if = "TouchpadOwn::is_empty")]
    pub touchpad_own: TouchpadOwn,
    /// Nintendo face buttons by `position` or by `label`, overriding
    /// `controllers.nintendo_layout`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nintendo_layout: Option<String>,
    /// Battery warning level, percent (0: none for it), overriding
    /// `controllers.battery_warning`. The tray reads it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery_warning: Option<u8>,
    /// Where it plays: `default` (`computers.default`), `this`, or a
    /// joined computer's id. Only written when not `default`.
    #[serde(skip_serializing_if = "is_default_computer")]
    pub computer: String,
    /// Moving mid-session: `default` (its kind's switch, `roaming.handoff_*`),
    /// `always` or `never`. `roaming.handoff` off still moves nothing. Sent
    /// to nodes on firmware 0.11.18 (`HANDOFF_OVERRIDES`). Only written when
    /// not `default`.
    #[serde(skip_serializing_if = "is_default_choice")]
    pub handoff: String,
    /// Its home room (an id in [`Config::rooms`]): where it shows while it's
    /// asleep. Only written when set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
    /// Its button profile (an id in [`Config::button_profiles`]); empty:
    /// each button does its own work. Only written when set.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub buttons: String,
    /// Its button profile on a certain computer, by that one's id, instead
    /// of `buttons`: a profile's id, or `none`. Only written when set.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub buttons_on: BTreeMap<String, String>,
    /// The button profile an automation gave it, instead of either, until
    /// it's over or another is chosen: an id, or `none`. Only written when
    /// set.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub buttons_now: String,
    /// Its icon in the window and Home Assistant: `auto` (by what it is)
    /// or an id from [`DEVICE_ICONS`]. Only written when not `auto`.
    #[serde(skip_serializing_if = "is_auto")]
    pub icon: String,
    /// Its colour, `#rrggbb`, or empty for none. Only written when set.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub color: String,
}

/// In [`DeviceSettings::buttons_on`]: no button profile there.
pub const NO_PROFILE: &str = "none";

/// The icons a device can have: its id, and the Material Design icon Home
/// Assistant shows for it. The window draws its own (`web/icons.js`).
pub const DEVICE_ICONS: &[(&str, &str)] = &[
    ("gamepad", "mdi:gamepad-variant"),
    ("xbox", "mdi:microsoft-xbox-controller"),
    ("playstation", "mdi:sony-playstation"),
    ("switch", "mdi:nintendo-switch"),
    ("steam", "mdi:steam"),
    ("classic", "mdi:controller-classic"),
    ("joystick", "mdi:joystick"),
    ("wheel", "mdi:steering"),
    ("keyboard", "mdi:keyboard"),
    ("mouse", "mdi:mouse"),
    ("headset", "mdi:headset"),
    ("headphones", "mdi:headphones"),
    ("speaker", "mdi:speaker"),
    ("microphone", "mdi:microphone"),
    ("remote", "mdi:remote"),
    ("clicker", "mdi:presentation-play"),
    ("pen", "mdi:pen"),
    ("trackpad", "mdi:gesture-tap"),
    ("numpad", "mdi:dialpad"),
    ("phone", "mdi:cellphone"),
    ("tablet", "mdi:tablet"),
    ("laptop", "mdi:laptop"),
    ("watch", "mdi:watch"),
    ("tv", "mdi:television"),
    ("camera", "mdi:camera"),
    ("light", "mdi:lightbulb"),
    ("fitness", "mdi:heart-pulse"),
    ("bluetooth", "mdi:bluetooth"),
    ("person", "mdi:account"),
    ("baby", "mdi:baby-face-outline"),
    ("star", "mdi:star"),
    ("heart", "mdi:heart"),
    ("crown", "mdi:crown"),
    ("trophy", "mdi:trophy"),
    ("bolt", "mdi:lightning-bolt"),
    ("fire", "mdi:fire"),
    ("rocket", "mdi:rocket-launch"),
    ("ghost", "mdi:ghost"),
    ("alien", "mdi:alien"),
    ("robot", "mdi:robot"),
    ("skull", "mdi:skull"),
    ("sword", "mdi:sword"),
    ("cat", "mdi:cat"),
    ("dog", "mdi:dog"),
    ("flower", "mdi:flower"),
    ("music", "mdi:music"),
];

/// The Material Design icon for a device icon id, if it is one.
#[must_use]
pub fn device_icon_mdi(id: &str) -> Option<&'static str> {
    DEVICE_ICONS
        .iter()
        .find(|(i, _)| *i == id)
        .map(|(_, mdi)| *mdi)
}

/// One node's settings, keyed by its serial number.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NodeSettings {
    /// The owner's name for it, such as a room.
    pub name: Option<String>,
    /// Whether the owner wants its Bluetooth on (`protocol/tunnel.md`
    /// §10). Only written to the file when off.
    #[serde(skip_serializing_if = "is_true")]
    pub bluetooth: bool,
    /// Signal correction for where the node sits, dB (-20 to 20), added to
    /// what it hears when choosing the node that pairs a device (gui-plan
    /// §5.4 "RSSI offset"). Only written when not 0.
    #[serde(skip_serializing_if = "is_zero")]
    pub signal_offset_db: i8,
    /// Clusters: the server the node goes back to whenever that server is
    /// connected (its id); `None`: any server (docs/clustering.md "Where
    /// a node lives").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
    /// The room it is in (an id in [`Config::rooms`]); `None`: no room.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
}

/// A room: a place that holds nodes, servers, clients, devices and other
/// rooms (docs/rooms.md). What is in it says so itself ([`NodeSettings::room`],
/// [`DeviceSettings::room`], [`Config::server_rooms`]).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Room {
    /// What it's called.
    pub name: String,
    /// Where it is in lists: lowest first, then by name.
    pub order: u16,
    /// The id of the room it is in, or empty. Go by [`Config::room_around`]:
    /// that room may be gone.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub inside: String,
    /// The room's PC: the id of a server or client in it, or empty for the
    /// only one there.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pc: String,
}

/// The most quick switches.
pub const MAX_QUICK_SWITCHES: usize = 16;
/// The most devices one moves.
const MAX_SWITCHED: usize = 8;
/// The most devices left out of one's kind.
const MAX_EXCEPT: usize = 32;
/// The most buttons held together for one.
pub const MAX_BUTTONS: usize = 4;
/// The longest hold, ms.
const MAX_HOLD_MS: u16 = 5000;
/// The most computers in one's list.
const MAX_SWITCH_COMPUTERS: usize = 16;

/// One quick switch (docs/quick-switching.md), keyed by its id: buttons held
/// on a device that move it, or a group, to the next computer.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QuickSwitch {
    /// The owner's name for it.
    pub name: String,
    /// The devices it moves, by address.
    pub devices: Vec<String>,
    /// The device its buttons are pressed on, by address: one it moves or
    /// another. Empty with `device_match`.
    pub device: String,
    /// Instead: on any device of a kind ([`crate::traits::Rule`]'s text,
    /// such as `console:playstation`), each moving itself unless `devices`
    /// or `devices_match` says what moves.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub device_match: String,
    /// The devices of that kind it doesn't hold for, by address.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub device_except: Vec<String>,
    /// Instead of `devices`: every device of a kind moves.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub devices_match: String,
    /// The devices of that kind that stay, by address.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub devices_except: Vec<String>,
    /// The buttons that must be down together
    /// (`crate::quick_switch::Button`'s text), sorted.
    pub buttons: Vec<String>,
    /// How long they must be held, ms (0: at once).
    pub hold_ms: u16,
    /// The ids of the computers it goes through, in order, never `this`, and
    /// game consoles (`crate::console`) as `node:<serial>`; empty: every one in the cluster, or in `room`.
    pub computers: Vec<String>,
    /// Instead of `computers`: the ones in a room, by its id, or in the
    /// room the device is in ([`ROOM_HERE`]).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub room: String,
}

/// [`Controllers::console_layout`]: as `nintendo_layout`.
const SAME_LAYOUT: &str = "same";

/// The prefix of the shared items of local accounts.
pub const ACCOUNTS_PREFIX: &str = "secret/accounts/";

/// [`QuickSwitch::room`]: the room the device is in when it's pressed.
pub const ROOM_HERE: &str = "here";

/// The whole settings file.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Global settings.
    #[serde(flatten)]
    pub settings: Settings,
    /// Per device, by address (`58:2F:40:00:00:D3`).
    pub devices: BTreeMap<String, DeviceSettings>,
    /// Per node, by serial.
    pub nodes: BTreeMap<String, NodeSettings>,
    /// The settings of forgotten devices, by address, kept so a device
    /// paired again comes back as it was. "Forget completely" removes them.
    /// Only written when there are any.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub forgotten: BTreeMap<String, DeviceSettings>,
    /// Quick switches, by id. Only written when there are any.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub quick_switches: BTreeMap<String, QuickSwitch>,
    /// Button profiles, by id. Only written when there are any.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub button_profiles: BTreeMap<String, ButtonProfile>,
    /// Console presets (`crate::console::presets`), by id: what is changed in
    /// the built-in ones, and those added.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub console_presets: BTreeMap<String, ConsolePreset>,
    /// The preset (its id) of each node that has another than the default,
    /// by serial. Not in [`NodeSettings`]: an older version couldn't read
    /// its file then.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub console_nodes: BTreeMap<String, String>,
    /// What each node has other than in its console preset, by serial. Apart
    /// for the same reason.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub console_own: BTreeMap<String, ConsolePreset>,
    /// How to wake the console each node is plugged into
    /// (`super::console_wake`), by serial. Apart for the same reason.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub console_wake: BTreeMap<String, ConsoleWake>,
    /// How each node looks (`super::looks`), by serial. Apart for the same
    /// reason.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub node_looks: BTreeMap<String, NodeLook>,
    /// Devices' gradients, by address: go by [`Config::gradient`]. Apart for
    /// the same reason.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub gradients: BTreeMap<String, Gradient>,
    /// Automations (`crate::automation`), by id. Only written when there are
    /// any.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub automations: BTreeMap<String, Automation>,
    /// Where devices were set to play before an automation moved them.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub played_before: BTreeMap<String, PlayedBefore>,
    /// What automations have to put back when they are over, by their ids.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub automations_active: BTreeMap<String, Active>,
    /// The network cards of servers and clients, by id, once an automation
    /// wakes one.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub server_cards: BTreeMap<String, Vec<String>>,
    /// Rooms, by id. Only written when there are any.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub rooms: BTreeMap<String, Room>,
    /// The room each server or client is in, by its id.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub server_rooms: BTreeMap<String, String>,
    /// The node (serial) soloing: its Bluetooth is on and every other node's
    /// off, whatever their own settings say. Empty: none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub solo: String,
    /// Rooms were made from the nodes' names (`super::places`): never again.
    #[serde(skip_serializing_if = "is_false")]
    pub rooms_made: bool,
    /// What played on a server when it was set to play no devices, by its
    /// id: offered back when it plays devices again.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub moved_away: BTreeMap<String, MovedAway>,
    /// Nodes this server borrowed from another to update them, by serial.
    /// Never shared.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub borrowed_nodes: BTreeMap<String, BorrowedNode>,
    /// Devices borrowed for a test, by address, with the server lending
    /// each: it keeps the device's place until it's back.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub lent: BTreeMap<String, String>,
    /// Devices the Test page borrowed from another PC, by address: each half
    /// with the computer it was set to play on (`super::plays`). Never shared.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub borrowed_devices: BTreeMap<String, Vec<(String, String)>>,
}

/// The home server of a borrowed node (`super::node_loans`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BorrowedNode {
    /// What the owner had set; `None`: any server.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// What it is set to meanwhile.
    pub now: String,
    /// The server it goes back to: its id and name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lender: Option<(String, String)>,
}

/// What a controller's buttons do (docs/button-profiles.md), keyed by its id.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ButtonProfile {
    /// The owner's name for it.
    pub name: String,
    /// For each button that does something else (`crate::profile::remap`):
    /// the button whose work it does, or `none`.
    pub buttons: BTreeMap<String, String>,
    /// Turbo: buttons that press themselves while held, this often a second.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub turbo: BTreeMap<String, u8>,
    /// Macros: what a button plays when it's pressed, instead of its work.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub macros: BTreeMap<String, Vec<MacroStep>>,
}

/// One step of a macro.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MacroStep {
    /// The buttons it holds.
    pub buttons: Vec<String>,
    /// How long it holds them, in ms.
    pub hold: u16,
    /// How long it waits then, in ms.
    pub wait: u16,
}

/// What stopped playing on a server that plays no devices any more.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MovedAway {
    /// The devices set to play there, by address.
    pub devices: Vec<String>,
    /// Where devices without a computer of their own play instead (a
    /// server's id), if they played there; else empty.
    pub default_to: String,
}

/// When a change takes effect, as the window says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Applies {
    /// At once.
    Now,
    /// When the device next connects.
    Conn,
    /// Kept, but nothing uses it yet.
    Stored,
    /// When the Blueteeth service next starts.
    #[serde(rename = "service_restart")]
    Restart,
}

/// Why a change was refused.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// The patch isn't an object of known fields with values of the right type.
    #[error("not a valid change: {0}")]
    Shape(String),
    /// A field has a value outside what it allows.
    #[error("{field}: {problem}")]
    Value {
        /// The field, such as `general.theme`.
        field: String,
        /// What is wrong.
        problem: String,
    },
    /// The file couldn't be read or written.
    #[error("settings file: {0}")]
    Io(#[from] io::Error),
    /// The file isn't valid TOML for these settings.
    #[error("settings file isn't valid: {0}")]
    Parse(String),
}

// =============================================================================
// Defaults
// =============================================================================

impl Default for General {
    fn default() -> Self {
        Self {
            autostart: true,
            open_on_start: "first_run".into(),
            window: "app".into(),
            reuse_window: true,
            theme: "dark".into(),
            notifications: Notifications::default(),
            check_updates: true,
            update_channel: crate::updates::RELEASE_CHANNEL.into(),
        }
    }
}

impl Default for Controllers {
    fn default() -> Self {
        Self {
            presentation: "native".into(),
            nintendo_layout: "label".into(),
            console_layout: SAME_LAYOUT.into(),
            joycon: "pair".into(),
            deadzone: 0,
            rumble: 100,
            battery_warning: 20,
            idle_minutes: 15,
            player_colours: BTreeMap::new(),
            touchpad: Touchpad::default(),
        }
    }
}

impl Default for Touchpad {
    fn default() -> Self {
        let named = |names: [&str; 4], buttons: [&str; 4]| {
            let pairs = names.into_iter().zip(buttons);
            pairs.map(|(n, b)| (n.to_owned(), b.to_owned())).collect()
        };
        Self {
            computer: "mouse".into(),
            console: "stick".into(),
            sensitivity: Sensitivity::default(),
            glide: 0,
            corners: named(
                touchpad::CORNERS,
                ["Back", touchpad::SHARE, "Back", touchpad::SHARE],
            ),
            swipes: named(touchpad::WAYS, ["Up", "Down", "Left", "Right"]),
        }
    }
}

impl Default for Sensitivity {
    fn default() -> Self {
        Self {
            mouse: touchpad::USUAL_SENSITIVITY,
            stick: touchpad::USUAL_SENSITIVITY,
            swipes: touchpad::USUAL_SENSITIVITY,
        }
    }
}

impl Default for TouchpadRead {
    fn default() -> Self {
        let usual = Touchpad::default();
        Self {
            computer: usual.computer,
            console: usual.console,
            speed: None,
            sensitivity: None,
            glide: usual.glide,
            corners: usual.corners,
            swipes: usual.swipes,
        }
    }
}

impl From<TouchpadRead> for Touchpad {
    fn from(read: TouchpadRead) -> Self {
        let from_speed = || {
            let percent = read.speed.map(|speed| speed.clamp(1, 10) * 10);
            let usual = Sensitivity::default();
            Sensitivity {
                mouse: percent.unwrap_or(usual.mouse),
                stick: percent.unwrap_or(usual.stick),
                ..usual
            }
        };
        Self {
            computer: read.computer,
            console: read.console,
            sensitivity: read.sensitivity.unwrap_or_else(from_speed),
            glide: read.glide,
            corners: read.corners,
            swipes: read.swipes,
        }
    }
}

impl SensitivityOwn {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl TouchpadOwn {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl DeviceSettings {
    /// Its touchpad's settings: its own, and `usual` for the rest.
    fn touchpad_over(&self, usual: &Touchpad) -> Touchpad {
        let own = &self.touchpad_own;
        let (felt, usually) = (&own.sensitivity, &usual.sensitivity);
        let mut all = usual.clone();
        all.corners.extend(own.corners.clone());
        all.swipes.extend(own.swipes.clone());
        Touchpad {
            computer: self.touchpad.clone().unwrap_or(all.computer),
            console: self.touchpad_console.clone().unwrap_or(all.console),
            sensitivity: Sensitivity {
                mouse: felt.mouse.unwrap_or(usually.mouse),
                stick: felt.stick.unwrap_or(usually.stick),
                swipes: felt.swipes.unwrap_or(usually.swipes),
            },
            glide: own.glide.unwrap_or(usual.glide),
            ..all
        }
    }
}

impl Touchpad {
    fn check(&self) -> Result<(), SettingsError> {
        one_of(
            "controllers.touchpad.computer",
            &self.computer,
            TOUCHPAD_USES_COMPUTER,
        )?;
        one_of("controllers.touchpad.console", &self.console, TOUCHPAD_USES)?;
        let (least, most) = touchpad::SENSITIVITY;
        let own = &self.sensitivity;
        for (field, percent, least, most) in [
            (
                "controllers.touchpad.sensitivity.mouse",
                own.mouse,
                least,
                most,
            ),
            (
                "controllers.touchpad.sensitivity.stick",
                own.stick,
                least,
                most,
            ),
            (
                "controllers.touchpad.sensitivity.swipes",
                own.swipes,
                least,
                most,
            ),
            (
                "controllers.touchpad.glide",
                self.glide,
                0,
                touchpad::WIDEST_EDGE,
            ),
        ] {
            within(field, percent, least, most)?;
            if percent % touchpad::SENSITIVITY_STEP != 0 {
                return Err(SettingsError::Value {
                    field: field.to_owned(),
                    problem: format!("must be a multiple of {}", touchpad::SENSITIVITY_STEP),
                });
            }
        }
        for (field, names, buttons) in [
            ("corners", touchpad::CORNERS, &self.corners),
            ("swipes", touchpad::WAYS, &self.swipes),
        ] {
            for (name, button) in buttons {
                if !names.contains(&name.as_str()) || Target::of_name(button).is_none() {
                    return Err(SettingsError::Value {
                        field: format!("controllers.touchpad.{field}"),
                        problem: format!("must have a button's name for each of {names:?}"),
                    });
                }
            }
        }
        Ok(())
    }
}

impl Default for Players {
    fn default() -> Self {
        Self {
            slots: 4,
            on_leave: "keep".into(),
            pinned_away: "hold".into(),
        }
    }
}

impl Default for Pairing {
    fn default() -> Self {
        Self {
            scan_seconds: 20,
            bootsel_pairing: true,
            unknown: "refuse".into(),
            search_node: String::new(),
        }
    }
}

impl Default for Roaming {
    fn default() -> Self {
        Self {
            by_signal: true,
            window_ms: 150,
            weak_wait_ms: 1500,
            weak_wait_dbm: -75,
            margin_db: 6,
            prefer_last: true,
            weak_dbm: -85,
            check_ms: 1500,
            deny_s: 10,
            handoff: false,
            handoff_dbm: -80,
            handoff_s: 3,
            handoff_cooldown_s: 30,
            handoff_mice: true,
            handoff_keyboards: true,
            handoff_controllers: true,
            handoff_other: true,
            wired_controllers: false,
            wired_controllers_dbm: -75,
            wired_mice: false,
            wired_mice_dbm: -75,
            wired_keyboards: false,
            wired_keyboards_dbm: -75,
            wired_other: false,
            wired_other_dbm: -75,
            grace_s: 5,
        }
    }
}

impl Default for Network {
    fn default() -> Self {
        Self {
            wifi_nodes: false,
            discovery: "mdns".into(),
            port: 47_130,
            keep_devices_s: 5,
            latency_warn_ms: 15,
            lan_window: false,
            only_local: true,
            allow_subnets: Vec::new(),
            block_subnets: Vec::new(),
            quiet_wifi: false,
            rebalance: false,
        }
    }
}

impl Default for Computers {
    fn default() -> Self {
        Self {
            default: crate::computer_id::THIS.into(),
            when_away: "fallback".into(),
        }
    }
}

impl Default for Advanced {
    fn default() -> Self {
        Self {
            usbip_port: 3240,
            window_port: 47_800,
            passthrough: Vec::new(),
            read_reports: false,
            log_detail: "normal".into(),
            keep_logs_days: 7,
            firmware_file: String::new(),
            update_url: String::new(),
            tray_only: true,
            window_files: String::new(),
            developer: false,
            progress_url: String::new(),
        }
    }
}

impl Default for NodeSettings {
    fn default() -> Self {
        Self {
            name: None,
            bluetooth: true,
            signal_offset_db: 0,
            home: None,
            room: None,
        }
    }
}

impl Default for DeviceSettings {
    fn default() -> Self {
        Self {
            name: None,
            presentation: "native".into(),
            player: "auto".into(),
            player_on: BTreeMap::new(),
            joycon: "pair".into(),
            joycon_partner: String::new(),
            deadzone: None,
            rumble: None,
            idle_minutes: None,
            touchpad: None,
            touchpad_console: None,
            touchpad_own: TouchpadOwn::default(),
            nintendo_layout: None,
            battery_warning: None,
            computer: crate::computer_id::DEFAULT.into(),
            handoff: "default".into(),
            room: None,
            buttons: String::new(),
            buttons_on: BTreeMap::new(),
            buttons_now: String::new(),
            icon: "auto".into(),
            color: String::new(),
        }
    }
}

// =============================================================================
// Public API
// =============================================================================

/// Where the settings file lives: `%ProgramData%\Blueteeth\config.toml` on
/// Windows, `~/.config/blueteeth/config.toml` elsewhere.
#[must_use]
pub fn default_path() -> Option<PathBuf> {
    if cfg!(windows) {
        let base = std::env::var_os("ProgramData").filter(|v| !v.is_empty())?;
        Some(PathBuf::from(base).join("Blueteeth").join("config.toml"))
    } else {
        let home = std::env::var_os("HOME").filter(|v| !v.is_empty())?;
        Some(
            PathBuf::from(home)
                .join(".config")
                .join("blueteeth")
                .join("config.toml"),
        )
    }
}

impl Config {
    /// The button profile the device at `address` has on this computer.
    fn button_profile_of(&self, address: &str, own_id: &str) -> Option<&ButtonProfile> {
        let own = self.devices.get(address)?;
        let id = match own.buttons_now.as_str() {
            "" => own.buttons_on.get(own_id).unwrap_or(&own.buttons),
            _ => &own.buttons_now,
        };
        self.button_profiles.get(id)
    }

    /// The turbo buttons and macros of the device at `address`, from its
    /// button profile for this computer, `own_id`.
    #[must_use]
    pub fn actions(&self, address: &str, own_id: &str) -> Actions {
        let Some(profile) = self.button_profile_of(address, own_id) else {
            return Actions::default();
        };
        let ms = |ms: u16| Duration::from_millis(ms.into());
        let steps = |steps: &Vec<MacroStep>| {
            let steps = steps.iter().map(|s| Step {
                buttons: remap::bits_of(&s.buttons),
                hold: ms(s.hold),
                wait: ms(s.wait),
            });
            steps.collect()
        };
        Actions::new(
            profile.turbo.iter().map(|(b, rate)| (b.as_str(), *rate)),
            profile.macros.iter().map(|(b, s)| (b.as_str(), steps(s))),
        )
    }

    /// The controller tuning for the device at `address`: its own dead
    /// zone, rumble and idle time where it has them, else the defaults
    /// (`controllers.*`); face buttons are always the default's. Its button
    /// profile is the one for this computer, `own_id`.
    #[must_use]
    pub fn tuning(&self, address: &str, own_id: &str) -> Tuning {
        let c = &self.settings.controllers;
        let own = self.devices.get(address);
        let idle = own.and_then(|d| d.idle_minutes).unwrap_or(c.idle_minutes);
        let layout = own.and_then(|d| d.nintendo_layout.as_ref());
        let by_label = layout.unwrap_or(&c.nintendo_layout) == "label";
        let node = own.and_then(|d| crate::console::node_of(&d.computer));
        let console = self.console_options(node.unwrap_or_default());
        Tuning {
            deadzone: own.and_then(|d| d.deadzone).unwrap_or(c.deadzone),
            rumble: own.and_then(|d| d.rumble).unwrap_or(c.rumble),
            by_label,
            console_by_label: match console.faces.as_str() {
                "label" => true,
                "position" => false,
                _ => by_label,
            },
            console: console.kind,
            idle_minutes: u8::try_from(idle).unwrap_or(u8::MAX),
            buttons: self
                .button_profile_of(address, own_id)
                .map(|p| ButtonMap::new(&p.buttons))
                .unwrap_or_default(),
            touch: {
                let t = own.map_or_else(|| c.touchpad.clone(), |d| d.touchpad_over(&c.touchpad));
                let named = |does: &str| Use::of_name(does).unwrap_or_default();
                TouchTuning {
                    computer: named(&t.computer),
                    console: named(&t.console),
                    mouse: t.sensitivity.mouse,
                    stick: t.sensitivity.stick,
                    swipe: t.sensitivity.swipes,
                    glide: t.glide,
                    corners: TouchTuning::targets(&touchpad::CORNERS, &t.corners),
                    swipes: TouchTuning::targets(&touchpad::WAYS, &t.swipes),
                    now: Use::Button,
                }
            },
        }
    }

    /// Reads the file at `path`; a missing file gives the defaults.
    ///
    /// # Errors
    /// [`SettingsError::Io`] if it can't be read, [`SettingsError::Parse`]
    /// if it isn't valid.
    pub fn load(path: &Path) -> Result<Self, SettingsError> {
        match crate::private_files::read_to_string(path) {
            Ok(text) => Self::from_toml(&text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Parses settings from TOML text, and checks them.
    ///
    /// # Errors
    /// [`SettingsError::Parse`] or a value error.
    pub fn from_toml(text: &str) -> Result<Self, SettingsError> {
        let config: Self = toml::from_str(text).map_err(|e| SettingsError::Parse(e.to_string()))?;
        config.check()?;
        Ok(config)
    }

    /// Whether the settings and those of every device are in range, as a file
    /// must be to be read.
    ///
    /// # Errors
    /// The first value that isn't.
    pub fn check(&self) -> Result<(), SettingsError> {
        self.settings.check()?;
        for (address, device) in &self.devices {
            device.check(address)?;
        }
        Ok(())
    }

    /// Writes the file, through a new temporary file so a crash can't
    /// leave half of it and a planted file is never reused
    /// ([`crate::private_files::write_private`]).
    ///
    /// # Errors
    /// [`SettingsError::Io`] or [`SettingsError::Parse`].
    pub fn save(&self, path: &Path) -> Result<(), SettingsError> {
        let text = toml::to_string_pretty(self).map_err(|e| SettingsError::Parse(e.to_string()))?;
        if let Some(dir) = path.parent() {
            crate::private_files::create_dir(dir)?;
        }
        crate::private_files::write_private(path, text.as_bytes())?;
        Ok(())
    }

    /// A device's settings, or the defaults (with the global Joy-Con and
    /// presentation choices) when it has none.
    #[must_use]
    pub fn device(&self, address: &str) -> DeviceSettings {
        self.devices
            .get(address)
            .cloned()
            .unwrap_or_else(|| DeviceSettings {
                presentation: self.settings.controllers.presentation.clone(),
                joycon: self.settings.controllers.joycon.clone(),
                ..DeviceSettings::default()
            })
    }

    /// Applies a patch to a device's settings. Returns the new settings and
    /// when they take effect. A player number taken by another device is
    /// moved to this one. `gradient` in it is the device's
    /// [`Config::gradient`]: its first colour is the device's too, and a
    /// colour without it takes it away.
    ///
    /// # Errors
    /// [`SettingsError`] if the patch is invalid; nothing changes then.
    pub fn patch_device(
        &mut self,
        address: &str,
        patch: &Value,
    ) -> Result<(DeviceSettings, Applies), SettingsError> {
        let current = self.device(address);
        let mut patch = patch.clone();
        let given = patch.as_object_mut().and_then(|p| p.remove("gradient"));
        let gradient = match given.as_ref().filter(|g| !g.is_null()) {
            Some(gradient) => Some(Gradient::read(gradient)?),
            None => None,
        };
        if let Some(first) = gradient.as_ref().and_then(|g| g.stops.first()) {
            patch["color"] = first.color.clone().into();
        }
        let mut next: DeviceSettings = merged(&current, &patch)?;
        if next.name.as_deref().is_some_and(|n| n.trim().is_empty()) {
            next.name = None;
        }
        if let Some(partner) = crate::hex::parse_address(&next.joycon_partner) {
            next.joycon_partner = partner; // in capitals, as addresses are kept
        }
        next.color = next.color.to_ascii_lowercase();
        next.buttons_on.retain(|_, profile| !profile.is_empty());
        next.player_on.retain(|_, player| !player.is_empty());
        let touch = &mut next.touchpad_own;
        touch.corners.retain(|_, button| !button.is_empty());
        touch.swipes.retain(|_, button| !button.is_empty());
        if patch.get("buttons").is_some() || patch.get("buttons_on").is_some() {
            next.buttons_now.clear(); // chosen by hand
        }
        let known = |id: &String| id.is_empty() || self.button_profiles.contains_key(id);
        let on = |id: &String| id == NO_PROFILE || self.button_profiles.contains_key(id);
        let now = next.buttons_now.is_empty() || on(&next.buttons_now);
        if !known(&next.buttons) || !next.buttons_on.values().all(on) || !now {
            return Err(SettingsError::Value {
                field: "buttons".into(),
                problem: "there's no such button profile".into(),
            });
        }
        // One removed since is no reason to refuse another change.
        next.room = next.room.filter(|room| !room.is_empty());
        let there = |id: &String| self.rooms.contains_key(id);
        if next.room != current.room && !next.room.as_ref().is_none_or(there) {
            return Err(SettingsError::Value {
                field: "room".into(),
                problem: "there's no such room".into(),
            });
        }
        next.check(address)?;
        if next.player != "auto" && next.player != current.player {
            for (other, settings) in &mut self.devices {
                if other != address && settings.player == next.player {
                    settings.player = "auto".into();
                }
            }
        }
        for (computer, player) in &next.player_on {
            if player == "auto" || current.player_on.get(computer) == Some(player) {
                continue;
            }
            for (other, settings) in &mut self.devices {
                if other != address && settings.player_at(computer) == player {
                    settings.player_on.insert(computer.clone(), "auto".into());
                }
            }
        }
        // Everything a device has applies at once: the name shows, a
        // connected device whose presentation, Joy-Con mode or partner
        // changes is unplugged and plugged in again, in Windows
        // (`blueteeth::web::reconnect`), and a player number moves the device
        // to its slot and sets its lights (`crate::players`), and its own
        // choice for moving mid-session goes to the nodes
        // (`blueteeth::web::rooms`).
        let applies = Applies::Now;
        if let Some(gradient) = gradient {
            self.gradients.insert(address.to_owned(), gradient);
        } else if given.is_some() || patch.get("color").is_some() {
            self.gradients.remove(address);
        }
        self.devices.insert(address.to_owned(), next.clone());
        Ok((next, applies))
    }

    /// Applies a patch to a button profile, or adds one. `buttons`,
    /// `turbo` and `macros` in it each replace all of them.
    ///
    /// # Errors
    /// [`SettingsError`] if it's invalid; nothing changes then.
    pub fn patch_button_profile(&mut self, id: &str, patch: &Value) -> Result<(), SettingsError> {
        let mut current = self.button_profiles.get(id).cloned().unwrap_or_default();
        if patch.get("buttons").is_some() {
            current.buttons.clear();
        }
        if patch.get("turbo").is_some() {
            current.turbo.clear();
        }
        if patch.get("macros").is_some() {
            current.macros.clear();
        }
        let next: ButtonProfile = merged(&current, patch)?;
        let next = next.checked()?;
        let same = |p: &ButtonProfile| p.name.to_lowercase() == next.name.to_lowercase();
        if self.button_profiles.iter().any(|(i, p)| i != id && same(p)) {
            return Err(SettingsError::Value {
                field: "name".into(),
                problem: "another button profile has that name".into(),
            });
        }
        self.button_profiles.insert(id.to_owned(), next);
        Ok(())
    }

    /// Removes a button profile; devices that used it have every button do
    /// its own work again. Returns whether there was one.
    pub fn remove_button_profile(&mut self, id: &str) -> bool {
        for device in self.devices.values_mut().chain(self.forgotten.values_mut()) {
            if device.buttons == id {
                device.buttons.clear();
            }
            if device.buttons_now == id {
                device.buttons_now.clear();
            }
            device.buttons_on.retain(|_, profile| profile != id);
        }
        self.button_profiles.remove(id).is_some()
    }

    /// Whether there is a console preset `id`.
    #[must_use]
    pub fn has_console_preset(&self, id: &str) -> bool {
        presets::find(id).is_some() || self.console_presets.contains_key(id)
    }

    /// The colour of the light of the device at `address`, player `slot`: that
    /// player's own, else the device's, else a light bar's usual one.
    #[must_use]
    pub fn player_colour(&self, address: &str, slot: u8) -> [u8; 3] {
        let own = &self.settings.controllers.player_colours;
        let device = self.devices.get(address).map(|d| &d.color);
        own.get(&slot.to_string())
            .and_then(|colour| presets::rgb(colour))
            .or_else(|| device.and_then(|colour| presets::rgb(colour)))
            .unwrap_or_else(|| crate::profile::playstation::lightbar(slot))
    }

    /// The grips of a console's four controllers, where its preset has none
    /// of its own: the player's own colour, else that of the device always
    /// given this number, else the usual one. Never by who plays now: a
    /// console reads them only as its node is plugged in.
    #[must_use]
    pub fn grip_colours(&self) -> Vec<String> {
        let own = &self.settings.controllers.player_colours;
        let usual = presets::COLOURS.iter().zip(1..);
        usual
            .map(|(usual, player): (_, u8)| {
                let device = || {
                    let mut all = self.devices.values();
                    let given =
                        all.find(|d| d.player_on_consoles() == Some(player) && !d.color.is_empty());
                    given.map(|d| &d.color)
                };
                let own = own.get(&player.to_string()).or_else(device);
                own.map_or_else(|| (*usual).to_owned(), |own| own.to_ascii_lowercase())
            })
            .collect()
    }

    /// What node `serial` shows a console it's plugged into.
    #[must_use]
    pub fn console_options(&self, serial: &str) -> presets::Options {
        let preset = self.node_preset_options(serial);
        match self.console_own.get(serial) {
            Some(own) => own.over(preset),
            None => preset,
        }
    }

    /// What node `serial`'s console preset comes to, without the node's own
    /// changes.
    #[must_use]
    pub fn node_preset_options(&self, serial: &str) -> presets::Options {
        let id = self.node_console(serial);
        let preset = self.console_presets.get(id).cloned().unwrap_or_default();
        preset.options(id, &self.grip_colours())
    }

    /// The id of node `serial`'s console preset.
    #[must_use]
    pub fn node_console(&self, serial: &str) -> &str {
        self.console_nodes
            .get(serial)
            .filter(|id| self.has_console_preset(id))
            .map_or(presets::DEFAULT, String::as_str)
    }

    /// Gives node `serial` the console preset `id`. Its own changes were to
    /// the one it had, and go with that.
    pub fn set_node_console(&mut self, serial: &str, id: &str) {
        if id != self.node_console(serial) {
            self.console_own.remove(serial);
        }
        if id == presets::DEFAULT {
            self.console_nodes.remove(serial);
        } else {
            self.console_nodes.insert(serial.to_owned(), id.to_owned());
        }
    }

    /// Applies a patch to what node `serial` has other than in its console
    /// preset (a field set to `null` is as in that again); without one, all of
    /// it is.
    ///
    /// # Errors
    /// [`SettingsError`] if it's invalid; nothing changes then.
    pub fn patch_console_own(
        &mut self,
        serial: &str,
        patch: Option<&Value>,
    ) -> Result<(), SettingsError> {
        let mut next = ConsolePreset::default();
        if let Some(patch) = patch {
            let current = self.console_own.get(serial).cloned().unwrap_or_default();
            next = merged(&current, patch)?;
            next = next
                .checked_own(&self.node_preset_options(serial))
                .map_err(preset_error)?;
        }
        if next == ConsolePreset::default() {
            self.console_own.remove(serial);
        } else {
            self.console_own.insert(serial.to_owned(), next);
        }
        Ok(())
    }

    /// Applies a patch to a console preset, or adds one.
    ///
    /// # Errors
    /// [`SettingsError`] if it's invalid; nothing changes then.
    pub fn patch_console_preset(&mut self, id: &str, patch: &Value) -> Result<(), SettingsError> {
        let current = self.console_presets.get(id).cloned().unwrap_or_default();
        let next: ConsolePreset = merged(&current, patch)?;
        let grips = self.grip_colours();
        let next = next.checked(id, &grips).map_err(preset_error)?;
        let name = next.options(id, &grips).name.to_lowercase();
        let built_in = presets::BUILT_IN.iter().map(|b| b.id);
        let mut others = built_in
            .chain(self.console_presets.keys().map(String::as_str))
            .filter(|other| *other != id);
        let named = |other: &str| {
            let own = self.console_presets.get(other).cloned();
            own.unwrap_or_default()
                .options(other, &grips)
                .name
                .to_lowercase()
        };
        if others.any(|other| named(other) == name) {
            return Err(SettingsError::Value {
                field: "name".into(),
                problem: "another console preset has that name".into(),
            });
        }
        self.keep_console_preset(id, next);
        Ok(())
    }

    /// Puts a console preset's options back as in the built-in one.
    pub fn reset_console_preset(&mut self, id: &str) {
        if let Some(preset) = self.console_presets.get(id) {
            let next = preset.put_back();
            self.keep_console_preset(id, next);
        }
    }

    fn keep_console_preset(&mut self, id: &str, preset: ConsolePreset) {
        if preset == ConsolePreset::default() {
            self.console_presets.remove(id);
        } else {
            self.console_presets.insert(id.to_owned(), preset);
        }
    }

    /// Removes a console preset that was added; its nodes go on with the
    /// built-in one it was made from. Returns whether there was one.
    pub fn remove_console_preset(&mut self, id: &str) -> bool {
        let Some(preset) = self.console_presets.remove(id) else {
            return false;
        };
        for used in self.console_nodes.values_mut().filter(|used| *used == id) {
            used.clone_from(&preset.from);
        }
        true
    }

    /// Applies a patch to a quick switch, or adds one.
    ///
    /// # Errors
    /// [`SettingsError`] if it's invalid; nothing changes then.
    pub fn patch_quick_switch(&mut self, id: &str, patch: &Value) -> Result<(), SettingsError> {
        let current = self.quick_switches.get(id).cloned().unwrap_or_default();
        let next = merged(&current, patch)?.checked()?;
        self.quick_switches.insert(id.to_owned(), next);
        Ok(())
    }

    /// Forgets `address`: its settings and name (`own_name`, the name it
    /// gives, when the owner hasn't named it) are kept aside, or with
    /// `completely`, removed, and any kept from before too. Returns whether
    /// anything changed.
    pub fn forget_device(
        &mut self,
        address: &str,
        completely: bool,
        own_name: Option<&str>,
    ) -> bool {
        let settings = self.devices.remove(address);
        let before = self.played_before.remove(address);
        if completely {
            self.gradients.remove(address);
            return settings.is_some() | self.forgotten.remove(address).is_some();
        }
        let own_name = own_name.map(str::trim).filter(|n| !n.is_empty());
        let mut kept = match settings {
            Some(settings) => settings,
            None if own_name.is_some() => DeviceSettings::default(),
            None => return false,
        };
        if kept.name.is_none() {
            kept.name = own_name.map(|n| n.chars().take(64).collect());
        }
        // What an automation changed for now isn't kept: by the time it's
        // paired again nothing puts it back.
        if let Some(b) = before.filter(|b| self.automations_active.contains_key(&b.by)) {
            kept.computer = b.computer;
        }
        let mut backs = self.automations_active.values().flat_map(|a| &a.back);
        if let Some(back) =
            backs.find(|b| b.what == "buttons" && b.about == address && b.set == kept.buttons_now)
        {
            let there = back.was == NO_PROFILE || self.button_profiles.contains_key(&back.was);
            kept.buttons_now = if there {
                back.was.clone()
            } else {
                String::new()
            };
        }
        self.forgotten.insert(address.to_owned(), kept);
        true
    }

    /// A device paired again: its kept settings come back, without a
    /// player number another device has taken since. Returns whether
    /// anything changed.
    pub fn restore_device(&mut self, address: &str) -> bool {
        let Some(mut settings) = self.forgotten.remove(address) else {
            return false;
        };
        if self.devices.contains_key(address) {
            return true; // set again since: kept
        }
        if settings.player != "auto" && self.devices.values().any(|d| d.player == settings.player) {
            settings.player = "auto".into();
        }
        settings.player_on.retain(|computer, player| {
            let taken = |d: &DeviceSettings| d.player_at(computer) == player;
            player == "auto" || !self.devices.values().any(taken)
        });
        self.devices.insert(address.to_owned(), settings);
        true
    }

    /// Applies a patch to the global settings. Returns when it takes effect.
    ///
    /// # Errors
    /// [`SettingsError`] if the patch is invalid; nothing changes then.
    pub fn patch_settings(&mut self, patch: &Value) -> Result<Applies, SettingsError> {
        let mut patch = patch.clone();
        let given = patch.pointer_mut("/controllers/player_colours");
        let mut none = Vec::new();
        if let Some(Value::Object(colours)) = given {
            colours.retain(|player, colour| {
                if colour.is_null() {
                    none.push(player.clone()); // its own no longer
                }
                !colour.is_null()
            });
        }
        let mut next: Settings = merged(&self.settings, &patch)?;
        next.controllers
            .player_colours
            .retain(|player, _| !none.contains(player));
        next.check()?;
        self.settings = next;
        Ok(settings_applies(&patch))
    }

    /// The rules player slots are given by (`crate::players`): the
    /// `players` settings and each device's pinned slot.
    #[must_use]
    pub fn player_rules(&self, own_id: &str) -> crate::players::Rules {
        let p = &self.settings.players;
        // A number chosen for this computer comes before one for them all.
        let chosen: BTreeSet<&str> = self
            .devices
            .values()
            .filter_map(|d| d.player_on.get(own_id))
            .map(String::as_str)
            .collect();
        crate::players::Rules::from_settings(
            p.slots,
            &p.on_leave,
            &p.pinned_away,
            self.devices
                .iter()
                .filter(|(_, s)| {
                    s.player_on.contains_key(own_id) || !chosen.contains(s.player.as_str())
                })
                .map(|(address, s)| (address.as_str(), s.player_at(own_id))),
        )
    }

    /// The name shown for a node.
    #[must_use]
    pub fn node_name(&self, serial: &str) -> Option<String> {
        self.nodes.get(serial).and_then(|n| n.name.clone())
    }

    /// `wanted`, or the first of `wanted 2`, `wanted 3`… that no node has.
    #[must_use]
    pub fn free_node_name(&self, wanted: &str) -> String {
        let taken = |name: &str| self.nodes.values().any(|n| n.name.as_deref() == Some(name));
        let mut name = wanted.to_owned();
        let mut number = 2;
        while taken(&name) {
            name = format!("{wanted} {number}");
            number += 1;
        }
        name
    }

    /// Whether the owner wants a node's Bluetooth on: its own setting, or
    /// while a node is soloing, whether it's that one.
    #[must_use]
    pub fn node_bluetooth(&self, serial: &str) -> bool {
        if self.solo.is_empty() {
            self.node_bluetooth_set(serial)
        } else {
            self.solo == serial
        }
    }

    /// A node's own Bluetooth setting (on unless it was turned off).
    #[must_use]
    pub fn node_bluetooth_set(&self, serial: &str) -> bool {
        self.nodes.get(serial).is_none_or(|n| n.bluetooth)
    }

    /// Notes whether the owner wants a node's Bluetooth on; no node solos
    /// any more. A node left with only defaults is dropped from the file.
    pub fn set_node_bluetooth(&mut self, serial: &str, enabled: bool) {
        self.solo.clear();
        let node = self.nodes.entry(serial.to_owned()).or_default();
        node.bluetooth = enabled;
        if *node == NodeSettings::default() {
            self.nodes.remove(serial);
        }
    }

    /// Sets a node's room name; `None` or blank goes back to the default.
    pub fn set_node_name(&mut self, serial: &str, name: Option<&str>) {
        let name = name.map(str::trim).filter(|n| !n.is_empty());
        self.nodes.entry(serial.to_owned()).or_default().name = name.map(str::to_owned);
        self.drop_default_node(serial);
    }

    /// Sets a node's signal correction, dB.
    pub fn set_node_signal_offset(&mut self, serial: &str, offset: i8) {
        self.nodes
            .entry(serial.to_owned())
            .or_default()
            .signal_offset_db = offset;
        self.drop_default_node(serial);
    }

    /// Sets node `serial`'s home server (clusters; `None`: any server).
    pub fn set_node_home(&mut self, serial: &str, home: Option<&str>) {
        self.nodes.entry(serial.to_owned()).or_default().home = home.map(str::to_owned);
        self.drop_default_node(serial);
    }

    /// Puts node `serial` in `room` (an id), or in none.
    pub fn set_node_room(&mut self, serial: &str, room: Option<&str>) {
        self.nodes.entry(serial.to_owned()).or_default().room = room.map(str::to_owned);
        self.drop_default_node(serial);
    }

    fn drop_default_node(&mut self, serial: &str) {
        if self.nodes.get(serial) == Some(&NodeSettings::default()) {
            self.nodes.remove(serial);
        }
    }

    /// Devices to pass through as they are: `VID:PID` pairs from the
    /// advanced settings. Entries that don't parse are skipped (they were
    /// checked on the way in).
    #[must_use]
    pub fn passthrough_ids(&self) -> Vec<(u16, u16)> {
        self.settings
            .advanced
            .passthrough
            .iter()
            .filter_map(|text| parse_ids(text))
            .collect()
    }
}

/// A `VID:PID` pair in hex, such as `2dc8:6006`.
#[must_use]
pub fn parse_ids(text: &str) -> Option<(u16, u16)> {
    let (vendor, product) = text.trim().split_once(':')?;
    Some((
        u16::from_str_radix(vendor, 16).ok()?,
        u16::from_str_radix(product, 16).ok()?,
    ))
}

// =============================================================================
// Helpers
// =============================================================================

/// `current` with `patch` merged in (objects field by field, anything else
/// replaced), read back as `T`: unknown fields and wrong types are refused.
pub fn merged<T: Serialize + for<'de> Deserialize<'de>>(
    current: &T,
    patch: &Value,
) -> Result<T, SettingsError> {
    if !patch.is_object() {
        return Err(SettingsError::Shape("expected an object".into()));
    }
    let mut value =
        serde_json::to_value(current).map_err(|e| SettingsError::Shape(e.to_string()))?;
    merge(&mut value, patch);
    serde_json::from_value(value).map_err(|e| SettingsError::Shape(e.to_string()))
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde's skip_serializing_if takes a reference
fn is_false(value: &bool) -> bool {
    !*value
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference
fn is_true(value: &bool) -> bool {
    *value
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde's skip_serializing_if takes a reference
fn is_zero(value: &i8) -> bool {
    *value == 0
}

#[allow(clippy::ptr_arg)] // serde's skip_serializing_if takes a reference to the field
fn is_default_computer(value: &String) -> bool {
    value == crate::computer_id::DEFAULT
}

#[allow(clippy::ptr_arg)] // serde's skip_serializing_if takes a reference to the field
fn is_default_choice(value: &String) -> bool {
    value == "default"
}

#[allow(clippy::ptr_arg)] // serde's skip_serializing_if passes &String
fn is_auto(value: &String) -> bool {
    value == "auto"
}

impl Roaming {
    /// Node setting 0x0E: the kinds of device that may move
    /// (`crate::hid_kind::Kind::bit`).
    #[must_use]
    pub fn handoff_kinds(&self) -> u8 {
        u8::from(self.handoff_mice)
            | u8::from(self.handoff_keyboards) << 1
            | u8::from(self.handoff_controllers) << 2
            | u8::from(self.handoff_other) << 3
    }
}

impl Config {
    /// Devices whose own `handoff` isn't `default`, by address, with
    /// their choice: what `HANDOFF_OVERRIDES` carries.
    #[must_use]
    pub fn handoff_choices(&self) -> Vec<(String, crate::hid_kind::Choice)> {
        self.devices
            .iter()
            .filter_map(|(address, d)| {
                crate::hid_kind::Choice::from_setting(&d.handoff)
                    .filter(|c| *c != crate::hid_kind::Choice::Default)
                    .map(|c| (address.clone(), c))
            })
            .collect()
    }
}

/// Checks a computer setting: one of `named` or a computer id.
fn computer_choice(field: &str, value: &str, named: &str) -> Result<(), SettingsError> {
    if value == named || crate::computer_id::is_computer_id(value) {
        Ok(())
    } else {
        Err(SettingsError::Value {
            field: field.into(),
            problem: format!("must be \"{named}\" or a computer's id"),
        })
    }
}

impl Config {
    /// A computer was removed: devices that played there follow the
    /// default again, and a default that was it is this computer again.
    /// Returns whether anything changed.
    pub fn forget_computer(&mut self, id: &str) -> bool {
        let mut changed = false;
        if self.settings.computers.default == id {
            self.settings.computers.default = crate::computer_id::THIS.into();
            changed = true;
        }
        for settings in self.devices.values_mut() {
            if settings.computer == id {
                settings.computer = crate::computer_id::DEFAULT.into();
                changed = true;
            }
            changed |= settings.buttons_on.remove(id).is_some();
            changed |= settings.player_on.remove(id).is_some();
        }
        for switch in self.quick_switches.values_mut() {
            let before = switch.computers.len();
            switch.computers.retain(|c| c != id);
            changed |= switch.computers.len() != before;
        }
        let listed = &mut self.settings.quick_popup.computers;
        let before = listed.len();
        listed.retain(|c| c != id);
        changed |= listed.len() != before;
        changed |= self.server_rooms.remove(id).is_some();
        changed |= self.moved_away.remove(id).is_some();
        changed |= self.server_cards.remove(id).is_some();
        self.played_before.retain(|_, b| b.computer != id);
        for active in self.automations_active.values_mut() {
            active.back.retain(|b| b.about != id && b.pc != id);
        }
        for automation in self.automations.values_mut() {
            changed |= automation.forget_pc(id);
        }
        for room in self.rooms.values_mut().filter(|r| r.pc == id) {
            room.pc.clear();
            changed = true;
        }
        changed
    }
}

impl Config {
    /// `computer` plays no devices from now on: those set to play there
    /// follow the default, and a default that was it is `instead`. Both as
    /// settings name them.
    /// What it changed: [`Self::play_again_on`] undoes it.
    pub fn stop_playing_on(&mut self, computer: &str, instead: &str) -> MovedAway {
        let mut moved = MovedAway::default();
        if self.settings.computers.default == computer {
            instead.clone_into(&mut self.settings.computers.default);
            instead.clone_into(&mut moved.default_to);
        }
        for (address, settings) in &mut self.devices {
            if settings.computer == computer {
                settings.computer = crate::computer_id::DEFAULT.into();
                moved.devices.push(address.clone());
            }
        }
        moved
    }

    /// Whether the device at `address` still follows the default, where
    /// [`Self::stop_playing_on`] left it.
    #[must_use]
    pub fn still_away(&self, address: &str) -> bool {
        self.devices
            .get(address)
            .is_some_and(|d| d.computer == crate::computer_id::DEFAULT)
    }

    /// Has what `moved` away from `computer` play there again, but for
    /// what was set otherwise since. `default_now`: the server's id the
    /// default stands for.
    pub fn play_again_on(&mut self, computer: &str, moved: &MovedAway, default_now: &str) {
        for address in &moved.devices {
            if self.still_away(address) {
                if let Some(settings) = self.devices.get_mut(address) {
                    computer.clone_into(&mut settings.computer);
                }
            }
        }
        if !moved.default_to.is_empty() && moved.default_to == default_now {
            computer.clone_into(&mut self.settings.computers.default);
        }
    }
}

impl Config {
    /// Drops everything kept for node `serial` (a removed node): its
    /// settings entry, and the Pair page's choice of it. Whether anything
    /// was kept.
    pub fn forget_node(&mut self, serial: &str) -> bool {
        let mut changed = self.nodes.remove(serial).is_some();
        changed |= self.node_looks.remove(serial).is_some();
        if !serial.is_empty() && self.solo == serial {
            self.solo.clear();
            changed = true;
        }
        if self.settings.pairing.search_node == serial {
            self.settings.pairing.search_node.clear();
            changed = true;
        }
        changed
    }
}

/// What [`ConsolePreset::checked`] says is wrong.
fn preset_error((field, problem): (&'static str, &'static str)) -> SettingsError {
    SettingsError::Value {
        field: field.into(),
        problem: problem.into(),
    }
}

fn merge(target: &mut Value, patch: &Value) {
    match (target, patch) {
        (Value::Object(target), Value::Object(patch)) => {
            for (key, value) in patch {
                match target.get_mut(key) {
                    Some(slot) if value.is_object() => merge(slot, value),
                    _ => {
                        target.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        (target, patch) => *target = patch.clone(),
    }
}

fn one_of(field: &str, value: &str, allowed: &[&str]) -> Result<(), SettingsError> {
    if allowed.contains(&value) {
        Ok(())
    } else {
        Err(SettingsError::Value {
            field: field.into(),
            problem: format!("must be one of {}", allowed.join(", ")),
        })
    }
}

fn within<T: PartialOrd + std::fmt::Display>(
    field: &str,
    value: T,
    low: T,
    high: T,
) -> Result<(), SettingsError> {
    if value >= low && value <= high {
        Ok(())
    } else {
        Err(SettingsError::Value {
            field: field.into(),
            problem: format!("must be from {low} to {high}"),
        })
    }
}

/// Checks that the USB/IP port, the window's two and the nodes' port are
/// all different: two servers can't share one.
fn ports_apart(usbip: u16, window: u16, nodes: u16) -> Result<(), SettingsError> {
    let lan = window.saturating_add(1);
    let clash = |field: &str, problem: String| {
        Err(SettingsError::Value {
            field: field.into(),
            problem,
        })
    };
    if usbip == window || usbip == lan {
        return clash(
            "advanced.usbip_port",
            format!("must differ from the window's ports ({window} and {lan})"),
        );
    }
    if usbip == nodes {
        return clash(
            "advanced.usbip_port",
            format!("must differ from the port nodes connect to ({nodes})"),
        );
    }
    if window == nodes || lan == nodes {
        return clash(
            "advanced.window_port",
            format!("it and the next port must differ from the port nodes connect to ({nodes})"),
        );
    }
    Ok(())
}

const PRESENTATIONS: &[&str] = &["native", "xbox360", "passthrough"];
const PLAYERS: &[&str] = &["auto", "1", "2", "3", "4", "5", "6", "7", "8"];

impl Settings {
    fn check(&self) -> Result<(), SettingsError> {
        let g = &self.general;
        one_of(
            "general.open_on_start",
            &g.open_on_start,
            &["always", "first_run", "never"],
        )?;
        one_of("general.window", &g.window, &["app", "browser"])?;
        one_of("general.theme", &g.theme, &["dark", "light", "system"])?;
        let c = &self.controllers;
        one_of("controllers.presentation", &c.presentation, PRESENTATIONS)?;
        one_of(
            "controllers.nintendo_layout",
            &c.nintendo_layout,
            &["position", "label"],
        )?;
        one_of(
            "controllers.console_layout",
            &c.console_layout,
            &[SAME_LAYOUT, "position", "label"],
        )?;
        one_of("controllers.joycon", &c.joycon, &["pair", "single"])?;
        within("controllers.deadzone", c.deadzone, 0, 30)?;
        within("controllers.rumble", c.rumble, 0, 100)?;
        within("controllers.battery_warning", c.battery_warning, 0, 50)?;
        within("controllers.idle_minutes", c.idle_minutes, 0, 120)?;
        c.touchpad.check()?;
        for (player, colour) in &c.player_colours {
            if player == "auto"
                || !PLAYERS.contains(&player.as_str())
                || presets::rgb(colour).is_none()
            {
                return Err(SettingsError::Value {
                    field: "controllers.player_colours".into(),
                    problem: "must be colours such as #0089eb for players 1 to 8".into(),
                });
            }
        }
        let popup = &self.quick_popup;
        one_of(
            "quick_popup.show_on",
            &popup.show_on,
            &["all", "ends", "from", "to", "list", "off"],
        )?;
        one_of(
            "quick_popup.corner",
            &popup.corner,
            &[
                "top",
                "bottom",
                "top_left",
                "top_right",
                "bottom_left",
                "bottom_right",
            ],
        )?;
        let known = |id: &String| crate::computer_id::is_computer_id(id);
        if popup.computers.len() > MAX_SWITCH_COMPUTERS || !popup.computers.iter().all(known) {
            return Err(SettingsError::Value {
                field: "quick_popup.computers".into(),
                problem: "must be computers of the cluster".into(),
            });
        }
        let p = &self.players;
        within("players.slots", p.slots, 1, 8)?;
        one_of("players.on_leave", &p.on_leave, &["keep", "close"])?;
        one_of("players.pinned_away", &p.pinned_away, &["hold", "lend"])?;
        let pairing = &self.pairing;
        within("pairing.scan_seconds", pairing.scan_seconds, 5, 120)?;
        one_of("pairing.unknown", &pairing.unknown, &["refuse", "ask"])?;
        if !(pairing.search_node.is_empty()
            || (pairing.search_node.len() <= 32
                && pairing
                    .search_node
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric())))
        {
            return Err(SettingsError::Value {
                field: "pairing.search_node".into(),
                problem: "a node serial, or empty for every node".into(),
            });
        }
        let r = &self.roaming;
        within("roaming.window_ms", r.window_ms, 50, 500)?;
        within("roaming.weak_wait_ms", r.weak_wait_ms, 0, 3000)?;
        within("roaming.weak_wait_dbm", r.weak_wait_dbm, -100, -40)?;
        within("roaming.margin_db", r.margin_db, 0, 20)?;
        within("roaming.weak_dbm", r.weak_dbm, -127, 0)?;
        within("roaming.check_ms", r.check_ms, 250, 10_000)?;
        within("roaming.deny_s", r.deny_s, 1, 255)?;
        within("roaming.handoff_dbm", r.handoff_dbm, -127, -1)?;
        within("roaming.handoff_s", r.handoff_s, 1, 60)?;
        within("roaming.handoff_cooldown_s", r.handoff_cooldown_s, 1, 255)?;
        within("roaming.grace_s", r.grace_s, 0, 30)?;
        within(
            "roaming.wired_controllers_dbm",
            r.wired_controllers_dbm,
            -100,
            -30,
        )?;
        within("roaming.wired_mice_dbm", r.wired_mice_dbm, -100, -30)?;
        within(
            "roaming.wired_keyboards_dbm",
            r.wired_keyboards_dbm,
            -100,
            -30,
        )?;
        within("roaming.wired_other_dbm", r.wired_other_dbm, -100, -30)?;
        let n = &self.network;
        one_of("network.discovery", &n.discovery, &["mdns", "manual"])?;
        within("network.port", n.port, 1024, 65_535)?;
        within("network.keep_devices_s", n.keep_devices_s, 0, 120)?;
        within("network.latency_warn_ms", n.latency_warn_ms, 1, 1000)?;
        computer_choice(
            "computers.default",
            &self.computers.default,
            crate::computer_id::THIS,
        )?;
        one_of(
            "computers.when_away",
            &self.computers.when_away,
            &["fallback", "wait"],
        )?;
        let a = &self.advanced;
        // usbip-win2 takes 1024-65535; the window needs the next port too.
        within("advanced.usbip_port", a.usbip_port, 1024, 65_535)?;
        within("advanced.window_port", a.window_port, 1024, 65_534)?;
        ports_apart(a.usbip_port, a.window_port, n.port)?;
        if let Some(bad) = a.passthrough.iter().find(|t| parse_ids(t).is_none()) {
            return Err(SettingsError::Value {
                field: "advanced.passthrough".into(),
                problem: format!("\"{bad}\" isn't VID:PID in hex, such as 054C:0CE6"),
            });
        }
        one_of(
            "advanced.log_detail",
            &a.log_detail,
            &["normal", "detailed"],
        )?;
        within("advanced.keep_logs_days", a.keep_logs_days, 0, 365)?;
        self.mqtt.check()?;
        self.access.oidc.check()?;
        self.access.ldap.check()?;
        self.access.roles.check()?;
        one_of(
            "general.update_channel",
            &self.general.update_channel,
            &[crate::updates::RELEASE_CHANNEL, crate::updates::DEV_CHANNEL],
        )?;
        if !crate::updates::url_ok(&a.update_url) {
            return Err(SettingsError::Value {
                field: "advanced.update_url".into(),
                problem: "must be empty or an https:// address".into(),
            });
        }
        if !crate::updates::url_ok(&a.progress_url) {
            return Err(SettingsError::Value {
                field: "advanced.progress_url".into(),
                problem: "must be empty or an https:// address".into(),
            });
        }
        if a.firmware_file.len() > 1024 || a.firmware_file.contains('\0') {
            return Err(SettingsError::Value {
                field: "advanced.firmware_file".into(),
                problem: "must be a file path, at most 1024 bytes".into(),
            });
        }
        if a.window_files.len() > 1024 || a.window_files.contains('\0') {
            return Err(SettingsError::Value {
                field: "advanced.window_files".into(),
                problem: "must be a folder's path, at most 1024 bytes".into(),
            });
        }
        Ok(())
    }
}

impl ButtonProfile {
    /// Itself, if it's valid, without the buttons that do their own work.
    fn checked(mut self) -> Result<Self, SettingsError> {
        let bad = |field: &str, problem: &str| SettingsError::Value {
            field: field.into(),
            problem: problem.into(),
        };
        self.name = self.name.trim().to_owned();
        if self.name.is_empty()
            || self.name.chars().count() > 64
            || self.name.chars().any(char::is_control)
        {
            return Err(bad("name", "must be 1 to 64 characters"));
        }
        let known = |(from, to): (&String, &String)| remap::is_button(from) && remap::is_target(to);
        if !self.buttons.iter().all(known) {
            return Err(bad("buttons", "must be buttons such as A, LB or Up"));
        }
        self.buttons.retain(|from, to| from != to);
        for (button, rate) in &self.turbo {
            if !remap::is_button(button) || !actions::TURBO_RATES.contains(rate) {
                return Err(bad("turbo", "must be 2 to 20 presses a second"));
            }
            if self.macros.contains_key(button) {
                return Err(bad("turbo", "a button with a macro can't be turbo too"));
            }
        }
        for (button, steps) in &self.macros {
            let fits = |s: &MacroStep| {
                !s.buttons.is_empty()
                    && s.buttons.iter().all(|b| remap::is_button(b))
                    && actions::HOLD_MS.contains(&s.hold)
                    && s.wait <= actions::MAX_WAIT_MS
            };
            if !remap::is_button(button) || steps.is_empty() || steps.len() > actions::MAX_STEPS {
                return Err(bad("macros", "must be a button with 1 to 32 steps"));
            }
            if !steps.iter().all(fits) {
                return Err(bad(
                    "macros",
                    "each step needs a button, held for 20 to 5000 ms, and a wait of at most 5000 ms",
                ));
            }
        }
        Ok(self)
    }
}

impl DeviceSettings {
    /// Checks the settings of the device at `address`.
    fn check(&self, address: &str) -> Result<(), SettingsError> {
        if let Some(name) = &self.name {
            if name.chars().count() > 64 || name.chars().any(char::is_control) {
                return Err(SettingsError::Value {
                    field: "name".into(),
                    problem: "must be at most 64 characters, without control characters".into(),
                });
            }
        }
        one_of("presentation", &self.presentation, PRESENTATIONS)?;
        one_of("player", &self.player, PLAYERS)?;
        one_of("joycon", &self.joycon, &["pair", "single"])?;
        if let Some(deadzone) = self.deadzone {
            within("deadzone", deadzone, 0, 30)?;
        }
        if let Some(rumble) = self.rumble {
            within("rumble", rumble, 0, 100)?;
        }
        if let Some(idle) = self.idle_minutes {
            within("idle_minutes", idle, 0, 120)?;
        }
        if let Some(does) = &self.touchpad {
            one_of("touchpad", does, TOUCHPAD_USES_COMPUTER)?;
        }
        if let Some(does) = &self.touchpad_console {
            one_of("touchpad_console", does, TOUCHPAD_USES)?;
        }
        self.touchpad_over(&Touchpad::default()).check()?;
        if let Some(layout) = &self.nintendo_layout {
            one_of("nintendo_layout", layout, &["position", "label"])?;
        }
        if let Some(warning) = self.battery_warning {
            within("battery_warning", warning, 0, 50)?;
        }
        if self.computer != crate::computer_id::THIS
            && crate::console::node_of(&self.computer).is_none()
        {
            computer_choice("computer", &self.computer, crate::computer_id::DEFAULT)?;
        }
        one_of("handoff", &self.handoff, &["default", "always", "never"])?;
        for computer in self.buttons_on.keys() {
            computer_choice("buttons_on", computer, "")?;
        }
        for (computer, player) in &self.player_on {
            computer_choice("player_on", computer, "")?;
            one_of("player_on", player, PLAYERS)?;
        }
        if self.icon != "auto" && device_icon_mdi(&self.icon).is_none() {
            return Err(SettingsError::Value {
                field: "icon".into(),
                problem: "must be auto or one of the icons the window offers".into(),
            });
        }
        if !self.color.is_empty() && !crate::looks::is_color(&self.color) {
            return Err(SettingsError::Value {
                field: "color".into(),
                problem: "must be empty or a colour such as #3b82f6".into(),
            });
        }
        let partner = &self.joycon_partner;
        if !partner.is_empty() && crate::hex::parse_address(partner).is_none() {
            return Err(SettingsError::Value {
                field: "joycon_partner".into(),
                problem:
                    "must be empty (automatic) or a Bluetooth address, such as 58:2F:40:00:00:D3"
                        .into(),
            });
        }
        if !partner.is_empty() && partner.eq_ignore_ascii_case(address) {
            return Err(SettingsError::Value {
                field: "joycon_partner".into(),
                problem: "can't be the Joy-Con itself".into(),
            });
        }
        Ok(())
    }
}

impl DeviceSettings {
    /// The player number it has on `computer`: `auto`, or `1` to `8`.
    #[must_use]
    pub fn player_at(&self, computer: &str) -> &str {
        self.player_on.get(computer).unwrap_or(&self.player)
    }

    /// The player number it has on consoles, if it was given one: the one for
    /// every PC, else the lowest it has on any. The same on every server, as a
    /// console's node can go from one to another.
    #[must_use]
    pub fn player_on_consoles(&self) -> Option<u8> {
        let own = self.player_on.values().filter_map(|n| n.parse().ok()).min();
        self.player.parse().ok().or(own)
    }
}

impl QuickSwitch {
    /// Itself with addresses in capitals and its buttons sorted, once
    /// everything in it is allowed.
    ///
    /// # Errors
    /// [`SettingsError::Value`] for the first thing that isn't.
    fn checked(mut self) -> Result<Self, SettingsError> {
        let address = |field: &str, text: &str| {
            crate::hex::parse_address(text).ok_or_else(|| {
                problem(
                    field,
                    "must be Bluetooth addresses, such as 58:2F:40:00:00:D3",
                )
            })
        };
        self.name = self.name.trim().to_owned();
        if self.name.is_empty()
            || self.name.chars().count() > 64
            || self.name.chars().any(char::is_control)
        {
            return Err(problem(
                "name",
                "must be 1 to 64 characters, without control characters",
            ));
        }
        let all = |field: &str, list: &[String]| {
            list.iter()
                .map(|d| address(field, d))
                .collect::<Result<Vec<_>, _>>()
        };
        let kind = |field: &str, text: &str| match text.parse::<Rule>() {
            Ok(rule) => Ok(rule.to_string()),
            Err(()) => Err(problem(
                field,
                "must be a type, model, console or maker, such as console:playstation",
            )),
        };
        // Pressed on one device, or on any of a kind.
        if self.device_match.is_empty() {
            self.device = address("device", &self.device)?;
            few("device_except", &self.device_except, 0, 0)?;
        } else {
            self.device_match = kind("device_match", &self.device_match)?;
            self.device_except = all("device_except", &self.device_except)?;
            few("device_except", &self.device_except, 0, MAX_EXCEPT)?;
            if !self.device.is_empty() {
                return Err(problem("device", "must be empty with device_match"));
            }
        }
        // Moves devices of a list, all of a kind, or the one pressed on.
        self.devices = all("devices", &self.devices)?;
        if self.devices_match.is_empty() {
            let least = usize::from(self.device_match.is_empty());
            few("devices", &self.devices, least, MAX_SWITCHED)?;
            few("devices_except", &self.devices_except, 0, 0)?;
        } else {
            self.devices_match = kind("devices_match", &self.devices_match)?;
            self.devices_except = all("devices_except", &self.devices_except)?;
            few("devices_except", &self.devices_except, 0, MAX_EXCEPT)?;
            few("devices", &self.devices, 0, 0)?;
        }
        few("buttons", &self.buttons, 1, MAX_BUTTONS)?;
        if self.held().len() != self.buttons.len() {
            return Err(problem("buttons", "has one Blueteeth doesn't know"));
        }
        self.buttons = self.held().iter().map(ToString::to_string).collect();
        within("hold_ms", self.hold_ms, 0, MAX_HOLD_MS)?;
        if !self.computers.is_empty() {
            few("computers", &self.computers, 2, MAX_SWITCH_COMPUTERS)?;
        }
        for id in &self.computers {
            if !crate::computer_id::is_computer_id(id) && crate::console::node_of(id).is_none() {
                return Err(problem("computers", "must be computers' ids"));
            }
        }
        if !self.room.is_empty() {
            if self.room != ROOM_HERE && !crate::id::valid_id(&self.room) {
                return Err(problem("room", "must be a room's id, or here"));
            }
            few("computers", &self.computers, 0, 0)?;
        }
        Ok(self)
    }

    /// Whether it can be used. One put together from two servers' changes
    /// (removed on one, edited on the other) can lack parts.
    #[must_use]
    pub fn complete(&self) -> bool {
        self.clone().checked().is_ok_and(|checked| checked == *self)
    }

    /// Whether its buttons are looked for on the device at `address`.
    #[must_use]
    pub fn pressed_on(&self, address: &str, traits: &Traits) -> bool {
        if self.device_match.is_empty() {
            return self.device == address;
        }
        of_kind(&self.device_match, &self.device_except, address, traits)
    }

    /// Whether the device at `address` is of the kind it moves.
    #[must_use]
    pub fn moves_kind(&self, address: &str, traits: &Traits) -> bool {
        of_kind(&self.devices_match, &self.devices_except, address, traits)
    }

    /// Its buttons, without any this version doesn't know.
    #[must_use]
    pub fn held(&self) -> crate::quick_switch::Held {
        self.buttons.iter().filter_map(|b| b.parse().ok()).collect()
    }
}

/// Whether the device at `address` is of the kind `rule` says, and not left
/// out.
fn of_kind(rule: &str, except: &[String], address: &str, traits: &Traits) -> bool {
    let rule = rule.parse::<Rule>();
    rule.is_ok_and(|rule| rule.matches(traits)) && !except.iter().any(|a| a == address)
}

fn problem(field: &str, problem: impl Into<String>) -> SettingsError {
    SettingsError::Value {
        field: field.into(),
        problem: problem.into(),
    }
}

/// `list` has from `low` to `high` entries, each once.
fn few(field: &str, list: &[String], low: usize, high: usize) -> Result<(), SettingsError> {
    if !(low..=high).contains(&list.len()) {
        return Err(problem(field, format!("must have {low} to {high}")));
    }
    let different: std::collections::BTreeSet<&String> = list.iter().collect();
    if different.len() != list.len() {
        return Err(problem(field, "has the same one twice"));
    }
    Ok(())
}

/// The general settings are used at once, or by the tray icon when it next
/// needs them; who may sign in, and whether the window needs the tray icon,
/// apply from the next request; Wi-Fi nodes and their port within the
/// service's 2-second check (the listener starts, stops or moves; a node on
/// USB gets the new port at its next plug-in); the default presentation,
/// Joy-Con mode and pass-through list apply at once (connected devices they
/// change are unplugged and plugged in again, in Windows); the player
/// settings move players between slots at once; the BOOTSEL and unknown
/// device settings reach the nodes at once, and the next scan takes the
/// others; the controller tuning (dead
/// zone, rumble, face buttons, idle), log detail and retention and the
/// latency warning apply at once; where devices play and what happens while
/// their computer is away apply at once (devices move between computers);
/// report reading is used when a device
/// next connects; the USB/IP and window ports when the service next starts;
/// the rest isn't used yet.
fn settings_applies(patch: &Value) -> Applies {
    let mut used_now = true;
    let mut used_at_connect = false;
    let mut at_restart = false;
    if let Some(sections) = patch.as_object() {
        for (section, fields) in sections {
            for field in fields.as_object().map(|f| f.keys()).into_iter().flatten() {
                match (section.as_str(), field.as_str()) {
                    ("general" | "access" | "mqtt", _)
                    | (
                        "advanced",
                        "update_url" | "tray_only" | "window_files" | "developer" | "progress_url",
                    )
                    | (
                        "network",
                        "wifi_nodes" | "port" | "discovery" | "lan_window" | "quiet_wifi"
                        | "only_local" | "allow_subnets" | "block_subnets" | "rebalance",
                    )
                    | (
                        "roaming",
                        "by_signal"
                        | "window_ms"
                        | "weak_wait_ms"
                        | "weak_wait_dbm"
                        | "margin_db"
                        | "prefer_last"
                        | "weak_dbm"
                        | "deny_s"
                        | "handoff"
                        | "handoff_dbm"
                        | "handoff_s"
                        | "handoff_cooldown_s"
                        | "handoff_mice"
                        | "handoff_keyboards"
                        | "handoff_controllers"
                        | "handoff_other"
                        | "wired_controllers"
                        | "wired_controllers_dbm"
                        | "wired_mice"
                        | "wired_mice_dbm"
                        | "wired_keyboards"
                        | "wired_keyboards_dbm"
                        | "wired_other"
                        | "wired_other_dbm"
                        | "grace_s",
                    )
                    | ("advanced", "firmware_file" | "passthrough")
                    | (
                        "controllers",
                        "presentation" | "joycon" | "deadzone" | "rumble" | "nintendo_layout"
                        | "idle_minutes" | "battery_warning" | "player_colours" | "touchpad",
                    )
                    | ("advanced", "log_detail" | "keep_logs_days")
                    | ("network", "latency_warn_ms")
                    | ("players", "slots" | "on_leave" | "pinned_away")
                    | ("pairing" | "quick_popup", _)
                    | ("computers", "default" | "when_away") => {}
                    ("advanced", "read_reports") => used_at_connect = true,
                    ("advanced", "usbip_port" | "window_port") => at_restart = true,
                    _ => used_now = false,
                }
            }
        }
    }
    if !used_now {
        Applies::Stored
    } else if at_restart {
        Applies::Restart
    } else if used_at_connect {
        Applies::Conn
    } else {
        Applies::Now
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    #[test]
    fn notifications_are_off_by_kind_and_a_word_from_before_reads_as_off() {
        assert_eq!(
            Settings::default().general.notifications,
            Notifications::default()
        );
        assert!(!Notifications::default().on);
        let old: Config = toml::from_str("[general]\nnotifications = \"connections\"\n").unwrap();
        assert_eq!(old.settings.general.notifications, Notifications::default());
        let new: Config =
            toml::from_str("[general.notifications]\non = true\nbattery = true\n").unwrap();
        let n = new.settings.general.notifications;
        assert!(n.on && n.battery && !n.connections);
        assert!(toml::from_str::<Config>("[general.notifications]\nloud = true\n").is_err());
    }
    use serde_json::json;
    use std::fs;

    #[test]
    fn defaults_survive_a_round_trip_through_toml() {
        let mut config = Config::default();
        config
            .devices
            .insert("AA:BB:CC:DD:EE:FF".into(), DeviceSettings::default());
        config.nodes.insert(
            "2307".into(),
            NodeSettings {
                name: Some("Living room".into()),
                bluetooth: true,
                signal_offset_db: -6,
                home: Some("RC0000000000000B".into()),
                room: Some("0000000a".into()),
            },
        );
        config.nodes.insert(
            "2308".into(),
            NodeSettings {
                name: None,
                bluetooth: false,
                signal_offset_db: 0,
                home: None,
                room: None,
            },
        );
        let text = toml::to_string_pretty(&config).unwrap();
        assert_eq!(Config::from_toml(&text).unwrap(), config);
    }

    #[test]
    fn soloing_a_node_overrides_the_others_until_one_is_switched() {
        let mut config = Config::default();
        config.set_node_bluetooth("A", false);
        let on = |c: &Config| ["A", "B", "C"].map(|n| c.node_bluetooth(n));
        config.solo = "A".into();
        assert_eq!(on(&config), [true, false, false]);
        config.solo = "B".into();
        assert_eq!(on(&config), [false, true, false], "one at a time");
        let text = toml::to_string_pretty(&config).unwrap();
        assert_eq!(Config::from_toml(&text).unwrap(), config);
        let mut ended = config.clone();
        ended.solo.clear();
        assert_eq!(on(&ended), [false, true, true], "as before the first");
        config.set_node_bluetooth("C", false);
        assert_eq!(on(&config), [false, true, false], "that, and C is off");
        assert!(config.solo.is_empty());
        config.solo = "B".into();
        assert!(config.forget_node("B"));
        assert!(config.node_bluetooth("D"), "its node is gone");
    }

    #[test]
    fn node_bluetooth_is_on_unless_turned_off() {
        let mut config = Config::default();
        assert!(config.node_bluetooth("N1"));
        config.set_node_bluetooth("N1", false);
        assert!(!config.node_bluetooth("N1"));
        let text = toml::to_string_pretty(&config).unwrap();
        assert!(text.contains("bluetooth = false"), "{text}");
        assert!(!Config::from_toml(&text).unwrap().node_bluetooth("N1"));
        config.set_node_bluetooth("N1", true);
        assert!(config.nodes.is_empty(), "nothing left to keep");
        assert!(!toml::to_string_pretty(&config)
            .unwrap()
            .contains("bluetooth"));

        config.nodes.insert(
            "N2".into(),
            NodeSettings {
                name: Some("Hall".into()),
                ..NodeSettings::default()
            },
        );
        config.set_node_bluetooth("N2", false);
        config.set_node_bluetooth("N2", true);
        assert_eq!(config.node_name("N2").as_deref(), Some("Hall"), "name kept");
        let old = Config::from_toml("[nodes.N3]\nname = \"Den\"\n").unwrap();
        assert!(old.node_bluetooth("N3"), "files from before default to on");
    }

    #[test]
    fn node_names_and_corrections_are_kept_and_dropped_when_default() {
        let mut config = Config::default();
        config.set_node_name("N1", Some("  Kitchen "));
        config.set_node_signal_offset("N1", 4);
        assert_eq!(config.node_name("N1").as_deref(), Some("Kitchen"));
        let text = toml::to_string_pretty(&config).unwrap();
        assert!(text.contains("signal_offset_db = 4"), "{text}");
        assert_eq!(Config::from_toml(&text).unwrap(), config);
        config.set_node_name("N1", Some(" "));
        assert_eq!(config.node_name("N1"), None);
        config.set_node_signal_offset("N1", 0);
        assert!(config.nodes.is_empty(), "nothing left to keep");
    }

    #[test]
    fn a_partial_file_fills_in_defaults() {
        let config = Config::from_toml("[general]\ntheme = \"light\"\n").unwrap();
        assert_eq!(config.settings.general.theme, "light");
        assert_eq!(config.settings.players.slots, 4);
    }

    #[test]
    fn a_bad_file_is_refused() {
        assert!(Config::from_toml("[general]\ntheme = \"purple\"\n").is_err());
        assert!(Config::from_toml("[general]\ncolour = 1\n").is_err());
    }

    #[test]
    fn settings_patches_merge_and_say_when_they_apply() {
        let mut config = Config::default();
        let applies = config
            .patch_settings(&json!({"general": {"theme": "light"}}))
            .unwrap();
        assert_eq!(applies, Applies::Now);
        assert_eq!(config.settings.general.theme, "light");
        assert!(config.settings.general.autostart, "other fields untouched");

        let applies = config
            .patch_settings(&json!({"advanced": {"passthrough": ["054C:0CE6"]}}))
            .unwrap();
        assert_eq!(applies, Applies::Now, "affected devices are rebuilt");
        assert_eq!(
            config
                .patch_settings(&json!({"advanced": {"read_reports": true}}))
                .unwrap(),
            Applies::Conn
        );
        assert_eq!(
            config
                .patch_settings(
                    &json!({"controllers": {"presentation": "xbox360", "joycon": "single"}})
                )
                .unwrap(),
            Applies::Now
        );
        assert_eq!(config.passthrough_ids(), vec![(0x054C, 0x0CE6)]);

        for used in [
            json!({"access": {"roles": {"admins": ["ana"]}}}),
            json!({"advanced": {"tray_only": false}}),
            json!({"pairing": {"scan_seconds": 40, "search_node": ""}}),
            json!({"general": {"notifications": {"on": true}}}),
            json!({"controllers": {"battery_warning": 10}}),
        ] {
            let applies = config.patch_settings(&used).unwrap();
            assert_eq!(applies, Applies::Now, "{used}");
        }

        let applies = config
            .patch_settings(&json!({"roaming": {"margin_db": 8, "handoff": true}}))
            .unwrap();
        assert_eq!(applies, Applies::Now, "room choosing uses it at once");
        let applies = config
            .patch_settings(&json!({"roaming": {"check_ms": 2000}}))
            .unwrap();
        assert_eq!(applies, Applies::Stored, "the firmware measures for 1.5 s");

        let applies = config
            .patch_settings(&json!({"network": {"wifi_nodes": true, "port": 47131}}))
            .unwrap();
        assert_eq!(applies, Applies::Now);
        let applies = config
            .patch_settings(&json!({"network": {"wifi_nodes": false, "discovery": "manual"}}))
            .unwrap();
        assert_eq!(
            applies,
            Applies::Now,
            "the discovery beacon starts or stops at once"
        );
        let applies = config
            .patch_settings(&json!({"pairing": {"bootsel_pairing": false, "unknown": "ask"}}))
            .unwrap();
        assert_eq!(applies, Applies::Now, "sent to the nodes at once");
        let applies = config
            .patch_settings(&json!({"controllers": {"deadzone": 10, "rumble": 50,
                "nintendo_layout": "label", "idle_minutes": 30}}))
            .unwrap();
        assert_eq!(applies, Applies::Now, "tuning is applied in place");
        let applies = config
            .patch_settings(
                &json!({"advanced": {"log_detail": "detailed", "keep_logs_days": 0},
                "network": {"latency_warn_ms": 5}}),
            )
            .unwrap();
        assert_eq!(applies, Applies::Now);
    }

    #[test]
    fn the_update_check_applies_at_once_and_needs_https() {
        let mut config = Config::default();
        let applies = config
            .patch_settings(&json!({"general": {"check_updates": false},
                "advanced": {"update_url": "https://example.com/blueteeth/latest.json"}}))
            .unwrap();
        assert_eq!(applies, Applies::Now);
        assert!(config
            .patch_settings(&json!({"advanced": {"update_url": "http://example.com/x"}}))
            .is_err());
        assert!(config
            .patch_settings(&json!({"advanced": {"update_url": ""}}))
            .is_ok());
    }

    #[test]
    fn developer_mode_is_off_and_its_link_is_https() {
        let mut config = Config::default();
        let saved = serde_json::to_value(&config.settings).unwrap();
        // An older version can't read them, so they aren't there while off.
        assert_eq!(saved["advanced"].get("developer"), None);
        assert_eq!(saved["advanced"].get("progress_url"), None);
        config
            .patch_settings(&json!({"advanced":
                {"developer": true, "progress_url": "https://example.com/p"}}))
            .unwrap();
        assert!(config.settings.advanced.developer);
        assert!(config
            .patch_settings(&json!({"advanced": {"progress_url": "javascript:x"}}))
            .is_err());
        config
            .patch_settings(&json!({"advanced": {"developer": false, "progress_url": ""}}))
            .unwrap();
        assert_eq!(serde_json::to_value(&config.settings).unwrap(), saved);
    }

    #[test]
    fn ports_apply_at_restart_and_must_not_clash() {
        let mut config = Config::default();
        let applies = config
            .patch_settings(&json!({"advanced": {"usbip_port": 3250, "window_port": 47900}}))
            .unwrap();
        assert_eq!(applies, Applies::Restart);
        assert_eq!(
            serde_json::to_value(Applies::Restart).unwrap(),
            json!("service_restart")
        );
        assert_eq!(config.settings.advanced.usbip_port, 3250);
        let before = config.clone();
        for patch in [
            json!({"advanced": {"usbip_port": 80}}),
            json!({"advanced": {"window_port": 1023}}),
            json!({"advanced": {"window_port": 65_535}}),
            json!({"advanced": {"usbip_port": 47900}}),
            json!({"advanced": {"usbip_port": 47901}}),
            json!({"advanced": {"usbip_port": 47130}}),
            json!({"advanced": {"window_port": 47129}}),
            json!({"network": {"port": 47900}}),
        ] {
            assert!(config.patch_settings(&patch).is_err(), "{patch}");
        }
        assert_eq!(config, before);
    }

    #[test]
    fn tuning_takes_each_devices_own_values_over_the_defaults() {
        let mut config = Config::default();
        let me = "AA:BB:CC:DD:EE:FF";
        let touch = config.tuning(me, "").touch; // its own test follows
        assert_eq!(
            config.tuning(me, ""),
            Tuning {
                deadzone: 0,
                rumble: 100,
                by_label: true,
                console_by_label: true,
                idle_minutes: 15,
                touch,
                ..Tuning::default()
            }
        );
        config
            .patch_settings(&json!({"controllers": {"deadzone": 8, "nintendo_layout": "position"}}))
            .unwrap();
        config
            .patch_device(me, &json!({"rumble": 40, "idle_minutes": 0}))
            .unwrap();
        assert_eq!(
            config.tuning(me, ""),
            Tuning {
                deadzone: 8,
                rumble: 40,
                by_label: false,
                idle_minutes: 0,
                touch,
                ..Tuning::default()
            }
        );
        assert_eq!(config.tuning("11:22:33:44:55:66", "").rumble, 100);
        assert!(!config.tuning(me, "").by_label);
    }

    #[test]
    fn a_touchpad_is_a_mouse_or_a_stick_until_told_otherwise() {
        let mut config = Config::default();
        let me = "AA:BB:CC:DD:EE:FF";
        let touch = |config: &Config| {
            let touch = config.tuning(me, "").touch;
            (touch.computer, touch.console, touch.stick)
        };
        assert_eq!(touch(&config), (Use::Mouse, Use::Stick, 50));
        config
            .patch_settings(&json!({"controllers": {"touchpad": {"console": "corners",
                "glide": 15, "sensitivity": {"stick": 80}, "corners": {"top_right": "RT"}}}}))
            .unwrap();
        config
            .patch_device(me, &json!({"touchpad": "swipes"}))
            .unwrap();
        assert_eq!(touch(&config), (Use::Swipes, Use::Corners, 80));
        assert_eq!(config.tuning(me, "").touch.mouse, 50, "its own");
        assert_eq!(config.tuning(me, "").touch.glide, 15);
        let corners = config.tuning(me, "").touch.corners;
        assert_eq!(
            corners.map(Some),
            ["Back", "RT", "Back", "Share"].map(Target::of_name)
        );
        config
            .patch_device(me, &json!({"touchpad": null, "touchpad_console": "off"}))
            .unwrap();
        assert_eq!(touch(&config), (Use::Mouse, Use::Off, 80));
        let text = toml::to_string_pretty(&config).unwrap();
        assert_eq!(Config::from_toml(&text).unwrap(), config);
        for bad in [
            json!({"console": "mouse"}),
            json!({"sensitivity": {"mouse": 0}}),
            json!({"sensitivity": {"stick": 105}}),
            json!({"sensitivity": {"swipes": 52}}),
            json!({"sensitivity": {"corners": 50}}),
            json!({"glide": 45}),
            json!({"glide": 12}),
            json!({"swipes": {"up": "Q"}}),
            json!({"corners": {"middle": "A"}}),
        ] {
            let patch = json!({"controllers": {"touchpad": bad}});
            assert!(config.patch_settings(&patch).is_err(), "{patch}");
        }
        // As 0.9.8-dev.52 wrote it.
        let old = Config::from_toml("[controllers.touchpad]\nspeed = 7\n").unwrap();
        let now = &old.settings.controllers.touchpad.sensitivity;
        assert_eq!((now.mouse, now.stick, now.swipes), (70, 70, 50));
        let bad = json!({"touchpad_console": "mouse"});
        assert!(config.patch_device(me, &bad).is_err());
    }

    #[test]
    fn a_device_can_have_its_own_of_every_controller_default() {
        let mut config = Config::default();
        let me = "AA:BB:CC:DD:EE:FF";
        let usual = config.tuning(me, "");
        config
            .patch_device(
                me,
                &json!({"nintendo_layout": "position", "battery_warning": 10, "touchpad_own": {
                    "sensitivity": {"stick": 80}, "glide": 15, "corners": {"top_right": "RT"}}}),
            )
            .unwrap();
        config
            .patch_device(
                me,
                &json!({"touchpad_own": {"sensitivity": {"mouse": 30}, "swipes": {"up": "A"}}}),
            )
            .unwrap();
        let own = config.tuning(me, "");
        assert!(usual.by_label && !own.by_label && !own.console_by_label);
        let felt = (own.touch.mouse, own.touch.stick, own.touch.swipe);
        assert_eq!((felt, own.touch.glide), ((30, 80, 50), 15));
        assert_eq!(
            own.touch.corners.map(Some),
            ["Back", "RT", "Back", "Share"].map(Target::of_name)
        );
        assert_eq!(Target::of_name("A"), Some(own.touch.swipes[0]));
        let other = config.tuning("11:22:33:44:55:66", "");
        assert_eq!(other, usual);
        let text = toml::to_string_pretty(&config).unwrap();
        assert_eq!(Config::from_toml(&text).unwrap(), config);
        for bad in [
            json!({"battery_warning": 51}),
            json!({"nintendo_layout": "sideways"}),
            json!({"touchpad_own": {"glide": 7}}),
            json!({"touchpad_own": {"sensitivity": {"mouse": 0}}}),
            json!({"touchpad_own": {"corners": {"middle": "A"}}}),
        ] {
            assert!(config.patch_device(me, &bad).is_err(), "{bad}");
        }
        // Back to the defaults, one by one.
        config
            .patch_device(
                me,
                &json!({"nintendo_layout": null, "battery_warning": null, "touchpad_own": {
                    "sensitivity": {"stick": null, "mouse": null}, "glide": null,
                    "corners": {"top_right": ""}, "swipes": {"up": ""}}}),
            )
            .unwrap();
        assert_eq!(config.tuning(me, ""), usual);
        let text = toml::to_string_pretty(&config).unwrap();
        assert!(!text.contains("touchpad_own"), "{text}");
    }

    #[test]
    fn device_tuning_overrides_are_optional_and_checked() {
        let mut config = Config::default();
        let me = "AA:BB:CC:DD:EE:FF";
        let (set, _) = config
            .patch_device(me, &json!({"deadzone": 12, "rumble": 0, "idle_minutes": 5}))
            .unwrap();
        assert_eq!(
            (set.deadzone, set.rumble, set.idle_minutes),
            (Some(12), Some(0), Some(5))
        );
        let text = toml::to_string_pretty(&config).unwrap();
        assert!(text.contains("deadzone = 12"), "{text}");
        assert_eq!(Config::from_toml(&text).unwrap(), config);
        let (set, _) = config.patch_device(me, &json!({"deadzone": null})).unwrap();
        assert_eq!(set.deadzone, None, "back to the default");
        for bad in [
            json!({"deadzone": 31}),
            json!({"rumble": 101}),
            json!({"idle_minutes": 121}),
        ] {
            assert!(config.patch_device(me, &bad).is_err(), "{bad}");
        }
        let mut plain = Config::default();
        plain.patch_device(me, &json!({"name": "Pad"})).unwrap();
        let text = toml::to_string(&plain).unwrap();
        let device = &text[text.find("[devices.").unwrap()..];
        for key in ["deadzone", "rumble", "idle_minutes"] {
            assert!(
                !device.contains(key),
                "unset overrides aren't written: {device}"
            );
        }
    }

    #[test]
    fn bad_settings_patches_change_nothing() {
        let mut config = Config::default();
        let before = config.clone();
        for patch in [
            json!({"general": {"theme": "purple"}}),
            json!({"general": {"update_channel": "beta"}}),
            json!({"general": {"colour": "red"}}),
            json!({"players": {"slots": 0}}),
            json!({"players": {"slots": "four"}}),
            json!({"advanced": {"passthrough": ["nope"]}}),
            json!({"roaming": {"window_ms": 501}}),
            json!({"roaming": {"weak_wait_ms": 3001}}),
            json!({"roaming": {"weak_wait_dbm": -39}}),
            json!({"roaming": {"margin_db": 21}}),
            json!({"roaming": {"weak_dbm": 1}}),
            json!({"roaming": {"deny_s": 0}}),
            json!({"roaming": {"handoff_dbm": 0}}),
            json!({"roaming": {"handoff_s": 61}}),
            json!({"roaming": {"grace_s": 31}}),
            json!("theme"),
        ] {
            assert!(config.patch_settings(&patch).is_err(), "{patch}");
        }
        assert_eq!(config, before);
    }

    #[test]
    fn roles_come_from_accounts_and_groups() {
        use crate::access::Role;
        use crate::oidc::allowed;
        let groups = vec!["family".to_owned()];
        let none = Roles::default();
        assert_eq!(
            none.role_for(&|l| allowed(l, "kid", &[])),
            Role::Admin,
            "as before"
        );
        assert!(!none.names_groups());
        let roles = Roles {
            admins: vec!["me@example.com".into()],
            operators: vec!["group:family".into()],
        };
        assert!(roles.names_groups());
        assert_eq!(
            roles.role_for(&|l| allowed(l, "ME@example.com", &[])),
            Role::Admin
        );
        assert_eq!(
            roles.role_for(&|l| allowed(l, "ana", &groups)),
            Role::Operator
        );
        assert_eq!(
            roles.role_for(&|l| allowed(l, "guest", &[])),
            Role::ReadOnly
        );
        // An LDAP group by its DN's first value, as "who may sign in" matches it.
        let dn = "uid=ana,ou=people,dc=example,dc=com";
        let ldap_groups = vec!["cn=family,ou=groups,dc=example,dc=com".to_owned()];
        assert_eq!(
            roles.role_for(&|l| crate::ldap::allowed(l, "ana", dn, &ldap_groups)),
            Role::Operator
        );
        let mut config = Config::default();
        assert!(config
            .patch_settings(&json!({"access": {"roles": {"admins": [""]}}}))
            .is_err());
        assert!(config
            .patch_settings(&json!({"access": {"roles": {"operators": ["group:family"]}}}))
            .is_ok());
    }

    #[test]
    fn a_device_has_an_icon_and_a_colour() {
        let mut config = Config::default();
        let (pad, _) = config
            .patch_device("A", &json!({"icon": "rocket", "color": "#3B82F6"}))
            .unwrap();
        assert_eq!(
            (pad.icon.as_str(), pad.color.as_str()),
            ("rocket", "#3b82f6")
        );
        assert!(config.patch_device("A", &json!({"icon": "nope"})).is_err());
        assert!(config.patch_device("A", &json!({"color": "blue"})).is_err());
        assert!(config
            .patch_device("A", &json!({"color": "#12345"}))
            .is_err());
        let (pad, _) = config
            .patch_device("A", &json!({"icon": "auto", "color": ""}))
            .unwrap();
        assert_eq!(pad, DeviceSettings::default());
        // Every icon has a Material Design name for Home Assistant.
        assert!(DEVICE_ICONS.iter().all(|(_, mdi)| mdi.starts_with("mdi:")));
        assert_eq!(device_icon_mdi("cat"), Some("mdi:cat"));
        let written = serde_json::to_value(DeviceSettings::default()).unwrap();
        assert!(written.get("icon").is_none() && written.get("color").is_none());
    }

    #[test]
    fn player_numbers_can_differ_on_a_computer() {
        const DEN: &str = "RC00000000000001";
        const DESK: &str = "RC00000000000002";
        let mut config = Config::default();
        config.patch_device("A", &json!({"player": "1"})).unwrap();
        config.patch_device("B", &json!({"player": "2"})).unwrap();
        // B is player 1 in the den only: A loses the number there.
        config
            .patch_device("B", &json!({"player_on": {DEN: "1"}}))
            .unwrap();
        let pins = |config: &Config, on: &str| config.player_rules(on).pins;
        assert_eq!(pins(&config, DEN), [("B".to_owned(), 1)].into());
        assert_eq!(
            pins(&config, DESK),
            [("A".to_owned(), 1), ("B".to_owned(), 2)].into()
        );
        // A number for every computer gives way to one chosen for this one.
        config.patch_device("C", &json!({"player": "1"})).unwrap();
        assert_eq!(pins(&config, DEN), [("B".to_owned(), 1)].into());
        assert_eq!(pins(&config, DESK)["C"], 1);
        config
            .patch_device("B", &json!({"player_on": {DEN: ""}}))
            .unwrap();
        assert!(
            config.device("B").player_on.is_empty(),
            "as elsewhere again"
        );
        assert!(config
            .patch_device("B", &json!({"player_on": {DEN: "9"}}))
            .is_err());
        assert!(config.forget_computer(DEN));
        assert!(config.device("A").player_on.is_empty());
    }

    #[test]
    fn a_devices_room_must_be_one_there_is() {
        let mut config = Config::default();
        config.rooms.insert("0000000a".into(), Room::default());
        assert!(config
            .patch_device("A", &json!({"room": "nowhere"}))
            .is_err());
        assert!(config.devices.is_empty());
        config
            .patch_device("A", &json!({"room": "0000000a"}))
            .unwrap();
        config.rooms.clear();
        config.patch_device("A", &json!({"rumble": 40})).unwrap();
        config.patch_device("A", &json!({"room": ""})).unwrap();
        assert_eq!(config.device("A").room, None);
    }

    #[test]
    fn a_forgotten_device_doesnt_keep_what_an_automation_did() {
        const TV: &str = "RC00000000000002";
        let mut config = Config::default();
        let swap = json!({"name": "Swap", "buttons": {"A": "B"}});
        config.patch_button_profile("0000000b", &swap).unwrap();
        let moved = json!({"computer": TV, "buttons_now": "0000000b"});
        config.patch_device("A", &moved).unwrap();
        let before = json!({"computer": "default", "by": "0000000c", "to": TV});
        let before: PlayedBefore = serde_json::from_value(before).unwrap();
        config.played_before.insert("A".into(), before);
        // One that puts nothing back moved it for good.
        let mut stays = config.clone();
        stays.forget_device("A", false, None);
        assert_eq!(stays.forgotten["A"].computer, TV);
        let back =
            json!({"back": [{"what": "buttons", "about": "A", "was": "", "set": "0000000b"}]});
        let active: Active = serde_json::from_value(back).unwrap();
        config.automations_active.insert("0000000c".into(), active);
        config.forget_device("A", false, None);
        assert!(config.restore_device("A"));
        assert_eq!(config.devices["A"].computer, "default");
        assert_eq!(config.devices["A"].buttons_now, "");
    }

    #[test]
    fn forgotten_devices_come_back_as_they_were() {
        let mut config = Config::default();
        config
            .patch_device(
                "A",
                &json!({"name": "Ana's pad", "player": "2", "icon": "cat"}),
            )
            .unwrap();
        assert!(config.forget_device("A", false, Some("DualSense")));
        assert!(!config.devices.contains_key("A"));
        assert_eq!(config.forgotten["A"].name.as_deref(), Some("Ana's pad"));
        // Player 2 was taken while it was gone: it comes back on Auto.
        config.patch_device("B", &json!({"player": "2"})).unwrap();
        assert!(config.restore_device("A"));
        let back = config.device("A");
        assert_eq!(
            (back.name.as_deref(), back.icon.as_str()),
            (Some("Ana's pad"), "cat")
        );
        assert_eq!(back.player, "auto");
        assert!(config.forgotten.is_empty());
        assert!(!config.restore_device("A"), "nothing kept now");

        // Completely: nothing kept, and what was kept before goes too.
        assert!(config.forget_device("A", false, None));
        assert!(config.forget_device("A", true, None));
        assert!(config.forgotten.is_empty() && !config.devices.contains_key("A"));
        // A device with no settings of its own keeps the name it gives.
        assert!(config.forget_device("C", false, Some("Xbox Wireless Controller")));
        assert_eq!(
            config.forgotten["C"].name.as_deref(),
            Some("Xbox Wireless Controller")
        );
        assert!(!config.forget_device("D", false, None), "nothing to keep");
    }

    #[test]
    fn device_patches_check_values_and_move_player_numbers() {
        let mut config = Config::default();
        let (a, _) = config.patch_device("A", &json!({"player": "1"})).unwrap();
        assert_eq!(a.player, "1");
        let (_, applies) = config.patch_device("B", &json!({"player": "1"})).unwrap();
        assert_eq!(applies, Applies::Now);
        assert_eq!(config.device("A").player, "auto", "B took player 1");

        let (named, applies) = config
            .patch_device("A", &json!({"name": "Desk pad"}))
            .unwrap();
        assert_eq!(named.name.as_deref(), Some("Desk pad"));
        assert_eq!(applies, Applies::Now);
        let (_, applies) = config
            .patch_device("A", &json!({"presentation": "xbox360", "joycon": "single"}))
            .unwrap();
        assert_eq!(
            applies,
            Applies::Now,
            "a connected device is rebuilt at once"
        );
        let (cleared, _) = config.patch_device("A", &json!({"name": "  "})).unwrap();
        assert_eq!(cleared.name, None);

        assert!(config.patch_device("A", &json!({"player": "9"})).is_err());
        assert!(config
            .patch_device("A", &json!({"presentation": "ps5"}))
            .is_err());
        assert!(config
            .patch_device("A", &json!({"name": "a\u{7}b"}))
            .is_err());
        assert!(config.patch_device("A", &json!({"colour": "red"})).is_err());
    }

    #[test]
    fn a_quick_switch_is_checked_and_written_one_way() {
        let mut config = Config::default();
        let good = json!({
            "name": " Desk ", "devices": ["28:cd:c1:00:00:a1"], "device": "28:CD:C1:00:00:A2",
            "buttons": ["key:E0", "key:39"], "hold_ms": 800,
            "computers": ["RC00000000000002", "RC00000000000001"],
        });
        config.patch_quick_switch("0000000a", &good).unwrap();
        let kept = &config.quick_switches["0000000a"];
        assert_eq!(kept.name, "Desk");
        assert_eq!(kept.devices, ["28:CD:C1:00:00:A1"]);
        assert_eq!(kept.buttons, ["key:39", "key:E0"]);
        assert_eq!(
            kept.computers[0], "RC00000000000002",
            "in the owner's order"
        );
        assert!(kept.complete());
        let text = toml::to_string(&config).unwrap();
        assert_eq!(Config::from_toml(&text).unwrap(), config);
        assert!(!toml::to_string(&Config::default())
            .unwrap()
            .contains("quick_switches"));

        let one = "28:CD:C1:00:00:A1";
        for wrong in [
            json!({"name": "  "}),
            json!({"name": "x".repeat(65)}),
            json!({"devices": []}),
            json!({"devices": [one, one]}),
            json!({"devices": ["pad"]}),
            json!({"device": ""}),
            json!({"buttons": []}),
            json!({"buttons": ["key:39", "key:39"]}),
            json!({"buttons": ["key:nope"]}),
            json!({"buttons": ["pad:A", "pad:B", "pad:X", "pad:Y", "pad:LB"]}),
            json!({"hold_ms": 5001}),
            json!({"computers": ["RC00000000000001"]}),
            json!({"computers": ["this", "RC00000000000001"]}),
            json!({"colour": "red"}),
        ] {
            let before = config.clone();
            assert!(
                config.patch_quick_switch("0000000a", &wrong).is_err(),
                "{wrong}"
            );
            assert_eq!(config, before);
        }
        // On any device of a kind, moving itself or a kind.
        let any = json!({"name": "Any", "device_match": "maker:054C",
                         "device_except": ["28:cd:c1:00:00:a2"], "buttons": ["pad:LB", "pad:RB"]});
        config.patch_quick_switch("0000000b", &any).unwrap();
        let kept = &config.quick_switches["0000000b"];
        assert_eq!(kept.device_match, "maker:sony");
        assert!(kept.complete());
        let sony = Traits::new("Pad", crate::hid_kind::Kind::Controller, 0x054C);
        assert!(kept.pressed_on("28:CD:C1:00:00:A1", &sony));
        assert!(!kept.pressed_on("28:CD:C1:00:00:A2", &sony), "left out");
        assert!(!kept.moves_kind("28:CD:C1:00:00:A1", &sony));
        let text = toml::to_string(&config).unwrap();
        assert_eq!(Config::from_toml(&text).unwrap(), config);
        for wrong in [
            json!({"device_match": ""}), // then what is it pressed on?
            json!({"device_match": "type:toaster"}),
            json!({"device": "28:CD:C1:00:00:A1"}),
            json!({"device_except": ["pad"]}),
            json!({"devices_except": ["28:CD:C1:00:00:A1"]}),
            json!({"devices_match": "type:mouse", "devices": ["28:CD:C1:00:00:A1"]}),
        ] {
            let before = config.clone();
            assert!(
                config.patch_quick_switch("0000000b", &wrong).is_err(),
                "{wrong}"
            );
            assert_eq!(config, before);
        }
        let kind = json!({"devices_match": "type:controller"});
        config.patch_quick_switch("0000000b", &kind).unwrap();
        assert!(config.quick_switches["0000000b"].moves_kind("28:CD:C1:00:00:A2", &sony));
        config.quick_switches.remove("0000000b");

        // A computer that left is taken out of the lists.
        assert!(config.forget_computer("RC00000000000002"));
        let left = &config.quick_switches["0000000a"];
        assert_eq!(left.computers, ["RC00000000000001"]);
    }

    #[test]
    fn a_joycon_partner_is_an_address_other_than_its_own() {
        let mut config = Config::default();
        let me = "58:2F:40:00:00:D3";
        let (set, applies) = config
            .patch_device(me, &json!({"joycon_partner": "98:b6:e9:00:00:02"}))
            .unwrap();
        assert_eq!(set.joycon_partner, "98:B6:E9:00:00:02", "kept in capitals");
        assert_eq!(applies, Applies::Now, "re-paired at once");
        let before = config.clone();
        for bad in ["98:B6:E9:00:00", "nearest", "58:2f:40:00:00:d3", me] {
            assert!(
                config
                    .patch_device(me, &json!({"joycon_partner": bad}))
                    .is_err(),
                "{bad}"
            );
        }
        assert_eq!(config, before);
        let (auto, _) = config
            .patch_device(me, &json!({"joycon_partner": ""}))
            .unwrap();
        assert_eq!(auto.joycon_partner, "", "automatic");
        // A file naming the Joy-Con itself is refused too.
        let text = format!("[devices.\"{me}\"]\njoycon_partner = \"{me}\"\n");
        assert!(Config::from_toml(&text).is_err());
        // Automatic isn't written.
        assert!(!toml::to_string(&config).unwrap().contains("joycon_partner"));
    }

    #[test]
    fn unknown_devices_take_the_global_defaults() {
        let mut config = Config::default();
        config
            .patch_settings(&json!({"controllers": {"joycon": "single"}}))
            .unwrap();
        assert_eq!(config.device("X").joycon, "single");
    }

    #[test]
    fn files_are_saved_and_loaded() {
        let dir = std::env::temp_dir().join(format!("blueteeth-settings-{}", std::process::id()));
        let path = dir.join("config.toml");
        assert_eq!(
            Config::load(&path).unwrap(),
            Config::default(),
            "missing file"
        );
        let mut config = Config::default();
        config
            .patch_settings(&json!({"general": {"theme": "system"}}))
            .unwrap();
        config.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), config);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn moving_by_kind_and_each_devices_choice() {
        let mut config = Config::default();
        assert_eq!(
            config.settings.roaming.handoff_kinds(),
            0x0F,
            "every kind by default"
        );
        config
            .patch_settings(
                &json!({"roaming": {"handoff_keyboards": false, "handoff_other": false}}),
            )
            .unwrap();
        assert_eq!(config.settings.roaming.handoff_kinds(), 0x05);
        let me = "3C:FA:06:00:00:C2";
        assert_eq!(config.device(me).handoff, "default");
        assert!(config
            .patch_device(me, &json!({"handoff": "maybe"}))
            .is_err());
        config
            .patch_device(me, &json!({"handoff": "never"}))
            .unwrap();
        config
            .patch_device("28:CD:C1:00:00:A1", &json!({"name": "Pad"}))
            .unwrap();
        assert_eq!(
            config.handoff_choices(),
            vec![(me.to_owned(), crate::hid_kind::Choice::Never)],
            "only devices with their own choice"
        );
        let text = toml::to_string_pretty(&config).unwrap();
        assert_eq!(
            text.matches("handoff = ").count(),
            2,
            "handoff and one device's: {text}"
        );
        assert_eq!(Config::from_toml(&text).unwrap(), config);
    }

    #[test]
    fn what_moved_away_comes_back_unless_it_was_set_otherwise_since() {
        const DESK: &str = "RC00000000000002";
        const HERE: &str = "RC00000000000001";
        let mut config = Config::default();
        let at = |computer: &str| DeviceSettings {
            computer: computer.into(),
            ..DeviceSettings::default()
        };
        config.settings.computers.default = DESK.into();
        config.devices.insert("A".into(), at(DESK));
        config.devices.insert("B".into(), at(DESK));
        config.devices.insert("C".into(), at("this"));
        let moved = config.stop_playing_on(DESK, "this");
        assert_eq!(moved.devices, ["A", "B"]);
        assert_eq!(moved.default_to, "this");
        // B was set by hand meanwhile.
        config.devices.insert("B".into(), at(HERE));
        let moved = MovedAway {
            default_to: HERE.into(),
            ..moved
        };
        let mut other_default = config.clone();
        config.play_again_on(DESK, &moved, HERE);
        assert_eq!(config.settings.computers.default, DESK);
        assert_eq!(config.devices["A"].computer, DESK);
        assert_eq!(config.devices["B"].computer, HERE);
        assert_eq!(config.devices["C"].computer, "this");
        other_default.play_again_on(DESK, &moved, "RC00000000000003");
        assert_eq!(other_default.settings.computers.default, "this");
    }
}
