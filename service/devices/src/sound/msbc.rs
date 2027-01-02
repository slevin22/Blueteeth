//! Reads mSBC, the speech format of headphones' microphones (HFP 1.7.1,
//! appendix A): SBC of one channel at 16 kHz, 7.5 ms a frame.
//! [`Encoder::speech`] makes it.

// =============================================================================
// Imports
// =============================================================================

use std::f32::consts::PI;

use super::sbc::{crc, Encoder, SPEECH_SYNC, SUBBANDS};
use super::window::WINDOW;

// =============================================================================
// Constants
// =============================================================================

/// Bytes of a frame.
pub const FRAME_LEN: usize = 57;
/// Samples of a frame.
pub const SAMPLES: usize = 120;
/// Sync word, two bytes of nothing, check, and the scale factors.
const HEADER_LEN: usize = 8;

// =============================================================================
// Types
// =============================================================================

/// Turns frames into samples. Each depends on those before it.
#[derive(Debug)]
pub struct Decoder {
    /// Shares the bits out as the other side does.
    format: Encoder,
    past: [f32; 160],
    cosines: [[f32; SUBBANDS]; 16],
}

// =============================================================================
// Public API
// =============================================================================

impl Decoder {
    /// One that has heard nothing.
    #[must_use]
    pub fn new() -> Self {
        let cosine = |k: usize, sb: usize| ((sb as f32 + 0.5) * (k as f32 + 4.0) * PI / 8.0).cos();
        Self {
            format: Encoder::speech(),
            past: [0.0; 160],
            cosines: std::array::from_fn(|k| std::array::from_fn(|sb| cosine(k, sb))),
        }
    }

    /// The samples of `frame`, or `None` if it's damaged.
    pub fn decode(&mut self, frame: &[u8; FRAME_LEN]) -> Option<Vec<i16>> {
        let checked = frame[1..3].iter().chain(&frame[4..HEADER_LEN]).copied();
        if frame[0] != SPEECH_SYNC || crc(checked) != frame[3] {
            return None;
        }
        let scales = std::array::from_fn(|sb| frame[4 + sb / 2] >> (4 * (1 - sb % 2)) & 0x0F);
        let [bits, _] = self.format.allocate(&[scales, [0; SUBBANDS]]);
        let mut at = HEADER_LEN * 8;
        let mut out = Vec::with_capacity(SAMPLES);
        for _ in 0..SAMPLES / SUBBANDS {
            let subbands: [f32; SUBBANDS] = std::array::from_fn(|sb| {
                let wide = bits[sb];
                if wide == 0 {
                    return 0.0;
                }
                let levels = ((1_u32 << wide) - 1) as f32;
                let value = read(frame, &mut at, wide) as f32;
                (2_u32 << scales[sb]) as f32 * ((value * 2.0 + 1.0) / levels - 1.0)
            });
            self.synthesise(&subbands, &mut out);
        }
        Some(out)
    }
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

// =============================================================================
// Helpers
// =============================================================================

/// `wide` bits from bit `at` on, which moves past them.
fn read(frame: &[u8], at: &mut usize, wide: u32) -> u32 {
    (0..wide).fold(0, |value, _| {
        let byte = frame.get(*at / 8).copied().unwrap_or(0);
        let bit = byte >> (7 - *at % 8) & 1;
        *at += 1;
        value << 1 | u32::from(bit)
    })
}

impl Decoder {
    /// A sample of each subband as eight of sound (A2DP 1.3.2, §12.7.2).
    fn synthesise(&mut self, subbands: &[f32; SUBBANDS], out: &mut Vec<i16>) {
        self.past.copy_within(..144, 16);
        for (value, cosines) in self.past.iter_mut().zip(&self.cosines) {
            *value = cosines.iter().zip(subbands).map(|(c, s)| c * s).sum();
        }
        let past = &self.past;
        out.extend((0..SUBBANDS).map(|j| {
            let sum: f32 = (0..5)
                .map(|i| {
                    past[i * 32 + j] * WINDOW[i * 16 + j]
                        + past[i * 32 + 24 + j] * WINDOW[i * 16 + 8 + j]
                })
                .sum();
            (sum * -8.0) as i16 // `as` stops at the limits
        }));
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn encoded(encoder: &mut Encoder, samples: &[i16]) -> [u8; FRAME_LEN] {
        let pcm: Vec<[i16; 2]> = samples.iter().map(|s| [*s; 2]).collect();
        let mut frame = Vec::new();
        encoder.encode(&pcm, &mut frame);
        frame.try_into().unwrap()
    }

    #[test]
    fn silence_is_as_every_headset_has_it() {
        // As Linux's Bluetooth stack and the node's firmware have it
        // (firmware/src/audio_mic.c, MIC_SILENCE).
        let silence = encoded(&mut Encoder::speech(), &[0; SAMPLES]);
        assert_eq!(silence[..8], [0xAD, 0, 0, 0xC5, 0, 0, 0, 0]);
        let pattern = [0x77, 0x6D, 0xB6, 0xDD, 0xDB, 0x6D, 0xB7, 0x76, 0xDB, 0x6D];
        assert_eq!(silence[8..18], pattern);
        assert_eq!(silence[56], 0x6C);
        assert_eq!(Decoder::new().decode(&silence).unwrap(), [0; SAMPLES]);
    }

    #[test]
    fn speech_sounds_as_it_was() {
        let wave = |i: usize, hz: f32| (i as f32 * hz * 2.0 * PI / 16_000.0).sin();
        let said: Vec<i16> = (0..SAMPLES * 40)
            .map(|i| (wave(i, 300.0) * 8000.0 + wave(i, 1900.0) * 3000.0) as i16)
            .collect();
        let (mut encoder, mut decoder) = (Encoder::speech(), Decoder::new());
        let heard: Vec<i16> = said
            .chunks_exact(SAMPLES)
            .flat_map(|some| decoder.decode(&encoded(&mut encoder, some)).unwrap())
            .collect();
        // The two filters take 73 samples.
        let (mut sound, mut noise) = (0.0, 0.0);
        for (was, is) in said.iter().zip(&heard[73..]).skip(200) {
            sound += f32::from(*was).powi(2);
            noise += (f32::from(*was) - f32::from(*is)).powi(2);
        }
        assert!(sound / noise > 300.0, "{} times the noise", sound / noise);
    }

    #[test]
    fn a_damaged_frame_is_noticed() {
        let mut frame = encoded(&mut Encoder::speech(), &[900; SAMPLES]);
        frame[5] ^= 0x10;
        assert!(Decoder::new().decode(&frame).is_none());
    }
}
