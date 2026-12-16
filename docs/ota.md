# Firmware updates over the tunnel (OTA)

Owner request, 2026-12-16: update a node's firmware from Roamba (the window), over whichever link
the node is on (USB or Wi-Fi), without picotool or the BOOTSEL button.

Based on Raspberry Pi's `pico-examples/pico_w/wifi/ota_update` (RP2350 A/B partitions and
"try before you buy"), adapted to the Roamba tunnel.

## 1. Flash layout

The Pico Plus 2 W has 16 MB of flash. A partition table splits the start of it into two app
partitions; the rest stays unpartitioned, so the BTstack storage at the very end (bonds,
Switch 2 controllers, Wi-Fi network and node key, `PICO_FLASH_BANK_STORAGE_OFFSET` =
16 MB − 8 KB) is never touched by an update or by installing the table.

| # | Name | Start | Size | Families |
|---|---|---|---|---|
| 0 | Roamba A | 32 KB | 4 MB | rp2350-arm-s |
| 1 | Roamba B (linked to A) | after A | 4 MB | rp2350-arm-s |
| – | unpartitioned | rest | ~8 MB | absolute |

The firmware is about 1.1 MB today, so 4 MB leaves plenty of room. The Wi-Fi chip's firmware
stays built into the image (no separate CYW43 partition): one file per update.

`firmware/partitions.json` holds the table; `picotool partition create` turns it into
`roamba_pt.uf2` at build time.

## 2. Images

- Built with `PICO_CRT0_IMAGE_TYPE_TBYB=1`: a newly installed image boots on trial.
- On a boot after an update (`rom_get_last_boot_type() == BOOT_TYPE_FLASH_UPDATE`) the node
  calls `rom_explicit_buy` when the service first talks to it (a SYNC over USB or Wi-Fi). If that doesn't happen within the bootrom's trial window (16.7 s), the
  watchdog restarts it into the previous image. A bad update therefore can't leave a node
  stuck, and BOOTSEL (in ROM) always remains as a last resort.
- Not signed. Secure boot needs OTP fuses to be burned, which can't be undone; not worth it
  for v1. Who may update is decided by the link instead (§4).

## 3. Protocol (tunnel messages 0x77–0x7C)

Every message is a normal tunnel frame; over Wi-Fi it's inside the encrypted records (§8 of
`protocol/tunnel.md`).

| ID | Name | Direction | Payload |
|---|---|---|---|
| 0x77 | `UPDATE_BEGIN` | service → node | size u32 LE, sha256 [32], version major/minor/patch u8×3 (39 bytes) |
| 0x78 | `UPDATE_READY` | node → service | status u8 (0 ok, 1 busy, 2 too big, 3 no partition table, 4 bad request), chunk u16 LE (largest data chunk it accepts) |
| 0x79 | `UPDATE_DATA` | service → node | offset u32, data (≤ chunk bytes) |
| 0x7A | `UPDATE_ACK` | node → service | offset u32 LE of the next byte it wants, status u8 (0 ok, 1 out of order, 2 flash error, 3 not started) |
| 0x7B | `UPDATE_END` | service → node | none |
| 0x7C | `UPDATE_DONE` | node → service | status u8 (0 verified, restarting; 1 hash mismatch; 2 size mismatch; 3 flash error; 4 not started) |

- The image sent is the binary for partition A/B, taken from the build's UF2 (family
  `rp2350-arm-s`, blocks in address order, gaps filled with 0xFF). The service checks the UF2's
  family and that it's a Roamba image before sending.
- `UPDATE_BEGIN`: the node finds the other partition with `rom_get_uf2_target_partition`,
  checks the size fits, and answers `UPDATE_READY`. Controllers stay connected while it
  writes: each erase or write holds both cores off flash for at most a few tens of ms
  (`flash_safe_execute`, as BTstack's own storage does), which the Bluetooth chip rides out.
  They drop only for the restart at the end.
- `UPDATE_DATA` is acknowledged one at a time (`UPDATE_ACK`); the chunk is 1024 bytes. Every
  chunk but the last must be the full chunk size, at the offset the node asked for. The node
  erases each 4 KB sector as it reaches it and writes 256-byte pages (absolute flash offsets);
  the last page is padded with 0xFF. On status 1 the service resends from the offset given.
- `UPDATE_END`: the node hashes the whole written image (SHA-256 by the RP2350's hardware,
  `pico_sha256`) and compares with `UPDATE_BEGIN`'s. On a match it answers `UPDATE_DONE` 0,
  waits ~200 ms for that to leave, and restarts into the new partition with
  `rom_reboot(REBOOT2_FLAG_REBOOT_TYPE_FLASH_UPDATE, …, partition start in XIP, 0)`.
- If the link drops mid-update, nothing changes: the running image is untouched and the next
  `UPDATE_BEGIN` starts over.

## 4. Who may update

- Over USB: whoever has the service (as today with picotool).
- Over Wi-Fi: only the service holding the node's key, since every frame is authenticated by
  the encrypted link. The node refuses `UPDATE_BEGIN` on any other path.

## 5. Service and window

- `POST /api/v1/nodes/<serial>/update` with no body: the service sends the firmware it ships
  with (for development: the newest build in `~/.cache/roamba/firmware/pimoroni/roamba_m4.uf2`,
  later the copy the installer puts beside the service).
  The setting `advanced.firmware_file` points elsewhere (empty = that default). The file is
  read again whenever it changes.
- The version offered and the check that it's a Roamba image come from the image's own binary
  info (what `picotool info` shows): the program name must start with `roamba` and the program
  version (`pico_set_program_version` in `firmware/CMakeLists.txt`, from the same
  `ROAMBA_VERSION_*` as `HELLO`) must be `major.minor.patch`. Nothing else travels with the
  `.uf2`.
- The update runs inside the node's session loop (`service/src/ota.rs`), one chunk per
  `UPDATE_ACK`, so reports keep flowing. No answer for 5 s sends the chunk again, 3 times, then
  the update fails; `UPDATE_DONE` may take 15 s. Nodes before 0.9.0 are refused up front.
- State gains `update: {state: idle|sending|verifying|restarting|confirming|done|failed, percent, error}`
  per node, and `firmware_available` (the version the service would install).
- The window's node card shows "Update to 0.9.0" when `firmware_available` is newer than the
  node's firmware, a progress bar while sending, and the result.
- After `UPDATE_DONE` 0, the service expects the node back within 30 s on the new version, and
  reports "rolled back" if it comes back on the old one.
- Back on the new version is not done yet: the image runs on trial and the node can still roll
  back for up to about a minute (§8). The update is `confirming` (the window shows
  "Confirming…") until 70 s have passed with the node still connected on the new version
  (→ `done`), or the node says `HELLO` on another version (→ `failed`, "Rolled back: the node
  came back on X, not Y. It may not have confirmed the new firmware in time."). A node whose
  link drops while confirming stays `confirming` until it says which version it came back on;
  not back within 30 s after the window → `failed`. No new update starts while confirming.

## 6. First install (once per node, by USB)

Each node needs one last ordinary flash to set up the partition table. From the window (the
usual way): hold BOOTSEL, plug the board in, open the Firmware page and press **Flash Roamba**.
The service does it through the board's USB drive (`RP2350`), no picotool needed
(`service/src/web/boards.rs`, gui-plan §9):

1. Copies `roamba_pt.uf2` onto the drive. The bootrom writes the table (one `absolute` block at
   the start of flash) and restarts; with nothing bootable in the new partitions it comes back
   in BOOTSEL. The service waits for the drive to go and come back before going on, so the
   firmware can't land in flash without the table.
2. Copies `roamba_m4.uf2` onto the drive that came back. The bootrom puts it into partition A
   and starts it on trial (§2); the service's USB scan (every 2 s) finds the node and sends
   `SYNC`, which keeps it. The window shows the node when it says `HELLO`.

By hand, the same two copies (drag `roamba_pt.uf2`, wait for the drive to come back, then drag
`roamba_m4.uf2`), or with picotool:

1. `picotool load roamba_pt.uf2`, then `picotool reboot -u` (installs the table, back to
   BOOTSEL).
2. `picotool load -x roamba_m4.uf2` (goes into partition A).

A board with an older, unpartitioned Roamba can't boot it after the table goes on: writing the
table erases the first 4 KB sector of flash, where that image's start and its boot block are,
and partition A (from 32 KB) begins mid-image. So it returns to BOOTSEL as a new board does.

The end of flash isn't partitioned or written, so pairings, saved controllers, the Wi-Fi
network and the node key all survive. A node without the table answers `UPDATE_READY` 3 and
the window says it needs a USB flash first.

## 7. Also fixes

With two nodes plugged in, picotool can't pick one by serial (both share Roamba's USB IDs).
Updating through the service targets a node by its serial, so this goes away.

## 8. Lessons from the first hardware tests (firmware 0.9.3)

From node B and a survey of other RP2350 projects (pico-examples `ota_update`, the SDK's
rpi-connect OTA code, Sming, the RP2350 datasheet §5.1.17 and the bootrom source):

- **Don't wrap `rom_explicit_buy()` or `rom_flash_op()` in `flash_safe_execute`.** Since SDK
  2.1 they do that themselves, and nesting it leaves interrupts disabled (pico-sdk issue
  #3298). Our 0.9.0–0.9.2 did, so a node froze as soon as it confirmed a new image, and the
  confirm was unreliable.
- **Pick the target as the A/B partner of the running partition** (`rom_get_boot_info`,
  `rom_get_b_partition`, `rom_get_partition_table_info`), not `rom_get_uf2_target_partition`:
  that returns what a drag-and-drop would target, which is the running partition while it is
  on trial, and it disturbs the trial's bookkeeping. Updates are refused while on trial.
- **The trial is 16.7 s** (the bootrom's watchdog). Reaching the service over Wi-Fi can take
  longer, so a node on trial reloads the watchdog every 4 s for up to a minute while it waits.
- **Trial or not** comes from `boot_info.tbyb_and_update_info & BUY_PENDING`.
- **Reads outside the running partition** go through `XIP_NOCACHE_NOALLOC_NOTRANSLATE_BASE`:
  the image hash check and BTstack's storage (`src/flash_bank.c`).

## Over Wi-Fi: open problem (2026-12-16)

Updating over Wi-Fi is unreliable; the window warns about it (the Update button stays). Over
USB it works every time. What was found on node B, and what's fixed but not yet proven:

- **Slow join after the restart.** The node tried WPA2, then WPA2/WPA3, then WPA3 (the
  network's mode), several seconds each: ~40 s before it could reach the service, past the
  one-minute trial, so 0.11.5 rolled back. 0.11.6 remembers the mode that worked and
  stretches the trial to three minutes; with it, B came back on 0.11.6 after 116 s.
- **First connections unanswered.** After joining, B's first 4 TCP connections got no answer
  (89–113 s after start) and never showed in the service log, though ping worked. Not
  explained yet; possibly the PC's neighbour cache marking the node unreachable while it
  restarted. Next step: a packet capture (`pktmon`, needs an admin shell).
- **Link dropped on a burst.** "receive buffer overflow" (fixed in 0.11.4) and "out of send
  memory" with a Joy-Con's reports (fixed in 0.11.7, built, not installed).
- **Silence until power-cycled** after 0.11.2's restart: 0.11.5's watchdog should restart a
  node whose main loop stops; not yet seen.
- Nodes now report why their Wi-Fi link closed at the next connection (LOG), which is how the
  above was found. Console `link wifi` (0.11.3) forces the Wi-Fi tunnel on a node still on
  USB, but the service refuses it while the USB link is open.

Nodes now: A 0.11.5 (USB), B 0.11.6 (USB). 0.11.7 is built and committed.

### Later the same night: extra resets after an update restart

Updating over USB, a node sometimes resets once or twice more within ~10 s of restarting
into the new image, then settles on it, confirmed (0.11.7 on both nodes: a second HELLO 8–11 s
after the first; 0.11.9 on A: "no answer to the opening PING", found again, reset, then
HELLO; 0.11.8 on A: clean). Ruled out: the Wi-Fi mode being stored at join (reproduced with
console `wifi mode 0` + `wifi rejoin` on 0.11.9: no reset) and flash writes in general (node
settings toggled: no reset). Not yet ruled out: the bootrom's trial/TBYB handling with the
0.11.5 watchdog already running in the old image at `rom_reboot`. Next: capture the console
across the update restart (the console only reopens ~1.5 s in) or read the reset reason
(`watchdog_hw->reason`, POWMAN chip reset) at boot and send it as a LOG. Also seen: 20 s
after one restart, A's Wi-Fi was "join failed" before it retried.
