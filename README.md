# Blueteeth

> [!WARNING]
> **This project is vibecoded.** Nearly all of the code, firmware and documentation was written by
> an AI (Claude) under a person's direction, and hasn't had a line-by-line review by a human. It
> handles your input devices, runs on your network and updates firmware. Look it over before you
> rely on it, and use it at your own risk.

Pair a Bluetooth controller, keyboard or mouse once, then use it in any room. Your PC stays where
it is.

Each room has a small **node**: a Pico W-class board on a USB extender or on Wi-Fi. All nodes
appear as one Bluetooth adapter, so a device connects to whichever room it's in. The node passes
the device's input to the **Blueteeth service** on the PC. To Windows or Linux, the device looks like
a normal wired one.

```mermaid
flowchart LR
    C[Controller, keyboard or mouse] -- Bluetooth --> N[Nearest node, in its room]
    N -- USB cable or Wi-Fi, encrypted --> S[Blueteeth service on the PC]
    S -- USB/IP --> W[Windows or Linux sees a normal controller]
```

## What it does

- **One pairing, every room.** Every node uses the same Bluetooth address and keeps a copy of
  every pairing.
- **Choosing a room.** If a device wakes within range of two rooms, the stronger or preferred room
  takes it. A dropped controller is held for a while, so it can come back in any room.
- **Controllers that just work:**
  - Xbox, PlayStation (DualShock 4, DualSense, Edge), Switch Pro, Joy-Con (together or on their own).
  - Switch 2 controllers and GameCube, Steam controllers, Wii U Pro, and generic gamepads.
  - Keyboards and mice.

  Controllers can show up as the matching wired controller or as an Xbox 360 controller.
- **Players.** Player numbers can be assigned automatically or pinned, and are shown on the
  controller's lights.
- **A window to run it.** It opens from the tray or in the browser at `http://127.0.0.1:47800`.
  You can also open it from a phone over HTTPS with a sign-in code. It includes a short guide with
  flowcharts.
- **Nodes:**
  - Firmware updates are signed by your PC, and a node never accepts an older version.
  - Each node has its own read-only status page, and can be set up on Wi-Fi without a PC.
- **More than one computer.** Other Blueteeth computers can borrow devices with a join code.
- **Home Assistant.** Nodes and devices can show up in Home Assistant over MQTT, and accept
  commands from it.

## Hardware

| Board | Status | Firmware updates |
|---|---|---|
| Pimoroni Pico Plus 2 W | Used and tested every day | From the window, signed, with automatic rollback |
| Raspberry Pi Pico 2 W | Builds; not yet tested on hardware | From the window, like the Pimoroni |
| Raspberry Pi Pico W | Builds; not yet tested on hardware | USB drive (BOOTSEL) only |

Details are in [docs/boards.md](docs/boards.md).

### A PC's own Bluetooth adapter as a node

A spare USB Bluetooth adapter on a PC that runs Blueteeth can be a node too, with no Pico. A small
program, the **software node** (`blueteeth-pc`), runs the adapter, and the service starts it like
any other node. Windows keeps its own Bluetooth on the PC's other adapter.

**Tested and working** with this Realtek RTL8761BU adapter, USB ID `2C0A:8761`:
[amazon.com/dp/B0F1G6XT38](https://www.amazon.com/dp/B0F1G6XT38). Listings can change the chip
inside, so check the USB ID when it arrives. It pairs and reconnects Xbox controllers (Bluetooth
LE) and Switch Pro controllers (Classic), at about 67 reports a second. It's set up by hand, not
from the window, one adapter per PC.

Update the controller's own firmware first. Before an update, the Xbox controller tested advertised
too briefly to reconnect reliably through this adapter.

**Windows**

1. If you use Bluetooth on this PC, keep it on the PC's other adapter. Windows can't use the one
   you give to Blueteeth.
2. Switch the adapter to the WinUSB driver: run [Zadig](https://zadig.akeo.ie), pick
   **Options → List All Devices**, choose the device whose USB ID reads `2C0A 8761` (check it:
   changing the wrong device can stop it working), choose **WinUSB** and **Replace Driver**.
3. The software node and Realtek's firmware for the adapter come with the installer, in the
   `software-node` folder where Blueteeth is installed: `blueteeth-pc.exe`, `rtl8761bu_fw` and
   `rtl8761bu_config` (linux-firmware's `.bin` files under the names BTstack looks for; firmware version 0x09A98A6B, unmodified from linux-firmware commit
   `45dc5f0b8e2f`, the version our tests passed on). The software node is for personal,
   non-commercial use only (see Licence). The newer 0xDFC6D922 is reported to cause frequent
   reconnects with Xbox controllers and hasn't been tested since the controller's update.
4. Building it yourself instead: from `firmware/pc` with the Visual Studio build tools and BTstack
   at the Pico SDK 2.2.0 commit, with `-DBLUETEETH_PC_TUNNEL=ON`; the commands are in
   `firmware/pc/README.md`. Run `blueteeth-pc` with no options: it lists the adapters it can use,
   with each one's device path.
5. Add the adapter to `adapters.toml`, beside the service's `config.toml`, and restart the
   service. The file is read only when the service starts, and a misspelt key stops every adapter
   from starting.

   ```toml
   [[adapter]]
   program  = 'C:\path\to\blueteeth-pc.exe'
   device   = '<the device path it listed>'
   data     = 'C:\path\to\its\own\data\folder'
   firmware = 'C:\path\to\the\realtek\files'
   log      = 'C:\path\to\node.log'          # optional
   ```

   - **The data folder** holds the adapter's pairings. It must be new or empty; the program makes
     it private to the account that creates it. Each adapter needs its own.
   - **When Blueteeth runs as the Windows service**, the program, the firmware folder and the data
     folder must be usable by the service's account.

   It then appears on the Nodes page like a node on USB, takes the shared address, and pairs and
   plays like any other node.

To give the adapter back to Windows: in Device Manager, find it under **Universal Serial Bus
devices**, **Uninstall device** with "remove the driver" ticked, then **Action → Scan for hardware
changes**.

**Linux:** not yet. The software node is built for Windows only for now. On Linux the adapter
still works as an ordinary Bluetooth adapter, with the kernel's `btusb` driver and the
`rtl8761bu` files from linux-firmware (most distributions install them already).

**Other adapters.** Only `2C0A:8761` is accepted today; any other adapter needs its USB ID added
and a test first. Our best guess at what will work: other RTL8761B-family adapters (RTL8761BU,
RTL8761BUV), sold as "Bluetooth 5.0" or "5.1" USB adapters, such as the TP-Link UB500, because
they use the same chip and firmware. Newer RTL8761CU adapters ("Bluetooth 5.3") need different
firmware and are untested. Adapters with Broadcom, CSR, Intel or other chips aren't supported.

Details: [docs/pc-adapter-plan.md](docs/pc-adapter-plan.md).

## Install

Releases are on [GitHub](https://github.com/slevin22/Blueteeth/releases). Upgrading from a Roamba
build (the project's name before 2026-12-16)? Your settings, pairings and keys move to the new
folders by themselves; see [docs/rename.md](docs/rename.md).

**Windows 10/11**
1. Run `Blueteeth-<version>-setup.exe`. Blueteeth installs for your user only, with no administrator
   rights, and can start with Windows.
2. If [usbip-win2](https://github.com/vadimgrn/usbip-win2) isn't installed, the setup installs
   the copy it bundles: Windows asks for administrator approval once, USB devices drop out for a
   moment, and Windows needs a restart afterwards. If an older usbip-win2 is installed, the setup
   offers to update it. If you decline, Blueteeth still installs, and you can get usbip-win2 from its
   [releases page](https://github.com/vadimgrn/usbip-win2/releases) later. Uninstalling Blueteeth
   leaves usbip-win2 installed.
3. Open the window from the tray icon. To set up your first node, go to **Firmware → Flash
   Blueteeth** with the board plugged in and BOOTSEL held.

**Fedora / Debian / Ubuntu:** install the `.rpm` or `.deb`. The service runs as a systemd user
service, and USB devices attach through a small system unit allowed by polkit.

To open the window from phones and tablets on Windows, allow its HTTPS port on private networks:

```powershell
netsh advfirewall firewall add rule name="Blueteeth window (HTTPS)" dir=in action=allow protocol=TCP localport=47801 profile=private
```

## Build from source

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

**Tests:**
- Service and tray: `cargo test` and `cargo clippy --all-targets -- -D warnings`.
- Firmware logic on the PC: `firmware/tests`, preset `host`, then `ctest --preset host`.

**Releases:**
- `packaging/build-release.ps1` builds the installer and the firmware for every board.
- `packaging/test-release.sh` tests the Fedora, Debian and Ubuntu packages, and runs a
  three-computer network test, in Podman or Docker containers.
- Other boards and Linux are built only for releases. See [docs/packaging.md](docs/packaging.md).

## Layout

| Path | What |
|---|---|
| `firmware/` | Node firmware (C: BTstack, TinyUSB, lwIP, mbedtls) |
| `service/` | Blueteeth service (Rust): nodes, USB/IP, the window, MQTT, other computers |
| `service/web/` | The window (plain HTML, CSS and JS, built into the service) |
| `tray/` | Tray app (Rust) |
| `protocol/` | Node ↔ service protocol and test vectors |
| `packaging/` | Installer, `.deb`/`.rpm`, release scripts, container tests |
| `docs/` | Design and how-tos |

## Docs

| Doc | About |
|---|---|
| [docs/plan.md](docs/plan.md) | The design: goals, architecture, milestones |
| [docs/gui-plan.md](docs/gui-plan.md) | The window, its settings and its glossary of terms |
| [protocol/tunnel.md](protocol/tunnel.md) | The node ↔ service protocol |
| [docs/ota.md](docs/ota.md) | Signed firmware updates and resets |
| [docs/room-choosing.md](docs/room-choosing.md) | How a device's room is chosen |
| [docs/multi-computer.md](docs/multi-computer.md) | Several Blueteeth computers |
| [docs/lan-window.md](docs/lan-window.md) | Opening the window from phones and tablets |
| [docs/mqtt.md](docs/mqtt.md) | Home Assistant over MQTT |
| [docs/boards.md](docs/boards.md) | Supported boards |
| [docs/packaging.md](docs/packaging.md) · [docs/releases.md](docs/releases.md) | Packaging, releases, update check |
| [docs/rename.md](docs/rename.md) | The renames, from Roamba and Roam BT: what changed, what kept the old name and why, moving the data |
| [docs/CODING_STANDARDS.md](docs/CODING_STANDARDS.md) | Coding standards |

## Security in brief

- **Links:** Wi-Fi links between nodes and the PC are encrypted and authenticated, with fresh keys
  for every connection.
- **Firmware updates:** nodes install only firmware signed by your PC's key.
- **Your data:** Blueteeth's data folder is readable only by you, and secrets are kept apart in it.
  Link keys, Wi-Fi passwords and the window token are never logged.
- **The window:** it answers only on this PC unless you turn on phone access, which needs a
  sign-in code.

## Licence

Blueteeth is licensed under the [GNU General Public License, version 3](LICENSE), with an
[additional permission](LICENSE-EXCEPTION.txt) that lets the node firmware be combined with the
Bluetooth and Wi-Fi libraries it needs. One of them, BTstack, is free for **non-commercial use
only** except on Raspberry Pi's chips. So the ESP32 firmware (`docs/esp32.md`) and the software
node (`blueteeth-pc`, a PC's own adapter as a node) are for **personal, non-commercial use only**;
the Pico firmware isn't limited this way. The software node loads Realtek's firmware onto its
adapter: it's shipped unmodified from linux-firmware under Realtek's licence (redistribution in
binary form only, with its notice; no reverse engineering; its patent licence covers only use with
an open-source operating system). Version 0.1.0 was released under the MIT licence.

Third-party licences are listed with
each release. The Windows installer bundles usbip-win2, which is BSD 2-Clause licensed; its
notice and source link are in the installer and in [docs/packaging.md](docs/packaging.md).
