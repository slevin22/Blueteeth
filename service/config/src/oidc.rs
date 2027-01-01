//! The settings of sign-in with an OpenID Connect provider (docs/sign-in.md).

use serde::{Deserialize, Serialize};

use crate::settings::SettingsError;

/// The longest text field.
pub const MAX_TEXT: usize = 512;

/// At most this many entries in `allowed`.
const MAX_ALLOWED: usize = 64;

/// `access.oidc`: sign-in with an OpenID Connect provider.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OidcSettings {
    /// Offered on the sign-in page.
    pub on: bool,
    /// The button's name, such as "Authentik".
    pub name: String,
    /// The issuer, such as `https://auth.example.com/application/o/blueteeth/`.
    pub issuer: String,
    /// The client id the provider gave Blueteeth (a public client).
    pub client_id: String,
    /// Who may sign in: accounts (e-mail or user name), or `group:<name>`.
    /// Empty lets nobody in.
    pub allowed: Vec<String>,
}

impl OidcSettings {
    /// # Errors
    /// The first field that's wrong.
    pub fn check(&self) -> Result<(), SettingsError> {
        let bad = |field: &str, problem: &str| {
            Err(SettingsError::Value {
                field: format!("access.oidc.{field}"),
                problem: problem.into(),
            })
        };
        for (field, text) in [
            ("name", &self.name),
            ("issuer", &self.issuer),
            ("client_id", &self.client_id),
        ] {
            if text.len() > MAX_TEXT || text.chars().any(char::is_control) {
                return bad(field, "too long, or has a line break");
            }
        }
        if !self.issuer.is_empty() && !https_url(&self.issuer) {
            return bad("issuer", "must start with https://");
        }
        if self.allowed.len() > MAX_ALLOWED
            || self.allowed.iter().any(|a| {
                a.trim().is_empty() || a.len() > MAX_TEXT || a.chars().any(char::is_control)
            })
        {
            return bad("allowed", "at most 64 accounts or groups, none empty");
        }
        if self.on && (self.issuer.is_empty() || self.client_id.is_empty()) {
            return bad("on", "needs the issuer and the client id first");
        }
        Ok(())
    }

    /// The button's text: "Sign in with <name>".
    #[must_use]
    pub fn label(&self) -> String {
        let name = if self.name.trim().is_empty() {
            "your account"
        } else {
            self.name.trim()
        };
        format!("Sign in with {name}")
    }
}

/// Whether `account` (in `groups`) may sign in: named in `allowed`
/// (letter case aside), or one of its groups is (`group:<name>`).
#[must_use]
pub fn allowed(allowed: &[String], account: &str, groups: &[String]) -> bool {
    allowed.iter().any(|entry| {
        let entry = entry.trim();
        match entry.strip_prefix("group:") {
            Some(group) => groups.iter().any(|g| g == group.trim()),
            None => entry.eq_ignore_ascii_case(account),
        }
    })
}

/// Whether `url` is an `https://` address with a host.
#[must_use]
pub fn https_url(url: &str) -> bool {
    url.strip_prefix("https://")
        .is_some_and(|rest| !rest.is_empty() && !rest.starts_with('/'))
}
