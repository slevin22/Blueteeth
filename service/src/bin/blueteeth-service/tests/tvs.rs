//! Devices that play on a TV box, from a report to what the box's node gets.

use blueteeth::hex::address_text as address;
use blueteeth::tunnel::message::{
    tv_report, DevConnected, IdSource, Message, Transport, TvState, NODE_BOARD_TV,
};
use blueteeth::tvs::tv_choice;
use blueteeth::web::Shared;
use serde_json::json;

use super::pad;
use super::servers::{wait_until, Computer, FakeNode, NODE_SERIAL};

/// A keyboard's eight bytes: modifiers, one unused, six keys.
const KEYBOARD: [u8; 40] = [
    0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0x05, 0x07, 0x19, 0xE0, 0x29, 0xE7, 0x15, 0x00, 0x25, 0x01,
    0x75, 0x01, 0x95, 0x08, 0x81, 0x02, 0x75, 0x08, 0x95, 0x01, 0x81, 0x01, 0x19, 0x00, 0x29, 0x65,
    0x26, 0xFF, 0x00, 0x95, 0x06, 0x81, 0x00, 0xC0,
];

fn keyboard(dev: u8) -> DevConnected {
    DevConnected {
        dev,
        transport: Transport::Le,
        address_type: 0,
        address: [0x28, 0xCD, 0xC1, 0x00, 0x01, dev],
        id_source: IdSource::UsbIf,
        vendor_id: 0x1234,
        product_id: 1,
        version: 1,
        name: "Keyboard".into(),
        descriptor: KEYBOARD.to_vec(),
    }
}

/// A DualShock 4's short report: sticks centred, these buttons.
fn ds4(dev: u8, buttons: u8) -> Message {
    Message::InputReport {
        dev,
        report: vec![1, 0x80, 0x80, 0x80, 0x80, 8 | buttons, 0, 0, 0, 0],
    }
}

/// Waits until the node `serial` has said hello to `server`.
fn connected(server: &Computer, serial: &str) {
    wait_until("the node", || {
        let link = server.shared().model().node_link(serial);
        link.is_some_and(|(_, firmware)| firmware.is_some())
    });
}

/// What the service does each second. Taking over a cluster's settings may
/// drop a box, which this puts back.
fn tick(server: &Computer) {
    Shared::tvs_tick(&server.options.shared);
}

/// A node on `server` whose box is ready. Returns the box's id.
fn tv_node(server: &Computer) -> (FakeNode, String) {
    let key = server.keys.key_or_new(NODE_SERIAL).unwrap();
    let node = FakeNode::connect(server.listener.local_addr(), &key);
    connected(server, NODE_SERIAL);
    node.give(Message::NodeBoard {
        features: NODE_BOARD_TV,
        serial: Some(NODE_SERIAL.into()),
        board: "pico2_w".into(),
    });
    let (state, leds) = (TvState::Ready, 0);
    node.give(Message::TvStatus { state, leds });
    let mut id = None;
    wait_until("the box", || {
        tick(server);
        id = server.shared().config().tvs.keys().next().cloned();
        id.is_some()
    });
    (node, id.unwrap())
}

fn plays_on(server: &Computer, device: &DevConnected, computer: &str) {
    let patch = json!({ "computer": computer });
    let text = address(&device.address);
    let patched = server.shared().patch_device(&text, &patch, "test");
    assert!(patched.is_ok());
}

/// The address of the one device `server` has.
fn state_address(server: &Computer) -> String {
    let state = server.shared().state_now();
    state["devices"][0]["address"].as_str().unwrap().to_owned()
}

/// Waits until `node` is told `data` as its report `id`, as `press` is sent.
fn told(node: &FakeNode, id: u8, data: &[u8], press: impl Fn()) {
    wait_until("the press", || {
        press();
        node.got
            .try_iter()
            .any(|m| matches!(m, Message::TvInput { report, data: d } if report == id && d == data))
    });
}

#[test]
fn a_controller_and_a_keyboard_play_on_a_tv_box() {
    let main = Computer::new("tv", true);
    let (node, id) = tv_node(&main);
    let (controller, keys) = (pad(2, 0x09CC, "Pad"), keyboard(3));
    for device in [&controller, &keys] {
        plays_on(&main, device, &tv_choice(&id));
        node.give(Message::DevConnected(device.clone()));
    }
    // Cross selects; the keyboard types a while it's held.
    let select = [0x41, 0, 0, 0];
    told(&node, tv_report::MEDIA, &select, || node.give(ds4(2, 0x20)));
    let typed = |key: u8| Message::InputReport {
        dev: 3,
        report: vec![0, 0, key, 0, 0, 0, 0, 0],
    };
    let a = [0, 0, 4, 0, 0, 0, 0, 0];
    told(&node, tv_report::KEYBOARD, &a, || node.give(typed(4)));
    let state = main.shared().state_now();
    for device in state["devices"].as_array().unwrap() {
        assert_eq!(device["plays_on"], tv_choice(&id), "{device}");
        assert_eq!(device["plays_on_name"], "Google TV");
        assert_eq!(device["waiting"], false);
    }

    // Their buttons do something else, by the settings: at once.
    let does = |device: &DevConnected, keys: serde_json::Value| {
        let patch = json!({ "tv_keys": keys });
        let text = address(&device.address);
        main.shared().patch_device(&text, &patch, "test").unwrap();
    };
    does(&controller, json!({"pad:A": "media:009C"}));
    does(&keys, json!({"key:04": "media:0223"}));
    let (channel, home) = ([0x9C, 0, 0, 0], [0x23, 0x02, 0, 0]);
    node.give(typed(0));
    told(&node, tv_report::MEDIA, &channel, || {
        node.give(ds4(2, 0x20));
    });
    node.give(ds4(2, 0x08));
    told(&node, tv_report::MEDIA, &home, || node.give(typed(4)));
    does(&keys, json!({"key:04": ""}));
    told(&node, tv_report::KEYBOARD, &a, || node.give(typed(4)));
    does(&controller, json!({"pad:A": ""}));
    told(&node, tv_report::MEDIA, &select, || node.give(ds4(2, 0x20)));

    // Moved while Cross is held: the box is told it's let go.
    plays_on(&main, &controller, "this");
    told(&node, tv_report::MEDIA, &[0; 4], || {});
    // So it is when the box is removed, and the keyboard is the PC's again.
    main.shared().remove_tv(&id).unwrap();
    told(&node, tv_report::KEYBOARD, &[0; 8], || {});
    wait_until("the keyboard is the PC's", || {
        let text = address(&keys.address);
        let state = main.shared().state_now();
        let devices = state["devices"].as_array().unwrap();
        devices
            .iter()
            .any(|d| d["address"] == text.as_str() && d["plays_on"].is_null())
    });
    drop(node);
    main.close();
}

#[test]
fn a_controller_reaches_a_box_through_another_servers_node() {
    let main = Computer::new("tv-main", true);
    let desk = Computer::new("tv-desk", true);
    let (code, _) = main.shared().computers().open_code().unwrap();
    let hub = desk.shared().computers();
    hub.join(main.listener.local_addr(), &code).unwrap();
    let (tv, id) = tv_node(&desk);
    wait_until("the main server knows the box", || {
        tick(&desk);
        main.shared().config().tvs.contains_key(&id)
            && main
                .shared()
                .computers()
                .holder_of_node(NODE_SERIAL)
                .is_some()
    });
    let key = main.keys.key_or_new("E6614C311B7A8B2D").unwrap();
    let node = FakeNode::connect_as(main.listener.local_addr(), "E6614C311B7A8B2D", &key);
    connected(&main, "E6614C311B7A8B2D");
    let controller = pad(2, 0x09CC, "Pad");
    plays_on(&main, &controller, &tv_choice(&id));
    node.give(Message::DevConnected(controller));
    let select = [0x41, 0, 0, 0];
    told(&tv, tv_report::MEDIA, &select, || {
        tick(&desk);
        node.give(ds4(2, 0x20));
    });
    // What its buttons do there goes with it.
    let patch = json!({ "tv_keys": { "pad:A": "media:009C" } });
    let text = state_address(&main);
    main.shared().patch_device(&text, &patch, "test").unwrap();
    told(&tv, tv_report::MEDIA, &[0x9C, 0, 0, 0], || {
        tick(&desk);
        node.give(ds4(2, 0x20));
    });
    let state = main.shared().state_now();
    assert_eq!(state["tvs"][0]["way"], "bluetooth");
    let device = &state["devices"][0];
    assert_eq!(device["plays_on"], tv_choice(&id));
    assert_eq!(device["read_by"], desk.shared().computers().own_id());

    // Two buttons that mute the box, while it plays on a PC.
    main.shared()
        .patch_device(&text, &json!({ "computer": "this" }), "test")
        .unwrap();
    let mute = json!({ "name": "Mute", "device_match": "type:controller",
        "buttons": ["pad:A", "pad:B"], "keys": ["media:00E2"], "place": tv_choice(&id) });
    desk.options.shared.take_sent_keys();
    main.shared().add_sent_keys(&mute).unwrap();
    wait_until("the desk knows them, and the pad plays here", || {
        let state = main.shared().state_now();
        !desk.shared().config().sent_keys.is_empty() && state["devices"][0]["plays_on"].is_null()
    });
    let pressed = std::cell::Cell::new(false);
    told(&tv, tv_report::MEDIA, &[0xE2, 0, 0, 0], || {
        pressed.set(!pressed.get());
        node.give(ds4(2, if pressed.get() { 0x60 } else { 0 }));
        std::thread::sleep(std::time::Duration::from_millis(50));
    });
    told(&tv, tv_report::MEDIA, &[0; 4], || node.give(ds4(2, 0)));
    drop((tv, node));
    main.close();
    desk.close();
}
