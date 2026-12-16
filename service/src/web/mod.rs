//! The Roamba window's service side (docs/gui-plan.md): the settings file,
//! what the service knows live, the log lines, and the local web server
//! that serves the page (`service/web/`) and its JSON API.
//!
//! - [`settings`]: the settings model and `config.toml`.
//! - [`model`]: nodes and devices as the node threads report them.
//! - [`logs`]: the logger that also keeps lines for the Log page.
//! - [`http`]: the web server on `127.0.0.1:47800`.
//! - [`token`]: the window token the tray hands to the page.
//! - [`assets`]: the page's files, built in.
//! - [`time`]: RFC 3339 times.

// =============================================================================
// Imports
// =============================================================================

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use crate::profile::Choices;
use crate::tunnel::message::DevConnected;

pub mod assets;
pub mod http;
pub mod logs;
pub mod model;
pub mod settings;
pub mod time;
pub mod token;

use logs::LogRing;
use model::{address_text, Model};
use settings::Config;

// =============================================================================
// Types
// =============================================================================

/// Everything the window and the node threads share.
pub struct Shared {
    model: Mutex<Model>,
    config: Mutex<Config>,
    /// Where the settings are saved; `None` keeps them in memory only.
    pub config_path: Option<PathBuf>,
    /// The kept log lines.
    pub logs: Arc<LogRing>,
    /// When the service started.
    pub started: SystemTime,
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// Shared state with these settings, saved to `config_path`.
    #[must_use]
    pub fn new(config: Config, config_path: Option<PathBuf>, logs: Arc<LogRing>) -> Self {
        Self {
            model: Mutex::new(Model::default()),
            config: Mutex::new(config),
            config_path,
            logs,
            started: SystemTime::now(),
        }
    }

    /// The live model, locked. A panic elsewhere can't leave it
    /// inconsistent enough to matter, so a poisoned lock is used anyway.
    pub fn model(&self) -> MutexGuard<'_, Model> {
        self.model.lock().unwrap_or_else(PoisonError::into_inner)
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
        choices_for(&self.config(), cli, dev)
    }

    /// Whether the settings ask for every report to be read at connect.
    #[must_use]
    pub fn read_reports(&self) -> bool {
        self.config().settings.advanced.read_reports
    }
}

/// See [`Shared::choices_for`].
#[must_use]
pub fn choices_for(config: &Config, cli: &Choices, dev: &DevConnected) -> Choices {
    let mut choices = cli.clone();
    for ids in config.passthrough_ids() {
        if !choices.passthrough.contains(&ids) {
            choices.passthrough.push(ids);
        }
    }
    let ids = (dev.vendor_id, dev.product_id);
    if config.device(&address_text(&dev.address)).presentation == "passthrough"
        && !choices.passthrough.contains(&ids)
    {
        choices.passthrough.push(ids);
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

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::tunnel::message::{IdSource, Transport};
    use serde_json::json;

    #[test]
    fn node_names_default_to_the_serial_end() {
        let config = Config::default();
        assert_eq!(node_name(&config, "2307530000006681"), "Node 6681");
        assert_eq!(node_name(&config, "AB"), "Node AB");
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
}
