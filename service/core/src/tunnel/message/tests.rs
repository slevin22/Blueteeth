use super::*;

#[test]
fn a_switch_2_call_is_as_the_nodes_have_it() {
    let call = Switch2Call {
        controller: [1, 2, 3, 4, 5, 6],
        product: 0x2066,
        console: [0x98, 0xE2, 0x55, 0x99, 0x1F, 0x97],
    };
    let bytes = [
        1, 2, 3, 4, 5, 6, 0x66, 0x20, 0x98, 0xE2, 0x55, 0x99, 0x1F, 0x97,
    ];
    assert_eq!(Message::Switch2Wake(call).encode().unwrap(), bytes);
    let mut heard = bytes.to_vec();
    heard.push(0xC4);
    let message = Message::Switch2Heard { call, rssi: -60 };
    assert_eq!(message.encode().unwrap(), heard);
    assert_eq!(
        Message::decode(kind::SWITCH2_HEARD, &heard).unwrap(),
        message
    );
    assert!(Message::decode(kind::SWITCH2_WAKE, &bytes[..13]).is_err());
}

#[test]
fn a_consoles_mouse_follows_the_triggers() {
    let pad = PadState {
        buttons: 0x10,
        left_x: 0x800,
        left_y: 0x800,
        right_x: 0x800,
        right_y: 0x800,
        motion: None,
        triggers: Some([1, 2]),
        mouse: Some(MouseTotal {
            x: 0x0102,
            y: 0xFFFE,
            wheel: 7,
        }),
    };
    let input = Message::ConsoleInput(Box::new(ConsoleInput {
        number: 1,
        slots: [Some(pad), None, None, None],
        changes: Vec::new(),
    }));
    let bytes = input.encode().unwrap();
    assert_eq!((bytes.len(), bytes[5]), (5 + 1 + 30, 30));
    assert_eq!(bytes[29..], [1, 2, 2, 1, 0xFE, 0xFF, 7]);
    let Message::ConsoleInput(read) = Message::decode(kind::CONSOLE_INPUT, &bytes).unwrap() else {
        panic!("another message");
    };
    assert_eq!(read.slots[0].unwrap().mouse, pad.mouse);
}

#[test]
fn console_messages_survive_the_wire() {
    let pad = PadState {
        buttons: 0x80_0008,
        left_x: 0x200,
        left_y: 0xE00,
        right_x: 0x800,
        right_y: 0x801,
        motion: None,
        triggers: None,
        mouse: None,
    };
    let input = Message::ConsoleInput(Box::new(ConsoleInput {
        number: 0x0102,
        slots: [None, Some(pad), None, None],
        changes: vec![ConsoleChange {
            behind: 3,
            slot: 1,
            buttons: 8,
        }],
    }));
    let bytes = input.encode().unwrap();
    // As firmware/src/console_slots.c reads it.
    let expected = [
        2, 1, 0, 0, 2, 11, 8, 0, 0x80, 0, 2, 0, 0x0E, 0, 8, 1, 8, 3, 0, 1, 8, 0, 0,
    ];
    assert_eq!(bytes, expected);
    assert_eq!(Message::decode(kind::CONSOLE_INPUT, &bytes).unwrap(), input);
    for cut in (0..bytes.len()).filter(|cut| *cut != 17) {
        assert!(Message::decode(kind::CONSOLE_INPUT, &bytes[..cut]).is_err());
    }
    // With how it moves.
    let moving = Message::ConsoleInput(Box::new(ConsoleInput {
        number: 1,
        slots: [
            Some(PadState {
                motion: Some(PadMotion {
                    accel: [1, -2, 3],
                    gyro: [4, 5, i16::MIN],
                }),
                ..pad
            }),
            None,
            None,
            None,
        ],
        changes: Vec::new(),
    }));
    let bytes = moving.encode().unwrap();
    assert_eq!(bytes[5], 23);
    assert_eq!(bytes[17..], [1, 0, 0xFE, 0xFF, 3, 0, 4, 0, 5, 0, 0, 0x80]);
    assert_eq!(
        Message::decode(kind::CONSOLE_INPUT, &bytes).unwrap(),
        moving
    );
    let ack = [1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0];
    assert_eq!(
        Message::decode(kind::CONSOLE_INPUT_ACK, &ack).unwrap(),
        Message::ConsoleInputAck {
            number: 1,
            shown: 2,
            shown_at: 3
        }
    );
    assert_eq!(
        Message::decode(kind::CONSOLE_STATUS, &[1, 0x0F]).unwrap(),
        Message::ConsoleStatus {
            attached: true,
            asleep: false,
            asked: 0x0F
        }
    );
    let mut slots = [ConsoleWants::default(); CONSOLE_SLOTS];
    slots[1] = ConsoleWants {
        rumble: [1, 2, 3, 4, 5, 6, 7, 8],
        lights: 0x10,
        motors: [200, 7],
    };
    let wants = Message::ConsoleOutput(slots);
    let bytes = wants.encode().unwrap();
    assert_eq!(bytes.len(), 45);
    assert_eq!(bytes[12..23], [1, 2, 3, 4, 5, 6, 7, 8, 0x10, 200, 7]);
    assert_eq!(
        Message::decode(kind::CONSOLE_OUTPUT, &bytes).unwrap(),
        wants
    );
    assert!(Message::decode(kind::CONSOLE_OUTPUT, &bytes[..36]).is_err());
}

#[test]
fn network_messages_round_trip_and_hide_secrets() {
    let setup = Message::NetSetup {
        key: NodeKey::from_bytes([0x11; 32]),
        address: Ipv4Addr::new(192, 168, 1, 20),
        port: 47_130,
        slot: None,
    };
    let payload = setup.encode().unwrap();
    assert_eq!(payload.len(), 38);
    assert_eq!(&payload[32..], &[192, 168, 1, 20, 0x1A, 0xB8]);
    assert_eq!(Message::decode(kind::NET_SETUP, &payload).unwrap(), setup);
    assert!(!format!("{setup:?}").contains("17"), "no key in Debug");

    // With a slot (firmware 0.12.0): 104 bytes, the slot then its key.
    let with_slot = Message::NetSetup {
        key: NodeKey::from_bytes([0x11; 32]),
        address: Ipv4Addr::new(192, 168, 1, 20),
        port: 47_130,
        slot: Some(NetSetupSlot {
            slot: 3,
            signing_key: Box::new([0x77; 65]),
        }),
    };
    let payload = with_slot.encode().unwrap();
    assert_eq!(payload.len(), 104);
    assert_eq!(&payload[..38], &setup.encode().unwrap()[..]);
    assert_eq!(payload[38], 3);
    assert_eq!(&payload[39..], &[0x77; 65][..]);
    assert_eq!(
        Message::decode(kind::NET_SETUP, &payload).unwrap(),
        with_slot
    );
    assert!(Message::decode(kind::NET_SETUP, &payload[..80]).is_err());
    let shown = format!("{with_slot:?}");
    assert!(!shown.contains("17") && !shown.contains("119"), "{shown}");

    // The phone set-up network's password isn't shown by Debug, and one
    // no WPA2 network could have isn't taken.
    let network = [&[2][..], b"BT", &[14], b"abcd-efgh-jkmn"].concat();
    let told = Message::decode(kind::SETUP_NETWORK, &network).unwrap();
    assert_eq!(told.encode().unwrap(), network);
    assert!(!format!("{told:?}").contains("efgh"));
    assert!(Message::decode(kind::SETUP_NETWORK, &network[..9]).is_err());
    assert_eq!(WifiPassword::new(b"abcd\nefgh".to_vec()).text(), None);
    assert_eq!(WifiPassword::new(Vec::new()).text(), None);

    let status = Message::WifiStatus(WifiStatus {
        configured: true,
        link_status: -3,
        rssi: -70,
        ipv4: Ipv4Addr::UNSPECIFIED,
        net: 1,
        ssid: "Home".into(),
        channel: 11,
    });
    let payload = status.encode().unwrap();
    assert_eq!(
        payload,
        [1, 0xFD, 0xBA, 0, 0, 0, 0, 1, 4, b'H', b'o', b'm', b'e', 11]
    );
    assert_eq!(
        Message::decode(kind::WIFI_STATUS, &payload).unwrap(),
        status
    );
    // Firmware before 0.14.1 ends at the name.
    assert!(matches!(
        Message::decode(kind::WIFI_STATUS, &payload[..13]).unwrap(),
        Message::WifiStatus(WifiStatus { channel: 0, .. })
    ));
    assert!(Message::decode(kind::WIFI_STATUS, &payload[..8]).is_err());

    let join = Message::WifiSetup {
        ssid: b"Home".to_vec(),
        password: WifiPassword::new(b"password1".to_vec()),
    };
    let payload = join.encode().unwrap();
    assert_eq!(Message::decode(kind::WIFI_SETUP, &payload).unwrap(), join);
    assert!(!format!("{join:?}").contains("password1"));
    let too_long = Message::WifiSetup {
        ssid: vec![b'x'; 33],
        password: WifiPassword::new(Vec::new()),
    };
    assert!(too_long.encode().is_err());
    assert_eq!(
        Message::decode(kind::NET_SETUP_DONE, &[0]).unwrap(),
        Message::NetSetupDone { status: 0 }
    );
    assert_eq!(
        Message::decode(kind::WIFI_SETUP_DONE, &[1]).unwrap(),
        Message::WifiSetupDone { status: 1 }
    );
}

#[test]
fn update_messages_match_the_node() {
    let begin = Message::UpdateBegin {
        size: 0x0008_7600,
        sha256: [0xAB; 32],
        version: [0, 9, 1],
        signature: None,
        older: false,
        slot: None,
    };
    let payload = begin.encode().unwrap();
    assert_eq!(payload.len(), 39);
    assert_eq!(&payload[..4], &[0x00, 0x76, 0x08, 0x00]);
    assert_eq!(&payload[36..], &[0, 9, 1]);
    assert_eq!(
        Message::decode(kind::UPDATE_BEGIN, &payload).unwrap(),
        begin
    );
    // Signed (firmware 0.11.13): the signature follows, 103 bytes.
    let signed = Message::UpdateBegin {
        size: 0x0008_7600,
        sha256: [0xAB; 32],
        version: [0, 11, 13],
        signature: Some([0x5A; 64]),
        older: false,
        slot: None,
    };
    let payload = signed.encode().unwrap();
    assert_eq!(payload.len(), 103);
    assert_eq!(&payload[36..39], &[0, 11, 13]);
    assert_eq!(&payload[39..], &[0x5A; 64]);
    assert_eq!(
        Message::decode(kind::UPDATE_BEGIN, &payload).unwrap(),
        signed
    );
    assert!(
        Message::decode(kind::UPDATE_BEGIN, &payload[..70]).is_err(),
        "a cut signature"
    );
    // Going back (firmware 0.11.25): a flags byte follows, 104 bytes.
    let back = Message::UpdateBegin {
        size: 0x0008_7600,
        sha256: [0xAB; 32],
        version: [0, 11, 24],
        signature: Some([0x5A; 64]),
        older: true,
        slot: None,
    };
    let payload = back.encode().unwrap();
    assert_eq!(payload.len(), 104);
    assert_eq!(payload[103], 0x01);
    assert_eq!(Message::decode(kind::UPDATE_BEGIN, &payload).unwrap(), back);
    // Signed by a slot (firmware 0.12.0): flags then the slot, 105 bytes.
    for older in [false, true] {
        let slotted = Message::UpdateBegin {
            size: 0x0008_7600,
            sha256: [0xAB; 32],
            version: [0, 12, 0],
            signature: Some([0x5A; 64]),
            older,
            slot: Some(5),
        };
        let payload = slotted.encode().unwrap();
        assert_eq!(payload.len(), 105);
        assert_eq!(payload[103], u8::from(older));
        assert_eq!(payload[104], 5);
        assert_eq!(
            Message::decode(kind::UPDATE_BEGIN, &payload).unwrap(),
            slotted
        );
    }
    assert_eq!(
        Message::decode(kind::UPDATE_READY, &[3, 0x00, 0x04]).unwrap(),
        Message::UpdateReady {
            status: 3,
            chunk: 1024
        }
    );
    let data = Message::UpdateData {
        offset: 2048,
        data: vec![1, 2, 3],
    };
    assert_eq!(data.encode().unwrap(), [0, 8, 0, 0, 1, 2, 3]);
    assert!(Message::UpdateData {
        offset: 0,
        data: Vec::new()
    }
    .encode()
    .is_err());
    assert_eq!(
        Message::decode(kind::UPDATE_ACK, &[0, 4, 0, 0, 1]).unwrap(),
        Message::UpdateAck {
            offset: 1024,
            status: 1
        }
    );
    assert!(Message::decode(kind::UPDATE_ACK, &[0, 4, 0, 0]).is_err());
    assert!(Message::UpdateEnd.encode().unwrap().is_empty());
    assert_eq!(Message::UpdateEnd.kind(), 0x7B);
    assert_eq!(
        Message::decode(kind::UPDATE_DONE, &[0]).unwrap(),
        Message::UpdateDone { status: 0 }
    );
}

#[test]
fn bluetooth_messages_match_the_node() {
    let set = Message::BluetoothSet { enabled: false };
    assert_eq!(set.kind(), 0x7D);
    assert_eq!(set.encode().unwrap(), [0]);
    assert_eq!(
        Message::BluetoothSet { enabled: true }.encode().unwrap(),
        [1]
    );
    assert_eq!(Message::decode(kind::BLUETOOTH_SET, &[0]).unwrap(), set);
    let state = Message::BluetoothState { enabled: true };
    assert_eq!(state.kind(), 0x7E);
    assert_eq!(state.encode().unwrap(), [1]);
    assert_eq!(Message::decode(kind::BLUETOOTH_STATE, &[1]).unwrap(), state);
    assert_eq!(
        Message::decode(kind::BLUETOOTH_STATE, &[0]).unwrap(),
        Message::BluetoothState { enabled: false }
    );
    assert!(Message::decode(kind::BLUETOOTH_STATE, &[]).is_err());
}

#[test]
fn node_board_matches_the_node() {
    // As firmware/tests/test_tunnel.c encodes it.
    let mut payload = vec![0x01, 7];
    payload.extend_from_slice(b"pico2_w");
    let board = Message::NodeBoard {
        features: NODE_BOARD_UPDATES,
        board: "pico2_w".into(),
        serial: None,
    };
    assert_eq!(board.kind(), 0x25);
    assert_eq!(Message::decode(kind::NODE_BOARD, &payload).unwrap(), board);
    assert_eq!(board.encode().unwrap(), payload);
    assert!(Message::decode(kind::NODE_BOARD, &[0, 6, b'p']).is_err());
    assert!(Message::decode(kind::NODE_BOARD, &[0, 65]).is_err());
    // The serial number (firmware 0.11.26), as test_tunnel.c encodes it.
    let mut payload = vec![0, 12];
    payload.extend_from_slice(b"esp32_atom_u");
    payload.push(16);
    payload.extend_from_slice(b"E53264B708000190");
    let board = Message::NodeBoard {
        features: 0,
        board: "esp32_atom_u".into(),
        serial: Some("E53264B708000190".into()),
    };
    assert_eq!(Message::decode(kind::NODE_BOARD, &payload).unwrap(), board);
    assert_eq!(board.encode().unwrap(), payload);
    // Cut short, too long, or not a plain name: refused.
    assert!(Message::decode(kind::NODE_BOARD, &payload[..payload.len() - 1]).is_err());
    let mut long = payload[..14].to_vec();
    long.push(33);
    long.extend_from_slice(&[b'A'; 33]);
    assert!(Message::decode(kind::NODE_BOARD, &long).is_err());
    let mut odd = payload[..14].to_vec();
    odd.extend_from_slice(&[3, b'.', b'.', b'/']);
    assert!(Message::decode(kind::NODE_BOARD, &odd).is_err());
}

#[test]
fn radio_stats_match_the_node() {
    // The bytes firmware/tests/test_pc_hearing.c expects of the node.
    #[rustfmt::skip]
    let bytes = [
        1, 0xE8, 3, 0x60, 0, 0x30, 0, 3, 0, 2, 0, 0xF4, 1, 3, 0, 1, 0, 1,
        2, 1, 6, 0, 2, 0, 1, 0, 50, 0, 0x2C, 1, 0xFF, 0x01, 0xFE, 0xFF, 0x1F, 0, 0, 0, 0, 0,
    ];
    let message = Message::decode(kind::RADIO_STATS, &bytes).unwrap();
    assert_eq!(message.encode().unwrap(), bytes);
    let Message::RadioStats(stats) = message else {
        panic!("not radio stats")
    };
    assert!(stats.listening);
    assert_eq!(
        (stats.period_ms, stats.adverts, stats.senders),
        (1000, 3, 2)
    );
    assert_eq!((stats.scan_interval, stats.scan_window), (96, 48));
    let link = &stats.links[0];
    assert_eq!((link.dev, link.interval), (2, 6));
    assert_eq!((link.packets_in, link.bytes_out), (2, 300));
    assert_eq!(link.avoided(), Some((9..17).collect()));
    // A device it says more of than the message holds.
    assert!(Message::decode(kind::RADIO_STATS, &bytes[..39]).is_err());
}

#[test]
fn link_quality_matches_the_node() {
    // dev 2, -67 dBm (0xBD).
    let reading = Message::decode(kind::LINK_QUALITY, &[2, 0xBD]).unwrap();
    assert_eq!(reading, Message::LinkQuality { dev: 2, rssi: -67 });
    assert_eq!(reading.kind(), 0x24);
    assert_eq!(reading.encode().unwrap(), [2, 0xBD]);
    assert_eq!(Message::link_quality_dbm(-67), Some(-67));
    // 127: no reading.
    let none = Message::decode(kind::LINK_QUALITY, &[0, 0x7F]).unwrap();
    assert_eq!(none, Message::LinkQuality { dev: 0, rssi: 127 });
    assert_eq!(Message::link_quality_dbm(127), None);
    assert_eq!(Message::link_quality_dbm(-128), Some(-128));
    // Longer is fine (later fields), shorter isn't.
    assert_eq!(
        Message::decode(kind::LINK_QUALITY, &[1, 0xC4, 9]).unwrap(),
        Message::LinkQuality { dev: 1, rssi: -60 }
    );
    assert!(Message::decode(kind::LINK_QUALITY, &[1]).is_err());
}

#[test]
fn wifi_scan_messages_round_trip() {
    let change = Message::WifiChange {
        id: 0x0403_0201,
        test: true,
        ssid: b"New".to_vec(),
        password: WifiPassword::new(b"abcdefgh".to_vec()),
    };
    let payload = change.encode().unwrap();
    assert_eq!(payload, b"\x01\x02\x03\x04\x01\x03New\x08abcdefgh");
    assert_eq!(Message::decode(0x2A, &payload).unwrap(), change);
    assert!(!format!("{change:?}").contains("abcdefgh"));
    assert_eq!(
        Message::decode(0x2B, &[1, 2, 3, 4, 3, 0xFD]).unwrap(),
        Message::WifiChangeState {
            id: 0x0403_0201,
            state: 3,
            why: -3
        }
    );
    assert_eq!(Message::WifiScan.kind(), 0x75);
    assert!(Message::WifiScan.encode().unwrap().is_empty());
    assert_eq!(
        Message::decode(kind::WIFI_SCAN, &[]).unwrap(),
        Message::WifiScan
    );

    let result = Message::WifiScanResult {
        status: 0,
        networks: vec![
            WifiNetwork {
                ssid: "Home".into(),
                rssi: -48,
                secured: true,
                channel: 6,
            },
            WifiNetwork {
                ssid: "Cafe".into(),
                rssi: -71,
                secured: false,
                channel: 11,
            },
        ],
    };
    let payload = result.encode().unwrap();
    assert_eq!(
        payload,
        [0, 2, 0xD0, 1, 6, 4, b'H', b'o', b'm', b'e', 0xB9, 0, 11, 4, b'C', b'a', b'f', b'e']
    );
    assert_eq!(result.kind(), 0x76);
    assert_eq!(
        Message::decode(kind::WIFI_SCAN_RESULT, &payload).unwrap(),
        result
    );
    assert!(Message::decode(kind::WIFI_SCAN_RESULT, &payload[..12]).is_err());
    assert_eq!(
        Message::decode(kind::WIFI_SCAN_RESULT, &[1, 0]).unwrap(),
        Message::WifiScanResult {
            status: 1,
            networks: Vec::new()
        }
    );

    let too_many = Message::WifiScanResult {
        status: 0,
        networks: vec![
            WifiNetwork {
                ssid: "x".into(),
                rssi: -50,
                secured: false,
                channel: 1,
            };
            25
        ],
    };
    assert!(too_many.encode().is_err());
}

const ADDRESS: [u8; 6] = [0x98, 0xB6, 0xE9, 0x01, 0x02, 0x7C];

#[test]
fn scan_messages_match_the_layout() {
    let start = Message::ScanStart { seconds: 20 };
    assert_eq!(start.kind(), 0x30);
    assert_eq!(start.encode().unwrap(), [20]);
    assert_eq!(Message::decode(kind::SCAN_START, &[20]).unwrap(), start);
    assert_eq!(Message::ScanStop.kind(), 0x31);
    assert!(Message::ScanStop.encode().unwrap().is_empty());

    // Classic, public, -60 dBm, class 0x002508 (gamepad), no appearance,
    // flags 0b10 (pairing mode), name "Pro".
    let payload = [
        1, 0, 0x98, 0xB6, 0xE9, 0x01, 0x02, 0x7C, 0xC4, 0x08, 0x25, 0x00, 0x00, 0x00, 0x02, 3,
        b'P', b'r', b'o',
    ];
    let result = Message::decode(kind::SCAN_RESULT, &payload).unwrap();
    assert_eq!(
        result,
        Message::ScanResult(ScanResult {
            transport: Transport::Classic,
            address_type: 0,
            address: ADDRESS,
            rssi: -60,
            class_of_device: 0x00_2508,
            appearance: 0,
            flags: 2,
            name: "Pro".into(),
        })
    );
    assert_eq!(result.kind(), 0x32);
    assert_eq!(result.encode().unwrap(), payload);
    // LE with an appearance (0x03C4 gamepad), no name yet.
    let le = [2, 1, 1, 2, 3, 4, 5, 6, 0xB0, 0, 0, 0, 0xC4, 0x03, 0x03, 0];
    let Message::ScanResult(le) = Message::decode(kind::SCAN_RESULT, &le).unwrap() else {
        panic!("not a scan result");
    };
    assert_eq!(
        (
            le.transport,
            le.address_type,
            le.rssi,
            le.appearance,
            le.flags
        ),
        (Transport::Le, 1, -80, 0x03C4, 3)
    );
    assert!(le.name.is_empty());
    assert!(
        Message::decode(kind::SCAN_RESULT, &payload[..18]).is_err(),
        "name cut short"
    );
    assert!(Message::decode(kind::SCAN_RESULT, &payload[..14]).is_err());

    assert_eq!(
        Message::decode(kind::SCAN_DONE, &[3]).unwrap(),
        Message::ScanDone { status: 3 }
    );
    assert!(Message::decode(kind::SCAN_DONE, &[]).is_err());
}

#[test]
fn pairing_messages_match_the_layout() {
    let pair = Message::Pair {
        transport: Transport::Le,
        address_type: 1,
        address: ADDRESS,
        audio: false,
    };
    assert_eq!(pair.kind(), 0x34);
    let payload = pair.encode().unwrap();
    assert_eq!(payload, [2, 1, 0x98, 0xB6, 0xE9, 0x01, 0x02, 0x7C]);
    assert_eq!(Message::decode(kind::PAIR, &payload).unwrap(), pair);

    let mut progress = ADDRESS.to_vec();
    progress.push(3);
    assert_eq!(
        Message::decode(kind::PAIR_PROGRESS, &progress).unwrap(),
        Message::PairProgress {
            address: ADDRESS,
            step: 3
        }
    );
    // Kind 2 (confirm), passkey 123456 = 0x0001E240.
    let mut prompt = ADDRESS.to_vec();
    prompt.extend_from_slice(&[2, 0x40, 0xE2, 0x01, 0x00]);
    let decoded = Message::decode(kind::PAIR_PROMPT, &prompt).unwrap();
    assert_eq!(
        decoded,
        Message::PairPrompt {
            address: ADDRESS,
            kind: 2,
            passkey: 123_456
        }
    );
    assert_eq!(decoded.encode().unwrap(), prompt);
    assert!(Message::decode(kind::PAIR_PROMPT, &prompt[..10]).is_err());

    let input = Message::PairInput {
        address: ADDRESS,
        kind: 3,
        passkey: 999_999,
    };
    assert_eq!(input.kind(), 0x37);
    let mut expected = ADDRESS.to_vec();
    expected.extend_from_slice(&[3, 0x3F, 0x42, 0x0F, 0x00]);
    assert_eq!(input.encode().unwrap(), expected);

    let mut result = ADDRESS.to_vec();
    result.push(0);
    assert_eq!(
        Message::decode(kind::PAIR_RESULT, &result).unwrap(),
        Message::PairResult {
            address: ADDRESS,
            status: 0
        }
    );
    assert!(Message::decode(kind::PAIR_RESULT, &ADDRESS).is_err());
}

#[test]
fn bond_messages_match_the_layout_and_hide_keys() {
    let delete = Message::BondDelete { address: ADDRESS };
    assert_eq!(delete.kind(), 0x39);
    assert_eq!(delete.encode().unwrap(), ADDRESS);
    let mut deleted = ADDRESS.to_vec();
    deleted.push(1);
    assert_eq!(
        Message::decode(kind::BOND_DELETED, &deleted).unwrap(),
        Message::BondDeleted {
            address: ADDRESS,
            status: 1
        }
    );
    assert_eq!(Message::BondsGet.kind(), 0x3B);
    assert!(Message::BondsGet.encode().unwrap().is_empty());
    assert_eq!(
        Message::decode(kind::BONDS_END, &[4]).unwrap(),
        Message::BondsEnd { count: 4 }
    );
    let mut pushed = ADDRESS.to_vec();
    pushed.push(2);
    assert_eq!(
        Message::decode(kind::BOND_PUSHED, &pushed).unwrap(),
        Message::BondPushed {
            address: ADDRESS,
            status: 2
        }
    );

    // A Classic record: prefix, then key type and a 16-byte link key.
    let mut bytes = vec![1, 0];
    bytes.extend_from_slice(&ADDRESS);
    bytes.push(4);
    bytes.extend_from_slice(&[0x5A; 16]);
    let Message::BondRecord(record) = Message::decode(kind::BOND_RECORD, &bytes).unwrap() else {
        panic!("not a bond record");
    };
    assert_eq!(record.transport(), Transport::Classic);
    assert_eq!(record.address_type(), 0);
    assert_eq!(record.address(), ADDRESS);
    assert_eq!(record.as_bytes(), bytes.as_slice());
    let debug = format!("{:?}", Message::BondRecord(record.clone()));
    assert!(debug.contains("98:B6:E9:01:02:7C"), "{debug}");
    assert!(
        !debug.contains("90") && !debug.contains("5A"),
        "no key in Debug: {debug}"
    );
    let push = Message::BondPush(record);
    assert_eq!(push.kind(), 0x3E);
    assert_eq!(push.encode().unwrap(), bytes);
    assert_eq!(Message::decode(kind::BOND_PUSH, &bytes).unwrap(), push);

    // Just the prefix, or nothing, is too short; over 256 bytes isn't kept.
    assert!(matches!(
        Message::decode(kind::BOND_RECORD, &bytes[..8]),
        Err(MessageError::TooShort { .. })
    ));
    assert!(matches!(
        Message::decode(kind::BOND_RECORD, &[0; 257]),
        Err(MessageError::Malformed { .. })
    ));
    assert!(Message::decode(kind::BOND_RECORD, &[0; 256]).is_ok());
    assert!(BondRecord::new(vec![1; 8]).is_none());
}

#[test]
fn room_messages_match_the_layout() {
    let messages = [
        (Message::Arbitration { mode: 1 }, vec![1]),
        (
            Message::AdvSeen {
                address_type: 1,
                address: ADDRESS,
                rssi: -58,
                kind: 2,
                flags: 1,
            },
            [&[1][..], &ADDRESS, &[0xC6, 2, 1]].concat(),
        ),
        (
            Message::Connect {
                address_type: 0,
                address: ADDRESS,
            },
            [&[0][..], &ADDRESS].concat(),
        ),
        (
            Message::ConnectFailed {
                address_type: 0,
                address: ADDRESS,
                status: 5,
            },
            [&[0][..], &ADDRESS, &[5]].concat(),
        ),
        (
            Message::LinkWeak {
                transport: Transport::Classic,
                address: ADDRESS,
                rssi: -88,
                seconds: 10,
            },
            [&[1][..], &ADDRESS, &[0xA8, 10]].concat(),
        ),
        (
            Message::Handoff {
                transport: Transport::Le,
                address: ADDRESS,
                rssi: -82,
                seconds: 30,
            },
            [&[2][..], &ADDRESS, &[0xAE, 30]].concat(),
        ),
    ];
    for (kind, (message, payload)) in (0x40..).zip(messages) {
        assert_eq!(message.kind(), kind);
        assert_eq!(message.encode().unwrap(), payload, "{message:?}");
        assert_eq!(Message::decode(kind, &payload).unwrap(), message);
        assert!(Message::decode(kind, &payload[..payload.len() - 1]).is_err());
    }
}

#[test]
fn identity_messages_match_the_layout_and_hide_keys() {
    let report = Message::Identity(NodeIdentity {
        active: ADDRESS,
        factory: [1, 2, 3, 4, 5, 6],
        flags: 3,
        bonds: 7,
    });
    let payload = report.encode().unwrap();
    assert_eq!(payload.len(), 14);
    assert_eq!(Message::decode(kind::IDENTITY, &payload).unwrap(), report);
    assert!(Message::decode(kind::IDENTITY, &payload[..13]).is_err());
    assert_eq!(Message::IdentityGet.kind(), 0x47);
    assert!(Message::IdentityGet.encode().unwrap().is_empty());

    let mut bytes = ADDRESS.to_vec();
    bytes.extend_from_slice(&[0x5A; 32]);
    let Message::IdentityRecord(Some(identity)) =
        Message::decode(kind::IDENTITY_RECORD, &bytes).unwrap()
    else {
        panic!("not an identity record");
    };
    assert_eq!(identity.address(), ADDRESS);
    assert_eq!(identity.as_bytes().as_slice(), bytes.as_slice());
    for shown in [
        format!("{identity:?}"),
        format!("{:?}", Message::IdentityPush(identity.clone())),
        format!("{:?}", Message::IdentityRecord(Some(identity.clone()))),
    ] {
        assert!(shown.contains("98:B6:E9:01:02:7C"), "{shown}");
        assert!(
            !shown.contains("5A") && !shown.contains("90"),
            "no key: {shown}"
        );
    }
    let push = Message::IdentityPush(identity);
    assert_eq!(push.kind(), 0x49);
    assert_eq!(push.encode().unwrap(), bytes);
    assert_eq!(Message::decode(kind::IDENTITY_PUSH, &bytes).unwrap(), push);

    // Empty: keys not ready (a record only). Short or all-zero: refused.
    assert_eq!(
        Message::decode(kind::IDENTITY_RECORD, &[]).unwrap(),
        Message::IdentityRecord(None)
    );
    assert!(Message::IdentityRecord(None).encode().unwrap().is_empty());
    assert!(Message::decode(kind::IDENTITY_PUSH, &[]).is_err());
    assert!(Message::decode(kind::IDENTITY_RECORD, &bytes[..37]).is_err());
    assert!(matches!(
        Message::decode(kind::IDENTITY_RECORD, &[0; 38]),
        Err(MessageError::Malformed { .. })
    ));
    // Longer (a later firmware's): the first 38 bytes.
    let mut longer = bytes.clone();
    longer.push(9);
    assert!(matches!(
        Message::decode(kind::IDENTITY_RECORD, &longer).unwrap(),
        Message::IdentityRecord(Some(i)) if i.as_bytes().as_slice() == bytes.as_slice()
    ));
    assert_eq!(
        Message::decode(kind::IDENTITY_PUSHED, &[3]).unwrap(),
        Message::IdentityPushed { status: 3 }
    );
}

#[test]
fn dev_drop_messages_match_the_layout() {
    let drop = Message::DevDrop { address: ADDRESS };
    assert_eq!(drop.kind(), 0x4B);
    assert_eq!(drop.encode().unwrap(), ADDRESS);
    assert_eq!(Message::decode(kind::DEV_DROP, &ADDRESS).unwrap(), drop);
    assert!(Message::decode(kind::DEV_DROP, &ADDRESS[..5]).is_err());
    let dropped = Message::DevDropped {
        address: ADDRESS,
        status: 1,
    };
    let payload = [&ADDRESS[..], &[1]].concat();
    assert_eq!(dropped.kind(), 0x4C);
    assert_eq!(dropped.encode().unwrap(), payload);
    assert_eq!(
        Message::decode(kind::DEV_DROPPED, &payload).unwrap(),
        dropped
    );
    assert!(Message::decode(kind::DEV_DROPPED, &ADDRESS).is_err());
}

#[test]
fn unknown_device_messages_match_the_layout() {
    let device = Message::UnknownDevice(UnknownDevice {
        transport: Transport::Classic,
        address_type: 0,
        address: ADDRESS,
        class_of_device: 0x0000_2508,
        appearance: 0,
        seconds: 20,
        name: "Pad".into(),
    });
    let payload = [
        &[1, 0][..],
        &ADDRESS[..],
        &[0x08, 0x25, 0x00, 0, 0, 20, 3],
        b"Pad",
    ]
    .concat();
    assert_eq!(device.kind(), 0x4D);
    assert_eq!(device.encode().unwrap(), payload);
    assert_eq!(
        Message::decode(kind::UNKNOWN_DEVICE, &payload).unwrap(),
        device
    );
    // The name cut short, or no room for its length.
    assert!(Message::decode(kind::UNKNOWN_DEVICE, &payload[..payload.len() - 1]).is_err());
    assert!(Message::decode(kind::UNKNOWN_DEVICE, &payload[..14]).is_err());
    let answer = Message::UnknownAnswer {
        address: ADDRESS,
        allow: true,
    };
    let payload = [&ADDRESS[..], &[1]].concat();
    assert_eq!(answer.kind(), 0x4E);
    assert_eq!(answer.encode().unwrap(), payload);
    assert_eq!(
        Message::decode(kind::UNKNOWN_ANSWER, &payload).unwrap(),
        answer
    );
    assert_eq!(
        Message::UnknownAnswer {
            address: ADDRESS,
            allow: false
        }
        .encode()
        .unwrap()[6],
        0
    );
    assert!(Message::decode(kind::UNKNOWN_ANSWER, &ADDRESS).is_err());
    let bad = [&ADDRESS[..], &[2]].concat();
    assert!(matches!(
        Message::decode(kind::UNKNOWN_ANSWER, &bad),
        Err(MessageError::Malformed { .. })
    ));
}

#[test]
fn node_settings_match_the_layout() {
    // Most devices 4, light on, transmit power -4 dBm.
    let payload = [0x01, 1, 4, 0x02, 1, 1, 0x03, 1, 0xFC];
    let decoded = Message::decode(kind::NODE_SETTINGS, &payload).unwrap();
    assert_eq!(
        decoded,
        Message::NodeSettings(vec![
            NodeSetting::byte(setting::MAX_DEVICES, 4),
            NodeSetting::byte(setting::STATUS_LIGHT, 1),
            NodeSetting::byte(setting::TX_POWER, 0xFC),
        ])
    );
    assert_eq!(decoded.kind(), 0x7F);
    assert_eq!(decoded.encode().unwrap(), payload);
    // Actions: identify 5 s; restart has no value.
    let actions = Message::NodeSettings(vec![
        NodeSetting::byte(setting::IDENTIFY, 5),
        NodeSetting {
            key: setting::RESTART,
            value: Vec::new(),
        },
    ]);
    assert_eq!(actions.encode().unwrap(), [0x80, 1, 5, 0x81, 0]);
    assert_eq!(
        Message::decode(kind::NODE_SETTINGS, &[]).unwrap(),
        Message::NodeSettings(Vec::new())
    );
    assert!(Message::decode(kind::NODE_SETTINGS, &[0x01, 2, 4]).is_err());
    assert!(Message::decode(kind::NODE_SETTINGS, &[0x01]).is_err());
}

#[test]
fn room_names_fit_the_node() {
    // Status page off, room "Hall": key, length, bytes.
    let message = Message::NodeSettings(vec![
        NodeSetting::byte(setting::STATUS_PAGE, 0),
        NodeSetting::room_name("Hall"),
    ]);
    assert_eq!(
        message.encode().unwrap(),
        [0x0C, 1, 0, 0x0D, 4, b'H', b'a', b'l', b'l']
    );
    // No name: an empty value (the node's page says "Blueteeth node …").
    assert_eq!(
        Message::NodeSettings(vec![NodeSetting::room_name("")])
            .encode()
            .unwrap(),
        [0x0D, 0]
    );
    // 32 bytes fit as they are; longer is cut at 32.
    let exact = "a".repeat(MAX_ROOM_NAME);
    assert_eq!(NodeSetting::room_name(&exact).value, exact.as_bytes());
    let long = "b".repeat(40);
    assert_eq!(NodeSetting::room_name(&long).value.len(), MAX_ROOM_NAME);
    // A cut never splits a character: "é" is 2 bytes, so 31 a's and an
    // "é" (33 bytes) keep only the a's.
    let accented = format!("{}é", "a".repeat(31));
    let value = NodeSetting::room_name(&accented).value;
    assert_eq!(value, "a".repeat(31).as_bytes());
    // 8 four-byte characters are 32 bytes; a ninth is dropped whole.
    let wide = "\u{1F3E0}".repeat(9);
    let value = NodeSetting::room_name(&wide).value;
    assert_eq!(value.len(), 32);
    assert_eq!(std::str::from_utf8(&value).unwrap(), "\u{1F3E0}".repeat(8));
    // A space the cut leaves at the end goes; NULs never reach the node.
    let spaced = format!("{} Room", "c".repeat(31));
    assert_eq!(
        NodeSetting::room_name(&spaced).value,
        "c".repeat(31).as_bytes()
    );
    assert_eq!(NodeSetting::room_name("Ki\0tchen").value, b"Kitchen");
}

fn sample_slots() -> [SlotInfo; SLOT_COUNT] {
    let mut slots = [SlotInfo::EMPTY; SLOT_COUNT];
    slots[0] = SlotInfo {
        state: 1,
        counter: 0x0102_0304,
        changed_by: SLOT_USB,
        link_fingerprint: [1, 2, 3, 4, 5, 6, 7, 8],
        signing_fingerprint: [9, 10, 11, 12, 13, 14, 15, 16],
    };
    slots[5] = SlotInfo {
        state: 2,
        counter: 7,
        changed_by: 0,
        link_fingerprint: [0xA1; 8],
        signing_fingerprint: [0; 8],
    };
    slots
}

#[test]
fn slot_messages_round_trip() {
    let get = Message::SlotsGet;
    assert_eq!(get.kind(), 0x90);
    assert!(get.encode().unwrap().is_empty());
    assert_eq!(Message::decode(kind::SLOTS_GET, &[]).unwrap(), get);

    let slots = Message::Slots {
        link_slot: 3,
        slots: Box::new(sample_slots()),
    };
    assert_eq!(slots.kind(), 0x91);
    let payload = slots.encode().unwrap();
    assert_eq!(payload.len(), 177);
    assert_eq!(Message::decode(kind::SLOTS, &payload).unwrap(), slots);

    let set = Message::SlotSet {
        slot: 2,
        keys: Box::new(SlotKeys::new([0x31; 32], [0x44; 65])),
    };
    assert_eq!(set.kind(), 0x92);
    let payload = set.encode().unwrap();
    assert_eq!(payload.len(), 98);
    assert_eq!(payload[0], 2);
    assert!(payload[1..33].iter().all(|b| *b == 0x31));
    assert!(payload[33..].iter().all(|b| *b == 0x44));
    assert_eq!(Message::decode(kind::SLOT_SET, &payload).unwrap(), set);
    assert!(Message::decode(kind::SLOT_SET, &payload[..97]).is_err());

    let disable = Message::SlotDisable { slot: 6 };
    assert_eq!(disable.kind(), 0x93);
    assert_eq!(disable.encode().unwrap(), [6]);
    assert_eq!(Message::decode(kind::SLOT_DISABLE, &[6]).unwrap(), disable);
    assert!(Message::decode(kind::SLOT_DISABLE, &[]).is_err());

    let result = Message::SlotResult {
        slot: 4,
        status: 3,
        counter: 0x0A0B_0C0D,
    };
    assert_eq!(result.kind(), 0x94);
    assert_eq!(result.encode().unwrap(), [4, 3, 0x0D, 0x0C, 0x0B, 0x0A]);
    assert_eq!(
        Message::decode(kind::SLOT_RESULT, &[4, 3, 0x0D, 0x0C, 0x0B, 0x0A]).unwrap(),
        result
    );
    assert!(Message::decode(kind::SLOT_RESULT, &[4, 3, 0, 0, 0]).is_err());
}

#[test]
fn slots_entry_layout_and_lengths() {
    let slots = Message::Slots {
        link_slot: SLOT_USB,
        slots: Box::new(sample_slots()),
    };
    let payload = slots.encode().unwrap();
    assert_eq!(payload[0], 0xFE);
    assert_eq!(
        &payload[1..23],
        &[1, 0x04, 0x03, 0x02, 0x01, 0xFE, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]
    );
    // Entry 5 starts at 1 + 5 * 22.
    assert_eq!(&payload[111..117], &[2, 7, 0, 0, 0, 0]);

    assert!(Message::decode(kind::SLOTS, &payload[..176]).is_err());
    let mut longer = payload.clone();
    longer.extend_from_slice(&[0xEE; 3]);
    assert_eq!(Message::decode(kind::SLOTS, &longer).unwrap(), slots);
}

#[test]
fn slot_set_debug_hides_keys() {
    let set = Message::SlotSet {
        slot: 1,
        keys: Box::new(SlotKeys::new([0xC7; 32], [0xD9; 65])),
    };
    for shown in [
        format!("{set:?}"),
        format!("{:?}", SlotKeys::new([0xC7; 32], [0xD9; 65])),
    ] {
        assert!(
            !shown.contains("199")
                && !shown.contains("217")
                && !shown.contains("C7")
                && !shown.contains("D9")
                && !shown.contains("c7")
                && !shown.contains("d9"),
            "no key in Debug: {shown}"
        );
    }
}

#[test]
fn share_parts_round_trip_and_hide_their_body() {
    for kind in [
        kind::SHARE_DIGEST,
        kind::SHARE_INDEX,
        kind::SHARE_FETCH,
        kind::SHARE_CHANGES,
    ] {
        let part = Message::Share {
            kind,
            version: 1,
            more: true,
            body: ShareBody(b"secret-pairing".to_vec()),
        };
        assert_eq!(part.kind(), kind);
        let payload = part.encode().unwrap();
        assert_eq!(&payload[..2], &[1, 1]);
        assert_eq!(&payload[2..], b"secret-pairing");
        assert_eq!(Message::decode(kind, &payload).unwrap(), part);
        assert!(!format!("{part:?}").contains("secret"), "{part:?}");
    }
    assert!(Message::decode(kind::SHARE_DIGEST, &[1]).is_err());
    let cluster = Message::Cluster {
        version: 1,
        more: true,
        body: ShareBody(br#"{"t":"x"}"#.to_vec()),
    };
    let bytes = cluster.encode().unwrap();
    assert_eq!(Message::decode(kind::CLUSTER, &bytes).unwrap(), cluster);
    assert!(Message::decode(kind::CLUSTER, &[1]).is_err());
    let last = Message::decode(kind::SHARE_CHANGES, &[1, 0]).unwrap();
    assert!(matches!(last, Message::Share { more: false, ref body, .. } if body.0.is_empty()));
}
