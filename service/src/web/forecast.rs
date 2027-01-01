//! How long a device's battery lasts, learned from how fast it fell before,
//! and a reminder to charge it the evening before a day it's usually played
//! on.
//!
//! Learned on the server the device plays on, in `device-habits.toml` beside
//! the settings: the time it was connected for each percent it fell, and how
//! long it was played on the last four of each weekday. Nothing of it leaves
//! the cluster.

// =============================================================================
// Imports
// =============================================================================

use serde::{Deserialize, Serialize};

// =============================================================================
// Constants
// =============================================================================

/// How much a battery must have fallen in all before it's foretold, percent.
const LEARNED: f32 = 10.0;
/// What fell longest ago counts half, each time this much more fell.
const HALVE_AT: f32 = 100.0;
/// A level this little higher is the controller's own wavering, percent.
const WAVERS: u8 = 2;
/// How many of each weekday are remembered.
const WEEKS: usize = 4;
/// It's usually played on a weekday if it was on this many of those,
const OFTEN: usize = 2;
/// for at least this long each, seconds.
const PLAYED_S: u32 = 15 * 60;
/// A day is that of the evening before until this minute of the next.
const DAY_BEGINS: i64 = 4 * 60;
/// The reminder comes from this minute of the day (17:00),
const EVENING: i64 = 17 * 60;
/// while the battery lasts less than this much of the usual time.
const SPARE: f32 = 1.25;
/// The level under which to remind of a battery not learned yet, percent.
const LOW: u8 = 20;

// =============================================================================
// Types
// =============================================================================

/// What is known of a device's battery and when it's played.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Habit {
    percent: u8,
    /// How long it's been connected since it last fell, in seconds; `None`
    /// if that's unknown, as after charging.
    since: Option<u32>,
    /// It fell this many percent
    fell: f32,
    /// in this many seconds.
    took: f32,
    /// The day it was last looked at, and how long it's been played on it.
    day: i64,
    today: u32,
    /// How long it was played on the last days of each weekday, Monday
    /// first, the newest first.
    weekdays: [Vec<u32>; 7],
}

/// "Charge it tonight": it likely won't last tomorrow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Charge {
    /// Tomorrow, as a day's number: a reminder is shown once for each.
    pub day: i64,
    /// Its weekday, Monday 0.
    pub weekday: usize,
    /// How long it's usually played then, seconds.
    pub usual_s: u32,
}

// =============================================================================
// Public API
// =============================================================================

/// The number of the day of local `minutes` since 1970.
pub(super) fn day_of(minutes: i64) -> i64 {
    (minutes - DAY_BEGINS).div_euclid(1440)
}

/// 1970-01-01 was a Thursday.
fn weekday(day: i64) -> usize {
    usize::try_from((day + 3).rem_euclid(7)).unwrap_or(0)
}

impl Habit {
    /// Its battery reads `percent`, `passed` seconds after the last reading.
    /// Returns whether that's another level.
    pub fn level(&mut self, percent: u8, passed: u32) -> bool {
        let fell = self.percent.saturating_sub(percent);
        let first = self.percent == 0;
        if first && percent == 0 {
            return false; // empty, or not known
        }
        if fell == 0 && percent <= self.percent.saturating_add(WAVERS) && !first {
            self.since = self.since.map(|s| s.saturating_add(passed));
            return false;
        }
        if fell == 0 {
            self.since = None; // charged, or new
        } else {
            if let Some(since) = self.since {
                if self.fell >= HALVE_AT {
                    self.fell /= 2.0;
                    self.took /= 2.0;
                }
                self.fell += f32::from(fell);
                #[allow(clippy::cast_precision_loss)] // seconds
                let took = (since.saturating_add(passed)) as f32;
                self.took += took;
            }
            self.since = Some(0);
        }
        self.percent = percent;
        true
    }

    /// It wasn't here: what it lost meanwhile says nothing.
    pub fn away(&mut self) {
        self.since = None;
    }

    /// How long each percent lasts, in seconds, once that's known.
    pub fn per_percent(&self) -> Option<u32> {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // positive, small
        let each = (self.took / self.fell) as u32;
        (self.fell >= LEARNED).then_some(each.max(1))
    }

    /// It's `day`, and it's been played for `passed` seconds more.
    pub fn played(&mut self, day: i64, passed: u32) {
        if self.day == 0 || day < self.day {
            self.day = day; // new, or the clock was set back
        }
        // The days since, at most as many as are remembered.
        let gone = (day - self.day).min(7 * WEEKS as i64);
        for back in (0..gone).rev() {
            let over = day - back - 1;
            let played = if over == self.day { self.today } else { 0 };
            if let Some(days) = self.weekdays.get_mut(weekday(over)) {
                days.insert(0, played);
                days.truncate(WEEKS);
            }
        }
        if gone > 0 {
            self.day = day;
            self.today = 0;
        }
        self.today = self.today.saturating_add(passed);
    }

    /// How long it's usually played on `weekday`, in seconds, if it is.
    fn usually(&self, weekday: usize) -> Option<u32> {
        let days = self.weekdays.get(weekday)?;
        let played: Vec<u32> = days.iter().copied().filter(|s| *s >= PLAYED_S).collect();
        let count = u32::try_from(played.len()).ok()?;
        (played.len() >= OFTEN).then(|| played.iter().sum::<u32>() / count)
    }

    /// Whether to charge it this evening, at local `minutes` since 1970,
    /// with `percent` left that last `per_percent` seconds each.
    pub fn charge(&self, minutes: i64, percent: u8, per_percent: Option<u32>) -> Option<Charge> {
        if (minutes - DAY_BEGINS).rem_euclid(1440) < EVENING - DAY_BEGINS {
            return None;
        }
        let day = day_of(minutes) + 1;
        let usual_s = self.usually(weekday(day))?;
        #[allow(clippy::cast_precision_loss)] // seconds
        let short = match per_percent {
            Some(each) => ((u32::from(percent) * each) as f32) < usual_s as f32 * SPARE,
            None => percent <= LOW,
        };
        short.then_some(Charge {
            day,
            weekday: weekday(day),
            usual_s,
        })
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)] // tests fail loudly by design
mod tests {
    use super::*;

    const HOUR: u32 = 3600;

    #[test]
    fn what_it_lost_elsewhere_and_an_empty_battery_teach_nothing() {
        let mut habit = Habit::default();
        assert!(!habit.level(0, 5), "nothing to save, each time");
        for percent in [80, 79, 78] {
            habit.level(percent, 600);
        }
        let before = (habit.fell, habit.took);
        habit.away();
        assert!(habit.level(40, 5));
        assert_eq!((habit.fell, habit.took), before);
    }

    #[test]
    fn time_counts_from_one_fall_to_the_next_and_not_while_charging() {
        let mut habit = Habit::default();
        assert!(habit.level(85, 0));
        habit.level(85, 5 * HOUR);
        assert!(habit.level(80, HOUR), "since when it was 85 isn't known");
        assert_eq!(habit.per_percent(), None);
        habit.level(80, HOUR);
        assert!(!habit.level(81, HOUR), "it wavers");
        habit.level(70, 0);
        assert_eq!(habit.per_percent(), Some(2 * HOUR / 10));
        habit.level(100, HOUR);
        habit.level(100, 9 * HOUR);
        habit.level(90, 0);
        assert_eq!(habit.per_percent(), Some(2 * HOUR / 10), "it was charged");
    }

    #[test]
    fn days_the_server_was_off_count_as_not_played() {
        let mut habit = Habit::default();
        // A Monday.
        habit.played(4, HOUR);
        habit.played(4, HOUR);
        habit.played(11, HOUR);
        assert_eq!(habit.weekdays[0], [2 * HOUR]);
        assert_eq!(habit.weekdays[1], [0]);
        habit.played(18, 60);
        assert_eq!(habit.weekdays[0], [HOUR, 2 * HOUR]);
        assert_eq!(habit.usually(0), Some(HOUR * 3 / 2));
        assert_eq!(habit.usually(1), None);
        habit.played(4000, 0);
        assert!(habit.weekdays.iter().all(|d| d.len() == WEEKS));
        assert_eq!(habit.usually(0), None);
    }

    #[test]
    fn the_reminder_comes_the_evening_before_if_it_will_not_last() {
        let mut habit = Habit::default();
        for week in 0..3 {
            habit.played(4 + 7 * week, 2 * HOUR);
        }
        // Sunday the 17th day, at 18:00 and at noon; Monday is the 18th.
        let at = |day: i64, hour: i64| (day * 24 + hour) * 60;
        let charge = habit.charge(at(17, 18), 30, Some(180)).unwrap();
        assert_eq!((charge.day, charge.weekday, charge.usual_s), (18, 0, 7200));
        assert_eq!(habit.charge(at(17, 12), 30, Some(180)), None);
        assert_eq!(
            habit.charge(at(18, 1), 30, Some(180)),
            Some(charge),
            "after midnight"
        );
        assert_eq!(habit.charge(at(17, 18), 90, Some(180)), None, "enough");
        assert_eq!(habit.charge(at(18, 18), 5, None), None, "not on Tuesdays");
        assert!(habit.charge(at(17, 18), 15, None).is_some());
    }
}
