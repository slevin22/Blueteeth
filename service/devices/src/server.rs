//! A USB/IP server that exports virtual devices to a client on the same
//! machine: usbip-win2 on Windows, or `usbip attach` with `vhci-hcd` on Linux.
//!
//! Devices can be added and removed while the server runs (Bluetooth devices
//! come and go). Removing a device closes its client's connection, which the
//! client sees as the device being unplugged.
//!
//! One thread per connection. A client opens a connection per operation:
//! `OP_REQ_DEVLIST` connections close after the reply; an `OP_REQ_IMPORT`
//! connection then carries that device's URB traffic until it detaches.
//!
//! Sound is the exception to replying at once: its transfers end when it
//! would have been played, which a second thread of its connection waits for.
//!
//! Replies are written while the device is locked, so a reply produced by an
//! incoming URB and one produced by a new input report can never interleave
//! on the socket, and URB completions keep their order.

// =============================================================================
// Imports
// =============================================================================

use std::io;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use log::{debug, info, warn};
use thiserror::Error;

use crate::console::ConsoleOutput;
use crate::device::VirtualDevice;
use crate::host_player::HostPlayer;
use crate::usbip::{self, code, Command, OpRequest, UsbipError};

// =============================================================================
// Constants
// =============================================================================

/// Address the server listens on. Loopback only: USB/IP has no
/// authentication, so it must never be reachable from the network.
pub const DEFAULT_ADDRESS: &str = "127.0.0.1:3240";

/// Bus number reported for every exported device. Real USB/IP servers report
/// the host's bus; ours is virtual, so any constant works.
const VIRTUAL_BUS: u32 = 1;

// =============================================================================
// Types
// =============================================================================

/// Errors from the server.
#[derive(Debug, Error)]
pub enum ServerError {
    /// Socket setup or accept failed.
    #[error("server socket error")]
    Io(#[from] io::Error),

    /// A client sent something we could not decode, or the stream broke.
    #[error("USB/IP protocol error")]
    Protocol(#[from] UsbipError),

    /// Another thread panicked while holding a device's lock.
    #[error("device state lock was poisoned by a panic")]
    LockPoisoned,
}

/// A device and the client currently attached to it, if any.
struct DeviceSlot {
    device: VirtualDevice,
    client: Option<TcpStream>,
    /// Set by [`Server::remove_device`]; the slot then takes no more input.
    removed: bool,
}

/// One exported device, shared between the server and whoever produces its
/// input reports.
struct ExportedSlot {
    busid: String,
    devnum: u32,
    slot: Mutex<DeviceSlot>,
    /// The device's [`HostPlayer`], readable without the slot's lock.
    host_player: HostPlayer,
}

impl ExportedSlot {
    fn lock(&self) -> Result<MutexGuard<'_, DeviceSlot>, ServerError> {
        self.slot.lock().map_err(|_| ServerError::LockPoisoned)
    }
}

/// Handle for feeding input reports to one exported device.
#[derive(Clone)]
pub struct DeviceHandle {
    exported: Arc<ExportedSlot>,
}

/// The USB/IP server. Cheap to clone: clones share the same devices, so one
/// thread can [`serve`](Server::serve) while others add and remove devices.
#[derive(Clone, Default)]
pub struct Server {
    registry: Arc<Registry>,
}

#[derive(Default)]
struct Registry {
    devices: Mutex<Vec<Arc<ExportedSlot>>>,
    /// Device numbers are never reused while the server runs, so a client
    /// still holding an old bus ID can't reach a different device.
    last_devnum: AtomicU32,
    /// Connections that haven't attached a device.
    asking: AtomicUsize,
}

/// Connections that may be open without a device attached. Any program on
/// this computer can connect.
const MAX_ASKING: usize = 32;
/// How long a connection has to say what it wants.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a client may leave what is sent to it unread; it's closed then.
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// See [`play_out`].
const LONGEST_NAP: Duration = Duration::from_millis(3);

/// How long to wait after a connection couldn't be taken: that may last.
const ACCEPT_RETRY: Duration = Duration::from_millis(200);

/// One connection's place among those without a device, given up on drop.
struct Asking(Arc<Registry>);

impl Asking {
    fn start(registry: &Arc<Registry>) -> Option<Self> {
        let place = Self(registry.clone());
        (registry.asking.fetch_add(1, Ordering::Relaxed) < MAX_ASKING).then_some(place)
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        self.0.asking.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Registry {
    fn snapshot(&self) -> Result<Vec<Arc<ExportedSlot>>, ServerError> {
        Ok(self
            .devices
            .lock()
            .map_err(|_| ServerError::LockPoisoned)?
            .clone())
    }
}

// =============================================================================
// Public API
// =============================================================================

impl DeviceHandle {
    /// Bus ID the client attaches with, such as `1-1`.
    pub fn busid(&self) -> &str {
        &self.exported.busid
    }

    /// The player number the computer has given the device (1-8), as its
    /// output names one ([`HostPlayer`]).
    #[must_use]
    pub fn host_player(&self) -> Option<u8> {
        self.exported.host_player.get()
    }

    /// Hands the device what a game console asks of it
    /// ([`crate::console`]).
    pub fn console_output(&self, output: ConsoleOutput) {
        match self.exported.lock() {
            Ok(mut slot) if !slot.removed => slot.device.console_output(output),
            _ => {}
        }
    }

    /// Whether a client currently has this device attached.
    ///
    /// # Errors
    /// [`ServerError::LockPoisoned`].
    pub fn is_attached(&self) -> Result<bool, ServerError> {
        Ok(self.exported.lock()?.client.is_some())
    }

    /// Sends an input report on IN endpoint `endpoint` (number without the
    /// direction bit). Completes a waiting URB at once, or buffers the report
    /// until the client asks. Reports sent while detached are discarded.
    ///
    /// # Errors
    /// [`ServerError::LockPoisoned`]. A failed write is not an error here:
    /// it means the client went away, and its connection thread cleans up.
    pub fn send_input(&self, endpoint: u8, report: Vec<u8>) -> Result<(), ServerError> {
        let mut slot = self.exported.lock()?;
        if slot.client.is_none() || slot.removed {
            return Ok(());
        }
        let Some(reply) = slot.device.push_input(endpoint, report) else {
            return Ok(());
        };
        let message = usbip::encode_submit_reply(&reply);
        if let Some(client) = slot.client.as_mut() {
            if let Err(error) = usbip::write_message(client, &message) {
                debug!(
                    "{}: input reply not delivered: {error}",
                    self.exported.busid
                );
                // Part of it may have gone: the stream is no use any more.
                let _ = client.shutdown(Shutdown::Both);
            }
        }
        Ok(())
    }
}

impl Server {
    /// Creates a server with no devices.
    pub fn new() -> Self {
        Self::default()
    }

    /// Exports `device` under the next bus ID (`1-1`, `1-2`, ...).
    ///
    /// # Errors
    /// [`ServerError::LockPoisoned`].
    pub fn add_device(&self, device: VirtualDevice) -> Result<DeviceHandle, ServerError> {
        let devnum = self.registry.last_devnum.fetch_add(1, Ordering::Relaxed) + 1;
        let host_player = device.host_player();
        let exported = Arc::new(ExportedSlot {
            busid: format!("{VIRTUAL_BUS}-{devnum}"),
            devnum,
            host_player,
            slot: Mutex::new(DeviceSlot {
                device,
                client: None,
                removed: false,
            }),
        });
        self.registry
            .devices
            .lock()
            .map_err(|_| ServerError::LockPoisoned)?
            .push(exported.clone());
        Ok(DeviceHandle { exported })
    }

    /// Stops exporting a device and closes its client's connection, so the
    /// client unplugs it. Its handle then ignores input.
    ///
    /// # Errors
    /// [`ServerError::LockPoisoned`].
    pub fn remove_device(&self, handle: &DeviceHandle) -> Result<(), ServerError> {
        self.registry
            .devices
            .lock()
            .map_err(|_| ServerError::LockPoisoned)?
            .retain(|entry| !Arc::ptr_eq(entry, &handle.exported));
        let mut slot = handle.exported.lock()?;
        slot.removed = true;
        if let Some(client) = slot.client.take() {
            // The connection thread's next read fails, and it cleans up.
            let _ = client.shutdown(Shutdown::Both);
        }
        info!("{}: removed", handle.exported.busid);
        Ok(())
    }

    /// Accepts clients on `listener` forever, one thread per connection.
    ///
    /// # Errors
    /// Only if accepting fails in a way that won't recover.
    pub fn serve(&self, listener: &TcpListener) -> Result<(), ServerError> {
        info!("USB/IP server listening on {}", listener.local_addr()?);
        for stream in listener.incoming() {
            let stream = match stream {
                Ok(stream) => stream,
                Err(error) => {
                    warn!("accept failed: {error}");
                    thread::sleep(ACCEPT_RETRY);
                    continue;
                }
            };
            let registry = self.registry.clone();
            let Some(asking) = Asking::start(&registry) else {
                debug!("too many connections asking at once; one closed");
                continue;
            };
            thread::spawn(move || {
                let peer = stream.peer_addr().ok();
                if let Err(error) = handle_connection(stream, &registry, asking) {
                    log_connection_end(peer, &error);
                }
            });
        }
        Ok(())
    }
}

// =============================================================================
// Connection handling
// =============================================================================

fn log_connection_end(peer: Option<SocketAddr>, error: &ServerError) {
    let peer = peer.map_or_else(|| "unknown peer".to_owned(), |p| p.to_string());
    match error {
        ServerError::Protocol(UsbipError::Io(io_error))
            if io_error.kind() == io::ErrorKind::UnexpectedEof =>
        {
            debug!("{peer}: client closed the connection");
        }
        other => warn!(
            "{peer}: connection ended: {other} ({:?})",
            std::error::Error::source(other)
        ),
    }
}

fn handle_connection(
    mut stream: TcpStream,
    registry: &Registry,
    asking: Asking,
) -> Result<(), ServerError> {
    // Input reports are small and latency matters more than throughput.
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(REQUEST_TIMEOUT))?;
    // One that stops reading mustn't hold up the node whose reports it gets.
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;

    match usbip::read_op_request(&mut stream)? {
        OpRequest::DevList => {
            let devices = registry.snapshot()?;
            let mut exported = Vec::with_capacity(devices.len());
            for entry in &devices {
                let slot = entry.lock()?;
                exported.push(
                    slot.device
                        .exported(&entry.busid, VIRTUAL_BUS, entry.devnum),
                );
            }
            usbip::write_message(&mut stream, &usbip::encode_devlist_reply(&exported)?)?;
            Ok(())
        }
        OpRequest::Import { busid } => {
            let devices = registry.snapshot()?;
            let Some(entry) = devices.iter().find(|entry| entry.busid == busid) else {
                info!("import of unknown bus ID {busid:?} refused");
                usbip::write_message(
                    &mut stream,
                    &usbip::encode_import_reply(Err(code::ST_NODEV))?,
                )?;
                return Ok(());
            };
            // An attached device can be quiet for as long as it likes.
            stream.set_read_timeout(None)?;
            import(stream, entry, asking)
        }
    }
}

fn import(mut stream: TcpStream, entry: &ExportedSlot, asking: Asking) -> Result<(), ServerError> {
    {
        let mut slot = entry.lock()?;
        if slot.removed {
            usbip::write_message(
                &mut stream,
                &usbip::encode_import_reply(Err(code::ST_NODEV))?,
            )?;
            return Ok(());
        }
        if slot.client.is_some() {
            info!("{}: import refused, already attached", entry.busid);
            usbip::write_message(
                &mut stream,
                &usbip::encode_import_reply(Err(code::ST_DEV_BUSY))?,
            )?;
            return Ok(());
        }
        let exported = slot
            .device
            .exported(&entry.busid, VIRTUAL_BUS, entry.devnum);
        usbip::write_message(&mut stream, &usbip::encode_import_reply(Ok(&exported))?)?;
        slot.client = Some(stream.try_clone()?);
    }
    drop(asking);
    info!("{}: attached", entry.busid);

    let takes_sound = entry.lock()?.device.takes_sound();
    let result = if takes_sound {
        thread::scope(|scope| {
            // Its sender goes with this closure, which ends the thread.
            let (came, more) = mpsc::channel();
            scope.spawn(move || play_out(entry, &more));
            run_urb_loop(&mut stream, entry, Some(&came))
        })
    } else {
        run_urb_loop(&mut stream, entry, None)
    };

    let mut slot = entry.lock()?;
    slot.client = None;
    slot.device.detached();
    info!("{}: detached", entry.busid);
    result
}

/// Ends the transfers of sound when each has been played. `more` says that
/// some came; once its sender has gone, so has the client.
fn play_out(entry: &ExportedSlot, more: &Receiver<()>) {
    while more.recv().is_ok() {
        loop {
            let Ok(mut slot) = entry.lock() else {
                return;
            };
            let (played, next) = slot.device.take_played(Instant::now());
            if let Some(client) = slot.client.as_mut() {
                for reply in &played {
                    let message = usbip::encode_submit_reply(reply);
                    if let Err(error) = usbip::write_message(client, &message) {
                        debug!("{}: sound reply not delivered: {error}", entry.busid);
                        let _ = client.shutdown(Shutdown::Both);
                        break;
                    }
                }
            }
            drop(slot);
            let Some(next) = next else {
                break;
            };
            // Not a wait on the channel: on Windows those are 16 ms coarse. Not
            // for long, as a transfer the other way may come that ends sooner.
            let wait = next.saturating_duration_since(Instant::now());
            thread::sleep(wait.min(LONGEST_NAP));
        }
    }
}

/// `sound`: where to say that a transfer came whose end is waited for.
fn run_urb_loop(
    stream: &mut TcpStream,
    entry: &ExportedSlot,
    sound: Option<&Sender<()>>,
) -> Result<(), ServerError> {
    loop {
        let command = usbip::read_command(stream)?;
        let is_sound = matches!(&command, Command::Submit(s) if !s.packets.is_empty());
        let mut slot = entry.lock()?;
        let mut messages = Vec::new();
        match command {
            Command::Submit(submit) => {
                if let Some(reply) = slot.device.submit(submit) {
                    messages.push(usbip::encode_submit_reply(&reply));
                }
                for reply in slot.device.take_completed() {
                    messages.push(usbip::encode_submit_reply(&reply));
                }
            }
            Command::Unlink(unlink) => {
                let status = if slot.device.unlink(unlink.unlink_seqnum) {
                    code::STATUS_UNLINKED
                } else {
                    code::STATUS_OK
                };
                messages.push(usbip::encode_unlink_reply(unlink.seqnum, status));
            }
        }
        if let Some(client) = slot.client.as_mut() {
            for message in &messages {
                usbip::write_message(client, message)?;
            }
        }
        drop(slot);
        if let Some(sound) = sound.filter(|_| is_sound) {
            let _ = sound.send(());
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connections_without_a_device_are_limited() {
        let registry = Arc::new(Registry::default());
        let mut open: Vec<Asking> = (0..MAX_ASKING)
            .filter_map(|_| Asking::start(&registry))
            .collect();
        assert_eq!(open.len(), MAX_ASKING);
        assert!(Asking::start(&registry).is_none());
        open.pop();
        assert!(Asking::start(&registry).is_some());
    }
}
