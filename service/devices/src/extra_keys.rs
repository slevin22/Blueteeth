//! The keys other devices press on this computer, wherever they play
//! (docs/quick-switching.md): one virtual USB keyboard with media keys,
//! plugged in while the settings have anything press keys here.
//! [`ExtraKeys`] says what is held; the service's binary does the plugging.

// =============================================================================
// Imports
// =============================================================================

use std::sync::{Mutex, MutexGuard, PoisonError};

use log::error;

use crate::descriptors::{hid_device, DescriptorError, HidDeviceSpec};
use crate::device::{DeviceHandler, VirtualDevice};
use crate::quick_switch::{Button, Held};
use crate::server::DeviceHandle;

// =============================================================================
// Constants
// =============================================================================

/// pid.codes' test IDs, as the touchpad's mouse.
const VENDOR_ID: u16 = 0x1209;
const PRODUCT_ID: u16 = 0x0006;
const BCD_DEVICE: u16 = 0x0100;
const IN_ENDPOINT: u8 = 1;
const OUT_ENDPOINT: u8 = 2;
const INTERVAL_MS: u8 = 8;

const KEYBOARD: u8 = 1;
const MEDIA: u8 = 2;
/// Keys besides the modifiers, and media keys, at once.
const MOST_KEYS: usize = 6;
const MOST_MEDIA: usize = 4;
/// The first modifier, left Ctrl.
const MODIFIERS: u8 = 0xE0;

/// A keyboard without lights, and media keys.
#[rustfmt::skip]
const REPORT_DESCRIPTOR: &[u8] = &[
    0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0x85, KEYBOARD,
    0x05, 0x07, 0x19, 0xE0, 0x29, 0xE7, 0x15, 0x00, 0x25, 0x01, // modifiers
    0x75, 0x01, 0x95, 0x08, 0x81, 0x02,
    0x19, 0x00, 0x29, 0xDD, 0x26, 0xDD, 0x00, 0x75, 0x08, 0x95, 0x06, 0x81, 0x00, // keys
    0xC0,
    0x05, 0x0C, 0x09, 0x01, 0xA1, 0x01, 0x85, MEDIA,
    0x19, 0x00, 0x2A, 0xFF, 0x03, 0x15, 0x00, 0x26, 0xFF, 0x03,
    0x75, 0x10, 0x95, 0x04, 0x81, 0x00,
    0xC0,
];

// =============================================================================
// Types
// =============================================================================

/// The virtual keyboard.
#[derive(Default)]
pub struct ExtraKeys(Mutex<State>);

#[derive(Default)]
struct State {
    handle: Option<DeviceHandle>,
    sent: [Vec<u8>; 2],
}

/// It has nothing of its own to say or hear.
struct Handler;
impl DeviceHandler for Handler {}

// =============================================================================
// Public API
// =============================================================================

/// The virtual USB keyboard.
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
            "Keys from other devices (Blueteeth)".into(),
            "keys".into(),
        ],
        report_descriptor: REPORT_DESCRIPTOR,
    })?;
    Ok(VirtualDevice::new(descriptors, Box::new(Handler)))
}

/// Its two reports while `held` is.
#[must_use]
pub fn reports(held: &Held) -> [Vec<u8>; 2] {
    let (mut modifiers, mut keys, mut media) = (0u8, Vec::new(), Vec::new());
    for button in held {
        match *button {
            Button::Key(key) if key >= MODIFIERS => modifiers |= 1 << (key - MODIFIERS),
            Button::Key(key) => keys.push(key),
            Button::Media(usage) => media.push(usage),
            _ => {}
        }
    }
    keys.resize(MOST_KEYS, 0);
    media.resize(MOST_MEDIA, 0);
    let mut keyboard = vec![KEYBOARD, modifiers];
    keyboard.extend(keys);
    let mut consumer = vec![MEDIA];
    consumer.extend(media.into_iter().flat_map(u16::to_le_bytes));
    [keyboard, consumer]
}

impl ExtraKeys {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// All that is held now.
    pub fn hold(&self, held: &Held) {
        let mut state = self.lock();
        let Some(handle) = state.handle.clone() else {
            return;
        };
        for (sent, report) in state.sent.iter_mut().zip(reports(held)) {
            if *sent != report {
                sent.clone_from(&report);
                if let Err(e) = handle.send_input(IN_ENDPOINT, report) {
                    error!("keys from other devices: {e}");
                }
            }
        }
    }

    /// Has it plugged in (`plug`) while it's `wanted`, and hands it back to
    /// unplug when it no longer is.
    pub fn keep(
        &self,
        wanted: bool,
        plug: impl FnOnce() -> Option<DeviceHandle>,
    ) -> Option<DeviceHandle> {
        let mut state = self.lock();
        if wanted == state.handle.is_some() {
            return None;
        }
        state.sent = reports(&Held::new());
        if wanted {
            state.handle = plug();
            return None;
        }
        state.handle.take()
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::quick_switch::Keys;

    #[test]
    fn its_reports_say_what_is_held() {
        build().unwrap();
        let held = Held::from([
            Button::Key(0xE0),
            Button::Key(0x10),
            Button::Media(0xE2),
            Button::Media(0x223),
        ]);
        let mut keys = Keys::new(REPORT_DESCRIPTOR);
        let [keyboard, media] = reports(&held);
        assert_eq!((keyboard.len(), media.len()), (8, 9));
        keys.input(&keyboard);
        assert_eq!(keys.input(&media), held);
        for report in reports(&Held::new()) {
            keys.input(&report);
        }
        assert!(keys.input(&reports(&Held::new())[0]).is_empty());
    }
}
