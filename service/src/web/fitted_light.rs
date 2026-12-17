//! A node's fitted status light (`protocol/tunnel.md` §13 keys `0x0F` and
//! `0x10`, Pico firmware 0.13.0): the board's own LED, one dimmable LED on a
//! GPIO, red/green/blue LEDs on three GPIOs, or a WS2812/SK6812, and its
//! brightness. Checked here as the node checks it (`firmware/src/light_plan.c`,
//! `light.c`), so the window can say what's wrong; the node checks again.

use serde::{Deserialize, Serialize};

/// Key `0x0F`'s value length: kind, three GPIOs, flags.
pub const FITTED_LEN: usize = 5;
/// An unused GPIO entry.
const NO_PIN: u8 = 0xFF;
const FLAG_INVERTED: u8 = 0x01;
const FLAG_RGB_ORDER: u8 = 0x02;
/// The highest GPIO on any Pico board (the Pimoroni's RP2350B has 48).
const MAX_PIN: u8 = 47;
/// GPIOs every Pico board uses itself: the console (0, 1), the radio chip
/// (23, 24, 25, 29) and the Pimoroni's PSRAM (47).
const BOARD_PINS: &[u8] = &[0, 1, 23, 24, 25, 29, 47];
/// Brightness, %.
pub const LEVEL_MIN: u8 = 5;
/// Brightness, %.
pub const LEVEL_MAX: u8 = 100;

/// What is fitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The board's own LED (on the radio chip): on or off only.
    Board,
    /// One LED on a GPIO, dimmable.
    Pin,
    /// Red, green and blue LEDs (or one RGB LED) on three GPIOs.
    RgbPins,
    /// A WS2812/SK6812 RGB LED on one GPIO.
    Ws2812,
}

impl Kind {
    const fn code(self) -> u8 {
        match self {
            Self::Board => 0,
            Self::Pin => 1,
            Self::RgbPins => 2,
            Self::Ws2812 => 3,
        }
    }

    const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Board),
            1 => Some(Self::Pin),
            2 => Some(Self::RgbPins),
            3 => Some(Self::Ws2812),
            _ => None,
        }
    }

    const fn pins(self) -> usize {
        match self {
            Self::Board => 0,
            Self::Pin | Self::Ws2812 => 1,
            Self::RgbPins => 3,
        }
    }
}

/// A fitted light, as the window shows and sends it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fitted {
    /// What is fitted.
    pub kind: Kind,
    /// Its GPIOs: one, or red, green and blue; none for the board's own.
    #[serde(default)]
    pub pins: Vec<u8>,
    /// A plain or red/green/blue LED lit when its pin is low (common anode).
    #[serde(default)]
    pub inverted: bool,
    /// A WS2812 taking red, green, blue (most take green, red, blue).
    #[serde(default)]
    pub rgb_order: bool,
}

/// The PWM output a GPIO drives: slice and channel (the Pico SDK's
/// `PWM_GPIO_SLICE_NUM`, and `pwm_gpio_to_channel`).
const fn pwm_output(pin: u8) -> (u8, u8) {
    let slice = if pin < 32 {
        (pin >> 1) & 7
    } else {
        8 + ((pin >> 1) & 3)
    };
    (slice, pin & 1)
}

impl Fitted {
    /// Key `0x0F`'s value; `None` if it isn't one.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let [kind, a, b, c, flags] = <[u8; FITTED_LEN]>::try_from(bytes).ok()?;
        let kind = Kind::from_code(kind)?;
        Some(Self {
            kind,
            pins: [a, b, c].into_iter().take(kind.pins()).collect(),
            inverted: flags & FLAG_INVERTED != 0,
            rgb_order: flags & FLAG_RGB_ORDER != 0,
        })
    }

    /// Key `0x0F`'s value.
    #[must_use]
    pub fn to_bytes(&self) -> [u8; FITTED_LEN] {
        let pin = |i: usize| self.pins.get(i).copied().unwrap_or(NO_PIN);
        let mut flags = 0;
        if self.inverted && matches!(self.kind, Kind::Pin | Kind::RgbPins) {
            flags |= FLAG_INVERTED;
        }
        if self.rgb_order && self.kind == Kind::Ws2812 {
            flags |= FLAG_RGB_ORDER;
        }
        [self.kind.code(), pin(0), pin(1), pin(2), flags]
    }

    /// Whether a Pico node can use it, or why not (the window's words).
    ///
    /// # Errors
    /// What's wrong.
    pub fn check(&self) -> Result<(), &'static str> {
        if self.pins.len() != self.kind.pins() {
            return Err(match self.kind {
                Kind::Board => "The board's own light has no pins",
                Kind::RgbPins => "Red, green and blue need a pin each",
                Kind::Pin | Kind::Ws2812 => "This light needs one pin",
            });
        }
        for (i, &pin) in self.pins.iter().enumerate() {
            if pin > MAX_PIN {
                return Err("Pins are GPIO 0 to 47 (0 to 28 on a Pico W or Pico 2 W)");
            }
            if BOARD_PINS.contains(&pin) {
                return Err(
                    "GPIO 0, 1, 23, 24, 25, 29 and 47 are the board's own (console, radio chip, memory)",
                );
            }
            if self.pins[..i].contains(&pin) {
                return Err("Each colour needs its own pin");
            }
            if self.pins[..i]
                .iter()
                .any(|&other| pwm_output(other) == pwm_output(pin))
            {
                return Err(
                    "Two of these pins share one dimming output (GPIO n and n + 16): pick another",
                );
            }
        }
        Ok(())
    }
}

/// Whether `level` is a brightness the node takes.
#[must_use]
pub fn level_ok(level: u8) -> bool {
    (LEVEL_MIN..=LEVEL_MAX).contains(&level)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    fn fitted(kind: Kind, pins: &[u8]) -> Fitted {
        Fitted {
            kind,
            pins: pins.to_vec(),
            inverted: false,
            rgb_order: false,
        }
    }

    #[test]
    fn the_bytes_match_the_firmware() {
        let rgb = Fitted {
            inverted: true,
            ..fitted(Kind::RgbPins, &[10, 11, 12])
        };
        assert_eq!(rgb.to_bytes(), [2, 10, 11, 12, 1]);
        assert_eq!(Fitted::from_bytes(&rgb.to_bytes()).unwrap(), rgb);
        let ws = Fitted {
            rgb_order: true,
            inverted: true, // not a WS2812's: dropped
            ..fitted(Kind::Ws2812, &[15])
        };
        assert_eq!(ws.to_bytes(), [3, 15, 0xFF, 0xFF, 2]);
        assert_eq!(
            fitted(Kind::Board, &[]).to_bytes(),
            [0, 0xFF, 0xFF, 0xFF, 0]
        );
        assert_eq!(Fitted::from_bytes(&[4, 0xFF, 0xFF, 0xFF, 0]), None);
        assert_eq!(Fitted::from_bytes(&[1, 2, 3]), None);
    }

    #[test]
    fn a_light_the_board_cant_use_is_refused() {
        assert!(fitted(Kind::Board, &[]).check().is_ok());
        assert!(fitted(Kind::Pin, &[15]).check().is_ok());
        assert!(fitted(Kind::RgbPins, &[10, 11, 12]).check().is_ok());
        assert!(
            fitted(Kind::Pin, &[25]).check().is_err(),
            "the radio chip's"
        );
        assert!(fitted(Kind::Pin, &[0]).check().is_err(), "the console's");
        assert!(fitted(Kind::Pin, &[48]).check().is_err());
        assert!(fitted(Kind::Pin, &[]).check().is_err());
        assert!(fitted(Kind::RgbPins, &[10, 11]).check().is_err());
        assert!(fitted(Kind::RgbPins, &[10, 11, 11]).check().is_err());
        assert!(
            fitted(Kind::RgbPins, &[2, 3, 18]).check().is_err(),
            "2 and 18 share one PWM output"
        );
        assert!(
            fitted(Kind::RgbPins, &[32, 40, 3]).check().is_err(),
            "RP2350B: 32 and 40 share slice 8"
        );
        assert!(level_ok(5) && level_ok(100) && !level_ok(4) && !level_ok(101));
    }
}
