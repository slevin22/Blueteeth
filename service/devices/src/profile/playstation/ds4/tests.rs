use std::sync::mpsc;

use super::*;
use crate::descriptors::served;
use crate::hid_report::InputMap;
use crate::tunnel::message::Transport;

fn ds4() -> DevConnected {
    DevConnected {
        dev: 3,
        transport: Transport::Classic,
        address_type: 0,
        address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1],
        id_source: IdSource::UsbIf,
        vendor_id: SONY_VENDOR_ID,
        product_id: 0x09CC,
        version: 0x0100,
        name: "Wireless Controller".to_owned(),
        descriptor: vec![0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0xC0],
    }
}

fn built() -> (VirtualDevice, Converter, mpsc::Receiver<Message>) {
    let (tx, rx) = mpsc::channel();
    let (device, converter) = build(&ds4(), tx, TuningCell::default()).unwrap();
    (device, converter, rx)
}

fn sent(rx: &mpsc::Receiver<Message>) -> Vec<Vec<u8>> {
    rx.try_iter()
        .map(|m| match m {
            Message::OutputReport {
                dev: 3,
                report_type: 2,
                report,
            } => report,
            other => panic!("unexpected {other:?}"),
        })
        .collect()
}

/// A full Bluetooth 0x11 report with a CRC: `common` is the 32-byte
/// block, touch frame n (1-4) filled with byte n.
fn bt_full(common: &[u8; 32], frames: u8) -> Vec<u8> {
    let mut bt = vec![0u8; 78];
    bt[0] = 0x11;
    bt[1] = 0xC0;
    bt[3..35].copy_from_slice(common);
    bt[35] = frames;
    for n in 0..4u8 {
        let at = 36 + 9 * usize::from(n);
        bt[at..at + 9].fill(n + 1);
    }
    put_crc(seed::INPUT, &mut bt);
    bt
}

#[test]
fn recognises_both_ds4s_only() {
    assert!(matches(&ds4()));
    assert!(matches(&DevConnected {
        product_id: 0x05C4,
        ..ds4()
    }));
    assert!(!matches(&DevConnected {
        product_id: 0x0CE6,
        ..ds4()
    }));
    assert!(!matches(&DevConnected {
        id_source: IdSource::BluetoothSig,
        ..ds4()
    }));
}

#[test]
fn descriptor_is_a_64_byte_gamepad() {
    let map = InputMap::parse(REPORT_DESCRIPTOR).unwrap();
    assert_eq!(map.applications, vec![(1, 5)]);
    assert_eq!(map.input_ids, vec![1]);
    let bits: u32 = map
        .fields
        .iter()
        .map(|f| f.bit_offset + f.bit_size)
        .max()
        .unwrap();
    assert_eq!(bits, 63 * 8);
    assert!(map.feature_ids.contains(&0x02) && map.feature_ids.contains(&0x12));
}

#[test]
fn connecting_switches_the_pad_to_full_reports() {
    let (_device, _converter, rx) = built();
    let reports = sent(&rx);
    assert_eq!(reports.len(), 1);
    let bt = &reports[0];
    assert_eq!(bt.len(), 78);
    assert_eq!(&bt[..4], &[0x11, 0xC4, 0x00, 0x07]);
    assert_eq!(&bt[8..11], &DEFAULT_LIGHTBAR);
    assert!(crc_ok(seed::OUTPUT, bt));
}

#[test]
fn a_player_slot_sets_only_the_light_bar_colour() {
    let (_device, mut converter, rx) = built();
    sent(&rx); // the switch to full reports
    converter.show_player(crate::profile::playstation::lightbar(2));
    let reports = sent(&rx);
    assert_eq!(reports.len(), 1);
    // Light bar colour flag only: the motors aren't touched.
    assert_eq!(
        &reports[0][..11],
        &[0x11, 0xC4, 0, VALID_LIGHTBAR, 0, 0, 0, 0, 0xC0, 0x00, 0x00]
    );
    assert!(crc_ok(seed::OUTPUT, &reports[0]));
    // Asking again for full reports keeps the player's colour.
    converter.last_switch = None;
    converter.input(&[0x01, 0x80, 0x80, 0x80, 0x80, 0x08, 0, 0, 0, 0]);
    let reports = sent(&rx);
    assert_eq!(reports[0][3], VALID_ALL);
    assert_eq!(&reports[0][8..11], &[0xC0, 0x00, 0x00]);
    // As an Xbox 360 controller too: no game sets it then.
    let (tx, rx) = mpsc::channel();
    let (_device, mut xbox) = build_xbox360(&ds4(), tx, TuningCell::default()).unwrap();
    sent(&rx);
    xbox.show_player([1, 2, 3]);
    let reports = sent(&rx);
    assert_eq!(reports.len(), 1);
    assert!(reports[0].windows(3).any(|part| part == [1, 2, 3]));
}

#[test]
fn full_report_becomes_usb_with_the_newest_touches() {
    let (_device, mut converter, _rx) = built();
    let mut common = [0u8; 32];
    for (i, b) in common.iter_mut().enumerate() {
        *b = i as u8 + 0x40;
    }
    common[30] |= STATUS_DISCONNECTED; // status1 (USB 31)
    let (endpoint, usb) = converter.input(&bt_full(&common, 4)).unwrap();
    assert_eq!(endpoint, IN_ENDPOINT);
    assert_eq!(usb.len(), 64);
    assert_eq!(usb[0], 0x01);
    assert_eq!(&usb[1..31], &common[..30]);
    assert_eq!(usb[31] & STATUS_DISCONNECTED, 0);
    assert_eq!(usb[33], 3);
    assert_eq!(&usb[34..43], &[2; 9]); // frames 2, 3, 4
    assert_eq!(&usb[52..61], &[4; 9]);

    let (_, usb) = converter.input(&bt_full(&common, 1)).unwrap();
    assert_eq!((usb[33], usb[34]), (1, 1)); // frames 1-3
}

#[test]
fn reduced_report_gives_controls_and_asks_again_later() {
    let (_device, mut converter, rx) = built();
    sent(&rx);
    let bt = [0x01, 0x10, 0x20, 0x30, 0x40, 0x28, 0x01, 0x04, 0xFF, 0x00];
    let (_, usb) = converter.input(&bt).unwrap();
    assert_eq!(&usb[..10], &bt);
    let rest = |i: &usize| !TOUCH_POINTS_AT.contains(i) && *i != STATUS_AT;
    assert!((10..64).filter(rest).all(|i| usb[i] == 0));
    assert!(sent(&rx).is_empty()); // asked less than a second ago
    converter.last_switch = Instant::now().checked_sub(SWITCH_RETRY);
    converter.input(&bt).unwrap();
    assert_eq!(sent(&rx).len(), 1);
    assert!(converter.input(&[0x11, 0x80]).is_none()); // too short
}

#[test]
fn reports_without_touch_or_battery_say_not_touching_and_the_last_battery() {
    let (_device, mut converter, _rx) = built();
    let points = |usb: &[u8]| TOUCH_POINTS_AT.map(|at| usb[at] & 0x80);
    let reduced = [0x01, 0x80, 0x80, 0x80, 0x80, 0x08, 0, 0, 0, 0];
    for usb in [converter.input(&reduced).unwrap().1, converter.neutral().1] {
        assert_eq!(points(&usb), [0x80; 6]);
        assert_eq!(usb[STATUS_AT], STATUS_UNKNOWN, "not an empty battery");
    }
    let mut common = [0u8; 32];
    common[STATUS_AT - 1] = 0x06;
    converter.input(&bt_full(&common, 0)).unwrap();
    assert_eq!(converter.neutral().1[STATUS_AT], 0x06);
    assert_eq!(converter.input(&reduced).unwrap().1[STATUS_AT], 0x06);
}

#[test]
fn host_output_becomes_bluetooth_once_per_change() {
    let (tx, rx) = mpsc::channel();
    let mut handler = Handler {
        dev: 3,
        outputs: tx,
        address: ds4().address,
        shared: Arc::default(),
        last_output: None,
        tuning: TuningCell::default(),
    };
    // Rumble 0x10 (weak) 0x80 (strong), lightbar red.
    let mut usb = vec![0u8; 32];
    usb[..9].copy_from_slice(&[0x05, 0x03, 0, 0, 0x10, 0x80, 0xFF, 0, 0]);
    handler.interrupt_out(OUT_ENDPOINT, &usb);
    handler.interrupt_out(OUT_ENDPOINT, &usb);
    handler.set_report(0, ReportType::Output, 5, &usb);
    let reports = sent(&rx);
    assert_eq!(reports.len(), 1);
    assert_eq!(
        &reports[0][..11],
        &[0x11, 0xC4, 0, 0x03, 0, 0, 0x10, 0x80, 0xFF, 0, 0]
    );
    assert!(crc_ok(seed::OUTPUT, &reports[0]));
}

#[test]
fn as_xbox360_reads_the_controls_and_sends_only_rumble() {
    let (tx, rx) = mpsc::channel();
    let (device, mut converter) = build_xbox360(&ds4(), tx, TuningCell::default()).unwrap();
    let exported = device.exported("1-1", 1, 1);
    assert_eq!((exported.vendor_id, exported.product_id), (0x045E, 0x028E));
    assert_eq!(converter.family(), "Xbox 360 controller, from DualShock 4");
    assert_eq!(converter.wanted_reports(), vec![(3, 0x05)]);
    assert_eq!(sent(&rx).len(), 1); // the switch to full reports

    // Full report: left stick full left and up, cross + hat east,
    // Options, PS, L2 half.
    let mut common = [0u8; 32];
    common[..4].copy_from_slice(&[0x00, 0x00, 0x80, 0x80]);
    common[4] = 0x20 | 0x02;
    common[5] = 0x20;
    common[6] = 0x01;
    common[7] = 0x80;
    let (endpoint, report) = converter.input(&bt_full(&common, 0)).unwrap();
    assert_eq!(endpoint, xbox360::IN_ENDPOINT);
    let expected = xbox360::State {
        buttons: xbox360::button::A
            | xbox360::button::DPAD_RIGHT
            | xbox360::button::START
            | xbox360::button::GUIDE,
        left_trigger: 0x80,
        left_x: -32768,
        left_y: 32767,
        ..Default::default()
    };
    assert_eq!(report, expected.report().to_vec());
    // A reduced report too.
    let bt = [0x01, 0x80, 0x80, 0x80, 0x80, 0x08, 0x02, 0x00, 0x00, 0xFF];
    let (_, report) = converter.input(&bt).unwrap();
    let expected = xbox360::State {
        buttons: xbox360::button::RB,
        right_trigger: 0xFF,
        ..Default::default()
    };
    assert_eq!(report, expected.report().to_vec());

    let (tx, rx) = mpsc::channel();
    let mut handler = XboxHandler {
        dev: 3,
        outputs: tx,
        shared: Arc::default(),
        last: None,
        tuning: TuningCell::default(),
    };
    handler.interrupt_out(2, &[0x00, 0x08, 0x00, 0xC0, 0x30, 0, 0, 0]);
    handler.interrupt_out(2, &[0x00, 0x08, 0x00, 0xC0, 0x30, 0, 0, 0]);
    handler.interrupt_out(2, &[0x01, 0x03, 0x06]); // LEDs: ignored
    let reports = sent(&rx);
    assert_eq!(reports.len(), 1);
    // Only the rumble flag; weak (right) then strong (left) motor.
    assert_eq!(
        &reports[0][..9],
        &[0x11, 0xC4, 0, 0x01, 0, 0, 0x30, 0xC0, 0]
    );
    assert!(crc_ok(seed::OUTPUT, &reports[0]));
}

#[test]
fn rumble_strength_scales_both_motors_in_both_presentations() {
    let quarter = TuningCell::new(crate::profile::tuning::Tuning {
        rumble: 25,
        ..crate::profile::tuning::Tuning::default()
    });
    let (tx, rx) = mpsc::channel();
    let mut handler = Handler {
        dev: 3,
        outputs: tx,
        address: ds4().address,
        shared: Arc::default(),
        last_output: None,
        tuning: quarter.clone(),
    };
    let mut usb = vec![0u8; 32];
    usb[..9].copy_from_slice(&[0x05, 0x03, 0, 0, 0x40, 0xFF, 0xFF, 0, 0]);
    handler.interrupt_out(OUT_ENDPOINT, &usb);
    let reports = sent(&rx);
    // Weak 0x40 → 0x10, strong 0xFF → 0x40; the light bar untouched.
    assert_eq!(
        &reports[0][..9],
        &[0x11, 0xC4, 0, 0x03, 0, 0, 0x10, 0x40, 0xFF]
    );
    assert!(crc_ok(seed::OUTPUT, &reports[0]));

    let (tx, rx) = mpsc::channel();
    let mut xbox = XboxHandler {
        dev: 3,
        outputs: tx,
        shared: Arc::default(),
        last: None,
        tuning: quarter,
    };
    xbox.interrupt_out(2, &[0x00, 0x08, 0x00, 0xFF, 0x40, 0, 0, 0]);
    assert_eq!(&sent(&rx)[0][..8], &[0x11, 0xC4, 0, 0x01, 0, 0, 0x10, 0x40]);
}

#[test]
fn identify_rumbles_and_flashes_the_light_bar_then_restores_it() {
    let (_device, mut converter, rx) = built();
    let _ = sent(&rx);
    converter.show_player(crate::profile::playstation::lightbar(2));
    converter.identify(true);
    converter.identify(false);
    let reports = sent(&rx);
    assert_eq!(reports.len(), 3);
    // Rumble and light bar flags; both motors; white.
    assert_eq!(
        &reports[1][..11],
        &[0x11, 0xC4, 0, 0x03, 0, 0, 200, 200, 0xFF, 0xFF, 0xFF]
    );
    // Motors off, player 2's red back.
    assert_eq!(
        &reports[2][..11],
        &[0x11, 0xC4, 0, 0x03, 0, 0, 0, 0, 0xC0, 0x00, 0x00]
    );
    assert!(reports.iter().all(|r| crc_ok(seed::OUTPUT, r)));
    // As an Xbox 360 controller: rumble only.
    let (tx, rx) = mpsc::channel();
    let (_device, mut xbox) = build_xbox360(&ds4(), tx, TuningCell::default()).unwrap();
    let _ = sent(&rx);
    xbox.identify(true);
    assert_eq!(
        &sent(&rx)[0][..11],
        &[0x11, 0xC4, 0, 0x01, 0, 0, 200, 200, 0, 0, 0]
    );
}

#[test]
fn the_hosts_output_goes_on_after_identify_and_its_rumble_ends_with_it() {
    let (_device, mut converter, rx) = built();
    let mut handler = Handler {
        dev: 3,
        outputs: converter.outputs.clone(),
        address: ds4().address,
        shared: converter.shared.clone(),
        last_output: None,
        tuning: TuningCell::default(),
    };
    let _ = sent(&rx);
    let mut usb = vec![0u8; 32];
    usb[..9].copy_from_slice(&[0x05, 0x03, 0, 0, 0x10, 0x80, 0xFF, 0, 0]);
    handler.interrupt_out(OUT_ENDPOINT, &usb);
    let hosts = sent(&rx).remove(0);
    converter.identify(true);
    converter.identify(false);
    assert_eq!(sent(&rx).last(), Some(&hosts));
    // Rumble alone leaves the light bar as the host had it.
    let mut alone = vec![0u8; 32];
    alone[..6].copy_from_slice(&[0x05, 0x01, 0, 0, 0x10, 0x80]);
    handler.interrupt_out(OUT_ENDPOINT, &alone);
    let _ = sent(&rx);
    converter.identify(true);
    converter.identify(false);
    assert_eq!(sent(&rx).last(), Some(&hosts));
    // Again after the player number, so the host's light bar stays.
    converter.show_player([0, 0, 0x40]);
    assert_eq!(sent(&rx).last(), Some(&hosts));

    // The host goes: only the motors stop, once.
    handler.detached();
    handler.detached();
    let reports = sent(&rx);
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0][3..8], [0x01, 0, 0, 0, 0]);
    // A pad back later doesn't rumble, but has the host's light bar.
    let _ = converter.rejoin(&ds4(), converter.outputs.clone());
    let reports = sent(&rx);
    assert_eq!(reports.last().unwrap()[6..11], [0, 0, 0xFF, 0, 0]);
    // The next host sends the same.
    handler.interrupt_out(OUT_ENDPOINT, &usb);
    assert_eq!(sent(&rx), [hosts]);
}

#[test]
fn calibration_comes_from_the_pad_once_read() {
    let (_device, mut converter, _rx) = built();
    let mut handler = Handler {
        dev: 3,
        outputs: mpsc::channel().0,
        address: ds4().address,
        shared: converter.shared.clone(),
        last_output: None,
        tuning: TuningCell::default(),
    };
    let ideal = handler.get_report(0, ReportType::Feature, 0x02).unwrap();
    assert_eq!(ideal.len(), 37);
    assert_eq!(&ideal[7..11], &[0xC0, 0x21, 0x40, 0xDE]); // +8640, -8640

    // Bluetooth 0x05: word n (1-18) holds n, then the CRC.
    let mut bt = vec![0u8; 41];
    bt[0] = 0x05;
    for n in 1..=18u8 {
        bt[2 * usize::from(n) - 1] = n;
    }
    put_crc(seed::FEATURE, &mut bt);
    converter.report_reply(0x05, ReplyStatus::Ok, &bt);
    let usb = handler.get_report(0, ReportType::Feature, 0x02).unwrap();
    let words: Vec<u8> = (0..18).map(|i| usb[1 + 2 * i]).collect();
    // BT order: ..., pitch+ (4), yaw+ (5), roll+ (6), pitch- (7), yaw- (8).
    assert_eq!(
        words,
        vec![1, 2, 3, 4, 7, 5, 8, 6, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18]
    );

    // A bad CRC keeps what was there.
    bt[3] ^= 1;
    converter.report_reply(0x05, ReplyStatus::Ok, &bt);
    assert_eq!(
        handler.get_report(0, ReportType::Feature, 0x02).unwrap(),
        usb
    );
}

#[test]
fn addresses_are_answered_and_pairing_writes_dropped() {
    let (tx, rx) = mpsc::channel();
    let mut handler = Handler {
        dev: 3,
        outputs: tx,
        address: ds4().address,
        shared: Arc::default(),
        last_output: None,
        tuning: TuningCell::default(),
    };
    let pairing = handler.get_report(0, ReportType::Feature, 0x12).unwrap();
    assert_eq!(
        pairing,
        vec![0x12, 0xA1, 0x00, 0x00, 0xC1, 0xCD, 0x28, 0x08, 0x25, 0x00, 0, 0, 0, 0, 0, 0]
    );
    assert_eq!(
        handler
            .get_report(0, ReportType::Feature, 0x81)
            .unwrap()
            .len(),
        7
    );
    assert!(handler.get_report(0, ReportType::Feature, 0xA3).is_none()); // not read yet
    assert!(handler.get_report(0, ReportType::Feature, 0xF1).is_none());
    handler.set_report(0, ReportType::Feature, 0x13, &[0x13; 23]);
    handler.set_report(0, ReportType::Feature, 0x14, &[0x14; 17]);
    assert!(rx.try_iter().next().is_none());
}

#[test]
fn serves_its_descriptors_unchanged() {
    let mut device = built().0;
    let served = served::read(&mut device);
    #[rustfmt::skip]
        let device_descriptor: [u8; 18] = [0x12, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x40, 0x4C, 0x05, 0xCC, 0x09, 0x00, 0x01, 0x01, 0x02, 0x03, 0x01];
    #[rustfmt::skip]
        let configuration: [u8; 41] = [0x09, 0x02, 0x29, 0x00, 0x01, 0x01, 0x00, 0x80, 0xFA, 0x09, 0x04, 0x00, 0x00, 0x02, 0x03, 0x00, 0x00, 0x00, 0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0xB8, 0x00, 0x07, 0x05, 0x84, 0x03, 0x40, 0x00, 0x05, 0x07, 0x05, 0x03, 0x03, 0x40, 0x00, 0x05];
    #[rustfmt::skip]
        let hid: [u8; 9] = [0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0xB8, 0x00];
    assert_eq!(served.device, device_descriptor);
    assert_eq!(served.configuration, configuration);
    assert_eq!(served.hid, hid);
    assert_eq!(served.report, REPORT_DESCRIPTOR);
    assert_eq!(
        served.strings,
        ["Blueteeth", "Wireless Controller", "28CDC10000A1"]
    );
}
