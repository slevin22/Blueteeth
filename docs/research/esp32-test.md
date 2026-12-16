# ESP32 as a Wi-Fi-only node: test plan (started 2026-12-16)

Can an ESP32 do a node's job, joined to the PC over Wi-Fi only? Before porting anything, a small
test firmware (`firmware/esp32-test/`) answers the questions that decide it. Not a node yet: no
tunnel, no rooms, no updates.

## Which ESP32

Only the **original ESP32** (no letter after it) has Classic Bluetooth. PlayStation (DualShock 4,
DualSense) and Switch (Pro Controller, Joy-Con) controllers use Classic, and every common
controller has to work, so the newer chips are out:

| Chip | Classic Bluetooth | Bluetooth LE | Usable |
|---|---|---|---|
| ESP32 (WROOM-32, WROOM-32E, WROVER) | yes | yes | yes |
| ESP32-S2 | no | no | no |
| ESP32-S3, C3, C5, C6, C61, H2 | no | yes | no (no PlayStation or Switch) |

What to look for: a board with an **ESP32-WROOM-32E** (or 32D/32UE) module, such as Espressif's
ESP32-DevKitC V4 or the many "ESP32 DevKit V1" boards. 4 MB flash is enough for the test; 8 MB
leaves more room later. The "U" modules (32UE) take an external antenna, which helps range. The
USB-to-serial chip (CP2102 or CH340) only matters for the console; Windows has drivers for both.

## What the test answers

1. **Classic HID.** A DualSense and a Switch Pro Controller (or Joy-Con) pair, connect, send
   reports, and reconnect by themselves after being switched off and on. BTstack, the same
   version the Pico nodes run (v1.6.2, from the Pico SDK), on the ESP32's own controller.
2. **Shared address.** All nodes present one Bluetooth address, so a controller paired with one
   node reconnects to another. The Pico node sets it with an HCI command; the ESP32's controller
   has none, so the test sets the Bluetooth MAC (`esp_iface_mac_addr_set`) before the controller
   starts, kept in NVS: `addr set <address>`, then `addr` shows what the controller uses. The
   full check, a controller paired with node A reconnecting to the ESP32, also needs node A's
   link key copied across; that comes next, once the address works.
3. **Coexistence.** Wi-Fi and Bluetooth share the ESP32's radio, as on the Pico 2 W. With a
   controller connected, the test prints its report rate and the gaps between reports every
   5 s. Compare: Wi-Fi off, Wi-Fi joined and idle, and Wi-Fi busy (`load <pc ip> 9 1000`, about
   a busy tunnel). Ping the ESP32 from the PC meanwhile (`ping -n 200 <its ip>`) for Wi-Fi's
   round trip. ESP-IDF may refuse to turn Wi-Fi power saving off while Bluetooth is on
   (`ps none`); if so, the round trip shows what modem sleep costs.

## Pass

- 1: both controllers connect and reconnect; reports at their usual rate (DualSense about 250/s
  once in full mode, ~60/s in its first simple mode; Switch Pro ~60/s).
- 2: `addr` shows the stored address after the restart.
- 3: with Wi-Fi busy, at most a few gaps over 20 ms a minute and none over 50 ms; ping round
  trip mostly under 10 ms. The Pico 2 W is the bar: measure a Pico node the same way if needed.

If 1–3 pass, the port is worth doing. If 3 fails only with power saving forced on, look at
ESP-IDF's coexistence settings before giving up.

## Status (2026-12-16)

Built with ESP-IDF v5.5.7 (`C:\Users\you\esp\esp-idf`) and flashed to an M5Stack ATOM U:
ESP32-PICO-D4 rev 1.0, FTDI FT232R USB-serial (COM9 here; flash at `-b 115200`, faster fails).
Wi-Fi plus Classic and LE overflowed IRAM by 12.7 KB; some Wi-Fi, lwIP and FreeRTOS code now
runs from flash (`sdkconfig.defaults`). Bluetooth comes up (Classic inquiry works).

Xbox controller over LE (`lepair`), Wi-Fi off: paired and bonded in 2 s, reconnects with
the stored key. The link starts at BTstack's 30 ms / latency 4 and, unlike on the Pico
nodes, the controller's own request for 7.5 ms never completes, giving ~17 reports/s at
60–90 ms gaps. With the ESP32 asking for 7.5 ms itself once HID is up
(`gap_update_connection_parameters`), it gets it in 0.4 s: ~66 reports/s with sticks
moving, mostly 10–20 ms apart. A port must make that request too.

Wi-Fi from the window (service `ROAMBT_SERIAL_NODES=COM9`, the test speaking the tunnel over
its console port): scanned 4 networks and joined in 2 s at −73 dBm (weak). A part-frame left
when the service stopped mid-frame swallowed typed commands until a 200 ms stall timeout was
added.

Coexistence, Xbox controller on LE at 7.5 ms, Wi-Fi power saving off, UDP to the PC:

| Wi-Fi load | Reports/s | Gaps ≤ 20 ms | Gaps > 50 ms (per 5 s) | Longest | Wi-Fi delivered |
|---|---|---|---|---|---|
| off | ~66 | ~93% | 0–1 | 30–64 ms | |
| 1000 packets/s (stress) | 46–66 | ~70% | 7–16 | 69–97 ms | ~100/s; the rest failed |
| 100 packets/s (a node's real rate) | not measured (no stick movement) | | | | 81–93/s, 2–14% failed |

So the ESP32's radio sharing squeezes Wi-Fi hard and delays some reports under load. At a
node's real rate Wi-Fi delivery still lost a few percent with Bluetooth idle, at a weak
signal. Still to measure: the controller at 100 packets/s, a stronger signal, Classic
controllers, and LE reconnect after a restart (this test doesn't reload LE bonds).

## Running it

1. Install ESP-IDF v5 (Espressif's Windows installer, or `git clone` plus `install.ps1 esp32`).
2. In its PowerShell, from `firmware/esp32-test` (the build goes outside this synced folder):
   `idf.py -B $env:USERPROFILE\.cache\roambt\esp32-test set-target esp32` (once), then
   `idf.py -B $env:USERPROFILE\.cache\roambt\esp32-test build`. The build copies BTstack from
   the Pico SDK (`PICO_SDK_PATH`) into the build folder.
3. `idf.py -B $env:USERPROFILE\.cache\roambt\esp32-test -p COMn flash monitor`. Commands: `help`.
4. `wifi <ssid> <password>` stores the network (type it yourself; it isn't printed back).

## The port (plan, 2026-12-16)

The owner asked for full ESP32 support after the test: every feature the Pico boards have, the
window and docs covering compatible ESP32 boards and their limits, and flashing from Roam BT.
Only the ATOM U is built for now.

### How the firmware is shared

`firmware/esp32/` is an ESP-IDF project that compiles the node's portable sources straight from
`firmware/src/` (Bluetooth host, pairing, rooms, identity, bonds, settings, the tunnel messages,
the Wi-Fi link's crypto and records, the node page) plus ESP32 versions of the Pico-specific
parts in `firmware/esp32/platform/`:

| Part | Pico (`firmware/src`) | ESP32 (`firmware/esp32/platform`) |
|---|---|---|
| Start-up | `m1_main.c`, `cyw43_arch_init` | `app_main`, BTstack's ESP32 port (VHCI) |
| Threading | one loop: CYW43, lwIP and BTstack share the async context | one big lock: BTstack's run loop holds lwIP's core lock while it runs, so lwIP callbacks and BTstack never overlap, as on the Pico |
| Pico SDK calls in shared files (`time_us_32`, `watchdog_update`, `get_rand_32`, the unique ID, `cyw43_arch_lwip_begin`) | SDK | small headers of the same names in `platform/include` |
| Tunnel to the PC | USB interface 3 (TinyUSB) | the console UART, through the board's USB-serial chip; text between frames, the node's printouts as `LOG` frames while the service is connected |
| Wi-Fi | cyw43 + lwIP | esp_wifi + lwIP (raw API, core locking) |
| Storage | BTstack TLV in two flash sectors | BTstack TLV on NVS |
| Address | CYW43 HCI command | base MAC set before the controller starts |
| Updates | two partitions, RP2350 trial boot | two OTA slots, app rollback; the same signature (ECDSA P-256) and anti-rollback |
| Status light | one LED on the CYW43 | the board's RGB LED: the owner's scheme (dim pulse standing by, flashing while pairing, dim green connected), plus the window's on/off/Quiet |
| Button | BOOTSEL (held: pair; 5 s: Wi-Fi setup network) | the board's button, same gestures |
| Reset report | watchdog, POWMAN | `esp_reset_reason` |

### Service and window

- Serial nodes are found by themselves: USB-serial chips (FTDI, Silicon Labs CP210x, WCH
  CH34x/CH9102) are probed with the tunnel's `PING`; `ROAMBT_SERIAL_NODES` stays for testing.
- A second image type: the ESP-IDF `.bin`, its version and board read from the app description,
  signed like the `.uf2`.
- Flashing a new board from the Firmware page: the ESP32's ROM loader over the serial port
  (SLIP, written in Rust; no esptool), the bootloader, partition table and app at 115200 baud
  (the ATOM U's FTDI failed faster).
- The board list, the Nodes page and the docs name each ESP32 board and its limits.

### Order

1. The ESP-IDF project builds the shared sources with the platform layer (ATOM U).
2. Tunnel over serial, Bluetooth host, devices relayed: a controller plays through it on USB.
3. Wi-Fi, the encrypted link, node page and setup network.
4. Updates over the link (OTA slots, signature, rollback).
5. Service: automatic serial nodes, `.bin` images, flashing.
6. Window and docs.

## Rough port notes (before the test)

The node's own code is C on BTstack and lwIP, so most of it moves across; the Pico-specific parts
need ESP32 versions:

| Part | Pico 2 W | ESP32 |
|---|---|---|
| Bluetooth controller, address | CYW43, HCI command | ESP32 controller (VHCI), MAC set at start (needs a restart to change) |
| Wi-Fi | cyw43 + lwIP | esp_wifi + lwIP: `net_link.c` mostly as is |
| Storage (bonds, settings, identity) | BTstack TLV in flash | BTstack TLV on NVS (the port has it) |
| Updates | two partitions, RP2350 trial (TBYB) | ESP-IDF OTA slots with app rollback; same signing (mbedtls) |
| Image the service sends | `.uf2` with binary info | `.bin` with the app description: the service needs a second image type |
| First setup (node key) | USB link (TinyUSB) | serial over the board's USB-to-serial chip, or the setup network |
| Status light, BOOTSEL button | CYW43 GPIO, BOOTSEL | a GPIO LED and the BOOT button |

Build scope stays as it is (Pimoroni day to day); the ESP32 would be a release board like the
Pico 2 W and Pico W.
