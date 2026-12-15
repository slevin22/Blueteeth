//! A USB/IP server that exports virtual devices to a client on the same
//! machine: usbip-win2 on Windows, or `usbip attach` with `vhci-hcd` on Linux.
//!
//! One thread per connection. A client opens a connection per operation:
//! `OP_REQ_DEVLIST` connections close after the reply; an `OP_REQ_IMPORT`
//! connection then carries that device's URB traffic until it detaches.
//!
//! Replies are written while the device is locked, so a reply produced by an
//! incoming URB and one produced by a new input report can never interleave
//! on the socket, and URB completions keep their order.

// =============================================================================
// Imports
// =============================================================================

use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use log::{debug, info, warn};
use thiserror::Error;

use crate::device::VirtualDevice;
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
}

/// One exported device, shared between the server and whoever produces its
/// input reports.
struct ExportedSlot {
    busid: String,
    devnum: u32,
    slot: Mutex<DeviceSlot>,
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

/// The USB/IP server. Add devices, then call [`serve`](Server::serve).
#[derive(Default)]
pub struct Server {
    devices: Vec<Arc<ExportedSlot>>,
}

// =============================================================================
// Public API
// =============================================================================

impl DeviceHandle {
    /// Bus ID the client attaches with, such as `1-1`.
    pub fn busid(&self) -> &str {
        &self.exported.busid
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
        if slot.client.is_none() {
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
    pub fn add_device(&mut self, device: VirtualDevice) -> DeviceHandle {
        let devnum = u32::try_from(self.devices.len() + 1).unwrap_or(u32::MAX);
        let exported = Arc::new(ExportedSlot {
            busid: format!("{VIRTUAL_BUS}-{devnum}"),
            devnum,
            slot: Mutex::new(DeviceSlot {
                device,
                client: None,
            }),
        });
        self.devices.push(exported.clone());
        DeviceHandle { exported }
    }

    /// Accepts clients on `listener` forever, one thread per connection.
    ///
    /// # Errors
    /// Only if accepting fails in a way that won't recover.
    pub fn serve(self, listener: &TcpListener) -> Result<(), ServerError> {
        let devices = Arc::new(self.devices);
        info!("USB/IP server listening on {}", listener.local_addr()?);
        for stream in listener.incoming() {
            let stream = match stream {
                Ok(stream) => stream,
                Err(error) => {
                    warn!("accept failed: {error}");
                    continue;
                }
            };
            let devices = devices.clone();
            thread::spawn(move || {
                let peer = stream.peer_addr().ok();
                if let Err(error) = handle_connection(stream, &devices) {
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
    devices: &[Arc<ExportedSlot>],
) -> Result<(), ServerError> {
    // Input reports are small and latency matters more than throughput.
    stream.set_nodelay(true)?;

    match usbip::read_op_request(&mut stream)? {
        OpRequest::DevList => {
            let mut exported = Vec::with_capacity(devices.len());
            for entry in devices {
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
            let Some(entry) = devices.iter().find(|entry| entry.busid == busid) else {
                info!("import of unknown bus ID {busid:?} refused");
                usbip::write_message(
                    &mut stream,
                    &usbip::encode_import_reply(Err(code::ST_NODEV))?,
                )?;
                return Ok(());
            };
            import(stream, entry)
        }
    }
}

fn import(mut stream: TcpStream, entry: &ExportedSlot) -> Result<(), ServerError> {
    {
        let mut slot = entry.lock()?;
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
    info!("{}: attached", entry.busid);

    let result = run_urb_loop(&mut stream, entry);

    let mut slot = entry.lock()?;
    slot.client = None;
    slot.device.reset();
    info!("{}: detached", entry.busid);
    result
}

fn run_urb_loop(stream: &mut TcpStream, entry: &ExportedSlot) -> Result<(), ServerError> {
    loop {
        let command = usbip::read_command(stream)?;
        let mut slot = entry.lock()?;
        let message = match command {
            Command::Submit(submit) => match slot.device.submit(submit) {
                Some(reply) => usbip::encode_submit_reply(&reply),
                None => continue,
            },
            Command::Unlink(unlink) => {
                let status = if slot.device.unlink(unlink.unlink_seqnum) {
                    code::STATUS_UNLINKED
                } else {
                    code::STATUS_OK
                };
                usbip::encode_unlink_reply(unlink.seqnum, status)
            }
        };
        if let Some(client) = slot.client.as_mut() {
            usbip::write_message(client, &message)?;
        }
    }
}
