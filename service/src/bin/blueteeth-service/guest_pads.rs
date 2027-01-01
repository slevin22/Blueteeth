//! The controllers of guests who play from a phone
//! ([`blueteeth::web::guests`]): each has an Xbox 360 controller plugged into
//! this computer, and a keyboard and mouse if the invite allows them.

use std::sync::{Arc, Mutex, PoisonError};

use blueteeth::device::{DeviceHandler, VirtualDevice};
use blueteeth::phone_keys::{self, Keys};
use blueteeth::server::{DeviceHandle, Server};
use blueteeth::touchpad::MouseMove;
use blueteeth::web::guests::{KeysAndMouse, Pad, PadHost};
use blueteeth::web::Shared;
use blueteeth::xbox360::{self, Output, State};
use log::{error, info};

use crate::attach::{remove_device, Attach};

/// What the log calls where guests' controllers come from, as other devices
/// have their node.
const NODE: &str = "guests";

/// Plugs guests' controllers in.
pub struct GuestPads {
    pub server: Server,
    pub attach: Attach,
    pub shared: Arc<Shared>,
}

/// A virtual device of a guest's, removed when it's dropped.
struct Plugged {
    handle: DeviceHandle,
    server: Server,
    attach: Attach,
}

struct GuestPad {
    device: Plugged,
    rumble: Arc<Mutex<(u8, u8)>>,
}

/// Keeps how strongly the game wants it to rumble.
struct Rumble(Arc<Mutex<(u8, u8)>>);

impl DeviceHandler for Rumble {
    fn interrupt_out(&mut self, _endpoint: u8, data: &[u8]) {
        if let Some(Output::Rumble { strong, weak }) = xbox360::parse_output(data) {
            *self.0.lock().unwrap_or_else(PoisonError::into_inner) = (strong, weak);
        }
    }

    fn detached(&mut self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = (0, 0);
    }
}

impl PadHost for GuestPads {
    fn ready(&self) -> Result<(), String> {
        if self.attach.usbip.is_none()
            || !self
                .shared
                .computers()
                .plays_devices(blueteeth::computers::THIS)
        {
            return Err("This PC is set to play no devices".into());
        }
        Ok(())
    }

    fn plug_pad(&self, name: &str) -> Result<Box<dyn Pad>, String> {
        let rumble = Arc::new(Mutex::new((0, 0)));
        let device = xbox360::device("Phone controller", "", Box::new(Rumble(rumble.clone())))
            .map_err(|e| e.to_string())?;
        let device = self.plugged(name, device)?;
        Ok(Box::new(GuestPad { device, rumble }))
    }

    fn plug_keys(&self, name: &str) -> Result<Box<dyn KeysAndMouse>, String> {
        let device = phone_keys::build().map_err(|e| e.to_string())?;
        Ok(Box::new(self.plugged(name, device)?))
    }
}

impl GuestPads {
    /// Exports `device` for the guest called `name` and attaches it.
    fn plugged(&self, name: &str, device: VirtualDevice) -> Result<Plugged, String> {
        let handle = self.server.add_device(device).map_err(|e| e.to_string())?;
        info!("{NODE}: \"{name}\" exported as {}", handle.busid());
        self.attach.start(handle.busid());
        Ok(Plugged {
            handle,
            server: self.server.clone(),
            attach: self.attach.clone(),
        })
    }
}

impl Plugged {
    fn send(&self, endpoint: u8, report: Vec<u8>) {
        if let Err(e) = self.handle.send_input(endpoint, report) {
            error!("{NODE}: {}: {e}", self.handle.busid());
        }
    }
}

impl KeysAndMouse for Plugged {
    fn keys(&self, held: Keys) {
        self.send(phone_keys::IN_ENDPOINT, phone_keys::keys_report(held));
    }

    fn mouse(&self, moved: MouseMove) {
        self.send(phone_keys::IN_ENDPOINT, phone_keys::mouse_report(moved));
    }
}

impl Pad for GuestPad {
    fn send(&self, state: &State) {
        self.device
            .send(xbox360::IN_ENDPOINT, state.report().to_vec());
    }

    fn rumble(&self) -> (u8, u8) {
        *self.rumble.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn player(&self) -> Option<u8> {
        self.device.handle.host_player()
    }
}

impl Drop for Plugged {
    fn drop(&mut self) {
        remove_device(&self.server, &self.attach, NODE, 0, &self.handle);
    }
}
