//! Xbox Wireless controllers (Xbox One S, Series X|S, Elite 2, on every
//! firmware generation), presented as a wired Xbox 360 controller.
//!
//! Over Bluetooth LE these controllers are HID devices whose triggers use
//! the Simulation Controls usages Brake and Accelerator. Windows' generic
//! game controller driver ignores those, so passthrough loses the triggers
//! (found in M4). As an Xbox 360 controller they reach games through XInput
//! with every control, the way the controller is meant to work.
//!
//! The Bluetooth report is read through its own report descriptor
//! ([`InputMap`]), so the profile doesn't depend on fixed offsets, and the
//! layout is chosen from the descriptor, not the product ID (SDL does the
//! same). There are three (`docs/research/controllers-steam-xbox-generic.md`
//! §3–4):
//!
//! - **W** ("Windows mode": One S 0x02E0 original firmware, 8BitDo X-input):
//!   right stick on Rx/Ry, triggers on Z/Rz, 10 buttons in order, Xbox
//!   button as System Main Menu in report 2.
//! - **A** (One S 0x02FD, Elite 2 0x0B05, Classic firmware 4): triggers on
//!   Brake/Accelerator, 15 buttons, View as Consumer AC Back, Xbox button as
//!   Consumer AC Home in report 2 (or button 13).
//! - **B** (BLE firmware 5: 0x0B20, 0x0B13, 0x0B22): as A, but View is
//!   button 11 and Xbox button 13. Verified on hardware (Series, 0x0B13).
//!
//! Share has no Xbox 360 button and counts on a game console only
//! ([`button::SHARE`]). The Elite paddles have none either and are dropped; an
//! Elite with a profile active sends its paddles as the buttons they're set
//! to. Rumble is report 3 on every firmware, as `xpadneo` and SDL send it.

// =============================================================================
// Imports
// =============================================================================

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use log::{debug, warn};

use crate::descriptors::DescriptorError;
use crate::device::{DeviceHandler, VirtualDevice};
use crate::hid_report::{page, Field, InputMap};
use crate::passthrough;
use crate::tunnel::message::{DevConnected, IdSource, Message};
use crate::xbox360::{self, button, Output, State};

use super::pad::{self, axis, consumer, simulation, usage};
use super::tuning::TuningCell;
use crate::sync::lock;

// =============================================================================
// Constants
// =============================================================================

const MICROSOFT_VENDOR_ID: u16 = 0x045E;

/// Layouts A and B: buttons (Button page, 1-based) and the Xbox 360 button
/// each becomes, in Linux's gamepad order as SDL maps them. Buttons 3, 6, 9
/// and 10 are unused.
#[rustfmt::skip]
const BUTTONS_15: [(u16, u16); 8] = [
    (1,  button::A),
    (2,  button::B),
    (4,  button::X),
    (5,  button::Y),
    (7,  button::LB),
    (8,  button::RB),
    (12, button::START),
    (14, button::LEFT_STICK),
];

/// Layouts A and B have exactly 15 buttons.
const BUTTON_COUNT_15: u16 = 15;

/// Layouts A and B: right stick click.
const BUTTON_15_RIGHT_STICK: (u16, u16) = (15, button::RIGHT_STICK);
/// Layout B: View and Xbox are buttons. Layout A may send Xbox as 13 too.
const BUTTON_15_VIEW: (u16, u16) = (11, button::BACK);
const BUTTON_15_GUIDE: (u16, u16) = (13, button::GUIDE);

/// Layout W: 10 buttons in order.
#[rustfmt::skip]
const BUTTONS_10: [(u16, u16); 10] = [
    (1,  button::A),
    (2,  button::B),
    (3,  button::X),
    (4,  button::Y),
    (5,  button::LB),
    (6,  button::RB),
    (7,  button::BACK),
    (8,  button::START),
    (9,  button::LEFT_STICK),
    (10, button::RIGHT_STICK),
];

/// The controller's rumble output report (`xpadneo`): ID 3, then enable
/// bits, magnitudes (0..=100) for the left trigger, right trigger, strong
/// and weak motors, then sustain (10 ms units), release, loop count.
#[rustfmt::skip]
mod rumble {
    pub const REPORT_ID      : u8 = 0x03;
    pub const OUTPUT_REPORT  : u8 = 2;     // tunnel report type
    pub const ENABLE_MAIN    : u8 = 0x03;  // weak 0x01 | strong 0x02
    pub const MAX_MAGNITUDE  : u32 = 100;
    // Rumble until told otherwise, as Windows' own driver does.
    pub const SUSTAIN        : u8 = 0xFF;
    pub const LOOP_COUNT     : u8 = 0xEB;
}

// =============================================================================
// Types
// =============================================================================

/// Which of the three Xbox report layouts a controller uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// One S original firmware, 8BitDo X-input: Z/Rz triggers, 10 buttons.
    W,
    /// Classic firmware 4: Brake/Accelerator, View as Consumer AC Back.
    A,
    /// BLE firmware 5: Brake/Accelerator, View and Xbox as buttons.
    B,
}

/// Where the controls are in the controller's reports, and the state built
/// from them (the Xbox button can arrive in a report of its own).
#[derive(Debug, Clone)]
pub struct Converter {
    layout: Layout,
    uses_report_ids: bool,
    report_id: u8,
    left_x: Field,
    left_y: Field,
    right_x: Field,
    right_y: Field,
    left_trigger: Field,
    right_trigger: Field,
    hat: Field,
    /// Fields in the main report that press Xbox 360 buttons.
    buttons: Vec<(Field, u16)>,
    /// The Xbox button when it has a report of its own (layouts W, A).
    guide: Option<Field>,
    guide_held: bool,
    state: State,
    /// The host's rumble, shared with the virtual device's handler.
    rumble: HostRumble,
}

/// The motor speeds (strong, weak) last sent for the host, if any.
type HostRumble = Arc<Mutex<Option<(u8, u8)>>>;

/// Sends the host's rumble to the controller.
struct RumbleHandler {
    dev: u8,
    outputs: Sender<Message>,
    last: HostRumble,
    /// The rumble strength.
    tuning: TuningCell,
}

// =============================================================================
// Helpers
// =============================================================================

/// Motor speed 0..=255 as a rumble magnitude 0..=100.
fn magnitude(speed: u8) -> u8 {
    let value = (u32::from(speed) * rumble::MAX_MAGNITUDE + 127) / 255;
    u8::try_from(value).unwrap_or(100)
}

/// The controller's rumble report for motor speeds (0-255 each): on until
/// told otherwise, or off when both are 0.
fn rumble_message(dev: u8, strong: u8, weak: u8) -> Message {
    let on = strong != 0 || weak != 0;
    let report = vec![
        rumble::REPORT_ID,
        rumble::ENABLE_MAIN,
        0,
        0,
        magnitude(strong),
        magnitude(weak),
        if on { rumble::SUSTAIN } else { 0 },
        0,
        if on { rumble::LOOP_COUNT } else { 0 },
    ];
    Message::OutputReport {
        dev,
        report_type: rumble::OUTPUT_REPORT,
        report,
    }
}

/// Stops the rumble, whatever the host last said.
pub fn stop_rumble(dev: u8, outputs: &Sender<Message>) {
    let _ = outputs.send(rumble_message(dev, 0, 0));
}

impl DeviceHandler for RumbleHandler {
    fn interrupt_out(&mut self, _endpoint: u8, data: &[u8]) {
        match xbox360::parse_output(data) {
            Some(Output::Rumble { strong, weak }) => {
                let tuning = self.tuning.get();
                let (strong, weak) = (tuning.motor(strong), tuning.motor(weak));
                // Games repeat the same speeds often; Bluetooth only needs
                // the changes.
                if lock(&self.last).replace((strong, weak)) == Some((strong, weak)) {
                    return;
                }
                if self
                    .outputs
                    .send(rumble_message(self.dev, strong, weak))
                    .is_err()
                {
                    debug!("dev {}: node link gone; rumble dropped", self.dev);
                }
            }
            Some(Output::Led(pattern)) => debug!("dev {}: LED pattern {pattern}", self.dev),
            None => debug!("dev {}: Xbox 360 output ignored: {data:02x?}", self.dev),
        }
    }

    fn detached(&mut self) {
        let last = lock(&self.last).take();
        if last.is_some_and(|speeds| speeds != (0, 0)) {
            stop_rumble(self.dev, &self.outputs);
        }
    }
}

// =============================================================================
// Public API
// =============================================================================

impl Converter {
    /// The converter for `dev` if it's an Xbox controller with a known
    /// layout, else `None`.
    pub fn for_device(dev: &DevConnected) -> Option<Self> {
        let is_microsoft = dev.id_source == IdSource::UsbIf && dev.vendor_id == MICROSOFT_VENDOR_ID;
        // Without IDs the layout alone decides, and only the Brake and
        // Accelerator layouts are distinctive enough: plenty of generic pads
        // look like layout W.
        if !is_microsoft && dev.id_source != IdSource::Unknown {
            return None;
        }
        let map = match InputMap::parse(&dev.descriptor) {
            Ok(map) => map,
            Err(e) => {
                if is_microsoft {
                    warn!(
                        "dev {}: Xbox controller descriptor unreadable: {e}",
                        dev.dev
                    );
                }
                return None;
            }
        };
        let converter = Self::from_map(&map).filter(|c| is_microsoft || c.layout != Layout::W);
        match &converter {
            Some(c) => debug!("dev {}: Xbox layout {:?}", dev.dev, c.layout),
            None if is_microsoft => warn!(
                "dev {}: Microsoft device {:04x}:{:04x} without a known Xbox layout; passed through",
                dev.dev, dev.vendor_id, dev.product_id
            ),
            None => {}
        }
        converter
    }

    /// The controls of whichever layout `map` has.
    fn from_map(map: &InputMap) -> Option<Self> {
        let desktop = |usage| map.find(page::GENERIC_DESKTOP, usage);
        let left_x = desktop(usage::X)?;
        let report_id = left_x.report_id;
        let in_report = |field: Option<Field>| field.filter(|f| f.report_id == report_id);
        let button = |number| in_report(map.find(page::BUTTON, number));
        let map_buttons = |table: &[(u16, u16)]| {
            table
                .iter()
                .map(|&(number, bit)| Some((button(number)?, bit)))
                .collect::<Option<Vec<_>>>()
        };
        let simulation = |usage| in_report(map.find(page::SIMULATION, usage));

        let (layout, right_x, right_y, left_trigger, right_trigger, mut buttons) =
            if let (Some(brake), Some(accelerator)) = (
                simulation(simulation::BRAKE),
                simulation(simulation::ACCELERATOR),
            ) {
                if button(BUTTON_COUNT_15).is_none() || button(BUTTON_COUNT_15 + 1).is_some() {
                    return None;
                }
                let mut buttons = map_buttons(&BUTTONS_15)?;
                buttons.push((button(BUTTON_15_RIGHT_STICK.0)?, BUTTON_15_RIGHT_STICK.1));
                let ac_back = in_report(map.find(page::CONSUMER, consumer::AC_BACK));
                let layout = match ac_back {
                    Some(back) => {
                        buttons.push((back, button::BACK));
                        Layout::A
                    }
                    None => {
                        buttons.push((button(BUTTON_15_VIEW.0)?, BUTTON_15_VIEW.1));
                        Layout::B
                    }
                };
                // Xbox as button 13: always on B, sometimes on A.
                if let Some(guide) = button(BUTTON_15_GUIDE.0) {
                    buttons.push((guide, BUTTON_15_GUIDE.1));
                }
                if let Some(share) = in_report(map.find(page::CONSUMER, consumer::RECORD)) {
                    buttons.push((share, button::SHARE));
                }
                let right_x = in_report(desktop(usage::Z))?;
                let right_y = in_report(desktop(usage::RZ))?;
                (layout, right_x, right_y, brake, accelerator, buttons)
            } else {
                if button(10).is_none() || button(11).is_some() {
                    return None;
                }
                let right_x = in_report(desktop(usage::RX))?;
                let right_y = in_report(desktop(usage::RY))?;
                let left_trigger = in_report(desktop(usage::Z))?;
                let right_trigger = in_report(desktop(usage::RZ))?;
                (
                    Layout::W,
                    right_x,
                    right_y,
                    left_trigger,
                    right_trigger,
                    map_buttons(&BUTTONS_10)?,
                )
            };

        // The Xbox button in a report of its own (W: System Main Menu; A:
        // AC Home). If it's in the main report instead, it's just a button.
        let guide_field = map
            .find(page::GENERIC_DESKTOP, usage::SYSTEM_MAIN_MENU)
            .or_else(|| map.find(page::CONSUMER, consumer::AC_HOME));
        let guide = match guide_field {
            Some(field) if field.report_id == report_id => {
                buttons.push((field, button::GUIDE));
                None
            }
            other => other,
        };
        Some(Self {
            layout,
            uses_report_ids: map.uses_report_ids,
            report_id,
            left_x,
            left_y: in_report(desktop(usage::Y))?,
            right_x,
            right_y,
            left_trigger,
            right_trigger,
            hat: in_report(desktop(usage::HAT_SWITCH))?,
            buttons,
            guide,
            guide_held: false,
            state: State::default(),
            rumble: HostRumble::default(),
        })
    }

    /// The converter for the same controller connected again (`dev`), for
    /// the virtual device it left: carries on with the host's rumble, which
    /// the controller has forgotten and the host won't repeat.
    pub fn rejoin(&self, dev: &DevConnected, outputs: &Sender<Message>) -> Self {
        if let Some((strong, weak)) = lock(&self.rumble).filter(|speeds| *speeds != (0, 0)) {
            let _ = outputs.send(rumble_message(dev.dev, strong, weak));
        }
        Self {
            guide_held: false,
            state: State::default(),
            ..self.clone()
        }
    }

    /// Identify: rumbles the controller (`on`), through the same output as
    /// the host's rumble, or goes back to the host's. Not scaled by the
    /// rumble strength, so a controller set to 0 % can still be found.
    pub fn identify(&self, dev: u8, outputs: &Sender<Message>, on: bool) {
        let (strong, weak) = if on {
            (super::IDENTIFY_SPEED, super::IDENTIFY_SPEED)
        } else {
            lock(&self.rumble).unwrap_or_default()
        };
        let _ = outputs.send(rumble_message(dev, strong, weak));
    }

    /// Which layout the controller uses.
    pub fn layout(&self) -> Layout {
        self.layout
    }

    /// Reads the main report's controls.
    fn read_main(&self, report: &[u8]) -> Option<State> {
        let ids = self.uses_report_ids;
        let mut buttons = 0;
        for (field, bit) in &self.buttons {
            if field.read(report, ids)? != 0 {
                buttons |= bit;
            }
        }
        buttons |= pad::hat(&self.hat, report, ids)?;
        Some(State {
            buttons,
            left_trigger: pad::trigger(&self.left_trigger, report, ids),
            right_trigger: pad::trigger(&self.right_trigger, report, ids),
            left_x: axis(&self.left_x, report, ids, false),
            left_y: axis(&self.left_y, report, ids, true),
            right_x: axis(&self.right_x, report, ids, false),
            right_y: axis(&self.right_y, report, ids, true),
        })
    }

    /// The controller's state after a Bluetooth input report, or `None` if
    /// the report isn't one the profile reads.
    pub fn update(&mut self, report: &[u8]) -> Option<State> {
        let id = if self.uses_report_ids {
            *report.first()?
        } else {
            self.report_id
        };
        if id == self.report_id {
            self.state = self.read_main(report)?;
        } else {
            let guide = self.guide.filter(|g| g.report_id == id)?;
            self.guide_held = guide.read(report, self.uses_report_ids)? != 0;
        }
        let mut state = self.state;
        if self.guide_held {
            state.buttons |= button::GUIDE;
        }
        Some(state)
    }

    /// The Xbox 360 endpoint and report for a Bluetooth input report.
    pub fn input(&mut self, report: &[u8]) -> Option<(u8, Vec<u8>)> {
        let state = self.update(report)?;
        Some((xbox360::IN_ENDPOINT, state.report().to_vec()))
    }
}

/// The Xbox 360 controller presenting `dev`, whose reports `converter`
/// reads, sending rumble to `outputs`.
///
/// # Errors
/// Only if the built-in descriptors are inconsistent, which tests rule out.
pub fn device(
    dev: &DevConnected,
    converter: &Converter,
    outputs: Sender<Message>,
    tuning: TuningCell,
) -> Result<VirtualDevice, DescriptorError> {
    let product = if dev.name.is_empty() {
        "Xbox Wireless Controller (Blueteeth)".to_owned()
    } else {
        passthrough::product_name(dev)
    };
    let handler = RumbleHandler {
        dev: dev.dev,
        outputs,
        last: converter.rumble.clone(),
        tuning,
    };
    xbox360::device(&product, &passthrough::serial(dev), Box::new(handler))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::mpsc;

    use super::*;
    use crate::tunnel::message::Transport;

    /// The Xbox Series X|S controller's BLE report descriptor (firmware 5),
    /// as node A announced it in M4.
    const SERIES_DESCRIPTOR: &str = "05010905a10185010901a10009300931150027ffff0000950275108102c0\
        0901a10009320935150027ffff0000950275108102c0050209c5150026ff039501750a810215002500750695\
        018103050209c4150026ff039501750a81021500250075069501810305010939150125083500463b01661400\
        7504950181427504950115002500350045006500810305091901290f150025017501950f8102150025007501\
        95018103050c0ab2001500250195017501810215002500750795018103050f09218503a10209971500250175\
        0495019102150025007504950191030970150025647508950491020950660110550e150026ff007508950191\
        0209a7150026ff0075089501910265005500097c150026ff00750895019102c0c0";

    /// Layout W as the research describes it (One S 0x02E0): X, Y, Rx, Ry;
    /// Z, Rz triggers (10 bits); hat; 10 buttons; report 2 System Main Menu.
    const LAYOUT_W_DESCRIPTOR: &str = "05010905a1018501\
        09300931093309341500 27ffff0000 7510 9504 8102\
        0932 1500 26ff03 750a 9501 8102 7506 9501 8103 0935 750a 9501 8102 7506 9501 8103\
        0939 1501 2508 7504 9501 8142 7504 9501 8103\
        0509 1901 290a 1500 2501 7501 950a 8102 7506 9501 8103\
        8502 0501 0985 1500 2501 7501 9501 8102 7507 9501 8103 c0";

    /// Layout A as the research describes it (One S 0x02FD): X, Y, Z, Rz;
    /// Brake, Accelerator; hat; 15 buttons; Consumer AC Back; report 2 AC Home.
    const LAYOUT_A_DESCRIPTOR: &str = "05010905a1018501\
        09300931093209351500 27ffff0000 7510 9504 8102\
        0502 09c5 1500 26ff03 750a 9501 8102 7506 9501 8103 09c4 750a 9501 8102 7506 9501 8103\
        0501 0939 1501 2508 7504 9501 8142 7504 9501 8103\
        0509 1901 290f 1500 2501 7501 950f 8102 7501 9501 8103\
        050c 0a2402 7501 9501 8102 7507 9501 8103\
        8502 050c 0a2302 7501 9501 8102 7507 9501 8103 c0";

    fn hex(text: &str) -> Vec<u8> {
        let digits: Vec<char> = text.chars().filter(char::is_ascii_hexdigit).collect();
        digits
            .chunks(2)
            .map(|pair| u8::from_str_radix(&pair.iter().collect::<String>(), 16).unwrap())
            .collect()
    }

    fn descriptor() -> Vec<u8> {
        hex(SERIES_DESCRIPTOR)
    }

    fn controller(id_source: IdSource, vendor_id: u16) -> DevConnected {
        DevConnected {
            dev: 1,
            transport: Transport::Le,
            address_type: 0,
            address: [0x3C, 0xFA, 0x06, 0x00, 0x00, 0xC2],
            id_source,
            vendor_id,
            product_id: 0x0B13,
            version: 0x0517,
            name: String::new(),
            descriptor: descriptor(),
        }
    }

    /// A Bluetooth report: ID 1, sticks, triggers (10 bits), hat, buttons.
    #[allow(clippy::too_many_arguments)]
    fn report(
        lx: u16,
        ly: u16,
        rx: u16,
        ry: u16,
        lt: u16,
        rt: u16,
        hat: u8,
        buttons: u16,
    ) -> Vec<u8> {
        let mut r = vec![0x01];
        for v in [lx, ly, rx, ry, lt, rt] {
            r.extend_from_slice(&v.to_le_bytes());
        }
        r.push(hat);
        r.extend_from_slice(&buttons.to_le_bytes());
        r.push(0); // Share
        r
    }

    #[test]
    fn recognises_the_series_controller() {
        assert_eq!(descriptor().len(), 283);
        assert!(Converter::for_device(&controller(IdSource::UsbIf, 0x045E)).is_some());
        assert!(Converter::for_device(&controller(IdSource::Unknown, 0)).is_some());
        assert!(Converter::for_device(&controller(IdSource::UsbIf, 0x054C)).is_none());
        let mouse = DevConnected {
            descriptor: vec![0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0xC0],
            ..controller(IdSource::UsbIf, 0x045E)
        };
        assert!(Converter::for_device(&mouse).is_none());
    }

    #[test]
    fn series_is_layout_b_and_its_share_button_is_for_consoles_only() {
        let mut converter = Converter::for_device(&controller(IdSource::UsbIf, 0x045E)).unwrap();
        assert_eq!(converter.layout(), Layout::B);
        let mut pressed = report(0x8000, 0x8000, 0x8000, 0x8000, 0, 0, 0, 1);
        if let Some(share) = pressed.last_mut() {
            *share = 1;
        }
        let (_, mut report) = converter.input(&pressed).unwrap();
        let held = State::parse(&report).unwrap().buttons;
        assert_eq!(held, button::A | button::SHARE);
        xbox360::without_share(&mut report);
        assert_eq!(State::parse(&report).unwrap().buttons, button::A);
    }

    #[test]
    fn layout_w_needs_microsoft_ids_and_maps_in_order() {
        let w = |id_source, vendor_id| DevConnected {
            descriptor: hex(LAYOUT_W_DESCRIPTOR),
            ..controller(id_source, vendor_id)
        };
        assert!(Converter::for_device(&w(IdSource::Unknown, 0)).is_none());
        let mut converter = Converter::for_device(&w(IdSource::UsbIf, 0x045E)).unwrap();
        assert_eq!(converter.layout(), Layout::W);

        // ID 1: LX, LY, RX (Rx), RY (Ry), LT (Z), RT (Rz), hat, buttons.
        // View (7) and right stick (10) pressed, right stick full right,
        // left trigger full, hat east.
        let main = |buttons: u16| {
            let mut r = vec![0x01];
            for v in [32768u16, 32768, 65535, 32768, 1023, 0] {
                r.extend_from_slice(&v.to_le_bytes());
            }
            r.push(3);
            r.extend_from_slice(&buttons.to_le_bytes());
            r
        };
        let state = converter.update(&main(1 << 6 | 1 << 9)).unwrap();
        assert_eq!(state.right_x, 32767);
        assert_eq!((state.left_trigger, state.right_trigger), (255, 0));
        assert_eq!(
            state.buttons,
            button::BACK | button::RIGHT_STICK | button::DPAD_RIGHT
        );

        // The Xbox button comes in report 2 and stays held across reports.
        let state = converter.update(&[0x02, 0x01]).unwrap();
        assert_eq!(state.buttons & button::GUIDE, button::GUIDE);
        let state = converter.update(&main(1)).unwrap();
        assert_eq!(
            state.buttons,
            button::A | button::GUIDE | button::DPAD_RIGHT
        );
        let state = converter.update(&[0x02, 0x00]).unwrap();
        assert_eq!(state.buttons, button::A | button::DPAD_RIGHT);
    }

    #[test]
    fn layout_a_reads_view_and_guide_from_consumer_usages() {
        let a = DevConnected {
            descriptor: hex(LAYOUT_A_DESCRIPTOR),
            ..controller(IdSource::UsbIf, 0x045E)
        };
        let mut converter = Converter::for_device(&a).unwrap();
        assert_eq!(converter.layout(), Layout::A);
        // Menu (12) and LB (7) pressed, View via AC Back.
        let mut main = report(32768, 0, 32768, 32768, 0, 1023, 0, 1 << 11 | 1 << 6);
        *main.last_mut().unwrap() = 0x01; // AC Back
        let state = converter.update(&main).unwrap();
        assert_eq!(state.buttons, button::START | button::LB | button::BACK);
        assert_eq!((state.left_y, state.right_trigger), (32767, 255));
        let state = converter.update(&[0x02, 0x01]).unwrap();
        assert_eq!(state.buttons & button::GUIDE, button::GUIDE);
    }

    #[test]
    fn centred_and_idle() {
        let mut converter = Converter::for_device(&controller(IdSource::UsbIf, 0x045E)).unwrap();
        let state = converter
            .update(&report(32768, 32768, 32768, 32768, 0, 0, 0, 0))
            .unwrap();
        assert_eq!(state, State::default());
    }

    #[test]
    fn sticks_triggers_hat_and_buttons() {
        let mut converter = Converter::for_device(&controller(IdSource::UsbIf, 0x045E)).unwrap();
        // Left stick full left and up; right stick full right and down;
        // left trigger full, right trigger half; hat south-west; A, LB,
        // Menu, Xbox and right stick click (buttons 1, 7, 12, 13, 15).
        let pressed = 1 << 0 | 1 << 6 | 1 << 11 | 1 << 12 | 1 << 14;
        let state = converter
            .update(&report(0, 0, 65535, 65535, 1023, 512, 6, pressed))
            .unwrap();
        assert_eq!((state.left_x, state.left_y), (-32768, 32767));
        assert_eq!((state.right_x, state.right_y), (32767, -32767));
        assert_eq!((state.left_trigger, state.right_trigger), (255, 128));
        assert_eq!(
            state.buttons,
            button::DPAD_DOWN
                | button::DPAD_LEFT
                | button::A
                | button::LB
                | button::START
                | button::GUIDE
                | button::RIGHT_STICK
        );
    }

    #[test]
    fn view_and_menu_together_are_not_the_xbox_button() {
        // Captured from a real Series controller (owner's, 2026-12-16):
        // View = 04, Menu = 08, both = 0c, Xbox = 10 in the buttons' high byte.
        let mut converter = Converter::for_device(&controller(IdSource::UsbIf, 0x045E)).unwrap();
        let mut state = |buttons: u16| {
            converter
                .update(&report(32768, 32768, 32768, 32768, 0, 0, 0, buttons))
                .unwrap()
                .buttons
        };
        assert_eq!(state(0x0400), button::BACK);
        assert_eq!(state(0x0800), button::START);
        assert_eq!(state(0x0c00), button::BACK | button::START);
        assert_eq!(state(0x1000), button::GUIDE);
    }

    #[test]
    fn other_reports_and_short_ones_are_dropped() {
        let mut converter = Converter::for_device(&controller(IdSource::UsbIf, 0x045E)).unwrap();
        let mut other = report(32768, 32768, 32768, 32768, 0, 0, 0, 0);
        other[0] = 0x02;
        assert!(converter.input(&other).is_none());
        assert!(converter.input(&[0x01, 0x00]).is_none());
    }

    #[test]
    fn rumble_becomes_the_controllers_report_once_per_change() {
        let (tx, rx) = mpsc::channel();
        let mut handler = RumbleHandler {
            dev: 1,
            outputs: tx,
            last: HostRumble::default(),
            tuning: TuningCell::default(),
        };
        handler.interrupt_out(2, &[0x00, 0x08, 0x00, 0xFF, 0x80, 0, 0, 0]);
        handler.interrupt_out(2, &[0x00, 0x08, 0x00, 0xFF, 0x80, 0, 0, 0]); // same
        handler.interrupt_out(2, &[0x01, 0x03, 0x06]); // LEDs
        handler.interrupt_out(2, &[0x00, 0x08, 0x00, 0x00, 0x00, 0, 0, 0]);
        let sent: Vec<Message> = rx.try_iter().collect();
        assert_eq!(
            sent,
            vec![
                Message::OutputReport {
                    dev: 1,
                    report_type: 2,
                    report: vec![0x03, 0x03, 0, 0, 100, 50, 0xFF, 0, 0xEB],
                },
                Message::OutputReport {
                    dev: 1,
                    report_type: 2,
                    report: vec![0x03, 0x03, 0, 0, 0, 0, 0, 0, 0],
                },
            ]
        );
    }

    #[test]
    fn rumble_follows_the_strength_setting_at_once() {
        let (tx, rx) = mpsc::channel();
        let tuning = TuningCell::default();
        let mut handler = RumbleHandler {
            dev: 1,
            outputs: tx,
            last: HostRumble::default(),
            tuning: tuning.clone(),
        };
        let half = crate::profile::tuning::Tuning {
            rumble: 50,
            ..crate::profile::tuning::Tuning::default()
        };
        tuning.set(half);
        handler.interrupt_out(2, &[0x00, 0x08, 0x00, 0xFF, 0x80, 0, 0, 0]);
        tuning.set(crate::profile::tuning::Tuning { rumble: 0, ..half });
        handler.interrupt_out(2, &[0x00, 0x08, 0x00, 0xFF, 0x80, 0, 0, 0]);
        let sent: Vec<Message> = rx.try_iter().collect();
        assert_eq!(
            sent,
            vec![
                // 255 → 128 (magnitude 50), 128 → 64 (25).
                rumble_message(1, 128, 64),
                rumble_message(1, 0, 0),
            ]
        );
        let Message::OutputReport { report, .. } = &sent[0] else {
            panic!("not a report");
        };
        assert_eq!(report[4..6], [50, 25]);
    }

    #[test]
    fn identify_rumbles_at_a_fixed_strength() {
        let (tx, rx) = mpsc::channel();
        let converter = Converter::for_device(&controller(IdSource::UsbIf, 0x045E)).unwrap();
        converter.identify(4, &tx, true);
        converter.identify(4, &tx, false);
        let sent: Vec<Message> = rx.try_iter().collect();
        assert_eq!(
            sent,
            vec![
                Message::OutputReport {
                    dev: 4,
                    report_type: 2,
                    report: vec![0x03, 0x03, 0, 0, 78, 78, 0xFF, 0, 0xEB],
                },
                Message::OutputReport {
                    dev: 4,
                    report_type: 2,
                    report: vec![0x03, 0x03, 0, 0, 0, 0, 0, 0, 0],
                },
            ]
        );
    }

    #[test]
    fn the_hosts_rumble_goes_on_after_identify_and_ends_with_the_host() {
        let dev = controller(IdSource::UsbIf, 0x045E);
        let (tx, rx) = mpsc::channel();
        let converter = Converter::for_device(&dev).unwrap();
        let mut handler = RumbleHandler {
            dev: dev.dev,
            outputs: tx.clone(),
            last: converter.rumble.clone(),
            tuning: TuningCell::default(),
        };
        let on = [0x00, 0x08, 0x00, 0xFF, 0x80, 0, 0, 0];
        handler.interrupt_out(xbox360::OUT_ENDPOINT, &on);
        let hosts = rx.try_recv().unwrap();
        converter.identify(dev.dev, &tx, true);
        converter.identify(dev.dev, &tx, false);
        assert_eq!(rx.try_iter().last().unwrap(), hosts);
        // The host goes: it stops, once, also for a controller back later.
        handler.detached();
        handler.detached();
        let _ = converter.rejoin(&dev, &tx);
        let sent: Vec<Message> = rx.try_iter().collect();
        assert_eq!(sent, vec![rumble_message(dev.dev, 0, 0)]);
        // The next host asks for the same rumble.
        handler.interrupt_out(xbox360::OUT_ENDPOINT, &on);
        assert_eq!(rx.try_recv().unwrap(), hosts);
    }

    #[test]
    fn back_after_a_gap_it_carries_on_with_the_hosts_rumble() {
        let dev = controller(IdSource::UsbIf, 0x045E);
        let (tx, rx) = mpsc::channel();
        let converter = Converter::for_device(&dev).unwrap();
        let mut handler = RumbleHandler {
            dev: dev.dev,
            outputs: tx.clone(),
            last: converter.rumble.clone(),
            tuning: TuningCell::default(),
        };
        let on = [0x00, 0x08, 0x00, 0xFF, 0x80, 0, 0, 0];
        handler.interrupt_out(xbox360::OUT_ENDPOINT, &on);
        let sent = rx.try_recv().unwrap();
        let converter = converter.rejoin(&dev, &tx);
        assert_eq!(rx.try_recv().unwrap(), sent, "given again");
        // Stopped while it was away: nothing to carry on with.
        handler.interrupt_out(xbox360::OUT_ENDPOINT, &[0, 8, 0, 0, 0, 0, 0, 0]);
        let _ = rx.try_recv().unwrap();
        let _ = converter.rejoin(&dev, &tx);
        assert!(rx.try_recv().is_err());
    }
}
