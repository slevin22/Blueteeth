//! M4 step 3 check (plan §7): finds every Blueteeth node on USB and talks the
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
use std::time::{Duration, Instant};

use blueteeth::tunnel::frame::Frame;
use blueteeth::tunnel::link::{self, LinkReader, LinkWriter};
use blueteeth::tunnel::message::{kind, Message, Transport};
use log::{debug, info};

// =============================================================================
// Constants
// =============================================================================

/// How long to wait for the fence's `PONG` and for answers.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(2);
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
    reader: LinkReader,
    writer: LinkWriter,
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
    fn next(&mut self, deadline: Instant) -> Result<Option<Frame>, Box<dyn Error>> {
        Ok(self.reader.next(deadline)?)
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

/// Opens the tunnel the way the service will (protocol/tunnel.md §3).
fn fence(tunnel: &mut Tunnel) -> Result<(), Box<dyn Error>> {
    let stats = link::fence(&mut tunnel.reader, &mut tunnel.writer)?;
    println!(
        "  fence: {} old frame(s) and {} junk byte(s) dropped",
        stats.old_frames, stats.junk_bytes
    );
    Ok(())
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
    let seq = tunnel.writer.next_seq();
    tunnel.writer.send_raw(kind, payload)?;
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
        tunnel.writer.send(&Message::Ping { cookie })?;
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
    let (reader, writer) = link::open(info)?;
    let mut tunnel = Tunnel { reader, writer };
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
        tunnel.reader.lost(),
        tunnel.reader.junk_bytes()
    );
    if tunnel.reader.lost() > 0 {
        return Err(format!("{} frame(s) lost", tunnel.reader.lost()).into());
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
    let nodes = link::find_nodes()?;
    info!("{} node(s) found", nodes.len());
    if nodes.is_empty() {
        return Err("no Blueteeth node found on USB (is it running the M4 firmware?)".into());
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
