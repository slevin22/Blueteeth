//! An Apple TV of our own on this PC, to pair with and press keys on. It does
//! the TV's half of everything, so this shows that both halves fit; whether a
//! real one agrees is only known for the proof of the code (`srp.rs`).
#![allow(clippy::unwrap_used)]

use std::net::{Ipv4Addr, TcpListener};

use super::*;
use crate::quick_switch::Button;

const CODE: &str = "0427";
const SALT: [u8; 16] = [9; 16];

struct Tv {
    listener: TcpListener,
    me: Identity,
}

impl Tv {
    fn new() -> Self {
        Self {
            listener: TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(),
            me: Identity::generate().unwrap(),
        }
    }

    fn at(&self) -> SocketAddr {
        self.listener.local_addr().unwrap()
    }

    fn key(&self) -> Vec<u8> {
        self.me.key().unwrap().public_key().as_ref().to_vec()
    }

    fn accept(&self) -> TcpStream {
        let (socket, _) = self.listener.accept().unwrap();
        socket.set_read_timeout(Some(ANSWER_WITHIN)).unwrap();
        socket
    }
}

fn fields(socket: &TcpStream, kind: u8) -> Fields {
    let (was, said) = receive(socket, None).unwrap();
    assert_eq!(was, kind);
    Fields::read(said.get("_pd").unwrap().data().unwrap()).unwrap()
}

fn answer(socket: &TcpStream, kind: u8, fields: &[(u8, &[u8])]) {
    let message = map([("_pd", write_fields(fields).into())]).encode();
    send(socket, None, kind, &message).unwrap();
}

/// Lets one server pair, which gets its name and key.
fn take_pairing(tv: &Tv) -> Option<(Vec<u8>, Vec<u8>)> {
    let socket = tv.accept();
    let first = fields(&socket, frame::SETUP_START);
    assert_eq!(first.get(tlv::STEP).unwrap(), [1]);
    let group = srp::Group::new().unwrap();
    let own = srp::exponent(&[0x33; 64]);
    let public = srp::tv::public(&group, CODE, &SALT, &own);
    answer(
        &socket,
        frame::SETUP_NEXT,
        &[
            (tlv::STEP, &[2]),
            (tlv::SALT, &SALT),
            (tlv::PUBLIC_KEY, &public),
        ],
    );

    let third = fields(&socket, frame::SETUP_NEXT);
    let theirs = third.get(tlv::PUBLIC_KEY).unwrap();
    let key = srp::tv::key(&group, CODE, &SALT, &own, theirs);
    let (wanted, mine) = srp::proofs(&group, &SALT, theirs, &public, &key);
    if third.get(tlv::PROOF).unwrap() != wanted {
        let error: [(u8, &[u8]); 2] = [(tlv::STEP, &[4]), (tlv::ERROR, &[tlv::WRONG_CODE])];
        answer(&socket, frame::SETUP_NEXT, &error);
        return None;
    }
    let fourth: [(u8, &[u8]); 2] = [(tlv::STEP, &[4]), (tlv::PROOF, &mine)];
    answer(&socket, frame::SETUP_NEXT, &fourth);

    let fifth = fields(&socket, frame::SETUP_NEXT);
    let sealing = derive(&key, "Pair-Setup-Encrypt-Salt", "Pair-Setup-Encrypt-Info");
    let inner = open_named(&sealing, b"PS-Msg05", fifth.get(tlv::SEALED).unwrap()).unwrap();
    let inner = Fields::read(&inner).unwrap();
    let signed = derive(
        &key,
        "Pair-Setup-Controller-Sign-Salt",
        "Pair-Setup-Controller-Sign-Info",
    );
    let id = inner.get(tlv::IDENTIFIER).unwrap();
    let public = inner.get(tlv::PUBLIC_KEY).unwrap();
    UnparsedPublicKey::new(&ED25519, public)
        .verify(
            &[&signed, id, public].concat(),
            inner.get(tlv::SIGNATURE).unwrap(),
        )
        .unwrap();
    let name = Value::decode(inner.get(tlv::NAME).unwrap()).unwrap();
    assert_eq!(name.get("name").unwrap().text(), Some("Den PC"));

    let mine = write_fields(&[
        (tlv::IDENTIFIER, tv.me.id.as_bytes()),
        (tlv::PUBLIC_KEY, &tv.key()),
    ]);
    let sealed = seal_named(&sealing, b"PS-Msg06", &mine).unwrap();
    let sixth: [(u8, &[u8]); 2] = [(tlv::STEP, &[6]), (tlv::SEALED, &sealed)];
    answer(&socket, frame::SETUP_NEXT, &sixth);
    Some((id.to_vec(), public.to_vec()))
}

/// Lets in a paired server: what goes in and out is sealed then.
fn let_in(tv: &Tv, known: &[u8]) -> Option<(TcpStream, Sealing, Sealing)> {
    let socket = tv.accept();
    let first = fields(&socket, frame::VERIFY_START);
    let theirs = first.get(tlv::PUBLIC_KEY).unwrap();
    let secret = StaticSecret::from([0x21; 32]);
    let public = PublicKey::from(&secret).to_bytes();
    let their_key: [u8; 32] = theirs.try_into().unwrap();
    let shared = secret.diffie_hellman(&PublicKey::from(their_key));
    let key = derive(
        shared.as_bytes(),
        "Pair-Verify-Encrypt-Salt",
        "Pair-Verify-Encrypt-Info",
    );
    let id = tv.me.id.as_bytes();
    let signature = tv.me.sign(&[&public, id, theirs].concat()).unwrap();
    let inner = write_fields(&[(tlv::IDENTIFIER, id), (tlv::SIGNATURE, &signature)]);
    let sealed = seal_named(&key, b"PV-Msg02", &inner).unwrap();
    answer(
        &socket,
        frame::VERIFY_NEXT,
        &[
            (tlv::STEP, &[2]),
            (tlv::PUBLIC_KEY, &public),
            (tlv::SEALED, &sealed),
        ],
    );
    let (kind, said) = receive(&socket, None).ok()?;
    assert_eq!(kind, frame::VERIFY_NEXT);
    let third = Fields::read(said.get("_pd").unwrap().data().unwrap()).unwrap();
    let inner = open_named(&key, b"PV-Msg03", third.get(tlv::SEALED).unwrap()).unwrap();
    let inner = Fields::read(&inner).unwrap();
    let id = inner.get(tlv::IDENTIFIER).unwrap();
    UnparsedPublicKey::new(&ED25519, known)
        .verify(
            &[theirs, id, &public].concat(),
            inner.get(tlv::SIGNATURE).unwrap(),
        )
        .unwrap();
    answer(&socket, frame::VERIFY_NEXT, &[(tlv::STEP, &[4])]);
    let into = Sealing::new(&derive(shared.as_bytes(), "", "ClientEncrypt-main"));
    let out = Sealing::new(&derive(shared.as_bytes(), "", "ServerEncrypt-main"));
    Some((socket, into, out))
}

/// Takes what is asked, and answers with `content`.
fn asked(
    (socket, into, out): &mut (TcpStream, Sealing, Sealing),
    content: Value,
) -> (String, Value) {
    let (kind, said) = receive(socket, Some(into)).unwrap();
    assert_eq!(kind, frame::SEALED);
    let back = map([
        ("_c", content),
        ("_t", RESPONSE.into()),
        ("_x", said.get("_x").unwrap().clone()),
    ]);
    send(socket, Some(out), frame::SEALED, &back.encode()).unwrap();
    (
        said.get("_i").unwrap().text().unwrap().to_owned(),
        said.get("_c").unwrap().clone(),
    )
}

#[test]
fn a_tv_is_paired_with_the_code_it_shows() {
    let (tv, me) = (Tv::new(), Identity::generate().unwrap());
    thread::scope(|scope| {
        let taking = scope.spawn(|| take_pairing(&tv));
        let mut pairing = Pairing::start_at(tv.at(), &me, "Den PC").unwrap();
        for bad in ["", "123", "12a4", "12345"] {
            assert!(matches!(pairing.finish(bad), Err(TvError::WrongCode)));
        }
        assert_eq!(pairing.finish(" 0427 ").unwrap(), hex::encode(&tv.key()));
        let (id, key) = taking.join().unwrap().unwrap();
        assert_eq!(id, me.id.as_bytes());
        assert_eq!(key, me.key().unwrap().public_key().as_ref());

        let taking = scope.spawn(|| take_pairing(&tv));
        let mut pairing = Pairing::start_at(tv.at(), &me, "Den PC").unwrap();
        assert!(matches!(pairing.finish("0428"), Err(TvError::CodeUsedUp)));
        assert!(taking.join().unwrap().is_none());
    });
}

#[test]
fn keys_reach_a_paired_tv() {
    let (tv, me) = (Tv::new(), Identity::generate().unwrap());
    let known = me.key().unwrap().public_key().as_ref().to_vec();
    let (ready, was_ready) = mpsc::channel();
    let changed = move || {
        let _ = ready.send(());
    };
    let at = tv.at();
    let find = move |_| Ok(vec![at]);
    let pinned = hex::encode(&tv.key());
    let link = open_with(at.ip(), me, pinned, changed, |_| (), find).unwrap();

    let mut session = let_in(&tv, &known).unwrap();
    for wanted in [
        "_systemInfo",
        "_touchStart",
        "_sessionStart",
        "TVRCSessionStart",
    ] {
        let (what, _) = asked(&mut session, map([("_sid", 7.into())]));
        assert_eq!(what, wanted);
    }
    was_ready.recv_timeout(ANSWER_WITHIN).unwrap();
    assert!(link.is_ready() && link.problem().is_none());
    let asleep = map([("state", ASLEEP.into())]);
    assert_eq!(asked(&mut session, asleep.clone()).0, "FetchAttentionState");

    let keys = link.sender();
    let press = |button| {
        keys.send(Held::from([button])).unwrap();
        keys.send(Held::new()).unwrap();
    };
    press(Button::Media(crate::tv::media::BACK));
    for way in [1, 2] {
        let (what, content) = asked(&mut session, map([]));
        assert_eq!(what, "_hidC");
        let wanted = map([("_hBtS", way.into()), ("_hidC", 5.into())]);
        assert_eq!(content, wanted);
    }
    press(Button::Media(crate::tv::media::FORWARD));
    for does in [8, 9] {
        let (what, content) = asked(&mut session, map([]));
        assert_eq!(
            (what.as_str(), content),
            ("_mcc", map([("_mcc", does.into())]))
        );
    }

    drop(session);
    was_ready.recv_timeout(ANSWER_WITHIN).unwrap();
    assert!(!link.is_ready() && link.problem().is_some());
}

#[test]
fn another_tv_is_refused() {
    let (tv, me) = (Tv::new(), Identity::generate().unwrap());
    let other = hex::encode(me.key().unwrap().public_key().as_ref());
    thread::scope(|scope| {
        let letting = scope.spawn(|| let_in(&tv, &[0; 32]).is_none());
        let mut wire = Wire::connect(tv.at()).unwrap();
        assert!(wire.verify(&me, &other).is_err());
        drop(wire);
        assert!(letting.join().unwrap(), "it wasn't told who this is");
    });
}

#[test]
fn an_identity_is_kept() {
    let me = Identity::generate().unwrap();
    assert_eq!(me.id.len(), 36);
    assert_eq!(me.address().len(), 17);
    assert_ne!(me.seed, Identity::generate().unwrap().seed);
}
