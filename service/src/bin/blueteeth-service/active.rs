//! Which nodes have a running session, and over which link: a node has one
//! at a time.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use blueteeth::web::model::Link;
use blueteeth::web::Shared;
use log::{debug, info};

use crate::options::Options;

/// A node with a running thread.
pub(crate) struct ActiveNode {
    pub(crate) link: Link,
    /// Set to end the node's session (its Wi-Fi link, when it's found on USB).
    pub(crate) stop: Arc<AtomicBool>,
}

/// A node claimed for this thread ([`claim`]): released when it's dropped,
/// also if the thread panics, or the node could never connect again.
pub(crate) struct Claimed {
    active: ActiveNodes,
    serial: String,
    /// The node's stop flag.
    pub(crate) stop: Arc<AtomicBool>,
}

impl Drop for Claimed {
    fn drop(&mut self) {
        let mut running = self.active.lock().unwrap_or_else(PoisonError::into_inner);
        if running
            .get(&self.serial)
            .is_some_and(|n| Arc::ptr_eq(&n.stop, &self.stop))
        {
            running.remove(&self.serial);
        }
    }
}

/// Nodes with a running thread, by USB serial number.
pub(crate) type ActiveNodes = Arc<Mutex<HashMap<String, ActiveNode>>>;

/// Marks a node as running over `link` until what it gives is dropped; `None`
/// if it's already running. A node found on USB while on Wi-Fi has its Wi-Fi
/// session stopped, so the next scan opens it on USB (USB wins).
pub(crate) fn claim(active: &ActiveNodes, serial: &str, link: Link) -> Option<Claimed> {
    let mut running = active.lock().ok()?;
    if let Some(current) = running.get(serial) {
        if link == Link::Usb
            && current.link == Link::Wifi
            && !current.stop.swap(true, Ordering::Relaxed)
        {
            info!("node {serial}: on USB now; closing its Wi-Fi link");
        }
        return None;
    }
    let stop = Arc::new(AtomicBool::new(false));
    running.insert(
        serial.to_owned(),
        ActiveNode {
            link,
            stop: stop.clone(),
        },
    );
    Some(Claimed {
        active: active.clone(),
        serial: serial.to_owned(),
        stop,
    })
}

/// Notes that node `serial` is connected by USB (or stopped being) now, so
/// that a removal made on another server, older than this, never takes the
/// keys it was set up with (`computers::removal`).
pub(crate) fn usb_contact(options: &Options, serial: &str) {
    if let Some(keys) = &options.keys {
        if let Err(e) = keys.note_usb_contact(serial, blueteeth::share::now_ms()) {
            debug!("node {serial}: can't note its USB contact: {e}");
        }
    }
}

/// Lets the window end a node's session, as a node that goes off does: its
/// stop flag is set, and its thread ends the session. Whether it had one.
pub(crate) fn wire_node_stopper(shared: &Shared, active: &ActiveNodes) {
    let active = active.clone();
    shared.set_node_stopper(Arc::new(move |serial| {
        let running = active.lock().unwrap_or_else(PoisonError::into_inner);
        running.get(serial).is_some_and(|node| {
            node.stop.store(true, Ordering::Relaxed);
            true
        })
    }));
}

/// Whether `serial` has a running session over Wi-Fi.
pub(crate) fn on_wifi(active: &ActiveNodes, serial: &str) -> bool {
    let running = active.lock().unwrap_or_else(PoisonError::into_inner);
    running.get(serial).is_some_and(|n| n.link == Link::Wifi)
}

/// Whether `serial` has a running session.
pub(crate) fn is_active(active: &ActiveNodes, serial: &str) -> bool {
    active
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .contains_key(serial)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_is_released_also_when_its_thread_panics() {
        let active = ActiveNodes::default();
        let claimed = claim(&active, "N1", Link::Wifi);
        assert!(claimed.is_some() && claim(&active, "N1", Link::Wifi).is_none());
        drop(claimed);
        assert!(!is_active(&active, "N1"));
        let running = active.clone();
        let ended = std::thread::spawn(move || {
            let _claimed = claim(&running, "N1", Link::Usb);
            panic!("as a session might");
        })
        .join();
        assert!(ended.is_err());
        assert!(!is_active(&active, "N1"));
    }
}
