//! Reports the service asks a node to read from a device (`GET_REPORT`,
//! protocol/tunnel.md §4.2), and matching the node's `REPORT_REPLY`s to them.
//!
//! The node answers every request within about a second; a request left
//! unanswered longer (a lost frame, or firmware before 0.5, which refuses
//! the type) expires here.

// =============================================================================
// Imports
// =============================================================================

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::tunnel::message::Message;

// =============================================================================
// Constants
// =============================================================================

/// How long to wait for a `REPORT_REPLY`: the node's 1 s, plus the tunnel.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(2);

/// First node firmware that answers `GET_REPORT` (major, minor).
pub const FIRST_FIRMWARE: (u8, u8) = (0, 5);

// =============================================================================
// Types
// =============================================================================

/// The report a request asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asked {
    /// The node's index for the device.
    pub dev: u8,
    /// 1 input, 2 output, 3 feature.
    pub report_type: u8,
    /// 0 if the device doesn't use report IDs.
    pub report_id: u8,
}

/// Requests sent to one node and not yet answered.
#[derive(Debug, Default)]
pub struct ReportRequests {
    next: u16,
    pending: HashMap<u16, (Asked, Instant)>,
}

// =============================================================================
// Public API
// =============================================================================

impl ReportRequests {
    /// Records a request and returns the `GET_REPORT` to send.
    pub fn ask(&mut self, asked: Asked, now: Instant) -> Message {
        let request = self.next;
        self.next = self.next.wrapping_add(1);
        self.pending.insert(request, (asked, now + REPLY_TIMEOUT));
        Message::GetReport {
            dev: asked.dev,
            report_type: asked.report_type,
            report_id: asked.report_id,
            request,
        }
    }

    /// Takes the request a `REPORT_REPLY` answers. `None` if it isn't one of
    /// ours for that device (expired, or the device was replaced).
    pub fn answer(&mut self, dev: u8, request: u16) -> Option<Asked> {
        match self.pending.get(&request) {
            Some((asked, _)) if asked.dev == dev => self.pending.remove(&request).map(|(a, _)| a),
            _ => None,
        }
    }

    /// Takes the requests past their deadline.
    pub fn expired(&mut self, now: Instant) -> Vec<Asked> {
        let mut gone: Vec<(u16, Asked)> = self
            .pending
            .iter()
            .filter(|(_, (_, deadline))| *deadline <= now)
            .map(|(request, (asked, _))| (*request, *asked))
            .collect();
        gone.sort_by_key(|(request, _)| *request);
        for (request, _) in &gone {
            self.pending.remove(request);
        }
        gone.into_iter().map(|(_, asked)| asked).collect()
    }

    /// Drops a device's requests: it's gone, and its index may be reused.
    pub fn forget(&mut self, dev: u8) {
        self.pending.retain(|_, (asked, _)| asked.dev != dev);
    }

    /// Whether node firmware `major.minor.patch` answers `GET_REPORT`.
    pub fn supported_by(firmware: [u8; 3]) -> bool {
        (firmware[0], firmware[1]) >= FIRST_FIRMWARE
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const FEATURE_5: Asked = Asked {
        dev: 1,
        report_type: 3,
        report_id: 5,
    };

    fn request_of(message: &Message) -> u16 {
        match message {
            Message::GetReport { request, .. } => *request,
            other => panic!("not a GET_REPORT: {other:?}"),
        }
    }

    #[test]
    fn a_reply_takes_its_request_once() {
        let mut requests = ReportRequests::default();
        let now = Instant::now();
        let message = requests.ask(FEATURE_5, now);
        assert_eq!(
            message,
            Message::GetReport {
                dev: 1,
                report_type: 3,
                report_id: 5,
                request: 0,
            }
        );
        assert_eq!(requests.answer(2, 0), None); // another device's
        assert_eq!(requests.answer(1, 0), Some(FEATURE_5));
        assert_eq!(requests.answer(1, 0), None);
    }

    #[test]
    fn requests_expire_and_numbers_move_on() {
        let mut requests = ReportRequests::default();
        let now = Instant::now();
        let first = request_of(&requests.ask(FEATURE_5, now));
        let second = request_of(&requests.ask(FEATURE_5, now + Duration::from_secs(1)));
        assert_ne!(first, second);
        assert!(requests
            .expired(now + Duration::from_millis(1999))
            .is_empty());
        assert_eq!(requests.expired(now + REPLY_TIMEOUT), vec![FEATURE_5]);
        assert_eq!(requests.answer(1, first), None);
        assert_eq!(requests.answer(1, second), Some(FEATURE_5));
    }

    #[test]
    fn forgetting_a_device_drops_only_its_requests() {
        let mut requests = ReportRequests::default();
        let now = Instant::now();
        let other = Asked {
            dev: 2,
            ..FEATURE_5
        };
        let first = request_of(&requests.ask(FEATURE_5, now));
        let second = request_of(&requests.ask(other, now));
        requests.forget(1);
        assert_eq!(requests.answer(1, first), None);
        assert_eq!(requests.answer(2, second), Some(other));
    }

    #[test]
    fn firmware_0_5_is_the_first_to_answer() {
        assert!(!ReportRequests::supported_by([0, 4, 9]));
        assert!(ReportRequests::supported_by([0, 5, 0]));
        assert!(ReportRequests::supported_by([1, 0, 0]));
    }
}
