//! Requests about nodes: their Wi-Fi, firmware, Bluetooth and radio.

use std::time::Instant;

use log::info;
use serde_json::json;

use super::answers::{error, json_answer, ok, refusable};
use super::{Answer, Window};
use crate::firmware::version_text;
use crate::tunnel::message::Message;
use crate::web::pairing::NodeChange;

impl Window {
    pub(super) fn radio(&self, serial: &str, after: u64) -> Answer {
        let now = Instant::now();
        let (answer, ask) = {
            let mut model = self.shared.model();
            let Some(node) = model.nodes.iter_mut().find(|n| n.serial == serial) else {
                return error(404, "there is no such node");
            };
            let knows = node.plugged_in
                && node
                    .firmware
                    .is_some_and(|f| f >= crate::web::radio::RADIO_FIRMWARE);
            (
                ok(&node.radio.json(after, now)),
                knows && node.radio.looked_at(now),
            )
        };
        if ask {
            let seconds = crate::web::radio::WATCH_SECONDS;
            self.shared
                .send_to_node(serial, Message::RadioWatch { seconds });
        }
        answer
    }

    /// Checks the network and password, and sends them to the node. The
    /// password is never logged or kept: it goes into the message, which is
    /// zeroed once sent.
    pub(super) fn set_node_wifi(&self, serial: &str, body: &[u8]) -> Answer {
        #[derive(serde::Deserialize)]
        struct Join {
            ssid: String,
            password: String,
        }
        let join: Join = match serde_json::from_slice(body) {
            Ok(join) => join,
            Err(_) => return error(400, "send {\"ssid\": \"…\", \"password\": \"…\"}"),
        };
        match crate::web::node_wifi::Network::new(join.ssid, join.password) {
            Ok(network) => self.send_wifi(serial, network.setup(), "join a Wi-Fi network"),
            Err(e) => error(e.status, &e.text),
        }
    }

    pub(super) fn node_setup_network(&self, serial: &str) -> Answer {
        let keys = self.shared.computers().key_store();
        match keys.and_then(|keys| keys.setup_network(serial)) {
            Some((ssid, password)) => {
                info!("window: showed the phone set-up password of node {serial}");
                ok(&json!({ "ssid": ssid, "password": *password }))
            }
            None => error(
                409,
                "This server doesn't know it yet: a node with firmware newer than 0.15.0 tells it when it connects. Older firmware opens the network without a password",
            ),
        }
    }

    /// Keeps the owner's wish for a node's Bluetooth, and sends it at once
    /// if the node is connected; otherwise it's applied when it connects.
    /// Starts a node's firmware update. The body may be empty, or
    /// `{"older": true}` once the owner confirmed going back to an older
    /// version (the window asks first).
    pub(super) fn update_node(&self, serial: &str, body: &[u8]) -> Answer {
        #[derive(serde::Deserialize, Default)]
        struct Ask {
            #[serde(default)]
            older: bool,
        }
        let ask = if body.iter().all(u8::is_ascii_whitespace) {
            Ask::default()
        } else {
            let Ok(ask) = serde_json::from_slice::<Ask>(body) else {
                return error(
                    400,
                    "send nothing, or {\"older\": true} to go back to an older version",
                );
            };
            ask
        };
        match self.shared.start_update(serial, ask.older) {
            Ok(version) => {
                let version = version_text(version);
                if ask.older {
                    info!(
                        "window: updating node {serial} to firmware {version} (going back allowed)"
                    );
                } else {
                    info!("window: updating node {serial} to firmware {version}");
                }
                json_answer(202, &json!({ "updating": true, "version": version }))
            }
            Err(e) => error(409, &e.to_string()),
        }
    }

    pub(super) fn set_node_bluetooth(&self, serial: &str, body: &[u8]) -> Answer {
        #[derive(serde::Deserialize)]
        struct Switch {
            enabled: bool,
        }
        let Ok(switch) = serde_json::from_slice::<Switch>(body) else {
            return error(400, "send {\"enabled\": true} or {\"enabled\": false}");
        };
        let sent = match self.shared.set_node_bluetooth(serial, switch.enabled) {
            Ok(sent) => sent,
            Err(refused) => return refusable(Err(refused), 200),
        };
        info!(
            "window: node {serial}: Bluetooth {}{}",
            if switch.enabled { "on" } else { "off" },
            if sent { "" } else { " when it connects" }
        );
        let config = self.shared.config();
        let bluetooth = self.shared.model().node_bluetooth_json(serial, &config);
        ok(&json!({
            "bluetooth": bluetooth,
            "applies": if sent { "now" } else { "conn" },
        }))
    }

    pub(super) fn node_settings(&self, serial: &str, body: &[u8]) -> Answer {
        let change: NodeChange = match serde_json::from_slice(body) {
            Ok(change) => change,
            Err(e) => return error(400, &format!("not a valid change: {e}")),
        };
        if change == NodeChange::default() {
            return error(400, "nothing to change");
        }
        refusable(self.shared.change_node(serial, &change), 200)
    }

    pub(super) fn send_wifi(&self, serial: &str, message: Message, what: &str) -> Answer {
        match self.shared.send_wifi_setup(serial, message) {
            Ok(()) => {
                info!("window: asked node {serial} to {what}");
                json_answer(202, &json!({ "sent": true }))
            }
            Err(e) => error(409, &e.to_string()),
        }
    }
}
