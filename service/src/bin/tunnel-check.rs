//! M4 step 3 check (plan §7): finds every Roamba node on USB and talks the
//! tunnel protocol (protocol/tunnel.md) to it.
//!
//! For each node it opens the tunnel the way the service will (`PING` fence,
//! then `SYNC`), prints `HELLO` and the connected devices, checks that the
//! node answers bad requests with `ERROR`, and times `PING` round trips. With
//! `--watch SECONDS` it then prints device events, logs, and each device's
//! report rate as reports arrive.
//!
//! Usage: `tunnel-check [--watch SECONDS]`. Needs no admin rights: Windows
//! binds WinUSB to the tunnel by itself. Set `RUST_LOG=debug` for more detail.

#![forbid(unsafe_code)]

// =============================================================================
// Imports
// =============================================================================

use std::collections::BTreeMap;
use std::error::Error;
use std::io::{ErrorKind, Read, Write};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use log::{debug, info};
use nusb::transfer::{Bulk, In, Out};
use nusb::MaybeFuture;
use roamba::tunnel::frame::{Frame, Reader};
use roamba::tunnel::message::{kind, Message, Transport};

// =============================================================================
// Constants
// =============================================================================

/// The node's USB ID (firmware `usb_descriptors.h`; pid.codes test ID).
const NODE_VENDOR_ID: u16 = 0x1209;
const NODE_PRODUCT_ID: u16 = 0x0002;

/// Tunnel interface and its bulk endpoints (firmware `usb_descriptors.h`).
const TUNNEL_INTERFACE: u8 = 3;
const TUNNEL_OUT: u8 = 0x03;
const TUNNEL_IN: u8 = 0x83;
const PACKET_SIZE: usize = 64;

/// How long to wait for the fence's `PONG` and for answers.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(2);
/// Reads return at least this often, so deadlines are kept.
const READ_TIMEOUT: Duration = Duration::from_millis(50);

/// `PING` round trips timed.
const TIMED_PINGS: usize = 1000;

/// How often `--watch` prints report rates.
const RATE_INTERVAL: Duration = Duration::from_secs(5);

/// A device index no node uses, and a type no node knows, for the `ERROR` checks.
const ABSENT_DEV: u8 = 254;
const UNKNOWN_TYPE: u8 = 0x7E;

// =============================================================================
// Types
// =============================================================================

/// One node's open tunnel.
struct Tunnel {
    writer: nusb::io::EndpointWrite<Bulk>,
    reader: nusb::io::EndpointRead<Bulk>,
    frames: Reader,
    next_seq: u16,
    expected_seq: Option<u16>,
    lost: u32,
}

/// Report counts for one device, for `--watch`.
#[derive(Default)]
struct Rate {
    count: u64,
    last: Vec<u8>,
}

// =============================================================================
// Helpers
// =============================================================================

fn now_us() -> u32 {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    // Truncation intended: the timestamp wraps (protocol/tunnel.md §2.2).
    since.as_micros() as u32
}

/// Percentile of sorted durations, in microseconds.
fn percentile_us(sorted: &[Duration], fraction: f64) -> u128 {
    let index = ((sorted.len() - 1) as f64 * fraction).round() as usize;
    sorted[index].as_micros()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn address(bytes: &[u8; 6]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

impl Tunnel {
    fn open(info: &nusb::DeviceInfo) -> Result<Self, Box<dyn Error>> {
        let device = info.open().wait()?;
        let interface = device.claim_interface(TUNNEL_INTERFACE).wait()?;
        let writer = interface
            .endpoint::<Bulk, Out>(TUNNEL_OUT)?
            .writer(PACKET_SIZE)
            .with_num_transfers(4);
        let reader = interface
            .endpoint::<Bulk, In>(TUNNEL_IN)?
            .reader(PACKET_SIZE)
            .with_num_transfers(4)
            .with_read_timeout(READ_TIMEOUT);
        Ok(Self {
            writer,
            reader,
            frames: Reader::new(),
            next_seq: 0,
            expected_seq: None,
            lost: 0,
        })
    }

    fn send(&mut self, kind: u8, payload: Vec<u8>) -> Result<(), Box<dyn Error>> {
        let frame = Frame {
            kind,
            flags: 0,
            seq: self.next_seq,
            timestamp: now_us(),
            payload,
        };
        self.next_seq = self.next_seq.wrapping_add(1);
        self.writer.write_all(&frame.encode()?)?;
        self.writer.flush()?;
        Ok(())
    }

    fn send_message(&mut self, message: &Message) -> Result<(), Box<dyn Error>> {
        self.send(message.kind(), message.encode()?)
    }

    /// The next frame, or `None` once `deadline` passes.
    fn next(&mut self, deadline: Instant) -> Result<Option<Frame>, Box<dyn Error>> {
        let mut buffer = [0; 512];
        loop {
            if let Some(frame) = self.frames.next_frame() {
                self.track_seq(frame.seq);
                return Ok(Some(frame));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            match self.reader.read(&mut buffer) {
                Ok(count) => self.frames.push(&buffer[..count]),
                Err(e) if e.kind() == ErrorKind::TimedOut => {}
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn track_seq(&mut self, seq: u16) {
        if let Some(expected) = self.expected_seq {
            let gap = seq.wrapping_sub(expected);
            if gap != 0 {
                self.lost += u32::from(gap);
                println!("  seq gap: expected {expected}, got {seq} ({gap} frame(s) lost)");
            }
        }
        self.expected_seq = Some(seq.wrapping_add(1));
    }
}

/// Whether `frame` is the `PONG` for `cookie`.
fn is_pong(frame: &Frame, cookie: u32) -> bool {
    matches!(
        Message::decode(frame.kind, &frame.payload),
        Ok(Message::Pong { cookie: c, .. }) if c == cookie
    )
}

/// Prints a frame that isn't part of a check.
fn show(frame: &Frame, rates: &mut BTreeMap<u8, Rate>) {
    match Message::decode(frame.kind, &frame.payload) {
        Ok(Message::Hello(h)) => println!(
            "  HELLO: protocol {}, firmware {}.{}.{}, up to {} devices, payloads up to {}",
            h.protocol_version,
            h.firmware[0],
            h.firmware[1],
            h.firmware[2],
            h.max_devices,
            h.max_payload
        ),
        Ok(Message::DevConnected(d)) => println!(
            "  dev {}: connected, {} {} (type {}), IDs {:04x}:{:04x} v{:04x} (source {:?}), name {:?}, descriptor {} bytes",
            d.dev,
            match d.transport {
                Transport::Classic => "classic",
                Transport::Le => "LE",
                Transport::Other(_) => "?",
            },
            address(&d.address),
            d.address_type,
            d.vendor_id,
            d.product_id,
            d.version,
            d.id_source,
            d.name,
            d.descriptor.len()
        ),
        Ok(Message::DevDisconnected { dev, reason }) => {
            println!("  dev {dev}: disconnected (reason 0x{reason:02x})");
            rates.remove(&dev);
        }
        Ok(Message::InputReport { dev, report }) => {
            let rate = rates.entry(dev).or_default();
            rate.count += 1;
            rate.last = report;
        }
        Ok(Message::Log { level, text }) => println!("  node log (level {level}): {text}"),
        Ok(Message::Error {
            code,
            frame_type,
            frame_seq,
        }) => println!(
            "  node ERROR {code} about our type 0x{frame_type:02x} seq {frame_seq}"
        ),
        Ok(other) => debug!("unexpected {other:?}"),
        Err(e) => println!("  bad message: {e}"),
    }
}

/// Opens the tunnel: `PING` fence, `SYNC`, then everything up to the fence's
/// `PONG` is old and dropped (protocol/tunnel.md §3).
fn fence(tunnel: &mut Tunnel) -> Result<(), Box<dyn Error>> {
    let cookie = now_us() ^ 0x5A5A_0000;
    tunnel.send_message(&Message::Ping { cookie })?;
    tunnel.send_message(&Message::Sync)?;
    let deadline = Instant::now() + ANSWER_TIMEOUT;
    let mut old = 0;
    while let Some(frame) = tunnel.next(deadline)? {
        if is_pong(&frame, cookie) {
            println!(
                "  fence: {old} old frame(s) and {} junk byte(s) dropped",
                tunnel.frames.discarded()
            );
            tunnel.lost = 0; // gaps before the fence don't count
            return Ok(());
        }
        old += 1;
    }
    Err("no PONG for the opening PING (is the node running the M4 step 3 firmware?)".into())
}

/// Sends `bad` and waits for the node's `ERROR` with `code`.
fn expect_error(
    tunnel: &mut Tunnel,
    rates: &mut BTreeMap<u8, Rate>,
    what: &str,
    kind: u8,
    payload: Vec<u8>,
    code: u8,
) -> Result<(), Box<dyn Error>> {
    let seq = tunnel.next_seq;
    tunnel.send(kind, payload)?;
    let deadline = Instant::now() + ANSWER_TIMEOUT;
    while let Some(frame) = tunnel.next(deadline)? {
        if let Ok(Message::Error {
            code: c, frame_seq, ..
        }) = Message::decode(frame.kind, &frame.payload)
        {
            if frame_seq != seq {
                println!("  node ERROR {c} about our seq {frame_seq}");
                continue;
            }
            if c != code {
                return Err(format!("{what}: ERROR code {c}, expected {code}").into());
            }
            println!("  {what}: refused with ERROR {code}, as it should be");
            return Ok(());
        }
        show(&frame, rates);
    }
    Err(format!("{what}: no ERROR came back").into())
}

/// Times `PING` round trips, printing anything else that arrives.
fn time_pings(tunnel: &mut Tunnel, rates: &mut BTreeMap<u8, Rate>) -> Result<(), Box<dyn Error>> {
    let mut times = Vec::with_capacity(TIMED_PINGS);
    for cookie in 0..TIMED_PINGS as u32 {
        let start = Instant::now();
        tunnel.send_message(&Message::Ping { cookie })?;
        let deadline = start + ANSWER_TIMEOUT;
        loop {
            let frame = tunnel
                .next(deadline)?
                .ok_or(format!("no PONG for PING {cookie}"))?;
            if is_pong(&frame, cookie) {
                times.push(start.elapsed());
                break;
            }
            show(&frame, rates);
        }
    }
    times.sort();
    println!(
        "  PING round trip ({TIMED_PINGS}): median {} us, p99 {} us, max {} us",
        percentile_us(&times, 0.5),
        percentile_us(&times, 0.99),
        times[times.len() - 1].as_micros()
    );
    Ok(())
}

fn watch(
    tunnel: &mut Tunnel,
    rates: &mut BTreeMap<u8, Rate>,
    seconds: u64,
) -> Result<(), Box<dyn Error>> {
    println!("  watching for {seconds} s (use the devices now)");
    let end = Instant::now() + Duration::from_secs(seconds);
    let mut next_print = Instant::now() + RATE_INTERVAL;
    loop {
        let deadline = next_print.min(end);
        while let Some(frame) = tunnel.next(deadline)? {
            show(&frame, rates);
        }
        for (dev, rate) in rates.iter_mut() {
            let shown = &rate.last[..rate.last.len().min(16)];
            println!(
                "  dev {dev}: {:.1} reports/s, last {}",
                rate.count as f64 / RATE_INTERVAL.as_secs_f64(),
                hex(shown)
            );
            rate.count = 0;
        }
        if Instant::now() >= end {
            return Ok(());
        }
        next_print += RATE_INTERVAL;
    }
}

fn check_node(info: &nusb::DeviceInfo, watch_seconds: u64) -> Result<(), Box<dyn Error>> {
    println!("node {}", info.serial_number().unwrap_or("?"));
    let mut tunnel = Tunnel::open(info)?;
    let mut rates = BTreeMap::new();

    fence(&mut tunnel)?;
    // SYNC's answer: HELLO, then the devices. Collected until things go quiet.
    let mut hello = false;
    while let Some(frame) = tunnel.next(Instant::now() + Duration::from_millis(200))? {
        hello |= frame.kind == kind::HELLO;
        show(&frame, &mut rates);
    }
    if !hello {
        return Err("no HELLO in answer to SYNC".into());
    }

    let absent = Message::OutputReport {
        dev: ABSENT_DEV,
        report_type: 2,
        report: vec![0],
    };
    expect_error(
        &mut tunnel,
        &mut rates,
        "output report to a device that isn't there",
        absent.kind(),
        absent.encode()?,
        3,
    )?;
    expect_error(
        &mut tunnel,
        &mut rates,
        "unknown message type",
        UNKNOWN_TYPE,
        Vec::new(),
        1,
    )?;
    time_pings(&mut tunnel, &mut rates)?;
    if watch_seconds > 0 {
        watch(&mut tunnel, &mut rates, watch_seconds)?;
    }
    println!(
        "  frames lost after the fence: {}, junk bytes: {}",
        tunnel.lost,
        tunnel.frames.discarded()
    );
    if tunnel.lost > 0 {
        return Err(format!("{} frame(s) lost", tunnel.lost).into());
    }
    Ok(())
}

fn parse_watch() -> Result<u64, Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => Ok(0),
        [flag, seconds] if flag == "--watch" => Ok(seconds.parse()?),
        _ => Err("usage: tunnel-check [--watch SECONDS]".into()),
    }
}

// =============================================================================
// Entry point
// =============================================================================

fn main() -> Result<(), Box<dyn Error>> {
    env_logger::init();
    let watch_seconds = parse_watch()?;
    let nodes: Vec<_> = nusb::list_devices()
        .wait()?
        .filter(|d| d.vendor_id() == NODE_VENDOR_ID && d.product_id() == NODE_PRODUCT_ID)
        .collect();
    info!("{} node(s) found", nodes.len());
    if nodes.is_empty() {
        return Err("no Roamba node found on USB (is it running the M4 firmware?)".into());
    }
    let mut failed = false;
    for node in &nodes {
        if let Err(e) = check_node(node, watch_seconds) {
            println!("  FAILED: {e}");
            failed = true;
        }
    }
    if failed {
        return Err("tunnel check failed".into());
    }
    Ok(())
}
