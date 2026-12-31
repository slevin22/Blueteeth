//! The pop-up of a quick switch (docs/quick-switching.md, "Pop-up"): a small
//! list of the computers with the one just chosen lit, over whatever is on
//! the screen.
//!
//! It must never disturb a game: `main` shows it in a window that takes no
//! focus and no clicks, and it goes by itself. Here is what it says and how
//! it's drawn, as pixels, with no platform code. Its letters come from
//! `assets/inter-medium-32.bin` (see `assets/README.md`).

// =============================================================================
// Imports
// =============================================================================

use serde::Deserialize;

// =============================================================================
// Constants
// =============================================================================

/// The letters, drawn once at 32 pixels and scaled down.
const LETTERS: &[u8] = include_bytes!("../assets/inter-medium-32.bin");
/// The size they were drawn at, in pixels.
const DRAWN_AT: f32 = 32.0;
/// Bytes of one letter's entry in [`LETTERS`], and before the first.
const ENTRY: usize = 7;
const HEAD: usize = 4;
/// Shown for a letter there isn't: an empty square.
const MISSING: char = '\u{25a1}';

// Colours, dark theme (GUI standards §4.2), as 0xRRGGBB.
const PAGE: u32 = 0x0004_050c;
const EDGE: u32 = 0x0066_6d8c;
const TEXT: u32 = 0x00f0_f1f9;
const MUTED: u32 = 0x00ab_b0c5;
const BRAND: u32 = 0x00fc_a76c;

// Sizes at 100 %, in pixels.
const WIDTH: f32 = 280.0;
const PADDING: f32 = 14.0;
const TITLE_SIZE: f32 = 13.0;
const TITLE_HEIGHT: f32 = 26.0;
const ROW_SIZE: f32 = 15.0;
const ROW_HEIGHT: f32 = 36.0;
const ROW_INSET: f32 = 12.0;
const ROW_RADIUS: f32 = 8.0;
const DOT_RADIUS: f32 = 3.5;
const DOT_SPACE: f32 = 20.0;
/// From the edge of the screen.
const MARGIN: f32 = 32.0;

// =============================================================================
// Types
// =============================================================================

/// One computer in the list.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Computer {
    /// Its name.
    pub name: String,
    /// Whether the devices went to it.
    pub on: bool,
}

/// What a pop-up says, as the service tells it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Popup {
    /// The quick switch's name.
    pub title: String,
    /// Where on the screen (the service's `quick_popup.corner`).
    #[serde(default)]
    pub corner: String,
    /// The computers, in the order they're gone through.
    pub computers: Vec<Computer>,
}

/// The service's answer to `GET /api/v1/popup`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Answer {
    /// The last one's number, to ask for the next with.
    pub n: u64,
    /// The pop-up, if there is a new one.
    pub popup: Option<Popup>,
    /// A folder to open, asked for in the window.
    #[serde(default)]
    pub folder: Option<std::path::PathBuf>,
    /// A web address to open in the default browser, asked for the same way.
    #[serde(default)]
    pub address: Option<String>,
}

/// One letter in [`LETTERS`].
#[derive(Debug, Clone, Copy)]
struct Letter {
    /// How far the next one is, in pixels.
    advance: f32,
    left: f32,
    top: f32,
    width: usize,
    height: usize,
    /// How solid each pixel is, row by row.
    pixels: &'static [u8],
}

/// A picture being drawn: `width * height` pixels of 0xRRGGBB.
struct Canvas<'a> {
    pixels: &'a mut [u32],
    width: usize,
    height: usize,
}

// =============================================================================
// Helpers
// =============================================================================

fn half_word(at: usize) -> Option<u16> {
    Some(u16::from_le_bytes([
        *LETTERS.get(at)?,
        *LETTERS.get(at + 1)?,
    ]))
}

fn letter(wanted: char) -> Option<Letter> {
    let wanted = u16::try_from(u32::from(wanted)).ok()?;
    let count = usize::from(half_word(0)?);
    let mut pixels_at = HEAD + count * ENTRY;
    for entry in 0..count {
        let at = HEAD + entry * ENTRY;
        let field = |n: usize| LETTERS.get(at + n).copied();
        let (width, height) = (usize::from(field(5)?), usize::from(field(6)?));
        if half_word(at)? == wanted {
            return Some(Letter {
                advance: f32::from(field(2)?) / 4.0,
                left: f32::from(i8::from_le_bytes([field(3)?])),
                top: f32::from(field(4)?),
                width,
                height,
                pixels: LETTERS.get(pixels_at..pixels_at + width * height)?,
            });
        }
        pixels_at += width * height;
    }
    None
}

fn letter_or_square(wanted: char) -> Option<Letter> {
    letter(wanted).or_else(|| letter(MISSING))
}

/// How wide `text` is at `size` pixels.
fn width_of(text: &str, size: f32) -> f32 {
    let advances = text.chars().filter_map(letter_or_square);
    advances.map(|l| l.advance).sum::<f32>() * size / DRAWN_AT
}

/// `text`, cut with "…" if it's wider than `room`.
fn fitted(text: &str, size: f32, room: f32) -> String {
    if width_of(text, size) <= room {
        return text.to_owned();
    }
    let mut cut: Vec<char> = text.chars().collect();
    while cut.pop().is_some() {
        let shorter: String = cut.iter().collect::<String>().trim_end().to_owned() + "…";
        if width_of(&shorter, size) <= room {
            return shorter;
        }
    }
    String::new()
}

/// `over` on `under`, as solid as `solid` (0 to 1).
fn blend(under: u32, over: u32, solid: f32) -> u32 {
    let channel = |shift: u32| {
        let of = |colour: u32| f32::from(u8::try_from((colour >> shift) & 0xff).unwrap_or(0));
        let mixed = of(under) + (of(over) - of(under)) * solid.clamp(0.0, 1.0);
        // 0 to 255 by now.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let mixed = mixed.round() as u32;
        mixed << shift
    };
    channel(16) | channel(8) | channel(0)
}

#[allow(clippy::cast_precision_loss)] // a screen's worth of pixels
fn real(n: usize) -> f32 {
    n as f32
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // never below 0
fn whole(n: f32) -> usize {
    n.max(0.0) as usize
}

/// How solid a letter is over the square of `side` drawn pixels from
/// (`x`, `y`): the average, so it stays smooth at any size.
fn covered(letter: &Letter, x: f32, y: f32, side: f32) -> f32 {
    let mut sum = 0.0;
    let columns = whole(x)..letter.width.min(whole((x + side).ceil()));
    for row in whole(y)..letter.height.min(whole((y + side).ceil())) {
        let tall = (y + side).min(real(row + 1)) - y.max(real(row));
        for column in columns.clone() {
            let wide = (x + side).min(real(column + 1)) - x.max(real(column));
            let solid = letter.pixels.get(row * letter.width + column);
            sum += f32::from(solid.copied().unwrap_or(0)) / 255.0 * tall * wide;
        }
    }
    sum / (side * side)
}

impl Canvas<'_> {
    fn dot(&mut self, x: usize, y: usize, colour: u32, solid: f32) {
        if x < self.width && y < self.height && solid > 0.0 {
            if let Some(pixel) = self.pixels.get_mut(y * self.width + x) {
                *pixel = blend(*pixel, colour, solid);
            }
        }
    }

    /// A filled rectangle with round corners.
    fn rounded(&mut self, (x, y): (f32, f32), (w, h): (f32, f32), radius: f32, colour: u32) {
        for row in whole(y)..whole((y + h).ceil()) {
            for column in whole(x)..whole((x + w).ceil()) {
                let (cx, cy) = (real(column) + 0.5, real(row) + 0.5);
                let dx = (x + radius - cx).max(cx - (x + w - radius)).max(0.0);
                let dy = (y + radius - cy).max(cy - (y + h - radius)).max(0.0);
                self.dot(column, row, colour, radius - dx.hypot(dy) + 0.5);
            }
        }
    }

    /// `text` from `x`, centred in the line of `height` from `y`.
    fn text(&mut self, text: &str, (x, y): (f32, f32), height: f32, size: f32, colour: u32) {
        let line = f32::from(LETTERS.get(3).copied().unwrap_or(0));
        let side = DRAWN_AT / size;
        let top = y + (height - line / side) / 2.0;
        let mut pen = x;
        for letter in text.chars().filter_map(letter_or_square) {
            let (from_x, from_y) = (pen + letter.left / side, top + letter.top / side);
            let to_x = from_x + real(letter.width) / side;
            let to_y = from_y + real(letter.height) / side;
            for row in whole(from_y)..whole(to_y.ceil()) {
                for column in whole(from_x)..whole(to_x.ceil()) {
                    let in_x = (real(column) - from_x) * side;
                    let in_y = (real(row) - from_y) * side;
                    let solid = covered(&letter, in_x, in_y, side);
                    self.dot(column, row, colour, solid);
                }
            }
            pen += letter.advance / side;
        }
    }
}

// =============================================================================
// Public API
// =============================================================================

impl Popup {
    /// How large it is, in pixels, on a screen scaled by `scale`.
    #[must_use]
    pub fn size(&self, scale: f32) -> (u32, u32) {
        let height = PADDING * 2.0 + TITLE_HEIGHT + ROW_HEIGHT * real(self.computers.len());
        let pixels = |n: f32| u32::try_from(whole((n * scale).round())).unwrap_or(1);
        (pixels(WIDTH), pixels(height))
    }

    /// Where its top left goes on a screen at `at`, `screen` large.
    #[must_use]
    pub fn place(&self, at: (i32, i32), screen: (u32, u32), scale: f32) -> (i32, i32) {
        let size = self.size(scale);
        let signed = |n: u32| i32::try_from(n).unwrap_or(i32::MAX);
        let margin = i32::try_from(whole(MARGIN * scale)).unwrap_or(0);
        let far = |screen: u32, size: u32| signed(screen) - signed(size) - margin;
        let x = if self.corner.ends_with("left") {
            margin
        } else if self.corner.ends_with("right") {
            far(screen.0, size.0)
        } else {
            (signed(screen.0) - signed(size.0)) / 2
        };
        let y = if self.corner.starts_with("bottom") {
            far(screen.1, size.1)
        } else {
            margin
        };
        (at.0 + x, at.1 + y)
    }

    /// Draws it into `pixels` (0xRRGGBB), `width` by `height`.
    pub fn draw(&self, pixels: &mut [u32], (width, height): (u32, u32), scale: f32) {
        pixels.fill(EDGE);
        let mut canvas = Canvas {
            pixels,
            width: usize::try_from(width).unwrap_or(0),
            height: usize::try_from(height).unwrap_or(0),
        };
        let (w, h) = (real(canvas.width), real(canvas.height));
        let line = scale.round().max(1.0);
        canvas.rounded(
            (line, line),
            (w - 2.0 * line, h - 2.0 * line),
            ROW_RADIUS * scale - line,
            PAGE,
        );
        let left = PADDING * scale;
        let inner = w - 2.0 * left;
        let inset = ROW_INSET * scale;
        let title = fitted(&self.title, TITLE_SIZE * scale, inner - 2.0 * inset);
        let title_at = (left + inset, left - 2.0 * scale);
        let title_size = TITLE_SIZE * scale;
        canvas.text(&title, title_at, TITLE_HEIGHT * scale, title_size, MUTED);
        let row = ROW_HEIGHT * scale;
        for (n, computer) in self.computers.iter().enumerate() {
            let y = (PADDING + TITLE_HEIGHT) * scale + row * real(n);
            let (text, dot) = if computer.on {
                canvas.rounded((left, y), (inner, row), ROW_RADIUS * scale, BRAND);
                (PAGE, PAGE)
            } else {
                (TEXT, EDGE)
            };
            let radius = DOT_RADIUS * scale;
            let dot_at = (left + inset, y + row / 2.0 - radius);
            canvas.rounded(dot_at, (2.0 * radius, 2.0 * radius), radius, dot);
            let from = left + inset + DOT_SPACE * scale;
            let size = ROW_SIZE * scale;
            let name = fitted(&computer.name, size, left + inner - inset - from);
            canvas.text(&name, (from, y), row, size, text);
        }
    }

    /// In a line, for a desktop that can't show it.
    #[must_use]
    pub fn in_words(&self) -> Option<String> {
        let on = self.computers.iter().find(|c| c.on)?;
        Some(format!("Plays on {} now.", on.name))
    }

    /// Made-up one for `--demo`.
    #[must_use]
    pub fn demo() -> Self {
        let computer = |name: &str, on| Computer {
            name: name.into(),
            on,
        };
        Self {
            title: "Desk set (demo)".into(),
            corner: "top".into(),
            computers: vec![
                computer("COUCH-PC", false),
                computer("DESK-PC", true),
                computer("GAMING-PC", false),
            ],
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    #[test]
    fn the_letters_file_is_whole() {
        let count = usize::from(half_word(0).unwrap());
        let sizes = (0..count).map(|n| {
            let at = HEAD + n * ENTRY;
            usize::from(LETTERS[at + 5]) * usize::from(LETTERS[at + 6])
        });
        assert_eq!(HEAD + count * ENTRY + sizes.sum::<usize>(), LETTERS.len());
        for wanted in ['A', '~', 'ß', 'Ł', '…', '→', MISSING] {
            assert!(letter(wanted).is_some(), "{wanted}");
        }
        assert!(letter('木').is_none());
        assert!(letter_or_square('木').is_some());
    }

    #[test]
    fn a_long_name_is_cut_to_fit() {
        assert_eq!(fitted("DESK-PC", 15.0, 200.0), "DESK-PC");
        let cut = fitted(&"W".repeat(40), 15.0, 200.0);
        assert!(cut.ends_with('…') && width_of(&cut, 15.0) <= 200.0, "{cut}");
        assert_eq!(fitted("DESK-PC", 15.0, 1.0), "");
    }

    #[test]
    fn it_lights_the_one_chosen_at_any_scale() {
        let popup = Popup::demo();
        for scale in [1.0, 1.25, 1.5, 2.0, 3.0] {
            let (w, h) = popup.size(scale);
            let mut pixels = vec![0; usize::try_from(w * h).unwrap()];
            popup.draw(&mut pixels, (w, h), scale);
            // The right end of each row, clear of its name.
            let lit: Vec<bool> = (0..3)
                .map(|n| {
                    let y = whole((PADDING + TITLE_HEIGHT + ROW_HEIGHT * (real(n) + 0.5)) * scale);
                    let x = whole((WIDTH - PADDING - 10.0) * scale);
                    pixels[y * usize::try_from(w).unwrap() + x] == BRAND
                })
                .collect();
            assert_eq!(lit, [false, true, false], "at {scale}");
            assert!(pixels.iter().filter(|p| **p == TEXT).count() > 20);
        }
        // A window of another size than asked for doesn't matter.
        popup.draw(&mut [0; 50], (10, 5), 1.0);
        popup.draw(&mut [], (0, 0), 1.0);
    }

    #[test]
    fn it_goes_where_the_settings_say() {
        let mut popup = Popup::demo();
        let (w, h) = popup.size(1.0);
        let (w, h) = (i32::try_from(w).unwrap(), i32::try_from(h).unwrap());
        let mut at = |corner: &str| {
            popup.corner = corner.into();
            popup.place((100, 0), (1920, 1080), 1.0)
        };
        assert_eq!(at("top"), (100 + (1920 - w) / 2, 32));
        assert_eq!(at("bottom"), (100 + (1920 - w) / 2, 1080 - h - 32));
        assert_eq!(at("top_left"), (132, 32));
        assert_eq!(at("bottom_right"), (100 + 1920 - w - 32, 1080 - h - 32));
    }

    #[test]
    fn the_services_answer_is_read() {
        let answer: Answer = serde_json::from_str(
            r#"{"n": 4, "popup": {"title": "Desk", "corner": "top_left",
                "computers": [{"name": "A", "on": true}]}}"#,
        )
        .unwrap();
        let popup = answer.popup.unwrap();
        assert_eq!(popup.in_words().unwrap(), "Plays on A now.");
        let none: Answer = serde_json::from_str(r#"{"n": 4, "popup": null}"#).unwrap();
        assert_eq!(none.popup, None);
    }
}
