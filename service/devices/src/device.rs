//! A virtual USB device: it answers control requests from its descriptors,
//! queues interrupt IN transfers until reports arrive, and passes OUT data
//! and anything device-specific to a [`DeviceHandler`].
//!
//! This is transport-independent: it consumes decoded `CMD_SUBMIT`s and
//! produces `RET_SUBMIT`s; the server moves them over the socket.
//!
//! References: USB 2.0 §9.3 (setup packet) and §9.4 (standard requests);
//! HID 1.11 §7.2 (class requests).

// =============================================================================
// Imports
// =============================================================================

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use log::{debug, info, warn};

use crate::console::ConsoleOutput;
use crate::descriptors::{
    descriptor_type, language_ids_descriptor, string_descriptor, Configuration, DeviceDescriptor,
};
use crate::hid_report::InputMap;
use crate::host_player::HostPlayer;
use crate::usbip::{
    code, Direction, ExportedDevice, IsoPacket, SubmitCommand, SubmitReply, SETUP_LEN,
};
use crate::xbox360;

// =============================================================================
// Constants
// =============================================================================

/// Request codes, aligned for comparison.
#[rustfmt::skip]
mod request {
    // Standard requests (USB 2.0 §9.4, table 9-4).
    pub const GET_STATUS        : u8 = 0x00;
    pub const CLEAR_FEATURE     : u8 = 0x01;
    pub const SET_FEATURE       : u8 = 0x03;
    pub const GET_DESCRIPTOR    : u8 = 0x06;
    pub const GET_CONFIGURATION : u8 = 0x08;
    pub const SET_CONFIGURATION : u8 = 0x09;
    pub const GET_INTERFACE     : u8 = 0x0A;
    pub const SET_INTERFACE     : u8 = 0x0B;

    // HID class requests (HID 1.11 §7.2).
    pub const HID_GET_REPORT    : u8 = 0x01;
    pub const HID_GET_IDLE      : u8 = 0x02;
    pub const HID_GET_PROTOCOL  : u8 = 0x03;
    pub const HID_SET_REPORT    : u8 = 0x09;
    pub const HID_SET_IDLE      : u8 = 0x0A;
    pub const HID_SET_PROTOCOL  : u8 = 0x0B;
}

/// `bmRequestType` fields (USB 2.0 §9.3.1, table 9-2).
#[rustfmt::skip]
mod request_type {
    pub const TYPE_MASK           : u8 = 0x60;
    pub const TYPE_STANDARD       : u8 = 0x00;
    pub const TYPE_CLASS          : u8 = 0x20;
    pub const RECIPIENT_MASK      : u8 = 0x1F;
    pub const RECIPIENT_INTERFACE : u8 = 0x01;
}

/// HID protocol value for "report protocol", the default after reset (HID 1.11 §7.2.6).
const HID_REPORT_PROTOCOL: u8 = 1;

/// Reports kept per IN endpoint while the host has no URB waiting. Older ones
/// are dropped first. Enough to ride out a scheduling hiccup on the host
/// without letting a stalled client grow memory without bound.
const MAX_BUFFERED_REPORTS: usize = 32;

/// A report kept this long is dropped if a newer one with its ID follows:
/// presses and movement from before a pause (a game that wasn't reading, the
/// computer asleep) aren't played back.
const REPORT_STALE: Duration = Duration::from_millis(500);

/// How long one packet of sound lasts ([`crate::descriptors::ConfigurationBuilder::sound_endpoint`]).
const SOUND_PACKET: Duration = Duration::from_millis(1);

/// Sound whose turn was this long ago isn't caught up with: the computer was
/// asleep or stopped sending.
const SOUND_BEHIND: Duration = Duration::from_millis(100);

/// IN URBs one endpoint may hold. Clients keep a handful in flight; this only
/// bounds what a misbehaving client can make us store.
const MAX_PENDING_URBS: usize = 64;

// =============================================================================
// Types
// =============================================================================

/// The 8-byte setup packet of a control transfer (USB 2.0 §9.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetupPacket {
    /// `bmRequestType`.
    pub request_type: u8,
    /// `bRequest`.
    pub request: u8,
    /// `wValue`.
    pub value: u16,
    /// `wIndex`.
    pub index: u16,
    /// `wLength`: the most bytes the host accepts, or the bytes it sends.
    pub length: u16,
}

impl SetupPacket {
    /// Decodes the little-endian setup packet.
    pub fn parse(bytes: &[u8; SETUP_LEN]) -> Self {
        let [request_type, request, v0, v1, i0, i1, l0, l1] = *bytes;
        Self {
            request_type,
            request,
            value: u16::from_le_bytes([v0, v1]),
            index: u16::from_le_bytes([i0, i1]),
            length: u16::from_le_bytes([l0, l1]),
        }
    }

    fn kind(&self) -> u8 {
        self.request_type & request_type::TYPE_MASK
    }

    fn recipient(&self) -> u8 {
        self.request_type & request_type::RECIPIENT_MASK
    }

    /// High byte of `wValue`: the descriptor type or HID report type.
    fn value_high(&self) -> u8 {
        self.value.to_be_bytes()[0]
    }

    /// Low byte of `wValue`: the descriptor index or HID report ID.
    fn value_low(&self) -> u8 {
        self.value.to_be_bytes()[1]
    }

    /// Low byte of `wIndex`: the interface number for interface requests.
    fn interface(&self) -> u8 {
        self.index.to_be_bytes()[1]
    }
}

/// HID report types used in GET_REPORT / SET_REPORT (HID 1.11 §7.2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportType {
    /// Device to host.
    Input,
    /// Host to device.
    Output,
    /// Either direction; configuration and status.
    Feature,
}

impl ReportType {
    fn from_wire(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::Input),
            2 => Some(Self::Output),
            3 => Some(Self::Feature),
            _ => None,
        }
    }
}

/// How a [`DeviceHandler`] answers a control request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlResponse {
    /// Return these bytes (IN requests). Truncated to `wLength`.
    Data(Vec<u8>),
    /// Accept the request with no data (OUT requests).
    Ack,
    /// Refuse the request (`-EPIPE`).
    Stall,
}

/// Device-specific behaviour. Every method has a default, so a plain
/// keyboard or mouse implements nothing.
///
/// Methods run on the server's connection thread with the device locked:
/// return quickly, and hand slow work (such as sending to a node) elsewhere.
pub trait DeviceHandler: Send {
    /// Any control request not covered by standard or HID handling: vendor
    /// requests, unknown string indexes (such as the MS OS string `0xEE`)
    /// and unknown descriptor types.
    fn other_control(&mut self, setup: &SetupPacket, out_data: &[u8]) -> ControlResponse {
        let _ = out_data;
        info!("unhandled control request {setup:02x?}; stalling");
        ControlResponse::Stall
    }

    /// HID GET_REPORT. `None` stalls.
    fn get_report(
        &mut self,
        interface: u8,
        report_type: ReportType,
        report_id: u8,
    ) -> Option<Vec<u8>> {
        let _ = (interface, report_type, report_id);
        None
    }

    /// HID SET_REPORT (output or feature data sent on the control pipe).
    fn set_report(&mut self, interface: u8, report_type: ReportType, report_id: u8, data: &[u8]) {
        debug!(
            "SET_REPORT ignored: interface {interface}, {report_type:?} {report_id}, {} bytes",
            data.len()
        );
    }

    /// Data the host sent on an interrupt OUT endpoint (rumble, LEDs).
    fn interrupt_out(&mut self, endpoint: u8, data: &[u8]) {
        debug!(
            "interrupt OUT ignored: endpoint {endpoint}, {} bytes",
            data.len()
        );
    }

    /// Sound the host sent on an isochronous OUT endpoint, its packets one
    /// after another.
    fn sound_out(&mut self, endpoint: u8, data: &[u8]) {
        let _ = (endpoint, data);
    }

    /// A millisecond of sound for the host, on an isochronous IN endpoint:
    /// asked for when it's due.
    fn sound_in(&mut self, endpoint: u8) -> Vec<u8> {
        let _ = endpoint;
        Vec::new()
    }

    /// The host chose setting `alternate` of `interface`. Returns whether
    /// there is one.
    fn set_interface(&mut self, interface: u8, alternate: u8) -> bool {
        let _ = interface;
        alternate == 0
    }

    /// What a game console asks of the device that plays there instead of on
    /// a computer. Unless it knows better, it's given as an Xbox 360
    /// controller is, which is how every device that plays there is presented.
    fn console_output(&mut self, output: ConsoleOutput) {
        if let Some(message) = output.for_xbox360() {
            self.interrupt_out(xbox360::OUT_ENDPOINT, &message);
        }
    }

    /// The host has gone (detached, or its driver restarted) and can't stop
    /// what it started: a rumble that is on stops. The next host's first
    /// output counts as new, even if it's the same.
    fn detached(&mut self) {}

    /// Input reports the device sends on its own, such as replies to the
    /// host's output: IN endpoint number and report. Collected after every
    /// request the host makes.
    fn take_input(&mut self) -> Vec<(u8, Vec<u8>)> {
        Vec::new()
    }
}

/// Everything fixed about a device: its descriptors.
#[derive(Debug, Clone)]
pub struct DeviceDescriptors {
    /// The device descriptor.
    pub device: DeviceDescriptor,
    /// The one configuration.
    pub configuration: Configuration,
    /// String descriptors 1, 2, 3, ... in order.
    pub strings: Vec<String>,
    /// HID report descriptor of each HID interface, keyed by interface number.
    pub report_descriptors: Vec<(u8, Vec<u8>)>,
}

/// One interrupt IN endpoint: URBs waiting for data, and data waiting for URBs.
#[derive(Debug, Default)]
struct InEndpointQueue {
    pending: VecDeque<PendingUrb>,
    buffered: VecDeque<Buffered>,
}

/// An input report kept until the host asks.
#[derive(Debug)]
struct Buffered {
    report: Vec<u8>,
    at: Instant,
}

impl InEndpointQueue {
    /// Whether a newer report with the ID of the one at `index` is kept.
    /// Without IDs (`report_ids`) they're all the same one.
    fn superseded(&self, index: usize, report_ids: bool) -> bool {
        let id = |b: &Buffered| b.report.first().copied().filter(|_| report_ids);
        self.buffered.get(index).is_some_and(|old| {
            self.buffered
                .iter()
                .skip(index + 1)
                .any(|b| id(b) == id(old))
        })
    }

    /// Keeps a report. Over the limit, the oldest one that has a newer one
    /// goes: the last of each ID stays, as it may be a release.
    fn buffer(&mut self, report: Vec<u8>, report_ids: bool, now: Instant) {
        self.buffered.push_back(Buffered { report, at: now });
        if self.buffered.len() > MAX_BUFFERED_REPORTS {
            let oldest = (0..self.buffered.len()).find(|i| self.superseded(*i, report_ids));
            self.buffered.remove(oldest.unwrap_or(0));
        }
    }

    /// The next kept report, passing over those of before a pause
    /// ([`REPORT_STALE`]).
    fn next_buffered(&mut self, report_ids: bool, now: Instant) -> Option<Vec<u8>> {
        while self
            .buffered
            .front()
            .is_some_and(|b| now.saturating_duration_since(b.at) >= REPORT_STALE)
            && self.superseded(0, report_ids)
        {
            self.buffered.pop_front();
        }
        self.buffered.pop_front().map(|b| b.report)
    }
}

#[derive(Debug, Clone, Copy)]
struct PendingUrb {
    seqnum: u32,
    max_length: usize,
}

/// A transfer of sound: done when it would have been played, or recorded.
#[derive(Debug)]
struct PendingSound {
    endpoint: u8,
    seqnum: u32,
    length: u32,
    packets: Vec<IsoPacket>,
    due: Instant,
}

/// Sound one way: its endpoints, the host's transfers in order, and when the
/// last of them ends.
#[derive(Debug, Default)]
struct SoundQueue {
    endpoints: Vec<u8>,
    pending: VecDeque<PendingSound>,
    until: Option<Instant>,
}

impl SoundQueue {
    /// Keeps a transfer until its time has passed: that is the clock the
    /// host plays and records by. `false`: there are too many.
    fn add(&mut self, endpoint: u8, command: SubmitCommand, now: Instant) -> bool {
        if self.pending.len() == MAX_PENDING_URBS {
            return false;
        }
        let start = self
            .until
            .filter(|until| now.saturating_duration_since(*until) < SOUND_BEHIND)
            .unwrap_or(now);
        let packets = u32::try_from(command.packets.len()).unwrap_or(0);
        let due = start + SOUND_PACKET * packets;
        self.until = Some(due);
        self.pending.push_back(PendingSound {
            endpoint,
            seqnum: command.seqnum,
            length: command.transfer_buffer_length,
            packets: command.packets,
            due,
        });
        true
    }

    fn take_due(&mut self, now: Instant) -> Option<PendingSound> {
        self.pending.front().filter(|sound| sound.due <= now)?;
        self.pending.pop_front()
    }

    fn unlink(&mut self, seqnum: u32) -> bool {
        let at = self.pending.iter().position(|s| s.seqnum == seqnum);
        at.and_then(|at| self.pending.remove(at)).is_some()
    }

    fn clear(&mut self) {
        self.pending.clear();
        self.until = None;
    }
}

/// Per-interface HID state the host can set and read back.
#[derive(Debug, Clone, Copy)]
struct HidInterfaceState {
    idle_rate: u8,
    protocol: u8,
}

/// A virtual USB device. See the module docs.
pub struct VirtualDevice {
    descriptors: DeviceDescriptors,
    handler: Box<dyn DeviceHandler>,
    active_configuration: u8,
    in_endpoints: HashMap<u8, InEndpointQueue>,
    out_endpoints: Vec<u8>,
    /// Sound the host has sent, and sound it waits for.
    sound: SoundQueue,
    recording: SoundQueue,
    /// The setting of each interface that isn't on its first.
    alternates: HashMap<u8, u8>,
    hid_state: HashMap<u8, HidInterfaceState>,
    /// Whether its input reports start with an ID (or a message type).
    report_ids: bool,
    /// IN URBs completed by the handler's own input, not yet sent.
    completed: Vec<SubmitReply>,
    /// The player number the computer last gave it ([`HostPlayer`]).
    host_player: HostPlayer,
}

impl std::fmt::Debug for VirtualDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VirtualDevice")
            .field("vendor_id", &self.descriptors.device.vendor_id)
            .field("product_id", &self.descriptors.device.product_id)
            .field("active_configuration", &self.active_configuration)
            .finish_non_exhaustive()
    }
}

// =============================================================================
// Helpers
// =============================================================================

fn truncated(mut data: Vec<u8>, limit: usize) -> Vec<u8> {
    data.truncate(limit);
    data
}

// =============================================================================
// Core logic
// =============================================================================

impl VirtualDevice {
    /// Creates a device from its descriptors and behaviour.
    pub fn new(descriptors: DeviceDescriptors, handler: Box<dyn DeviceHandler>) -> Self {
        let endpoints = &descriptors.configuration.endpoints;
        let in_endpoints = endpoints
            .iter()
            .filter(|e| e.is_in())
            .map(|e| (e.number(), InEndpointQueue::default()))
            .collect();
        let out_endpoints = endpoints
            .iter()
            .filter(|e| !e.is_in())
            .map(|e| e.number())
            .collect();
        let sound = |to_host: bool| SoundQueue {
            endpoints: descriptors
                .configuration
                .sound_endpoints
                .iter()
                .filter(|e| e.is_in() == to_host)
                .map(|e| e.number())
                .collect(),
            ..SoundQueue::default()
        };
        let (sound, recording) = (sound(false), sound(true));
        let hid_state = descriptors
            .report_descriptors
            .iter()
            .map(|(interface, _)| {
                (
                    *interface,
                    HidInterfaceState {
                        idle_rate: 0,
                        protocol: HID_REPORT_PROTOCOL,
                    },
                )
            })
            .collect();
        // One that can't be read counts as having IDs: then more is kept.
        let reports = &descriptors.report_descriptors;
        let report_ids = reports.is_empty()
            || reports
                .iter()
                .any(|(_, d)| InputMap::parse(d).map_or(true, |map| map.uses_report_ids));

        Self {
            descriptors,
            handler,
            active_configuration: 0,
            in_endpoints,
            out_endpoints,
            sound,
            recording,
            alternates: HashMap::new(),
            hid_state,
            report_ids,
            completed: Vec::new(),
            host_player: HostPlayer::default(),
        }
    }

    /// The player number the computer gives it, as its output names one.
    #[must_use]
    pub fn host_player(&self) -> HostPlayer {
        self.host_player.clone()
    }

    /// Notes the computer's output (an OUT transfer, or a SET_REPORT whose
    /// data may leave out its report ID) for a player number.
    fn note_output(&self, report_id: Option<u8>, data: &[u8]) {
        let device = &self.descriptors.device;
        match report_id {
            Some(id) if id != 0 && data.first() != Some(&id) => {
                let mut with_id = Vec::with_capacity(data.len() + 1);
                with_id.push(id);
                with_id.extend_from_slice(data);
                self.host_player
                    .note(device.vendor_id, device.product_id, &with_id);
            }
            _ => self
                .host_player
                .note(device.vendor_id, device.product_id, data),
        }
    }

    /// What `OP_REP_DEVLIST` / `OP_REP_IMPORT` say about this device.
    pub fn exported(&self, busid: &str, busnum: u32, devnum: u32) -> ExportedDevice {
        let device = &self.descriptors.device;
        ExportedDevice {
            path: format!("/sys/devices/blueteeth/{busid}"),
            busid: busid.to_owned(),
            busnum,
            devnum,
            speed: if self.takes_sound() {
                // At full speed usbip-win2 takes no isochronous transfers.
                code::SPEED_HIGH
            } else {
                code::SPEED_FULL
            },
            vendor_id: device.vendor_id,
            product_id: device.product_id,
            bcd_device: device.bcd_device,
            device_class: device.class,
            device_subclass: device.subclass,
            device_protocol: device.protocol,
            configuration_value: self.active_configuration,
            num_configurations: 1,
            interfaces: self.descriptors.configuration.interfaces.clone(),
        }
    }

    /// Whether the host sends it sound, whose transfers end at the sound's
    /// pace ([`Self::take_played`]).
    #[must_use]
    pub fn takes_sound(&self) -> bool {
        !self.sound.endpoints.is_empty()
    }

    /// The sound that has ended by `now`, both ways, and when the next ends.
    pub fn take_played(&mut self, now: Instant) -> (Vec<SubmitReply>, Option<Instant>) {
        let mut played = Vec::new();
        while let Some(sound) = self.sound.take_due(now) {
            played.push(SubmitReply::iso_done(
                sound.seqnum,
                sound.length,
                sound.packets,
            ));
        }
        while let Some(wanted) = self.recording.take_due(now) {
            played.push(self.recorded(wanted));
        }
        let next = [&self.sound, &self.recording]
            .into_iter()
            .filter_map(|queue| queue.pending.front().map(|sound| sound.due))
            .min();
        (played, next)
    }

    /// Handles one `CMD_SUBMIT`. Returns the reply to send now, or `None` if
    /// the URB is queued until [`push_input`](Self::push_input) or
    /// [`take_played`](Self::take_played) completes it.
    ///
    /// Input the device sent on its own while handling the command
    /// ([`DeviceHandler::take_input`]) is delivered too: URBs it completed
    /// come from [`take_completed`](Self::take_completed), to send after this
    /// reply.
    pub fn submit(&mut self, command: SubmitCommand) -> Option<SubmitReply> {
        let endpoint = u8::try_from(command.endpoint).unwrap_or(u8::MAX);
        let reply = if endpoint == 0 {
            Some(self.control(&command))
        } else {
            match command.direction {
                Direction::In if self.recording.endpoints.contains(&endpoint) => {
                    let seqnum = command.seqnum;
                    let kept = self.recording.add(endpoint, command, Instant::now());
                    (!kept).then(|| SubmitReply::stall(seqnum))
                }
                Direction::In => {
                    self.queue_in(endpoint, command.seqnum, command.transfer_buffer_length)
                }
                Direction::Out if self.sound.endpoints.contains(&endpoint) => {
                    self.sound_out(endpoint, command, Instant::now())
                }
                Direction::Out => Some(self.interrupt_out(endpoint, &command)),
            }
        };
        for (endpoint, report) in self.handler.take_input() {
            if let Some(done) = self.push_input(endpoint, report) {
                self.completed.push(done);
            }
        }
        reply
    }

    /// IN URBs completed by the device's own input during
    /// [`submit`](Self::submit), oldest first.
    pub fn take_completed(&mut self) -> Vec<SubmitReply> {
        std::mem::take(&mut self.completed)
    }

    /// Delivers one input report on IN endpoint `endpoint` (number without
    /// the direction bit). Returns the completed URB if one was waiting;
    /// otherwise buffers the report.
    pub fn push_input(&mut self, endpoint: u8, report: Vec<u8>) -> Option<SubmitReply> {
        let Some(queue) = self.in_endpoints.get_mut(&endpoint) else {
            warn!("input report for unknown IN endpoint {endpoint} dropped");
            return None;
        };
        if let Some(urb) = queue.pending.pop_front() {
            return Some(SubmitReply::with_data(
                urb.seqnum,
                truncated(report, urb.max_length),
            ));
        }
        queue.buffer(report, self.report_ids, Instant::now());
        None
    }

    /// Hands the device what a game console asks of it. The player number in
    /// it is the console's, so [`HostPlayer`] doesn't hear of it.
    pub fn console_output(&mut self, output: ConsoleOutput) {
        self.handler.console_output(output);
    }

    /// Cancels the pending URB `seqnum`. Returns whether it was still pending
    /// (and therefore must now get `RET_UNLINK` with `-ECONNRESET` and no
    /// `RET_SUBMIT`).
    pub fn unlink(&mut self, seqnum: u32) -> bool {
        for queue in self.in_endpoints.values_mut() {
            if let Some(position) = queue.pending.iter().position(|urb| urb.seqnum == seqnum) {
                queue.pending.remove(position);
                return true;
            }
        }
        self.sound.unlink(seqnum) || self.recording.unlink(seqnum)
    }

    /// The host has gone: [`reset`](Self::reset), and the device stops what
    /// that host can't stop any more.
    pub fn detached(&mut self) {
        self.reset();
        self.handler.detached();
    }

    /// Forgets all pending URBs and buffered reports and returns to the
    /// unconfigured state, as after a detach.
    pub fn reset(&mut self) {
        for queue in self.in_endpoints.values_mut() {
            queue.pending.clear();
            queue.buffered.clear();
        }
        self.completed.clear();
        self.sound.clear();
        self.recording.clear();
        self.alternates.clear();
        self.active_configuration = 0;
    }

    // -------------------------------------------------------------------------
    // Interrupt endpoints
    // -------------------------------------------------------------------------

    fn queue_in(&mut self, endpoint: u8, seqnum: u32, max_length: u32) -> Option<SubmitReply> {
        let Some(queue) = self.in_endpoints.get_mut(&endpoint) else {
            return Some(SubmitReply::stall(seqnum));
        };
        let max_length = max_length as usize;
        if !queue.buffered.is_empty() {
            if let Some(report) = queue.next_buffered(self.report_ids, Instant::now()) {
                return Some(SubmitReply::with_data(
                    seqnum,
                    truncated(report, max_length),
                ));
            }
        }
        if queue.pending.len() == MAX_PENDING_URBS {
            warn!(
                "IN endpoint {endpoint} already holds {MAX_PENDING_URBS} URBs; stalling {seqnum}"
            );
            return Some(SubmitReply::stall(seqnum));
        }
        queue.pending.push_back(PendingUrb { seqnum, max_length });
        None
    }

    fn interrupt_out(&mut self, endpoint: u8, command: &SubmitCommand) -> SubmitReply {
        if !self.out_endpoints.contains(&endpoint) {
            return SubmitReply::stall(command.seqnum);
        }
        self.note_output(None, &command.out_data);
        self.handler.interrupt_out(endpoint, &command.out_data);
        SubmitReply::out_done(command.seqnum, command.transfer_buffer_length)
    }

    /// What the device has for a transfer that is due.
    fn recorded(&mut self, wanted: PendingSound) -> SubmitReply {
        let (mut data, mut packets) = (Vec::new(), wanted.packets);
        for packet in &mut packets {
            let sound = truncated(
                self.handler.sound_in(wanted.endpoint),
                packet.length as usize,
            );
            packet.actual = u32::try_from(sound.len()).unwrap_or(0);
            data.extend_from_slice(&sound);
        }
        SubmitReply::iso_data(wanted.seqnum, data, packets)
    }

    /// Hands the sound on at once; its transfer ends later.
    fn sound_out(
        &mut self,
        endpoint: u8,
        command: SubmitCommand,
        now: Instant,
    ) -> Option<SubmitReply> {
        let sent = |packet: &IsoPacket| {
            let start = packet.offset as usize;
            let end = start.checked_add(packet.length as usize)?;
            command.out_data.get(start..end)
        };
        let mut data = Vec::with_capacity(command.out_data.len());
        for packet in &command.packets {
            data.extend_from_slice(sent(packet).unwrap_or_default());
        }
        self.handler.sound_out(endpoint, &data);

        let seqnum = command.seqnum;
        let kept = self.sound.add(endpoint, command, now);
        (!kept).then(|| SubmitReply::stall(seqnum))
    }

    // -------------------------------------------------------------------------
    // Control endpoint
    // -------------------------------------------------------------------------

    fn control(&mut self, command: &SubmitCommand) -> SubmitReply {
        let setup = SetupPacket::parse(&command.setup);
        let response = match setup.kind() {
            request_type::TYPE_STANDARD => self.standard_request(&setup, &command.out_data),
            request_type::TYPE_CLASS if setup.recipient() == request_type::RECIPIENT_INTERFACE => {
                self.hid_request(&setup, &command.out_data)
            }
            _ => self.handler.other_control(&setup, &command.out_data),
        };

        let limit = usize::from(setup.length).min(command.transfer_buffer_length as usize);
        match response {
            ControlResponse::Data(data) => {
                SubmitReply::with_data(command.seqnum, truncated(data, limit))
            }
            ControlResponse::Ack => {
                let consumed = u32::try_from(command.out_data.len()).unwrap_or(u32::MAX);
                SubmitReply::out_done(command.seqnum, consumed)
            }
            ControlResponse::Stall => SubmitReply::stall(command.seqnum),
        }
    }

    fn standard_request(&mut self, setup: &SetupPacket, out_data: &[u8]) -> ControlResponse {
        match setup.request {
            request::GET_DESCRIPTOR => self.get_descriptor(setup, out_data),
            request::SET_CONFIGURATION => self.set_configuration(setup.value_low()),
            request::GET_CONFIGURATION => ControlResponse::Data(vec![self.active_configuration]),
            request::GET_STATUS => ControlResponse::Data(vec![0, 0]),
            request::GET_INTERFACE => {
                let alternate = self.alternates.get(&setup.interface()).copied();
                ControlResponse::Data(vec![alternate.unwrap_or(0)])
            }
            request::SET_INTERFACE
                if self
                    .handler
                    .set_interface(setup.interface(), setup.value_low()) =>
            {
                self.alternates.insert(setup.interface(), setup.value_low());
                ControlResponse::Ack
            }
            request::CLEAR_FEATURE | request::SET_FEATURE => ControlResponse::Ack,
            _ => self.handler.other_control(setup, out_data),
        }
    }

    fn set_configuration(&mut self, value: u8) -> ControlResponse {
        if value != 0 && value != self.descriptors.configuration.value {
            return ControlResponse::Stall;
        }
        self.active_configuration = value;
        ControlResponse::Ack
    }

    fn get_descriptor(&mut self, setup: &SetupPacket, out_data: &[u8]) -> ControlResponse {
        let index = setup.value_low();
        let found = match setup.value_high() {
            descriptor_type::DEVICE => Some(self.descriptors.device.to_bytes().to_vec()),
            descriptor_type::CONFIGURATION if index == 0 => {
                Some(self.descriptors.configuration.bytes.clone())
            }
            descriptor_type::STRING => self.string(index),
            descriptor_type::HID => self.hid_descriptor(setup.interface()),
            descriptor_type::HID_REPORT => self.report_descriptor(setup.interface()),
            _ => None,
        };
        match found {
            Some(bytes) => ControlResponse::Data(bytes),
            None => self.handler.other_control(setup, out_data),
        }
    }

    fn string(&self, index: u8) -> Option<Vec<u8>> {
        if index == 0 {
            return Some(language_ids_descriptor());
        }
        let text = self.descriptors.strings.get(usize::from(index) - 1)?;
        Some(string_descriptor(text))
    }

    fn hid_descriptor(&self, interface: u8) -> Option<Vec<u8>> {
        self.descriptors
            .configuration
            .hid_descriptors
            .iter()
            .find(|(number, _)| *number == interface)
            .map(|(_, bytes)| bytes.to_vec())
    }

    fn report_descriptor(&self, interface: u8) -> Option<Vec<u8>> {
        self.descriptors
            .report_descriptors
            .iter()
            .find(|(number, _)| *number == interface)
            .map(|(_, bytes)| bytes.clone())
    }

    fn hid_request(&mut self, setup: &SetupPacket, out_data: &[u8]) -> ControlResponse {
        let interface = setup.interface();
        let Some(state) = self.hid_state.get_mut(&interface) else {
            return self.handler.other_control(setup, out_data);
        };

        match setup.request {
            request::HID_SET_IDLE => {
                state.idle_rate = setup.value_high();
                ControlResponse::Ack
            }
            request::HID_GET_IDLE => ControlResponse::Data(vec![state.idle_rate]),
            request::HID_SET_PROTOCOL => {
                state.protocol = setup.value_low();
                ControlResponse::Ack
            }
            request::HID_GET_PROTOCOL => ControlResponse::Data(vec![state.protocol]),
            request::HID_GET_REPORT => {
                let Some(report_type) = ReportType::from_wire(setup.value_high()) else {
                    return ControlResponse::Stall;
                };
                match self
                    .handler
                    .get_report(interface, report_type, setup.value_low())
                {
                    Some(report) => ControlResponse::Data(report),
                    None => ControlResponse::Stall,
                }
            }
            request::HID_SET_REPORT => {
                let Some(report_type) = ReportType::from_wire(setup.value_high()) else {
                    return ControlResponse::Stall;
                };
                if report_type == ReportType::Output {
                    self.note_output(Some(setup.value_low()), out_data);
                }
                self.handler
                    .set_report(interface, report_type, setup.value_low(), out_data);
                ControlResponse::Ack
            }
            _ => self.handler.other_control(setup, out_data),
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::descriptors::ConfigurationBuilder;
    use crate::usbip::InterfaceClass;

    #[derive(Default)]
    struct Recorded {
        out: Vec<(u8, Vec<u8>)>,
        set_reports: Vec<(u8, ReportType, u8, Vec<u8>)>,
        echoed: usize,
    }

    struct RecordingHandler(Arc<Mutex<Recorded>>);

    impl DeviceHandler for RecordingHandler {
        fn interrupt_out(&mut self, endpoint: u8, data: &[u8]) {
            self.0.lock().unwrap().out.push((endpoint, data.to_vec()));
        }

        /// Echoes interrupt OUT data back on IN endpoint 1.
        fn take_input(&mut self) -> Vec<(u8, Vec<u8>)> {
            let mut recorded = self.0.lock().unwrap();
            let echoed = recorded.out.len() - recorded.echoed;
            recorded.echoed = recorded.out.len();
            recorded.out[recorded.out.len() - echoed..]
                .iter()
                .map(|(_, data)| (1, data.clone()))
                .collect()
        }

        fn set_report(
            &mut self,
            interface: u8,
            report_type: ReportType,
            report_id: u8,
            data: &[u8],
        ) {
            self.0.lock().unwrap().set_reports.push((
                interface,
                report_type,
                report_id,
                data.to_vec(),
            ));
        }
    }

    const REPORT_DESCRIPTOR: [u8; 4] = [0x05, 0x01, 0x09, 0x02];

    fn device() -> (VirtualDevice, Arc<Mutex<Recorded>>) {
        device_with_ids(0x1209, 0x0001)
    }

    fn device_with_ids(vendor_id: u16, product_id: u16) -> (VirtualDevice, Arc<Mutex<Recorded>>) {
        let configuration = ConfigurationBuilder::new(1, 100)
            .interface(
                0,
                2,
                InterfaceClass {
                    class: 3,
                    subclass: 0,
                    protocol: 0,
                },
                0,
            )
            .hid(REPORT_DESCRIPTOR.len() as u16)
            .unwrap()
            .interrupt_endpoint(0x81, 8, 1)
            .interrupt_endpoint(0x02, 8, 1)
            .build()
            .unwrap();
        let descriptors = DeviceDescriptors {
            device: DeviceDescriptor {
                usb_version: 0x0200,
                class: 0,
                subclass: 0,
                protocol: 0,
                max_packet_size0: 64,
                vendor_id,
                product_id,
                bcd_device: 0x0100,
                manufacturer_index: 1,
                product_index: 0,
                serial_index: 0,
            },
            configuration,
            strings: vec!["Maker".into()],
            report_descriptors: vec![(0, REPORT_DESCRIPTOR.to_vec())],
        };
        let recorded = Arc::new(Mutex::new(Recorded::default()));
        let device = VirtualDevice::new(descriptors, Box::new(RecordingHandler(recorded.clone())));
        (device, recorded)
    }

    fn control(seqnum: u32, setup: [u8; 8], out_data: Vec<u8>) -> SubmitCommand {
        let length = u16::from_le_bytes([setup[6], setup[7]]);
        let direction = if setup[0] & 0x80 != 0 {
            Direction::In
        } else {
            Direction::Out
        };
        SubmitCommand {
            seqnum,
            devid: 0x0001_0001,
            direction,
            endpoint: 0,
            transfer_flags: 0,
            transfer_buffer_length: u32::from(length),
            interval: 0,
            setup,
            out_data,
            packets: Vec::new(),
        }
    }

    fn interrupt(
        seqnum: u32,
        endpoint: u32,
        direction: Direction,
        length: u32,
        data: Vec<u8>,
    ) -> SubmitCommand {
        SubmitCommand {
            seqnum,
            devid: 0x0001_0001,
            direction,
            endpoint,
            transfer_flags: 0,
            transfer_buffer_length: length,
            interval: 1,
            setup: [0; 8],
            out_data: data,
            packets: Vec::new(),
        }
    }

    #[test]
    fn the_computers_player_number_is_noted_from_out_transfers_and_set_report() {
        // An Xbox 360 controller's ring, on the OUT endpoint.
        let (mut x360, recorded) = device_with_ids(0x045E, 0x028E);
        let given = x360.host_player();
        x360.submit(interrupt(1, 2, Direction::Out, 3, vec![0x01, 0x03, 0x08]));
        assert_eq!(given.get(), Some(3));
        assert_eq!(recorded.lock().unwrap().out.len(), 1, "still handed on");

        // A DualSense's player LEDs by SET_REPORT, its data without the ID.
        let (mut ds, _) = device_with_ids(0x054C, 0x0CE6);
        let mut data = vec![0u8; 47];
        data[1] = 0x10; // valid_flag1: player LEDs
        data[43] = 0x0A; // player 2
        let setup = [0x21, 0x09, 0x02, 0x02, 0x00, 0x00, 47, 0x00];
        ds.submit(control(2, setup, data.clone()));
        assert_eq!(ds.host_player().get(), Some(2));

        // Other devices' output names no number.
        let (mut other, _) = device();
        other.submit(interrupt(1, 2, Direction::Out, 3, vec![0x01, 0x03, 0x08]));
        assert_eq!(other.host_player().get(), None);
    }

    #[test]
    fn reports_from_before_a_pause_are_dropped_but_the_last_of_each_id() {
        let start = Instant::now();
        let paused = start + REPORT_STALE;
        let mut queue = InEndpointQueue::default();
        for report in [[1, 9], [2, 9], [1, 8], [2, 0]] {
            queue.buffer(report.to_vec(), true, start);
        }
        queue.buffer(vec![1, 7], true, paused);
        queue.buffer(vec![1, 0], true, paused);
        let mut left = Vec::new();
        while let Some(report) = queue.next_buffered(true, paused) {
            left.push(report);
        }
        // Report 2's release, then what is fresh, all of it.
        assert_eq!(left, [[2, 0], [1, 7], [1, 0]]);

        // Without IDs the first byte is data: only the newest counts.
        for report in [[1, 9], [0, 0]] {
            queue.buffer(report.to_vec(), false, start);
        }
        assert_eq!(queue.next_buffered(false, paused), Some(vec![0, 0]));
        assert_eq!(queue.next_buffered(false, paused), None);
    }

    #[test]
    fn a_release_isnt_pushed_out_by_other_reports() {
        let now = Instant::now();
        let mut queue = InEndpointQueue::default();
        queue.buffer(vec![3, 0], true, now);
        for n in 0..100 {
            queue.buffer(vec![1, n], true, now);
        }
        assert_eq!(queue.buffered.len(), MAX_BUFFERED_REPORTS);
        assert_eq!(queue.next_buffered(true, now), Some(vec![3, 0]));
        assert_eq!(queue.next_buffered(true, now), Some(vec![1, 69]));
    }

    #[test]
    fn device_descriptor_is_truncated_to_wlength() {
        let (mut device, _) = device();
        let reply = device
            .submit(control(1, [0x80, 6, 0, 1, 0, 0, 8, 0], vec![]))
            .unwrap();
        assert_eq!(reply.status, 0);
        assert_eq!(reply.in_data, vec![18, 1, 0, 2, 0, 0, 0, 64]);
    }

    #[test]
    fn string_zero_is_language_list_and_missing_string_stalls() {
        let (mut device, _) = device();
        let langids = device
            .submit(control(1, [0x80, 6, 0, 3, 0, 0, 255, 0], vec![]))
            .unwrap();
        assert_eq!(langids.in_data, vec![4, 3, 0x09, 0x04]);
        let maker = device
            .submit(control(2, [0x80, 6, 1, 3, 0x09, 0x04, 255, 0], vec![]))
            .unwrap();
        assert_eq!(maker.in_data[..4], [12, 3, b'M', 0]);
        let missing = device
            .submit(control(3, [0x80, 6, 9, 3, 0x09, 0x04, 255, 0], vec![]))
            .unwrap();
        assert_eq!(missing.status, code::STATUS_STALL);
    }

    #[test]
    fn report_descriptor_is_served_for_its_interface() {
        let (mut device, _) = device();
        let reply = device
            .submit(control(1, [0x81, 6, 0, 0x22, 0, 0, 64, 0], vec![]))
            .unwrap();
        assert_eq!(reply.in_data, REPORT_DESCRIPTOR.to_vec());
    }

    #[test]
    fn set_configuration_rejects_unknown_values() {
        let (mut device, _) = device();
        assert_eq!(
            device
                .submit(control(1, [0, 9, 1, 0, 0, 0, 0, 0], vec![]))
                .unwrap()
                .status,
            0
        );
        assert_eq!(device.exported("1-1", 1, 1).configuration_value, 1);
        let bad = device
            .submit(control(2, [0, 9, 7, 0, 0, 0, 0, 0], vec![]))
            .unwrap();
        assert_eq!(bad.status, code::STATUS_STALL);
    }

    #[test]
    fn idle_rate_round_trips() {
        let (mut device, _) = device();
        device
            .submit(control(1, [0x21, 0x0A, 0, 4, 0, 0, 0, 0], vec![]))
            .unwrap();
        let reply = device
            .submit(control(2, [0xA1, 0x02, 0, 0, 0, 0, 1, 0], vec![]))
            .unwrap();
        assert_eq!(reply.in_data, vec![4]);
    }

    #[test]
    fn set_report_reaches_the_handler() {
        let (mut device, recorded) = device();
        let reply = device
            .submit(control(
                1,
                [0x21, 0x09, 0x05, 0x02, 0, 0, 2, 0],
                vec![0xAB, 0xCD],
            ))
            .unwrap();
        assert_eq!(reply.status, 0);
        assert_eq!(reply.actual_length, 2);
        let set = &recorded.lock().unwrap().set_reports;
        assert_eq!(set[0], (0, ReportType::Output, 5, vec![0xAB, 0xCD]));
    }

    #[test]
    fn vendor_request_stalls_by_default() {
        let (mut device, _) = device();
        let reply = device
            .submit(control(1, [0xC0, 0x01, 0, 0, 0, 0, 4, 0], vec![]))
            .unwrap();
        assert_eq!(reply.status, code::STATUS_STALL);
    }

    #[test]
    fn in_urb_waits_for_a_report() {
        let (mut device, _) = device();
        assert!(device
            .submit(interrupt(5, 1, Direction::In, 8, vec![]))
            .is_none());
        let reply = device.push_input(1, vec![1, 2, 3]).unwrap();
        assert_eq!((reply.seqnum, reply.in_data), (5, vec![1, 2, 3]));
    }

    #[test]
    fn buffered_report_completes_the_next_urb_immediately() {
        let (mut device, _) = device();
        assert!(device.push_input(1, vec![9]).is_none());
        let reply = device
            .submit(interrupt(6, 1, Direction::In, 8, vec![]))
            .unwrap();
        assert_eq!(reply.in_data, vec![9]);
    }

    #[test]
    fn report_is_truncated_to_the_urb_length() {
        let (mut device, _) = device();
        device.submit(interrupt(5, 1, Direction::In, 2, vec![]));
        assert_eq!(
            device.push_input(1, vec![1, 2, 3]).unwrap().in_data,
            vec![1, 2]
        );
    }

    #[test]
    fn buffer_keeps_only_the_newest_reports() {
        let (mut device, _) = device();
        for value in 0..(MAX_BUFFERED_REPORTS as u8 + 3) {
            device.push_input(1, vec![value]);
        }
        let first = device
            .submit(interrupt(1, 1, Direction::In, 8, vec![]))
            .unwrap();
        assert_eq!(first.in_data, vec![3]);
    }

    #[test]
    fn unlink_removes_a_pending_urb_once() {
        let (mut device, _) = device();
        device.submit(interrupt(5, 1, Direction::In, 8, vec![]));
        assert!(device.unlink(5));
        assert!(!device.unlink(5));
        assert!(
            device.push_input(1, vec![1]).is_none(),
            "the unlinked URB must not complete"
        );
    }

    #[test]
    fn handler_input_completes_a_waiting_urb_after_the_reply() {
        let (mut device, _) = device();
        assert!(device
            .submit(interrupt(1, 1, Direction::In, 8, vec![]))
            .is_none());
        let reply = device
            .submit(interrupt(2, 2, Direction::Out, 2, vec![0x80, 0x02]))
            .unwrap();
        assert_eq!(reply.seqnum, 2);
        let completed = device.take_completed();
        assert_eq!(completed.len(), 1);
        assert_eq!(
            (completed[0].seqnum, completed[0].in_data.clone()),
            (1, vec![0x80, 0x02])
        );
        assert!(device.take_completed().is_empty());
        // With no URB waiting, the next one gets it.
        device.submit(interrupt(3, 2, Direction::Out, 1, vec![0x05]));
        assert!(device.take_completed().is_empty());
        let reply = device
            .submit(interrupt(4, 1, Direction::In, 8, vec![]))
            .unwrap();
        assert_eq!(reply.in_data, vec![0x05]);
    }

    #[test]
    fn interrupt_out_reaches_the_handler() {
        let (mut device, recorded) = device();
        let reply = device
            .submit(interrupt(3, 2, Direction::Out, 2, vec![7, 8]))
            .unwrap();
        assert_eq!((reply.status, reply.actual_length), (0, 2));
        assert_eq!(recorded.lock().unwrap().out[0], (2, vec![7, 8]));
    }

    #[test]
    fn unknown_endpoints_stall() {
        let (mut device, _) = device();
        let in_reply = device
            .submit(interrupt(1, 4, Direction::In, 8, vec![]))
            .unwrap();
        let out_reply = device
            .submit(interrupt(2, 4, Direction::Out, 1, vec![0]))
            .unwrap();
        assert_eq!(in_reply.status, code::STATUS_STALL);
        assert_eq!(out_reply.status, code::STATUS_STALL);
    }

    #[test]
    fn reset_drops_pending_urbs_and_configuration() {
        let (mut device, _) = device();
        device.submit(control(1, [0, 9, 1, 0, 0, 0, 0, 0], vec![]));
        device.submit(interrupt(5, 1, Direction::In, 8, vec![]));
        device.reset();
        assert!(device.push_input(1, vec![1]).is_none());
        assert_eq!(device.exported("1-1", 1, 1).configuration_value, 0);
    }
}
