//! Which Joy-Con joins which: the book of Joy-Cons in pair mode, kept by
//! the whole service (behind a mutex), since the two halves of a pair can
//! be connected through different nodes. Classic Joy-Cons page the shared
//! Bluetooth address and the first node to answer wins, so halves of a set
//! often land on different nodes, and a half can drop and come back
//! through another.
//!
//! Each node presents its own devices (their lifetime stays on its thread);
//! the book only says which pair device a Joy-Con joins ([`Partners::plan`])
//! and asks a node to present one of its Joy-Cons again when that one's
//! pair changes under it ([`Partners::take_asks`]).
//!
//! The rule, for a Joy-Con in pair mode that connects (or is presented
//! again because a setting changed):
//!
//! 1. The same Joy-Con still in a pair through another node (that node
//!    hasn't noticed it's gone yet): it takes its place back.
//! 2. A chosen partner (its own `joycon_partner`, or else a Joy-Con that
//!    chose it: a choice works both ways): it joins only that one, if it's
//!    presented in pair mode, on the other side, and not waiting for or
//!    paired with a different chosen partner. If an automatic match has
//!    that one, it takes the place and the displaced half is presented
//!    again (it waits alone, or joins another by this rule).
//! 3. Automatic: the Joy-Con of the other side that's waiting alone, hasn't
//!    chosen another, and isn't chosen by another. Its last partner first
//!    (so a half that drops and comes back through another node rejoins its
//!    pair), else the most recently connected. If its last partner is
//!    about to be presented again (their pair was split to rebuild both),
//!    it waits for that one instead.
//! 4. Otherwise it waits alone, as a pair device of one, for the other half
//!    to join it.

// =============================================================================
// Imports
// =============================================================================

use std::collections::HashMap;

use log::info;

use super::{Pair, Role};

// =============================================================================
// Types
// =============================================================================

/// A Bluetooth address, as the tunnel carries it.
pub type Address = [u8; 6];

/// A Joy-Con in pair mode: where it's presented and what it wants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// The node it's connected through.
    pub node: String,
    /// Its tunnel device number on that node.
    pub dev: u8,
    /// Its Bluetooth address.
    pub address: Address,
    /// [`Role::Left`] or [`Role::Right`].
    pub side: Role,
    /// The partner the owner chose for it, or `None` for automatic.
    pub chosen: Option<Address>,
}

/// One Joy-Con in the book.
#[derive(Debug)]
struct Entry<H> {
    member: Member,
    /// When it connected, in connection order.
    seq: u64,
    /// The pair device it's in, and that device's handle; `None` once it
    /// lost its place (its pair was split, or another took its place) and
    /// until its node presents it again.
    pair: Option<(Pair, H)>,
}

/// Joy-Cons in pair mode on every node, and the pair device each is in.
/// `H` is the presented device's handle.
#[derive(Debug)]
pub struct Partners<H> {
    entries: Vec<Entry<H>>,
    /// The last connection's number.
    seq: u64,
    /// Each Joy-Con's latest connection number, by address.
    connected: HashMap<Address, u64>,
    /// Each Joy-Con's last partner, by address.
    last: HashMap<Address, Address>,
    /// Joy-Cons their node should present again: node and address.
    asks: Vec<(String, Address)>,
}

// =============================================================================
// Public API
// =============================================================================

impl<H> Default for Partners<H> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            seq: 0,
            connected: HashMap::new(),
            last: HashMap::new(),
            asks: Vec::new(),
        }
    }
}

impl<H: Clone> Partners<H> {
    /// A Joy-Con (or any device) has just connected: it's now the most
    /// recently connected.
    pub fn connected(&mut self, address: Address) {
        self.seq += 1;
        self.connected.insert(address, self.seq);
    }

    /// The pair device `me` joins, by the rule above; `None` if it waits
    /// alone, as a new pair device.
    #[must_use]
    pub fn plan(&self, me: &Member) -> Option<(Pair, H)> {
        let own = self
            .entries
            .iter()
            .find(|e| e.member.address == me.address && !self.is(e, me) && e.pair.is_some());
        if let Some(own) = own {
            return own.pair.clone();
        }
        if let Some(wanted) = me.chosen.or_else(|| self.chooser_of(me)) {
            return self.plan_chosen(me, wanted);
        }
        let last = self.last.get(&me.address);
        let last_returning = last.is_some_and(|last| {
            self.entries.iter().any(|e| {
                e.member.address == *last
                    && e.pair.is_none()
                    && e.member.side != me.side
                    && e.member.chosen.is_none()
            })
        });
        if last_returning {
            return None; // its pair was split to present both again: wait for it
        }
        self.entries
            .iter()
            .filter(|e| {
                e.member.side != me.side
                    && e.member.address != me.address
                    && e.member.chosen.is_none()
                    && !self.reserved(e.member.address, me.address)
                    && e.pair.as_ref().is_some_and(|(p, _)| p.has_room(me.side))
            })
            .max_by_key(|e| (Some(&e.member.address) == last, e.seq))
            .and_then(|e| e.pair.clone())
    }

    /// `me` is now in `pair` (joined it, or a new one of its own). A half
    /// of the same side that was in it lost its place: it's asked to be
    /// presented again (unless it's `me` through another node).
    pub fn add(&mut self, me: Member, pair: Pair, handle: H) {
        self.entries.retain(|e| !Self::is_at(e, &me.node, me.dev));
        for entry in &mut self.entries {
            let Some((theirs, _)) = &entry.pair else {
                continue;
            };
            if !theirs.same(&pair) {
                continue;
            }
            if entry.member.side == me.side {
                entry.pair = None;
                if entry.member.address != me.address {
                    info!(
                        "{}: its chosen partner took its place; presenting it again",
                        text(&entry.member.address)
                    );
                    self.asks
                        .push((entry.member.node.clone(), entry.member.address));
                }
            } else {
                self.last.insert(me.address, entry.member.address);
                self.last.insert(entry.member.address, me.address);
            }
        }
        let seq = self.connected.get(&me.address).copied().unwrap_or(0);
        self.entries.push(Entry {
            member: me,
            seq,
            pair: Some((pair, handle)),
        });
    }

    /// Tunnel device `dev` on `node` is no longer presented (it left its
    /// pair device, if it was in one).
    pub fn left(&mut self, node: &str, dev: u8) {
        self.entries.retain(|e| !Self::is_at(e, node, dev));
    }

    /// Device `dev` on `node` is about to be presented again: its pair is
    /// split, so no one joins it meanwhile. Returns the other halves that
    /// were in it, node and address, to be presented again too.
    pub fn split(&mut self, node: &str, dev: u8) -> Vec<(String, Address)> {
        let Some(pair) = self
            .entries
            .iter()
            .find(|e| Self::is_at(e, node, dev))
            .and_then(|e| e.pair.as_ref())
            .map(|(p, _)| p.clone())
        else {
            return Vec::new();
        };
        let mut others = Vec::new();
        for entry in &mut self.entries {
            if entry.pair.as_ref().is_some_and(|(p, _)| p.same(&pair)) {
                entry.pair = None;
                if !Self::is_at(entry, node, dev) {
                    others.push((entry.member.node.clone(), entry.member.address));
                }
            }
        }
        others
    }

    /// Asks `node` to present the Joy-Con at `address` again.
    pub fn ask(&mut self, node: &str, address: Address) {
        if !self.asks.iter().any(|(n, a)| n == node && *a == address) {
            self.asks.push((node.to_owned(), address));
        }
    }

    /// The Joy-Cons `node` is asked to present again.
    pub fn take_asks(&mut self, node: &str) -> Vec<Address> {
        let mut taken = Vec::new();
        self.asks.retain(|(n, a)| {
            let mine = n == node;
            if mine {
                taken.push(*a);
            }
            !mine
        });
        taken
    }

    /// The Joy-Con paired with the one at `address` now, if any.
    #[must_use]
    pub fn partner(&self, address: &Address) -> Option<Address> {
        // The same Joy-Con can have more than one entry (an old one on
        // another node, not in a pair): the one in a pair counts.
        let (pair, _) = self
            .entries
            .iter()
            .filter(|e| e.member.address == *address)
            .find_map(|e| e.pair.as_ref())?;
        self.entries
            .iter()
            .find(|e| {
                e.member.address != *address && e.pair.as_ref().is_some_and(|(p, _)| p.same(pair))
            })
            .map(|e| e.member.address)
    }
}

// =============================================================================
// Helpers
// =============================================================================

impl<H: Clone> Partners<H> {
    fn is_at(entry: &Entry<H>, node: &str, dev: u8) -> bool {
        entry.member.node == node && entry.member.dev == dev
    }

    fn is(&self, entry: &Entry<H>, me: &Member) -> bool {
        Self::is_at(entry, &me.node, me.dev)
    }

    /// The most recently connected Joy-Con of the other side that chose `me`.
    fn chooser_of(&self, me: &Member) -> Option<Address> {
        self.entries
            .iter()
            .filter(|e| e.member.chosen == Some(me.address) && e.member.side != me.side)
            .max_by_key(|e| e.seq)
            .map(|e| e.member.address)
    }

    /// Whether a Joy-Con other than `me` chose the one at `address`.
    fn reserved(&self, address: Address, me: Address) -> bool {
        self.entries
            .iter()
            .any(|e| e.member.chosen == Some(address) && e.member.address != me)
    }

    /// The pair device of `wanted`, `me`'s chosen partner, if `me` can join
    /// it (taking an automatic match's place).
    fn plan_chosen(&self, me: &Member, wanted: Address) -> Option<(Pair, H)> {
        let partner = self
            .entries
            .iter()
            .find(|e| e.member.address == wanted && e.pair.is_some())?;
        if partner.member.side == me.side || partner.member.chosen.is_some_and(|c| c != me.address)
        {
            return None;
        }
        let (pair, handle) = partner.pair.as_ref()?;
        if !pair.has_room(me.side) {
            let occupant = self.entries.iter().find(|e| {
                e.member.side == me.side && e.pair.as_ref().is_some_and(|(p, _)| p.same(pair))
            })?;
            if occupant.member.address != me.address && occupant.member.chosen == Some(wanted) {
                return None; // a different chosen pairing has it
            }
        }
        Some((pair.clone(), handle.clone()))
    }
}

fn text(address: &Address) -> String {
    address
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::super::{build, tests::switch_dev, JOYCON_L, JOYCON_R};
    use super::*;
    use crate::profile::tuning::TuningCell;

    fn member(node: &str, dev: u8, side: Role, chosen: Option<u8>) -> Member {
        Member {
            node: node.to_owned(),
            dev,
            address: addr(dev),
            side,
            chosen: chosen.map(addr),
        }
    }

    fn addr(dev: u8) -> Address {
        [0x98, 0xB6, 0xE9, 0x00, 0x00, dev]
    }

    /// Presents `me` as a node does: joins what the plan says, or starts a
    /// pair device of its own (its handle is its own device number).
    fn present(book: &mut Partners<u8>, me: &Member) -> u8 {
        present_as(book, me).0
    }

    fn present_as(book: &mut Partners<u8>, me: &Member) -> (u8, super::super::Converter) {
        let (tx, _rx) = std::sync::mpsc::channel();
        let product = if me.side == Role::Left {
            JOYCON_L
        } else {
            JOYCON_R
        };
        let dev = switch_dev(me.dev, product, "Joy-Con");
        let (pair, handle, converter) = match book.plan(me) {
            Some((pair, handle)) => {
                let converter = pair.join(&dev, me.side, tx);
                (pair, handle, converter)
            }
            None => {
                let (_device, converter) =
                    build(&dev, me.side, false, false, tx, TuningCell::default()).unwrap();
                (converter.pair().unwrap(), me.dev, converter)
            }
        };
        book.add(me.clone(), pair, handle);
        (handle, converter)
    }

    #[test]
    fn automatic_takes_the_most_recently_connected_waiting_half() {
        let mut book = Partners::default();
        for dev in 1..=3 {
            book.connected(addr(dev));
        }
        assert_eq!(present(&mut book, &member("A", 1, Role::Left, None)), 1);
        assert_eq!(present(&mut book, &member("B", 2, Role::Left, None)), 2);
        assert_eq!(present(&mut book, &member("A", 3, Role::Right, None)), 2);
        assert_eq!(book.partner(&addr(3)), Some(addr(2)));
    }

    #[test]
    fn a_choice_works_both_ways_and_beats_automatic() {
        let mut book = Partners::default();
        for dev in 1..=4 {
            book.connected(addr(dev));
        }
        // Left 1 chose right 4; right 3 (automatic) can't have it.
        present(&mut book, &member("A", 1, Role::Left, Some(4)));
        assert_eq!(present(&mut book, &member("A", 3, Role::Right, None)), 3);
        // Right 4, on automatic, joins the one that chose it.
        assert_eq!(present(&mut book, &member("B", 4, Role::Right, None)), 1);
        assert_eq!(book.partner(&addr(1)), Some(addr(4)));
    }

    #[test]
    fn a_chosen_partner_takes_an_automatic_matchs_place() {
        let mut book = Partners::default();
        present(&mut book, &member("A", 1, Role::Left, None));
        present(&mut book, &member("A", 2, Role::Right, None));
        assert_eq!(book.partner(&addr(1)), Some(addr(2)));
        assert_eq!(present(&mut book, &member("B", 3, Role::Right, Some(1))), 1);
        assert_eq!(book.partner(&addr(1)), Some(addr(3)));
        assert_eq!(book.take_asks("A"), vec![addr(2)], "the displaced half");
        assert!(book.take_asks("A").is_empty());
        // A different chosen pairing isn't taken over.
        assert_eq!(present(&mut book, &member("B", 4, Role::Right, Some(1))), 4);
        assert_eq!(book.partner(&addr(1)), Some(addr(3)));
    }

    #[test]
    fn a_half_back_through_another_node_rejoins_its_last_partner() {
        let mut book = Partners::default();
        for dev in [1, 2, 3] {
            book.connected(addr(dev));
        }
        present(&mut book, &member("A", 1, Role::Left, None));
        let (_, right) = present_as(&mut book, &member("A", 3, Role::Right, None));
        present(&mut book, &member("B", 2, Role::Left, None));
        assert!(!right.leave(), "left 1 keeps the pair device");
        book.left("A", 3);
        book.connected(addr(3));
        // Left 2 connected more recently, but right 3 was with left 1.
        assert_eq!(present(&mut book, &member("B", 3, Role::Right, None)), 1);
    }

    #[test]
    fn the_partner_is_found_past_an_old_entry_out_of_its_pair() {
        let mut book = Partners::default();
        // Right 2 on node B, alone, then split: an entry with no pair, first.
        present(&mut book, &member("B", 2, Role::Right, None));
        assert!(book.split("B", 2).is_empty());
        // Then it pairs with left 1 through node A.
        assert_eq!(present(&mut book, &member("A", 1, Role::Left, None)), 1);
        assert_eq!(present(&mut book, &member("A", 2, Role::Right, None)), 1);
        assert_eq!(book.partner(&addr(2)), Some(addr(1)));
        assert_eq!(book.partner(&addr(1)), Some(addr(2)));
    }

    #[test]
    fn a_split_pair_takes_no_one_until_presented_again() {
        let mut book = Partners::default();
        present(&mut book, &member("A", 1, Role::Left, None));
        present(&mut book, &member("B", 2, Role::Right, None));
        present(&mut book, &member("C", 3, Role::Right, None));
        assert_eq!(book.split("A", 1), vec![("B".to_owned(), addr(2))]);
        assert!(book.plan(&member("C", 4, Role::Right, None)).is_none());
        assert!(book.split("B", 2).is_empty(), "already split");
        // Presented again, the left waits for its partner, not right 3.
        book.left("A", 1);
        assert_eq!(present(&mut book, &member("A", 1, Role::Left, None)), 1);
        book.left("B", 2);
        assert_eq!(present(&mut book, &member("B", 2, Role::Right, None)), 1);
    }
}
