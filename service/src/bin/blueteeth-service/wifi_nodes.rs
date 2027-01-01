//! Nodes and other servers that connect over the network
//! (protocol/tunnel.md §8): the listener and its sessions.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use blueteeth::computers;
use blueteeth::server::Server;
use blueteeth::tunnel::link;
use blueteeth::tunnel::net::{self, Incoming, Listener};
use blueteeth::web::model::Link;
use log::{debug, error, info, warn};

use crate::active::{claim, is_active, ActiveNodes};
use crate::options::Options;
use crate::session::run_fenced;

/// The Wi-Fi listener as last set up from the settings.
#[derive(Default)]
pub(crate) struct WifiListening {
    /// What it was set up for: listening, the port, discovery beacons, and
    /// Wi-Fi nodes (rather than only computers).
    wanted: Option<(bool, u16, bool, bool)>,
    /// It couldn't listen: it's tried again each time.
    failed: bool,
    listener: Option<Listener>,
    /// The discovery beacon thread (protocol §18), while it runs.
    beacon: Option<(Arc<AtomicBool>, std::thread::JoinHandle<()>)>,
}

impl WifiListening {
    /// Whether there's something to do for `wanted`: it's new, or it failed.
    fn due(&self, wanted: (bool, u16, bool, bool)) -> bool {
        self.failed || self.wanted != Some(wanted)
    }

    fn stop_beacon(&mut self) {
        if let Some((stop, handle)) = self.beacon.take() {
            stop.store(true, Ordering::Relaxed);
            if handle.join().is_err() {
                warn!("discovery: the beacon thread panicked");
            }
        }
    }
}

/// A node connecting over Wi-Fi, its hello read and key found: let it in
/// unless it's already connected, and run it like a node on USB.
pub(crate) fn run_wifi_node(
    incoming: Incoming,
    server: &Server,
    options: &Options,
    active: &ActiveNodes,
) {
    let serial = incoming.serial().to_owned();
    let peer = incoming.peer();
    // A main computer using this one connects as a node with its id.
    let computer = computers::is_computer_id(&serial);
    if computer && !options.shared.computers().is_used_by(&serial) {
        net::warn_refused(
            peer.ip(),
            &format!("computer {serial} at {peer}: not one using this PC; refused"),
        );
        return;
    }
    if !computer && !options.shared.config().settings.network.wifi_nodes {
        net::warn_refused(
            peer.ip(),
            &format!("node {serial}: Wi-Fi nodes are off; refusing its connection from {peer}"),
        );
        return;
    }
    if !computer && options.shared.node_calls(&serial) {
        // It calls the last address until it hears another server's beacon,
        // and listens for one only after 10 s without a link: taken back for
        // a moment each time, it would never leave.
        debug!("node {serial}: another server takes it; not taken back");
        return;
    }
    let link = if computer { Link::Computer } else { Link::Wifi };
    if is_active(active, &serial) {
        net::warn_refused(
            peer.ip(),
            &format!("node {serial}: already connected; refusing its Wi-Fi connection from {peer}"),
        );
        return;
    }
    // Anyone can send a hello with a real node's serial: the connection is
    // only taken as that node, and the node only marked found, once it has
    // answered the fence over the sealed link, which needs the node's key.
    // Until then it can't keep the real node out.
    let (mut reader, mut writer) = match incoming.accept() {
        Ok(tunnel) => tunnel,
        Err(e) => {
            net::warn_refused(
                peer.ip(),
                &format!("node {serial}: Wi-Fi connection from {peer} failed: {e}"),
            );
            return;
        }
    };
    let stats = match link::fence(&mut reader, &mut writer) {
        Ok(stats) => stats,
        Err(e) => {
            net::warn_refused(
                peer.ip(),
                &format!(
                    "node {serial}: Wi-Fi connection from {peer} didn't prove its key ({e}); closed"
                ),
            );
            return;
        }
    };
    if computer {
        // Clusters: link back to it, or follow it to a new address. Only now
        // that it has proven its key: anyone can send a hello with its id,
        // and would have this one call them, and keep their address.
        options.shared.computers().note_incoming(&serial, peer.ip());
    }
    let Some(claimed) = claim(active, &serial, link) else {
        warn!("node {serial}: already connected; refusing its Wi-Fi connection from {peer}");
        return;
    };
    info!("node {serial}: connected over Wi-Fi from {peer}");
    options.shared.model().node_found(&serial, link);
    options
        .shared
        .model()
        .node_via(&serial, "wifi", Some(&peer.to_string()));
    let result = run_fenced(
        &serial,
        (reader, writer),
        stats,
        server,
        options,
        &claimed.stop,
    );
    options.shared.model().node_stopped(&serial);
    match result {
        Ok(()) => info!("node {serial}: Wi-Fi link closed"),
        Err(e) => warn!("node {serial}: Wi-Fi link closed: {e}"),
    }
    drop(claimed);
}

/// Starts, stops or moves the Wi-Fi listener to match the settings. When
/// Wi-Fi nodes are turned off, nodes on Wi-Fi are disconnected too.
pub(crate) fn update_wifi_listener(
    listening: &mut WifiListening,
    server: &Server,
    options: &Options,
    active: &ActiveNodes,
) {
    let network = options.shared.config().settings.network.clone();
    // Computers need the listener too: to join this one, and for the mains
    // using it (protocol/tunnel.md §19).
    let for_computers = options.shared.computers().wants_listener();
    let listen = network.wifi_nodes || for_computers;
    let beacons = network.wifi_nodes && network.discovery == "mdns";
    let wanted = (listen, network.port, beacons, network.wifi_nodes);
    // Said once, not at every try.
    let said = listening.failed && listening.wanted == Some(wanted);
    if !listening.due(wanted) {
        return;
    }
    let nodes_were_on = listening.wanted.is_some_and(|(_, _, _, nodes)| nodes);
    listening.wanted = Some(wanted);
    listening.failed = false;
    listening.listener = None; // stops the old one
    listening.stop_beacon();
    if nodes_were_on && !network.wifi_nodes {
        info!("Wi-Fi nodes off: nodes on Wi-Fi are disconnected");
        if let Ok(running) = active.lock() {
            for node in running.values().filter(|n| n.link == Link::Wifi) {
                node.stop.store(true, Ordering::Relaxed);
            }
        }
    }
    if !listen {
        if nodes_were_on {
            info!("not listening on the network");
        }
        return;
    }
    let Some(keys) = options.keys.clone() else {
        warn!("no place for node and computer keys; not listening on the network");
        return;
    };
    let (server, handler_options, active) = (server.clone(), options.clone(), active.clone());
    let handler = Arc::new(move |incoming: Incoming| {
        run_wifi_node(incoming, &server, &handler_options, &active);
    });
    let address = SocketAddr::from((Ipv4Addr::UNSPECIFIED, network.port));
    let keys_for_beacon = keys.clone();
    let hub = options.shared.computers().clone();
    let join: net::JoinHandler = Arc::new(move |stream, peer| hub.serve_join(stream, peer));
    let shared = options.shared.clone();
    let admits: net::Admits = Arc::new(move |ip, caller| shared.admits_link(ip, caller));
    match Listener::start_with_join(address, keys, handler, Some(join), admits) {
        Ok(listener) => {
            info!(
                "{}: listening on {} (keys in {})",
                if network.wifi_nodes {
                    "Wi-Fi nodes on"
                } else {
                    "for other Blueteeth computers only"
                },
                listener.local_addr(),
                options
                    .keys
                    .as_ref()
                    .map_or_else(String::new, |k| k.dir().display().to_string())
            );
            listening.listener = Some(listener);
            if beacons {
                let stop = Arc::new(AtomicBool::new(false));
                let store = keys_for_beacon;
                let shared = options.shared.clone();
                match blueteeth::discovery::Beaconer::spawn(
                    stop.clone(),
                    // Clusters: no beacons for a node going to its home server.
                    move || {
                        let mut keys = blueteeth::discovery::store_beacon_keys(&store);
                        keys.retain(|key| !shared.node_goes_home(key.serial()));
                        keys
                    },
                    network.port,
                ) {
                    Ok(handle) => {
                        info!("discovery: sending signed beacons so nodes can find this PC");
                        listening.beacon = Some((stop, handle));
                    }
                    Err(e) => warn!("discovery: can't start the beacon: {e}"),
                }
            }
        }
        Err(e) => {
            listening.failed = true;
            if !said {
                error!(
                    "can't listen on port {} for nodes and computers: {e}; trying again until it's free, or change network.port",
                    network.port
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listener_that_failed_is_tried_again() {
        let wanted = (true, 7000, true, true);
        let mut listening = WifiListening::default();
        assert!(listening.due(wanted));
        listening.wanted = Some(wanted);
        assert!(!listening.due(wanted));
        assert!(listening.due((true, 7001, true, true)));
        listening.failed = true;
        assert!(listening.due(wanted));
    }
}
