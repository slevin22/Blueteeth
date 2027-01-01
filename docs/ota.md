# Firmware updates over the tunnel (OTA)

Owner request, 2026-12-16: update a node's firmware from Blueteeth (the window), over whichever link
the node is on (USB or Wi-Fi), without picotool or the BOOTSEL button.

Based on Raspberry Pi's `pico-examples/pico_w/wifi/ota_update` (RP2350 A/B partitions and
"try before you buy"), adapted to the Blueteeth tunnel.

## 1. Flash layout

The Pico Plus 2 W has 16 MB of flash. A partition table splits the start of it into two app
partitions; the rest stays unpartitioned, so the BTstack storage at the very end (bonds,
Switch 2 controllers, Wi-Fi network and node key, `PICO_FLASH_BANK_STORAGE_OFFSET` =
16 MB − 8 KB) is never touched by an update or by installing the table.

| # | Name | Start | Size | Families |
|---|---|---|---|---|
| 0 | Blueteeth A | 32 KB | 4 MB | rp2350-arm-s |
| 1 | Blueteeth B (linked to A) | after A | 4 MB | rp2350-arm-s |
| – | unpartitioned | rest | ~8 MB | absolute |

The firmware is about 1.1 MB today, so 4 MB leaves plenty of room. The Wi-Fi chip's firmware
stays built into the image (no separate CYW43 partition): one file per update.

`firmware/partitions.json` holds the table; `picotool partition create` turns it into
`blueteeth_pt.uf2` at build time.

## 2. Images

- Built with `PICO_CRT0_IMAGE_TYPE_TBYB=1`: a newly installed image boots on trial.
- On a boot after an update (`rom_get_last_boot_type() == BOOT_TYPE_FLASH_UPDATE`) the node
  calls `rom_explicit_buy` when the service first talks to it (a SYNC over USB or Wi-Fi). If that doesn't happen within the bootrom's trial window (16.7 s), the
  watchdog restarts it into the previous image. A bad update therefore can't leave a node
  stuck, and BOOTSEL (in ROM) always remains as a last resort.
- Signed by this PC from firmware 0.11.13 (§9): a node takes only images signed with the
  key its own firmware was built with, and none older than it runs or has run. (Not secure
  boot: that needs OTP fuses burned, which can't be undone. The bootrom still boots any image
  copied on by BOOTSEL, which needs the board in hand.)

## 3. Protocol (tunnel messages 0x77–0x7C)

Every message is a normal tunnel frame; over Wi-Fi it's inside the encrypted records (§8 of
`protocol/tunnel.md`).

| ID | Name | Direction | Payload |
|---|---|---|---|
| 0x77 | `UPDATE_BEGIN` | service → node | size u32 LE, sha256 [32], version major/minor/patch u8×3, signature [64], then from 0.11.25 an optional flags u8 (bit 0: going back confirmed, §9) (103 or 104 bytes; before 0.11.13 without the signature, 39 bytes) |
| 0x78 | `UPDATE_READY` | node → service | status u8 (0 ok, 1 busy, 2 too big, 3 no partition table, 4 bad request, 5 not signed by this node's key, 6 older than the node takes, 7 this board takes no updates over the tunnel, 8 couldn't check the signature: ask again), chunk u16 LE (largest data chunk it accepts) |
| 0x79 | `UPDATE_DATA` | service → node | offset u32, data (≤ chunk bytes) |
| 0x7A | `UPDATE_ACK` | node → service | offset u32 LE of the next byte it wants, status u8 (0 ok, 1 out of order, 2 flash error, 3 not started) |
| 0x7B | `UPDATE_END` | service → node | none |
| 0x7C | `UPDATE_DONE` | node → service | status u8 (0 verified, restarting; 1 hash mismatch; 2 size mismatch; 3 flash error; 4 not started; 5 signature or version refused; 6 built for another board; 7 couldn't check the signature) |

- The image sent is the binary for partition A/B, taken from the build's UF2 (family
  `rp2350-arm-s`, blocks in address order, gaps filled with 0xFF). The service checks the UF2's
  family and that it's a Blueteeth image before sending.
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
  `UPDATE_BEGIN` starts over. One that is refused leaves the update under way as it is.

## 4. Who may update

- Over either link, only images signed by the PC whose public key the node's firmware was
  built with, and no older version than it runs or has run (§9, from 0.11.13).
- Over USB: whoever has the service (as today with picotool).
- Over Wi-Fi: only the service holding the node's key, since every frame is authenticated by
  the encrypted link. The node refuses `UPDATE_BEGIN` on any other path.

## 5. Service and window

- `POST /api/v1/nodes/<serial>/update` with no body: the service sends the firmware it ships
  with (for development: the newest build in `~/.cache/blueteeth/firmware/pimoroni/blueteeth_m4.uf2`,
  later the copy the installer puts beside the service).
  The setting `advanced.firmware_file` points elsewhere (empty = that default). The file is
  read again whenever it changes.
- The version offered and the check that it's a Blueteeth image come from the image's own binary
  info (what `picotool info` shows): the program name must start with `blueteeth` and the program
  version (`pico_set_program_version` in `firmware/CMakeLists.txt`, from the same
  `BLUETEETH_VERSION_*` as `HELLO`) must be `major.minor.patch`. Nothing else travels with the
  `.uf2`.
- The update runs inside the node's session loop (`service/core/src/ota.rs`), one chunk per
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
usual way): hold BOOTSEL, plug the board in, open Nodes → Set up and update and press **Flash Blueteeth**.
The service does it through the board's USB drive (`RP2350`), no picotool needed
(`service/src/web/boards.rs`, gui-plan §9):

1. Copies `blueteeth_pt.uf2` onto the drive. The bootrom writes the table (one `absolute` block at
   the start of flash) and restarts; with nothing bootable in the new partitions it comes back
   in BOOTSEL. The service waits for the drive to go and come back before going on, so the
   firmware can't land in flash without the table.
2. Copies `blueteeth_m4.uf2` onto the drive that came back. The bootrom puts it into partition A
   and starts it on trial (§2); the service's USB scan (every 2 s) finds the node and sends
   `SYNC`, which keeps it. The window shows the node when it says `HELLO`.

By hand, the same two copies (drag `blueteeth_pt.uf2`, wait for the drive to come back, then drag
`blueteeth_m4.uf2`), or with picotool:

1. `picotool load blueteeth_pt.uf2`, then `picotool reboot -u` (installs the table, back to
   BOOTSEL).
2. `picotool load -x blueteeth_m4.uf2` (goes into partition A).

A board with an older, unpartitioned Blueteeth can't boot it after the table goes on: writing the
table erases the first 4 KB sector of flash, where that image's start and its boot block are,
and partition A (from 32 KB) begins mid-image. So it returns to BOOTSEL as a new board does.

The end of flash isn't partitioned or written, so pairings, saved controllers, the Wi-Fi
network and the node key all survive. A node without the table answers `UPDATE_READY` 3 and
the window says it needs a USB flash first.

## 7. Also fixes

With two nodes plugged in, picotool can't pick one by serial (both share Blueteeth's USB IDs).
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
- **Never add a BTstack timer that may already be listed** (0.11.15): Release builds skip
  the assert and the list can loop on itself, hanging the run loop. Remove it first, or start
  it once. And handle no tunnel frame before start-up is done (`usb_link_start()` last).
- **Trial or not** comes from `boot_info.tbyb_and_update_info & BUY_PENDING`.
- **Reads outside the running partition** go through `XIP_NOCACHE_NOALLOC_NOTRANSLATE_BASE`:
  the image hash check and BTstack's storage (`src/flash_bank.c`).

## Over Wi-Fi: open problem (2026-12-16)

Updating over Wi-Fi was unreliable, and the window warned about it until 2026-12-16 evening, when
the warning was removed after the fixes below (0.11.24: 4 of 4 Wi-Fi updates confirmed). Over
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

**Retested 2026-12-16 evening (both nodes on 0.11.19, B on Wi-Fi only).** Sending B 0.11.19
again (the same version is accepted; only older is refused) failed at 40%, 26 s in: the service
heard nothing for 5 s and closed the link ("The link to the node dropped during the update;
nothing changed"). B did not reset (no reset report) and was back on Wi-Fi 15 s later,
reporting its last link "closed 93 s after start: Wi-Fi down": the node itself lost the Wi-Fi
connection mid-transfer, not the TCP session. Suspect: the flash writes. Each 4 KB erase and
each 256-byte program runs in `flash_safe_execute` with both cores and interrupts held off
(`ota_write_page`), about 160 erases and 2,570 programs for a 657 KB image, while the CYW43
driver needs servicing. Over USB the same writes are harmless. Next: log the CYW43 link status
and the longest flash hold in the LOG sent after a dropped link, and try erasing ahead in small
steps between network polls.

**"A frame failed to open" after an update restart: found and fixed (0.11.24).** The first
Wi-Fi session after an update restart often closed 20–35 s in with "a frame failed to open
(wrong key?)", on both nodes. 0.11.21–0.11.23 put the details in the close reason: record 2
failed its check, but opened with the previous counter, and its bytes were the same as
record 1's (the SYNC), while the last finished frame was the opening PING. So SYNC's record
was opened twice. The cause: SYNC's handler reads the Wi-Fi signal strength, a CYW43 ioctl,
and while the driver waits for the answer it hands lwIP any packets that arrive. lwIP then
calls `net_on_receive()` again from inside the handler, and that call opened the record still
at the front of the buffer with the next counter. After an update the first SYNC also confirms
the image and stores the minimum version (flash writes), which leaves time for more packets to
arrive, so it showed up mostly then. 0.11.24 takes each record out of the buffer before its
frames are handled and doesn't open records from inside a frame handler (the outer call opens
what arrived). Also since 0.11.21: a record that fails says whether a neighbouring counter
opens it. Service: over Wi-Fi a node now has 190 s to come back after an update restart (its
trial is 180 s), instead of 30 s. Tested: four updates of node B to 0.11.24 over Wi-Fi, all
confirmed, none with the error. Still open: in two of the four, the first session went silent
both ways for 5 s (28 s and 58 s after start) and reconnected within seconds; the node reported
"nothing from the service for 5 s", with Wi-Fi still up.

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

**Found (2026-12-16, from the code; fixed in 0.11.15, to confirm on hardware).** The 8 s
watchdog's feed timer was added to BTstack's timer list twice:

1. After `rom_reboot`, the new image waits up to 3 s for the console with TinyUSB running, so
   the device enumerates and the service (waiting for the node) sends `SYNC` into the
   vendor endpoint's FIFO.
2. `usb_link_start()` ran straight after `cyw43_arch_init()`. With
   `pico_cyw43_arch_lwip_threadsafe_background` the USB worker runs from a low-priority
   interrupt as soon as it's pending, so that `SYNC` was handled at once, while `main()` was
   still initialising BTstack, before `ota_init()`.
3. On a trial boot, `SYNC` → `ota_service_reached()` → `rom_explicit_buy()` (confirmed) →
   `ota_watchdog_start()`: watchdog armed for 8 s, feed timer added.
4. Then `main()` reached `ota_init()`: "trial and confirmed" took the `else` branch and called
   `ota_watchdog_start()` again, adding the same timer a second time.
5. `btstack_run_loop_base_add_timer()` only asserts on a timer that is already listed
   (asserts are off in the Release build) and links it in again. With the new timeout a few
   ms later than the old one, the timer ends up pointing at itself. The next `add_timer`
   (the feed itself, 1 s later, or the light's timer) walks that loop for ever: the run loop,
   USB, the console and the tunnel all stop ("endpoint stalled", "no answer to the opening
   PING"), and the watchdog restarts the node 8 s later, about 9 s after boot.
6. That boot is a normal one (the image is already bought), the `SYNC` race is harmless
   without a trial, and the node settles on the new firmware, confirmed. It also sent
   "restarted by the watchdog: the node had stopped responding" at its first `SYNC`: look for
   it in the service log of those updates.

This matches every report: only after an update restart (only a trial boot starts the
watchdog in `ota_service_reached()`), only over USB (Wi-Fi isn't up that early), sometimes
not (when `SYNC` came after `ota_init()`, as on 0.11.8), a second HELLO 8–11 s after the
first, and settling on the new image. The suspected TBYB/watchdog interaction doesn't fit:
`rom_reboot` reprograms the watchdog itself, and a reset before the confirmation would have
gone back to the old firmware (the bootrom only runs an unconfirmed image on a flash-update
boot), not settled on the new one.

Fix (0.11.15): `ota_watchdog_start()` runs once (`ota_watchdog_running`); `usb_link_start()`
moved to the end of `main()`'s set-up, so no tunnel frame is handled before everything is
initialised; the Nodes page's and the console's restart timers are removed before being
added again (a second Restart would have hit the same BTstack trap).

**Reset report (0.11.15).** To confirm the fix and catch anything else, each boot records why
it started (`src/resets.c`, `src/reset_report.c`): the watchdog's REASON (timer or forced)
and whether scratch[4] holds `watchdog_enable()`'s mark, POWMAN `CHIP_RESET` (power on,
brown-out, RUN pin, debugger, rescue, glitch, SYSRESETREQ), the bootrom's boot type
(normal, flash update, ...), partition and trial flag, and what the previous boot left
behind: its uptime (updated every second), the restart it asked for (update, console, Nodes
page) and how far it got (on trial, confirmed, watchdog armed, service reached). The last 4
boots and a counter live in `.uninitialized_data` (104 bytes, magic and checksum), which a
watchdog or software reset keeps and a power cycle loses ("no history from before"). Printed
at boot and by the console's `resets` (with the raw registers); sent once per boot as a LOG
at the first `SYNC`, WARNING when the reset wasn't expected (anything but power on or a
restart the node chose), else INFO, e.g. "boot 7 (0.11.15, partition 1, normal boot):
watchdog: the node stopped for 8 s after 9 s; before: restart into new firmware after 1820
s; power on. Unexpected resets: 1".

What it shows for each explanation, after an update to 0.11.15 or later:

| If the extra reset is ... | the LOG says |
|---|---|
| gone (the fix works) | one line, INFO: "boot N (…, flash update boot, on trial): restart into new firmware after … s", and no second line within seconds |
| our 8 s watchdog again (another hang) | WARNING "watchdog: the node stopped for 8 s after X s", the previous boot reached trial + confirmed + watchdog (`resets`: `reached 0x07`/`0x0f`); X is the last second it ticked, so ~8 s before the reset |
| the trial running out (bootrom) | "trial ran out (bootrom watchdog): back to the previous firmware", partition back to the old one, the old version |
| a reboot by the bootrom, picotool or a USB reset request | "forced restart (bootrom, picotool or a USB reset request)" (forced, nothing planned) |
| the supply dipping on plug-in / re-enumeration | "brown-out: the supply dipped", or "power on" with no history |
| only USB re-enumerating (no chip reset at all) | no new line: the boot number and uptime (`resets`, the window's uptime) carry on |

**Fixed in 0.11.19: update restarts called a hang.** An update restarts through the bootrom's
`rom_reboot()` with a 10 ms delay, and the bootrom does that by arming the watchdog *timer*, so
the next boot sees watchdog reason TIMER, not FORCE. Up to 0.11.18 the report looked at the
planned restart only for FORCE, so every update restart read "watchdog: the node stopped for 8 s"
(or "watchdog ran out (not armed by this firmware)" when the old boot hadn't armed its own
watchdog) and counted as unexpected. Node B's record after its 0.11.18 update showed it: reason 1
(timer), planned 1 (update), back within 2 s. A planned restart now wins whichever way the
watchdog fired. The fix is in the new firmware's reading of the old boot's record, so the first
update *to* 0.11.19 already reads correctly.

## 9. Signed updates and anti-rollback (firmware 0.11.13)

A security review found that a node took any image whose SHA-256 matched the one the sender
gave, and only printed the version: anyone with local USB access or a node key could install
any image, older ones included. From 0.11.13 the node also checks a signature and the version.

**Keys.** One ECDSA P-256 key pair per PC that builds and sends firmware:

- Since key slots (firmware 0.12.0) there are two pairs. **The slot key**,
  `slot-signing.key` in the same folder, is what the service signs updates with and what its key
  slot on every node holds; "New keys" replaces it. **The release key**, below, is the one built
  into firmware, which nodes before 0.12.0 check and which signs release manifests
  (`docs/releases.md`); nothing in the service replaces or deletes it. Up to version 0.5.0 one
  key was both: the first start after it copies that key to `slot-signing.key`.
- private: `%ProgramData%\Blueteeth\signing\firmware-signing.key` (the 32-byte scalar; moved
  there from `%LOCALAPPDATA%\Blueteeth\signing` on 2026-12-17; the folder is inside the private
  data folder, usable by SYSTEM and Administrators only, `icacls` by SID; on
  Linux/macOS `~/.local/share/blueteeth/signing/`, 0700/0600). Made once, never replaced, never
  logged.
- public: `firmware-signing.pub` beside it, and a copy in `firmware/signing/firmware-signing.pub`
  (committed). Text: `#` comment lines, then the SEC1 uncompressed point (`04‖X‖Y`, 65 bytes)
  in hex.
- `blueteeth-service --make-signing-key [PUBLIC_KEY_COPY]` makes the key if missing and copies
  the public key into the checkout's `firmware/signing/` (found from the current folder, or
  the path given). It never replaces a different public key there: delete that file first if
  this PC's key is to take over. On a PC with only a slot key it starts as a copy of that. The
  service makes only the slot key at start-up.
- The firmware build (`firmware/CMakeLists.txt`) reads the `.pub` into
  `generated/fw_signing_key.h`; configuring fails with instructions if it's missing or
  malformed. `-DBLUETEETH_SIGNING_PUBLIC_KEY=<file>` uses another file.

**What is signed.** `"roamba-fw-sig-v1"` (16 bytes ASCII; the old name, kept: `docs/rename.md`) ‖ version major, minor, patch ‖ size
u32 LE ‖ SHA-256 of the image (32) = 55 bytes; ECDSA P-256 over their SHA-256, sent as `r‖s`
(32 bytes each, big-endian) at the end of `UPDATE_BEGIN`. The version is inside, so an old
signed image can't be passed off as a new one. The board isn't a field of its own, but the image names
the board it was built for and its hash is signed, and the node compares that name with its own before it
restarts (`UPDATE_DONE` 6). A field would add nothing, and nodes up to 0.15.0 would refuse such a
signature. Vectors: `fwsig` lines in
`protocol/vectors.txt` (made by an independent script), checked by the service's
`tests/tunnel_vectors.rs` and the firmware's `tests/test_fw_sign.c`.

**Signing.** The service signs when it starts an update (`Shared::start_update`), with the slot
key for nodes on 0.12.0 or later and the release key for ones on 0.11.13 or later. Nodes before 0.11.13 take only the
39-byte unsigned `UPDATE_BEGIN`, so they get that. A node on 0.11.13+ with no key on this PC:
the update is refused up front ("Make a signing key first: run `blueteeth-service
--make-signing-key` on this PC"), and Nodes → Set up and update and the node's Firmware box say so.
With a key, Nodes → Set up and update shows "Signed by this PC" and the key's fingerprint.

**Node checks** (`src/ota.c`, `src/fw_sign.c`, mbedtls ECDSA/ECP/bignum, about 26 KB of flash):

1. `UPDATE_BEGIN` of 39 bytes (unsigned) → `UPDATE_READY` 5; any other length but 103 → 4.
2. Version older than the running version, or than the stored minimum → `UPDATE_READY` 6.
3. Signature not by the embedded key → `UPDATE_READY` 5 (checked up front so a refused image
   isn't sent first). A check that couldn't run for lack of memory → 8, and the service asks
   again up to 5 times, 2 s apart (`protocol/tunnel.md` §9).
4. `UPDATE_END`: after the hash of what was written matches, the signature (over that hash)
   and the version rule are checked again before `ota_written` is set and before any
   restart; a failure answers `UPDATE_DONE` 5 and nothing changes.

The service shows statuses 5 as "The update isn't signed by this PC's Blueteeth key…" and 6 as
"The node refuses firmware older than…" (going back: "The node doesn't go back below 0.11.13…").

**Anti-rollback.** The minimum version is kept in flash (BTstack TLV, tag `RFWM`, 3 bytes): when
a new image confirms itself (`rom_explicit_buy`), the minimum becomes its version. The same
version again is allowed (reinstalling); anything older than the running version or the
minimum is refused over either link. Console `ota` shows the key's first bytes and the lowest
version taken.

**Going back from the window (firmware 0.11.25).** When the firmware on this PC is older than a
node's, the Nodes page offers **Go back to x.y.z** and always asks first ("Go back to x.y.z on
<room>?", with what goes away). Confirmed, the window sends `{"older": true}` with
`POST /api/v1/nodes/<serial>/update`; without it the service refuses an older image. The
service then sets bit 0 of `UPDATE_BEGIN`'s flags byte, and the node takes anything from
0.11.13 up (the first firmware that checks signatures: going lower would leave a node that
takes unsigned updates). The image must still be signed by this PC's key, so the flag only
lifts the version rule. When the older image confirms, the minimum follows it down. Nodes before
0.11.25 refuse going back (status 6) and say so; the window offers it only from 0.11.25.
Tested 2026-12-16: node B 0.11.25 → 0.11.24 over USB, confirmed, and still on 0.11.24 after a
restart (the images carry no bootrom version, so the bootrom doesn't prefer the newer one).

**Recovery: BOOTSEL.** Hold BOOTSEL, plug in, and copy an older
`blueteeth_m4.uf2` onto the `RP2350` drive (or use **Flash Blueteeth**). That needs the board in
hand, and works below 0.11.13 too. When that image confirms, the minimum follows it down. The same goes for a node whose
firmware was built with another PC's key (or a lost key): flash it over USB once, a Pico by BOOTSEL,
an ESP32 with **Reflash** on Nodes → Set up and update (docs/esp32.md).

**Transition (once).** Nodes on 0.11.12 and earlier accept unsigned images, so the first signed
firmware is installed the old way:

1. Run `cargo run --release --bin blueteeth-service -- --make-signing-key` from `service/`. Commit
   `firmware/signing/firmware-signing.pub`.
2. Build the firmware (0.11.13): it embeds that key.
3. Update each node from the window as before: a 0.11.12 node gets the unsigned form and takes
   it. Once it confirms 0.11.13, it stores 0.11.13 as its minimum.
4. From then on every update is signed by the service, and the nodes refuse anything else.

## 10. A node on another server (borrowing it)

A server offers a node the firmware that server ships with. When a server is behind the one whose
window is open, the node's entry says so (`newer_here`: the version this PC has, and why the node
can't come over, if it can't) and offers **Take it to update…** (`service/src/web/node_loans.rs`):

- `POST /api/v1/nodes/<serial>/borrow` (admins) makes this server the node's home server, so the
  other lets it go (docs/clustering.md "Where a node lives"). The other needs 0.9.5 or later: before,
  it took the node back each time it called, so the node never looked for another server. It is updated here, its home is the lender until it's
  back, and then what the owner had set. `borrow` in the node's state says how that goes.
- Each move has 60 s and the update 15 minutes; then it goes back, updated or not. If it can't go
  back it stays here, and the window says so.
- What the home was is kept in this server's own settings (`borrowed_nodes`), so stopping half way
  puts it back.
- Only nodes on Wi-Fi: one on USB can't move. Its server needs the newer Blueteeth, or it has to be
  plugged in here.
