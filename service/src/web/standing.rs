//! Whether an account that signed a device in may still, and as what
//! (`docs/sign-in.md`).
//!
//! A session keeps who its account is ([`Account`]): enough to ask the
//! settings again without the person there. Each server does so for the
//! sessions it holds whenever its settings or accounts, which a cluster
//! shares, are no longer those it last asked ([`super::lan::Lan::review`]).

// =============================================================================
// Imports
// =============================================================================

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::lan::Role;
use super::settings::Access;
use super::{ldap, oidc};
use crate::hex;

// =============================================================================
// Constants
// =============================================================================

/// Groups kept of one account. More only leave it with fewer rights.
const MAX_GROUPS: usize = 256;

/// After a Blueteeth account's name in a session's label.
const LOCAL_LABEL: &str = " (Blueteeth account)";

// =============================================================================
// Types
// =============================================================================

/// What the account belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum With {
    /// Blueteeth's own accounts.
    Local,
    /// The OpenID Connect provider.
    Oidc,
    /// The LDAP directory.
    Ldap,
}

/// The account a session was signed in with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    with: With,
    /// Its name, as the lists in the settings have it.
    name: String,
    /// Its groups when it signed in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    groups: Vec<String>,
    /// Which password, provider or directory it signed in with: another
    /// one's account of the same name is somebody else.
    of: String,
    /// For a session from 0.9.4 or older, whose groups aren't known: the
    /// lists it was let in by ([`lists`]). It stays as it is until they
    /// change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    under: Option<String>,
}

/// The local accounts, by name; `None` while they aren't read yet.
pub type Accounts = Option<Vec<(String, Value)>>;

// =============================================================================
// Public API
// =============================================================================

impl Account {
    /// The Blueteeth account `name`, kept as `item`, and its label.
    #[must_use]
    pub fn local(name: &str, item: &Value) -> (String, Self) {
        let account = Self::new(With::Local, name, Vec::new(), password_of(item));
        (format!("{name}{LOCAL_LABEL}"), account)
    }

    /// `name`, in `groups`, of the provider in `access`, and its label.
    #[must_use]
    pub fn oidc(name: &str, groups: Vec<String>, access: &Access) -> (String, Self) {
        let label = format!("{name} via {}", access.oidc.name.trim());
        let of = provider(With::Oidc, access);
        (label, Self::new(With::Oidc, name, groups, of))
    }

    /// `name`, in `groups`, of the directory in `access`, and its label.
    #[must_use]
    pub fn ldap(name: &str, groups: Vec<String>, access: &Access) -> (String, Self) {
        let label = format!("{name} via {}", access.ldap.name.trim());
        let of = provider(With::Ldap, access);
        (label, Self::new(With::Ldap, name, groups, of))
    }

    /// The account of a session from 0.9.4 or older, which kept only its
    /// `label` and when it signed in (`created`, seconds since 1970). `None`
    /// if it may no longer sign in, as far as can be told.
    #[must_use]
    pub fn from_label(
        label: &str,
        created: u64,
        access: &Access,
        accounts: &[(String, Value)],
    ) -> Option<Self> {
        if let Some(name) = label.strip_suffix(LOCAL_LABEL) {
            let (_, item) = accounts.iter().find(|(user, _)| user == name)?;
            // `created` is also when the password was last changed.
            let since = item.get("created").and_then(Value::as_u64)?;
            return (since <= created).then(|| Self::local(name, item).1);
        }
        let (name, via) = label.rsplit_once(" via ")?;
        let mut kinds = [
            (With::Oidc, access.oidc.on, access.oidc.name.trim() == via),
            (With::Ldap, access.ldap.on, access.ldap.name.trim() == via),
        ];
        // The provider may have been given another name since.
        kinds.sort_by_key(|(_, _, named)| !named);
        kinds
            .into_iter()
            .filter(|(_, on, _)| *on)
            .find_map(|(with, ..)| {
                let mut account = Self::new(with, name, Vec::new(), provider(with, access));
                let list = match with {
                    With::Ldap => &access.ldap.allowed,
                    _ => &access.oidc.allowed,
                };
                let by_group = list.iter().any(|a| a.trim().starts_with("group:"));
                if by_group || access.roles.names_groups() {
                    account.under = Some(lists(with, access));
                }
                (by_group || account.is_in(list, access)).then_some(account)
            })
    }

    /// What the account may do under `access` and the local `accounts`
    /// now; `None` if it may no longer sign in. `before`: what it could.
    pub fn role_now(&mut self, before: Role, access: &Access, accounts: &Accounts) -> Option<Role> {
        let allowed = match self.with {
            With::Local => {
                if !access.local.on {
                    return None;
                }
                // As it was, until they are read.
                let Some(accounts) = accounts else {
                    return Some(before);
                };
                let (_, item) = accounts.iter().find(|(name, _)| *name == self.name)?;
                if password_of(item) != self.of {
                    return None;
                }
                None
            }
            With::Oidc => access.oidc.on.then_some(Some(&access.oidc.allowed))?,
            With::Ldap => access.ldap.on.then_some(Some(&access.ldap.allowed))?,
        };
        if let Some(allowed) = allowed {
            if provider(self.with, access) != self.of {
                return None;
            }
            if let Some(under) = &self.under {
                if *under == lists(self.with, access) {
                    return Some(before);
                }
                self.under = None; // from now on by its name alone
            }
            if !self.is_in(allowed, access) {
                return None;
            }
        }
        Some(access.roles.role_for(&|list| self.is_in(list, access)))
    }

    fn new(with: With, name: &str, mut groups: Vec<String>, of: String) -> Self {
        groups.truncate(MAX_GROUPS);
        Self {
            with,
            name: name.to_owned(),
            groups,
            of,
            under: None,
        }
    }

    /// Whether `list` names it or one of its groups.
    fn is_in(&self, list: &[String], access: &Access) -> bool {
        match self.with {
            With::Local | With::Oidc => oidc::allowed(list, &self.name, &self.groups),
            With::Ldap => {
                let bind = access.ldap.bind_name(&self.name);
                ldap::allowed(list, &self.name, &bind, &self.groups)
            }
        }
    }
}

// =============================================================================
// Helpers
// =============================================================================

/// What tells one password of a local account from another: made from the
/// salted hash that is kept, which a new password replaces.
fn password_of(item: &Value) -> String {
    let part = |name: &str| item.get(name).and_then(Value::as_str).unwrap_or_default();
    digest(&[part("salt"), part("hash")])
}

/// Where names come from.
fn provider(with: With, access: &Access) -> String {
    match with {
        With::Local => String::new(),
        With::Oidc => access.oidc.issuer.trim_end_matches('/').to_owned(),
        With::Ldap => digest(&[access.ldap.url.trim(), &access.ldap.user_dn]),
    }
}

/// The lists that let an account in and give it its role.
fn lists(with: With, access: &Access) -> String {
    let allowed = match with {
        With::Local => String::new(),
        With::Oidc => access.oidc.allowed.join("\n"),
        With::Ldap => access.ldap.allowed.join("\n"),
    };
    let roles = &access.roles;
    digest(&[
        &allowed,
        &roles.admins.join("\n"),
        &roles.operators.join("\n"),
    ])
}

fn digest(parts: &[&str]) -> String {
    let mut sha = Sha256::new();
    for part in parts {
        sha.update(part.as_bytes());
        sha.update([0]);
    }
    hex::encode(&sha.finalize())
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use serde_json::json;

    use super::*;

    fn access() -> Access {
        let mut access = Access::default();
        access.local.on = true;
        access.oidc.on = true;
        access.oidc.name = "Authentik".into();
        access.oidc.issuer = "https://auth.example.com/".into();
        access.oidc.allowed = vec!["ana".into(), "group:family".into()];
        access.ldap.on = true;
        access.ldap.name = "Home".into();
        access.ldap.url = "ldaps://ldap.example.com".into();
        access.ldap.user_dn = "uid={user},dc=example".into();
        access.ldap.allowed = vec!["group:family".into()];
        access.roles.admins = vec!["ana".into(), "group:parents".into()];
        access
    }

    fn item(salt: &str, created: u64) -> Value {
        json!({ "hash": "aGFzaA", "salt": salt, "rounds": 1, "created": created })
    }

    #[test]
    fn a_local_account_goes_with_its_password() {
        let access = access();
        let (label, mut ana) = Account::local("ana", &item("one", 5));
        assert_eq!(label, "ana (Blueteeth account)");
        let mut now =
            |access: &Access, accounts: Accounts| ana.role_now(Role::ReadOnly, access, &accounts);
        let same = || Some(vec![("ana".to_owned(), item("one", 5))]);
        assert_eq!(now(&access, same()), Some(Role::Admin));
        assert_eq!(now(&access, None), Some(Role::ReadOnly), "as it was");
        let changed = Some(vec![("ana".to_owned(), item("two", 9))]);
        assert_eq!(now(&access, changed), None);
        assert_eq!(now(&access, Some(Vec::new())), None, "deleted");
        assert_eq!(now(&Access::default(), same()), None, "turned off");
    }

    #[test]
    fn a_providers_account_goes_with_the_lists() {
        let mut access = access();
        let none = Some(Vec::new());
        let groups = || vec!["family".to_owned()];
        let (_, mut ana) = Account::oidc("ana", groups(), &access);
        let (_, mut ben) = Account::oidc("ben", groups(), &access);
        let (_, mut eve) = Account::ldap("eve", vec!["cn=family,dc=example".into()], &access);
        for (who, role) in [
            (&mut ana, Role::Admin),
            (&mut ben, Role::ReadOnly),
            (&mut eve, Role::ReadOnly),
        ] {
            assert_eq!(who.role_now(Role::Admin, &access, &none), Some(role));
        }
        access.roles.admins = vec!["ben".into()];
        assert_eq!(
            ana.role_now(Role::Admin, &access, &none),
            Some(Role::ReadOnly)
        );
        assert_eq!(
            ben.role_now(Role::ReadOnly, &access, &none),
            Some(Role::Admin)
        );
        access.oidc.allowed = vec!["ana".into()];
        assert!(ana.role_now(Role::Admin, &access, &none).is_some());
        assert_eq!(ben.role_now(Role::Admin, &access, &none), None);
        // The same name from another provider is somebody else.
        access.oidc.issuer = "https://other.example.com".into();
        assert_eq!(ana.role_now(Role::Admin, &access, &none), None);
        access.ldap.on = false;
        assert_eq!(eve.role_now(Role::ReadOnly, &access, &none), None);
    }

    #[test]
    fn a_session_from_before_stays_unless_its_account_surely_went() {
        let mut access = access();
        let accounts = vec![("ana".to_owned(), item("one", 100))];
        let from = |label: &str, created, access: &Access| {
            Account::from_label(label, created, access, &accounts)
        };
        assert!(from("ana (Blueteeth account)", 100, &access).is_some());
        assert!(from("ana (Blueteeth account)", 99, &access).is_none());
        assert!(from("ben (Blueteeth account)", 100, &access).is_none());
        assert!(from("ana", 100, &access).is_none());
        // Its groups aren't known: as it was, until the lists change.
        let mut ben = from("ben via Authentik", 1, &access).unwrap();
        let none = Some(Vec::new());
        let role = ben.role_now(Role::Operator, &access, &none);
        assert_eq!(role, Some(Role::Operator));
        access.roles.admins = vec!["ana".into()];
        assert_eq!(ben.role_now(Role::Operator, &access, &none), None);
        access.oidc.allowed = vec!["ana".into()];
        access.ldap.on = false;
        assert!(from("ben via Authentik", 1, &access).is_none());
        assert!(from("ana via Its old name", 1, &access).is_some());
    }
}
