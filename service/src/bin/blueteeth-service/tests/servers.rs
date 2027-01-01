//! The servers and nodes that the cluster and console tests run.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use blueteeth::server::Server;
use blueteeth::tunnel::keys::KeyStore;
use blueteeth::tunnel::link::{self, LinkReader, LinkWriter};
use blueteeth::tunnel::message::{Hello, Message, SlotInfo};
use blueteeth::tunnel::net::{self, Incoming, Listener, NodeKey};
use blueteeth::web::Shared;
use serde_json::json;

use super::options;
use crate::active::{wire_node_stopper, ActiveNodes};
use crate::options::Options;
use crate::wifi_nodes::run_wifi_node;

pub(super) const NODE_SERIAL: &str = "E6614C311B7A8B2C";

/// One computer: its options, server, running nodes and listener on a
/// free loopback port (with the join hook), as `update_wifi_listener`
/// starts it.
pub(super) struct Computer {
    pub(crate) options: Options,
    pub(crate) listener: Listener,
    pub(crate) keys: Arc<KeyStore>,
}

impl Computer {
    pub(crate) fn dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("blueteeth-two-{name}-{}", std::process::id()))
    }

    pub(crate) fn new(name: &str, wifi_nodes: bool) -> Self {
        let dir = Self::dir(name);
        let _ = std::fs::remove_dir_all(&dir);
        Self::on(dir, wifi_nodes)
    }

    /// On what `dir` already holds.
    pub(crate) fn on(dir: PathBuf, wifi_nodes: bool) -> Self {
        let keys = Arc::new(KeyStore::new(dir));
        let mut options = options();
        options.keys = Some(keys.clone());
        options
            .shared
            .config()
            .patch_settings(&json!({"network": {"wifi_nodes": wifi_nodes}}))
            .unwrap();
        options.shared.start_computers(Some(keys.clone()));
        let signing_dir = keys.dir().join("signing");
        blueteeth::signing::create(&signing_dir).unwrap();
        options.shared.start_sharing(None, Some(signing_dir));
        let (server, active) = (Server::new(), ActiveNodes::default());
        wire_node_stopper(&options.shared, &active);
        let handler = {
            let options = options.clone();
            Arc::new(move |incoming: Incoming| {
                run_wifi_node(incoming, &server, &options, &active);
            })
        };
        let hub = options.shared.computers().clone();
        let join: net::JoinHandler = Arc::new(move |stream, peer| hub.serve_join(stream, peer));
        let listener = Listener::start_with_join(
            "127.0.0.1:0".parse().unwrap(),
            keys.clone(),
            handler,
            Some(join),
            Arc::new(|_, _| true),
        )
        .unwrap();
        // Dialled back here, never on the default port (a real
        // service may be listening there).
        options
            .shared
            .computers()
            .set_listen_port(listener.local_addr().port());
        Self {
            options,
            listener,
            keys,
        }
    }

    pub(crate) fn shared(&self) -> &Shared {
        &self.options.shared
    }

    /// The device at `address` in this computer's window.
    pub(crate) fn device(&self, address: &[u8; 6]) -> Option<blueteeth::web::model::DeviceState> {
        let text = blueteeth::web::model::address_text(address);
        self.shared()
            .model()
            .devices
            .iter()
            .find(|d| d.address == text)
            .cloned()
    }

    pub(crate) fn settings(&self, patch: &serde_json::Value) {
        let mut config = self.shared().config();
        config.patch_settings(patch).unwrap();
        self.shared().player_rules_changed(&config);
        drop(config);
        self.shared().presentation_changed();
    }

    /// Removes every computer (stopping main's link threads) and the
    /// key folder.
    pub(crate) fn close(self) {
        let json = self
            .shared()
            .computers()
            .json(&|_| false, 0, Instant::now());
        for list in ["joined", "used_by"] {
            for entry in json[list].as_array().unwrap() {
                let _ = self.shared().remove_computer(entry["id"].as_str().unwrap());
            }
        }
        drop(self.listener);
        let _ = std::fs::remove_dir_all(self.keys.dir());
    }
}

/// Waits up to 30 s for `done`.
pub(super) fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting: {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// A node on Wi-Fi: answers the fence and the PINGs, sends what it's
/// given, and hands on everything else it receives.
pub(super) struct FakeNode {
    send: Sender<Message>,
    pub(crate) got: mpsc::Receiver<Message>,
    /// Why its thread stopped, once it has.
    pub(crate) stopped: Arc<Mutex<Option<String>>>,
}

impl FakeNode {
    pub(crate) fn connect(address: SocketAddr, key: &NodeKey) -> Self {
        Self::connect_as(address, NODE_SERIAL, key)
    }

    pub(crate) fn connect_as(address: SocketAddr, serial: &str, key: &NodeKey) -> Self {
        // As a real node does: try again if the server turned it away
        // (at most two handshakes per address, and every test is on
        // 127.0.0.1).
        let mut tries = 0;
        let (mut reader, mut writer, stream) = loop {
            match net::connect_as_node(address, serial, key) {
                Ok(link) => break link,
                Err(e) => {
                    tries += 1;
                    assert!(tries < 20, "the node can't connect: {e:?}");
                    thread::sleep(Duration::from_millis(100));
                }
            }
        };
        let (send, queue) = mpsc::channel::<Message>();
        let (handed, got) = mpsc::channel();
        let stopped = Arc::new(Mutex::new(None));
        let why = stopped.clone();
        thread::spawn(move || {
            let _stream = stream;
            let reason = Self::run(&mut reader, &mut writer, &queue, &handed);
            *why.lock().unwrap() = Some(reason);
        });
        Self { send, got, stopped }
    }

    /// Sends the queue and answers the session until the link ends;
    /// returns why it did.
    fn run(
        reader: &mut LinkReader,
        writer: &mut LinkWriter,
        queue: &mpsc::Receiver<Message>,
        handed: &Sender<Message>,
    ) -> String {
        loop {
            loop {
                match queue.try_recv() {
                    Ok(message) => {
                        if let Err(e) = writer.send(&message) {
                            return format!("sending: {e}");
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return "the test ended".into(),
                }
            }
            let frame = match reader.next(Instant::now() + Duration::from_millis(10)) {
                Ok(Some(frame)) => frame,
                Ok(None) => continue,
                Err(e) => return format!("reading: {e}"),
            };
            let answer = match Message::decode(frame.kind, &frame.payload) {
                Ok(Message::Ping { cookie }) => Some(Message::Pong {
                    cookie,
                    ping_time: frame.timestamp,
                }),
                Ok(Message::Sync) => Some(Message::Hello(Hello {
                    protocol_version: 1,
                    firmware: [0, 11, 11],
                    max_devices: 4,
                    max_payload: 2048,
                })),
                Ok(other) => {
                    let _ = handed.send(other);
                    None
                }
                Err(_) => None,
            };
            if let Some(answer) = answer {
                if let Err(e) = writer.send(&answer) {
                    return format!("answering: {e}");
                }
            }
        }
    }

    /// Hands `message` to the node, which must still be running.
    pub(crate) fn give(&self, message: Message) {
        if self.send.send(message).is_err() {
            panic!("the fake node stopped: {:?}", self.stopped.lock().unwrap());
        }
    }

    /// Whether an output report for `dev` arrived (since last asked).
    pub(crate) fn output_for(&self, dev: u8) -> bool {
        self.got
            .try_iter()
            .any(|m| matches!(m, Message::OutputReport { dev: d, .. } if d == dev))
    }
}

/// What a node with key slots keeps of one: its keys, or the fingerprint
/// of the link key it was disabled with.
#[derive(Clone)]
pub(super) enum Slot {
    Empty,
    InUse([u8; 32], [u8; 65]),
    Disabled([u8; 8]),
}

/// A Wi-Fi node with key slots (protocol/tunnel.md §20), as the firmware
/// behaves: it says its slots after `SYNC`, when asked and after a change,
/// and closes the link when its own slot changed. It dials `addresses` in
/// turn until `stop`.
pub(super) struct SlotNode {
    pub(crate) slots: Arc<Mutex<Vec<Slot>>>,
    /// The slot of the link it has now, and the address.
    pub(crate) linked: Arc<Mutex<Option<(u8, SocketAddr)>>>,
    /// Closes the link, once.
    drop_link: Arc<AtomicBool>,
    pub(crate) stop: Arc<AtomicBool>,
}

impl SlotNode {
    pub(crate) fn start(addresses: Vec<SocketAddr>, first: (u8, [u8; 32], [u8; 65])) -> Self {
        let mut slots = vec![Slot::Empty; 8];
        slots[usize::from(first.0)] = Slot::InUse(first.1, first.2);
        let node = Self {
            slots: Arc::new(Mutex::new(slots)),
            linked: Arc::default(),
            drop_link: Arc::default(),
            stop: Arc::default(),
        };
        let (slots, linked) = (node.slots.clone(), node.linked.clone());
        let (drop_link, stop) = (node.drop_link.clone(), node.stop.clone());
        thread::spawn(move || {
            for address in addresses.iter().cycle() {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                if let Some((slot, mut reader, mut writer)) = Self::dial(*address, &slots) {
                    *linked.lock().unwrap() = Some((slot, *address));
                    let closed =
                        || stop.load(Ordering::Relaxed) || drop_link.swap(false, Ordering::Relaxed);
                    Self::session(slot, &mut reader, &mut writer, &slots, &closed);
                    *linked.lock().unwrap() = None;
                }
                thread::sleep(Duration::from_millis(60));
            }
        });
        node
    }

    /// Connects with link version 3: the service names the slot.
    fn dial(address: SocketAddr, slots: &Mutex<Vec<Slot>>) -> Option<(u8, LinkReader, LinkWriter)> {
        use std::io::{Read, Write};
        let mut nonce = [0; net::NONCE_LEN];
        getrandom::fill(&mut nonce).unwrap();
        let ephemeral = net::Ephemeral::generate().unwrap();
        let public = *ephemeral.public();
        let mut stream = std::net::TcpStream::connect(address).ok()?;
        let hello = net::encode_hello(net::LINK_VERSION_3, NODE_SERIAL, &nonce).unwrap();
        stream.write_all(&[&hello[..], &public[..]].concat()).ok()?;
        let mut answer = [0; net::ANSWER_V3_LEN];
        stream.read_exact(&mut answer).ok()?;
        let theirs: [u8; 16] = answer[..16].try_into().unwrap();
        let their_public: [u8; 32] = answer[16..48].try_into().unwrap();
        let slot = answer[48];
        let Slot::InUse(key, _) = slots.lock().unwrap()[usize::from(slot)].clone() else {
            return None;
        };
        let shared = ephemeral.agree(&their_public).unwrap();
        let keys = net::SessionKeys::derive_v3(
            &NodeKey::from_bytes(key),
            &nonce,
            &theirs,
            &shared,
            &public,
            &their_public,
            slot,
        );
        stream
            .set_read_timeout(Some(Duration::from_millis(10)))
            .unwrap();
        let reader = net::RecordRead::new(stream.try_clone().ok()?, keys.service_to_node());
        let writer = net::RecordWrite::new(stream, keys.node_to_service());
        let (reader, writer) = link::from_streams(reader, writer);
        Some((slot, reader, writer))
    }

    fn report(own: u8, slots: &[Slot]) -> Message {
        use blueteeth::computers::cluster::fingerprint;
        use blueteeth::tunnel::message::SLOT_COUNT;
        let mut all = [SlotInfo::EMPTY; SLOT_COUNT];
        for (info, slot) in all.iter_mut().zip(slots) {
            match slot {
                Slot::Empty => {}
                Slot::InUse(key, signing) => {
                    info.state = 1;
                    info.link_fingerprint = fingerprint(key);
                    info.signing_fingerprint = fingerprint(signing);
                }
                Slot::Disabled(link) => {
                    info.state = 2;
                    info.link_fingerprint = *link;
                }
            }
        }
        Message::Slots {
            link_slot: own,
            slots: Box::new(all),
        }
    }

    fn session(
        own: u8,
        reader: &mut LinkReader,
        writer: &mut LinkWriter,
        slots: &Mutex<Vec<Slot>>,
        closed: &dyn Fn() -> bool,
    ) {
        use blueteeth::computers::cluster::fingerprint;
        while !closed() {
            let frame = match reader.next(Instant::now() + Duration::from_millis(10)) {
                Ok(Some(frame)) => frame,
                Ok(None) => continue,
                Err(_) => return,
            };
            let mut slots = slots.lock().unwrap();
            let mut changed = None;
            let mut answers = Vec::new();
            match Message::decode(frame.kind, &frame.payload) {
                Ok(Message::Ping { cookie }) => answers.push(Message::Pong {
                    cookie,
                    ping_time: frame.timestamp,
                }),
                Ok(Message::Sync) => {
                    answers.push(Message::Hello(Hello {
                        protocol_version: 1,
                        firmware: [0, 13, 2],
                        max_devices: 4,
                        max_payload: 2048,
                    }));
                    answers.push(Self::report(own, &slots));
                }
                Ok(Message::SlotsGet) => answers.push(Self::report(own, &slots)),
                Ok(Message::SlotSet { slot, keys }) => {
                    let bytes = keys.as_bytes();
                    let link: [u8; 32] = bytes[..32].try_into().unwrap();
                    let signing = bytes[32..].try_into().unwrap();
                    let at = &mut slots[usize::from(slot)];
                    let refused =
                        matches!(at, Slot::Disabled(print) if *print == fingerprint(&link));
                    if !refused {
                        *at = Slot::InUse(link, signing);
                    }
                    changed = Some((slot, if refused { 2 } else { 0 }));
                }
                Ok(Message::SlotDisable { slot }) => {
                    let used = slots
                        .iter()
                        .filter(|s| matches!(s, Slot::InUse(..)))
                        .count();
                    let at = &mut slots[usize::from(slot)];
                    let status = match at {
                        Slot::InUse(key, _) if used > 1 => {
                            *at = Slot::Disabled(fingerprint(key));
                            0
                        }
                        Slot::InUse(..) => 3,
                        _ => 5,
                    };
                    changed = Some((slot, status));
                }
                _ => {}
            }
            if let Some((slot, status)) = changed {
                answers.push(Message::SlotResult {
                    slot,
                    status,
                    counter: 1,
                });
                answers.push(Self::report(own, &slots));
            }
            drop(slots);
            for answer in answers {
                if writer.send(&answer).is_err() {
                    return;
                }
            }
            if changed == Some((own, 0)) {
                return;
            }
        }
    }

    /// Whether the node has `computer`'s keys in its slot, in use.
    pub(crate) fn has(&self, computer: &Computer) -> bool {
        let public = blueteeth::signing::public_key(&computer.keys.dir().join("signing"));
        let key = computer.keys.key(NODE_SERIAL).ok().flatten();
        matches!(
            &self.slots.lock().unwrap()[usize::from(computer.keys.own_slot())],
            Slot::InUse(link, signing)
                if Some(*signing) == public && key.is_some_and(|k| k.as_bytes() == link)
        )
    }

    pub(crate) fn in_use(&self) -> usize {
        let slots = self.slots.lock().unwrap();
        slots
            .iter()
            .filter(|s| matches!(s, Slot::InUse(..)))
            .count()
    }

    /// Whether it's linked to the server listening on `address`.
    pub(crate) fn linked_to(&self, address: SocketAddr) -> bool {
        self.linked
            .lock()
            .unwrap()
            .is_some_and(|(_, at)| at == address)
    }

    pub(crate) fn drop_link(&self) {
        self.drop_link.store(true, Ordering::Relaxed);
    }
}

impl Drop for SlotNode {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
