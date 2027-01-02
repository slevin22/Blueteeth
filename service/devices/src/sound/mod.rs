//! The sound card Bluetooth headphones are on a computer
//! (protocol/tunnel.md §25): USB Audio 1.0, 48 kHz stereo, with the
//! headphones' buttons as a HID interface beside it.
//!
//! What the computer plays is made into SBC here, in the format the
//! headphones asked for, and goes to their node in packets that each are one
//! Bluetooth packet. The computer's clock is the one its transfers end by
//! ([`crate::device`]); the node follows what arrives.
//!
//! The computer's volume is the headphones' own where they have one a
//! Bluetooth link can set (AVRCP absolute volume). Otherwise the samples are
//! made quieter here. A change made on the headphones stays theirs: the
//! computer's slider doesn't follow it, as its driver never asks again.

pub mod sbc;
mod window;

// =============================================================================
// Imports
// =============================================================================

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use log::{debug, info, warn};

use crate::descriptors::{
    ConfigurationBuilder, DescriptorError, DeviceDescriptor, ENDPOINT_DIR_IN,
};
use crate::device::{
    ControlResponse, DeviceDescriptors, DeviceHandler, SetupPacket, VirtualDevice,
};
use crate::hid_kind::{self, Kind};
use crate::passthrough::{product_name, serial};
use crate::profile::tuning::TuningCell;
use crate::tunnel::message::{AudioFormat, DevConnected, Message, MAX_AUDIO_FRAMES};
use crate::usbip::InterfaceClass;
use sbc::Encoder;

// =============================================================================
// Constants
// =============================================================================

/// pid.codes' test IDs: computers go by what the descriptors say.
const VENDOR_ID: u16 = 0x1209;
const PRODUCT_ID: u16 = 0x0005;
const BCD_DEVICE: u16 = 0x0100;

/// The only rate: every sink takes it.
const RATE: u16 = 48_000;
/// Bytes of a sample of both channels.
const SAMPLE_LEN: usize = 4;
/// A packet's most bytes: a millisecond, and a sample more in case the
/// computer's clock needs one.
const SOUND_PACKET: u16 = 196;

/// The interfaces, in order.
#[rustfmt::skip]
mod interface {
    pub const CONTROL : u8 = 0;
    pub const SOUND   : u8 = 1;
    pub const BUTTONS : u8 = 2;
}

/// Sound goes in on this endpoint, button reports out on [`IN_ENDPOINT`].
const SOUND_ENDPOINT: u8 = 1;
/// The IN endpoint of the buttons' reports.
pub const IN_ENDPOINT: u8 = 2;
/// 2^(6-1) microframes: 4 ms.
const BUTTONS_INTERVAL: u8 = 6;

const fn audio_class(subclass: u8) -> InterfaceClass {
    InterfaceClass {
        class: 1,
        subclass,
        protocol: 0,
    }
}
const HID_CLASS: InterfaceClass = InterfaceClass {
    class: 3,
    subclass: 0,
    protocol: 0,
};

/// The feature unit's number, which volume requests are for.
const VOLUME_UNIT: u8 = 2;

/// What the audio control interface says (USB Audio 1.0 §4.3.2): sound comes
/// over USB, passes a volume control and goes to headphones.
#[rustfmt::skip]
const CONTROL_DESCRIPTORS: [&[u8]; 4] = [
    &[9, 0x24, 1, 0x00, 0x01, 40, 0, 1, interface::SOUND], // header: these 40 bytes
    &[12, 0x24, 2, 1, 0x01, 0x01, 0, 2, 0x03, 0x00, 0, 0], // 1: USB streaming, left and right
    &[10, 0x24, 6, VOLUME_UNIT, 1, 1, 0x03, 0, 0, 0],      // 2: mute and volume of both at once
    &[9, 0x24, 3, 3, 0x02, 0x03, 0, VOLUME_UNIT, 0],       // 3: headphones
];
/// What the streaming interface says (§4.5.2, and Formats 1.0 §2.2.5): PCM of
/// two channels, 16 bits, 48,000 Hz.
#[rustfmt::skip]
const STREAM_DESCRIPTORS: [&[u8]; 2] = [
    &[7, 0x24, 1, 1, 1, 0x01, 0x00],
    &[11, 0x24, 2, 1, 2, 2, 16, 1, 0x80, 0xBB, 0x00],
];
/// The sound endpoint's own (§4.6.1.2): no controls.
const ENDPOINT_DESCRIPTOR: &[u8] = &[7, 0x25, 1, 0, 0, 0, 0];

/// The headphones' buttons, as their node reports them (protocol/tunnel.md
/// §25): play/pause, next, previous, stop, volume up, volume down.
#[rustfmt::skip]
const BUTTONS_DESCRIPTOR: &[u8] = &[
    0x05, 0x0C, 0x09, 0x01, 0xA1, 0x01,
    0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x06,
    0x09, 0xCD, 0x09, 0xB5, 0x09, 0xB6, 0x09, 0xB7, 0x09, 0xE9, 0x09, 0xEA,
    0x81, 0x02, 0x95, 0x02, 0x81, 0x03, 0xC0,
];

/// Requests and controls of a feature unit (§5.2.2.4, appendix A.9 and A.10).
#[rustfmt::skip]
mod control {
    pub const SET_CUR : u8 = 0x01;
    pub const GET_CUR : u8 = 0x81;
    pub const GET_MIN : u8 = 0x82;
    pub const GET_MAX : u8 = 0x83;
    pub const GET_RES : u8 = 0x84;
    pub const MUTE    : u8 = 0x01;
    pub const VOLUME  : u8 = 0x02;
}

/// Volume in steps of 1/256 dB.
#[rustfmt::skip]
mod level {
    pub const MIN     : i16 = -64 * 256;
    pub const MAX     : i16 = 0;
    pub const STEP    : i16 = 64;
    /// Until the headphones or the computer say: not loud.
    pub const AT_FIRST: i16 = -20 * 256;
}
/// A volume slider halfway is about 10 dB down on Windows, and headphones
/// take half of theirs as half as loud too: the share of the whole goes with
/// 10^(dB / this).
const DB_PER_TENTH: f32 = 34.0;
/// The most of AVRCP's volume.
const FULL_VOLUME: f32 = 127.0;

/// Bytes kept of sound that waits to be a whole packet: more is never there.
const PACKET_ROOM: usize = 1024;

// =============================================================================
// Types
// =============================================================================

/// The headphones a sound card is: what its handler and the node's messages
/// share.
#[derive(Debug, Clone)]
pub struct Card(Arc<Mutex<State>>);

#[derive(Debug)]
struct State {
    dev: u8,
    outputs: Sender<Message>,
    tuning: TuningCell,
    /// What the headphones take, once their node has said, and what makes it.
    format: Option<AudioFormat>,
    encoder: Option<Encoder>,
    /// The computer plays (its stream is open).
    streaming: bool,
    /// What the node was told to keep waiting, if it was told to play.
    playing: Option<u16>,
    number: u16,
    /// Samples that aren't a whole frame yet.
    samples: Vec<[i16; 2]>,
    /// Frames that aren't a whole packet yet.
    packet: Vec<u8>,
    frames: u8,
    level: i16,
    muted: bool,
}

/// The virtual device's side of a [`Card`].
struct Handler(Card);

// =============================================================================
// Public API
// =============================================================================

/// Whether `dev` plays sound, as its node announces such a device.
#[must_use]
pub fn matches(dev: &DevConnected) -> bool {
    hid_kind::classify(&dev.descriptor, dev.id_source, dev.vendor_id) == Kind::Audio
}

/// The sound card for a pair of headphones.
///
/// # Errors
/// [`DescriptorError`] only if the built-in descriptors are inconsistent.
pub fn build(
    dev: &DevConnected,
    outputs: Sender<Message>,
    tuning: TuningCell,
) -> Result<(VirtualDevice, Card), DescriptorError> {
    let buttons = u16::try_from(BUTTONS_DESCRIPTOR.len())
        .map_err(|_| DescriptorError::ConfigurationTooLong(BUTTONS_DESCRIPTOR.len()))?;
    let mut configuration = ConfigurationBuilder::new(1, 100).interface(
        interface::CONTROL,
        0,
        audio_class(1),
        2, // the product's name: Windows calls the card that
    );
    for descriptor in CONTROL_DESCRIPTORS {
        configuration = configuration.raw(descriptor)?;
    }
    configuration = configuration
        .interface(interface::SOUND, 0, audio_class(2), 0)
        .alternate(1, 1, audio_class(2));
    for descriptor in STREAM_DESCRIPTORS {
        configuration = configuration.raw(descriptor)?;
    }
    let configuration = configuration
        .sound_endpoint(SOUND_ENDPOINT, SOUND_PACKET)
        .raw(ENDPOINT_DESCRIPTOR)?
        .interface(interface::BUTTONS, 1, HID_CLASS, 0)
        .hid(buttons)?
        .interrupt_endpoint(ENDPOINT_DIR_IN | IN_ENDPOINT, 64, BUTTONS_INTERVAL)
        .build()?;
    let descriptors = DeviceDescriptors {
        device: DeviceDescriptor {
            usb_version: 0x0200,
            class: 0,
            subclass: 0,
            protocol: 0,
            max_packet_size0: 64,
            vendor_id: VENDOR_ID,
            product_id: PRODUCT_ID,
            bcd_device: BCD_DEVICE,
            manufacturer_index: 1,
            product_index: 2,
            serial_index: 3,
        },
        configuration,
        strings: vec!["Blueteeth".into(), product_name(dev), serial(dev)],
        report_descriptors: vec![(interface::BUTTONS, BUTTONS_DESCRIPTOR.to_vec())],
    };
    let card = Card(Arc::new(Mutex::new(State {
        dev: dev.dev,
        outputs,
        tuning,
        format: None,
        encoder: None,
        streaming: false,
        playing: None,
        number: 0,
        samples: Vec::new(),
        packet: Vec::with_capacity(PACKET_ROOM),
        frames: 0,
        level: level::AT_FIRST,
        muted: false,
    })));
    let device = VirtualDevice::new(descriptors, Box::new(Handler(card.clone())));
    Ok((device, card))
}

impl Card {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The node said what the headphones take: also when they have connected
    /// again, and when the service has.
    pub fn format(&self, format: AudioFormat) {
        let mut state = self.lock();
        state.encoder = Encoder::new(&format).filter(|_| format.rate == RATE);
        match &state.encoder {
            Some(encoder) => info!(
                "dev {}: headphones ready: SBC, {} kbit/s",
                state.dev,
                encoder.bit_rate(format.rate) / 1000
            ),
            None => warn!(
                "dev {}: no sound, the headphones want what isn't made: {format:?}",
                state.dev
            ),
        }
        if let Some(volume) = format.volume {
            state.level = level_of(volume);
        }
        state.format = Some(format);
        state.playing = None; // the node starts from nothing
        state.empty();
        state.tell_playing();
    }

    /// The headphones' volume was changed on them.
    pub fn volume_changed(&self, volume: u8) {
        let mut state = self.lock();
        state.level = level_of(volume);
        if let Some(format) = &mut state.format {
            format.volume = Some(volume);
        }
    }

    /// The same headphones, connected again: as device `dev`, to `outputs`.
    /// Silent until their node says what they take.
    #[must_use]
    pub fn rejoin(&self, dev: u8, outputs: Sender<Message>) -> Self {
        let mut state = self.lock();
        state.dev = dev;
        state.outputs = outputs;
        state.format = None;
        state.encoder = None;
        state.playing = None;
        drop(state);
        self.clone()
    }
}

// =============================================================================
// Core logic
// =============================================================================

/// The level a volume of the headphones' is.
fn level_of(volume: u8) -> i16 {
    if volume == 0 {
        return level::MIN;
    }
    let db = DB_PER_TENTH * (f32::from(volume.min(127)) / FULL_VOLUME).log10();
    ((db * 256.0) as i16).clamp(level::MIN, level::MAX)
}

/// The headphones' volume for a level.
fn volume_of(level: i16) -> u8 {
    if level <= level::MIN {
        return 0;
    }
    (FULL_VOLUME * 10_f32.powf(f32::from(level) / 256.0 / DB_PER_TENTH)).round() as u8
}

impl State {
    fn send(&self, message: Message) {
        if self.outputs.send(message).is_err() {
            debug!("dev {}: node link gone; sound dropped", self.dev);
        }
    }

    /// Forgets sound that wasn't sent.
    fn empty(&mut self) {
        self.samples.clear();
        self.packet.clear();
        self.frames = 0;
    }

    /// Tells the node to play or stop, if that's new to it.
    fn tell_playing(&mut self) {
        let keep = (self.streaming && self.encoder.is_some())
            .then(|| self.tuning.get().sound_delay.keep_ms());
        if keep == self.playing {
            return;
        }
        self.playing = keep;
        self.send(Message::AudioPlay {
            dev: self.dev,
            playing: keep.is_some(),
            keep_ms: keep.unwrap_or(0),
        });
    }

    fn stream(&mut self, on: bool) {
        if on == self.streaming {
            return;
        }
        info!(
            "dev {}: the computer {} playing",
            self.dev,
            if on { "starts" } else { "stops" }
        );
        self.streaming = on;
        self.empty();
        self.tell_playing();
    }

    /// Whether the headphones set their own volume.
    fn headphones_set_volume(&self) -> bool {
        self.format.is_some_and(|format| format.volume.is_some())
    }

    /// What to multiply samples with.
    fn gain(&self) -> f32 {
        if self.muted || (self.level <= level::MIN && !self.headphones_set_volume()) {
            0.0
        } else if self.headphones_set_volume() {
            1.0
        } else {
            10_f32.powf(f32::from(self.level) / 256.0 / 20.0)
        }
    }

    fn play(&mut self, data: &[u8]) {
        self.tell_playing(); // what to keep may have been set anew
        let gain = self.gain();
        let Some(mut encoder) = self.encoder.take() else {
            return; // nobody to play to: the computer's clock goes on
        };
        let scaled = |low: u8, high: u8| {
            let sample = i16::from_le_bytes([low, high]);
            if gain >= 1.0 {
                sample
            } else {
                (f32::from(sample) * gain) as i16
            }
        };
        self.samples.extend(
            data.chunks_exact(SAMPLE_LEN)
                .map(|s| [scaled(s[0], s[1]), scaled(s[2], s[3])]),
        );
        let room = self
            .format
            .map_or(0, |format| usize::from(format.max_payload))
            .min(PACKET_ROOM);
        let delay = self.tuning.get().sound_delay;
        let most = delay.most_frames().unwrap_or(MAX_AUDIO_FRAMES);
        let fit = (room / encoder.frame_len()).clamp(1, usize::from(most));
        let whole = self.samples.len() / encoder.samples() * encoder.samples();
        let samples: Vec<[i16; 2]> = self.samples.drain(..whole).collect();
        for frame in samples.chunks_exact(encoder.samples()) {
            encoder.encode(frame, &mut self.packet);
            self.frames += 1;
            if usize::from(self.frames) >= fit {
                let data = std::mem::replace(&mut self.packet, Vec::with_capacity(PACKET_ROOM));
                self.send(Message::AudioData {
                    dev: self.dev,
                    number: self.number,
                    frames: self.frames,
                    data,
                });
                self.number = self.number.wrapping_add(1);
                self.frames = 0;
            }
        }
        self.encoder = Some(encoder);
    }

    fn set_level(&mut self, level: i16) {
        let level = level.clamp(level::MIN, level::MAX);
        self.level = level;
        if !self.headphones_set_volume() {
            return;
        }
        let volume = volume_of(level);
        if let Some(format) = &mut self.format {
            format.volume = Some(volume);
        }
        self.send(Message::AudioVolume {
            dev: self.dev,
            volume,
        });
    }

    /// A request about the volume control (§5.2.2.4).
    fn volume_request(&mut self, setup: &SetupPacket, out_data: &[u8]) -> ControlResponse {
        let [selector, _] = setup.value.to_be_bytes();
        let word = |value: i16| ControlResponse::Data(value.to_le_bytes().to_vec());
        match (selector, setup.request, out_data) {
            (control::MUTE, control::SET_CUR, [on, ..]) => {
                self.muted = *on != 0;
                ControlResponse::Ack
            }
            (control::MUTE, control::GET_CUR, _) => {
                ControlResponse::Data(vec![u8::from(self.muted)])
            }
            (control::VOLUME, control::SET_CUR, [low, high, ..]) => {
                self.set_level(i16::from_le_bytes([*low, *high]));
                ControlResponse::Ack
            }
            (control::VOLUME, control::GET_CUR, _) => word(self.level),
            (control::VOLUME, control::GET_MIN, _) => word(level::MIN),
            (control::VOLUME, control::GET_MAX, _) => word(level::MAX),
            (control::VOLUME, control::GET_RES, _) => word(level::STEP),
            _ => ControlResponse::Stall,
        }
    }
}

impl DeviceHandler for Handler {
    fn sound_out(&mut self, _endpoint: u8, data: &[u8]) {
        self.0.lock().play(data);
    }

    fn set_interface(&mut self, number: u8, alternate: u8) -> bool {
        match (number, alternate) {
            (interface::SOUND, 0 | 1) => {
                self.0.lock().stream(alternate == 1);
                true
            }
            _ => alternate == 0,
        }
    }

    fn other_control(&mut self, setup: &SetupPacket, out_data: &[u8]) -> ControlResponse {
        /// A class request to an interface.
        const TO_INTERFACE: u8 = 0x21;
        const DIRECTION: u8 = 0x80;
        let to_volume = setup.index.to_be_bytes() == [VOLUME_UNIT, interface::CONTROL];
        if setup.request_type & !DIRECTION == TO_INTERFACE && to_volume {
            return self.0.lock().volume_request(setup, out_data);
        }
        debug!("sound card: request {setup:02x?} refused");
        ControlResponse::Stall
    }

    fn detached(&mut self) {
        self.0.lock().stream(false);
    }
}

#[cfg(test)]
mod tests;
