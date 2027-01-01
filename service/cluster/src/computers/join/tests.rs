use super::*;
use crate::hex;
use std::io::Read;
use std::net::TcpListener;
use std::sync::Arc;
use std::thread;

/// The test vectors in protocol/tunnel.md §19.3.
const CODE: &[u8; 20] = b"KQ7M2XPA9RTVHC4DW8NB";
const MAIN_NONCE: [u8; 16] = [0xC0; 16];
const JOINED_NONCE: [u8; 16] = [0xD0; 16];
const MAIN_ID: &str = "RC0123456789ABCD";
const JOINED_ID: &str = "RCFEDCBA98765432";
const LINK_KEY: [u8; 32] = [0x42; 32];
const MAIN_SECRET: [u8; 32] = [0xC1; 32];
const JOINED_SECRET: [u8; 32] = [0xD1; 32];

fn hellos() -> Hellos {
    Hellos {
        main_nonce: MAIN_NONCE,
        joined_nonce: JOINED_NONCE,
        main_public: *Ephemeral::from_secret(MAIN_SECRET).public(),
        joined_public: *Ephemeral::from_secret(JOINED_SECRET).public(),
    }
}

/// The code, then main proof, joined proof, K_m2j and K_j2m.
fn vectors() -> (JoinCode, [[u8; 32]; 4]) {
    let code = JoinCode::from_canonical(CODE).unwrap();
    let hellos = hellos();
    let shared = Ephemeral::from_secret(MAIN_SECRET)
        .agree(&hellos.joined_public)
        .unwrap();
    let [main, joined] = proofs(&code, &hellos);
    let [m2j, j2m] = seal_keys(&code, &hellos, &shared);
    (code, [main, joined, *m2j, *j2m])
}

/// The main proof for `code` over the vector hellos.
fn main_proof(code: &JoinCode) -> [u8; 32] {
    proofs(code, &hellos())[0]
}

fn offer() -> Offer {
    Offer {
        id: MAIN_ID.into(),
        key: NodeKey::from_bytes(LINK_KEY),
        name: "Living room".into(),
        port: None,
    }
}

#[test]
fn an_offer_carries_mains_port_when_it_has_one() {
    let (_, [_, _, m2j, _]) = vectors();
    let with_port = Offer {
        port: Some(47130),
        ..offer()
    };
    let record = seal_offer(&m2j, &with_port).unwrap();
    let plain = Opener::new(&m2j).open(&record[2..]).unwrap();
    assert_eq!(&plain[plain.len() - 2..], &47130u16.to_le_bytes());
    assert_eq!(parse_offer(&plain).unwrap(), with_port);
    assert!(
        parse_offer(&[&plain[..], &[0]].concat()).is_err(),
        "3 extra bytes"
    );
}

#[test]
fn the_vectors_are_in_the_protocol_text() {
    let (_, [main, joined, m2j, j2m]) = vectors();
    let offer = seal_offer(&m2j, &offer()).unwrap();
    let accepted = seal_accepted(
        &j2m,
        &Accepted {
            id: JOINED_ID.into(),
            name: "Desk".into(),
        },
    )
    .unwrap();
    let text = include_str!("../../../../../protocol/tunnel.md");
    let hellos = hellos();
    let shared = Ephemeral::from_secret(JOINED_SECRET)
        .agree(&hellos.main_public)
        .unwrap();
    for vector in [
        hex::encode(&hellos.main_public),
        hex::encode(&hellos.joined_public),
        hex::encode(&*shared),
        hex::encode(&main),
        hex::encode(&joined),
        hex::encode(&m2j),
        hex::encode(&j2m),
        hex::encode(&offer),
        hex::encode(&accepted),
    ] {
        assert!(
            text.contains(&vector),
            "{vector} missing from tunnel.md §19.3"
        );
    }
}

#[test]
fn proofs_and_keys_differ_and_depend_on_everything() {
    let (code, p) = vectors();
    for i in 0..4 {
        for j in i + 1..4 {
            assert_ne!(p[i], p[j]);
        }
    }
    let other = JoinCode::from_canonical(b"KQ7M2XPA9RTVHC4DW8NC").unwrap();
    assert_ne!(main_proof(&other), p[0]);
    let mut swapped = hellos();
    std::mem::swap(&mut swapped.main_nonce, &mut swapped.joined_nonce);
    assert_ne!(proofs(&code, &swapped)[0], p[0], "order matters");
    let mut other_key = hellos();
    other_key.joined_public = *Ephemeral::from_secret([0xD2; 32]).public();
    assert_ne!(
        proofs(&code, &other_key)[0],
        p[0],
        "the public keys are covered"
    );
    assert_ne!(
        *seal_keys(&code, &hellos(), &[7; 32])[0],
        p[2],
        "the shared secret is in the sealing keys"
    );
    assert!(verify(&code, LABEL_MAIN_PROOF, &hellos(), &p[0]));
    let mut bad = p[0];
    bad[31] ^= 1;
    assert!(!verify(&code, LABEL_MAIN_PROOF, &hellos(), &bad));
    assert!(!verify(&code, LABEL_MAIN_PROOF, &hellos(), &p[0][..31]));
}

#[test]
fn codes_are_made_parsed_and_grouped() {
    let code = JoinCode::generate().unwrap();
    let shown = code.grouped();
    assert_eq!(shown.len(), 24);
    assert_eq!(shown.matches('-').count(), 4);
    assert_eq!(JoinCode::parse(&shown), Some(code.clone()));
    assert_eq!(JoinCode::parse(&shown.to_lowercase()), Some(code.clone()));
    assert_ne!(JoinCode::generate().unwrap(), code, "random");
    assert_eq!(format!("{code:?}"), "JoinCode(..)");
    let typed = JoinCode::parse("kq7m 2xpa-9rtv hc4d-w8nb").unwrap();
    assert_eq!(typed.grouped(), "KQ7M-2XPA-9RTV-HC4D-W8NB");
    assert_eq!(
        JoinCode::parse("OIL0000000000000000A").unwrap().grouped(),
        "0110-0000-0000-0000-000A"
    );
    for bad in [
        "",
        "KQ7M",
        "KQ7M-2XPA-9RTV-HC4D-W8NBX",
        "KQ7M-2XPA-9RTV-HC4D-W8NU",
        "KQ7M-2XPA-9RTV-HC4D-W8N!",
    ] {
        assert_eq!(JoinCode::parse(bad), None, "{bad}");
    }
}

#[test]
fn offers_and_answers_round_trip_and_refuse_bad_ids() {
    let (_, [_, _, m2j, j2m]) = vectors();
    let record = seal_offer(&m2j, &offer()).unwrap();
    let plain = Opener::new(&m2j).open(&record[2..]).unwrap();
    assert_eq!(parse_offer(&plain).unwrap(), offer());
    assert!(
        Opener::new(&j2m).open(&record[2..]).is_err(),
        "one key per direction"
    );
    let mut bad = offer();
    bad.id = "E6614C311B7A8B2C".into();
    assert!(
        seal_offer(&m2j, &bad).is_err(),
        "a node serial isn't a computer id"
    );
    assert!(parse_offer(&plain[..plain.len() - 1]).is_err());
    let accepted = Accepted {
        id: JOINED_ID.into(),
        name: "Desk\u{7}PC".into(),
    };
    let record = seal_accepted(&j2m, &accepted).unwrap();
    let plain = Opener::new(&j2m).open(&record[2..]).unwrap();
    assert_eq!(
        parse_accepted(&plain).unwrap().name,
        "DeskPC",
        "no control characters"
    );
    assert_eq!(clean_name(&"é".repeat(40)).len(), 64);
    assert!(format!("{:?}", offer()).contains("Living room"));
    assert!(!format!("{:?}", offer()).contains("42"), "no key in Debug");
}

#[test]
fn ids_are_checked() {
    assert!(is_computer_id(MAIN_ID));
    let made = new_computer_id().unwrap();
    assert!(is_computer_id(&made), "{made}");
    for bad in [
        "",
        "RC0123456789abcd",
        "RX0123456789ABCD",
        "RC0123456789ABC",
        "E6614C311B7A8B2C",
    ] {
        assert!(!is_computer_id(bad), "{bad}");
    }
}

const HOST_A: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 10));
const HOST_B: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 11));

#[test]
fn the_desk_counts_wrong_codes_locks_and_expires() {
    let start = Instant::now();
    let mut desk = JoinDesk::default();
    assert_eq!(desk.ready(HOST_A, start), status::NO_CODE_OR_WRONG);
    let code = desk.open(start).unwrap();
    assert_eq!(desk.ready(HOST_A, start), status::OK);
    let wrong = [0; 32];
    for _ in 0..2 {
        assert_eq!(desk.check(&hellos(), &wrong, HOST_A, start), Verdict::Wrong);
    }
    assert_eq!(
        desk.ready(HOST_A, start),
        status::OK,
        "two wrong: still open"
    );
    assert_eq!(desk.check(&hellos(), &wrong, HOST_A, start), Verdict::Wrong);
    assert_eq!(desk.ready(HOST_A, start), status::LOCKED);
    let right = main_proof(&code);
    assert_eq!(
        desk.check(&hellos(), &right, HOST_A, start),
        Verdict::Locked,
        "even the right code, from the locked address"
    );
    // Someone else's wrong codes neither lock out nor void the code.
    assert_eq!(desk.ready(HOST_B, start), status::OK);
    assert_eq!(
        desk.check(&hellos(), &right, HOST_B, start),
        Verdict::Right(code.clone())
    );
    let later = start + LOCKOUT + Duration::from_secs(1);
    let _ = desk.open(start).unwrap();
    assert_eq!(
        desk.ready(HOST_A, start),
        status::LOCKED,
        "a new code keeps the lock"
    );
    let code = desk.open(later).unwrap();
    assert_eq!(desk.ready(HOST_A, later), status::OK, "until it ends");

    // Single use, and expiry.
    let right = main_proof(&code);
    assert_eq!(
        desk.check(&hellos(), &right, HOST_A, later),
        Verdict::Right(code.clone())
    );
    assert_eq!(
        desk.check(&hellos(), &right, HOST_A, later),
        Verdict::NoCode
    );
    let code = desk.open(later).unwrap();
    let right = main_proof(&code);
    let expired = later + CODE_LIFETIME + Duration::from_secs(1);
    assert_eq!(desk.ready(HOST_A, expired), status::NO_CODE_OR_WRONG);
    assert_eq!(
        desk.check(&hellos(), &right, HOST_A, expired),
        Verdict::NoCode
    );
}

#[test]
fn many_addresses_lock_joining_for_everyone_and_void_the_code() {
    let now = Instant::now();
    let mut desk = JoinDesk::default();
    let code = desk.open(now).unwrap();
    let wrong = [0; 32];
    for i in 0..MAX_WRONG_ALL {
        let from = IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, u8::try_from(i).unwrap()));
        assert_eq!(desk.ready(from, now), status::OK, "try {i}");
        assert_eq!(desk.check(&hellos(), &wrong, from, now), Verdict::Wrong);
    }
    assert_eq!(desk.ready(HOST_B, now), status::LOCKED);
    let right = main_proof(&code);
    assert_eq!(desk.check(&hellos(), &right, HOST_B, now), Verdict::Locked);
    assert!(desk.open(now).is_err(), "no new code while locked");
    let later = now + LOCKOUT + Duration::from_secs(1);
    assert_eq!(
        desk.ready(HOST_B, later),
        status::NO_CODE_OR_WRONG,
        "the old code was voided"
    );
}

/// A listener that serves one join per connection with `desk`.
type Served = thread::JoinHandle<Vec<Result<(String, String), String>>>;

fn joined_side(desk: Arc<Mutex<JoinDesk>>) -> (SocketAddr, Served) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let mut results = Vec::new();
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut magic = [0; 4];
            stream.read_exact(&mut magic).unwrap();
            assert_eq!(magic, JOIN_MAGIC);
            let desk = desk.clone();
            let result = serve(stream, &desk, |offer| {
                assert_eq!(offer.key.as_bytes(), &LINK_KEY);
                Ok(Accepted {
                    id: JOINED_ID.into(),
                    name: "Desk".into(),
                })
            });
            results.push(result.map_err(|e| e.to_string()));
        }
        results
    });
    (address, handle)
}

#[test]
fn a_join_over_loopback_with_the_right_code_then_single_use() {
    let desk = Arc::new(Mutex::new(JoinDesk::default()));
    let code = desk.lock().unwrap().open(Instant::now()).unwrap();
    let (address, handle) = joined_side(desk.clone());
    let accepted = join(address, &code, &offer()).unwrap();
    assert_eq!(accepted.id, JOINED_ID);
    assert_eq!(accepted.name, "Desk");
    assert!(matches!(
        join(address, &code, &offer()),
        Err(JoinError::NoCode)
    ));
    let results = handle.join().unwrap();
    assert_eq!(
        results[0],
        Ok((MAIN_ID.to_owned(), "Living room".to_owned()))
    );
    assert!(results[1].is_err());
}

/// The connection is closed without an answer.
fn closed_unanswered(mut stream: TcpStream) {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut byte = [0; 1];
    assert!(
        !matches!(stream.read(&mut byte), Ok(n) if n > 0),
        "answered"
    );
}

#[test]
fn a_version_1_join_and_a_weak_public_key_are_refused() {
    let desk = Arc::new(Mutex::new(JoinDesk::default()));
    desk.lock().unwrap().open(Instant::now()).unwrap();
    let (address, handle) = joined_side(desk.clone());
    // A main from before version 2: RMBJ, 1, its nonce.
    let mut old = JOIN_MAGIC.to_vec();
    old.push(1);
    old.extend_from_slice(&MAIN_NONCE);
    let mut stream = TcpStream::connect(address).unwrap();
    stream.write_all(&old).unwrap();
    closed_unanswered(stream);
    // Version 2 with an all-zero public key (a low-order point).
    let mut weak = JOIN_MAGIC.to_vec();
    weak.push(JOIN_VERSION);
    weak.extend_from_slice(&MAIN_NONCE);
    weak.extend_from_slice(&[0; 32]);
    let mut stream = TcpStream::connect(address).unwrap();
    stream.write_all(&weak).unwrap();
    closed_unanswered(stream);
    let results = handle.join().unwrap();
    assert!(results.iter().all(Result::is_err));
    let desk = desk.lock().unwrap();
    assert!(
        desk.open_for(Instant::now()).is_some(),
        "the code stays open"
    );
    assert_eq!(desk.wrong, 0, "not counted as wrong codes");
}

#[test]
fn a_wrong_code_is_refused_and_counted() {
    let desk = Arc::new(Mutex::new(JoinDesk::default()));
    desk.lock().unwrap().open(Instant::now()).unwrap();
    let (address, handle) = joined_side(desk.clone());
    let wrong = JoinCode::generate().unwrap();
    assert!(matches!(
        join(address, &wrong, &offer()),
        Err(JoinError::WrongCode)
    ));
    assert!(matches!(
        join(address, &wrong, &offer()),
        Err(JoinError::WrongCode)
    ));
    let results = handle.join().unwrap();
    assert!(results.iter().all(Result::is_err));
    assert_eq!(desk.lock().unwrap().wrong, 2);
}
