//! Nintendo's own pairing of a Switch 2 controller (command 0x15; research
//! `docs/research/controllers-nintendo.md` §9.2): it stores the node's
//! Bluetooth address in the controller, which then calls that address when a
//! button is pressed, as it would call its console. Without it only the sync
//! button brings a controller back.
//!
//! Run once by the server whose node paired it, before the controller is
//! presented anywhere: nothing else is asked of it meanwhile. It replaces
//! the console the controller was paired with.
//!
//! The key both sides end up with isn't kept, nor the controller's proof of
//! it checked: the link isn't encrypted, so nothing uses it.

// =============================================================================
// Imports
// =============================================================================

use std::fmt;
use std::time::{Duration, Instant};

use super::gen2::{BLUETOOTH, HEADER_LEN, IN_RESPONSE, OUT_COMMAND, REQUEST, RESPONSE};

// =============================================================================
// Constants
// =============================================================================

const CMD_PAIRING: u8 = 0x15;
/// The first byte of an answer's data when it worked.
const OK: u8 = 0x01;
/// Least time from an answer to the next step.
const STEP_GAP: Duration = Duration::from_millis(80);
const REPLY_WAIT: Duration = Duration::from_millis(500);
/// Longer in all than a lost link takes to end (2 s), so that one isn't taken
/// for a controller that never answers.
const TRIES: u8 = 6;

// =============================================================================
// Types
// =============================================================================

/// What came of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The controller stored the address.
    Stored,
    /// It refused a step (its subcommand), or never answered it.
    Failed(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Address,
    Key,
    Challenge,
    Store,
}

/// One controller's pairing under way.
pub struct HostPairing {
    /// The node's Bluetooth address, first byte first.
    host: [u8; 6],
    key: [u8; 16],
    challenge: [u8; 16],
    step: Step,
    tries: u8,
    due: Instant,
}

// =============================================================================
// Public API
// =============================================================================

impl fmt::Debug for HostPairing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostPairing")
            .field("step", &self.step)
            .finish_non_exhaustive()
    }
}

impl HostPairing {
    /// Has the controller that just connected store `host`. `key` and
    /// `challenge` are random.
    #[must_use]
    pub fn new(host: [u8; 6], key: [u8; 16], challenge: [u8; 16], now: Instant) -> Self {
        Self {
            host,
            key,
            challenge,
            step: Step::Address,
            tries: 0,
            due: now,
        }
    }

    /// The step it's at (its subcommand), for the log.
    #[must_use]
    pub fn at(&self) -> u8 {
        self.step.sub()
    }

    /// When [`Self::pump`] next has something to do.
    #[must_use]
    pub fn wake_at(&self) -> Instant {
        self.due
    }

    /// The output report to send now, if one is due.
    ///
    /// # Errors
    /// [`Outcome::Failed`]: the controller doesn't answer.
    pub fn pump(&mut self, now: Instant) -> Result<Option<Vec<u8>>, Outcome> {
        if now < self.due {
            return Ok(None);
        }
        if self.tries == TRIES {
            return Err(Outcome::Failed(self.step.sub()));
        }
        self.tries += 1;
        self.due = now + REPLY_WAIT;
        Ok(Some(self.request()))
    }

    /// Handles an input report (report ID first); anything but the answer
    /// waited for is ignored.
    pub fn input(&mut self, report: &[u8], now: Instant) -> Option<Outcome> {
        let (&IN_RESPONSE, response) = report.split_first()? else {
            return None;
        };
        if self.tries == 0 {
            return None; // nothing asked yet
        }
        let sub = self.step.sub();
        // As in `gen2`: the header is looked for.
        let header = response
            .windows(HEADER_LEN)
            .position(|w| w[0] == CMD_PAIRING && w[1] == RESPONSE && w[3] == sub)?;
        if response.get(header + HEADER_LEN) != Some(&OK) {
            return Some(Outcome::Failed(sub));
        }
        self.step = match self.step {
            Step::Address => Step::Key,
            Step::Key => Step::Challenge,
            Step::Challenge => Step::Store,
            Step::Store => return Some(Outcome::Stored),
        };
        self.tries = 0;
        self.due = now + STEP_GAP;
        None
    }
}

// =============================================================================
// Helpers
// =============================================================================

impl Step {
    fn sub(self) -> u8 {
        match self {
            Self::Address => 0x01,
            Self::Key => 0x04,
            Self::Challenge => 0x02,
            Self::Store => 0x03,
        }
    }
}

impl HostPairing {
    fn request(&self) -> Vec<u8> {
        let mut data = vec![0u8];
        match self.step {
            Step::Address => {
                // Two addresses, last byte first: the host's, and the same
                // less one, as a Switch 2 sends them.
                let mut host = self.host;
                host.reverse();
                data.push(2);
                data.extend_from_slice(&host);
                host[0] = host[0].wrapping_sub(1);
                data.extend_from_slice(&host);
            }
            Step::Key => data.extend_from_slice(&self.key),
            Step::Challenge => data.extend_from_slice(&self.challenge),
            Step::Store => {}
        }
        let mut report = vec![
            OUT_COMMAND,
            CMD_PAIRING,
            REQUEST,
            BLUETOOTH,
            self.step.sub(),
            0,
            data.len() as u8,
            0,
            0,
        ];
        report.extend_from_slice(&data);
        report
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn bytes(hex: &str) -> Vec<u8> {
        hex.split_whitespace()
            .map(|b| u8::from_str_radix(b, 16).unwrap())
            .collect()
    }

    /// The exchange a real Joy-Con 2 (R) accepted, from the notes of the
    /// deskpuck project (made-up host address here, as only it differs).
    #[test]
    fn it_sends_what_a_joycon_2_accepts() {
        let key = "ba 0c 9d f9 fe 94 23 5c 37 1b cc 80 d6 70 d3 fa";
        let challenge = "ce 08 c4 59 5f 25 19 b3 77 f6 97 60 4b c1 21 4a";
        let exchange = [
            (
                "15 91 01 01 00 0e 00 00 00 02 00 44 33 22 11 02 ff 44 33 22 11 02".to_owned(),
                "15 01 01 01 10 78 00 00 01 04 01 01 02 03 04 05 06",
            ),
            (
                format!("15 91 01 04 00 11 00 00 00 {key}"),
                "15 01 01 04 10 78 00 00 01 5c f6 ee 79 2c df 05 e1 ba 2b 63 25 c4 1a 5f 10",
            ),
            (
                format!("15 91 01 02 00 11 00 00 00 {challenge}"),
                "15 01 01 02 10 78 00 00 01 23 3b 63 d7 3f 7d bd e1 54 61 4a c6 d1 01 78 fd",
            ),
            (
                "15 91 01 03 00 01 00 00 00".to_owned(),
                "15 01 01 03 10 78 00 00 01",
            ),
        ];
        let start = Instant::now();
        let mut pairing = HostPairing::new(
            [0x02, 0x11, 0x22, 0x33, 0x44, 0x00],
            bytes(key).try_into().unwrap(),
            bytes(challenge).try_into().unwrap(),
            start,
        );
        let mut ended = None;
        for (request, answer) in exchange {
            assert_eq!(ended, None);
            let now = pairing.wake_at();
            let sent = pairing.pump(now).unwrap().unwrap();
            assert_eq!(sent[0], OUT_COMMAND);
            assert_eq!(sent[1..], bytes(&request)[..]);
            // Another command's answer in between changes nothing.
            let other = [&[IN_RESPONSE][..], &bytes("09 01 01 07 10 78 00 00 01")].concat();
            assert_eq!(pairing.input(&other, now), None);
            assert_eq!(pairing.pump(now), Ok(None), "still waiting");
            let answer = [&[IN_RESPONSE][..], &bytes(answer)].concat();
            ended = pairing.input(&answer, now);
        }
        assert_eq!(ended, Some(Outcome::Stored));
    }

    #[test]
    fn a_refusal_or_silence_ends_it() {
        let start = Instant::now();
        let new = || HostPairing::new([2; 6], [1; 16], [2; 16], start);
        let mut now = start;

        let mut refused = new();
        assert!(refused.pump(now).unwrap().is_some());
        let no = [&[IN_RESPONSE][..], &bytes("15 01 01 01 10 00 00 00 00")].concat();
        assert_eq!(refused.input(&no, now), Some(Outcome::Failed(0x01)));

        let mut silent = new();
        for _ in 0..TRIES {
            assert!(silent.pump(now).unwrap().is_some());
            now = silent.wake_at();
        }
        assert_eq!(silent.pump(now), Err(Outcome::Failed(0x01)));
    }
}
