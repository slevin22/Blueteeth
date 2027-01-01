//! The master copy of the Bluetooth bonds, and keeping every node's the same
//! (`protocol/tunnel.md` §12, plan §3.1 and §6).
//!
//! Every node shares one Bluetooth identity, so a device paired on one node
//! works on all of them once each has its bond. The service keeps the master
//! copy here and:
//!
//! - after each `SYNC`, sends the node the forgets it missed (`BOND_DELETE`),
//!   then asks for its bonds (`BONDS_GET`): records the service lacks are
//!   kept and copied to the other nodes; at `BONDS_END`, records the node
//!   lacks are pushed to it (`BOND_PUSH`);
//! - after a pairing (the node's `BOND_RECORD` sent unasked), keeps the new
//!   record and pushes it to every other connected node; after one that
//!   didn't work, gives the node back the record it dropped to try;
//! - on Forget, drops the record and sends `BOND_DELETE` to every node, now
//!   or when it next connects. Until each node has answered, the address is
//!   on a pending list so a node's `BONDS_GET` can't bring it back.
//!
//! When a node lists a record that differs from the master copy: if the node
//! had the master copy's version (it's in the record's `on` set), the device
//! was paired again there, so the node's wins and goes to the others; if it
//! never had it, the master copy wins and is pushed to it.
//!
//! The file, `bonds.bin`, sits in the secrets folder beside the node keys
//! ([`super::keys`]) and is written the same way (owner-only where the system
//! allows, through a temporary file). It holds link keys: nothing here logs a
//! record's bytes, and the window only ever sees addresses, names and counts.
//!
//! File layout (all little-endian): `RMB1`; u8 node count, each a u8-length
//! serial; u16 record count, each a u16-length record, u8-length name, u8
//! count of nodes holding it and their u8-length serials; u16 pending forget
//! count, each an address\[6\], u8 count of nodes still to tell and their
//! serials.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use thiserror::Error;

use super::keys::{create_dir, write_private};
use super::message::{BondRecord, Message, Transport, MAX_BOND_RECORD};

// =============================================================================
// Constants
// =============================================================================

/// The file's name in the secrets folder.
pub const BOND_FILE: &str = "bonds.bin";

const MAGIC: &[u8; 4] = b"RMB1";

/// Longest name kept for a bond, bytes.
const MAX_NAME: usize = 64;

/// `BOND_PUSHED` status: stored.
pub const PUSHED_OK: u8 = 0;
/// `BOND_PUSHED` status: the node's table is full.
pub const PUSHED_FULL: u8 = 1;
/// `BOND_PUSHED` status: the node is pairing the device, or has just done so,
/// and keeps what it has (firmware 0.13.3).
pub const PUSHED_PAIRING: u8 = 3;

/// How long after [`PUSHED_PAIRING`] a bond the node still lacks is pushed
/// again.
const PUSH_AGAIN: Duration = Duration::from_secs(3);

// =============================================================================
// Types
// =============================================================================

/// A Bluetooth address, most significant byte first.
pub type Address = [u8; 6];

/// One bond in the master copy.
#[derive(Debug, Clone)]
pub struct BondEntry {
    /// The record, keys and all.
    pub record: BondRecord,
    /// The device's name, as last heard (may be empty).
    pub name: String,
    /// Nodes known to hold this exact record.
    pub on: BTreeSet<String>,
}

/// What a change means: frames to send (node serial, message), and whether
/// the master copy changed (so the file needs writing).
#[derive(Debug, Default)]
pub struct Outcome {
    /// Frames to send, to the node named first.
    pub sends: Vec<(String, Message)>,
    /// The master copy changed.
    pub changed: bool,
}

/// What [`BondBook::import`] did with a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Imported {
    /// The master copy had no bond for its address.
    Added,
    /// It replaced a different record for its address.
    Replaced,
    /// The master copy had this exact record.
    Same,
}

/// The master copy and the sync state of each connected node.
#[derive(Debug, Default)]
pub struct BondBook {
    entries: BTreeMap<Address, BondEntry>,
    /// Counts the changes to a record or name in `entries`
    /// ([`BondBook::revision`]).
    revision: u64,
    /// Forgotten addresses, and the nodes still to tell.
    deleting: BTreeMap<Address, BTreeSet<String>>,
    /// Every node that has taken part in bond sync.
    nodes: BTreeSet<String>,
    /// Nodes connected now with firmware that syncs bonds.
    online: BTreeSet<String>,
    /// Nodes whose `BONDS_GET` is still answering, and what they've listed.
    listing: BTreeMap<String, BTreeSet<Address>>,
    /// Pushes a node refused because its table is full, by node.
    full: BTreeMap<String, BTreeSet<Address>>,
    /// Pushes a node put off while it pairs the device, and when to try again.
    put_off: BTreeMap<(String, Address), Instant>,
}

/// Why the file couldn't be read or written.
#[derive(Debug, Error)]
pub enum BondFileError {
    /// It isn't a bond file this version can read.
    #[error("{0} isn't a valid bond file")]
    Corrupt(PathBuf),
    /// Reading or writing failed.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Reads the file field by field.
struct Reader<'a> {
    bytes: &'a [u8],
}

// =============================================================================
// Helpers
// =============================================================================

impl Reader<'_> {
    fn take(&mut self, count: usize) -> Option<&[u8]> {
        let (head, rest) = self.bytes.split_at_checked(count)?;
        self.bytes = rest;
        Some(head)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u16(&mut self) -> Option<u16> {
        let b = self.take(2)?;
        Some(u16::from_le_bytes([b[0], b[1]]))
    }

    fn text(&mut self) -> Option<String> {
        let length = usize::from(self.u8()?);
        Some(String::from_utf8_lossy(self.take(length)?).into_owned())
    }

    fn serials(&mut self) -> Option<BTreeSet<String>> {
        let count = self.u8()?;
        (0..count).map(|_| self.text()).collect()
    }
}

/// `text`, cut to at most `limit` bytes on a character boundary.
fn cut(text: &str, limit: usize) -> &str {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// `name` trimmed, or nothing if it's only an address standing in for one.
fn real_name(name: &str) -> &str {
    let name = name.trim();
    let address = name.len() == 17
        && name.split(':').count() == 6
        && name
            .split(':')
            .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()));
    if address {
        ""
    } else {
        name
    }
}

fn put_text(out: &mut Vec<u8>, text: &str) {
    let text = cut(text, usize::from(u8::MAX));
    out.push(u8::try_from(text.len()).unwrap_or(0));
    out.extend_from_slice(text.as_bytes());
}

fn put_serials<'a>(out: &mut Vec<u8>, serials: impl ExactSizeIterator<Item = &'a String>) {
    let count = serials.len().min(usize::from(u8::MAX));
    out.push(u8::try_from(count).unwrap_or(u8::MAX));
    for serial in serials.take(count) {
        put_text(out, serial);
    }
}

fn delete(node: &str, address: Address) -> (String, Message) {
    (node.to_owned(), Message::BondDelete { address })
}

fn push(node: &str, record: &BondRecord) -> (String, Message) {
    (node.to_owned(), Message::BondPush(record.clone()))
}

// =============================================================================
// Public API
// =============================================================================

impl BondBook {
    /// Reads the master copy from `path`; a missing file is an empty book.
    ///
    /// # Errors
    /// [`BondFileError::Corrupt`] or an I/O error.
    pub fn load(path: &Path) -> Result<Self, BondFileError> {
        match crate::private_files::read(path) {
            Ok(mut bytes) => {
                let book = Self::decode(&bytes);
                bytes.fill(0);
                std::hint::black_box(&mut bytes);
                book.ok_or_else(|| BondFileError::Corrupt(path.to_owned()))
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Writes the master copy to `path` (owner-only where the system allows).
    ///
    /// # Errors
    /// An I/O error.
    pub fn save(&self, path: &Path) -> Result<(), BondFileError> {
        if let Some(dir) = path.parent() {
            create_dir(dir)?;
        }
        let mut bytes = self.encode();
        let result = write_private(path, &bytes);
        bytes.fill(0);
        std::hint::black_box(&mut bytes);
        Ok(result?)
    }

    /// The file's bytes (records and all: zero them when done).
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        put_serials(&mut out, self.nodes.iter());
        let entries = self.entries.len().min(usize::from(u16::MAX));
        out.extend_from_slice(&u16::try_from(entries).unwrap_or(u16::MAX).to_le_bytes());
        for entry in self.entries.values().take(entries) {
            let record = entry.record.as_bytes();
            out.extend_from_slice(&u16::try_from(record.len()).unwrap_or(0).to_le_bytes());
            out.extend_from_slice(record);
            put_text(&mut out, cut(&entry.name, MAX_NAME));
            put_serials(&mut out, entry.on.iter());
        }
        let deleting = self.deleting.len().min(usize::from(u16::MAX));
        out.extend_from_slice(&u16::try_from(deleting).unwrap_or(u16::MAX).to_le_bytes());
        for (address, nodes) in self.deleting.iter().take(deleting) {
            out.extend_from_slice(address);
            put_serials(&mut out, nodes.iter());
        }
        out
    }

    /// Reads the file's bytes; `None` if they aren't a bond file.
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader { bytes };
        if r.take(4)? != MAGIC {
            return None;
        }
        let mut book = Self {
            nodes: r.serials()?,
            ..Self::default()
        };
        for _ in 0..r.u16()? {
            let length = usize::from(r.u16()?);
            if length > MAX_BOND_RECORD {
                return None;
            }
            let record = BondRecord::new(r.take(length)?.to_vec())?;
            let name = r.text()?;
            let on = r.serials()?;
            book.entries.insert(
                record.address(),
                BondEntry {
                    record,
                    name: cut(&name, MAX_NAME).to_owned(),
                    on,
                },
            );
        }
        for _ in 0..r.u16()? {
            let address: Address = r.take(6)?.try_into().ok()?;
            book.deleting.insert(address, r.serials()?);
        }
        r.bytes.is_empty().then_some(book)
    }

    /// A node with bond sync connected (it said `HELLO` with firmware
    /// 0.10+): returns the forgets it missed, then `BONDS_GET`.
    pub fn node_connected(&mut self, node: &str) -> Outcome {
        let mut outcome = Outcome {
            changed: self.nodes.insert(node.to_owned()),
            ..Outcome::default()
        };
        self.online.insert(node.to_owned());
        self.listing.insert(node.to_owned(), BTreeSet::new());
        self.full.remove(node);
        // Every pending forget goes to every node that connects: one that
        // wasn't known when it was forgotten may have it too, and a node
        // that never had it just answers "wasn't paired".
        for (address, nodes) in &mut self.deleting {
            outcome.changed |= nodes.insert(node.to_owned());
            outcome.sends.push(delete(node, *address));
        }
        outcome.sends.push((node.to_owned(), Message::BondsGet));
        outcome
    }

    /// Node `node` was removed for good: it's counted no more, and no forget
    /// waits for it. Whether anything changed.
    pub fn remove_node(&mut self, node: &str) -> bool {
        self.node_gone(node);
        let mut changed = self.nodes.remove(node);
        for entry in self.entries.values_mut() {
            changed |= entry.on.remove(node);
        }
        for nodes in self.deleting.values_mut() {
            changed |= nodes.remove(node);
        }
        self.deleting.retain(|_, nodes| !nodes.is_empty());
        changed
    }

    /// A node's session ended.
    pub fn node_gone(&mut self, node: &str) {
        self.online.remove(node);
        self.listing.remove(node);
        self.put_off.retain(|(n, _), _| n != node); // its next sync does it
    }

    /// A node answered `BOND_PUSH` with [`PUSHED_PAIRING`]: the bond is offered
    /// again in a while ([`Self::push_put_off`]).
    pub fn put_off(&mut self, node: &str, address: Address, now: Instant) {
        self.put_off
            .insert((node.to_owned(), address), now + PUSH_AGAIN);
    }

    /// The pushes nodes put off that are due again. A node whose pairing
    /// worked has sent its new bond since and needs none.
    pub fn push_put_off(&mut self, now: Instant) -> Outcome {
        let mut outcome = Outcome::default();
        let entries = &self.entries;
        self.put_off.retain(|(node, address), at| {
            if *at > now {
                return true;
            }
            let lacking = entries.get(address).filter(|e| !e.on.contains(node));
            if let Some(entry) = lacking {
                outcome.sends.push(push(node, &entry.record));
            }
            false
        });
        outcome
    }

    /// A node sent a `BOND_RECORD`: one of its bonds while answering
    /// `BONDS_GET`, else a pairing that just happened.
    pub fn record(&mut self, node: &str, record: BondRecord) -> Outcome {
        let address = record.address();
        let listing = match self.listing.get_mut(node) {
            Some(listed) => {
                listed.insert(address);
                true
            }
            None => false,
        };
        let mut outcome = Outcome::default();
        if listing {
            if self.deleting.contains_key(&address) {
                // Forgotten: don't take it back; tell the node again.
                if let Some(nodes) = self.deleting.get_mut(&address) {
                    outcome.changed |= nodes.insert(node.to_owned());
                }
                outcome.sends.push(delete(node, address));
                return outcome;
            }
        } else if self.deleting.remove(&address).is_some() {
            outcome.changed = true; // paired again after a forget
        }
        let others = |book: &Self| -> Vec<String> {
            book.online
                .iter()
                .filter(|n| n.as_str() != node)
                .cloned()
                .collect()
        };
        match self.entries.get_mut(&address) {
            Some(entry) if entry.record == record => {
                outcome.changed |= entry.on.insert(node.to_owned());
            }
            // The node had the master copy's version and now has another:
            // the device was paired again there. Or it's a new pairing.
            Some(entry) if !listing || entry.on.contains(node) => {
                self.revision += 1;
                entry.record = record;
                entry.on = BTreeSet::from([node.to_owned()]);
                outcome.changed = true;
                for other in others(self) {
                    if let Some(entry) = self.entries.get(&address) {
                        outcome.sends.push(push(&other, &entry.record));
                    }
                }
            }
            // The node never had the master copy's version: it's behind.
            Some(entry) => {
                outcome.changed |= entry.on.remove(node);
                outcome.sends.push(push(node, &entry.record));
            }
            None => {
                for other in others(self) {
                    outcome.sends.push(push(&other, &record));
                }
                self.revision += 1;
                self.entries.insert(
                    address,
                    BondEntry {
                        record,
                        name: String::new(),
                        on: BTreeSet::from([node.to_owned()]),
                    },
                );
                outcome.changed = true;
            }
        }
        outcome
    }

    /// Whether `node` is still answering `BONDS_GET`.
    #[must_use]
    pub fn listing(&self, node: &str) -> bool {
        self.listing.contains_key(node)
    }

    /// A pairing on `node` made `record`: it replaces any bond the device had
    /// and any forget still to be sent, even while the node is listing.
    pub fn paired(&mut self, node: &str, record: BondRecord) -> Outcome {
        let address = record.address();
        let listed = self.listing.remove(node);
        let outcome = self.record(node, record);
        if let Some(mut listed) = listed {
            listed.insert(address);
            self.listing.insert(node.to_owned(), listed);
        }
        outcome
    }

    /// `node` lost its bond for `address` to a pairing that didn't work: it's
    /// pushed the master copy's, if there is one.
    pub fn give_back(&mut self, node: &str, address: &Address) -> Outcome {
        let mut outcome = Outcome::default();
        if !self.online.contains(node) {
            return outcome; // its next sync does it
        }
        if let Some(entry) = self.entries.get_mut(address) {
            outcome.changed = entry.on.remove(node);
            outcome.sends.push(push(node, &entry.record));
        }
        outcome
    }

    /// A node finished answering `BONDS_GET`: pushes it every record it
    /// didn't list.
    pub fn end(&mut self, node: &str) -> Outcome {
        let mut outcome = Outcome::default();
        let Some(listed) = self.listing.remove(node) else {
            return outcome;
        };
        for (address, entry) in &mut self.entries {
            if listed.contains(address) {
                continue;
            }
            outcome.changed |= entry.on.remove(node);
            outcome.sends.push(push(node, &entry.record));
        }
        outcome
    }

    /// A node answered `BOND_PUSH`. Returns whether the master copy changed.
    pub fn pushed(&mut self, node: &str, address: Address, status: u8) -> bool {
        if status == PUSHED_FULL {
            self.full
                .entry(node.to_owned())
                .or_default()
                .insert(address);
        }
        if status != PUSHED_OK {
            return false;
        }
        if let Some(full) = self.full.get_mut(node) {
            full.remove(&address);
        }
        self.entries
            .get_mut(&address)
            .is_some_and(|entry| entry.on.insert(node.to_owned()))
    }

    /// A node answered `BOND_DELETE` (forgotten, or it wasn't paired).
    /// Returns whether the master copy changed.
    pub fn deleted(&mut self, node: &str, address: Address) -> bool {
        let mut changed = false;
        if let Some(nodes) = self.deleting.get_mut(&address) {
            changed = nodes.remove(node);
            if nodes.is_empty() {
                self.deleting.remove(&address);
            }
        }
        if let Some(entry) = self.entries.get_mut(&address) {
            changed |= entry.on.remove(node);
        }
        changed
    }

    /// A device that makes no bond (a Switch 2 controller) was paired again
    /// after a forget: nodes not told of the forget yet aren't told any more,
    /// or it would undo the new pairing. Returns whether that changed anything.
    pub fn keep(&mut self, address: &Address) -> bool {
        self.deleting.remove(address).is_some()
    }

    /// The owner forgot a device: drops its record and sends `BOND_DELETE`
    /// to every connected node; the others are told when they connect.
    /// Returns that, and how many nodes are told later.
    pub fn forget(&mut self, address: Address) -> (Outcome, usize) {
        let mut remaining: BTreeSet<String> = self.nodes.clone();
        if let Some(entry) = self.entries.remove(&address) {
            self.revision += 1;
            remaining.extend(entry.on.iter().cloned());
        }
        remaining.extend(self.online.iter().cloned());
        for listed in self.listing.values_mut() {
            listed.remove(&address);
        }
        let sends: Vec<_> = self.online.iter().map(|n| delete(n, address)).collect();
        let later = remaining.len().saturating_sub(sends.len());
        if !remaining.is_empty() {
            self.deleting.insert(address, remaining);
        }
        (
            Outcome {
                sends,
                changed: true,
            },
            later,
        )
    }

    /// A bond from a pairings file (docs/gui-plan.md §9, "Export and
    /// import pairings"): kept in the master copy, replacing the record
    /// for its address if it differs (a file has no dates, so the file
    /// wins), and pushed to every connected node; the others get it at
    /// their next sync. A forget still being sent is dropped. Returns
    /// that and what it did.
    pub fn import(&mut self, record: BondRecord, name: &str) -> (Outcome, Imported) {
        let address = record.address();
        let mut outcome = Outcome {
            changed: self.deleting.remove(&address).is_some(),
            ..Outcome::default()
        };
        let name = cut(real_name(name), MAX_NAME).to_owned();
        let what = match self.entries.get_mut(&address) {
            Some(entry) if entry.record == record => {
                if entry.name.is_empty() && !name.is_empty() {
                    self.revision += 1;
                    entry.name = name;
                    outcome.changed = true;
                }
                return (outcome, Imported::Same);
            }
            Some(entry) => {
                self.revision += 1;
                entry.record = record;
                entry.on.clear();
                if !name.is_empty() {
                    entry.name = name;
                }
                Imported::Replaced
            }
            None => {
                self.revision += 1;
                self.entries.insert(
                    address,
                    BondEntry {
                        record,
                        name,
                        on: BTreeSet::new(),
                    },
                );
                Imported::Added
            }
        };
        outcome.changed = true;
        if let Some(entry) = self.entries.get(&address) {
            for node in &self.online {
                outcome.sends.push(push(node, &entry.record));
            }
        }
        (outcome, what)
    }

    /// Notes a device's name (from a scan or when it connects); no name, or an
    /// address standing in for one, leaves it as it was. Returns whether it
    /// changed.
    pub fn set_name(&mut self, address: Address, name: &str) -> bool {
        let name = cut(real_name(name), MAX_NAME);
        match self.entries.get_mut(&address) {
            Some(entry) if !name.is_empty() && entry.name != name => {
                self.revision += 1;
                entry.name = name.to_owned();
                true
            }
            _ => false,
        }
    }

    /// A bond in the master copy.
    #[must_use]
    pub fn entry(&self, address: &Address) -> Option<&BondEntry> {
        self.entries.get(address)
    }

    /// A number that changes whenever a bond is added, removed, or gets
    /// another record or name.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Every bond, by address.
    pub fn entries(&self) -> impl Iterator<Item = (&Address, &BondEntry)> {
        self.entries.iter()
    }

    /// Whether a device was forgotten and some node hasn't been told yet.
    #[must_use]
    pub fn forgetting(&self, address: &Address) -> bool {
        self.deleting.contains_key(address)
    }

    /// Every node that has taken part in bond sync.
    #[must_use]
    pub fn nodes(&self) -> &BTreeSet<String> {
        &self.nodes
    }

    /// Whether a node is connected with bond sync.
    #[must_use]
    pub fn online(&self, node: &str) -> bool {
        self.online.contains(node)
    }

    /// Whether a node refused a device's bond because its table is full.
    #[must_use]
    pub fn full_on(&self, address: &Address) -> Vec<String> {
        self.full
            .iter()
            .filter(|(_, addresses)| addresses.contains(address))
            .map(|(node, _)| node.clone())
            .collect()
    }

    /// Records pushed to a node and not yet confirmed: whether any of the
    /// online nodes lacks this device's bond.
    #[must_use]
    pub fn copying(&self, address: &Address) -> bool {
        self.entries.get(address).is_some_and(|entry| {
            self.online
                .iter()
                .any(|n| !entry.on.contains(n) && !self.full_on(address).contains(n))
        })
    }

    /// The transport of a device's bond, if there is one.
    #[must_use]
    pub fn transport(&self, address: &Address) -> Option<Transport> {
        self.entries.get(address).map(|e| e.record.transport())
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use std::fs;

    const PAD: Address = [0x98, 0xB6, 0xE9, 0x01, 0x02, 0x7C];
    const KEYBOARD: Address = [0xE4, 0x17, 0xD8, 0x30, 0x5B, 0x02];

    fn record(address: Address, key: u8) -> BondRecord {
        let mut bytes = vec![1, 0];
        bytes.extend_from_slice(&address);
        bytes.push(4);
        bytes.extend_from_slice(&[key; 16]);
        BondRecord::new(bytes).unwrap()
    }

    fn pushes(outcome: &Outcome) -> Vec<(String, Address)> {
        outcome
            .sends
            .iter()
            .filter_map(|(n, m)| match m {
                Message::BondPush(r) => Some((n.clone(), r.address())),
                _ => None,
            })
            .collect()
    }

    fn deletes(outcome: &Outcome) -> Vec<(String, Address)> {
        outcome
            .sends
            .iter()
            .filter_map(|(n, m)| match m {
                Message::BondDelete { address } => Some((n.clone(), *address)),
                _ => None,
            })
            .collect()
    }

    /// Node `node` connects and lists `records`.
    fn sync(book: &mut BondBook, node: &str, records: &[BondRecord]) -> Vec<Outcome> {
        let mut outcomes = vec![book.node_connected(node)];
        for r in records {
            outcomes.push(book.record(node, r.clone()));
        }
        outcomes.push(book.end(node));
        outcomes
    }

    #[test]
    fn a_new_node_gets_every_bond_and_gives_its_own() {
        let mut book = BondBook::default();
        let first = sync(&mut book, "A", &[record(PAD, 1)]);
        assert_eq!(first[0].sends.last().unwrap().1, Message::BondsGet);
        assert!(first[1].changed, "the service lacked it");
        assert!(pushes(&first[1]).is_empty(), "no other node yet");
        assert_eq!(book.entry(&PAD).unwrap().on.len(), 1);

        // B has a standalone pairing of its own: kept, and copied to A.
        let second = sync(&mut book, "B", &[record(KEYBOARD, 2)]);
        assert_eq!(pushes(&second[1]), vec![("A".into(), KEYBOARD)]);
        // B lacks the pad: pushed at BONDS_END.
        assert_eq!(pushes(&second[2]), vec![("B".into(), PAD)]);
        assert!(book.copying(&PAD));
        assert!(book.pushed("B", PAD, PUSHED_OK));
        assert!(book.pushed("A", KEYBOARD, PUSHED_OK));
        assert!(!book.copying(&PAD));
        assert_eq!(book.entry(&PAD).unwrap().on.len(), 2);
        assert_eq!(book.entry(&KEYBOARD).unwrap().on.len(), 2);

        // Reconnecting with the same bonds changes nothing.
        let again = sync(&mut book, "A", &[record(PAD, 1), record(KEYBOARD, 2)]);
        assert!(again.iter().all(|o| !o.changed));
        assert!(again.iter().all(|o| pushes(o).is_empty()));
    }

    #[test]
    fn a_pairing_is_copied_to_every_other_connected_node() {
        let mut book = BondBook::default();
        for node in ["A", "B", "C"] {
            sync(&mut book, node, &[]);
        }
        book.node_gone("C");
        let paired = book.record("A", record(PAD, 1));
        assert!(paired.changed);
        assert_eq!(pushes(&paired), vec![("B".into(), PAD)]);
        assert!(book.pushed("B", PAD, PUSHED_OK));
        // C gets it when it's back.
        let back = sync(&mut book, "C", &[]);
        assert_eq!(pushes(&back[1]), vec![("C".into(), PAD)]);
        // A full table is noted, not counted.
        assert!(!book.pushed("C", PAD, PUSHED_FULL));
        assert_eq!(book.full_on(&PAD), vec!["C".to_owned()]);
        assert_eq!(book.entry(&PAD).unwrap().on.len(), 2);
    }

    #[test]
    fn differing_records_go_by_who_had_the_master_copy() {
        let mut book = BondBook::default();
        sync(&mut book, "A", &[record(PAD, 1)]);
        sync(&mut book, "B", &[]);
        book.pushed("B", PAD, PUSHED_OK);
        book.node_gone("A");
        book.node_gone("B");

        // A paired it again while the service was off: A's wins.
        let a = sync(&mut book, "A", &[record(PAD, 9)]);
        assert!(a[1].changed);
        assert_eq!(book.entry(&PAD).unwrap().record, record(PAD, 9));
        // B still has the old one, which it had from the master copy;
        // since A's became the master copy B isn't in `on`: B is behind.
        let b = sync(&mut book, "B", &[record(PAD, 1)]);
        assert_eq!(pushes(&b[1]), vec![("B".into(), PAD)]);
        assert_eq!(book.entry(&PAD).unwrap().record, record(PAD, 9));
    }

    #[test]
    fn a_removed_node_is_counted_no_more_and_waited_for_by_no_forget() {
        let mut book = BondBook::default();
        sync(&mut book, "A", &[record(PAD, 1), record(KEYBOARD, 1)]);
        sync(&mut book, "B", &[]);
        book.node_gone("A");
        assert_eq!(book.forget(PAD).1, 1);
        assert!(book.pushed("B", KEYBOARD, PUSHED_OK));
        assert!(book.remove_node("A"));
        assert!(!book.remove_node("A"));
        assert_eq!(book.nodes().len(), 1);
        assert!(!book.entry(&KEYBOARD).unwrap().on.contains("A"));
        assert!(!book.deleting.values().any(|nodes| nodes.contains("A")));
    }

    #[test]
    fn a_forget_reaches_every_node_and_isnt_undone_by_a_listing() {
        let mut book = BondBook::default();
        sync(&mut book, "A", &[record(PAD, 1)]);
        sync(&mut book, "B", &[]);
        book.pushed("B", PAD, PUSHED_OK);
        book.node_gone("B");

        let (forget, later) = book.forget(PAD);
        assert_eq!(deletes(&forget), vec![("A".into(), PAD)]);
        assert_eq!(later, 1, "B is told later");
        assert!(book.entry(&PAD).is_none());
        assert!(book.forgetting(&PAD));
        assert!(book.deleted("A", PAD));
        assert!(book.forgetting(&PAD), "B hasn't answered");

        // B comes back: the delete goes first, and its listing (sent before
        // the delete took effect) doesn't bring the bond back.
        let b = book.node_connected("B");
        assert_eq!(deletes(&b), vec![("B".into(), PAD)]);
        let listed = book.record("B", record(PAD, 1));
        assert_eq!(deletes(&listed), vec![("B".into(), PAD)]);
        assert!(book.entry(&PAD).is_none());
        book.end("B");
        assert!(book.deleted("B", PAD));
        assert!(!book.forgetting(&PAD), "everyone told");

        // Pairing it again afterwards (or before every node was told) is a
        // new bond.
        let (_, _) = book.forget(KEYBOARD);
        assert!(book.forgetting(&KEYBOARD));
        let again = book.record("A", record(KEYBOARD, 3));
        assert!(!book.forgetting(&KEYBOARD));
        assert_eq!(pushes(&again), vec![("B".into(), KEYBOARD)]);
    }

    #[test]
    fn an_imported_bond_is_kept_and_pushed_to_connected_nodes() {
        let mut book = BondBook::default();
        sync(&mut book, "A", &[record(PAD, 1)]);
        sync(&mut book, "B", &[]);
        book.pushed("B", PAD, PUSHED_OK);
        book.node_gone("B");
        book.forget(KEYBOARD);

        let (same, what) = book.import(record(PAD, 1), "Pad");
        assert_eq!(what, Imported::Same);
        assert!(pushes(&same).is_empty());
        assert_eq!(
            book.entry(&PAD).unwrap().name,
            "Pad",
            "a missing name is filled"
        );

        let (replaced, what) = book.import(record(PAD, 7), "");
        assert_eq!(what, Imported::Replaced);
        assert!(replaced.changed);
        assert_eq!(pushes(&replaced), vec![("A".into(), PAD)], "B is offline");
        assert!(book.entry(&PAD).unwrap().on.is_empty());
        assert_eq!(book.entry(&PAD).unwrap().name, "Pad");

        let (added, what) = book.import(record(KEYBOARD, 2), "Keys");
        assert_eq!(what, Imported::Added);
        assert!(!book.forgetting(&KEYBOARD), "the pending forget is dropped");
        assert_eq!(pushes(&added), vec![("A".into(), KEYBOARD)]);

        // B gets both when it's back: its old pad record is behind.
        let back = sync(&mut book, "B", &[record(PAD, 1)]);
        assert_eq!(pushes(&back[1]), vec![("B".into(), PAD)]);
        assert_eq!(pushes(&back[2]), vec![("B".into(), KEYBOARD)]);
    }

    #[test]
    fn an_address_never_stands_in_for_a_name() {
        let mut book = BondBook::default();
        sync(&mut book, "A", &[record(PAD, 1)]);
        assert!(!book.set_name(PAD, "98:B6:E9:01:02:7C"));
        assert!(book.set_name(PAD, "Pro Controller"));
        assert!(!book.set_name(PAD, "98:b6:e9:01:02:7c"));
        book.import(record(PAD, 2), "98:B6:E9:01:02:7C");
        assert_eq!(book.entry(&PAD).unwrap().name, "Pro Controller");
    }

    #[test]
    fn a_pairing_made_while_the_node_lists_its_bonds_beats_a_waiting_forget() {
        let mut book = BondBook::default();
        sync(&mut book, "A", &[record(PAD, 1)]);
        book.forget(PAD);
        book.node_gone("A");
        book.node_connected("A");
        let paired = book.paired("A", record(PAD, 2));
        assert!(deletes(&paired).is_empty());
        assert!(!book.forgetting(&PAD));
        assert_eq!(book.entry(&PAD).unwrap().record, record(PAD, 2));
        assert!(pushes(&book.end("A")).is_empty(), "A has it");
    }

    #[test]
    fn the_revision_moves_when_a_record_or_name_does_and_only_then() {
        let mut book = BondBook::default();
        let look = |book: &BondBook| -> Vec<(BondRecord, String)> {
            let all = book.entries();
            all.map(|(_, e)| (e.record.clone(), e.name.clone()))
                .collect()
        };
        let mut before = (look(&book), book.revision());
        let mut step = |what: &str, change: &mut dyn FnMut(&mut BondBook)| {
            change(&mut book);
            let after = (look(&book), book.revision());
            assert_eq!(before.0 != after.0, before.1 != after.1, "{what}");
            before = after;
        };
        step("connects", &mut |b| drop(b.node_connected("A")));
        step("listed", &mut |b| drop(b.record("A", record(PAD, 1))));
        step("listed again", &mut |b| {
            drop(b.record("A", record(PAD, 1)));
        });
        step("listing ends", &mut |b| drop(b.end("A")));
        step("paired again", &mut |b| {
            drop(b.record("A", record(PAD, 2)));
        });
        step("copied", &mut |b| {
            b.pushed("B", PAD, PUSHED_OK);
        });
        step("named", &mut |b| {
            b.set_name(PAD, "Pad");
        });
        step("named the same", &mut |b| {
            b.set_name(PAD, "Pad");
        });
        step("imported the same", &mut |b| {
            drop(b.import(record(PAD, 2), "Other"));
        });
        step("imported another", &mut |b| {
            drop(b.import(record(PAD, 3), ""));
        });
        step("imported a new one", &mut |b| {
            drop(b.import(record(KEYBOARD, 1), ""));
        });
        step("its name filled in", &mut |b| {
            drop(b.import(record(KEYBOARD, 1), "Keys"));
        });
        step("forgotten", &mut |b| drop(b.forget(PAD)));
        step("forgotten again", &mut |b| drop(b.forget(PAD)));
        step("told", &mut |b| {
            b.deleted("A", PAD);
        });
        assert!(before.1 >= 6);
    }

    #[test]
    fn the_file_round_trips_and_bad_files_are_refused() {
        let mut book = BondBook::default();
        sync(
            &mut book,
            "2307530000006681",
            &[record(PAD, 1), record(KEYBOARD, 2)],
        );
        assert!(book.set_name(PAD, "Pro Controller"));
        assert!(!book.set_name(PAD, "Pro Controller"));
        assert!(!book.set_name([0; 6], "Nobody"));
        book.node_gone("2307530000006681");
        book.forget(KEYBOARD);
        let bytes = book.encode();
        let back = BondBook::decode(&bytes).unwrap();
        assert_eq!(back.entry(&PAD).unwrap().record, record(PAD, 1));
        assert_eq!(back.entry(&PAD).unwrap().name, "Pro Controller");
        assert_eq!(back.entry(&PAD).unwrap().on.len(), 1);
        assert!(back.forgetting(&KEYBOARD));
        assert_eq!(back.nodes().len(), 1);
        assert!(!back.online("2307530000006681"), "not saved");
        assert!(BondBook::decode(&bytes[..bytes.len() - 1]).is_none());
        let mut extra = bytes.clone();
        extra.push(0);
        assert!(BondBook::decode(&extra).is_none());
        assert!(BondBook::decode(b"RMB2").is_none());

        let dir = std::env::temp_dir().join(format!("blueteeth-bonds-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join(BOND_FILE);
        assert!(
            BondBook::load(&path).unwrap().entry(&PAD).is_none(),
            "missing is empty"
        );
        book.save(&path).unwrap();
        let loaded = BondBook::load(&path).unwrap();
        assert_eq!(loaded.entry(&PAD).unwrap().record, record(PAD, 1));
        fs::write(&path, b"nonsense").unwrap();
        assert!(matches!(
            BondBook::load(&path),
            Err(BondFileError::Corrupt(_))
        ));
        let _ = fs::remove_dir_all(&dir);
    }
}
