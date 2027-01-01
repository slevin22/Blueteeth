//! The ids of quick switches, rooms and the like.

/// Checks `id` as a request names it: what [`new_id`] makes.
#[must_use]
pub fn valid_id(id: &str) -> bool {
    id.len() == 8
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
