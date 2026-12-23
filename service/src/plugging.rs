//! Plugging virtual devices into this computer and out of it, away from the
//! threads that carry their reports: both wait for another program (`usbip`,
//! or systemd on Linux), which can take a second or more.
//!
//! [`Plugs`] keeps what is to be done, and the order it relies on:
//!
//! - A virtual device is detached before the server drops it, or usbip-win2
//!   takes the closed connection for a dropout and keeps the port. The thread
//!   that takes [`Plugs::next_unplug`] does both.
//! - Nothing is attached while an earlier removal isn't finished: the same
//!   device coming back (same serial) can be ignored while Windows still has
//!   the old one.
//! - A device removed before its turn to be attached never is. One removed
//!   while its attach runs is detached again when that ends
//!   ([`Plugs::attach_ended`]): only then is its port known.
//!
//! Attaches go one at a time, in player slot order ([`AttachQueue`]). A
//! removal never waits for one.

// =============================================================================
// Imports
// =============================================================================

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::players::AttachQueue;

// =============================================================================
// Types
// =============================================================================

/// The virtual devices waiting to be attached or removed, by bus ID; `T` is
/// what the caller needs to remove one. Bus IDs are never used twice.
pub struct Plugs<T> {
    state: Mutex<State<T>>,
    /// A removal was asked for, or one ended.
    changed: Condvar,
}

struct State<T> {
    /// Waiting for others exported at the same time.
    queue: AttachQueue,
    /// Due, in the order to attach them.
    due: VecDeque<String>,
    /// Being attached now, and whether it was removed meanwhile.
    attaching: Option<(String, bool)>,
    removals: VecDeque<T>,
    /// A removal was taken and hasn't ended.
    removing: bool,
}

impl<T> Default for Plugs<T> {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                queue: AttachQueue::default(),
                due: VecDeque::new(),
                attaching: None,
                removals: VecDeque::new(),
                removing: false,
            }),
            changed: Condvar::new(),
        }
    }
}

impl<T> State<T> {
    fn removals_done(&self) -> bool {
        self.removals.is_empty() && !self.removing
    }
}

// =============================================================================
// Public API
// =============================================================================

impl<T> Plugs<T> {
    fn state(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `busid` was exported at `now` and waits to be attached.
    pub fn plug(&self, busid: &str, now: Instant) {
        self.state().queue.push(busid, now);
    }

    /// The bus ID to attach now, if one is due and no removal is under way.
    /// The caller attaches it and then calls [`Plugs::attach_ended`].
    /// `slot_of` gives a bus ID's player slot.
    pub fn next_attach(
        &self,
        now: Instant,
        slot_of: impl Fn(&str) -> Option<u8>,
    ) -> Option<String> {
        let mut state = self.state();
        if !state.removals_done() || state.attaching.is_some() {
            return None;
        }
        if state.due.is_empty() {
            state.due = state.queue.take_due(now, slot_of).into();
        }
        let busid = state.due.pop_front()?;
        state.attaching = Some((busid.clone(), false));
        Some(busid)
    }

    /// The attach [`Plugs::next_attach`] gave has ended. Whether the device
    /// was removed meanwhile: it must be detached now.
    #[must_use]
    pub fn attach_ended(&self) -> bool {
        self.state()
            .attaching
            .take()
            .is_some_and(|(_, removed)| removed)
    }

    /// Has `busid` removed, with what that needs. Never waits.
    pub fn unplug(&self, busid: &str, removal: T) {
        let mut state = self.state();
        state.queue.remove(busid);
        state.due.retain(|b| b != busid);
        if let Some((attaching, removed)) = &mut state.attaching {
            *removed |= attaching == busid;
        }
        state.removals.push_back(removal);
        drop(state);
        self.changed.notify_all();
    }

    /// Waits for the next removal, oldest first. The caller carries it out
    /// and then calls [`Plugs::unplugged`].
    pub fn next_unplug(&self) -> T {
        let mut state = self.state();
        loop {
            if let Some(removal) = state.removals.pop_front() {
                state.removing = true;
                return removal;
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// The removal [`Plugs::next_unplug`] gave is done.
    pub fn unplugged(&self) {
        self.state().removing = false;
        self.changed.notify_all();
    }

    /// Waits up to `limit` for every removal asked for to be done. Whether
    /// they are.
    pub fn wait_unplugged(&self, limit: Duration) -> bool {
        let (state, _) = self
            .changed
            .wait_timeout_while(self.state(), limit, |state| !state.removals_done())
            .unwrap_or_else(PoisonError::into_inner);
        state.removals_done()
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;

    const LATER: Duration = Duration::from_secs(60);

    fn next(plugs: &Plugs<&'static str>, now: Instant) -> Option<String> {
        plugs.next_attach(now + LATER, |_| None)
    }

    #[test]
    fn devices_are_attached_one_at_a_time_in_slot_order() {
        let plugs = Plugs::<&str>::default();
        let now = Instant::now();
        for busid in ["1-1", "1-2", "1-3"] {
            plugs.plug(busid, now);
        }
        let slot = |busid: &str| match busid {
            "1-3" => Some(1),
            "1-1" => Some(2),
            _ => None,
        };
        assert_eq!(plugs.next_attach(now, slot), None, "not due yet");
        for expected in ["1-3", "1-1", "1-2"] {
            let given = plugs.next_attach(now + LATER, slot);
            assert_eq!(given.as_deref(), Some(expected));
            assert_eq!(plugs.next_attach(now + LATER, slot), None, "one at a time");
            assert!(!plugs.attach_ended());
        }
        assert_eq!(plugs.next_attach(now + LATER, slot), None);
    }

    #[test]
    fn nothing_is_attached_until_earlier_removals_are_done() {
        let plugs = Plugs::default();
        let now = Instant::now();
        plugs.unplug("1-1", "the old one");
        plugs.plug("1-2", now);
        assert_eq!(next(&plugs, now), None, "asked for");
        assert_eq!(plugs.next_unplug(), "the old one");
        assert_eq!(next(&plugs, now), None, "under way");
        assert!(!plugs.wait_unplugged(Duration::from_millis(1)));
        plugs.unplugged();
        assert!(plugs.wait_unplugged(Duration::ZERO));
        assert_eq!(next(&plugs, now).as_deref(), Some("1-2"));
    }

    #[test]
    fn a_device_removed_before_its_turn_is_never_attached() {
        let plugs = Plugs::default();
        let now = Instant::now();
        for busid in ["1-1", "1-2", "1-3", "1-4"] {
            plugs.plug(busid, now);
        }
        plugs.unplug("1-1", "waiting"); // still queued
        plugs.next_unplug();
        plugs.unplugged();
        assert_eq!(next(&plugs, now).as_deref(), Some("1-2"));
        plugs.unplug("1-3", "due"); // taken from the queue with 1-2
        assert!(!plugs.attach_ended(), "1-2 stays");
        plugs.next_unplug();
        plugs.unplugged();
        assert_eq!(next(&plugs, now).as_deref(), Some("1-4"));
    }

    #[test]
    fn a_device_removed_while_it_is_attached_is_detached_when_that_ends() {
        let plugs = Plugs::default();
        let now = Instant::now();
        plugs.plug("1-1", now);
        assert_eq!(next(&plugs, now).as_deref(), Some("1-1"));
        plugs.unplug("1-1", "gone");
        assert_eq!(
            plugs.next_unplug(),
            "gone",
            "without waiting for the attach"
        );
        plugs.unplugged();
        assert!(plugs.attach_ended());
        assert!(!plugs.attach_ended(), "once");
    }

    #[test]
    fn removals_come_in_order_and_wake_the_one_waiting() {
        let plugs = Arc::new(Plugs::default());
        let waiting = plugs.clone();
        let got = thread::spawn(move || {
            [(); 3].map(|()| {
                let removal = waiting.next_unplug();
                waiting.unplugged();
                removal
            })
        });
        for n in 1..=3 {
            plugs.unplug("1-1", n);
        }
        assert_eq!(got.join().unwrap(), [1, 2, 3]);
        assert!(plugs.wait_unplugged(LATER));
    }
}
