//! The mouse a controller's touchpad is on this computer
//! (docs/touchpad.md): one virtual USB mouse for every controller whose
//! touchpad is one ([`crate::touchpad::Use::Mouse`]).
//!
//! It's plugged in with the first such controller and out again a while
//! after the last has gone, so a computer nobody uses it on has no extra
//! mouse. The service's binary does the plugging; [`TouchMouse`] says when.

// =============================================================================
// Imports
// =============================================================================

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use log::error;

use crate::descriptors::{hid_device, DescriptorError, HidDeviceSpec};
use crate::device::{DeviceHandler, VirtualDevice};
use crate::server::DeviceHandle;
use crate::touchpad::MouseMove;

// =============================================================================
// Constants
// =============================================================================

/// pid.codes' test IDs: Windows and Linux go by what the descriptor says.
const VENDOR_ID: u16 = 0x1209;
const PRODUCT_ID: u16 = 0x0004;
const BCD_DEVICE: u16 = 0x0100;
const IN_ENDPOINT: u8 = 1;
const OUT_ENDPOINT: u8 = 2;
const INTERVAL_MS: u8 = 4;

/// A controller that has sent nothing for this long holds no button.
const SILENT: Duration = Duration::from_millis(500);
/// How long the mouse stays after the last controller that uses it.
const STAYS: Duration = Duration::from_secs(60);

/// Two buttons, X and Y of 16 bits, a wheel.
#[rustfmt::skip]
const REPORT_DESCRIPTOR: &[u8] = &[
    0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, // mouse
    0x09, 0x01, 0xA1, 0x00,             // pointer
    0x05, 0x09, 0x19, 0x01, 0x29, 0x02, 0x15, 0x00, 0x25, 0x01, // buttons 1-2
    0x75, 0x01, 0x95, 0x02, 0x81, 0x02,
    0x95, 0x06, 0x81, 0x03,
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31, // X, Y
    0x16, 0x01, 0x80, 0x26, 0xFF, 0x7F, 0x75, 0x10, 0x95, 0x02, 0x81, 0x06,
    0x09, 0x38, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, // wheel
    0xC0, 0xC0,
];

// =============================================================================
// Types
// =============================================================================

/// The virtual mouse, and who uses it.
#[derive(Default)]
pub struct TouchMouse(Mutex<State>);

#[derive(Default)]
struct State {
    handle: Option<DeviceHandle>,
    /// What each controller, by address, holds, and when it last said so.
    users: HashMap<String, (u8, Instant)>,
    /// The buttons last sent.
    sent: u8,
}

/// It has nothing of its own to say or hear.
struct Handler;
impl DeviceHandler for Handler {}

// =============================================================================
// Public API
// =============================================================================

/// The virtual USB mouse.
///
/// # Errors
/// [`DescriptorError`] only if the built-in descriptors are inconsistent.
pub fn build() -> Result<VirtualDevice, DescriptorError> {
    let descriptors = hid_device(HidDeviceSpec {
        vendor_id: VENDOR_ID,
        product_id: PRODUCT_ID,
        bcd_device: BCD_DEVICE,
        max_power_ma: 100,
        in_endpoint: IN_ENDPOINT,
        out_endpoint: OUT_ENDPOINT,
        interval_ms: INTERVAL_MS,
        strings: [
            "Blueteeth".into(),
            "Controller touchpad (Blueteeth)".into(),
            "touchpad".into(),
        ],
        report_descriptor: REPORT_DESCRIPTOR,
    })?;
    Ok(VirtualDevice::new(descriptors, Box::new(Handler)))
}

/// Its report.
#[must_use]
pub fn report(moved: MouseMove) -> Vec<u8> {
    let mut report = vec![moved.buttons];
    report.extend_from_slice(&moved.x.to_le_bytes());
    report.extend_from_slice(&moved.y.to_le_bytes());
    report.push(moved.wheel.to_le_bytes()[0]);
    report
}

impl TouchMouse {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The controller at `address` moved the mouse. `plug` plugs it in if
    /// there's none yet; what comes before the computer has taken it is lost.
    pub fn moved(
        &self,
        address: &str,
        moved: MouseMove,
        now: Instant,
        plug: impl FnOnce() -> Option<DeviceHandle>,
    ) {
        let mut state = self.lock();
        if state.handle.is_none() {
            state.handle = plug();
        }
        if let Some(user) = state.users.get_mut(address) {
            *user = (moved.buttons, now);
        } else {
            state.users.insert(address.to_owned(), (moved.buttons, now));
        }
        state.send(moved);
    }

    /// Lets go of what controllers that went silent held, and hands back the
    /// mouse to unplug once nobody has used it for a while.
    pub fn tidy(&self, now: Instant) -> Option<DeviceHandle> {
        let mut state = self.lock();
        for (buttons, at) in state.users.values_mut() {
            if now.saturating_duration_since(*at) >= SILENT {
                *buttons = 0;
            }
        }
        state.send(MouseMove::default());
        state
            .users
            .retain(|_, (_, at)| now.saturating_duration_since(*at) < STAYS);
        if state.users.is_empty() {
            state.sent = 0;
            return state.handle.take();
        }
        None
    }
}

impl State {
    /// Sends how far the mouse went with what all of them hold, if that's
    /// anything new.
    fn send(&mut self, moved: MouseMove) {
        let buttons = self.users.values().fold(0, |all, (held, _)| all | held);
        let moved = MouseMove { buttons, ..moved };
        let still = MouseMove {
            buttons: self.sent,
            ..MouseMove::default()
        };
        if moved == still {
            return;
        }
        self.sent = buttons;
        if let Some(handle) = &self.handle {
            if let Err(e) = handle.send_input(IN_ENDPOINT, report(moved)) {
                error!("touchpad mouse: {e}");
            }
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::server::Server;
    use crate::test_data::Mover;

    #[test]
    fn its_report_is_as_its_descriptor_says() {
        let moved = MouseMove {
            x: 300,
            y: -5,
            wheel: -1,
            buttons: 2,
        };
        assert_eq!(report(moved), [2, 0x2C, 1, 0xFB, 0xFF, 0xFF]);
        let mover = Mover::new(REPORT_DESCRIPTOR);
        assert_eq!(mover.moved(&report(moved)), [300, -5, -1]);
        assert!(build().is_ok());
    }

    #[test]
    fn it_stays_while_it_is_used_and_holds_nothing_for_who_has_gone() {
        let (server, mouse, start) = (Server::new(), TouchMouse::default(), Instant::now());
        let plug = || server.add_device(build().unwrap()).ok();
        assert!(mouse.tidy(start).is_none(), "there's none");
        let press = MouseMove {
            buttons: 1,
            ..MouseMove::default()
        };
        mouse.moved("one", press, start, plug);
        mouse.moved("two", MouseMove::default(), start, || None);
        assert_eq!(mouse.lock().sent, 1, "the other holds nothing");
        let later = start + SILENT;
        mouse.moved("two", MouseMove::default(), later, || None);
        assert!(mouse.tidy(later).is_none());
        assert_eq!(mouse.lock().sent, 0);
        assert!(mouse.tidy(later + STAYS).is_some());
        assert!(mouse.lock().handle.is_none());
    }
}
