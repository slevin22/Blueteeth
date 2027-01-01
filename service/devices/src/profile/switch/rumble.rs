//! Switch HD rumble frames made from Xbox 360 motor speeds, for Switch
//! controllers presented as an Xbox 360 controller.
//!
//! One actuator's frame is 4 bytes: a high band (9-bit frequency, 7-bit
//! amplitude code) and a low band (7-bit frequency, 7-bit amplitude code),
//! packed as SDL's `EncodeRumble` does. The amplitude codes 0-100 are
//! logarithmic (research `docs/research/controllers-nintendo.md`, from the
//! community's rumble data table): [`AMPLITUDE`] holds what each one means.
//!
//! The Xbox 360's low-frequency (left, strong) motor drives the low band at
//! 160 Hz and its high-frequency (right, weak) motor the high band at 320
//! Hz: the controllers' resonant frequencies, and the ones a neutral frame
//! names, so a stopped motor is exactly [`super::NEUTRAL_RUMBLE`].

// =============================================================================
// Constants
// =============================================================================

/// High band frequency code for 320 Hz (9 bits).
const HIGH_FREQUENCY: u16 = 0x0100;
/// Low band frequency code for 160 Hz (7 bits).
const LOW_FREQUENCY: u8 = 0x40;

/// The amplitude (in 1/10000 of full) of each amplitude code 0-100. Code n
/// is `2^(n/4)/120` below 16, `2^(n/16)/17` below 32, else `2^(n/32)/8.7`.
#[rustfmt::skip]
const AMPLITUDE: [u16; 101] = [
    0, 99, 118, 140, 167, 198, 236, 280, 333, 396,
    471, 561, 667, 793, 943, 1121, 1176, 1229, 1283, 1340,
    1399, 1461, 1526, 1593, 1664, 1737, 1814, 1895, 1979, 2066,
    2158, 2253, 2299, 2349, 2401, 2453, 2507, 2562, 2618, 2675,
    2734, 2794, 2855, 2917, 2981, 3047, 3113, 3181, 3251, 3322,
    3395, 3469, 3545, 3623, 3702, 3783, 3866, 3951, 4037, 4126,
    4216, 4308, 4403, 4499, 4598, 4698, 4801, 4906, 5014, 5124,
    5236, 5350, 5468, 5587, 5710, 5835, 5962, 6093, 6226, 6363,
    6502, 6645, 6790, 6939, 7091, 7246, 7405, 7567, 7732, 7902,
    8075, 8252, 8432, 8617, 8806, 8998, 9195, 9397, 9603, 9813,
    10028,
];

// =============================================================================
// Public API
// =============================================================================

/// One actuator's HD rumble frame for Xbox 360 motor speeds (0-255 each):
/// `strong` (low-frequency motor) on the 160 Hz band, `weak` on 320 Hz.
pub fn frame(strong: u8, weak: u8) -> [u8; 4] {
    let high = code(weak);
    let low = code(strong);
    [
        (HIGH_FREQUENCY & 0xFF) as u8,
        (high << 1) | ((HIGH_FREQUENCY >> 8) & 0x01) as u8,
        LOW_FREQUENCY | ((low & 0x01) << 7),
        0x40 + (low >> 1),
    ]
}

/// One actuator's HD rumble frame with both bands' amplitudes at
/// `percent` (0-100) of what they were, frequencies kept: the rumble
/// strength setting. Frames that aren't in the usual two-band form (low
/// amplitude byte below 0x40) are left as they are, unless `percent` is 0,
/// which stops the actuator.
pub fn scale_frame(frame: [u8; 4], percent: u8) -> [u8; 4] {
    if percent >= 100 {
        return frame;
    }
    if frame[3] < 0x40 {
        return if percent == 0 { frame_off() } else { frame };
    }
    let scaled = |code: u8| {
        let amplitude = u32::from(AMPLITUDE[usize::from(code.min(100))]);
        nearest(amplitude * u32::from(percent) / 100)
    };
    let high = scaled(frame[1] >> 1);
    let low = scaled(((frame[3] - 0x40) << 1) | (frame[2] >> 7));
    [
        frame[0],
        (high << 1) | (frame[1] & 0x01),
        (frame[2] & 0x7F) | ((low & 0x01) << 7),
        0x40 + (low >> 1),
    ]
}

/// Motor speeds (strong, weak) for both actuators' HD rumble, the reverse of
/// [`frame`]: each motor as strong as the stronger actuator's band. Louder
/// than code 100 is full speed.
#[must_use]
pub fn motors(rumble: [u8; 8]) -> (u8, u8) {
    let speed = |code: u8| {
        let amplitude = u32::from(AMPLITUDE[usize::from(code.min(100))]);
        u8::try_from((amplitude * 255 + 5_000) / 10_000).unwrap_or(u8::MAX)
    };
    let mut speeds = (0, 0);
    for frame in rumble.chunks_exact(4).filter(|frame| frame[3] >= 0x40) {
        let low = ((frame[3] & 0x3F) << 1) | (frame[2] >> 7);
        speeds.0 = speed(low).max(speeds.0);
        speeds.1 = speed(frame[1] >> 1).max(speeds.1);
    }
    speeds
}

// =============================================================================
// Helpers
// =============================================================================

/// The amplitude code nearest to a motor speed taken as a fraction of full.
fn code(speed: u8) -> u8 {
    nearest(u32::from(speed) * 10_000 / 255)
}

/// A stopped actuator's frame.
fn frame_off() -> [u8; 4] {
    frame(0, 0)
}

/// The amplitude code nearest to `wanted` (1/10000 of full).
fn nearest(wanted: u32) -> u8 {
    let mut best = 0u8;
    let mut best_gap = u32::MAX;
    for (code, amplitude) in (0u8..).zip(AMPLITUDE) {
        let gap = u32::from(amplitude).abs_diff(wanted);
        if gap < best_gap {
            best = code;
            best_gap = gap;
        }
    }
    best
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::switch::NEUTRAL_RUMBLE;

    #[test]
    fn stopped_motors_are_the_neutral_frame() {
        assert_eq!(frame(0, 0), NEUTRAL_RUMBLE[..4]);
    }

    #[test]
    fn full_motors_are_code_100_on_both_bands() {
        // High band: amplitude byte 0xC8 with the frequency's top bit; low
        // band: 160 Hz, amplitude 0x72 (code 100 is even: no 0x80 bit).
        assert_eq!(frame(255, 255), [0x00, 0xC9, 0x40, 0x72]);
        assert_eq!(frame(255, 0), [0x00, 0x01, 0x40, 0x72]);
        assert_eq!(frame(0, 255), [0x00, 0xC9, 0x40, 0x40]);
    }

    #[test]
    fn odd_low_codes_use_the_top_bit() {
        // Half speed is amplitude 0.5: code 68 (0.5014).
        assert_eq!(code(128), 68);
        assert_eq!(frame(128, 0), [0x00, 0x01, 0x40, 0x40 + 34]);
        // Code 15 (0.112) is odd.
        let speed = (1121u32 * 255 / 10_000) as u8;
        assert_eq!(code(speed), 15);
        assert_eq!(frame(speed, 0)[2..], [0xC0, 0x47]);
    }

    #[test]
    fn motors_are_the_reverse_of_a_frame() {
        let both = |left: [u8; 4], right: [u8; 4]| {
            let mut rumble = [0; 8];
            rumble[..4].copy_from_slice(&left);
            rumble[4..].copy_from_slice(&right);
            motors(rumble)
        };
        assert_eq!(motors(super::super::NEUTRAL_RUMBLE), (0, 0));
        assert_eq!(motors([0; 8]), (0, 0));
        assert_eq!(both(frame(255, 0), frame(0, 255)), (255, 255));
        // The loudest there is, past the table's end.
        assert_eq!(both([0, 0xFF, 0xC0, 0x7F], frame_off()), (255, 255));
        for speed in [30, 90, 160] {
            let (strong, weak) = both(frame(speed, 0), frame_off());
            assert!(
                strong.abs_diff(speed) <= 3 && weak == 0,
                "{speed}: {strong}"
            );
        }
    }

    #[test]
    fn scaling_a_frame_scales_both_amplitudes_and_keeps_frequencies() {
        let full = frame(255, 255);
        assert_eq!(scale_frame(full, 100), full);
        // Code 100 at half is amplitude 0.5014: code 68 on both bands.
        assert_eq!(scale_frame(full, 50), frame(128, 128));
        assert_eq!(scale_frame(full, 0), frame(0, 0));
        assert_eq!(scale_frame(frame(255, 0), 50), frame(128, 0));
        // Another frequency (byte 0, the high band's top bit, the low band's
        // 7 bits) is kept.
        let odd = [0x5A, 0xC9, 0x3F, 0x72];
        let half = scale_frame(odd, 50);
        assert_eq!((half[0], half[1] & 1, half[2] & 0x7F), (0x5A, 1, 0x3F));
        // Not the usual form: kept, or stopped at 0 %.
        assert_eq!(scale_frame([1, 2, 3, 4], 50), [1, 2, 3, 4]);
        assert_eq!(scale_frame([1, 2, 3, 4], 0), frame(0, 0));
    }

    #[test]
    fn codes_follow_the_table_and_grow_with_speed() {
        assert_eq!(code(1), 0); // 0.004 is nearer 0 than 0.0099
        assert_eq!(code(2), 1); // 0.0078: 0.0099 is nearest
        assert_eq!(code(3), 2);
        let codes: Vec<u8> = (0..=255).map(code).collect();
        assert!(codes.windows(2).all(|w| w[0] <= w[1]));
        assert!(AMPLITUDE.windows(2).all(|w| w[0] < w[1]));
        // The table's formula at a few codes.
        for (n, expected) in [(1, 0.0099), (16, 0.1176), (32, 0.2299), (100, 1.0028)] {
            assert!((f64::from(AMPLITUDE[n]) / 10_000.0 - expected).abs() < 0.0001);
        }
    }
}
