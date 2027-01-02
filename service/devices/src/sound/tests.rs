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
    // The header counts the audio control descriptors.
    let length: usize = CONTROL_DESCRIPTORS.iter().map(|d| d.len()).sum();
    assert_eq!(length, usize::from(CONTROL_DESCRIPTORS[0][5]));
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
