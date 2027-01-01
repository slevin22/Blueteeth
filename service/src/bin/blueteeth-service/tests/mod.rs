//! Tests of the service program. Here: what several of them need, a node and
//! devices that aren't real.

mod cluster;
mod consoles;
mod phones;
mod presenting;
mod servers;
mod tvs;

use std::collections::BTreeSet;
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::time::Duration;

use blueteeth::profile::Choices;
use blueteeth::server::Server;
use blueteeth::tunnel::message::{DevConnected, IdSource, Message, Transport};
use blueteeth::web::logs::LogRing;
use blueteeth::web::settings::Config;
use blueteeth::web::Shared;

use crate::attach::Attach;
use crate::grace::Grace;
use crate::options::Options;
use crate::presenting::{lock_joycons, Joycons, Presenting};
use crate::routing::choices_for;

pub(super) const NODE: &str = "N1";

pub(super) const GAMEPAD: [u8; 7] = [0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0xC0];

pub(super) fn options() -> Options {
    let shared = Shared::new(Config::default(), None, Arc::new(LogRing::default()));
    Options {
        attach: Attach {
            usbip: None,
            helper: false,
            ports: Arc::default(),
            plugs: Arc::default(),
            mouse: Arc::default(),
        },
        stats: false,
        read_reports: false,
        choices: Choices::default(),
        shared: Arc::new(shared),
        keys: None,
        grace: Grace::default(),
        joycons: Joycons::default(),
    }
}

pub(super) fn pad(dev: u8, product_id: u16, name: &str) -> DevConnected {
    DevConnected {
        dev,
        transport: Transport::Classic,
        address_type: 0,
        address: [0x28, 0xCD, 0xC1, 0x00, 0x00, dev],
        id_source: IdSource::UsbIf,
        vendor_id: if product_id == 0x09CC { 0x054C } else { 0x057E },
        product_id,
        version: 0x0100,
        name: name.to_owned(),
        descriptor: GAMEPAD.to_vec(),
    }
}

pub(super) fn ds4() -> DevConnected {
    pad(0, 0x09CC, "Wireless Controller")
}

pub(super) fn joycons() -> [DevConnected; 2] {
    [pad(1, 0x2006, "Joy-Con (L)"), pad(2, 0x2007, "Joy-Con (R)")]
}

/// Presents `dev` as the session does when it connects.
pub(super) fn connect(
    presenting: &mut Presenting,
    server: &Server,
    options: &Options,
    dev: &DevConnected,
    outputs: &Sender<Message>,
) {
    connect_on(presenting, server, options, NODE, dev, outputs);
}

/// [`connect`] on `node`.
pub(super) fn connect_on(
    presenting: &mut Presenting,
    server: &Server,
    options: &Options,
    node: &str,
    dev: &DevConnected,
    outputs: &Sender<Message>,
) {
    lock_joycons(&options.joycons).connected(dev.address);
    let choices = choices_for(options, dev);
    presenting.present(server, options, node, dev, outputs, choices);
}

/// How long [`take_quiet`] waits for relayed output to stop.
pub(super) const RELAY_QUIET: Duration = Duration::from_millis(200);

/// Everything sent so far. Output passes through each device's relay
/// thread (`grace::Relay`), so on a busy machine it can arrive well
/// after the call that caused it: this waits until nothing more has
/// come for [`RELAY_QUIET`].
pub(super) fn take_quiet(sent: &mpsc::Receiver<Message>) -> Vec<Message> {
    let mut taken = Vec::new();
    while let Ok(message) = sent.recv_timeout(RELAY_QUIET) {
        taken.push(message);
    }
    taken
}

/// One node: what it presents, and what it sends to its node.
pub(super) struct TestNode {
    name: &'static str,
    presenting: Presenting,
    outputs: Sender<Message>,
    sent: mpsc::Receiver<Message>,
}

impl TestNode {
    fn new(name: &'static str) -> Self {
        let (outputs, sent) = mpsc::channel();
        Self {
            name,
            presenting: Presenting::default(),
            outputs,
            sent,
        }
    }

    fn connect(&mut self, server: &Server, options: &Options, dev: &DevConnected) {
        let (name, outputs) = (self.name, self.outputs.clone());
        connect_on(&mut self.presenting, server, options, name, dev, &outputs);
    }

    fn busid(&self, dev: u8) -> String {
        busid(&self.presenting, dev)
    }

    /// What the session loop does with the presentation check and the
    /// Joy-Con book's asks.
    fn settle(&mut self, server: &Server, options: &Options) {
        let mut devs = self.presenting.changed(options);
        devs.extend(
            lock_joycons(&options.joycons)
                .take_asks(self.name)
                .iter()
                .filter_map(|a| self.presenting.dev_of(a)),
        );
        let outputs = self.outputs.clone();
        self.presenting
            .rebuild(server, options, self.name, &devs, &outputs);
    }

    /// Everything sent since last asked ([`take_quiet`]).
    fn take_sent(&self) -> Vec<Message> {
        take_quiet(&self.sent)
    }

    /// The tunnel device numbers its output went to since last asked.
    fn output_devs(&self) -> BTreeSet<u8> {
        self.take_sent()
            .into_iter()
            .filter_map(|m| match m {
                Message::OutputReport { dev, .. } => Some(dev),
                _ => None,
            })
            .collect()
    }
}

pub(super) fn partner(options: &Options, dev: &DevConnected) -> Option<[u8; 6]> {
    lock_joycons(&options.joycons).partner(&dev.address)
}

pub(super) fn busid(presenting: &Presenting, dev: u8) -> String {
    presenting.devices[&dev].0.busid().to_owned()
}

pub(super) fn family(presenting: &Presenting, dev: u8) -> &'static str {
    presenting.devices[&dev].1.family()
}

pub(super) fn patch_device(options: &Options, dev: &DevConnected, patch: &serde_json::Value) {
    let address = blueteeth::web::model::address_text(&dev.address);
    options
        .shared
        .config()
        .patch_device(&address, patch)
        .unwrap();
    options.shared.presentation_changed();
}
