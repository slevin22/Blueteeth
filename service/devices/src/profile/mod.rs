//! How each Bluetooth device is presented to the host (plan §6).
//!
//! Most devices are passed through as the HID device they are
//! ([`crate::passthrough`]). Device families whose games and drivers expect
//! a particular USB device get a family profile instead: the device is
//! presented as that USB device and its reports are converted both ways.
//! Required for v1: every common controller works as intended (owner,
//! 2026-12-15).
//!
//! - [`xbox`]: Xbox Wireless controllers, presented as a wired Xbox 360
//!   controller (XInput).
//! - [`playstation`]: DualShock 4, DualSense and DualSense Edge, presented
//!   as their wired selves.
//! - [`switch`]: Switch Pro Controller and Joy-Con pairs, presented as a
//!   wired Pro Controller.
//! - [`steam`]: Steam Controllers (2015 BLE, 2026), presented as an Xbox
//!   360 controller.
//! - [`wii`]: the Wii U Pro Controller, presented as an Xbox 360
//!   controller.
//! - [`generic`]: other standard gamepads, also presented as an Xbox 360
//!   controller.
//! - [`crate::sound`]: headphones and speakers, presented as a sound card.
//!
//! The owner can keep any device as it is with [`Choices::passthrough`];
//! a device is never presented both ways at once.
//!
//! The owner can also have a PlayStation or Switch controller presented as
//! an Xbox 360 controller instead of its wired self ([`Choices::xbox360`]),
//! for games that only take an Xbox controller. Profiles that already
//! present an Xbox 360 controller (Xbox, Steam, Wii U, generic gamepads)
//! are the same either way, and devices that aren't gamepads (keyboards,
//! mice, anything passed through) ignore it: see [`xbox360_option`].

pub mod actions;
pub mod generic;
mod pad;
pub mod playstation;
pub mod remap;
pub mod steam;
pub mod switch;
#[cfg(test)]
mod test_support;
pub mod tuning;
pub mod wii;
pub mod xbox;

// =============================================================================
// Imports
// =============================================================================

use std::sync::mpsc::Sender;
use std::time::Instant;

use crate::console::presets::Faces;
use crate::descriptors::DescriptorError;
use crate::device::VirtualDevice;
use crate::passthrough;
use crate::sound;
use crate::touchpad::Pad;
use crate::tunnel::message::{DevConnected, IdSource, Message, PadMotion, ReplyStatus};
use crate::xbox360;
use remap::ButtonMap;
use tuning::{Tuning, TuningCell};

// =============================================================================
// Constants
// =============================================================================

/// Identify's motor speed (of 255): strong enough to find the pad, at any
/// rumble strength setting.
pub const IDENTIFY_SPEED: u8 = 200;

// =============================================================================
// Types
// =============================================================================

/// Turns the node's input reports into what the presented device sends.
#[derive(Debug)]
pub enum Converter {
    /// Reports go out unchanged.
    Passthrough,
    /// Xbox Wireless reports become Xbox 360 reports.
    Xbox(Box<xbox::Converter>),
    /// A generic gamepad's reports become Xbox 360 reports.
    Generic(Box<generic::Converter>),
    /// A DualShock 4's Bluetooth reports become the wired DS4's.
    Ds4(Box<playstation::ds4::Converter>),
    /// A DualSense's Bluetooth reports become the wired DualSense's.
    DualSense(Box<playstation::dualsense::Converter>),
    /// A Switch controller's reports become a wired Pro Controller's.
    Switch(Box<switch::Converter>),
    /// A Steam Controller's reports become Xbox 360 reports.
    Steam(Box<steam::Converter>),
    /// A Wii U Pro Controller's reports become Xbox 360 reports.
    Wii(Box<wii::Converter>),
    /// Headphones: their buttons go out unchanged, and the computer's sound
    /// goes to them.
    Sound(sound::Card),
}

/// The owner's choices about how devices are presented.
#[derive(Debug, Clone, Default)]
pub struct Choices {
    /// Devices (USB vendor ID, product ID) to pass through as they are,
    /// even if a profile would convert them.
    pub passthrough: Vec<(u16, u16)>,
    /// This device, if it's a Joy-Con, is used on its own, held sideways,
    /// instead of joining the other half (gui-plan §4.5).
    pub joycon_single: bool,
    /// This device, if it's a Joy-Con in pair mode, pairs only with the
    /// Joy-Con at this address; `None` pairs automatically
    /// ([`switch::partners`]).
    pub joycon_partner: Option<[u8; 6]>,
    /// This device, if it's a PlayStation or Switch controller, is
    /// presented as an Xbox 360 controller instead of its wired self.
    pub xbox360: bool,
    /// Its dead zone, rumble strength, face buttons and idle time, shared
    /// with its virtual device and changed in place ([`tuning`]).
    pub tuning: TuningCell,
    /// The node whose console this device plays on ([`crate::console`]), by
    /// serial, instead of a computer.
    pub console: Option<String>,
    /// That node passes it on as it is ([`crate::pads`]).
    pub as_is: bool,
    /// The TV box it plays on ([`crate::tv`]), by id, instead of either.
    pub tv: Option<String>,
    /// Headphones have their microphone too ([`sound`]).
    pub microphone: bool,
}

impl Choices {
    /// Whether it plays on a computer: not on a console, nor a TV box.
    #[must_use]
    pub fn on_computer(&self) -> bool {
        self.console.is_none() && self.tv.is_none()
    }
}

/// What the Xbox 360 presentation means for a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Xbox360Option {
    /// Its profile presents its own wired form; Xbox 360 is the
    /// alternative (PlayStation and Switch controllers).
    Available,
    /// Its profile already presents an Xbox 360 controller (Xbox, Steam,
    /// Wii U, generic gamepads).
    Native,
    /// Not a gamepad with a profile (keyboards, mice, remotes): it's passed
    /// through as it is, and the choice doesn't apply.
    NotApplicable,
}

/// A device ready to export, and how to convert its reports.
#[derive(Debug)]
pub struct Presented {
    /// The virtual USB device.
    pub device: VirtualDevice,
    /// Its input report converter.
    pub converter: Converter,
}

// =============================================================================
// Public API
// =============================================================================

/// [`PadMotion`]'s steps in 1 °/s and in 1 g.
pub(crate) const MOTION_DEGREE: f32 = 13371.0 / 936.0;
pub(crate) const MOTION_G: f32 = 4096.0;

/// A [`PadMotion`] value: the nearest there is.
#[allow(clippy::cast_possible_truncation)] // `as` stops at the ends
pub(crate) fn motion_step(value: f32) -> i16 {
    value.round() as i16
}

impl Converter {
    /// The endpoint and report to send for an input report from the node,
    /// or `None` if the presented device has nothing to send for it, with
    /// `tuning`'s dead zone and face buttons applied ([`tuning`]; a Switch
    /// controller as itself applies its dead zone with each stick's
    /// calibration, in [`switch::pro`]).
    pub fn input(&mut self, report: Vec<u8>, tuning: Tuning) -> Option<(u8, Vec<u8>)> {
        let (endpoint, mut out) = self.convert(report)?;
        if self.presents_xbox360() {
            // Pressing the touchpad came as View.
            let pressed = self.touchpad().is_some_and(|pad| pad.only_click);
            if pressed && !tuning.touch.now.press_is_back() {
                if let Some(mut state) = xbox360::State::parse(&out) {
                    state.buttons &= !xbox360::button::BACK;
                    out = state.report().to_vec();
                }
            }
            let nintendo = matches!(self, Self::Switch(_) | Self::Wii(_));
            if nintendo && tuning.by_label {
                if let Some(mut state) = xbox360::State::parse(&out) {
                    state.buttons = tuning::swap_face_buttons(state.buttons);
                    out = state.report().to_vec();
                }
            }
        }
        self.dead_zone(&mut out, tuning.deadzone);
        Some((endpoint, out))
    }

    /// Applies a dead zone of `percent` to a report [`Self::input`] made
    /// without one.
    pub fn dead_zone(&self, out: &mut Vec<u8>, percent: u8) {
        if percent == 0 {
            return;
        }
        if self.presents_xbox360() {
            if let Some(mut state) = xbox360::State::parse(out) {
                tuning::deadzone_state(&mut state, percent);
                *out = state.report().to_vec();
            }
        } else if matches!(self, Self::Ds4(_) | Self::DualSense(_))
            && out.len() > 4
            && out[0] == 0x01
        {
            // The wired pads' sticks: bytes 1-4, left X, Y, right X, Y.
            (out[1], out[2]) = tuning::radial_u8(out[1], out[2], percent);
            (out[3], out[4]) = tuning::radial_u8(out[3], out[4], percent);
        }
    }

    /// Where the sticks are in a report [`Self::input`] made without a dead
    /// zone: left X, Y, right X, Y, each -32768 to 32767.
    #[must_use]
    pub fn sticks(&self, report: &[u8]) -> Option<[i16; 4]> {
        let state = match self {
            Self::Switch(c) if !self.presents_xbox360() => c.controls_raw(),
            _ => self.controls(report)?,
        };
        Some([state.left_x, state.left_y, state.right_x, state.right_y])
    }

    /// Has each button do what `tuning` says ([`remap`]), in a report
    /// [`Self::input`] made. A Switch controller as itself does so already
    /// in [`switch::pro`], for its answers to the host too.
    pub fn remap(&self, report: &mut Vec<u8>, tuning: &Tuning) {
        if tuning.buttons.is_plain() {
            return;
        }
        let layout = match self {
            _ if self.presents_xbox360() => {
                if let Some(state) = xbox360::State::parse(report) {
                    *report = self.remapped(&state, tuning).report().to_vec();
                }
                return;
            }
            Self::Ds4(_) => playstation::ds4::LAYOUT,
            Self::DualSense(_) => playstation::dualsense::LAYOUT,
            _ => return,
        };
        if let Some(state) = self.controls(report) {
            tuning.buttons.playstation(report, layout, &state);
        }
    }

    /// `state` ([`Self::controls`]) with each button doing what `tuning`
    /// says. A profile goes by where a button is, so a Nintendo controller's
    /// face buttons that go by label are put back in their places for it.
    #[must_use]
    pub fn remapped(&self, state: &xbox360::State, tuning: &Tuning) -> xbox360::State {
        if !self.reads_by_label(tuning) {
            return tuning.buttons.state(state);
        }
        let swapped = |state: &xbox360::State| xbox360::State {
            buttons: tuning::swap_face_buttons(state.buttons),
            ..*state
        };
        swapped(&tuning.buttons.state(&swapped(state)))
    }

    /// Whether `report` is taken again through [`Self::input`] for turbo and
    /// macros: a Switch controller shown as itself has them in the report it
    /// makes. The others' are put on what it made.
    #[must_use]
    pub fn made_anew(&self) -> bool {
        matches!(self, Self::Switch(_)) && !self.presents_xbox360()
    }

    /// Whether `made` ([`Self::input`] made it) says what is held: not the
    /// answer of a Switch controller to its host.
    #[must_use]
    pub fn says_held(&self, made: &[u8]) -> bool {
        self.controls(made).is_some() && (!self.made_anew() || made.first() == Some(&0x30))
    }

    /// What each button does at this moment, with turbo and macros
    /// ([`actions`]): `tuning`'s with what `cell` plays, for the controls in
    /// `report` ([`Self::input`] made it).
    #[must_use]
    pub fn buttons_now(&self, report: &[u8], tuning: &Tuning, cell: &TuningCell) -> ButtonMap {
        if !cell.has_actions() {
            return tuning.buttons;
        }
        let Some(mut controls) = self.controls(report) else {
            return tuning.buttons;
        };
        if self.reads_by_label(tuning) {
            controls.buttons = tuning::swap_face_buttons(controls.buttons);
        }
        cell.buttons_now(tuning.buttons, remap::held_in(&controls), Instant::now())
    }

    /// Whether the report's face buttons are swapped from where they are on
    /// the controller.
    fn reads_by_label(&self, tuning: &Tuning) -> bool {
        let nintendo = matches!(self, Self::Switch(_) | Self::Wii(_));
        nintendo && tuning.by_label && self.presents_xbox360()
    }

    /// What the face buttons of the controls [`Self::remapped`] gives go by
    /// on a console.
    #[must_use]
    pub fn console_faces(&self, tuning: &Tuning) -> Faces {
        Faces {
            nintendo: matches!(self, Self::Switch(_) | Self::Wii(_)),
            read_by_label: tuning.by_label,
            by_label: tuning.console_by_label,
            kind: tuning.console,
        }
    }

    /// The tuning it goes by, if that isn't its own: a Joy-Con pair has one.
    pub fn shared_tuning(&self) -> Option<TuningCell> {
        match self {
            Self::Switch(c) => Some(c.tuning_cell()),
            _ => None,
        }
    }

    /// Whether the presented device is an Xbox 360 controller.
    pub fn presents_xbox360(&self) -> bool {
        match self {
            Self::Passthrough | Self::Sound(_) => false,
            Self::Xbox(_) | Self::Generic(_) | Self::Steam(_) | Self::Wii(_) => true,
            Self::Ds4(c) => c.is_xbox360(),
            Self::DualSense(c) => c.is_xbox360(),
            Self::Switch(c) => c.is_xbox360(),
        }
    }

    /// The controls in a report [`Self::input`] made, as an Xbox 360
    /// controller's, before [`Self::remap`] (for idle, quick switches and,
    /// remapped, the window's Diagnose); `None` for
    /// passthrough, whose reports aren't read.
    pub fn controls(&self, report: &[u8]) -> Option<xbox360::State> {
        match self {
            Self::Passthrough | Self::Sound(_) => None,
            _ if self.presents_xbox360() => xbox360::State::parse(report),
            Self::Ds4(_) => {
                (report.first() == Some(&1)).then(|| playstation::ds4::usb_to_xbox(report))
            }
            Self::DualSense(_) => {
                (report.first() == Some(&1)).then(|| playstation::dualsense::usb_to_xbox(report))
            }
            Self::Switch(c) => Some(c.controls()),
            Self::Xbox(_) | Self::Generic(_) | Self::Steam(_) | Self::Wii(_) => None,
        }
    }

    /// How the controller moves, for a console, if it says: from its latest
    /// report, in a Pro Controller's axes and units whatever it's presented
    /// as. (A Steam Controller's and a Wii Remote's isn't read.)
    #[must_use]
    pub fn motion(&self) -> Option<PadMotion> {
        match self {
            Self::Ds4(converter) => converter.motion(),
            Self::DualSense(converter) => converter.motion(),
            Self::Switch(converter) => converter.motion(),
            _ => None,
        }
    }

    /// Its touchpad in its latest report, if it's a controller with one
    /// that's read ([`crate::touchpad`]).
    #[must_use]
    pub fn touchpad(&self) -> Option<Pad> {
        match self {
            Self::Ds4(converter) => Some(converter.touchpad()),
            Self::DualSense(converter) => Some(converter.touchpad()),
            _ => None,
        }
    }

    /// For a Joy-Con pair, the right half's motion as a Switch report: the
    /// PC gets the left's ([`crate::test_data::of_switch`] reads it).
    pub fn right_motion(&self) -> Option<Vec<u8>> {
        match self {
            Self::Switch(converter) => converter.right_motion().map(|full| full.to_vec()),
            _ => None,
        }
    }

    /// Whether [`Self::identify`] can rumble it.
    pub fn can_identify(&self) -> bool {
        !matches!(self, Self::Passthrough | Self::Generic(_) | Self::Sound(_))
    }

    /// Identify: starts (`on`) or stops a short rumble at a fixed strength,
    /// through the device's own output, with the lights flashed where its
    /// presentation sets them (afterwards the caller shows the player
    /// number again, [`Self::show_player`]). `dev` and `outputs` are the
    /// device's tunnel number and its node's channel. Returns false if it
    /// can't rumble (generic gamepads, passthrough).
    pub fn identify(&mut self, on: bool, dev: u8, outputs: &Sender<Message>) -> bool {
        match self {
            Self::Xbox(c) => c.identify(dev, outputs, on),
            Self::Ds4(c) => c.identify(on),
            Self::DualSense(c) => c.identify(on),
            Self::Switch(c) => c.identify(on),
            Self::Steam(c) => c.identify(on),
            Self::Wii(c) => c.identify(on),
            Self::Passthrough | Self::Generic(_) | Self::Sound(_) => return false,
        }
        true
    }

    /// Its virtual device goes and the device stays (played elsewhere, or
    /// plugged in again): stops the rumble the host can't stop any more.
    pub fn stop_rumble(&mut self, dev: u8, outputs: &Sender<Message>) {
        match self {
            Self::Xbox(_) => xbox::stop_rumble(dev, outputs),
            Self::Ds4(c) => c.stop_rumble(),
            Self::DualSense(c) => c.stop_rumble(),
            Self::Switch(c) => c.stop_rumble(),
            _ => {
                self.identify(false, dev, outputs);
            }
        }
    }

    fn convert(&mut self, report: Vec<u8>) -> Option<(u8, Vec<u8>)> {
        match self {
            Self::Passthrough => Some((passthrough::IN_ENDPOINT, report)),
            Self::Sound(_) => Some((sound::IN_ENDPOINT, report)),
            Self::Xbox(converter) => converter.input(&report),
            Self::Generic(converter) => converter.input(&report),
            Self::Ds4(converter) => converter.input(&report),
            Self::DualSense(converter) => converter.input(&report),
            Self::Switch(converter) => converter.input(&report),
            Self::Steam(converter) => converter.input(&report),
            Self::Wii(converter) => converter.input(&report),
        }
    }

    /// Does what is due without waiting for input (sending queued output).
    pub fn tick(&mut self, now: Instant) {
        match self {
            Self::Switch(converter) => converter.tick(now),
            Self::Steam(converter) => converter.tick(now),
            Self::Wii(converter) => converter.tick(now),
            _ => {}
        }
    }

    /// When [`Self::tick`] next has something to do, if ever.
    pub fn wake_at(&self) -> Option<Instant> {
        match self {
            Self::Switch(converter) => converter.wake_at(),
            Self::Steam(converter) => converter.wake_at(),
            Self::Wii(converter) => converter.wake_at(),
            _ => None,
        }
    }

    /// The device is gone. Returns whether its virtual device should go
    /// too: false while another device (the other Joy-Con) still uses it.
    pub fn leave(&self) -> bool {
        match self {
            Self::Switch(converter) => converter.leave(),
            _ => true,
        }
    }

    /// Shows player number `slot` (1-8) on the device's own player
    /// indicator, where its presentation has one Blueteeth sets: a Switch
    /// controller's player lights, a DualSense's player LEDs and light bar,
    /// a DualShock 4's light bar, in `colour`; those two as an Xbox 360
    /// controller too, as no game sets them then. As one, a Switch controller's
    /// (and a Wii U Pro Controller's, always presented as one) follow the
    /// number Windows gives instead, and the rest have none. Returns
    /// whether it showed it. Sent once per change: a game that sets the
    /// lights afterwards wins.
    pub fn show_player(&mut self, slot: u8, colour: [u8; 3]) -> bool {
        match self {
            Self::Ds4(converter) => converter.show_player(colour),
            Self::DualSense(converter) => converter.show_player(slot, colour),
            Self::Switch(converter) => return converter.show_player(slot),
            Self::Passthrough
            | Self::Xbox(_)
            | Self::Generic(_)
            | Self::Steam(_)
            | Self::Wii(_)
            | Self::Sound(_) => return false,
        }
        true
    }

    /// The device's battery charge in percent, where its profile knows it.
    pub fn battery(&self) -> Option<u8> {
        match self {
            Self::Switch(converter) => converter.battery(),
            _ => None,
        }
    }

    /// The report that releases everything on the presented device (sticks
    /// centred, no buttons, triggers up): endpoint and report. Sent while a
    /// device is away for its grace period so nothing stays held. `None`
    /// for passthrough (its neutral report isn't known), and for a Switch
    /// controller the host hasn't started streaming.
    pub fn neutral(&self) -> Option<(u8, Vec<u8>)> {
        match self {
            Self::Passthrough => None,
            Self::Sound(_) => Some((sound::IN_ENDPOINT, vec![0])),
            Self::Xbox(_) | Self::Generic(_) | Self::Steam(_) | Self::Wii(_) => Some((
                crate::xbox360::IN_ENDPOINT,
                crate::xbox360::State::default().report().to_vec(),
            )),
            Self::Ds4(converter) if converter.is_xbox360() => Some((
                crate::xbox360::IN_ENDPOINT,
                crate::xbox360::State::default().report().to_vec(),
            )),
            Self::DualSense(converter) if converter.is_xbox360() => Some((
                crate::xbox360::IN_ENDPOINT,
                crate::xbox360::State::default().report().to_vec(),
            )),
            Self::Ds4(converter) => Some(converter.neutral()),
            Self::DualSense(converter) => Some(converter.neutral()),
            Self::Switch(converter) => converter.neutral(),
        }
    }

    /// Whether the presented device can be kept through a short gap: its
    /// neutral report is known (everything but passthrough).
    pub fn can_hold(&self) -> bool {
        !matches!(self, Self::Passthrough)
    }

    /// The same device connected again, for the virtual device it left: its
    /// new converter shares the state the virtual device's output handler
    /// holds, so the host's rumble and lights keep working. `None` where
    /// they share nothing (generic gamepads, passthrough), which get a
    /// fresh converter.
    pub fn rejoin(&self, dev: &DevConnected, outputs: Sender<Message>) -> Option<Converter> {
        match self {
            Self::Xbox(converter) => Some(Self::Xbox(Box::new(converter.rejoin(dev, &outputs)))),
            Self::Ds4(converter) => Some(Self::Ds4(Box::new(converter.rejoin(dev, outputs)))),
            Self::DualSense(converter) => {
                Some(Self::DualSense(Box::new(converter.rejoin(dev, outputs))))
            }
            Self::Switch(converter) => Some(Self::Switch(Box::new(converter.rejoin(dev, outputs)))),
            Self::Steam(converter) => Some(Self::Steam(Box::new(converter.rejoin(dev, outputs)))),
            Self::Wii(converter) => Some(Self::Wii(Box::new(converter.rejoin(dev, outputs)))),
            Self::Sound(card) => Some(Self::Sound(card.rejoin(dev.dev, outputs))),
            Self::Passthrough | Self::Generic(_) => None,
        }
    }

    /// The Joy-Con pair this device is part of, if any.
    pub fn pair(&self) -> Option<switch::Pair> {
        match self {
            Self::Switch(converter) => converter.pair(),
            _ => None,
        }
    }

    /// Reports to read from the device once it's connected (`GET_REPORT`):
    /// report type and ID. Their answers go to [`Self::report_reply`].
    pub fn wanted_reports(&self) -> Vec<(u8, u8)> {
        match self {
            Self::Passthrough
            | Self::Xbox(_)
            | Self::Generic(_)
            | Self::Switch(_)
            | Self::Steam(_)
            | Self::Wii(_)
            | Self::Sound(_) => Vec::new(),
            Self::Ds4(converter) => converter.wanted_reports(),
            Self::DualSense(converter) => converter.wanted_reports(),
        }
    }

    /// The device's answer to a report from [`Self::wanted_reports`].
    /// `report` is empty unless `status` is [`ReplyStatus::Ok`].
    pub fn report_reply(
        &mut self,
        report_type: u8,
        report_id: u8,
        status: ReplyStatus,
        report: &[u8],
    ) {
        match self {
            Self::Passthrough
            | Self::Xbox(_)
            | Self::Generic(_)
            | Self::Switch(_)
            | Self::Steam(_)
            | Self::Wii(_)
            | Self::Sound(_) => {
                let _ = (report_type, report_id, status, report);
            }
            Self::Ds4(converter) => {
                if report_type == 3 {
                    converter.report_reply(report_id, status, report);
                }
            }
            Self::DualSense(converter) => {
                if report_type == 3 {
                    converter.report_reply(report_id, status, report);
                }
            }
        }
    }

    /// Short name of the presentation, for logs.
    pub fn family(&self) -> &'static str {
        match self {
            Self::Passthrough => "HID passthrough",
            Self::Xbox(_) => "Xbox 360 controller",
            Self::Generic(_) => "Xbox 360 controller, from a generic gamepad",
            Self::Ds4(converter) => converter.family(),
            Self::DualSense(converter) => converter.family(),
            Self::Switch(converter) => converter.family(),
            Self::Steam(converter) => converter.family(),
            Self::Wii(converter) => converter.family(),
            Self::Sound(_) => "sound card",
        }
    }
}

/// Builds the virtual device for a connected Bluetooth device: its family
/// profile if one matches and the owner hasn't chosen passthrough for it,
/// otherwise passthrough. The host's output (LEDs, rumble) goes to
/// `outputs` as `OUTPUT_REPORT` messages.
///
/// # Errors
/// [`DescriptorError`] if the device's descriptors can't be built.
pub fn build(
    dev: &DevConnected,
    outputs: Sender<Message>,
    choices: &Choices,
) -> Result<Presented, DescriptorError> {
    if sound::matches(dev) {
        let (device, card) =
            sound::build(dev, outputs, choices.tuning.clone(), choices.microphone)?;
        return Ok(Presented {
            device,
            converter: Converter::Sound(card),
        });
    }
    if !chosen_passthrough(dev, choices) {
        if let Some(converter) = xbox::Converter::for_device(dev) {
            return Ok(Presented {
                device: xbox::device(dev, &converter, outputs, choices.tuning.clone())?,
                converter: Converter::Xbox(Box::new(converter)),
            });
        }
        if playstation::ds4::matches(dev) {
            let (device, converter) = if choices.xbox360 {
                playstation::ds4::build_xbox360(dev, outputs, choices.tuning.clone())?
            } else {
                playstation::ds4::build(dev, outputs, choices.tuning.clone())?
            };
            return Ok(Presented {
                device,
                converter: Converter::Ds4(Box::new(converter)),
            });
        }
        if playstation::dualsense::matches(dev) {
            let (device, converter) = if choices.xbox360 {
                playstation::dualsense::build_xbox360(dev, outputs, choices.tuning.clone())?
            } else {
                playstation::dualsense::build(dev, outputs, choices.tuning.clone())?
            };
            return Ok(Presented {
                device,
                converter: Converter::DualSense(Box::new(converter)),
            });
        }
        if let Some(role) = switch::role(dev) {
            let (device, converter) = switch::build(
                dev,
                role,
                choices.joycon_single,
                choices.xbox360,
                outputs,
                choices.tuning.clone(),
            )?;
            return Ok(Presented {
                device,
                converter: Converter::Switch(Box::new(converter)),
            });
        }
        if let Some(model) = steam::model(dev) {
            let (device, converter) = steam::build(dev, model, outputs, choices.tuning.clone())?;
            return Ok(Presented {
                device,
                converter: Converter::Steam(Box::new(converter)),
            });
        }
        if wii::matches(dev) {
            let (device, converter) = wii::build(dev, outputs, choices.tuning.clone())?;
            return Ok(Presented {
                device,
                converter: Converter::Wii(Box::new(converter)),
            });
        }
        if let Some(converter) = generic::Converter::for_device(dev) {
            return Ok(Presented {
                device: generic::device(dev)?,
                converter: Converter::Generic(Box::new(converter)),
            });
        }
    }
    Ok(Presented {
        device: passthrough::build(dev, outputs)?,
        converter: Converter::Passthrough,
    })
}

/// What the Xbox 360 presentation means for `dev`, going by the profile
/// [`build`] would pick (whatever the owner chose).
pub fn xbox360_option(dev: &DevConnected) -> Xbox360Option {
    if xbox::Converter::for_device(dev).is_some() {
        Xbox360Option::Native
    } else if playstation::ds4::matches(dev)
        || playstation::dualsense::matches(dev)
        || switch::role(dev).is_some()
    {
        Xbox360Option::Available
    } else if steam::model(dev).is_some()
        || wii::matches(dev)
        || generic::Converter::for_device(dev).is_some()
    {
        Xbox360Option::Native
    } else {
        Xbox360Option::NotApplicable
    }
}

impl Xbox360Option {
    /// The name the window's API uses: `available`, `native` or `none`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Native => "native",
            Self::NotApplicable => "none",
        }
    }
}

/// The Joy-Con half a newly connected device can fill in an existing pair,
/// if it's a Joy-Con the owner hasn't chosen to pass through.
pub fn joycon_role(dev: &DevConnected, choices: &Choices) -> Option<switch::Role> {
    if chosen_passthrough(dev, choices) || choices.joycon_single {
        return None;
    }
    switch::role(dev).filter(|role| *role != switch::Role::Whole)
}

/// Whether `before` and `after` present `dev` the same way: only the
/// choices that matter for it are compared (passthrough for a device with
/// a profile, Xbox 360 for PlayStation and Switch controllers, single or
/// pair and the chosen partner for Joy-Con), so a change elsewhere doesn't
/// rebuild it.
pub fn same_presentation(dev: &DevConnected, before: &Choices, after: &Choices) -> bool {
    if before.tv != after.tv
        || before.as_is != after.as_is
        || (after.as_is && before.console != after.console)
    {
        return false;
    }
    if before.microphone != after.microphone && sound::matches(dev) {
        return false;
    }
    let option = xbox360_option(dev);
    if option == Xbox360Option::NotApplicable {
        return true; // passed through whatever the choices
    }
    if before.console != after.console {
        return false;
    }
    let through = chosen_passthrough(dev, before);
    if through != chosen_passthrough(dev, after) {
        return false;
    }
    let joycon = switch::role(dev).is_some_and(|role| role != switch::Role::Whole);
    through
        || ((option != Xbox360Option::Available || before.xbox360 == after.xbox360)
            && (!joycon
                || (before.joycon_single == after.joycon_single
                    && (after.joycon_single || before.joycon_partner == after.joycon_partner))))
}

/// Whether [`build`] passes `dev` through as it is: it has no profile, or
/// the owner chose so.
pub fn passes_through(dev: &DevConnected, choices: &Choices) -> bool {
    chosen_passthrough(dev, choices) || xbox360_option(dev) == Xbox360Option::NotApplicable
}

/// Whether the owner chose to pass `dev` through as it is.
fn chosen_passthrough(dev: &DevConnected, choices: &Choices) -> bool {
    dev.id_source != IdSource::Unknown
        && choices
            .passthrough
            .contains(&(dev.vendor_id, dev.product_id))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
