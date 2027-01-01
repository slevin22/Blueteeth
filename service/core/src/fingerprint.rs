//! Short names for keys.

use sha2::{Digest, Sha256};

/// The first 8 bytes of SHA-256 of `bytes` (§20.4's fingerprints).
#[must_use]
pub fn fingerprint(bytes: &[u8]) -> [u8; 8] {
    let digest = Sha256::digest(bytes);
    let mut out = [0u8; 8];
    out.copy_from_slice(&digest[..8]);
    out
}
