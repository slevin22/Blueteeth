//! Export and import pairings (docs/gui-plan.md §9, "Pairings file,
//! diagnostics and reset"): the master copy of the bonds and the shared
//! Bluetooth identity, written by the service to a file encrypted with the
//! owner's passphrase. The page never sees a key: it sends the passphrase
//! (and, to import, the encrypted file) and gets back a path and counts.
//!
//! # File format (`.blueteeth`, version 1)
//!
//! All integers little-endian.
//!
//! | Bytes | Field |
//! |---|---|
//! | 8 | magic `RoambaPF` |
//! | 1 | version, 1 |
//! | 4 | PBKDF2 iterations (u32); written as [`ITERATIONS`], read up to [`MAX_ITERATIONS`] |
//! | 16 | salt, random |
//! | 12 | nonce, random |
//! | rest | ChaCha20-Poly1305 ciphertext of the payload, then its 16-byte tag |
//!
//! The key is PBKDF2-HMAC-SHA256 (RFC 8018) of the passphrase's UTF-8
//! bytes, as typed (no normalisation), with the salt and iteration count:
//! 32 bytes. The 41 header bytes are the associated data, so changing any
//! of them fails the tag like a wrong passphrase does. 600 000 iterations
//! is OWASP's 2023 figure for PBKDF2-HMAC-SHA256.
//!
//! The payload (plain, inside the encryption): `RMP1`; u16 bond count, each
//! a u16-length bond record exactly as `bonds.bin` keeps it (the node's
//! `BOND_RECORD`, `protocol/tunnel.md` §12) and a u8-length name (UTF-8);
//! then u8 1 and the 38 shared identity bytes (address, IR, ER, §15), or
//! u8 0 if the service had none. Which nodes held each bond isn't kept: it
//! belongs to the computer the file came from.
//!
//! # Import
//!
//! Each bond goes into the master copy, replacing a different record for
//! the same address (a file has no dates, so the file wins; the answer
//! counts them), and is pushed to every connected node; the others get it
//! at their next sync. The identity is taken only if the service has none
//! yet: nodes are never switched to another identity behind the owner's
//! back ("kept this PC's shared identity").
//!
//! Key material never goes to the log, the window or `Debug` output; the
//! passphrase, the key and the plain payload are zeroed once used.

// =============================================================================
// Imports
// =============================================================================

use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::{Instant, SystemTime};

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hmac::{Hmac, Mac};
use log::{info, warn};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::Sha256;
use thiserror::Error;

use super::pairing::Refused;
use super::tools::{create_new, date_stamp, output_dir};
use super::Shared;
use crate::tunnel::bonds::{self, Imported};
use crate::tunnel::identity;
use crate::tunnel::message::{BondRecord, SharedIdentity, IDENTITY_LEN, MAX_BOND_RECORD};

// =============================================================================
// Constants
// =============================================================================

/// The file's first bytes, kept byte-for-byte from the project's old name (docs/rename.md): it is
/// protocol, not branding: pairings files saved before the
/// rename are still read.
pub const FILE_MAGIC: &[u8; 8] = b"RoambaPF";

/// The file format's version.
pub const FILE_VERSION: u8 = 1;

/// PBKDF2 iterations written.
pub const ITERATIONS: u32 = 600_000;

/// Most PBKDF2 iterations a file may ask for (so a made-up file can't keep
/// the service busy for minutes).
pub const MAX_ITERATIONS: u32 = 10_000_000;

/// Shortest passphrase, characters.
pub const MIN_PASSPHRASE: usize = 8;

/// Longest passphrase, bytes.
pub const MAX_PASSPHRASE: usize = 1024;

/// Largest file imported.
pub const MAX_FILE: usize = 1024 * 1024;

/// Largest import request: the file in base64, the passphrase and the JSON
/// around them.
pub const MAX_IMPORT_BODY: usize = MAX_FILE.div_ceil(3) * 4 + 4096;

/// The file's extension.
pub const EXTENSION: &str = "blueteeth";

const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;
const KEY_LEN: usize = 32;
/// Magic, version, iterations, salt, nonce.
const HEADER_LEN: usize = 8 + 1 + 4 + SALT_LEN + NONCE_LEN;

const PAYLOAD_MAGIC: &[u8; 4] = b"RMP1";

/// What the window shows for any file that doesn't open.
const WRONG: &str = "Wrong passphrase, or not a Blueteeth pairings file";

// =============================================================================
// Types
// =============================================================================

/// What a pairings file holds. `Debug` shows addresses only (as
/// [`BondRecord`] and [`SharedIdentity`] do).
#[derive(Debug, Default)]
pub struct Pairings {
    /// Bond records and the devices' names.
    pub bonds: Vec<(BondRecord, String)>,
    /// The shared identity, if the service had one.
    pub identity: Option<SharedIdentity>,
}

/// Why a pairings file couldn't be made or opened.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BackupError {
    /// No random numbers for the salt and nonce.
    #[error("no random numbers: {0}")]
    Random(String),
    /// The passphrase is wrong, or the file isn't one (or was changed).
    #[error("wrong passphrase, or not a Blueteeth pairings file")]
    WontOpen,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportBody {
    passphrase: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportBody {
    passphrase: String,
    file_base64: String,
}

// =============================================================================
// Public API: the file
// =============================================================================

impl Pairings {
    /// The plain payload (keys and all: zero it when done).
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = PAYLOAD_MAGIC.to_vec();
        let count = self.bonds.len().min(usize::from(u16::MAX));
        out.extend_from_slice(&u16::try_from(count).unwrap_or(u16::MAX).to_le_bytes());
        for (record, name) in self.bonds.iter().take(count) {
            let bytes = record.as_bytes();
            out.extend_from_slice(&u16::try_from(bytes.len()).unwrap_or(0).to_le_bytes());
            out.extend_from_slice(bytes);
            let name = cut(name, usize::from(u8::MAX));
            out.push(u8::try_from(name.len()).unwrap_or(0));
            out.extend_from_slice(name.as_bytes());
        }
        match &self.identity {
            Some(identity) => {
                out.push(1);
                out.extend_from_slice(identity.as_bytes());
            }
            None => out.push(0),
        }
        out
    }

    /// Reads a plain payload; `None` if it isn't one.
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut rest = bytes.strip_prefix(PAYLOAD_MAGIC)?;
        let mut take = |count: usize| -> Option<&[u8]> {
            let (head, tail) = rest.split_at_checked(count)?;
            rest = tail;
            Some(head)
        };
        let mut pairings = Self::default();
        let count = u16::from_le_bytes(take(2)?.try_into().ok()?);
        for _ in 0..count {
            let length = usize::from(u16::from_le_bytes(take(2)?.try_into().ok()?));
            if length > MAX_BOND_RECORD {
                return None;
            }
            let record = BondRecord::new(take(length)?.to_vec())?;
            let name_length = usize::from(*take(1)?.first()?);
            let name = String::from_utf8_lossy(take(name_length)?).into_owned();
            pairings.bonds.push((record, name));
        }
        pairings.identity = match take(1)?.first()? {
            0 => None,
            1 => Some(SharedIdentity::from_slice(take(IDENTITY_LEN)?)?),
            _ => return None,
        };
        rest.is_empty().then_some(pairings)
    }
}

/// Encrypts a payload with the passphrase (see the module notes).
///
/// # Errors
/// [`BackupError::Random`] if there are no random numbers.
pub fn seal(payload: &[u8], passphrase: &str) -> Result<Vec<u8>, BackupError> {
    seal_with(payload, passphrase, ITERATIONS)
}

/// Decrypts a file with the passphrase. The payload holds keys: zero it
/// when done.
///
/// # Errors
/// [`BackupError::WontOpen`] for a wrong passphrase, or a file that isn't
/// one, was cut short or was changed.
pub fn open(file: &[u8], passphrase: &str) -> Result<Vec<u8>, BackupError> {
    if file.len() < HEADER_LEN + TAG_LEN || file.len() > MAX_FILE {
        return Err(BackupError::WontOpen);
    }
    let (header, sealed) = file.split_at(HEADER_LEN);
    if &header[..8] != FILE_MAGIC || header[8] != FILE_VERSION {
        return Err(BackupError::WontOpen);
    }
    let iterations = u32::from_le_bytes([header[9], header[10], header[11], header[12]]);
    if iterations == 0 || iterations > MAX_ITERATIONS {
        return Err(BackupError::WontOpen);
    }
    let salt = &header[13..13 + SALT_LEN];
    let mut nonce = [0; NONCE_LEN];
    nonce.copy_from_slice(&header[13 + SALT_LEN..]);
    let cipher = cipher(passphrase, salt, iterations).ok_or(BackupError::WontOpen)?;
    cipher
        .decrypt(
            &Nonce::from(nonce),
            Payload {
                msg: sealed,
                aad: header,
            },
        )
        .map_err(|_| BackupError::WontOpen)
}

/// PBKDF2-HMAC-SHA256 (RFC 8018 §5.2), one 32-byte block. `None` only if
/// HMAC refuses the key, which it doesn't for any length.
#[must_use]
pub fn pbkdf2_sha256(passphrase: &[u8], salt: &[u8], iterations: u32) -> Option<[u8; KEY_LEN]> {
    let prf = <Hmac<Sha256> as KeyInit>::new_from_slice(passphrase).ok()?;
    let mut first = prf.clone();
    first.update(salt);
    first.update(&1u32.to_be_bytes());
    let mut u: [u8; KEY_LEN] = first.finalize().into_bytes().into();
    let mut out = u;
    for _ in 1..iterations {
        let mut next = prf.clone();
        next.update(&u);
        u = next.finalize().into_bytes().into();
        for (o, b) in out.iter_mut().zip(u) {
            *o ^= b;
        }
    }
    u.fill(0);
    std::hint::black_box(&mut u);
    Some(out)
}

/// Standard base64 (RFC 4648, `+/`, padded or not) to bytes; `None` if it
/// isn't. Whitespace is skipped.
#[must_use]
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    fn value(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some(u32::from(c - b'A')),
            b'a'..=b'z' => Some(u32::from(c - b'a') + 26),
            b'0'..=b'9' => Some(u32::from(c - b'0') + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let body = clean
        .strip_suffix(b"==")
        .or_else(|| clean.strip_suffix(b"="));
    let body = body.unwrap_or(&clean);
    if body.len() % 4 == 1 || (body.len() != clean.len() && clean.len() % 4 != 0) {
        return None;
    }
    let mut out = Vec::with_capacity(body.len() / 4 * 3 + 2);
    for chunk in body.chunks(4) {
        let mut n = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            n |= value(c)? << (18 - 6 * i);
        }
        let bytes = n.to_be_bytes();
        out.extend_from_slice(&bytes[1..chunk.len()]);
    }
    Some(out)
}

// =============================================================================
// Public API: the window's requests
// =============================================================================

impl Shared {
    /// `POST /api/v1/pairings/export` `{passphrase}`.
    pub(super) fn export_pairings_route(&self, body: &[u8]) -> Result<Value, Refused> {
        let request: ExportBody = serde_json::from_slice(body)
            .map_err(|_| refused(400, "send {\"passphrase\": \"…\"}"))?;
        let passphrase = Secret(request.passphrase);
        check_passphrase(&passphrase.0)?;
        self.export_pairings(&passphrase.0, &output_dir()?)
    }

    /// `POST /api/v1/pairings/import` `{passphrase, file_base64}`.
    pub(super) fn import_pairings_route(&self, body: &[u8]) -> Result<Value, Refused> {
        let request: ImportBody = serde_json::from_slice(body)
            .map_err(|_| refused(400, "send {\"passphrase\": \"…\", \"file_base64\": \"…\"}"))?;
        let passphrase = Secret(request.passphrase);
        let file = base64_decode(&request.file_base64)
            .ok_or_else(|| refused(400, "That file couldn't be read; choose it again"))?;
        if file.len() > MAX_FILE {
            return Err(refused(
                413,
                "That file is too big to be a Blueteeth pairings file",
            ));
        }
        self.import_pairings(&passphrase.0, &file)
    }

    /// Writes the pairings file in `dir` (`Blueteeth pairings YYYY-MM-DD.blueteeth`,
    /// never over another file). Answers `{path, count, identity}`.
    ///
    /// # Errors
    /// [`Refused`]: 409 with nothing to export, 500 if the file can't be
    /// made.
    pub fn export_pairings(&self, passphrase: &str, dir: &Path) -> Result<Value, Refused> {
        let pairings = Pairings {
            bonds: self
                .bonds()
                .entries()
                .map(|(_, entry)| (entry.record.clone(), entry.name.clone()))
                .collect(),
            identity: self.identity().shared().cloned(),
        };
        if pairings.bonds.is_empty() && pairings.identity.is_none() {
            return Err(refused(409, "There are no pairings to export yet"));
        }
        let mut payload = pairings.encode();
        let sealed = seal(&payload, passphrase);
        payload.fill(0);
        std::hint::black_box(&mut payload);
        let sealed = sealed.map_err(|e| {
            warn!("window: can't export pairings: {e}");
            refused(500, "Couldn't encrypt the pairings file")
        })?;
        let stem = format!("Blueteeth pairings {}", date_stamp(SystemTime::now()));
        let path = write_new(dir, &stem, EXTENSION, &sealed).map_err(|e| {
            warn!(
                "window: can't write the pairings file in {}: {e}",
                dir.display()
            );
            refused(
                500,
                &format!("Couldn't write the file in {}: {e}", dir.display()),
            )
        })?;
        let count = pairings.bonds.len();
        let identity = pairings.identity.is_some();
        info!(
            "window: exported {count} pairing(s){} to {}",
            if identity {
                " and the shared Bluetooth address"
            } else {
                ""
            },
            path.display()
        );
        Ok(json!({
            "path": path.display().to_string(),
            "count": count,
            "identity": identity,
        }))
    }

    /// Opens a pairings file and merges it (see the module notes). Answers
    /// `{added, replaced, unchanged, identity: "adopted"|"kept"|"none"}`.
    ///
    /// # Errors
    /// [`Refused`] (400) for a wrong passphrase or a file that isn't one.
    pub fn import_pairings(&self, passphrase: &str, file: &[u8]) -> Result<Value, Refused> {
        let mut payload = open(file, passphrase).map_err(|_| refused(400, WRONG))?;
        let pairings = Pairings::decode(&payload);
        payload.fill(0);
        std::hint::black_box(&mut payload);
        let pairings = pairings.ok_or_else(|| refused(400, WRONG))?;

        let (mut added, mut replaced, mut unchanged) = (0usize, 0usize, 0usize);
        {
            let mut book = self.bonds();
            let mut all = bonds::Outcome::default();
            for (record, name) in pairings.bonds {
                let (outcome, what) = book.import(record, &name);
                match what {
                    Imported::Added => added += 1,
                    Imported::Replaced => replaced += 1,
                    Imported::Same => unchanged += 1,
                }
                all.changed |= outcome.changed;
                all.sends.extend(outcome.sends);
            }
            self.apply_imported_bonds(&book, all);
        }
        let identity = match pairings.identity {
            None => "none",
            Some(shared) => {
                let mut book = self.identity();
                match book.adopt(shared, Instant::now()) {
                    Some(outcome) => {
                        self.apply_imported_identity(&book, outcome);
                        "adopted"
                    }
                    None => "kept",
                }
            }
        };
        info!(
            "window: imported pairings: {added} added, {replaced} replaced, {unchanged} unchanged; shared Bluetooth address {}",
            match identity {
                "adopted" => "taken from the file",
                "kept" => "kept (this PC's)",
                _ => "not in the file",
            }
        );
        Ok(json!({
            "added": added,
            "replaced": replaced,
            "unchanged": unchanged,
            "identity": identity,
        }))
    }

    /// Writes `bonds.bin` if the master copy changed and sends the pushes
    /// (as the pairing code does after a node's change).
    fn apply_imported_bonds(&self, book: &bonds::BondBook, outcome: bonds::Outcome) {
        if outcome.changed {
            let path = self
                .bond_file
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if let Some(path) = path {
                if let Err(e) = book.save(&path) {
                    warn!("bonds: can't write {}: {e}", path.display());
                }
            }
        }
        self.send_all(outcome.sends);
    }

    /// Writes `identity.bin` and sends the pushes.
    pub(super) fn apply_imported_identity(
        &self,
        book: &identity::IdentityBook,
        outcome: identity::Outcome,
    ) {
        if outcome.changed {
            let path = self
                .identity_file
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if let Some(path) = path {
                if let Err(e) = book.save(&path) {
                    warn!("identity: can't write {}: {e}", path.display());
                }
            }
        }
        self.send_all(outcome.sends);
    }

    fn send_all(&self, sends: Vec<(String, crate::tunnel::message::Message)>) {
        let outputs = self.outputs();
        for (node, message) in sends {
            if let Some(out) = outputs.get(&node) {
                let _ = out.send(message);
            }
        }
    }
}

// =============================================================================
// Helpers
// =============================================================================

/// A string zeroed when dropped (the passphrase).
struct Secret(String);

impl Drop for Secret {
    fn drop(&mut self) {
        let mut bytes = std::mem::take(&mut self.0).into_bytes();
        bytes.fill(0);
        std::hint::black_box(&mut bytes);
    }
}

fn refused(status: u16, text: &str) -> Refused {
    Refused {
        status,
        text: text.to_owned(),
    }
}

fn check_passphrase(passphrase: &str) -> Result<(), Refused> {
    if passphrase.chars().count() < MIN_PASSPHRASE {
        return Err(refused(400, "The passphrase needs at least 8 characters"));
    }
    if passphrase.len() > MAX_PASSPHRASE {
        return Err(refused(400, "The passphrase is too long"));
    }
    Ok(())
}

/// `text`, cut to at most `limit` bytes on a character boundary.
fn cut(text: &str, limit: usize) -> &str {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn cipher(passphrase: &str, salt: &[u8], iterations: u32) -> Option<ChaCha20Poly1305> {
    let mut key = pbkdf2_sha256(passphrase.as_bytes(), salt, iterations)?;
    let cipher = ChaCha20Poly1305::new(&Key::from(key));
    key.fill(0);
    std::hint::black_box(&mut key);
    Some(cipher)
}

fn seal_with(payload: &[u8], passphrase: &str, iterations: u32) -> Result<Vec<u8>, BackupError> {
    let mut random = [0; SALT_LEN + NONCE_LEN];
    getrandom::fill(&mut random).map_err(|e| BackupError::Random(e.to_string()))?;
    let mut header = FILE_MAGIC.to_vec();
    header.push(FILE_VERSION);
    header.extend_from_slice(&iterations.to_le_bytes());
    header.extend_from_slice(&random);
    let mut nonce = [0; NONCE_LEN];
    nonce.copy_from_slice(&random[SALT_LEN..]);
    let cipher = cipher(passphrase, &random[..SALT_LEN], iterations)
        .ok_or_else(|| BackupError::Random("no key".into()))?;
    let sealed = cipher
        .encrypt(
            &Nonce::from(nonce),
            Payload {
                msg: payload,
                aad: &header,
            },
        )
        .map_err(|_| BackupError::Random("encryption failed".into()))?;
    header.extend_from_slice(&sealed);
    Ok(header)
}

/// Writes `bytes` to a new file; a file left half-written is removed.
fn write_new(
    dir: &Path,
    stem: &str,
    extension: &str,
    bytes: &[u8],
) -> std::io::Result<std::path::PathBuf> {
    let (path, mut file) = create_new(dir, stem, extension)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    match written {
        Ok(()) => Ok(path),
        Err(e) => {
            let _ = fs::remove_file(&path);
            Err(e)
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::tunnel::message::Message;
    use crate::web::logs::LogRing;
    use crate::web::settings::Config;
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};

    const PAD: [u8; 6] = [0x98, 0xB6, 0xE9, 0x01, 0x02, 0x7C];
    const KEYS: [u8; 6] = [0xE4, 0x17, 0xD8, 0x30, 0x5B, 0x02];
    /// Key bytes no address or count uses, to look for.
    const KEY_BYTE: u8 = 0xA5;
    const IDENTITY_BYTE: u8 = 0x5C;
    const PASSPHRASE: &str = "correct horse battery";

    /// Log lines from every test in this process, while capturing.
    struct Lines(Mutex<Vec<String>>);

    impl log::Log for Lines {
        fn enabled(&self, _: &log::Metadata<'_>) -> bool {
            true
        }
        fn log(&self, record: &log::Record<'_>) {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(record.args().to_string());
        }
        fn flush(&self) {}
    }

    static LINES: Lines = Lines(Mutex::new(Vec::new()));

    fn record(address: [u8; 6], key: u8) -> BondRecord {
        let mut bytes = vec![1, 0];
        bytes.extend_from_slice(&address);
        bytes.push(4);
        bytes.extend_from_slice(&[key; 16]);
        BondRecord::new(bytes).unwrap()
    }

    fn shared_identity() -> SharedIdentity {
        let mut bytes = [IDENTITY_BYTE; IDENTITY_LEN];
        bytes[..6].copy_from_slice(&[0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1]);
        SharedIdentity::from_bytes(bytes)
    }

    fn shared() -> Shared {
        Shared::new(Config::default(), None, Arc::new(LogRing::default()))
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("blueteeth-backup-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Whether `text` shows the key bytes in any usual form.
    fn shows_keys(text: &str) -> bool {
        [KEY_BYTE, IDENTITY_BYTE].iter().any(|b| {
            let upper = format!("{b:02X}{b:02X}{b:02X}");
            let lower = upper.to_lowercase();
            let colons = format!("{b:02X}:{b:02X}:{b:02X}");
            let decimal = format!("{b}, {b}, {b}");
            let packed = format!("{b},{b},{b}");
            [upper, lower, colons, decimal, packed]
                .iter()
                .any(|p| text.contains(p.as_str()))
        })
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn pbkdf2_matches_the_published_vectors() {
        // RFC 7914 §11 / the widely published PBKDF2-HMAC-SHA256 vectors.
        let one = pbkdf2_sha256(b"password", b"salt", 1).unwrap();
        assert_eq!(
            hex(&one),
            "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"
        );
        let two = pbkdf2_sha256(b"password", b"salt", 2).unwrap();
        assert_eq!(
            hex(&two),
            "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43"
        );
        let many = pbkdf2_sha256(b"password", b"salt", 4096).unwrap();
        assert_eq!(
            hex(&many),
            "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a"
        );
    }

    #[test]
    fn base64_decodes_what_browsers_send() {
        assert_eq!(base64_decode("").unwrap(), b"");
        assert_eq!(base64_decode("Zg==").unwrap(), b"f");
        assert_eq!(base64_decode("Zm8=").unwrap(), b"fo");
        assert_eq!(base64_decode("Zm9v").unwrap(), b"foo");
        assert_eq!(base64_decode("Zm9vYmFy").unwrap(), b"foobar");
        assert_eq!(base64_decode("Zm9v\nYmE=").unwrap(), b"fooba");
        assert_eq!(base64_decode("+/8=").unwrap(), [0xFB, 0xFF]);
        assert!(base64_decode("Zm9v!").is_none());
        assert!(base64_decode("Z").is_none());
        assert!(base64_decode("Zg=").is_none());
    }

    #[test]
    fn a_file_round_trips_and_refuses_the_wrong_passphrase_and_damage() {
        let pairings = Pairings {
            bonds: vec![
                (record(PAD, KEY_BYTE), "Pro Controller".into()),
                (record(KEYS, KEY_BYTE), String::new()),
            ],
            identity: Some(shared_identity()),
        };
        let payload = pairings.encode();
        let file = seal_with(&payload, PASSPHRASE, 1000).unwrap();
        assert_eq!(&file[..8], FILE_MAGIC);
        assert!(!shows_keys(&String::from_utf8_lossy(&file)), "encrypted");
        let back = Pairings::decode(&open(&file, PASSPHRASE).unwrap()).unwrap();
        assert_eq!(back.bonds.len(), 2);
        assert_eq!(back.bonds[0].0, record(PAD, KEY_BYTE));
        assert_eq!(back.bonds[0].1, "Pro Controller");
        assert_eq!(back.identity, Some(shared_identity()));
        assert!(!shows_keys(&format!("{back:?}")), "Debug hides keys");

        assert_eq!(
            open(&file, "correct horse battery!"),
            Err(BackupError::WontOpen)
        );
        for cut in [0, 10, HEADER_LEN, HEADER_LEN + TAG_LEN, file.len() - 1] {
            assert_eq!(
                open(&file[..cut], PASSPHRASE),
                Err(BackupError::WontOpen),
                "cut {cut}"
            );
        }
        for at in [0, 8, 9, 13, 30, HEADER_LEN, file.len() - 1] {
            let mut tampered = file.clone();
            tampered[at] ^= 0x01;
            assert_eq!(
                open(&tampered, PASSPHRASE),
                Err(BackupError::WontOpen),
                "byte {at}"
            );
        }
        let mut longer = file.clone();
        longer.push(0);
        assert_eq!(open(&longer, PASSPHRASE), Err(BackupError::WontOpen));
        // A made-up file asking for too many iterations isn't tried.
        let mut slow = file.clone();
        slow[9..13].copy_from_slice(&(MAX_ITERATIONS + 1).to_le_bytes());
        assert_eq!(open(&slow, PASSPHRASE), Err(BackupError::WontOpen));

        assert!(Pairings::decode(&payload[..payload.len() - 1]).is_none());
        let mut extra = payload.clone();
        extra.push(0);
        assert!(Pairings::decode(&extra).is_none());
        let none = Pairings::default().encode();
        assert!(Pairings::decode(&none).unwrap().identity.is_none());
    }

    #[test]
    fn export_then_import_through_the_service_merges_and_keeps_keys_private() {
        let _ = log::set_logger(&LINES);
        log::set_max_level(log::LevelFilter::Info);

        // This PC: a pad and the shared identity.
        let from = shared();
        let (_, _) = from.bonds().import(record(PAD, KEY_BYTE), "Pad");
        assert!(from
            .identity()
            .adopt(shared_identity(), Instant::now())
            .is_some());
        let dir = temp("round");
        let empty = shared().export_pairings(PASSPHRASE, &dir);
        assert_eq!(empty.unwrap_err().status, 409);
        let exported = from.export_pairings(PASSPHRASE, &dir).unwrap();
        assert_eq!(exported["count"], 1);
        assert_eq!(exported["identity"], true);
        let path = exported["path"].as_str().unwrap().to_owned();
        assert!(path.ends_with(&format!(
            "Blueteeth pairings {}.blueteeth",
            date_stamp(SystemTime::now())
        )));
        let again = from.export_pairings(PASSPHRASE, &dir).unwrap();
        assert!(
            again["path"].as_str().unwrap().ends_with(" (2).blueteeth"),
            "never overwritten"
        );
        let file = fs::read(&path).unwrap();
        assert_eq!(&file[9..13], &ITERATIONS.to_le_bytes());

        // Another PC: an older record for the pad, a keyboard, no identity,
        // and one node connected.
        let to = shared();
        let (tx, rx) = mpsc::channel();
        to.node_attached("A", tx);
        to.bonds().node_connected("A");
        let (_, _) = to.bonds().import(record(PAD, 0x01), "");
        let (_, _) = to.bonds().import(record(KEYS, 0x02), "Keys");
        while rx.try_recv().is_ok() {}

        let wrong = to.import_pairings("not the passphrase", &file).unwrap_err();
        assert_eq!((wrong.status, wrong.text.as_str()), (400, WRONG));
        let imported = to.import_pairings(PASSPHRASE, &file).unwrap();
        assert_eq!(
            imported,
            json!({"added": 0, "replaced": 1, "unchanged": 0, "identity": "adopted"})
        );
        assert_eq!(
            to.bonds().entry(&PAD).unwrap().record,
            record(PAD, KEY_BYTE)
        );
        assert!(to.bonds().entry(&KEYS).is_some(), "the keyboard stays");
        assert_eq!(to.identity().shared(), Some(&shared_identity()));
        let pushed: Vec<Message> = rx.try_iter().collect();
        assert!(
            pushed
                .iter()
                .any(|m| matches!(m, Message::BondPush(r) if r.address() == PAD)),
            "the connected node gets it: {pushed:?}"
        );

        // Importing again: nothing new, and the identity is kept.
        let twice = to.import_pairings(PASSPHRASE, &file).unwrap();
        assert_eq!(
            twice,
            json!({"added": 0, "replaced": 0, "unchanged": 1, "identity": "kept"})
        );

        // Through the window's route: base64, a size cap, short passphrases.
        let body = json!({"passphrase": PASSPHRASE, "file_base64": encode64(&file)});
        let routed = shared()
            .import_pairings_route(body.to_string().as_bytes())
            .unwrap();
        assert_eq!(routed["added"], 1);
        let short = shared().export_pairings_route(br#"{"passphrase": "short"}"#);
        assert_eq!(short.unwrap_err().status, 400);
        let big =
            json!({"passphrase": PASSPHRASE, "file_base64": encode64(&vec![0; MAX_FILE + 1])});
        let big = shared().import_pairings_route(big.to_string().as_bytes());
        assert_eq!(big.unwrap_err().status, 413);

        for answer in [&exported, &again, &imported, &twice, &routed] {
            assert!(!shows_keys(&answer.to_string()), "{answer}");
        }
        let lines = LINES.0.lock().unwrap().join("\n");
        assert!(lines.contains("exported 1 pairing(s)"), "logged: {lines}");
        assert!(!shows_keys(&lines), "{lines}");
        assert!(!lines.contains(PASSPHRASE));
        let _ = fs::remove_dir_all(&dir);
    }

    fn encode64(bytes: &[u8]) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let mut n = 0u32;
            for (i, b) in chunk.iter().enumerate() {
                n |= u32::from(*b) << (16 - 8 * i);
            }
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(char::from(ALPHABET[(n >> (18 - 6 * i)) as usize & 63]));
                } else {
                    out.push('=');
                }
            }
        }
        out
    }
}
