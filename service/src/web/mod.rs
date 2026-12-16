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

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Instant, SystemTime};

use crate::profile::Choices;
use crate::tunnel::message::{DevConnected, Message};

pub mod assets;
pub mod http;
pub mod logs;
pub mod model;
pub mod settings;
pub mod time;
pub mod token;

use logs::LogRing;
use model::{address_text, Link, Model};
use settings::Config;

// =============================================================================
// Types
// =============================================================================

/// The first firmware that takes `WIFI_SETUP`.
pub const WIFI_SETUP_FIRMWARE: [u8; 3] = [0, 8, 2];

/// The first firmware that takes `WIFI_SCAN`.
pub const WIFI_SCAN_FIRMWARE: [u8; 3] = [0, 8, 3];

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
}

/// Everything the window and the node threads share.
pub struct Shared {
    model: Mutex<Model>,
    /// Each running node's channel for frames to it, by serial.
    node_outputs: Mutex<HashMap<String, Sender<Message>>>,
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
            node_outputs: Mutex::new(HashMap::new()),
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

    /// A node's thread is running: frames for it go to `outputs`.
    pub fn node_attached(&self, serial: &str, outputs: Sender<Message>) {
        self.outputs().insert(serial.to_owned(), outputs);
    }

    /// A node's thread stopped.
    pub fn node_detached(&self, serial: &str) {
        self.outputs().remove(serial);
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

    /// Sends a `WIFI_SCAN` to a node, if it's on USB with firmware that
    /// takes it, and notes in the model that a scan is running.
    ///
    /// # Errors
    /// [`NodeWifiError`] says why it wasn't sent.
    pub fn send_wifi_scan(&self, serial: &str) -> Result<(), NodeWifiError> {
        if self.usb_firmware(serial)? < WIFI_SCAN_FIRMWARE {
            return Err(NodeWifiError::OldScanFirmware);
        }
        // Noted first, so a quick result can't arrive before it.
        self.model()
            .node_scan_started(serial, Instant::now(), SystemTime::now());
        self.send_to(serial, Message::WifiScan)
    }

    /// The firmware of a node that's on USB.
    fn usb_firmware(&self, serial: &str) -> Result<[u8; 3], NodeWifiError> {
        let Some((Link::Usb, firmware)) = self.model().node_link(serial) else {
            return Err(NodeWifiError::NotOnUsb);
        };
        firmware.ok_or(NodeWifiError::FirmwareUnknown)
    }

    fn send_to(&self, serial: &str, message: Message) -> Result<(), NodeWifiError> {
        let outputs = self.outputs().get(serial).cloned();
        match outputs.map(|o| o.send(message)) {
            Some(Ok(())) => Ok(()),
            _ => Err(NodeWifiError::NotOnUsb), // it has just stopped
        }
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
