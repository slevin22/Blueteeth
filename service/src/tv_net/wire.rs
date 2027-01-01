//! The box's messages (Protocol Buffers), as far as they are needed: each is
//! its length, then its fields.

use std::io::{self, ErrorKind, Read};

/// The longest message taken. A box's are far shorter.
const MOST: usize = 64 * 1024;

/// A field's value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Value {
    Number(u64),
    Bytes(Vec<u8>),
}

/// The fields of one message, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Fields(pub(super) Vec<(u32, Value)>);

fn varint(mut value: u64, out: &mut Vec<u8>) {
    while value >= 0x80 {
        out.push((value & 0x7F) as u8 | 0x80);
        value >>= 7;
    }
    out.push((value & 0x7F) as u8);
}

/// A number at the front of `bytes`, which then start after it.
fn take_varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let (first, rest) = bytes.split_first()?;
        *bytes = rest;
        value |= u64::from(first & 0x7F) << shift;
        if first & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn take<'a>(bytes: &mut &'a [u8], count: usize) -> Option<&'a [u8]> {
    let (taken, rest) = bytes.split_at_checked(count)?;
    *bytes = rest;
    Some(taken)
}

impl Fields {
    pub(super) fn number(mut self, field: u32, value: u64) -> Self {
        self.0.push((field, Value::Number(value)));
        self
    }

    pub(super) fn bytes(mut self, field: u32, value: impl Into<Vec<u8>>) -> Self {
        self.0.push((field, Value::Bytes(value.into())));
        self
    }

    pub(super) fn message(self, field: u32, value: &Self) -> Self {
        let inner = value.encode();
        self.bytes(field, inner)
    }

    pub(super) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for (field, value) in &self.0 {
            match value {
                Value::Number(number) => {
                    varint(u64::from(*field) << 3, &mut out);
                    varint(*number, &mut out);
                }
                Value::Bytes(bytes) => {
                    varint(u64::from(*field) << 3 | 2, &mut out);
                    varint(bytes.len() as u64, &mut out);
                    out.extend_from_slice(bytes);
                }
            }
        }
        out
    }

    /// With its length in front, as it goes.
    pub(super) fn framed(&self) -> Vec<u8> {
        let body = self.encode();
        let mut out = Vec::new();
        varint(body.len() as u64, &mut out);
        out.extend(body);
        out
    }

    /// `None` if it isn't a message.
    pub(super) fn decode(mut bytes: &[u8]) -> Option<Self> {
        let mut fields = Self::default();
        while !bytes.is_empty() {
            let key = take_varint(&mut bytes)?;
            let field = u32::try_from(key >> 3).ok()?;
            let value = match key & 7 {
                0 => Value::Number(take_varint(&mut bytes)?),
                1 => Value::Bytes(take(&mut bytes, 8)?.to_vec()),
                2 => {
                    let length = usize::try_from(take_varint(&mut bytes)?).ok()?;
                    Value::Bytes(take(&mut bytes, length)?.to_vec())
                }
                5 => Value::Bytes(take(&mut bytes, 4)?.to_vec()),
                _ => return None,
            };
            fields.0.push((field, value));
        }
        Some(fields)
    }

    /// The number in `field`; one left out is 0.
    pub(super) fn get_number(&self, field: u32) -> u64 {
        let found = self.0.iter().rev().find(|(of, _)| *of == field);
        match found {
            Some((_, Value::Number(number))) => *number,
            _ => 0,
        }
    }

    /// The message in `field`, if it has one.
    pub(super) fn get(&self, field: u32) -> Option<Self> {
        let found = self.0.iter().rev().find(|(of, _)| *of == field);
        match found {
            Some((_, Value::Bytes(bytes))) => Self::decode(bytes),
            _ => None,
        }
    }

    /// The next message from `from`.
    pub(super) fn read(from: &mut impl Read) -> io::Result<Self> {
        let invalid = || io::Error::new(ErrorKind::InvalidData, "that isn't a TV box's message");
        let mut length = Vec::new();
        loop {
            let mut byte = [0];
            from.read_exact(&mut byte)?;
            length.push(byte[0]);
            if byte[0] & 0x80 == 0 {
                break;
            }
            if length.len() > 4 {
                return Err(invalid());
            }
        }
        let length = take_varint(&mut length.as_slice()).ok_or_else(invalid)?;
        let length = usize::try_from(length).ok().filter(|n| *n <= MOST);
        let mut body = vec![0; length.ok_or_else(invalid)?];
        from.read_exact(&mut body)?;
        Self::decode(&body).ok_or_else(invalid)
    }
}

/// A message at the front of `bytes`, and how many it took; `None` until it's
/// whole.
///
/// # Errors
/// It never will be one.
pub(super) fn whole(bytes: &[u8]) -> io::Result<Option<(Fields, usize)>> {
    let mut from = bytes;
    match Fields::read(&mut from) {
        Ok(fields) => Ok(Some((fields, bytes.len() - from.len()))),
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => Ok(None),
        Err(e) => Err(e),
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn messages_go_and_come_back() {
        // remote_key_inject { key_code: 23, direction: SHORT }
        let key = Fields::default().number(1, 23).number(2, 3);
        let message = Fields::default().message(10, &key);
        assert_eq!(message.framed(), [6, 0x52, 4, 8, 23, 16, 3]);
        let (back, took) = whole(&[message.framed(), vec![9]].concat())
            .unwrap()
            .unwrap();
        assert_eq!((back.get(10).unwrap().get_number(1), took), (23, 7));
        assert_eq!(back.get(11), None);
        let long = Fields::default().number(1, 622).bytes(2, vec![7; 300]);
        assert_eq!(Fields::decode(&long.encode()).unwrap(), long);
    }

    #[test]
    fn what_is_cut_short_waits_and_what_is_wrong_fails() {
        assert_eq!(whole(&[6, 0x52, 4, 8]).unwrap(), None);
        assert_eq!(whole(&[]).unwrap(), None);
        for wrong in [
            &[2, 0x0A, 9][..],
            &[1, 0x0F],
            &[0xFF; 9],
            &[0xFF, 0xFF, 0x7F],
        ] {
            assert!(whole(wrong).is_err(), "{wrong:x?}");
        }
    }
}
