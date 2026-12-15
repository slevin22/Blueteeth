//! M4 step 1 check (plan §7): finds every BT Roam node on USB, sends data
//! through its tunnel interface and checks it comes back unchanged (the step 1
//! firmware echoes), then times round trips.
//!
//! Usage: `tunnel-check`. Needs no admin rights: Windows binds WinUSB to the
//! tunnel by itself. Set `RUST_LOG=debug` for more detail.

#![forbid(unsafe_code)]

// =============================================================================
// Imports
// =============================================================================

use std::error::Error;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

use log::info;
use nusb::transfer::{Bulk, In, Out};
use nusb::MaybeFuture;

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

/// Longest message sent in the correctness pass: several packets, so
/// messages that span packets are covered.
const MAX_CHECK_LENGTH: usize = 300;

/// Round trips timed, and the size of each (a typical input report frame).
const TIMED_ROUND_TRIPS: usize = 2000;
const TIMED_LENGTH: usize = 16;

const READ_TIMEOUT: Duration = Duration::from_millis(500);

// =============================================================================
// Helpers
// =============================================================================

/// A recognisable pattern, different for every length and position.
fn pattern(length: usize) -> Vec<u8> {
    (0..length).map(|i| (i * 7 + length) as u8).collect()
}

/// Percentile of sorted durations, in microseconds.
fn percentile_us(sorted: &[Duration], fraction: f64) -> u128 {
    let index = ((sorted.len() - 1) as f64 * fraction).round() as usize;
    sorted[index].as_micros()
}

fn check_node(info: &nusb::DeviceInfo) -> Result<(), Box<dyn Error>> {
    let serial = info.serial_number().unwrap_or("?");
    println!("node {serial}");

    let device = info.open().wait()?;
    let interface = device.claim_interface(TUNNEL_INTERFACE).wait()?;
    let mut writer = interface
        .endpoint::<Bulk, Out>(TUNNEL_OUT)?
        .writer(PACKET_SIZE)
        .with_num_transfers(4);
    let mut reader = interface
        .endpoint::<Bulk, In>(TUNNEL_IN)?
        .reader(PACKET_SIZE)
        .with_num_transfers(4)
        .with_read_timeout(READ_TIMEOUT);

    // Correctness: every length from 1 to MAX_CHECK_LENGTH comes back intact.
    for length in 1..=MAX_CHECK_LENGTH {
        let sent = pattern(length);
        writer.write_all(&sent)?;
        writer.flush()?;
        let mut received = vec![0; length];
        reader
            .read_exact(&mut received)
            .map_err(|e| format!("length {length}: {e}"))?;
        if received != sent {
            return Err(format!("length {length}: data came back changed").into());
        }
    }
    let total: usize = (1..=MAX_CHECK_LENGTH).sum();
    println!("  echo: lengths 1 to {MAX_CHECK_LENGTH} all intact ({total} bytes)");

    // Timing: round trips of one small message.
    let sent = pattern(TIMED_LENGTH);
    let mut received = vec![0; TIMED_LENGTH];
    let mut times = Vec::with_capacity(TIMED_ROUND_TRIPS);
    for _ in 0..TIMED_ROUND_TRIPS {
        let start = Instant::now();
        writer.write_all(&sent)?;
        writer.flush()?;
        reader.read_exact(&mut received)?;
        times.push(start.elapsed());
    }
    times.sort();
    println!(
        "  round trip ({TIMED_ROUND_TRIPS} x {TIMED_LENGTH} bytes): median {} us, p99 {} us, max {} us",
        percentile_us(&times, 0.5),
        percentile_us(&times, 0.99),
        times[times.len() - 1].as_micros()
    );
    Ok(())
}

// =============================================================================
// Entry point
// =============================================================================

fn main() -> Result<(), Box<dyn Error>> {
    env_logger::init();
    let nodes: Vec<_> = nusb::list_devices()
        .wait()?
        .filter(|d| d.vendor_id() == NODE_VENDOR_ID && d.product_id() == NODE_PRODUCT_ID)
        .collect();
    info!("{} node(s) found", nodes.len());
    if nodes.is_empty() {
        return Err("no BT Roam node found on USB (is it running the M4 firmware?)".into());
    }
    let mut failed = false;
    for node in &nodes {
        if let Err(e) = check_node(node) {
            println!("  FAILED: {e}");
            failed = true;
        }
    }
    if failed {
        return Err("tunnel check failed".into());
    }
    Ok(())
}
