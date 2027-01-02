//! Waking a sleeping Switch 2 (`protocol/tunnel.md` §24): the node plugged
//! into it may have no power then, so every other node sends the call one of
//! its own controllers would.
//!
//! A node hears that call when a controller paired with the Switch has a
//! button pressed; the window offers it (a node's `switch2_heard`), and
//! `POST /api/v1/nodes/<serial>/settings` `{"console_wake"}` keeps it for the
//! node plugged into that Switch. `POST /api/v1/switch2-wake` `{"node"}` wakes
//! it, and so does HOME or + on a controller set to play there.

// =============================================================================
// Imports
// =============================================================================

pub use blueteeth_config::console_wake::ConsoleWake;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use log::{debug, info, warn};
use serde_json::{json, Value};

use super::pairing::{refused, Refused};
use super::Shared;
use crate::hex;
use crate::tunnel::message::{Message, Switch2Call};

// =============================================================================
// Constants
// =============================================================================

/// The first node firmware that can.
pub const WAKE_FIRMWARE: [u8; 3] = [0, 22, 0];

/// How long a call that was heard is offered.
const OFFERED: Duration = Duration::from_secs(60);

/// Buttons wake a console no more often: nodes send for 3 s, and it takes some
/// to start.
const AGAIN_AFTER: Duration = Duration::from_secs(8);

// =============================================================================
// Types
// =============================================================================

/// A call a node heard last.
#[derive(Debug, Clone)]
pub struct Heard {
    call: Switch2Call,
    rssi: i8,
    at: Instant,
}

/// When a button last woke each console, by its node's serial.
#[derive(Debug, Default)]
pub struct Woken(Mutex<HashMap<String, Instant>>);

// =============================================================================
// Public API
// =============================================================================

impl Heard {
    /// For the window, while it's offered.
    #[must_use]
    pub fn json(&self, now: Instant) -> Option<Value> {
        let ago = now.saturating_duration_since(self.at);
        (ago < OFFERED).then(|| {
            json!({
                "controller": hex::address_text(&self.call.controller),
                "product": self.call.product,
                "model": model(self.call.product),
                "console": hex::address_text(&self.call.console),
                "rssi": self.rssi,
            })
        })
    }
}

impl Shared {
    /// A node sent `SWITCH2_HEARD`.
    pub fn switch2_heard(&self, serial: &str, call: Switch2Call, rssi: i8) {
        debug!(
            "node {serial}: heard a {} call its Switch",
            model(call.product)
        );
        let heard = Heard {
            call,
            rssi,
            at: Instant::now(),
        };
        if let Some(node) = self.model().nodes.iter_mut().find(|n| n.serial == serial) {
            node.switch2_heard = Some(heard);
        }
    }

    /// A node sent `SWITCH2_WAKE_DONE`.
    pub fn switch2_wake_done(&self, serial: &str, status: u8) {
        match status {
            0 => info!("node {serial}: sent the wake-up for the Switch 2"),
            1 => debug!("node {serial}: no wake-up sent, its Bluetooth is off"),
            2 => info!("node {serial}: no wake-up sent, it was busy connecting"),
            _ => warn!("node {serial}: no wake-up sent, its radio refused"),
        }
    }

    /// `POST /api/v1/switch2-wake`. Answers how many nodes here send it, and
    /// how many other servers were asked to.
    ///
    /// # Errors
    /// [`Refused`]: 409 when it isn't set up, or nothing could send it.
    pub fn wake_switch2_asked(&self, body: &Value, passed_on: bool) -> Result<Value, Refused> {
        let serial = body["node"].as_str().unwrap_or_default();
        let wake = self.config().console_wake.get(serial).cloned();
        let call = wake
            .and_then(|wake| wake.call())
            .ok_or_else(|| refused(409, "Waking this Switch isn't set up"))?;
        let nodes = self.send_wake(call);
        let servers = if passed_on {
            0
        } else {
            self.pass_on_wake(serial)
        };
        if nodes == 0 && servers == 0 && !passed_on {
            return Err(refused(
                409,
                "No node can send it: it needs one with firmware 0.22.0 and Bluetooth on, near the Switch",
            ));
        }
        Ok(json!({ "nodes": nodes, "servers": servers }))
    }

    /// Has the next press wake a console however soon (tests).
    #[doc(hidden)]
    pub fn forget_woken(&self) {
        let mut woken = self.woken.0.lock().unwrap_or_else(PoisonError::into_inner);
        woken.clear();
    }

    /// HOME or + was pressed on a device whose setting is `plays_on`: calls the
    /// receiver of a Bluetooth controller, or wakes the Switch 2 it plays on,
    /// if that sleeps. Never waits.
    pub fn wake_pressed(&self, plays_on: &str) {
        let Some(serial) = crate::console::node_of(plays_on) else {
            return;
        };
        let (ways, way) = {
            let config = self.config();
            let console = config.console_of_ways(serial);
            let all = console.map(|c| c.all().cloned().collect());
            (all, self.console_way(&config, serial))
        };
        self.pads().call(&way, Instant::now());
        // However the console is reached, one of its nodes knows its call.
        let ways: Vec<String> = ways.unwrap_or_else(|| vec![serial.to_owned()]);
        let found = {
            let config = self.config();
            let mut calls = ways.iter().filter_map(|node| {
                let call = config.console_wake.get(node)?.call()?;
                Some((node.clone(), call))
            });
            calls.next()
        };
        let Some((serial, call)) = found else {
            return;
        };
        let serial = serial.as_str();
        let awake = |node: &String| self.console_is_awake(node) == Some(true);
        if self.console_is_awake(serial) != Some(false) || ways.iter().any(awake) {
            return;
        }
        {
            let now = Instant::now();
            let mut woken = self.woken.0.lock().unwrap_or_else(PoisonError::into_inner);
            let before = woken.get(serial);
            if before.is_some_and(|at| now.duration_since(*at) < AGAIN_AFTER) {
                return;
            }
            woken.insert(serial.to_owned(), now);
        }
        info!("node {serial}: HOME or + was pressed, waking its Switch 2");
        self.send_wake(call);
        self.pass_on_wake(serial);
    }
}

// =============================================================================
// Helpers
// =============================================================================

/// What the controller with this product number is.
fn model(product: u16) -> &'static str {
    match product {
        0x2066 => "Joy-Con 2 (R)",
        0x2067 => "Joy-Con 2 (L)",
        0x2069 => "Switch 2 Pro Controller",
        0x2073 => "GameCube controller",
        _ => "Switch 2 controller",
    }
}

impl Shared {
    /// Whether the console of node `serial` is awake, here or on the server
    /// holding that node; `None`: it hasn't said.
    fn console_is_awake(&self, serial: &str) -> Option<bool> {
        for (_, _, status) in self.computers().remote_status() {
            let nodes = status["nodes"].as_array().into_iter().flatten();
            let there = nodes
                .into_iter()
                .find(|n| n["serial"] == serial && n["plugged_in"] == true);
            if let Some(node) = there {
                let console = &node["console"];
                // A server before 0.9.8-dev.50 says only whether it's on.
                return console["awake"].as_bool().or(console["on"].as_bool());
            }
        }
        self.consoles().is_awake(serial)
    }

    /// Every node here that can sends it: which one is near the Switch isn't
    /// known, and one call more does no harm. How many do.
    fn send_wake(&self, call: Switch2Call) -> usize {
        let nodes: Vec<String> = {
            let config = self.config().clone();
            let model = self.model();
            let can = model.nodes.iter().filter(|n| {
                n.plugged_in
                    && n.pad.is_none() // it is a controller itself
                    && n.firmware.is_some_and(|f| f >= WAKE_FIRMWARE)
                    && config.node_bluetooth(&n.serial)
            });
            can.map(|n| n.serial.clone()).collect()
        };
        nodes
            .iter()
            .filter(|serial| self.send_to_node(serial, Message::Switch2Wake(call)))
            .count()
    }

    /// Has the other servers' nodes send it too, without waiting for them.
    /// How many servers are asked.
    fn pass_on_wake(&self, serial: &str) -> usize {
        let body = json!({ "node": serial }).to_string().into_bytes();
        let servers = self.computers().remote_status();
        let count = servers.len();
        for (id, name, _) in servers {
            let computers = Arc::clone(self.computers());
            let body = body.clone();
            let asking =
                thread::Builder::new().name("wake".into()).spawn(move || {
                    match computers.forward_request(&id, "POST", "/api/v1/switch2-wake", &body) {
                        Ok((200, _)) => {}
                        Ok((status, _)) => debug!("{name}: didn't pass the wake-up on ({status})"),
                        Err(why) => debug!("{name}: didn't pass the wake-up on: {why}"),
                    }
                });
            if let Err(e) = asking {
                warn!("can't ask another server to wake the Switch 2: {e}");
            }
        }
        count
    }
}
