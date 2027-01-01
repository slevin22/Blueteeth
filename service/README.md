# Blueteeth service

The program on a PC or server: it talks to the nodes over USB or Wi-Fi, decides where each
Bluetooth device plays, and presents it there as a virtual USB device (USB/IP: usbip-win2 on
Windows, vhci on Linux). It also serves the Blueteeth window and the phone controller.

## Where to look

The service is several crates, each built on the ones above it. `../docs/service-crates.md` has
the diagrams: who uses whom, a button press from controller to game, and a setting from the
window to every server.

| Crate | Has | Start at |
|---|---|---|
| `core/` | The link to the nodes (`tunnel/`), firmware images and updates, keys, private files | `tunnel/message.rs`: what nodes and service say to each other |
| `devices/` | Virtual USB devices (`device.rs`, `server.rs`), how each device is presented (`profile/`), consoles, player numbers | `profile/mod.rs` |
| `config/` | `config.toml` and the rules in it: automations, rooms, looks, sign-in | `settings.rs` |
| `cluster/` | Joined computers, and what they share | `computers/mod.rs` |
| `src/` | The window's server (`web/`), MQTT (`mqtt/`), upgrades (`upgrade/`) | `web/http.rs` |
| `src/bin/blueteeth-service/` | The program itself: nodes, sessions, presenting, routing | `main.rs`, then `session.rs` |
| `platform/` | Windows calls that need `unsafe` | `src/lib.rs` |
| `web/` | The window: plain JavaScript, no build step. A page each in `web/pages/`, listed in `web/app.js` | `web/app.js`, `web/dom.js` |

Inside the program, one node's session (`session.rs`) is a loop: what is due
(`Session::run`), then one message from the node (`session/messages.rs`, input reports in
`session/input.rs`). `presenting.rs` keeps the devices it shows on this PC, `routing.rs` those
that play on another.

A request to the window goes through `web/http/checks.rs` (who asks), `web/http/routes.rs`
(what it is) and `Window::answer` in `web/http.rs`, which calls the module for its subject.

Tests are beside the code, in a file of their own where they're long (`tests.rs` in the folder
named after the module). Other programs: `usbip-demo` (a demo mouse or controller without any
hardware) and `tunnel-check` (opens each node's tunnel and times it).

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
