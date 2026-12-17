//! Reset settings to defaults (docs/gui-plan.md §9, "Pairings file,
//! diagnostics and reset"): `config.toml` goes back to the defaults.
//!
//! Kept, because they aren't in `config.toml`: the secrets folder (node
//! keys, `bonds.bin`, `identity.bin`), the devices' own remembered names
//! (`device-names.toml`) and each node's own stored settings (Wi-Fi, most
//! devices, status light, transmit power, its Bluetooth switch: nothing is
//! sent to the nodes). Reset, because they are: every global setting, each
//! device's settings (name, presentation, player slot, Joy-Con), and each
//! node's room name, signal correction and the service's wish for its
//! Bluetooth switch (back to on). Room settings that changed go to the nodes,
//! as any settings change does.

// =============================================================================
// Imports
// =============================================================================

use log::{info, warn};
use serde_json::{json, Value};

use super::pairing::Refused;
use super::settings::Config;
use super::Shared;

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// `POST /api/v1/settings/reset`: writes the default settings. Answers
    /// `{settings, restart: [{setting, label, from, to}]}`, `restart`
    /// listing the settings that changed and apply only after the service
    /// restarts.
    ///
    /// # Errors
    /// [`Refused`] (500) if the file can't be written; nothing changes then.
    pub fn reset_settings(&self) -> Result<Value, Refused> {
        let mut config = self.config();
        let next = Config::default();
        if let Some(path) = &self.config_path {
            next.save(path).map_err(|e| {
                warn!("window: can't save {}: {e}", path.display());
                Refused {
                    status: 500,
                    text: format!("Couldn't save the settings: {e}"),
                }
            })?;
        }
        let restart = restart_needed(&config, &next);
        let devices = config.devices.len();
        let nodes = config.nodes.len();
        let before = std::mem::replace(&mut *config, next).settings.roaming;
        self.player_rules_changed(&config);
        info!(
            "window: settings reset to defaults ({devices} device(s) and {nodes} node(s) had their own); pairings, node keys and Wi-Fi setups kept"
        );
        let answer = json!({ "settings": config.settings, "restart": restart });
        let changed = before != config.settings.roaming;
        drop(config);
        self.presentation_changed();
        if changed {
            // As a settings change does: nodes on 0.11 get the room settings.
            self.roaming_changed(&before);
        }
        Ok(answer)
    }
}

/// The settings that changed between `old` and `new` and apply only after
/// the service restarts.
#[must_use]
pub fn restart_needed(old: &Config, new: &Config) -> Vec<Value> {
    let (a, b) = (&old.settings.advanced, &new.settings.advanced);
    let mut out = Vec::new();
    for (setting, label, from, to) in [
        (
            "advanced.usbip_port",
            "USB/IP port",
            a.usbip_port,
            b.usbip_port,
        ),
        (
            "advanced.window_port",
            "Window port",
            a.window_port,
            b.window_port,
        ),
    ] {
        if from != to {
            out.push(json!({ "setting": setting, "label": label, "from": from, "to": to }));
        }
    }
    out
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::web::logs::LogRing;
    use serde_json::json;
    use std::fs;
    use std::sync::Arc;

    #[test]
    fn reset_writes_defaults_and_leaves_the_secrets_alone() {
        let dir = std::env::temp_dir().join(format!("blueteeth-reset-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let secrets = dir.join("secrets");
        fs::create_dir_all(&secrets).unwrap();
        let kept = [
            (secrets.join("bonds.bin"), b"RMB1 bonds".to_vec()),
            (secrets.join("identity.bin"), b"RMI1 identity".to_vec()),
            (secrets.join("node-AB12.key"), vec![7; 32]),
            (
                secrets.join("node-AB12.setup"),
                b"192.168.1.20:47130\n".to_vec(),
            ),
            (
                dir.join("device-names.toml"),
                b"\"AA:BB:CC:DD:EE:01\" = \"Pad\"\n".to_vec(),
            ),
        ];
        for (path, bytes) in &kept {
            fs::write(path, bytes).unwrap();
        }

        let mut config = Config::default();
        config
            .patch_settings(&json!({
                "general": {"theme": "light"},
                "players": {"slots": 8},
                "advanced": {"window_port": 47_801}
            }))
            .unwrap();
        config
            .patch_device("AA:BB:CC:DD:EE:01", &json!({"player": "2", "name": "Mine"}))
            .unwrap();
        config.set_node_name("AB12", Some("Living room"));
        config.set_node_bluetooth("AB12", false);
        config.set_node_signal_offset("CD34", 5);
        let path = dir.join("config.toml");
        config.save(&path).unwrap();

        let shared = Shared::new(config, Some(path.clone()), Arc::new(LogRing::default()));
        let answer = shared.reset_settings().unwrap();
        assert_eq!(
            answer["restart"],
            json!([{"setting": "advanced.window_port", "label": "Window port", "from": 47_801, "to": 47_800}])
        );
        assert_eq!(answer["settings"], json!(Config::default().settings));
        assert_eq!(*shared.config(), Config::default());
        assert_eq!(Config::load(&path).unwrap(), Config::default(), "written");
        assert!(
            shared.config().node_bluetooth("AB12"),
            "the wish is on again"
        );
        assert_eq!(shared.config().node_name("AB12"), None);
        for (path, bytes) in &kept {
            assert_eq!(&fs::read(path).unwrap(), bytes, "{} kept", path.display());
        }
        // Nothing to restart for the second time.
        assert_eq!(shared.reset_settings().unwrap()["restart"], json!([]));
        let _ = fs::remove_dir_all(&dir);
    }
}
