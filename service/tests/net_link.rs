//! The tunnel over Wi-Fi end to end (protocol/tunnel.md §8): a fake node,
//! written here from the protocol text with the crypto crates directly (not
//! the service's own record code), connects over loopback TCP to the
//! service's listener, handshakes (link version 2 with X25519, or 1), and
//! exchanges frames both ways; and the downgrade rule. The other way, the
//! service's own node side (`connect_as_node`, as a main computer uses it)
//! meets a fake service.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests fail loudly by design

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use blueteeth::tunnel::frame::{Frame, Reader};
use blueteeth::tunnel::keys::KeyStore;
use blueteeth::tunnel::link;
use blueteeth::tunnel::message::{Hello, Message};
use blueteeth::tunnel::net::{self, Incoming, Listener, NodeKey};
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};

const SERIAL: &str = "E6614C311B7A8B2C";
/// A main computer's id: the serial it connects to a joined computer with.
const COMPUTER: &str = "RC0123456789ABCD";
/// The §8.1 version 2 vectors: the node's ephemeral secret (RFC 7748
/// Alice's) and its public key.
const V2_NODE_SECRET: &str = "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a";
const V2_NODE_PUBLIC: &str = "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a";
/// The service's (Bob's), the shared secret and the session keys, with the
/// §8.1 node key and nonces.
const V2_SERVICE_SECRET: &str = "5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb";
const V2_SHARED: &str = "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742";
const V2_N2S: &str = "f419924142c487012df1008c8a230f65900426877a87a30acba8964d2f6772fb";
const V2_S2N: &str = "196f2b6414c7f12efdebcaf21800a2052cf8c51e6f7e4e9b50ec78b5de755444";

fn hex32(text: &str) -> [u8; 32] {
    let bytes: Vec<u8> = (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect();
    bytes.try_into().unwrap()
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// =============================================================================
// The fake node
// =============================================================================

/// HMAC-SHA256(key, label ‖ parts).
fn derive(key: &[u8; 32], label: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).unwrap();
    mac.update(label);
    for part in parts {
        mac.update(part);
    }
    mac.finalize().into_bytes().into()
}

/// The version 2 keys (n2s, s2n), from the protocol text.
fn derive_v2(
    key: &[u8; 32],
    node_nonce: &[u8; 16],
    service_nonce: &[u8; 16],
    shared: &[u8; 32],
    node_public: &[u8; 32],
    service_public: &[u8; 32],
) -> ([u8; 32], [u8; 32]) {
    let parts: [&[u8]; 5] = [
        node_nonce,
        service_nonce,
        shared,
        node_public,
        service_public,
    ];
    // The labels keep the project's old name on purpose (docs/rename.md).
    (
        derive(key, b"roamba v2 n2s", &parts),
        derive(key, b"roamba v2 s2n", &parts),
    )
}

fn nonce(counter: u64) -> Nonce {
    let mut bytes = [0; 12];
    bytes[..8].copy_from_slice(&counter.to_le_bytes());
    Nonce::from(bytes)
}

struct FakeNode {
    stream: TcpStream,
    tx: ChaCha20Poly1305,
    rx: ChaCha20Poly1305,
    tx_count: u64,
    rx_count: u64,
    frames: Reader,
    seq: u16,
}

impl FakeNode {
    /// Connects and handshakes as net_link.c does (firmware 0.11.14: link
    /// version 2, with the §8.1 vector ephemeral secret).
    fn connect(address: SocketAddr, key: &[u8; 32]) -> Self {
        Self::connect_as(address, key, 2, SERIAL)
    }

    /// Connects and handshakes with link `version` as `serial`.
    fn connect_as(address: SocketAddr, key: &[u8; 32], version: u8, serial: &str) -> Self {
        let mut stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let node_nonce = [0x4E; 16];
        let mut hello = b"RMBA".to_vec();
        hello.push(version);
        hello.extend_from_slice(serial.as_bytes());
        hello.extend_from_slice(&node_nonce);
        assert_eq!(hello.len(), 37);
        let secret = StaticSecret::from(hex32(V2_NODE_SECRET));
        let node_public = PublicKey::from(&secret).to_bytes();
        assert_eq!(to_hex(&node_public), V2_NODE_PUBLIC);
        if version == 2 {
            hello.extend_from_slice(&node_public);
        }
        stream.write_all(&hello).unwrap();
        let mut service_nonce = [0; 16];
        stream.read_exact(&mut service_nonce).unwrap();
        let (n2s, s2n) = if version == 2 {
            let mut service_public = [0; 32];
            stream.read_exact(&mut service_public).unwrap();
            let shared = secret.diffie_hellman(&PublicKey::from(service_public));
            assert!(shared.was_contributory());
            derive_v2(
                key,
                &node_nonce,
                &service_nonce,
                shared.as_bytes(),
                &node_public,
                &service_public,
            )
        } else {
            let parts: [&[u8]; 2] = [&node_nonce, &service_nonce];
            (
                derive(key, b"roamba n2s", &parts),
                derive(key, b"roamba s2n", &parts),
            )
        };
        Self {
            stream,
            tx: ChaCha20Poly1305::new(&Key::from(n2s)),
            rx: ChaCha20Poly1305::new(&Key::from(s2n)),
            tx_count: 0,
            rx_count: 0,
            frames: Reader::new(),
            seq: 0,
        }
    }

    /// Sends a frame as one record, as net_link_send does.
    fn send(&mut self, message: &Message) {
        let frame = Frame {
            kind: message.kind(),
            flags: 0,
            seq: self.seq,
            timestamp: 1000,
            payload: message.encode().unwrap(),
        };
        self.seq = self.seq.wrapping_add(1);
        let sealed = self
            .tx
            .encrypt(&nonce(self.tx_count), frame.encode().unwrap().as_slice())
            .unwrap();
        self.tx_count += 1;
        let mut record = u16::try_from(sealed.len()).unwrap().to_le_bytes().to_vec();
        record.extend_from_slice(&sealed);
        self.stream.write_all(&record).unwrap();
    }

    /// The next frame from the service.
    fn next(&mut self) -> Message {
        loop {
            if let Some(frame) = self.frames.next_frame() {
                return Message::decode(frame.kind, &frame.payload).unwrap();
            }
            let mut length = [0; 2];
            self.stream.read_exact(&mut length).unwrap();
            let mut sealed = vec![0; usize::from(u16::from_le_bytes(length))];
            assert!(sealed.len() <= 2062 + 16, "record within the node's buffer");
            self.stream.read_exact(&mut sealed).unwrap();
            let plain = self
                .rx
                .decrypt(&nonce(self.rx_count), sealed.as_slice())
                .unwrap();
            self.rx_count += 1;
            self.frames.push(&plain);
        }
    }
}

// =============================================================================
// The service side
// =============================================================================

fn temporary_keys(name: &str) -> Arc<KeyStore> {
    let dir = std::env::temp_dir().join(format!("blueteeth-net-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    Arc::new(KeyStore::new(dir))
}

/// A listener on a free loopback port whose handler opens the tunnel as the
/// service does for USB (fence, then frames), reports what it got, and
/// sends an output report back.
fn service(keys: Arc<KeyStore>) -> (Listener, Receiver<Result<Vec<Message>, String>>) {
    let (results, results_rx): (Sender<_>, _) = mpsc::channel();
    let handler = Arc::new(move |incoming: Incoming| {
        assert!(incoming.serial() == SERIAL || incoming.serial() == COMPUTER);
        let outcome = (|| {
            let (mut reader, mut writer) = incoming.accept().map_err(|e| e.to_string())?;
            assert!(reader.is_net());
            link::fence(&mut reader, &mut writer).map_err(|e| e.to_string())?;
            let mut got = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(5);
            while got.len() < 2 {
                let frame = reader
                    .next(deadline)
                    .map_err(|e| e.to_string())?
                    .ok_or("no frames")?;
                got.push(Message::decode(frame.kind, &frame.payload).map_err(|e| e.to_string())?);
            }
            writer
                .send(&Message::OutputReport {
                    dev: 0,
                    report_type: 2,
                    report: vec![0x01, 0xAA],
                })
                .map_err(|e| e.to_string())?;
            Ok(got)
        })();
        let _ = results.send(outcome);
    });
    let address: SocketAddr = "127.0.0.1:0".parse().unwrap();
    (Listener::start(address, keys, handler).unwrap(), results_rx)
}

fn hello() -> Message {
    Message::Hello(Hello {
        protocol_version: 1,
        firmware: [0, 8, 1],
        max_devices: 5,
        max_payload: 2048,
    })
}

// =============================================================================
// Tests
// =============================================================================

/// The fence answered as the firmware does, a HELLO and a LOG sent, and
/// the service's output report received.
fn exchange(node: &mut FakeNode, results: &Receiver<Result<Vec<Message>, String>>) {
    // The fence: PING then SYNC, answered as the firmware does.
    let Message::Ping { cookie } = node.next() else {
        panic!("expected the fence PING");
    };
    assert_eq!(node.next(), Message::Sync);
    node.send(&Message::Pong {
        cookie,
        ping_time: 0,
    });
    node.send(&hello());
    node.send(&Message::Log {
        level: 3,
        text: "hello over Wi-Fi".into(),
    });

    let got = results
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    assert_eq!(got[0], hello());
    assert!(matches!(&got[1], Message::Log { text, .. } if text == "hello over Wi-Fi"));
    assert_eq!(
        node.next(),
        Message::OutputReport {
            dev: 0,
            report_type: 2,
            report: vec![0x01, 0xAA],
        }
    );
}

#[test]
fn a_node_connects_handshakes_and_exchanges_frames() {
    let keys = temporary_keys("ok");
    let key = *keys.key_or_new(SERIAL).unwrap().as_bytes();
    let (listener, results) = service(keys.clone());
    let mut node = FakeNode::connect(listener.local_addr(), &key);
    exchange(&mut node, &results);
    assert!(keys.speaks_v2(SERIAL), "noted once its first record opened");
    drop(listener);
    let _ = std::fs::remove_dir_all(keys.dir());
}

#[test]
fn version_1_is_taken_until_the_node_speaks_version_2_then_refused() {
    let keys = temporary_keys("downgrade");
    let key = *keys.key_or_new(SERIAL).unwrap().as_bytes();
    let (listener, results) = service(keys.clone());

    // Firmware before 0.11.14, never seen on version 2: let in, twice.
    for _ in 0..2 {
        let mut old = FakeNode::connect_as(listener.local_addr(), &key, 1, SERIAL);
        exchange(&mut old, &results);
        assert!(!keys.speaks_v2(SERIAL));
    }

    // A hello alone (no key proved) doesn't mark the node.
    let mut stream = TcpStream::connect(listener.local_addr()).unwrap();
    let mut hello = b"RMBA\x02".to_vec();
    hello.extend_from_slice(SERIAL.as_bytes());
    hello.extend_from_slice(&[0; 16]);
    hello.extend_from_slice(&hex32(V2_NODE_PUBLIC));
    stream.write_all(&hello).unwrap();
    let mut answer = [0; 48];
    stream.read_exact(&mut answer).unwrap();
    drop(stream);
    let _ = results.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(!keys.speaks_v2(SERIAL), "not without a record");

    // Updated: version 2, which marks it...
    let mut new = FakeNode::connect(listener.local_addr(), &key);
    exchange(&mut new, &results);
    assert!(keys.speaks_v2(SERIAL));
    drop(new);

    // ...and version 1 is refused from then on, before any answer.
    let stream = TcpStream::connect(listener.local_addr()).unwrap();
    let mut old = stream.try_clone().unwrap();
    let mut hello = b"RMBA\x01".to_vec();
    hello.extend_from_slice(SERIAL.as_bytes());
    hello.extend_from_slice(&[0; 16]);
    old.write_all(&hello).unwrap();
    closed_without_nonce(stream);

    // A new key (set up again over USB) takes version 1 again.
    let fresh = NodeKey::generate().unwrap();
    keys.set_key(SERIAL, &fresh).unwrap();
    let mut old = FakeNode::connect_as(listener.local_addr(), fresh.as_bytes(), 1, SERIAL);
    exchange(&mut old, &results);
    assert!(results.try_recv().is_err());
    drop(listener);
    let _ = std::fs::remove_dir_all(keys.dir());
}

#[test]
fn a_computer_needs_version_2() {
    let keys = temporary_keys("computer");
    let key = NodeKey::generate().unwrap();
    // A joined computer keeps main's link key as a node key for main's id.
    keys.set_key(COMPUTER, &key).unwrap();
    let (listener, results) = service(keys.clone());
    let stream = TcpStream::connect(listener.local_addr()).unwrap();
    let mut writer = stream.try_clone().unwrap();
    let mut hello = b"RMBA\x01".to_vec();
    hello.extend_from_slice(COMPUTER.as_bytes());
    hello.extend_from_slice(&[0; 16]);
    writer.write_all(&hello).unwrap();
    closed_without_nonce(stream);
    assert!(results.try_recv().is_err(), "never handed on");

    let mut main = FakeNode::connect_as(listener.local_addr(), key.as_bytes(), 2, COMPUTER);
    exchange(&mut main, &results);
    assert!(!keys.speaks_v2(COMPUTER), "computers need no mark");
    drop(listener);
    let _ = std::fs::remove_dir_all(keys.dir());
}

#[test]
fn a_weak_public_key_is_refused_without_an_answer() {
    let keys = temporary_keys("weak");
    keys.key_or_new(SERIAL).unwrap();
    let (listener, _results) = service(keys.clone());
    let mut stream = TcpStream::connect(listener.local_addr()).unwrap();
    let mut hello = b"RMBA\x02".to_vec();
    hello.extend_from_slice(SERIAL.as_bytes());
    hello.extend_from_slice(&[0; 16]);
    hello.extend_from_slice(&[0; 32]); // all zeros: a low-order point
    stream.write_all(&hello).unwrap();
    closed_without_nonce(stream);
    assert!(!keys.speaks_v2(SERIAL));
    drop(listener);
    let _ = std::fs::remove_dir_all(keys.dir());
}

#[test]
fn the_node_side_meets_a_fake_service_with_the_vectors() {
    // The vectors' node key and service nonce; the service's ephemeral
    // secret is the vectors' (Bob's).
    let node_key: [u8; 32] = std::array::from_fn(|i| u8::try_from(i).unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let fake = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut hello = [0; 37 + 32];
        stream.read_exact(&mut hello).unwrap();
        assert_eq!(&hello[..5], b"RMBA\x02", "a main always speaks version 2");
        assert_eq!(&hello[5..21], COMPUTER.as_bytes());
        let node_nonce: [u8; 16] = hello[21..37].try_into().unwrap();
        let node_public: [u8; 32] = hello[37..].try_into().unwrap();
        let service_nonce = [0xB0; 16];
        let secret = StaticSecret::from(hex32(V2_SERVICE_SECRET));
        let service_public = PublicKey::from(&secret).to_bytes();
        let mut answer = service_nonce.to_vec();
        answer.extend_from_slice(&service_public);
        stream.write_all(&answer).unwrap();
        let shared = secret.diffie_hellman(&PublicKey::from(node_public));
        let (n2s, s2n) = derive_v2(
            &node_key,
            &node_nonce,
            &service_nonce,
            shared.as_bytes(),
            &node_public,
            &service_public,
        );
        // With the vectors' node side too, the keys are the vectors'.
        let vector_shared = secret.diffie_hellman(&PublicKey::from(hex32(V2_NODE_PUBLIC)));
        assert_eq!(to_hex(vector_shared.as_bytes()), V2_SHARED);
        let (vector_n2s, vector_s2n) = derive_v2(
            &node_key,
            &[0xA0; 16],
            &service_nonce,
            vector_shared.as_bytes(),
            &hex32(V2_NODE_PUBLIC),
            &service_public,
        );
        assert_eq!(to_hex(&vector_n2s), V2_N2S);
        assert_eq!(to_hex(&vector_s2n), V2_S2N);

        // A PING to the node side; it answers PONG (the link's reader and
        // writer are driven by the test thread below).
        let tx = ChaCha20Poly1305::new(&Key::from(s2n));
        let rx = ChaCha20Poly1305::new(&Key::from(n2s));
        let ping = Frame {
            kind: Message::Ping { cookie: 7 }.kind(),
            flags: 0,
            seq: 0,
            timestamp: 0,
            payload: Message::Ping { cookie: 7 }.encode().unwrap(),
        };
        let sealed = tx
            .encrypt(&nonce(0), ping.encode().unwrap().as_slice())
            .unwrap();
        let mut record = u16::try_from(sealed.len()).unwrap().to_le_bytes().to_vec();
        record.extend_from_slice(&sealed);
        stream.write_all(&record).unwrap();
        let mut length = [0; 2];
        stream.read_exact(&mut length).unwrap();
        let mut sealed = vec![0; usize::from(u16::from_le_bytes(length))];
        stream.read_exact(&mut sealed).unwrap();
        let plain = rx.decrypt(&nonce(0), sealed.as_slice()).unwrap();
        let mut frames = Reader::new();
        frames.push(&plain);
        let frame = frames.next_frame().unwrap();
        Message::decode(frame.kind, &frame.payload).unwrap()
    });
    let (mut reader, mut writer, _stream) =
        net::connect_as_node(address, COMPUTER, &NodeKey::from_bytes(node_key)).unwrap();
    let frame = reader
        .next(Instant::now() + Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert_eq!(
        Message::decode(frame.kind, &frame.payload).unwrap(),
        Message::Ping { cookie: 7 }
    );
    writer
        .send(&Message::Pong {
            cookie: 7,
            ping_time: 0,
        })
        .unwrap();
    assert!(matches!(
        fake.join().unwrap(),
        Message::Pong { cookie: 7, .. }
    ));
}

#[test]
fn a_node_with_the_wrong_key_is_closed() {
    let keys = temporary_keys("wrong");
    keys.key_or_new(SERIAL).unwrap();
    let (listener, results) = service(keys.clone());
    let mut node = FakeNode::connect(listener.local_addr(), &[0x55; 32]);
    node.send(&Message::Pong {
        cookie: 1,
        ping_time: 0,
    });
    let outcome = results.recv_timeout(Duration::from_secs(10)).unwrap();
    let error = outcome.unwrap_err();
    assert!(error.contains("failed to open"), "{error}");
    drop(listener);
    let _ = std::fs::remove_dir_all(keys.dir());
}

#[test]
fn an_oversized_record_closes_the_link() {
    let keys = temporary_keys("oversize");
    let key = *keys.key_or_new(SERIAL).unwrap().as_bytes();
    let (listener, results) = service(keys.clone());
    let mut node = FakeNode::connect(listener.local_addr(), &key);
    let mut record = 2079u16.to_le_bytes().to_vec();
    record.extend(vec![0; 2079]);
    node.stream.write_all(&record).unwrap();
    let error = results
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap_err();
    assert!(error.contains("2079"), "{error}");
    drop(listener);
    let _ = std::fs::remove_dir_all(keys.dir());
}

/// The connection is closed without the service's nonce.
fn closed_without_nonce(mut stream: TcpStream) {
    stream
        .set_read_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    let mut byte = [0; 1];
    match stream.read(&mut byte) {
        Ok(0) => {}
        Ok(_) => panic!("the service answered"),
        Err(e) => assert_ne!(e.kind(), ErrorKind::WouldBlock, "still open"),
    }
}

#[test]
fn unknown_nodes_and_bad_hellos_are_closed() {
    let keys = temporary_keys("unknown");
    let (listener, results) = service(keys.clone());

    let mut stream = TcpStream::connect(listener.local_addr()).unwrap();
    let mut hello = b"RMBA\x01".to_vec();
    hello.extend_from_slice(b"0000000000000001");
    hello.extend_from_slice(&[0; 16]);
    stream.write_all(&hello).unwrap();
    closed_without_nonce(stream);

    let mut stream = TcpStream::connect(listener.local_addr()).unwrap();
    stream.write_all(&[b'X'; 37]).unwrap();
    closed_without_nonce(stream);

    // A node that says nothing is dropped after the handshake timeout.
    let stream = TcpStream::connect(listener.local_addr()).unwrap();
    closed_without_nonce(stream);

    assert!(
        results.try_recv().is_err(),
        "the handler never saw them: no key, bad hello"
    );
    drop(listener);
    let _ = std::fs::remove_dir_all(keys.dir());
}

#[test]
fn one_address_gets_two_handshakes_at_once_and_a_second_for_its_hello() {
    let keys = temporary_keys("per-address");
    let (listener, _results) = service(keys.clone());
    let started = Instant::now();
    let quiet: Vec<TcpStream> = (0..2)
        .map(|_| TcpStream::connect(listener.local_addr()).unwrap())
        .collect();
    std::thread::sleep(Duration::from_millis(200));
    // A third from the same address is closed at once.
    let third = TcpStream::connect(listener.local_addr()).unwrap();
    closed_without_nonce(third);
    assert!(
        started.elapsed() < Duration::from_millis(900),
        "closed at once"
    );
    // The two that say nothing are closed after the 1 s hello time.
    for stream in quiet {
        closed_without_nonce(stream);
    }
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "within the hello time"
    );
    drop(listener);
    let _ = std::fs::remove_dir_all(keys.dir());
}
