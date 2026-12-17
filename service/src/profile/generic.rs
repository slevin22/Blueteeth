//! Generic Bluetooth gamepads, presented as a wired Xbox 360 controller
//! (plan §6 step 3; research: `docs/research/controllers-steam-xbox-generic.md`
//! §5 and §7).
//!
//! Windows gives XInput only to Xbox controllers, so a gamepad passed
//! through is invisible to XInput-only games, and DirectInput drops its
//! Brake/Accelerator triggers. A "standard gamepad" is therefore converted
//! by default:
//!
//! - a Game Pad, Joystick or Multi-axis Controller collection,
//! - with X/Y and a second stick (Z/Rz or Rx/Ry, at least 8 bits),
//! - a hat switch or the four D-pad usages,
//! - 10 to 16 buttons,
//! - and no Steering, Rudder, Throttle, Slider, Dial or Wheel (wheels and
//!   flight sticks stay passthrough).
//!
//! Buttons follow the Android/Linux gamepad order (button n is
//! `BTN_GAMEPAD + n - 1`): 1 A, 2 B, 4 X, 5 Y, 7 LB, 8 RB, 9/10 the triggers
//! when there are no analog ones, 11 Back, 12 Start, 13 Guide, 14/15 the
//! stick clicks. Xbox controllers in layouts A and B use the same order.
//! Pads that number their buttons differently need a per-device table,
//! which doesn't exist yet. Consumer AC Back / AC Home and System Main Menu
//! also press Back and Guide, wherever the pad puts them.
//!
//! Triggers are Brake/Accelerator if present, otherwise whichever of Z/Rz
//! and Rx/Ry isn't the right stick (the smaller pair is the triggers;
//! Z/Rz is the stick on a tie, as on Android).
//!
//! Rumble isn't forwarded: generic pads have no common rumble report.
//! Sony, Nintendo and Valve pads are left to their own profiles, and stay
//! passthrough until those exist: their buttons aren't in this order.

// =============================================================================
// Imports
// =============================================================================

use crate::descriptors::DescriptorError;
use crate::device::{DeviceHandler, VirtualDevice};
use crate::hid_report::{page, Field, InputMap};
use crate::passthrough;
use crate::tunnel::message::{DevConnected, IdSource};
use crate::xbox360::{self, button, State};

use super::pad::{self, axis};

// =============================================================================
// Constants
// =============================================================================

/// USB vendor IDs whose pads get their own profiles: Sony, Nintendo, Valve.
const OWN_PROFILE_VENDORS: [u16; 3] = [0x054C, 0x057E, 0x28DE];

#[rustfmt::skip]
mod usage {
    pub const JOYSTICK         : u16 = 0x04;
    pub const GAME_PAD         : u16 = 0x05;
    pub const MULTI_AXIS       : u16 = 0x08;
    pub const X                : u16 = 0x30;
    pub const Y                : u16 = 0x31;
    pub const Z                : u16 = 0x32;
    pub const RX               : u16 = 0x33;
    pub const RY               : u16 = 0x34;
    pub const RZ               : u16 = 0x35;
    pub const SLIDER           : u16 = 0x36;
    pub const DIAL             : u16 = 0x37;
    pub const WHEEL            : u16 = 0x38;
    pub const HAT_SWITCH       : u16 = 0x39;
    pub const SYSTEM_MAIN_MENU : u16 = 0x85;
    pub const DPAD_UP          : u16 = 0x90;
    pub const DPAD_DOWN        : u16 = 0x91;
    pub const DPAD_RIGHT       : u16 = 0x92;
    pub const DPAD_LEFT        : u16 = 0x93;
}

#[rustfmt::skip]
mod simulation {
    pub const RUDDER      : u16 = 0xBA;
    pub const THROTTLE    : u16 = 0xBB;
    pub const ACCELERATOR : u16 = 0xC4;
    pub const BRAKE       : u16 = 0xC5;
    pub const STEERING    : u16 = 0xC8;
}

#[rustfmt::skip]
mod consumer {
    pub const AC_HOME : u16 = 0x223;
    pub const AC_BACK : u16 = 0x224;
}

const MIN_BUTTONS: u16 = 10;
const MAX_BUTTONS: u16 = 16;
const MIN_STICK_BITS: u32 = 8;

/// Android/Linux gamepad button numbers and their Xbox 360 buttons.
#[rustfmt::skip]
const BUTTONS: [(u16, u16); 11] = [
    (1,  button::A),
    (2,  button::B),
    (4,  button::X),
    (5,  button::Y),
    (7,  button::LB),
    (8,  button::RB),
    (11, button::BACK),
    (12, button::START),
    (13, button::GUIDE),
    (14, button::LEFT_STICK),
    (15, button::RIGHT_STICK),
];

/// Buttons used as the triggers when the pad has no analog ones.
const DIGITAL_TRIGGERS: (u16, u16) = (9, 10);

#[rustfmt::skip]
const DPAD: [(u16, u16); 4] = [
    (usage::DPAD_UP,    button::DPAD_UP),
    (usage::DPAD_DOWN,  button::DPAD_DOWN),
    (usage::DPAD_RIGHT, button::DPAD_RIGHT),
    (usage::DPAD_LEFT,  button::DPAD_LEFT),
];

/// Controls outside the button page that press Back or Guide.
#[rustfmt::skip]
const EXTRA_BUTTONS: [(u16, u16, u16); 3] = [
    (page::CONSUMER,        consumer::AC_BACK,       button::BACK),
    (page::CONSUMER,        consumer::AC_HOME,       button::GUIDE),
    (page::GENERIC_DESKTOP, usage::SYSTEM_MAIN_MENU, button::GUIDE),
];

// =============================================================================
// Types
// =============================================================================

/// Turns a generic gamepad's input reports into Xbox 360 ones.
#[derive(Debug)]
pub struct Converter {
    uses_report_ids: bool,
    /// Every report ID the mapped controls are in, with its latest report.
    latest: Vec<(u8, Option<Vec<u8>>)>,
    left_x: Field,
    left_y: Field,
    right_x: Field,
    right_y: Field,
    left_trigger: Option<Field>,
    right_trigger: Option<Field>,
    hat: Option<Field>,
    /// D-pad usages and buttons, each with the Xbox 360 button it presses.
    buttons: Vec<(Field, u16)>,
}

/// The presented controller doesn't rumble: output is dropped.
struct NoOutput;

impl DeviceHandler for NoOutput {}

// =============================================================================
// Public API
// =============================================================================

impl Converter {
    /// The converter for `dev`, or `None` if it isn't a standard gamepad or
    /// its maker has a profile of its own.
    pub fn for_device(dev: &DevConnected) -> Option<Self> {
        if dev.id_source == IdSource::UsbIf && OWN_PROFILE_VENDORS.contains(&dev.vendor_id) {
            return None;
        }
        let map = InputMap::parse(&dev.descriptor).ok()?;
        Self::from_map(&map)
    }

    /// The converter for a parsed descriptor; see the module docs.
    fn from_map(map: &InputMap) -> Option<Self> {
        let is_pad = |&(page_, usage_): &(u16, u16)| {
            page_ == page::GENERIC_DESKTOP
                && matches!(
                    usage_,
                    usage::JOYSTICK | usage::GAME_PAD | usage::MULTI_AXIS
                )
        };
        let application = u8::try_from(map.applications.iter().position(is_pad)?).ok()?;
        let controls: Vec<Field> = map
            .fields
            .iter()
            .filter(|f| f.application == application)
            .copied()
            .collect();
        let find = |page_: u16, usage_: u16| {
            controls
                .iter()
                .find(|f| f.usage_page == page_ && f.usage == usage_)
                .copied()
        };
        let desktop = |usage_| find(page::GENERIC_DESKTOP, usage_);
        let sim = |usage_| find(page::SIMULATION, usage_);

        let not_a_pad = [
            simulation::STEERING,
            simulation::RUDDER,
            simulation::THROTTLE,
        ]
        .into_iter()
        .any(|u| sim(u).is_some())
            || [usage::SLIDER, usage::DIAL, usage::WHEEL]
                .into_iter()
                .any(|u| desktop(u).is_some());
        if not_a_pad {
            return None;
        }

        let (left_x, left_y) = (desktop(usage::X)?, desktop(usage::Y)?);
        let z_rz = desktop(usage::Z).zip(desktop(usage::RZ));
        let rx_ry = desktop(usage::RX).zip(desktop(usage::RY));
        let brake_accel = sim(simulation::BRAKE).zip(sim(simulation::ACCELERATOR));
        let (right, triggers) = match (brake_accel, z_rz, rx_ry) {
            (Some(triggers), Some(stick), _) | (Some(triggers), None, Some(stick)) => {
                (stick, Some(triggers))
            }
            (None, Some(z_rz), Some(rx_ry)) => {
                if rx_ry.0.bit_size > z_rz.0.bit_size {
                    (rx_ry, Some(z_rz))
                } else {
                    (z_rz, Some(rx_ry))
                }
            }
            (None, Some(stick), None) | (None, None, Some(stick)) => (stick, None),
            _ => return None,
        };
        if right.0.bit_size < MIN_STICK_BITS || right.1.bit_size < MIN_STICK_BITS {
            return None;
        }

        let button_count = controls
            .iter()
            .filter(|f| f.usage_page == page::BUTTON)
            .map(|f| f.usage)
            .max()?;
        if !(MIN_BUTTONS..=MAX_BUTTONS).contains(&button_count) {
            return None;
        }
        let (left_trigger, right_trigger) = match triggers {
            Some((left, right)) => (Some(left), Some(right)),
            None => (
                find(page::BUTTON, DIGITAL_TRIGGERS.0),
                find(page::BUTTON, DIGITAL_TRIGGERS.1),
            ),
        };

        let hat = desktop(usage::HAT_SWITCH);
        let dpad: Vec<(Field, u16)> = DPAD
            .iter()
            .filter_map(|&(usage_, bit)| desktop(usage_).map(|f| (f, bit)))
            .collect();
        if hat.is_none() && dpad.len() < DPAD.len() {
            return None;
        }

        let mut buttons = dpad;
        buttons.extend(
            BUTTONS
                .iter()
                .filter_map(|&(number, bit)| find(page::BUTTON, number).map(|f| (f, bit))),
        );
        // Back and Guide are often in a Consumer collection of their own.
        buttons.extend(EXTRA_BUTTONS.iter().filter_map(|&(page_, usage_, bit)| {
            map.fields
                .iter()
                .find(|f| f.usage_page == page_ && f.usage == usage_)
                .map(|f| (*f, bit))
        }));

        let mut latest: Vec<(u8, Option<Vec<u8>>)> = Vec::new();
        let used = [left_x, left_y, right.0, right.1]
            .into_iter()
            .chain(left_trigger)
            .chain(right_trigger)
            .chain(hat)
            .chain(buttons.iter().map(|(f, _)| *f));
        for field in used {
            if !latest.iter().any(|(id, _)| *id == field.report_id) {
                latest.push((field.report_id, None));
            }
        }

        Some(Self {
            uses_report_ids: map.uses_report_ids,
            latest,
            left_x,
            left_y,
            right_x: right.0,
            right_y: right.1,
            left_trigger,
            right_trigger,
            hat,
            buttons,
        })
    }

    /// The controller's state after an input report, or `None` if the
    /// report isn't one the profile reads or is too short.
    pub fn update(&mut self, report: &[u8]) -> Option<State> {
        let id = if self.uses_report_ids {
            *report.first()?
        } else {
            0
        };
        let ids = self.uses_report_ids;
        // Every mapped control in this report must be readable from it.
        let complete = self
            .controls()
            .filter(|f| f.report_id == id)
            .all(|f| f.read(report, ids).is_some());
        let slot = self.latest.iter_mut().find(|(i, _)| *i == id)?;
        if !complete {
            return None;
        }
        slot.1 = Some(report.to_vec());
        Some(self.state())
    }

    /// The Xbox 360 endpoint and report for an input report, if any.
    pub fn input(&mut self, report: &[u8]) -> Option<(u8, Vec<u8>)> {
        let state = self.update(report)?;
        Some((xbox360::IN_ENDPOINT, state.report().to_vec()))
    }
}

/// The virtual Xbox 360 controller for a generic gamepad.
///
/// # Errors
/// [`DescriptorError`] only if the built-in descriptors are inconsistent.
pub fn device(dev: &DevConnected) -> Result<VirtualDevice, DescriptorError> {
    let product = if dev.name.is_empty() {
        "Gamepad (Blueteeth)".to_owned()
    } else {
        passthrough::product_name(dev)
    };
    xbox360::device(&product, &passthrough::serial(dev), Box::new(NoOutput))
}

// =============================================================================
// Helpers
// =============================================================================

impl Converter {
    fn controls(&self) -> impl Iterator<Item = &Field> {
        [&self.left_x, &self.left_y, &self.right_x, &self.right_y]
            .into_iter()
            .chain(self.left_trigger.iter())
            .chain(self.right_trigger.iter())
            .chain(self.hat.iter())
            .chain(self.buttons.iter().map(|(f, _)| f))
    }

    fn report_for(&self, id: u8) -> Option<&[u8]> {
        self.latest
            .iter()
            .find(|(i, _)| *i == id)
            .and_then(|(_, report)| report.as_deref())
    }

    /// The state from the latest report of each ID. Controls whose report
    /// hasn't come yet read as centred or released.
    fn state(&self) -> State {
        let ids = self.uses_report_ids;
        let stick = |field: &Field, invert| {
            self.report_for(field.report_id)
                .map_or(0, |r| axis(field, r, ids, invert))
        };
        let trigger = |field: &Option<Field>| {
            field.as_ref().map_or(0, |f| {
                self.report_for(f.report_id)
                    .map_or(0, |r| pad::trigger(f, r, ids))
            })
        };
        let mut buttons = self
            .hat
            .as_ref()
            .and_then(|f| pad::hat(f, self.report_for(f.report_id)?, ids))
            .unwrap_or(0);
        for (field, bit) in &self.buttons {
            let pressed = self
                .report_for(field.report_id)
                .and_then(|r| field.read(r, ids))
                .is_some_and(|value| value != 0);
            if pressed {
                buttons |= bit;
            }
        }
        State {
            buttons,
            left_trigger: trigger(&self.left_trigger),
            right_trigger: trigger(&self.right_trigger),
            left_x: stick(&self.left_x, false),
            left_y: stick(&self.left_y, true),
            right_x: stick(&self.right_x, false),
            right_y: stick(&self.right_y, true),
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::profile::Choices;
    use crate::tunnel::message::Transport;

    /// An "Android standard" pad: report 1 has X, Y, Z, Rz, Brake,
    /// Accelerator (8 bits each), a hat and 15 buttons; a Consumer
    /// collection sends AC Back and AC Home in report 2.
    const ANDROID_PAD: &str = "05010905a1018501\
        0930093109320935150026ff0075089504 8102\
        050209c509c4 9502 8102\
        05010939 1500 2507 7504 9501 8142 7504 9501 8103\
        0509 1901 290f 1500 2501 7501 950f 8102 7501 9501 8103 c0\
        050c0901a1018502 0a2402 0a2302 1500 2501 7501 9502 8102 7506 9501 8103 c0";

    /// A DirectInput-style joystick, no report IDs: X, Y, Z, Rz, a hat and
    /// 12 buttons, no analog triggers.
    const DINPUT_PAD: &str = "05010904a101\
        0930093109320935150026ff0075089504 8102\
        0939 1500 2507 7504 9501 8142\
        0509 1901 290c 1500 2501 7501 950c 8102 c0";

    fn hex(text: &str) -> Vec<u8> {
        let digits: Vec<char> = text.chars().filter(char::is_ascii_hexdigit).collect();
        digits
            .chunks(2)
            .map(|pair| u8::from_str_radix(&pair.iter().collect::<String>(), 16).unwrap())
            .collect()
    }

    fn pad(descriptor: Vec<u8>, id_source: IdSource, vendor_id: u16) -> DevConnected {
        DevConnected {
            dev: 2,
            transport: Transport::Classic,
            address_type: 0,
            address: [0x11, 0x22, 0x33, 0x44, 0x55, 0x66],
            id_source,
            vendor_id,
            product_id: 0x1234,
            version: 1,
            name: "Some Pad".to_owned(),
            descriptor,
        }
    }

    /// Report 1 of `ANDROID_PAD`.
    fn android_report(axes: [u8; 6], hat: u8, buttons: u16) -> Vec<u8> {
        let mut report = vec![0x01];
        report.extend_from_slice(&axes);
        report.push(hat);
        report.extend_from_slice(&buttons.to_le_bytes());
        report
    }

    #[test]
    fn android_pad_maps_sticks_triggers_and_buttons() {
        let mut converter =
            Converter::for_device(&pad(hex(ANDROID_PAD), IdSource::UsbIf, 0x1234)).unwrap();
        // Left stick full left, right stick full down, left trigger full;
        // hat east; A, Y (5), RB (8), Start (12), right stick (15).
        let pressed = 1 | 1 << 4 | 1 << 7 | 1 << 11 | 1 << 14;
        let state = converter
            .update(&android_report([0, 128, 128, 255, 255, 0], 2, pressed))
            .unwrap();
        assert_eq!(state.left_x, -32768);
        assert_eq!(state.right_y, -32767);
        assert_eq!((state.left_trigger, state.right_trigger), (255, 0));
        assert_eq!(
            state.buttons,
            button::DPAD_RIGHT
                | button::A
                | button::Y
                | button::RB
                | button::START
                | button::RIGHT_STICK
        );
    }

    #[test]
    fn consumer_back_and_home_come_from_their_own_report() {
        let mut converter =
            Converter::for_device(&pad(hex(ANDROID_PAD), IdSource::Unknown, 0)).unwrap();
        let idle = android_report([128; 6], 8, 0); // hat null: centred
        assert_eq!(converter.update(&idle).unwrap().buttons, 0);
        let state = converter.update(&[0x02, 0b11]).unwrap();
        assert_eq!(state.buttons, button::BACK | button::GUIDE);
        // Held across main reports until released.
        let state = converter.update(&android_report([128; 6], 8, 1)).unwrap();
        assert_eq!(state.buttons, button::A | button::BACK | button::GUIDE);
        assert_eq!(converter.update(&[0x02, 0]).unwrap().buttons, button::A);
    }

    #[test]
    fn dinput_pad_uses_buttons_9_and_10_as_triggers() {
        let mut converter =
            Converter::for_device(&pad(hex(DINPUT_PAD), IdSource::Unknown, 0)).unwrap();
        // X, Y, Z, Rz centred; hat centred (8); buttons 9 and 12 pressed.
        let buttons: u16 = 1 << 8 | 1 << 11;
        let packed = 8u16 | buttons << 4;
        let mut report = vec![128, 128, 128, 128];
        report.extend_from_slice(&packed.to_le_bytes());
        let state = converter.update(&report).unwrap();
        assert_eq!((state.left_trigger, state.right_trigger), (255, 0));
        assert_eq!(state.buttons, button::START);
        assert!(converter.update(&report[..5]).is_none()); // too short
    }

    #[test]
    fn wheels_small_pads_and_own_profile_makers_are_left_alone() {
        // A Steering axis makes it a wheel.
        let mut wheel = hex(DINPUT_PAD);
        wheel.pop(); // the collection's end
        wheel.extend_from_slice(&hex("050209c8150026ff0075089501 8102 c0"));
        assert!(Converter::for_device(&pad(wheel, IdSource::Unknown, 0)).is_none());

        // Fewer than 10 buttons.
        let small = hex(&DINPUT_PAD.replace("290c", "2908").replace("950c", "9508"));
        assert!(Converter::for_device(&pad(small, IdSource::Unknown, 0)).is_none());

        // Sony's pads wait for the PlayStation profile; Bluetooth SIG
        // company IDs aren't USB vendor IDs, so they don't count.
        assert!(Converter::for_device(&pad(hex(ANDROID_PAD), IdSource::UsbIf, 0x054C)).is_none());
        assert!(
            Converter::for_device(&pad(hex(ANDROID_PAD), IdSource::BluetoothSig, 0x054C)).is_some()
        );
    }

    #[test]
    fn the_owner_can_keep_a_pad_as_passthrough() {
        let dev = pad(hex(ANDROID_PAD), IdSource::UsbIf, 0x1234);
        let (outputs, _received) = std::sync::mpsc::channel();
        let converted = crate::profile::build(&dev, outputs.clone(), &Choices::default()).unwrap();
        assert!(matches!(
            converted.converter,
            crate::profile::Converter::Generic(_)
        ));
        let choices = Choices {
            passthrough: vec![(0x1234, 0x1234)],
            ..Choices::default()
        };
        let kept = crate::profile::build(&dev, outputs, &choices).unwrap();
        assert!(matches!(
            kept.converter,
            crate::profile::Converter::Passthrough
        ));
    }

    #[test]
    fn a_keyboard_is_not_a_gamepad() {
        let keyboard = hex("05010906a101 0507 19e0 29e7 1500 2501 7501 9508 8102 c0");
        assert!(Converter::for_device(&pad(keyboard, IdSource::Unknown, 0)).is_none());
    }
}
