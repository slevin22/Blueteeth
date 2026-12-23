//! PBKDF2-HMAC-SHA256 (RFC 8018), for the passwords of sign-in accounts
//! ([`super::accounts`]) and of pairings files ([`super::backup`]), written
//! over the `hmac` and `sha2` crates already used.

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use zeroize::Zeroizing;

/// The one 32-byte block both need, wiped when dropped.
#[must_use]
pub fn derive(password: &[u8], salt: &[u8], rounds: u32) -> Zeroizing<[u8; 32]> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_matches_the_published_vectors() {
        // RFC 7914 §11 (first block), then the widely published ones.
        for (password, salt, rounds, block) in [
            (
                "passwd",
                "salt",
                1,
                "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc",
            ),
            (
                "Password",
                "NaCl",
                80_000,
                "4ddcd8f60b98be21830cee5ef22701f9641a4418d04c0414aeff08876b34ab56",
            ),
            (
                "password",
                "salt",
                1,
                "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b",
            ),
            (
                "password",
                "salt",
                2,
                "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43",
            ),
            (
                "password",
                "salt",
                4096,
                "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a",
            ),
        ] {
            let got = derive(password.as_bytes(), salt.as_bytes(), rounds);
            assert_eq!(crate::hex::encode(&*got), block, "{password} {rounds}");
        }
    }
}
