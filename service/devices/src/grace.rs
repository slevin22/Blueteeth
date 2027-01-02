//! Keeping a device's virtual USB device through a short gap
//! (docs/room-choosing.md, "Weak-link handoff"): when a device is handed off,
//! or drops unexpectedly (its node's Wi-Fi link lost included), its virtual
//! device stays attached for the grace period (`roaming.grace_s`, default
//! 5 s), sending a neutral report so nothing stays held. If the same device connects again on any node within
//! it, the service carries on with the same virtual device: Windows and
//! games see a pause, not an unplug. Otherwise it's unplugged as before.
//!
//! - [`GraceBook`]: the parked devices by address, and which have run out.
//! - [`Relay`]: where a presented device's output (rumble, LEDs) goes. It is
//!   built once per virtual device, so a device that comes back on another
//!   node (another channel, another device index) needs only a new target.
//! - [`should_park`]: which disconnects get the grace period.

// =============================================================================
// Imports
// =============================================================================

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::tunnel::message::Message;

// =============================================================================
// Types
// =============================================================================

/// Devices parked for their grace period, by Bluetooth address.
#[derive(Debug)]
pub struct GraceBook<T> {
    parked: BTreeMap<[u8; 6], (T, Instant)>,
}

/// A node's channel and the device's index there.
type Target = Option<(Sender<Message>, u8)>;

/// Where a presented device's output goes: a node's channel and the
/// device's index there, or nowhere while it's away.
#[derive(Debug, Clone)]
pub struct Relay {
    target: Arc<Mutex<Target>>,
    input: Sender<Message>,
}

// =============================================================================
// Public API
// =============================================================================

impl<T> Default for GraceBook<T> {
    fn default() -> Self {
        Self {
            parked: BTreeMap::new(),
        }
    }
}

impl<T> GraceBook<T> {
    /// Parks a device until `until`. Gives back one already parked under the
    /// same address (to be released).
    pub fn park(&mut self, address: [u8; 6], item: T, until: Instant) -> Option<T> {
        self.parked
            .insert(address, (item, until))
            .map(|(old, _)| old)
    }

    /// The device parked under `address`, taken back (it reconnected).
    pub fn take(&mut self, address: &[u8; 6]) -> Option<T> {
        self.parked.remove(address).map(|(item, _)| item)
    }

    /// The devices whose grace period is over at `now`, taken out.
    pub fn expired(&mut self, now: Instant) -> Vec<([u8; 6], T)> {
        let due: Vec<[u8; 6]> = self
            .parked
            .iter()
            .filter(|(_, (_, until))| *until <= now)
            .map(|(address, _)| *address)
            .collect();
        due.into_iter()
            .filter_map(|address| self.take(&address).map(|item| (address, item)))
            .collect()
    }

    /// How many are parked.
    #[must_use]
    pub fn len(&self) -> usize {
        self.parked.len()
    }

    /// Whether none are.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.parked.is_empty()
    }
}

impl Relay {
    /// A relay to `outputs` for device index `dev`. Its thread forwards
    /// until every sender ([`Self::sender`]) and the relay itself are gone.
    #[must_use]
    pub fn new(outputs: Sender<Message>, dev: u8) -> Self {
        let target = Arc::new(Mutex::new(Some((outputs, dev))));
        let (input, received) = mpsc::channel::<Message>();
        let forward = target.clone();
        thread::spawn(move || {
            for message in received {
                let to = forward
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                if let Some((outputs, dev)) = to {
                    let _ = outputs.send(retarget(message, dev));
                }
            }
        });
        Self { target, input }
    }

    /// A sender for the presented device and its converter.
    #[must_use]
    pub fn sender(&self) -> Sender<Message> {
        self.input.clone()
    }

    /// The device is away: its output is dropped until [`Self::retarget`].
    pub fn pause(&self) {
        *self.target.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// The device is back, on `outputs` as index `dev`.
    pub fn retarget(&self, outputs: Sender<Message>, dev: u8) {
        *self.target.lock().unwrap_or_else(PoisonError::into_inner) = Some((outputs, dev));
    }
}

/// HCI disconnect reasons that mean the link was lost rather than ended
/// (Core 5.3, Vol 1, Part F): connection timeout, LMP/LL response timeout,
/// instant passed, unspecified error, MIC failure, failed to be established.
#[must_use]
pub fn unexpected(reason: u8) -> bool {
    matches!(reason, 0x08 | 0x22 | 0x28 | 0x1F | 0x3D | 0x3E)
}

/// Whether a device that disconnected gets the grace period: there is one,
/// its presented device can be held (see
/// [`crate::profile::Converter::can_hold`]), and it was handed off or
/// dropped unexpectedly. A device switched off, or forgotten, goes at once.
#[must_use]
pub fn should_park(grace: Duration, can_hold: bool, handed_off: bool, reason: u8) -> bool {
    !grace.is_zero() && can_hold && (handed_off || unexpected(reason))
}

/// `message` with its device index set to `dev`.
fn retarget(message: Message, dev: u8) -> Message {
    match message {
        Message::OutputReport {
            report_type,
            report,
            ..
        } => Message::OutputReport {
            dev,
            report_type,
            report,
        },
        Message::GetReport {
            request,
            report_type,
            report_id,
            ..
        } => Message::GetReport {
            dev,
            request,
            report_type,
            report_id,
        },
        Message::AudioPlay {
            playing, keep_ms, ..
        } => Message::AudioPlay {
            dev,
            playing,
            keep_ms,
        },
        Message::AudioData {
            number,
            frames,
            data,
            ..
        } => Message::AudioData {
            dev,
            number,
            frames,
            data,
        },
        Message::AudioVolume { volume, .. } => Message::AudioVolume { dev, volume },
        Message::AudioMic { state, .. } => Message::AudioMic { dev, state },
        Message::AudioVoice {
            number,
            damaged,
            data,
            ..
        } => Message::AudioVoice {
            dev,
            number,
            damaged,
            data,
        },
        other => other,
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::profile::{build, Choices};
    use crate::tunnel::message::{DevConnected, IdSource, Transport};

    const PAD: [u8; 6] = [1, 2, 3, 4, 5, 6];

    #[test]
    fn parked_devices_come_back_or_run_out() {
        let t0 = Instant::now();
        let grace = Duration::from_secs(5);
        let mut book = GraceBook::default();
        assert!(book.park(PAD, "pad", t0 + grace).is_none());
        assert!(book.park([9; 6], "other", t0 + grace).is_none());
        assert!(book.expired(t0 + Duration::from_secs(4)).is_empty());
        // Back within the grace period: the same virtual device.
        assert_eq!(book.take(&PAD), Some("pad"));
        assert_eq!(book.take(&PAD), None);
        // Not back: released when it runs out.
        assert_eq!(book.expired(t0 + grace), vec![([9; 6], "other")]);
        assert!(book.is_empty());
        // Parked twice: the first is given back to release.
        book.park(PAD, "a", t0);
        assert_eq!(book.park(PAD, "b", t0), Some("a"));
        assert_eq!(book.len(), 1);
    }

    #[test]
    fn only_handoffs_and_lost_links_are_held() {
        let grace = Duration::from_secs(5);
        assert!(should_park(grace, true, true, 0x16), "handed off");
        assert!(should_park(grace, true, false, 0x08), "timed out");
        assert!(!should_park(grace, true, false, 0x13), "switched off");
        assert!(!should_park(grace, true, false, 0x16), "ended here");
        assert!(!should_park(Duration::ZERO, true, true, 0x08), "grace off");
        assert!(!should_park(grace, false, true, 0x08), "passthrough");
    }

    #[test]
    fn output_follows_the_device_to_its_new_node() {
        let (first, first_rx) = mpsc::channel();
        let relay = Relay::new(first, 3);
        let device = relay.sender();
        let output = |n: u8| Message::OutputReport {
            dev: 0,
            report_type: 2,
            report: vec![n],
        };
        device.send(output(1)).unwrap();
        let got = first_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(got, Message::OutputReport { dev: 3, .. }));
        relay.pause();
        device.send(output(2)).unwrap(); // dropped while away
        thread::sleep(Duration::from_millis(300)); // (the relay's thread runs on its own)
        let (second, second_rx) = mpsc::channel();
        relay.retarget(second, 7);
        device.send(output(3)).unwrap();
        let got = second_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            got,
            Message::OutputReport {
                dev: 7,
                report_type: 2,
                report: vec![3]
            }
        );
        assert!(first_rx.try_recv().is_err());
    }

    #[test]
    fn playstation_neutral_reports_release_everything() {
        let neutral = |product_id| {
            let dev = DevConnected {
                dev: 1,
                transport: Transport::Classic,
                address_type: 0,
                address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1],
                id_source: IdSource::UsbIf,
                vendor_id: 0x054C,
                product_id,
                version: 0x0100,
                name: "Wireless Controller".to_owned(),
                descriptor: vec![0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0xC0],
            };
            let presented = build(&dev, mpsc::channel().0, &Choices::default()).unwrap();
            presented.converter.neutral().unwrap()
        };
        let (ds4, dualsense) = (neutral(0x09CC), neutral(0x0CE6));
        for (endpoint, usb) in [&ds4, &dualsense] {
            assert_eq!(*endpoint, 4);
            assert_eq!(usb.len(), 64);
            assert_eq!(&usb[..5], &[0x01, 0x80, 0x80, 0x80, 0x80], "sticks centred");
        }
        assert_eq!(ds4.1[5], 0x08, "DS4: hat released, no buttons");
        assert_eq!(&ds4.1[6..10], &[0, 0, 0, 0]);
        let dualsense = dualsense.1;
        assert_eq!(&dualsense[5..7], &[0, 0], "DualSense: triggers up");
        assert_eq!(dualsense[8], 0x08, "hat released, no buttons");
        assert_eq!(&dualsense[9..11], &[0, 0]);
    }
}
