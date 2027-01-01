//! What a signed-in device may do.

use serde::{Deserialize, Serialize};

/// What a signed-in device may do (`docs/sign-in.md` "Roles").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Everything other devices may do.
    #[default]
    Admin,
    /// Look, and change devices: their settings and buttons, pairing,
    /// forgetting.
    Operator,
    /// Look only.
    ReadOnly,
    /// Another account of this PC than its administrators', in the window on
    /// this PC: look at devices and nodes, and move, reconnect and identify
    /// devices ([`super::limited`]). No one signs in with it.
    Limited,
}

impl Role {
    /// The word the window shows.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Admin => "Admin",
            Self::Operator => "Operator",
            Self::ReadOnly => "Read only",
            Self::Limited => "Limited",
        }
    }
}
