//! The broker password and the device-id key, in the secrets folder
//! (`%ProgramData%\Blueteeth\secrets` on Windows), written with
//! [`crate::private_files::write_private`].
//!
//! - **The password** is kept with the broker it was given for (host, port
//!   and user name). Change any of those and it isn't sent any more until
//!   it's entered again, so a changed broker address (the settings can be
//!   changed from a signed-in phone) can never collect it. It is never in
//!   `config.toml`, never logged, and the window's API only says whether
//!   one is set.
//! - **The id key** is 32 random bytes made on first use. Device ids in
//!   topics and in Home Assistant are a keyed hash of the Bluetooth address
//!   ([`IdKey::device_id`]): stable on this computer, and not reversible to
//!   the address by anyone without the key.

// =============================================================================
// Imports
// =============================================================================

use std::fmt;
use std::fs;
use std::io;
use std::path::PathBuf;

use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::{Zeroize, Zeroizing};

use super::settings::MqttSettings;
use crate::private_files;

// =============================================================================
// Constants
// =============================================================================

/// The password and the broker it is for.
pub const PASSWORD_FILE: &str = "mqtt-password.json";

/// The key device ids are made with.
pub const ID_KEY_FILE: &str = "mqtt-id.key";

/// What every client id starts with: kept from the project's old name
/// (docs/rename.md), so the broker keeps seeing the same client.
pub const CLIENT_ID_PREFIX: &str = "roamba-";

/// Longest password taken, in bytes.
pub const MAX_PASSWORD: usize = 256;

// =============================================================================
// Types
// =============================================================================

/// Where the MQTT secrets are kept.
#[derive(Debug, Clone)]
pub struct Secrets {
    dir: Option<PathBuf>,
}

/// A broker password. Its `Debug` never shows it, and it is wiped when
/// dropped.
#[derive(Clone, PartialEq, Eq)]
pub struct Password(Zeroizing<String>);

/// Whether there's a password for the broker in the settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasswordState {
    /// None stored.
    None,
    /// One for this broker.
    Set(Password),
    /// One for another broker (host, port or user name changed, or
    /// TLS turned off): not sent.
    OtherBroker,
}

/// The key device ids are made with.
#[derive(Clone)]
pub struct IdKey([u8; 32]);

/// Why the password wasn't stored.
#[derive(Debug, thiserror::Error)]
pub enum PasswordError {
    /// No secrets folder on this computer.
    #[error("there's no secrets folder on this computer")]
    NoFolder,
    /// Too long.
    #[error("the password is at most {MAX_PASSWORD} bytes")]
    TooLong,
    /// No broker set yet.
    #[error("set the broker's address first")]
    NoBroker,
    /// Reading or writing failed.
    #[error("{0}")]
    Io(#[from] io::Error),
}

/// What [`PASSWORD_FILE`] holds.
#[derive(Serialize, Deserialize)]
struct Stored {
    host: String,
    port: u16,
    username: String,
    password: String,
    /// Entered for a TLS connection (files from before this have none).
    #[serde(default)]
    tls: bool,
}

impl Drop for Stored {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

// =============================================================================
// Public API
// =============================================================================

impl Secrets {
    /// Secrets in `dir` (`None`: nowhere; nothing is kept).
    #[must_use]
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self { dir }
    }

    /// The service's secrets folder.
    #[must_use]
    pub fn default_dir() -> Self {
        Self::new(crate::tunnel::keys::KeyStore::default_dir())
    }

    /// Stores `password` for the broker in `settings`; empty removes it.
    ///
    /// # Errors
    /// [`PasswordError`] says why; nothing changes then.
    pub fn set_password(
        &self,
        settings: &MqttSettings,
        password: &str,
    ) -> Result<(), PasswordError> {
        let dir = self.dir.as_ref().ok_or(PasswordError::NoFolder)?;
        let path = dir.join(PASSWORD_FILE);
        if password.is_empty() {
            return match fs::remove_file(&path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
                _ => Ok(()),
            };
        }
        if password.len() > MAX_PASSWORD {
            return Err(PasswordError::TooLong);
        }
        if settings.host.trim().is_empty() {
            return Err(PasswordError::NoBroker);
        }
        let stored = Stored {
            host: broker_host(settings),
            port: settings.port,
            username: settings.username.clone(),
            password: password.to_owned(),
            tls: settings.tls,
        };
        let text = Zeroizing::new(serde_json::to_string(&stored).map_err(io::Error::other)?);
        private_files::create_dir(dir)?;
        private_files::write_private(&path, text.as_bytes())?;
        Ok(())
    }

    /// The password for the broker in `settings`, if one is stored for it.
    #[must_use]
    pub fn password_for(&self, settings: &MqttSettings) -> PasswordState {
        let Some(dir) = &self.dir else {
            return PasswordState::None;
        };
        let Ok(text) = private_files::read_to_string(&dir.join(PASSWORD_FILE)) else {
            return PasswordState::None;
        };
        let text = Zeroizing::new(text);
        let Ok(stored) = serde_json::from_str::<Stored>(&text) else {
            return PasswordState::None;
        };
        if stored.host == broker_host(settings)
            && stored.port == settings.port
            && stored.username == settings.username
            // One entered for TLS is never sent in the clear.
            && (settings.tls || !stored.tls)
        {
            PasswordState::Set(Password(Zeroizing::new(stored.password.clone())))
        } else {
            PasswordState::OtherBroker
        }
    }

    /// The stored password with the broker it's for, as kept (clusters
    /// share it so any server can connect): `None` if none is stored.
    #[must_use]
    pub fn password_record(&self) -> Option<Zeroizing<String>> {
        let text = Zeroizing::new(
            private_files::read_to_string(&self.dir.as_ref()?.join(PASSWORD_FILE)).ok()?,
        );
        serde_json::from_str::<Stored>(&text).ok()?;
        Some(text)
    }

    /// Keeps another server's password record ([`Self::password_record`]);
    /// `None` removes the stored password. Returns whether it changed.
    ///
    /// # Errors
    /// No secrets folder, a record that isn't one, or the write failed.
    pub fn set_password_record(&self, record: Option<&str>) -> io::Result<bool> {
        let dir = self
            .dir
            .as_ref()
            .ok_or_else(|| io::Error::other("no secrets folder"))?;
        let path = dir.join(PASSWORD_FILE);
        if self.password_record().as_deref().map(String::as_str) == record {
            return Ok(false);
        }
        match record {
            None => match fs::remove_file(&path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(true),
            },
            Some(record) => {
                serde_json::from_str::<Stored>(record)
                    .map_err(|_| io::Error::other("not a password record"))?;
                private_files::create_dir(dir)?;
                private_files::write_private(&path, record.as_bytes())?;
                Ok(true)
            }
        }
    }

    /// The id key as hex, if one is stored (never makes one).
    #[must_use]
    pub fn id_key_hex(&self) -> Option<Zeroizing<String>> {
        let bytes =
            Zeroizing::new(private_files::read(&self.dir.as_ref()?.join(ID_KEY_FILE)).ok()?);
        (bytes.len() == 32)
            .then(|| Zeroizing::new(bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()))
    }

    /// Keeps another server's id key (hex), so every server of a cluster
    /// names devices alike. Returns whether it changed.
    ///
    /// # Errors
    /// No secrets folder, not 32 bytes of hex, or the write failed.
    pub fn set_id_key_hex(&self, hex: &str) -> io::Result<bool> {
        let dir = self
            .dir
            .as_ref()
            .ok_or_else(|| io::Error::other("no secrets folder"))?;
        if self.id_key_hex().as_deref().map(String::as_str) == Some(hex) {
            return Ok(false);
        }
        let mut key = Zeroizing::new([0u8; 32]);
        if hex.len() != 64 {
            return Err(io::Error::other("an id key is 32 bytes"));
        }
        for (i, byte) in key.iter_mut().enumerate() {
            *byte = u8::from_str_radix(hex.get(i * 2..i * 2 + 2).unwrap_or("zz"), 16)
                .map_err(|_| io::Error::other("an id key is hex"))?;
        }
        private_files::create_dir(dir)?;
        private_files::write_private(&dir.join(ID_KEY_FILE), key.as_slice())?;
        Ok(true)
    }

    /// The id key, made and stored on first use.
    ///
    /// # Errors
    /// If there's no secrets folder, or the key can't be read or made.
    pub fn id_key(&self) -> io::Result<IdKey> {
        let dir = self
            .dir
            .as_ref()
            .ok_or_else(|| io::Error::other("no secrets folder"))?;
        let path = dir.join(ID_KEY_FILE);
        match private_files::read(&path) {
            Ok(bytes) => {
                let bytes = Zeroizing::new(bytes);
                let key: [u8; 32] = bytes
                    .as_slice()
                    .try_into()
                    .map_err(|_| io::Error::other(format!("{} isn't 32 bytes", path.display())))?;
                Ok(IdKey(key))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let mut key = [0u8; 32];
                getrandom::fill(&mut key).map_err(|e| io::Error::other(e.to_string()))?;
                private_files::create_dir(dir)?;
                let made = private_files::create_private(&path, &key);
                key.zeroize();
                match made {
                    Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                    _ => {}
                }
                // Another thread may have made one first: use what's stored.
                let stored = Zeroizing::new(private_files::read(&path)?);
                let key: [u8; 32] = stored
                    .as_slice()
                    .try_into()
                    .map_err(|_| io::Error::other("id key isn't 32 bytes"))?;
                Ok(IdKey(key))
            }
            Err(e) => Err(e),
        }
    }
}

impl Password {
    /// The password, for the broker only.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(…)")
    }
}

impl IdKey {
    /// A key from bytes (tests).
    #[must_use]
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// A device's id: 16 hex digits of HMAC-SHA256 of its address (in
    /// capitals). The same on every start; not the address.
    #[must_use]
    pub fn device_id(&self, address: &str) -> String {
        self.hash(b"device", &address.to_ascii_uppercase())
    }

    /// This computer's id in Home Assistant: 16 hex digits.
    #[must_use]
    pub fn hub_id(&self) -> String {
        self.hash(b"hub", "")
    }

    /// The MQTT client id for this computer: `roamba-` and 12 hex digits.
    /// The prefix is the project's old name, kept on purpose (docs/rename.md):
    /// the broker knows this computer by it (ACLs, its session), like Home
    /// Assistant knows the entities by their `roamba_*` unique ids.
    #[must_use]
    pub fn client_id(&self) -> String {
        format!("{CLIENT_ID_PREFIX}{}", &self.hash(b"client", "")[..12])
    }

    fn hash(&self, label: &[u8], text: &str) -> String {
        let Ok(mut mac) = <Hmac<Sha256> as KeyInit>::new_from_slice(&self.0) else {
            return String::new(); // any key length is taken
        };
        mac.update(label);
        mac.update(&[0]);
        mac.update(text.as_bytes());
        let out = mac.finalize().into_bytes();
        out.iter().take(8).map(|b| format!("{b:02x}")).collect()
    }
}

impl fmt::Debug for IdKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("IdKey(…)")
    }
}

impl Drop for IdKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

// =============================================================================
// Helpers
// =============================================================================

fn broker_host(settings: &MqttSettings) -> String {
    settings.host.trim().to_ascii_lowercase()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
pub(crate) mod tests {
    use super::*;

    #[test]
    fn a_clusters_password_record_and_id_key_carry_over() {
        let (a, b) = (
            Secrets::new(Some(temp_dir("share-a"))),
            Secrets::new(Some(temp_dir("share-b"))),
        );
        let settings = MqttSettings {
            host: "broker.lan".into(),
            ..MqttSettings::default()
        };
        a.set_password(&settings, "pw").unwrap();
        let record = a.password_record().unwrap();
        assert!(b.set_password_record(Some(&record)).unwrap());
        assert!(!b.set_password_record(Some(&record)).unwrap());
        assert_eq!(b.password_for(&settings), a.password_for(&settings));
        assert!(b.set_password_record(Some("{}")).is_err());
        assert!(b.set_password_record(None).unwrap());
        assert_eq!(b.password_for(&settings), PasswordState::None);

        let key = a.id_key().unwrap();
        let hex = a.id_key_hex().unwrap();
        assert!(b.id_key_hex().is_none());
        assert!(b.set_id_key_hex(&hex).unwrap());
        assert_eq!(b.id_key().unwrap().hub_id(), key.hub_id());
        assert!(b.set_id_key_hex("zz").is_err());
    }

    pub(crate) fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("blueteeth-mqtt-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn broker() -> MqttSettings {
        MqttSettings {
            host: "Broker.local".into(),
            username: "blueteeth".into(),
            ..MqttSettings::default()
        }
    }

    #[test]
    fn the_password_is_kept_for_its_broker_only() {
        let dir = temp_dir("password");
        let secrets = Secrets::new(Some(dir.clone()));
        assert_eq!(secrets.password_for(&broker()), PasswordState::None);
        secrets.set_password(&broker(), "hunter2").unwrap();
        let PasswordState::Set(p) = secrets.password_for(&broker()) else {
            panic!()
        };
        assert_eq!(p.expose(), "hunter2");
        assert_eq!(format!("{p:?}"), "Password(…)");
        // The same broker written differently still has it.
        let same = MqttSettings {
            host: " broker.LOCAL ".into(),
            ..broker()
        };
        assert!(matches!(secrets.password_for(&same), PasswordState::Set(_)));
        // Another host, port or user: not sent.
        for other in [
            MqttSettings {
                host: "evil.example".into(),
                ..broker()
            },
            MqttSettings {
                port: 8883,
                ..broker()
            },
            MqttSettings {
                username: "x".into(),
                ..broker()
            },
        ] {
            assert_eq!(secrets.password_for(&other), PasswordState::OtherBroker);
        }
        // Entered for TLS: not sent once TLS is off, but sent again with it.
        let tls = MqttSettings {
            tls: true,
            ..broker()
        };
        assert!(matches!(secrets.password_for(&tls), PasswordState::Set(_)));
        secrets.set_password(&tls, "hunter2").unwrap();
        assert_eq!(secrets.password_for(&broker()), PasswordState::OtherBroker);
        assert!(matches!(secrets.password_for(&tls), PasswordState::Set(_)));
        // Never in the settings.
        let toml = toml::to_string(&broker()).unwrap();
        assert!(!toml.contains("hunter2"));
        secrets.set_password(&broker(), "").unwrap();
        assert_eq!(secrets.password_for(&broker()), PasswordState::None);
        secrets.set_password(&broker(), "").unwrap(); // already gone
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn passwords_need_a_broker_a_folder_and_a_sane_length() {
        let dir = temp_dir("password-checks");
        let secrets = Secrets::new(Some(dir.clone()));
        let no_host = MqttSettings::default();
        assert!(matches!(
            secrets.set_password(&no_host, "x"),
            Err(PasswordError::NoBroker)
        ));
        assert!(matches!(
            secrets.set_password(&broker(), &"x".repeat(MAX_PASSWORD + 1)),
            Err(PasswordError::TooLong)
        ));
        assert!(matches!(
            Secrets::new(None).set_password(&broker(), "x"),
            Err(PasswordError::NoFolder)
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn device_ids_are_stable_keyed_and_not_the_address() {
        let dir = temp_dir("id-key");
        let secrets = Secrets::new(Some(dir.clone()));
        let key = secrets.id_key().unwrap();
        let again = secrets.id_key().unwrap();
        let id = key.device_id("4C:B9:9B:11:2A:01");
        assert_eq!(id, again.device_id("4c:b9:9b:11:2a:01"));
        assert_eq!(id.len(), 16);
        assert!(!id.to_ascii_uppercase().contains("4CB99B"));
        let other = IdKey::from_bytes([7; 32]);
        assert_ne!(other.device_id("4C:B9:9B:11:2A:01"), id);
        assert!(key.client_id().starts_with(CLIENT_ID_PREFIX) && key.client_id().len() == 19);
        assert_eq!(format!("{key:?}"), "IdKey(…)");
        let _ = fs::remove_dir_all(&dir);
    }
}
