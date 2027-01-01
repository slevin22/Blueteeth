//! Tunnel frames (protocol/tunnel.md §2 and §3).
//!
//! Everything read here comes from a node over USB: lengths are checked
//! before use, and nothing panics on bad input.

// =============================================================================
// Imports
// =============================================================================

use thiserror::Error;

// =============================================================================
// Constants
// =============================================================================

/// The two bytes every frame starts with ("RM").
pub const MAGIC: [u8; 2] = [0x52, 0x4D];
/// Header size: magic, type, flags, seq, length, timestamp.
pub const HEADER_LEN: usize = 12;
/// Checksum size, after the payload.
pub const CRC_LEN: usize = 2;
/// Bytes a frame adds to its payload.
pub const OVERHEAD: usize = HEADER_LEN + CRC_LEN;
/// Largest payload a frame may carry.
pub const MAX_PAYLOAD: usize = 2048;

const CRC_POLYNOMIAL: u16 = 0x1021;
const CRC_INITIAL: u16 = 0xFFFF;

// =============================================================================
// Types
// =============================================================================

/// One frame, as sent or received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// Message type (protocol/tunnel.md §4).
    pub kind: u8,
    /// 0 in version 1; ignored when received.
    pub flags: u8,
    /// Sender's frame count (§2.1).
    pub seq: u16,
    /// Sender's clock in microseconds (§2.2).
    pub timestamp: u32,
    /// The message payload.
    pub payload: Vec<u8>,
}

/// Why a frame couldn't be built.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum FrameError {
    /// The payload is over [`MAX_PAYLOAD`].
    #[error("payload of {0} bytes is over the {MAX_PAYLOAD}-byte limit")]
    TooLong(usize),
}

/// Finds frames in a byte stream (§3). Give it bytes as they arrive with
/// [`Reader::push`], then take frames with [`Reader::next_frame`] until it
/// returns `None`. It holds the bytes not yet used, which stays under one
/// frame as long as frames are taken after each push.
#[derive(Debug, Default)]
pub struct Reader {
    buffer: Vec<u8>,
    discarded: u64,
    /// The last [`RECENT_JUNK`] discarded bytes that weren't zero (a serial
    /// link's padding is), for saying what took a lost frame's place.
    recent_junk: Vec<u8>,
}

/// How many discarded bytes [`Reader::take_recent_junk`] keeps.
const RECENT_JUNK: usize = 96;

// =============================================================================
// Helpers
// =============================================================================

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    let pair: [u8; 2] = bytes.get(at..at + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(pair))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let quad: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(quad))
}

// =============================================================================
// Public API
// =============================================================================

/// CRC-16/CCITT-FALSE (§2.3).
#[must_use]
pub fn crc16(data: &[u8]) -> u16 {
    let mut crc = CRC_INITIAL;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ CRC_POLYNOMIAL
            } else {
                crc << 1
            };
        }
    }
    crc
}

impl Frame {
    /// The frame's bytes, ready to send.
    ///
    /// # Errors
    ///
    /// [`FrameError::TooLong`] if the payload is over [`MAX_PAYLOAD`].
    pub fn encode(&self) -> Result<Vec<u8>, FrameError> {
        let length = u16::try_from(self.payload.len())
            .ok()
            .filter(|&n| usize::from(n) <= MAX_PAYLOAD)
            .ok_or(FrameError::TooLong(self.payload.len()))?;
        let mut bytes = Vec::with_capacity(OVERHEAD + self.payload.len());
        bytes.extend_from_slice(&MAGIC);
        bytes.push(self.kind);
        bytes.push(self.flags);
        bytes.extend_from_slice(&self.seq.to_le_bytes());
        bytes.extend_from_slice(&length.to_le_bytes());
        bytes.extend_from_slice(&self.timestamp.to_le_bytes());
        bytes.extend_from_slice(&self.payload);
        let crc = crc16(&bytes);
        bytes.extend_from_slice(&crc.to_le_bytes());
        Ok(bytes)
    }
}

impl Reader {
    /// An empty reader.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds bytes received from the stream.
    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// Bytes thrown away so far while looking for frames. More than zero
    /// outside start-up suggests a bug at one end (§3).
    #[must_use]
    pub fn discarded(&self) -> u64 {
        self.discarded
    }

    /// Forgets the discarded bytes kept for [`Reader::take_recent_junk`].
    pub fn clear_recent_junk(&mut self) {
        self.recent_junk.clear();
    }

    /// The last discarded bytes that weren't zero (at most 96), as text with
    /// anything unprintable as `\xNN`; empties the record.
    pub fn take_recent_junk(&mut self) -> String {
        let junk = std::mem::take(&mut self.recent_junk);
        junk.iter()
            .flat_map(|&b| std::ascii::escape_default(b))
            .map(char::from)
            .collect()
    }

    /// The next complete frame, or `None` until more bytes arrive.
    pub fn next_frame(&mut self) -> Option<Frame> {
        loop {
            self.skip_to_magic();
            let length = usize::from(u16_at(&self.buffer, 6)?);
            if length > MAX_PAYLOAD {
                self.drop_front(1); // not a frame; look again from the next byte
                continue;
            }
            let crc_at = HEADER_LEN + length;
            let crc = u16_at(&self.buffer, crc_at)?;
            let covered = self.buffer.get(..crc_at)?;
            if crc != crc16(covered) {
                self.drop_front(1);
                continue;
            }
            let frame = Frame {
                kind: *self.buffer.get(2)?,
                flags: *self.buffer.get(3)?,
                seq: u16_at(&self.buffer, 4)?,
                timestamp: u32_at(&self.buffer, 8)?,
                payload: self.buffer.get(HEADER_LEN..crc_at)?.to_vec(),
            };
            self.buffer.drain(..crc_at + CRC_LEN);
            return Some(frame);
        }
    }

    /// Drops bytes (counting them as discarded) up to the first possible
    /// magic. A last byte equal to the magic's first byte is kept: the rest
    /// may still arrive.
    fn skip_to_magic(&mut self) {
        let start = (0..self.buffer.len())
            .find(|&i| match self.buffer.get(i..i + 2) {
                Some(pair) => pair == MAGIC,
                None => self.buffer.get(i) == Some(&MAGIC[0]),
            })
            .unwrap_or(self.buffer.len());
        self.drop_front(start);
    }

    fn drop_front(&mut self, count: usize) {
        let dropped = self.buffer.drain(..count);
        self.recent_junk.extend(dropped.filter(|&b| b != 0));
        let over = self.recent_junk.len().saturating_sub(RECENT_JUNK);
        self.recent_junk.drain(..over);
        self.discarded += count as u64;
    }
}

// =============================================================================
// Tests (the shared vectors are in tests/tunnel_vectors.rs)
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    #[test]
    fn crc_matches_the_check_value() {
        assert_eq!(crc16(b"123456789"), 0x29B1);
    }

    #[test]
    fn encode_refuses_an_oversized_payload() {
        let mut frame = Frame {
            kind: 1,
            flags: 0,
            seq: 0,
            timestamp: 0,
            payload: vec![0; MAX_PAYLOAD + 1],
        };
        assert_eq!(frame.encode(), Err(FrameError::TooLong(MAX_PAYLOAD + 1)));
        frame.payload.pop();
        assert_eq!(frame.encode().unwrap().len(), OVERHEAD + MAX_PAYLOAD);
    }

    #[test]
    fn junk_is_counted_and_a_trailing_magic_byte_kept() {
        let mut reader = Reader::new();
        reader.push(&[0x00, 0x01, MAGIC[0]]);
        assert_eq!(reader.next_frame(), None);
        assert_eq!(reader.discarded(), 2);
        assert_eq!(reader.buffer, [MAGIC[0]]);
    }
}
