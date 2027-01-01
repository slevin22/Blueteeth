//! Keys as Android knows them (`KeyEvent`'s key codes).

use crate::quick_switch::Button;
use crate::tv::media;

/// The first of a run of keyboard usages, how many there are, and the code of
/// the first: those next to each other in both.
const RUNS: [(u8, u8, u16); 4] = [
    (0x04, 26, 29),  // A to Z
    (0x1E, 9, 8),    // 1 to 9
    (0x3A, 12, 131), // F1 to F12
    (0x59, 9, 145),  // the number pad's 1 to 9
];
const KEYS: [(u8, u16); 45] = [
    (0x27, 7),   // 0
    (0x28, 66),  // Enter
    (0x29, 4),   // Escape: Back
    (0x2A, 67),  // Backspace
    (0x2B, 61),  // Tab
    (0x2C, 62),  // Space
    (0x2D, 69),  // -
    (0x2E, 70),  // =
    (0x2F, 71),  // [
    (0x30, 72),  // ]
    (0x31, 73),  // backslash
    (0x33, 74),  // ;
    (0x34, 75),  // '
    (0x35, 68),  // `
    (0x36, 55),  // ,
    (0x37, 56),  // .
    (0x38, 76),  // /
    (0x39, 115), // Caps Lock
    (0x49, 124), // Insert
    (0x4A, 122), // Home
    (0x4B, 92),  // Page Up
    (0x4C, 112), // Delete
    (0x4D, 123), // End
    (0x4E, 93),  // Page Down
    (0x4F, 22),  // Right
    (0x50, 21),  // Left
    (0x51, 20),  // Down
    (0x52, 19),  // Up
    (0x54, 154), // the number pad's /
    (0x55, 155), // *
    (0x56, 156), // -
    (0x57, 157), // +
    (0x58, 160), // Enter
    (0x62, 144), // 0
    (0x63, 158), // .
    (0x65, 82),  // Menu
    (0x66, 26),  // Power
    (0xE0, 113), // Ctrl
    (0xE1, 59),  // Shift
    (0xE2, 57),  // Alt
    (0xE3, 3),   // Windows: Home
    (0xE4, 114),
    (0xE5, 60),
    (0xE6, 58),
    (0xE7, 3),
];
const MEDIA: [(u16, u16); 26] = [
    (0x30, 26),  // Power
    (0x34, 223), // Sleep
    (media::MENU, 82),
    (media::SELECT, 23),
    (0x42, 19), // Menu Up, Down, Left and Right: some remotes' arrows
    (0x43, 20),
    (0x44, 21),
    (0x45, 22),
    (0x46, 4),   // Menu Escape
    (0x60, 165), // Info
    (0x61, 175), // Captions
    (0x8D, 172), // Guide
    (0x9C, 166), // Channel up and down
    (0x9D, 167),
    (0xB0, 126), // Play
    (0xB1, 127), // Pause
    (media::FORWARD, 90),
    (media::REWIND, 89),
    (0xB5, 87), // Next and previous
    (0xB6, 88),
    (0xB7, 86), // Stop
    (media::PLAY_PAUSE, 85),
    (media::MUTE, 164),
    (media::VOLUME_UP, 24),
    (media::VOLUME_DOWN, 25),
    (media::SEARCH, 84),
];

/// The code of `button`, if Android has one.
pub(super) fn code(button: Button) -> Option<u16> {
    match button {
        Button::Key(key) => {
            let run = RUNS
                .iter()
                .find(|(from, count, _)| (*from..from + count).contains(&key));
            run.map(|(from, _, code)| code + u16::from(key - from))
                .or_else(|| KEYS.iter().find(|(k, _)| *k == key).map(|(_, code)| *code))
        }
        Button::Media(media::HOME) => Some(3),
        Button::Media(media::BACK) => Some(4),
        Button::Media(usage) => MEDIA
            .iter()
            .find(|(u, _)| *u == usage)
            .map(|(_, code)| *code),
        _ => None,
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_have_androids_codes() {
        for (button, wanted) in [
            (Button::Key(0x04), Some(29)),
            (Button::Key(0x1D), Some(54)),
            (Button::Key(0x1E), Some(8)),
            (Button::Key(0x26), Some(16)),
            (Button::Key(0x27), Some(7)),
            (Button::Key(0x61), Some(153)),
            (Button::Key(0x52), Some(19)),
            (Button::Media(media::SELECT), Some(23)),
            (Button::Media(media::BACK), Some(4)),
            (Button::Media(0x3FF), None),
            (Button::Numbered(1), None),
        ] {
            assert_eq!(code(button), wanted, "{button}");
        }
    }
}
