//! Player numbers (docs/gui-plan.md §4.4): which slot each connected
//! gamepad has, and the order virtual devices are attached to Windows in.
//!
//! [`SlotTable`] is the one source of truth for slots; the window shows
//! it and each node's thread shows a device's number on its lights from it.
//!
//! - A player is one gamepad, or a Joy-Con pair's two halves (one virtual
//!   controller). Keyboards, mice and other devices without a gamepad
//!   profile are never players.
//! - A device **pinned** to slot N (`player = "N"`) gets N whenever it's
//!   connected. A pin beyond the slot count plays as Auto.
//! - **Auto** players take the lowest free slot when they connect, in the
//!   order they connected.
//! - `on_leave = keep`: the others keep their numbers when a player leaves.
//!   `close`: Auto players above the gap move down to close it; pinned
//!   players never move.
//! - `pinned_away = hold`: a pinned device's slot stays empty while it's
//!   away. `lend`: an Auto player may use it meanwhile; when the pinned
//!   device comes back the Auto player moves to the lowest free slot.
//! - More players than slots: the extra ones get no number, and take one
//!   (in connect order) when one frees up.
//! - **The computer's number** (`host_player`): when Windows, Steam or a
//!   game sets an Auto player's lights to a player number, the player takes
//!   that slot, if it's one there is and no pinned (or held) device has it.
//!   An Auto player without one there moves to the lowest free slot. If two
//!   are given the same number, the one that connected first has it. Closing
//!   gaps never moves a player off the number it was given.
//!
//! [`AttachQueue`] holds virtual devices for a moment before they're
//! attached, so devices presented around the same time (service start, a
//! node coming up) are attached in slot order and XInput, which numbers
//! controllers in the order they arrive, usually agrees. Windows has the
//! last word, so this is best effort.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

// =============================================================================
// Constants
// =============================================================================

/// The most slots there can be.
pub const MAX_SLOTS: u8 = 8;

/// How long after the last virtual device was exported the waiting ones are
/// attached, in slot order.
pub const ATTACH_WINDOW: Duration = Duration::from_millis(300);

/// The longest a virtual device waits to be attached, however many keep
/// coming.
pub const ATTACH_WAIT_MAX: Duration = Duration::from_secs(1);

// =============================================================================
// Types
// =============================================================================

/// What happens to the other players' numbers when one leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnLeave {
    /// They keep them (`keep`).
    #[default]
    Keep,
    /// Auto players above the gap move down (`close`).
    Close,
}

/// A pinned device's slot while the device is away.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PinnedAway {
    /// It stays empty (`hold`).
    #[default]
    Hold,
    /// An Auto player may use it until the device is back (`lend`).
    Lend,
}

/// The settings slots are given by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rules {
    /// How many slots there are, 1 to [`MAX_SLOTS`].
    pub slots: u8,
    /// See [`OnLeave`].
    pub on_leave: OnLeave,
    /// See [`PinnedAway`].
    pub pinned_away: PinnedAway,
    /// Each pinned device's slot, by address.
    pub pins: BTreeMap<String, u8>,
}

/// One player: a gamepad, or a Joy-Con pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Player {
    /// Its devices' addresses: one, or a Joy-Con pair's two (the first to
    /// connect first).
    pub members: Vec<String>,
    /// When it connected, as a count: lower connected earlier.
    order: u64,
    /// Its slot, if it has one.
    pub slot: Option<u8>,
}

/// Which slot each player has.
#[derive(Debug, Clone, Default)]
pub struct SlotTable {
    rules: Rules,
    /// The players there are, in connect order.
    players: Vec<Player>,
    next_order: u64,
    /// The number the computer gave each device, by address, while it's
    /// connected.
    host: BTreeMap<String, u8>,
}

/// Virtual devices waiting to be attached, by bus ID.
#[derive(Debug, Default)]
pub struct AttachQueue {
    /// Bus IDs in the order they came, and when.
    pending: Vec<(String, Instant)>,
}

// =============================================================================
// Public API: rules
// =============================================================================

impl Default for Rules {
    fn default() -> Self {
        Self {
            slots: 4,
            on_leave: OnLeave::Keep,
            pinned_away: PinnedAway::Hold,
            pins: BTreeMap::new(),
        }
    }
}

impl Rules {
    /// The rules from the settings' words: `on_leave` `keep` or `close`,
    /// `pinned_away` `hold` or `lend` (anything else is the default), and
    /// each device's `player` (`auto` or `1`-`8`) by address.
    pub fn from_settings<'a>(
        slots: u8,
        on_leave: &str,
        pinned_away: &str,
        players: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Self {
        Self {
            slots: slots.clamp(1, MAX_SLOTS),
            on_leave: if on_leave == "close" {
                OnLeave::Close
            } else {
                OnLeave::Keep
            },
            pinned_away: if pinned_away == "lend" {
                PinnedAway::Lend
            } else {
                PinnedAway::Hold
            },
            pins: players
                .into_iter()
                .filter_map(|(address, player)| {
                    player
                        .parse::<u8>()
                        .ok()
                        .filter(|n| (1..=MAX_SLOTS).contains(n))
                        .map(|n| (address.to_owned(), n))
                })
                .collect(),
        }
    }

    /// The slot `address` is pinned to, if it's pinned to one there is.
    #[must_use]
    pub fn pin(&self, address: &str) -> Option<u8> {
        self.pins
            .get(address)
            .copied()
            .filter(|n| (1..=self.slots).contains(n))
    }
}

impl Player {
    /// The address it's known by: its first device's.
    #[must_use]
    pub fn address(&self) -> &str {
        self.members.first().map_or("", String::as_str)
    }
}

// =============================================================================
// Public API: the slot table
// =============================================================================

impl SlotTable {
    /// The rules in use.
    #[must_use]
    pub fn rules(&self) -> &Rules {
        &self.rules
    }

    /// The players there are, in connect order.
    #[must_use]
    pub fn players(&self) -> &[Player] {
        &self.players
    }

    /// New rules (the settings changed). Returns whether any device's slot
    /// changed.
    pub fn set_rules(&mut self, rules: Rules) -> bool {
        if rules == self.rules {
            return false;
        }
        let before = self.assignment();
        self.rules = rules;
        self.settle();
        self.assignment() != before
    }

    /// The players there are now: each a group of device addresses (one
    /// gamepad, or a Joy-Con pair's halves), in the order the devices
    /// first connected. A group sharing a device with a player already
    /// there is that player; the others are new and connect in this order;
    /// players with no group have left. Returns whether any device's slot
    /// changed.
    pub fn update(&mut self, live: &[Vec<String>]) -> bool {
        let before = self.assignment();
        let mut old = std::mem::take(&mut self.players);
        let mut players = Vec::with_capacity(live.len());
        for group in live.iter().filter(|g| !g.is_empty()) {
            let found = old
                .iter()
                .position(|p| group.iter().any(|a| p.members.contains(a)));
            let player = match found {
                Some(index) => {
                    let mut player = old.remove(index);
                    // The halves it had first stay first.
                    let mut members: Vec<String> = player
                        .members
                        .iter()
                        .filter(|a| group.contains(a))
                        .cloned()
                        .collect();
                    let joined: Vec<String> = group
                        .iter()
                        .filter(|a| !members.contains(a))
                        .cloned()
                        .collect();
                    members.extend(joined);
                    player.members = members;
                    player
                }
                None => {
                    let player = Player {
                        members: group.clone(),
                        order: self.next_order,
                        slot: None,
                    };
                    self.next_order += 1;
                    player
                }
            };
            players.push(player);
        }
        players.sort_by_key(|p| p.order);
        self.players = players;
        let live: BTreeSet<&String> = self.players.iter().flat_map(|p| &p.members).collect();
        self.host.retain(|address, _| live.contains(address));
        self.settle();
        self.assignment() != before
    }

    /// The computer gave `address` player number `n` (or, with `None`, it
    /// was presented afresh and hasn't yet). Returns whether any device's
    /// slot changed.
    pub fn set_host_player(&mut self, address: &str, n: Option<u8>) -> bool {
        let known = self.host.get(address).copied();
        if known == n {
            return false;
        }
        match n {
            Some(n) => self.host.insert(address.to_owned(), n),
            None => self.host.remove(address),
        };
        let before = self.assignment();
        self.settle();
        self.assignment() != before
    }

    /// The number the computer gave `address`, if any.
    #[must_use]
    pub fn host_player(&self, address: &str) -> Option<u8> {
        self.host.get(address).copied()
    }

    /// The slot of the player `address` is part of, if it has one.
    #[must_use]
    pub fn slot_of(&self, address: &str) -> Option<u8> {
        self.player_of(address).and_then(|p| p.slot)
    }

    /// The player `address` is part of, if it's playing.
    #[must_use]
    pub fn player_of(&self, address: &str) -> Option<&Player> {
        self.players
            .iter()
            .find(|p| p.members.iter().any(|a| a == address))
    }

    /// Pinned devices that are away, with their slot: the slot is held for
    /// them ([`PinnedAway::Hold`]) or lent out ([`PinnedAway::Lend`]).
    #[must_use]
    pub fn away_pins(&self) -> Vec<(u8, String)> {
        let live: BTreeSet<&str> = self
            .players
            .iter()
            .flat_map(|p| p.members.iter().map(String::as_str))
            .collect();
        let mut away: Vec<(u8, String)> = self
            .rules
            .pins
            .iter()
            .filter(|(address, _)| !live.contains(address.as_str()))
            .filter_map(|(address, _)| self.rules.pin(address).map(|n| (n, address.clone())))
            .collect();
        away.sort();
        away
    }
}

// =============================================================================
// Public API: attach order
// =============================================================================

impl AttachQueue {
    /// A virtual device was exported at `now` and waits to be attached.
    pub fn push(&mut self, busid: &str, now: Instant) {
        self.pending.retain(|(b, _)| b != busid);
        self.pending.push((busid.to_owned(), now));
    }

    /// Takes a waiting virtual device out (it's being removed). Returns
    /// whether it was waiting.
    pub fn remove(&mut self, busid: &str) -> bool {
        let before = self.pending.len();
        self.pending.retain(|(b, _)| b != busid);
        self.pending.len() != before
    }

    /// When the waiting devices are due: [`ATTACH_WINDOW`] after the last
    /// came, or [`ATTACH_WAIT_MAX`] after the first, whichever is sooner.
    #[must_use]
    pub fn due_at(&self) -> Option<Instant> {
        let first = self.pending.first()?.1;
        let last = self.pending.last()?.1;
        Some((last + ATTACH_WINDOW).min(first + ATTACH_WAIT_MAX))
    }

    /// The waiting bus IDs if they're due at `now`, in the order to attach
    /// them: by `slot_of` (players' slots, lowest first), then those with
    /// no slot in the order they came. Empty if not due yet.
    pub fn take_due(&mut self, now: Instant, slot_of: impl Fn(&str) -> Option<u8>) -> Vec<String> {
        if self.due_at().is_none_or(|at| now < at) {
            return Vec::new();
        }
        let mut due: Vec<(u8, usize, String)> = self
            .pending
            .drain(..)
            .enumerate()
            .map(|(index, (busid, _))| (slot_of(&busid).unwrap_or(u8::MAX), index, busid))
            .collect();
        due.sort();
        due.into_iter().map(|(_, _, busid)| busid).collect()
    }
}

// =============================================================================
// Helpers
// =============================================================================

impl SlotTable {
    /// Every playing device's slot, by address.
    fn assignment(&self) -> BTreeMap<String, Option<u8>> {
        self.players
            .iter()
            .flat_map(|p| p.members.iter().map(move |a| (a.clone(), p.slot)))
            .collect()
    }

    /// Gives every player its slot by the rules, from the slots they had.
    fn settle(&mut self) {
        let rules = &self.rules;
        let slots = usize::from(rules.slots.clamp(1, MAX_SLOTS));
        // taken[n]: slot n is a pinned player's or held for one (index 0
        // unused).
        let mut taken = [false; MAX_SLOTS as usize + 1];
        let mut pinned = vec![false; self.players.len()];
        // 1. Pinned players own their slot (if two claim one, the first).
        for (index, player) in self.players.iter_mut().enumerate() {
            let pin = player.members.iter().filter_map(|a| rules.pin(a)).min();
            if let Some(n) = pin.filter(|&n| !taken[usize::from(n)]) {
                taken[usize::from(n)] = true;
                player.slot = Some(n);
                pinned[index] = true;
            }
        }
        // 2. A pinned device that's away has its slot held, if so chosen.
        if rules.pinned_away == PinnedAway::Hold {
            let live: BTreeSet<&str> = self
                .players
                .iter()
                .flat_map(|p| p.members.iter().map(String::as_str))
                .collect();
            for address in rules.pins.keys() {
                if let Some(n) = rules
                    .pin(address)
                    .filter(|_| !live.contains(address.as_str()))
                {
                    taken[usize::from(n)] = true;
                }
            }
        }
        // 3. Auto players take the number the computer gave them, if it's
        // free (if two were given one, the first).
        let mut hosted = vec![false; self.players.len()];
        for (index, player) in self.players.iter_mut().enumerate() {
            if pinned[index] {
                continue;
            }
            let given = player
                .members
                .iter()
                .find_map(|a| self.host.get(a))
                .copied();
            if let Some(n) = given.filter(|&n| usize::from(n) <= slots && !taken[usize::from(n)]) {
                taken[usize::from(n)] = true;
                player.slot = Some(n);
                hosted[index] = true;
            }
        }
        let open = taken; // slots the other Auto players may have
                          // 4. Auto players keep the slot they had while it's still theirs.
        for (index, player) in self.players.iter_mut().enumerate() {
            if pinned[index] || hosted[index] {
                continue;
            }
            match player.slot.map(usize::from) {
                Some(n) if n <= slots && !taken[n] => taken[n] = true,
                _ => player.slot = None,
            }
        }
        // 5. The rest take the lowest free slot, in connect order.
        for (index, player) in self.players.iter_mut().enumerate() {
            if pinned[index] || hosted[index] || player.slot.is_some() {
                continue;
            }
            if let Some(n) = (1..=slots).find(|&n| !taken[n]) {
                taken[n] = true;
                player.slot = u8::try_from(n).ok();
            }
        }
        // 6. Closing gaps: Auto players, in slot order, move down to the
        // lowest slots that aren't pinned, held or given by the computer.
        if rules.on_leave == OnLeave::Close {
            let mut autos: Vec<(u8, usize)> = self
                .players
                .iter()
                .enumerate()
                .filter(|(index, _)| !pinned[*index] && !hosted[*index])
                .filter_map(|(index, p)| p.slot.map(|n| (n, index)))
                .collect();
            autos.sort_unstable();
            let free = (1..=slots).filter(|&n| !open[n]);
            for ((_, index), n) in autos.into_iter().zip(free) {
                self.players[index].slot = u8::try_from(n).ok();
            }
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    fn rules(slots: u8, on_leave: &str, pinned_away: &str, pins: &[(&str, &str)]) -> Rules {
        Rules::from_settings(slots, on_leave, pinned_away, pins.iter().copied())
    }

    fn table(rules: Rules) -> SlotTable {
        let mut table = SlotTable::default();
        table.set_rules(rules);
        table
    }

    fn live(groups: &[&[&str]]) -> Vec<Vec<String>> {
        groups
            .iter()
            .map(|g| g.iter().map(|a| (*a).to_owned()).collect())
            .collect()
    }

    fn slots(table: &SlotTable, addresses: &[&str]) -> Vec<Option<u8>> {
        addresses.iter().map(|a| table.slot_of(a)).collect()
    }

    #[test]
    fn auto_players_take_the_lowest_free_slot_in_connect_order() {
        let mut t = table(Rules::default());
        assert!(t.update(&live(&[&["A"]])));
        assert!(t.update(&live(&[&["A"], &["B"]])));
        assert!(!t.update(&live(&[&["A"], &["B"]])), "nothing changed");
        assert!(t.update(&live(&[&["A"], &["B"], &["C"]])));
        assert_eq!(slots(&t, &["A", "B", "C"]), [Some(1), Some(2), Some(3)]);
        // B leaves; the next to come fills its slot, not the end.
        t.update(&live(&[&["A"], &["C"]]));
        t.update(&live(&[&["A"], &["C"], &["D"]]));
        assert_eq!(slots(&t, &["A", "C", "D"]), [Some(1), Some(3), Some(2)]);
    }

    #[test]
    fn a_pinned_device_owns_its_slot_and_moves_an_auto_player_out() {
        let mut t = table(rules(4, "keep", "lend", &[("P", "1")]));
        t.update(&live(&[&["A"]]));
        assert_eq!(t.slot_of("A"), Some(1), "lent while P is away");
        t.update(&live(&[&["A"], &["B"]]));
        t.update(&live(&[&["A"], &["B"], &["P"]]));
        assert_eq!(slots(&t, &["P", "A", "B"]), [Some(1), Some(3), Some(2)]);
    }

    #[test]
    fn keep_leaves_gaps_and_close_closes_them_without_moving_pins() {
        for (on_leave, expected) in [
            ("keep", [Some(1), Some(3), Some(4)]),
            ("close", [Some(1), Some(2), Some(4)]),
        ] {
            // P pinned to 4; A, B, C auto at 1, 2, 3; B leaves.
            let mut t = table(rules(4, on_leave, "hold", &[("P", "4")]));
            t.update(&live(&[&["A"], &["B"], &["C"], &["P"]]));
            assert_eq!(
                slots(&t, &["A", "B", "C", "P"]),
                [Some(1), Some(2), Some(3), Some(4)]
            );
            t.update(&live(&[&["A"], &["C"], &["P"]]));
            assert_eq!(slots(&t, &["A", "C", "P"]), expected, "{on_leave}");
        }
        // Close: a pinned slot in the middle is stepped over, never taken.
        let mut t = table(rules(4, "close", "hold", &[("P", "2")]));
        t.update(&live(&[&["A"], &["P"], &["B"], &["C"]]));
        assert_eq!(
            slots(&t, &["A", "P", "B", "C"]),
            [Some(1), Some(2), Some(3), Some(4)]
        );
        t.update(&live(&[&["P"], &["B"], &["C"]]));
        assert_eq!(slots(&t, &["P", "B", "C"]), [Some(2), Some(1), Some(3)]);
    }

    #[test]
    fn hold_keeps_a_pinned_slot_empty_while_its_device_is_away() {
        let mut t = table(rules(4, "keep", "hold", &[("P", "1")]));
        t.update(&live(&[&["A"], &["B"]]));
        assert_eq!(slots(&t, &["A", "B"]), [Some(2), Some(3)]);
        assert_eq!(t.away_pins(), vec![(1, "P".to_owned())]);
        t.update(&live(&[&["A"], &["B"], &["P"]]));
        assert_eq!(slots(&t, &["P", "A", "B"]), [Some(1), Some(2), Some(3)]);
        assert!(t.away_pins().is_empty());
        // P leaves again: its slot stays empty, even when closing gaps.
        t.set_rules(rules(4, "close", "hold", &[("P", "1")]));
        t.update(&live(&[&["A"], &["B"]]));
        assert_eq!(slots(&t, &["A", "B"]), [Some(2), Some(3)]);
    }

    #[test]
    fn lend_lets_an_auto_player_borrow_until_the_pinned_one_returns() {
        let mut t = table(rules(4, "keep", "lend", &[("P", "2")]));
        t.update(&live(&[&["A"], &["B"], &["C"]]));
        assert_eq!(slots(&t, &["A", "B", "C"]), [Some(1), Some(2), Some(3)]);
        // P returns: B, on its slot, moves to the lowest free one.
        t.update(&live(&[&["A"], &["B"], &["C"], &["P"]]));
        assert_eq!(
            slots(&t, &["A", "B", "C", "P"]),
            [Some(1), Some(4), Some(3), Some(2)]
        );
        // P leaves: its slot is lent out to the next to come.
        t.update(&live(&[&["A"], &["B"], &["C"]]));
        assert_eq!(slots(&t, &["A", "B", "C"]), [Some(1), Some(4), Some(3)]);
        t.update(&live(&[&["A"], &["B"], &["C"], &["D"]]));
        assert_eq!(t.slot_of("D"), Some(2));
        // Closing gaps too: A leaving moves the Auto players down, into
        // the lent slot as well.
        t.set_rules(rules(4, "close", "lend", &[("P", "2")]));
        t.update(&live(&[&["B"], &["C"], &["D"]]));
        assert_eq!(slots(&t, &["D", "C", "B"]), [Some(1), Some(2), Some(3)]);
    }

    #[test]
    fn a_joycon_pair_is_one_player_through_joins_splits_and_moves() {
        let mut t = table(Rules::default());
        t.update(&live(&[&["L"], &["X"]]));
        assert_eq!(slots(&t, &["L", "X"]), [Some(1), Some(2)]);
        // R joins L's pair: the same player, no slot of its own.
        assert!(t.update(&live(&[&["L", "R"], &["X"]])));
        assert_eq!(slots(&t, &["L", "R", "X"]), [Some(1), Some(1), Some(2)]);
        assert_eq!(t.players().len(), 2);
        assert_eq!(t.player_of("R").unwrap().address(), "L");
        // L drops (moving nodes): the pair stays, as R.
        t.update(&live(&[&["R"], &["X"]]));
        assert_eq!(slots(&t, &["L", "R"]), [None, Some(1)]);
        t.update(&live(&[&["R", "L"], &["X"]]));
        assert_eq!(t.player_of("L").unwrap().address(), "R");
        assert_eq!(t.slot_of("L"), Some(1));
        // Split into singles: each is its own player.
        t.update(&live(&[&["R"], &["X"], &["L"]]));
        assert_eq!(slots(&t, &["R", "X", "L"]), [Some(1), Some(2), Some(3)]);
        // A pinned half pins the pair.
        t.set_rules(rules(4, "keep", "hold", &[("L", "4")]));
        t.update(&live(&[&["R", "L"], &["X"]]));
        assert_eq!(slots(&t, &["R", "L", "X"]), [Some(4), Some(4), Some(2)]);
    }

    #[test]
    fn players_beyond_the_slots_get_no_number_until_one_frees() {
        let mut t = table(rules(4, "keep", "hold", &[("P", "6")]));
        let all: &[&[&str]] = &[&["A"], &["B"], &["C"], &["D"], &["E"]];
        t.update(&live(all));
        assert_eq!(
            slots(&t, &["A", "B", "C", "D", "E"]),
            [Some(1), Some(2), Some(3), Some(4), None]
        );
        // P's pin is beyond 4 slots: it plays as Auto, and gets none.
        t.update(&live(&[&["A"], &["B"], &["C"], &["D"], &["E"], &["P"]]));
        assert_eq!(t.slot_of("P"), None);
        assert!(t.away_pins().is_empty(), "no slot 6 to hold");
        // B leaves: E, first in line, gets 2.
        t.update(&live(&[&["A"], &["C"], &["D"], &["E"], &["P"]]));
        assert_eq!(slots(&t, &["E", "P"]), [Some(2), None]);
        // 8 slots: P gets its own, the rest stay.
        t.set_rules(rules(8, "keep", "hold", &[("P", "6")]));
        assert_eq!(
            slots(&t, &["A", "C", "D", "E", "P"]),
            [Some(1), Some(3), Some(4), Some(2), Some(6)]
        );
        // Back to 4: those above move to free slots or none.
        t.update(&live(&[&["A"], &["C"], &["E"], &["P"]]));
        t.set_rules(rules(4, "keep", "hold", &[("P", "6")]));
        assert_eq!(
            slots(&t, &["A", "C", "E", "P"]),
            [Some(1), Some(3), Some(2), Some(4)]
        );
    }

    #[test]
    fn an_auto_player_takes_the_number_the_computer_gives_it() {
        let mut t = table(rules(4, "keep", "hold", &[]));
        t.update(&live(&[&["A"], &["B"]]));
        assert_eq!(slots(&t, &["A", "B"]), vec![Some(1), Some(2)]);
        // XInput numbered B first: B takes 1, A moves to the lowest free.
        assert!(t.set_host_player("B", Some(1)));
        assert_eq!(slots(&t, &["A", "B"]), vec![Some(2), Some(1)]);
        assert!(!t.set_host_player("B", Some(1)), "the same number again");
        // A number there isn't (5 of 4 slots) is ignored.
        assert!(!t.set_host_player("A", Some(5)));
        assert_eq!(slots(&t, &["A", "B"]), vec![Some(2), Some(1)]);
        // Given one when it leaves: forgotten, and it starts over when back.
        t.update(&live(&[&["A"]]));
        assert_eq!(t.host_player("B"), None);
        t.update(&live(&[&["A"], &["B"]]));
        assert_eq!(
            slots(&t, &["A", "B"]),
            vec![Some(2), Some(1)],
            "keep: A stays 2"
        );
    }

    #[test]
    fn a_pin_beats_the_computers_number_and_the_first_given_wins() {
        let mut t = table(rules(4, "keep", "hold", &[("P", "2")]));
        t.update(&live(&[&["A"], &["P"], &["C"]]));
        assert_eq!(slots(&t, &["A", "P", "C"]), vec![Some(1), Some(2), Some(3)]);
        // Given the pinned slot: not taken, so it keeps its own.
        t.set_host_player("A", Some(2));
        assert_eq!(slots(&t, &["A", "P", "C"]), vec![Some(1), Some(2), Some(3)]);
        // Two given 4: the first connected (A) has it; C takes the lowest
        // free slot, the 1 that A left.
        t.set_host_player("C", Some(4));
        assert_eq!(slots(&t, &["A", "P", "C"]), vec![Some(1), Some(2), Some(4)]);
        t.set_host_player("A", Some(4));
        assert_eq!(slots(&t, &["A", "P", "C"]), vec![Some(4), Some(2), Some(1)]);
        // A pinned device ignores the computer.
        t.set_host_player("P", Some(3));
        assert_eq!(t.slot_of("P"), Some(2));
    }

    #[test]
    fn closing_gaps_leaves_a_number_the_computer_gave() {
        let mut t = table(rules(4, "close", "hold", &[]));
        t.update(&live(&[&["A"], &["B"], &["C"]]));
        t.set_host_player("C", Some(3));
        t.update(&live(&[&["B"], &["C"]]));
        assert_eq!(slots(&t, &["B", "C"]), vec![Some(1), Some(3)]);
        // A Joy-Con pair is one player: a number given either half counts.
        t.update(&live(&[&["B"], &["C"], &["L", "R"]]));
        t.set_host_player("R", Some(2));
        assert_eq!(slots(&t, &["L", "R"]), vec![Some(2), Some(2)]);
    }

    #[test]
    fn rules_come_from_the_settings_words() {
        let r = rules(9, "close", "lend", &[("A", "2"), ("B", "auto"), ("C", "9")]);
        assert_eq!(r.slots, 8);
        assert_eq!(
            (r.on_leave, r.pinned_away),
            (OnLeave::Close, PinnedAway::Lend)
        );
        assert_eq!(r.pins.len(), 1);
        assert_eq!(r.pin("A"), Some(2));
        let r = rules(1, "x", "y", &[("A", "2")]);
        assert_eq!(
            (r.on_leave, r.pinned_away),
            (OnLeave::Keep, PinnedAway::Hold)
        );
        assert_eq!(r.pin("A"), None, "beyond the slots");
    }

    #[test]
    fn attach_waits_for_a_quiet_moment_then_goes_in_slot_order() {
        let start = Instant::now();
        let ms = |n: u64| start + Duration::from_millis(n);
        let slot = |busid: &str| match busid {
            "1-1" => Some(3),
            "1-2" => Some(1),
            "1-4" => Some(2),
            _ => None,
        };
        let mut queue = AttachQueue::default();
        assert_eq!(queue.due_at(), None);
        queue.push("1-1", ms(0));
        queue.push("1-3", ms(100)); // a keyboard: no slot
        queue.push("1-2", ms(200));
        queue.push("1-4", ms(250));
        queue.push("1-5", ms(260));
        assert!(queue.remove("1-5"), "removed before it was attached");
        assert_eq!(queue.due_at(), Some(ms(550)));
        assert!(queue.take_due(ms(549), slot).is_empty());
        assert_eq!(queue.take_due(ms(550), slot), ["1-2", "1-4", "1-1", "1-3"]);
        assert_eq!(queue.due_at(), None);
        // A steady stream still goes within the longest wait.
        for n in 0..10 {
            queue.push(&format!("2-{n}"), ms(1000 + n * 200));
        }
        assert_eq!(queue.due_at(), Some(ms(2000)));
    }
}
