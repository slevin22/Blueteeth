//! Devices of a node that play on another computer (`blueteeth::computers`).

use std::collections::HashMap;
use std::sync::mpsc::Sender;
use std::time::Instant;

use blueteeth::computers::{Route, Target, DEFAULT, THIS};
use blueteeth::console::node_of;
use blueteeth::hex::address_text as address;
use blueteeth::profile::switch::Role;
use blueteeth::profile::{self, Choices};
use blueteeth::tunnel::message::{DevConnected, Message};
use blueteeth::tvs::tv_of;
use log::{info, warn};

use crate::grace::LENT;
use crate::options::Options;
use crate::presenting::{lock_joycons, Presenting};

/// A device of a node that plays on another computer, or waits for it.
pub(crate) struct Away {
    pub(crate) announced: DevConnected,
    target: Target,
    /// Its route while it plays there (`None` while it waits).
    route: Option<Route>,
}

/// A node's devices that don't play here (`blueteeth::computers`).
#[derive(Default)]
pub(crate) struct Routing {
    pub(crate) devices: HashMap<u8, Away>,
    /// Right Joy-Cons in pair mode on this node (a left half with no
    /// partner follows the latest, on any node).
    rights: HashMap<u8, [u8; 6]>,
}

/// Whose `computer` setting says where `dev` plays: its own, or for a
/// Joy-Con (L) in a pair its right half's (the one it chose, else the one
/// it's paired with here, else the right half that connected last).
pub(crate) fn routing_owner(options: &Options, dev: &DevConnected, choices: &Choices) -> [u8; 6] {
    if profile::joycon_role(dev, choices) != Some(Role::Left) {
        return dev.address;
    }
    choices
        .joycon_partner
        .or_else(|| lock_joycons(&options.joycons).partner(&dev.address))
        .or_else(|| options.shared.computers().latest_right_joycon())
        .unwrap_or(dev.address)
}

/// How to present `dev`: as its settings say, on the console that
/// [`routing_owner`]'s do.
pub(crate) fn choices_for(options: &Options, dev: &DevConnected) -> Choices {
    let own = options.shared.choices_for(&options.choices, dev);
    let owner = routing_owner(options, dev, &own);
    if owner == dev.address {
        return own;
    }
    options.shared.choices_as(&options.choices, dev, &owner)
}

/// Where `dev`, announced by `node`, plays now. Devices of a main computer
/// connected as a node always play here (no chains of computers).
pub(crate) fn target_for(
    options: &Options,
    node: &str,
    dev: &DevConnected,
    choices: &Choices,
) -> Target {
    if options.shared.is_computer_link(node) {
        return Target::Here;
    }
    let owner = routing_owner(options, dev, choices);
    let config = options.shared.config();
    // A phone plays where its code was shown, until somebody chooses otherwise.
    if options.shared.is_phones_link(node)
        && config.device(&address(&owner)).computer == DEFAULT
        && options.shared.computers().plays_devices(THIS)
    {
        return Target::Here;
    }
    let computers = options.shared.computers();
    let set = config.device(&address(&owner)).computer;
    let tv = tv_of(&set).and_then(|id| Some((id, config.tvs.get(id)?.clone())));
    if let Some((id, tv)) = tv {
        // Read by the server that reaches the box. Asked without the settings
        // held: it looks at much else.
        drop(config);
        let by = options.shared.tv_server(id, &tv);
        let config = options.shared.config();
        return match by {
            Some(server) => computers.target_on(&config, server, Instant::now()),
            None => Target::Here,
        };
    }
    // Of a console with two ways, the server whose node is the way now.
    if let Some(serial) = node_of(&set).filter(|s| config.console_of_ways(s).is_some()) {
        let way = options.shared.console_way(&config, serial);
        return match computers.holder_of_console(&way) {
            Some(holder) => computers.target_on(&config, holder, Instant::now()),
            None => Target::Here,
        };
    }
    computers.target(&config, &owner, Instant::now())
}

impl Routing {
    /// Routes `dev` to its computer, or has it wait for it, and shows that
    /// in the window. `target` isn't [`Target::Here`].
    pub(crate) fn place(
        &mut self,
        options: &Options,
        node: &str,
        dev: &DevConnected,
        target: Target,
        outputs: &Sender<Message>,
    ) {
        let computers = options.shared.computers();
        let (id, mut route) = match &target {
            Target::On(id) => (id.clone(), computers.route(id, node, dev, outputs)),
            Target::Waiting(id) => (id.clone(), None),
            Target::Here => return,
        };
        let name = computers.name_of(&id).unwrap_or_else(|| id.clone());
        let target = match (target, &route) {
            (Target::On(_), None) => {
                warn!(
                    "node {node} dev {}: can't play on {name}; it waits",
                    dev.dev
                );
                Target::Waiting(id.clone())
            }
            (target, _) => target,
        };
        let waiting = matches!(target, Target::Waiting(_));
        if waiting {
            route = None;
            info!(
                "node {node} dev {}: {} \"{}\" waits for {name}, which is away",
                dev.dev,
                address(&dev.address),
                options.shared.device_label(&dev.address)
            );
        } else {
            info!(
                "node {node} dev {}: {} \"{}\" plays on {name}",
                dev.dev,
                address(&dev.address),
                options.shared.device_label(&dev.address)
            );
        }
        options
            .shared
            .model()
            .device_routed(node, dev, &id, waiting);
        options
            .shared
            .remember_device_name(&address(&dev.address), &dev.name);
        self.devices.insert(
            dev.dev,
            Away {
                announced: dev.clone(),
                target,
                route,
            },
        );
    }

    /// Takes `dev` back: its computer is told it left (`reason`).
    pub(crate) fn take(&mut self, options: &Options, dev: u8, reason: u8) -> Option<Away> {
        let away = self.devices.remove(&dev)?;
        if let Some(route) = &away.route {
            options.shared.computers().unroute(route, reason);
        }
        Some(away)
    }

    /// Why `dev` leaves the computer it plays on, as that is told: lent by
    /// it ([`LENT`]), or moved.
    pub(crate) fn reason_to_leave(&self, options: &Options, dev: u8) -> u8 {
        let lent = self.devices.get(&dev).is_some_and(|away| {
            let lender = options.shared.lent_by(&address(&away.announced.address));
            matches!((&away.target, lender), (Target::On(id), Some(by)) if *id == by)
        });
        if lent {
            LENT
        } else {
            0x16
        }
    }

    /// Sends a message of `dev`'s stream to its computer, if it plays on
    /// one. Returns whether `dev` is routed (played or waiting) at all.
    pub(crate) fn forward(&self, options: &Options, dev: u8, message: Message) -> bool {
        let Some(away) = self.devices.get(&dev) else {
            return false;
        };
        if let Some(route) = &away.route {
            options.shared.computers().forward(route, message);
        }
        true
    }

    /// A right Joy-Con came or went.
    pub(crate) fn note_right(&mut self, options: &Options, dev: u8, right: Option<[u8; 6]>) {
        let old = match right {
            Some(address) => self.rights.insert(dev, address),
            None => self.rights.remove(&dev),
        };
        if let Some(old) = old {
            options.shared.computers().joycon_right(old, false);
        }
        if let Some(address) = right {
            options.shared.computers().joycon_right(address, true);
        }
    }

    /// The node is gone: its computers are told (`0x08`, so they can hold
    /// the devices for their grace period).
    pub(crate) fn release_all(&mut self, options: &Options) {
        let devs: Vec<u8> = self.devices.keys().copied().collect();
        for dev in devs {
            self.take(options, dev, 0x08);
        }
        let rights: Vec<u8> = self.rights.keys().copied().collect();
        for dev in rights {
            self.note_right(options, dev, None);
        }
    }

    /// The devices whose place changed (settings, a link coming or
    /// going): each with where it plays now.
    pub(crate) fn moves(
        &self,
        presenting: &Presenting,
        options: &Options,
        node: &str,
    ) -> Vec<(u8, Target)> {
        let mut moves: Vec<(u8, Target)> = Vec::new();
        for (dev, (announced, _)) in &presenting.announced {
            if !presenting.devices.contains_key(dev) {
                continue;
            }
            let choices = choices_for(options, announced);
            let target = target_for(options, node, announced, &choices);
            if target != Target::Here {
                moves.push((*dev, target));
            }
        }
        for (dev, away) in &self.devices {
            let choices = choices_for(options, &away.announced);
            let target = target_for(options, node, &away.announced, &choices);
            if target != away.target {
                moves.push((*dev, target));
            }
        }
        moves.sort_by_key(|(dev, _)| *dev);
        moves
    }
}
