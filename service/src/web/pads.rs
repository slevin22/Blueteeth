//! Nodes that are Bluetooth controllers (`docs/bt-console-plan.md`): what the
//! window asks of them, and what each is told it is.

// =============================================================================
// Imports
// =============================================================================

use log::{info, warn};
use serde_json::{json, Value};

use super::model::NodeState;
use super::pairing::{refused, Refused};
use super::settings::Config;
use super::Shared;
use crate::hex::{address_text, parse_address};
use crate::pads::{identity_of, Pads};
use crate::pads_kept::PassedOn;
use crate::tunnel::message::{DevConnected, Message, PadIdentity, PadLink, PadSet};

// =============================================================================
// Constants
// =============================================================================

/// How long a receiver may pair, in seconds.
const PAIR_FOR: u16 = 180;

// =============================================================================
// Helpers
// =============================================================================

fn word(link: PadLink) -> &'static str {
    match link {
        PadLink::Unknown => "starting",
        PadLink::None => "none",
        PadLink::Pairing => "pairing",
        PadLink::Away => "away",
        PadLink::Connected => "connected",
    }
}

/// A node's `pad` in the state: null if it can't be a Bluetooth controller.
/// Whether it is one, `settings.usb_port` says. `link`: how it is with its
/// receiver; `device`: the one it passes on as it is, and whether that has
/// been there (`known`).
pub(super) fn node_json(node: &NodeState, config: &Config) -> Value {
    if !node.plugged_in || !node.board.as_ref().is_some_and(|b| b.pad) {
        return Value::Null;
    }
    let passed = config.pads.get(&node.serial);
    json!({
        "link": node.pad.map(word),
        "device": passed.map(|p| &p.device),
        "known": passed.map(|p| !p.descriptor.is_empty()),
    })
}

// =============================================================================
// Public API: for the devices
// =============================================================================

impl Shared {
    /// The nodes that are Bluetooth controllers.
    #[must_use]
    pub fn pads(&self) -> &Pads {
        &self.pads
    }

    /// Node `serial` is a Bluetooth controller, by its settings: it's told
    /// what it is, as `config` has it. One whose device hasn't been there yet
    /// waits for that.
    pub(super) fn pad_listed(&self, serial: &str, config: &Config) {
        let identity = match config.pads.get(serial) {
            None => Some(PadIdentity::Converted),
            Some(passed) => passed.identity(),
        };
        if let Some(identity) = identity {
            self.pads.is(serial, &identity);
        }
    }

    /// A node said how it is with its receiver.
    pub fn pad_status(&self, serial: &str, link: PadLink) {
        let new = self.pads.status(serial, link);
        if link == PadLink::Unknown {
            self.pad_listed(serial, &self.config());
        }
        if !new {
            return;
        }
        info!("node {serial}: as a Bluetooth controller: {}", word(link));
        if let Some(node) = self.model().nodes.iter_mut().find(|n| n.serial == serial) {
            node.pad = Some(link);
        }
        self.state_changed();
    }

    /// `device` is there, which node `serial` is to pass on: what it is, is
    /// kept the first time.
    pub fn pad_learns(&self, serial: &str, device: &DevConnected) {
        let address = address_text(&device.address);
        let unknown = {
            let config = self.config();
            let passed = config.pads.get(serial);
            passed.is_some_and(|p| p.device == address && p.descriptor.is_empty())
        };
        if !unknown {
            return;
        }
        let Some(identity) = identity_of(device) else {
            warn!(
                "node {serial}: this device can't be passed on: a node doesn't take its descriptor"
            );
            return;
        };
        self.edit_settings_anyway(|c| {
            if let Some(passed) = c.pads.get_mut(serial) {
                passed.learn(&identity);
            }
        });
        info!("node {serial}: what it passes on is known now");
        self.pad_listed(serial, &self.config());
        self.state_changed();
    }
}

// =============================================================================
// Public API: the window
// =============================================================================

impl Shared {
    /// `POST /api/v1/nodes/<serial>/pad`: `{"action"}` is `pair`, `stop`
    /// (pairing), `forget` (its receiver) or `be`, with `device`: the address
    /// of the one to pass on as it is, or `null` for a Pro Controller made from
    /// any. That device plays there from then on.
    ///
    /// # Errors
    /// [`Refused`]: 400, 404, or 409 if the node can't now.
    pub fn node_pad(&self, serial: &str, body: &Value) -> Result<Value, Refused> {
        let set = match body["action"].as_str() {
            Some("be") => return self.pad_be(serial, &body["device"]),
            Some("pair") => PadSet::Pair(PAIR_FOR),
            Some("stop") => PadSet::StopPairing,
            Some("forget") => PadSet::Forget,
            _ => return Err(refused(400, "say whether to pair, stop or forget")),
        };
        match self.pads.link(serial) {
            None => return Err(refused(409, "The node isn't a Bluetooth controller now")),
            Some(PadLink::Unknown) if matches!(set, PadSet::Pair(_)) => {
                let why = "Connect the device it passes on and press something on it first: \
                           until then the node doesn't know what to be";
                return Err(refused(409, why));
            }
            Some(_) => {}
        }
        if !self.send_to_node(serial, Message::PadSet(set)) {
            return Err(refused(409, "The node isn't connected"));
        }
        Ok(json!({}))
    }

    fn pad_be(&self, serial: &str, device: &Value) -> Result<Value, Refused> {
        let device = match device {
            Value::Null => None,
            Value::String(text) => {
                let address = parse_address(text);
                Some(address.ok_or_else(|| refused(400, "That isn't a device's address"))?)
            }
            _ => return Err(refused(400, "That isn't a device's address")),
        };
        if let Some(address) = &device {
            let there = {
                let state = self.recent_state();
                let all = super::plays::list(&state["devices"]);
                all.iter().any(|d| d["address"] == address.as_str())
            };
            if !there {
                return Err(refused(404, "There is no such device"));
            }
        }
        self.edit_settings(|c| {
            match device {
                None => {
                    c.pads.remove(serial);
                }
                Some(address) if c.passes_on(serial, &address) => {}
                Some(address) => {
                    // One device is passed on in one place.
                    c.pads.retain(|_, passed| passed.device != address);
                    let mut played = c.device(&address);
                    played.computer = format!("node:{serial}");
                    c.devices.insert(address.clone(), played);
                    let passed = PassedOn {
                        device: address,
                        ..PassedOn::default()
                    };
                    c.pads.insert(serial.to_owned(), passed);
                }
            }
            Ok(())
        })?;
        self.console_presets_listed(&self.config());
        self.presentation_changed();
        self.state_changed();
        Ok(json!({}))
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use std::sync::{mpsc, Arc};

    use super::*;
    use crate::tunnel::message::{setting, usb_port, NodeSetting, NODE_BOARD_PAD};
    use crate::web::model::Link;

    const NODE: &str = "N1";

    /// A server with a node that has listed what its USB port is for.
    fn server(port: u8, features: u8) -> (Arc<Shared>, mpsc::Receiver<Message>) {
        let shared = Arc::new(Shared::new(Config::default(), None, Arc::default()));
        let (tx, rx) = mpsc::channel();
        shared.model().node_found(NODE, Link::Usb);
        shared.node_attached(NODE, tx);
        let board = Message::NodeBoard {
            features,
            serial: Some(NODE.into()),
            board: "pico2_w".into(),
        };
        shared.radio_message(NODE, board);
        let listed = vec![NodeSetting {
            key: setting::USB_PORT,
            value: vec![port],
        }];
        shared.radio_message(NODE, Message::NodeSettings(listed));
        (shared, rx)
    }

    fn change(shared: &Shared, port: &str) -> Result<(), Refused> {
        let change = serde_json::from_value(json!({ "usb_port": port })).unwrap();
        shared.change_node(NODE, &change).map(|_| ())
    }

    #[test]
    fn a_node_is_told_that_it_is_a_pro_controller_and_pairs() {
        let (shared, node) = server(usb_port::BLUETOOTH, NODE_BOARD_PAD);
        let told = Message::PadIdentity(PadIdentity::Converted);
        assert_eq!(node.try_iter().filter(|m| *m == told).count(), 1);
        let pair = json!({ "action": "pair" });
        assert_eq!(shared.node_pad(NODE, &pair).unwrap_err().status, 409);
        shared.pad_status(NODE, PadLink::None);
        shared.node_pad(NODE, &pair).unwrap();
        let set = Message::PadSet(PadSet::Pair(PAIR_FOR));
        assert!(node.try_iter().any(|m| m == set));
        let state = shared.state_now();
        assert_eq!(state["nodes"][0]["settings"]["usb_port"], "bluetooth");
        assert_eq!(state["nodes"][0]["pad"]["link"], "none");
        // It started anew on the same connection.
        shared.pad_status(NODE, PadLink::Unknown);
        assert!(node.try_iter().any(|m| m == told));
        // It takes no devices: a search leaves it out.
        let searched = shared.start_scan(None, None);
        assert!(
            searched.is_err()
                || !node
                    .try_iter()
                    .any(|m| matches!(m, Message::ScanStart { .. }))
        );
    }

    #[test]
    fn only_a_board_that_can_becomes_one() {
        let (shared, _node) = server(usb_port::COMPUTER, 0);
        assert_eq!(change(&shared, "bluetooth").unwrap_err().status, 409);
        assert!(shared.state_now()["nodes"][0]["pad"].is_null());
        let (shared, node) = server(usb_port::COMPUTER, NODE_BOARD_PAD);
        change(&shared, "bluetooth").unwrap();
        let set = NodeSetting {
            key: setting::USB_PORT,
            value: vec![usb_port::BLUETOOTH],
        };
        let sent = |m: Message| matches!(m, Message::NodeSettings(all) if all.contains(&set));
        assert!(node.try_iter().any(sent));
    }
}
