# Building Blueteeth from source

**Service and tray** (Rust; the toolchain version is pinned in `rust-toolchain.toml`):

```powershell
cd service; cargo build --release
```

```powershell
cd tray; cargo build --release
```

`blueteeth-service --no-attach` runs without attaching devices to Windows or Linux, which is useful
for testing.

**Firmware** (C, Pico SDK 2.2.0, Arm GNU Toolchain 14.2, CMake, Ninja):

```powershell
cd firmware; cmake --preset pimoroni; cmake --build --preset pimoroni
```

Presets: `pimoroni`, `pico2_w`, `pico_w`, plus `linux-*` versions. Builds go to
`~/.cache/blueteeth/firmware/<preset>/`. The firmware embeds the update-signing public key from
`firmware/signing/`.

BTstack and lwIP aren't the SDK's copies. `firmware/libs.cmake` names their versions: a release
each, plus later fixes from upstream. The first build fetches them into
`~/.cache/blueteeth/libs/` (needs git and the internet), and every build checks them by hash. All
node kinds use them; the ESP32 has ESP-IDF's lwIP with the same fixes added. They read what
strangers in radio range and on the network send, so look for newer releases before each Blueteeth
release.

**Tests:**
- Service and tray: `cargo test` and `cargo clippy --all-targets -- -D warnings`. The service is
  several crates (docs/CODING_STANDARDS.md §2.1): `cargo test -p blueteeth-devices` tests one.
- Firmware logic on the PC: `firmware/tests`, preset `host`, then `ctest --preset host`.

**Releases:**
- `packaging/build-release.ps1` builds the installer and the firmware for every board.
- `packaging/test-release.sh --firmware <build-release's firmware folder>` builds the Linux
  packages in Podman or Docker containers, and checks that each installs and runs.
- Other boards and Linux are built only for releases. See [packaging.md](packaging.md).

**Scripts:**
- `packaging/check.ps1` runs only the checks that the changed files need. It compares with `main`
  (`-Base <ref>` for another, `-All` for everything). Tests run only when asked for, with
  `-Tests <filter>`. Firmware commands are printed, or run with `-Firmware`.
- `packaging/set-version.ps1 -Version X.Y.Z` sets the version in the three `Cargo.toml` files and
  both lock files. `-WhatIf` only prints what would change.

**Looking at window changes** needs no rebuild of the service. Serve `service/web` with any static
file server, for example `python -m http.server 8790 --bind 127.0.0.1 --directory service/web`,
and open <http://127.0.0.1:8790/?demo>. That shows made-up data (`service/web/demo.js`), so reload
the page to see a change.

## Where things are

| Path | What |
|---|---|
| `firmware/` | Node firmware (C: BTstack, TinyUSB, lwIP, mbedtls) |
| `service/` | Blueteeth service (Rust): nodes, USB/IP, the window, MQTT, other computers |
| `service/web/` | The window (plain HTML, CSS and JS, built into the service) |
| `tray/` | Tray app (Rust) |
| `protocol/` | Node ↔ service protocol and test vectors |
| `packaging/` | Installer, `.deb`/`.rpm`, release scripts, container tests |
| `docs/` | Design and how-tos |
