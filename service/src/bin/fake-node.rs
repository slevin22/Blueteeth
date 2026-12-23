//! A fake node for the multi-computer container test
//! (`packaging/containers/multi-computer/`): built only with the
//! `fake-node` feature, never in a release.
//!
//! Usage: `blueteeth-fake-node [--service ADDR:PORT] [--serial SERIAL]
//! [--seconds N] [--stop-file PATH] [--press-file PATH]`. It makes a Wi-Fi key for `SERIAL` in this user's key
//! store (so run it as the service's user, beside the service, with
//! `network.wifi_nodes` on), connects to the service's node port over the
//! network link (version 2, as the firmware does), answers the fence and
//! the pings, and announces one DualShock 4 (dev 0, address
//! `28:CD:C1:00:00:00`) when asked to `SYNC`. Every output report the
//! service sends it is printed as `output dev=D type=T report=HEX`, so the
//! test can see outputs come back from wherever the device plays. After
//! `N` seconds (default 300), or as soon as `PATH` exists, the pad
//! disconnects and it exits. With `--press-file`, the pad also sends its
//! controls: L1 and R1 held while that file exists, nothing otherwise.

#![forbid(unsafe_code)]

// =============================================================================
// Imports
// =============================================================================

use std::error::Error;
use std::io::Write;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use blueteeth::tunnel::keys::KeyStore;
use blueteeth::tunnel::message::{DevConnected, Hello, IdSource, Message, Transport};
use blueteeth::tunnel::net;

// =============================================================================
// Constants
// =============================================================================

const USAGE: &str =
    "usage: blueteeth-fake-node [--service ADDR:PORT] [--serial SERIAL] [--seconds N] [--stop-file PATH] [--press-file PATH]";

/// A serial shaped like a node's (16 hex digits).
const DEFAULT_SERIAL: &str = "FA4E0DE000000001";

/// A minimal gamepad report descriptor (the service's own tests use it).
const GAMEPAD: [u8; 7] = [0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0xC0];

/// The pad's address; the test looks for it.
const ADDRESS: [u8; 6] = [0x28, 0xCD, 0xC1, 0x00, 0x00, 0x00];

/// How long each read waits.
const READ_WAIT: Duration = Duration::from_millis(200);

/// `DEV_DISCONNECTED` reason: the remote user ended the connection.
const REMOTE_USER: u8 = 0x13;

// =============================================================================
// Helpers
// =============================================================================

struct Options {
    service: SocketAddr,
    serial: String,
    seconds: u64,
    stop_file: Option<PathBuf>,
    press_file: Option<PathBuf>,
}

fn parse_options() -> Result<Options, String> {
    let mut options = Options {
        service: SocketAddr::from(([127, 0, 0, 1], 47130)),
        serial: DEFAULT_SERIAL.to_owned(),
        seconds: 300,
        stop_file: None,
        press_file: None,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let value = args.next().ok_or(USAGE)?;
        match arg.as_str() {
            "--service" => options.service = value.parse().map_err(|_| USAGE)?,
            "--serial" => options.serial = value,
            "--seconds" => options.seconds = value.parse().map_err(|_| USAGE)?,
            "--stop-file" => options.stop_file = Some(PathBuf::from(value)),
            "--press-file" => options.press_file = Some(PathBuf::from(value)),
            _ => return Err(USAGE.to_owned()),
        }
    }
    Ok(options)
}

fn ds4() -> DevConnected {
    DevConnected {
        dev: 0,
        transport: Transport::Classic,
        address_type: 0,
        address: ADDRESS,
        id_source: IdSource::UsbIf,
        vendor_id: 0x054C,
        product_id: 0x09CC,
        version: 0x0100,
        name: "Wireless Controller".to_owned(),
        descriptor: GAMEPAD.to_vec(),
    }
}

/// The pad's short report over Bluetooth: its ID, the sticks centred, no
/// D-pad, then L1 and R1 if `pressed`.
fn controls(pressed: bool) -> Vec<u8> {
    let shoulders = if pressed { 0x03 } else { 0 };
    vec![0x01, 0x80, 0x80, 0x80, 0x80, 0x08, shoulders, 0, 0, 0]
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Prints a line at once (the test reads it while this runs).
fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

// =============================================================================
// Entry point
// =============================================================================

fn main() -> Result<(), Box<dyn Error>> {
    let options = parse_options()?;
    let dir = KeyStore::default_dir().ok_or("no folder for node keys")?;
    let key = KeyStore::new(dir).key_or_new(&options.serial)?;
    let (mut reader, mut writer, _stream) =
        net::connect_as_node(options.service, &options.serial, &key)?;
    say(&format!(
        "connected to {} as {}",
        options.service, options.serial
    ));
    let started = Instant::now();
    let end = started + Duration::from_secs(options.seconds);
    let mut announced = false;
    let stopped = || options.stop_file.as_ref().is_some_and(|path| path.exists());
    while Instant::now() < end && !stopped() {
        // Often enough: the service's PING every 200 ms ends each wait.
        if let Some(file) = options.press_file.as_ref().filter(|_| announced) {
            writer.send(&Message::InputReport {
                dev: 0,
                report: controls(file.exists()),
            })?;
        }
        let Some(frame) = reader.next(Instant::now() + READ_WAIT)? else {
            continue;
        };
        let message = match Message::decode(frame.kind, &frame.payload) {
            Ok(message) => message,
            Err(e) => {
                say(&format!("undecodable frame {:#04x}: {e}", frame.kind));
                continue;
            }
        };
        match message {
            Message::Ping { cookie } => writer.send(&Message::Pong {
                cookie,
                ping_time: frame.timestamp,
            })?,
            Message::Sync => {
                writer.send(&Message::Hello(Hello {
                    protocol_version: 1,
                    firmware: [0, 9, 0],
                    max_devices: 5,
                    max_payload: 2048,
                }))?;
                writer.send(&Message::DevConnected(ds4()))?;
                if !announced {
                    say("announced the pad");
                    announced = true;
                }
            }
            Message::OutputReport {
                dev,
                report_type,
                report,
            } => say(&format!(
                "output dev={dev} type={report_type} report={}",
                hex(&report)
            )),
            other => say(&format!("got {other:?}")),
        }
    }
    writer.send(&Message::DevDisconnected {
        dev: 0,
        reason: REMOTE_USER,
    })?;
    say("pad gone; done");
    std::thread::sleep(Duration::from_millis(500));
    Ok(())
}
