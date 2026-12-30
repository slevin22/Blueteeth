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
//! notices it. The daily look only ever says that a version exists: nothing
//! is downloaded or installed until somebody asks for it
//! ([`crate::upgrade`]).
//!
//! For that, a manifest also names each system's installer with its size and
//! SHA-256, under a signature of its own ([`installers_message`]), since
//! versions up to 0.7.0 check the first signature and must go on taking the
//! manifest. One without that part still says a version exists, but nothing
//! can be installed from it.
//!
//! `blueteeth-service --sign-release-manifest <file> [<installer>...]` signs
//! a manifest with this PC's private key ([`sign_manifest`]).
//!
//! **The dev key** (owner, 2026-12-29) signs dev builds, so that they need no
//! administrator. It counts for less ([`keys_for`]): only for a version
//! `…-dev.N`, and only from the dev channel's own address ([`DEV_URL`]), so
//! never on a server that is on the release channel.

// =============================================================================
// Imports
// =============================================================================

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use p256::ecdsa::signature::Verifier;
use p256::ecdsa::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::hex;
use crate::signing::{self, SigningKey};

// =============================================================================
// Constants
// =============================================================================

/// What starts every signed release message, kept byte-for-byte from the project's old name (docs/rename.md): it is
/// protocol, not branding: manifests already
/// signed, and older versions checking new ones, depend on it.
pub const MESSAGE_TAG: &str = "roamba-release-v1";

/// What starts the signed message about a release's installers.
pub const INSTALLERS_TAG: &str = "blueteeth-installers-v1";

/// The Windows setup's name in [`Manifest::installers`].
pub const WINDOWS: &str = "windows_x64";
/// The `.rpm`'s.
pub const RPM: &str = "rpm_x86_64";
/// The `.deb`'s.
pub const DEB: &str = "deb_amd64";

/// The largest installer that is ever downloaded or signed.
pub const MAX_INSTALLER: u64 = 512 * 1024 * 1024;

/// The most installers a manifest names.
const MAX_INSTALLERS: usize = 16;

/// The longest an installer's download may take.
const DOWNLOAD_LIMIT: Duration = Duration::from_secs(30 * 60);

/// The longest a manifest's fetch, or another short request, may take.
const FETCH_LIMIT: Duration = Duration::from_secs(30);

/// Where Blueteeth's own releases are, used while `advanced.update_url` is
/// empty. GitHub answers 404 while the repository is private; the check
/// then just tries again later.
pub const DEFAULT_URL: &str =
    "https://github.com/slevin22/Blueteeth/releases/latest/download/release-manifest.json";

/// Where the dev channel's newest build is: one pre-release on GitHub whose
/// files each new build replaces, which `latest` above never is.
pub const DEV_URL: &str =
    "https://github.com/slevin22/Blueteeth/releases/download/dev/release-manifest.json";

/// The `general.update_channel` setting for finished versions.
pub const RELEASE_CHANNEL: &str = "release";
/// The one for test builds with the newest changes.
pub const DEV_CHANNEL: &str = "dev";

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
/// The dev key's public key.
const EMBEDDED_DEV_KEY: &str = include_str!("../../firmware/signing/dev-channel.pub");

// =============================================================================
// Types
// =============================================================================

/// A release manifest as fetched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// The new version: `MAJOR.MINOR.PATCH`, or a dev build of it,
    /// `MAJOR.MINOR.PATCH-dev.N`.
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
    /// The installers, by the system each is for ([`WINDOWS`], [`RPM`],
    /// [`DEB`]; a later version may add others). Only to be used after
    /// [`verify_installers`].
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub installers: BTreeMap<String, Installer>,
    /// ECDSA P-256 `r‖s` over [`installers_message`], hex.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub installers_signature: String,
}

/// One installer of a release: what a download has to be.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installer {
    /// Its file name, beside the manifest.
    pub file: String,
    /// Its size, bytes.
    pub size: u64,
    /// Its SHA-256, hex.
    pub sha256: String,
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
    /// It names no installers, or not under a release key's signature.
    #[error("it has no signed installers")]
    NoInstallers,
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
    dev_key: Option<[u8; 65]>,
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
    if signed_by(keys, &canonical(&manifest), &manifest.signature) {
        Ok(manifest)
    } else {
        Err(ManifestError::Signature)
    }
}

/// The signed message about a manifest's installers: the tag, the version,
/// and each installer in the order of the systems' names, each line ending
/// `\n`:
///
/// ```text
/// blueteeth-installers-v1
/// version=<version>
/// <system>=<file> <size> <sha256, lowercase>
/// ```
///
/// The version is in it so that a release's installers can't be passed off
/// as another's.
#[must_use]
pub fn installers_message(manifest: &Manifest) -> String {
    let mut message = format!("{INSTALLERS_TAG}\nversion={}\n", manifest.version);
    for (system, installer) in &manifest.installers {
        message.push_str(&format!(
            "{system}={} {} {}\n",
            installer.file,
            installer.size,
            installer.sha256.to_ascii_lowercase()
        ));
    }
    message
}

/// Checks the installers of a manifest that [`verify`] passed: their fields,
/// and their own signature against `keys`.
///
/// # Errors
/// [`ManifestError`]: why none of them may be used.
pub fn verify_installers(manifest: &Manifest, keys: &[[u8; 65]]) -> Result<(), ManifestError> {
    if manifest.installers.is_empty() || manifest.installers_signature.is_empty() {
        return Err(ManifestError::NoInstallers);
    }
    check_installers(manifest)?;
    let message = installers_message(manifest);
    if signed_by(keys, &message, &manifest.installers_signature) {
        Ok(())
    } else {
        Err(ManifestError::Signature)
    }
}

/// The installer at `path` as a manifest of `version` names it: which system
/// it is for, by its file name as the release scripts give it, and its size
/// and SHA-256.
///
/// # Errors
/// A sentence: a name that isn't an installer's of that version, or a file
/// that can't be read.
pub fn describe_installer(path: &Path, version: &str) -> Result<(String, Installer), String> {
    let shown = path.display();
    let file = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    // A dev build of this version starts the same way.
    let is_dev = file.contains("-dev.") != version.contains("-dev.");
    let system = if is_dev {
        ""
    } else if file == format!("Blueteeth-{version}-setup.exe") {
        WINDOWS
    } else if file.starts_with(&format!("blueteeth-{version}-")) && file.ends_with(".x86_64.rpm") {
        RPM
    } else if file.starts_with(&format!("blueteeth_{version}-")) && file.ends_with("_amd64.deb") {
        DEB
    } else {
        ""
    };
    if system.is_empty() {
        return Err(format!(
            "{shown} isn't named as an installer of Blueteeth {version}"
        ));
    }
    let mut source = File::open(path).map_err(|e| format!("{shown}: {e}"))?;
    let (size, sha256) = copy_hashed(&mut source, &mut io::sink(), MAX_INSTALLER)
        .map_err(|e| format!("{shown}: {e}"))?;
    let installer = Installer {
        file: file.to_owned(),
        size,
        sha256,
    };
    Ok((system.to_owned(), installer))
}

/// Copies `from` to `to`, at most `max` bytes, and says how many there were
/// and their SHA-256, in hex.
///
/// # Errors
/// What reading or writing says, or that there is more than `max`.
pub fn copy_hashed(from: &mut dyn Read, to: &mut dyn Write, max: u64) -> io::Result<(u64, String)> {
    let mut hash = Sha256::new();
    let mut size = 0u64;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let n = match from.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        size += n as u64;
        if size > max {
            return Err(io::Error::other("it is larger than it should be"));
        }
        let part = buffer.get(..n).unwrap_or_default();
        hash.update(part);
        to.write_all(part)?;
    }
    Ok((size, hex::encode(&hash.finalize())))
}

/// Whether what [`copy_hashed`] found is `installer`.
///
/// # Errors
/// A sentence: what differs.
pub fn check_copy(found: &(u64, String), installer: &Installer) -> Result<(), String> {
    if found.0 != installer.size {
        return Err("The download isn't the size the release says it is".into());
    }
    if !found.1.eq_ignore_ascii_case(&installer.sha256) {
        return Err("The download isn't the file the release was signed with".into());
    }
    Ok(())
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
    manifest.signature = hex::encode(&signature);
    manifest.installers_signature = String::new();
    if !manifest.installers.is_empty() {
        for installer in manifest.installers.values_mut() {
            installer.sha256 = installer.sha256.to_ascii_lowercase();
        }
        check_installers(&manifest)?;
        let signature = key.sign_bytes(installers_message(&manifest).as_bytes());
        manifest.installers_signature = hex::encode(&signature);
    }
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

/// A Blueteeth version in order: the numbers, then which dev build of it. The
/// finished version comes after all of its dev builds.
fn in_order(version: &str) -> Option<([u32; 3], u32)> {
    let Some((numbers, dev)) = version.split_once("-dev.") else {
        return Some((parse_version(version)?, u32::MAX));
    };
    let digits = !dev.is_empty() && dev.len() <= 9 && dev.bytes().all(|b| b.is_ascii_digit());
    let plain = digits && (dev == "0" || !dev.starts_with('0'));
    Some((parse_version(numbers)?, dev.parse().ok().filter(|_| plain)?))
}

/// Whether `version` is newer than `current` (both `MAJOR.MINOR.PATCH` or
/// `MAJOR.MINOR.PATCH-dev.N`; anything else is never newer).
#[must_use]
pub fn newer(version: &str, current: &str) -> bool {
    match (in_order(version), in_order(current)) {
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

/// The address to look at for the `advanced.update_url` setting: that, or if
/// it's empty, Blueteeth's own for `channel` (`general.update_channel`).
#[must_use]
pub fn address<'a>(setting: &'a str, channel: &str) -> &'a str {
    if !setting.is_empty() {
        setting
    } else if channel == DEV_CHANNEL {
        DEV_URL
    } else {
        DEFAULT_URL
    }
}

/// Where `file` is, beside the manifest at `manifest_url`.
#[must_use]
pub fn beside(manifest_url: &str, file: &str) -> String {
    let path = manifest_url.split(['?', '#']).next().unwrap_or_default();
    let host = path.find("://").map_or(0, |at| at + 3);
    let folder = match path.rfind('/') {
        Some(slash) if slash >= host => path.get(..slash).unwrap_or(path),
        _ => path,
    };
    format!("{folder}/{file}")
}

/// The public key the build embeds, if it parses.
#[must_use]
pub fn embedded_key() -> Option<[u8; 65]> {
    signing::parse_public(EMBEDDED_KEY)
}

/// The dev key's public key, if it parses.
#[must_use]
pub fn dev_key() -> Option<[u8; 65]> {
    signing::parse_public(EMBEDDED_DEV_KEY)
}

/// The keys the manifest in `text` may be signed with: `keys`, and for a dev
/// build `dev_key` too. Its version is under the signature, so a dev key's
/// can't be given another one afterwards.
#[must_use]
pub fn keys_for(text: &str, keys: &[[u8; 65]], dev_key: Option<[u8; 65]>) -> Vec<[u8; 65]> {
    let is_dev = serde_json::from_str::<Manifest>(text).is_ok_and(|m| is_dev_build(&m.version));
    let dev_key = dev_key.filter(|_| is_dev);
    keys.iter().copied().chain(dev_key).collect()
}

/// Whether `version` is a dev build's, `MAJOR.MINOR.PATCH-dev.N`.
#[must_use]
pub fn is_dev_build(version: &str) -> bool {
    in_order(version).is_some_and(|(_, dev)| dev != u32::MAX)
}

/// The release keys: the one the build embeds and this PC's own release key, those
/// that parse.
#[must_use]
pub fn release_keys() -> Vec<[u8; 65]> {
    let mut keys = crate::upgrade::system::install_keys();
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
            dev_key: dev_key(),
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
        let dev_key = self.dev_key.filter(|_| url == DEV_URL);
        let result = fetch(url).and_then(|text| {
            verify(&text, &keys_for(&text, &self.keys, dev_key)).map_err(|e| e.to_string())
        });
        match result {
            Ok(manifest) => {
                if newer(&manifest.version, VERSION) {
                    log::info!(
                        "updates: Blueteeth {} is available ({})",
                        manifest.version,
                        manifest.notes_url
                    );
                }
                self.found(url, manifest, now);
            }
            Err(error) => {
                let mut inner = self.inner();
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

    /// Takes in a verified manifest from `url`: this check's, or one fetched
    /// because somebody asked ([`crate::upgrade`]).
    pub fn found(&self, url: &str, manifest: Manifest, now: Instant) {
        let mut inner = self.inner();
        inner.status = Status {
            available: newer(&manifest.version, VERSION).then_some(manifest),
            checked: Some(SystemTime::now()),
            error: None,
        };
        inner.failures = 0;
        inner.last = Some((url.to_owned(), now, true));
    }

    /// What the last check found.
    #[must_use]
    pub fn status(&self) -> Status {
        self.inner().status.clone()
    }

    /// The `update` part of the state: `on` (checking with an address),
    /// the newer version if one is available, when it last checked and why
    /// that failed. Nothing found at another address than `url`: the channel
    /// was changed, and the next look is within a minute.
    #[must_use]
    pub fn json(&self, on: bool, url: &str) -> Value {
        let inner = self.inner();
        let same = inner.last.as_ref().is_some_and(|(at, ..)| at == url);
        let status = if same {
            inner.status.clone()
        } else {
            Status::default()
        };
        drop(inner);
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
    let mut response = agent.get(url).call().map_err(|e| explain(url, &e))?;
    response
        .body_mut()
        .with_config()
        .limit(MAX_MANIFEST)
        .read_to_string()
        .map_err(|e| explain(url, &e))
}

/// Downloads the installer at `url` over HTTPS, as [`fetch_https`], into
/// `to`: never more than the `size` the signed manifest says, and within
/// [`DOWNLOAD_LIMIT`]. `progress` is told how many bytes there are so far.
/// What arrived still has to be checked ([`check_copy`]).
///
/// # Errors
/// Why it couldn't, as a sentence.
pub fn download_https(
    url: &str,
    size: u64,
    to: &mut dyn Write,
    progress: &dyn Fn(u64),
) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("the update address must start with https://".into());
    }
    let agent = agent(5, DOWNLOAD_LIMIT)?;
    let mut response = agent.get(url).call().map_err(|e| explain(url, &e))?;
    // One byte more, so that a file that is too large is noticed.
    let reader = response
        .body_mut()
        .with_config()
        .limit(size.saturating_add(1))
        .reader();
    let mut counted = Counted {
        inner: reader,
        so_far: 0,
        progress,
    };
    copy_hashed(&mut counted, to, size)
        .map(|_| ())
        .map_err(|e| format!("The download stopped: {e}"))
}

/// An HTTPS-only client with the system's trusted certificates, the
/// `aws-lc-rs` provider, a 30 s limit and at most `redirects` redirects
/// (also used to sign in with an account, `crate::web::oidc`).
///
/// # Errors
/// Why not (no trusted certificates).
pub fn https_agent(redirects: u32) -> Result<ureq::Agent, String> {
    agent(redirects, FETCH_LIMIT)
}

// =============================================================================
// Helpers
// =============================================================================

/// A reader that says how much was read.
struct Counted<'a, R> {
    inner: R,
    so_far: u64,
    progress: &'a dyn Fn(u64),
}

impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buffer)?;
        self.so_far += n as u64;
        (self.progress)(self.so_far);
        Ok(n)
    }
}

/// What went wrong with a request to `url`, for the window. GitHub answers
/// 404 for everything in a private repository.
fn explain(url: &str, error: &ureq::Error) -> String {
    let host = url
        .strip_prefix("https://")
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .unwrap_or("the update address");
    match error {
        ureq::Error::StatusCode(404) if host == "github.com" => {
            "GitHub says there is nothing there (404). Blueteeth's releases may not be public now, or \
             there is none yet: until then, install new versions by hand"
                .into()
        }
        ureq::Error::StatusCode(404) => {
            format!("{host} says there is nothing at that address (404)")
        }
        ureq::Error::StatusCode(code) => format!("{host} answered with an error ({code})"),
        other => format!("Can't get it from {host}: {other}"),
    }
}

fn agent(redirects: u32, limit: Duration) -> Result<ureq::Agent, String> {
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
        .timeout_global(Some(limit))
        .user_agent(format!("blueteeth-service/{VERSION}"))
        .build()
        .into();
    Ok(agent)
}

/// Whether `signature` (hex) is by one of `keys` over `message`.
fn signed_by(keys: &[[u8; 65]], message: &str, signature: &str) -> bool {
    let Some(signature) =
        hex::decode(signature).and_then(|bytes| Signature::from_slice(&bytes).ok())
    else {
        return false;
    };
    keys.iter().any(|key| {
        VerifyingKey::from_sec1_bytes(key)
            .is_ok_and(|k| k.verify(message.as_bytes(), &signature).is_ok())
    })
}

/// Whether `file` can be an installer's name: one that means only itself in
/// an address, a folder and [`installers_message`].
fn file_ok(file: &str) -> bool {
    file.len() <= 128
        && file
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        && file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn check_installers(m: &Manifest) -> Result<(), ManifestError> {
    let field = |text: String| Err(ManifestError::Field(text));
    if m.installers.len() > MAX_INSTALLERS {
        return field("it names too many installers".into());
    }
    for (system, installer) in &m.installers {
        let system_ok = !system.is_empty()
            && system.len() <= 32
            && system
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if !system_ok {
            return field("an installer's system has a character it can't have".into());
        }
        if !file_ok(&installer.file) {
            return field(format!("the file name for {system} can't be used"));
        }
        if installer.size == 0 || installer.size > MAX_INSTALLER {
            return field(format!("the size for {system} can't be right"));
        }
        if !sha256_ok(&installer.sha256) {
            return field(format!("the sha256 for {system} must be 64 hex digits"));
        }
    }
    Ok(())
}

fn sha256_ok(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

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
    if in_order(&m.version).is_none() {
        return field("version must be MAJOR.MINOR.PATCH, such as 0.2.0, or a dev build of one, such as 0.2.0-dev.3".into());
    }
    if parse_version(&m.firmware_version).is_none() {
        return field("firmware_version must be MAJOR.MINOR.PATCH, such as 0.11.15".into());
    }
    if !sha256_ok(&m.service_sha256) {
        return field("service_sha256 must be 64 hex digits".into());
    }
    if m.notes_url.is_empty() || !url_ok(&m.notes_url) {
        return field("notes_url must be an https:// address".into());
    }
    Ok(())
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

    fn with_installers(version: &str) -> String {
        let mut manifest: Value = serde_json::from_str(&unsigned(version)).unwrap();
        manifest["installers"] = json!({
            WINDOWS: {"file": "Blueteeth-0.8.0-setup.exe", "size": 30, "sha256": "CD".repeat(32)},
            RPM: {"file": "blueteeth-0.8.0-1.fc45.x86_64.rpm", "size": 20, "sha256": "ef".repeat(32)},
        });
        manifest.to_string()
    }

    /// The manifest as versions up to 0.7.0 read it.
    #[derive(Deserialize)]
    struct ReadBy070 {
        version: String,
        notes_url: String,
        service_sha256: String,
        firmware_version: String,
        #[serde(default)]
        signature: String,
    }

    #[test]
    fn older_versions_still_take_a_manifest_with_installers() {
        let signed = sign_manifest(&with_installers("0.8.0"), &key()).unwrap();
        let text = serde_json::to_string(&signed).unwrap();
        let old: ReadBy070 = serde_json::from_str(&text).unwrap();
        let message = format!(
            "roamba-release-v1\nversion={}\nnotes_url={}\nservice_sha256={}\nfirmware_version={}\n",
            old.version, old.notes_url, old.service_sha256, old.firmware_version
        );
        assert!(signed_by(&[key().public()], &message, &old.signature));
        // The first signature is the same with and without them.
        assert_eq!(
            message,
            canonical(&sign_manifest(&unsigned("0.8.0"), &key()).unwrap())
        );
    }

    #[test]
    fn installers_have_a_signature_of_their_own() {
        let keys = [key().public()];
        let signed = sign_manifest(&with_installers("0.8.0"), &key()).unwrap();
        assert_eq!(
            installers_message(&signed),
            format!(
                "blueteeth-installers-v1\nversion=0.8.0\n\
                 rpm_x86_64=blueteeth-0.8.0-1.fc45.x86_64.rpm 20 {}\n\
                 windows_x64=Blueteeth-0.8.0-setup.exe 30 {}\n",
                "ef".repeat(32),
                "cd".repeat(32)
            )
        );
        let text = serde_json::to_string(&signed).unwrap();
        let read = verify(&text, &keys).unwrap();
        assert_eq!(verify_installers(&read, &keys), Ok(()));
        let other = SigningKey::from_bytes(&[0x32; 32]).unwrap().public();
        assert_eq!(
            verify_installers(&read, &[other]),
            Err(ManifestError::Signature)
        );

        // Anything changed, another release's, or one more: refused.
        let mut changed = Vec::new();
        for change in [
            |i: &mut Installer| i.file = "other.exe".into(),
            |i: &mut Installer| i.size += 1,
            |i: &mut Installer| i.sha256 = "00".repeat(32),
        ] {
            let mut bad = signed.clone();
            change(bad.installers.get_mut(WINDOWS).unwrap());
            changed.push(bad);
        }
        let mut next = sign_manifest(&with_installers("0.9.0"), &key()).unwrap();
        next.installers_signature
            .clone_from(&signed.installers_signature);
        changed.push(next);
        let mut more = signed.clone();
        more.installers
            .insert(DEB.into(), signed.installers[RPM].clone());
        changed.push(more);
        for bad in changed {
            assert_eq!(
                verify_installers(&bad, &keys),
                Err(ManifestError::Signature)
            );
        }
        // The first signature doesn't do for the second.
        let mut crossed = signed.clone();
        crossed.installers_signature.clone_from(&signed.signature);
        assert_eq!(
            verify_installers(&crossed, &keys),
            Err(ManifestError::Signature)
        );
    }

    #[test]
    fn a_manifest_without_installers_still_says_a_version_exists() {
        let keys = [key().public()];
        let read = verify(&signed("99.0.0"), &keys).unwrap();
        assert_eq!(
            verify_installers(&read, &keys),
            Err(ManifestError::NoInstallers)
        );
        assert!(!signed("99.0.0").contains("installers"));
        // Named, but not signed.
        let mut manifest = sign_manifest(&with_installers("99.0.0"), &key()).unwrap();
        manifest.installers_signature.clear();
        assert_eq!(
            verify_installers(&manifest, &keys),
            Err(ManifestError::NoInstallers)
        );
    }

    #[test]
    fn installers_with_odd_names_or_sizes_are_never_signed() {
        for (field, to) in [
            ("file", json!("../setup.exe")),
            ("file", json!("a/b.exe")),
            ("file", json!("a b.exe")),
            ("file", json!("-setup.exe")),
            ("file", json!("a.exe\nversion=9.9.9")),
            ("file", json!("")),
            ("size", json!(0)),
            ("size", json!(MAX_INSTALLER + 1)),
            ("sha256", json!("abc")),
        ] {
            let mut bad: Value = serde_json::from_str(&with_installers("0.8.0")).unwrap();
            bad["installers"][WINDOWS][field] = to.clone();
            assert!(
                matches!(
                    sign_manifest(&bad.to_string(), &key()),
                    Err(ManifestError::Field(_))
                ),
                "{field}={to}"
            );
        }
    }

    #[test]
    fn an_installer_is_known_by_its_name_and_measured() {
        let dir = std::env::temp_dir().join(format!("blueteeth-installers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (file, system) in [
            ("Blueteeth-0.8.0-setup.exe", WINDOWS),
            ("blueteeth-0.8.0-1.fc45.x86_64.rpm", RPM),
            ("blueteeth_0.8.0-1_amd64.deb", DEB),
        ] {
            let path = dir.join(file);
            std::fs::write(&path, b"abc").unwrap();
            let (found, installer) = describe_installer(&path, "0.8.0").unwrap();
            assert_eq!((found.as_str(), installer.size), (system, 3));
            // SHA-256 of "abc" (FIPS 180-4's example).
            assert!(installer.sha256.starts_with("ba7816bf8f01cfea"));
            assert!(describe_installer(&path, "0.8.1").is_err());
        }
        assert!(describe_installer(&dir.join("notes.txt"), "0.8.0").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_copy_is_measured_and_never_goes_past_its_size() {
        let mut out = Vec::new();
        let found = copy_hashed(&mut b"abc".as_slice(), &mut out, 3).unwrap();
        assert_eq!(out, b"abc");
        assert!(copy_hashed(&mut b"abcd".as_slice(), &mut io::sink(), 3).is_err());
        let installer = |size, sha256: &str| Installer {
            file: "x".into(),
            size,
            sha256: sha256.into(),
        };
        assert_eq!(check_copy(&found, &installer(3, &found.1)), Ok(()));
        assert!(check_copy(&found, &installer(4, &found.1)).is_err());
        assert!(check_copy(&found, &installer(3, &"0".repeat(64))).is_err());
    }

    #[test]
    fn installers_are_beside_the_manifest() {
        let github = beside(DEFAULT_URL, "x.rpm");
        assert!(github.ends_with("/releases/latest/download/x.rpm"));
        assert_eq!(
            beside("https://a.example/b/m.json?t=1/2#c", "x.rpm"),
            "https://a.example/b/x.rpm"
        );
        assert_eq!(
            beside("https://a.example", "x.rpm"),
            "https://a.example/x.rpm"
        );
    }

    #[test]
    fn a_missing_release_on_github_is_explained() {
        let missing = ureq::Error::StatusCode(404);
        assert!(explain(DEFAULT_URL, &missing).contains("not be public"));
        assert!(!explain("https://a.example/m", &missing).contains("GitHub"));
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
    fn dev_builds_come_before_the_version_they_lead_to() {
        for (newer_one, older) in [
            ("0.9.7-dev.1", "0.9.6"),
            ("0.9.7-dev.10", "0.9.7-dev.9"),
            ("0.9.7", "0.9.7-dev.400"),
            ("0.9.8-dev.1", "0.9.7"),
        ] {
            assert!(newer(newer_one, older), "{newer_one} after {older}");
            assert!(!newer(older, newer_one), "{older} before {newer_one}");
        }
        assert!(!newer("0.9.7-dev.1", "0.9.7-dev.1"));
        for bad in [
            "0.9.7-dev",
            "0.9.7-dev.",
            "0.9.7-dev.x",
            "0.9.7-dev.01",
            "0.9.7-dev.1.2",
            "0.9-dev.1",
        ] {
            assert!(!newer(bad, "0.0.1"), "{bad}");
        }
        let manifest = verify(&signed("99.0.0-dev.3"), &[key().public()]).unwrap();
        assert_eq!(manifest.version, "99.0.0-dev.3");
    }

    #[test]
    fn the_dev_key_counts_for_dev_builds_on_the_dev_channel_only() {
        let release = SigningKey::from_bytes(&[0x71; 32]).unwrap();
        let look = |url: &str, version: &str| {
            let mut checker = Checker::new(vec![release.public()]);
            checker.dev_key = Some(key().public());
            let text = signed(version); // by what is the dev key here
            checker.tick(true, url, Instant::now(), |_: &str| Ok(text.clone()));
            checker.status().available.is_some()
        };
        assert!(look(DEV_URL, "99.0.0-dev.3"));
        assert!(!look(DEV_URL, "99.0.0"), "not a dev build");
        assert!(!look(DEFAULT_URL, "99.0.0-dev.3"), "the release channel");
        assert!(!look("https://example.com/m.json", "99.0.0-dev.3"));
        // Called a dev build after it was signed as something else.
        let text = signed("99.0.0").replace("99.0.0", "99.0.0-dev.3");
        let keys = keys_for(&text, &[], Some(key().public()));
        assert_eq!(keys, [key().public()]);
        assert_eq!(verify(&text, &keys), Err(ManifestError::Signature));
        assert!(keys_for("not json", &[], dev_key()).is_empty());
        assert!(dev_key().is_some() && dev_key() != embedded_key());
    }

    #[test]
    fn each_channel_has_its_address_and_forgets_the_others_find() {
        assert_eq!(address("", RELEASE_CHANNEL), DEFAULT_URL);
        assert_eq!(address("", DEV_CHANNEL), DEV_URL);
        let own = "https://example.com/m.json";
        assert_eq!(address(own, DEV_CHANNEL), own);
        let checker = Checker::new(vec![key().public()]);
        let found = signed("99.0.0-dev.3");
        assert!(checker.tick(true, DEV_URL, Instant::now(), |_: &str| Ok(found.clone())));
        assert_eq!(
            checker.json(true, DEV_URL)["available"]["version"],
            "99.0.0-dev.3"
        );
        assert!(checker.json(true, DEFAULT_URL)["available"].is_null());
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
        let state = checker.json(true, "https://example.com/m.json");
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
        assert_eq!(address("", RELEASE_CHANNEL), DEFAULT_URL);
        assert_eq!(
            checker.json(true, "https://c.example/m")["error"],
            "connection refused"
        );
    }

    #[test]
    fn the_embedded_release_key_parses() {
        assert!(signing::parse_public(EMBEDDED_KEY).is_some());
    }
}
