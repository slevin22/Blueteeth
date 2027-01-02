# Blueteeth

**Pair a Bluetooth controller, keyboard or mouse once, then use it in any room of your home, on any of
your PCs, your Switch or your TV box.**

[Download](https://github.com/slevin22/Blueteeth/releases) · [Documentation](#documentation) ·
[Supported hardware](#requirements) · [Limitations](#limitations) ·
[Issues](https://github.com/slevin22/Blueteeth/issues)

![The Blueteeth window's map: controllers, a keyboard, a mouse and headphones, each with a coloured line
through the node in its room to the PC it plays on, with a TV box and a Switch beside them](docs/images/map.jpg)

> [!WARNING]
> **Vibecoded.** Nearly all of the code, firmware and documentation was written by an
> AI (Claude) under a person's direction, and hasn't had a line-by-line review by a human. It
> handles your input devices, runs on your network and updates firmware. Look it over before you
> rely on it, and use it at your own risk.

## Features

- **Pair once, play in every room.** Put a small node in each room. A controller you wake connects to
  the one near you, with nothing to pair again.
- **Choose where it plays.** Send any controller, keyboard or mouse to another PC, a Nintendo Switch or a
  TV, from the window or with a button you pick.
- **Your controllers work as games expect.** Xbox, PlayStation, Switch, Switch 2, Steam and Wii U
  controllers show up as the matching wired one, with rumble, motion and player lights where it has them.
- **It follows you.** When a game starts, or you carry a controller into another room, automations can move
  it to the right PC by themselves.
- **See every path.** A live map, on your own floor plan if you draw one, shows which node and PC each
  device goes through and where the signal is weak.
- **It's yours to run.** No cloud and no account. Use the window from any phone or PC, join several
  servers that carry on without each other, and connect Home Assistant.

[Everything it does](docs/features.md)

**Why not a long USB cable, or moving the adapter?** A USB extender with a Bluetooth adapter covers one
more room, and each controller has to be paired again with every adapter. Blueteeth's nodes all look like the
same adapter, so one pairing counts everywhere. If you only play in one room, near one PC, you don't need it.

## How it works

Each room gets a **node**: a small Pico board on a USB extender, or on Wi-Fi with any USB charger. The node
passes its devices' input to the **Blueteeth service** on your PC, and Windows or Linux sees an ordinary
wired controller.

```mermaid
flowchart LR
    C[Controller, keyboard or mouse] -- Bluetooth --> N[Node in the same room]
    N -- USB cable or encrypted Wi-Fi --> S[Blueteeth service on a PC]
    S --> W[A PC, as a wired controller]
    S -- through a node --> T[Switch or TV box]
```

More diagrams: [how Blueteeth works](docs/how-it-works.md).

## Requirements

**A PC** running 64-bit Windows 10 or 11, or Fedora, Debian or Ubuntu. On Windows, Blueteeth
uses [usbip-win2](https://github.com/vadimgrn/usbip-win2) to hand devices to Windows, and the
installer brings it.

**A node for each room.** The recommended board costs about $20, and the Raspberry Pi ones less than $10:

| Board | Status | Firmware updates |
|---|---|---|
| [Pimoroni Pico Plus 2 W](https://shop.pimoroni.com/products/pimoroni-pico-plus-2-w) | **Recommended**: used every day | From the window, signed, with automatic rollback |
| Raspberry Pi Pico 2 W | Builds; not yet tested on hardware | From the window, signed, with automatic rollback |
| Raspberry Pi Pico W | Builds; not yet tested on hardware | USB drive (BOOTSEL) only |
| M5Stack ATOM U (ESP32) | Works for mice and keyboards; [not ideal for controllers](docs/esp32.md#what-its-good-for); personal, non-commercial use only | From the window |
| A PC's spare USB Bluetooth adapter with a Realtek RTL8761B chip ([which ones](docs/software-node.md)) | Works on Windows; on Linux not yet tried with a real adapter; personal, non-commercial use only | With Blueteeth |

Each node needs a USB cable to a PC, or power and your 2.4 GHz Wi-Fi. Other ESP32 kinds (S2, S3, C3, C6)
don't work. Details: [boards](docs/boards.md).

**What can play where:**

| On | It needs | Status |
|---|---|---|
| A PC | Blueteeth on it | Used every day |
| Nintendo Switch or Switch 2, by USB | A Pimoroni Pico Plus 2 W on Wi-Fi, plugged into it | Tried on a Switch 2 with one player |
| Nintendo Switch, by Bluetooth | A Pico 2 W or Pimoroni node just for that, and another for your controllers | Not yet tried on a console |
| Google TV or Android TV box | A Pico node or PC adapter near it, or your network (keys only) | Works on one box so far |
| Apple TV | A Pico node or PC adapter near it, or your network (keys only) | Not tried on a real one |
| Fire TV | A Pico node or PC adapter near it | Not tried on a real one |
| Samsung, LG, Hisense (older VIDAA) and Roku TVs | Your network (keys only) | Not tried on real ones |
| Xbox 360 and later, PlayStation 4 and 5 | | Can't work by USB: they take only controllers with their maker's security chip |

### Printable cases

| Pimoroni Pico Plus 2 W | Raspberry Pi Pico W |
|---|---|
| ![Orange and grey case with BOOT and RESET buttons in the lid](hardware/cases/pictures/pico-plus-2-w-case.png) | ![Orange and grey case with a BOOT button in the lid](hardware/cases/pictures/pico-w-case.png) |
| [Print file (3MF)](hardware/cases/pico-plus-2-w-case.3mf) | [Print file (3MF)](hardware/cases/pico-w-case.3mf) |

Small snap-together cases that hang from the USB cable, with buttons in the lid. Each has a slim tray for
a bare board and a deep one for a board with header pins. The Pimoroni case has been
printed and works well. **The Pico W case hasn't been printed yet.** See
[printing and assembly](hardware/cases/README.md).

## Install

### Windows

1. Download `Blueteeth-<version>-setup.exe` from the
   [latest release](https://github.com/slevin22/Blueteeth/releases/latest) and run it. Windows asks for
   administrator approval, as Blueteeth runs as a service.
2. Restart if it asks. If usbip-win2 wasn't installed yet, the setup adds it, and USB devices drop out for a
   moment.
3. Open Blueteeth from its tray icon and go to **Nodes → Set up and update**. Hold the board's **BOOTSEL**
   button while you plug it in, then press **Flash Blueteeth**. It restarts as a node in about 20 seconds.
4. Go to **Devices → Pair**, put the controller in pairing mode and press **Start looking**. Pick it and press
   **Pair**.

**Devices** now shows it as connected, and games see a wired controller. For another room, flash another
board and plug it in there, or enter your Wi-Fi on its page under **Nodes** and power it from any charger.

### Fedora, Debian and Ubuntu

Download the package from the same release, then install it:

```bash
sudo dnf install ./blueteeth-*.rpm     # Fedora
sudo apt install ./blueteeth_*.deb     # Debian and Ubuntu
```

It runs as a system service, started at boot. Continue from step 3. Without a desktop, see
[headless server](docs/headless.md).

**Next:** the **Guide** page in the window goes through everything, step by step.

![The Devices page: a table of controllers, a keyboard, a mouse and headphones with their status, battery, the
PC each plays on, its node and signal, and search, filters and groups above it](docs/images/devices-page.jpg)

## Limitations

- **Classic Bluetooth devices choose their node themselves.** PlayStation, Switch and Wii U controllers connect
  to whichever node they reach first. Blueteeth steers only Bluetooth LE devices, such as Xbox controllers and
  most keyboards and mice.
- **It isn't made for walking while you play.** A device moves to another room's node when it reconnects.
  Moving it mid-game is experimental and off by default.
- **Headphones lag** by 200 to 300 ms, which video players make up for and games don't. They connect by
  themselves when switched on only if a node can recognise their Bluetooth LE signal, which not all have.
- **Their microphones are blocked on Windows:** a fault in its USB/IP driver can crash the PC. On Linux
  they need a Pico 2 board, and haven't been tried on hardware.
- **Wi-Fi nodes depend on your Wi-Fi.** For the steadiest input, use USB.
- **Hisense TVs from about 2022** with its own system (VIDAA) mostly let no other app in.
- **Security trade-offs:** using the window from other devices opens an HTTPS port on your network, and a node
  holds your Wi-Fi password and pairings unencrypted, so [erase it](docs/boards.md#giving-a-node-away-or-losing-one)
  before you give it away. Switch 2 controllers connect without encryption. More: [security](docs/security.md).

## Documentation

| To | Read |
|---|---|
| Learn the window | The **Guide** page in it (each page's **?** opens its part) |
| See everything it does | [Features](docs/features.md) |
| Play on a console or TV | The Guide's **Play on a console** and **Control a TV box** · [phone as a controller](docs/phone-controller.md) |
| Move devices by button or by themselves | [Quick switching](docs/quick-switching.md) · [Automations](docs/automations.md) · [Button profiles](docs/button-profiles.md) |
| Use phones, tablets and accounts | [Phone access](docs/lan-window.md) · [Who may connect](docs/network-access.md) · [Sign-in and roles](docs/sign-in.md) |
| Run several PCs, or one without a desktop | [Clusters](docs/clustering.md) · [Headless server](docs/headless.md) |
| Connect Home Assistant | [MQTT](docs/mqtt.md) |
| Place nodes well | [Coverage](docs/coverage.md) · [Room choosing](docs/room-choosing.md) |
| Build and change it | [Building](docs/building.md) · [How it works](docs/how-it-works.md) · [Node protocol](protocol/tunnel.md) · [Packaging](docs/packaging.md) |

## Getting help

- **Something not working?** Open **Diagnose** in the window: it says what is wrong and what to do. The
  Guide's **When something's wrong** goes through the usual causes.
- **Report a bug or ask** in [GitHub Issues](https://github.com/slevin22/Blueteeth/issues). Say which board and
  controller you use, and attach the file from **Diagnose → Log → Save diagnostics**, which leaves out keys and
  passwords.
- **Security problems:** report them privately through GitHub's
  [security advisories](https://github.com/slevin22/Blueteeth/security/advisories/new).

## Status

Version 1.0. PCs, the recommended board and the common controllers are in daily use. Parts that haven't been tried on
real hardware yet are marked as such here and under [features](docs/features.md). This page describes the newest code:
[releases](https://github.com/slevin22/Blueteeth/releases) say what each one has. Test builds are on the **Dev**
channel, under **Settings → Updates**. Upgrading from Roamba, its name before 2026-12-16? Settings and pairings
[move by themselves](docs/rename.md).

## Contributing

Issues and pull requests are welcome. See [building and testing](docs/building.md) and the
[coding rules](docs/CODING_STANDARDS.md). Commits follow Conventional Commits, and every change needs
`cargo clippy` and the tests to pass.

## Licence

Blueteeth is licensed under the [GNU General Public License, version 3](LICENSE), with an
[additional permission](LICENSE-EXCEPTION.txt) that lets the node firmware be combined with the
Bluetooth and Wi-Fi libraries it needs. Version 0.1.0 was released under the MIT licence.

- **BTstack**, the nodes' Bluetooth library, is free for non-commercial use only, except on
  Raspberry Pi's chips. So the ESP32 firmware and the software node are for personal,
  non-commercial use only. The Pico firmware isn't limited this way.
- **cyw43439-btpatch**, which the Pico 2 firmware loads into its radio for microphones, is Apache 2.0
  licensed (`firmware/third_party/cyw43439-btpatch`).
- **Realtek's firmware**, for the PC-adapter node, ships unmodified from linux-firmware under
  Realtek's licence: binary redistribution only, with its notice. Its patent licence covers only
  use with an open-source operating system.
- **usbip-win2**, bundled with the Windows installer, is BSD 2-Clause licensed. Its notice and
  source link are in the installer and in [docs/packaging.md](docs/packaging.md).
- Third-party licences are listed with each release.

Xbox, PlayStation, DualSense, Nintendo Switch, Joy-Con, Steam and Raspberry Pi are trademarks of
their owners. Blueteeth isn't affiliated with or endorsed by any of them.
