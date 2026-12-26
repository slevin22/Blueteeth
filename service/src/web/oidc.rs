//! Signing in other devices with an OpenID Connect account
//! (`docs/sign-in.md`): the authorization code flow with PKCE (`S256`), as a
//! public client (no client secret).
//!
//! `GET /api/v1/lan/oidc/start` (network only, before a session) sends the
//! browser to the provider with a fresh `state`, `nonce` and PKCE verifier,
//! kept here 10 minutes and used once. The browser keeps the `state` too, in
//! a cookie ([`state_cookie`]): only the one that started a sign-in ends it,
//! so nobody can sign another in as themselves with a link of their own.
//! The provider sends it back to
//! `GET /api/v1/lan/oidc/back?code=…&state=…`; the service exchanges the code
//! at the token endpoint itself, over HTTPS with the system's trusted
//! certificates, so the ID token comes straight from the provider (OIDC
//! Core §3.1.3.7: TLS stands in for the token's signature). Its `iss`,
//! `aud`, `azp`, `exp`, `iat` and `nonce` are checked, and the account must
//! be in `access.oidc.allowed` (empty lets nobody in). The account is the
//! verified `email`, else `preferred_username`, else `sub`; neither of the
//! last two is taken if it has an `@`, so no one passes as an address the
//! provider hasn't verified.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::settings::SettingsError;

/// Where the browser starts an account sign-in.
pub const START: &str = "/api/v1/lan/oidc/start";
/// Where the provider sends it back.
pub const BACK: &str = "/api/v1/lan/oidc/back";
/// The cookie that holds a started sign-in's `state`.
const STATE_COOKIE: &str = "__Host-blueteeth-oidc";
/// How long a started sign-in may take.
const PENDING_FOR: Duration = Duration::from_secs(600);
/// At most this many started sign-ins at once.
const MAX_PENDING: usize = 32;
/// Leeway for the provider's clock (`iat`, `exp`).
const LEEWAY_S: u64 = 300;
/// At most this many entries in `allowed`.
const MAX_ALLOWED: usize = 64;
/// The longest text field.
const MAX_TEXT: usize = 512;
/// The most read from the provider.
const MAX_ANSWER: u64 = 256 * 1024;
/// Why an account named only by an unverified e-mail address isn't let in
/// (shown on the sign-in page, without the full stop).
pub const UNVERIFIED_EMAIL: &str = "the provider doesn't mark your e-mail address as verified, \
     so it can't be used as your account. In the provider, send \"email_verified\": true for \
     verified addresses (in Authentik: a property mapping (scope mapping) for the \"email\" scope \
     that returns \"email_verified\": True)";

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

/// The provider's endpoints, from its discovery document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovery {
    /// Its issuer, exactly as the ID token must name it.
    pub issuer: String,
    /// Where the browser goes.
    pub authorization_endpoint: String,
    /// Where the code is exchanged.
    pub token_endpoint: String,
}

/// The discovery document's URL for `issuer`.
#[must_use]
pub fn discovery_url(issuer: &str) -> String {
    format!(
        "{}/.well-known/openid-configuration",
        issuer.trim_end_matches('/')
    )
}

/// Reads a discovery document for `issuer`.
///
/// # Errors
/// Why it can't be used, as a sentence.
pub fn parse_discovery(issuer: &str, body: &str) -> Result<Discovery, String> {
    let doc: Value =
        serde_json::from_str(body).map_err(|_| "the provider's answer isn't JSON".to_owned())?;
    let text = |name: &str| doc.get(name).and_then(Value::as_str).map(str::to_owned);
    let found = text("issuer").ok_or("the provider names no issuer")?;
    if found.trim_end_matches('/') != issuer.trim_end_matches('/') {
        return Err(format!(
            "the provider calls itself {found}, not {issuer}: check the issuer"
        ));
    }
    let authorization_endpoint = text("authorization_endpoint")
        .filter(|u| https_url(u))
        .ok_or("the provider has no https authorization endpoint")?;
    let token_endpoint = text("token_endpoint")
        .filter(|u| https_url(u))
        .ok_or("the provider has no https token endpoint")?;
    let methods = doc.get("code_challenge_methods_supported");
    if methods.is_some_and(|m| {
        !m.as_array()
            .is_some_and(|a| a.iter().any(|v| v.as_str() == Some("S256")))
    }) {
        return Err("the provider doesn't offer PKCE with S256".into());
    }
    Ok(Discovery {
        issuer: found,
        authorization_endpoint,
        token_endpoint,
    })
}

/// A started sign-in, kept until the provider sends the browser back.
#[derive(Debug, Clone)]
pub struct Pending {
    /// The provider's endpoints when it started.
    pub discovery: Discovery,
    /// Sent to the provider; must come back in the ID token.
    pub nonce: String,
    /// The PKCE verifier.
    pub verifier: String,
    /// Where the provider sends the browser back.
    pub redirect: String,
    until: Instant,
}

/// The started sign-ins, by `state`.
#[derive(Debug, Default)]
pub struct Oidc {
    pending: Mutex<HashMap<String, Pending>>,
}

impl Oidc {
    fn pending(&self) -> MutexGuard<'_, HashMap<String, Pending>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts a sign-in: where to send the browser, and its `state`.
    ///
    /// # Errors
    /// Why not, as a sentence (no randomness, too many at once).
    pub fn start(
        &self,
        settings: &OidcSettings,
        discovery: Discovery,
        redirect: &str,
        groups: bool,
        now: Instant,
    ) -> Result<(String, String), String> {
        let (Some(state), Some(nonce), Some(verifier)) =
            (random_b64(24), random_b64(24), random_b64(48))
        else {
            return Err("no randomness".into());
        };
        let url = authorize_url(
            &discovery,
            &settings.client_id,
            redirect,
            &state,
            &nonce,
            &challenge(&verifier),
            groups
                || settings
                    .allowed
                    .iter()
                    .any(|a| a.trim().starts_with("group:")),
        );
        let mut pending = self.pending();
        pending.retain(|_, p| p.until > now);
        if pending.len() >= MAX_PENDING {
            return Err("Too many sign-ins at once; try again in a few minutes".into());
        }
        pending.insert(
            state.clone(),
            Pending {
                discovery,
                nonce,
                verifier,
                redirect: redirect.to_owned(),
                until: now + PENDING_FOR,
            },
        );
        Ok((url, state))
    }

    /// Takes the sign-in `state` names (once), if it is current.
    #[must_use]
    pub fn take(&self, state: &str, now: Instant) -> Option<Pending> {
        self.pending().remove(state).filter(|p| p.until > now)
    }
}

/// `Set-Cookie` for a started sign-in. `Lax`, as the browser comes back from
/// the provider's site; the session's own cookie is `Strict`.
#[must_use]
pub fn state_cookie(state: &str) -> String {
    let age = PENDING_FOR.as_secs();
    format!("{STATE_COOKIE}={state}; Secure; HttpOnly; SameSite=Lax; Path=/; Max-Age={age}")
}

/// `Set-Cookie` that ends it.
#[must_use]
pub fn cleared_state_cookie() -> String {
    format!("{STATE_COOKIE}=; Secure; HttpOnly; SameSite=Lax; Path=/; Max-Age=0")
}

/// Whether a request's `Cookie` header(s) say its browser started the
/// sign-in `state` names.
#[must_use]
pub fn started_here(cookies: &[&str], state: &str) -> bool {
    !state.is_empty()
        && cookies
            .iter()
            .flat_map(|header| header.split(';'))
            .filter_map(|pair| pair.trim().split_once('='))
            .any(|(name, value)| name == STATE_COOKIE && value == state)
}

/// The PKCE `S256` challenge for `verifier`.
#[must_use]
pub fn challenge(verifier: &str) -> String {
    use sha2::{Digest, Sha256};
    b64url(&Sha256::digest(verifier.as_bytes()))
}

/// The provider's sign-in page for this sign-in.
#[must_use]
pub fn authorize_url(
    discovery: &Discovery,
    client_id: &str,
    redirect: &str,
    state: &str,
    nonce: &str,
    challenge: &str,
    groups: bool,
) -> String {
    let join = if discovery.authorization_endpoint.contains('?') {
        '&'
    } else {
        '?'
    };
    let query = form(&[
        ("response_type", "code"),
        ("client_id", client_id),
        ("redirect_uri", redirect),
        // `groups` only when groups are named: some providers refuse a
        // scope they don't know.
        (
            "scope",
            if groups {
                "openid email profile groups"
            } else {
                "openid email profile"
            },
        ),
        ("state", state),
        ("nonce", nonce),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
    ]);
    format!("{}{join}{query}", discovery.authorization_endpoint)
}

/// The token request's body.
#[must_use]
pub fn token_body(client_id: &str, code: &str, pending: &Pending) -> String {
    form(&[
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", &pending.redirect),
        ("client_id", client_id),
        ("code_verifier", &pending.verifier),
    ])
}

/// Who an ID token names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedIn {
    /// The account: the verified e-mail address, else a name without `@`.
    pub account: String,
    /// Its groups.
    pub groups: Vec<String>,
    /// The token's e-mail address if the provider doesn't mark it verified;
    /// never the account.
    pub unverified_email: Option<String>,
}

impl SignedIn {
    /// Whether `list` doesn't let this account in but does name its
    /// unverified e-mail address: the provider's setup is what's wrong.
    #[must_use]
    pub fn only_unverified_is_allowed(&self, list: &[String]) -> bool {
        !allowed(list, &self.account, &self.groups)
            && self
                .unverified_email
                .as_deref()
                .is_some_and(|email| allowed(list, email, &[]))
    }
}

/// Who signed in, from the token endpoint's answer, after the ID token's
/// checks.
///
/// # Errors
/// Why the sign-in is refused, as a sentence.
pub fn account_from(
    answer: &str,
    client_id: &str,
    pending: &Pending,
    now_s: u64,
) -> Result<SignedIn, String> {
    let refused = |why: &str| Err(why.to_owned());
    let answer: Value = serde_json::from_str(answer)
        .map_err(|_| "the provider's token answer isn't JSON".to_owned())?;
    let Some(token) = answer.get("id_token").and_then(Value::as_str) else {
        return refused("the provider sent no ID token");
    };
    let mut parts = token.split('.');
    let (Some(_), Some(payload), Some(_), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return refused("the ID token isn't a JWT");
    };
    let claims: Value = from_b64url(payload)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or("the ID token can't be read")?;
    let text = |name: &str| claims.get(name).and_then(Value::as_str);
    if text("iss").map(|i| i.trim_end_matches('/'))
        != Some(pending.discovery.issuer.trim_end_matches('/'))
    {
        return refused("the ID token is from another issuer");
    }
    let audiences: Vec<&str> = match claims.get("aud") {
        Some(Value::String(a)) => vec![a.as_str()],
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    if !audiences.contains(&client_id) {
        return refused("the ID token is for another client");
    }
    if audiences.len() > 1 && text("azp") != Some(client_id) {
        return refused("the ID token is for another client");
    }
    let number = |name: &str| claims.get(name).and_then(Value::as_u64);
    if number("exp").is_none_or(|exp| exp + LEEWAY_S < now_s) {
        return refused("the ID token has expired");
    }
    if number("iat").is_some_and(|iat| iat > now_s + LEEWAY_S) {
        return refused("the ID token was made in the future: check the clocks");
    }
    if text("nonce") != Some(pending.nonce.as_str()) {
        return refused("the ID token is for another sign-in");
    }
    let verified = claims.get("email_verified").and_then(Value::as_bool) == Some(true);
    let usable =
        |a: &&str| !a.is_empty() && a.len() <= MAX_TEXT && !a.chars().any(char::is_control);
    let email = text("email").filter(usable);
    // A name with an `@` would pass for an e-mail address.
    let name = |claim| text(claim).filter(usable).filter(|a| !a.contains('@'));
    let unverified_email = email.filter(|_| !verified).map(str::to_owned);
    let Some(account) = email
        .filter(|_| verified)
        .or_else(|| name("preferred_username"))
        .or_else(|| name("sub"))
    else {
        return refused(if unverified_email.is_some() {
            UNVERIFIED_EMAIL
        } else {
            "the ID token names no account"
        });
    };
    let account = account.to_owned();
    let groups = claims
        .get("groups")
        .and_then(Value::as_array)
        .map(|g| {
            g.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Ok(SignedIn {
        account,
        groups,
        unverified_email,
    })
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

/// The provider's discovery document, fetched now (no redirects).
///
/// # Errors
/// Why not, as a sentence.
pub fn fetch_discovery(issuer: &str) -> Result<Discovery, String> {
    let agent = crate::updates::https_agent(0)?;
    let mut answer = agent
        .get(&discovery_url(issuer))
        .call()
        .map_err(|e| format!("can't reach the provider: {e}"))?;
    let body = answer
        .body_mut()
        .with_config()
        .limit(MAX_ANSWER)
        .read_to_string()
        .map_err(|e| format!("can't read the provider's answer: {e}"))?;
    parse_discovery(issuer, &body)
}

/// Why a code wasn't exchanged (each a sentence).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExchangeError {
    /// The provider turned the code down.
    Refused(String),
    /// The provider couldn't be asked, or didn't answer as it should.
    Failed(String),
}

impl ExchangeError {
    fn from_send(e: &ureq::Error) -> Self {
        match e {
            ureq::Error::StatusCode(400..=499) => {
                Self::Refused(format!("the provider refused the sign-in: {e}"))
            }
            _ => Self::Failed(format!("the provider didn't answer: {e}")),
        }
    }
}

/// Exchanges `code` at the token endpoint: its answer.
///
/// # Errors
/// See [`ExchangeError`].
pub fn exchange(client_id: &str, code: &str, pending: &Pending) -> Result<String, ExchangeError> {
    let agent = crate::updates::https_agent(0).map_err(ExchangeError::Failed)?;
    let mut answer = agent
        .post(&pending.discovery.token_endpoint)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .send(token_body(client_id, code, pending))
        .map_err(|e| ExchangeError::from_send(&e))?;
    answer
        .body_mut()
        .with_config()
        .limit(MAX_ANSWER)
        .read_to_string()
        .map_err(|e| ExchangeError::Failed(format!("can't read the provider's answer: {e}")))
}

/// The value of `name` in a URL's query, decoded.
#[must_use]
pub fn query_value(url: &str, name: &str) -> Option<String> {
    let (_, query) = url.split_once('?')?;
    query
        .split('&')
        .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
        .and_then(decode)
}

// =============================================================================
// Helpers
// =============================================================================

fn https_url(url: &str) -> bool {
    url.strip_prefix("https://")
        .is_some_and(|rest| !rest.is_empty() && !rest.starts_with('/'))
}

/// `name=value&…`, percent-encoded (application/x-www-form-urlencoded,
/// spaces as `%20`).
fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(n, v)| format!("{}={}", encode(n), encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Percent-encodes all but the unreserved characters.
#[must_use]
pub fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Decodes a percent-encoded query value (`+` is a space).
#[must_use]
pub fn decode(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        match b {
            b'+' => out.push(b' '),
            b'%' => {
                let hi = char::from(bytes.next()?).to_digit(16)?;
                let lo = char::from(bytes.next()?).to_digit(16)?;
                out.push(u8::try_from(hi * 16 + lo).ok()?);
            }
            _ => out.push(b),
        }
    }
    String::from_utf8(out).ok()
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Base64url without padding.
#[must_use]
pub fn b64url(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..=chunk.len() {
            let index = usize::try_from((n >> (18 - 6 * i)) & 63).unwrap_or(0);
            out.push(char::from(B64[index]));
        }
    }
    out
}

/// Decodes base64url (padding allowed, not needed).
#[must_use]
pub fn from_b64url(text: &str) -> Option<Vec<u8>> {
    let text = text.trim_end_matches('=');
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut n: u32 = 0;
    let mut bits = 0;
    for c in text.bytes() {
        let value = B64.iter().position(|b| *b == c)?;
        n = (n << 6) | u32::try_from(value).ok()?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((n >> bits) & 0xFF).ok()?);
        }
    }
    Some(out)
}

fn random_b64(len: usize) -> Option<String> {
    let mut bytes = vec![0u8; len];
    getrandom::fill(&mut bytes).ok()?;
    Some(b64url(&bytes))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use serde_json::json;

    fn discovery() -> Discovery {
        Discovery {
            issuer: "https://auth.example.com/o/bt/".into(),
            authorization_endpoint: "https://auth.example.com/authorize".into(),
            token_endpoint: "https://auth.example.com/token".into(),
        }
    }

    fn pending() -> Pending {
        Pending {
            discovery: discovery(),
            nonce: "n-1".into(),
            verifier: "v".into(),
            redirect: "https://desk:47801/api/v1/lan/oidc/back".into(),
            until: Instant::now() + PENDING_FOR,
        }
    }

    fn answer(claims: &Value) -> String {
        let token = format!(
            "{}.{}.sig",
            b64url(br#"{"alg":"RS256"}"#),
            b64url(claims.to_string().as_bytes())
        );
        json!({ "id_token": token, "access_token": "x" }).to_string()
    }

    fn claims() -> Value {
        json!({
            "iss": "https://auth.example.com/o/bt/",
            "aud": "blueteeth",
            "exp": 2_000,
            "iat": 1_000,
            "nonce": "n-1",
            "email": "ANA@example.com",
            "email_verified": true,
            "groups": ["family"],
        })
    }

    #[test]
    fn only_a_providers_no_counts_as_a_refusal() {
        for status in [400, 401, 403] {
            let e = ExchangeError::from_send(&ureq::Error::StatusCode(status));
            assert!(matches!(e, ExchangeError::Refused(_)), "{status}");
        }
        for e in [
            ureq::Error::StatusCode(502),
            ureq::Error::HostNotFound,
            ureq::Error::ConnectionFailed,
        ] {
            let e = ExchangeError::from_send(&e);
            assert!(matches!(e, ExchangeError::Failed(_)), "{e:?}");
        }
    }

    #[test]
    fn base64url_and_pkce_match_the_rfcs() {
        assert_eq!(b64url(b""), "");
        assert_eq!(b64url(b"f"), "Zg");
        assert_eq!(b64url(b"fo"), "Zm8");
        assert_eq!(b64url(b"foo"), "Zm9v");
        assert_eq!(b64url(&[0xFB, 0xFF]), "-_8");
        assert_eq!(from_b64url("Zm9vYg").unwrap(), b"foob");
        assert_eq!(from_b64url("Zm9vYg==").unwrap(), b"foob");
        assert!(from_b64url("a+b").is_none());
        // RFC 7636 appendix B.
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert_eq!(encode("a b/c?"), "a%20b%2Fc%3F");
        assert_eq!(decode("a+b%2Fc").unwrap(), "a b/c");
        assert!(decode("%zz").is_none());
    }

    #[test]
    fn the_discovery_document_must_name_the_issuer_and_https_endpoints() {
        let doc = json!({
            "issuer": "https://auth.example.com/o/bt/",
            "authorization_endpoint": "https://auth.example.com/authorize",
            "token_endpoint": "https://auth.example.com/token",
            "code_challenge_methods_supported": ["plain", "S256"],
        });
        let found = parse_discovery("https://auth.example.com/o/bt", &doc.to_string()).unwrap();
        assert_eq!(found, discovery());
        let mut other = doc.clone();
        other["issuer"] = json!("https://evil.example.com/");
        assert!(parse_discovery("https://auth.example.com/o/bt/", &other.to_string()).is_err());
        let mut plain = doc.clone();
        plain["token_endpoint"] = json!("http://auth.example.com/token");
        assert!(parse_discovery("https://auth.example.com/o/bt/", &plain.to_string()).is_err());
        let mut no_pkce = doc;
        no_pkce["code_challenge_methods_supported"] = json!(["plain"]);
        assert!(parse_discovery("https://auth.example.com/o/bt/", &no_pkce.to_string()).is_err());
        assert_eq!(
            discovery_url("https://auth.example.com/o/bt/"),
            "https://auth.example.com/o/bt/.well-known/openid-configuration"
        );
    }

    #[test]
    fn a_sign_in_is_started_once_and_taken_once() {
        let oidc = Oidc::default();
        let now = Instant::now();
        let settings = OidcSettings {
            client_id: "blueteeth".into(),
            ..OidcSettings::default()
        };
        let (url, given) = oidc
            .start(&settings, discovery(), &pending().redirect, false, now)
            .unwrap();
        assert!(url.starts_with("https://auth.example.com/authorize?response_type=code&client_id=blueteeth&redirect_uri=https%3A%2F%2Fdesk%3A47801%2F"));
        assert!(url.contains("&code_challenge_method=S256"));
        let state = url
            .split('&')
            .find_map(|p| p.strip_prefix("state="))
            .unwrap();
        assert_eq!(state, given);
        // Only the browser it was started in has the cookie.
        let cookie = state_cookie(state);
        let cookie = cookie.split(';').next().unwrap();
        assert!(started_here(&["theme=dark", cookie], state));
        assert!(!started_here(&[cookie], "other"));
        assert!(!started_here(&["theme=dark"], state));
        assert!(!started_here(&["__Host-blueteeth-oidc="], ""));
        assert!(oidc.take("other", now).is_none());
        let taken = oidc.take(state, now).unwrap();
        assert_eq!(
            challenge(&taken.verifier),
            url.split('&')
                .find_map(|p| p.strip_prefix("code_challenge="))
                .unwrap()
        );
        assert!(oidc.take(state, now).is_none(), "once");
        let (url, _) = oidc
            .start(&settings, discovery(), &pending().redirect, false, now)
            .unwrap();
        let state = url
            .split('&')
            .find_map(|p| p.strip_prefix("state="))
            .unwrap();
        assert!(oidc.take(state, now + PENDING_FOR).is_none(), "too late");
        let body = token_body("blueteeth", "c/1", &taken);
        assert!(body.contains("code=c%2F1&") && body.contains("&code_verifier="));
    }

    #[test]
    fn the_id_token_is_checked_before_anyone_signs_in() {
        let p = pending();
        let ok = account_from(&answer(&claims()), "blueteeth", &p, 1_500).unwrap();
        assert_eq!(
            ok,
            SignedIn {
                account: "ANA@example.com".to_owned(),
                groups: vec!["family".to_owned()],
                unverified_email: None,
            }
        );
        for (field, value, why) in [
            ("iss", json!("https://evil.example.com/"), "another issuer"),
            ("aud", json!("other"), "another client"),
            ("aud", json!(["blueteeth", "other"]), "another client"),
            ("nonce", json!("n-2"), "another sign-in"),
            ("exp", json!(1_000), "expired"),
            ("iat", json!(9_000), "future"),
        ] {
            let mut c = claims();
            c[field] = value;
            let refused = account_from(&answer(&c), "blueteeth", &p, 1_500).unwrap_err();
            assert!(refused.contains(why), "{field}: {refused}");
        }
        assert!(account_from("{}", "blueteeth", &p, 1_500).is_err());
        assert!(account_from(r#"{"id_token":"a.b"}"#, "blueteeth", &p, 1_500).is_err());
    }

    fn signed(claims: &Value) -> Result<SignedIn, String> {
        account_from(&answer(claims), "blueteeth", &pending(), 1_500)
    }

    #[test]
    fn an_unverified_address_is_never_the_account() {
        let listed = ["ana@example.com".to_owned()];
        let mut c = claims();
        c["email_verified"] = json!(false);
        c["preferred_username"] = json!("alice");
        let who = signed(&c).unwrap();
        assert_eq!(who.account, "alice");
        assert!(who.only_unverified_is_allowed(&listed), "to be explained");
        assert!(!who.only_unverified_is_allowed(&["alice".into()]));
        assert!(!who.only_unverified_is_allowed(&["group:family".into()]));
        assert!(!who.only_unverified_is_allowed(&["bo@example.com".into()]));
        // Missing counts as not verified (Authentik's default).
        c.as_object_mut().unwrap().remove("email_verified");
        assert_eq!(signed(&c).unwrap().account, "alice");
        // Nothing else to go by: say what's wrong.
        c.as_object_mut().unwrap().remove("preferred_username");
        let why = signed(&c).unwrap_err();
        assert_eq!(why, UNVERIFIED_EMAIL);
        assert!(why.contains("verified") && why.contains("\"email_verified\": True"));
    }

    #[test]
    fn a_name_with_an_at_sign_is_not_an_account() {
        let mut c = claims();
        c.as_object_mut().unwrap().remove("email");
        c["preferred_username"] = json!("owner@example.com");
        assert!(signed(&c).unwrap_err().contains("names no account"));
        c["sub"] = json!("1234");
        assert_eq!(signed(&c).unwrap().account, "1234");
        c["sub"] = json!("owner@example.com");
        assert!(signed(&c).is_err());
    }

    #[test]
    fn nobody_is_let_in_unless_named() {
        let groups = vec!["family".to_owned()];
        assert!(!allowed(&[], "ana@example.com", &groups));
        assert!(allowed(&["ANA@example.com".into()], "ana@example.com", &[]));
        assert!(allowed(&["group:family".into()], "bo@example.com", &groups));
        assert!(!allowed(
            &["group:admins".into()],
            "bo@example.com",
            &groups
        ));
        assert!(!allowed(&["family".into()], "bo@example.com", &groups));
    }

    #[test]
    fn settings_need_https_and_a_client_before_they_go_on() {
        let mut s = OidcSettings::default();
        assert!(s.check().is_ok());
        s.on = true;
        assert!(s.check().is_err());
        s.issuer = "http://auth.example.com".into();
        s.client_id = "blueteeth".into();
        assert!(s.check().is_err());
        s.issuer = "https://auth.example.com".into();
        assert!(s.check().is_ok());
        s.allowed = vec![" ".into()];
        assert!(s.check().is_err());
        assert_eq!(s.label(), "Sign in with your account");
    }
}
