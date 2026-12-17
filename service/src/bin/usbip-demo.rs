//! M2 spike (plan §7): serves one demo device over USB/IP on 127.0.0.1 and
//! feeds it input forever.
//!
//! Usage: `usbip-demo [mouse|x360]` (default `mouse`). Then attach from
//! another terminal with `usbip attach -r 127.0.0.1 -b 1-1`. Set
//! `RUST_LOG=debug` for more detail.

#![forbid(unsafe_code)]

// =============================================================================
// Imports
// =============================================================================

use std::error::Error;
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

use blueteeth::demo_devices::{self, CircleMotion};
use blueteeth::server::{DeviceHandle, Server, DEFAULT_ADDRESS};
use log::{error, info};

// =============================================================================
// Constants
// =============================================================================

const USAGE: &str = "usage: usbip-demo [mouse|x360]";

/// Stick deflection for the Xbox 360 demo: about three quarters of full scale.
const STICK_RADIUS: f64 = 24_000.0;

// =============================================================================
// Types
// =============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Mouse,
    Xbox360,
}

// =============================================================================
// Helpers
// =============================================================================

fn parse_mode() -> Result<Mode, String> {
    let mut args = std::env::args().skip(1);
    let mode = match args.next().as_deref() {
        None | Some("mouse") => Mode::Mouse,
        Some("x360") => Mode::Xbox360,
        Some(other) => return Err(format!("unknown mode {other:?}\n{USAGE}")),
    };
    if args.next().is_some() {
        return Err(USAGE.to_owned());
    }
    Ok(mode)
}

/// Moves the mouse pointer in a circle.
fn drive_mouse(handle: &DeviceHandle) -> Result<(), Box<dyn Error>> {
    let mut motion = CircleMotion::default();
    let interval = Duration::from_millis(u64::from(demo_devices::DEMO_REPORT_INTERVAL_MS));
    loop {
        handle.send_input(
            demo_devices::MOUSE_IN_ENDPOINT,
            motion.next_report().to_vec(),
        )?;
        thread::sleep(interval);
    }
}

/// Moves the left stick in a circle, one revolution every two seconds.
#[allow(clippy::cast_possible_truncation)] // |value| <= STICK_RADIUS < i16::MAX
fn drive_xbox360(handle: &DeviceHandle) -> Result<(), Box<dyn Error>> {
    let interval_ms = u64::from(demo_devices::DEMO_REPORT_INTERVAL_MS);
    let steps = 2000 / interval_ms;
    let mut step = 0u64;
    loop {
        let angle = std::f64::consts::TAU * step as f64 / steps as f64;
        let x = (STICK_RADIUS * angle.cos()) as i16;
        let y = (STICK_RADIUS * angle.sin()) as i16;
        handle.send_input(
            demo_devices::XBOX360_IN_ENDPOINT,
            demo_devices::xbox360_report(x, y).to_vec(),
        )?;
        step = (step + 1) % steps;
        thread::sleep(Duration::from_millis(interval_ms));
    }
}

// =============================================================================
// Entry point
// =============================================================================

fn main() -> Result<(), Box<dyn Error>> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let mode = parse_mode()?;

    let device = match mode {
        Mode::Mouse => demo_devices::circle_mouse()?,
        Mode::Xbox360 => demo_devices::xbox360_pad()?,
    };
    let server = Server::new();
    let handle = server.add_device(device)?;

    let listener = TcpListener::bind(DEFAULT_ADDRESS)?;
    info!("serving {mode:?} as bus ID {}", handle.busid());
    info!(
        "attach with: usbip attach -r 127.0.0.1 -b {}",
        handle.busid()
    );
    thread::spawn(move || {
        if let Err(error) = server.serve(&listener) {
            error!("USB/IP server stopped: {error}");
            std::process::exit(1);
        }
    });

    match mode {
        Mode::Mouse => drive_mouse(&handle),
        Mode::Xbox360 => drive_xbox360(&handle),
    }
}
