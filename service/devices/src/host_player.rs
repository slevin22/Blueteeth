//! The player number the computer gives a virtual controller: Windows and
//! XInput (an Xbox 360 controller's ring), Steam and SDL (a DualSense's
//! player LEDs, a Pro Controller's player lights) each show it by setting
//! the controller's lights. In Auto, that number becomes the device's player
//! number (`players`, docs/gui-plan.md §4.4).
//!
//! A DualShock 4 only has a light-bar colour, which doesn't name a number
//! reliably, so it gives none.

// =============================================================================
// Imports
// =============================================================================

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use crate::xbox360::ring_player;

// =============================================================================
// Constants
// =============================================================================

const MICROSOFT: u16 = 0x045E;
const XBOX_360: u16 = 0x028E;

const SONY: u16 = 0x054C;
const DUALSENSE: u16 = 0x0CE6;
const DUALSENSE_EDGE: u16 = 0x0DF2;

const NINTENDO: u16 = 0x057E;
const SWITCH_PADS: [u16; 3] = [0x2006, 0x2007, 0x2009];

/// Xbox 360: the LED message, `01 03 <pattern>`.
const X360_LED: u8 = 0x01;

/// DualSense USB output report 2: valid_flag1 and the player LEDs.
const DS_OUTPUT: u8 = 0x02;
const DS_VALID_FLAG1: usize = 2;
const DS_PLAYER_INDICATOR: u8 = 0x10;
const DS_PLAYER_LEDS: usize = 44;
/// Player 1-8, as the DualSense profile and SDL light them.
const DS_PATTERNS: [u8; 8] = [0x04, 0x0A, 0x15, 0x1B, 0x1F, 0x11, 0x0E, 0x0F];

/// Switch output 0x01 (rumble and a subcommand): the subcommand and its
/// first argument.
const SWITCH_RUMBLE_AND_SUB: u8 = 0x01;
const SWITCH_SUB: usize = 10;
const SWITCH_PLAYER_LIGHTS: u8 = 0x30;
/// Player 1-8 as a Switch lights them; older SDL lit one light per player.
const SWITCH_PATTERNS: [u8; 8] = [0x01, 0x03, 0x07, 0x0F, 0x09, 0x05, 0x0D, 0x06];
const SWITCH_SINGLE: [u8; 4] = [0x01, 0x02, 0x04, 0x08];

// =============================================================================
// Types
// =============================================================================

/// The last player number the computer gave one virtual device, shared
/// between the USB/IP server (which sees the computer's output) and the
/// node's thread (which hands it to the player table). Cheap to clone.
#[derive(Debug, Clone, Default)]
pub struct HostPlayer(Arc<AtomicU8>);

// =============================================================================
// Public API
// =============================================================================

impl HostPlayer {
    /// The number, if the computer has given one (1-8).
    #[must_use]
    pub fn get(&self) -> Option<u8> {
        Some(self.0.load(Ordering::Relaxed)).filter(|n| *n > 0)
    }

    /// Notes output the computer sent a device with these IDs, keeping any
    /// player number it names.
    pub fn note(&self, vendor: u16, product: u16, output: &[u8]) {
        if let Some(n) = decode(vendor, product, output) {
            self.0.store(n, Ordering::Relaxed);
        }
    }
}

/// The player number (1-8) that `output`, sent by the computer to a
/// virtual device with these IDs, sets the lights to; `None` if it doesn't
/// name one (rumble, lights off, a blink or other pattern). `output` starts
/// with its report ID, or for an Xbox 360 controller its message type.
#[must_use]
pub fn decode(vendor: u16, product: u16, output: &[u8]) -> Option<u8> {
    match (vendor, product) {
        (MICROSOFT, XBOX_360) => xbox360(output),
        (SONY, DUALSENSE | DUALSENSE_EDGE) => dualsense(output),
        (NINTENDO, p) if SWITCH_PADS.contains(&p) => switch(output),
        _ => None,
    }
}

// =============================================================================
// Helpers
// =============================================================================

/// The ring patterns that name a player ([`ring_player`]).
fn xbox360(output: &[u8]) -> Option<u8> {
    match output {
        [X360_LED, 0x03, pattern, ..] => ring_player(*pattern),
        _ => None,
    }
}

fn dualsense(output: &[u8]) -> Option<u8> {
    if output.first() != Some(&DS_OUTPUT) || output.get(DS_VALID_FLAG1)? & DS_PLAYER_INDICATOR == 0
    {
        return None;
    }
    // Bit 5 only says "no fade".
    let leds = output.get(DS_PLAYER_LEDS)? & 0x1F;
    position(&DS_PATTERNS, leds)
}

fn switch(output: &[u8]) -> Option<u8> {
    if output.first() != Some(&SWITCH_RUMBLE_AND_SUB)
        || *output.get(SWITCH_SUB)? != SWITCH_PLAYER_LIGHTS
    {
        return None;
    }
    // Low nibble on, high nibble flashing: either way it's that player.
    let arg = *output.get(SWITCH_SUB + 1)?;
    switch_player(arg)
}

/// The player (1-8) that a Switch's player lights name: bits 0-3 on, bits
/// 4-7 flashing.
#[must_use]
pub fn switch_player(lights: u8) -> Option<u8> {
    let lights = (lights | (lights >> 4)) & 0x0F;
    position(&SWITCH_PATTERNS, lights).or_else(|| position(&SWITCH_SINGLE, lights))
}

/// The player (1-based) whose pattern `value` is.
fn position(patterns: &[u8], value: u8) -> Option<u8> {
    patterns
        .iter()
        .position(|p| *p == value)
        .and_then(|i| u8::try_from(i + 1).ok())
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_xbox_360_ring_names_players_one_to_four() {
        for (pattern, player) in [(2, 1), (5, 4), (6, 1), (7, 2), (9, 4)] {
            assert_eq!(
                decode(MICROSOFT, XBOX_360, &[0x01, 0x03, pattern]),
                Some(player)
            );
        }
        for pattern in [0, 1, 10, 13] {
            assert_eq!(decode(MICROSOFT, XBOX_360, &[0x01, 0x03, pattern]), None);
        }
        // Rumble isn't a number.
        assert_eq!(
            decode(MICROSOFT, XBOX_360, &[0x00, 0x08, 0, 9, 9, 0, 0, 0]),
            None
        );
    }

    fn dualsense_output(valid_flag1: u8, leds: u8) -> Vec<u8> {
        let mut usb = vec![0u8; 48];
        usb[0] = DS_OUTPUT;
        usb[DS_VALID_FLAG1] = valid_flag1;
        usb[DS_PLAYER_LEDS] = leds;
        usb
    }

    #[test]
    fn dualsense_player_leds_name_a_player_when_they_are_set() {
        assert_eq!(
            decode(SONY, DUALSENSE, &dualsense_output(0x14, 0x04)),
            Some(1)
        );
        assert_eq!(
            decode(SONY, DUALSENSE, &dualsense_output(0x10, 0x0A)),
            Some(2)
        );
        assert_eq!(
            decode(SONY, DUALSENSE_EDGE, &dualsense_output(0x10, 0x20 | 0x1B)),
            Some(4)
        );
        // The LEDs only count with their valid flag; off isn't a number.
        assert_eq!(decode(SONY, DUALSENSE, &dualsense_output(0x04, 0x0A)), None);
        assert_eq!(decode(SONY, DUALSENSE, &dualsense_output(0x10, 0x00)), None);
        assert_eq!(
            decode(SONY, DUALSENSE, &[DS_OUTPUT, 0, 0x10]),
            None,
            "too short"
        );
        // A DualShock 4 has no player LEDs.
        assert_eq!(decode(SONY, 0x09CC, &dualsense_output(0x10, 0x0A)), None);
    }

    fn switch_output(sub: u8, arg: u8) -> Vec<u8> {
        vec![0x01, 0x00, 0, 1, 0x40, 0x40, 0, 1, 0x40, 0x40, sub, arg]
    }

    #[test]
    fn switch_player_lights_name_a_player_steady_or_flashing() {
        assert_eq!(
            decode(NINTENDO, 0x2009, &switch_output(0x30, 0x01)),
            Some(1)
        );
        assert_eq!(
            decode(NINTENDO, 0x2009, &switch_output(0x30, 0x07)),
            Some(3)
        );
        assert_eq!(
            decode(NINTENDO, 0x2009, &switch_output(0x30, 0x30)),
            Some(2),
            "flashing"
        );
        assert_eq!(
            decode(NINTENDO, 0x2006, &switch_output(0x30, 0x08)),
            Some(4),
            "one light"
        );
        assert_eq!(decode(NINTENDO, 0x2009, &switch_output(0x30, 0x00)), None);
        assert_eq!(
            decode(NINTENDO, 0x2009, &switch_output(0x38, 0x01)),
            None,
            "home light"
        );
    }

    #[test]
    fn the_cell_keeps_the_last_number_named() {
        let cell = HostPlayer::default();
        assert_eq!(cell.get(), None);
        cell.note(MICROSOFT, XBOX_360, &[0x01, 0x03, 0x07]);
        assert_eq!(cell.get(), Some(2));
        cell.note(MICROSOFT, XBOX_360, &[0x01, 0x03, 0x00]);
        assert_eq!(cell.get(), Some(2), "lights off doesn't forget it");
        cell.clone().note(MICROSOFT, XBOX_360, &[0x01, 0x03, 0x09]);
        assert_eq!(cell.get(), Some(4), "clones share it");
    }
}
