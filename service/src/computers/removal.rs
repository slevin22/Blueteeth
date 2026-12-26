//! Removing a node from the whole cluster (docs/clustering.md, "Removing a
//! node").
//!
//! The server the owner asked ([`Computers::forget_node`]) ends the node's
//! session, deletes its own part (settings entry, key files) and deletes the
//! node's known-node item `nodes/<serial>`, which stays as a deleted marker
//! with its stamp. Every other server does its own part when it sees the
//! marker ([`Computers::follow_node_removals`], once a second), also one that
//! was off at the time and sees it when its link is back.
//!
//! **The rule for a marker.** A server deletes its own key files for the node
//! and takes it off its window only if all of these hold:
//!
//! 1. the item is a deleted marker (a live item newer than the marker means
//!    the node was set up again, and nobody deletes anything);
//! 2. the node isn't connected to this server by USB (or its own adapter) now:
//!    it stays, and this server's next status makes the item live again;
//! 3. the marker is newer than the last time this server had the node on USB
//!    ([`KeyStore::usb_contact_ms`], noted when the node connects and when it
//!    stops, and the time of its setup note for keys from before that), so a
//!    node removed and then plugged in again here, set up afresh, never loses
//!    its new key to the old marker, even when this server hadn't seen the
//!    marker yet;
//! 4. a Wi-Fi session of the node here, if there is one, is ended first (the
//!    next second finds it gone), and looked for once more after the keys are
//!    deleted.
//!
//! A removed node still in reach over Wi-Fi may link to another server before
//! that one has seen the marker. That never makes the item live again: only a
//! node connected by USB does ([`Computers::remember_nodes`]).
//!
//! Each marker is followed once ([`State::followed`]); a node removed again
//! has a newer marker.

// =============================================================================
// Imports
// =============================================================================

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use log::{info, warn};

use super::cluster::{known_serial, KNOWN_NODES};
use super::{lock, Computers};
use crate::tunnel::keys::KeyStore;

// =============================================================================
// Constants
// =============================================================================

/// How long a node this server removed is left out of the status the
/// cluster's list of nodes is written from, so a status made a moment before
/// can't put it back.
const JUST_REMOVED: Duration = Duration::from_secs(10);

// =============================================================================
// Types
// =============================================================================

/// What the window layer does for a node's removal made elsewhere, which only
/// it can: it holds the nodes' sessions and the settings.
pub trait NodeFollow: Send + Sync {
    /// Whether node `serial` is connected to this PC by USB (or this PC's own
    /// adapter) now.
    fn on_usb(&self, serial: &str) -> bool;
    /// Takes the node off this PC's window and settings; ends its Wi-Fi
    /// session if it has one. `false` while one is still ending: asked again
    /// a second later.
    fn drop_local(&self, serial: &str) -> bool;
}

// =============================================================================
// Public API
// =============================================================================

impl Computers {
    /// Where the window layer follows removals ([`NodeFollow`]).
    pub fn set_node_follow(&self, follow: Arc<dyn NodeFollow>) {
        lock(&self.cluster).follow = Some(follow);
    }

    /// The nodes this server removed a moment ago.
    pub(super) fn recently_removed(&self) -> BTreeSet<String> {
        let now = Instant::now();
        let mut cluster = lock(&self.cluster);
        cluster
            .just_removed
            .retain(|_, at| now.saturating_duration_since(*at) < JUST_REMOVED);
        cluster.just_removed.keys().cloned().collect()
    }

    /// Takes node `serial`, and the devices connected through it, out of the
    /// other servers' last statuses, so the window doesn't show it for the
    /// seconds before their next one.
    pub(super) fn drop_from_statuses(&self, serial: &str) {
        let mut cluster = lock(&self.cluster);
        for (_, status) in cluster.remote.values_mut() {
            let holds = status["nodes"]
                .as_array()
                .is_some_and(|nodes| nodes.iter().any(|n| n["serial"] == serial));
            if !holds {
                continue;
            }
            let mut next = status.as_ref().clone();
            for (list, key) in [("nodes", "serial"), ("devices", "node")] {
                if let Some(entries) = next[list].as_array_mut() {
                    entries.retain(|e| e[key] != serial);
                }
            }
            *status = Arc::new(next);
        }
    }

    /// The nodes' key files on this server, once it has started.
    pub(crate) fn key_store(&self) -> Option<Arc<KeyStore>> {
        self.inner().keys.clone()
    }

    /// This server's part of removing node `serial` from the cluster, and
    /// the deleted marker that has every other server do theirs: its key
    /// files go, and so does the node's item in the table (with its `last`).
    /// The window layer has ended the session and removed the settings entry
    /// and the node's entry before this.
    pub fn forget_node(&self, serial: &str) {
        if !known_serial(serial) {
            return;
        }
        lock(&self.cluster)
            .just_removed
            .insert(serial.to_owned(), Instant::now());
        let keys = self.inner().keys.clone();
        if let Some(keys) = keys {
            if let Err(e) = keys.forget(serial) {
                warn!("node {serial}: can't delete its link keys: {e}");
            }
        }
        self.forget_known_node(serial);
        self.drop_from_statuses(serial);
    }

    /// Does this server's part for every node removed elsewhere (see the
    /// module notes for the rule). Run every second.
    pub(super) fn follow_node_removals(&self, keys: &KeyStore) {
        let Some(follow) = lock(&self.cluster).follow.clone() else {
            return;
        };
        for (serial, marker_ms) in self.sharing.deleted_under(KNOWN_NODES) {
            if !known_serial(&serial)
                || lock(&self.cluster).followed.get(&serial) == Some(&marker_ms)
            {
                continue;
            }
            // Here by USB: it stays, and the item is made again from this
            // server's status.
            if follow.on_usb(&serial) {
                continue;
            }
            // Plugged in here since the removal: set up afresh, not removed.
            if keys.usb_contact_ms(&serial) >= marker_ms {
                lock(&self.cluster).followed.insert(serial, marker_ms);
                continue;
            }
            if !follow.drop_local(&serial) {
                continue;
            }
            self.drop_from_statuses(&serial);
            if keys.has_node_files(&serial) {
                match keys.forget(&serial) {
                    Ok(()) => info!(
                        "node {serial}: removed on another server; its link keys here are deleted"
                    ),
                    Err(e) => warn!("node {serial}: can't delete its link keys: {e}"),
                }
                // Looked at once more in a second: a link that opened just
                // before the keys went is ended then.
                continue;
            }
            lock(&self.cluster).followed.insert(serial, marker_ms);
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::computers::sharing::SettingsIo;
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::Mutex;

    const NODE: &str = "2307530000006681";
    const ME: &str = "RC000000000000AA";

    struct NoStore;

    impl SettingsIo for NoStore {
        fn read(&self) -> crate::web::settings::Config {
            crate::web::settings::Config::default()
        }
        fn write(&self, _: &crate::web::settings::Config, _: crate::web::settings::Config) -> bool {
            true
        }
    }

    /// What a window layer would answer: the nodes on USB here, the entries it
    /// dropped.
    #[derive(Default)]
    struct Window {
        usb: Mutex<BTreeSet<String>>,
        dropped: Mutex<Vec<String>>,
    }

    impl NodeFollow for Window {
        fn on_usb(&self, serial: &str) -> bool {
            self.usb.lock().unwrap().contains(serial)
        }
        fn drop_local(&self, serial: &str) -> bool {
            self.dropped.lock().unwrap().push(serial.to_owned());
            true
        }
    }

    /// One server with a key store and a window layer.
    fn server(name: &str) -> (Arc<Computers>, Arc<KeyStore>, Arc<Window>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("blueteeth-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let keys = Arc::new(KeyStore::new(dir.clone()));
        let hub = Arc::new(Computers::default());
        hub.sharing.start(ME, None, Box::new(NoStore), None);
        hub.inner().id = ME.into();
        hub.inner().keys = Some(keys.clone());
        let window = Arc::new(Window::default());
        hub.set_node_follow(window.clone());
        (hub, keys, window, dir)
    }

    fn known(hub: &Computers) {
        hub.publish(
            &format!("{KNOWN_NODES}{NODE}"),
            Some(json!({"since": 1_u64})),
        );
    }

    #[test]
    fn a_removal_deletes_this_servers_keys_and_the_item() {
        let (hub, keys, _, dir) = server("remove-here");
        keys.key_or_new(NODE).unwrap();
        keys.remember_set_up(NODE, "192.168.1.20:47130".parse().unwrap())
            .unwrap();
        known(&hub);
        assert_eq!(hub.known_nodes(), [NODE]);
        hub.forget_node(NODE);
        assert!(hub.known_nodes().is_empty());
        assert!(!keys.has_node_files(NODE), "key, setup and the rest");
        assert!(hub.recently_removed().contains(NODE));
        assert_eq!(hub.sharing.deleted_under(KNOWN_NODES).len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_server_that_was_off_deletes_its_key_when_it_sees_the_marker() {
        let (hub, keys, window, dir) = server("remove-late");
        keys.key_or_new(NODE).unwrap();
        keys.note_usb_contact(NODE, 1_000).unwrap();
        known(&hub);
        // The marker, made now: newer than the last time this server had the
        // node on USB.
        hub.sharing.set(&format!("{KNOWN_NODES}{NODE}"), None);
        hub.follow_node_removals(&keys);
        assert!(!keys.has_node_files(NODE));
        assert_eq!(*window.dropped.lock().unwrap(), [NODE]);
        // Once more after the keys are gone, for a link opened just before.
        hub.follow_node_removals(&keys);
        assert_eq!(window.dropped.lock().unwrap().len(), 2);
        // Then the marker is done with.
        hub.follow_node_removals(&keys);
        assert_eq!(window.dropped.lock().unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_node_plugged_in_after_the_removal_keeps_its_new_key() {
        let (hub, keys, window, dir) = server("remove-replug");
        known(&hub);
        hub.sharing.set(&format!("{KNOWN_NODES}{NODE}"), None);
        // Set up afresh by USB here after the marker, but this server hadn't
        // seen the marker yet: its key is newer than the marker.
        let after = crate::share::now_ms() + 5_000;
        keys.key_or_new(NODE).unwrap();
        keys.note_usb_contact(NODE, after).unwrap();
        hub.follow_node_removals(&keys);
        assert!(keys.key(NODE).unwrap().is_some(), "the new key stays");
        assert!(window.dropped.lock().unwrap().is_empty());
        // Still plugged in, with an older contact note: it stays too.
        keys.note_usb_contact(NODE, 1).unwrap();
        lock(&hub.cluster).followed.clear();
        window.usb.lock().unwrap().insert(NODE.into());
        hub.follow_node_removals(&keys);
        assert!(keys.key(NODE).unwrap().is_some(), "connected by USB now");
        // Unplugged, and the marker is the newer: the key goes.
        window.usb.lock().unwrap().clear();
        hub.follow_node_removals(&keys);
        assert!(keys.key(NODE).unwrap().is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_removed_node_comes_back_by_usb_only() {
        let (hub, keys, _, dir) = server("remove-relink");
        known(&hub);
        keys.set_shared(
            vec![crate::computers::shared_slot::Secret::from([7; 32])],
            BTreeSet::from([NODE.to_owned()]),
        );
        assert_eq!(keys.link_keys(NODE).unwrap().len(), 1, "the shared one");
        keys.forget(NODE).unwrap();
        assert!(keys.link_keys(NODE).unwrap().is_empty());
        // Removed on another server: the node links here over Wi-Fi once more.
        hub.sharing.set(&format!("{KNOWN_NODES}{NODE}"), None);
        let status = |link: &str| json!({"nodes": [{"serial": NODE, "plugged_in": true, "link": link}], "devices": []});
        hub.remember_nodes(&status("wifi"));
        assert!(hub.known_nodes().is_empty(), "the removal holds");
        hub.remember_nodes(&status("usb"));
        assert_eq!(hub.known_nodes(), [NODE]);
        hub.remember_nodes(&status("wifi"));
        assert_eq!(hub.known_nodes(), [NODE]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_status_from_before_the_removal_doesnt_bring_the_node_back() {
        let (hub, _keys, _, dir) = server("remove-status");
        let status = json!({"nodes": [{"serial": NODE, "plugged_in": true, "link": "wifi",
            "via": {"link": "wifi", "where": "192.168.1.60:51234"}}], "devices": []});
        hub.remember_nodes(&status);
        assert_eq!(hub.known_nodes(), [NODE]);
        hub.forget_node(NODE);
        hub.remember_nodes(&status);
        assert!(hub.known_nodes().is_empty(), "not put back");
        let _ = std::fs::remove_dir_all(dir);
    }
}
