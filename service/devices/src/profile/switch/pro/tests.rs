use crate::profile::test_support::sent;
use std::sync::mpsc;
use std::time::Duration;

/// A Joy-Con report with `own` buttons, `shared` byte 4 and its stick at
/// `raw`, as `role` sends it.
fn joycon(role: Role, own: u8, shared: u8, raw: [u16; 2]) -> [u8; FULL_LEN] {
    let mut f = [0u8; FULL_LEN];
    f[2] = 0x90; // battery
    f[4] = shared;
    let stick = pack(raw);
    match role {
        Role::Right => {
            f[3] = own;
            f[9..12].copy_from_slice(&stick);
        }
        _ => {
            f[5] = own;
            f[6..9].copy_from_slice(&stick);
        }
    }
    f
}

fn side(role: Role, own: u8, shared: u8, raw: [u16; 2]) -> [u8; 11] {
    let mut state = [0u8; 11];
    sideways(
        &mut state,
        role,
        &joycon(role, own, shared, raw),
        StickCal::default(),
    );
    state
}

#[test]
fn a_left_joycon_sideways_turns_its_buttons_anticlockwise() {
    // Left, Down, Right, Up become B (south), A (east), X (north), Y (west).
    assert_eq!(side(Role::Left, 0x08, 0, [2048, 2048])[1], 0x04);
    assert_eq!(side(Role::Left, 0x01, 0, [2048, 2048])[1], 0x08);
    assert_eq!(side(Role::Left, 0x04, 0, [2048, 2048])[1], 0x02);
    assert_eq!(side(Role::Left, 0x02, 0, [2048, 2048])[1], 0x01);
    // SL is L, SR is R, the far L is ZL; Minus is Plus, Capture is Home.
    let s = side(
        Role::Left,
        0x20 | 0x10 | 0x40,
        0x01 | 0x20 | 0x08,
        [2048, 2048],
    );
    assert_eq!((s[1], s[2], s[3]), (0x40, 0x02 | 0x10 | 0x08, 0x40 | 0x80));
}

#[test]
fn a_right_joycon_sideways_turns_its_buttons_clockwise() {
    // A, X, Y, B become B (south), A (east), X (north), Y (west).
    assert_eq!(side(Role::Right, 0x08, 0, [2048, 2048])[1], 0x04);
    assert_eq!(side(Role::Right, 0x02, 0, [2048, 2048])[1], 0x08);
    assert_eq!(side(Role::Right, 0x01, 0, [2048, 2048])[1], 0x02);
    assert_eq!(side(Role::Right, 0x04, 0, [2048, 2048])[1], 0x01);
    // SL is L, SR is R, the far R is ZL; Plus, Home and the stick click pass.
    let s = side(
        Role::Right,
        0x20 | 0x10 | 0x40,
        0x02 | 0x10 | 0x04,
        [2048, 2048],
    );
    assert_eq!((s[1], s[2], s[3]), (0x40, 0x02 | 0x10 | 0x08, 0x40 | 0x80));
}

#[test]
fn the_stick_turns_with_the_joycon_and_goes_left() {
    let full = [2048 + 1536, 2048];
    // Left Joy-Con pushed toward its rail (+x) is up when held sideways.
    let s = side(Role::Left, 0, 0, full);
    assert_eq!(unpack(&s[4..7]), [2048, 2048 + 1536]);
    // Right Joy-Con pushed toward +x is down.
    let s = side(Role::Right, 0, 0, full);
    assert_eq!(unpack(&s[4..7]), [2048, 2048 - 1536]);
    assert_eq!(s[7..10], CENTRED);
    // Up on a left Joy-Con (+y) is left.
    let s = side(Role::Left, 0, 0, [2048, 2048 + 1536]);
    assert_eq!(unpack(&s[4..7]), [2048 - 1536, 2048]);
}

#[test]
fn stick_calibration_reads_both_byte_orders_and_rescales() {
    // Above 0x500, centre 0x7F0 / 0x810, below 0x400.
    let above = pack([0x500, 0x500]);
    let centre = pack([0x7F0, 0x810]);
    let below = pack([0x400, 0x400]);
    let left: Vec<u8> = [above, centre, below].concat();
    let right: Vec<u8> = [centre, below, above].concat();
    let l = StickCal::parse(&left, false).unwrap();
    assert_eq!(l, StickCal::parse(&right, true).unwrap());
    assert_eq!(l.normalise(0, 0x7F0 + 0x500), 1.0);
    assert_eq!(l.normalise(1, 0x810 - 0x400), -1.0);
    assert_eq!(l.normalise(0, 0x7F0), 0.0);
    // Blank flash isn't used.
    assert!(StickCal::parse(&[0xFF; 9], false).is_none());
    assert_eq!(unpack(&IDEAL_LEFT_CAL[0..3]), [1536, 1536]);
    assert_eq!(unpack(&IDEAL_LEFT_CAL[3..6]), [2048, 2048]);
}

use super::super::link::answer;
use super::*;
use crate::descriptors::served;
use crate::hid_report::InputMap;
use crate::tunnel::message::Message;
use crate::tunnel::message::{IdSource, Transport};

/// A controller the rig plays: role, its outputs, device type, flash.
type Played = (Role, mpsc::Receiver<Message>, u8, Box<dyn Fn(u32) -> u8>);

struct Rig {
    pad: Pad,
    now: Instant,
    links: Vec<Played>,
}

#[test]
fn a_flash_read_past_the_end_of_addresses_is_not_answered() {
    for pair in [false, true] {
        let mut rig = Rig::new(pair);
        rig.add(Role::Left, 1, TYPE_PRO, pro_flash);
        assert!(rig.pad.spi(u32::MAX, 16).is_none());
        assert!(rig.pad.spi(u32::MAX - 2, 4).is_none());
    }
}

fn pro_flash(a: u32) -> u8 {
    a as u8
}
fn left_flash(_: u32) -> u8 {
    0x11
}
fn right_flash(_: u32) -> u8 {
    0x22
}

impl Rig {
    fn new(pair: bool) -> Self {
        Self {
            pad: Pad::new(pair),
            now: Instant::now(),
            links: Vec::new(),
        }
    }

    fn add(&mut self, role: Role, dev: u8, device_type: u8, flash: impl Fn(u32) -> u8 + 'static) {
        let (tx, rx) = mpsc::channel();
        let address = [0x98, 0xB6, 0xE9, 0x00, 0x00, dev];
        let link = Backend::One(super::super::link::Link::new(dev, tx));
        self.pad.join(role, address, link, self.now);
        self.links.push((role, rx, device_type, Box::new(flash)));
    }

    /// Plays the controllers for a while, answering every subcommand.
    fn run(&mut self) -> Vec<Vec<u8>> {
        let mut to_host = Vec::new();
        for _ in 0..40 {
            to_host.extend(self.step());
        }
        to_host
    }

    /// One round of answers, then the time for the next.
    fn step(&mut self) -> Vec<Vec<u8>> {
        let mut to_host = Vec::new();
        for (role, rx, device_type, flash) in &self.links {
            for bt in sent(rx) {
                if let Some(reply) = answer(&bt, flash, *device_type) {
                    to_host.extend(self.pad.input(*role, &reply, self.now));
                }
            }
        }
        self.now += Duration::from_millis(50);
        for (role, ..) in &self.links {
            self.pad.pump(*role, self.now);
        }
        to_host
    }

    fn host(&mut self, usb: &[u8]) -> Vec<Vec<u8>> {
        let mut usb = usb.to_vec();
        usb.resize(USB_LEN, 0);
        self.pad.host_output(&usb, self.now);
        self.pad.local.drain(..).collect()
    }

    fn outputs(&self, role: Role) -> Vec<Vec<u8>> {
        sent(&self.links.iter().find(|l| l.0 == role).unwrap().1)
    }

    fn full(&mut self, role: Role, bytes_3_to_12: [u8; 10]) -> Option<Vec<u8>> {
        let mut bt = vec![0u8; 49];
        bt[0] = 0x30;
        bt[2] = 0x80;
        bt[3..13].copy_from_slice(&bytes_3_to_12);
        bt[13] = role as u8 + 1; // marks whose motion it is
        self.pad.input(role, &bt, self.now)
    }
}

fn subcommand(id: u8, args: &[u8]) -> Vec<u8> {
    let mut usb = vec![0x01, 0x00, 0, 1, 0x40, 0x40, 0, 1, 0x40, 0x40, id];
    usb.extend_from_slice(args);
    usb
}

#[test]
fn descriptor_has_64_byte_reports() {
    let map = InputMap::parse(REPORT_DESCRIPTOR).unwrap();
    assert_eq!(map.applications, vec![(1, 4)]);
    for id in [0x30, 0x21, 0x81] {
        assert!(map.input_ids.contains(&id));
    }
    let bits = map
        .fields
        .iter()
        .map(|f| f.bit_offset + f.bit_size)
        .max()
        .unwrap();
    assert_eq!(bits, 63 * 8);
}

#[test]
fn usb_handshake_is_answered_here_and_input_waits_for_it() {
    let mut rig = Rig::new(false);
    rig.add(Role::Whole, 4, TYPE_PRO, pro_flash);
    rig.run();
    let status = rig.host(&[0x80, 0x01]);
    assert_eq!(
        &status[0][..10],
        &[0x81, 0x01, 0x00, 0x03, 4, 0, 0, 0xE9, 0xB6, 0x98]
    );
    assert_eq!(status[0].len(), 64);
    assert_eq!(&rig.host(&[0x80, 0x02])[0][..2], &[0x81, 0x02]);
    assert!(rig.full(Role::Whole, [0; 10]).is_none());
    assert!(rig.host(&[0x80, 0x04]).is_empty());
    let usb = rig
        .full(Role::Whole, [0x08, 0, 0, 1, 2, 3, 4, 5, 6, 7])
        .unwrap();
    assert_eq!(usb.len(), 64);
    assert_eq!(&usb[2..13], &[0x81, 0x08, 0, 0, 1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(usb[13], 1);
}

#[test]
fn known_answers_are_local_and_others_relayed() {
    let mut rig = Rig::new(false);
    rig.add(Role::Whole, 4, TYPE_PRO, pro_flash);
    rig.run();
    rig.outputs(Role::Whole);

    let info = rig.host(&subcommand(0x02, &[]));
    assert_eq!(&info[0][13..18], &[0x82, 0x02, 0x03, 0x48, 0x03]);
    let spi = rig.host(&subcommand(0x10, &[0x3D, 0x60, 0, 0, 3]));
    assert_eq!(
        &spi[0][13..23],
        &[0x90, 0x10, 0x3D, 0x60, 0, 0, 3, 0x3D, 0x3E, 0x3F]
    );
    assert!(rig.outputs(Role::Whole).is_empty());

    // Not cached: asked of the controller, and its reply relayed.
    assert!(rig
        .host(&subcommand(0x10, &[0x00, 0x50, 0, 0, 4]))
        .is_empty());
    let relayed = rig.run();
    assert_eq!(relayed.len(), 1);
    assert_eq!(&relayed[0][13..16], &[0x90, 0x10, 0x00]);
    assert_eq!(relayed[0].len(), 64);
}

#[test]
fn settings_are_acked_here_and_risky_subcommands_kept_back() {
    let mut rig = Rig::new(false);
    rig.add(Role::Whole, 4, TYPE_PRO, pro_flash);
    rig.run();
    rig.outputs(Role::Whole);
    let ack = rig.host(&subcommand(0x30, &[0x01]));
    assert_eq!(&ack[0][13..15], &[0x80, 0x30]);
    let sent_on = rig.outputs(Role::Whole);
    assert_eq!(&sent_on[0][10..12], &[0x30, 0x01]);
    assert_eq!(sent_on[0][12], 0); // host padding not sent on

    for (id, args) in [
        (0x07, &[][..]),
        (0x11, &[0, 0x20, 0, 0, 1][..]),
        (0x06, &[0x02][..]),
    ] {
        let reply = rig.host(&subcommand(id, args));
        assert_eq!(&reply[0][13..16], &[0x80, id, 0x03]);
    }
    rig.run();
    assert!(rig.outputs(Role::Whole).is_empty());
}

#[test]
fn a_player_number_lights_both_halves() {
    let mut rig = Rig::new(true);
    rig.add(Role::Left, 1, 0x01, left_flash);
    rig.add(Role::Right, 2, 0x02, right_flash);
    rig.run();
    rig.outputs(Role::Left);
    rig.outputs(Role::Right);
    rig.pad.show_player(
        super::super::player_lights(3),
        rig.now + Duration::from_millis(60),
    );
    for role in [Role::Left, Role::Right] {
        let out = rig.outputs(role);
        assert_eq!((out[0][0], out[0][10], out[0][11]), (0x01, 0x30, 0x07));
    }
    assert_eq!(
        (1..=8).map(super::super::player_lights).collect::<Vec<_>>(),
        [0x01, 0x03, 0x07, 0x0F, 0x09, 0x05, 0x0D, 0x06]
    );
}

#[test]
fn motion_stays_on_and_the_right_halfs_is_turned() {
    let mut rig = Rig::new(true);
    rig.add(Role::Left, 1, 0x01, left_flash);
    rig.run();
    rig.outputs(Role::Left);
    let reply = rig.host(&subcommand(sub::IMU, &[0x00]));
    assert_eq!(&reply[0][13..15], &[ack::OK, sub::IMU]);
    rig.run();
    assert!(rig.outputs(Role::Left).is_empty(), "not sent on");
    assert_eq!(rig.pad.right_motion(), None, "no right half");
    rig.add(Role::Right, 2, 0x02, right_flash);
    rig.run();
    let mut bt = vec![0u8; FULL_LEN];
    bt[0] = report::FULL;
    for (i, v) in [1i16, 2, i16::MIN, 4, 5, 6].iter().enumerate() {
        bt[13 + i * 2..15 + i * 2].copy_from_slice(&v.to_le_bytes());
    }
    rig.pad.input(Role::Right, &bt, rig.now);
    let full = rig.pad.right_motion().unwrap();
    let got = [0, 1, 2, 3, 4, 5].map(|i| i16::from_le_bytes([full[13 + i * 2], full[14 + i * 2]]));
    assert_eq!(got, [1, -2, i16::MAX, 4, -5, -6]);
}

/// A full report whose three samples are `samples`.
fn moving(samples: [[i16; 6]; 3]) -> Vec<u8> {
    let mut bt = vec![0u8; FULL_LEN];
    bt[0] = report::FULL;
    for (i, v) in samples.iter().flatten().enumerate() {
        bt[13 + i * 2..15 + i * 2].copy_from_slice(&v.to_le_bytes());
    }
    bt
}

/// Flash with a motion calibration at `at`: zeros and coefficients.
fn motion_flash(at: u32, words: [i16; 12]) -> impl Fn(u32) -> u8 {
    move |a| match a {
        0x8026 if at == 0x8028 => 0xB2,
        0x8027 if at == 0x8028 => 0xA1,
        _ if (at..at + 24).contains(&a) => {
            words[((a - at) / 2) as usize].to_le_bytes()[((a - at) % 2) as usize]
        }
        _ => 0xFF,
    }
}

#[test]
fn a_consoles_motion_goes_by_the_controllers_calibration() {
    // The gyro is off by 100 and half as sensitive in x.
    let own = [50, 0, 0, 16434, 16384, 16384, 100, 0, 0, 8915, 13371, 13371];
    for at in [0x6020, 0x8028] {
        let mut rig = whole(motion_flash(at, own));
        rig.run();
        assert_eq!(rig.pad.pad_motion(), None, "nothing said yet");
        let still = [0, 0, 4096, 100, 0, 0];
        let bt = moving([still, still, [0, 0, 4096, 700, 30, i16::MIN]]);
        rig.pad.input(Role::Whole, &bt, rig.now);
        let motion = rig.pad.pad_motion().unwrap();
        assert_eq!(motion.accel, [0, 0, 4096]);
        // A third of 600 × 13371 / 8815, of 30 and of the most there is.
        assert_eq!(motion.gyro, [303, 10, -10923]);
        // One that has no motion says nothing.
        rig.pad.input(Role::Whole, &moving([[0; 6]; 3]), rig.now);
        assert_eq!(rig.pad.pad_motion(), None);
    }
}

#[test]
fn a_consoles_motion_is_the_right_joycons_or_turned_with_a_sideways_one() {
    let bt = moving([[1, 2, 3, 4, 5, 6]; 3]);
    let mut rig = Rig::new(true);
    rig.add(Role::Left, 1, 0x01, |_| 0xFF);
    rig.run();
    rig.pad.input(Role::Left, &bt, rig.now);
    let left = PadMotion {
        accel: [1, 2, 3],
        gyro: [4, 5, 6],
    };
    assert_eq!(rig.pad.pad_motion(), Some(left), "all there is");
    rig.add(Role::Right, 2, 0x02, |_| 0xFF);
    rig.run();
    rig.pad.input(Role::Right, &bt, rig.now);
    let right = PadMotion {
        accel: [1, -2, -3],
        gyro: [4, -5, -6],
    };
    assert_eq!(rig.pad.pad_motion(), Some(right));

    // Held sideways: a left one's top points left, a right one's right.
    for (role, accel) in [(Role::Left, [-2, 1, 3]), (Role::Right, [-2, -1, -3])] {
        let mut rig = Rig::new(false);
        rig.pad.single = true;
        rig.add(role, 1, role as u8 + 1, |_| 0xFF);
        rig.run();
        rig.pad.input(role, &bt, rig.now);
        assert_eq!(rig.pad.pad_motion().unwrap().accel, accel);
    }
}

#[test]
fn joycon_pair_merges_into_one_pro_controller() {
    let mut rig = Rig::new(true);
    rig.add(Role::Left, 1, 0x01, left_flash);
    rig.add(Role::Right, 2, 0x02, right_flash);
    rig.run();
    rig.host(&[0x80, 0x04]);

    // Right: A, SR (dropped), Plus + Home. Left: Up, SL (dropped),
    // Minus + Capture. Each side's stick.
    rig.full(
        Role::Right,
        [0x08 | 0x10, 0x02 | 0x10, 0, 0, 0, 0, 0xAA, 0xBB, 0xCC, 9],
    );
    let usb = rig
        .full(
            Role::Left,
            [0, 0x01 | 0x20, 0x02 | 0x20, 0x11, 0x22, 0x33, 0, 0, 0, 0],
        )
        .unwrap();
    assert_eq!(
        &usb[3..13],
        &[
            0x08,
            0x12 | 0x21,
            0x02,
            0x11,
            0x22,
            0x33,
            0xAA,
            0xBB,
            0xCC,
            9
        ]
    );
    assert_eq!(usb[13], Role::Left as u8 + 1); // motion from the left

    // Identity: type Pro, the right Joy-Con's address.
    let status = rig.host(&[0x80, 0x01]);
    assert_eq!(&status[0][3..5], &[0x03, 2]);
    let info = rig.host(&subcommand(0x02, &[]));
    assert_eq!(info[0][17], 0x03);
    // Calibration from each side, type and grip colours merged.
    let spi = rig.host(&subcommand(0x10, &[0x3D, 0x60, 0, 0, 18]));
    assert_eq!(&spi[0][20..38], &[[0x11; 9], [0x22; 9]].concat()[..]);
    let spi = rig.host(&subcommand(0x10, &[0x12, 0x60, 0, 0, 1]));
    assert_eq!(spi[0][20], 0x03);

    // Rumble: each actuator to its Joy-Con, in both halves.
    rig.outputs(Role::Left);
    rig.outputs(Role::Right);
    rig.host(&[0x10, 0, 1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(
        &rig.outputs(Role::Left)[0][2..10],
        &[1, 2, 3, 4, 1, 2, 3, 4]
    );
    assert_eq!(
        &rig.outputs(Role::Right)[0][2..10],
        &[5, 6, 7, 8, 5, 6, 7, 8]
    );

    // The HOME light only on the right; the unchanged rumble riding
    // with it isn't sent again.
    rig.now += Duration::from_millis(50);
    rig.host(&[0x01, 1, 1, 2, 3, 4, 5, 6, 7, 8, 0x38, 0x0F]);
    assert!(rig.outputs(Role::Left).is_empty());
    assert_eq!(rig.outputs(Role::Right)[0][10], 0x38);
}

#[test]
fn half_a_pair_still_works() {
    let mut rig = Rig::new(true);
    rig.add(Role::Right, 2, 0x02, right_flash);
    rig.run();
    rig.host(&[0x80, 0x04]);
    let usb = rig
        .full(Role::Right, [0x08, 0, 0, 0, 0, 0, 1, 2, 3, 0])
        .unwrap();
    assert_eq!(&usb[6..12], &[0x00, 0x08, 0x80, 1, 2, 3]); // left stick centred
                                                           // Left stick calibration falls back to the right's flash.
    let spi = rig.host(&subcommand(0x10, &[0x3D, 0x60, 0, 0, 1]));
    assert_eq!(spi[0][20], 0x22);
}

#[test]
fn serves_its_descriptors_unchanged() {
    let dev = DevConnected {
        dev: 3,
        transport: Transport::Classic,
        address_type: 0,
        address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1],
        id_source: IdSource::UsbIf,
        vendor_id: NINTENDO_VENDOR_ID,
        product_id: PRO_CONTROLLER,
        version: 0x0100,
        name: "Pro Controller".to_owned(),
        descriptor: Vec::new(),
    };
    let mut device = device(&dev, Arc::new(Mutex::new(Pad::new(false)))).unwrap();
    let served = served::read(&mut device);
    #[rustfmt::skip]
        let device_descriptor: [u8; 18] = [0x12, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x40, 0x7E, 0x05, 0x09, 0x20, 0x00, 0x02, 0x01, 0x02, 0x03, 0x01];
    #[rustfmt::skip]
        let configuration: [u8; 41] = [0x09, 0x02, 0x29, 0x00, 0x01, 0x01, 0x00, 0x80, 0xFA, 0x09, 0x04, 0x00, 0x00, 0x02, 0x03, 0x00, 0x00, 0x00, 0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0x78, 0x00, 0x07, 0x05, 0x81, 0x03, 0x40, 0x00, 0x08, 0x07, 0x05, 0x01, 0x03, 0x40, 0x00, 0x08];
    #[rustfmt::skip]
        let hid: [u8; 9] = [0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0x78, 0x00];
    assert_eq!(served.device, device_descriptor);
    assert_eq!(served.configuration, configuration);
    assert_eq!(served.hid, hid);
    assert_eq!(served.report, REPORT_DESCRIPTOR);
    assert_eq!(
        served.strings,
        ["Blueteeth", "Pro Controller", "28CDC10000A1"]
    );
}

// ---- Stick calibration, kept per half ----------------------------------

/// Flash holding the calibrations given: factory (left at 0x603D, right
/// at 0x6046) and user (magic, then left at 0x8012 and right at 0x801D).
fn cal_flash(
    factory: [[u8; 3]; 6],
    user: Option<[[u8; 3]; 6]>,
    magic: [u8; 2],
) -> impl Fn(u32) -> u8 + 'static {
    let mut flash = std::collections::HashMap::new();
    for (i, b) in factory.concat().into_iter().enumerate() {
        flash.insert(0x603D + i as u32, b);
    }
    if let Some(user) = user {
        let bytes = user.concat();
        for (i, b) in bytes[..9].iter().enumerate() {
            flash.insert(0x8012 + i as u32, *b);
        }
        for (i, b) in bytes[9..].iter().enumerate() {
            flash.insert(0x801D + i as u32, *b);
        }
        for side in [0x8010, 0x801B] {
            flash.insert(side, magic[0]);
            flash.insert(side + 1, magic[1]);
        }
    }
    move |a| flash.get(&a).copied().unwrap_or(0xFF)
}

/// Three pairs (left: above, centre, below; right: centre, below,
/// above), as 6 triples.
fn triples(left: [[u16; 2]; 3], right: [[u16; 2]; 3]) -> [[u8; 3]; 6] {
    let mut out = [[0; 3]; 6];
    for (i, v) in left.iter().chain(right.iter()).enumerate() {
        out[i] = pack(*v);
    }
    out
}

fn whole(flash: impl Fn(u32) -> u8 + 'static) -> Rig {
    let mut rig = Rig::new(false);
    rig.add(Role::Whole, 4, TYPE_PRO, flash);
    rig
}

fn cals(rig: &Rig) -> [StickCal; 2] {
    let half = rig.pad.half(Role::Whole).unwrap();
    [false, true].map(|right| rig.pad.stick_cal(half, right))
}

fn read_cals(rig: &Rig) -> [StickCal; 2] {
    let half = rig.pad.half(Role::Whole).unwrap();
    [false, true].map(|right| rig.pad.read_stick_cal(half, right))
}

#[test]
fn kept_calibrations_match_reading_the_flash_for_many_flashes() {
    let ranges = [
        0u16, 0x40, 0x41, 0x100, 0x400, 0x500, 0x600, 0xA00, 0xFA0, 0xFFF,
    ];
    let centres = [0u16, 0x100, 0x101, 0x7F0, 0x810, 0xEFF, 0xF00, 0xFFF];
    let mut checked = 0;
    for &range in &ranges {
        for &centre in &centres {
            for &other in &ranges {
                let good = triples(
                    [[range, other], [centre, centre], [other, range]],
                    [[centre, other], [range, range], [other, other]],
                );
                let user = triples(
                    [[other, other], [centre, range], [range, other]],
                    [[range, centre], [other, range], [centre, other]],
                );
                for (user, magic) in [
                    (None, [0xFF, 0xFF]),
                    (Some(user), [0xB2, 0xA1]),
                    (Some(user), [0xB2, 0x00]),
                    (Some(good), [0xB2, 0xA1]),
                ] {
                    let mut rig = whole(cal_flash(good, user, magic));
                    // Before any flash has arrived.
                    assert_eq!(cals(&rig), read_cals(&rig));
                    assert_eq!(cals(&rig), [StickCal::default(); 2]);
                    rig.run();
                    let read = read_cals(&rig);
                    for _ in 0..3 {
                        assert_eq!(cals(&rig), read);
                    }
                    checked += 1;
                }
            }
        }
    }
    assert_eq!(checked, 10 * 8 * 10 * 4);
}

#[test]
fn user_calibration_beats_factory_and_a_bad_one_is_not_replaced() {
    let factory = triples(
        [[0x500, 0x500], [0x7F0, 0x810], [0x400, 0x400]],
        [[0x800, 0x800], [0x600, 0x600], [0x700, 0x700]],
    );
    let user = triples(
        [[0x580, 0x590], [0x7E0, 0x7F0], [0x440, 0x450]],
        [[0x810, 0x820], [0x610, 0x620], [0x710, 0x720]],
    );
    let mut rig = whole(cal_flash(factory, Some(user), [0xB2, 0xA1]));
    rig.run();
    let [left, right] = cals(&rig);
    assert_eq!(
        left,
        StickCal {
            centre: [2016.0, 2032.0],
            above: [1408.0, 1424.0],
            below: [1088.0, 1104.0],
        }
    );
    assert_eq!(
        right,
        StickCal {
            centre: [2064.0, 2080.0],
            above: [1808.0, 1824.0],
            below: [1552.0, 1568.0],
        }
    );
    // Without the magic the factory one is used.
    let mut rig = whole(cal_flash(factory, Some(user), [0, 0]));
    rig.run();
    assert_eq!(
        cals(&rig)[0],
        StickCal {
            centre: [2032.0, 2064.0],
            above: [1280.0, 1280.0],
            below: [1024.0, 1024.0],
        }
    );
    // A user calibration that isn't usable gives the default; it does
    // not fall back to the factory one.
    let blank = [[0xFF; 3]; 6];
    let mut rig = whole(cal_flash(factory, Some(blank), [0xB2, 0xA1]));
    rig.run();
    assert_eq!(cals(&rig), [StickCal::default(); 2]);
}

#[test]
fn flash_that_arrives_later_replaces_the_default_that_was_kept() {
    let factory = triples(
        [[0x500, 0x500], [0x7F0, 0x810], [0x400, 0x400]],
        [[0x800, 0x800], [0x600, 0x600], [0x700, 0x700]],
    );
    let mut rig = whole(cal_flash(factory, None, [0, 0]));
    let reads = |rig: &Rig| rig.pad.half(Role::Whole).unwrap().cal_reads.get();
    // Nothing has arrived: the default, worked out once per stick.
    for _ in 0..5 {
        assert_eq!(cals(&rig), [StickCal::default(); 2]);
    }
    assert_eq!(reads(&rig), 2);
    // The init reads the flash while it runs.
    let mut seen = Vec::new();
    for _ in 0..40 {
        rig.step();
        seen.push(cals(&rig));
    }
    let last = seen[seen.len() - 1];
    assert_ne!(last, [StickCal::default(); 2], "the flash took effect");
    assert_eq!(last, read_cals(&rig));
    for cal in &seen {
        // Never a mixture, and never stale: always what the flash read so
        // far gives.
        assert!(cal == &[StickCal::default(); 2] || cal == &last, "{cal:?}");
    }
    // Once settled, asking again reads nothing.
    let settled = reads(&rig);
    for _ in 0..5 {
        assert_eq!(cals(&rig), last);
    }
    assert_eq!(reads(&rig), settled);
}

#[test]
fn the_xbox_controls_read_the_flash_once_not_per_report() {
    let factory = triples(
        [[0x500, 0x500], [0x7F0, 0x810], [0x400, 0x400]],
        [[0x800, 0x800], [0x600, 0x600], [0x700, 0x700]],
    );
    let mut rig = whole(cal_flash(factory, None, [0, 0]));
    rig.run();
    rig.full(Role::Whole, [0; 10]);
    let first = rig.pad.xbox_state();
    for _ in 0..50 {
        assert_eq!(rig.pad.xbox_state(), first);
    }
    assert_eq!(rig.pad.half(Role::Whole).unwrap().cal_reads.get(), 2);
}
