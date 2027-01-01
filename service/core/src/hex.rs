//! Bytes as hex, and Bluetooth addresses as text: one reading and one
//! writing of each for the whole service.

use crate::tunnel::bonds::Address;

/// `bytes` in lower-case hex, two digits each.
#[must_use]
pub fn encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The bytes `text` is the hex of, in either case; `None` if it isn't.
#[must_use]
pub fn decode(text: &str) -> Option<Vec<u8>> {
    // Signs too: `from_str_radix` takes a `+`.
    if text.len() % 2 != 0 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

/// `AA:BB:CC:DD:EE:FF`, most significant byte first.
#[must_use]
pub fn address_text(bytes: &Address) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// The address `text` is, two digits a byte in either case; `None` if it
/// isn't one.
#[must_use]
pub fn address(text: &str) -> Option<Address> {
    let mut out = [0; 6];
    let mut parts = text.split(':');
    for byte in &mut out {
        let part = parts.next().filter(|p| p.len() == 2)?;
        *byte = decode(part)?.first().copied()?;
    }
    parts.next().is_none().then_some(out)
}

/// A Bluetooth address, `AA:BB:CC:DD:EE:FF` (either case), in capitals.
#[must_use]
pub fn parse_address(text: &str) -> Option<String> {
    address(text).map(|a| address_text(&a))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips_and_anything_else_is_refused() {
        assert_eq!(encode(&[0, 1, 0xAB, 0xFF]), "0001abff");
        assert_eq!(decode("0001abFF"), Some(vec![0, 1, 0xAB, 0xFF]));
        assert_eq!(decode(""), Some(Vec::new()));
        for bad in ["abc", "zz", "+1", "1 ", "\u{e9}"] {
            assert_eq!(decode(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn addresses_have_six_parts_of_two_digits() {
        let pad = [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1];
        assert_eq!(address_text(&pad), "28:CD:C1:00:00:A1");
        assert_eq!(address("28:cd:c1:00:00:A1"), Some(pad));
        for bad in [
            "",
            "28:CD:C1:00:00",
            "28:CD:C1:00:00:A1:00",
            "28:CD:C1:0:00:A1",
            "28:CD:C1:+1:00:A1",
            "28CDC10000A1",
        ] {
            assert_eq!(address(bad), None, "{bad:?}");
        }
    }
}
