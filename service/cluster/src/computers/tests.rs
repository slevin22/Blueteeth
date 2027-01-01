use super::*;
use crate::tunnel::message::{AudioFormat, IdSource, Transport};
use serde_json::json;

fn pad(dev: u8) -> DevConnected {
    DevConnected {
        dev,
        transport: Transport::Classic,
        address_type: 0,
        address: [0x28, 0xCD, 0xC1, 0x00, 0x00, dev],
        id_source: IdSource::UsbIf,
        vendor_id: 0x054C,
        product_id: 0x09CC,
        version: 0x0100,
        name: "Wireless Controller".into(),
        descriptor: vec![0x05, 0x01],
    }
}

const DESK: &str = "RC00000000000001";

/// A hub with one joined computer and no threads.
fn hub() -> Computers {
    let hub = Computers::default();
    hub.inner().joined.insert(
        DESK.into(),
        Computers::new_peer("Desk".into(), "127.0.0.1:47130".parse().unwrap()),
    );
    hub
}

fn drain(hub: &Computers) -> Vec<Message> {
    let mut inner = hub.inner();
    let rx = inner.joined.get_mut(DESK).unwrap().rx.take().unwrap();
    let got = rx
        .try_iter()
        .filter_map(|o| match o {
            Out::Frame(_, m) => Some(m),
            _ => None,
        })
        .collect();
    inner.joined.get_mut(DESK).unwrap().rx = Some(rx);
    got
}

#[test]
fn targets_follow_the_setting_the_default_and_away() {
    let hub = hub();
    let mut config = Config::default();
    let address = pad(0).address;
    let now = Instant::now();
    assert_eq!(hub.target(&config, &address, now), Target::Here);
    config
        .patch_settings(&json!({"computers": {"default": DESK}}))
        .unwrap();
    assert_eq!(hub.target(&config, &address, now), Target::On(DESK.into()));
    config
        .patch_device("28:CD:C1:00:00:00", &json!({"computer": "this"}))
        .unwrap();
    assert_eq!(hub.target(&config, &address, now), Target::Here);
    config
        .patch_device(
            "28:CD:C1:00:00:00",
            &json!({"computer": "RC00000000000002"}),
        )
        .unwrap();
    assert_eq!(
        hub.target(&config, &address, now),
        Target::Here,
        "not joined"
    );
    config
        .patch_device("28:CD:C1:00:00:00", &json!({"computer": "default"}))
        .unwrap();

    // Down for longer than the grace period: away.
    hub.set_grace(Duration::from_secs(5));
    let later = now + Duration::from_secs(6);
    assert_eq!(
        hub.target(&config, &address, later),
        Target::Here,
        "fallback"
    );
    config
        .patch_settings(&json!({"computers": {"when_away": "wait"}}))
        .unwrap();
    assert_eq!(
        hub.target(&config, &address, later),
        Target::Waiting(DESK.into())
    );
    hub.set_state(DESK, LinkState::Connected);
    assert_eq!(
        hub.target(&config, &address, Instant::now() + Duration::from_secs(60)),
        Target::On(DESK.into()),
        "connected is never away"
    );
}

#[test]
fn routed_devices_are_numbered_announced_and_outputs_go_only_to_their_node() {
    let hub = hub();
    let (outputs, sent) = mpsc::channel();
    let route = hub.route(DESK, "N1", &pad(3), &outputs).unwrap();
    assert_eq!(route.vdev, 0);
    let other = hub.route(DESK, "N1", &pad(5), &outputs).unwrap();
    assert_eq!(other.vdev, 1);
    hub.forward(
        &route,
        Message::InputReport {
            dev: 3,
            report: vec![1, 2],
        },
    );
    hub.forward(&route, Message::Sync); // not a device message: dropped
    let got = drain(&hub);
    assert!(
        matches!(&got[0], Message::DevConnected(d) if d.dev == 0 && d.address == pad(3).address)
    );
    assert!(matches!(&got[1], Message::DevConnected(d) if d.dev == 1));
    assert_eq!(
        got[2],
        Message::InputReport {
            dev: 0,
            report: vec![1, 2]
        }
    );
    assert_eq!(got.len(), 3);

    // An output for link dev 1 goes to node dev 5.
    let output = Message::OutputReport {
        dev: 1,
        report_type: 2,
        report: vec![9],
    };
    assert_eq!(hub.output_of_joined(DESK, output), Ok(()));
    assert_eq!(
        sent.try_recv().unwrap(),
        Message::OutputReport {
            dev: 5,
            report_type: 2,
            report: vec![9]
        }
    );
    // For a device not routed there, or anything else: refused.
    let stray = Message::OutputReport {
        dev: 7,
        report_type: 2,
        report: vec![9],
    };
    assert_eq!(hub.output_of_joined(DESK, stray), Err(Some(3)));
    for refused in [
        Message::DevConnected(pad(9)),
        Message::InputReport {
            dev: 0,
            report: vec![1],
        },
        Message::BluetoothSet { enabled: false },
        Message::WifiScan,
        Message::WifiChange {
            id: 1,
            test: true,
            ssid: b"New".to_vec(),
            password: crate::tunnel::message::WifiPassword::new(Vec::new()),
        },
        Message::ScanStop,
        Message::NetSetup {
            key: NodeKey::from_bytes([1; 32]),
            address: std::net::Ipv4Addr::new(10, 0, 0, 1),
            port: 47130,
            slot: None,
        },
        Message::UpdateEnd,
        Message::BondsGet,
        Message::IdentityGet,
    ] {
        assert_eq!(hub.output_of_joined(DESK, refused), Err(Some(1)));
    }
    let drop_other = Message::DevDrop { address: [1; 6] };
    assert_eq!(hub.output_of_joined(DESK, drop_other), Err(Some(3)));
    let drop_own = Message::DevDrop {
        address: pad(3).address,
    };
    assert_eq!(hub.output_of_joined(DESK, drop_own.clone()), Ok(()));
    assert_eq!(sent.try_recv().unwrap(), drop_own);
    assert_eq!(
        hub.output_of_joined(
            "RC00000000000009",
            Message::GetReport {
                dev: 0,
                report_type: 1,
                report_id: 0,
                request: 1
            }
        ),
        Err(None)
    );

    // Gone: its outputs are refused.
    hub.unroute(&route, 0x13);
    assert_eq!(
        drain(&hub),
        vec![Message::DevDisconnected {
            dev: 0,
            reason: 0x13
        }]
    );
    let late = Message::OutputReport {
        dev: 0,
        report_type: 2,
        report: vec![9],
    };
    assert_eq!(hub.output_of_joined(DESK, late), Err(Some(3)));
    assert!(sent.try_recv().is_err());
}

#[test]
fn the_snapshot_covers_what_was_routed() {
    let hub = hub();
    let (outputs, _sent) = mpsc::channel();
    let _a = hub.route(DESK, "N1", &pad(3), &outputs).unwrap();
    let (seq, devices) = hub.snapshot(DESK);
    assert_eq!(devices.len(), 1);
    let _b = hub.route(DESK, "N2", &pad(4), &outputs).unwrap();
    let mut inner = hub.inner();
    let rx = inner.joined.get_mut(DESK).unwrap().rx.take().unwrap();
    let after: Vec<u64> = rx
        .try_iter()
        .filter_map(|o| match o {
            Out::Frame(s, _) => Some(s),
            _ => None,
        })
        .filter(|s| *s > seq)
        .collect();
    assert_eq!(after.len(), 1, "only the device routed after it");
}

#[test]
fn a_server_that_links_again_is_told_what_headphones_take() {
    let hub = hub();
    let (outputs, sent) = mpsc::channel();
    let route = hub.route(DESK, "N1", &pad(3), &outputs).unwrap();
    let format = |dev, volume| AudioFormat {
        dev,
        codec: 0,
        rate: 48_000,
        channels: 3,
        blocks: 16,
        subbands: 8,
        allocation: 0,
        bitpool_min: 2,
        bitpool_max: 53,
        max_payload: 679,
        volume: Some(volume),
    };
    hub.forward(&route, Message::AudioFormat(format(3, 50)));
    assert_eq!(drain(&hub)[1], Message::AudioFormat(format(0, 50)));
    let louder = |dev| Message::AudioVolume { dev, volume: 70 };
    assert_eq!(hub.output_of_joined(DESK, louder(0)), Ok(()));
    assert_eq!(sent.try_recv().unwrap(), louder(3));
    let (_, devices) = hub.snapshot(DESK);
    assert_eq!(devices[1], Message::AudioFormat(format(0, 70)));

    let data = |dev| Message::AudioData {
        dev,
        number: 9,
        frames: 1,
        data: vec![0x9C; 119],
    };
    assert_eq!(hub.output_of_joined(DESK, data(0)), Ok(()));
    assert_eq!(sent.try_recv().unwrap(), data(3));
}

#[test]
fn the_same_device_on_another_node_replaces_its_entry() {
    let hub = hub();
    let (outputs, _sent) = mpsc::channel();
    let _first = hub.route(DESK, "N1", &pad(3), &outputs).unwrap();
    let mut moved = pad(3);
    moved.dev = 0;
    let second = hub.route(DESK, "N2", &moved, &outputs).unwrap();
    let got = drain(&hub);
    assert_eq!(
        got[1],
        Message::DevDisconnected {
            dev: 0,
            reason: 0x08
        }
    );
    assert!(matches!(&got[2], Message::DevConnected(d) if d.dev == second.vdev));
    assert_eq!(hub.inner().joined[DESK].devices.len(), 1);
}

#[test]
fn a_late_unroute_from_the_old_node_leaves_the_new_route_alone() {
    let hub = hub();
    let (outputs, _sent) = mpsc::channel();
    let via_a = hub.route(DESK, "A", &pad(3), &outputs).unwrap();
    assert_eq!(via_a.vdev, 0);
    // The device roams: node B announces it before A notices it left.
    let mut moved = pad(3);
    moved.dev = 7;
    let via_b = hub.route(DESK, "B", &moved, &outputs).unwrap();
    assert_eq!(via_b.vdev, 0, "the number just freed");
    let _ = drain(&hub);
    // A's late report and its DEV_DISCONNECTED change nothing.
    hub.forward(
        &via_a,
        Message::InputReport {
            dev: 3,
            report: vec![1],
        },
    );
    hub.unroute(&via_a, 0x08);
    assert_eq!(drain(&hub), vec![], "nothing sent for the old route");
    assert_eq!(
        hub.inner().joined[DESK].devices[&0].dev,
        7,
        "B's entry stays"
    );
    hub.forward(
        &via_b,
        Message::InputReport {
            dev: 7,
            report: vec![2],
        },
    );
    assert_eq!(
        drain(&hub),
        vec![Message::InputReport {
            dev: 0,
            report: vec![2]
        }]
    );
    hub.unroute(&via_b, 0x13);
    assert!(hub.inner().joined[DESK].devices.is_empty());
}

#[test]
fn a_device_leaving_a_full_computer_moves_the_epoch_on() {
    let hub = hub();
    let (outputs, _sent) = mpsc::channel();
    let routes: Vec<Route> = (0..MAX_ROUTED)
        .map(|i| {
            let mut dev = pad(0);
            dev.dev = u8::try_from(i).unwrap();
            dev.address[4] = u8::try_from(i).unwrap();
            hub.route(DESK, "N1", &dev, &outputs).unwrap()
        })
        .collect();
    let mut extra = pad(0);
    extra.address[4] = 0xEE;
    assert!(hub.route(DESK, "N1", &extra, &outputs).is_none(), "full");
    let before = hub.epoch();
    hub.unroute(&routes[0], 0x13);
    assert!(hub.epoch() > before, "the waiting device is placed again");
    assert!(hub.route(DESK, "N1", &extra, &outputs).is_some());
}

#[test]
fn a_left_joycon_follows_the_latest_right() {
    let hub = Computers::default();
    let before = hub.epoch();
    assert_eq!(hub.latest_right_joycon(), None);
    hub.joycon_right([1; 6], true);
    std::thread::sleep(Duration::from_millis(2));
    hub.joycon_right([2; 6], true);
    assert_eq!(hub.latest_right_joycon(), Some([2; 6]));
    hub.joycon_right([2; 6], false);
    assert_eq!(hub.latest_right_joycon(), Some([1; 6]));
    assert!(hub.epoch() > before);
}

#[test]
fn removal_deletes_the_key_and_the_entry() {
    let dir = std::env::temp_dir().join(format!("blueteeth-computers-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let store = Arc::new(KeyStore::new(dir.clone()));
    let hub = Arc::new(Computers::default());
    hub.start(Some(store.clone()));
    let (id, _) = hub.this();
    assert!(is_computer_id(&id));
    let key = NodeKey::from_bytes([3; 32]);
    store.set_computer_key(DESK, &key).unwrap();
    hub.inner().joined.insert(
        DESK.into(),
        Computers::new_peer("Desk".into(), "127.0.0.1:1".parse().unwrap()),
    );
    store.set_key("RC00000000000002", &key).unwrap();
    hub.inner()
        .used_by
        .insert("RC00000000000002".into(), "Main".into());
    let list = hub.inner().list();
    hub.save(list);
    let saved: Saved =
        serde_json::from_str(&fs::read_to_string(dir.join(COMPUTERS_FILE)).unwrap()).unwrap();
    assert_eq!(saved.id, id);
    assert_eq!(saved.joined.len(), 1);
    assert_eq!(saved.used_by[0].name, "Main");

    assert_eq!(hub.remove(DESK), Some(Removed::Joined(DESK.into())));
    assert_eq!(store.computer_key(DESK).unwrap(), None);
    assert_eq!(
        hub.remove("RC00000000000002"),
        Some(Removed::Main("RC00000000000002".into()))
    );
    assert_eq!(store.key("RC00000000000002").unwrap(), None);
    assert!(!hub.is_used_by("RC00000000000002"));
    assert_eq!(hub.remove(DESK), None);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn an_earlier_list_never_replaces_a_later_one() {
    let dir = std::env::temp_dir().join(format!("blueteeth-lists-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let hub = hub();
    hub.inner().keys = Some(Arc::new(KeyStore::new(dir.clone())));
    let earlier = hub.inner().list();
    hub.inner().used_by.insert(DESK.into(), "Desk".into());
    let later = hub.inner().list();
    // As when the thread that made the later one writes first.
    hub.save(later);
    hub.save(earlier);
    let saved: Saved =
        serde_json::from_str(&fs::read_to_string(dir.join(COMPUTERS_FILE)).unwrap()).unwrap();
    assert_eq!(saved.used_by.len(), 1);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_list_that_cant_be_read_is_never_replaced() {
    let dir = std::env::temp_dir().join(format!("blueteeth-unread-list-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let file = dir.join(COMPUTERS_FILE);
    // There, but not to be read as a file.
    fs::create_dir_all(&file).unwrap();
    let keys = || Some(Arc::new(KeyStore::new(dir.clone())));
    let hub = Arc::new(Computers::default());
    hub.start(keys());
    assert_eq!(hub.own_id(), "", "no new id");
    assert!(hub.inner().list().is_none());
    assert!(file.is_dir());

    // Not valid: kept beside it.
    fs::remove_dir(&file).unwrap();
    fs::write(&file, "{").unwrap();
    let hub = Arc::new(Computers::default());
    hub.start(keys());
    assert!(is_computer_id(&hub.own_id()));
    let aside = dir.join(format!("{COMPUTERS_FILE}.bad"));
    assert_eq!(fs::read_to_string(aside).unwrap(), "{");
    let again = Arc::new(Computers::default());
    again.start(keys());
    assert_eq!(again.own_id(), hub.own_id());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_server_to_join_is_typed_as_an_address_or_a_name() {
    assert_eq!(
        resolve_address("10.0.0.9", 47130),
        Ok("10.0.0.9:47130".parse().unwrap())
    );
    assert_eq!(
        resolve_address(" 10.0.0.9:9000 ", 47130),
        Ok("10.0.0.9:9000".parse().unwrap())
    );
    // A name: looked up (localhost needs no network).
    let local = resolve_address("localhost:9000", 47130).unwrap();
    assert!(local.ip().is_loopback() && local.port() == 9000);
    assert!(local.is_ipv4(), "IPv4 first");
    assert_eq!(resolve_address("desk pc", 47130), Err(false));
    assert_eq!(resolve_address("", 47130), Err(false));
    assert_eq!(
        resolve_address("no-such-server.invalid", 47130),
        Err(true),
        "found by neither DNS nor mDNS"
    );
}

#[test]
fn a_server_is_tried_where_it_was_then_by_name_through_dns_then_mdns() {
    let last: SocketAddr = "10.0.0.5:47130".parse().unwrap();
    assert_eq!(
        dial_order(last, None, "DESK-PC"),
        ["10.0.0.5:47130", "DESK-PC:47130", "DESK-PC.local:47130"]
    );
    // A name that can't be a host name is only where it was.
    assert_eq!(dial_order(last, None, "Living room PC"), ["10.0.0.5:47130"]);
    // A typed address replaces the rest; a dotted name skips .local.
    assert_eq!(
        dial_order(last, Some("10.0.0.9"), "DESK-PC"),
        ["10.0.0.9:47130"]
    );
    assert_eq!(
        dial_order(last, Some("desk.home.arpa:9000"), "DESK-PC"),
        ["desk.home.arpa:9000"]
    );
    assert_eq!(
        dial_order(last, Some("desk"), "DESK-PC"),
        ["desk:47130", "desk.local:47130"]
    );
    for good in [
        "DESK-PC",
        "desk.home.arpa:9000",
        "10.0.0.9",
        "10.0.0.9:1",
        "[fe80::1]:5",
    ] {
        assert!(valid_address(good), "{good}");
    }
    for bad in [
        "",
        "desk pc",
        "-desk",
        "desk_pc",
        "10.0.0.999",
        "a:b:c",
        "1.2.3",
    ] {
        assert!(!valid_address(bad), "{bad}");
    }
}

#[test]
fn addresses_parse_with_or_without_a_port() {
    assert_eq!(
        parse_address("192.168.1.50", 47130),
        Some("192.168.1.50:47130".parse().unwrap())
    );
    assert_eq!(
        parse_address(" 192.168.1.50:5000 ", 47130),
        Some("192.168.1.50:5000".parse().unwrap())
    );
    assert_eq!(
        parse_address("[::1]:5000", 1),
        Some("[::1]:5000".parse().unwrap())
    );
    assert_eq!(parse_address("::1", 7), Some("[::1]:7".parse().unwrap()));
    assert_eq!(
        parse_address("desk.local", 1),
        None,
        "names aren't looked up"
    );
    assert_eq!(parse_address("192.168.1.50:0", 1), None);
}
