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
//!
//! A server on the dev channel looks at the releases too, and takes whichever
//! is newer ([`newest`]).

// =============================================================================
// Imports
// =============================================================================

pub use blueteeth_config::updates::{url_ok, DEV_CHANNEL, MAX_URL, RELEASE_CHANNEL};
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

/// How often a manifest is fetched while checking is on.
pub const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// After a failed fetch, how long until the next try; twice as long after
/// each failure in a row, up to [`CHECK_EVERY`].
pub const RETRY_AFTER: Duration = Duration::from_secs(60 * 60);

/// Largest manifest read.
pub const MAX_MANIFEST: u64 = 64 * 1024;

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

/// The newest manifest there is for an update address ([`newest`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Newest {
    /// Where it is: its installers are beside it.
    pub url: String,
    /// Its text as fetched.
    pub text: String,
    /// What [`verify`] made of that.
    pub manifest: Manifest,
    /// The keys it may be signed with.
    pub keys: Vec<[u8; 65]>,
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

/// The newest version for a server whose update address is `url`, got with
/// `fetch`: what is there or, on the dev channel, the newer of the dev build
/// and the newest release. `dev_key` counts for the dev build only.
///
/// # Errors
/// A sentence, why it isn't known: a place couldn't be read or trusted, and
/// nothing newer than this version was found at another.
pub fn newest<F>(
    url: &str,
    keys: &[[u8; 65]],
    dev_key: Option<[u8; 65]>,
    fetch: F,
) -> Result<Newest, String>
where
    F: Fn(&str) -> Result<String, String>,
{
    let here = look_at(url, keys, dev_key, &fetch);
    if url != DEV_URL {
        return here;
    }
    newer_of(here, look_at(DEFAULT_URL, keys, dev_key, &fetch))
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
        match newest(url, &self.keys, self.dev_key, fetch) {
            Ok(Newest { manifest, .. }) => {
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

/// The manifest at `url`, if it can be trusted.
fn look_at<F>(
    url: &str,
    keys: &[[u8; 65]],
    dev_key: Option<[u8; 65]>,
    fetch: &F,
) -> Result<Newest, String>
where
    F: Fn(&str) -> Result<String, String>,
{
    let text = fetch(url)?;
    let keys = keys_for(&text, keys, dev_key.filter(|_| url == DEV_URL));
    let manifest =
        verify(&text, &keys).map_err(|e| format!("The release can't be trusted: {e}"))?;
    Ok(Newest {
        url: url.to_owned(),
        text,
        manifest,
        keys,
    })
}

/// The newer of two places' finds. Where one failed, the other's counts only
/// if it is newer than this version: otherwise this would say that there is
/// nothing new without having looked everywhere.
fn newer_of(a: Result<Newest, String>, b: Result<Newest, String>) -> Result<Newest, String> {
    match (a, b) {
        (Ok(a), Ok(b)) if newer(&b.manifest.version, &a.manifest.version) => Ok(b),
        (Ok(a), Ok(_)) => Ok(a),
        (Ok(found), Err(why)) | (Err(why), Ok(found)) => {
            if newer(&found.manifest.version, VERSION) {
                log::info!("updates: only looked at {}: {why}", found.url);
                Ok(found)
            } else {
                Err(why)
            }
        }
        (Err(why), Err(_)) => Err(why),
    }
}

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
mod tests;
