//! OPACK, the form Apple's own messages have: values behind a byte that says
//! what they are. As far as an Apple TV's remote needs it.

/// How deep values may be inside each other.
const DEEPEST: usize = 16;

/// A value. Kinds that aren't needed are read as [`Value::Nothing`].
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Value {
    Nothing,
    Bool(bool),
    Number(u64),
    Real(f64),
    Text(String),
    Data(Vec<u8>),
    List(Vec<Value>),
    Map(Vec<(Value, Value)>),
}

impl From<u64> for Value {
    fn from(value: u64) -> Self {
        Self::Number(value)
    }
}
impl From<f64> for Value {
    fn from(value: f64) -> Self {
        Self::Real(value)
    }
}
impl From<&str> for Value {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}
impl From<Vec<u8>> for Value {
    fn from(value: Vec<u8>) -> Self {
        Self::Data(value)
    }
}

/// A map with these names.
pub(super) fn map<const N: usize>(all: [(&str, Value); N]) -> Value {
    Value::Map(all.map(|(name, value)| (name.into(), value)).to_vec())
}

/// Text or data: its length in the first byte if that is at most 32 from
/// `short`, or behind one of the bytes `long`, which say how many bytes it has.
fn sized(bytes: &[u8], short: u8, long: [(u8, usize); 3], out: &mut Vec<u8>) {
    let length = (bytes.len() as u64).to_le_bytes();
    if bytes.len() <= 0x20 {
        out.push(short + length[0]);
    } else {
        let fits = |(_, count): &&(u8, usize)| length[*count..].iter().all(|b| *b == 0);
        // Nothing sent from here is longer than the last of them takes.
        let (kind, count) = long.iter().find(fits).unwrap_or(&long[2]);
        out.push(*kind);
        out.extend_from_slice(&length[..*count]);
    }
    out.extend_from_slice(bytes);
}

impl Value {
    /// The value called `name`, in a map.
    pub(super) fn get(&self, name: &str) -> Option<&Self> {
        let Self::Map(all) = self else { return None };
        let mut named = all.iter().filter(|(key, _)| key.text() == Some(name));
        named.next().map(|(_, value)| value)
    }

    pub(super) fn text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }

    pub(super) fn number(&self) -> Option<u64> {
        match self {
            Self::Number(number) => Some(*number),
            _ => None,
        }
    }

    pub(super) fn data(&self) -> Option<&[u8]> {
        match self {
            Self::Data(data) => Some(data),
            _ => None,
        }
    }

    pub(super) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write(&mut out);
        out
    }

    fn write(&self, out: &mut Vec<u8>) {
        /// From this many on, an end says how many there are.
        const MANY: usize = 15;
        let count = |count: usize| u8::try_from(count.min(MANY)).unwrap_or(0);
        let end = |length: usize, out: &mut Vec<u8>| {
            if length >= MANY {
                out.push(0x03);
            }
        };
        match self {
            Self::Nothing => out.push(0x04),
            Self::Bool(value) => out.push(if *value { 0x01 } else { 0x02 }),
            Self::Number(value) => {
                let bytes = value.to_le_bytes();
                match value {
                    0..=0x27 => out.push(bytes[0] + 8),
                    0x28..=0xFF => out.extend([0x30, bytes[0]]),
                    0x100..=0xFFFF => {
                        out.push(0x31);
                        out.extend_from_slice(&bytes[..2]);
                    }
                    0x1_0000..=0xFFFF_FFFF => {
                        out.push(0x32);
                        out.extend_from_slice(&bytes[..4]);
                    }
                    _ => {
                        out.push(0x33);
                        out.extend_from_slice(&bytes);
                    }
                }
            }
            Self::Real(value) => {
                out.push(0x36);
                out.extend(value.to_le_bytes());
            }
            Self::Text(text) => {
                sized(
                    text.as_bytes(),
                    0x40,
                    [(0x61, 1), (0x62, 2), (0x63, 3)],
                    out,
                );
            }
            Self::Data(data) => sized(data, 0x70, [(0x91, 1), (0x92, 2), (0x93, 4)], out),
            Self::List(all) => {
                out.push(0xD0 + count(all.len()));
                all.iter().for_each(|value| value.write(out));
                end(all.len(), out);
            }
            Self::Map(all) => {
                out.push(0xE0 + count(all.len()));
                for (key, value) in all {
                    key.write(out);
                    value.write(out);
                }
                end(all.len(), out);
            }
        }
    }

    /// `None` if it isn't one.
    pub(super) fn decode(bytes: &[u8]) -> Option<Self> {
        let mut reading = Reading {
            bytes,
            seen: Vec::new(),
        };
        reading.value(0)
    }
}

/// What is left to read, and the values so far, to which later ones may point
/// instead of being there again.
struct Reading<'a> {
    bytes: &'a [u8],
    seen: Vec<Value>,
}

impl<'a> Reading<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.bytes.split_at_checked(count)?;
        self.bytes = rest;
        Some(taken)
    }

    /// A number of `count` bytes, at most 8.
    fn number(&mut self, count: usize) -> Option<u64> {
        let bytes = self.take(count)?;
        Some(
            bytes
                .iter()
                .rev()
                .fold(0, |sum, b| sum << 8 | u64::from(*b)),
        )
    }

    /// As many bytes as the number of `count` bytes in front of them says.
    fn sized(&mut self, count: usize) -> Option<&'a [u8]> {
        let length = usize::try_from(self.number(count)?).ok()?;
        self.take(length)
    }

    fn seen(&self, at: u64) -> Option<Value> {
        self.seen.get(usize::try_from(at).ok()?).cloned()
    }

    /// Whether the end of a list or map whose length isn't said is here.
    fn ends(&mut self) -> bool {
        let here = self.bytes.first() == Some(&0x03);
        if here {
            self.bytes = &self.bytes[1..];
        }
        here
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        let text = |bytes: &[u8]| Value::Text(String::from_utf8_lossy(bytes).into_owned());
        let kind = *self.take(1)?.first()?;
        let low = usize::from(kind & 0x0F);
        let value = match kind {
            0x01 => return Some(Value::Bool(true)),
            0x02 => return Some(Value::Bool(false)),
            0x04 | 0x07 => return Some(Value::Nothing),
            0x05 => Value::Data(self.take(16)?.to_vec()),
            0x06 => Value::Number(self.number(8)?),
            0x08..=0x2F => return Some(Value::Number(u64::from(kind - 8))),
            0x30..=0x33 => Value::Number(self.number(1 << low)?),
            0x34 => Value::Data(self.take(16)?.to_vec()),
            0x35 => {
                let bytes = self.take(4)?.first_chunk()?;
                Value::Real(f64::from(f32::from_le_bytes(*bytes)))
            }
            0x36 => Value::Real(f64::from_le_bytes(*self.take(8)?.first_chunk()?)),
            0x40 => return Some(Value::Text(String::new())),
            0x41..=0x60 => text(self.take(usize::from(kind - 0x40))?),
            0x61..=0x64 => text(self.sized(low)?),
            0x70 => return Some(Value::Data(Vec::new())),
            0x71..=0x90 => Value::Data(self.take(usize::from(kind - 0x70))?.to_vec()),
            0x91..=0x94 => Value::Data(self.sized(1 << (low - 1))?.to_vec()),
            0xA0..=0xC0 => return self.seen(u64::from(kind - 0xA0)),
            0xC1..=0xC4 => {
                let at = self.number(low)?;
                return self.seen(at);
            }
            0xD0..=0xEF if depth < DEEPEST => {
                let mut all = Vec::new();
                let map = kind >= 0xE0;
                let mut one = |this: &mut Self| {
                    let key = if map {
                        this.value(depth + 1)?
                    } else {
                        Value::Nothing
                    };
                    all.push((key, this.value(depth + 1)?));
                    Some(())
                };
                if low == 0x0F {
                    while !self.ends() {
                        one(self)?;
                    }
                } else {
                    for _ in 0..low {
                        one(self)?;
                    }
                }
                return Some(if map {
                    Value::Map(all)
                } else {
                    Value::List(all.into_iter().map(|(_, value)| value).collect())
                });
            }
            _ => return None,
        };
        if !self.seen.contains(&value) {
            self.seen.push(value.clone());
        }
        Some(value)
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
    fn values_go_there_and_back() {
        let many = (0..40).map(Value::Number).collect::<Vec<_>>();
        let all = map([
            ("_i", "_systemInfo".into()),
            ("small", 39.into()),
            ("byte", 40.into()),
            ("two", 0x1234.into()),
            ("four", 0x1234_5678.into()),
            ("eight", u64::MAX.into()),
            ("real", 1000.0.into()),
            ("yes", Value::Bool(true)),
            ("no", Value::Bool(false)),
            ("nothing", Value::Nothing),
            ("long", "x".repeat(33).as_str().into()),
            ("longer", "x".repeat(300).as_str().into()),
            ("data", vec![1; 32].into()),
            ("more", vec![2; 255].into()),
            ("most", vec![3; 70_000].into()),
            ("list", Value::List(many)),
        ]);
        let bytes = all.encode();
        assert_eq!(Value::decode(&bytes).unwrap(), all);
        for length in 0..600 {
            assert_eq!(Value::decode(&bytes[..length]), None, "{length}");
        }
    }

    #[test]
    fn known_bytes_are_read() {
        // {"a": False, "b": "test", "c": "test"}: the last is a pointer.
        let bytes = b"\xE3\x41a\x02\x41b\x44test\x41c\xA2";
        let read = Value::decode(bytes).unwrap();
        assert_eq!(read.get("a"), Some(&Value::Bool(false)));
        assert_eq!(read.get("c").and_then(Value::text), Some("test"));
        assert_eq!(read.get("d"), None);
        // A pairing's answer, as an Apple TV sent it.
        let bytes = b"\xE1\x43_pd\x73\x06\x01\x04";
        let read = Value::decode(bytes).unwrap();
        assert_eq!(read, map([("_pd", vec![6, 1, 4].into())]));
        assert_eq!(read.encode(), bytes);
    }

    #[test]
    fn nonsense_is_refused() {
        assert_eq!(Value::decode(&[0xA0]), None, "points at nothing");
        assert_eq!(Value::decode(&[0xD1; 100]), None, "too deep");
        assert_eq!(
            Value::decode(&[0x94, 255, 255, 255, 255, 255, 255, 255, 255]),
            None
        );
        assert_eq!(Value::decode(&[0xFF]), None);
    }
}
