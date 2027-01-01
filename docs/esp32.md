# ESP32 nodes

Blueteeth's node firmware also runs on the original ESP32. An ESP32 node does what a Pico node
does: it relays controllers, pairs from the window or its button, takes the shared Bluetooth
address and the pairings, chooses rooms, joins Wi-Fi with the encrypted link, serves its node
page, and updates from the window, signed, with rollback. It's found and flashed from the
Firmware page like a Pico; only the details differ (below).

So far one board is built: the **M5Stack ATOM U**. Other ESP32 boards need a small board entry
each (see Other boards). How the port came about, and the radio measurements, are in
`docs/research/esp32-test.md`.

## What it's good for

**An ESP32 node isn't ideal for controllers. For those, we strongly suggest a Pico board,
specifically the Pimoroni Pico Plus 2 W** (RP2350, `docs/boards.md`): it's the board used and
tested every day.

- **Mice and keyboards:** decent. A short hold-up matters far less there than in a game. (Not
  measured on their own.)
- **Controllers over Wi-Fi:** playable, with small stutters. On an ATOM U with good Wi-Fi (-50 dBm,
  firmware 0.14.4) an Xbox controller's input typically took 10 ms, but about twice a second there
  was a gap of over 40 ms, and the longest hold-up was 185 ms. The chip's one radio has to do both
  jobs, so this can't be tuned away entirely. A weaker signal makes it much worse.
- **Controllers over USB:** much better, about 7 ms, since the Wi-Fi radio is then off.

## What's been checked (2026-12-17, firmware 0.11.29, ATOM U)

| | |
|---|---|
| Boots, console, reset report | yes |
| Found by the service on its USB-serial port, under its own serial number (`E532…`) | yes |
| Takes the shared Bluetooth address from the window | yes |
| Update from the window over USB, signed, restart, kept | yes: 1 MB in 2.5 minutes |
| First flash from Nodes → Set up and update (ROM loader) | yes: 2 minutes; pairings and settings kept |
| Wi-Fi scan from the window | yes; joining was checked on the test firmware |
| A controller relayed to the PC | an LE controller paired and played on the test firmware. On the node firmware up to 0.11.28 an Xbox controller connected and then dropped about a second after encrypting, every time; 0.11.29 scans less (below) and **hasn't been tried with a controller yet** |
| Classic controllers (PlayStation, Switch) | **not yet** |
| Running over Wi-Fi only, update over Wi-Fi | **not yet** |

## Which ESP32

Only the **original ESP32** (no letter after it) has Classic Bluetooth, which PlayStation and
Switch controllers use. The newer chips can't be Blueteeth nodes:

| Chip | Classic Bluetooth | Bluetooth LE | Blueteeth |
|---|---|---|---|
| ESP32: modules WROOM-32/32D/32E/32UE, WROVER, PICO-D4, PICO-V3, MINI-1 | yes | yes | yes |
| ESP32-S2 | no | no | no |
| ESP32-S3, C2, C3, C5, C6, C61, H2 | no | yes | no (no PlayStation or Switch) |

The Firmware page checks the chip before writing anything and refuses the others.

A board also needs:

- **4 MB of flash or more** (two 1.9 MB update slots, `firmware/esp32/partitions.csv`). Most
  boards have 4 MB; 2 MB ones (some PICO-D4 boards) can't hold two slots and aren't supported.
- **A USB-serial chip** the service looks for: FTDI, Silicon Labs CP210x, or WCH
  CH340/CH343/CH9102. Nearly every ESP32 board has one (the original ESP32 has no USB of its
  own). Windows 10 and 11 have drivers for all three.
- **The usual auto-reset wiring** (DTR and RTS to IO0 and EN), so it can be flashed without
  pressing buttons. Boards without it: hold BOOT and press RESET, then flash.

PSRAM (WROVER) is not used, so it neither helps nor hurts.

## USB or Wi-Fi

ESP32 nodes keep both (the owner's decision, 2026-12-16).

- **USB** when the board is near the PC, and always for the first setup and for recovery. On the
  ATOM U an Xbox controller ran at 67 reports/s with about 7 ms delay.
- **Wi-Fi** for a board elsewhere, close to where the controllers are used and with a good
  network. The ESP32 shares one radio between Wi-Fi and Bluetooth, so weak signals hurt twice:
  with Wi-Fi at -75 dBm and the controller at -69 to -80 dBm, the delay was 28-58 ms and the link
  dropped twice in two minutes. With strong Wi-Fi it's much better ("What it's good for"). From
  firmware 0.14.1 a short gap in the Wi-Fi no longer grows into seconds without input
  (`protocol/tunnel.md` §22).
- **A Pico** suits a room with weak Wi-Fi better: it has far more memory to spare.

## Limits compared with a Pico node

- **Memory.** About 34 KB is free after start-up with Wi-Fi on (a Pico 2 W has ~286 KB), about
  30 KB at its lowest after a Bluetooth scan. To fit, the Pair page's scan keeps 32 devices
  (64 on a Pico), and BTstack allocates connections as they come. The room for static variables
  is nearly full (about 200 bytes left in 0.21.1), so the reports waiting for Bluetooth LE devices
  (2.9 KB) are allocated once at start-up. The window still offers up
  to 8 devices at once, but more than one at once hasn't been tried.
- **One radio for Wi-Fi and Bluetooth.** As on the Pico, but the ESP32 squeezes Wi-Fi harder:
  with a controller connected and Wi-Fi under heavy load, some reports came 50–100 ms late.
  On USB the Wi-Fi radio is off, so this matters only for nodes on Wi-Fi. On a weak network
  (-76 dBm) with an Xbox controller, 0.11.34 dropped about 20% of its frames; 0.11.35, with a
  larger send queue (`CONFIG_LWIP_TCP_SND_BUF_DEFAULT`), about 3% in a 13 s run.
- **The link over USB is a serial port**, through the board's USB-serial chip: 115200 baud on
  the ATOM U, so about 11 KB/s. An Xbox controller in use (67 reports/s) takes about a third
  of it, so two should fit; a controller sending 250 reports/s (a DualSense) would not: what
  the line can't carry is dropped, input reports once 2 KB (0.2 s) wait. An
  update takes about 2.5 minutes (about 1 over Wi-Fi). FTDI chips also hold small packets for up to 16 ms; the node pads each frame to
  a full USB packet so they go at once.
- **The ATOM U's serial path** garbles anything faster than 115200, and even at 115200 about
  one frame in a thousand arrives damaged under load. A damaged frame is dropped and, where it
  matters (updates, pairing), sent again; the service's log says so.
- **The shared address** is set as the ESP32's radio starts: when the window gives a node the
  shared address, its Bluetooth restarts (as on a Pico), and if the radio still reports the
  old address, the whole node restarts once.
- **Scanning while connected.** A node keeps scanning for Bluetooth devices while it has
  some connected, to measure signal for choosing rooms. A Pico scans continuously; the ESP32
  scans 30 ms of every 100 ms, which leaves its radio more time for connected devices. While one
  of its devices is connected over Wi-Fi, it scans 20 ms of every 130 ms (firmware 0.14.1; a Pico
  then scans 30 of every 100), and while input flows 20 ms of every second (0.14.6, both boards;
  `docs/wifi-latency.md` §5). Room choice still sees another controller's adverts when it wakes, a
  little more slowly; with a weak signal it may take a second press.
- **Timed radio sharing.** With an LE device connected, ESP-IDF gives Bluetooth about half of every
  100 ms and Wi-Fi the rest. Measured on an ATOM U on good Wi-Fi (-49 dBm), pings then stopped for
  about 50 ms ten times a second, and an Xbox controller's reports to the node had gaps too. From
  firmware 0.14.4 the node turns it off (`coex_disable`) while one of its devices is connected and
  its link to the PC is up over Wi-Fi, and on again after. In a test of 5.6 s each way with that
  controller, 497 inputs reached the PC rather than 261, with 9 gaps over 40 ms rather than 47.
  With a Classic controller it stays on from firmware 0.23.1: off, a DualSense's link left Wi-Fi no time, and the node
  lost its server every 5 to 10 seconds (0.23.0, 2026-12-31). Whether that is enough is not yet tried.
  `esp_coex_preference_set` does nothing in ESP-IDF 5.5.
- **Built for speed.** From firmware 0.14.6 Wi-Fi's task runs on the second core, away from Bluetooth
  and the run loop, the code is optimised for speed, and Wi-Fi's busiest code runs from fast
  memory (IRAM; about 5 KB of it is left). An Xbox controller's typical delay went from 10 to 4 ms.
- **Choosing an access point.** From firmware 0.14.1 the ESP32 looks on every channel and joins
  the strongest access point of its network. Before, it joined the first one it found, however
  weak. It chooses when it joins: after moving a node, unplug it and plug it back in. The Network
  page shows the channel it's on, which tells most access points apart.
- **Receive buffers.** The radio must be told it may send the node packets of up to 1024 bytes
  (`HCI_HOST_ACL_PACKET_LEN`, `firmware/esp32/config/btstack_config.h`). With 259, set to save
  memory up to 0.11.32, no data from a controller ever arrived and every link timed out. There
  is room for three such packets; BTstack's own ESP32 setup has 20.
- **Wi-Fi radio off when not used.** With no network set (a node on USB), the ESP32's Wi-Fi
  radio is off, so Bluetooth has the whole radio; it comes on to scan or join and for the
  setup network.
- **Link timeout.** The ESP32 asks for a 2 s LE supervision timeout instead of BTstack's
  720 ms, so a busy radio doesn't drop a device as quickly.
- **LE connection speed.** Some controllers' own request for a 7.5 ms interval never completes
  on the ESP32's controller, so the node asks for it itself once a controller's HID is up.
- **The status light** is whatever the board has: on the ATOM U an RGB LED, with the same
  patterns as a Pico's light. The window's On, Off and Quiet work the same.
- **The button** is the board's own (G39 on the ATOM U, under the LED) with BOOTSEL's
  gestures: press to pair, hold 5 s with no Wi-Fi set for the setup network.
- **It can't be bricked by a bad flash:** the ROM loader is in the chip, so Nodes → Set up and update
  can always flash it again.

### BTstack's licence

Blueteeth uses BTstack (BlueKitchen) for Bluetooth, from BlueKitchen's own repository
(`firmware/libs.cmake`). On the Pico boards it's used under Raspberry Pi's licence for their chips,
which comes with the Pico SDK and names BTstack without a version. On an ESP32, BTstack is free for **non-commercial
use only**; anything commercial needs a licence from BlueKitchen. Personal use at home is fine.

## Finding and flashing

**Found by itself.** The service tries every USB-serial port on one of the chips above as a
node (a short `PING`). A port that doesn't answer is tried again after 5 s, then twice as long
each time, and after 7 tries (about 5 minutes) not until it's plugged in again, so another device
on such a chip is soon left alone. A port that has had a node is tried for good, every 5 minutes at
most. A port another program has open is looked at again after 30 s; nothing is sent to it.
`BLUETEETH_SERIAL_NODES` (an environment variable for the service) can list the ports to try
instead (`COM9,COM12`), tried every 2 s, or be `off`.

**First install, or a board whose firmware won't run:** plug it in and open Nodes → Set up and update.
Under **Set up a node**, on the **ESP32** tab, each USB-serial port is listed with **Flash Blueteeth
**. The service resets the board into its ROM loader, checks the chip, writes the bootloader,
partition table, update data and the app (checking each region's MD5), and restarts it. The
NVS partition, which holds the pairings, the shared address, the settings, the Wi-Fi network
and the node key, isn't written, so a board flashed again keeps all of it.

**Flashing a board that runs a node** (2026-12-23): offered there too, as **Reflash**, after a
confirmation. A node whose firmware was built with another PC's key takes no updates from this one,
and this is the way out. The request names the node (`"replace": "<serial>"`), so another board on
that port meanwhile isn't flashed by mistake; the service ends the node's session, waits up to 10 s
until the port is free, and flashes as above. Refused while the node is being updated.

**Updates:** from the Firmware or Nodes page, over USB or Wi-Fi, as for an RP2350 Pico
(`docs/ota.md`): signed by this PC, never older than the node has run, written to the other
app slot and started on trial. If the node doesn't hear from the service within 3 minutes, or
restarts first, the old slot comes back by itself.

**By hand,** with ESP-IDF installed: `idf.py -B <build folder> -p COMn -b 115200 flash` from
`firmware/esp32`.

## Building

1. Install ESP-IDF v5.5 (Espressif's Windows installer, or `git clone` plus `install.ps1
   esp32`).
2. In PowerShell, run ESP-IDF's `export.ps1`, then from `firmware/esp32`:

   ```powershell
   idf.py -B $env:USERPROFILE\.cache\blueteeth\firmware\esp32_atom_u build
   ```

   The build folder is also where the service looks for the board's firmware
   (`%USERPROFILE%\.cache\blueteeth\firmware\esp32_atom_u\`: `roambt_esp32_atom_u.bin`, plus
   `flasher_args.json` and the files it names, for flashing). A release puts the same files
   in `firmware\esp32_atom_u\` beside the service.
3. The version is the Pico firmware's (`firmware/CMakeLists.txt`); changing it there
   reconfigures this build. BTstack is the version every node has, fetched and
   checked by `firmware/libs.cmake` (needs git); its run loop is a changed copy in the build
   folder. So is ESP-IDF's lwIP, with the later security fixes from upstream
   (`firmware/esp32/CMakeLists.txt`). The installed ESP-IDF isn't changed.
4. After changing `sdkconfig.defaults`, delete `firmware/esp32/sdkconfig` and build again.

### How the firmware is shared

`firmware/esp32/` is an ESP-IDF project that compiles the node's portable sources straight
from `firmware/src/` (Bluetooth host, pairing, rooms, identity, bonds, settings, the tunnel,
the Wi-Fi link's crypto and records, the node page), plus ESP32 versions of the Pico-specific
parts in `firmware/esp32/main/`:

| Part | Pico (`firmware/src`) | ESP32 (`firmware/esp32/main`) |
|---|---|---|
| Start-up | `m1_main.c` | `node_main.c` (`app_main`), the same order |
| Threading | one loop: CYW43, lwIP and BTstack share the async context | one big lock: BTstack's run loop holds lwIP's core lock while it runs (`big_lock.c`) |
| Pico SDK calls in shared files | SDK | small headers of the same names in `main/include`, `platform.c` |
| Tunnel to the PC | USB interface 3 (TinyUSB) | the console UART through the USB-serial chip (`serial_link.c`); the node's printouts go as `LOG` frames while the service is there, as text otherwise |
| Wi-Fi | cyw43 + lwIP | esp_wifi + lwIP (`wifi_esp32.c`) |
| Storage | BTstack TLV in flash | BTstack TLV on NVS |
| Address | HCI command | the Bluetooth MAC set before the radio starts |
| Updates | two partitions, RP2350 trial boot | two OTA slots, app rollback (`ota_esp32.c`); the same signature and anti-rollback |
| Status light, button | CYW43 LED, BOOTSEL | the board's LED and button (`status_led.c`, `button.c`) |
| Reset report | watchdog, POWMAN | `esp_reset_reason` (`resets_esp32.c`) |
| Serial number | the flash's unique ID | `E532` and the factory MAC, sent in `NODE_BOARD` since the USB descriptor is the chip's |

### Other boards

A board needs, in `firmware/esp32/main/boards.h`: its LED (GPIO, RGB or plain), its button
(GPIO), whether its USB-serial chip is an FTDI (for the padding), and the fastest baud rate its
serial path takes reliably; and in the service (`service/core/src/firmware.rs`, `BOARDS`) its name,
folder and file. Then build with `-DBLUETEETH_ESP32_BOARD=<name>` into
`…\firmware\esp32_<name>`. The Firmware page asks which board it is when there's more than one,
since the chip doesn't say. Only the ATOM U is built for now.
