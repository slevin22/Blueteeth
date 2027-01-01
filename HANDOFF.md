# Build log, up to 2026-12-17

**History, not the current state.** Kept for the reasoning behind early decisions, under the names of the
time. For today's Blueteeth start with the [README](README.md), and to build it with
[docs/building.md](docs/building.md).

## State on 2026-12-16
- **Released:** Roam BT 0.1.0, tag `v0.1.0` on the private repo `slevin22/Roam-BT`: Windows installer (with usbip-win2), `.deb`, `.rpm`, firmware for three boards, signed release manifest. Packaging and release steps: `docs/packaging.md`, `docs/releases.md`.
- **Renamed** from Roamba on 2026-12-16 (`docs/rename.md` lists what kept the old name for compatibility).
- **The owner's PC:** the service and tray run from development builds; data in `%ProgramData%\RoamBT` and `%LOCALAPPDATA%\RoamBT`. Both nodes run firmware 0.11.19 over USB.
- **Open:** the hardware tests on the progress page (`docs/progress.html`); the copyright line in `packaging/LICENSE.txt`; an app icon; an installer signing certificate (optional).
- The sections below are the build log in order, kept for the reasoning behind decisions.

## Fix 1: false "not signed by this PC's key" update error (2026-12-16, 23:15)

**Asked for:** the owner said "Fix it" to: have the node tell "couldn't check the signature" apart from "wrong key" and log its free memory, and have the service retry by itself, with a clearer message if it still fails. Nothing here is committed; the owner hasn't asked for a commit of this fix.

**The problem.** Node 0190 (M5Stack ATOM U, ESP32, on Wi-Fi) sometimes refuses a good update with "The update isn't signed by this PC's Blueteeth key… flash it once over USB". The key is right: the same file and key went through on a second try at 21:33 and 23:00. The signature check returned false for any failure, out of memory included.
- Likely cause: too little memory with Wi-Fi and Bluetooth both on. A comment in `ota_esp32.c` says the same check ran out of memory when it ran at the end of an update. **Not yet seen on the node itself.**

**Done (in the working tree):**
- `firmware/src/fw_sign.c/.h`: `fw_sign_verify` (bool) is now `fw_sign_check`, returning `FW_SIGN_BAD`, `FW_SIGN_GOOD` or `FW_SIGN_UNCHECKED`. Only `FW_SIGN_GOOD` may be installed. Renamed so an old caller can't compile and read it backwards.
- `firmware/src/ota.c/.h`, `firmware/esp32/main/ota_esp32.c`: new `UPDATE_READY` status 8 and `UPDATE_DONE` status 7, "couldn't check". With status 8 the chunk field holds the node's largest free memory block (ESP32; 0 on a Pico).
- `service/core/src/ota.rs`, `service/src/bin/blueteeth-service/node_setup.rs` (`apply_update`), `service/core/src/tunnel/message.rs` (comment): on status 8 the service sends `UPDATE_BEGIN` again, up to 5 times, 2 s apart, and logs the free block. After that it shows `NOT_CHECKED`, which is about memory, not keys.
- `firmware/tests/test_fw_sign.c`, `firmware/tests/CMakeLists.txt`: a test that fails each of the check's 1,558 allocations in turn.
- `protocol/tunnel.md` §9, `docs/ota.md`; firmware version 0.11.40 in `firmware/CMakeLists.txt`.

**Checked:** 13 of 13 C test programs, all Rust tests and clippy pass. Built: Pimoroni and ATOM U firmware 0.11.40 in `%USERPROFILE%\.cache\blueteeth\firmware\` (`pimoroni`, `esp32_atom_u`), and the service at `%USERPROFILE%\.cache\blueteeth\service-target\release\blueteeth-service.exe`. Pico 2 W and Pico W were not built.

**Result (2026-12-17, 09:56 to 10:01):** the cause is confirmed. In the second of five repeat updates, Node 0190 answered the update request with "couldn't check" and the service logged "too short of memory to check the update (largest free block 432 bytes); asking again". The request sent again 2 s later was accepted and the image started sending, where 0.11.39 would have reported the false key error. One of the five ran all the way through (sent, checked, restarted, confirmed). The others failed only because the Wi-Fi link dropped (see below), never with a key error. No `NOT_CHECKED` (5 retries used up) was seen.

**State now:**
- Node 0190 and Den run 0.11.40 (the owner updated Den from the window at 09:57, which also confirmed the restored signing key works). The living room Pico is on 0.11.39.
- The installed Blueteeth (`%LOCALAPPDATA%\Programs\Blueteeth`) now runs this fix's service build; the 0.2.0 exe is kept beside it as `blueteeth-service-0.2.0.exe`. The `run\` copy is no longer used.
- **Signing key:** the Claude app gives programs it starts a private copy of `%LOCALAPPDATA%`, and the original key lived only there. The installed service, started outside the app, had made a new key (refused by every node). The original key pair was copied into the real `%LOCALAPPDATA%\Blueteeth\signing` on 2026-12-17; the new one is kept as `*.unused-caf0`. The owner should back the key up.
- **Wi-Fi dropouts on Node 0190:** its link dropped every 20 to 30 s (both ends logged 5 s of silence at once; the node counted about 2,700 link failures starting about 4 h after boot). A power cycle at 09:58 helped for a while. Noted as a to-do in `docs/gui-plan.md` §9, not looked into.

**Left to do (the owner tabled the M5/ESP32 firmware on 2026-12-17; pick these up only when asked):**
1. Commit this fix (the owner hasn't asked yet).
2. Optional: more free memory for the check on the ESP32, so it seldom needs a retry (432 bytes free at the worst point). Not started.
3. The living room Pico can take 0.11.40 (the owner does Picos from the window).

**Building:** service with `CARGO_TARGET_DIR=%USERPROFILE%\.cache\blueteeth\service-target` (never inside this synced folder). ESP32: run `%USERPROFILE%\esp\esp-idf\export.ps1`, then `idf.py -B %USERPROFILE%\.cache\blueteeth\firmware\esp32_atom_u build` in `firmware/esp32`.

**Git:** the original session ("Resume from handoff") finished swapping in the cleaned history, so commits work here again; `main` was at `d94e663` after it, and every older commit ID changed. `origin` is `slevin22/Blueteeth`. Commits are authored as the owner's GitHub no-reply address (repo-local config). The checks in `.githooks` refuse real device addresses, node serials, home network addresses, the user folder name and e-mail. That session was also asked to keep off the files above until this fix is done.

**Related, from the same evening:**
- The keyboard fix (BTstack's other CCC search, 0.11.39) is committed and on all three nodes. "BT5.0 KB" pairs in under 4 s through the living room node; not tested through Node 0190.
- The living room node refused two output reports just after that keyboard connected, so its Caps Lock light may not work. Not looked into.
- Nodes print samples of device reports, key presses included, only to a person at the console who types `reports on`: never by default, in LOG frames or in a log file.
- "Back to the list" on the Pair page didn't respond once after a timed-out pairing. Clearing it through the service worked; cause not found.
- `tools/adapter-test/` (untracked) is the test program for the desktop's Realtek adapter; waiting for the owner to run it there and send `result.txt`.

## What the project is
A Bluetooth "roaming" system for a stationary PC. Each room has a USB extender to the PC, with a **Pimoroni Pico Plus 2 W** ("node") plugged into it. All nodes share one Bluetooth identity, so a keyboard, mouse or controller paired once connects in either room. Nodes tunnel raw HID data over USB to a service on the PC, which creates one virtual device per Bluetooth device.

## Decisions already made with the owner (don't re-litigate)
- **Hardware:** 2× Pimoroni Pico Plus 2 W, **both arrived and connected to the owner's PC**. No Debug Probe yet, though one is recommended; until then, logs go over USB CDC stdio. The firmware must also build for `pico2_w` and `pico_w` (RP2040).
- **Up to 5 devices active at once**, on a single node if needed. The owner rejected designs with one board per device.
- **Host OS:** Windows **and** Linux.
  - Windows: a USB/IP server on localhost plus the usbip-win2 driver.
  - Linux: uhid with `BUS_BLUETOOTH`, so no controller translation is needed; USB/IP + `vhci-hcd` is the fallback.
- **Languages:** firmware in **C** (Pico SDK 2.x, BTstack, TinyUSB, CMake); service in **Rust**, cross-platform, with `nusb` for USB, a local web UI, and a Windows service / systemd unit.
- **Node selection when both rooms are in range** (plan §3.4):
  - BLE: the service picks the node with the strongest RSSI.
  - Classic: drop weak links, then deny that device on the dropping node for a while.
  - Build first-come coordination first (M7), then this (M7b).
- **Naming:** keep calling the boards "nodes" in the docs. The owner may ask to rename them "receivers" later; **don't rename them unless asked.**
- **Plan is complete through Linux support.** `docs/plan.md` is the source of truth.

## Coding standards (done, approved 2026-12-15)
`docs/CODING_STANDARDS.md` is written and the owner approved it. It **adds to** the owner's general standards at `3 Resources/Claude Standards/CODING_STANDARDS.md` (in the owner's Documents tree), which apply in full: vertical alignment, section banners, comments explain *why* and never record history, Conventional Commits, no new branches unless asked. Read both. Original brief, kept for reference:
- **General:**
  - Comments explain *why*.
  - Protocol constants are named, and cite their spec section.
  - All data from the radio or USB is untrusted, so bounds-check every length.
  - Never log link keys or LTK/IRK.
  - Unit tests for pure logic.
  - Formatters and linters are enforced.
- **Rust:**
  - `rustfmt`; `clippy -D warnings`.
  - No `unwrap`/`expect` outside tests or startup invariants.
  - Typed error enums in the library.
  - `#![forbid(unsafe_code)]` except in platform backend modules, which need `// SAFETY:` comments.
  - Doc comments on public items.
  - Platform code behind `cfg`, inside backend modules.
  - Minimal, vetted dependencies.
- **C (firmware):**
  - C11 (gnu11), with a `.clang-format`; `-Wall -Wextra -Werror`.
  - `snake_case`, with a module prefix per file (`tunnel_`, `bonds_`, ...); `static` for file-local symbols.
  - Fixed-width integer types; explicit endianness helpers.
  - No `malloc` and no VLAs.
  - Never block in BTstack or TinyUSB callbacks.
  - `static_assert` on wire struct sizes.
  - Pure modules also compile on the host for unit tests.
- **CI:** `cargo fmt --check`, `cargo clippy`, `cargo test`, and firmware builds for all three boards.

## Current state of the files (2026-12-15)
| Path | State |
|---|---|
| `docs/plan.md` | **Complete.** Latest plan (§3.4 arbitration, Linux support). |
| `docs/CODING_STANDARDS.md` | **Approved.** |
| `bt-roaming-plan.md` (root) | Older, Windows-only copy of the plan. Superseded by `docs/plan.md`; left in place for the owner to decide. |
| `service/` | **M2 Windows spike done and passing** `cargo fmt --check`, `cargo clippy --all-targets -D warnings`, `cargo test` (44 unit + 6 TCP integration tests). Modules: `usbip` (wire format), `descriptors`, `device` (standard/HID control, IN queue, unlink), `server` (threaded TCP, one client per device), `demo_devices` (circle mouse 1209:0001, Xbox 360 045E:028E). Bin `usbip-demo [mouse\|x360]`. Toolchain pinned to 1.100.1. |
| `docs/tests/M2-windows-usbip.md` | **PASSED (2026-12-15)** on Windows 11 Pro 26H2 (build 26300.10251) with usbip-win2 0.9.8.1, no test mode. Mouse: pointer circled, attach/detach 3×. Xbox 360: `xusb22` bound ("Xbox 360 Controller for Windows"), XInput slot 0 saw the stick circling at ~120 updates/s. Latency not measured. |
| `firmware/` | Two images, both building clean for the Pimoroni with `-Werror` and clang-format clean. **`roambt_m0`** (`src/m0_main.c`): bring-up, **passed**. **`roambt_m1`** (address cloning, plan §7 M1): `m1_main.c` plus modules `identity` (shared address + IR/ER in TLV), `bonds` (list/export/import/forget), `bond_text` (pure text format for export/import lines), `console` (serial commands; `help` lists them), `discovery` (`scan`), `hid_classic` (BTstack hid_host), `hid_le` (hids_client, continuous scan, reconnects to bonded devices incl. RPA resolution), `report_log` (rate-limited report printing). Each HID module logs whether a link was encrypted with **STORED** keys or a **NEW** pairing: that's the M1 evidence. |
| `firmware/tests/` | Host unit tests for pure modules (own CMake project, LLVM clang, preset `host`; `ctest --preset host`). `test_bond_text.c`: 65 checks pass. |
| `docs/tests/M1-address-cloning.md` | **BLE: PASSED (2026-12-15)** with the owner's Xbox Wireless Controller (BLE, public address `3C:FA:06:00:00:C2`, LE Secure Connections). Paired on A; reconnected to A with stored keys; bond copied to B; with A's radio off it connected to B with **stored keys, no pairing**, and input arrived; back to A the same way. **Classic: PASSED (2026-12-15)** with an Epomaker TH80 keyboard (Just Works, stored link key on A and on B). **M1 go/no-go passed on both transports.** |
| `firmware/CMakePresets.json` | **How to build.** Windows presets `pimoroni` (day to day), `pico2_w` and `pico_w` (releases), with all tool paths built in. Linux presets `linux-*` are untested; they're for releases and CI. Build with `cmake --preset pimoroni` and then `cmake --build --preset pimoroni`. This replaced a PowerShell build script, because the owner said general standards §1 (language choice) doesn't apply and tooling must work on Windows and Linux. |
| `docs/tests/M0-bringup.md` | **Passed** on both nodes (2026-12-15); owner confirmed the LED. |

**Nodes (both run `roambt_m1` as of 2026-12-15):**

| Node | Unique ID | Factory BD_ADDR | Port on this PC |
|---|---|---|---|
| A | `2307530000006681` | `28:CD:C1:00:00:A1`, **the shared address** | COM7 since it runs `roambt_m4` (was COM3) |
| B | `D04C810000004002` | `28:CD:C1:00:00:A9` | COM6 |

- Both are Raspberry Pi OUIs, read from the radio's OTP as MAC + 1.
- **Node B already holds node A's identity** (address, IR, ER), copied by a script that passed `export` lines port-to-port without displaying them. B's `addr` shows active address `28:CD:C1:00:00:A1`, so the BD_ADDR override works on hardware. No bonds yet on either node.
- **Reading serial without a terminal program:** `System.IO.Ports.SerialPort` with `DtrEnable = $true` (the SDK's USB stdio waits for DTR). Never send `export` from an agent session in a way that prints its output: it contains keys.
- **Reflashing without BOOTSEL works:** `picotool load -x <file>.uf2 -t uf2 --ser <unique ID> -f` (device-selection options go after the file). Tested on both nodes.
- **HCI dump is now opt-in:** `-DROAMBT_DEBUG_HCI_DUMP=ON` (default OFF) turns on the dump and BTstack's info log. Both print raw keys (`log_info_key` in `sm.c`, link keys inside HCI packets), so the plan's always-on dump would break standards §1.2. `ROAMBT_BOND_EXPORT` (default ON) gates the `export` command; turn it off or remove it before M6.
- **IR/ER:** `sm_set_ir`/`sm_set_er` are ignored whenever a TLV exists (always on Pico). The SM loads TLV tags `SMIR`/`SMER` at HCI_STATE_WORKING, so `identity_import` writes those tags (plus our `BRAD` address tag) and the node reboots.

**Owner's build scope:** routine builds are Pimoroni firmware plus the Windows service only. Build `pico2_w`/`pico_w`, or for Linux, only on request or for a release.

**BTstack config quirk:** `ENABLE_LE_PERIPHERAL` must stay defined even though nodes never advertise. SDK 2.2.0's `hci.c` reads `le_advertisements_state` outside its `#ifdef`, so a central-only build doesn't compile.

**Git:** the owner asked for a repository on 2026-12-15. It's on `main`, with author `the owner` set for this repository only. Initial commit `7d865f9`. No remote. Commit only when the owner asks, using Conventional Commits.

**Verified against usbip-win2 0.9.8.1:** `number_of_packets = 0` in RET_SUBMIT is accepted, and the 0x21 descriptor bytes are good enough for `xusb22` to bind. Attach and detach need no administrator rights. `usbip.exe` is at `C:\Program Files\USBip\usbip.exe` and is **not** on PATH.

**Requests we stall (all harmless so far):** string descriptor 0xEE (Microsoft OS descriptor probe, sent to every device), and for the Xbox 360 pad three vendor requests from `xusb22`: `c1 01 0100 0000 len 20`, `c1 01 0000 0000 len 8`, `c0 01 0000 0000 len 4`. Real pads answer these (serial/security data, per open-source XInput projects); answering them may matter for some games, so revisit in M3 if anything misbehaves. OUT reports seen: LED `01 03 02` (player 1 flashing), `01 03 06` (player 1 on), and an unidentified `02 08 03`.

## Findings this session
- **Name (2026-12-16): Roam BT.** The owner renamed the project **Roam BT** on 2026-12-16 ("BT", never "Bluetooth", in the name: Bluetooth SIG trademark rules). Code, docs, packages, the window, the node pages and setup Wi-Fi, folders and the MQTT default all use it; identifiers are `roambt` (`RoamBT` for Windows folders). Protocol and crypto constants, Home Assistant ids and the MQTT client id keep the old name on purpose, and the service and tray move the old data folders on first start: see `docs/rename.md`. Wordmark: "Roam" in brand orange, " BT" in grey; the mark, colours and style are unchanged.
- **History, branding (2026-12-15):** the owner chose the name **Roamba**, worked out in a side session. Check with that session before GUI, name or branding decisions. **Renamed from the working name "BT Roam" on 2026-12-15** at the owner's request: every spelling (`BT Roam`, `BT_ROAM`, `bt_roam`, `bt-roam`, `btroam`) became `Roamba`/`ROAMBA`/`roamba`, including image names (`roamba_m4.uf2`), crates (`roamba-service`, `roamba-tray`; libraries `roamba`, `roamba_tray`) and build folders (`%USERPROFILE%\.cache\roamba\…`). Only `bt-roaming-plan.md` (the superseded old plan) keeps the old name. Node A's USB `bcdDevice` went to 0x0101 with the new strings, but this PC's Device Manager still labels the tunnel "BT Roam tunnel": Windows reuses the device entry (matched by serial number) and keeps its stored name. Cosmetic only. Removing the device in Device Manager (admin) refreshes it. **Roomba is a trademark**: the name needs a check before any public release. Wordmark (logos and headings only): "Roam" in brand orange `#fca76c`, "ba" in grey. Mascot direction: a disc with a direction tick, which drives in a circle when working. The tray's ring fits; adding a tick is optional. Cyan stays "connected". Tagline draft: "Bluetooth controllers that follow you from room to room."
- **M4 started (2026-12-15).** Plan agreed with the owner, five steps: (1) node USB composite with a vendor bulk tunnel, (2) tunnel protocol spec + C and Rust codecs with shared test vectors, (3) node messages (`HELLO`, `DEV_CONNECTED` with report descriptor, `DEV_DISCONNECTED`, `INPUT_REPORT`, `OUTPUT_REPORT`, `PING`/`PONG`), (4) service finds nodes with `nusb` and serves a passthrough virtual device per Bluetooth device via the M2 server, attaching with `usbip.exe`, (5) owner test incl. latency (M3b). Console program for now; Windows service is M9.
  - **Step 1 done:** image `roambt_m4` (M1 + `usb_descriptors`, `usb_link`). Node A runs it; **node B still runs `roambt_m1`**. Node A enumerates as `1209:0002` with console (now **COM7**), picotool reset and "Roam BT tunnel", the last two bound to **WinUSB with no driver install** (MS OS 2.0 descriptors; tunnel GUID `{b3a4598a-2a53-4631-981c-a6b169b94ffd}`). `service` bin `tunnel-check`: lengths 1–300 echoed intact; 16-byte round trip median 107 µs, p99 339 µs, max 1.9 ms.
  - TinyUSB runs on the BTstack run loop (woken by a shared USB IRQ handler, plus a 10 ms safety timer), not the SDK's background IRQ, so Bluetooth code can write to the tunnel without locks. Never `printf` from inside a TinyUSB callback: stdio runs `tud_task`, which isn't re-entrant.
  - Flashing an M4 node takes two picotool commands (`firmware/README.md`, Flash): `--vid/--pid` also filter the bootloader device, so a one-step `load -f --vid ...` reboots the node into BOOTSEL and then can't find it.
  - **Step 2 done:** protocol spec `protocol/tunnel.md` (version 1) and shared vectors `protocol/vectors.txt` (12 frames, 7 streams, made by an independent throwaway script and checked against a reference reader). Frames are `"RM"` magic, type, flags, seq u16, length u16, timestamp u32 µs, payload ≤ 2048, CRC-16/CCITT-FALSE; little-endian. The CRC lets the service find frame boundaries after opening mid-stream; the service sends `SYNC` on open. C: `firmware/src/tunnel_frame.*`, `tunnel_msg.*` (in the `roambt_m4` build, not used yet), `tests/test_tunnel.c` (97 checks). Rust: `service/core/src/tunnel/{frame,message}.rs`, `tests/tunnel_vectors.rs` (7 tests). Then step 3.
  - **Step 3 code done, device test pending (2026-12-15):** `firmware/src/tunnel_node.*` holds the device table and answers `SYNC` (HELLO + DEV_CONNECTED each), `PING`, `OUTPUT_REPORT` (→ `hid_classic_send_report` / `hid_le_send_report`, from a per-device buffer since BTstack sends later), unknown types (`ERROR 1`). `hid_classic` strips the `A1` header; LE reports lose BTstack's added report ID when the descriptor declares none; only LE HID service 0 is passed on. `usb_link`: 8 KB whole-frame send queue, silent until the service sends a frame after USB configuration. **Spec change:** the service opens with `PING`(fresh cookie) + `SYNC` and drops everything until that `PONG`; `HELLO` only answers `SYNC`. Firmware version 0.4.0 (CMake defines). `tunnel-check` rewritten for the protocol. Node A flashed: fence, HELLO, ERROR 3/1, PING median 160 µs p99 ≤ 588 µs, no loss. **Device test PASSED 2026-12-15** (`docs/tests/M4-tunnel.md`): TH80, MX Master 3 and Xbox #1 announced with descriptors (221/97/283 bytes), reports correct with report IDs, mouse disconnect and reconnect reported, 0 frames lost. Then step 4.
  - **Step 4 working (2026-12-15):** `service/src/bin/roambt-service.rs` scans USB every 2 s, opens each node (`tunnel::link`: open, fence, reader with seq-gap tracking), and for each `DEV_CONNECTED` builds a `passthrough` device (HID 03/00/00 interface with the device's own report descriptor, IN 0x81 + OUT 0x02, 64 bytes, 1 ms; VID/PID `1209:0001` unless the node gives USB-IF IDs; serial = BT address), exports it on the USB/IP server (now add/remove while serving; bus IDs never reused in a run) and runs `usbip attach -r 127.0.0.1 -b <id> --once`. Removal closes the client socket = unplug. On Windows: TH80 → HID keyboard + consumer + system control, MX Master → HID mouse, Xbox #1 → "HID-compliant game controller", all status OK. **Bugs found and fixed:** (1) firmware kept a pointer into BTstack's shared LE descriptor buffer, which BTstack compacts when a device goes away, so a later `SYNC` sent a shifted descriptor (Xbox got Code 10); `tunnel_node` now looks descriptors up each time. (2) usbip-win2 retries attaches forever without `--once`, and retries outlive the device; the service uses `--once` and runs `usbip attach --stop-all` at start. **Not yet checked by the owner:** input actually moving things in Windows, output reports (Caps Lock LED, rumble), unplug/replug of devices and the node. usbip-win2 also offers `--receive-mode low-latency`; try it in M3b. Then step 5.
  - **Step 5 in progress (2026-12-15)**, results in `docs/tests/M4-tunnel.md`. Service `--stats` measures BT arrival → USB/IP hand-off (`service/core/src/latency.rs`: PING 5/s, min-RTT clock match ±~0.17 ms): medians 0.4–0.8 ms, p99 ≤ 1.4 ms. Keyboard, mouse, controller sticks/buttons work in Windows. **Xbox triggers missing** (Simulation Accelerator/Brake usages, ignored by the generic HID game controller driver): owner made full Xbox function a **v1 must-have** → Xbox 360 family profile (plan §6) is next after M4. **More bugs found and fixed:** (3) BTstack's `hids_client` gives each starting LE client the storage after the descriptors read *so far*, so two LE devices reconnecting together overwrite each other's descriptors (mouse got the Xbox descriptor's bytes, Code 10); `hid_le` now starts HID clients one at a time (Classic is safe: its SDP queries are serialised). (4) The service now `usbip detach -p`s the port (from `attach --terse`) and `--stop`s retries before dropping a device: a closed connection alone left usbip-win2 retrying with the old device half-present. **Flashing a node while the service runs fails** (picotool can't reach it while the service holds it): stop the service first. **Step 5 PASSED after the fixes (22:54 retest):** node unplug/replug brings everything back, Caps Lock LED works. **M4 done for keyboard and mouse.** **M4 committed (d324f17).**
  - **Controllers (v1 must-have, owner 2026-12-15):** every common controller must work as intended: Xbox and PlayStation for certain, ideally the Steam Controller, plus generics; Switch is low priority. The owner doesn't have all of these.
  - **Xbox profile in progress** (`docs/tests/xbox-profile.md`): node reads LE PnP IDs (Device Information Service) before HID; service `profile/` presents Xbox Wireless controllers as wired Xbox 360 (`xbox360.rs`), converting reports via `hid_report.rs` and rumble to report 3. Windows shows "Xbox 360 Controller for Windows". **PASSED 2026-12-15:** every button, both triggers, both sticks, rumble. Next controller family: PlayStation.
  - **Device names and IDs (2026-12-15, uncommitted):** LE: DIS PnP ID + GAP name (long read past 19 bytes); Classic: SDP Device ID + remote name request, announced when descriptor/ID/name are in (name ≤3 s). Verified on node A with Xbox, MX Master (now Logitech 046D:B034 in Windows, OK), TH80 (no DID record).
  - **Plan step 1 (Xbox, every firmware), committed 43409c2:** `profile/xbox.rs` picks layout W/A/B from the descriptor (`docs/tests/xbox-profile.md`). Series (B) still works on hardware; W and A covered by unit tests only.
  - **Plan step 2 (GET_REPORT in the tunnel), firmware 0.5:** spec `protocol/tunnel.md` §4.2 (`GET_REPORT` 0x60 / `REPORT_REPLY` 0x61, one per device at a time, node answers within ~1 s), vectors, both codecs. Node: `tunnel_node` owns the request and its 1 s timer; Classic uses `hid_host_send_get_report`; LE reads the Report characteristic itself (BTstack's hids_client GET_REPORT looks like a notification and wedges on an ATT error), finding handles on the first request (Report characteristics, then Report Reference by Read By Type) and caching them per link. Service: `report_requests.rs` (numbering, 2 s expiry), `Converter::wanted_reports` / `report_reply` for profiles (PlayStation first), `--read-reports` logs every input and feature report at connect. **LE checked on hardware** (Xbox input report 1). **Classic not yet checked** (`docs/tests/get-report.md`, needs the owner to wake the keyboard).
  - **Plan step 3 (generic gamepads → Xbox 360):** `profile/generic.rs` converts a "standard gamepad" (research §7.1: Game Pad/Joystick collection, two sticks, hat or D-pad, 10–16 buttons, no wheel/flight usages) using the Android/Linux button order; Consumer AC Back/Home and System Main Menu give Back/Guide from any report; no rumble. Sony, Nintendo and Valve USB vendor IDs are left for their own profiles. `--passthrough VID:PID` keeps a device as it is (`profile::Choices`). Shared stick/trigger/hat helpers moved to `profile/pad.rs`; the parser now records application collections. Unit-tested only: the owner has no generic pad (`docs/tests/generic-gamepad.md`).
  - **Plan step 4 (PlayStation):** `profile/playstation/` presents DS4 v1/v2 (`ds4.rs`), DualSense and Edge (`dualsense.rs`) as their wired USB selves, HID interface only, with Roam BT's own report descriptors (same IDs and sizes; the 507/273-byte originals weren't copied). Bluetooth↔USB report conversion with CRC32 (`playstation/mod.rs`), mode switch at connect, calibration and firmware read with GET_REPORT (ideal/recent values until then), addresses answered locally, pairing/firmware-update/power-off feature writes dropped. DualSense: connect-animation fade, host output resent after 3.5 s, older rumble flag added unless firmware ≥ 0x0224 is known. Unit-tested only: the owner has no PlayStation controller (`docs/tests/playstation.md`).
  - **Plan step 5 (Switch):** `profile/switch/` presents a Pro Controller, or Joy-Con (L)+(R) on one node merged, as a wired Pro Controller 057E:2009 (Roam BT's own descriptor). The service runs each controller's Bluetooth init itself (`link.rs`: device info, flash cache of 0x6000-606F/6080-60A9/8010-803F, full mode, IMU, vibration, LED; one subcommand at a time, 50 ms apart, 3 tries). `pro.rs` answers USB 0x80 commands and known subcommands locally, acks and forwards settings, relays reads it can't answer, never forwards pairing/flash writes/MCU. New `DeviceHandler::take_input` lets a virtual device send replies on its own; `Converter::tick/wake_at/leave/pair` drive timing and shared pairs. Needs an owner test with the Joy-Con pair (`docs/tests/switch.md`).
  - **Plan step 6 (Steam):** `profile/steam.rs` presents the Steam Controller (2015 BLE firmware, 28DE:1106/1105) and Steam Controller (2026, 28DE:1303) as an Xbox 360 controller. Lizard mode off by feature writes only (2015: CLEAR_DIGITAL_MAPPINGS, LOAD_DEFAULT_SETTINGS, SET_SETTINGS in 18-byte segments of report 0x03; 2026: feature 0x01 settings 9=0, 71=0, resent every 3 s). 2015 state reassembled from segments and chunk masks; 2026 from report 0x45. Rumble: 2026 report 0x80 refreshed every 40 ms; 2015 trackpad haptic pulses (Roam BT's own mapping). Writes spaced 20 ms. Unit-tested only: the owner has no Steam Controller (`docs/tests/steam.md`).
  - **Plan step 7 (Switch 2):** firmware 0.6 `src/switch2.c` connects Joy-Con 2 / Pro Controller 2 / NSO GameCube without SMP (after `pair`, then whenever they advertise until reboot, or if their advert names our address), discovers Nintendo's service, enables notifications and relays them as vendor reports (in 0x05 state, 0x06 command response; out 0x01 vibration, 0x02 command; `protocol/tunnel.md` §4.2). Service `profile/switch/gen2.rs` runs the init commands (flash reads, feature mask 0x27, LEDs, buzz) and makes each look like a Switch 1 controller to `pro.rs` (`Backend` enum): report 0x05 → 0x30, made-up flash (stick calibration reordered, colours, fixed IMU calibration), rumble re-encoded with SDL's packing, battery-voltage replies. Motion axes, gyro scale, stick-calibration format, rumble and response framing are UNCONFIRMED. Owner test: `docs/tests/switch2.md`. Nintendo's own pairing (command 0x15) is not done yet.
  - **Plan step 8 (Wii U Pro):** firmware 0.7 answers a PIN request from a device named `Nintendo RVL-CNT-01…` with the binary PIN (our address, least significant byte first), waiting for the name if needed; others still get "0000". Service `profile/wii.rs` (matched by name `Nintendo RVL-CNT-01-UC`, or 057E:0330 unless named as a Wii Remote) runs the Wii Remote protocol: LEDs, extension on unencrypted (0x55→A400F0, 0x00→A400FB, acked), ID read, mode 0x34 (set again after every status report); extension bytes → Xbox 360 (hid-wiimote layout, positional face buttons, ZL/ZR as full triggers); rumble bit in every output; Xbox ring → player lights. Unit-tested only (`docs/tests/wii.md`).
  - **Controller research** in `docs/research/`: PlayStation and Nintendo done. DS3 out of scope. Owner's test hardware: Xbox Series, Switch Joy-Con pair, Joy-Con 2 pair (Joy-Con 2 = BLE, proprietary GATT, needs new node firmware; the node's scan can't pair them yet). Known gaps: empty names, unknown VID/PID.
- **Tray icon started (2026-12-15)**, owner's request: `tray/` (own crate, `roambt-tray`). Separate from the service because services can't show icons. Crates agreed with the owner: `tray-icon` + `winit`, `ureq` (no TLS) + `serde`. Status from a draft API `GET 127.0.0.1:47800/api/v1/status` (shape in `tray/README.md`), which the service must serve with its web page. `--demo` shows labelled made-up data. Menu: status line, Devices ▸, Nodes ▸, Open Roam BT, Add device…, Start tray icon with Windows, Quit tray icon. Icon states differ by shape and colour. 11 unit tests. Not yet: single instance, light-taskbar colours.
- **M3a radio capacity: PASS for 3 devices** (2026-12-15; `docs/tests/M3a-radio-capacity.md`). Xbox controller #1 (BLE, 15 ms interval, 33 reports/s), MX Master 3 (BLE, 7.5 ms, 132/s) and TH80 (Classic) on node A: with the controller and mouse streaming together, both matched their solo baselines (mouse p99 9 ms, controller p99 45 ms), no disconnects. 4–5 devices untested: controller #2 deferred (owner doesn't want to unpair it from another host yet). New firmware pieces: `report_stats` (pure, unit-tested), `stats [reset]` and `reports on|off` console commands, BLE interval and Classic sniff logging. M3b (end-to-end latency) moves to M4, where the tunnel timestamps exist.
- **M1 go/no-go passed for BLE**: a node holding the shared address, IR/ER and the bond is indistinguishable from the pairing node to an Xbox controller.
- **Clean disconnect vs. link loss:** when a node's radio is switched off, the controller is told the link ended and goes idle; it does not look for a host again until woken. When the controller itself drops the link (power off, reason 0x08 timeout on the node), it advertises on wake and the node reconnects in about 2 s. For M7 handover, test real range loss (walking away: supervision timeout), not `radio off`.
- **Two nodes racing for one BLE device is harmless** (2 rounds with the Xbox controller, both radios on): the device always kept exactly one link, and the loser kept its bond. The two log patterns, and how to tell a race from a real failure, are in `docs/tests/M1-address-cloning.md` under "Recognising a connection race". Known cost for M7: the loser stops scanning until its 10 s connect timeout. Classic: one race observed (both radios on, the keyboard paged the shared address), only node A answered.
- **Watch for (not an open issue):** once, node A's `radio off` logged the controller's LE link closing but no `HID disconnected` for the TH80's Classic link. Not seen again; node B's `radio off` did log it. If it recurs, a missing close leaves `hid_classic_open` high and the LED solid; check with a debug build (`-DROAMBT_DEBUG_HCI_DUMP=ON`).
- **hids_client quirk (fixed):** BTstack delivers input reports to the `hids_client` callback with packet type `HCI_EVENT_GATTSERVICE_META`, status events with `HCI_EVENT_PACKET`. A packet-type check silently drops all input. `hid_host` (Classic) always uses `HCI_EVENT_PACKET`.
- **Board name confirmed:** `pimoroni_pico_plus2_w_rp2350` exists in SDK 2.2.0 (plan §8 item 5 resolved).
- **BD_ADDR override timing:** in SDK 2.2.0, `hci_transport_cyw43_open()` (`btstack_hci_transport_cyw43.c` lines 73–95) calls `hci_set_bd_addr(wifi MAC + 1)`. `open()` runs inside `hci_power_control(HCI_POWER_ON)`, so a `hci_set_bd_addr()` made *before* power-on is overwritten. Call it right after `hci_power_control(HCI_POWER_ON)` returns: the chipset's set-address vendor command is only sent later in the HCI init sequence. Wrapping the transport's `open` is the more robust alternative. **Confirmed on hardware in M1** (`identity_power_on()` in `firmware/src/identity.c`).

## Local toolchain (installed 2026-12-15)
| Tool | Where |
|---|---|
| Rust 1.100.1 (rustup), MSVC Build Tools 2022 | `%USERPROFILE%\.cargo`, VS Build Tools |
| Pico SDK 2.2.0 + submodules | `C:\Users\you\.pico-sdk\sdk\2.2.0`; `PICO_SDK_PATH` user env var points there |
| CMake 4.4, Ninja, LLVM 23 (clang-format), Arm GNU Toolchain 14.2 | winget; Arm GCC at `C:\Program Files (x86)\Arm GNU Toolchain arm-none-eabi\14.2 rel1` |
| picotool 2.2.0-a4, pioasm 2.2.0 (official prebuilt, raspberrypi/pico-sdk-tools) | `%USERPROFILE%\.pico-sdk\picotool\2.2.0-a4\picotool`, `%USERPROFILE%\.pico-sdk\tools\2.2.0\pioasm`; `picotool_DIR` / `pioasm_DIR` user env vars. Needed because the SDK otherwise builds them from source with whatever host g++ is on PATH, which fails here. |
| Firmware build output | `%USERPROFILE%\.cache\roambt\firmware\<preset>` |

An older Arm GCC 10.2 and clang-format 10 from `C:\Program Files\DaisyToolchain\bin` are on PATH first; they're for another project. Don't use them here: pass the 14.2 toolchain to CMake with `PICO_TOOLCHAIN_PATH`, and call LLVM's clang-format by its full path.

## Next steps, in order
1. ~~Write `docs/CODING_STANDARDS.md` and get the owner's OK.~~ Done.
2. **M2 spike, service.** The Windows half is done; the rest is still open:
   - `usbip.rs`: wire encode/decode, big-endian. It needs:
     - `OP_REQ_DEVLIST` 0x8005 / `OP_REP_DEVLIST` 0x0005, and `OP_REQ_IMPORT` 0x8003 / `OP_REP_IMPORT` 0x0003, both version 0x0111.
     - `CMD_SUBMIT`=1, `CMD_UNLINK`=2, `RET_SUBMIT`=3, `RET_UNLINK`=4, with 48-byte headers.
     - Speed full = 2.
     - Status codes: stall `-EPIPE` (-32); successful unlink `-ECONNRESET` (-104), sent **without** a `RET_SUBMIT` for the unlinked URB.
   - `device.rs`: standard and HID class control requests; interrupt IN queue with pending URBs and buffered reports; OUT and `SET_REPORT` callbacks; a vendor-control hook for Xbox 360 and MS OS descriptors.
   - `server.rs`: a threaded TCP server on 127.0.0.1:3240.
   - `bin/usbip-demo.rs`:
     - A mouse that moves in a circle, using pid.codes test VID/PID 0x1209:0x0001.
     - An `x360` mode: VID/PID 045E:028E; vendor class FF/FF/FF device; a 48-byte config with interface FF/5D/01, the 16-byte 0x21 descriptor, EP 0x81 IN (32 bytes, interval 1) and EP 0x02 OUT (32 bytes, interval 8); 20-byte input reports.
   - A test client in `tests/` that enumerates over TCP.
   - **Linux uhid backend** plus a demo; it can be tested on any Linux PC.
   - Write `docs/tests/M2-*.md` for the owner (usbip-win2 install, `usbip attach -r 127.0.0.1 -b 1-1`).
3. ~~**M0/M1 firmware.**~~ Done: built, flashed to both nodes, console smoke-tested, identity copied to B. **Waiting on the owner's device test** (`docs/tests/M1-address-cloning.md`). Original brief:
   - CMake project, board `pimoroni_pico_plus2_w_rp2350`; verify the name in `pico-sdk/src/boards/include/boards/`.
   - Override the BD_ADDR. The SDK's `src/rp2_common/pico_cyw43_driver/btstack_hci_transport_cyw43.c` calls `hci_set_bd_addr()` with the Wi-Fi MAC + 1; check where, so our address isn't overwritten.
   - Set fixed LE IR/ER (`sm_set_ir` / `sm_set_er`) and use the public address for LE (`gap_random_address_set_mode(GAP_RANDOM_ADDRESS_TYPE_OFF)`).
   - A serial console over USB CDC with commands `scan`, `pair`, `bonds`, `export`, `import`, `addr`, so the owner can copy a bond from node A to node B by hand.
   - Base it on BTstack's `hid_host_demo.c` (Classic) and `hog_host_demo.c` (BLE).
   - Write `docs/tests/M1-address-cloning.md` with exact steps and what to report back.
4. Then follow plan §7 (M3 onward).

## Still needed from the owner
- Exact controller, keyboard and mouse models, which set the order of family profiles.
- Which Linux distro (if any) they'll use. (Windows: 11 Pro 26H2, build 26300.)
- Games with kernel anti-cheat, to test against usbip-win2 virtual devices.

### M2 status detail
Done: `usbip.rs`, `device.rs`, `server.rs`, `bin/usbip-demo.rs`, the TCP test client (`service/devices/tests/usbip_enumeration.rs`), and `docs/tests/M2-windows-usbip.md`.
Still to do:
- The Linux uhid backend plus its demo. Plain `write()` of `struct uhid_event` to `/dev/uhid` needs no `unsafe`. Its doc goes in `docs/tests/M2-linux-uhid.md`.
- Latency measurement for M2. The test doc says it's not measured yet.

## Environment notes
- This project now lives on the owner's Windows PC in a synced (Filen) folder. Keep build output out of it: service builds use `CARGO_TARGET_DIR=%USERPROFILE%\.cache\roambt\service-target`, next to the firmware builds.
- The agent can't touch hardware. For every hardware step, give the owner exact instructions and say what to report back.
