//! Which messages came already: a broker sends one again, marked as such,
//! when the link was lost before it heard that the first arrived. A command
//! mustn't run twice for that.

// =============================================================================
// Imports
// =============================================================================

use std::collections::VecDeque;

use rumqttc::{Publish, QoS};

// =============================================================================
// Constants
// =============================================================================

/// How many are remembered: more than a broker has under way at once
/// (Mosquitto: 20).
const KEPT: usize = 64;

// =============================================================================
// Types
// =============================================================================

/// The messages that came last in this session with the broker.
#[derive(Default)]
pub(super) struct Came {
    /// Packet id, topic, payload.
    last: VecDeque<(u16, String, Vec<u8>)>,
}

// =============================================================================
// Public API
// =============================================================================

impl Came {
    /// Takes note of `message`. Whether it came before.
    pub(super) fn before(&mut self, message: &Publish) -> bool {
        if message.qos == QoS::AtMostOnce {
            return false; // never sent again, and has no packet id
        }
        let this = (
            message.pkid,
            message.topic.clone(),
            message.payload.to_vec(),
        );
        if message.dup && self.last.contains(&this) {
            return true;
        }
        if self.last.len() == KEPT {
            self.last.pop_front();
        }
        self.last.push_back(this);
        false
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn message(pkid: u16, again: bool) -> Publish {
        let mut message = Publish::new("a/command", QoS::AtLeastOnce, "restart");
        message.pkid = pkid;
        message.dup = again;
        message
    }

    #[test]
    fn only_a_repeated_message_came_before() {
        let mut came = Came::default();
        assert!(!came.before(&message(1, false)));
        assert!(came.before(&message(1, true)));
        // The same command given anew, and one whose first try got lost.
        assert!(!came.before(&message(2, false)));
        assert!(!came.before(&message(3, true)));
        // A packet id is used again after a while.
        assert!(!came.before(&message(1, false)));
    }
}
