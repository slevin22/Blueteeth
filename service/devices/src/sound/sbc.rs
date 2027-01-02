//! An SBC encoder (A2DP 1.3.2, appendix B), for 8 subbands: every sink
//! decodes those, and a node asks for them.

// =============================================================================
// Imports
// =============================================================================

use std::f32::consts::PI;

use super::window::WINDOW;
use crate::tunnel::message::AudioFormat;

// =============================================================================
// Constants
// =============================================================================

pub(super) const SUBBANDS: usize = 8;
const SYNC: u8 = 0x9C;
/// The same of mSBC, whose next two bytes are 0 (HFP 1.7.1, appendix A).
pub(super) const SPEECH_SYNC: u8 = 0xAD;
/// What the ear hears less of, by subband, at 44.1 and 48 kHz (table 12.17).
const LOUDNESS: [i32; SUBBANDS] = [-4, 0, 0, 0, 0, 0, 1, 2];
/// The same at 16 kHz.
const LOUDNESS_SPEECH: [i32; SUBBANDS] = [-2, 0, 0, 0, 0, 0, 0, 1];
/// What every frame of mSBC is made of.
const SPEECH_BLOCKS: usize = 15;
const SPEECH_BITPOOL: u8 = 26;
/// More than this is wasted on SBC ("high quality", table 4.7).
const BEST_BITPOOL: u8 = 53;
const MAX_BLOCKS: usize = 16;

// =============================================================================
// Types
// =============================================================================

/// How the two channels are in a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Channels {
    Mono,
    Dual,
    Stereo,
    Joint,
}

/// Turns samples into SBC frames. Each depends on those before it.
#[derive(Debug)]
pub struct Encoder {
    channels: Channels,
    blocks: usize,
    by_loudness: bool,
    bitpool: u8,
    loudness: [i32; SUBBANDS],
    /// A frame's first bytes: the sync word and the two after it.
    header: [u8; 3],
    /// Each channel's last 80 samples, the newest first.
    past: [[f32; 80]; 2],
    /// The filter's cosines, by subband.
    cosines: [[f32; 16]; SUBBANDS],
}

/// One frame's subband samples: channel, block, subband.
type Samples = [[[f32; SUBBANDS]; MAX_BLOCKS]; 2];

/// Bits, the highest first.
struct Bits<'a> {
    out: &'a mut Vec<u8>,
    held: u32,
    count: u32,
}

// =============================================================================
// Public API
// =============================================================================

impl Encoder {
    /// For what a device takes, or `None` if that's nothing this makes.
    #[must_use]
    pub fn new(format: &AudioFormat) -> Option<Self> {
        let (channels, mode) = match format.channels {
            0 => (Channels::Mono, 0),
            1 => (Channels::Dual, 1),
            2 => (Channels::Stereo, 2),
            3 => (Channels::Joint, 3),
            _ => return None,
        };
        let rate = match format.rate {
            44_100 => 2,
            48_000 => 3,
            _ => return None,
        };
        let blocks = match format.blocks {
            4 => 0,
            8 => 1,
            12 => 2,
            16 => 3,
            _ => return None,
        };
        // The most a frame can use: 16 bits for each of its subbands.
        let most = if matches!(channels, Channels::Mono | Channels::Dual) {
            128
        } else {
            250
        };
        let bitpool = format.bitpool_max.min(BEST_BITPOOL).min(most);
        if format.codec != 0
            || usize::from(format.subbands) != SUBBANDS
            || format.allocation > 1
            || bitpool < format.bitpool_min.max(2)
        {
            return None;
        }
        let about = rate << 6 | blocks << 4 | mode << 2 | format.allocation << 1 | 1;
        Some(Self {
            channels,
            blocks: usize::from(format.blocks),
            by_loudness: format.allocation == 0,
            bitpool,
            loudness: LOUDNESS,
            header: [SYNC, about, bitpool],
            past: [[0.0; 80]; 2],
            cosines: cosines(),
        })
    }

    /// For mSBC, which voice links carry (HFP 1.7.1, appendix A).
    #[must_use]
    pub fn speech() -> Self {
        Self {
            channels: Channels::Mono,
            blocks: SPEECH_BLOCKS,
            by_loudness: true,
            bitpool: SPEECH_BITPOOL,
            loudness: LOUDNESS_SPEECH,
            header: [SPEECH_SYNC, 0, 0],
            past: [[0.0; 80]; 2],
            cosines: cosines(),
        }
    }

    /// Samples of each channel in a frame.
    #[must_use]
    pub fn samples(&self) -> usize {
        self.blocks * SUBBANDS
    }

    /// Bytes of a frame (A2DP 1.3.2, §12.9).
    #[must_use]
    pub fn frame_len(&self) -> usize {
        let bitpool = usize::from(self.bitpool);
        let (channels, bits) = match self.channels {
            Channels::Mono => (1, self.blocks * bitpool),
            Channels::Dual => (2, 2 * self.blocks * bitpool),
            Channels::Stereo => (2, self.blocks * bitpool),
            Channels::Joint => (2, SUBBANDS + self.blocks * bitpool),
        };
        4 + SUBBANDS * channels / 2 + bits.div_ceil(8)
    }

    /// Bits a second.
    #[must_use]
    pub fn bit_rate(&self, sample_rate: u16) -> u32 {
        let bits = u32::try_from(self.frame_len() * 8).unwrap_or(0);
        let samples = u32::try_from(self.samples()).unwrap_or(1);
        bits * u32::from(sample_rate) / samples
    }

    /// Encodes [`Self::samples`] samples, each left then right, onto `out`.
    pub fn encode(&mut self, pcm: &[[i16; 2]], out: &mut Vec<u8>) {
        let count = if self.channels == Channels::Mono {
            1
        } else {
            2
        };
        let mut samples: Samples = [[[0.0; SUBBANDS]; MAX_BLOCKS]; 2];
        for (block, eight) in pcm.chunks_exact(SUBBANDS).take(self.blocks).enumerate() {
            for (channel, of_channel) in samples.iter_mut().take(count).enumerate() {
                let input = std::array::from_fn(|i| match (self.channels, eight[i]) {
                    (Channels::Mono, [left, right]) => (f32::from(left) + f32::from(right)) / 2.0,
                    (_, both) => f32::from(both[channel]),
                });
                of_channel[block] = self.analyse(channel, &input);
            }
        }
        let mut scales = [
            scales(&samples[0], self.blocks),
            scales(&samples[1], self.blocks),
        ];
        let joined = if self.channels == Channels::Joint {
            self.join(&mut samples, &mut scales)
        } else {
            0
        };
        let bits = self.allocate(&scales);

        out.extend_from_slice(&self.header);
        let crc_at = out.len();
        out.push(0);
        let mut writer = Bits::new(out);
        if self.channels == Channels::Joint {
            writer.put(u32::from(joined), 8);
        }
        for of_channel in scales.iter().take(count) {
            for scale in of_channel {
                writer.put(u32::from(*scale), 4);
            }
        }
        // Whole bytes so far: 8 subbands of 4 bits.
        let crc = crc(self.header[1..]
            .iter()
            .copied()
            .chain(writer.out.iter().skip(crc_at + 1).copied()));
        for block in 0..self.blocks {
            for (channel, of_channel) in samples.iter().take(count).enumerate() {
                let widths = bits[channel].iter().zip(&scales[channel]);
                for (value, (wide, scale)) in of_channel[block].iter().zip(widths) {
                    if *wide > 0 {
                        writer.put(quantized(*value, *scale, *wide), *wide);
                    }
                }
            }
        }
        writer.finish();
        if let Some(byte) = out.get_mut(crc_at) {
            *byte = crc;
        }
    }
}

// =============================================================================
// Helpers
// =============================================================================

impl<'a> Bits<'a> {
    fn new(out: &'a mut Vec<u8>) -> Self {
        Self {
            out,
            held: 0,
            count: 0,
        }
    }

    fn put(&mut self, value: u32, wide: u32) {
        self.held = self.held << wide | value;
        self.count += wide;
        while self.count >= 8 {
            self.count -= 8;
            self.out.push((self.held >> self.count & 0xFF) as u8);
        }
    }

    /// The last byte, filled with zeros.
    fn finish(mut self) {
        if self.count > 0 {
            self.put(0, 8 - self.count);
        }
    }
}

/// The analysis filter's, by subband (§12.7.1).
fn cosines() -> [[f32; 16]; SUBBANDS] {
    let cosine = |sb: usize, k: usize| ((sb as f32 + 0.5) * (k as f32 - 4.0) * PI / 8.0).cos();
    std::array::from_fn(|sb| std::array::from_fn(|k| cosine(sb, k)))
}

/// The check over a frame's header and scale factors (§12.5.2.3).
pub(super) fn crc(bytes: impl Iterator<Item = u8>) -> u8 {
    bytes.fold(0x0F, |crc, byte| {
        (0..8).fold(crc ^ byte, |crc, _| {
            if crc & 0x80 == 0 {
                crc << 1
            } else {
                crc << 1 ^ 0x1D
            }
        })
    })
}

/// The least scale factor, 2^(1 + it), that is more than every sample of each
/// subband.
fn scales(samples: &[[f32; SUBBANDS]; MAX_BLOCKS], blocks: usize) -> [u8; SUBBANDS] {
    std::array::from_fn(|sb| {
        let most = samples
            .iter()
            .take(blocks)
            .fold(0.0_f32, |most, block| most.max(block[sb].abs()));
        let mut scale = 0;
        while scale < 15 && most >= (2_u32 << scale) as f32 {
            scale += 1;
        }
        scale
    })
}

/// A sample in `wide` bits (§12.6.4).
fn quantized(value: f32, scale: u8, wide: u32) -> u32 {
    let levels = ((1_u32 << wide) - 1) as f32;
    let part = value / (2_u32 << scale) as f32;
    // `as` stops at 0; the top is only reached by a sample at the limit.
    (((part + 1.0) * levels / 2.0) as u32).min((1 << wide) - 2)
}

impl Encoder {
    /// Eight new samples of a channel as one of each subband (§12.7.1).
    fn analyse(&mut self, channel: usize, input: &[f32; SUBBANDS]) -> [f32; SUBBANDS] {
        let past = &mut self.past[channel];
        past.copy_within(..72, 8);
        for (slot, sample) in past.iter_mut().zip(input.iter().rev()) {
            *slot = *sample;
        }
        let folded: [f32; 16] =
            std::array::from_fn(|i| (i..80).step_by(16).map(|k| past[k] * WINDOW[k]).sum());
        std::array::from_fn(|sb| {
            self.cosines[sb]
                .iter()
                .zip(&folded)
                .map(|(cosine, value)| cosine * value)
                .sum()
        })
    }

    /// Makes sum and difference of the channels where that takes fewer bits
    /// (§12.6.2). Returns which subbands, the first in the highest bit.
    fn join(&self, samples: &mut Samples, before: &mut [[u8; SUBBANDS]; 2]) -> u8 {
        let mut both = [[[0.0; SUBBANDS]; MAX_BLOCKS]; 2];
        for block in 0..self.blocks {
            for sb in 0..SUBBANDS {
                let (left, right) = (samples[0][block][sb], samples[1][block][sb]);
                both[0][block][sb] = (left + right) / 2.0;
                both[1][block][sb] = (left - right) / 2.0;
            }
        }
        let after = [scales(&both[0], self.blocks), scales(&both[1], self.blocks)];
        let size = |scales: &[[u8; SUBBANDS]; 2], sb: usize| {
            (1_u32 << scales[0][sb]) + (1_u32 << scales[1][sb])
        };
        let mut joined = 0;
        for sb in 0..SUBBANDS - 1 {
            // never the last one
            if size(&after, sb) < size(before, sb) {
                joined |= 0x80 >> sb;
                for channel in 0..2 {
                    before[channel][sb] = after[channel][sb];
                    for block in 0..self.blocks {
                        samples[channel][block][sb] = both[channel][block][sb];
                    }
                }
            }
        }
        joined
    }

    /// How many bits each subband's samples get (§12.6.3).
    pub(super) fn allocate(&self, scales: &[[u8; SUBBANDS]; 2]) -> [[u32; SUBBANDS]; 2] {
        let mut need = [[0_i32; SUBBANDS]; 2];
        for (need, scales) in need.iter_mut().zip(scales) {
            for (sb, scale) in scales.iter().enumerate() {
                need[sb] = if !self.by_loudness {
                    i32::from(*scale)
                } else if *scale == 0 {
                    -5
                } else {
                    let loud = i32::from(*scale) - self.loudness[sb];
                    if loud > 0 {
                        loud / 2
                    } else {
                        loud
                    }
                };
            }
        }
        let mut bits = [[0; SUBBANDS]; 2];
        match self.channels {
            Channels::Mono => share(&need, &mut bits, &[0], self.bitpool),
            Channels::Dual => {
                share(&need, &mut bits, &[0], self.bitpool);
                share(&need, &mut bits, &[1], self.bitpool);
            }
            Channels::Stereo | Channels::Joint => share(&need, &mut bits, &[0, 1], self.bitpool),
        }
        bits
    }
}

/// Shares `bitpool` bits out to the subbands of `channels`, by their `need`.
fn share(
    need: &[[i32; SUBBANDS]; 2],
    bits: &mut [[u32; SUBBANDS]; 2],
    channels: &[usize],
    bitpool: u8,
) {
    let pool = i32::from(bitpool);
    // In the order the rest is given out: each subband's channels in turn.
    let places = || (0..SUBBANDS).flat_map(|sb| channels.iter().map(move |ch| (*ch, sb)));
    let most = places().map(|(ch, sb)| need[ch][sb]).max().unwrap_or(0);

    let (mut used, mut slice, mut line) = (0, 0, most + 1);
    loop {
        line -= 1;
        used += slice;
        slice = places()
            .map(|(ch, sb)| match need[ch][sb] - line {
                1 => 2,
                2..=15 => 1,
                _ => 0,
            })
            .sum();
        if used + slice >= pool {
            break;
        }
    }
    if used + slice == pool {
        used += slice;
        line -= 1;
    }
    for (ch, sb) in places() {
        let over = need[ch][sb] - line;
        bits[ch][sb] = if over < 2 {
            0
        } else {
            over.min(16).unsigned_abs()
        };
    }
    for (ch, sb) in places() {
        if used >= pool {
            return;
        }
        if (2..16).contains(&bits[ch][sb]) {
            bits[ch][sb] += 1;
            used += 1;
        } else if need[ch][sb] == line + 1 && pool > used + 1 {
            bits[ch][sb] = 2;
            used += 2;
        }
    }
    for (ch, sb) in places() {
        if used >= pool {
            return;
        }
        if bits[ch][sb] < 16 {
            bits[ch][sb] += 1;
            used += 1;
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

// What this makes was also decoded with BTstack's decoder (2026-12-31): every
// frame of eight formats, 35 to 47 dB above its noise.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn format(channels: u8, bitpool_max: u8) -> AudioFormat {
        AudioFormat {
            dev: 1,
            codec: 0,
            rate: 48_000,
            channels,
            blocks: 16,
            subbands: 8,
            allocation: 0,
            bitpool_min: 2,
            bitpool_max,
            max_payload: 679,
            volume: None,
        }
    }

    /// Reads `wide` bits from bit `at` on.
    fn read(frame: &[u8], at: &mut usize, wide: u32) -> u32 {
        (0..wide).fold(0, |value, _| {
            let bit = frame[*at / 8] >> (7 - *at % 8) & 1;
            *at += 1;
            value << 1 | u32::from(bit)
        })
    }

    /// Decodes a stereo or joint stereo frame (§12.6.4 on) with each
    /// channel's `past`.
    fn decode(encoder: &Encoder, frame: &[u8], past: &mut [[f32; 160]; 2]) -> Vec<[f32; 2]> {
        assert_eq!(frame.len(), encoder.frame_len());
        assert_eq!(frame[..3], encoder.header);
        let joint = encoder.channels == Channels::Joint;
        let checked = 4 + usize::from(joint) + SUBBANDS;
        let covered = frame[1..3].iter().chain(&frame[4..checked]).copied();
        assert_eq!(frame[3], crc(covered));

        let mut at = 32;
        let joined = if joint { read(frame, &mut at, 8) } else { 0 };
        let mut scales = [[0; SUBBANDS]; 2];
        for scale in scales.iter_mut().flatten() {
            *scale = u8::try_from(read(frame, &mut at, 4)).unwrap();
        }
        let bits = encoder.allocate(&scales);
        let mut out = Vec::new();
        for _ in 0..encoder.blocks {
            let mut samples = [[0.0_f32; SUBBANDS]; 2];
            for channel in 0..2 {
                for sb in 0..SUBBANDS {
                    let wide = bits[channel][sb];
                    if wide > 0 {
                        let levels = ((1_u32 << wide) - 1) as f32;
                        let value = read(frame, &mut at, wide) as f32;
                        samples[channel][sb] = (2_u32 << scales[channel][sb]) as f32
                            * ((value * 2.0 + 1.0) / levels - 1.0);
                    }
                }
            }
            for sb in (0..SUBBANDS).filter(|sb| joined & 0x80 >> sb != 0) {
                let (sum, difference) = (samples[0][sb], samples[1][sb]);
                samples[0][sb] = sum + difference;
                samples[1][sb] = sum - difference;
            }
            let sound: [[f32; SUBBANDS]; 2] = std::array::from_fn(|channel| {
                let past = &mut past[channel];
                past.copy_within(..144, 16);
                for (k, value) in past.iter_mut().take(16).enumerate() {
                    *value = (0..SUBBANDS)
                        .map(|sb| {
                            let angle = (sb as f32 + 0.5) * (k as f32 + 4.0) * PI / 8.0;
                            angle.cos() * samples[channel][sb]
                        })
                        .sum();
                }
                std::array::from_fn(|j| {
                    (0..5)
                        .map(|i| {
                            past[i * 32 + j] * WINDOW[i * 16 + j]
                                + past[i * 32 + 24 + j] * WINDOW[i * 16 + 8 + j]
                        })
                        .sum::<f32>()
                        * -8.0
                })
            });
            out.extend((0..SUBBANDS).map(|i| [sound[0][i], sound[1][i]]));
        }
        assert_eq!(at.div_ceil(8), frame.len());
        out
    }

    #[test]
    fn what_it_makes_sounds_as_it_was() {
        for channels in [2, 3] {
            let mut encoder = Encoder::new(&format(channels, 53)).unwrap();
            let wave = |i: usize, hz: f32| (i as f32 * hz * 2.0 * PI / 48_000.0).sin();
            let pcm: Vec<[i16; 2]> = (0..128 * 40)
                .map(|i| {
                    let both = wave(i, 440.0) * 9000.0;
                    [
                        (both + wave(i, 3000.0) * 3000.0) as i16,
                        (both + wave(i, 1000.0) * 3000.0) as i16,
                    ]
                })
                .collect();
            let (mut heard, mut past) = (Vec::new(), [[0.0; 160]; 2]);
            for some in pcm.chunks_exact(encoder.samples()) {
                let mut frame = Vec::new();
                encoder.encode(some, &mut frame);
                heard.extend(decode(&encoder, &frame, &mut past));
            }
            // The two filters take 73 samples.
            let (mut sound, mut noise) = (0.0, 0.0);
            for (was, is) in pcm.iter().zip(&heard[73..]).skip(200) {
                for channel in 0..2 {
                    let was = f32::from(was[channel]);
                    sound += was * was;
                    noise += (was - is[channel]).powi(2);
                }
            }
            assert!(sound / noise > 3000.0, "{} times the noise", sound / noise);
        }
    }

    #[test]
    fn its_frames_are_as_long_as_they_should_be() {
        // Table 4.7's "high quality" at 48 kHz, and others.
        for (channels, bitpool, length) in [(3, 51, 115), (3, 53, 119), (2, 35, 82), (0, 29, 66)] {
            let mut encoder = Encoder::new(&format(channels, bitpool)).unwrap();
            let mut out = Vec::new();
            encoder.encode(&[[i16::MIN, i16::MAX]; 128], &mut out);
            assert_eq!((encoder.frame_len(), out.len()), (length, length));
        }
        let best = Encoder::new(&format(3, 250)).unwrap();
        assert_eq!(best.bit_rate(48_000), 357_000);
    }

    #[test]
    fn what_it_cant_make_is_refused() {
        let good = format(3, 53);
        for bad in [
            AudioFormat { codec: 2, ..good },
            AudioFormat {
                rate: 32_000,
                ..good
            },
            AudioFormat {
                subbands: 4,
                ..good
            },
            AudioFormat { blocks: 5, ..good },
            AudioFormat {
                bitpool_min: 60,
                ..good
            },
        ] {
            assert!(Encoder::new(&bad).is_none());
        }
    }
}
