//! Links between two other servers of the cluster that are missing
//! (docs/clustering.md, "Joining").
//!
//! A server that joins is introduced to every other one once. Whichever was
//! off or out of reach then would never link with it: neither shows the
//! other online, nor the nodes it holds. So every server's status says whom
//! it links with, and one that both of a pair are connected to introduces
//! them again, waiting longer after each try.
//!
//! - [`unlinked`] finds the pairs this server is to introduce (no I/O).
//! - [`Mending`] is when each is next tried.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use serde_json::Value;

// =============================================================================
// Constants
// =============================================================================

/// How long a pair is seen unlinked before it's introduced: a server that
/// has just joined is being introduced already.
pub const MEND_AFTER: Duration = Duration::from_secs(60);
/// The longest wait between tries.
const MEND_MOST: Duration = Duration::from_secs(30 * 60);

// =============================================================================
// Types
// =============================================================================

/// The servers one links with, and whether each link is up; `None` if it
/// doesn't say (before 0.6.4).
pub type Links = Option<BTreeMap<String, bool>>;

/// Two servers without a link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair {
    /// Their ids, in order.
    pub ids: (String, String),
    /// Those of them that say they have no link to the other: one or both.
    pub lacking: Vec<String>,
}

impl Pair {
    /// Who is told of whom at try `number`, from 0: (told, introduced). The
    /// one told connects to the other, so with both lacking the link they
    /// take turns: a firewall may let only one of them through.
    #[must_use]
    pub fn turn(&self, number: u32) -> (&str, &str) {
        let told = &self.lacking[number as usize % self.lacking.len()];
        let (one, other) = &self.ids;
        (told, if told == one { other } else { one })
    }
}

/// When each unlinked pair is next introduced.
#[derive(Debug, Default)]
pub struct Mending {
    tries: BTreeMap<(String, String), (u32, Instant)>,
}

// =============================================================================
// Public API
// =============================================================================

/// The links in another server's `status`.
#[must_use]
pub fn links_in(status: &Value) -> Links {
    let links = status["links"].as_object()?;
    Some(
        links
            .iter()
            .map(|(id, up)| (id.clone(), up == true))
            .collect(),
    )
}

/// The pairs among `servers` (those connected to this one, `own_id`, and
/// the links each says it has) that have no link and that this server is to
/// introduce: of the servers both are connected to, the first by id does.
/// `clients` are those of them that are clients, whose introductions are
/// refused.
#[must_use]
pub fn unlinked(
    own_id: &str,
    servers: &BTreeMap<String, Links>,
    clients: &BTreeSet<String>,
) -> Vec<Pair> {
    let lacks = |id: &str, other: &str| {
        servers[id]
            .as_ref()
            .is_some_and(|links| !links.contains_key(other))
    };
    let up = |id: &str, other: &str| {
        servers[id]
            .as_ref()
            .is_some_and(|links| links.get(other) == Some(&true))
    };
    let mut pairs = Vec::new();
    for one in servers.keys() {
        for other in servers.keys().filter(|other| *other > one) {
            let mut lacking = Vec::new();
            if lacks(one, other) {
                lacking.push(one.clone());
            }
            if lacks(other, one) {
                lacking.push(other.clone());
            }
            // Only one that says its links does this at all.
            let another = servers.iter().any(|(id, links)| {
                links.is_some()
                    && !clients.contains(id)
                    && id.as_str() < own_id
                    && up(one, id)
                    && up(other, id)
            });
            if !lacking.is_empty() && !another {
                pairs.push(Pair {
                    ids: (one.clone(), other.clone()),
                    lacking,
                });
            }
        }
    }
    pairs
}

impl Mending {
    /// The first of `pairs` that is due, and the number of this try. Pairs
    /// no longer in it are forgotten; a new one waits `after` first.
    pub fn next(&mut self, pairs: &[Pair], after: Duration, now: Instant) -> Option<(Pair, u32)> {
        self.tries
            .retain(|ids, _| pairs.iter().any(|pair| pair.ids == *ids));
        for pair in pairs {
            let (number, due) = self
                .tries
                .entry(pair.ids.clone())
                .or_insert((0, now + after));
            if *due <= now {
                let this = *number;
                *due = now + (after * 2_u32.saturating_pow(this.min(16))).min(MEND_MOST.max(after));
                *number = this.saturating_add(1);
                return Some((pair.clone(), this));
            }
        }
        None
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use serde_json::json;

    fn unlinked(own_id: &str, servers: &BTreeMap<String, Links>) -> Vec<Pair> {
        super::unlinked(own_id, servers, &BTreeSet::new())
    }

    fn servers(all: &[(&str, Option<&[&str]>)]) -> BTreeMap<String, Links> {
        all.iter()
            .map(|(id, links)| {
                let links =
                    links.map(|links| links.iter().map(|id| ((*id).to_owned(), true)).collect());
                ((*id).to_owned(), links)
            })
            .collect()
    }

    #[test]
    fn a_status_says_its_links_from_0_6_4() {
        let links = links_in(&json!({ "links": { "B": true, "C": false } })).unwrap();
        assert_eq!(
            links,
            BTreeMap::from([("B".into(), true), ("C".into(), false)])
        );
        assert_eq!(links_in(&json!({ "nodes": [] })), None);
    }

    #[test]
    fn only_pairs_without_a_link_are_introduced() {
        let all = servers(&[("B", Some(&["A", "C"])), ("C", Some(&["A", "B"]))]);
        assert_eq!(unlinked("A", &all), []);
        let all = servers(&[("B", Some(&["A"])), ("C", Some(&["A"]))]);
        let pairs = unlinked("A", &all);
        assert_eq!(pairs.len(), 1);
        // They take turns.
        assert_eq!(pairs[0].turn(0), ("B", "C"));
        assert_eq!(pairs[0].turn(1), ("C", "B"));
        assert_eq!(pairs[0].turn(2), ("B", "C"));
        // A link that is down is still one: nothing to introduce.
        let mut all = servers(&[("B", Some(&["A", "C"])), ("C", Some(&["A", "B"]))]);
        all.get_mut("B")
            .unwrap()
            .as_mut()
            .unwrap()
            .insert("C".into(), false);
        assert_eq!(unlinked("A", &all), []);
    }

    #[test]
    fn a_server_that_doesnt_say_its_links_is_introduced_to_one_that_does() {
        let all = servers(&[("B", None), ("C", Some(&["A"]))]);
        let pairs = unlinked("A", &all);
        assert_eq!(pairs[0].turn(0), ("C", "B"));
        assert_eq!(pairs[0].turn(1), ("C", "B"));
        assert_eq!(unlinked("A", &servers(&[("B", None), ("C", None)])), []);
    }

    #[test]
    fn one_server_introduces_a_pair() {
        // A and D are both connected to B and C: A does it.
        let pair = [("B", Some(&["A", "D"][..])), ("C", Some(&["A", "D"][..]))];
        let mut for_a = servers(&pair);
        for_a.insert(
            "D".into(),
            servers(&[("D", Some(&["A", "B", "C"]))])["D"].clone(),
        );
        let mut for_d = servers(&pair);
        for_d.insert(
            "A".into(),
            servers(&[("A", Some(&["B", "C", "D"]))])["A"].clone(),
        );
        assert_eq!(unlinked("A", &for_a).len(), 1);
        assert_eq!(unlinked("D", &for_d), []);
        // Nor does a client, or one that is too old to do it.
        let clients = BTreeSet::from(["A".to_owned()]);
        assert_eq!(super::unlinked("D", &for_d, &clients).len(), 1);
        for_d.insert("A".into(), None);
        assert_eq!(unlinked("D", &for_d).len(), 1);
    }

    #[test]
    fn tries_come_further_and_further_apart() {
        let all = servers(&[("B", Some(&["A"])), ("C", Some(&["A"]))]);
        let pairs = unlinked("A", &all);
        let start = Instant::now();
        let mut mending = Mending::default();
        let mut at = Vec::new();
        for s in 0..=3 * 60 * 60 {
            let now = start + Duration::from_secs(s);
            if let Some((_, number)) = mending.next(&pairs, MEND_AFTER, now) {
                assert_eq!(number as usize, at.len());
                at.push(s);
            }
        }
        assert_eq!(at[..5], [60, 120, 240, 480, 960]);
        assert!(at.windows(2).all(|w| w[1] - w[0] <= 30 * 60), "{at:?}");
        assert!(at.len() >= 10, "{at:?}");
        // Linked meanwhile: it starts afresh if that is ever lost.
        assert!(mending.next(&[], MEND_AFTER, start).is_none());
        assert!(mending.next(&pairs, MEND_AFTER, start).is_none());
    }
}
