//! Devices that nodes pass on as they are (`docs/bt-console-plan.md`), in the
//! settings. A node that is a Bluetooth controller and isn't here is a Pro
//! Controller, made from what any player holds.

use serde::{Deserialize, Serialize};

use crate::hex;
use crate::settings::Config;
use crate::tunnel::message::{PadDevice, PadIdentity};

/// The device one node passes on, and what it is, once that is known: a
/// receiver may look for it before the device is there.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PassedOn {
    /// Its address.
    pub device: String,
    /// Its class of device.
    pub class: u32,
    /// Whose IDs it has, as in [`PadDevice`].
    pub id_source: u8,
    /// Its vendor ID.
    pub vendor: u16,
    /// Its product ID.
    pub product: u16,
    /// Its version.
    pub version: u16,
    /// The name it gives itself.
    pub name: String,
    /// Its report descriptor, hex. Empty: it hasn't been there yet.
    pub descriptor: String,
}

impl PassedOn {
    /// What the node is told, if it's known.
    #[must_use]
    pub fn identity(&self) -> Option<PadIdentity> {
        let descriptor = hex::decode(&self.descriptor).filter(|bytes| !bytes.is_empty())?;
        Some(PadIdentity::AsIs(Box::new(PadDevice {
            class: self.class,
            id_source: self.id_source,
            vendor_id: self.vendor,
            product_id: self.product,
            version: self.version,
            name: self.name.clone(),
            neutral: Vec::new(),
            descriptor,
        })))
    }

    /// It turned out to be `device`.
    pub fn learn(&mut self, device: &PadDevice) {
        self.class = device.class;
        self.id_source = device.id_source;
        self.vendor = device.vendor_id;
        self.product = device.product_id;
        self.version = device.version;
        self.name.clone_from(&device.name);
        self.descriptor = hex::encode(&device.descriptor);
    }
}

impl Config {
    /// Whether node `serial` passes the device at `address` on as it is.
    #[must_use]
    pub fn passes_on(&self, serial: &str, address: &str) -> bool {
        self.pads.get(serial).is_some_and(|p| p.device == address)
    }
}
