//! Tests of the sound card: the test is the computer and the node.

#![allow(clippy::unwrap_used)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use super::*;
use crate::profile::tuning::{SoundDelay, Tuning};
use crate::profile::{self, Choices, Converter};
use crate::server::Server;
use crate::tunnel::message::{IdSource, Transport};
use crate::usbip::{Direction, IsoPacket, SubmitCommand};

/// As a node announces headphones (`protocol/hid-kind-vectors.txt`).
const ANNOUNCED: &str =
    "06baff0901a101c0050c0901a101150025017501950609cd09b509b609b709e909ea810295028103c0";

fn headphones() -> DevConnected {
    DevConnected {
        dev: 3,
        transport: Transport::Classic,
        address_type: 0,
        address: [2, 0, 0, 0, 0, 0x11],
        id_source: IdSource::Unknown,
        vendor_id: 0,
        product_id: 0,
        version: 0,
        name: "Headphones".into(),
        descriptor: crate::hex::decode(ANNOUNCED).unwrap(),
    }
}

fn format(volume: Option<u8>) -> AudioFormat {
    AudioFormat {
        dev: 3,
        codec: 0,
        rate: 48_000,
        channels: 3,
        blocks: 16,
        subbands: 8,
        allocation: 0,
        bitpool_min: 2,
        bitpool_max: 53,
        max_payload: 679,
        volume,
    }
}

fn plugged(tuning: TuningCell) -> (VirtualDevice, Card, Receiver<Message>) {
    let (outputs, sent) = mpsc::channel();
    let choices = Choices {
        tuning,
        ..Choices::default()
    };
    let presented = profile::build(&headphones(), outputs, &choices).unwrap();
    let Converter::Sound(card) = presented.converter else {
        panic!("not a sound card");
    };
    (presented.device, card, sent)
}

fn control(device: &mut VirtualDevice, setup: [u8; 8], out_data: &[u8]) -> Option<Vec<u8>> {
    let direction = if setup[0] & 0x80 == 0 {
        Direction::Out
    } else {
        Direction::In
    };
    let reply = device.submit(SubmitCommand {
        seqnum: 1,
        devid: 1,
        direction,
        endpoint: 0,
        transfer_flags: 0,
        transfer_buffer_length: u32::from(u16::from_le_bytes([setup[6], setup[7]])),
        interval: 0,
        setup,
        out_data: out_data.to_vec(),
        packets: Vec::new(),
    });
    reply.filter(|r| r.status == 0).map(|r| r.in_data)
}

/// The computer starts or stops playing.
fn stream(device: &mut VirtualDevice, on: bool) {
    let setup = [0x01, 0x0B, u8::from(on), 0, interface::SOUND, 0, 0, 0];
    assert!(control(device, setup, &[]).is_some());
}

fn set_volume(device: &mut VirtualDevice, level: i16) {
    let setup = [0x21, 1, 0, control::VOLUME, 0, VOLUME_UNIT, 2, 0];
    assert!(control(device, setup, &level.to_le_bytes()).is_some());
}

/// Ten milliseconds of sound, every sample `value`.
fn sound(seqnum: u32, value: i16) -> SubmitCommand {
    let out_data: Vec<u8> = value.to_le_bytes().repeat(2 * 480);
    SubmitCommand {
        seqnum,
        devid: 1,
        direction: Direction::Out,
        endpoint: u32::from(SOUND_ENDPOINT),
        transfer_flags: 0,
        transfer_buffer_length: 1920,
        interval: 4,
        setup: [0; 8],
        out_data,
        packets: (0..10)
            .map(|i| IsoPacket {
                offset: i * 192,
                length: 192,
                actual: 192,
            })
            .collect(),
    }
}

#[test]
fn its_descriptors_hang_together() {
    let (mut device, ..) = plugged(TuningCell::default());
    assert!(device.takes_sound());
    let served = control(&mut device, [0x80, 6, 0, 2, 0, 0, 0xFF, 0], &[]).unwrap();
    let total = usize::from(u16::from_le_bytes([served[2], served[3]]));
    assert_eq!((served.len(), served[4]), (total, 3), "three interfaces");
    // Every descriptor ends where the next begins.
    let (mut at, mut kinds) = (0, Vec::new());
    while at < served.len() {
        kinds.push((served[at + 1], served[at + 2]));
        at += usize::from(served[at]);
    }
    assert_eq!(at, served.len());
    let interfaces: Vec<u8> = kinds.iter().filter(|k| k.0 == 4).map(|k| k.1).collect();
    assert_eq!(interfaces, [0, 1, 1, 2], "the second has two settings");
}

#[test]
fn sound_goes_to_the_node_while_the_computer_plays() {
    let tuning = TuningCell::default();
    let (mut device, card, sent) = plugged(tuning.clone());
    stream(&mut device, true);
    assert!(sent.try_recv().is_err(), "the headphones aren't ready");
    card.format(format(None));
    let play = |playing, keep_ms| Message::AudioPlay {
        dev: 3,
        playing,
        keep_ms,
    };
    assert_eq!(sent.try_recv().unwrap(), play(true, 80));

    for seqnum in 0..20 {
        assert!(device.submit(sound(seqnum, 1000)).is_none());
    }
    // 200 ms are 75 frames of 128 samples; 5 of 119 bytes fit in a packet.
    let packets: Vec<Message> = sent.try_iter().collect();
    assert_eq!(packets.len(), 15);
    for (at, packet) in packets.iter().enumerate() {
        let Message::AudioData {
            number,
            frames,
            data,
            ..
        } = packet
        else {
            panic!("{packet:?}");
        };
        assert_eq!((usize::from(*number), *frames, data.len()), (at, 5, 595));
    }

    tuning.set(Tuning {
        sound_delay: SoundDelay::Long,
        ..tuning.get()
    });
    device.submit(sound(20, 0));
    assert_eq!(sent.try_recv().unwrap(), play(true, 180));
    stream(&mut device, false);
    assert_eq!(sent.try_iter().last().unwrap(), play(false, 0));
}

#[test]
fn the_lowest_delay_waits_for_less() {
    let tuning = TuningCell::default();
    tuning.set(Tuning {
        sound_delay: SoundDelay::Lowest,
        ..tuning.get()
    });
    let (mut device, card, sent) = plugged(tuning);
    card.format(format(None));
    stream(&mut device, true);
    for seqnum in 0..16 {
        device.submit(sound(seqnum, 1000)); // 160 ms: 60 frames
    }
    let sent: Vec<Message> = sent.try_iter().collect();
    assert!(matches!(sent[0], Message::AudioPlay { keep_ms: 15, .. }));
    assert_eq!(sent.len(), 1 + 15);
    for packet in &sent[1..] {
        assert!(matches!(packet, Message::AudioData { frames: 4, .. }));
    }
}

#[test]
fn headphones_that_come_back_go_on_playing() {
    let (mut device, card, sent) = plugged(TuningCell::default());
    card.format(format(None));
    stream(&mut device, true);
    let (outputs, other) = mpsc::channel();
    let card = card.rejoin(5, outputs);
    sent.try_iter().count();
    device.submit(sound(1, 1000));
    assert!(other.try_recv().is_err(), "not ready yet");
    card.format(format(None));
    assert!(matches!(
        other.try_recv(),
        Ok(Message::AudioPlay {
            dev: 5,
            playing: true,
            ..
        })
    ));
    assert!(sent.try_recv().is_err());
}

#[test]
fn the_volume_is_the_headphones_own_or_made_here() {
    let (mut device, card, sent) = plugged(TuningCell::default());
    let get = [0xA1, 0x81, 0, control::VOLUME, 0, VOLUME_UNIT, 2, 0];
    let first = control(&mut device, get, &[]).unwrap();
    assert_eq!(first, level::AT_FIRST.to_le_bytes());

    card.format(format(Some(90)));
    let is = control(&mut device, get, &[]).unwrap();
    set_volume(&mut device, i16::from_le_bytes([is[0], is[1]]));
    let volume = |volume| Message::AudioVolume { dev: 3, volume };
    assert_eq!(sent.try_recv().unwrap(), volume(90), "it is that loud");
    set_volume(&mut device, 0);
    assert_eq!(sent.try_recv().unwrap(), volume(127));
    set_volume(&mut device, level::MIN);
    assert_eq!(sent.try_recv().unwrap(), volume(0));
    assert_eq!(card.lock().gain(), 1.0);

    // Others are made quieter here.
    card.format(format(None));
    set_volume(&mut device, -20 * 256);
    assert!((card.lock().gain() - 0.1).abs() < 0.001);
    let mute = [0x21, 1, 0, control::MUTE, 0, VOLUME_UNIT, 1, 0];
    assert!(control(&mut device, mute, &[1]).is_some());
    assert_eq!(card.lock().gain(), 0.0);
    assert!(sent.try_recv().is_err());
}

#[test]
fn a_volume_comes_back_as_it_was() {
    for volume in 0..=127 {
        assert!(volume_of(level_of(volume)).abs_diff(volume) <= 1);
    }
}

/// Plays half a second over a socket, as usbip-win2 does: two transfers
/// under way at a time. They must end at the sound's pace.
#[test]
fn the_computer_plays_at_the_right_pace() {
    let (device, _card, _sent) = plugged(TuningCell::default());
    let server = Server::new();
    let handle = server.add_device(device).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut computer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    computer
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    std::thread::spawn(move || server.serve(&listener));

    let mut import = vec![0x01, 0x11, 0x80, 0x03, 0, 0, 0, 0];
    import.extend_from_slice(handle.busid().as_bytes());
    import.resize(40, 0);
    computer.write_all(&import).unwrap();
    let mut answer = [0; 320];
    computer.read_exact(&mut answer).unwrap();
    assert_eq!(answer[8 + 256 + 32 + 11], 3, "at high speed");

    let send = |computer: &mut TcpStream, seqnum: u32| {
        let of = sound(seqnum, 1000);
        let mut bytes = Vec::new();
        for value in [1, seqnum, 1, 0, of.endpoint, 0, 1920, 0, 10, 4, 0, 0] {
            bytes.extend_from_slice(&u32::to_be_bytes(value));
        }
        bytes.extend_from_slice(&of.out_data);
        for packet in of.packets {
            for value in [packet.offset, packet.length, 0, 0] {
                bytes.extend_from_slice(&value.to_be_bytes());
            }
        }
        computer.write_all(&bytes).unwrap();
    };
    let start = Instant::now();
    send(&mut computer, 0);
    for seqnum in 1..50 {
        send(&mut computer, seqnum);
        let mut reply = [0; 48 + 10 * 16];
        computer.read_exact(&mut reply).unwrap();
        assert_eq!(reply[4..8], (seqnum - 1).to_be_bytes());
    }
    let took = start.elapsed();
    // 49 of 10 ms; a busy computer may be late, never early.
    assert!(took >= Duration::from_millis(488), "{took:?}");
    assert!(took < Duration::from_millis(700), "{took:?}");
}

fn with_microphone() -> (VirtualDevice, Card, Receiver<Message>) {
    let (outputs, sent) = mpsc::channel();
    let choices = Choices {
        microphone: true,
        ..Choices::default()
    };
    let presented = profile::build(&headphones(), outputs, &choices).unwrap();
    let Converter::Sound(card) = presented.converter else {
        panic!("not a sound card");
    };
    (presented.device, card, sent)
}

/// A program starts or stops recording.
fn record(device: &mut VirtualDevice, on: bool) -> bool {
    let setup = [0x01, 0x0B, u8::from(on), 0, interface::MIC, 0, 0, 0];
    control(device, setup, &[]).is_some()
}

fn asked(sent: &Receiver<Message>) -> Vec<MicState> {
    let mic = |m| match m {
        Message::AudioMic { dev: 3, state } => Some(state),
        _ => None,
    };
    sent.try_iter().filter_map(mic).collect()
}

#[test]
fn a_card_has_a_microphone_only_if_it_should() {
    let length = |device: &mut VirtualDevice| {
        let all = control(device, [0x80, 6, 0, 2, 0, 0, 0xFF, 1], &[]).unwrap();
        let total = usize::from(u16::from_le_bytes([all[2], all[3]]));
        assert_eq!(all.len(), total);
        // What the control interface says of itself adds up.
        let header = all.windows(3).position(|w| w[1..] == [0x24, 1]).unwrap();
        let says = usize::from(all[header + 5]);
        let (mut at, mut sum) = (header, 0);
        while all[at + 1] == 0x24 {
            sum += usize::from(all[at]);
            at += usize::from(all[at]);
        }
        assert_eq!(says, sum);
        (total, all[4])
    };
    let (mut without, _, _sent) = plugged(TuningCell::default());
    let (mut with, _, _sent) = with_microphone();
    assert_eq!(length(&mut without).1, 3);
    assert_eq!(length(&mut with).1, 4);
    assert!(!record(&mut without, true));
    assert!(record(&mut with, true));
}

#[test]
fn the_microphone_opens_while_a_program_records() {
    let (mut device, card, sent) = with_microphone();
    card.format(format(None));
    stream(&mut device, true);
    assert_eq!(asked(&sent), []);
    record(&mut device, true);
    assert_eq!(asked(&sent), [MicState::Opening]);
    card.microphone(MicState::Opening);
    device.submit(sound(2, 1000));
    assert_eq!(sent.try_iter().count(), 0);

    card.microphone(MicState::Open);
    for seqnum in 3..6 {
        device.submit(sound(seqnum, 1000));
    }
    let frames: Vec<Message> = sent.try_iter().collect();
    assert_eq!(frames.len(), 4); // 30 ms, 7.5 each
    assert!(matches!(
        frames[3],
        Message::AudioVoice { dev: 3, number: 3, data, .. } if data[2] == 0xAD
    ));

    record(&mut device, false);
    assert_eq!(asked(&sent), [MicState::Closed]);
    card.microphone(MicState::Closed);
    device.submit(sound(7, 1000));
    device.submit(sound(8, 1000));
    device.submit(sound(9, 1000));
    device.submit(sound(10, 1000));
    let good = |m: &Message| matches!(m, Message::AudioData { .. });
    assert!(sent.try_iter().any(|m| good(&m)));
}

#[test]
fn a_program_gets_what_the_microphone_hears() {
    let (mut device, card, _sent) = with_microphone();
    card.format(format(None));
    record(&mut device, true);
    card.microphone(MicState::Open);
    let mut talker = Voice::new();
    let loud: Vec<[i16; 2]> = (0..48 * 100)
        .map(|i| [if i / 48 % 2 == 0 { 9000 } else { -9000 }; 2])
        .collect();
    for (number, mut frame) in (0_u16..).zip(talker.play(&loud)) {
        frame[..2].copy_from_slice(&[0x01, [0x08, 0x38, 0xC8, 0xF8][usize::from(number % 4)]]);
        card.heard(number, false, &frame);
    }
    let packets = (0..8).map(|i| IsoPacket {
        offset: i * 34,
        length: 34,
        actual: 34,
    });
    let asks = SubmitCommand {
        direction: Direction::In,
        endpoint: u32::from(MIC_ENDPOINT),
        transfer_buffer_length: 8 * 34,
        out_data: Vec::new(),
        packets: packets.collect(),
        ..sound(5, 0)
    };
    assert!(device.submit(asks).is_none(), "not before its time");
    let (none, next) = device.take_played(Instant::now());
    assert!(none.is_empty() && next.is_some());
    let (done, next) = device.take_played(Instant::now() + Duration::from_millis(9));
    assert!(next.is_none());
    let [reply] = &done[..] else {
        panic!("{} replies", done.len());
    };
    let actual: u32 = reply.packets.iter().map(|p| p.actual).sum();
    assert_eq!(actual as usize, reply.in_data.len());
    assert!(reply.packets.iter().all(|p| (30..=34).contains(&p.actual)));
    assert!(reply.in_data.iter().any(|b| *b != 0));
}

#[test]
fn a_node_that_keeps_going_isnt_asked_again() {
    let (mut device, mut card, mut sent) = with_microphone();
    card.format(format(None));
    record(&mut device, true);
    for asks in [1, 1, 0] {
        assert_eq!(asked(&sent).len(), asks);
        card.microphone(MicState::Open);
        let (outputs, again) = mpsc::channel();
        card = card.rejoin(3, outputs);
        sent = again;
        card.format(format(None));
    }
    record(&mut device, false);
    record(&mut device, true);
    assert_eq!(asked(&sent), [MicState::Closed, MicState::Opening]);
}
