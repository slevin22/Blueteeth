//! Capturing Bluetooth connections, for the window's Capture page: every step
//! of each connection on every node (`CAPTURE_STEP`, `protocol/tunnel.md`
//! §11.1), told in plain words, and what came of each attempt.
//!
//! `POST /api/v1/capture` `{"seconds": 600}` starts one afresh (0 stops it);
//! `GET /api/v1/capture?after=<number>&log=<number>` answers the steps and
//! log lines after those. Both take `server=<id>` for another server: the
//! window asks each one. It runs on without a page open, and is kept in
//! memory only, until the next one or a restart.
//!
//! Nodes send no keys, passkeys or input (`firmware/src/bt_steps.c`).

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use log::info;
use serde_json::{json, Value};

use super::logs::line_json;
use super::model::address_text;
use super::time::rfc3339;
use super::Shared;
use crate::tunnel::message::Message;

// =============================================================================
// Constants
// =============================================================================

/// The first node firmware that takes part.
pub const CAPTURE_FIRMWARE: [u8; 3] = [0, 21, 3];

/// The longest a capture runs.
pub const MAX_SECONDS: u16 = 3600;

/// Steps and attempts kept, the newest.
const MAX_STEPS: usize = 4000;
const MAX_ATTEMPTS: usize = 200;

/// An answered call has connected or failed by then.
const FINISHES_WITHIN: u64 = 8000;

const EVENT: u8 = 1;
const COMMAND: u8 = 2;
const SIGNAL_IN: u8 = 3;
const SIGNAL_OUT: u8 = 4;

// =============================================================================
// Types
// =============================================================================

/// One step, as told.
#[derive(Debug, Clone)]
struct Step {
    number: u64,
    at_ms: u64,
    node: String,
    address: Option<String>,
    text: String,
    bad: bool,
    raw: String,
}

/// One connection, from the call on, and what came of it.
#[derive(Debug, Clone, Default)]
struct Attempt {
    node: String,
    address: String,
    at_ms: u64,
    /// The device called the node, or the other way round.
    called: bool,
    le: bool,
    handle: Option<u16>,
    connected_ms: Option<u64>,
    encrypted: bool,
    /// Why its key was refused.
    key: Option<u8>,
    /// It opened its input channel.
    opened: bool,
    /// How it ended.
    ended: Option<String>,
}

#[derive(Debug, Default)]
struct Run {
    /// `None`: nothing captured since the service started.
    started_ms: Option<u64>,
    until_ms: u64,
    count: u64,
    lost: u64,
    steps: VecDeque<Step>,
    attempts: VecDeque<Attempt>,
    /// The device of each connection handle, by node.
    handles: BTreeMap<(String, u16), String>,
}

/// The last capture, running or not.
#[derive(Debug, Default)]
pub struct Capture(Mutex<Run>);

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    fn capture_run(&self) -> MutexGuard<'_, Run> {
        self.capture
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts a capture on every node here, or stops it (`seconds` 0).
    pub fn capture_start(&self, seconds: u16, now: SystemTime) {
        let seconds = seconds.min(MAX_SECONDS);
        let at = epoch_ms(now);
        {
            let mut run = self.capture_run();
            if seconds > 0 {
                *run = Run {
                    started_ms: Some(at),
                    until_ms: at + u64::from(seconds) * 1000,
                    ..Run::default()
                };
            } else {
                run.until_ms = run.until_ms.min(at);
            }
        }
        if seconds > 0 {
            info!("capture: connections are captured for {seconds} s");
        } else {
            info!("capture: stopped");
        }
        let nodes: Vec<String> = self
            .model()
            .nodes
            .iter()
            .filter(|n| n.plugged_in && n.firmware.is_some_and(|f| f >= CAPTURE_FIRMWARE))
            .map(|n| n.serial.clone())
            .collect();
        for serial in nodes {
            self.send_to_node(&serial, Message::CaptureStart { seconds });
        }
    }

    /// A node connected: it takes part in a capture that runs.
    pub(super) fn capture_hello(&self, serial: &str, firmware: [u8; 3]) {
        let left = self
            .capture_run()
            .until_ms
            .saturating_sub(epoch_ms(SystemTime::now()))
            / 1000;
        if left > 0 && firmware >= CAPTURE_FIRMWARE {
            let seconds = u16::try_from(left).unwrap_or(MAX_SECONDS);
            self.send_to_node(serial, Message::CaptureStart { seconds });
        }
    }

    /// A node sent `CAPTURE_STEP`.
    pub fn capture_step(&self, serial: &str, ago_ms: u16, lost: u8, kind: u8, bytes: &[u8]) {
        let at_ms = epoch_ms(SystemTime::now()).saturating_sub(ago_ms.into());
        self.capture_run().record(serial, at_ms, lost, kind, bytes);
    }

    /// `GET /api/v1/capture`: the steps after number `after` and the log
    /// lines after `log`.
    #[must_use]
    pub fn capture_json(&self, after: u64, log: u64, now: SystemTime) -> Value {
        let nodes: Vec<Value> = self
            .model()
            .nodes
            .iter()
            .map(|n| {
                json!({
                    "serial": n.serial,
                    "connected": n.plugged_in,
                    "takes_part": n.firmware.is_some_and(|f| f >= CAPTURE_FIRMWARE),
                })
            })
            .collect();
        let (mut answer, started) = {
            let run = self.capture_run();
            (run.json(after, epoch_ms(now)), run.started_ms)
        };
        answer["nodes"] = json!(nodes);
        let config = self.config().clone();
        let since = started.map(|ms| rfc3339(UNIX_EPOCH + Duration::from_millis(ms)));
        // A number from before a restart is past the end: from the start.
        let log = if log > self.logs.last_seq() { 0 } else { log };
        let lines: Vec<Value> = since.map_or_else(Vec::new, |since| {
            self.logs
                .after(log)
                .iter()
                .filter(|l| l.time >= since)
                .map(|l| line_json(l, &config))
                .collect()
        });
        answer["log"] = json!(lines);
        answer["log_last"] = json!(self.logs.last_seq());
        answer
    }
}

// =============================================================================
// Helpers: keeping
// =============================================================================

impl Run {
    fn record(&mut self, node: &str, at_ms: u64, lost: u8, kind: u8, bytes: &[u8]) {
        if self.started_ms.is_none() {
            return; // from a capture before the service's restart
        }
        self.lost += u64::from(lost);
        let Some(told) = self.tell(node, kind, bytes) else {
            return;
        };
        self.follow(node, at_ms, kind, bytes, told.address.as_deref());
        self.count += 1;
        if self.steps.len() >= MAX_STEPS {
            self.steps.pop_front();
        }
        self.steps.push_back(Step {
            number: self.count,
            at_ms,
            node: node.to_owned(),
            address: told.address,
            text: told.text,
            bad: told.bad,
            raw: format!("{kind}:{}", crate::hex::encode(bytes)),
        });
    }

    fn json(&self, after: u64, now_ms: u64) -> Value {
        let after = if after > self.count { 0 } else { after };
        let steps: Vec<Value> = self
            .steps
            .iter()
            .filter(|s| s.number > after)
            .map(|s| {
                json!({ "number": s.number, "at_ms": s.at_ms, "node": s.node,
                    "address": s.address, "text": s.text, "bad": s.bad, "raw": s.raw })
            })
            .collect();
        let attempts: Vec<Value> = self
            .attempts
            .iter()
            .map(|a| {
                let (outcome, good) = a.outcome(now_ms);
                json!({ "node": a.node, "address": a.address, "at_ms": a.at_ms,
                    "called": a.called, "le": a.le, "outcome": outcome, "good": good })
            })
            .collect();
        json!({
            "started_ms": self.started_ms,
            "until_ms": self.until_ms,
            "running": self.started_ms.is_some() && now_ms < self.until_ms,
            "left_ms": self.until_ms.saturating_sub(now_ms),
            "last": self.count,
            "lost": self.lost,
            "steps": steps,
            "attempts": attempts,
        })
    }

    fn address_of(&self, node: &str, handle: u16) -> Option<String> {
        self.handles.get(&(node.to_owned(), handle)).cloned()
    }

    /// The newest attempt of a device on a node that hasn't ended.
    fn open(&mut self, node: &str, address: &str) -> Option<&mut Attempt> {
        self.attempts
            .iter_mut()
            .rev()
            .find(|a| a.node == node && a.address == address && a.ended.is_none())
    }

    fn begin(&mut self, node: &str, address: &str, at_ms: u64, called: bool, le: bool) {
        // One that never got an answer, and the device tries again.
        if let Some(before) = self.open(node, address) {
            before.ended = Some("nothing came of it, and another followed".into());
        }
        if self.attempts.len() >= MAX_ATTEMPTS {
            self.attempts.pop_front();
        }
        self.attempts.push_back(Attempt {
            node: node.to_owned(),
            address: address.to_owned(),
            at_ms,
            called,
            le,
            ..Attempt::default()
        });
    }

    /// Keeps the attempts up with a step about `address`.
    fn follow(&mut self, node: &str, at_ms: u64, kind: u8, b: &[u8], address: Option<&str>) {
        let Some(address) = address else { return };
        match (kind, b) {
            (EVENT, [0x04, ..]) => self.begin(node, address, at_ms, true, false),
            (COMMAND, [0x05, 0x04, ..]) => self.begin(node, address, at_ms, false, false),
            (COMMAND, [0x0A, 0x04, _, _, _, _, _, _, _, why, ..]) => {
                if let Some(a) = self.open(node, address) {
                    a.ended = Some(format!("the node refused it: {}", reason(*why)));
                }
            }
            (EVENT, [0x03, _, status, h0, h1, ..]) => {
                if self.open(node, address).is_none() {
                    self.begin(node, address, at_ms, true, false);
                }
                self.connected(node, address, at_ms, *status, handle(*h0, *h1));
            }
            (EVENT, [0x3E, _, 0x01 | 0x0A | 0x29, status, h0, h1, ..]) => {
                self.begin(node, address, at_ms, false, true);
                self.connected(node, address, at_ms, *status, handle(*h0, *h1));
            }
            (EVENT, [0x06, _, status, ..]) if *status != 0 => {
                if let Some(a) = self.open(node, address) {
                    a.key = Some(*status);
                }
            }
            (EVENT, [0x08 | 0x59, _, 0, _, _, on, ..]) if *on != 0 => {
                if let Some(a) = self.open(node, address) {
                    a.encrypted = true;
                }
            }
            // A channel opened: the second of HID's two carries the input.
            (SIGNAL_IN | SIGNAL_OUT, [_, _, 0x02, _, _, _, 0x13, 0, ..]) => {
                if let Some(a) = self.open(node, address) {
                    a.opened = true;
                }
            }
            (EVENT, [0x05, _, 0, h0, h1, why, ..]) => {
                self.handles.remove(&(node.to_owned(), handle(*h0, *h1)));
                if let Some(a) = self.open(node, address) {
                    a.end(at_ms, *why);
                }
            }
            _ => {}
        }
    }

    fn connected(&mut self, node: &str, address: &str, at_ms: u64, status: u8, handle: u16) {
        if status == 0 {
            self.handles
                .insert((node.to_owned(), handle), address.to_owned());
        }
        if let Some(a) = self.open(node, address) {
            if status == 0 {
                a.connected_ms = Some(at_ms);
                a.handle = Some(handle);
            } else {
                a.ended = Some(format!("the connection failed: {}", reason(status)));
            }
        }
    }
}

impl Attempt {
    fn end(&mut self, at_ms: u64, why: u8) {
        let lasted = at_ms.saturating_sub(self.connected_ms.unwrap_or(self.at_ms));
        let lasted = format!("{}.{} s", lasted / 1000, lasted % 1000 / 100);
        let why = reason(why);
        self.ended = Some(if let Some(key) = self.key {
            format!(
                "its key was refused ({}); ended after {lasted}: {why}",
                reason(key)
            )
        } else if self.opened || (self.le && self.encrypted) {
            format!("connected for {lasted}, then ended: {why}")
        } else if self.encrypted {
            format!("encrypted, but it never opened its input channel; ended after {lasted}: {why}")
        } else {
            format!("the link came up but was never encrypted; ended after {lasted}: {why}")
        });
    }

    /// What came of it, and whether that is fine (`None`: not known yet).
    fn outcome(&self, now_ms: u64) -> (String, Option<bool>) {
        let works = self.opened || (self.le && self.encrypted);
        if let Some(ended) = &self.ended {
            return (ended.clone(), Some(works && self.key.is_none()));
        }
        if works {
            return ("connected".into(), Some(true));
        }
        let late = now_ms.saturating_sub(self.at_ms) > FINISHES_WITHIN;
        let what = match (self.connected_ms.is_some(), late) {
            (false, false) => "connecting",
            (false, true) => "answered, but the adapter never finished the connection",
            (true, false) => "the link is up; not ready yet",
            (true, true) => "the link is up, but it never opened its input channel",
        };
        (what.into(), late.then_some(false))
    }
}

// =============================================================================
// Helpers: telling
// =============================================================================

struct Told {
    address: Option<String>,
    text: String,
    bad: bool,
}

impl Run {
    /// A step in words; `None` for one that isn't known here.
    fn tell(&self, node: &str, kind: u8, b: &[u8]) -> Option<Told> {
        let about = |h0: &u8, h1: &u8| self.address_of(node, handle(*h0, *h1));
        let told =
            |address: Option<String>, text: String, bad: bool| Some(Told { address, text, bad });
        let result = |good: &str, failed: &str, status: u8| {
            if status == 0 {
                good.to_owned()
            } else {
                format!("{failed}: {}", reason(status))
            }
        };
        match (kind, b) {
            (EVENT, [0x03, _, status, _, _, rest @ ..]) => told(
                address(rest),
                result("Link up", "Connection failed", *status),
                *status != 0,
            ),
            (EVENT, [0x04, _, rest @ ..]) => {
                told(address(rest), "The device calls this node".into(), false)
            }
            (EVENT, [0x05, _, _, h0, h1, why, ..]) => told(
                about(h0, h1),
                format!("Link ended: {}", reason(*why)),
                false,
            ),
            (EVENT, [0x06, _, status, h0, h1, ..]) => told(
                about(h0, h1),
                result("Its key was accepted", "Its key was refused", *status),
                *status != 0,
            ),
            (EVENT, [0x08 | 0x59, _, status, h0, h1, on, ..]) => told(
                about(h0, h1),
                result(
                    if *on == 0 {
                        "Encryption off"
                    } else {
                        "Encrypted"
                    },
                    "Encryption failed",
                    *status,
                ),
                *status != 0,
            ),
            (EVENT, [0x0F, _, status, _, o0, o1, ..] | [0x0E, _, _, o0, o1, status, ..]) => told(
                None,
                format!(
                    "The adapter refused “{}”: {}",
                    command_name(u16::from_le_bytes([*o0, *o1])),
                    reason(*status)
                ),
                true,
            ),
            (EVENT, [0x12, _, status, rest @ ..]) => {
                let role = if rest.get(6) == Some(&0) {
                    "The node is central now"
                } else {
                    "The device is central now"
                };
                told(
                    address(rest),
                    result(role, "Changing roles failed", *status),
                    *status != 0,
                )
            }
            (EVENT, [0x14, _, _, h0, h1, mode, ..]) => told(
                about(h0, h1),
                if *mode == 0 {
                    "Link active"
                } else {
                    "Link saves power"
                }
                .into(),
                false,
            ),
            (EVENT, [0x16, _, rest @ ..]) => {
                told(address(rest), "Asks for a PIN to pair".into(), false)
            }
            (EVENT, [0x17, _, rest @ ..]) => {
                told(address(rest), "The adapter asks for its key".into(), false)
            }
            (EVENT, [0x18, _, rest @ ..]) => told(address(rest), "Made a new key".into(), false),
            (EVENT, [0x31, _, rest @ ..]) => told(address(rest), "Pairing begins".into(), false),
            (EVENT, [0x32, _, rest @ ..]) => told(
                address(rest),
                "The device answers the pairing".into(),
                false,
            ),
            (EVENT, [0x33, _, rest @ ..]) => {
                told(address(rest), "Pairing waits for a yes".into(), false)
            }
            (EVENT, [0x36, _, status, rest @ ..]) => told(
                address(rest),
                result("Paired", "Pairing failed", *status),
                *status != 0,
            ),
            // How a node changes which LE devices it waits for: nothing failed.
            (EVENT, [0x3E, _, 0x01 | 0x0A | 0x29, 0x02, ..]) => told(
                None,
                "The node stopped waiting for LE devices".into(),
                false,
            ),
            (EVENT, [0x3E, _, 0x01 | 0x0A | 0x29, status, _, _, _, _, rest @ ..]) => told(
                address(rest),
                result("LE link up", "LE connection failed", *status),
                *status != 0,
            ),
            (EVENT, [0x3E, _, 0x03, status, h0, h1, ..]) => told(
                about(h0, h1),
                result(
                    "LE timing changed",
                    "Changing the LE timing failed",
                    *status,
                ),
                *status != 0,
            ),
            (EVENT, [0x3E, _, 0x05, h0, h1, ..]) => told(
                about(h0, h1),
                "The device asks for the LE key".into(),
                false,
            ),
            (COMMAND, [o0, o1, _, rest @ ..]) => self.tell_command(node, [*o0, *o1], rest),
            (SIGNAL_IN | SIGNAL_OUT, [h0, h1, code, _, _, _, rest @ ..]) => {
                let who = if kind == SIGNAL_IN {
                    "The device"
                } else {
                    "The node"
                };
                let (text, bad) = signal(who, *code, rest)?;
                told(about(h0, h1), text, bad)
            }
            _ => None,
        }
    }

    fn tell_command(&self, node: &str, opcode: [u8; 2], rest: &[u8]) -> Option<Told> {
        let opcode = u16::from_le_bytes(opcode);
        let of_handle = || match rest {
            [h0, h1, ..] => self.address_of(node, handle(*h0, *h1)),
            _ => None,
        };
        let (address, text) = match opcode {
            0x0405 => (address(rest), "The node calls the device".to_owned()),
            0x0406 => (
                of_handle(),
                format!(
                    "The node ends the link: {}",
                    rest.get(2).map_or_else(String::new, |why| reason(*why))
                ),
            ),
            0x0408 => (address(rest), "The node stops calling".to_owned()),
            0x0409 => (
                address(rest),
                if rest.get(6) == Some(&0) {
                    "The node accepts, asking to be central"
                } else {
                    "The node accepts, staying peripheral"
                }
                .to_owned(),
            ),
            0x040A => (address(rest), "The node refuses the call".to_owned()),
            0x040B => (address(rest), "The node gives its stored key".to_owned()),
            0x040C => (address(rest), "The node has no key for it".to_owned()),
            0x0411 => (of_handle(), "The node asks to check the key".to_owned()),
            0x0413 => (of_handle(), "The node asks for encryption".to_owned()),
            0x080B => (address(rest), "The node asks to change roles".to_owned()),
            0x0C1A => (
                None,
                if rest.first().is_some_and(|v| v & 2 != 0) {
                    "Paired Classic devices can call this node"
                } else {
                    "Classic devices can’t call this node"
                }
                .to_owned(),
            ),
            0x200D => (
                rest.get(6..).and_then(self::address),
                "The node connects to an LE device".to_owned(),
            ),
            0x2043 => (
                rest.get(3..).and_then(self::address),
                "The node connects to an LE device".to_owned(),
            ),
            0x200E => (
                None,
                "The node stops connecting to the LE device".to_owned(),
            ),
            0x2019 => (
                of_handle(),
                "The node encrypts with its stored key".to_owned(),
            ),
            0x201A => (of_handle(), "The node gives its LE key".to_owned()),
            0x201B => (of_handle(), "The node has no LE key for it".to_owned()),
            _ => return None,
        };
        Some(Told {
            address,
            text,
            bad: matches!(opcode, 0x040C | 0x201B),
        })
    }
}

/// An L2CAP signal in words, and whether it's a failure.
fn signal(who: &str, code: u8, rest: &[u8]) -> Option<(String, bool)> {
    Some(match (code, rest) {
        (0x01, _) => (format!("{who} didn’t take a request"), true),
        (0x02, [p0, p1, ..]) => {
            let channel = match u16::from_le_bytes([*p0, *p1]) {
                0x01 => "service list".to_owned(),
                0x11 => "control".to_owned(),
                0x13 => "input".to_owned(),
                other => format!("0x{other:02X}"),
            };
            (format!("{who} opens the {channel} channel"), false)
        }
        (0x03, [_, _, _, _, r0, r1, ..]) => match u16::from_le_bytes([*r0, *r1]) {
            0 => (format!("{who} agrees to the channel"), false),
            1 => (format!("{who} has the channel wait"), false),
            2 => (format!("{who} refuses the channel: not known there"), true),
            3 => (format!("{who} refuses the channel: security"), true),
            other => (format!("{who} refuses the channel ({other})"), true),
        },
        (0x04, _) => (format!("{who} sets the channel up"), false),
        (0x05, _) => (format!("{who} answers the channel’s set-up"), false),
        (0x06, _) => (format!("{who} closes a channel"), false),
        (0x07, _) => (format!("{who} confirms a closed channel"), false),
        _ => return None,
    })
}

fn handle(low: u8, high: u8) -> u16 {
    u16::from_le_bytes([low, high]) & 0x0FFF
}

/// The address `bytes` start with, as sent: the last byte first.
fn address(bytes: &[u8]) -> Option<String> {
    let mut address: [u8; 6] = bytes.get(..6)?.try_into().ok()?;
    if address == [0; 6] {
        return None; // no device: an LE connection the node gave up itself
    }
    address.reverse();
    Some(address_text(&address))
}

fn command_name(opcode: u16) -> String {
    match opcode {
        0x0405 => "call the device",
        0x0406 => "end the link",
        0x0409 => "accept the call",
        0x040A => "refuse the call",
        0x0411 => "check the key",
        0x0413 => "encrypt",
        0x080B => "change roles",
        0x0C1A => "let devices call",
        0x200D | 0x2043 => "connect to an LE device",
        0x2019 => "encrypt the LE link",
        other => return format!("command 0x{other:04X}"),
    }
    .to_owned()
}

/// A Bluetooth error code in words (Core 5.3, Vol 1, Part F).
fn reason(code: u8) -> String {
    let words = match code {
        0x00 => "no error",
        0x02 => "no such connection",
        0x04 => "no answer in time (page timeout)",
        0x05 => "the key doesn’t fit",
        0x06 => "the key is missing on one side",
        0x08 => "the device went silent",
        0x09 => "the adapter has too many connections",
        0x0B => "there is a connection already",
        0x0C => "not allowed at this moment",
        0x0D => "no room for another connection",
        0x0E => "refused for security",
        0x0F => "refused: the address isn’t accepted",
        0x10 => "it wasn’t accepted in time",
        0x11 => "the adapter can’t do that",
        0x13 => "the device ended it",
        0x14 => "the device is short of memory",
        0x15 => "the device is switching off",
        0x16 => "this node ended it",
        0x17 => "too many attempts",
        0x18 => "pairing isn’t allowed",
        0x1F => "an error without a reason",
        0x22 => "the device’s radio didn’t answer in time",
        0x23 => "both sides asked at once",
        0x28 => "the moment for a change had passed",
        0x29 => "pairing with this kind of key isn’t possible",
        0x35 => "changing roles failed",
        0x3D => "the encryption didn’t match",
        0x3E => "the connection couldn’t be established",
        _ => "",
    };
    if words.is_empty() {
        format!("0x{code:02X}")
    } else {
        format!("{words} (0x{code:02X})")
    }
}

fn epoch_ms(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const PAD: [u8; 6] = [5, 4, 3, 2, 1, 2]; // 02:01:02:03:04:05, as sent

    fn run() -> Run {
        Run {
            started_ms: Some(0),
            until_ms: 600_000,
            ..Run::default()
        }
    }

    fn with(head: &[u8], tail: &[u8]) -> Vec<u8> {
        [head, &PAD, tail].concat()
    }

    fn outcomes(run: &Run, now: u64) -> Vec<(String, Value)> {
        run.json(0, now)["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| (a["outcome"].as_str().unwrap().to_owned(), a["good"].clone()))
            .collect()
    }

    #[test]
    fn a_call_that_never_finishes_is_told() {
        let mut run = run();
        run.record("N", 1000, 0, EVENT, &with(&[4, 10], &[8, 0x25, 0, 1]));
        run.record("N", 1001, 0, COMMAND, &with(&[9, 4, 7], &[0]));
        assert_eq!(outcomes(&run, 2000), [("connecting".into(), Value::Null)]);
        let (said, good) = outcomes(&run, 20_000).remove(0);
        assert!(said.contains("never finished"), "{said}");
        assert_eq!(good, false);
        let json = run.json(0, 20_000);
        assert_eq!(json["steps"][0]["address"], "02:01:02:03:04:05");
        assert_eq!(
            json["steps"][1]["text"],
            "The node accepts, asking to be central"
        );
        // The device calls once more, and this time it times out.
        run.record("N", 3000, 0, EVENT, &with(&[4, 10], &[8, 0x25, 0, 1]));
        run.record("N", 9000, 0, EVENT, &with(&[3, 11, 4, 0, 0], &[1, 0]));
        let said = outcomes(&run, 20_000);
        assert_eq!(said.len(), 2);
        assert!(said[1].0.contains("page timeout"), "{}", said[1].0);
    }

    #[test]
    fn a_link_is_followed_by_its_handle_to_its_end() {
        let mut run = run();
        run.record("N", 1000, 0, EVENT, &with(&[4, 10], &[8, 0x25, 0, 1]));
        run.record("N", 1100, 0, EVENT, &with(&[3, 11, 0, 0x40, 0], &[1, 0]));
        // The same handle on another node is another device.
        run.record("M", 1100, 0, EVENT, &[5, 4, 0, 0x40, 0, 0x13]);
        run.record("N", 1200, 0, EVENT, &[6, 3, 5, 0x40, 0]);
        run.record("N", 1500, 0, EVENT, &[5, 4, 0, 0x40, 0, 0x13]);
        let said = outcomes(&run, 20_000);
        assert_eq!(said.len(), 1);
        assert!(
            said[0].0.starts_with("its key was refused"),
            "{}",
            said[0].0
        );
        assert!(said[0].0.contains("after 0.4 s: the device ended it"));
        // One that works, until it's switched off.
        run.record("N", 2000, 0, EVENT, &with(&[4, 10], &[8, 0x25, 0, 1]));
        run.record("N", 2100, 0, EVENT, &with(&[3, 11, 0, 0x41, 0], &[1, 0]));
        run.record("N", 2200, 0, EVENT, &[8, 4, 0, 0x41, 0, 1]);
        let open = [0x41, 0, 2, 1, 4, 0, 0x13, 0, 0x41, 0];
        run.record("N", 2300, 0, SIGNAL_IN, &open);
        assert_eq!(outcomes(&run, 20_000)[1], ("connected".into(), true.into()));
        run.record("N", 9100, 0, EVENT, &[5, 4, 0, 0x41, 0, 0x15]);
        let said = outcomes(&run, 20_000).remove(1);
        assert!(said.0.starts_with("connected for 7.0 s"), "{}", said.0);
        assert_eq!(said.1, true);
    }

    #[test]
    fn a_node_that_stops_waiting_is_no_failed_try() {
        let mut run = run();
        let mut given_up = [0; 21];
        given_up[..4].copy_from_slice(&[0x3E, 19, 1, 2]);
        run.record("N", 1, 0, EVENT, &given_up);
        assert!(outcomes(&run, 9).is_empty());
        assert_eq!(run.json(0, 9)["steps"][0]["bad"], false);
        // One that does connect.
        let link = [
            &[0x3E, 19, 1, 0, 0x42, 0, 0, 0][..],
            &PAD,
            &[6, 0, 0, 0, 0x48, 0, 0],
        ]
        .concat();
        run.record("N", 2, 0, EVENT, &link);
        run.record("N", 3, 0, EVENT, &[8, 4, 0, 0x42, 0, 1]);
        assert_eq!(outcomes(&run, 9), [("connected".into(), true.into())]);
    }

    #[test]
    fn steps_cut_short_or_unknown_do_no_harm() {
        let mut run = run();
        for kind in 0..6 {
            for first in 0..=255 {
                for length in 0..12 {
                    let mut bytes = vec![1; length];
                    if let Some(b) = bytes.first_mut() {
                        *b = first;
                    }
                    run.record("N", 1, 0, kind, &bytes);
                }
            }
        }
        assert!(run.steps.len() <= MAX_STEPS && run.attempts.len() <= MAX_ATTEMPTS);
        // A page's number from before a restart: from the start.
        assert!(!run.json(u64::MAX, 2)["steps"]
            .as_array()
            .unwrap()
            .is_empty());
    }
}
