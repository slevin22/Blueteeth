//! The Blueteeth service (plan §5). Its modules: `session` is the place to start.
//!
//! Watches USB for nodes. For each node it opens the tunnel, and for each
//! Bluetooth device the node announces it exports a passthrough USB HID
//! device on the local USB/IP server and attaches it with usbip-win2, so the
//! device appears in Windows as if plugged in. Input reports flow node →
//! virtual device; output reports (LEDs, rumble) flow back. When a device or
//! node goes away, its virtual devices are removed (unplugged).
//!
//! `blueteeth-service --make-signing-key [PUBLIC_KEY_COPY]` makes this PC's
//! firmware signing key if there's none (never replacing one), and copies
//! its public key to `PUBLIC_KEY_COPY`, by default the
//! `firmware/signing/firmware-signing.pub` of the checkout it's run in
//! (docs/ota.md §9). The service makes its own key for its nodes' key slots at
//! start-up; this one also signs releases.
//!
//! Usage: `blueteeth-service [--no-attach] [--stats]`. `--no-attach` exports
//! devices without attaching them, for attaching by hand or from another
//! computer. On Linux, devices are attached through the packages' systemd
//! helper unit instead of usbip-win2 (`blueteeth::linux_attach`).
//! `--stats` prints each device's report latency every 10 s (M3b): from the
//! report's arrival over Bluetooth to the service, and on to the USB/IP
//! client. Set `RUST_LOG=debug` for more detail.
//!
//! It also serves the Blueteeth window (docs/gui-plan.md) on
//! `127.0.0.1:47800`: the page, live state, the log and the settings file,
//! which add to the command line's choices when a device connects.
//!
//! With `network.wifi_nodes` on, nodes can also connect over Wi-Fi
//! (protocol/tunnel.md §8): the service listens on `0.0.0.0:<network.port>`
//! (checked every 2 s, so turning it on or off takes effect at once), and
//! gives each node on USB with firmware 0.8.1 or later its key and the
//! service's address (`NET_SETUP`). A node on Wi-Fi runs exactly as on USB.
//! USB always wins: a Wi-Fi connection from a node already connected is
//! refused, and a node found on USB while on Wi-Fi has its Wi-Fi link closed.
//!
//! Nodes on firmware 0.10 or later also pair from the window, keep their
//! bonds in step with the master copy in the secrets folder, and take
//! settings (protocol/tunnel.md §12-13, `blueteeth::web::pairing`). From
//! 0.10.1 they also get the shared Bluetooth identity, kept beside the
//! bonds (§15, `blueteeth::web::identity`). From 0.11 the service chooses
//! which node connects each LE device, by signal (§14, `blueteeth::web::rooms`).
//!
//! A device handed off between nodes, or whose link is lost, keeps its
//! virtual device for the grace period (`roaming.grace_s`, `blueteeth::grace`):
//! if it connects again on any node within it, the same virtual device
//! carries on and Windows sees no unplug.
//!
//! The window's "Reconnect" unplugs a device's virtual device and plugs a
//! freshly built one in, with Bluetooth left connected; a change to how a
//! connected device is presented (or its Joy-Con mode) does the same at
//! once. "Reconnect Bluetooth" has the node drop the link (firmware 0.11.1,
//! `DEV_DROP`), and the disconnect that follows gets the grace period
//! (`blueteeth::web::reconnect`).
//!
//! Each gamepad gets a player slot (`blueteeth::players`, kept in the window's
//! model). When a device's slot is given or changes, its node's thread
//! shows it on the device's own lights where the presentation has them
//! (`Converter::show_player`). Virtual devices are attached a moment after
//! they're exported, several at once in slot order, so XInput's numbers
//! usually follow the slots.
//!
//! Several Blueteeth computers (`blueteeth::computers`, docs/multi-computer.md):
//! a device whose `computer` setting (or `computers.default`) names a
//! computer joined to this one isn't presented here: its node's thread
//! routes it there ([`Routing`]), and moves it when the setting or the
//! link changes. A main computer using this one connects as a node with
//! its `RC…` id (`Link::Computer`): its devices are presented here like
//! any node's, but it gets no node actions (no bonds, identity, rooms or
//! updates), and with Wi-Fi nodes off the listener runs only for joining
//! and for mains.

#![forbid(unsafe_code)]

mod active;
mod adapters;
mod attach;
mod grace;
mod guest_pads;
mod latency;
mod node_setup;
mod options;
mod players;
mod presenting;
mod quick;
mod routing;
mod session;
mod signing_key;
mod usb_nodes;
mod wifi_nodes;
mod window;

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests;

use std::error::Error;
use std::net::{Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use blueteeth::server::Server;
use blueteeth::signing;
use blueteeth::tunnel::bonds::BOND_FILE;
use blueteeth::tunnel::identity::IDENTITY_FILE;
use blueteeth::web::guests::Guests;
use blueteeth::web::logs::{Capture, LogRing};
use blueteeth::web::settings;
use blueteeth::web::Shared;
use blueteeth::wifi_scan::SystemScans;
use log::{error, info, warn};

use crate::active::{wire_node_stopper, ActiveNodes};
use crate::adapters::start_adapter_nodes;
use crate::attach::{run_attacher, run_unplugger, USBIP_PORT};
use crate::grace::reap_grace;
use crate::latency::{host_us, watch_stutters};
use crate::options::{load_settings, parse_options};
use crate::signing_key::{ensure_signing_key, make_signing_key, sign_release_manifest};
use crate::usb_nodes::{start_new_nodes, start_serial_nodes};
use crate::wifi_nodes::{update_wifi_listener, WifiListening};
use crate::window::start_window;

/// How often USB is checked for newly plugged-in nodes.
const NODE_SCAN_INTERVAL: Duration = Duration::from_secs(2);

/// How long the service waits, as it stops, for virtual devices already being
/// removed.
const UNPLUG_AT_END: Duration = Duration::from_secs(3);

fn main() -> Result<(), Box<dyn Error>> {
    let first = std::env::args().nth(1);
    // As the Windows service, before any path that depends on it is read.
    if first.as_deref() == Some("--service") {
        blueteeth::winservice::mark_as_service();
    }
    let logs = Arc::new(LogRing::default());
    Capture::install(logs.clone())?;
    match first.as_deref() {
        Some("--install-service") => {
            let start = match std::env::args().nth(2).as_deref() {
                None => true,
                Some("--leave-stopped") => false,
                Some(_) => {
                    return Err(
                        "usage: blueteeth-service --install-service [--leave-stopped]".into(),
                    )
                }
            };
            let exe = std::env::current_exe()?;
            blueteeth::winservice::install(&exe, start)?;
            info!("the Blueteeth service is installed");
            return Ok(());
        }
        Some("--uninstall-service") => {
            blueteeth::winservice::uninstall()?;
            info!("the Blueteeth service is removed");
            return Ok(());
        }
        // Run by the uninstaller, after that.
        #[cfg(windows)]
        Some("--give-back-adapters") => {
            blueteeth::web::adapters::give_all_back();
            return Ok(());
        }
        // Run by the setup, as administrator or SYSTEM, before the service
        // first starts. Moves nothing from folders of before the rename, as
        // below: they are, or could be, made by somebody without the rights
        // it has here. Exit code 3: a data folder that wasn't
        // administrators' was moved aside (packaging/windows/blueteeth.iss).
        Some("--prepare-install") => {
            let role = match std::env::args().nth(2).as_deref() {
                Some("server") => blueteeth::role::Role::Server,
                Some("client") => blueteeth::role::Role::Client,
                _ => return Err("usage: blueteeth-service --prepare-install server|client".into()),
            };
            let moved = blueteeth::private_files::prepare_for_service()
                .map_err(|e| format!("can't make the data folder ready: {e}"))?;
            blueteeth::role::set(role)?;
            std::process::exit(if moved { 3 } else { 0 });
        }
        // Run as root by blueteeth-upgrade.service: before anything else is
        // read (docs/packaging.md).
        #[cfg(target_os = "linux")]
        Some("--install-upgrade") => {
            if std::env::args().len() != 2 {
                return Err("usage: blueteeth-service --install-upgrade".into());
            }
            return blueteeth::upgrade::install::run().map_err(Into::into);
        }
        // For dev builds: of no server's data folder, so no administrator
        // is needed (docs/releases.md).
        Some("--make-dev-key") => {
            let path = std::env::args().nth(2).map(std::path::PathBuf::from);
            let path = path.ok_or("usage: blueteeth-service --make-dev-key FILE")?;
            let created = signing::create_dev(&path)?;
            let what = if created.made {
                "Made"
            } else {
                "Already there:"
            };
            println!("{what} {}", path.display());
            println!("{}", blueteeth::hex::encode(&created.public));
            return Ok(());
        }
        Some("--sign-dev-manifest") => {
            let all: Vec<String> = std::env::args().skip(2).collect();
            return match all.as_slice() {
                [key, file, installers @ ..] => {
                    let key = Some(std::path::Path::new(key));
                    sign_release_manifest(std::path::Path::new(file), installers, key)
                }
                _ => Err(
                    "usage: blueteeth-service --sign-dev-manifest KEY FILE [INSTALLER...]".into(),
                ),
            };
        }
        _ => {}
    }
    // Before anything in the data folders is read or written: folders from
    // before the rename to Blueteeth move to their new names (docs/rename.md).
    blueteeth::migrate::run_default()?;
    let all: Vec<String> = std::env::args().skip(1).collect();
    if all.first().map(String::as_str) == Some("--sign-release-manifest") {
        return match all.as_slice() {
            [_, file, installers @ ..] => {
                sign_release_manifest(std::path::Path::new(file), installers, None)
            }
            _ => Err("usage: blueteeth-service --sign-release-manifest FILE [INSTALLER...]".into()),
        };
    }
    if all.first().map(String::as_str) == Some("--set-role") {
        // As the setup's Server/Client choice (docs/clustering.md, Clients).
        let role = match all.get(1).map(String::as_str) {
            Some("server") if all.len() == 2 => blueteeth::role::Role::Server,
            Some("client") if all.len() == 2 => blueteeth::role::Role::Client,
            _ => return Err("usage: blueteeth-service --set-role server|client".into()),
        };
        let file = blueteeth::role::set(role)?;
        println!(
            "This PC is a Blueteeth {} ({})",
            role.word(),
            file.display()
        );
        return Ok(());
    }
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--make-signing-key") {
        let copy = args.next().map(PathBuf::from);
        if args.next().is_some() {
            return Err("usage: blueteeth-service --make-signing-key [PUBLIC_KEY_COPY]".into());
        }
        return make_signing_key(copy);
    }
    if blueteeth::winservice::as_service() {
        return blueteeth::winservice::run(Box::new(move || {
            serve(logs.clone()).map_err(|e| e.to_string())
        }))
        .map_err(Into::into);
    }
    serve(logs)
}

/// The service itself: until Windows asks the service to stop
/// ([`blueteeth::winservice::stopping`]), or for ever when run as a
/// program.
pub(crate) fn serve(logs: Arc<LogRing>) -> Result<(), Box<dyn Error>> {
    // Before anything in the data folder is read or written.
    blueteeth::private_files::protect_data_folder();
    let (config, config_path) = load_settings(settings::default_path());
    let shared = Arc::new(Shared::new(config, config_path, logs));
    let options = parse_options(shared.clone())?;
    shared.load_bonds(options.keys.as_ref().map(|k| k.dir().join(BOND_FILE)));
    shared.load_identity(options.keys.as_ref().map(|k| k.dir().join(IDENTITY_FILE)));
    shared.start_computers(options.keys.clone());
    shared.start_sharing(
        options.keys.as_ref().map(|keys| keys.dir().to_path_buf()),
        signing::default_dir(),
    );
    shared.approve_known();
    ensure_signing_key(&shared);
    host_us(); // starts the clock

    // Loopback only: USB/IP has no authentication. Before the window: a second
    // copy ends here, and leaves the first one's window token alone.
    let usbip_port = shared.config().settings.advanced.usbip_port;
    USBIP_PORT.store(usbip_port, Ordering::Relaxed);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, usbip_port)).map_err(|e| {
        format!(
            "can't open the USB/IP server on 127.0.0.1:{usbip_port}: {e}; change \
             advanced.usbip_port in config.toml"
        )
    })?;
    start_window(&shared);
    blueteeth::mqtt::start(shared.clone());
    if let Err(e) = blueteeth::wifi_quiet::supervise(shared.clone()) {
        warn!("can't follow who plays, for the Wi-Fi option: {e}");
    }

    let server = Server::new();
    let serving = server.clone();
    thread::spawn(move || {
        if let Err(e) = serving.serve(&listener) {
            error!("USB/IP server stopped: {e}");
            std::process::exit(1);
        }
    });

    let reaping = (server.clone(), options.clone());
    thread::spawn(move || reap_grace(&reaping.0, &reaping.1));
    let watching = shared.clone();
    thread::spawn(move || watch_stutters(&watching, &SystemScans));
    let attaching = (server.clone(), options.attach.clone(), shared.clone());
    thread::spawn(move || run_attacher(&attaching.0, &attaching.1, &attaching.2));
    let unplugging = (server.clone(), options.attach.clone());
    thread::spawn(move || run_unplugger(&unplugging.0, &unplugging.1));
    Shared::start_rooms(&shared);
    shared.take_quick_requests();
    shared.take_sent_keys();
    shared.take_popups();
    shared.start_window_files();
    Shared::start_automations(&shared);
    Shared::start_batteries(&shared);

    Guests::start(
        shared.guests(),
        Box::new(guest_pads::GuestPads::new(&server, &options)),
    );

    options.attach.clear_leftovers();
    info!("Blueteeth service running; waiting for nodes");
    let active = ActiveNodes::default();
    wire_node_stopper(&shared, &active);
    let mut listening = WifiListening::default();
    start_adapter_nodes(&server, &options, &active);
    let started = Instant::now();
    let mut rooms_made = blueteeth::role::is_client(); // the servers' to make
    while !blueteeth::winservice::stopping() {
        update_wifi_listener(&mut listening, &server, &options, &active);
        start_new_nodes(&server, &options, &active);
        start_serial_nodes(&server, &options, &active);
        rooms_made = rooms_made || shared.make_rooms(started.elapsed());
        blueteeth::winservice::pause(NODE_SCAN_INTERVAL);
    }
    info!("Blueteeth service stopping");
    // What the Test page borrowed: the next start knows nothing of it.
    shared.end_loans(None);
    shared.end_node_loans();
    if !options.attach.plugs.wait_unplugged(UNPLUG_AT_END) {
        // The next start clears what is left (`Attach::clear_leftovers`).
        warn!("some virtual devices are still being unplugged");
    }
    Ok(())
}
