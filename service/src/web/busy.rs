//! How busy a node's radio is: about what share of the time its devices
//! take. A node doesn't measure that, so it's worked out from what they send:
//! each report takes a turn on the air, and each link some even when quiet.
//! What other radios around take isn't in it.

use std::time::Instant;

use super::model::{DeviceState, Model, NodeState};
use crate::tunnel::message::{AudioStatus, PadLink};

/// A Classic report and its answer: two slots of 0.625 ms.
const CLASSIC_REPORT_MS: f64 = 1.25;
/// An LE report of a usual length, with the gaps and the answer.
const LE_REPORT_MS: f64 = 0.7;
/// A link that says nothing: they still meet now and then. Milliseconds of
/// each second.
const QUIET_MS: f64 = 20.0;
/// Headphones that play, at the usual quality.
const SOUND_MS: f64 = 300.0;
/// The link to a console, which asks for a report all the time.
const CONSOLE_MS: f64 = 150.0;
/// [`AudioStatus::state`]: stopped.
const STOPPED: u8 = 0;

/// What a device takes of each second, ms.
fn device_ms(device: &DeviceState, now: Instant) -> f64 {
    let plays = |s: &Option<AudioStatus>| s.as_ref().is_some_and(|s| s.state != STOPPED);
    if device.sound.as_ref().is_some_and(|(_, s)| plays(s)) {
        return QUIET_MS + SOUND_MS;
    }
    let each = if device.transport == "classic" {
        CLASSIC_REPORT_MS
    } else {
        LE_REPORT_MS
    };
    QUIET_MS + device.reports.per_s(now) * each
}

impl Model {
    /// About how busy the node's radio is, percent; 0 while it's offline.
    #[must_use]
    pub fn busy(&self, node: &NodeState, now: Instant) -> u8 {
        if !node.plugged_in {
            return 0;
        }
        let here = |d: &&DeviceState| {
            d.connected && node.devs.values().any(|address| *address == d.address)
        };
        let devices: f64 = self
            .devices
            .iter()
            .filter(here)
            .map(|d| device_ms(d, now))
            .sum();
        let console = if node.pad == Some(PadLink::Connected) {
            CONSOLE_MS
        } else {
            0.0
        };
        percent(devices + console)
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0 to 100
fn percent(ms_of_a_second: f64) -> u8 {
    (ms_of_a_second / 10.0).round().clamp(0.0, 100.0) as u8
}
