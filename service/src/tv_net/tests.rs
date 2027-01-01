//! A box of our own on this PC, to pair with and press keys on.
#![allow(clippy::unwrap_used)]

use std::net::{Ipv4Addr, TcpListener};
use std::sync::LazyLock;
use std::time::Instant;

use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DistinguishedName as Names, ServerConfig, ServerConnection};

use super::*;
use crate::quick_switch::Button;

/// Making an RSA key takes a while: one each for all tests.
static ME: LazyLock<Identity> = LazyLock::new(|| Identity::generate().unwrap());
static TV: LazyLock<Identity> = LazyLock::new(|| Identity::generate().unwrap());

/// Wants a certificate, and takes any.
#[derive(Debug)]
struct Anyone(Arc<CryptoProvider>);

impl ClientCertVerifier for Anyone {
    fn root_hint_subjects(&self) -> &[Names] {
        &[]
    }
    fn verify_client_cert(
        &self,
        _cert: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        let known = self.0.signature_verification_algorithms;
        known.supported_schemes()
    }
}

type Box = StreamOwned<ServerConnection, TcpStream>;

fn listen_here() -> (TcpListener, SocketAddr) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let at = listener.local_addr().unwrap();
    (listener, at)
}

type Staying<C> = Around<C, fn(SocketAddr), fn() -> Vec<SocketAddr>>;

/// Around a link whose box stays where it is.
fn staying<C: Fn()>(changed: C) -> Staying<C> {
    Around {
        changed,
        moved: |_| (),
        find: Vec::new,
    }
}

fn accept(listener: &TcpListener) -> Box {
    accept_as(listener, &TV)
}

fn accept_as(listener: &TcpListener, tv: &Identity) -> Box {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let key = PrivatePkcs8KeyDer::from(tv.key.clone());
    let config = ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_client_cert_verifier(Arc::new(Anyone(provider)))
        .with_single_cert(vec![CertificateDer::from(tv.cert.clone())], key.into())
        .unwrap();
    let connection = ServerConnection::new(Arc::new(config)).unwrap();
    let (socket, _) = listener.accept().unwrap();
    socket.set_read_timeout(Some(ANSWER_WITHIN)).unwrap();
    StreamOwned::new(connection, socket)
}

fn say(stream: &mut Box, message: &Fields) {
    stream.write_all(&message.framed()).unwrap();
    stream.flush().unwrap();
}

/// The code a box with this pair of certificates shows.
fn code_for(client: &[u8], server: &[u8]) -> String {
    let mut hash = Sha256::new();
    for part in [&rsa_numbers(client).unwrap(), &rsa_numbers(server).unwrap()] {
        hash.update(part);
    }
    hash.update([0xAB, 0xCD]);
    format!("{:02x}ABCD", hash.finalize()[0])
}

#[test]
fn a_box_is_paired_with_the_code_it_shows() {
    let (listener, at) = listen_here();
    let tv = thread::spawn(move || {
        let mut stream = accept(&listener);
        for (asked, answer) in [
            (pair::REQUEST, pair::REQUEST_ACK),
            (pair::OPTIONS, pair::OPTIONS),
            (pair::CONFIGURATION, pair::CONFIGURATION_ACK),
            (pair::SECRET, pair::SECRET_ACK),
        ] {
            let said = Fields::read(&mut stream).unwrap();
            assert!(said.get(asked).is_some(), "{asked}");
            let back = Fields::default()
                .number(pair::STATUS, pair::OK)
                .message(answer, &Fields::default());
            say(&mut stream, &back);
        }
    });
    let mut pairing = Pairing::start_at(at, &ME, "Den PC").unwrap();
    let code = code_for(&ME.cert, &TV.cert);
    let wrong = if code.starts_with("00") {
        "01ABCD"
    } else {
        "00ABCD"
    };
    for wrong in [wrong, "", "ABCD", "hello!"] {
        assert!(matches!(pairing.finish(wrong), Err(TvError::WrongCode)));
    }
    assert_eq!(pairing.finish(&code).unwrap(), fingerprint(&TV.cert));
    tv.join().unwrap();
}

#[test]
fn keys_reach_a_paired_box_and_another_is_refused() {
    let (listener, at) = listen_here();
    let (ready, was_ready) = mpsc::channel();
    let pinned = fingerprint(&TV.cert);
    let changed = move || {
        let _ = ready.send(());
    };
    let link = Link::open_at(at, ME.clone(), pinned, staying(changed)).unwrap();
    let mut tv = accept(&listener);
    let hello = Fields::default().number(1, 622);
    say(
        &mut tv,
        &Fields::default().message(remote::CONFIGURE, &hello),
    );
    let mine = Fields::read(&mut tv).unwrap().get(remote::CONFIGURE);
    assert_eq!(mine.unwrap().get_number(1), 622 & remote::FEATURES);
    say(
        &mut tv,
        &Fields::default().message(remote::SET_ACTIVE, &hello),
    );
    assert!(Fields::read(&mut tv)
        .unwrap()
        .get(remote::SET_ACTIVE)
        .is_some());
    let on = Fields::default().number(1, 1);
    say(&mut tv, &Fields::default().message(remote::START, &on));
    was_ready.recv_timeout(ANSWER_WITHIN).unwrap();
    assert!(link.is_ready() && link.problem().is_none());

    let keys = link.sender();
    keys.send(Held::from([Button::Media(0x41)])).unwrap();
    keys.send(Held::new()).unwrap();
    for way in [remote::DOWN, remote::UP] {
        let key = Fields::read(&mut tv).unwrap().get(remote::KEY).unwrap();
        assert_eq!((key.get_number(1), key.get_number(2)), (23, way));
    }
    let ping = Fields::default().number(1, 77);
    say(&mut tv, &Fields::default().message(remote::PING, &ping));
    let pong = Fields::read(&mut tv).unwrap().get(remote::PONG).unwrap();
    assert_eq!(pong.get_number(1), 77);

    drop(tv);
    was_ready.recv_timeout(ANSWER_WITHIN).unwrap();
    assert!(!link.is_ready() && link.problem().is_some());
    drop(link);

    // Another box at that address, or this one after a reset.
    let (other, at) = listen_here();
    let listening = thread::spawn(move || {
        let mut stream = accept(&other);
        let _ = Fields::read(&mut stream);
    });
    assert!(connect(at, &ME, Some(&"00".repeat(32))).is_err());
    listening.join().unwrap();
}

#[test]
fn a_box_that_moved_is_found_by_its_certificate() {
    let (gone, before) = listen_here();
    let (stranger, strangers) = listen_here();
    let (listener, now) = listen_here();
    drop(gone);
    let other = thread::spawn(move || {
        let mut stream = accept_as(&stranger, &ME);
        let _ = Fields::read(&mut stream); // refused
    });
    let (tell, moved) = mpsc::channel();
    let around = Around {
        changed: || (),
        moved: move |to| {
            let _ = tell.send(to);
        },
        find: move || vec![before, strangers, now],
    };
    let link = Link::open_at(before, ME.clone(), fingerprint(&TV.cert), around).unwrap();
    let mut tv = accept(&listener);
    say(&mut tv, &Fields::default());
    other.join().unwrap();
    assert_eq!(moved.recv_timeout(ANSWER_WITHIN).unwrap(), now);

    // It's asked there first from now on.
    drop(tv);
    let mut tv = accept(&listener);
    say(&mut tv, &Fields::default());
    assert!(moved.try_recv().is_err());
    drop(link);
}

#[test]
fn a_link_ends_at_once_when_it_is_dropped() {
    let (listener, at) = listen_here();
    let link = Link::open_at(at, ME.clone(), fingerprint(&TV.cert), staying(|| ())).unwrap();
    let mut tv = accept(&listener);
    say(&mut tv, &Fields::default());
    let started = Instant::now();
    drop(link);
    assert!(Fields::read(&mut tv).is_err());
    assert!(started.elapsed() < Duration::from_secs(3));
}
