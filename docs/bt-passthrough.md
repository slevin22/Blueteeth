# Bluetooth pass-through: research, 2026-12-18

**Built since, in two other forms:** a node as a Bluetooth controller
([bt-console-plan.md](bt-console-plan.md), firmware 0.26.0) and as a TV box's remote
([tv-plan.md](tv-plan.md), firmware 0.25.0). By USB: [console-usb-plan.md](console-usb-plan.md).
This is the research from before.

The owner asked whether a node could pass a Bluetooth device straight on to another Bluetooth
receiver: for example, Joy-Cons paired to Blueteeth, and Blueteeth paired to a Nintendo Switch as a
controller; or a remote to a Google TV. **A report only.**

## What it would take

A node would have to be two things at once:

- a Bluetooth **host** for the controller, as today;
- a Bluetooth **HID device** towards the receiver: a Pro Controller to a Switch (Classic HID), or
  a keyboard or remote (LE HID over GATT) to a TV.

The service would route a device's reports to that second link instead of to USB/IP: "Plays on"
would gain Bluetooth receivers beside computers.

## What exists

- **Switch emulation works elsewhere.**
  - NXBT and joycontrol (Linux, BlueZ) emulate a Pro Controller or Joy-Con over Classic HID:
    [NXBT](https://github.com/Brikwerk/nxbt), [joycontrol](https://github.com/mart1nro/joycontrol).
  - An ESP32 project emulates a Pro Controller for Switch 1 and 2 with BTstack's HID device
    profile, about 4 ms added:
    [Bluetooth NES Advantage](https://hackaday.io/project/206290-bluetooth-nes-advantage/details).
  - Known needs:
    - pairing only from Controllers → Change Grip/Order, with slow reports there;
    - the Class of Device set before the radio starts;
    - never asking for sniff mode;
    - the Switch's address kept, to reconnect.
  - A Pro Controller also answers a set of subcommands, such as reading its SPI flash for
    calibration. joycontrol's source has them.
- **Nobody found does Bluetooth in and Bluetooth out on one chip.**
  - BlueRetro (ESP32) and Bluepad32 (ESP32, Pico W) are hosts only, with wired outputs.
  - The ESP32 project above runs one stack per boot, not both together.
- **TVs:** Android TV / Google TV generally take standard LE HID keyboards and remotes. That is
  general knowledge, not tested; no source was found.
  - The original remote's own extras (voice, the TV's pairing) wouldn't carry over. The node would
    appear as a generic keyboard with media keys.
  - Some hosts, such as PS5, accept Classic HID keyboards only.

## Our firmware today

- BTstack has HID host and HID device as separate modules. Our build has the host parts only
  (`config/btstack_config.h`). LE peripheral is compiled in but never used.
- Every node shares one Bluetooth address, so a device can connect in any room (`docs/plan.md`).
  - A receiver would see the node as a controller at that same address. Only one node at a time
    could hold the receiver's link.
  - Roaming would then mean moving the receiver's link between nodes, or keeping it on one node
    and relaying the controller's input over the tunnel to it.
- The CYW43439 shares one bus between Wi-Fi and Bluetooth, and BTstack's Pico W examples keep few
  buffers for it. A host link and a device link at once is untested. No source says how many links
  of each role the chip allows: that needs a test.

## Risks

- **Two roles on one radio:**
  - Untested on the Pico W. One Pico W HID-over-GATT host hang is reported on btstack-dev.
  - Time slots are shared: a Switch wants a report every 8 ms or so (125 Hz). That is believed to
    fit, but not measured.
- **The Switch's checks:**
  - An emulated Pro Controller must answer the Switch's subcommands, as joycontrol does.
  - A Switch 2 can refuse every pairing until it's restarted, as the ESP32 project found.
  - Nintendo can change the checks in an update.
- **Licence:** BTstack is free on Raspberry Pi's chips. On the ESP32 it's non-commercial only, as
  today.

## Suggested path, if wanted

1. **A one-hour spike.** On a spare Pimoroni, build BTstack's HID device example (a Classic
   gamepad). Pair it to a PC while the node also holds a controller. Measure report gaps on both
   links.
2. **If that holds:** a Pro Controller emulation following joycontrol's report and subcommand
   handling, as a new node mode. Then test pairing with a Switch.
3. **If it stutters:** two radios. One node takes the controllers, and a second node (or an ESP32)
   is the HID device towards the receiver, fed over the tunnel. This also suits rooms: the
   receiver's node stays by the TV or Switch.
4. **Generic LE keyboard and remote output** for TVs, from BTstack's `hog_keyboard_demo`.
5. **In the window:** receivers listed under "Plays on", paired from a node's page like a device.

**Rough size:** a spike of a day; the Switch path several weeks with the firmware, service and
window parts; generic LE output smaller. Each part is new firmware. On the owner's go-ahead,
start with the spike.
