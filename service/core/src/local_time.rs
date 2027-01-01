//! The time of day and weekday here, for automations. Without a date crate,
//! the system says how far local time is from UTC: asked for every
//! [`ASK_EVERY`], so summer time comes within that.

// =============================================================================
// Imports
// =============================================================================

use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use log::debug;

// =============================================================================
// Constants
// =============================================================================

const ASK_EVERY: Duration = Duration::from_secs(600);

// =============================================================================
// Public API
// =============================================================================

/// How far local time is ahead of UTC, as last asked.
#[derive(Debug, Default)]
pub struct LocalClock {
    asked: Option<Instant>,
    ahead_min: Option<i64>,
}

impl LocalClock {
    /// Minutes since midnight and the weekday (Monday 1); `None` if the
    /// system doesn't say.
    pub fn now(&mut self) -> Option<(u16, u8)> {
        self.minutes().map(day_time)
    }

    /// Minutes since 1970 in local time; `None` if the system doesn't say.
    pub fn minutes(&mut self) -> Option<i64> {
        if self.asked.is_none_or(|at| at.elapsed() >= ASK_EVERY) {
            self.asked = Some(Instant::now());
            self.ahead_min = ahead().or(self.ahead_min);
        }
        let utc = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        let utc_min = i64::try_from(utc.as_secs() / 60).ok()?;
        Some(utc_min + self.ahead_min?)
    }
}

/// `minutes` since 1970 as minutes since midnight and the weekday.
fn day_time(minutes: i64) -> (u16, u8) {
    let day = minutes.div_euclid(1440);
    // 1970-01-01 was a Thursday.
    let weekday = (day + 3).rem_euclid(7) + 1;
    (
        u16::try_from(minutes.rem_euclid(1440)).unwrap_or(0),
        u8::try_from(weekday).unwrap_or(1),
    )
}

/// Windows keeps its distance the other way round, with summer time in it.
#[cfg(windows)]
fn ahead() -> Option<i64> {
    let said = run(
        &crate::wake::system32("reg.exe"),
        &[
            "query",
            r"HKLM\SYSTEM\CurrentControlSet\Control\TimeZoneInformation",
            "/v",
            "ActiveTimeBias",
        ],
    )?;
    bias(&said).map(|behind| -behind)
}

/// `ActiveTimeBias    REG_DWORD    0xffffffc4` in minutes.
#[cfg(any(windows, test))]
fn bias(said: &str) -> Option<i64> {
    let hex = said.split_whitespace().find_map(|w| w.strip_prefix("0x"))?;
    let bits = u32::from_str_radix(hex, 16).ok()?;
    Some(i32::from_ne_bytes(bits.to_ne_bytes()).into())
}

#[cfg(not(windows))]
fn ahead() -> Option<i64> {
    zone(&run(&crate::attach_driver::linux_tool("date"), &["+%z"])?)
}

/// `+0530` in minutes.
#[cfg(any(not(windows), test))]
fn zone(said: &str) -> Option<i64> {
    let said = said.trim();
    let (sign, digits) = said.split_at_checked(1)?;
    let (h, m) = digits.split_at_checked(2)?;
    let minutes = h.parse::<i64>().ok()? * 60 + m.parse::<i64>().ok()?;
    Some(if sign == "-" { -minutes } else { minutes })
}

fn run(program: &std::path::Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(crate::wake::CREATE_NO_WINDOW);
    }
    match command.output() {
        Ok(out) if out.status.success() => Some(String::from_utf8_lossy(&out.stdout).into_owned()),
        Ok(out) => {
            debug!("local time: the system answered {}", out.status);
            None
        }
        Err(e) => {
            debug!("local time: {e}");
            None
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_distance_from_utc_and_the_weekday() {
        assert_eq!(bias("  ActiveTimeBias  REG_DWORD  0xffffffc4"), Some(-60));
        assert_eq!(bias("  ActiveTimeBias  REG_DWORD  0x1a4"), Some(420));
        assert_eq!(zone("+0530\n"), Some(330));
        assert_eq!(zone("-0800"), Some(-480));
        // 2026-12-24 21:30 UTC, a Thursday; an hour before 1970.
        assert_eq!(day_time(29_969_130), (1290, 4));
        assert_eq!(day_time(-60), (1380, 3));
        assert!(LocalClock::default().now().is_some());
    }
}
