//! The nodes' keys for the tunnel over Wi-Fi (protocol/tunnel.md §8), kept
//! on this computer and nowhere else.
//!
//! One file per node: `node-<serial>.key`, the 32 key bytes, made at random
//! the first time the node is set up. Next to it, `node-<serial>.setup`
//! holds the address and port the node was last given (`a.b.c.d:port`), so
//! it isn't set up again on every plug-in. And `node-<serial>.v2` marks a
//! node that has spoken link version 2 (forward secrecy, protocol/tunnel.md
//! §8) with its current key: version 1 is refused from it from then on
//! (no downgrade). A new key for the node removes the mark.
//!
//! Where: `%ProgramData%\Blueteeth\secrets\` on Windows. Elsewhere
//! `/etc/blueteeth/secrets/` if this process can write there (running as
//! root), else `~/.config/blueteeth/secrets/`; files are made owner-only
//! (0600, folder 0700). On Windows the service protects `%ProgramData%\Blueteeth`
//! at start-up so only this user, SYSTEM and Administrators can use it, and
//! sets aside anything in it owned by someone else
//! ([`crate::private_files`]): a planted key is never adopted.
//!
//! Several Blueteeth computers (`crate::computers`) keep their link keys here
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
use std::io::{self, ErrorKind};
use std::net::SocketAddrV4;
use std::path::{Path, PathBuf};

use thiserror::Error;

use super::net::{NetError, NodeKey, KEY_LEN};
use crate::private_files;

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

pub(crate) use crate::private_files::{create_dir, write_private};

/// The key in `path`, if there is one.
fn read_key(path: PathBuf) -> Result<Option<NodeKey>, KeyError> {
    match private_files::read(&path) {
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
            return Some(PathBuf::from(base).join("Blueteeth").join("secrets"));
        }
        let system = PathBuf::from("/etc/blueteeth/secrets");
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
                .join("blueteeth")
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
        read_key(self.path(serial, "key")?)
    }

    /// The node's key, made and stored now if it has none. A key file
    /// owned by another user (planted) is never adopted: a new key replaces
    /// it.
    ///
    /// # Errors
    /// As [`key`](Self::key), or if a new key can't be made or stored.
    pub fn key_or_new(&self, serial: &str) -> Result<NodeKey, KeyError> {
        let path = self.path(serial, "key")?;
        match self.key(serial) {
            Ok(Some(key)) => return Ok(key),
            Ok(None) => {}
            Err(KeyError::Io(_)) if private_files::is_untrusted(&path) => {
                log::warn!("node {serial}: its key file isn't this user's; making a new key");
            }
            Err(e) => return Err(e),
        }
        let key = NodeKey::generate()?;
        create_dir(&self.dir)?;
        write_private(&path, key.as_bytes())?;
        remove_if_there(&self.path(serial, "v2")?)?;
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
        // The mark goes first: a failure leaves the old key with no mark
        // rather than the new key with the old key's.
        remove_if_there(&self.path(serial, "v2")?)?;
        write_private(&path, key.as_bytes())?;
        Ok(())
    }

    /// Whether the node has spoken link version 2 with its current key
    /// ([`mark_speaks_v2`](Self::mark_speaks_v2)): then a version 1 hello
    /// from it is refused. A mark that can't be read (another user's file,
    /// an I/O error) counts as there: refusing version 1 is the safe side.
    #[must_use]
    pub fn speaks_v2(&self, serial: &str) -> bool {
        let Ok(path) = self.path(serial, "v2") else {
            return false; // no key file can have this name either
        };
        match private_files::read(&path) {
            Ok(_) => true,
            Err(e) => e.kind() != ErrorKind::NotFound,
        }
    }

    /// Marks the node as speaking link version 2 with its current key.
    ///
    /// # Errors
    /// [`KeyError::BadSerial`] or an I/O error.
    pub fn mark_speaks_v2(&self, serial: &str) -> Result<(), KeyError> {
        let path = self.path(serial, "v2")?;
        create_dir(&self.dir)?;
        write_private(&path, b"2\n")?;
        Ok(())
    }

    /// The highest link version the node has spoken with its current key: 0
    /// (none noted), 2 or 3 (the `.v2` mark holds the number; an old mark
    /// says 2). A mark that can't be read counts as 3: refusing lower
    /// versions is the safe side.
    #[must_use]
    pub fn link_version_seen(&self, serial: &str) -> u8 {
        let Ok(path) = self.path(serial, "v2") else {
            return 0;
        };
        match private_files::read(&path) {
            Ok(bytes) if bytes.first() == Some(&b'3') => 3,
            Ok(_) => 2,
            Err(e) if e.kind() == ErrorKind::NotFound => 0,
            Err(_) => 3,
        }
    }

    /// Notes that the node has spoken link version 3 with its current key
    /// (§20.2): lower versions are refused from it from then on.
    ///
    /// # Errors
    /// [`KeyError::BadSerial`] or an I/O error.
    pub fn mark_speaks_v3(&self, serial: &str) -> Result<(), KeyError> {
        let path = self.path(serial, "v2")?;
        create_dir(&self.dir)?;
        write_private(&path, b"3\n")?;
        Ok(())
    }

    /// This server's key slot (§20): the number in the `slot` file of the
    /// secrets folder, 0 if there is none or it doesn't parse as 0-7.
    #[must_use]
    pub fn own_slot(&self) -> u8 {
        private_files::read(&self.dir.join("slot"))
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|text| text.trim().parse::<u8>().ok())
            .filter(|slot| *slot < 8)
            .unwrap_or(0)
    }

    /// Whether this server's slot was ever chosen (a `slot` file exists).
    #[must_use]
    pub fn has_own_slot(&self) -> bool {
        self.dir.join("slot").exists()
    }

    /// Sets this server's key slot (§20), 0 to 7.
    ///
    /// # Errors
    /// An I/O error, or `InvalidInput` for a slot over 7.
    pub fn set_own_slot(&self, slot: u8) -> io::Result<()> {
        if slot >= 8 {
            return Err(io::Error::new(ErrorKind::InvalidInput, "slots are 0 to 7"));
        }
        private_files::write_private(&self.dir.join("slot"), format!("{slot}\n").as_bytes())
    }

    /// The serials with a node key here (this server's slot's link keys),
    /// computers' keys left out.
    #[must_use]
    pub fn node_serials(&self) -> Vec<String> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut serials: Vec<String> = entries
            .filter_map(|e| {
                let name = e.ok()?.file_name().into_string().ok()?;
                let serial = name.strip_prefix("node-")?.strip_suffix(".key")?.to_owned();
                (check_serial(&serial).is_ok() && !crate::computers::is_computer_id(&serial))
                    .then_some(serial)
            })
            .collect();
        serials.sort();
        serials
    }

    /// Deletes the node's link key only (new keys for this server's slot).
    ///
    /// # Errors
    /// [`KeyError::BadSerial`] or an I/O error.
    pub fn forget_node_key(&self, serial: &str) -> Result<(), KeyError> {
        remove_if_there(&self.path(serial, "key")?)?;
        Ok(())
    }

    /// Deletes the node's key, its setup note and its version 2 mark, if it
    /// has them.
    ///
    /// # Errors
    /// [`KeyError::BadSerial`] or an I/O error.
    pub fn forget(&self, serial: &str) -> Result<(), KeyError> {
        for extension in ["key", "setup", "v2"] {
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
        read_key(self.computer_path(id)?)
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
        let text = private_files::read_to_string(&self.path(serial, "setup").ok()?).ok()?;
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
        let dir =
            std::env::temp_dir().join(format!("blueteeth-keys-{name}-{}", std::process::id()));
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
    fn a_planted_key_is_never_adopted() {
        let store = temporary_store("planted");
        create_dir(store.dir()).unwrap();
        let path = store.dir().join("node-AB12.key");
        fs::write(&path, [9; 32]).unwrap();
        // As the start-up check marks a file another user owns.
        private_files::tests_mark_untrusted(&path);
        assert!(store.key("AB12").is_err(), "not read");
        let made = store.key_or_new("AB12").unwrap();
        assert_ne!(made, NodeKey::from_bytes([9; 32]), "not adopted");
        assert_eq!(store.key("AB12").unwrap(), Some(made), "replaced");
        let _ = fs::remove_dir_all(store.dir());
    }

    #[test]
    fn the_version_2_mark_is_kept_per_key() {
        let store = temporary_store("v2");
        assert!(!store.speaks_v2("AB12"));
        store.key_or_new("AB12").unwrap();
        store.mark_speaks_v2("AB12").unwrap();
        assert!(store.speaks_v2("AB12"));
        assert_eq!(store.link_version_seen("AB12"), 2);
        assert!(!store.speaks_v2("CD34"), "per node");
        store.key_or_new("AB12").unwrap();
        assert!(store.speaks_v2("AB12"), "the same key keeps it");
        store
            .set_key("AB12", &NodeKey::from_bytes([3; 32]))
            .unwrap();
        assert!(!store.speaks_v2("AB12"), "a new key drops it");
        store.mark_speaks_v2("AB12").unwrap();
        store.forget("AB12").unwrap();
        assert!(!store.speaks_v2("AB12"), "forgotten with the key");
        assert!(!store.speaks_v2("../x"));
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
