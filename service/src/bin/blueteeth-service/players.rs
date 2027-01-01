//! Player numbers on the devices' own lights, and which devices are idle.

use std::collections::{BTreeSet, HashMap};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use blueteeth::hex::address_text as address;
use blueteeth::profile::tuning::Activity;
use blueteeth::profile::Converter;
use blueteeth::server::DeviceHandle;
use blueteeth::tunnel::message::{DevConnected, Message};
use blueteeth::web::model::Presented;
use blueteeth::web::reconnect::can_drop;
use blueteeth::web::Shared;
use log::{debug, info};

use crate::options::Options;
use crate::presenting::Presenting;

/// What [`show_players`] last saw of each presented device, by tunnel
/// device number.
#[derive(Debug, Default)]
pub(crate) struct ShownPlayers {
    /// The slot it was last shown on its lights, and its colour.
    pub(crate) lights: HashMap<u8, (u8, [u8; 3])>,
    /// Its virtual device's bus ID and the player number the computer had
    /// given it, as last passed to the player table.
    given: HashMap<u8, (String, Option<u8>)>,
}

impl ShownPlayers {
    /// Whether the computer has given a presented device a number since
    /// [`show_players`] last looked, or it's a device it hasn't seen.
    pub(crate) fn given_changed(&self, presenting: &Presenting) -> bool {
        presenting.devices.iter().any(|(dev, (handle, _))| {
            self.given
                .get(dev)
                .is_none_or(|(busid, n)| busid != handle.busid() || *n != handle.host_player())
        })
    }
}

/// Hands the player table the number the computer gives each presented
/// device (in Auto the device takes it), then shows each device's player
/// slot on its own lights when that or its colour is new to it (it has just
/// connected, or one of them changed). A console sets those of its own. Sent once, so a game that sets the
/// lights afterwards wins (`Converter::show_player`).
pub(crate) fn show_players(
    node: &str,
    presenting: &mut Presenting,
    shown: &mut ShownPlayers,
    shared: &Shared,
) {
    for (dev, (handle, _)) in &presenting.devices {
        let Some((announced, _)) = presenting.announced.get(dev) else {
            continue;
        };
        let given = (handle.busid().to_owned(), handle.host_player());
        if shown.given.get(dev) == Some(&given) {
            continue;
        }
        // A fresh virtual device hasn't been given one yet: forget the old.
        let fresh = shown
            .given
            .get(dev)
            .is_none_or(|(busid, _)| *busid != given.0);
        if given.1.is_some() || fresh {
            let address = address(&announced.address);
            if let Some(n) = given.1 {
                info!("node {node} dev {dev}: the computer made it player {n}");
            }
            shared.model().device_host_player(&address, given.1);
        }
        shown.given.insert(*dev, given);
    }
    shown
        .given
        .retain(|dev, _| presenting.devices.contains_key(dev));
    for (dev, (_, converter)) in &mut presenting.devices {
        let Some((announced, choices)) = presenting.announced.get(dev) else {
            continue;
        };
        let address = address(&announced.address);
        let slot = shared.player_slot(&address);
        let Some(slot) = slot.filter(|_| choices.console.is_none()) else {
            shown.lights.remove(dev);
            continue;
        };
        let colour = shared.config().player_colour(&address, slot);
        if shown.lights.insert(*dev, (slot, colour)) == Some((slot, colour)) {
            continue;
        }
        if converter.show_player(slot, colour) {
            info!("node {node} dev {dev}: player {slot}, shown on its lights");
        } else {
            debug!("node {node} dev {dev}: player {slot}");
        }
    }
}

/// Tells the window a device is presented.
pub(crate) fn show_connected(
    options: &Options,
    node: &str,
    dev: &DevConnected,
    (handle, converter): &(DeviceHandle, Converter),
) {
    let presented = Presented {
        dev,
        family: converter.family(),
        busid: handle.busid(),
    };
    let mut model = options.shared.model();
    model.device_connected(node, &presented);
    model.device_can_identify(node, dev.dev, converter.can_identify());
    drop(model);
    options
        .shared
        .remember_device_name(&address(&dev.address), &dev.name);
}

/// Disconnects gamepads left idle for their `idle_minutes`: `DEV_DROP`, once
/// per connection, so the controller can sleep. Only devices whose
/// controls Blueteeth reads have an [`Activity`] (keyboards, mice and devices
/// passed through never time out). Not held for the grace period: it
/// wasn't asked for from the window. Nodes before 0.11.1 can't drop a
/// device; that's logged once per device.
pub(crate) fn disconnect_idle(
    node: &str,
    presenting: &Presenting,
    idle: &mut Idle,
    outputs: &Sender<Message>,
    shared: &Shared,
    now: Instant,
) {
    for (dev, activity) in &idle.activity {
        if idle.done.contains(dev) {
            continue;
        }
        let Some((announced, choices)) = presenting.announced.get(dev) else {
            continue;
        };
        let minutes = choices.tuning.get().idle_minutes;
        if minutes == 0 || activity.idle_for(now) < Duration::from_secs(u64::from(minutes) * 60) {
            continue;
        }
        idle.done.insert(*dev);
        let firmware = shared.model().node_link(node).and_then(|(_, f)| f);
        if can_drop(firmware) {
            info!("node {node} dev {dev}: no input for {minutes} min; disconnecting it");
            let _ = outputs.send(Message::DevDrop {
                address: announced.address,
            });
        } else {
            info!("node {node} dev {dev}: idle {minutes} min, but the node needs firmware 0.11.1 to disconnect it");
        }
    }
}

/// Each device's last real input, and which were disconnected for it.
#[derive(Default)]
pub(crate) struct Idle {
    pub(crate) activity: HashMap<u8, Activity>,
    done: BTreeSet<u8>,
}

impl Idle {
    pub(crate) fn forget(&mut self, dev: u8) {
        self.activity.remove(&dev);
        self.done.remove(&dev);
    }
}
