//! The settings of sign-in with an LDAP directory (docs/sign-in.md).

use serde::{Deserialize, Serialize};

use crate::settings::SettingsError;

/// LDAPS's port.
const PORT: u16 = 636;

/// The longest text setting.
const MAX_TEXT: usize = 512;

/// At most this many entries in `allowed`.
const MAX_ALLOWED: usize = 64;

/// `access.ldap`: sign-in with an LDAP directory.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LdapSettings {
    /// Offered on the sign-in page.
    pub on: bool,
    /// The form's name, such as "Home directory".
    pub name: String,
    /// `ldaps://host` or `ldaps://host:port`.
    pub url: String,
    /// Who to bind as, with `{user}` for the typed name, such as
    /// `uid={user},ou=people,dc=example,dc=com` or `{user}@example.com`.
    pub user_dn: String,
    /// Where to find a user bound as `user@domain` (Active Directory), to
    /// read its groups.
    pub search_base: String,
    /// A PEM file of the CA that signed the server's certificate; empty
    /// trusts the system's certificates.
    pub ca_file: String,
    /// Who may sign in: user names, or `group:<name>` (a group's common
    /// name or DN). Empty lets nobody in.
    pub allowed: Vec<String>,
}

impl LdapSettings {
    /// # Errors
    /// The first field that's wrong.
    pub fn check(&self) -> Result<(), SettingsError> {
        let bad = |field: &str, problem: &str| {
            Err(SettingsError::Value {
                field: format!("access.ldap.{field}"),
                problem: problem.into(),
            })
        };
        for (field, text) in [
            ("name", &self.name),
            ("url", &self.url),
            ("user_dn", &self.user_dn),
            ("search_base", &self.search_base),
            ("ca_file", &self.ca_file),
        ] {
            if text.len() > MAX_TEXT || text.chars().any(char::is_control) {
                return bad(field, "too long, or has a line break");
            }
        }
        if !self.url.is_empty() && server(&self.url).is_none() {
            return bad("url", "must be ldaps://host or ldaps://host:port");
        }
        if !self.user_dn.is_empty() && self.user_dn.matches("{user}").count() != 1 {
            return bad("user_dn", "must have {user} once");
        }
        if self.allowed.len() > MAX_ALLOWED
            || self.allowed.iter().any(|a| {
                a.trim().is_empty() || a.len() > MAX_TEXT || a.chars().any(char::is_control)
            })
        {
            return bad("allowed", "at most 64 users or groups, none empty");
        }
        if self.on && (self.url.is_empty() || self.user_dn.is_empty()) {
            return bad("on", "needs the address and the user DN first");
        }
        Ok(())
    }

    /// The form's heading: "Sign in with <name>".
    #[must_use]
    pub fn label(&self) -> String {
        let name = if self.name.trim().is_empty() {
            "your account"
        } else {
            self.name.trim()
        };
        format!("Sign in with {name}")
    }

    /// The name to bind as for `user`.
    #[must_use]
    pub fn bind_name(&self, user: &str) -> String {
        self.user_dn.replacen("{user}", user, 1)
    }

    /// Whether the settings need the user's groups.
    #[must_use]
    pub fn wants_groups(&self) -> bool {
        self.allowed.iter().any(|a| a.trim().starts_with("group:"))
    }
}

/// Whether `user` (bound as `bind`, in `groups`, as DNs) may sign in.
#[must_use]
pub fn allowed(allowed: &[String], user: &str, bind: &str, groups: &[String]) -> bool {
    allowed.iter().any(|entry| {
        let entry = entry.trim();
        match entry.strip_prefix("group:") {
            Some(group) => {
                let group = group.trim();
                groups.iter().any(|dn| {
                    dn.eq_ignore_ascii_case(group) || common_name(dn).eq_ignore_ascii_case(group)
                })
            }
            None => entry.eq_ignore_ascii_case(user) || entry.eq_ignore_ascii_case(bind),
        }
    })
}

/// A DN's first value: `family` in `cn=family,ou=groups,dc=example,dc=com`.
fn common_name(dn: &str) -> &str {
    let first = dn.split(',').next().unwrap_or(dn);
    first
        .split_once('=')
        .map_or(first, |(_, value)| value)
        .trim()
}

/// The host and port of an `ldaps://` address.
#[must_use]
pub fn server(url: &str) -> Option<(String, u16)> {
    let rest = url.trim().strip_prefix("ldaps://")?.trim_end_matches('/');
    if rest.is_empty() || rest.contains(['/', '?', '@', ' ']) {
        return None;
    }
    let (host, port) = match rest.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') || host.ends_with(']') => {
            (host, port.parse::<u16>().ok().filter(|p| *p > 0)?)
        }
        _ => (rest, PORT),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    (!host.is_empty()).then(|| (host.to_owned(), port))
}
