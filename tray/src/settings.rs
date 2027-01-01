//! The window's settings the tray acts on (`GET /api/v1/settings`, the
//! service's `general` and `controllers` groups): starting with Windows,
//! opening the window when the tray starts, where the window opens, and
//! which notifications to show.
//!
//! Values the tray doesn't know (an older or newer service) fall back to
//! the service's defaults, so a new choice never stops the tray working.

// =============================================================================
// Imports
// =============================================================================

use std::ffi::OsString;
use std::path::PathBuf;

use serde::Deserialize;

// =============================================================================
// Constants
// =============================================================================

/// The file that says the tray has opened the window on its own once, in
/// the data folder ([`crate::platform::data_dir`], next to the token).
const FIRST_RUN_FILE: &str = "tray-first-run-done";

/// Beside it: the last new version of Blueteeth a notification told of.
const TOLD_VERSION_FILE: &str = "tray-told-version";

/// Battery warning level used when notifications are set to "Low battery"
/// but "Warn when battery is below" is off (0).
pub const FALLBACK_BATTERY_WARNING: u8 = 15;

// =============================================================================
// Types
// =============================================================================

/// "Open the window when it starts".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OpenOnStart {
    /// Every time the tray starts.
    Always,
    /// Only the first time the tray ever starts.
    #[default]
    FirstRun,
    /// Never on its own.
    Never,
}

/// "Window opens in".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WindowMode {
    /// An app-style window (Edge `--app`).
    #[default]
    App,
    /// The default browser.
    Browser,
}

/// "Notifications" (owner, 2026-12-17): a master switch and one per kind,
/// all off by default. A service from before (one word) reads as all off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct Level {
    /// The master switch: none are shown while it's off.
    pub on: bool,
    /// A device connects or disconnects.
    pub connections: bool,
    /// A device's battery runs low.
    pub battery: bool,
    /// A device should be charged tonight.
    #[serde(default)]
    pub charge: bool,
    /// A node's firmware update fails.
    pub update_failed: bool,
    /// The service stops answering.
    pub service_stopped: bool,
    /// A phone or tablet signs in.
    pub sign_ins: bool,
    /// A new version of Blueteeth is out.
    pub new_version: bool,
}

/// What the tray reads from the window's settings. Deserializes from the
/// whole settings reply; only `general.autostart` must be there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(from = "Reply")]
pub struct TraySettings {
    /// "Start with Windows".
    pub autostart: bool,
    /// "Open the window when it starts".
    pub open_on_start: OpenOnStart,
    /// "Window opens in".
    pub window: WindowMode,
    /// "If a window is already open": show it rather than open another.
    pub reuse_window: bool,
    /// "Notifications".
    pub notifications: Level,
    /// "Warn when battery is below", percent; 0 is off.
    pub battery_warning: u8,
}

/// The settings reply, as far as the tray reads it.
#[derive(Debug, Deserialize)]
struct Reply {
    general: GeneralReply,
    #[serde(default)]
    controllers: ControllersReply,
}

#[derive(Debug, Deserialize)]
struct GeneralReply {
    autostart: bool,
    #[serde(default)]
    open_on_start: String,
    #[serde(default)]
    window: String,
    #[serde(default = "yes")]
    reuse_window: bool,
    #[serde(default, deserialize_with = "kinds_or_word")]
    notifications: Level,
}

/// `reuse_window` from a service that doesn't have it yet.
const fn yes() -> bool {
    true
}

/// The notification switches, or all off for a service from before (one
/// word) or anything unreadable.
fn kinds_or_word<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Level, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        Kinds(Level),
        Before(#[allow(dead_code)] String),
    }
    Ok(match Either::deserialize(deserializer)? {
        Either::Kinds(kinds) => kinds,
        Either::Before(_) => Level::default(),
    })
}

#[derive(Debug, Deserialize)]
struct ControllersReply {
    #[serde(default = "default_battery_warning")]
    battery_warning: u8,
}

// =============================================================================
// Helpers
// =============================================================================

/// The service's default for "Warn when battery is below".
const fn default_battery_warning() -> u8 {
    20
}

impl Default for ControllersReply {
    fn default() -> Self {
        Self {
            battery_warning: default_battery_warning(),
        }
    }
}

// =============================================================================
// Public API
// =============================================================================

impl OpenOnStart {
    /// From the setting's text; unknown text gives the default.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        match text {
            "always" => Self::Always,
            "never" => Self::Never,
            _ => Self::FirstRun,
        }
    }
}

impl WindowMode {
    /// From the setting's text; unknown text gives the default.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        match text {
            "browser" => Self::Browser,
            _ => Self::App,
        }
    }
}

impl Level {
    /// Whether devices connecting and disconnecting are shown.
    #[must_use]
    pub fn connections(self) -> bool {
        self.on && self.connections
    }

    /// Whether the service stopping is said.
    #[must_use]
    pub fn service_stopped(self) -> bool {
        self.on && self.service_stopped
    }

    /// Whether a device to charge tonight is said.
    #[must_use]
    pub fn charge(self) -> bool {
        self.on && self.charge
    }

    /// Whether a failed node update is said.
    #[must_use]
    pub fn update_failed(self) -> bool {
        self.on && self.update_failed
    }

    /// Whether a phone or tablet signing in is said.
    #[must_use]
    pub fn sign_ins(self) -> bool {
        self.on && self.sign_ins
    }

    /// Whether a new version of Blueteeth is said.
    #[must_use]
    pub fn new_version(self) -> bool {
        self.on && self.new_version
    }

    /// Whether any notification is shown at all.
    #[must_use]
    pub fn any(self) -> bool {
        self.on
            && (self.connections
                || self.battery
                || self.charge
                || self.update_failed
                || self.service_stopped
                || self.sign_ins
                || self.new_version)
    }

    /// Below which battery percentage a device is warned about, if at all,
    /// given "Warn when battery is below" (`warning`, 0 = off): with low
    /// battery on, at `warning`, or 15 % if that's off.
    #[must_use]
    pub fn battery_threshold(self, warning: u8) -> Option<u8> {
        (self.on && self.battery).then_some(if warning == 0 {
            FALLBACK_BATTERY_WARNING
        } else {
            warning
        })
    }

    /// Every kind on (tests).
    #[cfg(test)]
    #[must_use]
    pub const fn all() -> Self {
        Self {
            on: true,
            connections: true,
            battery: true,
            charge: true,
            update_failed: true,
            service_stopped: true,
            sign_ins: true,
            new_version: true,
        }
    }
}

impl From<Reply> for TraySettings {
    fn from(reply: Reply) -> Self {
        Self {
            autostart: reply.general.autostart,
            open_on_start: OpenOnStart::parse(&reply.general.open_on_start),
            window: WindowMode::parse(&reply.general.window),
            reuse_window: reply.general.reuse_window,
            notifications: reply.general.notifications,
            battery_warning: reply.controllers.battery_warning,
        }
    }
}

/// Whether to open the window when the tray starts, given the setting and
/// whether the tray has opened it on its own before.
#[must_use]
pub fn should_open_on_start(setting: OpenOnStart, opened_before: bool) -> bool {
    match setting {
        OpenOnStart::Always => true,
        OpenOnStart::FirstRun => !opened_before,
        OpenOnStart::Never => false,
    }
}

/// Where the first-run file is, given the value of `%LOCALAPPDATA%`. `None`
/// when that value is missing or empty.
#[must_use]
pub fn first_run_path(local_app_data: Option<OsString>) -> Option<PathBuf> {
    let base = PathBuf::from(local_app_data.filter(|v| !v.is_empty())?);
    Some(crate::rename::pick_data_dir(&base).join(FIRST_RUN_FILE))
}

/// Whether the tray has started once before (the first-run file exists).
/// Without `%LOCALAPPDATA%` it counts as having started, so the window
/// isn't opened at every start for want of somewhere to note it.
#[must_use]
pub fn started_before() -> bool {
    first_run_file().is_none_or(|path| path.exists())
}

/// The first-run file: [`first_run_path`] `%LOCALAPPDATA%` on Windows,
/// beside the token in [`crate::platform::data_dir`] elsewhere.
fn first_run_file() -> Option<PathBuf> {
    if cfg!(windows) {
        first_run_path(std::env::var_os("LOCALAPPDATA"))
    } else {
        Some(crate::platform::data_dir()?.join(FIRST_RUN_FILE))
    }
}

/// Notes that the tray has started, so "first run only" doesn't open the
/// window again.
///
/// # Errors
///
/// If the file couldn't be written.
pub fn note_started() -> std::io::Result<()> {
    let Some(path) = first_run_file() else {
        return Ok(());
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(
        path,
        "The Blueteeth tray icon has started on this account.\n",
    )
}

/// The last new version of Blueteeth a notification told of, if any.
#[must_use]
pub fn told_version() -> Option<String> {
    let path = first_run_file()?.with_file_name(TOLD_VERSION_FILE);
    let text = std::fs::read_to_string(path).ok()?;
    Some(text.trim().to_owned()).filter(|v| !v.is_empty())
}

/// Notes that a notification told of `version`.
///
/// # Errors
///
/// If the file couldn't be written.
pub fn note_version(version: &str) -> std::io::Result<()> {
    let Some(path) = first_run_file() else {
        return Ok(());
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(
        path.with_file_name(TOLD_VERSION_FILE),
        format!("{version}\n"),
    )
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    #[test]
    fn reads_the_service_settings() {
        let json = r#"{
            "general": {"autostart": false, "open_on_start": "always", "window": "browser", "reuse_window": false,
                        "theme": "dark", "notifications": {"on": true, "battery": true}, "check_updates": true},
            "controllers": {"battery_warning": 10, "deadzone": 0},
            "pairing": {}
        }"#;
        let s = serde_json::from_str::<TraySettings>(json).unwrap();
        assert_eq!(
            s,
            TraySettings {
                autostart: false,
                open_on_start: OpenOnStart::Always,
                window: WindowMode::Browser,
                reuse_window: false,
                notifications: Level {
                    on: true,
                    battery: true,
                    ..Level::default()
                },
                battery_warning: 10,
            }
        );
    }

    #[test]
    fn missing_or_unknown_values_fall_back_to_the_defaults() {
        let s = serde_json::from_str::<TraySettings>(
            r#"{"general": {"autostart": true, "window": "tv"}}"#,
        )
        .unwrap();
        assert_eq!(s.open_on_start, OpenOnStart::FirstRun);
        assert_eq!(s.window, WindowMode::App);
        assert!(s.reuse_window);
        assert_eq!(s.notifications, Level::default(), "all off");
        let old = serde_json::from_str::<TraySettings>(
            r#"{"general": {"autostart": true, "notifications": "connections"}}"#,
        )
        .unwrap();
        assert_eq!(
            old.notifications,
            Level::default(),
            "a word from before: all off"
        );
        assert_eq!(s.battery_warning, 20);
        assert!(serde_json::from_str::<TraySettings>(r#"{"general": {}}"#).is_err());
    }

    #[test]
    fn open_on_start_rule() {
        assert!(should_open_on_start(OpenOnStart::Always, false));
        assert!(should_open_on_start(OpenOnStart::Always, true));
        assert!(should_open_on_start(OpenOnStart::FirstRun, false));
        assert!(!should_open_on_start(OpenOnStart::FirstRun, true));
        assert!(!should_open_on_start(OpenOnStart::Never, false));
        assert!(!should_open_on_start(OpenOnStart::Never, true));
    }

    #[test]
    fn battery_threshold_follows_its_switch() {
        let on = Level {
            on: true,
            battery: true,
            ..Level::default()
        };
        assert_eq!(on.battery_threshold(20), Some(20));
        assert_eq!(on.battery_threshold(0), Some(15));
        assert_eq!(
            Level { on: false, ..on }.battery_threshold(20),
            None,
            "master off"
        );
        assert_eq!(Level::all().battery_threshold(10), Some(10));
        assert_eq!(Level::default().battery_threshold(20), None);
    }

    #[test]
    fn the_master_switch_turns_every_kind_off() {
        assert!(Level::all().any() && Level::all().connections());
        let off = Level {
            on: false,
            ..Level::all()
        };
        assert!(!off.any() && !off.connections() && !off.service_stopped() && !off.sign_ins());
        assert!(
            !Level {
                on: true,
                ..Level::default()
            }
            .any()
        );
    }

    #[test]
    fn first_run_file_sits_next_to_the_token() {
        let path = first_run_path(Some(OsString::from("C:\\Users\\x\\AppData\\Local"))).unwrap();
        assert!(
            path.ends_with(PathBuf::from(crate::rename::DATA_NAME).join("tray-first-run-done"))
        );
        assert_eq!(first_run_path(Some(OsString::new())), None);
        assert_eq!(first_run_path(None), None);
    }
}
