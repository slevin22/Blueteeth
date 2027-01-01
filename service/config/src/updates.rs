//! The settings of looking for updates.

/// The `general.update_channel` setting for finished versions.
pub const RELEASE_CHANNEL: &str = "release";

/// The one for test builds with the newest changes.
pub const DEV_CHANNEL: &str = "dev";

/// Longest update address.
pub const MAX_URL: usize = 2048;

/// Whether `url` may be an update address: empty (don't check), or
/// `https://` with no spaces or control characters, at most [`MAX_URL`].
#[must_use]
pub fn url_ok(url: &str) -> bool {
    url.is_empty()
        || (url.len() <= MAX_URL
            && url
                .strip_prefix("https://")
                .is_some_and(|rest| !rest.is_empty())
            && !url.chars().any(|c| c.is_whitespace() || c.is_control()))
}
