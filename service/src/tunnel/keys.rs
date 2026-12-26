//! The nodes' keys for the tunnel over Wi-Fi (protocol/tunnel.md §8), kept
//! on this computer and nowhere else.
//!
//! One file per node: `node-<serial>.key`, the 32 key bytes, made at random
//! the first time the node is set up. Next to it, `node-<serial>.setup`
//! holds the address and port the node was last given (`a.b.c.d:port`), so
//! it isn't set up again on every plug-in. And `node-<serial>.v2` marks a
//! node that has spoken link version 2 (forward secrecy, protocol/tunnel.md
//! §8) with its current key: version 1 is refused from it from then on
//! (no downgrade). A new key for the node removes the mark. While the node
//! may not have a new key yet, `node-<serial>.old` keeps the ones before it,
//! each with its key slot ([`KeyStore::keep_old_keys`]): the node is let in
//! with any of them until it is known to have the new one. And
//! `node-<serial>.usb` holds when (Unix ms) the node was last connected to this
//! PC by USB, so a removal elsewhere that is older than that never takes a
//! key made since ([`KeyStore::usb_contact_ms`]). `node-<serial>.phone` is
//! the name and password of the Wi-Fi network the node opens to be set up
//! from a phone ([`KeyStore::setup_network`]), to show while it can't be
//! reached.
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

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::{self, ErrorKind};
use std::net::SocketAddrV4;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use thiserror::Error;

use super::message::WifiPassword;
use super::net::{NetError, NodeKey, KEY_LEN};
use crate::computers::cluster::fingerprint;
use crate::computers::shared_slot::{node_key, Secret, SHARED_SLOT};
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

/// Most earlier keys kept for one node: new keys made that many times over
/// while it was away.
const MAX_OLD_KEYS: usize = 4;
/// The files kept for a node, by extension (`node-<serial>.<extension>`).
const NODE_FILES: [&str; 6] = ["key", "old", "setup", "v2", "usb", "phone"];
/// One of them in the file: its key slot, then the key.
const OLD_KEY_LEN: usize = 1 + KEY_LEN;

/// A key a node may be linked with, and the slot it is for (§20).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkKey {
    /// The key.
    pub key: NodeKey,
    /// The key slot it is in on the node.
    pub slot: u8,
    /// It is the one in use here now, not one from before it.
    pub current: bool,
}

/// The folder of node keys, with what is known of them only while the
/// service runs (the same for every clone).
#[derive(Debug, Clone)]
pub struct KeyStore {
    dir: PathBuf,
    live: Arc<Mutex<Live>>,
}

#[derive(Default)]
struct Live {
    /// The cluster's shared slot (`computers::shared_slot`): its secrets, and
    /// the nodes that may have a key made from them.
    shared: (Vec<Secret>, BTreeSet<String>),
    /// The key each node was last known to have, by fingerprint.
    proven: HashMap<String, [u8; 8]>,
}

impl std::fmt::Debug for Live {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Live").finish_non_exhaustive()
    }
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
        Self {
            dir,
            live: Arc::default(),
        }
    }

    fn live(&self) -> MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The shared slot's secrets, the one in use first, and the nodes the
    /// cluster knows: each may have a key made from any of them.
    pub fn set_shared(&self, secrets: Vec<Secret>, nodes: BTreeSet<String>) {
        self.live().shared = (secrets, nodes);
    }

    /// The nodes the cluster knows that there is a shared key for.
    #[must_use]
    pub fn shared_serials(&self) -> Vec<String> {
        let live = self.live();
        let any = !live.shared.0.is_empty();
        live.shared.1.iter().filter(|_| any).cloned().collect()
    }

    /// Node `serial` has `key`: it opened a link with it, or said so on one.
    pub fn note_proven(&self, serial: &str, key: &NodeKey) {
        self.live()
            .proven
            .insert(serial.to_owned(), fingerprint(key.as_bytes()));
    }

    /// Node `serial` may not have the key it was known to have.
    pub fn doubt(&self, serial: &str) {
        self.live().proven.remove(serial);
    }

    /// Whether `key` is the one node `serial` is known to have.
    #[must_use]
    pub fn is_proven(&self, serial: &str, key: &NodeKey) -> bool {
        self.live().proven.get(serial) == Some(&fingerprint(key.as_bytes()))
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

    /// Stores `key` for this server's slot on a node with key slots, replacing
    /// any it had. Only firmware that speaks link version 3 has them, so lower
    /// versions stay refused.
    ///
    /// # Errors
    /// [`KeyError::BadSerial`] or an I/O error.
    pub fn set_slot_key(&self, serial: &str, key: &NodeKey) -> Result<(), KeyError> {
        let path = self.path(serial, "key")?;
        create_dir(&self.dir)?;
        write_private(&path, key.as_bytes())?;
        self.mark_speaks_v3(serial)
    }

    /// Before this server's slot changes from `slot`: every node's key is kept
    /// as an earlier one until the node has its key for the new slot
    /// ([`KeyStore::settle`]). With `renew` it is no longer the current one,
    /// so a new one is made.
    ///
    /// # Errors
    /// An I/O error; no key is lost.
    pub fn keep_old_keys(&self, slot: u8, renew: bool) -> Result<(), KeyError> {
        for serial in self.node_serials() {
            let Some(key) = self.key(&serial)? else {
                continue; // its earlier ones are kept already
            };
            let mut old = self.old_keys(&serial);
            old.retain(|(s, k)| (*s, k) != (slot, &key));
            old.insert(0, (slot, key));
            old.truncate(MAX_OLD_KEYS);
            self.write_old_keys(&serial, &old)?;
            if renew {
                remove_if_there(&self.path(&serial, "key")?)?;
            }
        }
        Ok(())
    }

    /// Keeps `key`, which the node may have in `slot`, behind its other
    /// earlier ones until it has the current one ([`KeyStore::settle`]).
    ///
    /// # Errors
    /// [`KeyError::BadSerial`] or an I/O error.
    pub fn keep_old_key(&self, serial: &str, slot: u8, key: &NodeKey) -> Result<(), KeyError> {
        let mut old = self.old_keys(serial);
        if old.len() >= MAX_OLD_KEYS || old.iter().any(|(s, k)| (*s, k) == (slot, key)) {
            return Ok(());
        }
        old.push((slot, key.clone()));
        create_dir(&self.dir)?;
        self.write_old_keys(serial, &old)
    }

    fn write_old_keys(&self, serial: &str, old: &[(u8, NodeKey)]) -> Result<(), KeyError> {
        let mut bytes = zeroize::Zeroizing::new(Vec::with_capacity(old.len() * OLD_KEY_LEN));
        for (slot, key) in old {
            bytes.push(*slot);
            bytes.extend_from_slice(key.as_bytes());
        }
        write_private(&self.path(serial, "old")?, &bytes)?;
        Ok(())
    }

    /// The node's earlier keys and their slots, the last one first.
    #[must_use]
    pub fn old_keys(&self, serial: &str) -> Vec<(u8, NodeKey)> {
        let Ok(path) = self.path(serial, "old") else {
            return Vec::new();
        };
        let bytes = match private_files::read(&path) {
            Ok(bytes) => zeroize::Zeroizing::new(bytes),
            Err(e) => {
                if e.kind() != ErrorKind::NotFound {
                    log::warn!("node {serial}: its earlier keys can't be read: {e}");
                }
                return Vec::new();
            }
        };
        bytes
            .chunks_exact(OLD_KEY_LEN)
            .filter_map(|entry| {
                let (slot, key) = entry.split_first()?;
                Some((*slot, NodeKey::from_bytes(key.try_into().ok()?)))
            })
            .filter(|(slot, _)| *slot < 8)
            .collect()
    }

    /// Every key the node may be linked with: the current one, then those from
    /// before it that it may still have, then the cluster's shared ones.
    ///
    /// # Errors
    /// As [`KeyStore::key`].
    pub fn link_keys(&self, serial: &str) -> Result<Vec<LinkKey>, KeyError> {
        let current = self.key(serial)?.map(|key| LinkKey {
            key,
            slot: self.own_slot(),
            current: true,
        });
        let old = self
            .old_keys(serial)
            .into_iter()
            .map(|(slot, key)| LinkKey {
                key,
                slot,
                current: false,
            });
        let shared: Vec<LinkKey> = {
            let live = self.live();
            let (secrets, nodes) = &live.shared;
            secrets
                .iter()
                .filter(|_| nodes.contains(serial))
                .map(|secret| LinkKey {
                    key: node_key(secret, serial),
                    slot: SHARED_SLOT,
                    current: false,
                })
                .collect()
        };
        Ok(current.into_iter().chain(old).chain(shared).collect())
    }

    /// The node has its current key: those from before it go. Returns whether
    /// there were any.
    ///
    /// # Errors
    /// [`KeyError::BadSerial`] or an I/O error.
    pub fn settle(&self, serial: &str) -> Result<bool, KeyError> {
        let path = self.path(serial, "old")?;
        let any = path.exists();
        remove_if_there(&path)?;
        Ok(any)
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

    /// The serials with a node key here (this server's slot's link keys, or
    /// ones from before it), computers' keys left out.
    #[must_use]
    pub fn node_serials(&self) -> Vec<String> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut serials: Vec<String> = entries
            .filter_map(|e| {
                let name = e.ok()?.file_name().into_string().ok()?;
                let name = name.strip_prefix("node-")?;
                let serial = name
                    .strip_suffix(".key")
                    .or_else(|| name.strip_suffix(".old"))?
                    .to_owned();
                (check_serial(&serial).is_ok() && !crate::computers::is_computer_id(&serial))
                    .then_some(serial)
            })
            .collect();
        serials.sort();
        serials.dedup();
        serials
    }

    /// Deletes the node's keys (current, earlier ones and the version 2
    /// mark), its setup note and its USB note, if it has them, and stops
    /// taking the cluster's shared key from it.
    ///
    /// # Errors
    /// [`KeyError::BadSerial`] or an I/O error.
    pub fn forget(&self, serial: &str) -> Result<(), KeyError> {
        {
            let mut live = self.live();
            live.shared.1.remove(serial);
            live.proven.remove(serial);
        }
        for extension in NODE_FILES {
            remove_if_there(&self.path(serial, extension)?)?;
        }
        Ok(())
    }

    /// Whether any file of the node's is kept here (see [`KeyStore::forget`]).
    #[must_use]
    pub fn has_node_files(&self, serial: &str) -> bool {
        NODE_FILES
            .iter()
            .any(|ext| self.path(serial, ext).is_ok_and(|path| path.exists()))
    }

    /// Keeps what the node said of its phone set-up network (its name and
    /// password), if that is new.
    ///
    /// # Errors
    /// [`KeyError::BadSerial`] or an I/O error.
    pub fn keep_setup_network(
        &self,
        serial: &str,
        ssid: &str,
        password: &WifiPassword,
    ) -> Result<(), KeyError> {
        let path = self.path(serial, "phone")?;
        let Some(password) = password.text().filter(|_| !ssid.contains('\n')) else {
            return Ok(()); // nothing a phone could join with
        };
        if self
            .setup_network(serial)
            .is_some_and(|(s, p)| s == ssid && *p == *password)
        {
            return Ok(());
        }
        let text = zeroize::Zeroizing::new(format!("{ssid}\n{password}\n"));
        create_dir(&self.dir)?;
        write_private(&path, text.as_bytes())?;
        Ok(())
    }

    /// The name and password of the node's phone set-up network, as it last
    /// said them to this server.
    #[must_use]
    pub fn setup_network(&self, serial: &str) -> Option<(String, zeroize::Zeroizing<String>)> {
        let text = private_files::read_to_string(&self.path(serial, "phone").ok()?).ok()?;
        let text = zeroize::Zeroizing::new(text);
        let mut lines = text.lines();
        let ssid = lines.next()?.to_owned();
        let password = lines.next().filter(|p| !p.is_empty())?.to_owned();
        Some((ssid, zeroize::Zeroizing::new(password)))
    }

    /// Notes that the node is connected to this PC by USB at `at_ms` (Unix
    /// ms), as it is when it connects and when it stops.
    ///
    /// # Errors
    /// [`KeyError::BadSerial`] or an I/O error.
    pub fn note_usb_contact(&self, serial: &str, at_ms: u64) -> Result<(), KeyError> {
        let path = self.path(serial, "usb")?;
        create_dir(&self.dir)?;
        write_private(&path, format!("{at_ms}\n").as_bytes())?;
        Ok(())
    }

    /// When the node was last connected to this PC by USB or set up by it
    /// (Unix ms): the time noted by [`KeyStore::note_usb_contact`], or for a
    /// key from before that the time of its setup note; 0 if neither.
    #[must_use]
    pub fn usb_contact_ms(&self, serial: &str) -> u64 {
        let noted = self
            .path(serial, "usb")
            .ok()
            .and_then(|path| private_files::read_to_string(&path).ok())
            .and_then(|text| text.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let set_up = self
            .path(serial, "setup")
            .ok()
            .and_then(|path| fs::metadata(path).ok()?.modified().ok())
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0));
        noted.max(set_up)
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
    fn forgetting_a_node_deletes_every_file_it_has() {
        let store = temporary_store("forget-all");
        let serial = "2307530000006681";
        store.key_or_new(serial).unwrap();
        // Earlier keys, from a move to another slot, and the new one.
        store.keep_old_keys(0, true).unwrap();
        store
            .set_slot_key(serial, &NodeKey::from_bytes([2; 32]))
            .unwrap();
        store.note_usb_contact(serial, 42).unwrap();
        assert_eq!(store.usb_contact_ms(serial), 42);
        store
            .remember_set_up(serial, "192.168.1.20:47130".parse().unwrap())
            .unwrap();
        assert!(
            store.usb_contact_ms(serial) > 42,
            "a key from before the note has its setup's time"
        );
        for extension in ["key", "old", "setup", "v2", "usb"] {
            let path = store.path(serial, extension).unwrap();
            assert!(path.exists(), "{extension}");
        }
        assert!(store.has_node_files(serial));
        store.forget(serial).unwrap();
        for extension in ["key", "old", "setup", "v2", "usb"] {
            let path = store.path(serial, extension).unwrap();
            assert!(!path.exists(), "{extension}");
        }
        assert!(!store.has_node_files(serial));
        assert_eq!(store.usb_contact_ms(serial), 0);
        assert!(store.node_serials().is_empty());
        // Nothing there: nothing to do, and no harm.
        store.forget(serial).unwrap();
        assert!(store.forget("../etc").is_err());
    }

    #[test]
    fn earlier_keys_are_kept_until_the_node_has_the_current_one() {
        let store = temporary_store("old");
        let first = store.key_or_new("AB12").unwrap();
        store.mark_speaks_v3("AB12").unwrap();
        let key = |key: &NodeKey, slot, current| LinkKey {
            key: key.clone(),
            slot,
            current,
        };
        // New keys in slot 2: the one in slot 0 still lets the node in.
        store.keep_old_keys(0, true).unwrap();
        store.set_own_slot(2).unwrap();
        assert_eq!(store.key("AB12").unwrap(), None, "a new one is made");
        assert_eq!(store.link_keys("AB12").unwrap(), [key(&first, 0, false)]);
        assert_eq!(store.node_serials(), ["AB12"]);
        let second = NodeKey::from_bytes([2; 32]);
        store.set_slot_key("AB12", &second).unwrap();
        assert_eq!(store.link_version_seen("AB12"), 3);
        // And again before the node was heard of: any of them.
        store.keep_old_keys(2, true).unwrap();
        store.set_own_slot(3).unwrap();
        let third = NodeKey::from_bytes([3; 32]);
        store.set_slot_key("AB12", &third).unwrap();
        assert_eq!(
            store.link_keys("AB12").unwrap(),
            [
                key(&third, 3, true),
                key(&second, 2, false),
                key(&first, 0, false)
            ]
        );
        assert!(store.settle("AB12").unwrap());
        assert!(!store.settle("AB12").unwrap());
        assert_eq!(store.link_keys("AB12").unwrap(), [key(&third, 3, true)]);
        // Moving to another slot with the same key.
        store.keep_old_keys(3, false).unwrap();
        store.set_own_slot(4).unwrap();
        assert_eq!(
            store.link_keys("AB12").unwrap(),
            [key(&third, 4, true), key(&third, 3, false)]
        );
        store.forget("AB12").unwrap();
        assert!(store.link_keys("AB12").unwrap().is_empty());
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
