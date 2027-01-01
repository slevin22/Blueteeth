//! Nodes that are Bluetooth controllers (`docs/bt-console-plan.md`,
//! `protocol/tunnel.md` §27): which are connected, how each is with its
//! receiver, and a device that one passes on as it is.
//!
//! What a converted player holds goes another way: [`crate::console`], as to
//! a node plugged into a console.

// =============================================================================
// Imports
// =============================================================================

use std::collections::HashMap;
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use log::{debug, warn};

use crate::hid_report::{page, InputMap};
use crate::profile::{xbox360_option, Xbox360Option};
use crate::quick_switch::release_reports;
use crate::tunnel::message::{
    DevConnected, IdSource, Message, PadDevice, PadIdentity, PadLink, PadSet, MAX_PAD_DESCRIPTOR,
    MAX_PAD_NAME, MAX_PAD_NEUTRAL, MAX_PAD_REPORT, PAD_ANSWER,
};
use crate::xbox360::State;

// =============================================================================
// Constants
// =============================================================================

/// A node calls its receiver for 10 s when told to; it's told no sooner again.
const CALL_AGAIN: Duration = Duration::from_secs(10);
/// A stick this near its centre (of 32767) isn't held.
const STICK_STILL: u16 = 8000;
/// A trigger pulled less than this (of 255) isn't held.
const TRIGGER_STILL: u8 = 16;

/// Classes of device: a peripheral, and which.
#[rustfmt::skip]
mod class {
    pub const OTHER    : u32 = 0x00_2500;
    pub const GAMEPAD  : u32 = 0x00_2508;
    pub const REMOTE   : u32 = 0x00_250C;
    pub const KEYBOARD : u32 = 0x00_2540;
    pub const MOUSE    : u32 = 0x00_2580;
}

/// pid.codes' test IDs, for a device that doesn't say its own.
const NO_IDS: (u8, u16, u16) = (2, 0x1209, 0x0001);

// =============================================================================
// Types
// =============================================================================

/// What a receiver says to the device passed on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    /// An output (2) or feature (3) report for it.
    Report(u8, Vec<u8>),
    /// It wants the report of this type with this ID.
    Ask(u8, u8),
}

/// Hands the device what its receiver says.
pub type Hear = Arc<dyn Fn(Said) + Send + Sync>;

#[derive(Default)]
struct Pad {
    /// To the node, while it's connected.
    outputs: Option<mpsc::Sender<Message>>,
    link: Option<PadLink>,
    /// What it was last told it is.
    told: Option<PadIdentity>,
    called: Option<Instant>,
    /// The device it passes on, by number, while that is there.
    player: Option<(u64, Hear)>,
    players: u64,
}

/// The nodes that are Bluetooth controllers.
#[derive(Clone, Default)]
pub struct Pads(Arc<Mutex<HashMap<String, Pad>>>);

/// A device that a node passes on as it is, until it's dropped: then it lets
/// go of everything.
pub struct PassedOn {
    pads: Pads,
    serial: String,
    number: u64,
    /// The last report in which nothing was held, or what lets go of a
    /// keyboard or mouse.
    still: Vec<Vec<u8>>,
}

// =============================================================================
// Helpers
// =============================================================================

fn lock(pads: &Pads) -> MutexGuard<'_, HashMap<String, Pad>> {
    pads.0.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Pad {
    fn send(&self, message: Message) -> bool {
        let to = self.outputs.as_ref();
        to.is_some_and(|to| to.send(message).is_ok())
    }
}

/// The class of device a receiver expects of `dev`. The node doesn't say what
/// the device's own was.
fn class_of(dev: &DevConnected) -> u32 {
    if xbox360_option(dev) != Xbox360Option::NotApplicable {
        return class::GAMEPAD;
    }
    let map = InputMap::parse(&dev.descriptor).unwrap_or_default();
    let has = |usage_page, usage| map.applications.contains(&(usage_page, usage));
    let pointer = has(page::GENERIC_DESKTOP, 0x01) || has(page::GENERIC_DESKTOP, 0x02);
    if has(page::GENERIC_DESKTOP, 0x04) || has(page::GENERIC_DESKTOP, 0x05) {
        class::GAMEPAD
    } else if has(page::GENERIC_DESKTOP, 0x06) {
        class::KEYBOARD | if pointer { class::MOUSE } else { 0 }
    } else if pointer {
        class::MOUSE
    } else if has(page::CONSUMER, 0x01) {
        class::REMOTE
    } else {
        class::OTHER
    }
}

/// As much of `name` as a node takes.
fn short(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars().filter(|c| !c.is_control()) {
        if out.len() + c.len_utf8() > MAX_PAD_NAME {
            break;
        }
        out.push(c);
    }
    if out.is_empty() {
        out.push_str("Bluetooth device");
    }
    out
}

// =============================================================================
// Public API
// =============================================================================

/// What `dev` is to a receiver when it's passed on as it is. `None`: its
/// descriptor is too long for a node, or it has none.
#[must_use]
pub fn identity_of(dev: &DevConnected) -> Option<PadDevice> {
    if dev.descriptor.is_empty() || dev.descriptor.len() > MAX_PAD_DESCRIPTOR {
        return None;
    }
    let (id_source, vendor_id, product_id) = match dev.id_source {
        IdSource::BluetoothSig => (1, dev.vendor_id, dev.product_id),
        IdSource::UsbIf => (2, dev.vendor_id, dev.product_id),
        IdSource::Unknown | IdSource::Other(_) => NO_IDS,
    };
    Some(PadDevice {
        class: class_of(dev),
        id_source,
        vendor_id,
        product_id,
        version: dev.version,
        name: short(&dev.name),
        neutral: Vec::new(),
        descriptor: dev.descriptor.clone(),
    })
}

/// Whether nothing is held on a controller.
#[must_use]
pub fn is_still(state: &State) -> bool {
    let sticks = [state.left_x, state.left_y, state.right_x, state.right_y];
    state.buttons == 0
        && state.left_trigger < TRIGGER_STILL
        && state.right_trigger < TRIGGER_STILL
        && sticks.iter().all(|at| at.unsigned_abs() < STICK_STILL)
}

impl Pads {
    /// Node `serial` is connected, whatever it is.
    pub fn attached(&self, serial: &str, outputs: mpsc::Sender<Message>) {
        let mut pads = lock(self);
        let pad = pads.entry(serial.to_owned()).or_default();
        pad.outputs = Some(outputs);
        (pad.link, pad.told, pad.called) = (None, None, None);
    }

    /// It isn't any more.
    pub fn detached(&self, serial: &str) {
        if let Some(pad) = lock(self).get_mut(serial) {
            (pad.outputs, pad.link, pad.told) = (None, None, None);
        }
    }

    /// Node `serial` is a Bluetooth controller: tells it that it's `identity`,
    /// if it hasn't been told.
    pub fn is(&self, serial: &str, identity: &PadIdentity) {
        let mut pads = lock(self);
        let Some(pad) = pads.get_mut(serial) else {
            return;
        };
        if pad.told.as_ref() != Some(identity) && pad.send(Message::PadIdentity(identity.clone())) {
            pad.told = Some(identity.clone());
        }
    }

    /// Node `serial` said how it is with its receiver. Whether that's new.
    /// One that doesn't know what it is has to be told ([`Self::is`]) again.
    pub fn status(&self, serial: &str, link: PadLink) -> bool {
        let mut pads = lock(self);
        let pad = pads.entry(serial.to_owned()).or_default();
        if link == PadLink::Unknown {
            pad.told = None;
        }
        pad.link.replace(link) != Some(link)
    }

    /// How it is, once it has said.
    #[must_use]
    pub fn link(&self, serial: &str) -> Option<PadLink> {
        lock(self).get(serial).and_then(|pad| pad.link)
    }

    /// Somebody plays on node `serial`: has it call its receiver, if that is
    /// away.
    pub fn call(&self, serial: &str, now: Instant) {
        let mut pads = lock(self);
        let Some(pad) = pads.get_mut(serial) else {
            return;
        };
        let lately = |at: Instant| now.saturating_duration_since(at) < CALL_AGAIN;
        if pad.link != Some(PadLink::Away) || pad.called.is_some_and(lately) {
            return;
        }
        if pad.send(Message::PadSet(PadSet::Call)) {
            pad.called = Some(now);
        }
    }

    /// `dev` is passed on by node `serial` from now on, in place of any other.
    #[must_use]
    pub fn play(&self, serial: &str, dev: &DevConnected, hear: Hear) -> PassedOn {
        let mut pads = lock(self);
        let pad = pads.entry(serial.to_owned()).or_default();
        pad.players += 1;
        pad.player = Some((pad.players, hear));
        PassedOn {
            pads: self.clone(),
            serial: serial.to_owned(),
            number: pad.players,
            still: release_reports(&dev.descriptor),
        }
    }

    /// What the receiver of node `serial` says to its device. One that isn't
    /// there has no answer.
    pub fn said(&self, serial: &str, said: Said) {
        let mut pads = lock(self);
        let Some(pad) = pads.get_mut(serial) else {
            return;
        };
        let hear = pad.player.as_ref().map(|(_, hear)| hear.clone());
        match (hear, said) {
            (Some(hear), said) => {
                drop(pads);
                hear(said);
            }
            (None, Said::Ask(report_type, _)) => {
                pad.send(Message::PadReport {
                    report_type: report_type | PAD_ANSWER,
                    report: Vec::new(),
                });
            }
            (None, Said::Report(..)) => debug!("node {serial}: nobody hears its receiver"),
        }
    }
}

impl PassedOn {
    /// Whether it's on node `serial`.
    #[must_use]
    pub fn is(&self, serial: &str) -> bool {
        self.serial == serial
    }

    fn send(&self, report_type: u8, report: &[u8]) {
        if report.len() > MAX_PAD_REPORT {
            warn!(
                "node {}: a report of {} bytes is too long to pass on",
                self.serial,
                report.len()
            );
            return;
        }
        let pads = lock(&self.pads);
        let Some(pad) = pads.get(&self.serial) else {
            return;
        };
        if pad.player.as_ref().is_some_and(|(n, _)| *n == self.number) {
            pad.send(Message::PadReport {
                report_type,
                report: report.to_vec(),
            });
        }
    }

    /// An input report of the device. `still`: nothing is held in it.
    pub fn input(&mut self, report: &[u8], still: bool) {
        if report.is_empty() {
            return;
        }
        if still && report.len() <= MAX_PAD_NEUTRAL {
            self.still = vec![report.to_vec()];
        }
        self.send(1, report);
    }

    /// Nothing is held on it any more.
    pub fn let_go(&self) {
        for report in &self.still {
            self.send(1, report);
        }
    }

    /// The device's answer to [`Said::Ask`]; empty: it has no such report.
    pub fn answer(&self, report_type: u8, report: &[u8]) {
        self.send(report_type | PAD_ANSWER, report);
    }
}

impl Drop for PassedOn {
    fn drop(&mut self) {
        self.let_go();
        if let Some(pad) = lock(&self.pads).get_mut(&self.serial) {
            pad.player = pad.player.take().filter(|(n, _)| *n != self.number);
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::tunnel::message::Transport;

    /// A mouse of one byte of buttons.
    fn mouse() -> DevConnected {
        DevConnected {
            dev: 1,
            transport: Transport::Le,
            address_type: 0,
            address: [1; 6],
            id_source: IdSource::Unknown,
            vendor_id: 0,
            product_id: 0,
            version: 0,
            name: String::new(),
            descriptor: vec![
                0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x05, 0x09, 0x19, 0x01, 0x29, 0x08, 0x15, 0x00,
                0x25, 0x01, 0x75, 0x01, 0x95, 0x08, 0x81, 0x02, 0xC0,
            ],
        }
    }

    fn report(report_type: u8, report: &[u8]) -> Message {
        Message::PadReport {
            report_type,
            report: report.to_vec(),
        }
    }

    #[test]
    fn a_device_is_passed_on_both_ways_and_lets_go() {
        let (pads, (tx, rx)) = (Pads::default(), mpsc::channel());
        pads.attached("A", tx);
        pads.said("A", Said::Ask(3, 5));
        assert_eq!(rx.try_recv().unwrap(), report(3 | PAD_ANSWER, &[]));

        let (heard, hears) = mpsc::channel();
        let hear: Hear = Arc::new(move |said| heard.send(said).unwrap());
        let mut playing = pads.play("A", &mouse(), hear.clone());
        playing.input(&[1], false);
        pads.said("A", Said::Report(2, vec![9]));
        assert_eq!(hears.try_recv().unwrap(), Said::Report(2, vec![9]));
        playing.answer(3, &[5, 6]);
        drop(playing);
        let got: Vec<_> = rx.try_iter().collect();
        let all = [report(1, &[1]), report(0x13, &[5, 6]), report(1, &[0])];
        assert_eq!(got, all);

        // Another takes its place: the first says nothing more, going neither.
        let mut first = pads.play("A", &mouse(), hear.clone());
        let second = pads.play("A", &mouse(), hear);
        first.input(&[1], false);
        drop(first);
        assert!(rx.try_recv().is_err());
        drop(second);
        assert_eq!(rx.try_iter().count(), 1);
    }

    #[test]
    fn a_receiver_is_called_only_when_it_is_away() {
        let (pads, (tx, rx)) = (Pads::default(), mpsc::channel());
        let now = Instant::now();
        pads.attached("A", tx);
        pads.call("A", now);
        assert!(pads.status("A", PadLink::Away) && !pads.status("A", PadLink::Away));
        pads.call("A", now);
        pads.call("A", now);
        assert_eq!(rx.try_iter().count(), 1);
        pads.call("A", now + CALL_AGAIN);
        pads.status("A", PadLink::Connected);
        pads.call("A", now + CALL_AGAIN * 3);
        assert_eq!(rx.try_iter().count(), 1);
    }

    #[test]
    fn a_node_is_told_what_it_is_once_per_connection() {
        let (pads, (tx, rx)) = (Pads::default(), mpsc::channel());
        pads.is("A", &PadIdentity::Converted); // not connected
        pads.attached("A", tx.clone());
        pads.is("A", &PadIdentity::Converted);
        pads.is("A", &PadIdentity::Converted);
        assert_eq!(rx.try_iter().count(), 1);
        pads.attached("A", tx);
        pads.is("A", &PadIdentity::Converted);
        assert_eq!(rx.try_iter().count(), 1);
    }

    #[test]
    fn what_a_receiver_is_told_of_a_device() {
        let device = identity_of(&mouse()).unwrap();
        assert_eq!(device.class, class::MOUSE);
        assert_eq!((device.vendor_id, device.name.len()), (0x1209, 16));
        let long = DevConnected {
            descriptor: vec![0; MAX_PAD_DESCRIPTOR + 1],
            ..mouse()
        };
        assert!(identity_of(&long).is_none());
        let pushed = State {
            left_x: 20_000,
            ..State::default()
        };
        assert!(is_still(&State::default()) && !is_still(&pushed));
    }
}
