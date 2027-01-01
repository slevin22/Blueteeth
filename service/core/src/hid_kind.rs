//! What kind of device a HID device is (mouse, keyboard, controller or
//! other), for "Move devices mid-session" by device type
//! (`protocol/tunnel.md` §14, node setting `0x0E`; docs/room-choosing.md
//! "By device type").
//!
//! The node decides handoffs, so it classifies each device itself
//! (`firmware/src/hid_kind.c`); the service uses the same rules to show the
//! kind on the device's page, so the owner can see why it did or didn't
//! move. Both are tested against `protocol/hid-kind-vectors.txt`.
//!
//! Rules, first match wins:
//! 1. IDs from a known source with Nintendo's (0x057E) or Valve's (0x28DE)
//!    USB vendor ID: a controller. Switch 2 controllers are announced with a
//!    made-up vendor descriptor, and Steam Controllers declare keyboard and
//!    mouse collections for lizard mode.
//! 2. Any top-level Game Pad (Generic Desktop 0x05) or Joystick (0x04)
//!    collection: a controller.
//! 3. Any top-level Keyboard (0x06) or Keypad (0x07): a keyboard (so a
//!    keyboard with a touchpad is a keyboard).
//! 4. Any top-level Mouse (0x02) or Pointer (0x01): a mouse.
//! 0. Any top-level collection of page `0xFFBA`, usage `0x01`, which nodes
//!    make up for headphones (`protocol/tunnel.md` §25): audio, before all
//!    of these.
//! 5. Anything else, including a descriptor that can't be read: other.
//!
//! This walks the descriptor's items itself rather than using
//! [`crate::hid_report`], which refuses a descriptor it can't fully parse:
//! the node judges a broken descriptor on what came before the break, and
//! the two must agree.

// =============================================================================
// Imports
// =============================================================================

use crate::tunnel::message::IdSource;

// =============================================================================
// Constants
// =============================================================================

/// Short item types and the tags used (HID 1.11 §6.2.2.2, §6.2.2.4-8).
#[rustfmt::skip]
mod item {
    pub const MAIN           : u8 = 0;
    pub const GLOBAL         : u8 = 1;
    pub const LOCAL          : u8 = 2;
    pub const LONG           : u8 = 0xFE; // §6.2.2.3: size, tag, data
    pub const INPUT          : u8 = 0x8;
    pub const OUTPUT         : u8 = 0x9;
    pub const FEATURE        : u8 = 0xB;
    pub const COLLECTION     : u8 = 0xA;
    pub const END_COLLECTION : u8 = 0xC;
    pub const USAGE_PAGE     : u8 = 0x0;
    pub const PUSH           : u8 = 0xA;
    pub const POP            : u8 = 0xB;
    pub const USAGE          : u8 = 0x0;
}

/// Generic Desktop page and usages (HID Usage Tables 1.4 §4).
#[rustfmt::skip]
mod usage {
    pub const GENERIC_DESKTOP : u32 = 0x01;
    pub const POINTER         : u32 = 0x01;
    pub const MOUSE           : u32 = 0x02;
    pub const JOYSTICK        : u32 = 0x04;
    pub const GAME_PAD        : u32 = 0x05;
    pub const KEYBOARD        : u32 = 0x06;
    pub const KEYPAD          : u32 = 0x07;
}

/// [`abilities`]: it can type.
pub const TYPES: u8 = 0x01;
/// [`abilities`]: it can move the pointer and click.
pub const POINTS: u8 = 0x02;

/// Push levels kept, as the node keeps them; deeper Pushes are ignored.
const STACK_DEPTH: usize = 4;

/// The collection a node gives what plays sound: page and usage.
const AUDIO: (u32, u32) = (0xFFBA, 0x01);

/// USB-IF vendor IDs of makers whose devices are all controllers.
const CONTROLLER_VENDORS: [u16; 2] = [0x057E, 0x28DE];

// =============================================================================
// Types
// =============================================================================

/// A device's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Its descriptor isn't known yet (never moved).
    Unknown,
    /// A mouse or other pointer.
    Mouse,
    /// A keyboard or keypad.
    Keyboard,
    /// A gamepad or joystick.
    Controller,
    /// Anything else (remotes, vendor devices).
    Other,
    /// Headphones, speakers: it plays sound (never moved by itself).
    Audio,
}

/// A device's own choice for moving mid-session (the device page's "Move
/// mid-session"), sent to nodes in `HANDOFF_OVERRIDES`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// Follow its kind's switch.
    Default,
    /// Move even if its kind's switch is off.
    Always,
    /// Never move.
    Never,
}

// =============================================================================
// Public API
// =============================================================================

impl Kind {
    /// The kind for a word [`Kind::as_str`] gives; anything else is
    /// `Unknown`.
    #[must_use]
    pub fn from_word(word: &str) -> Self {
        match word {
            "mouse" => Self::Mouse,
            "keyboard" => Self::Keyboard,
            "controller" => Self::Controller,
            "other" => Self::Other,
            "audio" => Self::Audio,
            _ => Self::Unknown,
        }
    }

    /// The word the state and log use: `mouse`, `keyboard`, `controller`,
    /// `other`, `audio` or `unknown`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Mouse => "mouse",
            Self::Keyboard => "keyboard",
            Self::Controller => "controller",
            Self::Other => "other",
            Self::Audio => "audio",
        }
    }

    /// Its bit in node setting `0x0E`; 0 for [`Kind::Unknown`] and
    /// [`Kind::Audio`].
    #[must_use]
    pub fn bit(self) -> u8 {
        match self {
            Self::Unknown | Self::Audio => 0,
            Self::Mouse => 0x01,
            Self::Keyboard => 0x02,
            Self::Controller => 0x04,
            Self::Other => 0x08,
        }
    }
}

impl Choice {
    /// From the device setting's word (`default`, `always`, `never`).
    #[must_use]
    pub fn from_setting(text: &str) -> Option<Self> {
        match text {
            "default" => Some(Self::Default),
            "always" => Some(Self::Always),
            "never" => Some(Self::Never),
            _ => None,
        }
    }

    /// Its byte in `HANDOFF_OVERRIDES` (0 is never sent).
    #[must_use]
    pub fn byte(self) -> u8 {
        match self {
            Self::Default => 0,
            Self::Always => 1,
            Self::Never => 2,
        }
    }
}

/// Every kind's bit: node setting `0x0E`'s default.
pub const ALL_KINDS: u8 = 0x0F;

/// The kind of a device with this report descriptor and these IDs.
/// Never [`Kind::Unknown`].
#[must_use]
pub fn classify(descriptor: &[u8], id_source: IdSource, vendor_id: u16) -> Kind {
    let seen = top_level_usages(descriptor);
    if seen.contains(&AUDIO) {
        return Kind::Audio;
    }
    if id_source != IdSource::Unknown && CONTROLLER_VENDORS.contains(&vendor_id) {
        return Kind::Controller;
    }
    let any = |wanted: &[u32]| {
        seen.iter()
            .any(|&(page, u)| page == usage::GENERIC_DESKTOP && wanted.contains(&u))
    };
    if any(&[usage::GAME_PAD, usage::JOYSTICK]) {
        Kind::Controller
    } else if any(&[usage::KEYBOARD, usage::KEYPAD]) {
        Kind::Keyboard
    } else if any(&[usage::MOUSE, usage::POINTER]) {
        Kind::Mouse
    } else {
        Kind::Other
    }
}

/// Whether a device of `kind` may be handed off with node setting `0x0E`
/// = `kinds` and its own `choice` (handoff itself on). A device whose kind
/// isn't known yet never is. The node's rule (`hid_kind_may_move`).
#[must_use]
pub fn may_move(kind: Kind, kinds: u8, choice: Choice) -> bool {
    match (kind, choice) {
        (Kind::Unknown | Kind::Audio, _) | (_, Choice::Never) => false,
        (_, Choice::Always) => true,
        (_, Choice::Default) => kinds & kind.bit() != 0,
    }
}

/// What a device with this report descriptor could do on a PC that takes it
/// as it is: [`TYPES`], [`POINTS`] or both. Unlike [`classify`] it judges
/// what the device may be made to do, not what it is: any part of the
/// descriptor counts, and what isn't plainly harmless, or can be read in
/// more than one way, counts as both.
#[must_use]
pub fn abilities(descriptor: &[u8]) -> u8 {
    /// Pages whose collections neither type nor point: simulation, game,
    /// generic device, consumer, force feedback, sensors, battery (two).
    const HARMLESS_PAGES: [u32; 8] = [0x02, 0x05, 0x06, 0x0C, 0x0F, 0x20, 0x84, 0x85];
    /// Generic Desktop: joystick, gamepad, multi-axis, system control.
    const HARMLESS_DESKTOP: [u32; 4] = [0x04, 0x05, 0x08, 0x80];
    const BOTH: u8 = TYPES | POINTS;
    const KEY_CODES: u32 = 0x07;
    const DIGITIZER: u32 = 0x0D;
    let of = |page: u32, usage: u32| match (page, usage) {
        (usage::GENERIC_DESKTOP, usage::KEYBOARD | usage::KEYPAD) => TYPES,
        (usage::GENERIC_DESKTOP, usage::MOUSE | usage::POINTER) => POINTS,
        (usage::GENERIC_DESKTOP, u) if HARMLESS_DESKTOP.contains(&u) => 0,
        (DIGITIZER, _) => POINTS,
        (p, _) if HARMLESS_PAGES.contains(&p) || (0xFF00..=0xFFFF).contains(&p) => 0,
        _ => BOTH,
    };
    let mut can = 0;
    let mut stack = Vec::new();
    let mut page = 0u32;
    // Each usage since the last main item, with its page if it has its own.
    let mut usages: Vec<(Option<u32>, u32)> = Vec::new();
    let mut depth = 0u32;
    let mut rest = descriptor;
    while let Some((&prefix, after)) = rest.split_first() {
        let size = match prefix & 0x03 {
            3 => 4,
            n => usize::from(n),
        };
        let Some((data, next)) = after
            .split_at_checked(size)
            .filter(|_| prefix != item::LONG)
        else {
            return BOTH;
        };
        rest = next;
        let value = data
            .iter()
            .rev()
            .fold(0u32, |v, &b| (v << 8) | u32::from(b));
        match ((prefix >> 2) & 0x03, prefix >> 4) {
            (item::GLOBAL, item::USAGE_PAGE) => {
                page = value;
                if page == KEY_CODES {
                    can |= TYPES;
                }
            }
            (item::GLOBAL, item::PUSH) => stack.push(page),
            (item::GLOBAL, item::POP) => match stack.pop() {
                Some(saved) => page = saved,
                None => return BOTH,
            },
            // Usage, Usage Minimum and Maximum.
            (item::LOCAL, 0..=2) => {
                let own = (size == 4).then_some(value >> 16);
                if own == Some(KEY_CODES) {
                    can |= TYPES;
                }
                usages.push((own, value & 0xFFFF));
                // The page when it's given, or when it's used: readers differ.
                usages.push((own.or(Some(page)), value & 0xFFFF));
            }
            (item::MAIN, item::COLLECTION) => {
                // An application's, or whatever is outermost.
                if depth == 0 || value == 1 {
                    if usages.is_empty() {
                        return BOTH;
                    }
                    for (own, usage) in &usages {
                        can |= of(own.unwrap_or(page), *usage);
                    }
                }
                depth = depth.saturating_add(1);
                usages.clear();
            }
            (item::MAIN, tag) => {
                if tag == item::END_COLLECTION {
                    depth = depth.saturating_sub(1);
                }
                usages.clear();
            }
            _ => {}
        }
    }
    can
}

// =============================================================================
// Helpers
// =============================================================================

/// The (page, usage) of each top-level collection, in order. A collection's
/// usage is the first Usage since the last main item; a 4-byte Usage
/// carries its own page (HID 1.11 §6.2.2.8). Stops at an item cut short.
fn top_level_usages(descriptor: &[u8]) -> Vec<(u32, u32)> {
    let mut found = Vec::new();
    let mut stack = [0u32; STACK_DEPTH];
    let mut pushed = 0usize;
    let mut page = 0u32;
    let mut pending: Option<(u32, u32)> = None;
    let mut depth = 0u32;
    let mut rest = descriptor;
    while let Some((&prefix, after)) = rest.split_first() {
        if prefix == item::LONG {
            let Some((&size, _)) = after.split_first() else {
                break;
            };
            let Some(next) = after.get(2 + usize::from(size)..) else {
                break; // cut short
            };
            rest = next;
            continue;
        }
        let size = match prefix & 0x03 {
            3 => 4,
            n => usize::from(n),
        };
        let Some((data, next)) = after.split_at_checked(size) else {
            break; // cut short
        };
        rest = next;
        let value = data
            .iter()
            .rev()
            .fold(0u32, |v, &b| (v << 8) | u32::from(b));
        let tag = prefix >> 4;
        match (prefix >> 2) & 0x03 {
            item::GLOBAL => match tag {
                item::USAGE_PAGE => page = value,
                item::PUSH => {
                    if let Some(slot) = stack.get_mut(pushed) {
                        *slot = page;
                    }
                    pushed = pushed.saturating_add(1);
                }
                item::POP if pushed > 0 => {
                    pushed -= 1;
                    if let Some(&saved) = stack.get(pushed) {
                        page = saved;
                    }
                }
                _ => {}
            },
            item::LOCAL if tag == item::USAGE && pending.is_none() => {
                pending = Some(if size == 4 {
                    (value >> 16, value & 0xFFFF)
                } else {
                    (page, value)
                });
            }
            item::MAIN => {
                match tag {
                    item::COLLECTION => {
                        if depth == 0 {
                            found.extend(pending);
                        }
                        depth = depth.saturating_add(1);
                    }
                    item::END_COLLECTION => depth = depth.saturating_sub(1),
                    item::INPUT | item::OUTPUT | item::FEATURE => {}
                    _ => continue, // a reserved main tag: locals kept
                }
                pending = None; // locals last until the next main item
            }
            _ => {}
        }
    }
    found
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests fail loudly by design
mod tests {
    use super::*;

    #[test]
    fn abilities_miss_no_keyboard_or_mouse() {
        let can = |text: &str| abilities(&hex(&text.replace(' ', "")));
        assert_eq!(can("0501 0906 A101 C0"), TYPES);
        assert_eq!(can("0501 0902 A101 0901 A100 C0 C0"), POINTS);
        // A gamepad, with a consumer and a vendor collection.
        let pad = "0501 0905 A101 0930 8102 C0";
        assert_eq!(can(pad), 0);
        assert_eq!(
            can(&format!("{pad} 050C 0901 A101 C0 0600FF 0901 A101 C0")),
            0
        );
        for (hidden, wanted) in [
            ("0501 0906 A101 C0", TYPES),                // after the gamepad
            ("0B06000100 A101 C0", TYPES),               // its page in the usage
            ("0905 0906 A101 C0", TYPES),                // the second usage
            ("050C 0906 0501 A101 C0", TYPES),           // the page after the usage
            ("0905 A101 0906 A101 C0 C0", TYPES),        // inside another
            ("0905 A101 0507 1904 2965 8100 C0", TYPES), // key codes in a gamepad
            ("050D 0904 A101 C0", POINTS),               // a touch screen
            ("FE0100 00", TYPES | POINTS),               // a long item
            ("B4", TYPES | POINTS),                      // a Pop of nothing
            ("0501 09", TYPES | POINTS),                 // cut short
            ("A101 C0", TYPES | POINTS),                 // no usage
        ] {
            assert_eq!(can(&format!("{pad} {hidden}")) & wanted, wanted, "{hidden}");
        }
    }

    const VECTORS: &str = include_str!("../../../protocol/hid-kind-vectors.txt");

    fn hex(text: &str) -> Vec<u8> {
        if text == "-" {
            return Vec::new();
        }
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex in vectors"))
            .collect()
    }

    fn kind_named(name: &str) -> Kind {
        [
            Kind::Unknown,
            Kind::Mouse,
            Kind::Keyboard,
            Kind::Controller,
            Kind::Other,
            Kind::Audio,
        ]
        .into_iter()
        .find(|k| k.as_str() == name)
        .expect("a kind")
    }

    fn source(text: &str) -> IdSource {
        match text {
            "0" => IdSource::Unknown,
            "1" => IdSource::BluetoothSig,
            "2" => IdSource::UsbIf,
            _ => panic!("id source {text}"),
        }
    }

    #[test]
    fn kinds_match_the_shared_vectors() {
        let mut count = 0;
        for line in VECTORS.lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if let ["kind", name, expected, id_source, vendor, descriptor] = fields.as_slice() {
                let vendor = u16::from_str_radix(vendor, 16).unwrap();
                let got = classify(&hex(descriptor), source(id_source), vendor);
                assert_eq!(got, kind_named(expected), "{name}");
                count += 1;
            }
        }
        assert!(count >= 25, "vectors missing");
    }

    #[test]
    fn moves_match_the_shared_vectors() {
        let mut count = 0;
        for line in VECTORS.lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if let ["move", name, kind, kinds, choice, answer] = fields.as_slice() {
                let kinds = u8::from_str_radix(kinds, 16).unwrap();
                let choice = match *choice {
                    "follow" => Choice::Default,
                    other => Choice::from_setting(other).unwrap(),
                };
                let got = may_move(kind_named(kind), kinds, choice);
                assert_eq!(got, *answer == "yes", "{name}");
                count += 1;
            }
        }
        assert!(count >= 10, "vectors missing");
    }

    #[test]
    fn every_cut_of_a_descriptor_is_read_safely() {
        let pad = [
            0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0xFE, 0x02, 0x10, 0xAA, 0xBB, 0x0B, 0x05, 0x00,
            0x01, 0x00, 0x27, 0xFF, 0xFF, 0x00, 0x00, 0x81, 0x02, 0xC0,
        ];
        for length in 0..=pad.len() {
            let expected = if length >= 6 {
                Kind::Controller
            } else {
                Kind::Other
            };
            assert_eq!(
                classify(&pad[..length], IdSource::Unknown, 0),
                expected,
                "{length}"
            );
        }
    }

    #[test]
    fn deep_pushes_and_extra_pops_keep_the_page() {
        let deep = [
            0x05, 0x01, 0xA4, 0xA4, 0xA4, 0xA4, 0xA4, 0xA4, 0x05, 0x0C, 0xB4, 0xB4, 0xB4, 0xB4,
            0xB4, 0xB4, 0x09, 0x06, 0xA1, 0x01, 0xC0,
        ];
        assert_eq!(classify(&deep, IdSource::Unknown, 0), Kind::Keyboard);
        let pops = [0x05, 0x01, 0xB4, 0xB4, 0x09, 0x02, 0xA1, 0x01, 0xC0];
        assert_eq!(classify(&pops, IdSource::Unknown, 0), Kind::Mouse);
    }

    #[test]
    fn choices_read_from_the_setting_and_bits_match_the_key() {
        assert_eq!(Choice::from_setting("always"), Some(Choice::Always));
        assert_eq!(Choice::from_setting("sometimes"), None);
        assert_eq!(Choice::Never.byte(), 2);
        let all = [Kind::Mouse, Kind::Keyboard, Kind::Controller, Kind::Other];
        assert_eq!(all.iter().fold(0, |m, k| m | k.bit()), ALL_KINDS);
    }

    #[test]
    fn a_kind_comes_back_from_its_word_and_anything_else_is_unknown() {
        for kind in [
            Kind::Unknown,
            Kind::Mouse,
            Kind::Keyboard,
            Kind::Controller,
            Kind::Other,
        ] {
            assert_eq!(Kind::from_word(kind.as_str()), kind);
        }
        for word in ["", "Mouse", "gamepad", "mouse "] {
            assert_eq!(Kind::from_word(word), Kind::Unknown);
        }
    }
}
