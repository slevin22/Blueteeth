//! Pausing a server (docs/clustering.md, "Pausing a server"; owner,
//! 2026-12-23): while one is being updated, say, it shares no settings with
//! the others, sends and takes no devices, chooses no rooms with them and
//! leaves the nodes on Wi-Fi to them. Its link stays, with its status, the
//! actions other servers' windows ask of it, and pausing itself.
//!
//! - Who is paused is an item per server in the shared table ([`PREFIX`]),
//!   and goes round in every server's status too ([`Pauses::say`]): the
//!   paused one gets nothing by the table.
//! - A server that doesn't know of this (0.5.0) is paused by the others,
//!   which send it nothing and take nothing from it.
//! - Two servers whose versions don't fit are paused towards each other
//!   without anybody asking ([`fits`]), until the older one is updated.

// =============================================================================
// Imports
// =============================================================================

use std::collections::BTreeMap;

use serde_json::{json, Value};

// =============================================================================
// Constants
// =============================================================================

/// Where the pauses are in the shared table: `paused/<server id>`.
pub const PREFIX: &str = "paused/";
/// This version.
pub const VERSION: &str = env!("BLUETEETH_VERSION");
/// The oldest version this one can share a cluster with. Raise it with a
/// change to what servers tell each other that an older one would take
/// wrongly or spoil, not for what it only ignores.
pub const OLDEST: &str = "0.5.0";

// =============================================================================
// Types
// =============================================================================

/// Whether a server is paused, and when that was last changed (ms).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pause {
    /// Paused now.
    pub on: bool,
    /// The change's time; the later of two counts.
    pub at: u64,
}

/// The pauses of a cluster, by server id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pauses(BTreeMap<String, Pause>);

// =============================================================================
// Public API
// =============================================================================

impl Pause {
    fn from_value(value: &Value) -> Option<Self> {
        Some(Self {
            on: value["on"].as_bool()?,
            at: value["at"].as_u64()?,
        })
    }

    /// Its item.
    #[must_use]
    pub fn to_value(self) -> Value {
        json!({"on": self.on, "at": self.at})
    }
}

impl Pauses {
    /// The pauses in the table's `items` under [`PREFIX`].
    #[must_use]
    pub fn of_items(items: &[(String, Value)]) -> Self {
        let read = |(id, value): &(String, Value)| Some((id.clone(), Pause::from_value(value)?));
        Self(items.iter().filter_map(read).collect())
    }

    /// Whether server `id` was paused by somebody.
    #[must_use]
    pub fn on(&self, id: &str) -> bool {
        self.0.get(id).is_some_and(|p| p.on)
    }

    /// Pausing or resuming `id` at `now_ms`, later than what is known of it
    /// whatever the clocks say.
    #[must_use]
    pub fn change(&self, id: &str, on: bool, now_ms: u64) -> Pause {
        let known = self.0.get(id).map_or(0, |p| p.at);
        Pause {
            on,
            at: now_ms.max(known.saturating_add(1)),
        }
    }

    /// The pauses as a status says them.
    #[must_use]
    pub fn say(&self) -> Value {
        self.0
            .iter()
            .map(|(id, pause)| (id.clone(), pause.to_value()))
            .collect::<serde_json::Map<_, _>>()
            .into()
    }

    /// What another server's status says that is news here.
    #[must_use]
    pub fn news(&self, said: &Value) -> Vec<(String, Pause)> {
        let said = said.as_object().into_iter().flatten();
        said.filter(|(id, _)| super::is_computer_id(id))
            .filter_map(|(id, value)| Some((id.clone(), Pause::from_value(value)?)))
            .filter(|(id, pause)| self.0.get(id).is_none_or(|known| pause.at > known.at))
            .collect()
    }
}

fn parse(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.trim().split(['.', '-', '+']);
    let mut next = || parts.next()?.parse().ok();
    Some([next()?, next()?, next()?])
}

/// Whether two servers can share a cluster: neither is older than the other's
/// oldest. `theirs` and `their_oldest` are what a status says; one that says
/// neither is 0.5.0, from before it was said.
#[must_use]
pub fn fits(
    (ours, our_oldest): (&str, &str),
    theirs: Option<&str>,
    their_oldest: Option<&str>,
) -> bool {
    let old_enough = |version: &str, oldest: &str| match (parse(version), parse(oldest)) {
        (Some(version), Some(oldest)) => version >= oldest,
        _ => true, // not a version: no known reason
    };
    old_enough(theirs.unwrap_or("0.5.0"), our_oldest)
        && old_enough(ours, their_oldest.unwrap_or("0.0.0"))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "RC0000000000000A";
    const B: &str = "RC0000000000000B";

    #[test]
    fn the_latest_change_counts_wherever_it_comes_from() {
        let none = Pauses::default();
        assert!(!none.on(A));
        let paused = none.change(A, true, 1000);
        let here = Pauses::of_items(&[(A.into(), paused.to_value())]);
        assert!(here.on(A) && !here.on(B));
        assert_eq!(none.news(&here.say()), [(A.to_owned(), paused)]);
        assert!(here.news(&here.say()).is_empty(), "known already");
        // Resumed by a server whose clock is behind.
        let resumed = here.change(A, false, 10);
        assert!(resumed.at > paused.at && !resumed.on);
        let said = json!({A: resumed.to_value(), "nonsense": {"on": true, "at": 9},
                          B: {"on": "yes"}});
        assert_eq!(here.news(&said), [(A.to_owned(), resumed)]);
    }

    #[test]
    fn versions_that_dont_fit_are_told_by_either_side() {
        let us = ("0.7.0", "0.6.0");
        assert!(fits(us, Some("0.6.0"), Some("0.5.0")));
        assert!(fits(us, Some("0.7.1-1.fc45"), Some("0.7.0")));
        assert!(!fits(us, Some("0.5.9"), Some("0.5.0")), "too old for us");
        assert!(!fits(us, Some("0.9.0"), Some("0.8.0")), "we're too old");
        assert!(!fits(us, None, None), "0.5.0 says nothing");
        assert!(fits(("0.5.0", "0.5.0"), None, None));
        assert!(fits(us, Some("next"), None));
        // As this version is.
        assert!(fits((VERSION, OLDEST), Some(VERSION), Some(OLDEST)));
        assert!(fits((VERSION, OLDEST), None, None), "0.5.0 still fits");
    }
}
