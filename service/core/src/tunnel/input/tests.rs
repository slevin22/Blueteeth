use std::io::Write;
use std::net::{Ipv4Addr, TcpListener, TcpStream};

use super::super::link::{self, LinkReader, LinkWriter};
use super::super::message::Message;
use super::super::net::{encode_hello, parse_hello, Ephemeral, Incoming, NodeKey, Opener, Sealer};
use super::*;

const VECTORS: &str = include_str!("../../../../../protocol/input-vectors.txt");

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

fn vector(name: &str) -> Vec<u8> {
    let line = VECTORS
        .lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix(' '))
        .unwrap_or_else(|| panic!("no vector {name}"));
    hex(line.trim())
}

fn entry(number: u32, dev: u8, generation: u8, report: &[u8]) -> Entry {
    Entry {
        number,
        dev,
        generation,
        timestamp: number * 1000,
        report: report.to_vec(),
    }
}

fn encode(batch: &Batch) -> Vec<u8> {
    let mut out = batch.last.to_le_bytes().to_vec();
    for e in &batch.entries {
        let behind = u16::try_from(batch.last.wrapping_sub(e.number)).unwrap();
        out.extend_from_slice(&behind.to_le_bytes());
        out.extend_from_slice(&[e.dev, e.generation]);
        out.extend_from_slice(&e.timestamp.to_le_bytes());
        out.extend_from_slice(&u16::try_from(e.report.len()).unwrap().to_le_bytes());
        out.extend_from_slice(&e.report);
    }
    out
}

fn batch(last: u32, entries: &[Entry]) -> Batch {
    Batch {
        last,
        entries: entries.to_vec(),
    }
}

/// A `DEV_CONNECTED` payload for `dev`, with `generation` after it.
fn connected(dev: u8, generation: u8) -> Vec<u8> {
    let mut payload = Message::DevConnected(super::super::message::DevConnected {
        dev,
        transport: super::super::message::Transport::Le,
        address_type: 0,
        address: [0x28, 0xCD, 0xC1, 0, 0, 0xA1],
        id_source: super::super::message::IdSource::UsbIf,
        vendor_id: 0x045E,
        product_id: 0x0B13,
        version: 1,
        name: "Pad".into(),
        descriptor: vec![5, 1, 9, 5],
    })
    .encode()
    .unwrap();
    payload.push(generation);
    payload
}

fn numbers(entries: &[Entry]) -> Vec<u32> {
    entries.iter().map(|e| e.number).collect()
}

#[test]
fn batches_match_the_vector_and_bad_ones_are_refused() {
    let expected = batch(
        0x0102_0304,
        &[
            Entry {
                number: 0x0102_0302,
                dev: 1,
                generation: 7,
                timestamp: 0x1122_3344,
                report: vec![1, 2, 3],
            },
            Entry {
                number: 0x0102_0304,
                dev: 0,
                generation: 255,
                timestamp: 0x1122_3355,
                report: vec![0xAA],
            },
        ],
    );
    let bytes = vector("batch");
    assert_eq!(Batch::decode(&bytes).unwrap(), expected);
    assert_eq!(encode(&expected), bytes);
    for length in [0, 3, 5, 13, bytes.len() - 1] {
        assert_eq!(Batch::decode(&bytes[..length]), None, "{length} bytes");
    }
    let backwards = batch(5, &[entry(5, 0, 0, &[1]), entry(4, 0, 0, &[1])]);
    assert_eq!(Batch::decode(&encode(&backwards)), None);
    assert_eq!(
        Batch::decode(&encode(&batch(5, &[entry(5, 0, 0, &[])]))),
        None
    );
}

#[test]
fn the_next_batch_makes_good_a_lost_one() {
    let now = Instant::now();
    let mut inbox = Inbox::default();
    inbox.connected(&connected(0, 3));
    let e = |n| entry(n, 0, 3, &[u8::try_from(n).unwrap()]);
    assert_eq!(numbers(&inbox.take(batch(2, &[e(2)]), true, now)), [2]);
    // 3 was in a datagram that never came; 4's has both.
    assert_eq!(
        numbers(&inbox.take(batch(4, &[e(3), e(4)]), true, now)),
        [3, 4]
    );
    // Repeated, late, and with a report the node let go of (5).
    assert_eq!(
        numbers(&inbox.take(batch(4, &[e(3), e(4)]), true, now)),
        [0; 0]
    );
    assert_eq!(
        numbers(&inbox.take(batch(6, &[e(4), e(6)]), true, now)),
        [6]
    );
    assert_eq!(inbox.done(), 6);
    // Nothing left to send, but numbers let go of.
    assert!(inbox.take(batch(9, &[]), true, now).is_empty());
    assert_eq!(inbox.done(), 9);
}

#[test]
fn numbers_carry_on_across_the_wrap() {
    let now = Instant::now();
    let mut inbox = Inbox {
        done: u32::MAX - 1,
        ..Inbox::default()
    };
    inbox.connected(&connected(0, 0));
    let wrapped = batch(
        1,
        &[
            Entry {
                number: u32::MAX,
                ..entry(0, 0, 0, &[1])
            },
            entry(0, 0, 0, &[2]),
            entry(1, 0, 0, &[3]),
        ],
    );
    let wrapped = Batch::decode(&encode(&wrapped)).unwrap();
    assert_eq!(numbers(&inbox.take(wrapped, true, now)), [u32::MAX, 0, 1]);
    assert_eq!(inbox.done(), 1);
}

#[test]
fn a_report_never_reaches_another_device_with_the_same_index() {
    let now = Instant::now();
    let mut inbox = Inbox::default();
    inbox.connected(&connected(0, 255));
    // The next device on index 0 is ahead of its DEV_CONNECTED: it and
    // what follows wait, and aren't confirmed.
    let news = batch(3, &[entry(2, 0, 0, &[1]), entry(3, 0, 0, &[2])]);
    assert!(inbox.take(news.clone(), true, now).is_empty());
    assert_eq!(inbox.done(), 0);
    inbox.connected(&connected(0, 0));
    assert_eq!(numbers(&inbox.take(news, true, now)), [2, 3]);
    // The last one's reports come too late.
    let old = batch(4, &[entry(4, 0, 255, &[9])]);
    assert!(inbox.take(old, true, now).is_empty());
    assert_eq!(inbox.done(), 4);
    // One that is never announced doesn't hold the others up for ever.
    let stuck = batch(6, &[entry(5, 1, 0, &[1]), entry(6, 0, 0, &[2])]);
    assert!(inbox.take(stuck.clone(), true, now).is_empty());
    let later = now + WAIT_FOR_DEVICE;
    assert_eq!(numbers(&inbox.take(stuck, true, later)), [6]);
    // Over TCP it can't be on its way: nothing overtakes there.
    let mut inbox = Inbox::default();
    assert!(inbox
        .take(batch(2, &[entry(2, 0, 0, &[1])]), false, now)
        .is_empty());
    assert_eq!(inbox.done(), 2);
}

fn vector_keys() -> SessionKeys {
    SessionKeys::from_bytes(
        vector("n2s").try_into().unwrap(),
        vector("s2n").try_into().unwrap(),
    )
}

#[test]
fn datagrams_match_the_vectors() {
    let keys = InputKeys::derive(&vector_keys());
    assert_eq!(keys.id.to_vec(), vector("id"));
    let from_node = vector("datagram_n2s");
    assert_eq!(
        open(&keys.from_node, &from_node),
        Some((5, vector("batch")))
    );
    assert_eq!(
        seal(&keys.from_node, &keys.id, 5, &vector("batch")).unwrap(),
        from_node
    );
    assert_eq!(
        seal(&keys.to_node, &keys.id, 9, &0x0102_0304_u32.to_le_bytes()).unwrap(),
        vector("datagram_s2n")
    );
    // Any byte changed, and the other direction's key.
    for at in 0..from_node.len() {
        let mut changed = from_node.clone();
        changed[at] ^= 1;
        assert_eq!(open(&keys.from_node, &changed), None, "byte {at}");
    }
    assert_eq!(open(&keys.to_node, &from_node), None);
    assert_eq!(format!("{keys:?}"), "InputKeys { .. }");
}

/// The node's end of a link, by hand.
struct Node {
    tcp: TcpStream,
    seal: Sealer,
    open: Opener,
    seq: u16,
    udp: UdpSocket,
    keys: InputKeys,
    count: u64,
}

impl Node {
    /// A version 3 link to a service that takes input at `socket`.
    fn link(socket: Option<Arc<InputSocket>>) -> (Self, LinkReader, LinkWriter) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut tcp = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        tcp.set_nodelay(true).unwrap();
        let (stream, peer) = listener.accept().unwrap();
        let (key, nonce) = (NodeKey::from_bytes([7; 32]), [9; 16]);
        let mut hello = parse_hello(&encode_hello(3, "2307530000006681", &nonce).unwrap()).unwrap();
        let secret = Ephemeral::generate().unwrap();
        let public = *secret.public();
        hello.public = Some(public);
        let incoming = Incoming::new(stream, hello, key.clone(), peer)
            .with_slot(2)
            .with_input(socket);
        let (reader, writer) = incoming.accept().unwrap();
        let mut answer = [0; 49];
        tcp.read_exact(&mut answer).unwrap();
        let theirs: [u8; 32] = answer[16..48].try_into().unwrap();
        let shared = secret.agree(&theirs).unwrap();
        let service_nonce = answer[..16].try_into().unwrap();
        let keys =
            SessionKeys::derive_v3(&key, &nonce, &service_nonce, &shared, &public, &theirs, 2);
        let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        udp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let node = Self {
            tcp,
            seal: Sealer::new(keys.node_to_service()),
            open: Opener::new(keys.service_to_node()),
            seq: 0,
            udp,
            keys: InputKeys::derive(&keys),
            count: 0,
        };
        (node, reader, writer)
    }

    fn send(&mut self, kind: u8, payload: &[u8]) {
        let frame = Frame {
            kind,
            flags: 0,
            seq: self.seq,
            timestamp: 1,
            payload: payload.to_vec(),
        };
        self.seq += 1;
        let record = self.seal.seal(&frame.encode().unwrap()).unwrap();
        self.tcp.write_all(&record).unwrap();
    }

    fn datagram(&mut self, batch: &Batch) -> Vec<u8> {
        let sealed = seal(
            &self.keys.from_node,
            &self.keys.id,
            self.count,
            &encode(batch),
        );
        self.count += 1;
        sealed.unwrap()
    }

    fn confirmed(&self) -> Option<u32> {
        let mut buffer = [0; 100];
        let length = self.udp.recv(&mut buffer).ok()?;
        let (_, plain) = open(&self.keys.to_node, &buffer[..length]).unwrap();
        Some(u32::from_le_bytes(plain.try_into().unwrap()))
    }
}

fn next(reader: &mut LinkReader) -> Option<(u8, Vec<u8>)> {
    let frame = reader
        .next(Instant::now() + Duration::from_secs(2))
        .unwrap()?;
    Some((frame.kind, frame.payload))
}

fn nothing(reader: &mut LinkReader) -> bool {
    let soon = Instant::now() + Duration::from_millis(120);
    reader.next(soon).unwrap().is_none()
}

#[test]
fn input_comes_by_udp_in_order_while_the_link_carries_the_rest() {
    let socket = Arc::new(InputSocket::start((Ipv4Addr::LOCALHOST, 0).into()).unwrap());
    let service = (Ipv4Addr::LOCALHOST, socket.port);
    let (mut node, mut reader, mut writer) = Node::link(Some(socket.clone()));
    assert_eq!(reader.input_port(), Some(socket.port));
    writer.send(&Message::Ping { cookie: 1 }).unwrap();
    let mut head = [0; 2];
    node.tcp.read_exact(&mut head).unwrap();
    let mut record = vec![0; usize::from(u16::from_le_bytes(head))];
    node.tcp.read_exact(&mut record).unwrap();
    assert!(
        node.open.open(&record).is_ok(),
        "the link still works both ways"
    );

    // Over the link first, as a node does until UDP is known to work.
    node.send(kind::DEV_CONNECTED, &connected(0, 4));
    node.send(
        kind::INPUT_BATCH,
        &encode(&batch(2, &[entry(2, 0, 4, &[2])])),
    );
    assert_eq!(next(&mut reader).unwrap().0, kind::DEV_CONNECTED);
    assert_eq!(next(&mut reader), Some((kind::INPUT_REPORT, vec![0, 2])));

    // 3 is lost on the way; the next one has it.
    let _lost = node.datagram(&batch(3, &[entry(3, 0, 4, &[3])]));
    let both = node.datagram(&batch(4, &[entry(3, 0, 4, &[3]), entry(4, 0, 4, &[4])]));
    node.udp.send_to(&both, service).unwrap();
    assert_eq!(next(&mut reader), Some((kind::INPUT_REPORT, vec![0, 3])));
    assert_eq!(next(&mut reader), Some((kind::INPUT_REPORT, vec![0, 4])));
    assert_eq!(node.confirmed(), Some(4));

    // Repeated by somebody else, and a slow copy over the link.
    node.udp.send_to(&both, service).unwrap();
    node.send(
        kind::INPUT_BATCH,
        &encode(&batch(4, &[entry(4, 0, 4, &[4])])),
    );
    assert!(nothing(&mut reader));
    // The frames of the link are still numbered without gaps.
    node.send(kind::DEV_DISCONNECTED, &[0, 0x13]);
    assert_eq!(next(&mut reader).unwrap().0, kind::DEV_DISCONNECTED);
    assert_eq!(reader.lost(), 0);

    // Gone with the link.
    drop((reader, writer));
    assert!(lock(&socket.sessions).is_empty());
}

#[test]
fn a_message_shares_the_way_and_the_count_with_confirmations() {
    let socket = Arc::new(InputSocket::start((Ipv4Addr::LOCALHOST, 0).into()).unwrap());
    let service = (Ipv4Addr::LOCALHOST, socket.port);
    let (mut node, mut reader, _writer) = Node::link(Some(socket.clone()));
    let road = reader.road().unwrap();
    let message = Message::Ping { cookie: 7 };
    assert!(!road.send(&message), "no way known yet");
    let marker = node.datagram(&batch(1, &[]));
    node.udp.send_to(&marker, service).unwrap();
    assert!(nothing(&mut reader));
    assert!(road.send(&message));
    let mut buffer = [0; 64];
    let mut counts = Vec::new();
    for expected in [vec![1, 0, 0, 0], vec![kind::PING, 7, 0, 0, 0]] {
        let length = node.udp.recv(&mut buffer).unwrap();
        let (count, plain) = open(&node.keys.to_node, &buffer[..length]).unwrap();
        assert_eq!(plain, expected);
        counts.push(count);
    }
    assert_eq!(counts, [0, 1]);
}

#[test]
fn confirmations_are_gathered_and_the_last_is_never_left_out() {
    let socket = Arc::new(InputSocket::start((Ipv4Addr::LOCALHOST, 0).into()).unwrap());
    let service = (Ipv4Addr::LOCALHOST, socket.port);
    let (mut node, mut reader, _writer) = Node::link(Some(socket.clone()));
    node.send(kind::DEV_CONNECTED, &connected(0, 0));
    next(&mut reader).unwrap();
    for n in 2..=20 {
        // As a node does: everything not confirmed yet, which also
        // covers two that arrive the wrong way round.
        let all: Vec<Entry> = (2..=n).map(|n| entry(n, 0, 0, &[1])).collect();
        let datagram = node.datagram(&batch(n, &all));
        node.udp.send_to(&datagram, service).unwrap();
    }
    for _ in 2..=20 {
        assert_eq!(next(&mut reader).unwrap().0, kind::INPUT_REPORT);
    }
    assert!(nothing(&mut reader));
    node.udp
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let confirmed: Vec<u32> = std::iter::from_fn(|| node.confirmed()).collect();
    assert!(confirmed.len() < 19, "{confirmed:?}");
    assert_eq!(confirmed.last(), Some(&20), "{confirmed:?}");
}

#[test]
fn datagrams_from_strangers_change_nothing() {
    let socket = Arc::new(InputSocket::start((Ipv4Addr::LOCALHOST, 0).into()).unwrap());
    let service = (Ipv4Addr::LOCALHOST, socket.port);
    let (mut node, mut reader, _writer) = Node::link(Some(socket.clone()));
    node.send(kind::DEV_CONNECTED, &connected(0, 0));
    next(&mut reader).unwrap();
    let mut forged = node.datagram(&batch(2, &[entry(2, 0, 0, &[1])]));
    *forged.last_mut().unwrap() ^= 1;
    for junk in [&forged[..], &forged[..12], &[0; 200], &[]] {
        node.udp.send_to(junk, service).unwrap();
    }
    assert!(nothing(&mut reader));
    // Larger than any of a node's: on Windows an error, which mustn't slow
    // down what comes after.
    let before = std::time::Instant::now();
    for _ in 0..16 {
        node.udp.send_to(&[0; 3000], service).unwrap();
    }
    assert!(nothing(&mut reader));
    assert!(before.elapsed() < Duration::from_secs(2));
    // A genuine one from another address.
    let genuine = node.datagram(&batch(2, &[entry(2, 0, 0, &[1])]));
    deliver(&socket.sessions, &genuine, "192.0.2.1:9".parse().unwrap());
    assert!(nothing(&mut reader));
    node.udp.send_to(&genuine, service).unwrap();
    assert_eq!(next(&mut reader).unwrap().0, kind::INPUT_REPORT);
}

#[test]
fn a_link_without_the_socket_carries_batches_itself() {
    let (mut node, mut reader, writer) = Node::link(None);
    assert_eq!(reader.input_port(), Some(0));
    node.send(kind::DEV_CONNECTED, &connected(0, 0));
    node.send(
        kind::INPUT_BATCH,
        &encode(&batch(3, &[entry(3, 0, 0, &[7])])),
    );
    assert_eq!(next(&mut reader).unwrap().0, kind::DEV_CONNECTED);
    assert_eq!(next(&mut reader), Some((kind::INPUT_REPORT, vec![0, 7])));
    // The link closes with its reader and writer, and says so when the
    // node closes it.
    node.tcp.shutdown(std::net::Shutdown::Write).unwrap();
    let soon = Instant::now() + Duration::from_secs(2);
    assert!(matches!(reader.next(soon), Err(link::LinkError::Net(_))));
    drop((reader, writer));
    node.tcp
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    // Windows may say the closed connection was reset.
    match node.tcp.read(&mut [0; 8]) {
        Ok(n) => assert_eq!(n, 0),
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset),
    }
}

#[test]
fn a_stopped_socket_gives_its_port_back() {
    let socket = Arc::new(InputSocket::start((Ipv4Addr::LOCALHOST, 0).into()).unwrap());
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, socket.port));
    let (_node, _reader, _writer) = Node::link(Some(socket.clone()));
    drop(socket);
    assert!(InputSocket::start(address).is_ok());
}
