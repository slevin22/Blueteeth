//! Looking for new versions of Blueteeth itself (docs/releases.md).
//!
//! While `general.check_updates` is on, the service fetches a small JSON manifest over HTTPS once a day, from
//! `advanced.update_url` or, if that's empty, [`DEFAULT_URL`] ([`Checker`]):
//!
//! ```json
//! {"version": "0.2.0", "notes_url": "https://…", "service_sha256": "<64 hex>",
//!  "firmware_version": "0.11.15", "signature": "<128 hex>"}
//! ```
//!
//! It counts only if `signature` is ECDSA P-256 (r‖s, hex) by the release
//! key over [`canonical`] of the other fields, the same key type and key as
//! firmware ([`crate::signing`]): the public key the build embeds
//! (`firmware/signing/firmware-signing.pub`), or this PC's own
//! (`firmware-signing.key` in its signing folder), if it has one. A newer version
//! is then shown in the window and in the state (`update`), where the tray
//! notices it. Nothing is ever downloaded or run.
//!
//! `blueteeth-service --sign-release-manifest <file>` signs a manifest with
//! this PC's private key ([`sign_manifest`]).

// =============================================================================
// Imports
// =============================================================================

use std::cmp::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use p256::ecdsa::signature::Verifier;
use p256::ecdsa::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::signing::{self, SigningKey};

// =============================================================================
// Constants
// =============================================================================

/// What starts every signed release message, kept byte-for-byte from the project's old name (docs/rename.md): it is
/// protocol, not branding: manifests already
/// signed, and older versions checking new ones, depend on it.
pub const MESSAGE_TAG: &str = "roamba-release-v1";

/// Where Blueteeth's own releases are, used while `advanced.update_url` is
/// empty. GitHub answers 404 while the repository is private; the check
/// then just tries again later.
pub const DEFAULT_URL: &str =
    "https://github.com/slevin22/Blueteeth/releases/latest/download/release-manifest.json";

/// How often a manifest is fetched while checking is on.
pub const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// After a failed fetch, how long until the next try; twice as long after
/// each failure in a row, up to [`CHECK_EVERY`].
pub const RETRY_AFTER: Duration = Duration::from_secs(60 * 60);

/// Largest manifest read.
pub const MAX_MANIFEST: u64 = 64 * 1024;

/// Longest update address.
pub const MAX_URL: usize = 2048;

/// This service's version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The release public key the build embeds: the firmware's.
const EMBEDDED_KEY: &str = include_str!("../../firmware/signing/firmware-signing.pub");

// =============================================================================
// Types
// =============================================================================

/// A release manifest as fetched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// The new version, `MAJOR.MINOR.PATCH`.
    pub version: String,
    /// Its release notes, an `https://` address.
    pub notes_url: String,
    /// SHA-256 of the new `blueteeth-service` program, hex.
    pub service_sha256: String,
    /// The node firmware it ships, `MAJOR.MINOR.PATCH`.
    pub firmware_version: String,
    /// ECDSA P-256 `r‖s` over [`canonical`], hex (128 digits).
    #[serde(default)]
    pub signature: String,
}

/// Why a manifest was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
    /// Not JSON of the right shape.
    #[error("not a release manifest: {0}")]
    Shape(String),
    /// A field isn't what it must be.
    #[error("{0}")]
    Field(String),
    /// The signature isn't by a release key.
    #[error("its signature isn't by the Blueteeth release key")]
    Signature,
}

/// What the last check found, for the state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    /// A newer, verified release, if there is one.
    pub available: Option<Manifest>,
    /// When a manifest was last fetched and verified.
    pub checked: Option<SystemTime>,
    /// Why the last check failed, if it did.
    pub error: Option<String>,
}

/// The once-a-day check and what it found.
pub struct Checker {
    keys: Vec<[u8; 65]>,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    status: Status,
    /// The address last tried, when, and whether it worked.
    last: Option<(String, Instant, bool)>,
    /// Failures in a row.
    failures: u32,
}

// =============================================================================
// Public API: manifests
// =============================================================================

/// The signed message for a manifest: the tag and each field on its own
/// line, in this order, each line ending `\n`:
///
/// ```text
/// roamba-release-v1
/// version=<version>
/// notes_url=<notes_url>
/// service_sha256=<service_sha256, lowercase>
/// firmware_version=<firmware_version>
/// ```
#[must_use]
pub fn canonical(manifest: &Manifest) -> String {
    format!(
        "{MESSAGE_TAG}\nversion={}\nnotes_url={}\nservice_sha256={}\nfirmware_version={}\n",
        manifest.version,
        manifest.notes_url,
        manifest.service_sha256.to_ascii_lowercase(),
        manifest.firmware_version
    )
}

/// Parses `text` and checks its fields and signature against `keys`.
///
/// # Errors
/// [`ManifestError`]: why it doesn't count.
pub fn verify(text: &str, keys: &[[u8; 65]]) -> Result<Manifest, ManifestError> {
    let manifest: Manifest =
        serde_json::from_str(text).map_err(|e| ManifestError::Shape(e.to_string()))?;
    check_fields(&manifest)?;
    let signature = hex(&manifest.signature)
        .and_then(|b| Signature::from_slice(&b).ok())
        .ok_or(ManifestError::Signature)?;
    let message = canonical(&manifest);
    let ok = keys.iter().any(|key| {
        VerifyingKey::from_sec1_bytes(key)
            .is_ok_and(|k| k.verify(message.as_bytes(), &signature).is_ok())
    });
    if ok {
        Ok(manifest)
    } else {
        Err(ManifestError::Signature)
    }
}

/// `text` (a manifest without a signature, or with an old one) signed with
/// `key`: the manifest with its `signature` set.
///
/// # Errors
/// [`ManifestError`] if it isn't a manifest or a field is wrong.
pub fn sign_manifest(text: &str, key: &SigningKey) -> Result<Manifest, ManifestError> {
    let mut manifest: Manifest =
        serde_json::from_str(text).map_err(|e| ManifestError::Shape(e.to_string()))?;
    manifest.service_sha256 = manifest.service_sha256.to_ascii_lowercase();
    check_fields(&manifest)?;
    let signature = key.sign_bytes(canonical(&manifest).as_bytes());
    manifest.signature = signature.iter().map(|b| format!("{b:02x}")).collect();
    Ok(manifest)
}

/// `MAJOR.MINOR.PATCH` as numbers.
#[must_use]
pub fn parse_version(text: &str) -> Option<[u32; 3]> {
    let mut parts = text.split('.');
    let mut out = [0u32; 3];
    for slot in &mut out {
        let part = parts.next()?;
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) || part.len() > 9 {
            return None;
        }
        *slot = part.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}

/// Whether `version` is newer than `current` (both `MAJOR.MINOR.PATCH`;
/// anything else is never newer).
#[must_use]
pub fn newer(version: &str, current: &str) -> bool {
    match (parse_version(version), parse_version(current)) {
        (Some(a), Some(b)) => a.cmp(&b) == Ordering::Greater,
        _ => false,
    }
}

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

/// The address to look at for the `advanced.update_url` setting: that, or
/// [`DEFAULT_URL`] if it's empty.
#[must_use]
pub fn address(setting: &str) -> &str {
    if setting.is_empty() {
        DEFAULT_URL
    } else {
        setting
    }
}

/// The release keys: the one the build embeds and this PC's own release key, those
/// that parse.
#[must_use]
pub fn release_keys() -> Vec<[u8; 65]> {
    let mut keys: Vec<[u8; 65]> = signing::parse_public(EMBEDDED_KEY).into_iter().collect();
    if let Some(own) = signing::default_dir().and_then(|dir| signing::release_public_key(&dir)) {
        if !keys.contains(&own) {
            keys.push(own);
        }
    }
    keys
}

// =============================================================================
// Public API: checking
// =============================================================================

impl Checker {
    /// A checker trusting `keys`, with nothing found yet.
    #[must_use]
    pub fn new(keys: Vec<[u8; 65]>) -> Self {
        Self {
            keys,
            inner: Mutex::new(Inner::default()),
        }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// One look, at `now`: fetches `url` with `fetch` if checking is `on`,
    /// `url` is set and a check is due (none yet, a day since the last, an
    /// hour since a failed one, or another address). Never fetches when
    /// off or without an address (what was found is then forgotten).
    /// Returns whether it fetched.
    pub fn tick<F>(&self, on: bool, url: &str, now: Instant, fetch: F) -> bool
    where
        F: Fn(&str) -> Result<String, String>,
    {
        if !on || url.is_empty() || !url_ok(url) {
            let mut inner = self.inner();
            inner.status = Status::default();
            inner.last = None;
            inner.failures = 0;
            return false;
        }
        let due = {
            let inner = self.inner();
            let retry = RETRY_AFTER * (1 << inner.failures.saturating_sub(1).min(5));
            match &inner.last {
                None => true,
                Some((last_url, at, worked)) => {
                    let wait = if *worked {
                        CHECK_EVERY
                    } else {
                        retry.min(CHECK_EVERY)
                    };
                    last_url != url || now.saturating_duration_since(*at) >= wait
                }
            }
        };
        if !due {
            return false;
        }
        let result =
            fetch(url).and_then(|text| verify(&text, &self.keys).map_err(|e| e.to_string()));
        let mut inner = self.inner();
        match result {
            Ok(manifest) => {
                if newer(&manifest.version, VERSION) {
                    log::info!(
                        "updates: Blueteeth {} is available ({})",
                        manifest.version,
                        manifest.notes_url
                    );
                }
                inner.status = Status {
                    available: newer(&manifest.version, VERSION).then_some(manifest),
                    checked: Some(SystemTime::now()),
                    error: None,
                };
                inner.failures = 0;
                inner.last = Some((url.to_owned(), now, true));
            }
            Err(error) => {
                // Said once for each reason: being offline, or no release
                // there yet, isn't a problem with Blueteeth.
                if inner.status.error.as_ref() == Some(&error) {
                    log::debug!("updates: still couldn't check {url}: {error}");
                } else {
                    log::info!("updates: couldn't check {url}: {error}; tries again by itself");
                }
                inner.status.error = Some(error);
                inner.failures = inner.failures.saturating_add(1);
                inner.last = Some((url.to_owned(), now, false));
            }
        }
        true
    }

    /// What the last check found.
    #[must_use]
    pub fn status(&self) -> Status {
        self.inner().status.clone()
    }

    /// The `update` part of the state: `on` (checking with an address),
    /// the newer version if one is available, when it last checked and why
    /// that failed.
    #[must_use]
    pub fn json(&self, on: bool) -> Value {
        let status = self.status();
        json!({
            "on": on,
            "current": VERSION,
            "available": status.available.map(|m| json!({
                "version": m.version,
                "notes_url": m.notes_url,
                "firmware_version": m.firmware_version,
            })),
            "checked": status.checked.map(crate::web::time::rfc3339),
            "error": status.error,
        })
    }

    /// Starts the thread that looks once a minute, with the settings
    /// `settings` gives (`(check_updates, update_url)`), fetching over
    /// HTTPS.
    ///
    /// # Errors
    /// If the thread can't be started.
    pub fn spawn<S>(self: &Arc<Self>, settings: S) -> std::io::Result<()>
    where
        S: Fn() -> (bool, String) + Send + 'static,
    {
        let checker = self.clone();
        std::thread::Builder::new()
            .name("updates".into())
            .spawn(move || {
                // Not in the first minute: let the service settle.
                loop {
                    std::thread::sleep(Duration::from_secs(60));
                    let (on, url) = settings();
                    checker.tick(on, &url, Instant::now(), fetch_https);
                }
            })?;
        Ok(())
    }
}

/// Fetches `url` over HTTPS (never plain HTTP, also after a redirect), with
/// the system's trusted certificates, at most [`MAX_MANIFEST`] bytes.
///
/// # Errors
/// Why it couldn't, as a sentence.
pub fn fetch_https(url: &str) -> Result<String, String> {
    if !url.starts_with("https://") {
        return Err("the update address must start with https://".into());
    }
    let agent = https_agent(5)?;
    let mut response = agent.get(url).call().map_err(|e| e.to_string())?;
    response
        .body_mut()
        .with_config()
        .limit(MAX_MANIFEST)
        .read_to_string()
        .map_err(|e| e.to_string())
}

/// An HTTPS-only client with the system's trusted certificates, the
/// `aws-lc-rs` provider, a 30 s limit and at most `redirects` redirects
/// (also used to sign in with an account, `crate::web::oidc`).
///
/// # Errors
/// Why not (no trusted certificates).
pub fn https_agent(redirects: u32) -> Result<ureq::Agent, String> {
    let roots: Vec<ureq::tls::Certificate<'static>> = rustls_native_certs::load_native_certs()
        .certs
        .iter()
        .map(|c| ureq::tls::Certificate::from_der(c.as_ref()).to_owned())
        .collect();
    if roots.is_empty() {
        return Err("no trusted certificates on this PC".into());
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .root_certs(ureq::tls::RootCerts::new_with_certs(&roots))
        .unversioned_rustls_crypto_provider(provider)
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .https_only(true)
        .max_redirects(redirects)
        .timeout_global(Some(Duration::from_secs(30)))
        .user_agent(format!("blueteeth-service/{VERSION}"))
        .build()
        .into();
    Ok(agent)
}

// =============================================================================
// Helpers
// =============================================================================

fn check_fields(m: &Manifest) -> Result<(), ManifestError> {
    let field = |text: String| Err(ManifestError::Field(text));
    for (name, value) in [
        ("version", &m.version),
        ("notes_url", &m.notes_url),
        ("service_sha256", &m.service_sha256),
        ("firmware_version", &m.firmware_version),
    ] {
        if value.chars().any(char::is_control) || value.len() > MAX_URL {
            return field(format!("{name} has a line break or is too long"));
        }
    }
    if parse_version(&m.version).is_none() {
        return field("version must be MAJOR.MINOR.PATCH, such as 0.2.0".into());
    }
    if parse_version(&m.firmware_version).is_none() {
        return field("firmware_version must be MAJOR.MINOR.PATCH, such as 0.11.15".into());
    }
    if m.service_sha256.len() != 64 || !m.service_sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return field("service_sha256 must be 64 hex digits".into());
    }
    if m.notes_url.is_empty() || !url_ok(&m.notes_url) {
        return field("notes_url must be an https:// address".into());
    }
    Ok(())
}

fn hex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[0x31; 32]).unwrap()
    }

    fn unsigned(version: &str) -> String {
        json!({
            "version": version,
            "notes_url": "https://example.com/blueteeth/0.2.0",
            "service_sha256": "AB".repeat(32),
            "firmware_version": "0.11.15",
        })
        .to_string()
    }

    fn signed(version: &str) -> String {
        serde_json::to_string(&sign_manifest(&unsigned(version), &key()).unwrap()).unwrap()
    }

    #[test]
    fn the_message_is_the_tag_and_each_field_on_a_line() {
        let m = sign_manifest(&unsigned("0.2.0"), &key()).unwrap();
        assert_eq!(
            canonical(&m),
            format!(
                "roamba-release-v1\nversion=0.2.0\nnotes_url=https://example.com/blueteeth/0.2.0\n\
                 service_sha256={}\nfirmware_version=0.11.15\n",
                "ab".repeat(32)
            )
        );
        assert_eq!(m.signature.len(), 128);
    }

    #[test]
    fn a_signed_manifest_verifies_and_tampering_is_refused() {
        let keys = [key().public()];
        let text = signed("0.2.0");
        let manifest = verify(&text, &keys).unwrap();
        assert_eq!(manifest.version, "0.2.0");
        // Another key: refused.
        let other = SigningKey::from_bytes(&[0x32; 32]).unwrap().public();
        assert_eq!(verify(&text, &[other]), Err(ManifestError::Signature));
        assert_eq!(verify(&text, &[]), Err(ManifestError::Signature));
        // Any field changed: refused.
        let mut value: Value = serde_json::from_str(&text).unwrap();
        for (field, to) in [
            ("version", "9.9.9"),
            ("notes_url", "https://evil.example/"),
            ("service_sha256", &"cd".repeat(32)),
            ("firmware_version", "0.11.16"),
        ] {
            let mut changed = value.clone();
            changed[field] = json!(to);
            assert_eq!(
                verify(&changed.to_string(), &keys),
                Err(ManifestError::Signature),
                "{field}"
            );
        }
        // A bent or missing signature.
        let mut sig: Vec<char> = value["signature"].as_str().unwrap().chars().collect();
        sig[10] = if sig[10] == '0' { '1' } else { '0' };
        value["signature"] = json!(sig.into_iter().collect::<String>());
        assert!(verify(&value.to_string(), &keys).is_err());
        value["signature"] = json!("");
        assert_eq!(
            verify(&value.to_string(), &keys),
            Err(ManifestError::Signature)
        );
        // Bad fields, before any signature check.
        for (field, to) in [
            ("version", "0.2"),
            ("notes_url", "http://example.com/"),
            ("notes_url", "javascript:alert(1)"),
            ("service_sha256", "abc"),
            ("firmware_version", "new"),
            ("version", "0.2.0\nversion=9.9.9"),
        ] {
            let mut bad: Value = serde_json::from_str(&unsigned("0.2.0")).unwrap();
            bad[field] = json!(to);
            assert!(
                matches!(
                    sign_manifest(&bad.to_string(), &key()),
                    Err(ManifestError::Field(_))
                ),
                "{field}={to}"
            );
        }
        assert!(matches!(
            verify("not json", &keys),
            Err(ManifestError::Shape(_))
        ));
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(newer("0.2.0", "0.1.0"));
        assert!(newer("0.10.0", "0.9.9"));
        assert!(newer("1.0.0", "0.99.99"));
        assert!(newer("0.1.1", "0.1.0"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.0.9", "0.1.0"));
        assert!(!newer("0.2", "0.1.0"));
        assert!(!newer("0.2.0-beta", "0.1.0"));
        assert!(!newer("v0.2.0", "0.1.0"));
        assert_eq!(parse_version("0.11.15"), Some([0, 11, 15]));
        assert_eq!(parse_version("1.2.3.4"), None);
        assert_eq!(parse_version("1..3"), None);
    }

    #[test]
    fn update_addresses_must_be_https() {
        assert!(url_ok(""));
        assert!(url_ok("https://example.com/blueteeth/latest.json"));
        assert!(!url_ok("http://example.com/latest.json"));
        assert!(!url_ok("https://"));
        assert!(!url_ok("https://example.com/a b"));
        assert!(!url_ok("file:///C:/x.json"));
        assert!(!url_ok(&format!("https://{}", "a".repeat(MAX_URL))));
    }

    #[test]
    fn nothing_is_fetched_when_off_or_without_an_address() {
        let checker = Checker::new(vec![key().public()]);
        let calls = AtomicUsize::new(0);
        let text = signed("99.0.0");
        let fetch = |_: &str| {
            calls.fetch_add(1, AtomicOrdering::SeqCst);
            Ok(text.clone())
        };
        let now = Instant::now();
        assert!(!checker.tick(false, "https://example.com/m.json", now, fetch));
        assert!(!checker.tick(true, "", now, fetch));
        assert!(!checker.tick(true, "http://example.com/m.json", now, fetch));
        assert_eq!(calls.load(AtomicOrdering::SeqCst), 0);
        // On with an address: once, then not again within the day.
        assert!(checker.tick(true, "https://example.com/m.json", now, fetch));
        assert!(!checker.tick(true, "https://example.com/m.json", now + RETRY_AFTER, fetch));
        assert_eq!(calls.load(AtomicOrdering::SeqCst), 1);
        let found = checker.status().available.unwrap();
        assert_eq!(found.version, "99.0.0");
        let state = checker.json(true);
        assert_eq!(state["available"]["version"], "99.0.0");
        assert_eq!(state["current"], VERSION);
        // A day later, or another address: again.
        assert!(checker.tick(true, "https://example.com/m.json", now + CHECK_EVERY, fetch));
        assert!(checker.tick(true, "https://example.org/m.json", now + CHECK_EVERY, fetch));
        assert_eq!(calls.load(AtomicOrdering::SeqCst), 3);
        // Turned off: forgotten.
        assert!(!checker.tick(false, "https://example.org/m.json", now, fetch));
        assert_eq!(checker.status(), Status::default());
    }

    #[test]
    fn only_a_newer_verified_release_is_offered() {
        let checker = Checker::new(vec![key().public()]);
        let now = Instant::now();
        let same = signed(VERSION);
        assert!(checker.tick(true, "https://a.example/m", now, |_: &str| Ok(same.clone())));
        assert_eq!(checker.status().available, None);
        assert!(checker.status().checked.is_some());
        // Signed by someone else: refused, and said why.
        let stranger = SigningKey::from_bytes(&[0x44; 32]).unwrap();
        let forged =
            serde_json::to_string(&sign_manifest(&unsigned("99.0.0"), &stranger).unwrap()).unwrap();
        assert!(checker.tick(true, "https://b.example/m", now, |_: &str| Ok(
            forged.clone()
        )));
        assert_eq!(checker.status().available, None);
        assert!(checker.status().error.unwrap().contains("signature"));
        // A failed fetch is tried again after an hour, not a day.
        let checker = Checker::new(vec![key().public()]);
        let down = |_: &str| Err("connection refused".to_owned());
        assert!(checker.tick(true, "https://c.example/m", now, down));
        assert!(!checker.tick(
            true,
            "https://c.example/m",
            now + Duration::from_secs(60),
            down
        ));
        assert!(checker.tick(true, "https://c.example/m", now + RETRY_AFTER, down));
        // Then after two, four … hours, at most a day; what's known stays.
        let hour = RETRY_AFTER;
        assert!(!checker.tick(true, "https://c.example/m", now + 2 * hour, down));
        let mut at = now + 3 * hour;
        assert!(checker.tick(true, "https://c.example/m", at, down));
        for _ in 0..40 {
            at += CHECK_EVERY;
            assert!(checker.tick(true, "https://c.example/m", at, down));
        }
        assert!(!checker.tick(true, "https://c.example/m", at + CHECK_EVERY / 2, down));
        // Back again: a day until the next, as if nothing happened.
        let back = signed("99.0.0");
        at += CHECK_EVERY;
        assert!(checker.tick(true, "https://c.example/m", at, |_: &str| Ok(back.clone())));
        assert_eq!(checker.status().error, None);
        assert!(checker.status().available.is_some());
        at += CHECK_EVERY;
        assert!(checker.tick(true, "https://c.example/m", at, down));
        assert!(checker.status().available.is_some(), "still known offline");
        assert!(checker.tick(true, "https://c.example/m", at + hour, down));
        assert!(url_ok(DEFAULT_URL));
        assert_eq!(address(""), DEFAULT_URL);
        assert_eq!(address("https://c.example/m"), "https://c.example/m");
        assert_eq!(checker.json(true)["error"], "connection refused");
    }

    #[test]
    fn the_embedded_release_key_parses() {
        assert!(signing::parse_public(EMBEDDED_KEY).is_some());
    }
}
