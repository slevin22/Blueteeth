//! Local sign-in accounts (`docs/sign-in.md`): user names and passwords
//! kept by Blueteeth, for other devices to sign in with, beside the code,
//! OpenID Connect and LDAP.
//!
//! Each account is a shared secret item, `secret/accounts/<user>`, so every
//! server of a cluster has the same accounts (and the secrets file keeps it
//! owner-only). It holds only a PBKDF2-HMAC-SHA256 hash of the password
//! (600 000 rounds, a random 16-byte salt), never the password; written
//! here over the `hmac` and `sha2` crates already used, so no new crate.
//! Checking a user that doesn't exist costs the same as a real one, so the
//! time a refusal takes doesn't tell which names exist.

use hmac::{Hmac, KeyInit, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use zeroize::Zeroizing;

use super::oidc::{b64url, from_b64url};

/// The shared items' prefix.
pub const PREFIX: &str = "secret/accounts/";
/// Where the sign-in page sends a user name and password (local accounts,
/// then LDAP).
pub const SIGN_IN: &str = "/api/v1/lan/password/sign-in";
/// Where the window manages them (this PC only).
pub const API: &str = "/api/v1/accounts";
/// Rounds for a new password (OWASP's figure for PBKDF2-HMAC-SHA256).
pub const ROUNDS: u32 = 600_000;
/// The fewest rounds a stored hash may say (a hand-edited file can't make
/// checking cheap).
const MIN_ROUNDS: u32 = 100_000;
/// The most, so a stored hash can't make a sign-in take minutes.
const MAX_ROUNDS: u32 = 5_000_000;
/// The shortest password.
pub const MIN_PASSWORD: usize = 8;
/// The longest password.
pub const MAX_PASSWORD: usize = 256;
/// At most this many accounts.
pub const MAX_ACCOUNTS: usize = 64;

/// A user name as kept: lower case. Letters, digits and `. _ - @`, 1 to 64.
#[must_use]
pub fn user_key(user: &str) -> Option<String> {
    let user = user.trim();
    ((1..=64).contains(&user.len())
        && user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'@')))
    .then(|| user.to_ascii_lowercase())
}

/// Why a password can't be used, if it can't.
#[must_use]
pub fn password_problem(password: &str) -> Option<&'static str> {
    let chars = password.chars().count();
    if chars < MIN_PASSWORD {
        Some("A password needs at least 8 characters.")
    } else if password.len() > MAX_PASSWORD {
        Some("A password can be at most 256 bytes.")
    } else {
        None
    }
}

/// PBKDF2-HMAC-SHA256 (RFC 8018), one 32-byte block.
#[must_use]
pub fn pbkdf2(password: &[u8], salt: &[u8], rounds: u32) -> Zeroizing<[u8; 32]> {
    let mut out = Zeroizing::new([0u8; 32]);
    let Ok(prf) = <Hmac<Sha256> as KeyInit>::new_from_slice(password) else {
        return out; // HMAC takes keys of any length
    };
    let mut first = prf.clone();
    first.update(salt);
    first.update(&1u32.to_be_bytes());
    let mut u: [u8; 32] = first.finalize().into_bytes().into();
    out.copy_from_slice(&u);
    for _ in 1..rounds {
        let mut next = prf.clone();
        next.update(&u);
        u = next.finalize().into_bytes().into();
        for (o, b) in out.iter_mut().zip(u) {
            *o ^= b;
        }
    }
    zeroize::Zeroize::zeroize(&mut u);
    out
}

/// A new account's item for `password`: `{hash, salt, rounds, created}`.
/// `None` only without randomness.
#[must_use]
pub fn make(password: &str, created_s: u64) -> Option<Value> {
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).ok()?;
    let hash = pbkdf2(password.as_bytes(), &salt, ROUNDS);
    Some(json!({
        "hash": b64url(&*hash),
        "salt": b64url(&salt),
        "rounds": ROUNDS,
        "created": created_s,
    }))
}

/// Whether `password` is the one `item` was made from. With no `item`
/// (no such user) the same work is done, and the answer is no.
#[must_use]
pub fn check(item: Option<&Value>, password: &str) -> bool {
    let read = |item: &Value| {
        let hash = from_b64url(item.get("hash")?.as_str()?)?;
        let salt = from_b64url(item.get("salt")?.as_str()?)?;
        let rounds = u32::try_from(item.get("rounds")?.as_u64()?).ok()?;
        ((MIN_ROUNDS..=MAX_ROUNDS).contains(&rounds) && hash.len() == 32)
            .then_some((hash, salt, rounds))
    };
    let Some((hash, salt, rounds)) = item.and_then(read) else {
        let _ = pbkdf2(password.as_bytes(), b"no such user....", ROUNDS);
        return false;
    };
    let got = pbkdf2(password.as_bytes(), &salt, rounds);
    // Constant time: every byte is looked at.
    got.iter().zip(&hash).fold(0u8, |d, (a, b)| d | (a ^ b)) == 0
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn pbkdf2_matches_rfc_7914() {
        // RFC 7914 §11, PBKDF2-HMAC-SHA256 ("passwd", "salt", 1), first block.
        assert_eq!(
            hex(&*pbkdf2(b"passwd", b"salt", 1)),
            "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc"
        );
        // ("Password", "NaCl", 80000), first block.
        assert_eq!(
            hex(&*pbkdf2(b"Password", b"NaCl", 80_000)),
            "4ddcd8f60b98be21830cee5ef22701f9641a4418d04c0414aeff08876b34ab56"
        );
    }

    #[test]
    fn a_password_checks_against_its_own_item_only() {
        let item = make("correct horse", 1).unwrap();
        assert_eq!(item["rounds"], ROUNDS);
        assert!(!item.to_string().contains("correct horse"));
        assert!(check(Some(&item), "correct horse"));
        assert!(!check(Some(&item), "correct hors"));
        assert!(!check(None, "correct horse"), "no such user");
        let mut cheap = item.clone();
        cheap["rounds"] = json!(1);
        assert!(!check(Some(&cheap), "correct horse"), "too few rounds");
        let other = make("correct horse", 1).unwrap();
        assert_ne!(item["salt"], other["salt"]);
        assert_ne!(item["hash"], other["hash"]);
    }

    #[test]
    fn names_and_passwords_are_checked() {
        assert_eq!(user_key(" Ana.B "), Some("ana.b".into()));
        assert!(user_key("").is_none());
        assert!(user_key("a b").is_none());
        assert!(user_key("a/b").is_none());
        assert!(user_key(&"a".repeat(65)).is_none());
        assert!(password_problem("1234567").is_some());
        assert!(password_problem("12345678").is_none());
        assert!(password_problem(&"x".repeat(257)).is_some());
    }
}
