//! What goes over the voice link of headphones while their microphone is
//! open (protocol/tunnel.md §25): speech both ways, 16 kHz, one channel. The
//! sound the computer plays is made into that here, and what the microphone
//! hears is kept until the computer asks for it, by its own clock.

// =============================================================================
// Imports
// =============================================================================

use std::collections::VecDeque;
use std::f32::consts::PI;

use super::msbc::{Decoder, FRAME_LEN, SAMPLES};
use super::sbc::Encoder;
use crate::tunnel::message::VOICE_FRAME;

// =============================================================================
// Constants
// =============================================================================

/// Each frame on the link starts with this and one of [`SEQUENCE`] in turn
/// (HFP 1.7.1, §5.7.2), then has a byte more than it needs.
const SYNC: u8 = 0x01;
const SEQUENCE: [u8; 4] = [0x08, 0x38, 0xC8, 0xF8];
const HEADER_LEN: usize = 2;

/// From 48 to 16 kHz.
const STEP: usize = 3;
/// The filter before that, in samples at 48 kHz: what is over 7 kHz would
/// come back as something else.
const TAPS: usize = 48;
const CUTOFF: f32 = 7_000.0 / 48_000.0;

/// Samples of a millisecond.
const MILLISECOND: usize = 16;
/// What is kept of what the microphone hears: until then the computer gets
/// silence, and around it, a sample more or less a millisecond.
const KEEP: usize = 30 * MILLISECOND;
/// Beside [`KEEP`]: the frames come unevenly.
const SPARE: usize = 15 * MILLISECOND;
/// More than this waits only after a stop on the way: the oldest goes.
const MOST: usize = 120 * MILLISECOND;
/// Frames in a row made up where some were lost.
const MOST_LOST: u16 = 4;

// =============================================================================
// Types
// =============================================================================

/// A voice link that is open.
#[derive(Debug)]
pub struct Voice {
    encoder: Encoder,
    filter: LowPass,
    /// To be played, not a whole frame yet.
    to_play: Vec<[i16; 2]>,

    decoder: Decoder,
    /// The number of the next packet.
    next: Option<u16>,
    /// What came, as the link cut it up.
    bytes: Vec<u8>,
    /// The last frame heard, for where one is lost.
    last: Vec<i16>,
    heard: VecDeque<i16>,
    /// [`KEEP`] was reached since there last was nothing.
    flowing: bool,
}

/// Takes the highest notes away and leaves every third sample.
#[derive(Debug)]
struct LowPass {
    taps: [f32; TAPS],
    past: VecDeque<f32>,
    skip: usize,
}

// =============================================================================
// Public API
// =============================================================================

impl Voice {
    /// One that has just opened.
    #[must_use]
    pub fn new() -> Self {
        Self {
            encoder: Encoder::speech(),
            filter: LowPass::new(),
            to_play: Vec::new(),
            decoder: Decoder::new(),
            next: None,
            bytes: Vec::new(),
            last: vec![0; SAMPLES],
            heard: VecDeque::new(),
            flowing: false,
        }
    }

    /// What the computer plays, at 48 kHz, as frames for the link. Their
    /// first two bytes are the node's.
    pub fn play(&mut self, samples: &[[i16; 2]]) -> Vec<[u8; VOICE_FRAME]> {
        for [left, right] in samples {
            let both = (f32::from(*left) + f32::from(*right)) / 2.0;
            if let Some(sample) = self.filter.take(both) {
                self.to_play.push([sample; 2]);
            }
        }
        let whole = self.to_play.len() / SAMPLES * SAMPLES;
        let ready: Vec<[i16; 2]> = self.to_play.drain(..whole).collect();
        let frames = ready.chunks_exact(SAMPLES).map(|some| {
            let mut frame = vec![0; HEADER_LEN];
            self.encoder.encode(some, &mut frame);
            frame.push(0);
            frame.try_into().unwrap_or([0; VOICE_FRAME]) // it's that long
        });
        frames.collect()
    }

    /// What came from the headphones.
    pub fn hear(&mut self, number: u16, damaged: bool, data: &[u8]) {
        let lost = self.next.map_or(0, |next| number.wrapping_sub(next));
        self.next = Some(number.wrapping_add(1));
        if lost > 0 {
            self.bytes.clear();
            for _ in 0..lost.min(MOST_LOST) {
                self.make_up();
            }
        }
        if damaged {
            self.bytes.clear();
            self.make_up();
            return;
        }
        self.bytes.extend_from_slice(data);
        while let Some(at) = self.bytes.windows(HEADER_LEN + 1).position(starts) {
            let start = at + HEADER_LEN;
            let Some(frame) = self.bytes.get(start..start + FRAME_LEN) else {
                break; // the rest comes with the next
            };
            let decoded = <&[u8; FRAME_LEN]>::try_from(frame)
                .ok()
                .and_then(|frame| self.decoder.decode(frame));
            self.bytes.drain(..start + FRAME_LEN);
            match decoded {
                Some(samples) => {
                    self.heard.extend(&samples);
                    self.last = samples;
                }
                None => self.make_up(),
            }
        }
        // Nothing there starts a frame: only its end could.
        let keep = self.bytes.len().min(VOICE_FRAME + HEADER_LEN);
        self.bytes.drain(..self.bytes.len() - keep);
        let over = self.heard.len().saturating_sub(MOST);
        if over > 0 {
            self.heard.drain(..self.heard.len() - KEEP);
        }
    }

    /// A millisecond of what the microphone heard, for the computer: 15 to
    /// 17 samples, so that the two clocks stay together.
    pub fn take(&mut self) -> Vec<i16> {
        self.flowing = self.heard.len() >= if self.flowing { MILLISECOND } else { KEEP };
        if !self.flowing {
            return vec![0; MILLISECOND];
        }
        let count = match self.heard.len() {
            few if few + SPARE < KEEP => MILLISECOND - 1,
            many if many > KEEP + SPARE => MILLISECOND + 1,
            _ => MILLISECOND,
        };
        self.heard.drain(..count).collect()
    }
}

impl Default for Voice {
    fn default() -> Self {
        Self::new()
    }
}

// =============================================================================
// Helpers
// =============================================================================

/// Whether a frame starts here.
fn starts(bytes: &[u8]) -> bool {
    matches!(bytes, [SYNC, turn, super::sbc::SPEECH_SYNC] if SEQUENCE.contains(turn))
}

impl Voice {
    /// The last frame again, quieter, for one that is lost.
    fn make_up(&mut self) {
        for sample in &mut self.last {
            *sample /= 2;
        }
        self.heard.extend(&self.last);
    }
}

impl LowPass {
    /// A windowed sinc (Hamming), its sum 1.
    fn new() -> Self {
        let middle = (TAPS as f32 - 1.0) / 2.0;
        let mut taps: [f32; TAPS] = std::array::from_fn(|i| {
            let from_middle = i as f32 - middle; // never 0: there is an even number
            let window = 0.54 - 0.46 * (2.0 * PI * i as f32 / (TAPS as f32 - 1.0)).cos();
            (2.0 * PI * CUTOFF * from_middle).sin() / (PI * from_middle) * window
        });
        let sum: f32 = taps.iter().sum();
        for tap in &mut taps {
            *tap /= sum;
        }
        Self {
            taps,
            past: VecDeque::from(vec![0.0; TAPS]),
            skip: 0,
        }
    }

    fn take(&mut self, sample: f32) -> Option<i16> {
        self.past.pop_front();
        self.past.push_back(sample);
        self.skip = (self.skip + 1) % STEP;
        (self.skip == 0).then(|| {
            let sum: f32 = self.taps.iter().zip(&self.past).map(|(t, s)| t * s).sum();
            sum as i16
        })
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn wave(hz: f32, rate: f32, count: usize) -> Vec<i16> {
        (0..count)
            .map(|i| ((i as f32 * hz * 2.0 * PI / rate).sin() * 8000.0) as i16)
            .collect()
    }

    fn loudness(samples: &[i16]) -> f32 {
        let sum: f32 = samples.iter().map(|s| f32::from(*s).powi(2)).sum();
        (sum / samples.len() as f32).sqrt()
    }

    /// `hz` played for `frames` frames, as the link has it, with the bytes
    /// the node sets.
    fn said(hz: f32, frames: usize) -> Vec<[u8; VOICE_FRAME]> {
        let played: Vec<[i16; 2]> = wave(hz, 48_000.0, frames * SAMPLES * STEP)
            .iter()
            .map(|s| [*s; 2])
            .collect();
        let mut out = Voice::new().play(&played);
        for (i, frame) in out.iter_mut().enumerate() {
            frame[0] = SYNC;
            frame[1] = SEQUENCE[i % 4];
        }
        out
    }

    #[test]
    fn what_is_played_goes_as_speech() {
        let frames = said(1000.0, 20);
        assert_eq!(frames.len(), 20);
        let mut voice = Voice::new();
        for (number, frame) in (0_u16..).zip(&frames[..10]) {
            voice.hear(number, false, frame);
        }
        let heard: Vec<i16> = voice.heard.iter().copied().skip(400).collect();
        let loud = loudness(&heard);
        assert!((5300.0..6000.0).contains(&loud), "{loud}"); // 8000 / √2

        // What 16 kHz has no room for is gone, not heard as something else.
        let mut voice = Voice::new();
        for (number, frame) in (0_u16..).zip(&said(11_000.0, 10)) {
            voice.hear(number, false, frame);
        }
        let heard: Vec<i16> = voice.heard.iter().copied().skip(400).collect();
        assert!(loudness(&heard) < 60.0, "{}", loudness(&heard));
    }

    #[test]
    fn frames_are_found_however_the_link_cuts_them() {
        let all = said(500.0, 8).concat();
        let mut voice = Voice::new();
        for (number, piece) in (0_u16..).zip(all[17..].chunks(VOICE_FRAME)) {
            voice.hear(number, false, piece);
        }
        assert_eq!(voice.heard.len(), 7 * SAMPLES);
    }

    #[test]
    fn what_is_lost_fades() {
        let frames = said(500.0, 8);
        let mut voice = Voice::new();
        voice.hear(0, false, &frames[0]);
        voice.hear(1, false, &frames[1]);
        voice.hear(4, false, &frames[4]); // two are missing
        voice.hear(5, true, &frames[5]);
        assert_eq!(voice.heard.len(), 6 * SAMPLES);
        let part = |n: usize| {
            let some: Vec<i16> = voice.heard.iter().copied().skip(n * SAMPLES).collect();
            loudness(&some[..SAMPLES])
        };
        assert!(part(2) < part(1) * 0.6 && part(3) < part(2) * 0.6);
        voice.hear(5000, false, &frames[6]); // or the node started anew
        assert!(voice.heard.len() <= MOST);
    }

    #[test]
    fn the_computer_gets_as_much_as_comes() {
        let frames = said(500.0, 8);
        // The headphones' clock is 0.5 % faster, then slower: 7.5 ms a frame.
        for pace in [1.005_f32, 0.995] {
            let (mut voice, mut came, mut silent) = (Voice::new(), 0_u16, 0);
            for ms in 0..20_000_u32 {
                while f32::from(came) * 7.5 <= ms as f32 * pace {
                    voice.hear(came, false, &frames[usize::from(came % 8)]);
                    came += 1;
                }
                let taken = voice.take();
                assert!((15..=17).contains(&taken.len()));
                silent += u32::from(!voice.flowing);
            }
            assert!(silent < 40, "{silent} ms of silence"); // only at the start
            assert!(voice.heard.len() < MOST);
        }
    }
}
