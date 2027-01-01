//! Reads HID report descriptors (HID 1.11 §6.2.2) far enough to find where
//! each input control sits in a report, so profiles can pick out a
//! controller's sticks, triggers and buttons by what they are rather than by
//! fixed byte offsets.
//!
//! Only input reports are mapped. Output and feature reports are passed on
//! as the host writes them, so they need no map. Array inputs (keyboard key
//! lists) are kept apart ([`List`]): no profile needs them, only quick
//! switching (`crate::quick_switch`).

// =============================================================================
// Constants
// =============================================================================

/// Usage pages used by profiles (HID Usage Tables 1.5 §3).
#[rustfmt::skip]
pub mod page {
    /// Sticks, hat switches, pointers.
    pub const GENERIC_DESKTOP : u16 = 0x01;
    /// Simulation controls: Xbox triggers are Brake and Accelerator.
    pub const SIMULATION      : u16 = 0x02;
    /// Keys, by what a US keyboard prints on them.
    pub const KEYBOARD        : u16 = 0x07;
    /// Buttons, numbered from 1.
    pub const BUTTON          : u16 = 0x09;
    /// Media keys and the like.
    pub const CONSUMER        : u16 = 0x0C;
}

/// Item tags, with the size bits cleared (HID 1.11 §6.2.2.4–6.2.2.8).
#[rustfmt::skip]
mod tag {
    // Main
    pub const INPUT          : u8 = 0x80;
    pub const OUTPUT         : u8 = 0x90;
    pub const FEATURE        : u8 = 0xB0;
    pub const COLLECTION     : u8 = 0xA0;
    pub const END_COLLECTION : u8 = 0xC0;
    // Global
    pub const USAGE_PAGE     : u8 = 0x04;
    pub const LOGICAL_MIN    : u8 = 0x14;
    pub const LOGICAL_MAX    : u8 = 0x24;
    pub const REPORT_SIZE    : u8 = 0x74;
    pub const REPORT_ID      : u8 = 0x84;
    pub const REPORT_COUNT   : u8 = 0x94;
    pub const PUSH           : u8 = 0xA4;
    pub const POP            : u8 = 0xB4;
    // Local
    pub const USAGE          : u8 = 0x08;
    pub const USAGE_MIN      : u8 = 0x18;
    pub const USAGE_MAX      : u8 = 0x28;
}

/// Main item data bits (HID 1.11 §6.2.2.5).
const CONSTANT: u32 = 0x01;
const VARIABLE: u32 = 0x02;

/// Prefix of a long item, which carries no report layout (HID 1.11 §6.2.2.3).
const LONG_ITEM: u8 = 0xFE;

/// Limits that keep a hostile descriptor from making huge reports.
const MAX_REPORT_SIZE: u32 = 32;
const MAX_REPORT_COUNT: u32 = 1024;
const MAX_PUSH_DEPTH: usize = 8;
/// Collection item data for an application (top-level) collection.
const APPLICATION_COLLECTION: u32 = 0x01;

// =============================================================================
// Types
// =============================================================================

/// One input control: where it is in its report and what it reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field {
    /// The report's ID, 0 if the device doesn't use IDs.
    pub report_id: u8,
    /// Usage page of the control.
    pub usage_page: u16,
    /// Usage of the control within its page.
    pub usage: u16,
    /// Bit position after the report ID byte.
    pub bit_offset: u32,
    /// Size in bits.
    pub bit_size: u32,
    /// Smallest value the control reports.
    pub logical_min: i32,
    /// Largest value the control reports.
    pub logical_max: i32,
    /// Index of its top-level (application) collection in
    /// [`InputMap::applications`]; [`NO_APPLICATION`] if outside any.
    pub application: u8,
}

/// [`Field::application`] of a control outside any application collection.
pub const NO_APPLICATION: u8 = u8::MAX;

/// An array input: `count` places next to each other, each saying which of
/// its controls is on (a keyboard's list of the keys held).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct List {
    /// The first place, with the lowest value's usage.
    pub first: Field,
    /// How many places.
    pub count: u32,
    /// The usages of the values from the logical minimum up, where they
    /// aren't one range from [`Self::first`]'s.
    usages: Vec<(u16, u16)>,
}

/// One input report's size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReportSize {
    /// Its ID, 0 if the device doesn't use IDs.
    pub report_id: u8,
    /// Its bits, without the ID byte.
    pub bits: u32,
    /// The top-level collection it starts in, as [`Field::application`].
    pub application: u8,
}

/// The input controls a descriptor declares.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InputMap {
    /// Every variable input control, in descriptor order.
    pub fields: Vec<Field>,
    /// Every array input, in descriptor order.
    pub lists: Vec<List>,
    /// Every input report's size, in descriptor order.
    pub reports: Vec<ReportSize>,
    /// Whether reports start with a report ID byte.
    pub uses_report_ids: bool,
    /// Usage page and usage of each top-level (application) collection, in
    /// descriptor order: (1, 5) is a Game Pad, (1, 6) a Keyboard.
    pub applications: Vec<(u16, u16)>,
    /// IDs of the input reports declared, in descriptor order, each once
    /// (0 if the device doesn't use IDs).
    pub input_ids: Vec<u8>,
    /// IDs of the feature reports declared, as above.
    pub feature_ids: Vec<u8>,
}

/// Why a descriptor couldn't be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// An item runs past the end of the descriptor.
    Truncated(usize),
    /// Too many `PUSH`es, a `POP` with nothing pushed, or sizes past the limits.
    Unsupported(usize),
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Truncated(at) => write!(f, "report descriptor ends inside the item at byte {at}"),
            Self::Unsupported(at) => write!(f, "report descriptor item at byte {at} not supported"),
        }
    }
}

impl std::error::Error for ParseError {}

#[derive(Debug, Clone, Copy, Default)]
struct Globals {
    usage_page: u16,
    logical_min: i32,
    logical_max: i32,
    report_size: u32,
    report_count: u32,
    report_id: u8,
}

/// Local items, reset after each main item.
#[derive(Debug, Default)]
struct Locals {
    /// (page, usage); page 0 means "the current usage page".
    usages: Vec<(u16, u16)>,
    usage_min: Option<(u16, u16)>,
    usage_max: Option<(u16, u16)>,
}

impl Locals {
    /// The usage of the `index`th control of a main item.
    fn usage(&self, index: u32) -> Option<(u16, u16)> {
        if let (Some(min), Some(max)) = (self.usage_min, self.usage_max) {
            let usage = u32::from(min.1) + index;
            return (usage <= u32::from(max.1)).then(|| (min.0, u16::try_from(usage).unwrap_or(0)));
        }
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        self.usages.get(index).or(self.usages.last()).copied()
    }

    /// An array input at `offset`, if its usages are given.
    fn list(&self, globals: &Globals, offset: u32, application: u8) -> Option<List> {
        let paged = |(page, usage)| {
            let page = if page == 0 { globals.usage_page } else { page };
            (page, usage)
        };
        let (usage_page, usage) = paged(self.usage_min.or(self.usages.first().copied())?);
        let usages = match self.usage_min {
            Some(_) => Vec::new(),
            None => self.usages.iter().copied().map(paged).collect(),
        };
        Some(List {
            first: Field {
                report_id: globals.report_id,
                usage_page,
                usage,
                bit_offset: offset,
                bit_size: globals.report_size,
                logical_min: globals.logical_min,
                logical_max: globals.logical_max,
                application,
            },
            count: globals.report_count,
            usages,
        })
    }
}

// =============================================================================
// Helpers
// =============================================================================

fn unsigned(data: &[u8]) -> u32 {
    data.iter()
        .rev()
        .fold(0, |value, &b| value << 8 | u32::from(b))
}

/// The item's data as a signed value (logical minimum and maximum).
fn signed(data: &[u8]) -> i32 {
    match data.len() {
        1 => i32::from(i8::from_le_bytes([data[0]])),
        2 => i32::from(i16::from_le_bytes([data[0], data[1]])),
        4 => i32::from_le_bytes([data[0], data[1], data[2], data[3]]),
        _ => 0,
    }
}

/// A usage item: a 4-byte one carries its own page in the high half.
fn usage_of(data: &[u8]) -> (u16, u16) {
    let value = unsigned(data);
    let page = if data.len() == 4 {
        (value >> 16) as u16
    } else {
        0
    };
    (page, (value & 0xFFFF) as u16)
}

// =============================================================================
// Public API
// =============================================================================

impl InputMap {
    /// Maps a report descriptor's input controls.
    ///
    /// # Errors
    /// [`ParseError`] if the descriptor is cut short or uses `PUSH`/`POP` or
    /// sizes beyond what any real device needs.
    pub fn parse(descriptor: &[u8]) -> Result<Self, ParseError> {
        let mut map = Self::default();
        let mut globals = Globals::default();
        let mut stack: Vec<Globals> = Vec::new();
        let mut locals = Locals::default();
        let mut depth = 0u32;
        let mut application = NO_APPLICATION;

        let mut at = 0;
        while at < descriptor.len() {
            let prefix = descriptor[at];
            if prefix == LONG_ITEM {
                let len = usize::from(*descriptor.get(at + 1).ok_or(ParseError::Truncated(at))?);
                at += 3 + len;
                continue;
            }
            let len = match prefix & 0x03 {
                3 => 4,
                n => usize::from(n),
            };
            let data = descriptor
                .get(at + 1..at + 1 + len)
                .ok_or(ParseError::Truncated(at))?;
            let item = prefix & 0xFC;
            match item {
                tag::INPUT => {
                    if !map.input_ids.contains(&globals.report_id) {
                        map.input_ids.push(globals.report_id);
                    }
                    let flags = unsigned(data);
                    let bits = globals.report_size * globals.report_count;
                    let size = map.size_of(globals.report_id, application);
                    let offset = map.reports[size].bits;
                    if flags & (CONSTANT | VARIABLE) == 0 {
                        map.lists.extend(locals.list(&globals, offset, application));
                    }
                    if flags & CONSTANT == 0 && flags & VARIABLE != 0 {
                        for index in 0..globals.report_count {
                            let Some((page, usage)) = locals.usage(index) else {
                                continue;
                            };
                            map.fields.push(Field {
                                report_id: globals.report_id,
                                usage_page: if page == 0 { globals.usage_page } else { page },
                                usage,
                                bit_offset: offset + index * globals.report_size,
                                bit_size: globals.report_size,
                                logical_min: globals.logical_min,
                                logical_max: globals.logical_max,
                                application,
                            });
                        }
                    }
                    map.reports[size].bits = offset.saturating_add(bits);
                    locals = Locals::default();
                }
                tag::FEATURE => {
                    if !map.feature_ids.contains(&globals.report_id) {
                        map.feature_ids.push(globals.report_id);
                    }
                    locals = Locals::default();
                }
                tag::COLLECTION => {
                    if depth == 0 && unsigned(data) == APPLICATION_COLLECTION {
                        let (page, usage) = locals.usage(0).unwrap_or((0, 0));
                        let page = if page == 0 { globals.usage_page } else { page };
                        map.applications.push((page, usage));
                        application =
                            u8::try_from(map.applications.len() - 1).unwrap_or(NO_APPLICATION);
                    }
                    depth += 1;
                    locals = Locals::default();
                }
                tag::END_COLLECTION => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        application = NO_APPLICATION;
                    }
                    locals = Locals::default();
                }
                tag::OUTPUT => {
                    locals = Locals::default();
                }
                tag::USAGE_PAGE => globals.usage_page = unsigned(data) as u16,
                tag::LOGICAL_MIN => globals.logical_min = signed(data),
                tag::LOGICAL_MAX => {
                    // A maximum written as unsigned (26 FF 03) is read as
                    // such unless the minimum is negative.
                    globals.logical_max = if globals.logical_min < 0 {
                        signed(data)
                    } else {
                        i32::try_from(unsigned(data)).unwrap_or(i32::MAX)
                    };
                }
                tag::REPORT_SIZE => {
                    globals.report_size = unsigned(data);
                    if globals.report_size > MAX_REPORT_SIZE {
                        return Err(ParseError::Unsupported(at));
                    }
                }
                tag::REPORT_COUNT => {
                    globals.report_count = unsigned(data);
                    if globals.report_count > MAX_REPORT_COUNT {
                        return Err(ParseError::Unsupported(at));
                    }
                }
                tag::REPORT_ID => {
                    globals.report_id = unsigned(data) as u8;
                    map.uses_report_ids = true;
                }
                tag::PUSH => {
                    if stack.len() >= MAX_PUSH_DEPTH {
                        return Err(ParseError::Unsupported(at));
                    }
                    stack.push(globals);
                }
                tag::POP => globals = stack.pop().ok_or(ParseError::Unsupported(at))?,
                tag::USAGE => locals.usages.push(usage_of(data)),
                tag::USAGE_MIN => locals.usage_min = Some(usage_of(data)),
                tag::USAGE_MAX => locals.usage_max = Some(usage_of(data)),
                _ => {} // units, exponents, physical ranges, strings, designators
            }
            at += 1 + len;
        }
        Ok(map)
    }

    /// Where report `report_id`'s size is in [`Self::reports`], added if new.
    fn size_of(&mut self, report_id: u8, application: u8) -> usize {
        if let Some(at) = self.reports.iter().position(|r| r.report_id == report_id) {
            return at;
        }
        self.reports.push(ReportSize {
            report_id,
            bits: 0,
            application,
        });
        self.reports.len() - 1
    }

    /// The first input control with this usage.
    pub fn find(&self, usage_page: u16, usage: u16) -> Option<Field> {
        self.fields
            .iter()
            .find(|f| f.usage_page == usage_page && f.usage == usage)
            .copied()
    }
}

impl List {
    /// The control a place holding `value` says is on.
    #[must_use]
    pub fn usage(&self, value: i64) -> Option<(u16, u16)> {
        let first = &self.first;
        if value < i64::from(first.logical_min) || value > i64::from(first.logical_max) {
            return None;
        }
        let index = value - i64::from(first.logical_min);
        if self.usages.is_empty() {
            let usage = u16::try_from(i64::from(first.usage) + index).ok()?;
            return Some((first.usage_page, usage));
        }
        self.usages.get(usize::try_from(index).ok()?).copied()
    }
}

impl Field {
    /// The control's value in `report` (report ID byte included if the
    /// device uses IDs), sign-extended if its logical minimum is negative.
    /// `None` if the report is too short to hold it.
    pub fn read(&self, report: &[u8], uses_report_ids: bool) -> Option<i64> {
        let data = if uses_report_ids {
            report.get(1..)?
        } else {
            report
        };
        let mut raw: u64 = 0;
        for bit in 0..self.bit_size {
            let position = self.bit_offset + bit;
            let byte = *data.get(usize::try_from(position / 8).ok()?)?;
            if byte >> (position % 8) & 1 != 0 {
                raw |= 1 << bit;
            }
        }
        if self.logical_min < 0 && self.bit_size > 0 && raw >> (self.bit_size - 1) & 1 != 0 {
            return Some(raw as i64 - (1i64 << self.bit_size));
        }
        Some(raw as i64)
    }

    /// Sets it in `report` to the low bits of `value`. What the report is too
    /// short for is left out.
    pub fn write(&self, report: &mut [u8], uses_report_ids: bool, value: u64) {
        let data = report.get_mut(usize::from(uses_report_ids)..);
        let data = data.unwrap_or_default();
        for bit in 0..self.bit_size {
            let position = self.bit_offset + bit;
            let byte = usize::try_from(position / 8).ok();
            let Some(byte) = byte.and_then(|at| data.get_mut(at)) else {
                return;
            };
            let mask = 1u8 << (position % 8);
            if value.checked_shr(bit).unwrap_or(0) & 1 != 0 {
                *byte |= mask;
            } else {
                *byte &= !mask;
            }
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A boot-style mouse: 3 buttons, 5 bits padding, signed X, Y.
    const MOUSE: [u8; 50] = [
        0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x09, 0x01, 0xA1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29,
        0x03, 0x15, 0x00, 0x25, 0x01, 0x95, 0x03, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x05,
        0x81, 0x03, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95,
        0x02, 0x81, 0x06, 0xC0, 0xC0,
    ];

    #[test]
    fn lists_input_and_feature_report_ids_once() {
        // ID 1: one input byte; ID 2: a feature byte twice; no ID 3 items.
        let descriptor = [
            0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0x75, 0x08, 0x95, 0x01, 0x85, 0x01, 0x09,
            0x01, 0x81, 0x02, 0x85, 0x02, 0x09, 0x02, 0xB1, 0x02, 0x09, 0x03, 0xB1, 0x02, 0x85,
            0x03, 0xC0,
        ];
        let map = InputMap::parse(&descriptor).unwrap();
        assert_eq!(map.applications, vec![(0xFF00, 1)]);
        assert_eq!(map.fields[0].application, 0);
        assert_eq!(map.input_ids, vec![1]);
        assert_eq!(map.feature_ids, vec![2]);
        assert_eq!(InputMap::parse(&MOUSE).unwrap().input_ids, vec![0]);
    }

    #[test]
    fn maps_buttons_padding_and_signed_axes() {
        let map = InputMap::parse(&MOUSE).unwrap();
        assert!(!map.uses_report_ids);
        assert_eq!(map.fields.len(), 5);
        let button3 = map.find(page::BUTTON, 3).unwrap();
        assert_eq!((button3.bit_offset, button3.bit_size), (2, 1));
        let y = map.find(page::GENERIC_DESKTOP, 0x31).unwrap();
        assert_eq!((y.bit_offset, y.bit_size, y.logical_min), (16, 8, -127));
        let report = [0b101, 0x05, 0xFB];
        assert_eq!(button3.read(&report, false), Some(1));
        assert_eq!(
            map.find(page::BUTTON, 2).unwrap().read(&report, false),
            Some(0)
        );
        assert_eq!(y.read(&report, false), Some(-5));
        assert_eq!(y.read(&report[..2], false), None);
    }

    #[test]
    fn report_ids_give_each_report_its_own_offsets() {
        // ID 1: one 16-bit X. ID 2: one 16-bit Y.
        let descriptor = [
            0x05, 0x01, 0x85, 0x01, 0x09, 0x30, 0x15, 0x00, 0x27, 0xFF, 0xFF, 0x00, 0x00, 0x75,
            0x10, 0x95, 0x01, 0x81, 0x02, 0x85, 0x02, 0x09, 0x31, 0x81, 0x02,
        ];
        let map = InputMap::parse(&descriptor).unwrap();
        assert!(map.uses_report_ids);
        let x = map.find(page::GENERIC_DESKTOP, 0x30).unwrap();
        let y = map.find(page::GENERIC_DESKTOP, 0x31).unwrap();
        assert_eq!((x.report_id, x.bit_offset, x.logical_max), (1, 0, 65535));
        assert_eq!((y.report_id, y.bit_offset), (2, 0));
        assert_eq!(x.read(&[1, 0x34, 0x12], true), Some(0x1234));
    }

    #[test]
    fn rejects_cut_short_and_unbalanced_descriptors() {
        assert_eq!(InputMap::parse(&[0x05]), Err(ParseError::Truncated(0)));
        assert_eq!(InputMap::parse(&[0xB4]), Err(ParseError::Unsupported(0)));
        assert_eq!(
            InputMap::parse(&[0x75, 0x40]),
            Err(ParseError::Unsupported(0))
        );
    }
}
