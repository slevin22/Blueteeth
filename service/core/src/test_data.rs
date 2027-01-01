//! What the test screens show beside buttons and sticks: how a controller
//! moves, where its touchpad is touched, and how far a mouse went (window
//! page Test).
//!
//! Read from the report as Windows or Linux gets it, so it shows what games
//! see. No I/O here; `crate::web::testing` says when it's looked at.

// =============================================================================
// Imports
// =============================================================================

use serde::Serialize;

use crate::hid_report::{page, Field, InputMap};
use crate::tunnel::message::{DevConnected, PadMotion};

// =============================================================================
// Constants
// =============================================================================

const SONY: u16 = 0x054C;
const NINTENDO: u16 = 0x057E;

/// The gyro of a PlayStation pad, per °/s, and its accelerometer, per g
/// (the calibration both have, to a few percent).
const SONY_GYRO: f64 = 16.0;
const SONY_ACCEL: f64 = 8192.0;
/// The same of a Switch controller: 0.07 °/s and 1/4096 g a step.
const SWITCH_GYRO: f64 = 1.0 / 0.07;
const SWITCH_ACCEL: f64 = 4096.0;

/// Generic desktop usages: a mouse's movement and wheel.
const X: u16 = 0x30;
const Y: u16 = 0x31;
const WHEEL: u16 = 0x38;

// =============================================================================
// Types
// =============================================================================

/// How a controller moves.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Motion {
    /// Pitch, yaw and roll, in degrees a second.
    pub gyro: [f64; 3],
    /// Right, up and back, in g: at rest, what holds it up.
    pub accel: [f64; 3],
}

/// A finger on a touchpad, from 0 to 1 from its left and top.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Touch {
    /// From the left.
    pub x: f64,
    /// From the top.
    pub y: f64,
}

/// A mouse's movement controls.
#[derive(Debug, Clone, Default)]
pub struct Mover {
    fields: [Option<Field>; 3],
    ids: bool,
}

/// Where a PlayStation pad's USB report has what.
struct SonyLayout {
    gyro: usize,
    touches: [usize; 2],
    height: f64,
}

// =============================================================================
// Public API
// =============================================================================

/// The movement and touches in `report`, a USB input report of `dev` as it
/// is presented. `None` for what it doesn't have.
#[must_use]
pub fn of_report(dev: &DevConnected, report: &[u8]) -> (Option<Motion>, Option<Vec<Touch>>) {
    match (dev.vendor_id, report.first()) {
        (SONY, Some(0x01)) if report.len() == 64 => sony(dev.product_id, report),
        // A full Switch report: accelerometer, then gyro, x, y, z each.
        (NINTENDO, Some(0x30)) => (of_switch(report), None),
        _ => (None, None),
    }
}

fn axes(report: &[u8], at: usize, per: f64) -> Option<[f64; 3]> {
    let mut out = [0.0; 3];
    for (i, value) in out.iter_mut().enumerate() {
        let bytes = report.get(at + 2 * i..at + 2 * i + 2)?;
        *value = f64::from(i16::from_le_bytes([bytes[0], bytes[1]])) / per;
    }
    Some(out)
}

fn sony(product: u16, report: &[u8]) -> (Option<Motion>, Option<Vec<Touch>>) {
    let layout = match product {
        0x05C4 | 0x09CC | 0x0BA0 => SonyLayout {
            gyro: 13,
            touches: [35, 39],
            height: 942.0,
        },
        0x0CE6 | 0x0DF2 => SonyLayout {
            gyro: 16,
            touches: [33, 37],
            height: 1080.0,
        },
        _ => return (None, None),
    };
    let motion = axes(report, layout.gyro, SONY_GYRO)
        .zip(axes(report, layout.gyro + 6, SONY_ACCEL))
        .map(|(gyro, accel)| Motion { gyro, accel });
    let touches = layout.touches.iter().filter_map(|at| {
        let point = report.get(*at..*at + 4)?;
        let x = u16::from(point[1]) | u16::from(point[2] & 0x0F) << 8;
        let y = u16::from(point[2] >> 4) | u16::from(point[3]) << 4;
        (point[0] & 0x80 == 0).then(|| Touch {
            x: (f64::from(x) / 1920.0).min(1.0),
            y: (f64::from(y) / layout.height).min(1.0),
        })
    });
    (motion, Some(touches.collect()))
}

/// The movement in a Switch controller's full report.
#[must_use]
pub fn of_switch(report: &[u8]) -> Option<Motion> {
    // Its x points to its top, y to its left and z up.
    let turned = |[x, y, z]: [f64; 3]| [-y, z, -x];
    Some(Motion {
        accel: turned(axes(report, 13, SWITCH_ACCEL)?),
        gyro: turned(axes(report, 19, SWITCH_GYRO)?),
    })
}

/// The movement a console is told of ([`PadMotion`]).
#[must_use]
pub fn of_pad(motion: &PadMotion) -> Motion {
    let turned = |[x, y, z]: [i16; 3], per: f64| {
        [-f64::from(y) / per, f64::from(z) / per, -f64::from(x) / per]
    };
    Motion {
        gyro: turned(motion.gyro, SWITCH_GYRO),
        accel: turned(motion.accel, SWITCH_ACCEL),
    }
}

impl Mover {
    /// For a device with this report descriptor.
    #[must_use]
    pub fn new(descriptor: &[u8]) -> Self {
        let map = InputMap::parse(descriptor).unwrap_or_default();
        Self {
            fields: [X, Y, WHEEL].map(|usage| map.find(page::GENERIC_DESKTOP, usage)),
            ids: map.uses_report_ids,
        }
    }

    /// How far `report` says it moved: right, down and the wheel up.
    #[must_use]
    pub fn moved(&self, report: &[u8]) -> [i64; 3] {
        self.fields.map(|field| {
            field
                .filter(|f| !self.ids || report.first() == Some(&f.report_id))
                .and_then(|f| f.read(report, self.ids))
                .unwrap_or(0)
        })
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::float_cmp)] // exact values, chosen so
mod tests {
    use super::*;
    use crate::tunnel::message::{IdSource, Transport};

    fn device(vendor_id: u16, product_id: u16) -> DevConnected {
        DevConnected {
            dev: 1,
            transport: Transport::Classic,
            address_type: 0,
            address: [0x28, 0xCD, 0xC1, 0, 0, 1],
            id_source: IdSource::UsbIf,
            vendor_id,
            product_id,
            version: 0,
            name: String::new(),
            descriptor: Vec::new(),
        }
    }

    fn put(report: &mut [u8], at: usize, words: [i16; 6]) {
        for (i, word) in words.iter().enumerate() {
            report[at + 2 * i..at + 2 * i + 2].copy_from_slice(&word.to_le_bytes());
        }
    }

    #[test]
    fn a_playstation_pad_says_how_it_moves_and_is_touched() {
        for (product, gyro_at, touch_at) in [(0x09CC, 13, 35), (0x0CE6, 16, 33)] {
            let mut report = vec![0; 64];
            report[0] = 1;
            put(&mut report, gyro_at, [160, 0, -320, 0, 8192, 0]);
            // One finger in the middle from the left, the other away.
            report[touch_at..touch_at + 4].copy_from_slice(&[0x01, 0xC0, 0x03, 0]);
            report[touch_at + 4] = 0x80;
            let (motion, touches) = of_report(&device(SONY, product), &report);
            let motion = motion.unwrap();
            assert_eq!(motion.gyro, [10.0, 0.0, -20.0]);
            assert_eq!(motion.accel, [0.0, 1.0, 0.0], "lying flat");
            assert_eq!(touches.unwrap(), [Touch { x: 0.5, y: 0.0 }]);
        }
        // A keyboard's report, or one cut short, has neither.
        let nothing = (None, None);
        assert_eq!(of_report(&device(SONY, 0x09CC), &[1; 8]), nothing);
        assert_eq!(of_report(&device(0x046D, 0xB023), &[1; 64]), nothing);
    }

    #[test]
    fn a_switch_controller_lying_flat_is_held_up() {
        let mut report = vec![0; 64];
        report[0] = 0x30;
        put(&mut report, 13, [0, 0, 4096, 0, -100, 0]);
        let (motion, touches) = of_report(&device(NINTENDO, 0x2009), &report);
        let motion = motion.unwrap();
        assert_eq!(motion.accel[1], 1.0);
        assert!((motion.gyro[0] - 7.0).abs() < 1e-9, "tilting back");
        assert_eq!(touches, None);
    }

    #[test]
    fn a_mouse_says_how_far_it_went() {
        #[rustfmt::skip]
        let descriptor = [
            0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x85, 0x02, // mouse, report 2
            0x09, 0x30, 0x09, 0x31, 0x09, 0x38,             // X, Y, wheel
            0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x03, 0x81, 0x06,
            0xC0,
        ];
        let mover = Mover::new(&descriptor);
        assert_eq!(mover.moved(&[2, 5, 0xFE, 1]), [5, -2, 1]);
        assert_eq!(mover.moved(&[3, 5, 5, 5]), [0; 3], "another report");
    }
}
