//! What a node is given: its Wi-Fi key and this server's address, and new
//! firmware.

use std::net::SocketAddrV4;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use blueteeth::computers;
use blueteeth::ota::{self, Updater};
use blueteeth::signing::{self, SLOTS_FIRMWARE};
use blueteeth::tunnel::keys::KeyStore;
use blueteeth::tunnel::message::{Message, NetSetupSlot, SlotInfo};
use blueteeth::tunnel::net::{self, NodeKey};
use blueteeth::web::model::UpdatePhase;
use blueteeth::web::Shared;
use log::{info, trace, warn};

use crate::options::Options;
use crate::usb_nodes::warn_once;

/// How often a USB node is checked for needing its Wi-Fi link set up.
pub(crate) const NET_SETUP_CHECK: Duration = Duration::from_secs(2);

/// The first firmware that takes `NET_SETUP`.
pub(crate) const NET_SETUP_FIRMWARE: [u8; 3] = [0, 8, 1];

/// The `NET_SETUP` for a node on USB, if Wi-Fi nodes are on and it isn't
/// already set up for this address and port. Logs why not when it can't.
pub(crate) fn net_setup_for(
    node: &str,
    firmware: [u8; 3],
    options: &Options,
) -> Option<(Message, SocketAddrV4)> {
    let network = options.shared.config().settings.network.clone();
    if !network.wifi_nodes || computers::is_computer_id(node) {
        return None;
    }
    let keys = options.keys.as_ref()?;
    let Some(address) = net::lan_ipv4() else {
        warn_once(&format!(
            "node {node}: no LAN address found for this PC; not setting up its Wi-Fi link"
        ));
        return None;
    };
    let target = SocketAddrV4::new(address, network.port);
    if keys.set_up_with(node) == Some(target) {
        trace!("node {node}: Wi-Fi link already set up for {target}");
        return None;
    }
    // A fresh key every time, never the one kept: a USB device giving a
    // real node's serial must not be handed that node's key. Kept before
    // it's sent, so the service has it whenever the node does; if the node
    // doesn't take it, it's set up again (no setup is noted).
    let key = match NodeKey::generate() {
        Ok(key) => key,
        Err(e) => {
            warn_once(&format!(
                "node {node}: can't make a key for its Wi-Fi link: {e}"
            ));
            return None;
        }
    };
    if let Err(e) = keys.set_key(node, &key) {
        warn_once(&format!(
            "node {node}: can't keep a key for its Wi-Fi link: {e}"
        ));
        return None;
    }
    // Firmware with key slots also takes this PC's slot and signing key.
    let slot = if firmware >= SLOTS_FIRMWARE {
        own_slot_setup(keys)
    } else {
        None
    };
    Some((
        Message::NetSetup {
            key,
            address,
            port: network.port,
            slot,
        },
        target,
    ))
}

/// This server's slot and the public half of this PC's firmware signing
/// key, for `NET_SETUP`. `None` (warned once) if there's no key to send.
fn own_slot_setup(keys: &KeyStore) -> Option<NetSetupSlot> {
    static WARNED: AtomicBool = AtomicBool::new(false);
    let public = signing::default_dir().and_then(|dir| signing::public_key(&dir));
    match public {
        Some(public) => Some(NetSetupSlot {
            slot: keys.own_slot(),
            signing_key: Box::new(public),
        }),
        None => {
            if !WARNED.swap(true, Ordering::Relaxed) {
                warn!(
                    "no firmware signing key on this PC; nodes are set up without a key slot \
                     for it"
                );
            }
            None
        }
    }
}

/// A node's key slots as one line: slot number then `U` in use, `X` disabled,
/// `-` empty (never a fingerprint).
pub(crate) fn slot_summary(slots: &[SlotInfo]) -> String {
    slots
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let state = match s.state {
                0 => '-',
                1 => 'U',
                2 => 'X',
                _ => '?',
            };
            format!("{i}{state}")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// What a `SLOT_RESULT` status means (protocol §20.4).
pub(crate) fn slot_status_text(status: u8) -> &'static str {
    match status {
        0 => "done",
        1 => "malformed request",
        2 => "same key as when it was disabled",
        3 => "would leave no slot in use",
        4 => "invalid key",
        5 => "not in use",
        6 => "couldn't store it",
        7 => "out of memory",
        _ => "unknown answer",
    }
}

/// Carries out what a node's firmware update asks: sends its messages and
/// notes its progress. Drops the update once it has ended.
pub(crate) fn apply_update(
    node: &str,
    update: &mut Option<Updater>,
    actions: Vec<ota::Action>,
    outputs: &Sender<Message>,
    shared: &Shared,
) {
    for action in actions {
        match action {
            ota::Action::Send(message) => {
                let _ = outputs.send(message);
            }
            ota::Action::Waiting(free) => info!(
                "node {node}: too short of memory to check the update (largest free block \
                 {free} bytes); asking again"
            ),
            ota::Action::Progress(sent) => shared.model().update_progress(node, sent),
            ota::Action::Verifying => {
                info!("node {node}: firmware sent; the node is checking it");
                shared.model().update_phase(node, UpdatePhase::Verifying);
            }
            ota::Action::Restarting => {
                info!("node {node}: firmware checked; the node is restarting into it");
                shared
                    .model()
                    .update_phase(node, UpdatePhase::Restarting(Instant::now()));
            }
            ota::Action::Failed(why) => {
                warn!("node {node}: firmware update failed: {why}");
                shared.model().update_failed(node, &why);
            }
        }
    }
    if update.as_ref().is_some_and(Updater::finished) {
        *update = None;
    }
}
