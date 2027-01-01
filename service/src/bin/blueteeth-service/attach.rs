//! Attaching virtual devices to this computer with usbip, a moment after
//! they're exported and in slot order, and removing them again.

use std::collections::HashMap;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use blueteeth::extra_keys;
use blueteeth::hex::{address_text as address, encode as hex};
use blueteeth::linux_attach;
use blueteeth::plugging::{AfterFailure, Plugs};
use blueteeth::profile::{self, Choices, Converter};
use blueteeth::server::{DeviceHandle, Server};
use blueteeth::touch_mouse::{self, TouchMouse};
use blueteeth::tunnel::message::{DevConnected, Message};
use blueteeth::web::Shared;
use log::{debug, error, info, warn};

/// How often virtual devices waiting to be attached are checked.
const ATTACH_CHECK: Duration = Duration::from_millis(50);
/// How often it's checked whether keys from other devices are to come here.
const KEYS_CHECK: Duration = Duration::from_secs(2);

/// usbip-win2's USB/IP port unless told otherwise.
const DEFAULT_USBIP_PORT: u16 = 3240;

/// The USB/IP server's port (`advanced.usbip_port`, set at start).
pub(crate) static USBIP_PORT: AtomicU16 = AtomicU16::new(DEFAULT_USBIP_PORT);

/// A `usbip` command for this service's USB/IP server: with `--tcp-port`
/// when it isn't on the default port.
fn usbip_command(usbip: &Path) -> Command {
    let mut command = Command::new(usbip);
    let port = USBIP_PORT.load(Ordering::Relaxed);
    if port != DEFAULT_USBIP_PORT {
        command.args(["--tcp-port", &port.to_string()]);
    }
    command
}

/// What the service does once a device is exported.
#[derive(Clone)]
pub(crate) struct Attach {
    /// The usbip tool to run, or `None` with `--no-attach`.
    pub(crate) usbip: Option<PathBuf>,
    /// Attach through the systemd helper unit (Linux), not `usbip`.
    pub(crate) helper: bool,
    /// usbip-win2's port for each attached bus ID, for detaching.
    pub(crate) ports: Arc<Mutex<HashMap<String, u8>>>,
    /// Virtual devices waiting to be attached ([`run_attacher`]) or removed
    /// ([`run_unplugger`]).
    pub(crate) plugs: Arc<Plugs<Unplug>>,
    /// The mouse that controllers' touchpads are.
    pub(crate) mouse: Arc<TouchMouse>,
}

/// A virtual device to remove, and whose it was.
pub(crate) struct Unplug {
    node: String,
    dev: u8,
    handle: DeviceHandle,
}

impl Attach {
    /// Attaches `busid` shortly, on [`run_attacher`]'s thread: usbip
    /// connects back to our server, so this must not run on a thread the
    /// server needs.
    pub(crate) fn start(&self, busid: &str) {
        if self.usbip.is_none() {
            let port = USBIP_PORT.load(Ordering::Relaxed);
            let tcp = if port == DEFAULT_USBIP_PORT {
                String::new()
            } else {
                format!("--tcp-port {port} ")
            };
            info!("{busid}: exported; attach with: usbip {tcp}attach -r 127.0.0.1 -b {busid}");
            return;
        }
        self.plugs.plug(busid, Instant::now());
    }

    /// Attaches `busid` to Windows now, waiting for usbip to finish. Only
    /// then is its port known, so one removed meanwhile is detached here.
    fn attach_now(&self, busid: &str) {
        let Some(usbip) = &self.usbip else {
            return;
        };
        if self.helper {
            let result = linux_attach::attach(USBIP_PORT.load(Ordering::Relaxed), busid);
            match &result {
                Ok(()) => info!("{busid}: attached"),
                Err(e) => warn!("{busid}: attach failed: {e}"),
            }
            self.after_attach(busid, result.is_ok());
            return;
        }
        // --once: one try (`Plugs` asks for the next).
        // --terse: print just the port, needed to detach.
        let result = usbip_command(usbip)
            .args([
                "attach",
                "-r",
                "127.0.0.1",
                "-b",
                busid,
                "--once",
                "--terse",
            ])
            .output();
        let attached = matches!(&result, Ok(output) if output.status.success());
        match result {
            Ok(output) if output.status.success() => {
                let text = String::from_utf8_lossy(&output.stdout);
                match text.trim().parse::<u8>() {
                    Ok(port) => {
                        info!("{busid}: attached to Windows on port {port}");
                        if let Ok(mut ports) = self.ports.lock() {
                            ports.insert(busid.to_owned(), port);
                        }
                    }
                    Err(_) => warn!("{busid}: attached, but no port in {:?}", text.trim()),
                }
            }
            Ok(output) => warn!(
                "{busid}: usbip attach failed ({}): {} {}",
                output.status,
                String::from_utf8_lossy(&output.stdout).trim(),
                String::from_utf8_lossy(&output.stderr).trim()
            ),
            Err(e) => warn!("{busid}: can't run {}: {e}", usbip.display()),
        }
        self.after_attach(busid, attached);
    }

    /// An attach has ended, well or not: a device removed meanwhile is
    /// detached, and one that failed is tried again later.
    fn after_attach(&self, busid: &str, attached: bool) {
        let removed = if attached {
            self.plugs.attach_ended()
        } else {
            match self.plugs.attach_failed(Instant::now()) {
                AfterFailure::Detach => true,
                AfterFailure::Retry(wait) => {
                    info!("{busid}: trying again in {} s", wait.as_secs());
                    false
                }
                AfterFailure::GiveUp => {
                    warn!("{busid}: not attached after several tries; given up");
                    false
                }
            }
        };
        if removed {
            info!("{busid}: removed while it was being attached; detaching it");
            self.detach(busid);
        }
    }
}

/// Attaches exported virtual devices to Windows, one at a time: those
/// exported around the same time (service start, a node coming up) wait a
/// moment together and go in player slot order, so XInput, which numbers
/// controllers as they arrive, usually agrees (`blueteeth::players`). One
/// removed is out of Windows before the next goes in (`blueteeth::plugging`).
/// Runs for the life of the service.
pub(crate) fn run_attacher(server: &Server, attach: &Attach, shared: &Shared) {
    let mut keys_at = Instant::now();
    loop {
        thread::sleep(ATTACH_CHECK);
        let now = Instant::now();
        shared.sent_keys_tick(now);
        if now >= keys_at {
            keys_at = now + KEYS_CHECK;
            let (keys, wanted) = shared.extra_keys();
            if let Some(handle) = keys.keep(wanted, || plug_keys(server, attach)) {
                info!("keys from other devices: none come here any more; removing the keyboard");
                let gone = Unplug {
                    node: "keys".to_owned(),
                    dev: 0,
                    handle: handle.clone(),
                };
                attach.plugs.unplug(handle.busid(), gone);
            }
        }
        while let Some(busid) = attach
            .plugs
            .next_attach(Instant::now(), |busid| shared.player_slot_of_busid(busid))
        {
            attach.attach_now(&busid);
        }
        if let Some(handle) = attach.mouse.tidy(Instant::now()) {
            info!("no controller's touchpad is a mouse any more; removing it");
            let gone = Unplug {
                node: "touchpad".to_owned(),
                dev: 0,
                handle: handle.clone(),
            };
            attach.plugs.unplug(handle.busid(), gone);
        }
    }
}

/// Exports the mouse that controllers' touchpads are, and attaches it.
pub(crate) fn plug_mouse(server: &Server, attach: &Attach) -> Option<DeviceHandle> {
    let device = touch_mouse::build().map_err(|e| e.to_string());
    match device.and_then(|d| server.add_device(d).map_err(|e| e.to_string())) {
        Ok(handle) => {
            info!("a controller's touchpad is a mouse, as {}", handle.busid());
            attach.start(handle.busid());
            Some(handle)
        }
        Err(e) => {
            error!("a controller's touchpad can't be a mouse: {e}");
            None
        }
    }
}

/// Exports the keyboard that other devices press keys on, and attaches it.
fn plug_keys(server: &Server, attach: &Attach) -> Option<DeviceHandle> {
    let device = extra_keys::build().map_err(|e| e.to_string());
    match device.and_then(|d| server.add_device(d).map_err(|e| e.to_string())) {
        Ok(handle) => {
            info!("keys from other devices: a keyboard, as {}", handle.busid());
            attach.start(handle.busid());
            Some(handle)
        }
        Err(e) => {
            error!("keys from other devices: no keyboard: {e}");
            None
        }
    }
}

/// Removes virtual devices, one at a time: each is detached from Windows,
/// then dropped by the server ([`Attach::detach`] says why in that order).
/// Runs for the life of the service.
pub(crate) fn run_unplugger(server: &Server, attach: &Attach) {
    loop {
        let gone = attach.plugs.next_unplug();
        attach.detach(gone.handle.busid());
        drop_device(server, &gone.node, gone.dev, &gone.handle);
        attach.plugs.unplugged();
    }
}

impl Attach {
    /// Unplugs `busid` from Windows. usbip-win2 treats a closed connection as
    /// a dropout and keeps the port, retrying; while it does, Windows still
    /// has the old device, and the same device coming back (same serial) can
    /// be ignored. So the port is detached, and any retrying stopped, before
    /// the server drops the device.
    fn detach(&self, busid: &str) {
        let Some(usbip) = &self.usbip else {
            return;
        };
        if self.helper {
            if let Err(e) = linux_attach::detach(USBIP_PORT.load(Ordering::Relaxed), busid) {
                warn!("{busid}: detach failed: {e}");
            }
            return;
        }
        let port = self
            .ports
            .lock()
            .ok()
            .and_then(|mut ports| ports.remove(busid));
        if let Some(port) = port {
            let result = usbip_command(usbip)
                .args(["detach", "-p", &port.to_string()])
                .output();
            match result {
                Ok(output) if output.status.success() => debug!("{busid}: port {port} detached"),
                Ok(output) => warn!(
                    "{busid}: usbip detach -p {port} failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
                Err(e) => warn!("can't run {}: {e}", usbip.display()),
            }
        }
        let _ = usbip_command(usbip)
            .args(["attach", "-r", "127.0.0.1", "-b", busid, "--stop"])
            .output();
    }

    /// Stops attach attempts left over from an earlier run, whose bus IDs
    /// may now belong to other devices.
    pub(crate) fn clear_leftovers(&self) {
        let Some(usbip) = &self.usbip else {
            return;
        };
        if self.helper {
            match linux_attach::stop_all() {
                Ok(()) => debug!("old attaches stopped"),
                Err(e) => debug!("stopping old attaches: {e}"),
            }
            return;
        }
        match usbip_command(usbip).args(["attach", "--stop-all"]).output() {
            Ok(output) if output.status.success() => debug!("old usbip attach attempts stopped"),
            Ok(output) => debug!(
                "usbip attach --stop-all: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
            Err(e) => warn!("can't run {}: {e}", usbip.display()),
        }
    }
}

/// Exports and attaches one announced device.
pub(crate) fn add_device(
    label: &str,
    server: &Server,
    attach: &Attach,
    node: &str,
    dev: &DevConnected,
    outputs: Sender<Message>,
    choices: &Choices,
) -> Result<(DeviceHandle, Converter), Box<dyn Error>> {
    let presented = profile::build(dev, outputs, choices)?;
    let handle = server.add_device(presented.device)?;
    info!(
        "node {node} dev {}: {} \"{}\" ({:04x}:{:04x}, {} byte descriptor) exported as {} ({})",
        dev.dev,
        address(&dev.address),
        label,
        dev.vendor_id,
        dev.product_id,
        dev.descriptor.len(),
        handle.busid(),
        presented.converter.family()
    );
    debug!(
        "node {node} dev {}: report descriptor {}",
        dev.dev,
        hex(&dev.descriptor)
    );
    let sound = matches!(presented.converter, Converter::Sound(_));
    if sound && attach.usbip.is_some() && !blueteeth::attach_driver::carries_sound() {
        warn!(
            "node {node} dev {}: no sound: this PC's usbip-win2 is older than 0.9.8; \
             Blueteeth's installer updates it",
            dev.dev
        );
    } else if choices.on_computer() || sound {
        // On a console or a TV box it stays unplugged here: only its controls are read.
        attach.start(handle.busid());
    }
    Ok((handle, presented.converter))
}

/// Has a virtual device removed. That waits for another program, so it's done
/// on [`run_unplugger`]'s thread, never this one: a node's thread carries the
/// reports of its other devices.
pub(crate) fn remove_device(
    server: &Server,
    attach: &Attach,
    node: &str,
    dev: u8,
    handle: &DeviceHandle,
) {
    info!("node {node} dev {dev}: removing {}", handle.busid());
    if attach.usbip.is_none() {
        drop_device(server, node, dev, handle); // never attached from here
        return;
    }
    let gone = Unplug {
        node: node.to_owned(),
        dev,
        handle: handle.clone(),
    };
    attach.plugs.unplug(handle.busid(), gone);
}

/// The server stops exporting a device.
fn drop_device(server: &Server, node: &str, dev: u8, handle: &DeviceHandle) {
    if let Err(e) = server.remove_device(handle) {
        error!("node {node} dev {dev}: remove failed: {e}");
    }
}
