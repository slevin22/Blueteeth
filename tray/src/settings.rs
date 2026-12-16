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

/// The file that says the tray has opened the window on its own once, under
/// the `Roamba` folder in the local app data folder (next to the token).
const FIRST_RUN_FILE: [&str; 2] = ["Roamba", "tray-first-run-done"];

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

/// "Notifications": each level includes everything below it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Level {
    /// A device connects or disconnects, plus everything below.
    Connections,
    /// A device's battery runs low, plus problems.
    Battery,
    /// A node goes away, the service stops answering, a node update fails.
    #[default]
    Problems,
    /// None.
    Off,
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
    #[serde(default)]
    notifications: String,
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
    /// From the setting's text; unknown text gives the default.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        match text {
            "connections" => Self::Connections,
            "battery" => Self::Battery,
            "off" => Self::Off,
            _ => Self::Problems,
        }
    }

    /// Whether devices connecting and disconnecting are shown.
    #[must_use]
    pub fn connections(self) -> bool {
        self == Self::Connections
    }

    /// Whether problems are shown (every level but off).
    #[must_use]
    pub fn problems(self) -> bool {
        self != Self::Off
    }

    /// Below which battery percentage a device is warned about, if at all,
    /// given "Warn when battery is below" (`warning`, 0 = off). Choosing
    /// "Low battery" notifications always warns, at 15 % if `warning` is
    /// off; "Connections" warns only when `warning` is set.
    #[must_use]
    pub fn battery_threshold(self, warning: u8) -> Option<u8> {
        match self {
            Self::Battery if warning == 0 => Some(FALLBACK_BATTERY_WARNING),
            Self::Battery => Some(warning),
            Self::Connections => (warning > 0).then_some(warning),
            Self::Problems | Self::Off => None,
        }
    }
}

impl From<Reply> for TraySettings {
    fn from(reply: Reply) -> Self {
        Self {
            autostart: reply.general.autostart,
            open_on_start: OpenOnStart::parse(&reply.general.open_on_start),
            window: WindowMode::parse(&reply.general.window),
            notifications: Level::parse(&reply.general.notifications),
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
    Some(
        FIRST_RUN_FILE
            .iter()
            .fold(base, |path, part| path.join(part)),
    )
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
        Some(crate::platform::data_dir()?.join(FIRST_RUN_FILE[1]))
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
    std::fs::write(path, "The Roamba tray icon has started on this account.\n")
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
            "general": {"autostart": false, "open_on_start": "always", "window": "browser",
                        "theme": "dark", "notifications": "battery", "check_updates": true},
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
                notifications: Level::Battery,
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
        assert_eq!(s.notifications, Level::Problems);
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
    fn battery_threshold_by_level() {
        assert_eq!(Level::Battery.battery_threshold(20), Some(20));
        assert_eq!(Level::Battery.battery_threshold(0), Some(15));
        assert_eq!(Level::Connections.battery_threshold(10), Some(10));
        assert_eq!(Level::Connections.battery_threshold(0), None);
        assert_eq!(Level::Problems.battery_threshold(20), None);
        assert_eq!(Level::Off.battery_threshold(20), None);
    }

    #[test]
    fn levels_include_what_is_below() {
        assert!(Level::Connections.connections() && Level::Connections.problems());
        assert!(!Level::Battery.connections() && Level::Battery.problems());
        assert!(!Level::Problems.connections() && Level::Problems.problems());
        assert!(!Level::Off.problems());
    }

    #[test]
    fn first_run_file_sits_next_to_the_token() {
        let path = first_run_path(Some(OsString::from("C:\\Users\\x\\AppData\\Local"))).unwrap();
        assert!(path.ends_with("Roamba/tray-first-run-done"));
        assert_eq!(first_run_path(Some(OsString::new())), None);
        assert_eq!(first_run_path(None), None);
    }
}
