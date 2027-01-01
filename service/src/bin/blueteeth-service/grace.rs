//! Devices away for a moment: their virtual devices are kept for the grace
//! period (`blueteeth::grace`), so Windows sees no unplug.

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use blueteeth::grace::{self, GraceBook, Relay};
use blueteeth::hex::address_text as address;
use blueteeth::profile::{self, Choices, Converter};
use blueteeth::quick_switch::release_reports;
use blueteeth::server::{DeviceHandle, Server};
use blueteeth::tunnel::message::{DevConnected, Message};
use log::{debug, info};

use crate::attach::{remove_device, Attach};
use crate::options::Options;
use crate::presenting::{lock_joycons, Joycons};

/// The reason a computer is given for a device that leaves it because
/// another borrows it for a test (none of Bluetooth's; an older version
/// takes it as any other): it keeps the device's place.
pub(crate) const LENT: u8 = 0xFE;

/// The longest a lent device's virtual device is kept.
const LENT_AT_MOST: Duration = Duration::from_secs(2 * 60 * 60);

/// How often devices in their grace period are checked for running out.
const GRACE_CHECK: Duration = Duration::from_millis(250);

/// What's needed to keep a presented device through a gap.
pub(crate) struct Held {
    pub(crate) relay: Relay,
    address: [u8; 6],
    /// Vendor ID, product ID and report descriptor: a device that comes
    /// back must match to carry on with the same virtual device.
    ids: (u16, u16, Vec<u8>),
    /// How it's presented: chosen otherwise meanwhile, it's plugged in
    /// afresh.
    choices: Choices,
}

/// A device away for its grace period.
pub(crate) struct Parked {
    pub(crate) node: String,
    pub(crate) dev: u8,
    pub(crate) device: (DeviceHandle, Converter),
    held: Held,
}

/// Devices away for their grace period, by address.
pub(crate) type Grace = Arc<Mutex<GraceBook<Parked>>>;

pub(crate) fn lock_grace(grace: &Grace) -> MutexGuard<'_, GraceBook<Parked>> {
    grace.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Gives the model what a node's thread kept back for it: now if `must`
/// (something else of the node is about to use the model) or it has waited
/// its time, otherwise only if the model is free.
pub(crate) fn settle(
    options: &Options,
    node: &str,
    later: &mut blueteeth::web::model::Later,
    must: bool,
) {
    if !later.any() {
        return;
    }
    let model = if must || later.overdue(Instant::now()) {
        Some(options.shared.model())
    } else {
        options.shared.model_if_free()
    };
    if let Some(mut model) = model {
        model.take_in(node, later);
    }
}

impl Held {
    pub(crate) fn new(dev: &DevConnected, relay: Relay, choices: &Choices) -> Self {
        Self {
            relay,
            address: dev.address,
            ids: (dev.vendor_id, dev.product_id, dev.descriptor.clone()),
            choices: choices.clone(),
        }
    }
}

/// A device has gone: keeps its virtual device for the grace period if it
/// was handed off, its link was lost, or the window asked for the drop
/// (`asked`, "Reconnect Bluetooth"; `blueteeth::grace`), else releases it.
pub(crate) fn depart(
    server: &Server,
    options: &Options,
    node: &str,
    (dev, reason): (u8, u8),
    device: (DeviceHandle, Converter),
    held: Option<Held>,
    asked: bool,
) {
    let grace = options.shared.grace_period();
    let lent = reason == LENT;
    let kept = held.as_ref().is_some_and(|h| {
        // Announced through another node before this one noticed it left:
        // it's there already, so keeping this copy would make two.
        let elsewhere = options
            .shared
            .model()
            .connected_elsewhere(&self::address(&h.address), node);
        if elsewhere {
            info!(
                "node {node} dev {dev}: {} is on another node already; not kept",
                self::address(&h.address)
            );
        }
        !elsewhere
            && device.1.pair().is_none()
            && (lent && device.1.can_hold()
                || grace::should_park(
                    grace,
                    device.1.can_hold(),
                    asked || options.shared.handed_off_recently(&h.address),
                    reason,
                ))
    });
    let held = match held {
        Some(held) if kept => held,
        held => {
            release(
                server,
                &options.attach,
                node,
                dev,
                &device,
                held.as_ref(),
                &options.joycons,
            );
            return;
        }
    };
    let (handle, converter) = &device;
    converter.leave();
    held.relay.pause();
    if let Some((endpoint, report)) = converter.neutral() {
        if let Err(e) = handle.send_input(endpoint, report) {
            debug!("node {node} dev {dev}: neutral report: {e}");
        }
    }
    let grace = if lent { LENT_AT_MOST } else { grace };
    if lent {
        info!(
            "node {node} dev {dev}: keeping {} until the test it's borrowed for is over",
            handle.busid()
        );
    } else {
        info!(
            "node {node} dev {dev}: keeping {} for {} s in case it comes back",
            handle.busid(),
            grace.as_secs()
        );
    }
    let address = held.address;
    // Still a player while it's away: it keeps its slot.
    options
        .shared
        .model()
        .device_parked(&self::address(&address), true);
    let parked = Parked {
        node: node.to_owned(),
        dev,
        device,
        held,
    };
    let replaced = lock_grace(&options.grace).park(address, parked, Instant::now() + grace);
    if let Some(old) = replaced {
        remove_device(server, &options.attach, &old.node, old.dev, &old.device.0);
    }
}

/// A device in its grace period is back (on this node or another): carries
/// on with the same virtual device if it's the same kind of device and
/// still presented the same way, or gives it back to be released.
pub(crate) fn resume(
    node: &str,
    dev: &DevConnected,
    parked: Parked,
    outputs: &Sender<Message>,
    choices: &Choices,
) -> Result<((DeviceHandle, Converter), Held), Box<Parked>> {
    let held = Held::new(dev, parked.held.relay.clone(), choices);
    if held.ids != parked.held.ids
        || !profile::same_presentation(dev, &parked.held.choices, choices)
    {
        return Err(Box::new(parked));
    }
    parked.held.relay.retarget(outputs.clone(), dev.dev);
    let sender = parked.held.relay.sender();
    let (handle, old) = &parked.device;
    let converter = match old.rejoin(dev, sender.clone()) {
        Some(rejoined) => Some(rejoined),
        None => profile::build(dev, sender, choices)
            .ok()
            .map(|p| p.converter)
            .filter(|c| c.family() == old.family()),
    };
    let Some(converter) = converter else {
        parked.held.relay.pause();
        return Err(Box::new(parked));
    };
    info!(
        "node {node} dev {}: {} \"{}\" is back; carrying on as {} (was node {} dev {})",
        dev.dev,
        address(&dev.address),
        dev.name,
        handle.busid(),
        parked.node,
        parked.dev
    );
    Ok(((handle.clone(), converter), held))
}

/// Releases the devices whose grace period is over. Runs for the life of
/// the service.
pub(crate) fn reap_grace(server: &Server, options: &Options) {
    loop {
        thread::sleep(GRACE_CHECK);
        let lent = options.shared.config().lent.clone();
        let is_lent = |address: &str| lent.contains_key(address);
        // The guard goes before the grace book is locked.
        let over = options.shared.model().lent_over(is_lent, Instant::now());
        let mut due = lock_grace(&options.grace).expired(Instant::now());
        for text in over {
            if let Some(bytes) = blueteeth::hex::address(&text) {
                let left = lock_grace(&options.grace).take(&bytes);
                due.extend(left.map(|parked| (bytes, parked)));
            }
        }
        for (bytes, parked) in due {
            info!(
                "{}: didn't come back within the grace period",
                address(&bytes)
            );
            options
                .shared
                .model()
                .device_parked(&address(&bytes), false);
            remove_device(
                server,
                &options.attach,
                &parked.node,
                parked.dev,
                &parked.device.0,
            );
        }
    }
}

/// A device has gone: removes its virtual device unless another device
/// (the other Joy-Con of a pair, on this node or another) still uses it.
/// `held` is dropped with it: what the computer still sends to the virtual
/// device until it's out goes nowhere, as its number on the node may be
/// another device's by then.
pub(crate) fn release(
    server: &Server,
    attach: &Attach,
    node: &str,
    dev: u8,
    (handle, converter): &(DeviceHandle, Converter),
    held: Option<&Held>,
    joycons: &Joycons,
) {
    let empty = {
        let mut book = lock_joycons(joycons);
        book.left(node, dev);
        converter.leave()
    };
    if empty {
        if let Some(held) = held {
            held.relay.pause();
        }
        remove_device(server, attach, node, dev, handle);
    } else {
        info!(
            "node {node} dev {dev}: left {}; the other Joy-Con keeps it",
            handle.busid()
        );
    }
}

/// Lets go of everything held on a device about to leave, so no key stays
/// down on this computer: it is told before the device is unplugged. Not
/// for a Joy-Con pair, whose other half may play on.
pub(crate) fn let_go(
    node: &str,
    dev: u8,
    (handle, converter): &(DeviceHandle, Converter),
    descriptor: &[u8],
) {
    let reports: Vec<(u8, Vec<u8>)> = match converter {
        Converter::Passthrough => release_reports(descriptor)
            .into_iter()
            .map(|report| (blueteeth::passthrough::IN_ENDPOINT, report))
            .collect(),
        _ if converter.pair().is_some() => Vec::new(),
        _ => converter.neutral().into_iter().collect(),
    };
    for (endpoint, report) in reports {
        if let Err(e) = handle.send_input(endpoint, report) {
            debug!("node {node} dev {dev}: letting go: {e}");
        }
    }
}
