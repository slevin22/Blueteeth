//! Signed firmware updates (docs/ota.md §9, protocol/tunnel.md §9).
//!
//! This PC has up to two signing key pairs (ECDSA P-256), each a private key
//! (the 32-byte scalar) in the signing folder ([`default_dir`]), which only
//! this user can use; never logged:
//!
//! - **The slot key**, `slot-signing.key`: what this server signs updates with,
//!   in its key slot on every node (protocol/tunnel.md §20). Replaced by "New
//!   keys" ([`replace`]).
//! - **The release key**, `firmware-signing.key`: signs release manifests
//!   (docs/releases.md), and its public key is the one built into firmware.
//!   Made only when asked for ([`create_release`]) and never replaced or
//!   deleted, as nothing made with another is trusted in its place. The public
//!   key is beside it as text, `firmware-signing.pub`: the SEC1 uncompressed
//!   point (65 bytes, `04‖X‖Y`) in hex. A copy goes into
//!   `firmware/signing/firmware-signing.pub`, which the firmware build embeds.
//!
//! Up to version 0.5.0 one key was both, in the release key's file. A role
//! with no file of its own uses the other's key, and starts as a copy of it, so
//! slots already filled and firmware already built stay good.
//!
//! The service signs each image as it sends it ([`SigningKey::sign`]). What
//! is signed binds the image to its version, so an old signed image can't
//! be passed off as a new one (the node refuses versions older than its
//! own, docs/ota.md §9):
//!
//! ```text
//! "roamba-fw-sig-v1" (16 bytes ASCII) ‖ version major, minor, patch (3)
//!   ‖ size u32 LE (4) ‖ SHA-256 of the image (32)        = 55 bytes
//! ```
//!
//! signed with ECDSA P-256 over SHA-256 of those 55 bytes; the signature
//! travels as `r‖s`, 32 bytes each, big-endian.

// =============================================================================
// Imports
// =============================================================================

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use p256::ecdsa::signature::{Signer, Verifier};
use p256::ecdsa::{Signature, VerifyingKey};
use thiserror::Error;

use crate::private_files;

// =============================================================================
// Constants
// =============================================================================

/// The first node firmware that checks signatures (and takes only signed
/// updates): older nodes get the unsigned `UPDATE_BEGIN`.
pub const SIGNED_FIRMWARE: [u8; 3] = [0, 11, 13];

/// The first node firmware with key slots (protocol/tunnel.md §20): it checks
/// an update with the slot key, older ones with the key built into them.
pub const SLOTS_FIRMWARE: [u8; 3] = [0, 12, 0];

/// What starts every signed message, kept byte-for-byte from the project's old name (docs/rename.md): it is
/// protocol, not branding: nodes in the field check
/// signatures over it.
pub const MESSAGE_TAG: &[u8; 16] = b"roamba-fw-sig-v1";

/// The signed message's length.
pub const MESSAGE_LEN: usize = 16 + 3 + 4 + 32;

/// The slot key's file name.
pub const SLOT_KEY_FILE: &str = "slot-signing.key";

/// The release key's file name.
pub const KEY_FILE: &str = "firmware-signing.key";

/// The release key's public key's file name (beside it, and in the
/// firmware's `signing` folder).
pub const PUBLIC_FILE: &str = "firmware-signing.pub";

/// How to make the key, as the window and errors say it.
pub const MAKE_COMMAND: &str = "blueteeth-service --make-signing-key";

// =============================================================================
// Types
// =============================================================================

/// One of this PC's signing keys.
pub struct SigningKey(p256::ecdsa::SigningKey);

/// Why the signing key couldn't be made or read.
#[derive(Debug, Error)]
pub enum SigningError {
    /// No place for it (no `%LOCALAPPDATA%` or home folder).
    #[error("no folder for the firmware signing key")]
    NoFolder,
    /// There's no key yet.
    #[error("there's no firmware signing key on this PC; make one with `{MAKE_COMMAND}`")]
    Missing,
    /// The key file isn't a key.
    #[error("{0} isn't a firmware signing key")]
    Invalid(PathBuf),
    /// A file couldn't be read or written.
    #[error("{path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: io::Error,
    },
}

/// What [`create`] or [`create_release`] found or made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Created {
    /// Whether the key was made now (false: it was there already, or is the
    /// other role's).
    pub made: bool,
    /// The public key, SEC1 uncompressed.
    pub public: [u8; 65],
}

impl std::fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the private key.
        write!(f, "SigningKey({})", fingerprint(&self.public()))
    }
}

// =============================================================================
// Public API
// =============================================================================

impl SigningKey {
    /// The key from its 32-byte scalar.
    ///
    /// # Errors
    /// `None` if the bytes aren't a valid P-256 private key.
    #[must_use]
    pub fn from_bytes(bytes: &[u8; 32]) -> Option<Self> {
        p256::ecdsa::SigningKey::from_slice(bytes).ok().map(Self)
    }

    /// A new random key.
    ///
    /// # Errors
    /// The system's random source failed.
    pub fn random() -> io::Result<Self> {
        loop {
            let mut bytes = [0u8; 32];
            getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
            // Zero or past the group order: vanishingly rare; draw again.
            if let Some(key) = Self::from_bytes(&bytes) {
                bytes.fill(0);
                return Ok(key);
            }
        }
    }

    /// The public key, SEC1 uncompressed (`04‖X‖Y`).
    #[must_use]
    pub fn public(&self) -> [u8; 65] {
        let point = self.0.verifying_key().to_sec1_point(false);
        let mut out = [0u8; 65];
        out.copy_from_slice(point.as_bytes());
        out
    }

    /// Signs an image: `r‖s` over [`message`].
    #[must_use]
    pub fn sign(&self, version: [u8; 3], size: u32, sha256: &[u8; 32]) -> [u8; 64] {
        let signature: Signature = self.0.sign(&message(version, size, sha256));
        let mut out = [0u8; 64];
        out.copy_from_slice(&signature.to_bytes());
        out
    }

    /// Signs any `message` (a release manifest's, `crate::updates`):
    /// ECDSA P-256 over its SHA-256, `r‖s`.
    #[must_use]
    pub fn sign_bytes(&self, message: &[u8]) -> [u8; 64] {
        let signature: Signature = self.0.sign(message);
        let mut out = [0u8; 64];
        out.copy_from_slice(&signature.to_bytes());
        out
    }

    fn to_bytes(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        out.copy_from_slice(&self.0.to_bytes());
        out
    }
}

/// The signed message for an image (see the module notes).
#[must_use]
pub fn message(version: [u8; 3], size: u32, sha256: &[u8; 32]) -> [u8; MESSAGE_LEN] {
    let mut out = [0u8; MESSAGE_LEN];
    out[..16].copy_from_slice(MESSAGE_TAG);
    out[16..19].copy_from_slice(&version);
    out[19..23].copy_from_slice(&size.to_le_bytes());
    out[23..].copy_from_slice(sha256);
    out
}

/// Whether `signature` is `public`'s over this image: what a node checks.
#[must_use]
pub fn verify(
    public: &[u8; 65],
    version: [u8; 3],
    size: u32,
    sha256: &[u8; 32],
    signature: &[u8; 64],
) -> bool {
    let Ok(key) = VerifyingKey::from_sec1_bytes(public) else {
        return false;
    };
    let Ok(signature) = Signature::from_slice(signature) else {
        return false;
    };
    key.verify(&message(version, size, sha256), &signature)
        .is_ok()
}

/// The keys' folder: `%ProgramData%\Blueteeth\signing` on Windows (in the
/// private data folder, so the service finds it whichever account it runs
/// as; it was `%LOCALAPPDATA%\Blueteeth\signing` before 0.3.0),
/// `~/.local/share/blueteeth/signing` elsewhere.
#[must_use]
pub fn default_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        Some(crate::private_files::data_folder()?.join("signing"))
    } else {
        let home = std::env::var_os("HOME").filter(|v| !v.is_empty())?;
        Some(PathBuf::from(home).join(".local/share/blueteeth/signing"))
    }
}

fn read_key(path: PathBuf) -> Result<SigningKey, SigningError> {
    let mut bytes = match private_files::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(SigningError::Missing),
        Err(source) => return Err(SigningError::Io { path, source }),
    };
    let key = <[u8; 32]>::try_from(bytes.as_slice())
        .ok()
        .and_then(|b| SigningKey::from_bytes(&b));
    bytes.fill(0);
    key.ok_or(SigningError::Invalid(path))
}

/// The key in the first of `files` that is in `dir`.
fn load_first(dir: &Path, files: [&str; 2]) -> Result<SigningKey, SigningError> {
    match read_key(dir.join(files[0])) {
        Err(SigningError::Missing) => read_key(dir.join(files[1])),
        other => other,
    }
}

/// Reads the slot key in `dir`.
///
/// # Errors
/// [`SigningError::Missing`] if there's none; otherwise why it can't be
/// read.
pub fn load(dir: &Path) -> Result<SigningKey, SigningError> {
    load_first(dir, [SLOT_KEY_FILE, KEY_FILE])
}

/// Reads the dev key (`crate::updates`) in the file at `path`: anywhere, as
/// it's for whoever builds, not for a server.
///
/// # Errors
/// As [`load`].
pub fn load_dev(path: &Path) -> Result<SigningKey, SigningError> {
    read_key(path.to_owned())
}

/// Makes the dev key in the file at `path` if there's none (never replacing
/// one). Its folder is made usable by this user only.
///
/// # Errors
/// Why the key couldn't be made or read.
pub fn create_dev(path: &Path) -> Result<Created, SigningError> {
    private_folder(path.parent().ok_or(SigningError::NoFolder)?)?;
    match read_key(path.to_owned()) {
        Err(SigningError::Missing) => {}
        found => {
            return found.map(|key| Created {
                made: false,
                public: key.public(),
            })
        }
    }
    let key = SigningKey::random().map_err(io_error(path))?;
    let mut bytes = key.to_bytes();
    let written = private_files::create_private(path, &bytes);
    bytes.fill(0);
    written.map_err(io_error(path))?;
    Ok(Created {
        made: true,
        public: key.public(),
    })
}

/// Reads the release key in `dir`.
///
/// # Errors
/// As [`load`].
pub fn load_release(dir: &Path) -> Result<SigningKey, SigningError> {
    load_first(dir, [KEY_FILE, SLOT_KEY_FILE])
}

/// What shows whether the slot key in `dir` is still the one read before:
/// the length and time of each file it may be in. Reads no key.
#[must_use]
pub fn stamp(dir: &Path) -> [Option<(u64, std::time::SystemTime)>; 2] {
    [SLOT_KEY_FILE, KEY_FILE].map(|file| {
        let found = std::fs::metadata(dir.join(file)).ok()?;
        Some((found.len(), found.modified().ok()?))
    })
}

/// The slot key's public key. `None` if there's no key.
#[must_use]
pub fn public_key(dir: &Path) -> Option<[u8; 65]> {
    load(dir).ok().map(|key| key.public())
}

/// The release key's public key, if this PC has a release key.
#[must_use]
pub fn release_public_key(dir: &Path) -> Option<[u8; 65]> {
    read_key(dir.join(KEY_FILE)).ok().map(|key| key.public())
}

fn io_error(path: &Path) -> impl Fn(io::Error) -> SigningError {
    let path = path.to_owned();
    move |source| SigningError::Io {
        path: path.clone(),
        source,
    }
}

/// Makes `dir`, usable by this user only.
fn private_folder(dir: &Path) -> Result<(), SigningError> {
    private_files::create_dir(dir).map_err(io_error(dir))?;
    if let Err(e) = private_files::restrict_folder(dir) {
        log::warn!("can't make {} usable by this user only: {e}", dir.display());
    }
    Ok(())
}

/// Makes the first of `files` in `dir` if it's missing, never replacing one:
/// a copy of the second, or a new key if that's missing too.
fn create_first(dir: &Path, files: [&str; 2]) -> Result<(SigningKey, bool), SigningError> {
    private_folder(dir)?;
    let path = dir.join(files[0]);
    match read_key(path.clone()) {
        Err(SigningError::Missing) => {}
        found => return found.map(|key| (key, false)),
    }
    let (key, made) = match read_key(dir.join(files[1])) {
        Ok(key) => (key, false),
        Err(SigningError::Missing) => (SigningKey::random().map_err(io_error(&path))?, true),
        Err(e) => return Err(e),
    };
    let mut bytes = key.to_bytes();
    let written = private_files::create_private(&path, &bytes);
    bytes.fill(0);
    match written {
        Ok(()) => Ok((key, made)),
        // Made by someone else meanwhile: use that one.
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok((read_key(path)?, false)),
        Err(source) => Err(SigningError::Io { path, source }),
    }
}

/// Makes the slot key in `dir` if there's none (never replacing one). The
/// folder is made usable by this user only.
///
/// # Errors
/// Why the key couldn't be made or read.
pub fn create(dir: &Path) -> Result<Created, SigningError> {
    let (key, made) = create_first(dir, [SLOT_KEY_FILE, KEY_FILE])?;
    Ok(Created {
        made,
        public: key.public(),
    })
}

/// Makes the release key in `dir` if there's none (never replacing one), and
/// writes its public key beside it if that's missing.
///
/// # Errors
/// Why the key couldn't be made or read.
pub fn create_release(dir: &Path) -> Result<Created, SigningError> {
    let (key, made) = create_first(dir, [KEY_FILE, SLOT_KEY_FILE])?;
    let public = key.public();
    let public_file = dir.join(PUBLIC_FILE);
    let current = fs::read_to_string(&public_file)
        .ok()
        .and_then(|t| parse_public(&t));
    if current != Some(public) {
        fs::write(&public_file, public_text(&public)).map_err(io_error(&public_file))?;
    }
    Ok(Created { made, public })
}

/// Replaces the slot key in `dir` with a new one (the old one is gone) and
/// returns its public key. The release key isn't touched: one that was both
/// until now stays as the release key.
///
/// # Errors
/// Why not; the key is then the one before.
pub fn replace(dir: &Path) -> Result<[u8; 65], SigningError> {
    private_folder(dir)?;
    let path = dir.join(SLOT_KEY_FILE);
    let key = SigningKey::random().map_err(io_error(&path))?;
    let mut bytes = key.to_bytes();
    let written = private_files::write_private(&path, &bytes);
    bytes.fill(0);
    written.map_err(io_error(&path))?;
    Ok(key.public())
}

/// The public key file's text: a comment, then the key in hex.
#[must_use]
pub fn public_text(public: &[u8; 65]) -> String {
    let hex = crate::hex::encode(public);
    format!(
        "# Blueteeth firmware signing public key: ECDSA P-256, SEC1 uncompressed, hex.\n\
         # Made by `{MAKE_COMMAND}`; the firmware build embeds it (docs/ota.md §9).\n\
         {hex}\n"
    )
}

/// The key in a public key file's text: the first line that isn't a
/// comment, 130 hex digits starting `04`.
#[must_use]
pub fn parse_public(text: &str) -> Option<[u8; 65]> {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))?;
    if line.len() != 130 || !line.is_ascii() {
        return None;
    }
    let mut out = [0u8; 65];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&line[2 * i..2 * i + 2], 16).ok()?;
    }
    (out[0] == 4 && VerifyingKey::from_sec1_bytes(&out).is_ok()).then_some(out)
}

/// A short name for a public key: the first 8 bytes of its SHA-256, hex,
/// in pairs (`3f2a·91c0·…`). Not secret.
#[must_use]
pub fn fingerprint(public: &[u8; 65]) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(public);
    hash[..8]
        .chunks(2)
        .map(|p| format!("{:02x}{:02x}", p[0], p[1]))
        .collect::<Vec<_>>()
        .join(":")
}

/// Copies the public key to `target` (the firmware's
/// `signing/firmware-signing.pub`). Writes it if missing or the same key;
/// refuses to replace a different key there.
///
/// # Errors
/// Why it wasn't written, as a sentence.
pub fn export_public(public: &[u8; 65], target: &Path) -> Result<bool, String> {
    if let Ok(text) = fs::read_to_string(target) {
        return match parse_public(&text) {
            Some(there) if there == *public => Ok(false),
            Some(_) => Err(format!(
                "{} holds a different public key; not replaced. If this PC's key is the one to \
                 use from now on, delete that file and run this again (nodes on the old key's \
                 firmware then take updates only after one USB drive flash).",
                target.display()
            )),
            None => Err(format!(
                "{} isn't a public key file; not replaced",
                target.display()
            )),
        };
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    fs::write(target, public_text(public)).map_err(|e| format!("{}: {e}", target.display()))?;
    Ok(true)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    fn temporary_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("blueteeth-signing-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn test_key() -> SigningKey {
        SigningKey::from_bytes(&[0x11; 32]).unwrap()
    }

    #[test]
    fn the_message_is_tag_version_size_hash() {
        let m = message([0, 11, 13], 0x0011_2233, &[0xAB; 32]);
        assert_eq!(m.len(), 55);
        assert_eq!(&m[..16], b"roamba-fw-sig-v1");
        assert_eq!(&m[16..19], &[0, 11, 13]);
        assert_eq!(&m[19..23], &[0x33, 0x22, 0x11, 0x00]);
        assert_eq!(&m[23..], &[0xAB; 32]);
    }

    #[test]
    fn signatures_verify_and_tampering_is_refused() {
        let key = test_key();
        let public = key.public();
        let hash = [0x42; 32];
        let signature = key.sign([0, 11, 13], 1000, &hash);
        assert!(verify(&public, [0, 11, 13], 1000, &hash, &signature));
        // Another image, size, version or key: refused.
        let mut other = hash;
        other[31] ^= 1;
        assert!(!verify(&public, [0, 11, 13], 1000, &other, &signature));
        assert!(!verify(&public, [0, 11, 13], 1001, &hash, &signature));
        assert!(!verify(&public, [0, 11, 14], 1000, &hash, &signature));
        assert!(!verify(&public, [0, 11, 12], 1000, &hash, &signature));
        let wrong = SigningKey::from_bytes(&[0x22; 32]).unwrap().public();
        assert!(!verify(&wrong, [0, 11, 13], 1000, &hash, &signature));
        let mut bent = signature;
        bent[63] ^= 1;
        assert!(!verify(&public, [0, 11, 13], 1000, &hash, &bent));
        assert!(!verify(&public, [0, 11, 13], 1000, &hash, &[0; 64]));
        let mut bad_point = public;
        bad_point[64] ^= 1;
        assert!(!verify(&bad_point, [0, 11, 13], 1000, &hash, &signature));
    }

    #[test]
    fn public_key_text_round_trips() {
        let public = test_key().public();
        let text = public_text(&public);
        assert!(text.starts_with("# "));
        assert_eq!(parse_public(&text), Some(public));
        assert_eq!(parse_public("# nothing\n"), None);
        assert_eq!(parse_public("04abcd\n"), None);
        let not_on_curve = format!("04{}", "11".repeat(64));
        assert_eq!(parse_public(&not_on_curve), None);
        assert_eq!(fingerprint(&public).len(), 19);
        assert!(!format!("{:?}", test_key()).contains("1111111111"));
    }

    #[test]
    fn the_release_key_is_made_once_and_never_replaced() {
        let dir = temporary_dir("create");
        assert!(matches!(load_release(&dir), Err(SigningError::Missing)));
        assert_eq!(release_public_key(&dir), None);
        let first = create_release(&dir).unwrap();
        assert!(first.made);
        let key_bytes = fs::read(dir.join(KEY_FILE)).unwrap();
        assert_eq!(key_bytes.len(), 32);
        let public_file = dir.join(PUBLIC_FILE);
        let beside = || parse_public(&fs::read_to_string(&public_file).unwrap());
        assert_eq!(beside(), Some(first.public));
        assert_eq!(release_public_key(&dir), Some(first.public));
        // Again: the same key, the file untouched.
        let second = create_release(&dir).unwrap();
        assert!(!second.made);
        assert_eq!(second.public, first.public);
        assert_eq!(fs::read(dir.join(KEY_FILE)).unwrap(), key_bytes);
        // A lost .pub is written again from the key.
        fs::remove_file(&public_file).unwrap();
        assert_eq!(create_release(&dir).unwrap().public, first.public);
        assert_eq!(beside(), Some(first.public));
        // The low-level write refuses to replace it too.
        let e = private_files::create_private(&dir.join(KEY_FILE), &[0x33; 32]).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(dir.join(KEY_FILE)).unwrap(), key_bytes);
        let names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 2, "no temporary files left: {names:?}");
        // What it signs, its public key verifies.
        let key = load_release(&dir).unwrap();
        let signature = key.sign([1, 2, 3], 4, &[5; 32]);
        assert!(verify(&first.public, [1, 2, 3], 4, &[5; 32], &signature));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_dev_key_is_made_once_where_it_is_asked_for() {
        let dir = temporary_dir("dev");
        let path = dir.join("dev-channel.key");
        assert!(matches!(load_dev(&path), Err(SigningError::Missing)));
        let first = create_dev(&path).unwrap();
        assert!(first.made);
        assert_eq!(load_dev(&path).unwrap().public(), first.public);
        let again = create_dev(&path).unwrap();
        assert_eq!((again.made, again.public), (false, first.public));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_slot_keys_leave_the_release_key_alone() {
        let dir = temporary_dir("roles");
        // One key for both, as up to 0.5.0: both roles use it.
        private_files::create_dir(&dir).unwrap();
        fs::write(dir.join(KEY_FILE), [0x11; 32]).unwrap();
        let both = test_key().public();
        assert_eq!(public_key(&dir), Some(both), "slots already filled with it");
        let created = create(&dir).unwrap();
        assert_eq!((created.made, created.public), (false, both));
        // New keys, twice: only the slot key changes.
        let first = replace(&dir).unwrap();
        let second = replace(&dir).unwrap();
        assert!(first != both && second != first);
        assert_eq!(public_key(&dir), Some(second));
        assert_eq!(create(&dir).unwrap().public, second);
        assert_eq!(release_public_key(&dir), Some(both));
        assert_eq!(load_release(&dir).unwrap().public(), both);
        let _ = fs::remove_dir_all(&dir);
        // A PC that never signs releases has no release key until it's asked
        // for; then it's the key its nodes know.
        let slot = create(&dir).unwrap();
        assert!(slot.made);
        assert_eq!(release_public_key(&dir), None);
        assert_eq!(create_release(&dir).unwrap().public, slot.public);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_key_file_is_refused_not_replaced() {
        for (file, make) in [
            (KEY_FILE, create_release as fn(&Path) -> _),
            (SLOT_KEY_FILE, create as fn(&Path) -> _),
        ] {
            let dir = temporary_dir("damaged");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(file), b"short").unwrap();
            let made: Result<Created, SigningError> = make(&dir);
            assert!(matches!(made, Err(SigningError::Invalid(_))));
            assert_eq!(fs::read(dir.join(file)).unwrap(), b"short");
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn the_public_key_is_exported_but_never_swapped() {
        let dir = temporary_dir("export");
        let target = dir.join("firmware").join("signing").join(PUBLIC_FILE);
        let public = test_key().public();
        assert_eq!(export_public(&public, &target), Ok(true));
        assert_eq!(export_public(&public, &target), Ok(false), "same key");
        let other = SigningKey::from_bytes(&[0x22; 32]).unwrap().public();
        assert!(export_public(&other, &target).is_err());
        assert_eq!(
            parse_public(&fs::read_to_string(&target).unwrap()),
            Some(public)
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
