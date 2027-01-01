use std::sync::mpsc;
use std::time::Duration;

use super::*;
use crate::tunnel::message::Transport;
use crate::usbip::{Direction, SubmitCommand};

fn dev(vendor_id: u16, product_id: u16, name: &str, descriptor: &[u8]) -> DevConnected {
    DevConnected {
        dev: 1,
        transport: Transport::Classic,
        address_type: 0,
        address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1],
        id_source: IdSource::UsbIf,
        vendor_id,
        product_id,
        version: 0x0100,
        name: name.to_owned(),
        descriptor: descriptor.to_vec(),
    }
}

const GAMEPAD: [u8; 7] = [0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0xC0];
#[rustfmt::skip]
    const KEYBOARD: [u8; 23] = [
        0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0x05, 0x07, 0x19, 0xE0, 0x29, 0xE7,
        0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x08, 0x81, 0x02, 0xC0,
    ];

fn presented(dev: &DevConnected, xbox360: bool) -> Presented {
    let choices = Choices {
        xbox360,
        ..Choices::default()
    };
    build(dev, mpsc::channel().0, &choices).unwrap()
}

fn ids(presented: &Presented) -> (u16, u16) {
    let exported = presented.device.exported("1-1", 1, 1);
    (exported.vendor_id, exported.product_id)
}

#[test]
fn xbox360_presents_playstation_and_switch_controllers_as_one() {
    for (dev, native, family) in [
        (
            dev(0x054C, 0x09CC, "Wireless Controller", &GAMEPAD),
            "DualShock 4",
            "Xbox 360 controller, from DualShock 4",
        ),
        (
            dev(0x054C, 0x0CE6, "DualSense Wireless Controller", &GAMEPAD),
            "DualSense",
            "Xbox 360 controller, from DualSense",
        ),
        (
            dev(0x057E, 0x2009, "Pro Controller", &GAMEPAD),
            "Switch Pro Controller",
            "Xbox 360 controller, from Switch Pro Controller",
        ),
        (
            dev(0x057E, 0x2006, "Joy-Con (L)", &GAMEPAD),
            "Switch Pro Controller, from Joy-Con",
            "Xbox 360 controller, from Joy-Con",
        ),
    ] {
        assert_eq!(xbox360_option(&dev), Xbox360Option::Available);
        let own = presented(&dev, false);
        assert_eq!(own.converter.family(), native);
        assert_ne!(ids(&own), (0x045E, 0x028E));
        let xbox = presented(&dev, true);
        assert_eq!(xbox.converter.family(), family);
        assert_eq!(ids(&xbox), (0x045E, 0x028E));
        assert_eq!(
            xbox.converter.neutral(),
            Some((
                crate::xbox360::IN_ENDPOINT,
                crate::xbox360::State::default().report().to_vec()
            ))
        );
    }
}

#[test]
fn player_numbers_go_to_lights_nothing_else_sets() {
    for (dev, native) in [
        (dev(0x054C, 0x09CC, "Wireless Controller", &GAMEPAD), true),
        (
            dev(0x054C, 0x0CE6, "DualSense Wireless Controller", &GAMEPAD),
            true,
        ),
        (dev(0x057E, 0x2009, "Pro Controller", &GAMEPAD), true),
        (dev(0x057E, 0x2006, "Joy-Con (L)", &GAMEPAD), true),
        (
            dev(0x057E, 0x0330, "Nintendo RVL-CNT-01-UC", &GAMEPAD),
            false,
        ),
        (dev(0x046D, 0xB35B, "Keyboard", &KEYBOARD), false),
    ] {
        let mut own = presented(&dev, false);
        assert_eq!(
            own.converter.show_player(2, [1, 2, 3]),
            native,
            "{}",
            dev.name
        );
        let mut xbox = presented(&dev, true);
        // Windows' number, but on a light bar.
        let bar = dev.vendor_id == 0x054C;
        assert_eq!(
            xbox.converter.show_player(2, [1, 2, 3]),
            bar,
            "{}",
            dev.name
        );
    }
}

#[test]
fn nintendo_face_buttons_and_the_dead_zone_follow_the_tuning() {
    let wii = dev(0x057E, 0x0330, "Nintendo RVL-CNT-01-UC", &GAMEPAD);
    let mut presented = presented(&wii, false);
    // Report 0x34: left stick a little right of centre, A (the right
    // face button) held; buttons are low-active.
    let mut report = vec![0x34, 0, 0];
    report.extend_from_slice(&[0x40, 0x08, 0, 0x08, 0, 0x08, 0, 0x08, 0xFF, !0x10, 0xFF]);
    let mut read = |tuning: Tuning| {
        let (_, out) = presented.converter.input(report.clone(), tuning).unwrap();
        let state = xbox360::State::parse(&out).unwrap();
        assert_eq!(presented.converter.controls(&out), Some(state));
        state
    };
    let by_position = read(Tuning::default());
    assert_eq!(
        by_position.buttons,
        xbox360::button::B,
        "A on the right is B"
    );
    assert_eq!(by_position.left_x, 2047);
    let by_label = read(Tuning {
        by_label: true,
        deadzone: 10,
        ..Tuning::default()
    });
    assert_eq!(by_label.buttons, xbox360::button::A, "A is A");
    assert_eq!(by_label.left_x, 0, "inside the dead zone");
    // A profile goes by where the button is, by label or not: B, the
    // right one, does nothing.
    let none = [("B".to_owned(), remap::NOTHING.to_owned())].into();
    for by_label in [false, true] {
        let tuning = Tuning {
            by_label,
            buttons: remap::ButtonMap::new(&none),
            ..Tuning::default()
        };
        let (_, mut out) = presented.converter.input(report.clone(), tuning).unwrap();
        presented.converter.remap(&mut out, &tuning);
        let state = xbox360::State::parse(&out).unwrap();
        assert_eq!(state.buttons, 0, "by label: {by_label}");
    }
    // Nothing to read in a passed-through device.
    let keyboard = dev(0x046D, 0xB35B, "Keyboard", &KEYBOARD);
    let mut through = presented_passthrough(&keyboard);
    let tuned = Tuning {
        by_label: true,
        deadzone: 30,
        ..Tuning::default()
    };
    let (_, out) = through.converter.input(vec![1, 2, 3], tuned).unwrap();
    assert_eq!(out, vec![1, 2, 3]);
    assert_eq!(through.converter.controls(&out), None);
    assert!(!through.converter.identify(true, 1, &mpsc::channel().0));
}

fn presented_passthrough(dev: &DevConnected) -> Presented {
    build(dev, mpsc::channel().0, &Choices::default()).unwrap()
}

#[test]
fn native_xbox_360_profiles_are_the_same_either_way() {
    let wii = dev(0x057E, 0x0330, "Nintendo RVL-CNT-01-UC", &GAMEPAD);
    assert_eq!(xbox360_option(&wii), Xbox360Option::Native);
    for xbox360 in [false, true] {
        let presented = presented(&wii, xbox360);
        assert_eq!(ids(&presented), (0x045E, 0x028E));
        assert!(matches!(presented.converter, Converter::Wii(_)));
    }
}

#[test]
fn a_keyboard_set_to_xbox360_is_passed_through_as_native() {
    let keyboard = dev(0x046D, 0xB35B, "Keyboard", &KEYBOARD);
    assert_eq!(xbox360_option(&keyboard), Xbox360Option::NotApplicable);
    let presented = presented(&keyboard, true);
    assert!(matches!(presented.converter, Converter::Passthrough));
    assert_eq!(ids(&presented), (0x046D, 0xB35B));
}

#[test]
fn a_dualsenses_touchpad_is_read_and_its_press_is_view_only_where_it_should_be() {
    use crate::touchpad::{TouchTuning, Use};
    let pad = dev(0x054C, 0x0CE6, "DualSense Wireless Controller", &GAMEPAD);
    let choices = Choices {
        xbox360: true,
        ..Choices::default()
    };
    let mut converter = build(&pad, mpsc::channel().0, &choices).unwrap().converter;
    for (now, create, view) in [
        (Use::Button, 0, true),
        (Use::Stick, 0, true),
        (Use::Mouse, 0, false),
        (Use::Mouse, 0x10, true),
        (Use::Off, 0, false),
    ] {
        let mut report = vec![0u8; 78];
        report[0] = 0x31;
        // Byte 1 on is a byte further on than by USB.
        report[2..6].fill(128);
        (report[9], report[10], report[11]) = (8, create, 2);
        report[34..42].copy_from_slice(&[5, 0xC0, 3, 0, 0x80, 0, 0, 0]);
        let tuning = Tuning {
            touch: TouchTuning {
                now,
                ..TouchTuning::default()
            },
            ..Tuning::default()
        };
        let (_, out) = converter.input(report, tuning).unwrap();
        let state = xbox360::State::parse(&out).unwrap();
        let held = state.buttons & xbox360::button::BACK != 0;
        assert_eq!(held, view, "{now:?} {create}");
        let touches = [5, 0xC0, 3, 0, 0x80, 0, 0, 0];
        let read = Pad::read(Some(&touches), 1080.0, true, create != 0);
        assert_eq!(converter.touchpad(), Some(read));
    }
}

#[test]
fn passthrough_wins_over_xbox360() {
    let ds4 = dev(0x054C, 0x09CC, "Wireless Controller", &GAMEPAD);
    let choices = Choices {
        passthrough: vec![(0x054C, 0x09CC)],
        xbox360: true,
        ..Choices::default()
    };
    let presented = build(&ds4, mpsc::channel().0, &choices).unwrap();
    assert!(matches!(presented.converter, Converter::Passthrough));
}

#[test]
fn only_choices_that_matter_for_a_device_change_its_presentation() {
    let plain = Choices::default();
    let xbox = Choices {
        xbox360: true,
        ..Choices::default()
    };
    let single = Choices {
        joycon_single: true,
        ..Choices::default()
    };
    let through = |ids| Choices {
        passthrough: vec![ids],
        ..Choices::default()
    };
    let ds4 = dev(0x054C, 0x09CC, "Wireless Controller", &GAMEPAD);
    assert!(!same_presentation(&ds4, &plain, &xbox));
    assert!(same_presentation(&ds4, &plain, &single), "not a Joy-Con");
    assert!(!same_presentation(&ds4, &plain, &through((0x054C, 0x09CC))));
    assert!(same_presentation(&ds4, &plain, &through((1, 2))));
    let joycon = dev(0x057E, 0x2006, "Joy-Con (L)", &GAMEPAD);
    assert!(!same_presentation(&joycon, &plain, &single));
    assert!(!same_presentation(&joycon, &plain, &xbox));
    let chosen = Choices {
        joycon_partner: Some([1, 2, 3, 4, 5, 6]),
        ..Choices::default()
    };
    assert!(
        !same_presentation(&joycon, &plain, &chosen),
        "a new partner"
    );
    let single_chosen = Choices {
        joycon_single: true,
        ..chosen.clone()
    };
    assert!(
        same_presentation(&joycon, &single, &single_chosen),
        "a single has no partner"
    );
    assert!(same_presentation(&ds4, &plain, &chosen), "not a Joy-Con");
    let pro = dev(0x057E, 0x2009, "Pro Controller", &GAMEPAD);
    assert!(same_presentation(&pro, &plain, &single), "not a Joy-Con");
    let wii = dev(0x057E, 0x0330, "Nintendo RVL-CNT-01-UC", &GAMEPAD);
    assert!(same_presentation(&wii, &plain, &xbox), "already Xbox 360");
    assert!(!same_presentation(&wii, &plain, &through((0x057E, 0x0330))));
    let keyboard = dev(0x046D, 0xB35B, "Keyboard", &KEYBOARD);
    assert!(same_presentation(&keyboard, &plain, &xbox));
    assert!(same_presentation(
        &keyboard,
        &plain,
        &through((0x046D, 0xB35B))
    ));
}

/// The host's output on the virtual device's OUT endpoint.
fn host_sends(presented: &mut Presented, endpoint: u32, data: &[u8]) {
    presented.device.submit(SubmitCommand {
        seqnum: 1,
        devid: 1,
        direction: Direction::Out,
        endpoint,
        transfer_flags: 0,
        transfer_buffer_length: u32::try_from(data.len()).unwrap(),
        interval: 1,
        setup: [0; 8],
        out_data: data.to_vec(),
        packets: Vec::new(),
    });
}

/// `dev` connects, and `before` happens; then it's back after a gap, as
/// the service carries on with it: the virtual device stays.
fn back(
    dev: &DevConnected,
    choices: &Choices,
    before: impl FnOnce(&mut Presented),
) -> (Presented, mpsc::Receiver<Message>) {
    let (tx, rx) = mpsc::channel();
    let mut presented = build(dev, tx.clone(), choices).unwrap();
    before(&mut presented);
    let _ = reports(&rx);
    presented.converter = presented
        .converter
        .rejoin(dev, tx.clone())
        .unwrap_or_else(|| build(dev, tx, choices).unwrap().converter);
    (presented, rx)
}

fn reports(rx: &mpsc::Receiver<Message>) -> Vec<Vec<u8>> {
    rx.try_iter()
        .map(|m| match m {
            Message::OutputReport { report, .. } => report,
            other => panic!("unexpected {other:?}"),
        })
        .collect()
}

const XBOX_RUMBLE_ON: [u8; 8] = [0x00, 0x08, 0x00, 0xFF, 0xFF, 0, 0, 0];
const XBOX_RUMBLE_OFF: [u8; 8] = [0x00, 0x08, 0x00, 0, 0, 0, 0, 0];

#[test]
fn a_steam_controller_back_after_a_gap_rumbles_for_as_long_as_the_host_asks() {
    let dev = dev(0x28DE, 0x1303, "SteamController", &GAMEPAD);
    let rumbles = |rx: &mpsc::Receiver<Message>| {
        let sent = reports(rx);
        sent.iter().filter(|r| r[0] == 0x80 && r[4] != 0).count()
    };
    // The host starts rumbling after it's back.
    let (mut presented, rx) = back(&dev, &Choices::default(), |_| {});
    host_sends(&mut presented, 2, &XBOX_RUMBLE_ON);
    let mut now = Instant::now();
    for _ in 0..20 {
        now += Duration::from_millis(20);
        presented.converter.tick(now);
    }
    assert!(rumbles(&rx) >= 8, "given again while it lasts");
    // It was rumbling all along.
    let (mut presented, rx) = back(&dev, &Choices::default(), |p| {
        host_sends(p, 2, &XBOX_RUMBLE_ON);
    });
    presented
        .converter
        .tick(Instant::now() + Duration::from_millis(50));
    assert!(rumbles(&rx) >= 1, "carried on");
}

#[test]
fn a_wii_u_pro_back_after_a_gap_stops_rumbling_when_the_host_does() {
    let dev = dev(0x057E, 0x0330, "Nintendo RVL-CNT-01-UC", &GAMEPAD);
    let gap = Duration::from_millis(60);
    let (mut presented, rx) = back(&dev, &Choices::default(), |_| {});
    // Its init, each request answered.
    for _ in 0..6 {
        for sent in reports(&rx) {
            let mut answer = vec![0x22, 0, 0, sent[0], 0];
            if sent[0] == 0x17 {
                answer = vec![0x21; 22];
            }
            presented.converter.input(answer, Tuning::default());
        }
        std::thread::sleep(gap);
        presented.converter.tick(Instant::now());
    }
    let _ = reports(&rx);
    host_sends(&mut presented, 2, &XBOX_RUMBLE_ON);
    host_sends(&mut presented, 2, &XBOX_RUMBLE_OFF);
    std::thread::sleep(gap);
    presented.converter.tick(Instant::now());
    let sent = reports(&rx);
    assert_eq!(sent.first().unwrap()[1] & 1, 1, "on at once");
    assert_eq!(sent.last().unwrap()[1] & 1, 0, "and off again");
}

#[test]
fn a_playstation_pad_back_after_a_gap_gets_the_hosts_output_again() {
    let ds4 = dev(0x054C, 0x09CC, "Wireless Controller", &GAMEPAD);
    let mut output = vec![0u8; 32];
    // Rumble and a green light bar.
    output[..9].copy_from_slice(&[0x05, 0x03, 0, 0, 0x10, 0x80, 0, 0xFF, 0]);
    let (mut presented, rx) = back(&ds4, &Choices::default(), |p| {
        host_sends(p, 3, &output);
    });
    presented.converter.show_player(1, [0, 0, 0xC0]);
    let sent = reports(&rx);
    assert_eq!(&sent.last().unwrap()[6..11], &[0x10, 0x80, 0, 0xFF, 0]);

    let dualsense = dev(0x054C, 0x0CE6, "DualSense Wireless Controller", &GAMEPAD);
    let mut output = vec![0u8; 48];
    output[..3].copy_from_slice(&[0x02, 0x04, 0]);
    output[11..14].copy_from_slice(&[0x02, 0x40, 0xA0]); // the right trigger's effect
    let (_presented, rx) = back(&dualsense, &Choices::default(), |p| {
        host_sends(p, 3, &output);
    });
    let sent = reports(&rx);
    assert_eq!(&sent.last().unwrap()[3..50], &output[1..48]);
}

#[test]
fn identify_ends_with_the_connection() {
    for dev in [
        dev(0x28DE, 0x1303, "SteamController", &GAMEPAD),
        dev(0x057E, 0x0330, "Nintendo RVL-CNT-01-UC", &GAMEPAD),
        dev(0x057E, 0x2009, "Pro Controller", &GAMEPAD),
    ] {
        let choices = Choices {
            xbox360: true,
            ..Choices::default()
        };
        let (mut presented, rx) = back(&dev, &choices, |p| {
            p.converter.identify(true, 1, &mpsc::channel().0);
        });
        let mut now = Instant::now();
        for _ in 0..100 {
            now += Duration::from_millis(50);
            presented.converter.tick(now);
        }
        let rumbling = |r: &Vec<u8>| match r[0] {
            0x80 => r[4] != 0,                           // Steam
            0x11 | 0x12 | 0x16 | 0x17 => r[1] & 1 != 0,  // Wii U
            0x01 if dev.vendor_id == 0x057E => r[3] > 1, // Switch
            0x10 if r.len() > 2 => r[3] > 1,
            0x10 => r[1] & 1 != 0,
            _ => false,
        };
        assert!(!reports(&rx).iter().any(rumbling), "{}", dev.name);
    }
}
