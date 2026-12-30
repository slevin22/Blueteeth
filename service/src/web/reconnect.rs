//! The Devices page's two reconnect actions (docs/gui-plan.md §4.5), and
//! presentation changes that take effect at once.
//!
//! - "Reconnect" (`POST /api/v1/devices/<address>/reconnect`): the device's
//!   node thread unplugs its virtual USB device and plugs a freshly built
//!   one in, while the Bluetooth link stays up. Asked here, done by the
//!   node thread ([`Shared::take_reconnects`]).
//! - Changing how a device is presented (its presentation or Joy-Con mode,
//!   or the defaults) does the same for each connected device it changes:
//!   [`Shared::presentation_changed`] counts the change, and each node
//!   thread compares the choices it presented with to the new ones.
//! - "Reconnect Bluetooth" (`POST /api/v1/devices/<address>/reconnect-bluetooth`):
//!   sends `DEV_DROP` (protocol/tunnel.md §16, firmware 0.11.1) to the
//!   device's node, and the `DEV_DISCONNECTED` that follows is held for the
//!   grace period whatever its reason ([`Shared::bluetooth_drop_disconnected`]).

// =============================================================================
// Imports
// =============================================================================

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use log::{debug, info};
use serde_json::{json, Value};

use super::model::{address_text, Link, Model};
use super::pairing::Refused;
use super::Shared;
use crate::hex;
use crate::tunnel::message::Message;

// =============================================================================
// Constants
// =============================================================================

/// The first firmware that takes `DEV_DROP`.
pub const DEV_DROP_FIRMWARE: [u8; 3] = [0, 11, 1];

/// How long after a `DEV_DROP` the device's disconnect counts as the one
/// asked for.
const DROP_EXPECTED: Duration = Duration::from_secs(10);

/// How long the window shows how a Bluetooth reconnect went.
const SHOWN_FOR: Duration = Duration::from_secs(60);

// =============================================================================
// Types
// =============================================================================

/// Where a Bluetooth reconnect is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropPhase {
    /// `DEV_DROP` sent; its disconnect not seen yet.
    Asked,
    /// The link dropped; waiting for the device to connect again.
    Dropped,
    /// It connected again.
    Back,
    /// The node said it wasn't connected there.
    NotConnected,
}

/// One device's Bluetooth reconnect.
#[derive(Debug, Clone)]
struct Dropping {
    phase: DropPhase,
    /// When it reached `phase`.
    at: Instant,
}

/// Reconnects asked for from the window.
#[derive(Debug, Default)]
pub struct Reconnects {
    /// Devices to unplug and plug in again, by node serial, for its thread.
    asked: HashMap<String, Vec<[u8; 6]>>,
    /// Bluetooth reconnects, by address.
    drops: HashMap<[u8; 6], Dropping>,
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    fn reconnects(&self) -> std::sync::MutexGuard<'_, Reconnects> {
        self.reconnects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// "Reconnect": leaves the device for its node's thread to unplug and
    /// plug in again.
    ///
    /// # Errors
    /// 404 if the address isn't one, or the device isn't connected.
    pub fn reconnect(&self, address: &str) -> Result<Value, Refused> {
        let bytes = hex::address(address).ok_or_else(not_connected)?;
        let (node, _) = connected_on(&self.model(), address).ok_or_else(not_connected)?;
        info!("window: reconnecting {address} in Windows (node {node})");
        self.reconnects().asked.entry(node).or_default().push(bytes);
        Ok(json!({ "reconnecting": true }))
    }

    /// The devices on `node` to unplug and plug in again, taken.
    #[must_use]
    pub fn take_reconnects(&self, node: &str) -> Vec<[u8; 6]> {
        self.reconnects().asked.remove(node).unwrap_or_default()
    }

    /// "Reconnect Bluetooth" (`again`) or "Disconnect Bluetooth" for the
    /// device at `address` and the other half of its Joy-Con pair, each at
    /// the server whose node holds it. Answers for `address`.
    ///
    /// # Errors
    /// Why `address` couldn't be; the other half's is logged.
    pub fn drop_bluetooth(&self, address: &str, again: bool) -> Result<Value, Refused> {
        let one = |address: &str| match self.device_elsewhere(address) {
            Some(id) => {
                let act = if again { "reconnect" } else { "disconnect" };
                let path = format!("/api/v1/devices/{address}/{act}-bluetooth");
                self.ask_server(&id, "POST", &path, &json!({}))
            }
            None if again => self.reconnect_bluetooth(address),
            None => self.disconnect_bluetooth(address),
        };
        // Known before the first drop splits the pair.
        let both = self.whole_pair(address);
        let done = one(address)?;
        for mate in both.iter().filter(|a| *a != address) {
            if let Err(why) = one(mate) {
                log::warn!("window: {mate}, its other half: {}", why.text);
            }
        }
        Ok(done)
    }

    /// The server to replug or identify the device at `address` on: the one
    /// that reads it, if that isn't this one.
    #[must_use]
    pub fn played_elsewhere(&self, address: &str) -> Option<String> {
        self.device_read_at(address)
            .filter(|id| *id != self.computers().own_id())
    }

    /// "Reconnect Bluetooth": sends `DEV_DROP` to the device's node, if its
    /// firmware takes it, and notes that its disconnect is expected.
    ///
    /// # Errors
    /// 404 if the device isn't connected; 409 if its node's firmware is
    /// before 0.11.1.
    pub fn reconnect_bluetooth(&self, address: &str) -> Result<Value, Refused> {
        let bytes = hex::address(address).ok_or_else(not_connected)?;
        let (node, firmware) = connected_on(&self.model(), address).ok_or_else(not_connected)?;
        if !can_drop(firmware) {
            return Err(Refused {
                status: 409,
                text: "Update the node first: this needs node firmware 0.11.1".into(),
            });
        }
        let outputs = self.outputs().get(&node).cloned();
        // Noted first, so a quick disconnect can't come before it.
        self.reconnects().drops.insert(
            bytes,
            Dropping {
                phase: DropPhase::Asked,
                at: Instant::now(),
            },
        );
        let sent = outputs.is_some_and(|o| o.send(Message::DevDrop { address: bytes }).is_ok());
        if !sent {
            self.reconnects().drops.remove(&bytes);
            return Err(not_connected()); // its node has just stopped
        }
        info!("window: reconnecting {address} over Bluetooth (node {node})");
        Ok(json!({ "reconnecting": true }))
    }

    /// "Disconnect Bluetooth": its node drops the link, as an idle device's
    /// is, and nothing waits for it to come back. Most controllers switch
    /// off; a few connect again by themselves.
    ///
    /// # Errors
    /// 404 if it isn't connected; 409 if its node's firmware can't drop it.
    pub fn disconnect_bluetooth(&self, address: &str) -> Result<Value, Refused> {
        let bytes = hex::address(address).ok_or_else(not_connected)?;
        let (node, firmware) = connected_on(&self.model(), address).ok_or_else(not_connected)?;
        if !can_drop(firmware) {
            return Err(Refused {
                status: 409,
                text: "Update the node first: this needs node firmware 0.11.1".into(),
            });
        }
        self.reconnects().drops.remove(&bytes);
        let outputs = self.outputs().get(&node).cloned();
        let sent = outputs.is_some_and(|o| o.send(Message::DevDrop { address: bytes }).is_ok());
        if !sent {
            return Err(not_connected());
        }
        info!("window: disconnecting {address} from Bluetooth (node {node})");
        Ok(json!({ "disconnecting": true }))
    }

    /// A forgotten device still connected through one of this server's
    /// nodes: that node drops its link (its pairing is gone, so it can't
    /// come back). A device on another server's node is dropped there,
    /// when the forget reaches it. Whether a drop was sent.
    pub fn drop_forgotten(&self, address: &[u8; 6]) -> bool {
        let text = address_text(address);
        let Some((node, firmware)) = connected_on(&self.model(), &text) else {
            return false;
        };
        if crate::computers::is_computer_id(&node) {
            return false; // the server holding the node drops it
        }
        if !can_drop(firmware) {
            info!("window: forgot {text}, but node {node} can't drop its link before firmware 0.11.1; it stays until it disconnects");
            return false;
        }
        let outputs = self.outputs().get(&node).cloned();
        let sent = outputs.is_some_and(|o| o.send(Message::DevDrop { address: *address }).is_ok());
        if sent {
            info!("window: forgot {text}: node {node} drops its link");
        }
        sent
    }

    /// A device was paired again, so links it still has with its old pairing
    /// end: every node but `keep` (the one that paired it) is asked to drop
    /// it. All are asked, since the device may already be shown on `keep`; one
    /// it isn't connected to only says so.
    pub fn drop_old_links(&self, address: &[u8; 6], keep: Option<&str>) {
        let nodes: Vec<String> = {
            let model = self.model();
            model
                .nodes
                .iter()
                .filter(|n| n.plugged_in && n.link != Link::Computer && can_drop(n.firmware))
                .map(|n| n.serial.clone())
                .filter(|serial| Some(serial.as_str()) != keep)
                .collect()
        };
        for node in nodes {
            self.send_to_node(&node, Message::DevDrop { address: *address });
        }
    }

    /// A device disconnected: whether the window asked for it ("Reconnect
    /// Bluetooth" in the last few seconds), so it's held for the grace
    /// period whatever the reason.
    pub fn bluetooth_drop_disconnected(&self, address: &[u8; 6]) -> bool {
        let now = Instant::now();
        let mut reconnects = self.reconnects();
        let Some(dropping) = reconnects.drops.get_mut(address) else {
            return false;
        };
        let asked = dropping.phase == DropPhase::Asked
            && now.saturating_duration_since(dropping.at) <= DROP_EXPECTED;
        if asked {
            *dropping = Dropping {
                phase: DropPhase::Dropped,
                at: now,
            };
        }
        asked
    }

    /// A device connected: a Bluetooth reconnect under way for it is done.
    pub fn bluetooth_drop_back(&self, address: &[u8; 6]) {
        if let Some(dropping) = self.reconnects().drops.get_mut(address) {
            if dropping.phase == DropPhase::Dropped {
                *dropping = Dropping {
                    phase: DropPhase::Back,
                    at: Instant::now(),
                };
            }
        }
    }

    /// A node's answer to `DEV_DROP`.
    pub fn dev_dropped(&self, node: &str, address: &[u8; 6], status: u8) {
        let text = address_text(address);
        match status {
            0 => debug!("node {node}: dropped {text}'s link; it should connect again"),
            1 => {
                debug!("node {node}: {text} wasn't connected there, so nothing was dropped");
                if let Some(dropping) = self.reconnects().drops.get_mut(address) {
                    *dropping = Dropping {
                        phase: DropPhase::NotConnected,
                        at: Instant::now(),
                    };
                }
            }
            other => info!("node {node}: DEV_DROPPED for {text} with status {other}"),
        }
    }

    /// Notes that settings deciding how devices are presented changed, so
    /// node threads rebuild the devices whose presentation changed.
    pub fn presentation_changed(&self) {
        self.presentation_epoch.fetch_add(1, Ordering::Relaxed);
    }

    /// How many times [`Self::presentation_changed`] was called.
    #[must_use]
    pub fn presentation_epoch(&self) -> u64 {
        self.presentation_epoch.load(Ordering::Relaxed)
    }

    /// Adds each device's Bluetooth reconnect to `GET /api/v1/state`:
    /// `bluetooth_reconnect` is `asked`, `dropped` (waiting for it),
    /// `away` (not back within the grace period), `back`, `not_connected`,
    /// or `null`.
    pub fn decorate_reconnects(&self, state: &mut Value, grace: Duration, now: Instant) {
        let mut reconnects = self.reconnects();
        reconnects
            .drops
            .retain(|_, d| now.saturating_duration_since(d.at) <= SHOWN_FOR);
        let Some(devices) = state["devices"].as_array_mut() else {
            return;
        };
        for device in devices {
            let phase = device["address"]
                .as_str()
                .and_then(hex::address)
                .and_then(|a| reconnects.drops.get(&a))
                .map(|d| match d.phase {
                    DropPhase::Asked => "asked",
                    DropPhase::Dropped if now.saturating_duration_since(d.at) > grace => "away",
                    DropPhase::Dropped => "dropped",
                    DropPhase::Back => "back",
                    DropPhase::NotConnected => "not_connected",
                });
            device["bluetooth_reconnect"] = json!(phase);
        }
    }
}

/// Whether "Reconnect Bluetooth" can be offered for a device connected
/// through a node on `firmware`.
#[must_use]
pub fn can_drop(firmware: Option<[u8; 3]>) -> bool {
    firmware.is_some_and(|f| f >= DEV_DROP_FIRMWARE)
}

// =============================================================================
// Helpers
// =============================================================================

/// The node a device is connected through, and that node's firmware.
fn connected_on(model: &Model, address: &str) -> Option<(String, Option<[u8; 3]>)> {
    let device = model
        .devices
        .iter()
        .find(|d| d.address == address && d.connected)?;
    let node = device.node.clone()?;
    let firmware = model
        .nodes
        .iter()
        .find(|n| n.serial == node)
        .and_then(|n| n.firmware);
    Some((node, firmware))
}

fn not_connected() -> Refused {
    Refused {
        status: 404,
        text: "That device isn't connected".into(),
    }
}
