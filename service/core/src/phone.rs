//! How a phone that plays as a controller is told from a Bluetooth device:
//! its made-up address (docs/phone-controller.md).
//!
//! The address is locally administered and, as a random one, of a kind no
//! device pairs with, so no real device has it.

/// How every phone's address begins.
const PREFIX: [u8; 3] = [0x0E, 0x50, 0x48];
/// How that of its keyboard and mouse begins; the rest is the phone's.
const KEYS: [u8; 3] = [0x0E, 0x50, 0x4B];

/// The address of phone number `n` of the computer `id`
/// ([`crate::computer_id`]). Two computers' phones differ by the end of
/// their ids.
#[must_use]
pub fn address(id: &str, n: u8) -> [u8; 6] {
    let [a, b] = tag(id);
    [PREFIX[0], PREFIX[1], PREFIX[2], a, b, n]
}

/// The address of the keyboard and mouse of the phone at `phone`.
#[must_use]
pub fn keys_address(phone: &[u8; 6]) -> [u8; 6] {
    [KEYS[0], KEYS[1], KEYS[2], phone[3], phone[4], phone[5]]
}

/// The phone whose keyboard and mouse have `address`, if it's such a one.
/// They follow its controller, and no list shows them.
#[must_use]
pub fn phone_of_keys(address: &[u8; 6]) -> Option<[u8; 6]> {
    let of = [
        PREFIX[0], PREFIX[1], PREFIX[2], address[3], address[4], address[5],
    ];
    address.starts_with(&KEYS).then_some(of)
}

/// Whether `address` is a phone's: its controller's or its keyboard's.
#[must_use]
pub fn is_phone(address: &[u8; 6]) -> bool {
    address.starts_with(&PREFIX) || address.starts_with(&KEYS)
}

/// [`is_phone`] for an address as text.
#[must_use]
pub fn is_phone_text(address: &str) -> bool {
    crate::hex::address(address).is_some_and(|a| is_phone(&a))
}

/// Whether `address` is that of a phone of the computer `id`.
#[must_use]
pub fn is_phone_of(address: &[u8; 6], id: &str) -> bool {
    is_phone(address) && address[3..5] == tag(id)
}

/// The last two bytes of a computer's id.
fn tag(id: &str) -> [u8; 2] {
    let end = id.len().saturating_sub(4);
    let end = id
        .get(end..)
        .and_then(|end| u16::from_str_radix(end, 16).ok());
    end.unwrap_or(0).to_be_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phone_is_known_by_its_address_and_whose_it_is() {
        let phone = address("RC0000000000ABCD", 7);
        assert_eq!(phone, [0x0E, 0x50, 0x48, 0xAB, 0xCD, 7]);
        assert_eq!(phone[0] & 3, 2, "locally administered, for one device");
        assert!(is_phone_of(&phone, "RC0000000000ABCD"));
        let keys = keys_address(&phone);
        assert!(keys != phone && is_phone_of(&keys, "RC0000000000ABCD"));
        assert_eq!(
            (phone_of_keys(&keys), phone_of_keys(&phone)),
            (Some(phone), None)
        );
        assert!(!is_phone_of(&phone, "RC0000000000ABCE"));
        assert!(is_phone_text("0E:50:48:00:00:00") && !is_phone_text("28:CD:C1:00:00:01"));
    }
}
