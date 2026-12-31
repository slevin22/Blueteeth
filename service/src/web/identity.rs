//! The shared Bluetooth identity on the shared state (`protocol/tunnel.md`
//! §15, docs/gui-plan.md §9): the file in the secrets folder, the node
//! messages, the Nodes page's "Use the shared identity", and each node's
//! `identity` in the state. The rules are in [`IdentityBook`].

// =============================================================================
// Imports
// =============================================================================

use std::path::PathBuf;
use std::sync::MutexGuard;
use std::time::Instant;

use log::{info, warn};
use serde_json::{json, Value};

use super::model::address_text;
use super::pairing::Refused;
use super::Shared;
use crate::tunnel::identity::{IdentityBook, IdentityFileError, Outcome};
use crate::tunnel::message::{kind, Message};

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// The shared identity and each node's, locked.
    pub fn identity(&self) -> MutexGuard<'_, IdentityBook> {
        self.identity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Reads the shared identity from `path` and keeps it there. A file that
    /// can't be read is set aside (`identity.bin.bad`) and the identity is
    /// taken from the nodes again. `None` keeps it in memory only.
    pub fn load_identity(&self, path: Option<PathBuf>) {
        let Some(path) = path else {
            warn!("identity: no secrets folder; the shared identity lasts until the service stops");
            return;
        };
        let book = match IdentityBook::load(&path) {
            Ok(book) => book,
            Err(e @ IdentityFileError::Corrupt(_)) => {
                let aside = path.with_extension("bin.bad");
                warn!(
                    "identity: {e}; moved to {} and taking it from the nodes again",
                    aside.display()
                );
                let _ = std::fs::rename(&path, aside);
                IdentityBook::default()
            }
            Err(e) => {
                warn!(
                    "identity: can't read {}: {e}; keeping it in memory only",
                    path.display()
                );
                return;
            }
        };
        match book.shared_address() {
            Some(address) => info!(
                "identity: the shared Bluetooth identity is {} ({})",
                address_text(&address),
                path.display()
            ),
            None => info!("identity: none yet; it's taken from the first node that has one"),
        }
        *self.identity() = book;
        *self
            .identity_file
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(path);
    }

    /// Sends what an identity change asks and writes the file if the
    /// identity was just taken.
    pub(super) fn apply_identity(&self, book: &IdentityBook, outcome: Outcome) {
        if outcome.changed {
            let path = self
                .identity_file
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if let Some(path) = path {
                if let Err(e) = book.save(&path) {
                    warn!("identity: can't write {}: {e}", path.display());
                }
            }
        }
        let outputs = self.outputs();
        for (node, message) in outcome.sends {
            if let Some(out) = outputs.get(&node) {
                let _ = out.send(message);
            }
        }
    }

    /// Handles an identity message from a node; gives back any other
    /// message.
    pub fn identity_message(&self, serial: &str, message: Message) -> Option<Message> {
        let now = Instant::now();
        let mut book = self.identity();
        let outcome = match message {
            Message::Identity(report) => book.report(serial, report, now),
            Message::IdentityRecord(identity) => book.record(serial, identity, now),
            Message::IdentityPushed { status } => {
                book.pushed(serial, status);
                Outcome::default()
            }
            other => return Some(other),
        };
        self.apply_identity(&book, outcome);
        None
    }

    /// A node's pairing ended: an identity push it refused as busy goes again.
    pub fn identity_pair_ended(&self, serial: &str) {
        let mut book = self.identity();
        let outcome = book.pair_ended(serial);
        self.apply_identity(&book, outcome);
    }

    /// Time passed (see [`IdentityBook::tick`]).
    pub fn identity_tick(&self, now: Instant) {
        let mut book = self.identity();
        let outcome = book.tick(now);
        if !outcome.sends.is_empty() {
            self.apply_identity(&book, outcome);
        } else if outcome.noticed {
            drop(book);
            self.state_changed();
        }
    }

    /// A node's session ended, or it refused an identity message as unknown.
    pub fn identity_gone(&self, serial: &str) {
        self.identity().gone(serial);
    }

    /// Whether a refused frame type is one of §15's.
    #[must_use]
    pub fn is_identity_frame(frame_type: u8) -> bool {
        (kind::IDENTITY..=kind::IDENTITY_PUSHED).contains(&frame_type)
    }

    /// `POST /api/v1/nodes/<serial>/identity`: gives a node with pairings of
    /// its own the shared identity, as the owner chose on the Nodes page.
    ///
    /// # Errors
    /// [`Refused`] if the node isn't connected, never reported its identity,
    /// already uses the shared one, or the service has none.
    pub fn use_shared_identity(&self, serial: &str) -> Result<Value, Refused> {
        if !self.outputs().contains_key(serial) {
            return Err(Refused {
                status: 409,
                text: "The node isn't connected".into(),
            });
        }
        let mut book = self.identity();
        let outcome = book.use_shared(serial).map_err(|e| Refused {
            status: 409,
            text: e.to_string(),
        })?;
        info!(
            "window: giving node {serial} the shared Bluetooth address; its own pairings need pairing again"
        );
        self.apply_identity(&book, outcome);
        Ok(json!({ "sent": true }))
    }

    /// Each node's `identity` and the top-level `shared_identity` (the
    /// address only) for the state.
    pub fn decorate_identity(&self, state: &mut Value) {
        let book = self.identity();
        state["shared_identity"] = json!(book.shared_address().map(|a| address_text(&a)));
        if let Some(nodes) = state["nodes"].as_array_mut() {
            for node in nodes {
                let serial = node["serial"].as_str().unwrap_or_default().to_owned();
                node["identity"] = book.json(&serial);
            }
        }
    }
}
