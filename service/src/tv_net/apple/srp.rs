//! The proof, when pairing, that both ends know the code the TV shows,
//! without saying it: SRP-6a (RFC 5054) as HomeKit has it, with the 3072-bit
//! group and SHA-512.

use crypto_bigint::modular::{FixedMontyForm, FixedMontyParams};
use crypto_bigint::{Odd, U3072, U512};
use sha2::{Digest, Sha512};

/// What everybody is called here.
const NAME: &str = "Pair-Setup";
/// Bytes of a number of the group.
const SIZE: usize = 384;
/// The group's prime (RFC 5054 appendix A, 3072 bits).
const PRIME: &str = "\
FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74\
020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F1437\
4FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7ED\
EE386BFB5A899FA5AE9F24117C4B1FE649286651ECE45B3DC2007CB8A163BF05\
98DA48361C55D39A69163FA8FD24CF5F83655D23DCA3AD961C62F356208552BB\
9ED529077096966D670C354E4ABC9804F1746C08CA18217C32905E462E36CE3B\
E39E772C180E86039B2783A2EC07A28FB5C55DF06F4C52C9DE2BCBF695581718\
3995497CEA956AE515D2261898FA051015728E5A8AAAC42DAD33170D04507A33\
A85521ABDF1CBA64ECFB850458DBEF0A8AEA71575D060C7DB3970F85A6E1E4C7\
ABF5AE8CDB0933D71E8C94E04A25619DCEE3D2261AD2EE6BF12FFA06D98A0864\
D87602733EC86A64521F2B18177B200CBBE117577A615D6C770988C0BAD946E2\
08E24FA074E5AB3143DB5BFCE0FD108E4B82D120A93AD2CAFFFFFFFFFFFFFFFF";
const GENERATOR: u8 = 5;

type Hash = [u8; 64];

/// This end's half of the proof.
pub(super) struct Proof {
    /// This end's public number.
    pub(super) public: Vec<u8>,
    pub(super) proof: Hash,
    /// What the TV has to answer.
    pub(super) answer: Hash,
    /// The secret both have now.
    pub(super) key: Hash,
}

pub(super) fn hash(parts: &[&[u8]]) -> Hash {
    let mut hash = Sha512::new();
    parts.iter().for_each(|part| hash.update(part));
    hash.finalize().into()
}

/// The numbers modulo the prime.
pub(super) struct Group(FixedMontyParams<{ U3072::LIMBS }>);
pub(super) type Number = FixedMontyForm<{ U3072::LIMBS }>;

impl Group {
    /// `None`: the prime isn't odd, which it is.
    pub(super) fn new() -> Option<Self> {
        let prime: Option<Odd<U3072>> = Odd::new(U3072::from_be_hex(PRIME)).into();
        Some(Self(FixedMontyParams::new_vartime(prime?)))
    }

    /// `None` if it's too long.
    pub(super) fn number(&self, bytes: &[u8]) -> Option<Number> {
        let mut padded = [0; SIZE];
        padded[SIZE.checked_sub(bytes.len())?..].copy_from_slice(bytes);
        Some(Number::new(&U3072::from_be_slice(&padded), &self.0))
    }

    pub(super) fn generator(&self) -> Number {
        Number::new(&U3072::from_u8(GENERATOR), &self.0)
    }

    /// The prime's and the generator's hash, which tells groups apart.
    fn name(&self) -> Hash {
        let prime = bytes_of(self.0.modulus());
        let (mut all, other) = (hash(&[&prime]), hash(&[&[GENERATOR]]));
        all.iter_mut().zip(other).for_each(|(a, b)| *a ^= b);
        all
    }

    /// RFC 5054's `k`.
    pub(super) fn multiplier(&self) -> Hash {
        let mut generator = [0; SIZE];
        generator[SIZE - 1] = GENERATOR;
        hash(&[&bytes_of(self.0.modulus()), &generator])
    }
}

fn bytes_of(number: &U3072) -> Vec<u8> {
    number.to_be_bytes().as_ref().to_vec()
}

pub(super) fn bytes(number: &Number) -> Vec<u8> {
    bytes_of(&number.retrieve())
}

pub(super) fn exponent(hash: &Hash) -> U512 {
    U512::from_be_slice(hash)
}

/// RFC 5054's `x`: the code with the TV's salt.
pub(super) fn secret(code: &str, salt: &[u8]) -> Hash {
    let who = hash(&[NAME.as_bytes(), b":", code.as_bytes()]);
    hash(&[salt, &who])
}

/// What each end says to prove it knows `key`: this one first.
pub(super) fn proofs(
    group: &Group,
    salt: &[u8],
    public: &[u8],
    theirs: &[u8],
    key: &Hash,
) -> (Hash, Hash) {
    let who = hash(&[NAME.as_bytes()]);
    let first = hash(&[&group.name(), &who, salt, public, theirs, key]);
    (first, hash(&[public, &first, key]))
}

/// The proof of `code` for a TV that said `salt` and its public number
/// `theirs`. `None` if that isn't one, or there is no randomness.
pub(super) fn prove(code: &str, salt: &[u8], theirs: &[u8]) -> Option<Proof> {
    // One in some hundred numbers won't do.
    (0..8).find_map(|_| {
        let mut random = [0; 64];
        getrandom::fill(&mut random).ok()?;
        prove_with(&exponent(&random), code, salt, theirs)
    })
}

/// The same with this end's secret number `own`, if that will do.
fn prove_with(own: &U512, code: &str, salt: &[u8], theirs: &[u8]) -> Option<Proof> {
    let group = Group::new()?;
    let their_number = group.number(theirs)?;
    let theirs = bytes(&their_number);
    if theirs.iter().all(|b| *b == 0) {
        return None; // the secret would be known to everybody
    }
    let secret = exponent(&secret(code, salt));
    let verifier = group.generator().pow(&secret);
    let multiplier = group.number(&group.multiplier())?;
    let base = their_number - multiplier * verifier;
    let public = bytes(&group.generator().pow(own));
    let mix = exponent(&hash(&[&public, &theirs]));
    let shared = bytes(&(base.pow(own) * base.pow(&mix).pow(&secret)));
    // Whether zeros in front count is done both ways out there: without any
    // it doesn't matter.
    if public[0] == 0 || shared[0] == 0 {
        return None;
    }
    let key = hash(&[&shared]);
    let (proof, answer) = proofs(&group, salt, &public, &theirs, &key);
    Some(Proof {
        public,
        proof,
        answer,
        key,
    })
}

// =============================================================================
// Tests
// =============================================================================

/// The TV's half: its public number, and the key from ours.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(super) mod tv {
    use super::*;

    pub(in crate::tv_net::apple) fn public(
        group: &Group,
        code: &str,
        salt: &[u8],
        own: &U512,
    ) -> Vec<u8> {
        let verifier = group.generator().pow(&exponent(&secret(code, salt)));
        let multiplier = group.number(&group.multiplier()).unwrap();
        bytes(&(multiplier * verifier + group.generator().pow(own)))
    }

    pub(in crate::tv_net::apple) fn key(
        group: &Group,
        code: &str,
        salt: &[u8],
        own: &U512,
        theirs: &[u8],
    ) -> Hash {
        let verifier = group.generator().pow(&exponent(&secret(code, salt)));
        let mix = exponent(&hash(&[theirs, &public(group, code, salt, own)]));
        let shared = (group.number(theirs).unwrap() * verifier.pow(&mix)).pow(own);
        hash(&[&bytes(&shared)])
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_multiplier_is_homekits() {
        // As other HomeKit programs have it written down.
        let known = "a9c2e2559bf0ebb53f0cbbf62282906bede7f2182f00678211fbd5bde5b28503\
                     3a4993503b87397f9be5ec02080fedbc0835587ad039060879b8621e8c3659e0";
        let multiplier = Group::new().unwrap().multiplier();
        assert_eq!(crate::hex::encode(&multiplier), known);
    }

    /// The numbers are what aiohomekit's `srp.py` makes of the same input.
    #[test]
    fn the_proof_is_what_another_program_makes() {
        let number = |from: u8| {
            let mut bytes = [0; 64];
            (from..).zip(&mut bytes[32..]).for_each(|(n, b)| *b = n);
            exponent(&bytes)
        };
        let salt: Vec<u8> = (1..=16).collect();
        let public = tv::public(&Group::new().unwrap(), "0427", &salt, &number(101));
        let sum = |bytes: &[u8]| crate::hex::encode(&sha2::Sha256::digest(bytes));
        assert_eq!(
            sum(&public),
            "172c8415da35fffcddfa713c8d1c3379128a84d91a1e67603c86a2646e1e7ac2"
        );
        let ours = prove_with(&number(1), "0427", &salt, &public).unwrap();
        assert_eq!(
            sum(&ours.public),
            "7f03c7c69567e4cfd421ffecf9e7eacfb0ba31682b66736d3eb58133c8b76ece"
        );
        for (is, known) in [
            (
                ours.key,
                "0388b58f7fb8c9c95885ad198493e2134c9b639197e35c302fefa75f1187bf89\
                8cce49f5c22102b83e88d84e1f714da2c06ca5f5867d82ca12d2d259d050300a",
            ),
            (
                ours.proof,
                "c37cb338e889aeb167e40bd3bd31c517fedcff92f473ed1e01e59f683459b1c7\
                455abfc4aa4edf2f101981362e4f02fa1d71668ba0a7627cf15dce6d547d4afc",
            ),
            (
                ours.answer,
                "29b79a40f5da45e572fdfc5ea0a9904c0e2f88752335ffcdafbdb25272a63395\
                95d7ba46fefd6a45b93b6f01ada985bbf36f5f3e0eeb54be4ee1ba230e959305",
            ),
        ] {
            assert_eq!(crate::hex::encode(&is), known);
        }
    }

    #[test]
    fn both_ends_get_the_same_key_with_the_same_code() {
        let group = Group::new().unwrap();
        let (salt, own) = ([7; 16], exponent(&[0x5A; 64]));
        let public = tv::public(&group, "0427", &salt, &own);
        for (code, same) in [("0427", true), ("0428", false), ("427", false)] {
            let ours = prove(code, &salt, &public).unwrap();
            let key = tv::key(&group, "0427", &salt, &own, &ours.public);
            assert_eq!(ours.key == key, same, "{code}");
            let (first, second) = proofs(&group, &salt, &ours.public, &public, &key);
            assert_eq!(ours.proof == first, same);
            assert_eq!(ours.answer == second, same);
        }
    }

    #[test]
    fn a_number_that_gives_the_secret_away_is_refused() {
        let prime = crate::hex::decode(PRIME).unwrap();
        for bad in [&[][..], &[0; SIZE], &prime, &[1; SIZE + 1]] {
            assert!(prove("0427", &[1; 16], bad).is_none());
        }
    }
}
