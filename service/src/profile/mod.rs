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

pub mod xbox;

// =============================================================================
// Imports
// =============================================================================

use std::sync::mpsc::Sender;

use crate::descriptors::DescriptorError;
use crate::device::VirtualDevice;
use crate::passthrough;
use crate::tunnel::message::{DevConnected, Message};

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

impl Converter {
    /// The endpoint and report to send for an input report from the node,
    /// or `None` if the presented device has nothing to send for it.
    pub fn input(&mut self, report: Vec<u8>) -> Option<(u8, Vec<u8>)> {
        match self {
            Self::Passthrough => Some((passthrough::IN_ENDPOINT, report)),
            Self::Xbox(converter) => converter.input(&report),
        }
    }

    /// Short name of the presentation, for logs.
    pub fn family(&self) -> &'static str {
        match self {
            Self::Passthrough => "HID passthrough",
            Self::Xbox(_) => "Xbox 360 controller",
        }
    }
}

/// Builds the virtual device for a connected Bluetooth device: its family
/// profile if one matches, otherwise passthrough. The host's output (LEDs,
/// rumble) goes to `outputs` as `OUTPUT_REPORT` messages.
///
/// # Errors
/// [`DescriptorError`] if the device's descriptors can't be built.
pub fn build(dev: &DevConnected, outputs: Sender<Message>) -> Result<Presented, DescriptorError> {
    if let Some(converter) = xbox::Converter::for_device(dev) {
        return Ok(Presented {
            device: xbox::device(dev, outputs)?,
            converter: Converter::Xbox(Box::new(converter)),
        });
    }
    Ok(Presented {
        device: passthrough::build(dev, outputs)?,
        converter: Converter::Passthrough,
    })
}
