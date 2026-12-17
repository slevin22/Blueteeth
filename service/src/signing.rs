//! Signed firmware updates (docs/ota.md §9, protocol/tunnel.md §9).
//!
//! This PC has one firmware signing key pair (ECDSA P-256), made once:
//!
//! - the private key in `%LOCALAPPDATA%\Blueteeth\signing\firmware-signing.key`
//!   (`~/.local/share/blueteeth/signing/` elsewhere): the 32-byte scalar, in a
//!   folder only this user can use. Never replaced once made, never logged.
//! - the public key beside it, `firmware-signing.pub`, as text: the SEC1
//!   uncompressed point (65 bytes, `04‖X‖Y`) in hex. A copy goes into
//!   `firmware/signing/firmware-signing.pub`, which the firmware build
//!   embeds.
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

/// What starts every signed message, kept byte-for-byte from the project's old name (docs/rename.md): it is
/// protocol, not branding: nodes in the field check
/// signatures over it.
pub const MESSAGE_TAG: &[u8; 16] = b"roamba-fw-sig-v1";

/// The signed message's length.
pub const MESSAGE_LEN: usize = 16 + 3 + 4 + 32;

/// The private key's file name.
pub const KEY_FILE: &str = "firmware-signing.key";

/// The public key's file name (beside the private key, and in the
/// firmware's `signing` folder).
pub const PUBLIC_FILE: &str = "firmware-signing.pub";

/// How to make the key, as the window and errors say it.
pub const MAKE_COMMAND: &str = "blueteeth-service --make-signing-key";

// =============================================================================
// Types
// =============================================================================

/// This PC's firmware signing key.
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

/// What [`create`] found or made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Created {
    /// Whether the key was made now (false: it was there already).
    pub made: bool,
    /// The public key, SEC1 uncompressed.
    pub public: [u8; 65],
    /// The public key file beside the private key.
    pub public_file: PathBuf,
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

/// The key's folder: `%ProgramData%\Blueteeth\signing` on Windows (in the
/// private data folder, so the service finds it whichever account it runs
/// as; it was `%LOCALAPPDATA%\Blueteeth\signing` until 2026-12-17, and
/// [`crate::migrate`] moves it), `~/.local/share/blueteeth/signing`
/// elsewhere.
#[must_use]
pub fn default_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        Some(crate::private_files::data_folder()?.join("signing"))
    } else {
        let home = std::env::var_os("HOME").filter(|v| !v.is_empty())?;
        Some(PathBuf::from(home).join(".local/share/blueteeth/signing"))
    }
}

/// Reads the key in `dir`.
///
/// # Errors
/// [`SigningError::Missing`] if there's none; otherwise why it can't be
/// read.
pub fn load(dir: &Path) -> Result<SigningKey, SigningError> {
    let path = dir.join(KEY_FILE);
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

/// The public key in `dir`, from the `.pub` beside the private key, or
/// from the private key if that's missing. `None` if there's no key.
#[must_use]
pub fn public_key(dir: &Path) -> Option<[u8; 65]> {
    if dir.join(KEY_FILE).exists() {
        fs::read_to_string(dir.join(PUBLIC_FILE))
            .ok()
            .and_then(|t| parse_public(&t))
            .or_else(|| load(dir).ok().map(|k| k.public()))
    } else {
        None
    }
}

/// Makes the key in `dir` if there's none (never replacing one), and
/// writes its public key beside it if that's missing. The folder is made
/// usable by this user only.
///
/// # Errors
/// Why the key couldn't be made or read.
pub fn create(dir: &Path) -> Result<Created, SigningError> {
    let io_error = |path: &Path| {
        let path = path.to_owned();
        move |source| SigningError::Io { path, source }
    };
    private_files::create_dir(dir).map_err(io_error(dir))?;
    if let Err(e) = private_files::restrict_folder(dir) {
        log::warn!("can't make {} usable by this user only: {e}", dir.display());
    }
    let key_path = dir.join(KEY_FILE);
    let (key, made) = match load(dir) {
        Ok(key) => (key, false),
        Err(SigningError::Missing) => {
            let key = SigningKey::random().map_err(io_error(&key_path))?;
            let mut bytes = key.to_bytes();
            let written = private_files::create_private(&key_path, &bytes);
            bytes.fill(0);
            match written {
                Ok(()) => (key, true),
                // Made by someone else meanwhile: use that one.
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (load(dir)?, false),
                Err(source) => {
                    return Err(SigningError::Io {
                        path: key_path,
                        source,
                    })
                }
            }
        }
        Err(e) => return Err(e),
    };
    let public = key.public();
    let public_file = dir.join(PUBLIC_FILE);
    let current = fs::read_to_string(&public_file)
        .ok()
        .and_then(|t| parse_public(&t));
    if current != Some(public) {
        fs::write(&public_file, public_text(&public)).map_err(io_error(&public_file))?;
    }
    Ok(Created {
        made,
        public,
        public_file,
    })
}

/// The public key file's text: a comment, then the key in hex.
#[must_use]
pub fn public_text(public: &[u8; 65]) -> String {
    let hex: String = public.iter().map(|b| format!("{b:02x}")).collect();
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
    fn the_key_is_made_once_and_never_replaced() {
        let dir = temporary_dir("create");
        assert!(matches!(load(&dir), Err(SigningError::Missing)));
        assert_eq!(public_key(&dir), None);
        let first = create(&dir).unwrap();
        assert!(first.made);
        let key_bytes = fs::read(dir.join(KEY_FILE)).unwrap();
        assert_eq!(key_bytes.len(), 32);
        assert_eq!(
            parse_public(&fs::read_to_string(&first.public_file).unwrap()),
            Some(first.public)
        );
        assert_eq!(public_key(&dir), Some(first.public));
        // Again: the same key, the file untouched.
        let second = create(&dir).unwrap();
        assert!(!second.made);
        assert_eq!(second.public, first.public);
        assert_eq!(fs::read(dir.join(KEY_FILE)).unwrap(), key_bytes);
        // A lost .pub is written again from the key.
        fs::remove_file(&first.public_file).unwrap();
        assert_eq!(public_key(&dir), Some(first.public));
        assert_eq!(create(&dir).unwrap().public, first.public);
        assert!(first.public_file.exists());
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
        let key = load(&dir).unwrap();
        let signature = key.sign([1, 2, 3], 4, &[5; 32]);
        assert!(verify(&first.public, [1, 2, 3], 4, &[5; 32], &signature));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_key_file_is_refused_not_replaced() {
        let dir = temporary_dir("damaged");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(KEY_FILE), b"short").unwrap();
        assert!(matches!(load(&dir), Err(SigningError::Invalid(_))));
        assert!(create(&dir).is_err());
        assert_eq!(fs::read(dir.join(KEY_FILE)).unwrap(), b"short");
        let _ = fs::remove_dir_all(&dir);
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
