//! Removing a node from the window (docs/clustering.md, "Removing a node").
//!
//! `POST /api/v1/nodes/<serial>/forget`: any server's window can ask, whoever
//! holds the node (a request about a node another server holds is passed on to
//! it, like the other node actions, `http::passed_on_about`), or nobody:
//!
//! - A node on Wi-Fi has its session ended first, the normal way (the stop flag
//!   the service's node thread watches), so its devices are released or handed
//!   over as when a node goes off.
//! - A node on USB is refused ("Unplug it first"): it stays connected while it
//!   is plugged in and would appear again at once. Better said before than
//!   found out after.
//! - A software node (a PC's own adapter) has its own removal and is refused.
//!
//! Then this server's part is done ([`Shared::forget_node`]: the node's entry
//! and settings, its link keys, its item in the cluster's list) and the deleted
//! marker makes every other server do theirs ([`crate::computers::removal`]).

// =============================================================================
// Imports
// =============================================================================

use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

use log::info;
use serde_json::{json, Value};

use super::model::Link;
use super::pairing::Refused;
use super::Shared;
use crate::computers::is_computer_id;
use crate::computers::removal::NodeFollow;

// =============================================================================
// Constants
// =============================================================================

/// How long a node's session may take to end after it's told to (a moment in
/// the tests).
const SESSION_END_WAIT: Duration = if cfg!(test) {
    Duration::from_millis(500)
} else {
    Duration::from_secs(5)
};

/// What the settings show for a PC's own adapter run as a node.
const ADAPTER: &str = "adapter";

// =============================================================================
// Types
// =============================================================================

/// Ends the session of the node with this serial; whether it had one.
pub type NodeStopper = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// What a removal made on another server asks of this one
/// ([`crate::computers::removal`]).
pub struct Follower(pub Weak<Shared>);

// =============================================================================
// Helpers
// =============================================================================

fn refused(status: u16, text: impl Into<String>) -> Refused {
    Refused {
        status,
        text: text.into(),
    }
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// How a node's session is ended (the service sets it; its node threads
    /// are its own).
    pub fn set_node_stopper(&self, stop: NodeStopper) {
        *self
            .node_stopper
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(stop);
    }

    /// Ends node `serial`'s session, if it has one here. Whether it had.
    pub(super) fn end_session(&self, serial: &str) -> bool {
        let stop = self
            .node_stopper
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        stop.is_some_and(|stop| stop(serial))
    }

    /// Whether node `serial` has a running session here, and over which link.
    fn session_link(&self, serial: &str) -> Option<(Link, bool)> {
        let model = self.model();
        let node = model.nodes.iter().find(|n| n.serial == serial)?;
        let adapter = node
            .seen
            .as_ref()
            .is_some_and(|(_, via)| via.link == ADAPTER);
        node.plugged_in.then_some((node.link, adapter))
    }

    /// `POST /api/v1/nodes/<serial>/forget`: removes the node from the whole
    /// cluster. Answers `{"removed": serial}`.
    ///
    /// # Errors
    /// [`Refused`]: 404 for a node nobody knows, 409 for one on USB (unplug
    /// it first) or a software node (it has its own removal), 400 for a
    /// server's id, 504 if its session doesn't end.
    pub fn remove_node(&self, serial: &str) -> Result<Value, Refused> {
        if is_computer_id(serial) {
            return Err(refused(
                400,
                "That is a server, not a node. Remove it from the list of servers on the Network page",
            ));
        }
        let known = self.model().nodes.iter().any(|n| n.serial == serial)
            || self.config().nodes.contains_key(serial)
            || self.computers().known_nodes().iter().any(|s| s == serial);
        if !known {
            return Err(refused(404, "No such node"));
        }
        let software = self
            .computers()
            .last_seen(serial)
            .is_some_and(|(last, _, _)| last.via.link == ADAPTER);
        match self.session_link(serial) {
            Some((_, true)) => return Err(adapter_refusal()),
            Some((Link::Usb, false)) => {
                return Err(refused(
                    409,
                    "Unplug the node from its PC first: while it's plugged in by USB it stays connected, and would just show up again. Then remove it here.",
                ));
            }
            Some((_, false)) => {
                info!("window: removing node {serial}: ending its session first");
                self.end_session(serial);
                let deadline = Instant::now() + SESSION_END_WAIT;
                while self.session_link(serial).is_some() {
                    if Instant::now() >= deadline {
                        return Err(refused(
                            504,
                            "The node's connection didn't end in time. Try again",
                        ));
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            }
            None if software => return Err(adapter_refusal()),
            None => {}
        }
        self.forget_node(serial);
        self.state_changed();
        Ok(json!({ "removed": serial }))
    }

    /// Takes node `serial` off this server's window and settings: its entry
    /// in the model, its settings entry. A session of it is ended first, so
    /// this returns `false` while one is still ending (and for a node on
    /// USB, which stays).
    pub(crate) fn drop_node_here(&self, serial: &str) -> bool {
        match self.session_link(serial) {
            Some((Link::Usb, _)) => return false,
            Some(_) => {
                self.end_session(serial);
                return false;
            }
            None => {}
        }
        self.model().nodes.retain(|n| n.serial != serial);
        self.edit_settings_anyway(|config| {
            config.forget_node(serial);
        });
        self.state_changed();
        true
    }
}

fn adapter_refusal() -> Refused {
    refused(
        409,
        "This node is a Bluetooth adapter run as a software node. Stop using it, or give it back, under Adapters on the Nodes page of the PC it is in",
    )
}

impl NodeFollow for Follower {
    fn on_usb(&self, serial: &str) -> bool {
        self.0
            .upgrade()
            .is_some_and(|shared| matches!(shared.session_link(serial), Some((Link::Usb, _))))
    }

    fn drop_local(&self, serial: &str) -> bool {
        self.0
            .upgrade()
            .is_none_or(|shared| shared.drop_node_here(serial))
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::web::logs::LogRing;
    use crate::web::settings::Config;
    use std::sync::atomic::{AtomicBool, Ordering};

    const NODE: &str = "2307530000006681";

    fn shared() -> Arc<Shared> {
        Arc::new(Shared::new(
            Config::default(),
            None,
            Arc::new(LogRing::default()),
        ))
    }

    /// A stopper that ends the node the way its thread would, a moment later.
    fn stopper(shared: &Arc<Shared>, ended: &Arc<AtomicBool>) -> NodeStopper {
        let (weak, ended) = (Arc::downgrade(shared), ended.clone());
        Arc::new(move |serial| {
            ended.store(true, Ordering::Relaxed);
            let (weak, serial) = (weak.clone(), serial.to_owned());
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(100));
                if let Some(shared) = weak.upgrade() {
                    shared.model().node_stopped(&serial);
                }
            });
            true
        })
    }

    #[test]
    fn a_node_on_wifi_has_its_session_ended_and_is_then_removed() {
        let shared = shared();
        let ended = Arc::new(AtomicBool::new(false));
        shared.set_node_stopper(stopper(&shared, &ended));
        shared.model().node_found(NODE, Link::Wifi);
        shared.edit_settings_anyway(|c| c.set_node_name(NODE, Some("Den")));
        let answer = shared.remove_node(NODE).unwrap();
        assert_eq!(answer["removed"], NODE);
        assert!(ended.load(Ordering::Relaxed), "the session was ended");
        assert!(shared.model().nodes.is_empty(), "gone from the window");
        assert!(
            !shared.config().nodes.contains_key(NODE),
            "and the settings"
        );
    }

    #[test]
    fn a_node_on_usb_a_software_node_a_server_and_a_stranger_are_refused() {
        let shared = shared();
        let ended = Arc::new(AtomicBool::new(false));
        shared.set_node_stopper(stopper(&shared, &ended));
        shared.model().node_found(NODE, Link::Usb);
        let usb = shared.remove_node(NODE).unwrap_err();
        assert_eq!(usb.status, 409);
        assert!(usb.text.starts_with("Unplug the node"), "{}", usb.text);
        assert!(!ended.load(Ordering::Relaxed), "its session was left alone");
        assert_eq!(shared.model().nodes.len(), 1);

        shared.model().node_via(NODE, "adapter", None);
        let software = shared.remove_node(NODE).unwrap_err();
        assert_eq!(software.status, 409);
        assert!(software.text.contains("software node"), "{}", software.text);

        assert_eq!(
            shared.remove_node("RC00112233445566").unwrap_err().status,
            400
        );
        assert_eq!(shared.remove_node("ABCD1234").unwrap_err().status, 404);
    }

    #[test]
    fn an_offline_node_is_removed_with_its_settings() {
        let shared = shared();
        shared.model().node_found(NODE, Link::Wifi);
        shared.model().node_stopped(NODE);
        shared.edit_settings_anyway(|c| c.set_node_name(NODE, Some("Den")));
        assert_eq!(shared.remove_node(NODE).unwrap()["removed"], NODE);
        assert!(shared.model().nodes.is_empty());
        assert!(shared.config().nodes.is_empty());
        // Said twice: it's gone now.
        assert_eq!(shared.remove_node(NODE).unwrap_err().status, 404);
    }

    #[test]
    fn a_session_that_doesnt_end_is_told_so() {
        let shared = shared();
        shared.set_node_stopper(Arc::new(|_| true));
        shared.model().node_found(NODE, Link::Wifi);
        // Nothing ends it: waits out SESSION_END_WAIT.
        let started = Instant::now();
        let refused = shared.remove_node(NODE).unwrap_err();
        assert_eq!(refused.status, 504);
        assert!(started.elapsed() >= SESSION_END_WAIT);
        assert_eq!(shared.model().nodes.len(), 1, "nothing was removed");
    }
}
