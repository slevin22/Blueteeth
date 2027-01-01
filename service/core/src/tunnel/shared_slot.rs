//! The shared key slot (docs/clustering.md, "The shared slot"; owner,
//! 2026-12-23): the last of a node's 8 slots, whose link key every server
//! of the cluster knows for every node.
//!
//! A server's own key gets onto a node only while the node is held by a
//! server and the key's server is online too. A node that was off when a
//! server joined, or two systems on one PC that never run together, left
//! servers without a key for good. With this slot a node needs to be linked
//! once, to any server; from then on every server reaches it, those that
//! join later too.
//!
//! There is one secret for the cluster, a secret item of the shared table
//! ([`ITEM`]), and each node's key is made from it and the node's serial
//! ([`node_key`]): a key read out of one node still opens no other. The
//! item says which servers have known the secret, and when one of them is no
//! longer a member, a new secret is made and every node gets its new key as
//! it is linked. The secret from before is kept for the nodes that haven't
//! been yet, unless the server was lost or compromised.
//!
//! The slot signs no firmware: nobody keeps the private half of its signing
//! key.

// =============================================================================
// Imports
// =============================================================================

use std::collections::BTreeSet;
use std::io;

use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::hex::{decode as unhex, encode as hex};
use crate::signing::SigningKey;
use crate::tunnel::message::SLOT_COUNT;
use crate::tunnel::net::{derive_key, NodeKey, KEY_LEN};

// =============================================================================
// Constants
// =============================================================================

/// The secret's item in the shared table.
pub const ITEM: &str = "secret/shared_slot";
/// The slot, the last one: no server claims it as its own.
#[allow(clippy::cast_possible_truncation)] // 8 slots
pub const SHARED_SLOT: u8 = SLOT_COUNT as u8 - 1;
/// Secrets from before the current one kept, for nodes not linked since.
const KEPT: usize = 2;
/// A node's key is made from the secret with this and its serial.
const LABEL: &[u8] = b"blueteeth shared slot ";

// =============================================================================
// Types
// =============================================================================

/// A secret; not shown in `Debug`.
pub type Secret = Zeroizing<[u8; KEY_LEN]>;

/// The shared slot, as the table has it. No `Debug`: it holds secrets.
#[derive(Clone, PartialEq, Eq)]
pub struct SharedSlot {
    /// The secret in use, then those from before it.
    pub secrets: Vec<Secret>,
    /// The slot's signing public key: new with each secret, so a node that
    /// has another needs the slot filled.
    pub signing: [u8; 65],
    /// The servers that have known the secret in use, by id.
    pub known_to: BTreeSet<String>,
}

// =============================================================================
// Public API
// =============================================================================

/// The link key node `serial` has in the shared slot with `secret`.
#[must_use]
pub fn node_key(secret: &Secret, serial: &str) -> NodeKey {
    let label = [LABEL, serial.as_bytes()].concat();
    NodeKey::from_bytes(derive_key(secret, &label))
}

impl SharedSlot {
    /// A new secret, for `members`; those of `before` are kept behind it.
    ///
    /// # Errors
    /// If the system has no random numbers.
    pub fn new(before: Option<&Self>, members: BTreeSet<String>) -> io::Result<Self> {
        let mut secret = Zeroizing::new([0; KEY_LEN]);
        getrandom::fill(secret.as_mut_slice()).map_err(io::Error::other)?;
        let before = before.into_iter().flat_map(|b| b.secrets.iter().cloned());
        Ok(Self {
            secrets: std::iter::once(secret).chain(before.take(KEPT)).collect(),
            signing: SigningKey::random()?.public(),
            known_to: members,
        })
    }

    /// The slot from its item, if it's one this version can read.
    #[must_use]
    pub fn from_value(value: &Value) -> Option<Self> {
        let secret = |v: &Value| -> Option<Secret> {
            let bytes = Zeroizing::new(unhex(v.as_str()?)?);
            Some(Zeroizing::new(bytes.as_slice().try_into().ok()?))
        };
        let list = |field: &str| value[field].as_array().into_iter().flatten();
        Some(Self {
            secrets: std::iter::once(secret(&value["secret"])?)
                .chain(list("before").filter_map(secret).take(KEPT))
                .collect(),
            signing: unhex(value["signing"].as_str()?)?.try_into().ok()?,
            known_to: list("known_to")
                .filter_map(|id| id.as_str().map(str::to_owned))
                .collect(),
        })
    }

    /// Its item.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut secrets = self.secrets.iter().map(|s| json!(hex(s.as_slice())));
        json!({
            "secret": secrets.next(),
            "before": secrets.collect::<Vec<_>>(),
            "signing": hex(&self.signing),
            "known_to": self.known_to,
        })
    }

    /// What should become of the slot now that `members` are the cluster and
    /// those in `gone` were removed: a new secret when one of them knew this
    /// one, or the names of the new members; `None` when it's right as it
    /// is. A member that is only missing isn't gone: the table comes in
    /// parts, so a server that just joined may not have them all.
    ///
    /// # Errors
    /// As [`Self::new`].
    pub fn follow(
        &self,
        members: &BTreeSet<String>,
        gone: &BTreeSet<String>,
    ) -> io::Result<Option<Self>> {
        if !self.known_to.is_disjoint(gone) {
            return Self::new(Some(self), members.clone()).map(Some);
        }
        Ok((!members.is_subset(&self.known_to)).then(|| Self {
            known_to: self.known_to.union(members).cloned().collect(),
            ..self.clone()
        }))
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    fn ids(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn each_node_has_a_key_of_its_own_and_every_server_the_same() {
        let slot = SharedSlot::new(None, ids(&["A"])).unwrap();
        let there = SharedSlot::from_value(&slot.to_value()).unwrap();
        assert!(there == slot, "the item holds all of it");
        let key = |slot: &SharedSlot, serial| node_key(&slot.secrets[0], serial);
        assert!(key(&slot, "N1") == key(&there, "N1"));
        assert!(key(&slot, "N1") != key(&slot, "N2"));
        let other = SharedSlot::new(None, ids(&["A"])).unwrap();
        assert!(key(&slot, "N1") != key(&other, "N1"));
        // Fixed: a change here would lock every node out.
        let secret = Zeroizing::new([7; KEY_LEN]);
        assert_eq!(
            hex(node_key(&secret, "2307530000006681").as_bytes()),
            "daa0fd0ecc79eee9c985bbbc7d561de5a6001014ad5096d0aa07b6c46011dba9"
        );
        assert!(SharedSlot::from_value(&json!({"secret": "00"})).is_none());
        assert!(SharedSlot::from_value(&json!({})).is_none());
    }

    #[test]
    fn a_member_that_goes_takes_the_secret_with_it() {
        let first = SharedSlot::new(None, ids(&["A", "B"])).unwrap();
        assert!(first
            .follow(&ids(&["A", "B"]), &ids(&[]))
            .unwrap()
            .is_none());
        // Not all here yet: nobody has gone.
        assert!(first.follow(&ids(&["A"]), &ids(&["X"])).unwrap().is_none());
        // One more: the same secret, which it has by joining.
        let more = first
            .follow(&ids(&["A", "B", "C"]), &ids(&[]))
            .unwrap()
            .unwrap();
        assert!(more.secrets == first.secrets && more.signing == first.signing);
        // One gone, though another came: a new one, the old kept behind it.
        let fewer = more
            .follow(&ids(&["A", "C", "D"]), &ids(&["B"]))
            .unwrap()
            .unwrap();
        assert!(fewer.secrets[0] != first.secrets[0] && fewer.signing != first.signing);
        assert!(fewer.secrets[1] == first.secrets[0]);
        assert_eq!(fewer.known_to, ids(&["A", "C", "D"]));
        // Not for ever.
        let mut slot = fewer;
        for _ in 0..4 {
            slot = SharedSlot::new(Some(&slot), ids(&["A"])).unwrap();
        }
        assert_eq!(slot.secrets.len(), 1 + KEPT);
        assert!(!slot.secrets.contains(&first.secrets[0]));
    }
}
