//! The Bluetooth side of one Switch controller (Pro Controller or a
//! Joy-Con): its init, its subcommands and rumble, and what it has told us
//! (research `docs/research/controllers-nintendo.md` §2, §12.4).
//!
//! Every output is a report 0x01 (rumble plus a subcommand) or 0x10 (rumble
//! only). Subcommands go one at a time: the next waits for the 0x21 reply
//! to the last, or for it to time out. Sends are spaced out, as too many too
//! fast can drop the controller's Bluetooth link.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use log::{debug, info, trace, warn};

use super::{ack, report, sub, NEUTRAL_RUMBLE};
use crate::tunnel::message::Message;

// =============================================================================
// Constants
// =============================================================================

/// The least time between two outputs (hid-nintendo waits 60 ms between
/// subcommands over Bluetooth, SDL 30 ms between rumble writes).
const SEND_GAP: Duration = Duration::from_millis(50);
/// How long to wait for a subcommand's reply before trying again.
const REPLY_WAIT: Duration = Duration::from_millis(300);
/// Tries per subcommand.
const TRIES: u8 = 3;
/// SPI reads carry at most this many bytes.
pub const SPI_MAX: u8 = 0x1D;
/// The flash the service reads at connect and answers from: identity,
/// calibration, colours, stick parameters, user calibration (§2.6).
const SPI_CACHED: [(u32, u32); 3] = [(0x6000, 0x6070), (0x6080, 0x60AA), (0x8010, 0x8040)];
/// Offset of the 0x30 report's state (timer to vibrator byte) and its
/// length, and where a 0x21 reply's data starts.
const STATE_LEN: usize = 13;
const REPLY_ACK_AT: usize = 13;
const REPLY_SUB_AT: usize = 14;
const REPLY_DATA_AT: usize = 15;
/// A 0x30 report: header, then 3 IMU frames.
pub const FULL_LEN: usize = 49;
/// Bluetooth outputs are this long, report ID included (SDL pads them so).
const OUTPUT_LEN: usize = 49;
/// Ask again for full reports at most this often if simple ones arrive.
const MODE_RETRY: Duration = Duration::from_secs(1);

// =============================================================================
// Types
// =============================================================================

/// Who asked for a subcommand, so its reply goes to the right place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// The service, at connect. Its reply is kept.
    Init,
    /// The host, already answered locally. Its reply is dropped.
    Host,
    /// The host, waiting for the reply: it is relayed.
    Relay,
}

#[derive(Debug, Clone)]
struct Request {
    sub: u8,
    args: Vec<u8>,
    purpose: Purpose,
    /// Times sent so far.
    tries: u8,
}

#[derive(Debug)]
struct Waiting {
    request: Request,
    sent: Instant,
}

/// What an input report from the controller means.
#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    /// A full 0x30 report: the state and motion.
    Full,
    /// The reply to a host subcommand, to relay.
    Relay(Vec<u8>),
    /// Nothing for the host.
    Nothing,
}

/// One Switch controller's Bluetooth link.
#[derive(Debug)]
pub struct Link {
    /// Tunnel device number.
    pub dev: u8,
    outputs: Sender<Message>,
    counter: u8,
    last_send: Option<Instant>,
    queue: VecDeque<Request>,
    waiting: Option<Waiting>,
    rumble: [u8; 8],
    rumble_due: bool,
    /// The device info reply's data (subcommand 0x02).
    pub info: Option<Vec<u8>>,
    spi: HashMap<u32, u8>,
    /// Counts the flash replies kept, so what is worked out from the flash
    /// ([`Self::spi_revision`]) can tell when it is out of date.
    spi_revision: u64,
    /// The latest 0x30 report.
    pub full: Option<[u8; FULL_LEN]>,
    init_done: bool,
    last_mode_request: Option<Instant>,
}

// =============================================================================
// Public API
// =============================================================================

impl Link {
    /// A link that runs the init (§12.4) as soon as it can send.
    pub fn new(dev: u8, outputs: Sender<Message>) -> Self {
        let mut link = Self {
            dev,
            outputs,
            counter: 0,
            last_send: None,
            queue: VecDeque::new(),
            waiting: None,
            rumble: NEUTRAL_RUMBLE,
            rumble_due: false,
            info: None,
            spi: HashMap::new(),
            spi_revision: 0,
            full: None,
            init_done: false,
            last_mode_request: None,
        };
        link.request(sub::DEVICE_INFO, &[], Purpose::Init);
        for (start, end) in SPI_CACHED {
            let mut address = start;
            while address < end {
                let len = (end - address).min(u32::from(SPI_MAX));
                link.request(sub::SPI_READ, &spi_args(address, len as u8), Purpose::Init);
                address += len;
            }
        }
        link.request(sub::INPUT_MODE, &[report::FULL], Purpose::Init);
        link.request(sub::IMU, &[0x01], Purpose::Init);
        link.request(sub::VIBRATION, &[0x01], Purpose::Init);
        link.request(sub::PLAYER_LIGHTS, &[0x01], Purpose::Init);
        link
    }

    /// Queues a subcommand.
    pub fn request(&mut self, sub: u8, args: &[u8], purpose: Purpose) {
        self.queue.push_back(Request {
            sub,
            args: args.to_vec(),
            purpose,
            tries: 0,
        });
    }

    /// Queues a host subcommand that only its latest value matters for
    /// (lights, IMU and vibration settings): one still queued is replaced.
    pub fn request_latest(&mut self, sub: u8, args: &[u8]) {
        if let Some(queued) = self
            .queue
            .iter_mut()
            .find(|r| r.sub == sub && r.purpose == Purpose::Host)
        {
            queued.args = args.to_vec();
        } else {
            self.request(sub, args, Purpose::Host);
        }
    }

    /// Sets the rumble to send (8 bytes: left, then right actuator):
    /// always if `always`, otherwise only if it changed.
    pub fn set_rumble(&mut self, rumble: [u8; 8], always: bool) {
        if rumble != self.rumble {
            trace!("dev {}: rumble {:02x?}", self.dev, rumble);
        }
        if always || rumble != self.rumble {
            self.rumble = rumble;
            self.rumble_due = true;
        }
    }

    /// Bytes of flash from the cache, if all of them are there.
    pub fn spi(&self, address: u32, len: u8) -> Option<Vec<u8>> {
        let end = address.checked_add(u32::from(len))?;
        (address..end).map(|a| self.spi.get(&a).copied()).collect()
    }

    /// Changes whenever flash bytes arrive, and only then.
    pub fn spi_revision(&self) -> u64 {
        self.spi_revision
    }

    /// Whether the init has finished (each step answered or given up).
    pub fn ready(&self) -> bool {
        self.init_done
    }

    /// Handles an input report from the controller.
    pub fn input(&mut self, bt: &[u8], now: Instant) -> Event {
        let event = match bt.first() {
            Some(&report::FULL) if bt.len() >= FULL_LEN => {
                let mut full = [0u8; FULL_LEN];
                full.copy_from_slice(&bt[..FULL_LEN]);
                self.full = Some(full);
                Event::Full
            }
            Some(&report::REPLY) if bt.len() > REPLY_DATA_AT => self.reply(bt),
            Some(&report::SIMPLE) => {
                self.simple(now);
                Event::Nothing
            }
            _ => Event::Nothing,
        };
        self.pump(now);
        event
    }

    /// Sends what is due. Call when input arrives and at
    /// [`Self::wake_at`].
    pub fn pump(&mut self, now: Instant) {
        if let Some(waiting) = self
            .waiting
            .take_if(|w| now.duration_since(w.sent) >= REPLY_WAIT)
        {
            // A newer value of the same setting is queued: not the old again.
            let replaced = waiting.request.purpose == Purpose::Host
                && self
                    .queue
                    .iter()
                    .any(|r| r.sub == waiting.request.sub && r.purpose == Purpose::Host);
            if replaced {
                debug!("dev {}: a newer value is queued", self.dev);
            } else if waiting.request.tries < TRIES {
                self.queue.push_front(waiting.request);
            } else {
                warn!(
                    "dev {}: Switch subcommand 0x{:02x} not answered",
                    self.dev, waiting.request.sub
                );
            }
        }
        if !self.send_due(now) {
            return;
        }
        if self.waiting.is_none() && !self.queue.is_empty() {
            self.send_next(now);
        } else if self.rumble_due {
            self.rumble_due = false;
            trace!("dev {}: sending rumble", self.dev);
            let mut bt = vec![report::RUMBLE, self.next_counter()];
            bt.extend_from_slice(&self.rumble);
            self.send(bt, now);
        }
        self.check_init_done();
    }

    /// When [`Self::pump`] next has something to do, if anything.
    pub fn wake_at(&self) -> Option<Instant> {
        let next_send = self.last_send.map(|sent| sent + SEND_GAP);
        if let Some(waiting) = &self.waiting {
            let expiry = waiting.sent + REPLY_WAIT;
            return Some(if self.rumble_due {
                next_send.map_or(expiry, |n| n.min(expiry))
            } else {
                expiry
            });
        }
        if self.queue.is_empty() && !self.rumble_due {
            return None;
        }
        Some(next_send.unwrap_or_else(Instant::now))
    }
}

// =============================================================================
// Helpers
// =============================================================================

/// Arguments of an SPI read: address (little-endian) and length.
pub fn spi_args(address: u32, len: u8) -> Vec<u8> {
    let mut args = address.to_le_bytes().to_vec();
    args.push(len);
    args
}

/// The state part (bytes 1-12) of a 0x30 or 0x21 report.
pub fn state(bt: &[u8]) -> Option<&[u8]> {
    bt.get(1..STATE_LEN)
}

impl Link {
    fn send_due(&self, now: Instant) -> bool {
        self.last_send
            .is_none_or(|sent| now.duration_since(sent) >= SEND_GAP)
    }

    fn next_counter(&mut self) -> u8 {
        let counter = self.counter;
        self.counter = (self.counter + 1) & 0x0F;
        counter
    }

    fn send_next(&mut self, now: Instant) {
        let Some(mut request) = self.queue.pop_front() else {
            return;
        };
        request.tries += 1;
        debug!(
            "dev {}: sending subcommand 0x{:02x} (try {})",
            self.dev, request.sub, request.tries
        );
        let mut bt = vec![report::RUMBLE_AND_SUB, self.next_counter()];
        bt.extend_from_slice(&self.rumble);
        bt.push(request.sub);
        bt.extend_from_slice(&request.args);
        self.rumble_due = false;
        self.send(bt, now);
        self.waiting = Some(Waiting { request, sent: now });
    }

    fn send(&mut self, mut bt: Vec<u8>, now: Instant) {
        bt.resize(bt.len().max(OUTPUT_LEN), 0);
        self.last_send = Some(now);
        let _ = self.outputs.send(Message::OutputReport {
            dev: self.dev,
            report_type: 2,
            report: bt,
        });
    }

    fn reply(&mut self, bt: &[u8]) -> Event {
        if let (Some(full), Some(state)) = (&mut self.full, state(bt)) {
            full[1..STATE_LEN].copy_from_slice(state);
        }
        debug!(
            "dev {}: reply to subcommand 0x{:02x}",
            self.dev, bt[REPLY_SUB_AT]
        );
        let Some(waiting) = &self.waiting else {
            return Event::Nothing;
        };
        let request = &waiting.request;
        let data = &bt[REPLY_DATA_AT..];
        let answers = bt[REPLY_SUB_AT] == request.sub
            && (request.sub != sub::SPI_READ || data.get(..4) == request.args.get(..4));
        if !answers {
            return Event::Nothing;
        }
        let request = request.clone();
        self.waiting = None;
        let acked = bt[REPLY_ACK_AT] & ack::OK != 0;
        if !acked {
            debug!(
                "dev {}: Switch subcommand 0x{:02x} refused",
                self.dev, request.sub
            );
        }
        match request.purpose {
            Purpose::Relay => return Event::Relay(bt.to_vec()),
            Purpose::Host => {}
            Purpose::Init if acked => self.keep(&request, data),
            Purpose::Init => {}
        }
        self.check_init_done();
        Event::Nothing
    }

    fn keep(&mut self, request: &Request, data: &[u8]) {
        match request.sub {
            sub::DEVICE_INFO => self.info = Some(data.to_vec()),
            sub::SPI_READ => {
                let address = u32::from_le_bytes([
                    request.args[0],
                    request.args[1],
                    request.args[2],
                    request.args[3],
                ]);
                let len = usize::from(request.args[4]);
                if let Some(bytes) = data.get(5..5 + len) {
                    for (a, byte) in (address..).zip(bytes) {
                        self.spi.insert(a, *byte);
                    }
                    self.spi_revision = self.spi_revision.wrapping_add(1);
                }
            }
            _ => {}
        }
    }

    fn check_init_done(&mut self) {
        if self.init_done
            || self
                .waiting
                .as_ref()
                .is_some_and(|w| w.request.purpose == Purpose::Init)
            || self.queue.iter().any(|r| r.purpose == Purpose::Init)
        {
            return;
        }
        self.init_done = true;
        info!(
            "dev {}: Switch controller ready (type 0x{:02x}, {} flash bytes)",
            self.dev,
            self.info
                .as_ref()
                .and_then(|i| i.get(2))
                .copied()
                .unwrap_or(0),
            self.spi.len()
        );
    }

    /// A simple 0x3F report: the controller left full mode (or never got
    /// there), so ask again.
    fn simple(&mut self, now: Instant) {
        let asked = self.queue.iter().any(|r| r.sub == sub::INPUT_MODE)
            || self
                .waiting
                .as_ref()
                .is_some_and(|w| w.request.sub == sub::INPUT_MODE);
        let recently = self
            .last_mode_request
            .is_some_and(|at| now.duration_since(at) < MODE_RETRY);
        if self.init_done && !asked && !recently {
            self.last_mode_request = Some(now);
            self.request(sub::INPUT_MODE, &[report::FULL], Purpose::Host);
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

/// A controller for tests: its reply to an output report.
#[cfg(test)]
pub(crate) fn answer(bt: &[u8], flash: impl Fn(u32) -> u8, device_type: u8) -> Option<Vec<u8>> {
    if bt.first() != Some(&report::RUMBLE_AND_SUB) {
        return None;
    }
    let sub_id = bt[10];
    let data = match sub_id {
        sub::DEVICE_INFO => vec![0x03, 0x48, device_type, 0x02, 1, 2, 3, 4, 5, 6, 0x01, 0x01],
        sub::SPI_READ => {
            let mut d = bt[11..16].to_vec();
            let address = u32::from_le_bytes([bt[11], bt[12], bt[13], bt[14]]);
            d.extend((0..u32::from(bt[15])).map(|i| flash(address + i)));
            d
        }
        _ => vec![],
    };
    let mut reply = vec![0u8; 50];
    reply[0] = report::REPLY;
    reply[13] = ack::OK | sub_id;
    reply[14] = sub_id;
    reply[15..15 + data.len()].copy_from_slice(&data);
    Some(reply)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use crate::profile::test_support::sent;
    use std::sync::mpsc;

    use super::*;

    /// The controller's 0x21 reply to subcommand `sub` with `data`.
    fn reply(sub: u8, ack_byte: u8, data: &[u8]) -> Vec<u8> {
        let mut bt = vec![0u8; 50];
        bt[0] = report::REPLY;
        bt[13] = ack_byte;
        bt[14] = sub;
        bt[15..15 + data.len()].copy_from_slice(data);
        bt
    }

    /// Answers every request the link sends until it's ready, as a
    /// controller whose flash holds the low byte of each address.
    fn run_init(link: &mut Link, rx: &mpsc::Receiver<Message>, start: Instant) -> Instant {
        let mut now = start;
        link.pump(now);
        for _ in 0..40 {
            for bt in sent(rx) {
                if let Some(reply) = answer(&bt, |a| a as u8, 0x03) {
                    link.input(&reply, now);
                }
            }
            now += SEND_GAP;
            link.pump(now);
            if link.ready() {
                break;
            }
        }
        now
    }

    #[test]
    fn a_flash_read_past_the_end_of_addresses_is_not_answered() {
        let (tx, _rx) = mpsc::channel();
        let link = Link::new(3, tx);
        assert!(link.spi(u32::MAX, 16).is_none());
        assert!(link.spi(u32::MAX - 2, 4).is_none());
    }

    #[test]
    fn init_reads_info_and_flash_then_sets_full_mode() {
        let (tx, rx) = mpsc::channel();
        let mut link = Link::new(3, tx);
        let start = Instant::now();
        link.pump(start);
        let first = sent(&rx);
        assert_eq!(first.len(), 1);
        assert_eq!(
            &first[0][..11],
            &[0x01, 0x00, 0, 1, 0x40, 0x40, 0, 1, 0x40, 0x40, 0x02]
        );
        // Nothing more until the reply and the gap.
        link.pump(start);
        assert!(sent(&rx).is_empty());
        link.input(
            &reply(
                0x02,
                0x82,
                &[0x03, 0x48, 0x03, 0x02, 1, 2, 3, 4, 5, 6, 1, 1],
            ),
            start,
        );
        assert!(sent(&rx).is_empty());
        run_init(&mut link, &rx, start + SEND_GAP);
        assert!(link.ready());
        assert_eq!(link.info.as_ref().unwrap()[2], 0x03);
        assert_eq!(link.spi(0x603D, 3).unwrap(), vec![0x3D, 0x3E, 0x3F]);
        assert_eq!(link.spi(0x8030, 0x10).unwrap().len(), 0x10);
        assert!(link.spi(0x6070, 1).is_none());
    }

    #[test]
    fn unanswered_subcommands_are_retried_then_given_up() {
        let (tx, rx) = mpsc::channel();
        let mut link = Link::new(3, tx);
        let mut now = Instant::now();
        link.pump(now);
        for _ in 0..TRIES {
            assert_eq!(sent(&rx).len(), 1);
            now += REPLY_WAIT;
            link.pump(now);
        }
        // Given up on 0x02: the first SPI read went out instead.
        let next = sent(&rx);
        assert_eq!(next.len(), 1);
        assert_eq!(next[0][10], sub::SPI_READ);
    }

    #[test]
    fn an_unanswered_setting_is_not_sent_again_over_a_newer_one() {
        let (tx, rx) = mpsc::channel();
        let mut link = Link::new(3, tx);
        let mut now = run_init(&mut link, &rx, Instant::now()) + SEND_GAP;
        sent(&rx);
        link.request_latest(sub::PLAYER_LIGHTS, &[1]);
        link.pump(now);
        link.request_latest(sub::PLAYER_LIGHTS, &[3]);
        now += REPLY_WAIT;
        link.pump(now);
        let lights: Vec<u8> = sent(&rx).iter().map(|r| r[11]).collect();
        assert_eq!(lights, [1, 3]);
    }

    #[test]
    fn rumble_is_sent_between_subcommands_and_spaced() {
        let (tx, rx) = mpsc::channel();
        let mut link = Link::new(3, tx);
        let now = run_init(&mut link, &rx, Instant::now());
        sent(&rx);
        let now = now + SEND_GAP;
        link.set_rumble([1, 2, 3, 4, 5, 6, 7, 8], true);
        link.pump(now);
        link.set_rumble([8, 7, 6, 5, 4, 3, 2, 1], true);
        link.pump(now);
        let reports = sent(&rx);
        assert_eq!(reports.len(), 1);
        assert_eq!(&reports[0][2..10], &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(reports[0].len(), OUTPUT_LEN);
        assert_eq!(link.wake_at(), Some(now + SEND_GAP));
        link.pump(now + SEND_GAP);
        assert_eq!(&sent(&rx)[0][2..10], &[8, 7, 6, 5, 4, 3, 2, 1]);
        assert_eq!(link.wake_at(), None);
    }

    #[test]
    fn relayed_replies_come_back_and_full_reports_are_kept() {
        let (tx, rx) = mpsc::channel();
        let mut link = Link::new(3, tx);
        let now = run_init(&mut link, &rx, Instant::now()) + SEND_GAP;
        link.request(sub::BATTERY_VOLTAGE, &[], Purpose::Relay);
        link.pump(now);
        assert_eq!(sent(&rx)[0][10], sub::BATTERY_VOLTAGE);
        let answer = reply(sub::BATTERY_VOLTAGE, 0xD0, &[0x5C, 0x06]);
        assert_eq!(link.input(&answer, now), Event::Relay(answer.clone()));

        let mut full = vec![0u8; 49];
        full[0] = 0x30;
        full[3] = 0x08;
        assert_eq!(link.input(&full, now), Event::Full);
        assert_eq!(link.full.unwrap()[3], 0x08);
    }

    #[test]
    fn simple_reports_after_init_ask_for_full_mode_again() {
        let (tx, rx) = mpsc::channel();
        let mut link = Link::new(3, tx);
        let now = run_init(&mut link, &rx, Instant::now()) + SEND_GAP;
        sent(&rx);
        link.input(&[0x3F, 0, 0, 8, 0, 0x80, 0, 0x80, 0, 0x80, 0, 0x80], now);
        let reports = sent(&rx);
        assert_eq!(&reports[0][10..12], &[sub::INPUT_MODE, 0x30]);
        link.input(&[0x3F, 0, 0, 8], now + SEND_GAP);
        assert!(sent(&rx).is_empty());
    }
}
