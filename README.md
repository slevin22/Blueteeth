# Blueteeth

**Pair a Bluetooth controller, keyboard or mouse once, then use it in any room of your home, while
your PC stays where it is.**

[Download](https://github.com/slevin22/Blueteeth/releases) · [Guide](#documentation) ·
[Supported hardware](#requirements) · [Limitations](#limitations) · [Report a problem](#getting-help)

![The Blueteeth window's Devices page: a table of controllers, a keyboard and a mouse with search and
filters, and one controller's settings open beside it](docs/images/devices-page.jpg)

> [!WARNING]
> **Beta, and vibecoded.** Nearly all of the code, firmware and documentation was written by an
> AI (Claude) under a person's direction, and hasn't had a line-by-line review by a human. It
> handles your input devices, runs on your network and updates firmware. Look it over before you
> rely on it, and use it at your own risk. Settings files may still change between releases.

## How it works

Each room gets a small **node**: a Pico W-class board on a USB extender, or on Wi-Fi with any USB
charger. All nodes act as one Bluetooth adapter, so a controller connects to whichever room it's
in. The node passes its input to the **Blueteeth service** on your PC, and Windows or Linux sees an
ordinary wired controller.

```mermaid
flowchart LR
    C[Controller, keyboard or mouse] -- Bluetooth --> N[Nearest node, in its room]
    N -- USB cable or Wi-Fi, encrypted --> S[Blueteeth service on the PC]
    S -- USB/IP --> W[Windows or Linux sees a normal wired controller]
```

Plain Bluetooth reaches one room. A long USB cable reaches one spot. Blueteeth gives you every room
with one pairing per controller.

### Architecture

Every node shares one Bluetooth address and one set of pairings. The service picks the room,
converts the input, and hands it to Windows or Linux through a USB/IP driver on the same PC. Rumble
and lights go back the same way.

```mermaid
flowchart TB
    D["Controllers, keyboards, mice"] <-->|Bluetooth Classic or LE| N
    subgraph N["Nodes"]
        direction LR
        P["Pico boards<br>USB or Wi-Fi"]
        E["ESP32 boards<br>USB serial or Wi-Fi"]
        A["Software node<br>a PC's own USB adapter"]
    end
    N <--> S["<b>Blueteeth service</b><br>picks the room, converts input"]
    O["Blueteeth on other PCs<br>shared settings and pairings"] <--> S
    S <--> W["Window and tray<br>PC or phone"]
    S <-->|MQTT| H["Home Assistant"]
    S <--> U["USB/IP driver<br>on the same PC"]
    U <--> G["Windows or Linux games<br>see a wired controller"]
```

<details>
<summary><b>Inside the service:</b> the path input takes</summary>

```mermaid
flowchart TB
    L["Node links<br>USB, Wi-Fi, software node"] --> R["Rooms and hand-off<br>holds a device through short gaps"]
    R --> C["Controller profiles<br>convert or pass through"]
    C --> P["Player slots<br>attached in player order"]
    P --> U["USB/IP server<br>virtual wired USB devices"]
    B["Identity and pairings<br>copied to every node"] <--> L
    T["Settings<br>shared between linked PCs"] --> R
    T --> C
    P --> V["Live state<br>window, tray, Home Assistant"]
```

</details>

<details>
<summary><b>Starting up:</b> what the service does first</summary>

```mermaid
flowchart TB
    A["Load saved data<br>settings, keys, pairings, Bluetooth identity"] --> B["Start linked PCs, the window and MQTT"]
    B --> C["Start the USB/IP server<br>clear leftover virtual devices"]
    C --> D["Look for nodes<br>USB, serial, Wi-Fi, software node"]
    D -->|repeats| D
    D --> E["Open a session for each node<br>Wi-Fi nodes prove their key"]
```

</details>

<details>
<summary><b>One device:</b> from waking up to being unplugged</summary>

```mermaid
flowchart TB
    A["Paired device wakes near one or more nodes"] --> B{"Bluetooth LE?"}
    B -->|Yes| C["Service chooses the best node<br>by signal and last room"]
    B -->|"No: Classic devices<br>connect themselves"| D["Node connects it<br>and tells the service"]
    C --> D
    D --> E{"Plays on<br>another PC?"}
    E -->|Yes| F["Send it to that PC,<br>which plugs it in there"]
    E -->|No| G{"Still being held?"}
    G -->|Yes| H["Carry on with the same virtual device<br>games see a pause"]
    G -->|No| I["Build a virtual device<br>and plug it in, in player order"]
    H --> J["Pass input and rumble<br>until the device leaves"]
    I --> J
    J --> K{"Moved, or<br>lost signal?"}
    K -->|Yes| M["Hold it for 5 seconds<br>with all buttons released"]
    K -->|No| X["Unplug it"]
    M -->|Comes back| A
    M -->|Time runs out| X
```

Joy-Con pairs are never held, and the 5 seconds can be changed in the settings.

</details>

## Features

- **One pairing, every room.** Every node shares one Bluetooth address and a copy of every
  pairing. Wake a controller anywhere and it connects there. The strongest room wins, or you can
  prefer the room it used last or nodes plugged into a PC.
- **Your controllers, as games expect them.** Xbox, PlayStation (DualShock 4, DualSense, Edge),
  Switch Pro, Joy-Con (as a pair or one each), Switch 2 and GameCube, Steam and Wii U Pro
  controllers, generic gamepads, keyboards and mice. Each shows up as its matching wired controller,
  so Steam and games use their own support, or as an Xbox 360 controller.
- **Players that stay put.** Player numbers can be automatic or pinned to a controller, and are
  shown on its lights.
- **Run it from anywhere.** A window on the PC, from the tray or at `http://127.0.0.1:47800`, also
  opens from phones and tablets over HTTPS. Sign in with a code shown on the PC, or an account:
  Blueteeth accounts, OpenID Connect (such as Authentik) or LDAP. Admins, Operators and Read-only
  roles control who may change what.
- **Several PCs.** Join PCs into a cluster that shares settings and pairings. Choose where each
  controller plays, and give rooms to whichever PC is on. A button or key you pick can move a
  controller, or a keyboard and mouse together, to the next PC, and the same buttons can work on every
  controller ([quick switching](docs/quick-switching.md)).
- **Home Assistant.** Nodes and devices appear over MQTT. You can see batteries and signal, and
  set players, where a device plays, and its icon and colour. Buttons identify, reconnect and
  forget devices.
- **Safe updates.** Node firmware is signed by your PC and updated from the window, with automatic
  rollback on the Pimoroni board.

The [Guide](#documentation) in the window covers the rest, with flowcharts.

## Requirements

**A PC** running Windows 10 or 11 (64-bit), or Fedora, Debian or Ubuntu. On Windows, Blueteeth
uses [usbip-win2](https://github.com/vadimgrn/usbip-win2) to hand devices to Windows, and the
installer brings it.

**A node for each room:**

| Board | Status | Firmware updates |
|---|---|---|
| [Pimoroni Pico Plus 2 W](https://shop.pimoroni.com/products/pimoroni-pico-plus-2-w) | **Recommended**: used and tested every day | From the window, signed, with automatic rollback |
| Raspberry Pi Pico 2 W | Builds; not yet tested on hardware | From the window |
| Raspberry Pi Pico W | Builds; not yet tested on hardware | USB drive (BOOTSEL) only |
| M5Stack ATOM U (ESP32) | Works; fine for mice and keyboards, not ideal for controllers; personal, non-commercial use only | From the window |
| A PC's spare USB Bluetooth adapter with a Realtek RTL8761B chip ([which ones](docs/software-node.md)) | Works on Windows; new on Linux, not yet tried with a real adapter | With Blueteeth |

**For controllers, get the Pimoroni Pico Plus 2 W** (an RP2350 board). An ESP32 on Wi-Fi shares one
radio between Wi-Fi and Bluetooth in a way that still holds input up now and then: a mouse or
keyboard copes, a game shows it ([why](docs/esp32.md#what-its-good-for)).

Each node needs a USB cable to a PC (an extender reaches other rooms), or power and your 2.4 GHz
Wi-Fi. Details: [boards](docs/boards.md), [ESP32](docs/esp32.md),
[PC adapter](docs/software-node.md).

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

1. Download `Blueteeth-<version>-setup.exe` from the
   [latest release](https://github.com/slevin22/Blueteeth/releases/latest) and run it. It installs
   for your user, without administrator rights.
2. If usbip-win2 isn't installed yet, the setup installs it. Windows asks for administrator
   approval once, USB devices drop out for a moment, and Windows needs a restart afterwards.
3. Open Blueteeth from its tray icon. Hold the board's **BOOTSEL** button while you plug it in, then
   press **Firmware → Flash Blueteeth**. The board restarts as a node, and **Nodes** shows it
   online.
4. Put the controller in pairing mode and press **Pair → Start looking**.

You should see it on the **Devices** page as connected, and games see a wired controller. To add a
room, flash another board and plug it in there, or give it your Wi-Fi on its **Nodes** page.

**Fedora, Debian and Ubuntu:** install the `.rpm` or `.deb` from the same release. The service
runs as a systemd system service, started at boot. It needs no desktop: see
[Headless server](docs/headless.md).

**Phones and tablets** open the window over HTTPS on port 47801. Turn on **Open this window from
phones and tablets** under **Network → Access**. On Windows, allow the port on private networks:

```powershell
netsh advfirewall firewall add rule name="Blueteeth window (HTTPS)" dir=in action=allow protocol=TCP localport=47801 profile=private
```

Upgrading from a Roamba build (the name before 2026-12-16)? Settings, pairings and keys move by
themselves: see [docs/rename.md](docs/rename.md).

## Limitations

- **Headphones and speakers only play:** no microphones. They lag by 200 to 300 ms, as Bluetooth
  headphones do, and need a node with a Pico 2 board or a PC's own Bluetooth (not a Pico W or an
  ESP32), one pair for each node. New and not yet tested on hardware.
- **Room choosing steers Bluetooth LE devices** (Xbox controllers, most keyboards and mice).
  Classic devices (PlayStation, Switch, Wii U) connect to whichever node they reach first.
- **Moving a device mid-game to a better room** is experimental and off by default.
- **Pico 2 W and Pico W** build but haven't been tested on hardware yet.
- **The ESP32 node and the PC-adapter node** are for personal, non-commercial use only (their
  Bluetooth library's licence).
- **The PC-adapter node** works only with Realtek RTL8761B adapters. On Linux it has only been
  tested with an emulated adapter.
- **It doesn't pass devices on to other Bluetooth receivers** ([docs/bt-passthrough.md](docs/bt-passthrough.md)).
  Controllers reach a Switch by USB instead, through a Pimoroni Pico Plus 2 W plugged into it. Tried on a Switch 2 with
  one player at a time ([docs/console-usb-plan.md](docs/console-usb-plan.md)).
- **Security trade-offs:** phone access opens an HTTPS port on your network, and nodes on Wi-Fi
  talk to the PC over your network (encrypted). Both are off until you turn them on.

## Security in brief

- Wi-Fi links between nodes and the PC are encrypted and authenticated, with fresh keys for every
  connection.
- Nodes install only firmware signed by your PC's key, and never an older version.
- Blueteeth's data folder is readable only by you. Link keys, Wi-Fi passwords and the window token
  are never logged.
- On the PC, the window gives full control to its administrators only. Other accounts see and move
  devices.
- A node holds your Wi-Fi password and pairings unencrypted. Before giving one away,
  [erase it](docs/boards.md#giving-a-node-away-or-losing-one).
- Switch 2 controllers connect without encryption, because they refuse Bluetooth's own pairing.
  Somebody nearby who copies one's address could send gamepad input in its place, not type.
- The window answers only on the PC unless phone access is on. Phone access needs a sign-in, and
  roles limit what each account may change.

## Documentation

| To | Read |
|---|---|
| Learn the window, step by step | The **Guide** page in the window (each page's **?** opens its part) |
| Set up phones, tablets and account sign-in | [Phone access](docs/lan-window.md) · [Who may connect](docs/network-access.md) · [Play with a phone](docs/phone-controller.md) · [Sign-in, roles, Authentik](docs/sign-in.md) |
| Run a server without a desktop | [Headless server](docs/headless.md) |
| Connect Home Assistant | [MQTT](docs/mqtt.md) |
| Use several PCs | [Quick switching](docs/quick-switching.md) · [Clusters](docs/clustering.md) · [Several computers](docs/multi-computer.md) |
| Understand room choosing | [Room choosing](docs/room-choosing.md) · [Coverage map](docs/coverage.md) |
| Update nodes | [Signed updates](docs/ota.md) |
| Use a PC's own adapter as a node | [Software node](docs/software-node.md) |
| Build, test and package | [Building](docs/building.md) · [Packaging](docs/packaging.md) · [Releases](docs/releases.md) |
| Read the design | [Plan](docs/plan.md) · [Window plan and glossary](docs/gui-plan.md) · [Node protocol](protocol/tunnel.md) |

## Getting help

- **Something not working?** Start with **Guide → When something's wrong** in the window. Then
  check the **Log** page and its **Problems** filter.
- **Report a bug** in [GitHub Issues](https://github.com/slevin22/Blueteeth/issues). Attach the file
  from **Log → Save diagnostics…**, which leaves out keys and passwords, and say which board and
  controller you use.
- **Security problems:** report them privately through GitHub's
  [security advisories](https://github.com/slevin22/Blueteeth/security/advisories/new), not in a
  public issue.

## Contributing

Issues and pull requests are welcome. Building and testing are in
[docs/building.md](docs/building.md), and the coding rules are in
[docs/CODING_STANDARDS.md](docs/CODING_STANDARDS.md). Commits follow Conventional Commits, and
every change needs `cargo clippy` and the tests to pass.

## Licence

Blueteeth is licensed under the [GNU General Public License, version 3](LICENSE), with an
[additional permission](LICENSE-EXCEPTION.txt) that lets the node firmware be combined with the
Bluetooth and Wi-Fi libraries it needs. Version 0.1.0 was released under the MIT licence.

- **BTstack**, the nodes' Bluetooth library, is free for non-commercial use only, except on
  Raspberry Pi's chips. So the ESP32 firmware and the software node are for personal,
  non-commercial use only. The Pico firmware isn't limited this way.
- **Realtek's firmware**, for the PC-adapter node, ships unmodified from linux-firmware under
  Realtek's licence: binary redistribution only, with its notice. Its patent licence covers only
  use with an open-source operating system.
- **usbip-win2**, bundled with the Windows installer, is BSD 2-Clause licensed. Its notice and
  source link are in the installer and in [docs/packaging.md](docs/packaging.md).
- Third-party licences are listed with each release.

Xbox, PlayStation, DualSense, Nintendo Switch, Joy-Con, Steam and Raspberry Pi are trademarks of
their owners. Blueteeth isn't affiliated with or endorsed by any of them.
