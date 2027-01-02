//! Keys as an Apple TV's own remote app has them.

use crate::quick_switch::Button;
use crate::tv::media;

/// What a key does there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Does {
    /// A button of the remote.
    Press(u8),
    /// Something the video does once.
    Once(u8),
    /// Something it does while the key is held: how it starts and ends.
    While(u8, u8),
    /// On if it's asleep, and off if not.
    Power,
    Sleep,
}

/// Buttons (`_hidC`).
pub(super) mod button {
    pub const UP: u8 = 1;
    pub const DOWN: u8 = 2;
    pub const LEFT: u8 = 3;
    pub const RIGHT: u8 = 4;
    /// Back, as it's called now.
    pub const MENU: u8 = 5;
    pub const SELECT: u8 = 6;
    pub const HOME: u8 = 7;
    pub const VOLUME_UP: u8 = 8;
    pub const VOLUME_DOWN: u8 = 9;
    pub const SLEEP: u8 = 12;
    pub const WAKE: u8 = 13;
    pub const PLAY_PAUSE: u8 = 14;
    pub const CHANNEL_UP: u8 = 15;
    pub const CHANNEL_DOWN: u8 = 16;
    pub const GUIDE: u8 = 17;
    pub const PAGE_UP: u8 = 18;
    pub const PAGE_DOWN: u8 = 19;
}

/// What the video can do (`_mcc`).
mod video {
    pub const PLAY: u8 = 1;
    pub const PAUSE: u8 = 2;
    pub const NEXT: u8 = 3;
    pub const PREVIOUS: u8 = 4;
    pub const FORWARD: (u8, u8) = (8, 9);
    pub const REWIND: (u8, u8) = (10, 11);
}

/// What `button` does, if an Apple TV has it.
pub(super) fn does(button: Button) -> Option<Does> {
    use Does::{Once, Power, Press, Sleep, While};
    Some(match button {
        Button::Key(key) => Press(match key {
            0x28 | 0x58 => button::SELECT, // Enter
            0x29 => button::MENU,
            0x2C => button::PLAY_PAUSE, // Space
            0x4B => button::PAGE_UP,
            0x4E => button::PAGE_DOWN,
            0x4F => button::RIGHT,
            0x50 => button::LEFT,
            0x51 => button::DOWN,
            0x52 => button::UP,
            0xE3 | 0xE7 => button::HOME,
            _ => return None,
        }),
        Button::Media(usage) => match usage {
            0x30 => Power,
            0x34 => Sleep,
            media::SELECT => Press(button::SELECT),
            0x42 => Press(button::UP),
            0x43 => Press(button::DOWN),
            0x44 => Press(button::LEFT),
            0x45 => Press(button::RIGHT),
            media::MENU | 0x46 | media::BACK => Press(button::MENU),
            0x8D => Press(button::GUIDE),
            0x9C => Press(button::CHANNEL_UP),
            0x9D => Press(button::CHANNEL_DOWN),
            0xB0 => Once(video::PLAY),
            0xB1 | 0xB7 => Once(video::PAUSE),
            media::FORWARD => While(video::FORWARD.0, video::FORWARD.1),
            media::REWIND => While(video::REWIND.0, video::REWIND.1),
            0xB5 => Once(video::NEXT),
            0xB6 => Once(video::PREVIOUS),
            media::PLAY_PAUSE => Press(button::PLAY_PAUSE),
            media::VOLUME_UP => Press(button::VOLUME_UP),
            media::VOLUME_DOWN => Press(button::VOLUME_DOWN),
            media::HOME => Press(button::HOME),
            _ => return None,
        },
        _ => return None,
    })
}
