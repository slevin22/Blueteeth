//! What a request from the window is refused with.

/// Why a window request about pairing or a node wasn't done: an HTTP status
/// and the words the window shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    /// HTTP status.
    pub status: u16,
    /// The words.
    pub text: String,
}

/// A [`Refused`] with `status` and `text`.
#[must_use]
pub fn refused(status: u16, text: impl Into<String>) -> Refused {
    Refused {
        status,
        text: text.into(),
    }
}
