//! The `mqtt` settings section (`config.toml` `[mqtt]`). The password is
//! not here: it lives in the secrets folder ([`super::secrets`]).

// =============================================================================
// Imports
// =============================================================================

use serde::{Deserialize, Serialize};

use crate::web::settings::SettingsError;

// =============================================================================
// Constants
// =============================================================================

/// The usual MQTT port.
pub const PLAIN_PORT: u16 = 1883;

/// The usual MQTT-over-TLS port.
pub const TLS_PORT: u16 = 8883;

/// Longest broker host name (DNS allows 253).
const MAX_HOST: usize = 253;

/// Longest user name.
const MAX_USERNAME: usize = 128;

/// Longest base topic or discovery prefix.
const MAX_TOPIC_ROOT: usize = 64;

// =============================================================================
// Types
// =============================================================================

/// MQTT control and Home Assistant discovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MqttSettings {
    /// Connect to the broker.
    pub enabled: bool,
    /// The broker's host name or IP address.
    pub host: String,
    /// The broker's port: 1883, or 8883 with TLS.
    pub port: u16,
    /// Connect over TLS (rustls), checking the broker's certificate.
    pub tls: bool,
    /// A PEM file of the certificate authority that signed the broker's
    /// certificate; empty trusts the system's certificates.
    pub ca_file: String,
    /// The user name, if the broker wants one.
    pub username: String,
    /// The first level of every Blueteeth topic, such as `blueteeth`.
    pub base_topic: String,
    /// Announce nodes and devices to Home Assistant.
    pub discovery: bool,
    /// Home Assistant's discovery prefix.
    pub discovery_prefix: String,
}

impl Default for MqttSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            host: String::new(),
            port: PLAIN_PORT,
            tls: false,
            ca_file: String::new(),
            username: String::new(),
            base_topic: "blueteeth".into(),
            discovery: true,
            discovery_prefix: "homeassistant".into(),
        }
    }
}

// =============================================================================
// Public API
// =============================================================================

impl MqttSettings {
    /// Checks every field.
    ///
    /// # Errors
    /// [`SettingsError::Value`] naming the field.
    pub fn check(&self) -> Result<(), SettingsError> {
        let host = self.host.trim();
        if host.len() > MAX_HOST
            || host.chars().any(|c| c.is_whitespace() || c.is_control())
            || host.contains("://")
            || host.contains('/')
        {
            return Err(bad(
                "mqtt.host",
                "must be a host name or IP address, such as 192.168.1.10 or homeassistant.local",
            ));
        }
        if self.port == 0 {
            return Err(bad("mqtt.port", "must be from 1 to 65535"));
        }
        if self.username.chars().count() > MAX_USERNAME
            || self.username.chars().any(char::is_control)
        {
            return Err(bad(
                "mqtt.username",
                "must be at most 128 characters, without control characters",
            ));
        }
        if self.ca_file.len() > 1024 || self.ca_file.contains('\0') {
            return Err(bad(
                "mqtt.ca_file",
                "must be a file path, at most 1024 bytes",
            ));
        }
        topic_root("mqtt.base_topic", &self.base_topic)?;
        topic_root("mqtt.discovery_prefix", &self.discovery_prefix)?;
        Ok(())
    }

    /// The broker as `host:port`, for the window and the log.
    #[must_use]
    pub fn broker(&self) -> String {
        let host = self.host.trim();
        if host.contains(':') {
            format!("[{host}]:{}", self.port) // IPv6
        } else {
            format!("{host}:{}", self.port)
        }
    }
}

// =============================================================================
// Helpers
// =============================================================================

fn bad(field: &str, problem: &str) -> SettingsError {
    SettingsError::Value {
        field: field.into(),
        problem: problem.into(),
    }
}

/// A topic's first levels: 1 to 64 characters, no wildcards, no empty
/// level, nothing the broker would refuse.
fn topic_root(field: &str, value: &str) -> Result<(), SettingsError> {
    let ok = !value.is_empty()
        && value.chars().count() <= MAX_TOPIC_ROOT
        && !value.starts_with('$')
        && !value
            .chars()
            .any(|c| matches!(c, '+' | '#') || c.is_control())
        && value.split('/').all(|level| !level.is_empty());
    if ok {
        Ok(())
    } else {
        Err(bad(
            field,
            "must be 1 to 64 characters, without + or #, and no empty level (such as blueteeth or home/blueteeth)",
        ))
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
    fn defaults_are_off_and_valid() {
        let s = MqttSettings::default();
        assert!(!s.enabled && s.discovery && !s.tls);
        assert_eq!((s.port, s.base_topic.as_str()), (1883, "blueteeth"));
        assert_eq!(s.discovery_prefix, "homeassistant");
        s.check().unwrap();
    }

    #[test]
    fn bad_values_are_refused_by_field() {
        let field = |s: MqttSettings| match s.check() {
            Err(SettingsError::Value { field, .. }) => field,
            other => panic!("{other:?}"),
        };
        let base = MqttSettings::default();
        for host in ["mqtt://x", "a b", "x/y"] {
            let s = MqttSettings {
                host: host.into(),
                ..base.clone()
            };
            assert_eq!(field(s), "mqtt.host");
        }
        let s = MqttSettings {
            port: 0,
            ..base.clone()
        };
        assert_eq!(field(s), "mqtt.port");
        for topic in ["", "a/+", "a/#", "/a", "a//b", "a/", "$SYS"] {
            let s = MqttSettings {
                base_topic: topic.into(),
                ..base.clone()
            };
            assert_eq!(field(s), "mqtt.base_topic", "{topic}");
        }
        let s = MqttSettings {
            discovery_prefix: "x".repeat(65),
            ..base.clone()
        };
        assert_eq!(field(s), "mqtt.discovery_prefix");
        let s = MqttSettings {
            username: "a\nb".into(),
            ..base
        };
        assert_eq!(field(s), "mqtt.username");
    }

    #[test]
    fn brokers_are_written_for_people() {
        let mut s = MqttSettings {
            host: "192.168.1.10".into(),
            ..MqttSettings::default()
        };
        assert_eq!(s.broker(), "192.168.1.10:1883");
        s.host = "fd00::1".into();
        s.port = TLS_PORT;
        assert_eq!(s.broker(), "[fd00::1]:8883");
    }
}
