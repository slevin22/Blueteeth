# Blueteeth node firmware

C firmware for the nodes (plan §4.1): Pico SDK 2.2.0, BTstack, TinyUSB,
CMake. Targets the Pimoroni Pico Plus 2 W. The `pico2_w` and `pico_w` builds
are kept working but only built for releases.

**Current state:** two images.
- `blueteeth_m0`: bring-up. It blinks the LED and prints the board's factory
  Bluetooth address every 10 seconds.
- `blueteeth_m1`: the address-cloning test (plan §7 M1). A Classic + BLE HID
  host with a serial console (`help` lists commands) for pairing devices and
  copying the node identity and bonds between nodes. Test procedure:
  `../docs/tests/M1-address-cloning.md`.
- `blueteeth_m4`: the M1 node plus the USB tunnel (plan §7 M4, in progress).
  The node is one composite USB device, `1209:0002` (a pid.codes test ID):
  serial console, picotool reset, and a vendor bulk interface that Windows
  binds to WinUSB by itself. The tunnel carries the framed protocol
  (`../protocol/tunnel.md`): connected devices, their report descriptors and
  input reports go to the PC. Check it with `tunnel-check` in `../service`;
  test procedure `../docs/tests/M4-tunnel.md`. Console `usb` shows the
  tunnel's state, counts and device table.

## Layout

| Path | Purpose |
|---|---|
| `CMakeLists.txt` | Build definition; `PICO_BOARD` selects the board |
| `CMakePresets.json` | One preset per board and OS, with tool paths and the build folder |
| `pico_sdk_import.cmake` | Copied unchanged from the SDK's `external/` |
| `config/btstack_config.h` | BTstack features and buffer sizes |
| `src/m0_main.c` | M0 bring-up image |
| `src/m1_main.c` | M1 image: start-up and LED status |
| `src/identity.*` | Shared address and LE root keys (IR/ER), kept in BTstack's flash TLV |
| `src/bonds.*`, `src/bond_text.*` | Listing, exporting and importing bonds; the text line format |
| `src/console.*`, `src/discovery.*` | Serial console and the `scan` command |
| `src/hid_classic.*`, `src/hid_le.*` | Classic and BLE HID hosts |
| `src/switch2.*` | Switch 2 controllers: a plain GATT client for Nintendo's service, relayed as vendor reports (`hid_le` connects them without pairing) |
| `src/report_log.*`, `src/report_stats.*` | Printing and timing of HID reports (`stats`) |
| `src/tunnel_frame.*`, `src/tunnel_msg.*` | Tunnel protocol (`../protocol/tunnel.md`): frames, stream reader, message payloads |
| `src/usb_descriptors.*` | M4 USB identity: composite device and Microsoft OS 2.0 descriptors |
| `src/usb_link.*` | M4: runs TinyUSB on the BTstack run loop; the tunnel interface's send queue and frame reader |
| `src/net_link.*`, `src/beacon.*` | M4: the tunnel over Wi-Fi (`../protocol/tunnel.md` §8), and finding the service by its beacon when its address changes (§18) |
| `src/tunnel_node.*` | M4: the node's end of the protocol: device table, `SYNC`/`PING`/`OUTPUT_REPORT` handling; `hid_classic` and `hid_le` feed it |
| `config/usb/tusb_config.h` | TinyUSB settings for the M4 image only |
| `tests/` | Host unit tests for pure modules (own CMake project, preset `host`) |
| `.clang-format` | C formatting (`docs/CODING_STANDARDS.md` §1.5) |

## Build

Needs CMake 3.25 or later and Ninja. From this `firmware` folder:

```powershell
cmake --preset pimoroni
```

```powershell
cmake --build --preset pimoroni
```

The first command is only needed once, or after changing `CMakeLists.txt`.
The images are `%USERPROFILE%\.cache\blueteeth\firmware\pimoroni\blueteeth_m*.uf2`,
outside the synced folder.

`cmake --list-presets` shows the others: `pico2_w` and `pico_w` for releases,
and `linux-*` versions of all three, which appear only on Linux. The Windows
presets point at the tools listed in `../HANDOFF.md` ("Local toolchain"). The
Linux presets expect `arm-none-eabi-gcc` on `PATH` and `PICO_SDK_PATH` set.
For a fresh configure, delete the preset's build folder.

**Options:**
- `-DBLUETEETH_DEBUG_HCI_DUMP=ON` (default OFF) prints BTstack's HCI dump and
  info log. Both contain link keys and LTKs, so it's for debugging only, and
  its logs must not be shared or kept.
- `-DBLUETEETH_BOND_EXPORT=OFF` removes the console's `export` command, which
  prints keys. M1 needs it; it goes before M6.

## Unit tests

From `tests`:

```powershell
cmake --preset host
```

```powershell
cmake --build --preset host
```

```powershell
ctest --preset host
```

## Flash

A board already running this firmware can be flashed over USB, no buttons:

```powershell
& "$env:USERPROFILE\.pico-sdk\picotool\2.2.0-a4\picotool\picotool.exe" load -x "$env:USERPROFILE\.cache\blueteeth\firmware\pimoroni\blueteeth_m1.uf2" -t uf2 --ser 2307530000006681 -f
```

Use the node's unique ID after `--ser` (see `../HANDOFF.md`).

A node running **`blueteeth_m4`** has its own USB ID, and picotool applies
`--vid`/`--pid` to the bootloader as well, so flash it in two steps: reboot it
into the bootloader by its USB ID, then load by serial number.

```powershell
$pt = "$env:USERPROFILE\.pico-sdk\picotool\2.2.0-a4\picotool\picotool.exe"
& $pt reboot -u -f --vid 0x1209 --pid 0x0002 --ser 2307530000006681
& $pt load -x "$env:USERPROFILE\.cache\blueteeth\firmware\pimoroni\blueteeth_m4.uf2" -t uf2 --ser 2307530000006681
```

Otherwise hold
**BOOTSEL** while plugging the board in, then copy the `.uf2` onto the
`RP2350` drive that appears.

## Logs

The board appears as a USB serial (COM) port. Logs come at any baud rate.
Lines starting `[...]` come from our code. In a debug build, the rest is
BTstack's HCI dump, which BTstack's `tool/create_packet_log.py` (in the SDK's
`lib/btstack`) converts into a PacketLogger file that Wireshark opens.

## Format check

```powershell
& 'C:\Program Files\LLVM\bin\clang-format.exe' --dry-run --Werror src\*.c src\*.h config\*.h tests\*.c tests\*.h
```
