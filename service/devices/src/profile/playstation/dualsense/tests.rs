use std::sync::mpsc;

use super::*;
use crate::descriptors::served;
use crate::hid_report::InputMap;
use crate::profile::playstation::crc_ok;
use crate::tunnel::message::Transport;

#[test]
fn a_pad_that_comes_back_is_told_all_the_host_set() {
    let mut lights = vec![0u8; report::USB_OUTPUT_LEN];
    lights[0] = report::USB_OUTPUT;
    lights[output::VALID_FLAG1] = output::LIGHTBAR_COLOUR;
    lights[output::LIGHTBAR..output::LIGHTBAR + 3].copy_from_slice(&[1, 2, 3]);
    let mut rumble = vec![0u8; report::USB_OUTPUT_LEN];
    rumble[0] = report::USB_OUTPUT;
    rumble[output::VALID_FLAG0] = output::RUMBLE_V1 | output::LEFT_TRIGGER;
    rumble[output::STRONG_MOTOR] = 90;
    rumble[22] = 7;
    let first = with_earlier(&lights, None);
    let both = with_earlier(&rumble, Some(&first));
    assert_eq!(both[output::LIGHTBAR..output::LIGHTBAR + 3], [1, 2, 3]);
    assert_eq!(both[output::VALID_FLAG1], output::LIGHTBAR_COLOUR);
    assert_eq!((both[output::STRONG_MOTOR], both[22]), (90, 7));
    // Set again, the newer counts.
    lights[output::LIGHTBAR] = 9;
    let all = with_earlier(&lights, Some(&both));
    assert_eq!((all[output::LIGHTBAR], all[output::STRONG_MOTOR]), (9, 90));
}

fn dualsense(product_id: u16) -> DevConnected {
    DevConnected {
        dev: 5,
        transport: Transport::Classic,
        address_type: 0,
        address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1],
        id_source: IdSource::UsbIf,
        vendor_id: SONY_VENDOR_ID,
        product_id,
        version: 0x0100,
        name: "DualSense Wireless Controller".to_owned(),
        descriptor: vec![0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0xC0],
    }
}

fn built() -> (VirtualDevice, Converter, Handler, mpsc::Receiver<Message>) {
    let (tx, rx) = mpsc::channel();
    let (device, converter) = build(&dualsense(DUALSENSE), tx, TuningCell::default()).unwrap();
    let handler = Handler {
        address: dualsense(DUALSENSE).address,
        shared: converter.shared.clone(),
    };
    (device, converter, handler, rx)
}

fn sent(rx: &mpsc::Receiver<Message>) -> Vec<Vec<u8>> {
    rx.try_iter()
        .map(|m| match m {
            Message::OutputReport {
                dev: 5,
                report_type: 2,
                report,
            } => report,
            other => panic!("unexpected {other:?}"),
        })
        .collect()
}

/// A USB output report with rumble `weak`/`strong` and the newer rumble
/// flag, lightbar green.
fn rumble(weak: u8, strong: u8) -> Vec<u8> {
    let mut usb = vec![0u8; 48];
    usb[0] = 0x02;
    usb[1] = 0x02; // haptics select
    usb[2] = 0x04; // lightbar colour
    usb[3] = weak;
    usb[4] = strong;
    usb[39] = output::RUMBLE_V2;
    usb[46] = 0xFF;
    usb
}

#[test]
fn recognises_dualsense_and_edge() {
    assert!(matches(&dualsense(DUALSENSE)));
    assert!(matches(&dualsense(EDGE)));
    assert!(!matches(&dualsense(0x09CC)));
}

#[test]
fn descriptor_is_a_64_byte_gamepad() {
    let map = InputMap::parse(REPORT_DESCRIPTOR).unwrap();
    assert_eq!(map.applications, vec![(1, 5)]);
    let bits = map
        .fields
        .iter()
        .map(|f| f.bit_offset + f.bit_size)
        .max()
        .unwrap();
    assert_eq!(bits, 63 * 8);
    for id in [0x05, 0x09, 0x20] {
        assert!(map.feature_ids.contains(&id));
    }
}

#[test]
fn connecting_switches_modes_and_fades_the_animation() {
    let (_device, _converter, _handler, rx) = built();
    let reports = sent(&rx);
    assert_eq!(reports.len(), 1);
    let bt = &reports[0];
    assert_eq!(bt.len(), 78);
    assert_eq!(&bt[..3], &[0x31, 0x00, 0x10]);
    assert_eq!((bt[41], bt[44]), (output::SETUP_LIGHTBAR, output::FADE_OUT));
    assert!(crc_ok(seed::OUTPUT, bt));
}

#[test]
fn reports_without_touch_or_battery_say_not_touching_and_the_last_battery() {
    let (_device, mut converter, _handler, _rx) = built();
    let points = |usb: &[u8]| TOUCH_POINTS_AT.map(|at| usb[at] & 0x80);
    let reduced = [0x01, 0x80, 0x80, 0x80, 0x80, 0x08, 0, 0, 0, 0];
    for usb in [converter.input(&reduced).unwrap().1, converter.neutral().1] {
        assert_eq!(points(&usb), [0x80; 2]);
        assert_eq!(usb[STATUS_AT], STATUS_UNKNOWN, "not an empty battery");
    }
    let mut full = vec![0u8; 78];
    full[0] = 0x31;
    full[STATUS_AT + 1] = 0x17; // Bluetooth has one more header byte
    converter.input(&full).unwrap();
    assert_eq!(converter.neutral().1[STATUS_AT], 0x17);
    assert_eq!(converter.input(&reduced).unwrap().1[STATUS_AT], 0x17);
}

#[test]
fn full_report_moves_one_byte_earlier() {
    let (_device, mut converter, _handler, _rx) = built();
    let mut bt = vec![0u8; 78];
    bt[0] = 0x31;
    for (i, b) in bt.iter_mut().enumerate().skip(1) {
        *b = i as u8;
    }
    let (endpoint, usb) = converter.input(&bt).unwrap();
    assert_eq!(endpoint, IN_ENDPOINT);
    assert_eq!(usb.len(), 64);
    assert_eq!(usb[0], 0x01);
    assert_eq!(&usb[1..], &bt[2..65]);
    assert!(converter.input(&bt[..64]).is_none());
}

#[test]
fn reduced_report_is_reordered() {
    let (_device, mut converter, _handler, _rx) = built();
    let bt = [0x01, 0x11, 0x22, 0x33, 0x44, 0x28, 0x81, 0x05, 0xAA, 0xBB];
    let (_, usb) = converter.input(&bt).unwrap();
    assert_eq!(
        &usb[..11],
        &[0x01, 0x11, 0x22, 0x33, 0x44, 0xAA, 0xBB, 0, 0x28, 0x81, 0x01]
    );
}

#[test]
fn host_output_goes_once_with_sequence_and_older_rumble_flag() {
    let (_device, _converter, mut handler, rx) = built();
    sent(&rx);
    handler.interrupt_out(OUT_ENDPOINT, &rumble(0x40, 0x80));
    handler.interrupt_out(OUT_ENDPOINT, &rumble(0x40, 0x80));
    handler.set_report(0, ReportType::Output, 2, &rumble(0, 0));
    let reports = sent(&rx);
    assert_eq!(reports.len(), 2);
    let bt = &reports[0];
    // Sequence 1 (the connect output was 0), tag, payload from USB[1].
    assert_eq!(&bt[..7], &[0x31, 0x10, 0x10, 0x03, 0x04, 0x40, 0x80]);
    assert_eq!(bt[3] & output::RUMBLE_V1, output::RUMBLE_V1); // firmware unknown
    assert_eq!((bt[41], bt[48]), (output::RUMBLE_V2, 0xFF));
    assert!(crc_ok(seed::OUTPUT, bt));
    assert_eq!(reports[1][1], 0x20);
}

#[test]
fn new_firmware_keeps_the_hosts_rumble_flags() {
    let (_device, mut converter, mut handler, rx) = built();
    let mut firmware = vec![0u8; 64];
    firmware[0] = 0x20;
    firmware[44..46].copy_from_slice(&0x0230u16.to_le_bytes());
    firmware[60..].fill(0xEE); // the Bluetooth CRC
    converter.report_reply(0x20, ReplyStatus::Ok, &firmware);
    let answer = handler.get_report(0, ReportType::Feature, 0x20).unwrap();
    assert_eq!(&answer[60..], &[0; 4]);
    assert_eq!(&answer[..60], &firmware[..60]);
    sent(&rx);
    handler.interrupt_out(OUT_ENDPOINT, &rumble(1, 2));
    assert_eq!(sent(&rx)[0][3], 0x02);
}

#[test]
fn as_xbox360_reads_the_controls_and_sends_only_rumble() {
    let (tx, rx) = mpsc::channel();
    let (device, mut converter) =
        build_xbox360(&dualsense(EDGE), tx, TuningCell::default()).unwrap();
    let exported = device.exported("1-1", 1, 1);
    assert_eq!((exported.vendor_id, exported.product_id), (0x045E, 0x028E));
    assert_eq!(converter.family(), "Xbox 360 controller, from DualSense");
    assert_eq!(converter.wanted_reports(), vec![(3, 0x20), (3, 0x05)]);
    assert_eq!(sent(&rx).len(), 1); // switch and fade

    // Right stick full right and down, R2, square + triangle, Create,
    // the touchpad click (also Back), R3.
    let mut bt = vec![0u8; 78];
    bt[0] = 0x31;
    bt[2..9].copy_from_slice(&[0x80, 0x80, 0xFF, 0xFF, 0x00, 0xF0, 0x00]);
    bt[9] = 0x10 | 0x80 | 0x08;
    bt[10] = 0x10 | 0x80;
    bt[11] = 0x02;
    let (endpoint, report) = converter.input(&bt).unwrap();
    assert_eq!(endpoint, xbox360::IN_ENDPOINT);
    let expected = xbox360::State {
        buttons: xbox360::button::X
            | xbox360::button::Y
            | xbox360::button::BACK
            | xbox360::button::RIGHT_STICK,
        right_trigger: 0xF0,
        right_x: 32767,
        right_y: -32767,
        ..Default::default()
    };
    assert_eq!(report, expected.report().to_vec());

    let mut handler = XboxHandler {
        shared: converter.shared.clone(),
    };
    handler.interrupt_out(2, &[0x00, 0x08, 0x00, 0xC0, 0x30, 0, 0, 0]);
    handler.interrupt_out(2, &[0x00, 0x08, 0x00, 0xC0, 0x30, 0, 0, 0]);
    let reports = sent(&rx);
    assert_eq!(reports.len(), 1);
    let bt = &reports[0];
    // Firmware unknown: both rumble flags and haptics select; nothing
    // for the lightbar (valid_flag1 clear).
    assert_eq!(&bt[3..7], &[0x03, 0x00, 0x30, 0xC0]);
    assert_eq!((bt[41], bt[44], bt[48]), (output::RUMBLE_V2, 0, 0));
    assert!(crc_ok(seed::OUTPUT, bt));

    // New firmware: only the newer flag.
    let mut firmware = vec![0u8; 64];
    firmware[0] = 0x20;
    firmware[44..46].copy_from_slice(&0x0230u16.to_le_bytes());
    converter.report_reply(0x20, ReplyStatus::Ok, &firmware);
    handler.interrupt_out(2, &[0x00, 0x08, 0x00, 0x00, 0x00, 0, 0, 0]);
    let bt = &sent(&rx)[0];
    assert_eq!(&bt[3..7], &[0x00, 0x00, 0x00, 0x00]);
    assert_eq!(bt[41], output::RUMBLE_V2);
}

#[test]
fn rumble_strength_scales_the_hosts_motors_and_changes_at_once() {
    let (_device, converter, mut handler, rx) = built();
    sent(&rx);
    let half = crate::profile::tuning::Tuning {
        rumble: 50,
        ..crate::profile::tuning::Tuning::default()
    };
    lock(&converter.shared).tuning.set(half);
    handler.interrupt_out(OUT_ENDPOINT, &rumble(0x80, 0xFF));
    let bt = &sent(&rx)[0];
    // Weak 0x80 → 0x40, strong 0xFF → 0x80; the light bar as the host set it.
    assert_eq!(&bt[5..7], &[0x40, 0x80]);
    assert_eq!(bt[48], 0xFF);
    assert!(crc_ok(seed::OUTPUT, bt));
    // As an Xbox 360 controller, at 0 %: nothing moves.
    let (tx, rx) = mpsc::channel();
    let off = TuningCell::new(crate::profile::tuning::Tuning { rumble: 0, ..half });
    let (_device, xbox) = build_xbox360(&dualsense(DUALSENSE), tx, off).unwrap();
    sent(&rx);
    let mut handler = XboxHandler {
        shared: xbox.shared.clone(),
    };
    handler.interrupt_out(2, &[0x00, 0x08, 0x00, 0xFF, 0xFF, 0, 0, 0]);
    assert_eq!(&sent(&rx)[0][5..7], &[0, 0]);
}

#[test]
fn triggers_are_free_again_when_the_host_has_gone() {
    let (_device, _converter, mut handler, rx) = built();
    let mut usb = vec![0u8; 48];
    usb[0] = 0x02;
    usb[1] = output::RIGHT_TRIGGER;
    usb[11] = 0x01;
    usb[13] = 0xFF;
    handler.interrupt_out(OUT_ENDPOINT, &usb);
    sent(&rx);
    handler.detached();
    handler.detached();
    let reports = sent(&rx);
    assert_eq!(reports.len(), 1, "once");
    let bt = &reports[0];
    let both = output::RIGHT_TRIGGER | output::LEFT_TRIGGER;
    assert_eq!(bt[3] & both, both);
    assert_eq!((bt[13], bt[15], bt[24]), (0x05, 0, 0x05));
}

#[test]
fn identify_rumbles_lights_everything_then_gives_the_lights_back() {
    let (_device, mut converter, mut handler, rx) = built();
    converter.show_player(1, crate::profile::playstation::lightbar(1));
    handler.interrupt_out(OUT_ENDPOINT, &rumble(0, 0));
    sent(&rx);
    converter.identify(true);
    let on = sent(&rx);
    assert_eq!(on.len(), 1);
    // Motors at the identify speed, all five LEDs, a white light bar.
    assert_eq!(&on[0][5..7], &[200, 200]);
    assert_eq!(on[0][41], output::RUMBLE_V2);
    assert_eq!(on[0][46], 0x1F);
    assert_eq!(&on[0][47..50], &[0xFF; 3]);
    converter.identify(false);
    let off = sent(&rx);
    // Motors off, player 1's lights, then the host's own output.
    assert_eq!(off.len(), 3);
    assert_eq!(&off[0][5..7], &[0, 0]);
    assert_eq!(off[1][46], 0x04);
    assert_eq!(off[2][48], 0xFF);
    assert!(off.iter().all(|bt| crc_ok(seed::OUTPUT, bt)));
}

#[test]
fn the_hosts_rumble_ends_with_the_host() {
    let (_device, converter, mut handler, rx) = built();
    let _ = sent(&rx);
    handler.interrupt_out(OUT_ENDPOINT, &rumble(10, 90));
    let _ = sent(&rx);
    handler.detached();
    handler.detached();
    let reports = sent(&rx);
    assert_eq!(reports.len(), 1, "once");
    assert_eq!(reports[0][5..7], [0, 0]);
    // A pad back later doesn't rumble, but has the host's light bar.
    let outputs = lock(&converter.shared).outputs.clone();
    let _ = converter.rejoin(&dualsense(DUALSENSE), outputs);
    let back = sent(&rx);
    let back = back.last().unwrap();
    assert_eq!((back[5], back[6], back[48]), (0, 0, 0xFF));
    // The next host sends the same.
    handler.interrupt_out(OUT_ENDPOINT, &rumble(10, 90));
    assert_eq!(sent(&rx)[0][5..7], [10, 90]);
}

#[test]
fn features_are_answered_and_risky_writes_dropped() {
    let (_device, mut converter, mut handler, rx) = built();
    let calibration = handler.get_report(0, ReportType::Feature, 0x05).unwrap();
    assert_eq!(calibration.len(), 41);
    assert_eq!(&calibration[7..9], &8640i16.to_le_bytes());
    let firmware = handler.get_report(0, ReportType::Feature, 0x20).unwrap();
    assert_eq!(&firmware[44..46], &[0x24, 0x02]);
    let pairing = handler.get_report(0, ReportType::Feature, 0x09).unwrap();
    assert_eq!(pairing.len(), 20);
    assert_eq!(&pairing[..7], &[0x09, 0xA1, 0x00, 0x00, 0xC1, 0xCD, 0x28]);
    assert!(handler.get_report(0, ReportType::Feature, 0xF0).is_none());

    let mut real = vec![0x05; 41];
    real[37..].fill(0xEE);
    converter.report_reply(0x05, ReplyStatus::Ok, &real);
    let calibration = handler.get_report(0, ReportType::Feature, 0x05).unwrap();
    assert_eq!(&calibration[..37], &real[..37]);
    assert_eq!(&calibration[37..], &[0; 4]);

    sent(&rx);
    for id in [0x08, 0x0A, 0xF4, 0xF5] {
        handler.set_report(0, ReportType::Feature, id, &[id; 8]);
    }
    assert!(sent(&rx).is_empty());
}

#[test]
fn a_player_slot_sets_the_player_leds_and_light_bar_after_the_animation_too() {
    let (_device, mut converter, mut handler, rx) = built();
    sent(&rx);
    converter.show_player(3, crate::profile::playstation::lightbar(3));
    let reports = sent(&rx);
    assert_eq!(reports.len(), 1);
    // Bluetooth byte = USB byte + 2. No rumble or trigger flags.
    let bt = &reports[0];
    assert_eq!(
        (bt[3], bt[4], bt[41]),
        (0, output::LIGHTBAR_COLOUR | output::PLAYER_INDICATOR, 0)
    );
    assert_eq!(bt[46], 0x15, "player 3: outer two and centre");
    assert_eq!(&bt[47..50], &[0x00, 0xC0, 0x00], "green");
    assert!(crc_ok(seed::OUTPUT, bt));
    assert_eq!((player_leds(1), player_leds(8)), (0x04, 0x0F));
    // After the connect animation: the player's output again, then the
    // host's last, which wins.
    handler.interrupt_out(OUT_ENDPOINT, &rumble(0, 0));
    sent(&rx);
    converter.connected = Instant::now().checked_sub(ANIMATION).unwrap();
    let mut full = vec![0u8; 78];
    full[0] = 0x31;
    converter.input(&full).unwrap();
    let again = sent(&rx);
    assert_eq!(again.len(), 2);
    assert_eq!(again[0][46], 0x15);
    assert_eq!(again[1][48], 0xFF, "the host's green");
    // As an Xbox 360 controller too: no game sets them then.
    let (tx, rx) = mpsc::channel();
    let (_device, mut xbox) =
        build_xbox360(&dualsense(DUALSENSE), tx, TuningCell::default()).unwrap();
    sent(&rx);
    xbox.show_player(1, [1, 2, 3]);
    let reports = sent(&rx);
    assert_eq!(reports.len(), 1);
    assert!(reports[0].windows(3).any(|part| part == [1, 2, 3]));
}

#[test]
fn host_output_is_sent_again_after_the_animation() {
    let (_device, mut converter, mut handler, rx) = built();
    handler.interrupt_out(OUT_ENDPOINT, &rumble(0, 0));
    sent(&rx);
    let mut bt = vec![0u8; 78];
    bt[0] = 0x31;
    converter.input(&bt).unwrap();
    assert!(sent(&rx).is_empty()); // too soon
    converter.connected = Instant::now().checked_sub(ANIMATION).unwrap();
    converter.input(&bt).unwrap();
    converter.input(&bt).unwrap();
    assert_eq!(sent(&rx).len(), 1); // once
}

#[test]
fn serves_its_descriptors_unchanged() {
    let mut device = built().0;
    let served = served::read(&mut device);
    #[rustfmt::skip]
        let device_descriptor: [u8; 18] = [0x12, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x40, 0x4C, 0x05, 0xE6, 0x0C, 0x00, 0x01, 0x01, 0x02, 0x03, 0x01];
    #[rustfmt::skip]
        let configuration: [u8; 41] = [0x09, 0x02, 0x29, 0x00, 0x01, 0x01, 0x00, 0x80, 0xFA, 0x09, 0x04, 0x00, 0x00, 0x02, 0x03, 0x00, 0x00, 0x00, 0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0xBA, 0x00, 0x07, 0x05, 0x84, 0x03, 0x40, 0x00, 0x06, 0x07, 0x05, 0x03, 0x03, 0x40, 0x00, 0x06];
    #[rustfmt::skip]
        let hid: [u8; 9] = [0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0xBA, 0x00];
    assert_eq!(served.device, device_descriptor);
    assert_eq!(served.configuration, configuration);
    assert_eq!(served.hid, hid);
    assert_eq!(served.report, REPORT_DESCRIPTOR);
    assert_eq!(
        served.strings,
        ["Blueteeth", "DualSense Wireless Controller", "28CDC10000A1"]
    );
}

#[test]
fn the_edge_polls_every_frame() {
    let mut device = {
        let (tx, _rx) = mpsc::channel();
        build(&dualsense(EDGE), tx, TuningCell::default())
            .unwrap()
            .0
    };
    let served = served::read(&mut device);
    #[rustfmt::skip]
        let device_descriptor: [u8; 18] = [0x12, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x40, 0x4C, 0x05, 0xF2, 0x0D, 0x00, 0x01, 0x01, 0x02, 0x03, 0x01];
    #[rustfmt::skip]
        let configuration: [u8; 41] = [0x09, 0x02, 0x29, 0x00, 0x01, 0x01, 0x00, 0x80, 0xFA, 0x09, 0x04, 0x00, 0x00, 0x02, 0x03, 0x00, 0x00, 0x00, 0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0xBA, 0x00, 0x07, 0x05, 0x84, 0x03, 0x40, 0x00, 0x01, 0x07, 0x05, 0x03, 0x03, 0x40, 0x00, 0x01];
    #[rustfmt::skip]
        let hid: [u8; 9] = [0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0xBA, 0x00];
    assert_eq!(served.device, device_descriptor);
    assert_eq!(served.configuration, configuration);
    assert_eq!(served.hid, hid);
    assert_eq!(served.report, REPORT_DESCRIPTOR);
    assert_eq!(
        served.strings,
        ["Blueteeth", "DualSense Wireless Controller", "28CDC10000A1"]
    );
}
