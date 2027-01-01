//! How a computer is named in the settings and between servers.

/// The device setting `computer` that follows `computers.default`.
pub const DEFAULT: &str = "default";

/// `computers.default` for this computer.
pub const THIS: &str = "this";

/// A computer's id: `RC` and 14 hex digits, the "serial" main uses as a node.
pub const ID_LEN: usize = 16;

/// Whether `id` is a computer's id: `RC` and 14 hex digits in capitals.
#[must_use]
pub fn is_computer_id(id: &str) -> bool {
    id.len() == ID_LEN
        && id.starts_with("RC")
        && id[2..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
}
