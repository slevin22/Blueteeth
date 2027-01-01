use super::*;
use crate::hex;

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

/// The test vectors in protocol/tunnel.md §8.1.
const KEY: [u8; 32] = {
    let mut key = [0; 32];
    let mut i = 0;
    while i < 32 {
        key[i] = i as u8;
        i += 1;
    }
    key
};
const NODE_NONCE: [u8; 16] = [0xA0; 16];
const SERVICE_NONCE: [u8; 16] = [0xB0; 16];
const N2S: &str = "867785b9a452a5dd7a65020b6b22806485cdc57108cb8ed6c908c0125fbe576d";
const S2N: &str = "b7c143e598cf69f895a5f1a10dcab9d5cf0e8080e11bf8fa21d6951157c25111";
/// A PING frame (cookie 0x12345678, seq 0, timestamp 0).
const PLAIN: &str = "524d2000000004000000000078563412435d";
const RECORD_0: &str = "22002682d549afe860438bbaf6ff3620fc3b93e0934865a60bb52e28f95484c5a2c7656f";
const RECORD_1: &str = "2200e9a4c145fec7552ecddcef54266ff6c5a8c1b58f630955adbb57863ec1d330b35851";

/// Link version 2 (§8.1): the ephemeral secrets are RFC 7748 §6.1's
/// Alice (node) and Bob (service), so the public keys and the shared
/// secret are the RFC's.
const V2_NODE_SECRET: &str = "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a";
const V2_NODE_PUBLIC: &str = "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a";
const V2_SERVICE_SECRET: &str = "5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb";
const V2_SERVICE_PUBLIC: &str = "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f";
const V2_SHARED: &str = "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742";
const V2_N2S: &str = "f419924142c487012df1008c8a230f65900426877a87a30acba8964d2f6772fb";
const V2_S2N: &str = "196f2b6414c7f12efdebcaf21800a2052cf8c51e6f7e4e9b50ec78b5de755444";
const V2_RECORD_N2S: &str =
    "2200dc4b0c39c2cac37493e6514e082d0aa81536c43f9bd5a8b9ef7f159aedadd886be09";
const V2_RECORD_S2N: &str =
    "2200c12b90c82db925642763b9621c7344b621212eaa38d5dfa6f05962e2bdf97d773221";

fn bytes32(text: &str) -> [u8; 32] {
    hex(text).try_into().unwrap()
}

#[test]
fn the_vectors_are_in_the_protocol_text() {
    let text = include_str!("../../../../../protocol/tunnel.md");
    for vector in [
        N2S,
        S2N,
        PLAIN,
        RECORD_0,
        RECORD_1,
        &hex::encode(&KEY),
        V2_NODE_SECRET,
        V2_NODE_PUBLIC,
        V2_SERVICE_SECRET,
        V2_SERVICE_PUBLIC,
        V2_SHARED,
        V2_N2S,
        V2_S2N,
        V2_RECORD_N2S,
        V2_RECORD_S2N,
    ] {
        assert!(
            text.contains(vector),
            "{vector} missing from tunnel.md §8.1"
        );
    }
}

#[test]
fn hmac_matches_rfc_4231_case_2() {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(b"Jefe").unwrap();
    mac.update(b"what do ya want for nothing?");
    assert_eq!(
        hex::encode(&mac.finalize().into_bytes()),
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
}

#[test]
fn session_keys_match_the_vectors() {
    let keys = SessionKeys::derive(&NodeKey::from_bytes(KEY), &NODE_NONCE, &SERVICE_NONCE);
    assert_eq!(hex::encode(keys.node_to_service()), N2S);
    assert_eq!(hex::encode(keys.service_to_node()), S2N);
    assert_ne!(keys.node_to_service(), keys.service_to_node());
    let other = SessionKeys::derive(&NodeKey::from_bytes(KEY), &SERVICE_NONCE, &NODE_NONCE);
    assert_ne!(
        other.node_to_service(),
        keys.node_to_service(),
        "order matters"
    );
}

#[test]
fn version_2_keys_match_the_vectors_from_both_sides() {
    let node = Ephemeral::from_secret(bytes32(V2_NODE_SECRET));
    let service = Ephemeral::from_secret(bytes32(V2_SERVICE_SECRET));
    assert_eq!(hex::encode(node.public()), V2_NODE_PUBLIC);
    assert_eq!(hex::encode(service.public()), V2_SERVICE_PUBLIC);
    let (node_public, service_public) = (*node.public(), *service.public());
    let at_node = node.agree(&service_public).unwrap();
    let at_service = service.agree(&node_public).unwrap();
    assert_eq!(hex::encode(&*at_node), V2_SHARED);
    assert_eq!(at_node, at_service);
    let key = NodeKey::from_bytes(KEY);
    let keys = SessionKeys::derive_v2(
        &key,
        &NODE_NONCE,
        &SERVICE_NONCE,
        &at_node,
        &node_public,
        &service_public,
    );
    assert_eq!(hex::encode(keys.node_to_service()), V2_N2S);
    assert_eq!(hex::encode(keys.service_to_node()), V2_S2N);
    let v1 = SessionKeys::derive(&key, &NODE_NONCE, &SERVICE_NONCE);
    assert_ne!(
        v1.node_to_service(),
        keys.node_to_service(),
        "versions differ"
    );
    assert_eq!(
        hex::encode(
            &Sealer::new(keys.node_to_service())
                .seal(&hex(PLAIN))
                .unwrap()
        ),
        V2_RECORD_N2S
    );
    assert_eq!(
        hex::encode(
            &Sealer::new(keys.service_to_node())
                .seal(&hex(PLAIN))
                .unwrap()
        ),
        V2_RECORD_S2N
    );
    // Every input counts.
    let other_shared = SessionKeys::derive_v2(
        &key,
        &NODE_NONCE,
        &SERVICE_NONCE,
        &[1; 32],
        &node_public,
        &service_public,
    );
    assert_ne!(other_shared.node_to_service(), keys.node_to_service());
    let swapped = SessionKeys::derive_v2(
        &key,
        &NODE_NONCE,
        &SERVICE_NONCE,
        &at_node,
        &service_public,
        &node_public,
    );
    assert_ne!(swapped.node_to_service(), keys.node_to_service());
}

#[test]
fn low_order_public_keys_are_refused() {
    // 0, 1 and an order-8 point (https://cr.yp.to/ecdh.html#validate):
    // each gives an all-zero shared secret.
    let mut one = [0; 32];
    one[0] = 1;
    let order_8 = bytes32("e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800");
    for bad in [[0; 32], one, order_8] {
        assert!(matches!(
            Ephemeral::generate().unwrap().agree(&bad),
            Err(NetError::WeakKey)
        ));
    }
    let a = Ephemeral::generate().unwrap();
    let b = Ephemeral::generate().unwrap();
    assert_ne!(a.public(), b.public(), "random");
    assert_eq!(format!("{a:?}"), "Ephemeral(..)");
}

#[test]
fn records_match_the_vectors_and_count_their_nonces() {
    let keys = SessionKeys::derive(&NodeKey::from_bytes(KEY), &NODE_NONCE, &SERVICE_NONCE);
    let mut frames = crate::tunnel::frame::Reader::new();
    frames.push(&hex(PLAIN));
    assert_eq!(
        frames.next_frame().unwrap().kind,
        0x20,
        "the plaintext is a PING frame"
    );
    let mut sealer = Sealer::new(keys.node_to_service());
    let first = sealer.seal(&hex(PLAIN)).unwrap();
    let second = sealer.seal(&hex(PLAIN)).unwrap();
    assert_eq!(hex::encode(&first), RECORD_0);
    assert_eq!(hex::encode(&second), RECORD_1);
    assert_ne!(first, second, "the counter changes the nonce");

    let mut opener = Opener::new(keys.node_to_service());
    assert_eq!(opener.open(&first[2..]).unwrap(), hex(PLAIN));
    assert_eq!(opener.open(&second[2..]).unwrap(), hex(PLAIN));
}

#[test]
fn records_out_of_order_or_tampered_fail() {
    let key = [7; 32];
    let mut sealer = Sealer::new(&key);
    let first = sealer.seal(b"one").unwrap();
    let second = sealer.seal(b"two").unwrap();
    assert!(matches!(
        Opener::new(&key).open(&second[2..]),
        Err(NetError::BadRecord)
    ));
    for at in 2..first.len() {
        let mut tampered = first.clone();
        tampered[at] ^= 0x01;
        assert!(
            matches!(
                Opener::new(&key).open(&tampered[2..]),
                Err(NetError::BadRecord)
            ),
            "byte {at}"
        );
    }
    assert!(
        Opener::new(&[8; 32]).open(&first[2..]).is_err(),
        "wrong key"
    );
    let mut opener = Opener::new(&key);
    assert!(opener.open(&first[2..]).is_ok());
    assert!(opener.open(&second[2..]).is_ok());
}

#[test]
fn record_lengths_are_checked() {
    assert_eq!(record_length([16, 0]).unwrap(), 16);
    assert_eq!(record_length(2078u16.to_le_bytes()).unwrap(), MAX_RECORD);
    assert!(matches!(
        record_length(2079u16.to_le_bytes()),
        Err(NetError::BadLength(2079))
    ));
    assert!(record_length([15, 0]).is_err());
    assert!(record_length([0xFF, 0xFF]).is_err());
    assert!(Sealer::new(&[0; 32]).seal(&[0; MAX_PLAINTEXT]).is_ok());
    assert!(Sealer::new(&[0; 32]).seal(&[0; MAX_PLAINTEXT + 1]).is_err());
}

#[test]
fn record_streams_read_across_splits_and_refuse_oversize() {
    let key = [3; 32];
    let mut sealer = Sealer::new(&key);
    let mut stream = sealer.seal(b"hello ").unwrap();
    stream.extend(sealer.seal(b"world").unwrap());
    // One byte per read: every split point.
    struct Drip(Vec<u8>, usize);
    impl Read for Drip {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            match self.0.get(self.1) {
                Some(&b) if !buffer.is_empty() => {
                    buffer[0] = b;
                    self.1 += 1;
                    Ok(1)
                }
                _ => Ok(0),
            }
        }
    }
    let mut reader = RecordRead::new(Drip(stream.clone(), 0), &key);
    let mut got = Vec::new();
    let mut buffer = [0; 3];
    loop {
        match reader.read(&mut buffer) {
            Ok(n) => got.extend_from_slice(&buffer[..n]),
            Err(e) if e.kind() == ErrorKind::TimedOut => {}
            Err(e) => {
                assert_eq!(e.kind(), ErrorKind::UnexpectedEof);
                break;
            }
        }
    }
    assert_eq!(got, b"hello world");

    let mut oversize = 2079u16.to_le_bytes().to_vec();
    oversize.extend([0; 64]);
    let mut reader = RecordRead::new(&oversize[..], &key);
    assert_eq!(
        reader.read(&mut buffer).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(
        reader.read(&mut buffer).unwrap_err().kind(),
        ErrorKind::NotConnected,
        "a broken link stays broken"
    );

    let mut tampered = stream;
    tampered[5] ^= 0x80;
    let mut reader = RecordRead::new(&tampered[..], &key);
    assert_eq!(
        reader.read(&mut buffer).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
}

#[test]
fn writes_are_sealed_on_flush_in_frame_sized_records() {
    let key = [5; 32];
    let mut writer = RecordWrite::new(Vec::new(), &key);
    writer.write_all(&[1; MAX_PLAINTEXT + 10]).unwrap();
    assert!(writer.inner.is_empty(), "held until flush");
    writer.flush().unwrap();
    let out = writer.inner.clone();
    let first = record_length([out[0], out[1]]).unwrap();
    assert_eq!(first, MAX_RECORD);
    let rest = &out[2 + first..];
    assert_eq!(record_length([rest[0], rest[1]]).unwrap(), 10 + TAG_LEN);
    let mut reader = RecordRead::new(&out[..], &key);
    let mut all = Vec::new();
    let mut buffer = [0; 512];
    while let Ok(n) = reader.read(&mut buffer) {
        all.extend_from_slice(&buffer[..n]);
    }
    assert_eq!(all, vec![1; MAX_PLAINTEXT + 10]);
}

#[test]
fn hellos_are_parsed_and_checked() {
    let nonce = [9; 16];
    let bytes = encode_hello(LINK_VERSION_1, "E6614C311B7A8B2C", &nonce).unwrap();
    assert_eq!(&bytes[..5], b"RMBA\x01");
    let hello = parse_hello(&bytes).unwrap();
    assert_eq!(hello.serial, "E6614C311B7A8B2C");
    assert_eq!(hello.nonce, nonce);
    assert_eq!(hello.version, 1);
    assert_eq!(hello.public, None);
    let v2 = encode_hello(LINK_VERSION_2, "E6614C311B7A8B2C", &nonce).unwrap();
    assert_eq!(&v2[..5], b"RMBA\x02");
    assert_eq!(parse_hello(&v2).unwrap().version, 2);
    assert_eq!(
        parse_hello(&encode_hello(LINK_VERSION_3, "E6614C311B7A8B2C", &nonce).unwrap())
            .unwrap()
            .version,
        3
    );
    assert!(encode_hello(4, "E6614C311B7A8B2C", &nonce).is_err());
    assert!(!format!("{hello:?}").contains("09"), "no nonce in Debug");

    let mut bad = bytes;
    bad[0] = b'X';
    assert!(matches!(parse_hello(&bad), Err(NetError::BadMagic)));
    let mut bad = bytes;
    bad[4] = 4;
    assert!(matches!(parse_hello(&bad), Err(NetError::BadVersion(4))));
    let mut bad = bytes;
    bad[7] = b'/';
    assert!(matches!(parse_hello(&bad), Err(NetError::BadSerial)));
    assert!(encode_hello(LINK_VERSION_2, "SHORT", &nonce).is_err());
}

#[test]
fn secrets_stay_out_of_debug() {
    let key = NodeKey::from_bytes([0xAB; 32]);
    assert_eq!(format!("{key:?}"), "NodeKey(..)");
    let keys = SessionKeys::derive(&key, &[0; 16], &[0; 16]);
    assert_eq!(format!("{keys:?}"), "SessionKeys(..)");
}

#[test]
fn a_node_reaches_each_key_it_may_have_within_a_few_tries() {
    let key = |n: u8| LinkKey {
        key: NodeKey::from_bytes([n; 32]),
        slot: n,
        current: n == 0,
    };
    assert_eq!(pick_key(Vec::new(), &[7; NONCE_LEN], |_| false), None);
    assert_eq!(
        pick_key(vec![key(0)], &[7; NONCE_LEN], |_| false),
        Some(key(0))
    );
    let picked: Vec<u8> = (0..3u8)
        .filter_map(|n| pick_key(vec![key(0), key(1), key(2)], &[n; NONCE_LEN], |_| false))
        .map(|k| k.slot)
        .collect();
    assert_eq!(picked, [0, 1, 2]);
    // The one it's known to have, whatever the nonce.
    let known = |n: u8| pick_key(vec![key(0), key(1)], &[n; NONCE_LEN], |k| k.slot == 1);
    assert!((0..=255).all(|n| known(n) == Some(key(1))));
}

#[test]
fn handshakes_are_limited_per_address_and_in_all() {
    let mut greeting = Greeting::default();
    let a = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10));
    assert!(greeting.start(a));
    assert!(greeting.start(a));
    assert!(!greeting.start(a), "a third from one address");
    greeting.end(a);
    assert!(greeting.start(a), "room again once one ends");
    // Others aren't kept out by one address's handshakes...
    let mut started = 2;
    for i in 0..=u8::MAX {
        let other = IpAddr::V4(Ipv4Addr::new(10, 0, 0, i));
        if greeting.start(other) {
            started += 1;
        }
    }
    // ...until all of them are in use.
    assert_eq!(started, MAX_HANDSHAKES);
    assert!(!greeting.start(IpAddr::V4(Ipv4Addr::new(10, 0, 1, 1))));
    greeting.end(a);
    greeting.end(a);
    assert_eq!(greeting.total, MAX_HANDSHAKES - 2);
    assert!(!greeting.by_address.contains_key(&a));
}

#[test]
fn refusals_are_logged_once_a_minute_per_address() {
    let mut log = RefusalLog::default();
    let now = Instant::now();
    let a = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10));
    let b = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 11));
    assert_eq!(log.note(a, now), Some(0));
    assert_eq!(log.note(a, now + Duration::from_secs(1)), None);
    assert_eq!(log.note(a, now + Duration::from_secs(2)), None);
    assert_eq!(
        log.note(b, now + Duration::from_secs(2)),
        Some(0),
        "another address"
    );
    assert_eq!(
        log.note(a, now + REFUSAL_LOG_EVERY),
        Some(2),
        "with the count"
    );
    assert_eq!(log.note(a, now + REFUSAL_LOG_EVERY), None);
    // Many addresses at once share one count.
    for i in 0..=u8::MAX {
        let _ = log.note(IpAddr::V4(Ipv4Addr::new(10, 0, 0, i)), now);
    }
    assert!(log.by_address.len() <= REFUSAL_SOURCES + 1);
}

#[test]
fn the_lan_address_is_never_loopback() {
    if let Some(ip) = lan_ipv4() {
        assert!(!ip.is_loopback());
    }
}

/// Link version 3 session keys against protocol/slot-vectors.txt (the
/// firmware tests read the same file).
#[test]
fn version_3_keys_match_the_slot_vectors() {
    let mut seen = 0;
    for line in include_str!("../../../../../protocol/slot-vectors.txt").lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if let ["v3keys", key, node_nonce, service_nonce, shared, node_public, service_public, slot, n2s, s2n] =
            fields.as_slice()
        {
            let slot: u8 = slot.parse().unwrap();
            let keys = SessionKeys::derive_v3(
                &NodeKey::from_bytes(bytes32(key)),
                &hex(node_nonce).try_into().unwrap(),
                &hex(service_nonce).try_into().unwrap(),
                &bytes32(shared),
                &bytes32(node_public),
                &bytes32(service_public),
                slot,
            );
            assert_eq!(hex::encode(keys.node_to_service()), *n2s, "{line}");
            assert_eq!(hex::encode(keys.service_to_node()), *s2n, "{line}");
            let other = SessionKeys::derive_v3(
                &NodeKey::from_bytes(bytes32(key)),
                &hex(node_nonce).try_into().unwrap(),
                &hex(service_nonce).try_into().unwrap(),
                &bytes32(shared),
                &bytes32(node_public),
                &bytes32(service_public),
                slot ^ 1,
            );
            assert_ne!(other.node_to_service(), keys.node_to_service());
            seen += 1;
        }
    }
    assert_eq!(seen, 2);
}
