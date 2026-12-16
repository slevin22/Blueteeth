//! The tunnel over Wi-Fi end to end (protocol/tunnel.md §8): a fake node,
//! written here from the protocol text with the crypto crates directly (not
//! the service's own record code), connects over loopback TCP to the
//! service's listener, handshakes, and exchanges frames both ways.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests fail loudly by design

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hmac::{Hmac, Mac};
use roamba::tunnel::frame::{Frame, Reader};
use roamba::tunnel::keys::KeyStore;
use roamba::tunnel::link;
use roamba::tunnel::message::{Hello, Message};
use roamba::tunnel::net::{Incoming, Listener};
use sha2::Sha256;

const SERIAL: &str = "E6614C311B7A8B2C";

// =============================================================================
// The fake node
// =============================================================================

fn derive(key: &[u8; 32], label: &[u8], node: &[u8; 16], service: &[u8; 16]) -> [u8; 32] {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).unwrap();
    mac.update(label);
    mac.update(node);
    mac.update(service);
    mac.finalize().into_bytes().into()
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
    /// Connects and handshakes as net_link.c does.
    fn connect(address: SocketAddr, key: &[u8; 32]) -> Self {
        let mut stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let node_nonce = [0x4E; 16];
        let mut hello = b"RMBA\x01".to_vec();
        hello.extend_from_slice(SERIAL.as_bytes());
        hello.extend_from_slice(&node_nonce);
        assert_eq!(hello.len(), 37);
        stream.write_all(&hello).unwrap();
        let mut service_nonce = [0; 16];
        stream.read_exact(&mut service_nonce).unwrap();
        let n2s = derive(key, b"roamba n2s", &node_nonce, &service_nonce);
        let s2n = derive(key, b"roamba s2n", &node_nonce, &service_nonce);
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
    let dir = std::env::temp_dir().join(format!("roamba-net-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    Arc::new(KeyStore::new(dir))
}

/// A listener on a free loopback port whose handler opens the tunnel as the
/// service does for USB (fence, then frames), reports what it got, and
/// sends an output report back.
fn service(keys: Arc<KeyStore>) -> (Listener, Receiver<Result<Vec<Message>, String>>) {
    let (results, results_rx): (Sender<_>, _) = mpsc::channel();
    let handler = Arc::new(move |incoming: Incoming| {
        assert_eq!(incoming.serial(), SERIAL);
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

#[test]
fn a_node_connects_handshakes_and_exchanges_frames() {
    let keys = temporary_keys("ok");
    let key = *keys.key_or_new(SERIAL).unwrap().as_bytes();
    let (listener, results) = service(keys.clone());
    let mut node = FakeNode::connect(listener.local_addr(), &key);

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
    drop(listener);
    let _ = std::fs::remove_dir_all(keys.dir());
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
