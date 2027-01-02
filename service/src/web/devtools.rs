//! The Devices page's tools and the settings that change devices live
//! (docs/gui-plan.md §4.4 and §5):
//!
//! - each device's controller tuning ([`crate::profile::tuning`]): one
//!   shared cell per address, set from the settings whenever they change, so
//!   the dead zone, rumble strength, face buttons and idle time apply at
//!   once, and survive the grace period and rebuilds;
//! - "Identify (rumble)": `POST /api/v1/devices/<address>/identify` leaves
//!   the device for its node's thread, which rumbles it for
//!   [`IDENTIFY_FOR`] and flashes its lights where it can;
//! - "Diagnose": `GET /api/v1/devices/<address>/diagnose`, live facts and
//!   the controls as the host sees them ([`super::model::Model::diagnose_json`]);
//! - the log detail and daily files (`advanced.log_detail`,
//!   `advanced.keep_logs_days`, [`super::logs`]);
//! - the latency warning on nodes (`network.latency_warn_ms`).

// =============================================================================
// Imports
// =============================================================================

use std::collections::HashMap;
use std::path::Path;
use std::sync::{MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use log::info;
use serde_json::{json, Value};

use super::pairing::Refused;
use super::settings::Config;
use super::Shared;
use crate::hex;
use crate::profile::tuning::TuningCell;

// =============================================================================
// Constants
// =============================================================================

/// How long Identify rumbles.
pub const IDENTIFY_FOR: Duration = Duration::from_millis(300);

// =============================================================================
// Types
// =============================================================================

/// The tuning cells and the Identify requests.
#[derive(Debug, Default)]
pub struct DeviceTools {
    /// Each device's tuning, by address, shared with its converter.
    tunings: HashMap<String, TuningCell>,
    /// Devices to identify, by node serial, for its thread.
    identify: HashMap<String, Vec<[u8; 6]>>,
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    fn device_tools(&self) -> MutexGuard<'_, DeviceTools> {
        self.device_tools
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Who plays from a phone.
    #[must_use]
    pub fn guests(&self) -> &std::sync::Arc<super::guests::Guests> {
        &self.guests
    }

    /// The device at `address`'s tuning cell, set from `config`: the same
    /// cell every time, so a converter keeps following the settings.
    #[must_use]
    pub fn tuning_cell(&self, address: &str, config: &Config) -> TuningCell {
        let own_id = self.computers().own_id();
        let tuning = config.tuning_on(address, &own_id, |node| self.console_way(config, node));
        let mut tools = self.device_tools();
        let cell = tools.tunings.entry(address.to_owned()).or_default();
        cell.set(tuning);
        cell.set_actions(config.actions(address, &own_id));
        cell.clone()
    }

    /// The settings changed: every device's tuning, the log detail and the
    /// log files follow at once.
    pub fn live_settings_changed(&self, config: &Config) {
        let own_id = self.computers().own_id();
        for (address, cell) in &self.device_tools().tunings {
            cell.set(config.tuning_on(address, &own_id, |node| self.console_way(config, node)));
            cell.set_actions(config.actions(address, &own_id));
        }
        self.tv_keys_changed(config);
        self.console_presets_listed(config);
        self.apply_log_settings(config);
        self.computers()
            .set_grace(std::time::Duration::from_secs(u64::from(
                config.settings.roaming.grace_s,
            )));
    }

    /// Sets the log detail and daily files from `config`. Files go in
    /// `logs\` beside the settings file; with no settings file (tests, a
    /// run with nowhere to save), there are none.
    pub fn apply_log_settings(&self, config: &Config) {
        let advanced = &config.settings.advanced;
        let dir = self
            .config_path
            .as_deref()
            .and_then(Path::parent)
            .map(|dir| dir.join("logs"));
        self.logs.configure(
            advanced.log_detail == "detailed",
            advanced.keep_logs_days,
            dir,
        );
    }

    /// "Identify (rumble)": leaves the device for its node's thread.
    ///
    /// # Errors
    /// 404 if it isn't connected; 409 if it can't rumble (passed through,
    /// or a gamepad Blueteeth can't drive).
    pub fn identify_device(&self, address: &str) -> Result<Value, Refused> {
        let bytes = hex::address(address).ok_or_else(not_connected)?;
        let node = {
            let model = self.model();
            let device = model
                .devices
                .iter()
                .find(|d| d.address == address && d.connected)
                .ok_or_else(not_connected)?;
            if !device.identify {
                return Err(Refused {
                    status: 409,
                    text: "This device can't rumble through Blueteeth".into(),
                });
            }
            device.node.clone().ok_or_else(not_connected)?
        };
        info!("window: identifying {address} (node {node})");
        self.device_tools()
            .identify
            .entry(node)
            .or_default()
            .push(bytes);
        Ok(json!({ "identifying": true, "ms": IDENTIFY_FOR.as_millis() }))
    }

    /// The devices on `node` to identify, taken.
    #[must_use]
    pub fn take_identify(&self, node: &str) -> Vec<[u8; 6]> {
        self.device_tools()
            .identify
            .remove(node)
            .unwrap_or_default()
    }

    /// "Diagnose": the device's live facts.
    ///
    /// # Errors
    /// 404 if it isn't connected.
    pub fn diagnose(&self, address: &str) -> Result<Value, Refused> {
        let config = self.config();
        let facts = self.model().diagnose_json(address, &config, Instant::now());
        let mut facts = facts.ok_or_else(not_connected)?;
        self.add_test_data(address, &mut facts);
        Ok(facts)
    }
}

/// Whether a node's round trip (µs, the best of the last pings) is over
/// the latency warning (ms). No reading, no warning.
#[must_use]
pub fn latency_warning(round_trip_us: Option<u64>, warn_ms: u16) -> bool {
    round_trip_us.is_some_and(|us| us > u64::from(warn_ms) * 1000)
}

// =============================================================================
// Helpers
// =============================================================================

fn not_connected() -> Refused {
    Refused {
        status: 404,
        text: "That device isn't connected".into(),
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::web::logs::LogRing;
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn latency_warns_only_over_the_setting() {
        assert!(!latency_warning(None, 15));
        assert!(!latency_warning(Some(15_000), 15), "at the limit is fine");
        assert!(latency_warning(Some(15_001), 15));
        assert!(!latency_warning(Some(40_000), 50));
    }

    #[test]
    fn tuning_cells_follow_the_settings_and_stay_the_same_cell() {
        let shared = Shared::new(Config::default(), None, Arc::new(LogRing::default()));
        let me = "AA:BB:CC:DD:EE:FF";
        let cell = shared.tuning_cell(me, &shared.config());
        assert_eq!(cell.get().rumble, 100);
        let mut config = shared.config().clone();
        config
            .patch_settings(&json!({"controllers": {"rumble": 30}}))
            .unwrap();
        config.patch_device(me, &json!({"deadzone": 5})).unwrap();
        shared.live_settings_changed(&config);
        assert_eq!((cell.get().rumble, cell.get().deadzone), (30, 5));
        let again = shared.tuning_cell(me, &config);
        again.set(crate::profile::tuning::Tuning::default());
        assert_eq!(cell.get().rumble, 100, "one cell per address");
    }

    #[test]
    fn identify_needs_a_connected_device_that_can_rumble() {
        let shared = Shared::new(Config::default(), None, Arc::new(LogRing::default()));
        let refused = shared.identify_device("AA:BB:CC:DD:EE:FF").unwrap_err();
        assert_eq!(refused.status, 404);
        assert!(shared.take_identify("N1").is_empty());
    }
}
