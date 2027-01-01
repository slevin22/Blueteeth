//! What a person feels of a node's link: the delay of its inputs over the
//! last minute, and stutters (docs/wifi-latency.md).
//!
//! [`DelayWindow`] keeps the delays of the last 60 s in bounded memory and
//! gives their typical (median) and worst values. [`StallTracker`] watches
//! the inputs of one Wi-Fi node for *stalls* (an input held 60 ms or more;
//! all the held inputs that arrive in one clump are one stall) and for a
//! *spell* of them: 5 or more stalls within 5 s, ending after 3 s without
//! one. It keeps the last spell, and asks (once or twice, from a thread of
//! its own, never from a node's) whether this PC's Wi-Fi was scanning at
//! the time ([`crate::wifi_scan`]).
//!
//! Nothing here changes how inputs are delivered; it only looks.

// =============================================================================
// Imports
// =============================================================================

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::wifi_scan::{ScanReading, ScanSource};

// =============================================================================
// Constants
// =============================================================================

/// How far back the delay figures reach.
pub const WINDOW: Duration = Duration::from_secs(60);

/// Samples are grouped by the second, so the memory kept is bounded
/// however many inputs come: at most [`WINDOW`] buckets of
/// [`BUCKET_SAMPLES`] each. The worst of each second is kept exactly.
const BUCKET: Duration = Duration::from_secs(1);

/// Samples kept per bucket (the newest when more arrive).
const BUCKET_SAMPLES: usize = 64;

/// An input held this long (µs) is a stall: well over the 15 to 30 ms a
/// busy radio adds, well under the 95 to 155 ms of a scan.
pub const STALL_HOLD_US: i64 = 60_000;

/// Held inputs arriving less than this after the one before belong to the
/// same clump, so to the same stall.
const CLUMP_GAP: Duration = Duration::from_millis(20);

/// Stalls within [`SPELL_WITHIN`] that make a spell. Fewer are never
/// flagged: one slow input is a slow input.
pub const SPELL_STALLS: usize = 5;

/// The period [`SPELL_STALLS`] must fall in.
pub const SPELL_WITHIN: Duration = Duration::from_secs(5);

/// A spell ends after this long without a stall.
pub const SPELL_QUIET: Duration = Duration::from_secs(3);

/// A spell this old is looked into without waiting for its end.
pub const LONG_SPELL: Duration = Duration::from_secs(12);

/// A scan that ended up to this long after a spell still explains it:
/// the radio holds its inputs until the scan's last channel is done.
pub const SCAN_AFTER: Duration = Duration::from_secs(12);

/// When the first look found no scan, the one more look waits this long
/// (the scan may not have ended yet).
pub const ASK_AGAIN: Duration = Duration::from_secs(5);

/// How many times a spell's cause is asked after.
const MAX_ASKS: u8 = 2;

// =============================================================================
// Types
// =============================================================================

/// One second of delays.
#[derive(Debug, Clone)]
struct Bucket {
    start: Instant,
    /// Samples seen, kept or not.
    count: u64,
    /// The largest, exactly.
    max: i64,
    /// Up to [`BUCKET_SAMPLES`] of them.
    samples: Vec<i64>,
    /// Where the next sample goes once the bucket is full.
    next: usize,
}

/// Delays over the last [`WINDOW`], in bounded memory.
#[derive(Debug, Clone, Default)]
pub struct DelayWindow {
    buckets: VecDeque<Bucket>,
}

/// Typical and worst delay, µs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Delay {
    /// The median (the lower one of two).
    pub typical_us: i64,
    /// The largest.
    pub worst_us: i64,
}

/// What a spell's cause is, as far as is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// Not known: not looked into yet, nothing found, or this PC can't say.
    /// The window says so, and doesn't guess.
    Unknown,
    /// This PC's Wi-Fi finished a scan during the spell or just after.
    WifiScan,
}

/// What looking into a spell found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookupResult {
    /// A scan ended in the spell's window.
    WifiScan,
    /// Wi-Fi could be asked, and no scan ended in the window.
    NoScan,
    /// This PC couldn't be asked (not Linux, no NetworkManager).
    Unavailable,
}

/// A spell of stalls: a stutter.
#[derive(Debug, Clone)]
pub struct Spell {
    id: u64,
    /// When the first held input of it was sent, as far as known.
    start: Instant,
    /// When the last stall of it arrived.
    last: Instant,
    ended: bool,
    stalls: u32,
    worst_us: i64,
    cause: Cause,
    asks: u8,
    asked_at: Option<Instant>,
    in_flight: bool,
    /// The cause is final.
    settled: bool,
    logged: bool,
}

/// A spell as it is shown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpellView {
    /// Seconds since it ended; 0 while it goes on.
    pub ago_s: f64,
    /// How long it lasted (so far, while it goes on), seconds.
    pub length_s: f64,
    /// Stalls in it.
    pub stalls: u32,
    /// The longest hold-up, µs.
    pub worst_us: i64,
    /// Its cause, as far as known.
    pub cause: Cause,
    /// It is still going on.
    pub ongoing: bool,
}

/// What to put in the log, once per spell, when its cause is settled.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpellReport {
    /// How long it lasted.
    pub length: Duration,
    /// Stalls in it.
    pub stalls: u32,
    /// The longest hold-up, µs.
    pub worst_us: i64,
    /// Its cause.
    pub cause: Cause,
}

/// A request to find out a spell's cause: how long before the request the
/// spell started and ended (0 while it goes on).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LookupRequest {
    /// Which spell.
    pub id: u64,
    /// When the request was made.
    pub made: Instant,
    /// The spell began this long before `made`.
    pub start_ago: Duration,
    /// Its last stall was this long before `made` (0: still going on).
    pub end_ago: Duration,
}

/// What [`StallTracker::poll`] has for the caller.
#[derive(Debug, Default, PartialEq)]
pub struct Poll {
    /// The cause is to be looked into.
    pub lookup: Option<LookupRequest>,
    /// A spell to log.
    pub report: Option<SpellReport>,
}

/// One stall in the making.
#[derive(Debug, Clone, Copy)]
struct Stall {
    /// When its first held input arrived.
    at: Instant,
    /// When its first held input was sent.
    sent: Instant,
    /// When its latest held input arrived.
    latest: Instant,
    worst_us: i64,
}

/// Stalls and spells of one Wi-Fi node.
#[derive(Debug, Clone, Default)]
pub struct StallTracker {
    /// Stalls of the last [`SPELL_WITHIN`], while there is no spell going.
    recent: VecDeque<Stall>,
    /// The latest stall, to join a clump to.
    latest: Option<Stall>,
    spell: Option<Spell>,
    next_id: u64,
}

// =============================================================================
// Public API: delays
// =============================================================================

impl DelayWindow {
    /// Records a delay (µs) seen at `now`.
    pub fn add(&mut self, now: Instant, micros: i64) {
        self.expire(now);
        let fresh = self
            .buckets
            .back()
            .is_none_or(|b| now.saturating_duration_since(b.start) >= BUCKET);
        if fresh {
            self.buckets.push_back(Bucket {
                start: now,
                count: 0,
                max: i64::MIN,
                samples: Vec::new(),
                next: 0,
            });
        }
        let Some(bucket) = self.buckets.back_mut() else {
            return;
        };
        bucket.count += 1;
        bucket.max = bucket.max.max(micros);
        if bucket.samples.len() < BUCKET_SAMPLES {
            bucket.samples.push(micros);
        } else {
            bucket.samples[bucket.next] = micros;
            bucket.next = (bucket.next + 1) % BUCKET_SAMPLES;
        }
    }

    /// The typical and worst delay of the last [`WINDOW`] before `now`
    /// (to the second), or `None` if there were none.
    #[must_use]
    pub fn summary(&self, now: Instant) -> Option<Delay> {
        let live = || {
            self.buckets
                .iter()
                .filter(move |b| now.saturating_duration_since(b.start) < WINDOW)
        };
        let worst_us = live().map(|b| b.max).max()?;
        // Each sample stands for the inputs of its second it was drawn from.
        let mut weighted: Vec<(i64, f64)> = Vec::new();
        for bucket in live() {
            #[allow(clippy::cast_precision_loss)] // counts are small
            let weight = bucket.count as f64 / bucket.samples.len().max(1) as f64;
            weighted.extend(bucket.samples.iter().map(|&v| (v, weight)));
        }
        weighted.sort_by_key(|&(v, _)| v);
        let half = weighted.iter().map(|&(_, w)| w).sum::<f64>() / 2.0;
        let mut so_far = 0.0;
        let mut typical_us = worst_us;
        for (value, weight) in weighted {
            so_far += weight;
            if so_far >= half {
                typical_us = value;
                break;
            }
        }
        Some(Delay {
            typical_us,
            worst_us,
        })
    }

    /// How many samples are held (never more than 60 buckets of 64).
    #[must_use]
    pub fn stored(&self) -> usize {
        self.buckets.iter().map(|b| b.samples.len()).sum()
    }

    /// Forgets everything (the node went away).
    pub fn clear(&mut self) {
        self.buckets.clear();
    }

    fn expire(&mut self, now: Instant) {
        while self
            .buckets
            .front()
            .is_some_and(|b| now.saturating_duration_since(b.start) >= WINDOW)
        {
            self.buckets.pop_front();
        }
    }
}

// =============================================================================
// Public API: stalls and spells
// =============================================================================

impl StallTracker {
    /// An input of this Wi-Fi node arrived at `now`, `delay_us` after it
    /// was received by the node.
    pub fn input(&mut self, now: Instant, delay_us: i64) {
        self.advance(now);
        if delay_us < STALL_HOLD_US {
            return;
        }
        let hold = Duration::from_micros(u64::try_from(delay_us).unwrap_or(0));
        // Joins the clump it arrived in, or is a stall of its own.
        if let Some(stall) = &mut self.latest {
            if now.saturating_duration_since(stall.latest) < CLUMP_GAP {
                stall.latest = now;
                stall.worst_us = stall.worst_us.max(delay_us);
                if let Some(spell) = self.spell.as_mut().filter(|s| !s.ended) {
                    spell.last = now;
                    spell.worst_us = spell.worst_us.max(delay_us);
                } else if let Some(last) = self.recent.back_mut() {
                    last.worst_us = last.worst_us.max(delay_us);
                }
                return;
            }
        }
        let stall = Stall {
            at: now,
            sent: now.checked_sub(hold).unwrap_or(now),
            latest: now,
            worst_us: delay_us,
        };
        self.latest = Some(stall);
        if let Some(spell) = self.spell.as_mut().filter(|s| !s.ended) {
            spell.stalls = spell.stalls.saturating_add(1);
            spell.last = now;
            spell.worst_us = spell.worst_us.max(delay_us);
            return;
        }
        while self
            .recent
            .front()
            .is_some_and(|s| now.saturating_duration_since(s.at) > SPELL_WITHIN)
        {
            self.recent.pop_front();
        }
        self.recent.push_back(stall);
        if self.recent.len() >= SPELL_STALLS {
            self.begin(now);
        }
    }

    /// Time has passed without input: a spell may have ended, or its cause
    /// is to be looked into or logged. Call about once a second, from the
    /// thread that asks.
    pub fn poll(&mut self, now: Instant) -> Poll {
        self.advance(now);
        let Some(spell) = self.spell.as_mut() else {
            return Poll::default();
        };
        let mut poll = Poll::default();
        if !spell.settled && !spell.in_flight {
            let due = match spell.asks {
                0 => spell.ended || now.saturating_duration_since(spell.start) >= LONG_SPELL,
                _ => {
                    spell.ended
                        && spell
                            .asked_at
                            .is_some_and(|at| now.saturating_duration_since(at) >= ASK_AGAIN)
                }
            };
            if due {
                spell.in_flight = true;
                spell.asks += 1;
                spell.asked_at = Some(now);
                poll.lookup = Some(LookupRequest {
                    id: spell.id,
                    made: now,
                    start_ago: now.saturating_duration_since(spell.start),
                    end_ago: if spell.ended {
                        now.saturating_duration_since(spell.last)
                    } else {
                        Duration::ZERO
                    },
                });
            }
        }
        poll.report = Self::report(spell);
        poll
    }

    /// The look into spell `id`'s cause found `result`. Returns the spell to
    /// log if this settles a spell that has ended.
    pub fn answered(&mut self, id: u64, result: LookupResult) -> Option<SpellReport> {
        let spell = self.spell.as_mut().filter(|s| s.id == id)?;
        spell.in_flight = false;
        match result {
            LookupResult::WifiScan => {
                spell.cause = Cause::WifiScan;
                spell.settled = true;
            }
            LookupResult::Unavailable => spell.settled = true,
            // Asked again later, if the spell's end is known and there is a
            // look left.
            LookupResult::NoScan => spell.settled = spell.asks >= MAX_ASKS,
        }
        Self::report(spell)
    }

    /// The last spell, as the window shows it.
    #[must_use]
    pub fn view(&self, now: Instant) -> Option<SpellView> {
        let spell = self.spell.as_ref()?;
        // Over once quiet long enough, whether or not poll has noticed yet.
        let ended = spell.ended || now.saturating_duration_since(spell.last) >= SPELL_QUIET;
        let secs = |d: Duration| (d.as_secs_f64() * 10.0).round() / 10.0;
        Some(SpellView {
            ago_s: if ended {
                secs(now.saturating_duration_since(spell.last))
            } else {
                0.0
            },
            length_s: secs(spell.last.saturating_duration_since(spell.start)),
            stalls: spell.stalls,
            worst_us: spell.worst_us,
            cause: spell.cause,
            ongoing: !ended,
        })
    }

    /// The node went away: no clump or half-counted stalls carry over. The
    /// last spell is kept.
    pub fn reset(&mut self) {
        self.recent.clear();
        self.latest = None;
    }
}

/// Finds out what `request` asks, with `source`. `lag` is how long ago the
/// request was made, so the answer is against the same moment.
#[must_use]
pub fn resolve(source: &dyn ScanSource, request: &LookupRequest, lag: Duration) -> LookupResult {
    match source.last_scan() {
        ScanReading::Unavailable => LookupResult::Unavailable,
        ScanReading::NeverScanned => LookupResult::NoScan,
        ScanReading::EndedAgo(ago) => {
            let start_ago = request.start_ago + lag;
            let end_ago = request.end_ago + lag;
            // Ended no earlier than the spell's start, and no later than
            // SCAN_AFTER after its end.
            if ago <= start_ago && ago + SCAN_AFTER >= end_ago {
                LookupResult::WifiScan
            } else {
                LookupResult::NoScan
            }
        }
    }
}

// =============================================================================
// Helpers
// =============================================================================

impl StallTracker {
    /// Starts a spell from the stalls counted so far.
    fn begin(&mut self, now: Instant) {
        let start = self.recent.iter().map(|s| s.sent).min().unwrap_or(now);
        let worst_us = self.recent.iter().map(|s| s.worst_us).max().unwrap_or(0);
        let stalls = u32::try_from(self.recent.len()).unwrap_or(u32::MAX);
        self.recent.clear();
        self.next_id += 1;
        self.spell = Some(Spell {
            id: self.next_id,
            start,
            last: now,
            ended: false,
            stalls,
            worst_us,
            cause: Cause::Unknown,
            asks: 0,
            asked_at: None,
            in_flight: false,
            settled: false,
            logged: false,
        });
    }

    /// Ends the spell if it's been quiet long enough, and forgets stalls
    /// too old to count towards one.
    fn advance(&mut self, now: Instant) {
        if let Some(spell) = self.spell.as_mut().filter(|s| !s.ended) {
            if now.saturating_duration_since(spell.last) >= SPELL_QUIET {
                spell.ended = true;
            }
        }
        while self
            .recent
            .front()
            .is_some_and(|s| now.saturating_duration_since(s.at) > SPELL_WITHIN)
        {
            self.recent.pop_front();
        }
    }

    /// The report for `spell`, once, when it has ended and its cause is
    /// settled.
    fn report(spell: &mut Spell) -> Option<SpellReport> {
        if !spell.ended || !spell.settled || spell.logged {
            return None;
        }
        spell.logged = true;
        Some(SpellReport {
            length: spell.last.saturating_duration_since(spell.start),
            stalls: spell.stalls,
            worst_us: spell.worst_us,
            cause: spell.cause,
        })
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// A stall of `held_ms`, arriving as a clump of 4 inputs at `at`.
    fn clump(tracker: &mut StallTracker, at: Instant, held_ms: i64) {
        for i in 0..4 {
            tracker.input(
                at + ms(i * 2),
                (held_ms - 3 * i64::try_from(i).unwrap_or(0)) * 1000,
            );
        }
    }

    /// `n` stalls, one every 250 ms from `start`.
    fn stalls(tracker: &mut StallTracker, start: Instant, n: u64) {
        for i in 0..n {
            clump(tracker, start + ms(250 * i), 120);
        }
    }

    #[test]
    fn typical_and_worst_over_the_window() {
        let mut window = DelayWindow::default();
        let t0 = Instant::now();
        assert_eq!(window.summary(t0), None);
        for (i, us) in [8000, 9000, 7000, 41_000, 8000].into_iter().enumerate() {
            window.add(t0 + ms(10 * i as u64), us);
        }
        assert_eq!(
            window.summary(t0 + ms(100)),
            Some(Delay {
                typical_us: 8000,
                worst_us: 41_000
            })
        );
    }

    #[test]
    fn old_delays_expire() {
        let mut window = DelayWindow::default();
        let t0 = Instant::now();
        window.add(t0, 90_000); // a spike
        window.add(t0 + Duration::from_secs(30), 5000);
        let at = |s| t0 + Duration::from_secs(s);
        assert_eq!(window.summary(at(59)).map(|d| d.worst_us), Some(90_000));
        assert_eq!(
            window.summary(at(60)),
            Some(Delay {
                typical_us: 5000,
                worst_us: 5000
            }),
            "the spike is a minute old"
        );
        assert_eq!(window.summary(at(91)), None, "all gone");
        // Adding drops them too, so memory doesn't grow while idle.
        window.add(at(200), 1000);
        assert_eq!(window.stored(), 1);
    }

    #[test]
    fn memory_stays_bounded_and_the_worst_stays_exact() {
        let mut window = DelayWindow::default();
        let t0 = Instant::now();
        // 3 minutes at 1000 inputs a second, from several devices.
        for i in 0..180_000_u64 {
            let us = if i == 100_500 { 250_000 } else { 8000 };
            window.add(t0 + ms(i), us);
        }
        assert!(
            window.stored() <= 60 * BUCKET_SAMPLES,
            "{}",
            window.stored()
        );
        let now = t0 + ms(179_999);
        let delay = window.summary(now);
        assert_eq!(delay.map(|d| d.typical_us), Some(8000));
        // The spike was at 100 s: over a minute before the end.
        assert_eq!(delay.map(|d| d.worst_us), Some(8000));
        window.add(now, 400_000);
        assert_eq!(window.summary(now).map(|d| d.worst_us), Some(400_000));
    }

    #[test]
    fn busy_seconds_weigh_more_than_quiet_ones() {
        let mut window = DelayWindow::default();
        let t0 = Instant::now();
        for i in 0..1000 {
            window.add(t0 + ms(i), 20_000); // one busy second
        }
        for s in 1..=4 {
            window.add(t0 + Duration::from_secs(s), 3000); // quiet ones
        }
        assert_eq!(
            window
                .summary(t0 + Duration::from_secs(5))
                .map(|d| d.typical_us),
            Some(20_000)
        );
    }

    #[test]
    fn one_clump_is_one_stall_and_four_stalls_flag_nothing() {
        let mut tracker = StallTracker::default();
        let t0 = Instant::now();
        // Four clumps of four held inputs: four stalls, not sixteen.
        stalls(&mut tracker, t0, 4);
        assert!(tracker.view(t0 + ms(1000)).is_none());
        // A fifth, but 5 s after the first: only four within 5 s.
        clump(&mut tracker, t0 + ms(5300), 120);
        assert!(tracker.view(t0 + ms(5400)).is_none());
    }

    #[test]
    fn a_single_slow_input_flags_nothing() {
        let mut tracker = StallTracker::default();
        let t0 = Instant::now();
        tracker.input(t0, 900_000);
        for i in 1..100 {
            tracker.input(t0 + ms(10 * i), 8000);
        }
        assert!(tracker.view(t0 + Duration::from_secs(2)).is_none());
        assert_eq!(tracker.poll(t0 + Duration::from_secs(30)), Poll::default());
    }

    #[test]
    fn five_stalls_in_five_seconds_make_a_spell() {
        let mut tracker = StallTracker::default();
        let t0 = Instant::now();
        // Normal inputs between, as in a real stream.
        for i in 0..200 {
            tracker.input(t0 + ms(5 * i), 8000);
        }
        let spell_at = t0 + Duration::from_secs(1);
        stalls(&mut tracker, spell_at, 12);
        let during = spell_at + ms(250 * 11 + 10);
        let view = tracker.view(during);
        assert_eq!(
            view.map(|v| (v.stalls, v.ongoing, v.worst_us)),
            Some((12, true, 120_000))
        );
        // Starts when the first held input was sent: 120 ms before arrival.
        assert_eq!(view.map(|v| v.length_s), Some(2.9));
        // Quiet for 3 s ends it, at the last stall.
        assert!(tracker.view(during + ms(2900)).is_some_and(|v| v.ongoing));
        let ended = tracker.view(during + ms(3100));
        assert_eq!(ended.map(|v| (v.ongoing, v.stalls)), Some((false, 12)));
        assert_eq!(ended.map(|v| v.length_s), Some(2.9));
    }

    #[test]
    fn a_new_spell_replaces_the_last() {
        let mut tracker = StallTracker::default();
        let t0 = Instant::now();
        stalls(&mut tracker, t0, 6);
        let later = t0 + Duration::from_secs(60);
        stalls(&mut tracker, later, 5);
        let view = tracker.view(later + ms(1100));
        assert_eq!(view.map(|v| (v.stalls, v.ongoing)), Some((5, true)));
    }

    #[test]
    fn reset_forgets_half_counted_stalls_but_keeps_the_spell() {
        let mut tracker = StallTracker::default();
        let t0 = Instant::now();
        stalls(&mut tracker, t0, 3);
        tracker.reset();
        stalls(&mut tracker, t0 + Duration::from_secs(1), 3);
        assert!(tracker.view(t0 + Duration::from_secs(2)).is_none());
        let mut tracker = StallTracker::default();
        stalls(&mut tracker, t0, 6);
        tracker.reset();
        assert!(tracker.view(t0 + Duration::from_secs(5)).is_some());
    }

    struct Fake(ScanReading);
    impl ScanSource for Fake {
        fn last_scan(&self) -> ScanReading {
            self.0
        }
    }

    fn request(start_ago: u64, end_ago: u64) -> LookupRequest {
        LookupRequest {
            id: 1,
            made: Instant::now(),
            start_ago: Duration::from_secs(start_ago),
            end_ago: Duration::from_secs(end_ago),
        }
    }

    #[test]
    fn a_scan_that_ended_in_the_spell_is_the_cause() {
        let secs = Duration::from_secs;
        // The spell ran 20 s to 17 s ago; a scan ended 17 s ago, in it.
        let scan = Fake(ScanReading::EndedAgo(secs(17)));
        assert_eq!(
            resolve(&scan, &request(20, 17), Duration::ZERO),
            LookupResult::WifiScan
        );
        // Ended up to 12 s after the spell: still it.
        let after = Fake(ScanReading::EndedAgo(secs(5)));
        assert_eq!(
            resolve(&after, &request(20, 17), Duration::ZERO),
            LookupResult::WifiScan
        );
    }

    #[test]
    fn a_scan_outside_the_spell_is_not() {
        let secs = Duration::from_secs;
        // Before the spell began.
        let before = Fake(ScanReading::EndedAgo(secs(40)));
        assert_eq!(
            resolve(&before, &request(20, 17), Duration::ZERO),
            LookupResult::NoScan
        );
        // More than 12 s after it ended.
        let late = Fake(ScanReading::EndedAgo(secs(2)));
        assert_eq!(
            resolve(&late, &request(40, 17), Duration::ZERO),
            LookupResult::NoScan
        );
        let never = Fake(ScanReading::NeverScanned);
        assert_eq!(
            resolve(&never, &request(20, 17), Duration::ZERO),
            LookupResult::NoScan
        );
    }

    #[test]
    fn without_network_manager_the_cause_is_unavailable() {
        let none = Fake(ScanReading::Unavailable);
        assert_eq!(
            resolve(&none, &request(20, 17), Duration::ZERO),
            LookupResult::Unavailable
        );
    }

    #[test]
    fn a_spell_is_looked_into_once_and_logged_once() {
        let mut tracker = StallTracker::default();
        let t0 = Instant::now();
        stalls(&mut tracker, t0, 8);
        let end = t0 + ms(250 * 7);
        // Still going: nothing to ask yet.
        assert_eq!(tracker.poll(end + ms(500)), Poll::default());
        // Over: asked now, once.
        let at = end + ms(3100);
        let poll = tracker.poll(at);
        let Some(request) = poll.lookup else {
            panic!("should ask");
        };
        assert!(poll.report.is_none());
        assert_eq!(tracker.poll(at + ms(1000)), Poll::default(), "in flight");
        let report = tracker.answered(request.id, LookupResult::WifiScan);
        assert_eq!(
            report.map(|r| (r.stalls, r.cause, r.worst_us)),
            Some((8, Cause::WifiScan, 120_000))
        );
        assert_eq!(tracker.poll(at + ms(20_000)), Poll::default());
        assert_eq!(tracker.view(at).map(|v| v.cause), Some(Cause::WifiScan));
    }

    #[test]
    fn a_scan_ending_just_after_is_found_by_the_second_look() {
        let mut tracker = StallTracker::default();
        let t0 = Instant::now();
        stalls(&mut tracker, t0, 8);
        let at = t0 + ms(250 * 7 + 3100);
        let Some(first) = tracker.poll(at).lookup else {
            panic!("should ask");
        };
        // The scan hadn't ended: nothing yet, and nothing logged.
        assert_eq!(tracker.answered(first.id, LookupResult::NoScan), None);
        assert_eq!(tracker.view(at).map(|v| v.cause), Some(Cause::Unknown));
        assert_eq!(tracker.poll(at + ms(4000)), Poll::default(), "not yet");
        let Some(second) = tracker.poll(at + ms(5000)).lookup else {
            panic!("should ask again");
        };
        let report = tracker.answered(second.id, LookupResult::WifiScan);
        assert_eq!(report.map(|r| r.cause), Some(Cause::WifiScan));
        assert_eq!(tracker.poll(at + ms(60_000)), Poll::default(), "no third");
    }

    #[test]
    fn nothing_found_after_two_looks_is_unknown() {
        let mut tracker = StallTracker::default();
        let t0 = Instant::now();
        stalls(&mut tracker, t0, 8);
        let at = t0 + ms(250 * 7 + 3100);
        let Some(first) = tracker.poll(at).lookup else {
            panic!("should ask");
        };
        assert_eq!(tracker.answered(first.id, LookupResult::NoScan), None);
        let Some(second) = tracker.poll(at + ms(5000)).lookup else {
            panic!("should ask again");
        };
        let report = tracker.answered(second.id, LookupResult::NoScan);
        assert_eq!(report.map(|r| r.cause), Some(Cause::Unknown));
        assert_eq!(tracker.poll(at + ms(60_000)), Poll::default());
    }

    #[test]
    fn no_network_manager_is_asked_once_and_logged_once() {
        let mut tracker = StallTracker::default();
        let t0 = Instant::now();
        stalls(&mut tracker, t0, 8);
        let at = t0 + ms(250 * 7 + 3100);
        let Some(request) = tracker.poll(at).lookup else {
            panic!("should ask");
        };
        let report = tracker.answered(request.id, LookupResult::Unavailable);
        assert_eq!(report.map(|r| r.cause), Some(Cause::Unknown));
        assert_eq!(tracker.poll(at + ms(60_000)), Poll::default());
    }

    #[test]
    fn a_long_spell_is_looked_into_at_12_s_and_logged_when_it_ends() {
        let mut tracker = StallTracker::default();
        let t0 = Instant::now();
        stalls(&mut tracker, t0, 60); // 15 s of stalls
        let at = t0 + ms(250 * 59);
        let Some(request) = tracker.poll(at).lookup else {
            panic!("should ask at 12 s");
        };
        assert!(request.end_ago.is_zero(), "still going on");
        assert_eq!(tracker.answered(request.id, LookupResult::WifiScan), None);
        assert_eq!(tracker.view(at).map(|v| v.cause), Some(Cause::WifiScan));
        assert_eq!(
            tracker.poll(at + ms(1000)),
            Poll::default(),
            "no second ask"
        );
        let report = tracker.poll(at + ms(3100)).report;
        assert_eq!(
            report.map(|r| (r.stalls, r.cause)),
            Some((60, Cause::WifiScan))
        );
        assert_eq!(tracker.poll(at + ms(9000)), Poll::default(), "logged once");
    }

    #[test]
    fn a_stale_answer_for_another_spell_is_ignored() {
        let mut tracker = StallTracker::default();
        let t0 = Instant::now();
        stalls(&mut tracker, t0, 6);
        assert_eq!(tracker.answered(99, LookupResult::WifiScan), None);
        assert_eq!(tracker.view(t0).map(|v| v.cause), Some(Cause::Unknown));
    }
}
