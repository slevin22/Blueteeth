//! How to wake the console a node is plugged into, in the settings.

use serde::{Deserialize, Serialize};

use crate::hex;
use crate::tunnel::message::Switch2Call;

/// How to wake one Switch 2: as which of its controllers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConsoleWake {
    /// The controller's address.
    pub controller: String,
    /// Its product number.
    pub product: u16,
    /// The Switch's address.
    pub console: String,
}

impl ConsoleWake {
    /// `None` if it isn't one.
    #[must_use]
    pub fn call(&self) -> Option<Switch2Call> {
        let call = Switch2Call {
            controller: hex::address(&self.controller)?,
            product: self.product,
            console: hex::address(&self.console)?,
        };
        let controller = (0x2060..=0x207F).contains(&call.product);
        (controller && call.console != [0; 6] && call.controller != [0; 6]).then_some(call)
    }
}
