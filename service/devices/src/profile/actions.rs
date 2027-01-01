//! Turbo and macros (docs/button-profiles.md): a button that presses itself
//! again and again while it's held, or that plays a short sequence of buttons
//! when it's pressed.
//!
//! Both work by changing the [`ButtonMap`] from moment to moment: a turbo
//! button does nothing during its pauses, and a macro's presses are added to
//! what is held. So every kind of controller a map works for has them, and
//! nothing else has to know. [`Player::next_at`] says when the map changes
//! without a report: some controllers send one only when something changes.

// =============================================================================
// Imports
// =============================================================================

use std::time::{Duration, Instant};

use super::remap::{self, ButtonMap};

// =============================================================================
// Constants
// =============================================================================

/// Presses a second a turbo button may make.
pub const TURBO_RATES: std::ops::RangeInclusive<u8> = 2..=20;
/// How long a macro's step may hold its buttons, and wait after it, in ms.
pub const HOLD_MS: std::ops::RangeInclusive<u16> = 20..=5000;
/// The longest wait after a step, in ms.
pub const MAX_WAIT_MS: u16 = 5000;
/// The most steps of a macro.
pub const MAX_STEPS: usize = 32;

// =============================================================================
// Types
// =============================================================================

/// One step of a macro.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// The buttons it holds, as [`remap::bits_of`].
    pub buttons: u32,
    /// For how long.
    pub hold: Duration,
    /// How long nothing is held then.
    pub wait: Duration,
}

/// What a device's buttons do by themselves.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Actions {
    turbo: Vec<(u8, Duration)>,
    macros: Vec<(u8, Vec<Step>)>,
}

/// Where a device is in its [`Actions`].
#[derive(Debug, Clone, Default)]
pub struct Player {
    /// The buttons held at the last report.
    held: u32,
    /// Since when each of [`Actions::turbo`] is held.
    turbo: Vec<Option<Instant>>,
    /// Since when each of [`Actions::macros`] plays.
    macros: Vec<Option<Instant>>,
}

// =============================================================================
// Public API
// =============================================================================

impl Actions {
    /// `turbo`: buttons by name and their presses a second. `macros`: by the
    /// name of the button that plays each. Names there aren't are left out.
    #[must_use]
    pub fn new<'a>(
        turbo: impl Iterator<Item = (&'a str, u8)>,
        macros: impl Iterator<Item = (&'a str, Vec<Step>)>,
    ) -> Self {
        let half = |rate: u8| Duration::from_millis(500) / u32::from(rate.max(1));
        let button = |name: &str| remap::number_of(name).filter(|n| *n != remap::NOWHERE);
        Self {
            turbo: turbo
                .filter_map(|(name, rate)| Some((button(name)?, half(rate))))
                .collect(),
            macros: macros
                .filter_map(|(name, steps)| Some((button(name)?, steps)))
                .collect(),
        }
    }

    /// Whether there is nothing to do.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.turbo.is_empty() && self.macros.is_empty()
    }
}

impl Player {
    /// One that plays nothing, with the same held.
    #[must_use]
    pub fn stopped(&self) -> Self {
        Self {
            held: self.held,
            ..Self::default()
        }
    }

    /// What the buttons do now, with `held` of them held: `map`, changed.
    pub fn map(
        &mut self,
        actions: &Actions,
        mut map: ButtonMap,
        held: u32,
        now: Instant,
    ) -> ButtonMap {
        self.turbo.resize(actions.turbo.len(), None);
        self.macros.resize(actions.macros.len(), None);
        let has = |bits: u32, button: u8| bits & (1 << button) != 0;
        let before = std::mem::replace(&mut self.held, held);
        for ((button, half), since) in actions.turbo.iter().zip(&mut self.turbo) {
            if !has(held, *button) {
                *since = None;
                continue;
            }
            let since = *since.get_or_insert(now);
            if phase(since, *half, now) % 2 == 1 {
                map.silence(*button);
            }
        }
        for ((button, steps), began) in actions.macros.iter().zip(&mut self.macros) {
            map.silence(*button);
            if began.is_some_and(|began| step_at(steps, began, now).is_none()) {
                *began = None;
            }
            if began.is_none() && has(held, *button) && !has(before, *button) {
                *began = Some(now);
            }
            if let Some((buttons, _)) = began.and_then(|began| step_at(steps, began, now)) {
                map.press(buttons);
            }
        }
        map
    }

    /// When [`Self::map`] gives something else though the same is held.
    #[must_use]
    pub fn next_at(&self, actions: &Actions, now: Instant) -> Option<Instant> {
        let turbo = actions.turbo.iter().zip(&self.turbo);
        let turbo = turbo.filter_map(|((_, half), since)| {
            let since = (*since)?;
            Some(since + *half * (phase(since, *half, now) + 1))
        });
        let macros = actions.macros.iter().zip(&self.macros);
        // One that ended since the last report: its end is due now.
        let macros = macros.filter_map(|((_, steps), began)| {
            let began = (*began)?;
            Some(step_at(steps, began, now).map_or(now, |(_, until)| until))
        });
        turbo.chain(macros).min()
    }
}

// =============================================================================
// Helpers
// =============================================================================

/// How many times `half` has passed since `since`.
fn phase(since: Instant, half: Duration, now: Instant) -> u32 {
    let passed = now.saturating_duration_since(since).as_micros();
    u32::try_from(passed / half.as_micros().max(1)).unwrap_or(u32::MAX - 1)
}

/// The buttons a macro that `began` then holds now, and until when; `None`
/// once it has ended.
fn step_at(steps: &[Step], began: Instant, now: Instant) -> Option<(u32, Instant)> {
    let mut at = began;
    for step in steps {
        for (buttons, lasts) in [(step.buttons, step.hold), (0, step.wait)] {
            at += lasts;
            if now < at {
                return Some((buttons, at));
            }
        }
    }
    None
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::xbox360::{button, State};

    const A: u32 = 1;
    const B: u32 = 2;

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    /// What a controller holding `buttons` shows.
    fn shown(map: ButtonMap, buttons: u16) -> u16 {
        let state = State {
            buttons,
            ..State::default()
        };
        map.state(&state).buttons
    }

    #[test]
    fn a_turbo_button_presses_and_lets_go_while_it_is_held() {
        let actions = Actions::new([("A", 10)].into_iter(), std::iter::empty());
        let (mut player, start) = (Player::default(), Instant::now());
        let mut at = |after: u64, held: u32| {
            let now = start + ms(after);
            let map = player.map(&actions, ButtonMap::default(), held, now);
            let out = shown(map, button::A | button::B) & button::A != 0;
            (out, player.next_at(&actions, now))
        };
        assert_eq!(at(0, A), (true, Some(start + ms(50))));
        assert_eq!(at(49, A | B), (true, Some(start + ms(50))));
        assert_eq!(at(50, A), (false, Some(start + ms(100))));
        assert_eq!(at(120, A), (true, Some(start + ms(150))));
        assert_eq!(at(160, 0).1, None, "let go");
        assert!(at(170, A).0, "pressed again: at once");
    }

    #[test]
    fn a_macro_plays_once_to_its_end_and_its_button_does_nothing_else() {
        let step = |name: &str, hold, wait| Step {
            buttons: remap::bits_of(&[name.to_owned()]),
            hold: ms(hold),
            wait: ms(wait),
        };
        let steps = vec![step("X", 50, 30), step("RT", 40, 0)];
        let actions = Actions::new(std::iter::empty(), [("A", steps)].into_iter());
        let (mut player, start) = (Player::default(), Instant::now());
        let mut at = |after: u64, held: u32| {
            let now = start + ms(after);
            let map = player.map(&actions, ButtonMap::default(), held, now);
            let state = State {
                buttons: if held & A != 0 { button::A } else { 0 },
                ..State::default()
            };
            let out = map.state(&state);
            let due = player.next_at(&actions, now).map(|at| at - start);
            (out.buttons, out.right_trigger, due)
        };
        assert_eq!(at(0, A), (button::X, 0, Some(ms(50))));
        assert_eq!(at(10, 0), (button::X, 0, Some(ms(50))), "goes on");
        assert_eq!(at(60, A), (0, 0, Some(ms(80))), "not started again");
        assert_eq!(at(80, A), (0, 255, Some(ms(120))));
        assert_eq!(at(120, A), (0, 0, None), "over, though still held");
        assert_eq!(at(130, 0), (0, 0, None));
        assert_eq!(at(140, A).0, button::X);
    }
}
