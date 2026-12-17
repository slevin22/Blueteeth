# Blueteeth service

The host-side program of Blueteeth (see `../docs/plan.md`). It will talk to the
nodes over USB and present each Bluetooth device as a virtual device: USB/IP
on Windows, uhid on Linux.

**Current state:** the M2 spike. A USB/IP server on 127.0.0.1 serves demo
devices (a mouse that moves in a circle, an Xbox 360 controller) to
usbip-win2 or Linux `usbip attach`. M4 is under way: `blueteeth-service` finds nodes on
USB, opens their tunnels (`../protocol/tunnel.md`), and presents each
Bluetooth device as a USB HID device in Windows through the USB/IP server and
usbip-win2. It runs as a console program for now.

## Layout

| Path | Purpose |
|---|---|
| `src/usbip.rs` | USB/IP wire format, encode/decode only |
| `src/descriptors.rs` | USB descriptor builders |
| `src/device.rs` | A virtual USB device: control requests, interrupt queues |
| `src/server.rs` | USB/IP TCP server |
| `src/demo_devices.rs` | The M2 demo mouse and Xbox 360 pad |
| `src/passthrough.rs` | A Bluetooth HID device as a USB HID device: the device's own report descriptor, reports passed through, output reports back to the node |
| `src/tunnel/` | The node tunnel protocol: `frame` (frames, CRC, stream reader), `message` (payloads) and `link` (a node's USB tunnel, opening handshake) |
| `src/profile/` | How each device is presented: a family profile if one matches (`xbox.rs`: Xbox Wireless controllers as wired Xbox 360 controllers, reports and rumble converted), else passthrough |
| `src/hid_report.rs` | Finds each input control in a HID report descriptor, so profiles read controls by usage, not fixed offsets |
| `src/xbox360.rs` | The wired Xbox 360 controller (045E:028E, `xusb22`/XInput): descriptors, input report, rumble/LED messages |
| `src/bin/blueteeth-service.rs` | The service: nodes → profile or passthrough devices → `usbip attach --once`. `--no-attach` only exports; `--stats` logs latency; `--read-reports` reads and logs every input and feature report a device declares (`docs/tests/get-report.md`); `--passthrough VID:PID` (repeatable) keeps a device as it is instead of converting it |
| `src/report_requests.rs` | `GET_REPORT` requests sent to a node: numbering, matching replies, 2 s expiry |
| `src/profile/generic.rs` | Standard generic gamepads → Xbox 360 controller (`docs/tests/generic-gamepad.md`) |
| `src/profile/pad.rs` | Stick, trigger and hat scaling shared by the Xbox 360 profiles |
| `src/profile/playstation/` | DS4, DualSense and Edge → their wired USB selves (`docs/tests/playstation.md`) |
| `src/profile/switch/` | Switch Pro Controller and Joy-Con pairs, and the Switch 2 controllers (`gen2.rs`), → a wired Pro Controller (`docs/tests/switch.md`, `docs/tests/switch2.md`) |
| `src/profile/steam.rs` | Steam Controllers (2015 BLE, 2026) → Xbox 360 (`docs/tests/steam.md`) |
| `src/profile/wii.rs` | Wii U Pro Controller → Xbox 360 (`docs/tests/wii.md`) |
| `src/bin/usbip-demo.rs` | Runs the M2 demo |
| `src/bin/tunnel-check.rs` | Opens each node's tunnel (fence, `SYNC`), checks `ERROR` answers, times `PING`; `--watch SECONDS` shows devices and report rates |
| `tests/usbip_enumeration.rs` | Acts as a USB/IP client over TCP |
| `tests/tunnel_vectors.rs` | The tunnel codec against the shared `../protocol/vectors.txt` |

## Build and run

Needs the Rust toolchain from `rust-toolchain.toml`, which rustup installs
automatically. On Windows it also needs the MSVC build tools.

```powershell
cargo build --release
cargo run --release --bin usbip-demo -- mouse
```

The second argument is `mouse` (default) or `x360`. `RUST_LOG=debug` gives
more detail. Attach with `usbip attach -r 127.0.0.1 -b 1-1`; the full test
procedure is `../docs/tests/M2-windows-usbip.md`.

## Checks

These must pass before a change is done (`../docs/CODING_STANDARDS.md` §4):

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```
