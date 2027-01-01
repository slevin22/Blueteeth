# Boards

Blueteeth's node firmware builds for three Pico boards, below, and for ESP32 boards
(`docs/esp32.md`: so far the M5Stack ATOM U). Day to day only the Pimoroni is built and
tested; the other two are built for releases (`packaging/build-release.ps1` builds all three).
All three have the CYW43439 radio (Wi-Fi, Bluetooth Classic and LE) and the same firmware
features: the Bluetooth host, the USB and Wi-Fi tunnel, the node page and Wi-Fi setup.

**Which to get:** the **Pimoroni Pico Plus 2 W**, above all for controllers. An ESP32 board does
decently for mice and keyboards, but isn't ideal for controllers: on Wi-Fi it still holds their
input up now and then (`docs/esp32.md`, "What it's good for").

| | Pimoroni Pico Plus 2 W | Raspberry Pi Pico 2 W | Raspberry Pi Pico W |
|---|---|---|---|
| SDK board (`PICO_BOARD`) | `pimoroni_pico_plus2_w_rp2350` | `pico2_w` | `pico_w` |
| CMake preset | `pimoroni` (day to day) | `pico2_w` | `pico_w` |
| Chip | RP2350, 520 KB RAM | RP2350, 520 KB RAM | RP2040, 264 KB RAM |
| Flash | 16 MB (8 MB PSRAM, unused) | 4 MB | 2 MB |
| Partitions | 2 × 4 MB (`partitions.json`) | 2 × 1984 KB (`partitions-4mb.json`) | none |
| Updates from the window (USB or Wi-Fi) | yes, signed, A/B with trial boot | yes, signed, A/B with trial boot | **no: USB drive (BOOTSEL) only** |
| Reset report | watchdog, POWMAN, bootrom boot info | same | watchdog, power-on/RUN pin/debugger only |
| Devices at once | 8 | 8 | 8 |
| Image (0.11.16) | 655 KB | 655 KB | 680 KB |
| RAM left for the heap (0.25.0) | ~230 KB | ~230 KB | **~15 KB**, of which about 6 KB is used |

## Building

From `firmware/`, as for the Pimoroni (`firmware/README.md`):

```powershell
cmake --preset pico2_w
cmake --build --preset pico2_w
cmake --preset pico_w
cmake --build --preset pico_w
```

The files land in `%USERPROFILE%\.cache\blueteeth\firmware\<preset>\`: `blueteeth_m4.uf2`, plus
`blueteeth_pt.uf2` (the partition table) for the two RP2350 boards. A release puts them in
`firmware\<preset>\` beside the service (`/usr/share/blueteeth/firmware/<preset>/` on Linux); the
service looks there, or in the development build folder first.

## Installing and updating

**First install, all boards:** hold BOOTSEL, plug the board into the PC and press **Flash
Blueteeth** on Nodes → Set up and update. The drive says only which chip it is, so for an RP2350 the page
asks whether it's a Pimoroni Pico Plus 2 W or a Pico 2 W (their builds differ: flash size, so
partition table and where pairings are stored). An RP2040 drive (`RPI-RP2`) is a Pico W. RP2350
boards get the partition table first, then the firmware (`docs/ota.md` §6); the Pico W gets the
firmware only.

**Updates, RP2350 boards:** from the window, over USB or Wi-Fi, as in `docs/ota.md`: signed by
this PC, never older than the node has run, written to the other partition and started on
trial, so a bad image rolls back by itself. Each node is sent its own board's build. The node
also checks the image's `pico_board` before restarting into it (`UPDATE_DONE` 6): a Pimoroni
image on a Pico 2 W would look for its pairings at 16 MB − 8 KB, past the end of its 4 MB flash.

**Updates, Pico W: by USB drive only.** The node says so in `NODE_BOARD` (`protocol/tunnel.md`
§4.1); the window greys out its Update button with the reason, and the node refuses
`UPDATE_BEGIN` with `UPDATE_READY` 7. To update: hold BOOTSEL, plug it into this PC, **Flash
Blueteeth**. Pairings, settings, the Wi-Fi network and the node key stay (they're at the end of
the flash, which the new firmware doesn't overwrite). A Pico W on Wi-Fi only therefore has to
be brought to the PC for an update.

### Why the Pico W has no updates over the link

The RP2040 has no partition table and no trial boot in its bootrom: it always runs the image at
the start of flash. The ways to update it remotely, and why none ships:

- **Staged image and copy** (write the new image into the upper half of flash, verify the hash
  and signature, then copy it over the running one from RAM and restart). Fits: 2 × ~700 KB plus
  the 8 KB of storage. But while it copies (~10 s of erasing and writing 170 sectors) a power
  cut or a crash leaves half an image, and nothing can roll back a new image that boots but
  can't reach the service. Recovery is then BOOTSEL by hand, the same as the USB-drive path,
  but by surprise.
- **A small bootloader picking an A or B slot** (as `pico_fota_bootloader` does). Safe, with
  rollback, but it changes how every Pico W image is linked and started, needs its own first
  install, and none of it can be tested here without a Pico W.

USB-drive updates can't brick a board (BOOTSEL is in ROM), so they're the safe choice until a
Pico W is on hand to test the bootloader approach. The signature check and anti-rollback apply
only to updates over the link; a USB-drive flash needs the board in hand, as on the RP2350.

## Giving a node away, or losing one

A node keeps the Wi-Fi password, its keys for the servers and every pairing in its flash, not
encrypted. Anyone holding the board can read them, over USB in boot mode or by asking as a server would.
Encrypting the flash would need permanent changes to the chip, which Blueteeth doesn't make.

**Before giving a node away:**

1. Remove it in the window (**Nodes → Remove node…**), unplugged.
2. Plug it into a PC where Blueteeth isn't running (a server would set it up again at once), and open its
   serial console (115200 baud).
3. Type `erase everything`, then `erase everything yes`. The node restarts as if new: unplug it.

This erases the whole store from flash and leaves the firmware. `forget all`, `wifi forget` and **Forget
network** aren't enough: they mark a record as gone, and its bytes stay in flash for a while. On an ESP32,
`esptool erase_flash` does it too, and takes the firmware with it.

**If a node is lost or stolen:** remove it in the window, which ends its key, change your Wi-Fi password,
and pair your keyboards again: somebody with the old pairing could listen in on one, or pretend to be it.

**Why a node hands its pairings over by USB without proof** (`BONDS_GET`). It is how a node plugged into
another of your PCs, or into one just reinstalled, brings its pairings along. A check there would break
that and protect nothing: the same bytes can be read from the flash.

## Limits and what's untested

- **No Pico W or Pico 2 W has run this firmware.** Both build and link without warnings; nothing
  beyond that is verified on hardware (only Pimoroni boards are on hand). Untested in
  particular: the Pico 2 W's partition table and a first install, an update between two Pico 2 W
  nodes, the Pico W's first install by drive, its Wi-Fi tunnel, X25519 and node page within the
  smaller heap, and its reset report.
- **Pico W RAM.** Buffers aren't trimmed: the same 8 devices, lwIP's 32 KB heap and BTstack's
  pools are static, leaving about 28 KB for `malloc` (mbedtls's X25519 needs a few KB at each
  Wi-Fi connection). If a Pico W turns out short of memory, lower `MEM_SIZE` in
  `config/lwipopts.h` or the device count for the RP2040 only.
- **Pico W randomness.** The RP2040 has no hardware random generator; `pico_rand` mixes the ring
  oscillator, the clock and the unique ID. It seeds the Wi-Fi link's X25519 keys and the setup
  token, as on the RP2350 (whose TRNG is better).
- **PSRAM** on the Pimoroni is not used, so nothing depends on it.
- The firmware runs on one core on every board (the CYW43 driver in the background, BTstack's
  run loop in the foreground).
