# Roamba service

The host-side program of Roamba (see `../docs/plan.md`). It will talk to the
nodes over USB and present each Bluetooth device as a virtual device: USB/IP
on Windows, uhid on Linux.

**Current state:** the M2 spike. A USB/IP server on 127.0.0.1 serves demo
devices (a mouse that moves in a circle, an Xbox 360 controller) to
usbip-win2 or Linux `usbip attach`. M4 is under way: `src/tunnel/` implements the
tunnel protocol (`../protocol/tunnel.md`) and `tunnel-check` uses it to talk to
nodes. The service itself doesn't use the tunnel yet.

## Layout

| Path | Purpose |
|---|---|
| `src/usbip.rs` | USB/IP wire format, encode/decode only |
| `src/descriptors.rs` | USB descriptor builders |
| `src/device.rs` | A virtual USB device: control requests, interrupt queues |
| `src/server.rs` | USB/IP TCP server |
| `src/demo_devices.rs` | The M2 demo mouse and Xbox 360 pad |
| `src/tunnel/` | The node tunnel protocol: `frame` (frames, CRC, stream reader) and `message` (payloads) |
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
