//! The tunnel codec against the shared vectors in `protocol/vectors.txt`
//! (protocol/tunnel.md §6). The firmware's C codec is tested against the
//! same file.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests fail loudly by design

use blueteeth_core::tunnel::frame::{Frame, Reader};
use blueteeth_core::tunnel::message::{
    light, setting, DevConnected, HandoffOverride, Hello, IdSource, Message, MicState,
    NodeIdentity, NodeSetting, PadIdentity, PadLink, PadSet, ReplyStatus, ScanResult, Transport,
    TvSet, TvState, UnknownDevice, Watched, MAX_HANDOFF_OVERRIDES, PAD_ANSWER,
};

const VECTORS: &str = include_str!("../../../protocol/vectors.txt");

struct VectorFrame {
    name: String,
    frame: Frame,
    bytes: Vec<u8>,
}

struct VectorStream {
    name: String,
    input: Vec<u8>,
    expected: Vec<String>,
}

fn hex(text: &str) -> Vec<u8> {
    if text == "-" {
        return Vec::new();
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex in vectors"))
        .collect()
}

fn load() -> (Vec<VectorFrame>, Vec<VectorStream>) {
    let mut frames = Vec::new();
    let mut streams = Vec::new();
    for line in VECTORS.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        match fields.as_slice() {
            ["frame", name, kind, seq, timestamp, payload, bytes] => frames.push(VectorFrame {
                name: (*name).to_owned(),
                frame: Frame {
                    kind: kind.parse().unwrap(),
                    flags: 0,
                    seq: seq.parse().unwrap(),
                    timestamp: timestamp.parse().unwrap(),
                    payload: hex(payload),
                },
                bytes: hex(bytes),
            }),
            ["stream", name, input, expected] => streams.push(VectorStream {
                name: (*name).to_owned(),
                input: hex(input),
                expected: if *expected == "-" {
                    Vec::new()
                } else {
                    expected.split(',').map(str::to_owned).collect()
                },
            }),
            _ => {} // comments and blank lines
        }
    }
    assert!(frames.len() >= 12 && streams.len() >= 7, "vectors missing");
    (frames, streams)
}

fn named<'a>(frames: &'a [VectorFrame], name: &str) -> &'a VectorFrame {
    frames.iter().find(|f| f.name == name).expect("named frame")
}

/// Reads `input` in chunks of `step` bytes with a fresh reader.
fn read(input: &[u8], step: usize) -> Vec<Frame> {
    let mut reader = Reader::new();
    let mut found = Vec::new();
    for chunk in input.chunks(step) {
        reader.push(chunk);
        while let Some(frame) = reader.next_frame() {
            found.push(frame);
        }
    }
    found
}

#[test]
fn frames_encode_to_the_vectors() {
    let (frames, _) = load();
    for f in &frames {
        assert_eq!(f.frame.encode().unwrap(), f.bytes, "frame {}", f.name);
    }
}

#[test]
fn frames_decode_whole_and_byte_by_byte() {
    let (frames, _) = load();
    for f in &frames {
        for step in [1, f.bytes.len()] {
            assert_eq!(
                read(&f.bytes, step),
                std::slice::from_ref(&f.frame),
                "frame {} step {step}",
                f.name
            );
        }
    }
}

#[test]
fn streams_give_the_expected_frames() {
    let (frames, streams) = load();
    for s in &streams {
        let expected: Vec<Frame> = s
            .expected
            .iter()
            .map(|name| named(&frames, name).frame.clone())
            .collect();
        for step in [1, 7, 64, s.input.len().max(1)] {
            assert_eq!(
                read(&s.input, step),
                expected,
                "stream {} step {step}",
                s.name
            );
        }
    }
}

#[test]
fn every_message_vector_round_trips() {
    let (frames, _) = load();
    for f in frames.iter().filter(|f| f.name != "max") {
        let message = Message::decode(f.frame.kind, &f.frame.payload).unwrap();
        assert_eq!(message.kind(), f.frame.kind, "{}", f.name);
        assert_eq!(message.encode().unwrap(), f.frame.payload, "{}", f.name);
    }
}

#[test]
fn messages_decode_to_the_documented_fields() {
    let (frames, _) = load();
    let decode = |name: &str| {
        let f = named(&frames, name);
        Message::decode(f.frame.kind, &f.frame.payload).unwrap()
    };
    assert_eq!(
        decode("hello"),
        Message::Hello(Hello {
            protocol_version: 1,
            firmware: [0, 4, 0],
            max_devices: 5,
            max_payload: 2048,
        })
    );
    assert_eq!(decode("sync"), Message::Sync);
    assert_eq!(
        decode("dev_connected"),
        Message::DevConnected(DevConnected {
            dev: 1,
            transport: Transport::Le,
            address_type: 0,
            address: [0x3C, 0xFA, 0x06, 0x00, 0x00, 0xC2],
            id_source: IdSource::BluetoothSig,
            vendor_id: 0x045E,
            product_id: 0x0B13,
            version: 0x0509,
            name: "Xbox Wireless Controller".to_owned(),
            descriptor: vec![0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0xC0],
        })
    );
    assert_eq!(
        decode("input"),
        Message::InputReport {
            dev: 0,
            report: vec![0x01, 0x80, 0x80, 0x7F, 0x7F, 0, 0, 0],
        }
    );
    assert_eq!(
        decode("dev_disconnected"),
        Message::DevDisconnected {
            dev: 1,
            reason: 0x13
        }
    );
    assert_eq!(
        decode("output"),
        Message::OutputReport {
            dev: 1,
            report_type: 2,
            report: vec![1, 2],
        }
    );
    assert_eq!(
        decode("get_report"),
        Message::GetReport {
            dev: 0,
            report_type: 3,
            report_id: 5,
            request: 0x1234,
        }
    );
    assert_eq!(
        decode("report_reply"),
        Message::ReportReply {
            dev: 0,
            request: 0x1234,
            status: ReplyStatus::Ok,
            report_type: 3,
            report: vec![5, 1, 2],
        }
    );
    assert_eq!(
        decode("report_reply_busy"),
        Message::ReportReply {
            dev: 2,
            request: 7,
            status: ReplyStatus::Busy,
            report_type: 3,
            report: vec![],
        }
    );
    assert_eq!(decode("ping"), Message::Ping { cookie: 1 });
    assert_eq!(
        decode("pong"),
        Message::Pong {
            cookie: 0xDEAD_BEEF,
            ping_time: 123_456,
        }
    );
    assert_eq!(
        decode("log"),
        Message::Log {
            level: 3,
            text: "node ready".to_owned(),
        }
    );
    assert_eq!(
        decode("error"),
        Message::Error {
            code: 1,
            frame_type: 0x7F,
            frame_seq: 7,
        }
    );
    assert_eq!(
        decode("unknown"),
        Message::Unknown {
            kind: 0x99,
            payload: b"ab".to_vec(),
        }
    );
}

#[test]
fn short_payloads_are_refused_and_long_ones_accepted() {
    use blueteeth_core::tunnel::message::{kind, MessageError};
    let short = |k: u8, n: usize| Message::decode(k, &vec![0; n]);
    assert_eq!(
        short(kind::HELLO, 7),
        Err(MessageError::TooShort {
            kind: kind::HELLO,
            got: 7
        })
    );
    assert!(short(kind::INPUT_REPORT, 1).is_err()); // no report byte
    assert!(short(kind::OUTPUT_REPORT, 2).is_err());
    assert!(short(kind::PONG, 7).is_err());
    assert!(short(kind::DEV_CONNECTED, 18).is_err());
    // Later versions may add fields at the end.
    assert_eq!(short(kind::PING, 9), Ok(Message::Ping { cookie: 0 }));
}

#[test]
fn encode_enforces_the_limits() {
    let dev = |name: &str, descriptor: Vec<u8>| {
        Message::DevConnected(DevConnected {
            dev: 0,
            transport: Transport::Classic,
            address_type: 0,
            address: [0; 6],
            id_source: IdSource::Unknown,
            vendor_id: 0,
            product_id: 0,
            version: 0,
            name: name.to_owned(),
            descriptor,
        })
    };
    assert!(dev(&"n".repeat(65), vec![1]).encode().is_err());
    assert!(dev("ok", Vec::new()).encode().is_err());
    assert_eq!(dev("", vec![0; 2048 - 19]).encode().unwrap().len(), 2048);
    assert!(dev("", vec![0; 2048 - 18]).encode().is_err());
    let log = |n: usize| {
        Message::Log {
            level: 1,
            text: "x".repeat(n),
        }
        .encode()
    };
    assert!(log(200).is_ok() && log(201).is_err());
}

/// The pairing and node-settings vectors (§12, §13), from the firmware's codec.
#[test]
fn pairing_vectors_decode_to_the_documented_fields() {
    let (frames, _) = load();
    let decode = |name: &str| {
        let f = named(&frames, name);
        Message::decode(f.frame.kind, &f.frame.payload).unwrap()
    };
    let Message::BondRecord(le) = decode("bond_record_le") else {
        panic!("bond_record_le isn't a BOND_RECORD");
    };
    assert_eq!(le.len(), 54);
    assert_eq!(le.transport(), Transport::Le);
    assert_eq!(le.address_type(), 1);
    assert_eq!(le.address(), [0xC0, 0x11, 0x22, 0x33, 0x44, 0x55]);
    let shown = format!("{le:?}");
    assert!(
        shown.contains("C0:11:22:33:44:55") && !shown.contains("0102"),
        "{shown}"
    );
    let Message::BondRecord(classic) = decode("bond_record_classic") else {
        panic!("bond_record_classic isn't a BOND_RECORD");
    };
    assert_eq!(classic.len(), 25);
    assert_eq!(classic.transport(), Transport::Classic);
    assert_eq!(classic.address_type(), 0);
    assert_eq!(classic.address(), [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1]);
    // The same bytes go back to a node as BOND_PUSH.
    let push = Message::BondPush(classic.clone());
    assert_eq!(
        push.encode().unwrap(),
        named(&frames, "bond_record_classic").frame.payload
    );

    assert_eq!(
        decode("scan_result"),
        Message::ScanResult(ScanResult {
            transport: Transport::Le,
            address_type: 0,
            address: [0x3C, 0xFA, 0x06, 0x00, 0x00, 0xC2],
            rssi: -60,
            class_of_device: 0,
            appearance: 0x03C4,
            flags: 2,
            name: "Xbox".to_owned(),
        })
    );
    assert_eq!(
        decode("scan_result_classic"),
        Message::ScanResult(ScanResult {
            transport: Transport::Classic,
            address_type: 0,
            address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1],
            rssi: 127,
            class_of_device: 0x00_2508,
            appearance: 0,
            flags: 3,
            name: String::new(),
        })
    );
    assert_eq!(
        decode("pair_prompt"),
        Message::PairPrompt {
            address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1],
            kind: 2,
            passkey: 123_456,
        }
    );
    assert_eq!(
        decode("node_settings"),
        Message::NodeSettings(vec![
            NodeSetting::byte(setting::MAX_DEVICES, 4),
            NodeSetting::byte(setting::STATUS_LIGHT, 1),
        ])
    );
}

/// The shared-identity vectors (§15), from the firmware's codec.
#[test]
fn identity_vectors_decode_to_the_documented_fields() {
    let (frames, _) = load();
    let decode = |name: &str| {
        let f = named(&frames, name);
        Message::decode(f.frame.kind, &f.frame.payload).unwrap()
    };
    assert_eq!(
        decode("identity"),
        Message::Identity(NodeIdentity {
            active: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1],
            factory: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA9],
            flags: 3,
            bonds: 4,
        })
    );
    assert_eq!(decode("identity_get"), Message::IdentityGet);
    let Message::IdentityRecord(Some(record)) = decode("identity_record") else {
        panic!("identity_record isn't a record with keys");
    };
    assert_eq!(record.address(), [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1]);
    let keys: Vec<u8> = (0..32).collect();
    assert_eq!(&record.as_bytes()[6..], keys.as_slice());
    assert!(!format!("{record:?}").contains("0102"));
    let push = decode("identity_push");
    assert_eq!(push, Message::IdentityPush(record));
    assert_eq!(
        push.encode().unwrap(),
        named(&frames, "identity_push").frame.payload
    );
    assert_eq!(
        decode("identity_pushed"),
        Message::IdentityPushed { status: 1 }
    );
}

/// The sound vectors (§25): the firmware's tests have the same values.
#[test]
fn sound_vectors_decode_to_the_documented_fields() {
    let (frames, _) = load();
    let decode = |name: &str| {
        let f = named(&frames, name);
        Message::decode(f.frame.kind, &f.frame.payload).unwrap()
    };
    assert!(matches!(
        decode("pair_audio"),
        Message::Pair { audio: true, .. }
    ));
    let Message::AudioFormat(format) = decode("audio_format") else {
        panic!("another message");
    };
    assert_eq!((format.rate, format.max_payload), (48000, 1005));
    assert_eq!((format.bitpool_max, format.volume), (53, Some(90)));
    assert_eq!(
        decode("audio_play"),
        Message::AudioPlay {
            dev: 2,
            playing: true,
            keep_ms: 60
        }
    );
    let Message::AudioData { number, frames, .. } = decode("audio_data") else {
        panic!("another message");
    };
    assert_eq!((number, frames), (0x0102, 2));
    let Message::AudioStatus(status) = decode("audio_status") else {
        panic!("another message");
    };
    assert_eq!((status.waiting_ms, status.missing), (58, 1));
    assert_eq!((status.late, status.empty), (2, 3));
    let address = [0x28, 0xCD, 0xC1, 0, 0, 0xB1];
    assert_eq!(decode("audio_call"), Message::AudioCall { address });
    let second = [0x28, 0xCD, 0xC1, 0, 0, 0xB2];
    let watch = vec![
        Watched::new(address, "WH-1000XM5"),
        Watched::new(second, ""),
    ];
    assert_eq!(decode("audio_watch"), Message::AudioWatch(watch));
    let (rssi, taken) = (-61, true);
    let heard = Message::AudioHeard {
        address,
        rssi,
        taken,
    };
    assert_eq!(decode("audio_heard"), heard);
    let state = MicState::Refused(3);
    assert_eq!(decode("audio_mic"), Message::AudioMic { dev: 2, state });
    let Message::AudioVoice {
        number,
        damaged,
        data,
        ..
    } = decode("audio_voice")
    else {
        panic!("another message");
    };
    assert_eq!((number, damaged, data[2]), (0x0102, true, 0xAD));
    let uneven = [2, 2, 1, 2, 0x9C, 0xBD, 0x35];
    assert!(Message::decode(0xC2, &uneven).is_err());

    let Message::TvSet(TvSet::Pair { seconds, name }) = decode("tv_set_pair") else {
        panic!("another message");
    };
    assert_eq!((seconds, name.as_str()), (120, "Den"));
    assert_eq!(decode("tv_set_forget"), Message::TvSet(TvSet::Forget));
    let Message::TvInput { report: 1, data } = decode("tv_input") else {
        panic!("another message");
    };
    assert_eq!(data[2], 0x52);
    let state = TvState::Ready;
    assert_eq!(decode("tv_status"), Message::TvStatus { state, leds: 2 });
    for wrong in [&[1, 0][..], &[9, 0, 0, 0, 0, 0, 0, 0, 0]] {
        assert!(Message::decode(0xC9, wrong).is_err());
    }

    let set = |set| Message::PadSet(set);
    assert_eq!(decode("pad_set_pair"), set(PadSet::Pair(120)));
    assert_eq!(decode("pad_set_call"), set(PadSet::Call));
    assert_eq!(decode("pad_set_leave"), set(PadSet::Leave));
    let converted = Message::PadIdentity(PadIdentity::Converted);
    assert_eq!(decode("pad_identity_converted"), converted);
    let Message::PadIdentity(PadIdentity::AsIs(device)) = decode("pad_identity_as_is") else {
        panic!("another message");
    };
    assert_eq!((device.class, device.name.as_str()), (0x00_2508, "Pad"));
    assert_eq!((device.neutral.len(), device.descriptor.len()), (2, 3));
    assert_eq!(decode("pad_status"), Message::PadStatus(PadLink::Connected));
    let report = |report_type, report| Message::PadReport {
        report_type,
        report,
    };
    assert_eq!(decode("pad_report"), report(2, vec![0x10, 1, 2, 3]));
    assert_eq!(decode("pad_report_none"), report(3 | PAD_ANSWER, vec![]));
    let asked = Message::PadAsk {
        report_type: 3,
        id: 5,
    };
    assert_eq!(decode("pad_ask"), asked);
    assert!(Message::decode(0xB9, &[1, 8, 0x25, 0, 2]).is_err());
}

/// The room-choosing vectors (§14), from the firmware's codec.
#[test]
fn room_vectors_decode_to_the_documented_fields() {
    let (frames, _) = load();
    let decode = |name: &str| {
        let f = named(&frames, name);
        Message::decode(f.frame.kind, &f.frame.payload).unwrap()
    };
    let pad = [0x3C, 0xFA, 0x06, 0x00, 0x00, 0xC2];
    assert_eq!(decode("arbitration"), Message::Arbitration { mode: 1 });
    assert_eq!(
        decode("adv_seen"),
        Message::AdvSeen {
            address_type: 0,
            address: pad,
            rssi: -58,
            kind: 1,
            flags: 1,
        }
    );
    assert_eq!(
        decode("connect"),
        Message::Connect {
            address_type: 0,
            address: pad,
        }
    );
    assert_eq!(
        decode("connect_failed"),
        Message::ConnectFailed {
            address_type: 0,
            address: pad,
            status: 1,
        }
    );
    assert_eq!(
        decode("link_weak"),
        Message::LinkWeak {
            transport: Transport::Classic,
            address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1],
            rssi: -88,
            seconds: 10,
        }
    );
    assert_eq!(
        decode("handoff"),
        Message::Handoff {
            transport: Transport::Le,
            address: pad,
            rssi: -82,
            seconds: 30,
        }
    );
    let byte = |key, value: i8| NodeSetting::byte(key, value.to_le_bytes()[0]);
    assert_eq!(
        decode("node_settings_room"),
        Message::NodeSettings(vec![
            NodeSetting::byte(setting::MAX_DEVICES, 8),
            NodeSetting::byte(setting::STATUS_LIGHT, 1),
            byte(setting::WEAK_LINK_BELOW, -85),
            NodeSetting::byte(setting::REFUSE_FOR, 10),
            byte(setting::HANDOFF_BELOW, -80),
            NodeSetting::byte(setting::HANDOFF_AFTER, 3),
            NodeSetting::byte(setting::HANDOFF_COOLDOWN, 30),
        ])
    );
}

/// The reconnect-over-Bluetooth vectors (§16).
#[test]
fn dev_drop_vectors_decode_to_the_documented_fields() {
    let (frames, _) = load();
    let pad = [0x3C, 0xFA, 0x06, 0x00, 0x00, 0xC2];
    let drop = named(&frames, "dev_drop");
    let message = Message::decode(drop.frame.kind, &drop.frame.payload).unwrap();
    assert_eq!(message, Message::DevDrop { address: pad });
    assert_eq!(message.encode().unwrap(), drop.frame.payload);
    let dropped = named(&frames, "dev_dropped");
    assert_eq!(
        Message::decode(dropped.frame.kind, &dropped.frame.payload).unwrap(),
        Message::DevDropped {
            address: pad,
            status: 1,
        }
    );
}

/// Moving by device type: each device's own choice, key 0x0E and a quiet
/// status light (§14, firmware 0.11.18).
#[test]
fn moving_by_kind_vectors_decode_to_the_documented_fields() {
    let (frames, _) = load();
    let decode = |name: &str| {
        let f = named(&frames, name);
        Message::decode(f.frame.kind, &f.frame.payload).unwrap()
    };
    assert_eq!(
        decode("handoff_overrides"),
        Message::HandoffOverrides(vec![
            HandoffOverride {
                address: [0x3C, 0xFA, 0x06, 0x00, 0x00, 0xC2],
                choice: 1,
            },
            HandoffOverride {
                address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1],
                choice: 2,
            },
        ])
    );
    assert_eq!(
        decode("handoff_overrides_empty"),
        Message::HandoffOverrides(Vec::new())
    );
    assert_eq!(
        decode("node_settings_kinds"),
        Message::NodeSettings(vec![
            NodeSetting::byte(setting::STATUS_LIGHT, light::QUIET),
            NodeSetting::byte(setting::HANDOFF_KINDS, 0x05),
        ])
    );
    // Cut short, a count over 32, and one too many to send.
    let f = named(&frames, "handoff_overrides");
    let short = &f.frame.payload[..f.frame.payload.len() - 1];
    assert!(Message::decode(f.frame.kind, short).is_err());
    let mut over = vec![33u8];
    over.resize(1 + 33 * 7, 0);
    assert!(Message::decode(f.frame.kind, &over).is_err());
    let many = vec![
        HandoffOverride {
            address: [0; 6],
            choice: 2,
        };
        MAX_HANDOFF_OVERRIDES + 1
    ];
    assert!(Message::HandoffOverrides(many).encode().is_err());
}

/// The unknown-device and BOOTSEL vectors (§17).
#[test]
fn unknown_device_vectors_decode_to_the_documented_fields() {
    let (frames, _) = load();
    let decode = |name: &str| {
        let f = named(&frames, name);
        Message::decode(f.frame.kind, &f.frame.payload).unwrap()
    };
    let pad = [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1];
    assert_eq!(
        decode("unknown_device"),
        Message::UnknownDevice(UnknownDevice {
            transport: Transport::Classic,
            address_type: 0,
            address: pad,
            class_of_device: 0x0000_2508,
            appearance: 0,
            seconds: 20,
            name: "Pro Controller".into(),
        })
    );
    assert_eq!(
        decode("unknown_device_le"),
        Message::UnknownDevice(UnknownDevice {
            transport: Transport::Le,
            address_type: 1,
            address: [0xC0, 0x11, 0x22, 0x33, 0x44, 0x55],
            class_of_device: 0,
            appearance: 0,
            seconds: 20,
            name: String::new(),
        })
    );
    assert_eq!(
        decode("unknown_answer"),
        Message::UnknownAnswer {
            address: pad,
            allow: true,
        }
    );
    assert_eq!(
        decode("node_settings_pairing"),
        Message::NodeSettings(vec![
            NodeSetting::byte(setting::BOOTSEL_PAIRING, 1),
            NodeSetting::byte(setting::UNKNOWN_DEVICES, 1),
        ])
    );
}

/// A `fwsig` line: a firmware signature and whether it checks out.
struct VectorSignature {
    name: String,
    public: [u8; 65],
    version: [u8; 3],
    size: u32,
    sha256: [u8; 32],
    signature: [u8; 64],
    ok: bool,
}

fn signatures() -> Vec<VectorSignature> {
    VECTORS
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            match fields.as_slice() {
                ["fwsig", name, public, version, size, sha256, signature, result] => {
                    Some(VectorSignature {
                        name: (*name).to_owned(),
                        public: hex(public).try_into().unwrap(),
                        version: hex(version).try_into().unwrap(),
                        size: size.parse().unwrap(),
                        sha256: hex(sha256).try_into().unwrap(),
                        signature: hex(signature).try_into().unwrap(),
                        ok: match *result {
                            "ok" => true,
                            "bad" => false,
                            other => panic!("fwsig result {other}"),
                        },
                    })
                }
                _ => None,
            }
        })
        .collect()
}

#[test]
fn firmware_signatures_match_the_vectors() {
    use blueteeth_core::signing;
    let all = signatures();
    assert!(all.len() >= 6, "signature vectors missing");
    assert!(all.iter().any(|s| s.ok) && all.iter().any(|s| !s.ok));
    for s in &all {
        assert_eq!(
            signing::verify(&s.public, s.version, s.size, &s.sha256, &s.signature),
            s.ok,
            "{}",
            s.name
        );
    }
    // The signed UPDATE_BEGIN carries the good vector's signature.
    let good = all.iter().find(|s| s.name == "fw_signed").unwrap();
    let (frames, _) = load();
    let decode = |name: &str| {
        let f = named(&frames, name);
        Message::decode(f.frame.kind, &f.frame.payload).unwrap()
    };
    let signed = Message::UpdateBegin {
        size: good.size,
        sha256: good.sha256,
        version: good.version,
        signature: Some(good.signature),
        older: false,
        slot: None,
    };
    assert_eq!(decode("update_begin_signed"), signed);
    assert_eq!(
        signed.encode().unwrap(),
        named(&frames, "update_begin_signed").frame.payload
    );
    assert_eq!(
        decode("update_begin_unsigned"),
        Message::UpdateBegin {
            size: good.size,
            sha256: good.sha256,
            version: good.version,
            signature: None,
            older: false,
            slot: None,
        }
    );
    // This PC's signer makes signatures the vectors' checker accepts.
    let key = signing::SigningKey::from_bytes(&[0x5C; 32]).unwrap();
    let signature = key.sign(good.version, good.size, &good.sha256);
    assert!(signing::verify(
        &key.public(),
        good.version,
        good.size,
        &good.sha256,
        &signature
    ));
}
