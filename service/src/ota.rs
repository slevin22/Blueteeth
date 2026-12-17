//! Sending a firmware update to a node over its tunnel (docs/ota.md §3).
//!
//! [`Updater`] is the service's side of one update, driven by the node's
//! session loop: it never blocks or sends anything itself, it only says what
//! to send and what happened ([`Action`]). The flow:
//!
//! 1. `UPDATE_BEGIN` (size, SHA-256, version, and for firmware 0.11.13 and
//!    later this PC's signature, `crate::signing`) → `UPDATE_READY`
//!    (status, chunk size).
//! 2. `UPDATE_DATA` one chunk at a time, each answered by `UPDATE_ACK` with
//!    the next offset the node wants. Every chunk but the last is exactly
//!    the chunk size. On "out of order" the next chunk is sent from the
//!    offset the node gave; a chunk with no answer is sent again.
//! 3. `UPDATE_END` → `UPDATE_DONE`: 0 means the node checked the image and
//!    restarts into it about 300 ms later.

// =============================================================================
// Imports
// =============================================================================

use std::ops::Deref;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::firmware::FirmwareImage;
use crate::tunnel::frame::MAX_PAYLOAD;
use crate::tunnel::message::{kind, Message};

// =============================================================================
// Constants
// =============================================================================

/// How long to wait for `UPDATE_READY` or an `UPDATE_ACK`.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

/// How long to wait for `UPDATE_DONE` (the node hashes the whole image).
pub const DONE_TIMEOUT: Duration = Duration::from_secs(15);

/// How many times one chunk is sent again before giving up.
pub const RETRIES: u8 = 3;

/// How many times `UPDATE_BEGIN` is sent again to a node that had no memory
/// to check the signature, and how long to wait before each.
pub const UNCHECKED_RETRIES: u8 = 5;
/// See [`UNCHECKED_RETRIES`].
pub const UNCHECKED_WAIT: Duration = Duration::from_secs(2);

/// The first firmware that takes updates over the tunnel.
pub const OTA_FIRMWARE: [u8; 3] = [0, 9, 0];

/// The first firmware that goes back to an older version when asked to.
pub const GO_BACK_FIRMWARE: [u8; 3] = [0, 11, 25];

/// The oldest firmware a node goes back to: the first that checks
/// signatures (older takes unsigned updates). The node holds the same floor.
pub const GO_BACK_FLOOR: [u8; 3] = [0, 11, 13];

/// A flash page: chunks other than the last must be whole pages.
const PAGE: usize = 256;

// =============================================================================
// Types
// =============================================================================

/// An update asked for: the image, and its signature for nodes that check
/// one (`None` for older nodes, which take only the unsigned form).
#[derive(Debug, Clone)]
pub struct UpdateRequest {
    /// The image to send.
    pub image: Arc<FirmwareImage>,
    /// This PC's signature over it (`crate::signing`).
    pub signature: Option<[u8; 64]>,
    /// The owner confirmed going back to this older version.
    pub older: bool,
    /// The key slot whose signing key made the signature (firmware 0.12.0
    /// and later; `None` for older firmware, which has one key).
    pub slot: Option<u8>,
}

impl Deref for UpdateRequest {
    type Target = FirmwareImage;

    fn deref(&self) -> &FirmwareImage {
        &self.image
    }
}

/// The error shown when a node refuses an update's signature.
pub const NOT_SIGNED: &str = "The update isn't signed by this PC's Blueteeth key. This node's \
     firmware was built with another PC's key (or none): flash it once over USB (a Pico by \
     BOOTSEL, an ESP32 from the Firmware page) with firmware built on this PC";

/// The error shown when a node had no memory to check an update's signature.
pub const NOT_CHECKED: &str = "The node was too short of memory to check the update, so nothing \
     changed. Try again; if it keeps happening, turn off this node's Bluetooth while it updates";

/// What the session should do or note after an [`Updater`] step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Send this to the node.
    Send(Message),
    /// The node couldn't check the signature; `UPDATE_BEGIN` goes out again
    /// after a pause. Its largest free memory block in bytes, 0 if not known.
    Waiting(u16),
    /// This many bytes are written so far.
    Progress(u32),
    /// Everything is sent; the node is checking the image.
    Verifying,
    /// The node checked the image and is restarting into it.
    Restarting,
    /// The update failed; nothing changed on the node.
    Failed(String),
}

/// Where an update is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// `UPDATE_BEGIN` sent.
    Begin,
    /// Waiting to send `UPDATE_BEGIN` again (the node was short of memory).
    Pause,
    /// Sending data; an `UPDATE_DATA` from this offset is unanswered.
    Data { offset: u32 },
    /// `UPDATE_END` sent.
    End,
    /// Done or failed.
    Finished,
}

/// One update to one node.
#[derive(Debug)]
pub struct Updater {
    image: Arc<FirmwareImage>,
    /// The `UPDATE_BEGIN`, to send again.
    begin: Message,
    /// Times it was sent again.
    begin_retries: u8,
    /// Going back to an older version (the node's refusal reads differently).
    older: bool,
    step: Step,
    chunk: usize,
    /// When the last message was sent.
    sent_at: Instant,
    /// Times the current message was sent again.
    retries: u8,
}

// =============================================================================
// Public API
// =============================================================================

impl Updater {
    /// Starts an update: returns it and the `UPDATE_BEGIN` to send.
    #[must_use]
    pub fn start(request: UpdateRequest, now: Instant) -> (Self, Message) {
        let image = request.image;
        let begin = Message::UpdateBegin {
            size: image.size(),
            sha256: image.sha256,
            version: image.version,
            signature: request.signature,
            older: request.older,
            slot: request.slot,
        };
        let updater = Self {
            image,
            begin: begin.clone(),
            begin_retries: 0,
            older: request.older,
            step: Step::Begin,
            chunk: 0,
            sent_at: now,
            retries: 0,
        };
        (updater, begin)
    }

    /// Whether the update has ended (done or failed).
    #[must_use]
    pub fn finished(&self) -> bool {
        self.step == Step::Finished
    }

    /// When [`Updater::poll`] next needs to run, if it's waiting.
    #[must_use]
    pub fn wake_at(&self) -> Option<Instant> {
        match self.step {
            Step::Begin | Step::Data { .. } => Some(self.sent_at + ANSWER_TIMEOUT),
            Step::Pause => Some(self.sent_at + UNCHECKED_WAIT),
            Step::End => Some(self.sent_at + DONE_TIMEOUT),
            Step::Finished => None,
        }
    }

    /// Checks for an answer that didn't come: sends a chunk again, or fails.
    pub fn poll(&mut self, now: Instant) -> Vec<Action> {
        let Some(due) = self.wake_at() else {
            return Vec::new();
        };
        if now < due {
            return Vec::new();
        }
        match self.step {
            Step::Data { offset } if self.retries < RETRIES => {
                self.retries += 1;
                self.sent_at = now;
                vec![Action::Send(self.data(offset))]
            }
            Step::Pause => {
                self.step = Step::Begin;
                self.sent_at = now;
                vec![Action::Send(self.begin.clone())]
            }
            Step::Begin => self.fail("The node didn't answer the update request"),
            Step::Data { .. } => self.fail("The node stopped answering during the update"),
            Step::End => self.fail("The node didn't confirm the image"),
            Step::Finished => Vec::new(),
        }
    }

    /// Handles a message from the node. Ones that aren't about the update
    /// are ignored (an empty list).
    pub fn on_message(&mut self, message: &Message, now: Instant) -> Vec<Action> {
        match (message, self.step) {
            (Message::UpdateReady { status, chunk }, Step::Begin) => {
                self.on_ready(*status, *chunk, now)
            }
            (Message::UpdateAck { offset, status }, Step::Data { offset: sent }) => {
                self.on_ack(sent, *offset, *status, now)
            }
            (Message::UpdateDone { status }, Step::End) => self.on_done(*status),
            (Message::Error { frame_type, .. }, step)
                if step != Step::Finished
                    && (kind::UPDATE_BEGIN..=kind::UPDATE_END).contains(frame_type) =>
            {
                self.fail("This node's firmware can't take updates over the link; flash it by USB")
            }
            _ => Vec::new(),
        }
    }
}

// =============================================================================
// Helpers
// =============================================================================

impl Updater {
    fn fail(&mut self, why: &str) -> Vec<Action> {
        self.step = Step::Finished;
        vec![Action::Failed(why.to_owned())]
    }

    /// The `UPDATE_DATA` from `offset`: a whole chunk, or what's left.
    fn data(&self, offset: u32) -> Message {
        let start = (offset as usize).min(self.image.data.len());
        let end = (start + self.chunk).min(self.image.data.len());
        Message::UpdateData {
            offset,
            data: self.image.data[start..end].to_vec(),
        }
    }

    /// Sends the chunk at `offset`, or `UPDATE_END` once all is sent.
    fn send_from(&mut self, offset: u32, now: Instant) -> Vec<Action> {
        self.sent_at = now;
        self.retries = 0;
        if offset >= self.image.size() {
            self.step = Step::End;
            return vec![Action::Verifying, Action::Send(Message::UpdateEnd)];
        }
        self.step = Step::Data { offset };
        vec![Action::Send(self.data(offset))]
    }

    fn on_ready(&mut self, status: u8, chunk: u16, now: Instant) -> Vec<Action> {
        match status {
            0 => {}
            1 => {
                return self
                    .fail("The node is busy restarting into an update; try again in a minute")
            }
            2 => return self.fail("The image is too big for this node's update partition"),
            3 => return self.fail("This node needs one USB flash to set up updates first"),
            4 => return self.fail("The node refused the update request"),
            5 => return self.fail(NOT_SIGNED),
            6 if self.older => {
                return self.fail(
                    "The node doesn't go back below 0.11.13 (older firmware takes unsigned \
                     updates). Plug it into this PC and flash it from the Firmware page instead",
                )
            }
            6 => {
                return self.fail(
                    "The node refuses firmware older than what it runs or has run. Going back \
                     needs your confirmation in the window, or a flash over USB from the Firmware page",
                )
            }
            7 => return self.fail(crate::firmware::NO_UPDATES_WHY),
            8 if self.begin_retries < UNCHECKED_RETRIES => {
                self.begin_retries += 1;
                self.step = Step::Pause;
                self.sent_at = now;
                return vec![Action::Waiting(chunk)];
            }
            8 => return self.fail(NOT_CHECKED),
            other => return self.fail(&format!("The node refused the update (status {other})")),
        }
        // Whole pages, within a frame (the offset takes 4 bytes).
        let largest = (MAX_PAYLOAD - 4) / PAGE * PAGE;
        self.chunk = usize::from(chunk).min(largest) / PAGE * PAGE;
        if self.chunk == 0 {
            return self.fail("The node asked for chunks too small to send");
        }
        let mut actions = vec![Action::Progress(0)];
        actions.extend(self.send_from(0, now));
        actions
    }

    /// `sent` is the offset of the chunk being answered.
    fn on_ack(&mut self, sent: u32, offset: u32, status: u8, now: Instant) -> Vec<Action> {
        let size = self.image.size();
        match status {
            0 | 1 if offset > size || (offset as usize % self.chunk != 0 && offset != size) => {
                self.fail("The node asked for a part of the image that doesn't exist")
            }
            0 | 1 if offset > sent => {
                let mut actions = vec![Action::Progress(offset)];
                actions.extend(self.send_from(offset, now));
                actions
            }
            0 | 1 => {
                // Out of order, or no progress: go on from where the node
                // is, a bounded number of times in a row.
                if self.retries >= RETRIES {
                    return self.fail("The node kept refusing parts of the image");
                }
                let retries = self.retries + 1;
                let actions = self.send_from(offset, now);
                self.retries = retries;
                actions
            }
            2 => self.fail("The node couldn't write its flash"),
            3 => self.fail("The node lost the update (did it restart?); try again"),
            other => self.fail(&format!("The node stopped the update (status {other})")),
        }
    }

    fn on_done(&mut self, status: u8) -> Vec<Action> {
        if status == 0 {
            self.step = Step::Finished;
            return vec![Action::Restarting];
        }
        self.fail(match status {
            1 => "The image didn't arrive intact (its hash didn't match); nothing changed",
            2 => "The image arrived the wrong size; nothing changed",
            3 => "The node couldn't read back its flash; nothing changed",
            4 => "The node lost the update (did it restart?); try again",
            5 => NOT_SIGNED,
            6 => "The image was built for another board; nothing changed",
            7 => NOT_CHECKED,
            _ => "The node didn't accept the image; nothing changed",
        })
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    fn image(size: usize) -> UpdateRequest {
        UpdateRequest {
            image: Arc::new(FirmwareImage {
                data: (0..size).map(|i| (i % 253) as u8).collect(),
                sha256: [7; 32],
                version: [0, 9, 1],
                name: "blueteeth_m4".into(),
                board: None,
                family: crate::firmware::RP2350_ARM_S,
            }),
            signature: None,
            older: false,
            slot: None,
        }
    }

    fn sent(actions: &[Action]) -> Vec<&Message> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::Send(m) => Some(m),
                _ => None,
            })
            .collect()
    }

    fn data_at(actions: &[Action]) -> (u32, usize) {
        match sent(actions).as_slice() {
            [Message::UpdateData { offset, data }] => (*offset, data.len()),
            other => panic!("expected one UPDATE_DATA, got {other:?}"),
        }
    }

    #[test]
    fn a_whole_update_runs_chunk_by_chunk() {
        let t = Instant::now();
        let (mut u, begin) = Updater::start(image(2500), t);
        assert_eq!(
            begin.encode().unwrap().len(),
            39,
            "size, hash and version as the node reads them"
        );
        assert_eq!(
            begin,
            Message::UpdateBegin {
                size: 2500,
                sha256: [7; 32],
                version: [0, 9, 1],
                signature: None,
                older: false,
                slot: None,
            }
        );
        let a = u.on_message(
            &Message::UpdateReady {
                status: 0,
                chunk: 1024,
            },
            t,
        );
        assert_eq!(a[0], Action::Progress(0));
        assert_eq!(data_at(&a), (0, 1024));
        let a = u.on_message(
            &Message::UpdateAck {
                offset: 1024,
                status: 0,
            },
            t,
        );
        assert_eq!(a[0], Action::Progress(1024));
        assert_eq!(data_at(&a), (1024, 1024));
        let a = u.on_message(
            &Message::UpdateAck {
                offset: 2048,
                status: 0,
            },
            t,
        );
        assert_eq!(data_at(&a), (2048, 452), "the last chunk is what's left");
        let a = u.on_message(
            &Message::UpdateAck {
                offset: 2500,
                status: 0,
            },
            t,
        );
        assert_eq!(
            a,
            vec![
                Action::Progress(2500),
                Action::Verifying,
                Action::Send(Message::UpdateEnd)
            ]
        );
        assert!(!u.finished());
        assert_eq!(
            u.on_message(&Message::UpdateDone { status: 0 }, t),
            vec![Action::Restarting]
        );
        assert!(u.finished());
        assert_eq!(u.wake_at(), None);
    }

    #[test]
    fn out_of_order_and_silence_resend_then_give_up() {
        let t = Instant::now();
        let (mut u, _) = Updater::start(image(4096), t);
        u.on_message(
            &Message::UpdateReady {
                status: 0,
                chunk: 1024,
            },
            t,
        );
        // The node wants offset 0 again (it lost a chunk).
        let a = u.on_message(
            &Message::UpdateAck {
                offset: 0,
                status: 1,
            },
            t,
        );
        assert_eq!(data_at(&a), (0, 1024));
        // No answer: the same chunk again, RETRIES times, then failure.
        assert!(u.poll(t + Duration::from_secs(1)).is_empty());
        let mut at = t;
        for _ in 1..RETRIES {
            at += ANSWER_TIMEOUT;
            assert_eq!(data_at(&u.poll(at)), (0, 1024));
        }
        at += ANSWER_TIMEOUT;
        assert!(matches!(u.poll(at).as_slice(), [Action::Failed(_)]));
        assert!(u.finished());
    }

    #[test]
    fn refusals_become_clear_errors() {
        let t = Instant::now();
        let failed = |status| {
            let (mut u, _) = Updater::start(image(100), t);
            match u
                .on_message(
                    &Message::UpdateReady {
                        status,
                        chunk: 1024,
                    },
                    t,
                )
                .as_slice()
            {
                [Action::Failed(why)] => why.clone(),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(
            failed(3),
            "This node needs one USB flash to set up updates first"
        );
        assert!(failed(2).contains("too big"));
        assert!(failed(1).contains("busy"));

        let (mut u, _) = Updater::start(image(100), t);
        let old = Message::Error {
            code: 1,
            frame_type: kind::UPDATE_BEGIN,
            frame_seq: 3,
        };
        assert!(matches!(
            u.on_message(&old, t).as_slice(),
            [Action::Failed(_)]
        ));

        let (mut u, _) = Updater::start(image(100), t);
        u.on_message(
            &Message::UpdateReady {
                status: 0,
                chunk: 1024,
            },
            t,
        );
        let a = u.on_message(
            &Message::UpdateAck {
                offset: 0,
                status: 2,
            },
            t,
        );
        assert_eq!(
            a,
            vec![Action::Failed("The node couldn't write its flash".into())]
        );

        let (mut u, _) = Updater::start(image(100), t);
        u.on_message(
            &Message::UpdateReady {
                status: 0,
                chunk: 1024,
            },
            t,
        );
        u.on_message(
            &Message::UpdateAck {
                offset: 100,
                status: 0,
            },
            t,
        );
        let a = u.on_message(&Message::UpdateDone { status: 1 }, t);
        assert!(matches!(a.as_slice(), [Action::Failed(why)] if why.contains("hash")));

        let (mut u, _) = Updater::start(image(100), t);
        assert!(matches!(
            u.poll(t + ANSWER_TIMEOUT).as_slice(),
            [Action::Failed(_)]
        ));
    }

    #[test]
    fn a_node_short_of_memory_is_asked_again() {
        let mut now = Instant::now();
        let (mut u, begin) = Updater::start(image(100), now);
        let unchecked = Message::UpdateReady {
            status: 8,
            chunk: 900,
        };
        for _ in 0..UNCHECKED_RETRIES {
            assert_eq!(u.on_message(&unchecked, now), vec![Action::Waiting(900)]);
            assert!(u.poll(now).is_empty(), "not before the pause is over");
            now += UNCHECKED_WAIT;
            assert_eq!(u.poll(now), vec![Action::Send(begin.clone())]);
        }
        // An answer that the check passed goes on as usual.
        let (mut good, _) = Updater::start(image(100), now);
        good.on_message(&unchecked, now);
        good.poll(now + UNCHECKED_WAIT);
        let a = good.on_message(
            &Message::UpdateReady {
                status: 0,
                chunk: 1024,
            },
            now + UNCHECKED_WAIT,
        );
        assert_eq!(data_at(&a), (0, 100));
        // Still short after the last try: a message that isn't about keys.
        assert_eq!(
            u.on_message(&unchecked, now),
            vec![Action::Failed(NOT_CHECKED.into())]
        );
        assert!(u.finished());
    }

    #[test]
    fn signed_updates_carry_the_signature_and_name_refusals() {
        let t = Instant::now();
        let mut request = image(100);
        request.signature = Some([9; 64]);
        let (mut u, begin) = Updater::start(request, t);
        assert_eq!(begin.encode().unwrap().len(), 103);
        assert!(matches!(
            begin,
            Message::UpdateBegin {
                signature: Some(s),
                ..
            } if s == [9; 64]
        ));
        let a = u.on_message(
            &Message::UpdateReady {
                status: 5,
                chunk: 1024,
            },
            t,
        );
        assert_eq!(a, vec![Action::Failed(NOT_SIGNED.into())]);
        assert!(NOT_SIGNED.starts_with("The update isn't signed by this PC's Blueteeth key"));

        let (mut u, _) = Updater::start(image(100), t);
        let a = u.on_message(
            &Message::UpdateReady {
                status: 6,
                chunk: 1024,
            },
            t,
        );
        assert!(matches!(a.as_slice(), [Action::Failed(why)] if why.contains("older")));
        // Going back, the same refusal means the floor.
        let mut back = image(100);
        back.signature = Some([9; 64]);
        back.older = true;
        let (mut u, begin) = Updater::start(back, t);
        assert_eq!(begin.encode().unwrap().len(), 104);
        let a = u.on_message(
            &Message::UpdateReady {
                status: 6,
                chunk: 1024,
            },
            t,
        );
        assert!(matches!(a.as_slice(), [Action::Failed(why)] if why.contains("below 0.11.13")));

        // Refused at the end (the node checks again after hashing).
        let (mut u, _) = Updater::start(image(100), t);
        u.on_message(
            &Message::UpdateReady {
                status: 0,
                chunk: 1024,
            },
            t,
        );
        u.on_message(
            &Message::UpdateAck {
                offset: 100,
                status: 0,
            },
            t,
        );
        let a = u.on_message(&Message::UpdateDone { status: 5 }, t);
        assert_eq!(a, vec![Action::Failed(NOT_SIGNED.into())]);
    }

    #[test]
    fn other_messages_and_odd_answers() {
        let t = Instant::now();
        let (mut u, _) = Updater::start(image(5000), t);
        assert!(u.on_message(&Message::Ping { cookie: 1 }, t).is_empty());
        assert!(
            u.on_message(
                &Message::UpdateAck {
                    offset: 0,
                    status: 0
                },
                t
            )
            .is_empty(),
            "no ACK before READY"
        );
        // A node offering huge chunks still gets whole pages within a frame.
        let a = u.on_message(
            &Message::UpdateReady {
                status: 0,
                chunk: 4096,
            },
            t,
        );
        assert_eq!(data_at(&a), (0, 1792));
        let a = u.on_message(
            &Message::UpdateAck {
                offset: 9999,
                status: 0,
            },
            t,
        );
        assert!(matches!(a.as_slice(), [Action::Failed(_)]));
    }
}
