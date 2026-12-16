//! The nodes' keys for the tunnel over Wi-Fi (protocol/tunnel.md §8), kept
//! on this computer and nowhere else.
//!
//! One file per node: `node-<serial>.key`, the 32 key bytes, made at random
//! the first time the node is set up. Next to it, `node-<serial>.setup`
//! holds the address and port the node was last given (`a.b.c.d:port`), so
//! it isn't set up again on every plug-in.
//!
//! Where: `%ProgramData%\Roamba\secrets\` on Windows. Elsewhere
//! `/etc/roamba/secrets/` if this process can write there (running as
//! root), else `~/.config/roamba/secrets/`; files are made owner-only
//! (0600, folder 0700). On Windows the folder inherits `%ProgramData%`'s
//! permissions, which let local users read it.
//!
//! Several Roamba computers (`crate::computers`) keep their link keys here
//! too: on a main computer, `computer-<id>.key` for each computer joined to
//! it (never `node-`, so a joined computer can't connect to it as a node);
//! on a joined computer, the main's key as `node-<main id>.key`, since the
//! main connects to it as a node.
//!
//! Keys are never logged, and never go in `config.toml` or the window's JSON.
//! The master copy of the Bluetooth bonds (`bonds.bin`, see [`super::bonds`])
//! lives in the same folder, written the same way.

// =============================================================================
// Imports
// =============================================================================

use std::fs;
use std::io::{self, ErrorKind, Write};
use std::net::SocketAddrV4;
use std::path::{Path, PathBuf};

use thiserror::Error;

use super::net::{NetError, NodeKey, KEY_LEN};

// =============================================================================
// Types
// =============================================================================

/// Why a key couldn't be read or made.
#[derive(Debug, Error)]
pub enum KeyError {
    /// The serial isn't 1 to 32 ASCII letters and digits, so it can't name a file.
    #[error("the serial isn't valid for a key file")]
    BadSerial,
    /// The key file isn't 32 bytes.
    #[error("{0} isn't a key file (wrong size)")]
    Corrupt(PathBuf),
    /// Reading or writing failed.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// No random numbers for a new key.
    #[error(transparent)]
    Random(#[from] NetError),
}

/// The folder of node keys.
#[derive(Debug, Clone)]
pub struct KeyStore {
    dir: PathBuf,
}

// =============================================================================
// Helpers
// =============================================================================

fn check_serial(serial: &str) -> Result<(), KeyError> {
    let ok = (1..=32).contains(&serial.len()) && serial.bytes().all(|b| b.is_ascii_alphanumeric());
    if ok {
        Ok(())
    } else {
        Err(KeyError::BadSerial)
    }
}

pub(crate) fn create_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// Writes through a temporary file, owner-only where the system allows.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temporary = path.with_extension("new");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temporary, path)
}

/// Deletes `path`; one that isn't there is already gone.
fn remove_if_there(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

// =============================================================================
// Public API
// =============================================================================

impl KeyStore {
    /// Keys in `dir` (made when the first key is).
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// The usual folder (see the module notes), or `None` if there's no
    /// place for it.
    #[must_use]
    pub fn default_dir() -> Option<PathBuf> {
        if cfg!(windows) {
            let base = std::env::var_os("ProgramData").filter(|v| !v.is_empty())?;
            return Some(PathBuf::from(base).join("Roamba").join("secrets"));
        }
        let system = PathBuf::from("/etc/roamba/secrets");
        if create_dir(&system).is_ok()
            && fs::metadata(&system).is_ok_and(|m| !m.permissions().readonly())
        {
            let probe = system.join(".write-test");
            if fs::write(&probe, b"").is_ok() {
                let _ = fs::remove_file(probe);
                return Some(system);
            }
        }
        let home = std::env::var_os("HOME").filter(|v| !v.is_empty())?;
        Some(
            PathBuf::from(home)
                .join(".config")
                .join("roamba")
                .join("secrets"),
        )
    }

    /// The folder.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, serial: &str, extension: &str) -> Result<PathBuf, KeyError> {
        check_serial(serial)?;
        Ok(self.dir.join(format!("node-{serial}.{extension}")))
    }

    /// The node's key, if it has one.
    ///
    /// # Errors
    /// [`KeyError::BadSerial`], [`KeyError::Corrupt`] or an I/O error.
    pub fn key(&self, serial: &str) -> Result<Option<NodeKey>, KeyError> {
        let path = self.path(serial, "key")?;
        match fs::read(&path) {
            Ok(bytes) => {
                let bytes: [u8; KEY_LEN] = bytes
                    .as_slice()
                    .try_into()
                    .map_err(|_| KeyError::Corrupt(path))?;
                Ok(Some(NodeKey::from_bytes(bytes)))
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// The node's key, made and stored now if it has none.
    ///
    /// # Errors
    /// As [`key`](Self::key), or if a new key can't be made or stored.
    pub fn key_or_new(&self, serial: &str) -> Result<NodeKey, KeyError> {
        if let Some(key) = self.key(serial)? {
            return Ok(key);
        }
        let key = NodeKey::generate()?;
        create_dir(&self.dir)?;
        write_private(&self.path(serial, "key")?, key.as_bytes())?;
        Ok(key)
    }

    /// Stores `key` as the node's key, replacing any it had (a main
    /// computer's key on the computer joined to it).
    ///
    /// # Errors
    /// [`KeyError::BadSerial`] or an I/O error.
    pub fn set_key(&self, serial: &str, key: &NodeKey) -> Result<(), KeyError> {
        let path = self.path(serial, "key")?;
        create_dir(&self.dir)?;
        write_private(&path, key.as_bytes())?;
        Ok(())
    }

    /// Deletes the node's key and its setup note, if it has them.
    ///
    /// # Errors
    /// [`KeyError::BadSerial`] or an I/O error.
    pub fn forget(&self, serial: &str) -> Result<(), KeyError> {
        for extension in ["key", "setup"] {
            remove_if_there(&self.path(serial, extension)?)?;
        }
        Ok(())
    }

    fn computer_path(&self, id: &str) -> Result<PathBuf, KeyError> {
        check_serial(id)?;
        Ok(self.dir.join(format!("computer-{id}.key")))
    }

    /// The link key for a computer joined to this one, if there is one.
    ///
    /// # Errors
    /// [`KeyError::BadSerial`], [`KeyError::Corrupt`] or an I/O error.
    pub fn computer_key(&self, id: &str) -> Result<Option<NodeKey>, KeyError> {
        let path = self.computer_path(id)?;
        match fs::read(&path) {
            Ok(bytes) => {
                let bytes: [u8; KEY_LEN] = bytes
                    .as_slice()
                    .try_into()
                    .map_err(|_| KeyError::Corrupt(path))?;
                Ok(Some(NodeKey::from_bytes(bytes)))
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Stores the link key for a computer joined to this one.
    ///
    /// # Errors
    /// [`KeyError::BadSerial`] or an I/O error.
    pub fn set_computer_key(&self, id: &str, key: &NodeKey) -> Result<(), KeyError> {
        let path = self.computer_path(id)?;
        create_dir(&self.dir)?;
        write_private(&path, key.as_bytes())?;
        Ok(())
    }

    /// Deletes the link key for a computer joined to this one.
    ///
    /// # Errors
    /// [`KeyError::BadSerial`] or an I/O error.
    pub fn forget_computer(&self, id: &str) -> Result<(), KeyError> {
        remove_if_there(&self.computer_path(id)?)?;
        Ok(())
    }

    /// The address and port the node was last set up with, if any.
    #[must_use]
    pub fn set_up_with(&self, serial: &str) -> Option<SocketAddrV4> {
        let text = fs::read_to_string(self.path(serial, "setup").ok()?).ok()?;
        text.trim().parse().ok()
    }

    /// Remembers that the node stored this address and port.
    ///
    /// # Errors
    /// [`KeyError::BadSerial`] or an I/O error.
    pub fn remember_set_up(&self, serial: &str, address: SocketAddrV4) -> Result<(), KeyError> {
        create_dir(&self.dir)?;
        write_private(
            &self.path(serial, "setup")?,
            format!("{address}\n").as_bytes(),
        )?;
        Ok(())
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    fn temporary_store(name: &str) -> KeyStore {
        let dir = std::env::temp_dir().join(format!("roamba-keys-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        KeyStore::new(dir)
    }

    #[test]
    fn a_key_is_made_once_and_kept() {
        let store = temporary_store("once");
        assert!(store.key("E6614C311B7A8B2C").unwrap().is_none());
        let made = store.key_or_new("E6614C311B7A8B2C").unwrap();
        assert_eq!(store.key_or_new("E6614C311B7A8B2C").unwrap(), made);
        assert_eq!(store.key("E6614C311B7A8B2C").unwrap(), Some(made.clone()));
        let other = store.key_or_new("0000000000000001").unwrap();
        assert_ne!(other, made, "one key per node");
        let _ = fs::remove_dir_all(store.dir());
    }

    #[test]
    fn the_setup_is_remembered() {
        let store = temporary_store("setup");
        assert_eq!(store.set_up_with("AB12"), None);
        let address: SocketAddrV4 = "192.168.1.20:47130".parse().unwrap();
        store.remember_set_up("AB12", address).unwrap();
        assert_eq!(store.set_up_with("AB12"), Some(address));
        let _ = fs::remove_dir_all(store.dir());
    }

    #[test]
    fn computer_keys_are_apart_from_node_keys_and_can_be_forgotten() {
        let store = temporary_store("computers");
        let key = NodeKey::from_bytes([7; 32]);
        store.set_computer_key("../x", &key).unwrap_err();
        store.set_computer_key("RC00112233445566", &key).unwrap();
        assert_eq!(
            store.computer_key("RC00112233445566").unwrap(),
            Some(key.clone())
        );
        assert_eq!(
            store.key("RC00112233445566").unwrap(),
            None,
            "not a node key"
        );
        store.set_key("RCAABBCCDDEEFF00", &key).unwrap();
        assert_eq!(store.key("RCAABBCCDDEEFF00").unwrap(), Some(key));
        store.forget("RCAABBCCDDEEFF00").unwrap();
        store.forget("RCAABBCCDDEEFF00").unwrap();
        assert_eq!(store.key("RCAABBCCDDEEFF00").unwrap(), None);
        store.forget_computer("RC00112233445566").unwrap();
        assert_eq!(store.computer_key("RC00112233445566").unwrap(), None);
        let _ = fs::remove_dir_all(store.dir());
    }

    #[test]
    fn bad_serials_and_files_are_refused() {
        let store = temporary_store("bad");
        for serial in ["", "../x", "a\\b", "C:", "with space", &"A".repeat(33)] {
            assert!(
                matches!(store.key(serial), Err(KeyError::BadSerial)),
                "{serial:?}"
            );
        }
        create_dir(store.dir()).unwrap();
        fs::write(store.dir().join("node-AB.key"), [0; 5]).unwrap();
        assert!(matches!(store.key("AB"), Err(KeyError::Corrupt(_))));
        let _ = fs::remove_dir_all(store.dir());
    }
}
