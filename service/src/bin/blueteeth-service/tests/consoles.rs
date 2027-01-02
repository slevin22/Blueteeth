//! Controllers that play on a game console through a node.

use std::thread;
use std::time::Duration;

use blueteeth::console::mouse_buttons;
use blueteeth::hex::address_text as address;
use blueteeth::tunnel::message::{DevConnected, Hello, Message, Transport};
use blueteeth::web::http;
use serde_json::json;

use super::servers::{wait_until, Computer, FakeNode, NODE_SERIAL};
use super::{pad, patch_device};

/// The pad's node and the console's are one here: what matters is the way
/// from a report to what the console's node is told, and back again.
#[test]
fn home_wakes_the_switch_2_a_pad_plays_on_while_it_sleeps() {
    let main = Computer::new("waker", true);
    let key = main.keys.key_or_new(NODE_SERIAL).unwrap();
    let node = FakeNode::connect(main.listener.local_addr(), &key);
    let controller = pad(2, 0x09CC, "Pad");
    let shared = main.shared();
    let patch = json!({ "computer": format!("node:{NODE_SERIAL}") });
    let text = address(&controller.address);
    assert!(shared.patch_device(&text, &patch, "test").is_ok());
    wait_until("the node", || {
        let link = shared.model().node_link(NODE_SERIAL);
        link.is_some_and(|(_, firmware)| firmware.is_some())
    });
    for n in &mut shared.model().nodes {
        n.firmware = Some([0, 22, 0]);
    }
    // Set up from what a node heard.
    let call = blueteeth::tunnel::message::Switch2Call {
        controller: [1, 2, 3, 4, 5, 6],
        product: 0x2066,
        console: [0x98, 0xE2, 0x55, 0x99, 0x1F, 0x97],
    };
    node.give(Message::Switch2Heard { call, rssi: -60 });
    let heard = || shared.state_now()["nodes"][0]["switch2_heard"].clone();
    wait_until("the call", || heard()["model"] == "Joy-Con 2 (R)");
    let set = json!({ "console_wake": heard() });
    shared
        .change_node(NODE_SERIAL, &serde_json::from_value(set).unwrap())
        .unwrap();

    let console = |asleep: bool| {
        node.give(Message::ConsoleStatus {
            attached: true,
            asleep,
            asked: 1,
        });
        wait_until("its status", || {
            shared.consoles().is_awake(NODE_SERIAL) == Some(!asleep)
        });
    };
    // A DS4's short report: sticks centred, PS or nothing.
    let report = |more: u8, ps: u8| {
        node.give(Message::InputReport {
            dev: 2,
            report: vec![1, 0x80, 0x80, 0x80, 0x80, 8, more, ps, 0, 0],
        });
    };
    let press = |ps: u8| report(0, ps);
    let wakes = || {
        let wake = |m: &Message| matches!(m, Message::Switch2Wake(c) if *c == call);
        node.got.try_iter().filter(wake).count()
    };
    node.give(Message::DevConnected(controller.clone()));
    console(false);
    for ps in [0, 1, 0] {
        press(ps);
    }
    thread::sleep(Duration::from_millis(200));
    assert_eq!(wakes(), 0, "it's on already");
    console(true);
    press(1);
    wait_until("the wake-up", || wakes() == 1);
    for ps in [1, 0, 1, 0] {
        press(ps);
    }
    thread::sleep(Duration::from_millis(200));
    assert_eq!(wakes(), 0, "held, or again too soon");
    // Options, the DualShock's +. HOME held as it went off doesn't hide
    // the next press, nor does a console that asks for no controller any
    // more, but hasn't cut the power yet.
    shared.forget_woken();
    report(0x20, 0);
    wait_until("woken by +", || wakes() == 1);
    press(1);
    node.give(Message::DevDisconnected { dev: 2, reason: 0 });
    node.give(Message::DevConnected(controller.clone()));
    node.give(Message::ConsoleStatus {
        attached: true,
        asleep: false,
        asked: 0,
    });
    wait_until("nothing asked for", || {
        shared.consoles().is_awake(NODE_SERIAL) == Some(false)
    });
    shared.forget_woken();
    press(1);
    wait_until("woken again", || wakes() == 1);
    // The window's button, whatever the console says.
    let asked = json!({ "node": NODE_SERIAL });
    assert_eq!(
        shared.wake_switch2_asked(&asked, false).unwrap()["nodes"],
        1
    );
    wait_until("the button's", || wakes() == 1);
    // Forgotten, and set up again, with the node off as the Switch sleeps.
    drop(node);
    wait_until("the node is off", || {
        shared.state_now()["nodes"][0]["plugged_in"] == false
    });
    let forget = serde_json::from_value(json!({ "console_wake": null })).unwrap();
    shared.change_node(NODE_SERIAL, &forget).unwrap();
    let again = json!({ "console_wake": {
        "controller": "01:02:03:04:05:06", "product": 0x2066, "console": "98:E2:55:99:1F:97" } });
    shared
        .change_node(NODE_SERIAL, &serde_json::from_value(again).unwrap())
        .unwrap();
    assert!(shared.config().console_wake.contains_key(NODE_SERIAL));
    shared.change_node(NODE_SERIAL, &forget).unwrap();
    assert!(shared.wake_switch2_asked(&asked, false).is_err());
}

#[test]
fn a_pads_touchpad_is_a_mouse_on_a_pcs_node_and_a_stick_on_an_older_one() {
    for (firmware, mouse) in [([0, 23, 0], true), ([0, 22, 0], false)] {
        let main = Computer::new("touchpad", true);
        let key = main.keys.key_or_new(NODE_SERIAL).unwrap();
        let node = FakeNode::connect(main.listener.local_addr(), &key);
        let controller = pad(2, 0x09CC, "Pad");
        let there = json!({ "computer": format!("node:{NODE_SERIAL}") });
        patch_device(&main.options, &controller, &there);
        main.shared().config().set_node_console(NODE_SERIAL, "pc");
        wait_until("the node", || {
            let link = main.shared().model().node_link(NODE_SERIAL);
            link.is_some_and(|(_, firmware)| firmware.is_some())
        });
        node.give(Message::Hello(Hello {
            protocol_version: 1,
            firmware,
            max_devices: 7,
            max_payload: 2048,
        }));
        node.give(Message::ConsoleStatus {
            attached: true,
            asleep: false,
            asked: 1,
        });
        node.give(Message::DevConnected(controller));
        // A full report with the touchpad pressed and a finger on it that
        // goes on to the right.
        let mut x = 300u16;
        let mut seen = None;
        wait_until("the finger's way", || {
            x = if x > 1700 { 300 } else { x + 40 };
            let mut report = vec![0u8; 78];
            report[..10].copy_from_slice(&[0x11, 0xC0, 0, 128, 128, 128, 128, 8, 0, 2]);
            let [low, high] = x.to_le_bytes();
            report[35..45].copy_from_slice(&[1, 0, 5, low, high, 32, 0x80, 0, 0, 0]);
            node.give(Message::InputReport { dev: 2, report });
            for message in node.got.try_iter() {
                if let Message::ConsoleInput(input) = message {
                    seen = input.slots[0].or(seen);
                }
            }
            seen.is_some_and(|pad| {
                if mouse {
                    pad.mouse.is_some_and(|m| m.x > 0) && pad.buttons == mouse_buttons(1)
                } else {
                    pad.mouse.is_none()
                        && pad.right_x > 0x800
                        && pad.buttons == blueteeth::console::pro_button::MINUS
                }
            })
        });
        drop(node);
        main.close();
    }
}

#[test]
fn a_pad_set_to_a_console_plays_there_and_nowhere_else() {
    let main = Computer::new("console", true);
    let key = main.keys.key_or_new(NODE_SERIAL).unwrap();
    let node = FakeNode::connect(main.listener.local_addr(), &key);
    let controller = pad(2, 0x09CC, "Pad");
    let plays_on = |computer: &str| {
        let patch = json!({ "computer": computer });
        let text = address(&controller.address);
        let patched = main.shared().patch_device(&text, &patch, "test");
        assert!(patched.is_ok());
    };
    plays_on(&format!("node:{NODE_SERIAL}"));
    wait_until("the node", || {
        let link = main.shared().model().node_link(NODE_SERIAL);
        link.is_some_and(|(_, firmware)| firmware.is_some())
    });
    node.give(Message::DevConnected(controller.clone()));
    node.give(Message::ConsoleStatus {
        attached: true,
        asleep: false,
        asked: 1,
    });
    // A DS4's short report: sticks centred, Cross.
    let report = |buttons: u8| Message::InputReport {
        dev: 2,
        report: vec![1, 0x80, 0x80, 0x80, 0x80, 8 | buttons, 0, 0, 0, 0],
    };
    let last = || {
        let inputs = node.got.try_iter().filter_map(|message| match message {
            Message::ConsoleInput(input) => Some(input),
            _ => None,
        });
        inputs.last()
    };
    let held = |buttons: u32| {
        last().is_some_and(|input| {
            input.slots[0].is_some_and(|pad| pad.buttons == buttons)
                && input.slots[1..].iter().all(Option::is_none)
        })
    };
    node.give(report(0x20));
    wait_until("A on the console", || {
        held(blueteeth::console::pro_button::A)
    });
    node.give(report(0));
    wait_until("nothing held", || held(0));

    // The console's rumble and player lights, on the pad.
    let mut wants = [blueteeth::tunnel::message::ConsoleWants::default(); 4];
    wants[0].lights = 0x02;
    wants[0].rumble = [0, 0xC9, 0x40, 0x40, 0, 1, 0x40, 0x40];
    let told = std::cell::RefCell::new(Vec::new());
    let tells = |at: usize, wanted: &[u8]| {
        told.borrow_mut()
            .extend(node.got.try_iter().filter_map(|m| match m {
                Message::OutputReport { dev: 2, report, .. } => Some(report),
                _ => None,
            }));
        let told = told.borrow();
        told.iter()
            .any(|report| report.get(at..at + wanted.len()) == Some(wanted))
    };
    node.give(Message::ConsoleOutput(wants));
    // After the header: flags, two bytes, the motors, the colour.
    wait_until("the weak motor", || tells(6, &[255, 0]));
    // The first controller of the console, whatever number it gives it:
    // the colour of its picture there.
    wait_until("its colour there", || tells(8, &[0x00, 0x89, 0xEB]));
    // Nothing more from the console's node: it stops by itself.
    told.borrow_mut().clear();
    wait_until("no rumble", || tells(3, &[1, 0, 0, 0, 0]));

    // Plugged in again from the window: it keeps its place, and what the
    // console asks still gets to it.
    let text = address(&controller.address);
    let busid = || main.device(&controller.address).and_then(|d| d.busid);
    let before = busid();
    assert!(main.shared().reconnect(&text).is_ok());
    wait_until("the pad plugged in again", || {
        busid().is_some_and(|now| Some(now) != before)
    });
    node.give(report(0x20));
    wait_until("A in the same slot", || {
        held(blueteeth::console::pro_button::A)
    });
    told.borrow_mut().clear();
    node.give(Message::ConsoleOutput(wants));
    wait_until("the weak motor again", || tells(6, &[255, 0]));
    node.give(report(0));
    wait_until("nothing held again", || held(0));

    // A quick switch between this PC and the console, there and back.
    let console = format!("node:{NODE_SERIAL}");
    let body = json!({"name": "To and fro", "device": text, "devices": [text], "buttons": ["pad:Back", "pad:Start"],
                      "computers": [main.shared().computers().own_id(), console]});
    let added = main.shared().add_quick_switch(&body);
    assert!(added.is_ok(), "{:?}", added.err().map(|e| e.text));
    let id = added.ok().and_then(|a| a["id"].as_str().map(str::to_owned));
    let id = id.unwrap_or_default();
    let moves = |to: &str| {
        let moved = main.shared().run_quick_switch(&id);
        assert!(moved.is_ok(), "{:?}", moved.err().map(|e| e.text));
        assert_eq!(main.shared().config().device(&text).computer, to);
    };
    moves("this");
    wait_until("the slot free", || {
        last().is_some_and(|input| input.slots == [None; 4])
    });
    moves(&console);
    wait_until("A on the console again", || {
        node.give(report(0x20)); // again, as the move takes a moment
        held(blueteeth::console::pro_button::A)
    });

    // Moved to another PC: its slot is free at once, for the next one.
    patch_device(
        &main.options,
        &controller,
        &json!({"computer": "RC00000000000009"}),
    );
    wait_until("the slot free again", || {
        last().is_some_and(|input| input.slots == [None; 4])
    });
    let second = pad(3, 0x09CC, "Other pad");
    patch_device(&main.options, &second, &json!({ "computer": console }));
    node.give(Message::DevConnected(second));
    wait_until("the other pad in the first slot", || {
        node.give(Message::InputReport {
            dev: 3,
            report: vec![1, 0x80, 0x80, 0x80, 0x80, 0x28, 0, 0, 0, 0],
        });
        held(blueteeth::console::pro_button::A)
    });
    drop(node);
    main.close();
}

/// Neither half takes the other's stick back to the middle.
#[test]
fn a_joycon_2_pair_holds_its_sticks_steady_on_a_console() {
    let main = Computer::new("cpair", true);
    let key = main.keys.key_or_new(NODE_SERIAL).unwrap();
    let node = FakeNode::connect(main.listener.local_addr(), &key);
    let halves =
        [(1, 0x2067, "Joy-Con 2 (L)"), (2, 0x2066, "Joy-Con 2 (R)")].map(|(dev, product, name)| {
            DevConnected {
                transport: Transport::Le,
                ..pad(dev, product, name)
            }
        });
    let place = format!("node:{NODE_SERIAL}");
    // The right half's setting is the pair's; the left one's still says
    // this PC.
    patch_device(&main.options, &halves[0], &json!({ "computer": "this" }));
    patch_device(&main.options, &halves[1], &json!({ "computer": place }));
    wait_until("the node", || {
        let link = main.shared().model().node_link(NODE_SERIAL);
        link.is_some_and(|(_, firmware)| firmware.is_some())
    });
    node.give(Message::ConsoleStatus {
        attached: true,
        asleep: false,
        asked: 1,
    });
    for half in halves {
        node.give(Message::DevConnected(half));
    }
    // Report 0x05: the left stick up at 0x0A, the right one at 0x0D, each
    // half's own; the other's place is empty. The gyroscope never rests.
    let report = |dev: u8, stick: [u16; 2], turn: u8| {
        let mut report = vec![0u8; 0x40];
        report[0] = 0x05;
        let at = 1 + if dev == 1 { 0x0A } else { 0x0D };
        report[at] = stick[0] as u8;
        report[at + 1] = (stick[0] >> 8) as u8 | ((stick[1] & 0xF) << 4) as u8;
        report[at + 2] = (stick[1] >> 4) as u8;
        report[1 + 0x35] = 0x10; // lying flat
        report[1 + 0x36] = turn;
        Message::InputReport { dev, report }
    };
    let inputs = || {
        let of = |message| match message {
            Message::ConsoleInput(input) => Some(input.slots),
            _ => None,
        };
        node.got.try_iter().filter_map(of).collect::<Vec<_>>()
    };
    wait_until("both halves on the console", || {
        node.give(report(1, [0xE00, 0x800], 0));
        node.give(report(2, [0x800, 0x200], 0));
        inputs().last().is_some_and(|slots| {
            slots[0].is_some_and(|pad| pad.left_x > 0xC00 && pad.right_y < 0x400)
        })
    });
    let mut seen = Vec::new();
    for turn in 0..60 {
        node.give(report(1, [0xE00, 0x800], turn));
        thread::sleep(Duration::from_millis(5));
        node.give(report(2, [0x800, 0x200], turn));
        thread::sleep(Duration::from_millis(5));
        seen.extend(inputs());
    }
    assert!(seen.len() > 10, "only {} went", seen.len());
    for slots in seen {
        let pad = slots[0].expect("the pair's slot");
        let sticks = [pad.left_x, pad.left_y, pad.right_x, pad.right_y];
        assert_eq!(sticks, [0xE00, 0x800, 0x800, 0x200]);
        assert!(pad.motion.is_some() && slots[1..] == [None; 3]);
    }
    drop(node);
    main.close();
}

#[test]
fn a_pad_on_one_servers_node_plays_on_another_servers_console() {
    const CONSOLE: &str = "28CDC10000A70001";
    let main = Computer::new("cxmain", true);
    let desk = Computer::new("cxdesk", true);
    // Each tells the others its status once it has a window.
    let window = |c: &Computer| http::Window::new(c.options.shared.clone(), "t".repeat(32), 47_800);
    let _windows = (window(&main), window(&desk));
    let hub = |c: &Computer| c.shared().computers().clone();
    let (code, _) = hub(&main).open_code().unwrap();
    hub(&desk).join(main.listener.local_addr(), &code).unwrap();
    let key = main.keys.key_or_new(CONSOLE).unwrap();
    let console = FakeNode::connect_as(main.listener.local_addr(), CONSOLE, &key);
    let linked = |c: &Computer, serial: &str| {
        let link = c.shared().model().node_link(serial);
        link.is_some_and(|(_, firmware)| firmware.is_some())
    };
    wait_until("the console's node", || linked(&main, CONSOLE));
    console.give(Message::ConsoleStatus {
        attached: true,
        asleep: false,
        asked: 1,
    });
    wait_until("the desk knows main's console", || {
        hub(&desk).holder_of_console(CONSOLE) == Some(hub(&main).own_id())
    });

    let controller = pad(2, 0x09CC, "Pad");
    let text = address(&controller.address);
    let place = format!("node:{CONSOLE}");
    patch_device(&desk.options, &controller, &json!({ "computer": place }));
    wait_until("the choice on main", || {
        main.shared().config().device(&text).computer == place
    });
    let key = desk.keys.key_or_new(NODE_SERIAL).unwrap();
    let node = FakeNode::connect(desk.listener.local_addr(), &key);
    wait_until("the pad's node", || linked(&desk, NODE_SERIAL));
    node.give(Message::DevConnected(controller));
    let shows = |buttons: u32| {
        node.give(Message::InputReport {
            dev: 2,
            report: vec![1, 0x80, 0x80, 0x80, 0x80, 0x28, 0, 0, 0, 0],
        });
        let inputs = console.got.try_iter().filter_map(|message| match message {
            Message::ConsoleInput(input) => input.slots[0],
            _ => None,
        });
        inputs.last().is_some_and(|pad| pad.buttons == buttons)
    };
    wait_until("A on main's console", || {
        shows(blueteeth::console::pro_button::A)
    });

    // The console's rumble, at the pad's own node.
    let mut wants = [blueteeth::tunnel::message::ConsoleWants::default(); 4];
    wants[0].rumble = [0, 0xC9, 0x40, 0x40, 0, 1, 0x40, 0x40];
    console.give(Message::ConsoleOutput(wants));
    wait_until("the rumble at the pad", || {
        node.got.try_iter().any(|message| {
            matches!(message, Message::OutputReport { dev: 2, report, .. }
                if report.get(6..8) == Some(&[255, 0]))
        })
    });

    // Both windows say it plays there, and who reads it.
    for (server, name) in [(&main, "main"), (&desk, "the desk")] {
        wait_until(name, || {
            let state = server.shared().state_now();
            let devices = state["devices"].as_array().cloned().unwrap_or_default();
            let shown = devices.iter().find(|d| d["address"] == text.as_str());
            shown.is_some_and(|d| {
                d["plays_on"] == place.as_str()
                    && d["plays_on_name"].is_string()
                    && d["waiting"] != true
                    && server.shared().device_read_at(&text) == Some(hub(&main).own_id())
            })
        });
    }

    // Back to a PC, and its slot is free.
    patch_device(
        &desk.options,
        &pad(2, 0x09CC, "Pad"),
        &json!({ "computer": "this" }),
    );
    wait_until("the slot free", || {
        let inputs = console.got.try_iter().filter_map(|message| match message {
            Message::ConsoleInput(input) => Some(input.slots),
            _ => None,
        });
        inputs.last() == Some([None; 4])
    });
    drop(node);
    drop(console);
    main.close();
    desk.close();
}

/// A node passes a pad on to its receiver as it is, which talks to the pad.
#[test]
fn a_node_passes_a_device_on_as_it_is() {
    use blueteeth::tunnel::message::{
        setting, usb_port, NodeSetting, PadIdentity, PadLink, NODE_BOARD_PAD, PAD_ANSWER,
    };
    let main = Computer::new("pads", true);
    let key = main.keys.key_or_new(NODE_SERIAL).unwrap();
    let node = FakeNode::connect(main.listener.local_addr(), &key);
    let controller = pad(2, 0x09CC, "Pad");
    let shared = main.shared();
    wait_until("the node", || {
        let link = shared.model().node_link(NODE_SERIAL);
        link.is_some_and(|(_, firmware)| firmware.is_some())
    });
    node.give(Message::NodeBoard {
        features: NODE_BOARD_PAD,
        serial: Some(NODE_SERIAL.into()),
        board: "pico2_w".into(),
    });
    node.give(Message::DevConnected(controller.clone()));
    wait_until("the pad", || {
        shared.state_now()["devices"][0]["connected"] == true
    });
    let text = address(&controller.address);
    let be = json!({ "action": "be", "device": text });
    shared.node_pad(NODE_SERIAL, &be).unwrap();
    assert_eq!(
        shared.config().device(&text).computer,
        format!("node:{NODE_SERIAL}")
    );
    node.give(Message::NodeSettings(vec![NodeSetting {
        key: setting::USB_PORT,
        value: vec![usb_port::BLUETOOTH],
    }]));
    node.give(Message::PadStatus(PadLink::Connected));

    // Found out from the pad itself, once it has sent something.
    let still = vec![1, 0x80, 0x80, 0x80, 0x80, 8, 0, 0, 0, 0];
    let mut cross = still.clone();
    cross[5] |= 0x20;
    let give = |report: &[u8]| {
        node.give(Message::InputReport {
            dev: 2,
            report: report.to_vec(),
        });
    };
    let got = |what: &str, press: &dyn Fn(), want: &dyn Fn(&Message) -> bool| {
        wait_until(what, || {
            press();
            node.got.try_iter().any(|m| want(&m))
        });
    };
    got(
        "its identity",
        &|| give(&still),
        &|m| matches!(m, Message::PadIdentity(PadIdentity::AsIs(d)) if d.descriptor == controller.descriptor),
    );
    let input = |want: &Vec<u8>, m: &Message| matches!(m, Message::PadReport { report_type: 1, report } if report == want);
    got("the press", &|| give(&cross), &|m| input(&cross, m));

    // It takes no devices, and says so rather than blame its firmware.
    let look = shared.start_scan(Some(vec![NODE_SERIAL.into()]), None);
    let why = look.unwrap_err().text;
    assert_eq!(why, blueteeth::web::pairing::IS_A_CONTROLLER);

    // The receiver rumbles it, and asks it something.
    node.give(Message::PadReport {
        report_type: 2,
        report: vec![5, 0xFF],
    });
    got(
        "the rumble",
        &|| {},
        &|m| matches!(m, Message::OutputReport { dev: 2, report_type: 2, report } if *report == [5, 0xFF]),
    );
    node.give(Message::PadAsk {
        report_type: 3,
        id: 0xA3,
    });
    let asked = std::cell::Cell::new(0);
    got("the question", &|| {}, &|m| match m {
        Message::GetReport {
            report_id: 0xA3,
            request,
            ..
        } if *request >= 0xFF00 => {
            asked.set(*request);
            true
        }
        _ => false,
    });
    node.give(Message::ReportReply {
        dev: 2,
        request: asked.get(),
        status: blueteeth::tunnel::message::ReplyStatus::Ok,
        report_type: 3,
        report: vec![0xA3, 7],
    });
    got(
        "the answer",
        &|| {},
        &|m| matches!(m, Message::PadReport { report_type, report } if *report_type == 3 | PAD_ANSWER && *report == [0xA3, 7]),
    );

    // Gone: it lets go of what it held.
    give(&cross);
    node.give(Message::DevDisconnected { dev: 2, reason: 0 });
    got("the release", &|| {}, &|m| input(&still, m));
}

/// A Switch with a node in its dock and one by Bluetooth: who plays there goes
/// through whichever it is on, and is one player in the window.
#[test]
fn a_player_follows_the_console_out_of_its_dock() {
    use blueteeth::tunnel::message::PadLink;
    const PAD: &str = "E6614C311B7A8B2D";
    const DOCK: &str = "E6614C311B7A8B2E";
    let main = Computer::new("ways", true);
    let shared = main.shared();
    let [node, by_pad, by_dock] = [NODE_SERIAL, PAD, DOCK].map(|serial| {
        let key = main.keys.key_or_new(serial).unwrap();
        FakeNode::connect_as(main.listener.local_addr(), serial, &key)
    });
    let there = |serial: &str| {
        let link = shared.model().node_link(serial);
        link.is_some_and(|(_, firmware)| firmware.is_some())
    };
    wait_until("the nodes", || {
        [NODE_SERIAL, PAD, DOCK].into_iter().all(there)
    });
    let controller = pad(2, 0x09CC, "Pad");
    let text = address(&controller.address);
    let docked = json!({ "computer": format!("node:{DOCK}") });
    patch_device(&main.options, &controller, &docked);
    let both = json!({"name": "Switch", "kind": "switch2", "nodes": [PAD], "usb": [DOCK]});
    shared.add_console_name(&both).unwrap();
    let place = format!("node:{PAD}");
    assert_eq!(shared.config().device(&text).computer, place);

    let status = |attached: bool| Message::ConsoleStatus {
        attached,
        asleep: false,
        asked: u8::from(attached),
    };
    by_pad.give(status(false));
    by_pad.give(Message::PadStatus(PadLink::Away));
    by_dock.give(status(true));
    node.give(Message::DevConnected(controller));
    let plays = |at: &FakeNode| {
        node.give(Message::InputReport {
            dev: 2,
            report: vec![1, 0x80, 0x80, 0x80, 0x80, 0x28, 0, 0, 0, 0],
        });
        let inputs = at.got.try_iter().filter_map(|message| match message {
            Message::ConsoleInput(input) => input.slots[0],
            _ => None,
        });
        let last = inputs.last();
        last.is_some_and(|pad| pad.buttons == blueteeth::console::pro_button::A)
    };
    let shown = || {
        let state = shared.state_now();
        let device = &state["devices"][0];
        (device["plays_on"].clone(), device["console_node"].clone())
    };
    wait_until("A through the dock", || plays(&by_dock));
    wait_until("the window", || shown() == (json!(place), json!(DOCK)));

    // Taken out of the dock, and put back.
    by_dock.give(status(false));
    wait_until("A by Bluetooth", || plays(&by_pad));
    wait_until("the window", || shown() == (json!(place), json!(PAD)));
    by_dock.give(status(true));
    wait_until("A through the dock again", || plays(&by_dock));
    drop((node, by_pad, by_dock));
    main.close();
}
