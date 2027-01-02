use super::*;
use crate::tunnel::message::{BondRecord, DevConnected};
use crate::web::logs::LogRing;
use std::sync::{mpsc, Arc};
use std::thread;

const PAD: Address = [0x98, 0xB6, 0xE9, 0x01, 0x02, 0x7C];

fn heard(rssi: i8, flags: u8, name: &str) -> ScanResult {
    ScanResult {
        transport: Transport::Classic,
        address_type: 0,
        address: PAD,
        rssi,
        class_of_device: 0x00_2508,
        appearance: 0,
        flags,
        name: name.into(),
    }
}

#[test]
fn kinds_come_from_class_appearance_or_name() {
    assert_eq!(device_kind(0x00_2508, 0, ""), "gamepad"); // Joy-Con
    assert_eq!(device_kind(0x00_2540, 0, ""), "keyboard");
    assert_eq!(device_kind(0x00_2580, 0, ""), "mouse");
    assert_eq!(device_kind(0x24_0404, 0, ""), "audio");
    assert_eq!(device_kind(0, 0x03C4, ""), "gamepad");
    assert_eq!(device_kind(0, 0x03C1, ""), "keyboard");
    assert_eq!(device_kind(0, 0x03C2, ""), "mouse");
    assert_eq!(device_kind(0, 0, "Xbox Wireless Controller"), "gamepad");
    assert_eq!(device_kind(0, 0, "Toothbrush"), "other");
}

#[test]
fn results_merge_per_address_and_the_best_node_pairs() {
    let mut radio = Radio::default();
    let now = Instant::now();
    let nodes = vec!["A".to_owned(), "B".to_owned()];
    assert!(
        radio.scan_result("A", &heard(-50, 2, ""), now).is_none(),
        "no scan"
    );
    radio.scan_started(&nodes, 20, now);
    assert!(radio.scanning(now));
    assert_eq!(radio.scan_result("A", &heard(-70, 2, ""), now), None);
    assert_eq!(
        radio
            .scan_result("B", &heard(-60, 3, "Joy-Con (R)"), now)
            .as_deref(),
        Some("Joy-Con (R)")
    );
    let book = BondBook::default();
    let none = |_: &str| 0;
    let json = radio.json(&book, &none, now);
    let result = &json["scan"]["results"][0];
    assert_eq!(result["address"], "98:B6:E9:01:02:7C");
    assert_eq!(result["kind"], "gamepad");
    assert_eq!(result["controller"], true);
    assert_eq!(result["pairing_mode"], true);
    assert_eq!(result["best"], "B");
    assert_eq!(result["signals"].as_array().unwrap().len(), 2);
    assert_eq!(result["signals"][1]["paired_here"], true);

    // A correction of +15 dB on A makes A the better one.
    let a_up = |n: &str| if n == "A" { 15 } else { 0 };
    let all = |_: &str| true;
    let (node, message) = radio.start_pair(PAD, None, &a_up, &all, now).unwrap();
    assert_eq!(node, "A");
    assert_eq!(
        message,
        Message::Pair {
            transport: Transport::Classic,
            address_type: 0,
            address: PAD,
            audio: false,
        }
    );
    assert!(radio.pairing(now));
    assert_eq!(
        radio
            .start_pair(PAD, None, &none, &all, now)
            .unwrap_err()
            .status,
        409
    );

    radio.scan_done("A", 1);
    radio.scan_done("B", 0);
    assert!(!radio.scanning(now));
}

#[test]
fn a_switch2_pairing_starts_over_when_the_controller_switches_off() {
    let start = Instant::now();
    let all = |_: &str| true;
    let pairing = |name: &str| {
        let mut radio = Radio::default();
        radio.scan_started(&["A".to_owned()], 20, start);
        radio.scan_result("A", &heard(-50, 2, name), start);
        let sent = radio.start_pair(PAD, None, &|_| 0, &all, start).unwrap();
        (radio, sent)
    };
    let (mut radio, sent) = pairing("Joy-Con 2 (R)");
    assert!(!radio.pair_again("A", &PAD, PAIR_BUSY, start));
    assert!(radio.pair_again("A", &PAD, 1, start));
    assert!(radio.pairing(start), "not failed");
    assert_eq!(radio.pair_repeat(start), None, "a moment later");
    let next = start + PAIR_AGAIN_AFTER;
    assert_eq!(radio.pair_repeat(next), Some(sent));
    assert_eq!(radio.pair_repeat(next), None, "once");
    // Cancelled between two tries: over, though the node has nothing to end.
    assert!(radio.pair_again("A", &PAD, 3, next));
    radio.pair_input("reject", None, next).unwrap();
    assert!(!radio.pairing(next));
    assert_eq!(radio.pair_repeat(next + PAIR_AGAIN_AFTER), None);

    let (mut radio, _) = pairing("Joy-Con 2 (R)");
    assert!(!radio.pair_again("A", &PAD, 1, start + PAIR_AGAIN_FOR));
    assert!(!radio.pair_again("A", &PAD, 6, start), "cancelled");
    let (mut radio, _) = pairing("Joy-Con (R)");
    assert!(
        !radio.pair_again("A", &PAD, 1, start),
        "others fail as before"
    );

    // Paired, but nothing said about storing the nodes: not waited for.
    let (mut radio, _) = pairing("Joy-Con 2 (R)");
    radio.pair_result("A", &PAD, 0, start);
    let told = |radio: &Radio, at| {
        radio.json(&BondBook::default(), &|_| 0, at)["pair"]["remembers"].clone()
    };
    assert_eq!(told(&radio, start), Value::Null);
    let late = start + HOST_STORED_WITHIN + Duration::from_secs(1);
    assert_eq!(told(&radio, late), false);
    radio.host_ended(&PAD, true);
    assert_eq!(told(&radio, late), true);
}

#[test]
fn a_pairing_shows_its_steps_prompt_and_result() {
    let mut radio = Radio::default();
    let now = Instant::now();
    radio.scan_started(&["A".to_owned()], 20, now);
    radio.scan_result("A", &heard(-50, 2, "Keyboard K3"), now);
    let none = |_: &str| 0;
    let only_b = |n: &str| n == "B";
    assert!(
        radio
            .start_pair(PAD, Some("A"), &none, &only_b, now)
            .is_err(),
        "A can't"
    );
    assert!(
        radio
            .start_pair([0; 6], None, &none, &|_| true, now)
            .is_err(),
        "not found"
    );
    radio
        .start_pair(PAD, Some("A"), &none, &|_| true, now)
        .unwrap();
    assert!(
        radio.pair_input("accept", None, now).is_err(),
        "no prompt yet"
    );

    radio.pair_progress("A", &PAD, 2);
    radio.pair_prompt("A", &PAD, 3, 0, now);
    let book = BondBook::default();
    let json = radio.json(&book, &none, now);
    assert_eq!(json["pair"]["step"], 2);
    assert_eq!(
        json["pair"]["prompt"],
        json!({"kind": "enter", "passkey": null})
    );
    assert_eq!(
        radio.pair_input("accept", None, now).unwrap_err().status,
        400
    );
    assert_eq!(
        radio
            .pair_input("passkey", Some(1_000_000), now)
            .unwrap_err()
            .status,
        400
    );
    let (node, input) = radio.pair_input("passkey", Some(123_456), now).unwrap();
    assert_eq!(node, "A");
    assert_eq!(
        input,
        Message::PairInput {
            address: PAD,
            kind: 3,
            passkey: 123_456
        }
    );
    radio.pair_prompt("A", &PAD, 2, 654_321, now);
    let json = radio.json(&book, &none, now);
    assert_eq!(
        json["pair"]["prompt"],
        json!({"kind": "confirm", "passkey": 654_321})
    );
    assert_eq!(
        radio.dismiss_pair(now).unwrap().unwrap().1,
        Message::PairInput {
            address: PAD,
            kind: 2,
            passkey: 0
        }
    );
    assert_eq!(
        radio.dismiss_pair(now).unwrap().unwrap().1,
        Message::PairInput {
            address: PAD,
            kind: 2,
            passkey: 0
        },
        "cancel at any time"
    );

    radio.pair_result("B", &PAD, 0, now); // another node: ignored
    assert!(radio.pairing(now));
    assert_eq!(
        radio.pair_result("A", &PAD, 0, now).as_deref(),
        Some("Keyboard K3")
    );
    let json = radio.json(&book, &none, now);
    assert_eq!(json["pair"]["result"], "paired");
    assert_eq!(
        json["pair"]["kind"], "gamepad",
        "its class of device wins over the name"
    );
    assert!(!radio.pairing(now));
    assert_eq!(radio.dismiss_pair(now).unwrap(), None);
    assert_eq!(radio.json(&book, &none, now)["pair"], Value::Null);
}

#[test]
fn a_node_going_away_ends_its_scan_and_pairing() {
    let mut radio = Radio::default();
    let now = Instant::now();
    radio.scan_started(&["A".to_owned()], 20, now);
    radio.scan_result("A", &heard(-50, 2, ""), now);
    radio.start_pair(PAD, None, &|_| 0, &|_| true, now).unwrap();
    radio.gone("A");
    let json = radio.json(&BondBook::default(), &|_| 0, now);
    assert_eq!(json["pair"]["result"], "node_gone");
    assert_eq!(json["scan"]["nodes"][0]["state"], "gone");
    assert_eq!(json["scan"]["running"], false);
}

#[test]
fn what_a_scan_found_goes_a_while_after_it() {
    let mut radio = Radio::default();
    let t0 = Instant::now();
    let at = |s| t0 + Duration::from_secs(s);
    assert!(!radio.expire_scan(t0), "nothing to drop");
    radio.scan_started(&["A".to_owned()], 20, t0);
    radio.scan_result("A", &heard(-50, 2, ""), t0);
    assert!(!radio.expire_scan(at(10)), "still looking");
    radio.scan_done("A", 0);
    assert!(!radio.expire_scan(at(20)));
    // A pairing from it, however long ago it was heard: kept for its
    // length, then as long again.
    radio
        .start_pair(PAD, None, &|_| 0, &|_| true, at(70))
        .unwrap();
    assert!(!radio.expire_scan(at(100)), "being paired");
    radio.pair_result("A", &PAD, 1, Instant::now());
    assert!(!radio.expire_scan(at(110)));
    assert!(!radio.expire_scan(at(169)), "kept to try again");
    assert!(radio.expire_scan(at(170)));
    let json = radio.json(&BondBook::default(), &|_| 0, at(170));
    assert_eq!(json["scan"], Value::Null);

    radio.scan_started(&["A".to_owned()], 20, at(300));
    radio.scan_result("A", &heard(-50, 2, ""), at(300));
    radio.clear_scan();
    // One heard as the node stops isn't listed again.
    assert!(radio
        .scan_result("A", &heard(-50, 2, "Pad"), at(301))
        .is_none());
    let json = radio.json(&BondBook::default(), &|_| 0, at(301));
    assert_eq!(json["scan"], Value::Null);
}

#[test]
fn node_settings_show_only_what_the_node_lists() {
    let mut radio = Radio::default();
    assert_eq!(radio.settings_json("A", None)["supported"], Value::Null);
    radio.hello("A", [0, 9, 5]);
    assert_eq!(
        radio.settings_json("A", Some([0, 9, 5]))["supported"],
        false
    );
    radio.hello("A", [0, 10, 0]);
    assert_eq!(
        radio.settings_json("A", Some([0, 10, 0]))["supported"],
        Value::Null
    );
    radio.node_settings(
        "A",
        vec![
            NodeSetting::byte(setting::MAX_DEVICES, 4),
            NodeSetting::byte(setting::STATUS_LIGHT, 0),
        ],
    );
    let json = radio.settings_json("A", Some([0, 10, 0]));
    assert_eq!(json["supported"], true);
    assert_eq!(json["max_devices"], 4);
    assert_eq!(json["status_light"], "off");
    assert_eq!(json["quiet_light"], false, "0.10 has no Quiet");
    radio.node_settings("A", vec![NodeSetting::byte(setting::STATUS_LIGHT, 2)]);
    let json = radio.settings_json("A", Some(QUIET_LIGHT_FIRMWARE));
    assert_eq!(
        (&json["status_light"], &json["quiet_light"]),
        (&json!("quiet"), &json!(true))
    );
    radio.node_settings(
        "A",
        vec![
            NodeSetting::byte(setting::MAX_DEVICES, 4),
            NodeSetting::byte(setting::STATUS_LIGHT, 0),
        ],
    );
    assert_eq!(json["tx_power_dbm"], Value::Null, "not listed");
    assert_eq!(radio.setting_keys("A"), Some(vec![1, 2]));
    radio.node_settings("A", vec![NodeSetting::byte(setting::TX_POWER, 0xFC)]);
    assert_eq!(radio.settings_json("A", None)["tx_power_dbm"], -4);
    assert_eq!(radio.settings_json("A", None)["light_fitted"], Value::Null);
    radio.node_settings(
        "A",
        vec![
            NodeSetting {
                key: setting::LIGHT_FITTED,
                value: vec![3, 16, 0xFF, 0xFF, 2],
            },
            NodeSetting::byte(setting::LIGHT_LEVEL, 60),
            NodeSetting {
                key: setting::REST_AFTER,
                value: vec![0x2C, 0x01],
            },
        ],
    );
    let json = radio.settings_json("A", None);
    assert_eq!(
        json["light_fitted"],
        json!({"kind": "ws2812", "pins": [16], "inverted": false, "rgb_order": true})
    );
    assert_eq!(json["light_level"], 60);
    assert_eq!(json["rest_after_s"], 300);
    radio.refused("A", kind::NODE_SETTINGS);
    assert_eq!(
        radio.settings_json("A", Some([0, 10, 0]))["supported"],
        false
    );
    radio.refused("A", kind::SCAN_START);
    assert_eq!(radio.pairing_supported("A"), Some(false));
}

fn unknown(name: &str) -> UnknownDevice {
    UnknownDevice {
        transport: Transport::Classic,
        address_type: 0,
        address: PAD,
        class_of_device: 0x0000_2508,
        appearance: 0,
        seconds: 20,
        name: name.into(),
    }
}

#[test]
fn unknown_devices_are_shown_until_the_nodes_stop_waiting() {
    let mut radio = Radio::default();
    let now = Instant::now();
    assert!(radio.unknown_device("A", &unknown(""), now));
    // The same device at another node, with its name: one entry.
    assert!(radio.unknown_device(
        "B",
        &unknown("Pro Controller"),
        now + Duration::from_secs(5)
    ));
    let asks = radio.asks_json(now + Duration::from_secs(6));
    assert_eq!(asks.as_array().unwrap().len(), 1);
    assert_eq!(asks[0]["name"], "Pro Controller");
    assert_eq!(asks[0]["kind"], "gamepad");
    assert_eq!(asks[0]["nodes"], json!(["A", "B"]));
    assert_eq!(asks[0]["seconds_left"], 19);
    // A's wait is over; B's isn't.
    let asks = radio.asks_json(now + Duration::from_secs(21));
    assert_eq!(asks[0]["nodes"], json!(["B"]));
    assert_eq!(radio.asks_json(now + Duration::from_secs(26)), json!([]));
    // A node going away takes its waits with it.
    radio.gone("B");
    assert_eq!(radio.asks_json(now)[0]["nodes"], json!(["A"]));
    radio.gone("A");
    assert_eq!(radio.asks_json(now), json!([]));
    // Nodes can't keep one on screen for long.
    let mut long = unknown("");
    long.seconds = 255;
    assert!(radio.unknown_device("A", &long, now));
    assert_eq!(radio.asks_json(now)[0]["seconds_left"], 60);
}

#[test]
fn allowing_an_unknown_device_pairs_it_through_one_node() {
    let mut radio = Radio::default();
    let now = Instant::now();
    // Nobody asks about it: an ordinary pairing.
    assert_eq!(radio.allow_unknown(PAD, None, now).unwrap(), None);
    radio.unknown_device("A", &unknown("Pad"), now);
    radio.unknown_device("B", &unknown("Pad"), now + Duration::from_secs(1));
    assert_eq!(
        radio
            .allow_unknown(PAD, Some("C"), now + Duration::from_secs(2))
            .unwrap_err()
            .status,
        409
    );
    // The node that asked last pairs it; the other is told no.
    let (node, sends) = radio
        .allow_unknown(PAD, None, now + Duration::from_secs(2))
        .unwrap()
        .unwrap();
    assert_eq!(node, "B");
    assert_eq!(
        sends,
        vec![
            (
                "A".to_owned(),
                Message::UnknownAnswer {
                    address: PAD,
                    allow: false
                }
            ),
            (
                "B".to_owned(),
                Message::UnknownAnswer {
                    address: PAD,
                    allow: true
                }
            ),
        ]
    );
    assert_eq!(radio.asks_json(now), json!([]));
    // It shows as a pairing, which the node's PAIR_RESULT ends.
    assert!(radio.pairing(now + Duration::from_secs(2)));
    assert_eq!(radio.pair_result("B", &PAD, 0, now), Some("Pad".to_owned()));
    // A second device while one pairs waits its turn.
    radio.unknown_device("A", &unknown("Pad"), now);
    radio.pair = None;
    radio.unknown_device("A", &unknown("Pad"), now);
    assert!(radio.allow_unknown(PAD, Some("A"), now).unwrap().is_some());
    let mut other = unknown("Other");
    other.address = [1, 2, 3, 4, 5, 6];
    radio.unknown_device("A", &other, now);
    assert_eq!(
        radio
            .allow_unknown(other.address, None, now)
            .unwrap_err()
            .status,
        409
    );
}

#[test]
fn refusing_an_unknown_device_tells_every_node_waiting() {
    let mut radio = Radio::default();
    let now = Instant::now();
    radio.unknown_device("A", &unknown(""), now);
    radio.unknown_device("B", &unknown(""), now);
    let id = radio.asks_json(now)[0]["id"].as_u64().unwrap();
    let id = u32::try_from(id).unwrap();
    assert_eq!(radio.refuse_unknown(id + 1, now).unwrap_err().status, 409);
    let sends = radio.refuse_unknown(id, now).unwrap();
    assert_eq!(sends.len(), 2);
    assert!(sends
        .iter()
        .all(|(_, m)| matches!(m, Message::UnknownAnswer { allow: false, .. })));
    assert_eq!(radio.asks_json(now), json!([]));
    assert!(!radio.pairing(now));
    // Gone, or timed out: nothing to refuse.
    assert_eq!(radio.refuse_unknown(id, now).unwrap_err().status, 409);
}

#[test]
fn pairing_settings_go_only_to_nodes_that_list_them() {
    let mut radio = Radio::default();
    let mut pairing = Pairing::default();
    let wanted = wanted_pairing_settings(&pairing);
    assert_eq!(
        wanted,
        vec![
            NodeSetting::byte(setting::BOOTSEL_PAIRING, 1),
            NodeSetting::byte(setting::UNKNOWN_DEVICES, 0),
        ]
    );
    // A node before 0.11.10 doesn't list them: nothing sent.
    radio.node_settings("A", vec![NodeSetting::byte(setting::MAX_DEVICES, 8)]);
    assert_eq!(radio.pairing_settings_for("A", &wanted), None);
    assert_eq!(radio.pairing_settings_for("Z", &wanted), None);
    // One that does gets what differs, once.
    radio.node_settings(
        "B",
        vec![
            NodeSetting::byte(setting::BOOTSEL_PAIRING, 1),
            NodeSetting::byte(setting::UNKNOWN_DEVICES, 0),
        ],
    );
    assert_eq!(radio.pairing_settings_for("B", &wanted), None);
    pairing.unknown = "ask".into();
    pairing.bootsel_pairing = false;
    let wanted = wanted_pairing_settings(&pairing);
    assert_eq!(
        radio.pairing_settings_for("B", &wanted),
        Some(Message::NodeSettings(wanted.clone()))
    );
    assert_eq!(
        radio.pairing_settings_for("B", &wanted),
        None,
        "sent already"
    );
    radio.node_settings("B", wanted.clone());
    assert_eq!(radio.pairing_settings_for("B", &wanted), None, "in line");
    // Changed back: sent again.
    let back = wanted_pairing_settings(&Pairing::default());
    assert_eq!(
        radio.pairing_settings_for("B", &back),
        Some(Message::NodeSettings(back.clone()))
    );
}

#[test]
fn room_names_go_only_to_nodes_that_list_them() {
    let mut radio = Radio::default();
    let hall = NodeSetting::room_name("Hall");
    // Before 0.11.15 the key isn't listed: nothing is sent, no error.
    radio.node_settings("OLD", vec![NodeSetting::byte(setting::MAX_DEVICES, 8)]);
    assert_eq!(radio.one_setting_for("OLD", &hall), None);
    assert_eq!(radio.one_setting_for("NEVER", &hall), None);
    // A node that lists it gets the name once, until it lists it back.
    radio.node_settings(
        "A",
        vec![
            NodeSetting::byte(setting::STATUS_PAGE, 1),
            NodeSetting::room_name(""),
        ],
    );
    let sent = Some(Message::NodeSettings(vec![hall.clone()]));
    assert_eq!(radio.one_setting_for("A", &hall), sent);
    assert_eq!(radio.one_setting_for("A", &hall), None, "sent already");
    radio.node_settings("A", vec![hall.clone()]);
    assert_eq!(radio.one_setting_for("A", &hall), None, "in line");
    // Renamed: the new name goes.
    let den = NodeSetting::room_name("Den");
    assert_eq!(
        radio.one_setting_for("A", &den),
        Some(Message::NodeSettings(vec![den.clone()]))
    );
    // A node that skipped it isn't sent it in a loop, but gets it again
    // after it reconnects.
    radio.node_settings("A", vec![hall.clone()]);
    assert_eq!(radio.one_setting_for("A", &den), None);
    radio.gone("A");
    radio.hello("A", [0, 11, 15]);
    radio.node_settings("A", vec![hall]);
    assert_eq!(
        radio.one_setting_for("A", &den),
        Some(Message::NodeSettings(vec![den]))
    );
}

#[test]
fn unknown_signals_and_identity_addresses() {
    let mut radio = Radio::default();
    let now = Instant::now();
    radio.scan_started(&["A".to_owned(), "B".to_owned()], 20, now);
    radio.scan_result("A", &heard(127, 2, ""), now);
    let json = radio.json(&BondBook::default(), &|_| 0, now);
    assert_eq!(
        json["scan"]["results"][0]["signals"][0]["rssi"],
        Value::Null
    );
    assert_eq!(
        json["scan"]["results"][0]["best"], "A",
        "heard, if without a reading"
    );
    radio.scan_result("B", &heard(-80, 2, ""), now);
    assert_eq!(
        radio.json(&BondBook::default(), &|_| 0, now)["scan"]["results"][0]["best"],
        "B"
    );

    // Cancel before any prompt; then an LE bond under its identity address.
    radio
        .start_pair(PAD, Some("A"), &|_| 0, &|_| true, now)
        .unwrap();
    let (_, cancel) = radio.pair_input("reject", None, now).unwrap();
    assert_eq!(
        cancel,
        Message::PairInput {
            address: PAD,
            kind: 2,
            passkey: 0
        }
    );
    let identity = [0xC0, 0x11, 0x22, 0x33, 0x44, 0x55];
    assert_eq!(radio.bonded("B", identity), None, "not the pairing node");
    radio.bonded("A", identity);
    radio.pair_result("A", &PAD, 0, now);
    let json = radio.json(&BondBook::default(), &|_| 0, now);
    assert_eq!(json["pair"]["device"], "C0:11:22:33:44:55");
    assert_eq!(json["pair"]["address"], "98:B6:E9:01:02:7C");
    assert_eq!(json["pair"]["no_bond"], false);
}

// ---------- pairing a paired device again ----------

const HELD: &str = "98:B6:E9:01:02:7C";

/// A bond of `transport` for [`PAD`], told apart by `key`.
fn bond(transport: Transport, key: u8) -> BondRecord {
    let le = transport == Transport::Le;
    let mut bytes = vec![if le { 2 } else { 1 }, 0];
    bytes.extend_from_slice(&PAD);
    if le {
        bytes.extend_from_slice(&[key; 42]);
        bytes.extend_from_slice(&[16, 1, 0, 1]);
    } else {
        bytes.push(4);
        bytes.extend_from_slice(&[key; 16]);
    }
    BondRecord::new(bytes).unwrap()
}

/// The service with nodes attached, as their threads attach them.
struct Bench {
    shared: Arc<Shared>,
    transport: Transport,
    nodes: BTreeMap<&'static str, mpsc::Receiver<Message>>,
}

impl Bench {
    /// Nodes `A` and `B`, both holding [`PAD`]'s bond with key 1, under
    /// the name "Pro Controller".
    fn paired(transport: Transport) -> Self {
        let shared = Shared::new(Config::default(), None, Arc::new(LogRing::default()));
        let mut bench = Self {
            shared: Arc::new(shared),
            transport,
            nodes: BTreeMap::new(),
        };
        for node in ["A", "B"] {
            bench.attach(node, &[bond(transport, 1)]);
        }
        bench.shared.bond_name(PAD, "Pro Controller");
        bench.take("A");
        bench.take("B");
        bench
    }

    /// `node` connects and lists `bonds`.
    fn attach(&mut self, node: &'static str, bonds: &[BondRecord]) {
        let (tx, rx) = mpsc::channel();
        self.shared.node_attached(node, tx);
        self.shared.model().node_found(node, Link::Usb);
        self.shared.model().node_hello(node, [0, 12, 0], 1, 8);
        self.shared.radio_hello(node, [0, 12, 0]);
        for record in bonds {
            self.says(node, Message::BondRecord(record.clone()));
        }
        self.says(node, Message::BondsEnd { count: 0 });
        self.nodes.insert(node, rx);
    }

    fn detach(&mut self, node: &'static str) {
        self.nodes.remove(node);
        self.shared.node_detached(node);
        self.shared.model().node_stopped(node);
    }

    fn says(&self, node: &str, message: Message) {
        assert!(self.shared.radio_message(node, message).is_none());
    }

    /// What `node` was sent since last asked.
    fn take(&self, node: &str) -> Vec<Message> {
        self.nodes
            .get(node)
            .map_or_else(Vec::new, |rx| rx.try_iter().collect())
    }

    /// The bonds among what `node` was sent.
    fn pushed(&self, node: &str) -> Vec<BondRecord> {
        self.take(node)
            .into_iter()
            .filter_map(|m| match m {
                Message::BondPush(record) => Some(record),
                _ => None,
            })
            .collect()
    }

    /// Looks for devices, hears the pad as `name` on A, and starts
    /// pairing it there.
    fn start(&self, name: &str) {
        self.shared.start_scan(None, None).unwrap();
        let mut heard = heard(-50, 2, name);
        heard.transport = self.transport;
        self.says("A", Message::ScanResult(heard));
        self.shared.start_pair(PAD, Some("A")).unwrap();
        self.take("A");
        self.take("B");
    }

    fn result(&self, status: u8) {
        self.says(
            "A",
            Message::PairResult {
                address: PAD,
                status,
            },
        );
    }

    /// The pairing on A works, making the bond with `key`.
    fn finish(&self, key: u8) {
        self.result(0);
        self.says("A", Message::BondRecord(bond(self.transport, key)));
    }

    fn connect(&self, node: &str, dev: u8) {
        let device = DevConnected {
            dev,
            transport: self.transport,
            address_type: 0,
            address: PAD,
            id_source: crate::tunnel::message::IdSource::UsbIf,
            vendor_id: 0x057E,
            product_id: 0x2009,
            version: 1,
            name: "Pro Controller".into(),
            descriptor: Vec::new(),
        };
        self.shared.model().device_connected(
            node,
            &crate::web::model::Presented {
                dev: &device,
                family: "Switch Pro Controller",
                busid: "1-1",
            },
        );
    }

    fn master(&self) -> (BondRecord, String) {
        let book = self.shared.bonds();
        let entry = book.entry(&PAD).unwrap();
        (entry.record.clone(), entry.name.clone())
    }

    fn state(&self) -> Value {
        let config = self.shared.config();
        let now = Instant::now();
        let mut state = self.shared.model().state_json(&config, &json!({}), now);
        self.shared
            .decorate_state(&mut state, &config, &Files::default(), now);
        state
    }
}

const BOTH: [Transport; 2] = [Transport::Classic, Transport::Le];

#[test]
fn a_device_paired_again_has_its_new_bond_on_every_node() {
    for transport in BOTH {
        let mut bench = Bench::paired(transport);
        bench.attach("C", &[bond(transport, 1)]);
        bench.detach("C");
        bench.start("Pro Controller");
        bench.finish(2);
        assert_eq!(bench.master().0, bond(transport, 2));
        assert_eq!(bench.pushed("B"), vec![bond(transport, 2)]);
        bench.says(
            "B",
            Message::BondPushed {
                address: PAD,
                status: 0,
            },
        );
        // C was away and lists the old one: it gets the new one.
        bench.attach("C", &[bond(transport, 1)]);
        assert_eq!(bench.pushed("C"), vec![bond(transport, 2)]);
        // So does a node that has none, and A keeps its own.
        bench.attach("D", &[]);
        assert_eq!(bench.pushed("D"), vec![bond(transport, 2)]);
        bench.detach("A");
        bench.attach("A", &[bond(transport, 2)]);
        assert!(bench.pushed("A").is_empty());
        assert_eq!(bench.master().0, bond(transport, 2));
    }
}

#[test]
fn a_scan_that_heard_no_name_leaves_a_paired_devices_name() {
    for transport in BOTH {
        let bench = Bench::paired(transport);
        // On its own thread, so a lock taken twice fails the test
        // rather than hanging it.
        let (done, finished) = mpsc::channel();
        thread::spawn(move || {
            bench.start("");
            bench.finish(2);
            let _ = done.send(bench.master());
        });
        let (record, name) = finished
            .recv_timeout(Duration::from_secs(20))
            .expect("the pairing's result is handled");
        assert_eq!(record, bond(transport, 2));
        assert_eq!(name, "Pro Controller");
    }
}

#[test]
fn a_device_paired_again_under_another_name_takes_it() {
    let bench = Bench::paired(Transport::Classic);
    bench.start("Pro Controller");
    bench.shared.bond_name(PAD, "Old Name");
    let (done, finished) = mpsc::channel();
    thread::spawn(move || {
        bench.finish(2);
        let _ = done.send(bench.master());
    });
    let (_, name) = finished
        .recv_timeout(Duration::from_secs(20))
        .expect("the pairing's result is handled");
    assert_eq!(name, "Pro Controller");
}

#[test]
fn a_device_paired_again_keeps_every_choice_the_owner_made() {
    for transport in BOTH {
        let bench = Bench::paired(transport);
        let patch = json!({
            "name": "Ana's pad", "icon": "star", "color": "#3b82f6",
            "player": "2", "presentation": "xbox360", "joycon": "single",
            "joycon_partner": "28:CD:C1:00:00:A1", "deadzone": 10,
            "rumble": 50, "idle_minutes": 30, "computer": "this",
            "handoff": "never",
        });
        bench.shared.patch_device(HELD, &patch, "test").unwrap();
        let before = bench.shared.config().clone();
        bench.start("Pro Controller");
        bench.finish(2);
        assert_eq!(*bench.shared.config(), before);
    }
}

#[test]
fn a_failed_pairing_leaves_the_old_bond_and_gives_it_back_to_the_node() {
    for transport in BOTH {
        // Not found, timed out, refused, cancelled, another failure.
        for status in [1, 2, 3, 6, 9] {
            let bench = Bench::paired(transport);
            bench.start("Pro Controller");
            assert!(bench.pushed("A").is_empty(), "not while it pairs");
            bench.result(status);
            assert_eq!(bench.master().0, bond(transport, 1));
            assert_eq!(bench.pushed("A"), vec![bond(transport, 1)], "{status}");
            assert!(bench.pushed("B").is_empty(), "B never lost it");
        }
    }
}

#[test]
fn a_node_still_pairing_is_given_nothing_back() {
    let bench = Bench::paired(Transport::Classic);
    bench.start("Pro Controller");
    // Busy: this device's pairing may be what it's busy with.
    bench.result(PAIR_BUSY);
    assert!(bench.pushed("A").is_empty());
}

#[test]
fn a_pairing_nobody_ends_is_given_up_on_after_its_last_prompt() {
    let bench = Bench::paired(Transport::Le);
    let start = Instant::now();
    bench.start("Pro Controller");
    let prompted = start + Duration::from_secs(25);
    bench.shared.radio().pair_prompt("A", &PAD, 3, 0, prompted);
    // The node may wait a minute for the passkey: it's still pairing.
    bench.shared.pairing_tick(start + PAIR_TIMEOUT);
    assert!(bench.pushed("A").is_empty());
    bench.shared.pairing_tick(prompted + PAIR_TIMEOUT);
    assert_eq!(bench.pushed("A"), vec![bond(Transport::Le, 1)]);
    assert_eq!(bench.state()["pairing"]["pair"]["result"], "timed_out");
    bench.shared.pairing_tick(prompted + PAIR_TIMEOUT * 2);
    assert!(bench.pushed("A").is_empty(), "once");
}

#[test]
fn an_import_while_a_device_pairs_again_doesnt_send_the_old_bond() {
    let bench = Bench::paired(Transport::Classic);
    let sealed = {
        let file = crate::web::backup::Pairings {
            bonds: vec![(bond(Transport::Classic, 5), "Pro Controller".into())],
            identity: None,
        };
        crate::web::backup::seal(&file.encode(), "a long passphrase").unwrap()
    };
    bench.start("Pro Controller");
    bench
        .shared
        .import_pairings("a long passphrase", &sealed)
        .unwrap();
    assert!(bench.pushed("A").is_empty());
    assert_eq!(bench.pushed("B"), vec![bond(Transport::Classic, 5)]);
}

#[test]
fn a_scan_knows_a_paired_device_until_its_forgotten() {
    let bench = Bench::paired(Transport::Le);
    bench.shared.start_scan(None, None).unwrap();
    let mut result = heard(-50, 3, "");
    result.transport = Transport::Le;
    bench.says("A", Message::ScanResult(result.clone()));
    // One heard under a private address: only the node can tell.
    result.address = [0x4A, 0x11, 0x22, 0x33, 0x44, 0x55];
    bench.says("A", Message::ScanResult(result));
    let known = || -> Vec<bool> {
        let state = bench.state();
        let results = state["pairing"]["scan"]["results"].as_array().unwrap();
        let mut all: Vec<(String, bool)> = results
            .iter()
            .map(|r| (r["address"].to_string(), r["known"] == true))
            .collect();
        all.sort();
        all.into_iter().map(|(_, k)| k).collect()
    };
    assert_eq!(known(), [true, true]);
    bench.shared.forget_device(PAD, false);
    assert_eq!(known(), [true, false]);
}

#[test]
fn a_change_with_a_part_that_cant_be_done_does_none_of_it() {
    let bench = Bench::paired(Transport::Classic);
    let settings = vec![NodeSetting::byte(setting::MAX_DEVICES, 8)];
    bench.says("A", Message::NodeSettings(settings));
    bench.take("A");
    // A node on USB has no home server.
    let change = NodeChange {
        max_devices: Some(3),
        home: Some(Some("RC000000000000AA".into())),
        ..NodeChange::default()
    };
    let refused = bench.shared.change_node("A", &change).unwrap_err();
    assert_eq!(refused.status, 409);
    assert!(bench.take("A").is_empty());
}

#[test]
fn a_bond_a_node_puts_off_is_offered_until_it_has_one() {
    for transport in BOTH {
        let bench = Bench::paired(transport);
        let put_off = Message::BondPushed {
            address: PAD,
            status: PUSHED_PAIRING,
        };
        let mut now = Instant::now();
        let mut later = || {
            now += Duration::from_secs(4);
            bench.shared.pairing_tick(now);
            bench.pushed("A")
        };
        bench.start("Pro Controller");
        bench.result(2);
        assert_eq!(bench.pushed("A").len(), 1);
        for _ in 0..2 {
            bench.says("A", put_off.clone());
            assert!(!bench.shared.bonds().entry(&PAD).unwrap().on.contains("A"));
            assert!(bench.pushed("A").is_empty(), "not at once");
            assert_eq!(later(), vec![bond(transport, 1)]);
        }
        let stored = Message::BondPushed {
            address: PAD,
            status: PUSHED_OK,
        };
        bench.says("A", stored);
        assert!(later().is_empty());

        // A push that crossed a pairing that worked: the node's own counts.
        bench.start("Pro Controller");
        bench.finish(2);
        bench.says("A", put_off);
        assert!(later().is_empty());
        assert_eq!(bench.master().0, bond(transport, 2));
    }
}

#[test]
fn a_node_that_goes_while_pairing_gets_the_old_bond_when_its_back() {
    for transport in BOTH {
        let mut bench = Bench::paired(transport);
        bench.start("Pro Controller");
        bench.detach("A");
        bench.attach("A", &[]);
        assert_eq!(bench.pushed("A"), vec![bond(transport, 1)]);
    }
}

#[test]
fn a_device_paired_again_is_dropped_by_the_node_it_was_on() {
    for transport in BOTH {
        let bench = Bench::paired(transport);
        bench.connect("B", 3);
        bench.start("Pro Controller");
        // The new link may be announced before the pairing's result.
        bench.connect("A", 1);
        bench.finish(2);
        let drop = Message::DevDrop { address: PAD };
        assert!(bench.take("B").contains(&drop));
        assert!(!bench.take("A").contains(&drop));
        bench.shared.model().device_disconnected("B", 3);
        let state = bench.state();
        let shown = state["devices"].as_array().unwrap();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0]["connected"], true);
        assert_eq!(shown[0]["node"], "A");
    }
}

#[test]
fn a_device_being_forgotten_and_paired_again_is_paired_everywhere() {
    for transport in BOTH {
        let mut bench = Bench::paired(transport);
        bench.detach("B");
        bench.shared.forget_device(PAD, false);
        assert_eq!(bench.take("A"), vec![Message::BondDelete { address: PAD }]);
        bench.start("Pro Controller");
        bench.finish(2);
        // Its answer to the forget comes after the new pairing.
        bench.says(
            "A",
            Message::BondDeleted {
                address: PAD,
                status: 0,
            },
        );
        assert!(!bench.shared.bonds().forgetting(&PAD));
        bench.attach("B", &[bond(transport, 1)]);
        let sent = bench.take("B");
        assert!(!sent.contains(&Message::BondDelete { address: PAD }));
        assert!(sent.contains(&Message::BondPush(bond(transport, 2))));
        assert_eq!(bench.master().0, bond(transport, 2));
    }
}

#[test]
fn an_unknown_device_allowed_again_keeps_its_name_and_takes_the_new_bond() {
    let mut bench = Bench::paired(Transport::Classic);
    bench.shared.config().settings.pairing.unknown = "ask".into();
    bench.says("A", Message::UnknownDevice(unknown("")));
    assert_eq!(bench.state()["pairing"]["asks"][0]["known"], true);
    bench.shared.start_pair(PAD, None).unwrap();
    let (done, finished) = mpsc::channel();
    thread::spawn(move || {
        bench.finish(2);
        bench.attach("C", &[]);
        let _ = done.send((bench.master(), bench.pushed("C")));
    });
    let ((record, name), pushed) = finished
        .recv_timeout(Duration::from_secs(20))
        .expect("the pairing's result is handled");
    assert_eq!(record, bond(Transport::Classic, 2));
    assert_eq!(name, "Pro Controller");
    assert_eq!(pushed, vec![record]);
}

#[test]
fn a_nodes_other_bonds_keep_their_names_when_it_syncs_after_a_pairing() {
    let mut bench = Bench::paired(Transport::Classic);
    let mut bytes = vec![1, 0, 0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1, 4];
    bytes.extend_from_slice(&[7; 16]);
    let other = BondRecord::new(bytes).unwrap();
    bench.says("A", Message::BondRecord(other.clone()));
    bench.shared.bond_name(other.address(), "Keyboard");
    bench.start("Pro Controller");
    bench.finish(2);
    bench.detach("A");
    bench.attach("A", &[bond(Transport::Classic, 2), other.clone()]);
    let name = |a: &Address| bench.shared.bonds().entry(a).unwrap().name.clone();
    assert_eq!(name(&other.address()), "Keyboard");
    assert_eq!(name(&PAD), "Pro Controller");
    assert_eq!(bench.state()["pairing"]["pair"]["device"], HELD);
}

#[test]
fn headphones_pair_only_through_and_are_known_only_to_nodes_that_play_sound() {
    let mut bench = Bench::paired(Transport::Classic);
    bench.attach("C", &[]);
    let _ = bench.shared.forget_device(PAD, false);
    for node in ["A", "B", "C"] {
        bench.says(
            node,
            Message::BondDeleted {
                address: PAD,
                status: 0,
            },
        );
    }
    let board = |features| Message::NodeBoard {
        serial: None,
        features,
        board: "pico2_w".into(),
    };
    bench.says("A", board(1));
    bench.shared.start_scan(None, None).unwrap();
    for (node, rssi) in [("A", -40), ("B", -70), ("C", -60)] {
        let mut heard = heard(rssi, 2, "Headphones");
        heard.class_of_device = 0x24_0404;
        bench.says(node, Message::ScanResult(heard));
    }
    let refused = bench.shared.start_pair(PAD, None).unwrap_err();
    assert!(refused.text.contains("Pico 2"), "{}", refused.text);
    for node in ["B", "C"] {
        bench.says(node, board(5));
    }
    assert!(bench.shared.start_pair(PAD, Some("A")).is_err());
    let started = bench.shared.start_pair(PAD, None).unwrap();
    assert_eq!(started["node"], "C", "not A, which hears it best");
    let asked = bench.take("C");
    assert!(
        asked
            .iter()
            .any(|m| matches!(m, Message::Pair { audio: true, .. })),
        "{asked:?}"
    );
    bench.says(
        "C",
        Message::PairResult {
            address: PAD,
            status: 0,
        },
    );
    bench.says("C", Message::BondRecord(bond(Transport::Classic, 3)));
    assert_eq!(bench.pushed("B"), [bond(Transport::Classic, 3)]);
    assert!(bench.pushed("A").is_empty());
    assert_eq!(bench.shared.config().device(HELD).sound, "normal");

    // Its microphone: never on Windows (attach_driver.rs says why).
    let on = serde_json::json!({ "microphone": true });
    let turned = bench.shared.patch_device(HELD, &on, "test");
    if cfg!(windows) {
        let refused = turned.unwrap_err();
        assert_eq!(refused.status, 409);
        assert!(refused.text.contains("crash"), "{}", refused.text);
        // Set while it played elsewhere, it still gets none here.
        let set = |c: &mut crate::web::settings::Config| c.patch_device(HELD, &on).map(|_| ());
        bench.shared.edit_settings(set).unwrap();
    } else {
        turned.unwrap();
    }
    let dev = DevConnected {
        address: PAD,
        dev: 1,
        transport: Transport::Classic,
        address_type: 0,
        id_source: crate::tunnel::message::IdSource::Unknown,
        vendor_id: 0,
        product_id: 0,
        version: 0,
        name: "Headphones".into(),
        descriptor: Vec::new(),
    };
    let choices = bench
        .shared
        .choices_for(&crate::profile::Choices::default(), &dev);
    assert_eq!(choices.microphone, !cfg!(windows));
    let off = serde_json::json!({ "microphone": false });
    bench.shared.patch_device(HELD, &off, "test").unwrap();

    // Known by its settings when the nodes connect again.
    bench.shared.radio().sound.clear();
    for node in ["A", "B"] {
        bench.detach(node);
        bench.attach(node, &[]);
    }
    assert!(bench.pushed("A").is_empty());
}
