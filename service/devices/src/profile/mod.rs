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
            Self::Passthrough => false,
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
            Self::Passthrough => None,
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
        !matches!(self, Self::Passthrough | Self::Generic(_))
    }

    /// Identify: starts (`on`) or stops a short rumble at a fixed strength,
    /// through the device's own output, with the lights flashed where its
    /// presentation sets them (afterwards the caller shows the player
    /// number again, [`Self::show_player`]). `dev` and `outputs` are the
    /// device's tunnel number and its node's channel. Returns false if it
    /// can't rumble (generic gamepads, passthrough).
    pub fn identify(&mut self, on: bool, dev: u8, outputs: &Sender<Message>) -> bool {
        match self {
            Self::Xbox(_) => xbox::identify(dev, outputs, on),
            Self::Ds4(c) => c.identify(on),
            Self::DualSense(c) => c.identify(on),
            Self::Switch(c) => c.identify(on),
            Self::Steam(c) => c.identify(on),
            Self::Wii(c) => c.identify(on),
            Self::Passthrough | Self::Generic(_) => return false,
        }
        true
    }

    /// Its virtual device goes and the device stays (played elsewhere, or
    /// plugged in again): stops the rumble the host can't stop any more.
    pub fn stop_rumble(&mut self, dev: u8, outputs: &Sender<Message>) {
        match self {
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
            | Self::Wii(_) => return false,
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
            | Self::Wii(_) => Vec::new(),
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
            | Self::Wii(_) => {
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
mod tests {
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
}
