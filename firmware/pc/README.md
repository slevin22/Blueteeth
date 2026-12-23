# PC node (`firmware/pc`)

The node firmware's shared Bluetooth code (`firmware/src`) on Windows or Linux, on one named Realtek USB
adapter (RTL8761B; the USB IDs are in `pc_adapter.h` and `docs/software-node.md`). Plan: `docs/pc-adapter-plan.md`.

## Build

Outside the synced folder. BTstack is the Pico SDK 2.2.0 version (commit 501e6d2b), unmodified.

```
cmake -S firmware/pc -B <build folder> -G "Visual Studio 17 2022" -A x64 -DBTSTACK_ROOT=<BTstack folder> [-DBLUETEETH_PC_TUNNEL=ON]
cmake --build <build folder> --config Release
```

Linux needs a C compiler, CMake, pkg-config and libusb-1.0's development files:

```
cmake -S firmware/pc -B <build folder> -DCMAKE_BUILD_TYPE=Release -DBTSTACK_ROOT=<BTstack folder> [-DBLUETEETH_PC_TUNNEL=ON]
cmake --build <build folder>
```

- Default: the stage 1 node, with a console on the keyboard.
- `-DBLUETEETH_PC_TUNNEL=ON` (the tunnel variant): also the node's tunnel code (tunnel_node, pairing, room
  choosing), with `pc_link_windows.c` or `linux/pc_link_linux.c` carrying it on standard input and output. Start with `--tunnel` (below).
- The test harness is a target of the same build folder, built only when asked for (see Test harness).

## Run

Without `--adapter` the program lists the adapters it can use and stops. Needs the two Realtek files
(`rtl8761bu_fw`, `rtl8761bu_config`: linux-firmware's files without `.bin`, the names BTstack looks for; not in the repository) beside the program or in `--firmware`.

```
blueteeth-pc --adapter <device path> --data <folder> [--firmware <folder>] [--log <file>]
             [--method direct|list|retry] [--connect-window half|full] [--run-seconds N] [--input-file <file>]
blueteeth-pc --tunnel --adapter <device path> --data <folder> [--firmware <folder>] [--log <file>]
```

On Linux also:

- `blueteeth-pc --list-json`: the supported adapters, one JSON line each, then `{"ok":true}` (for the service).
- `blueteeth-pc --give-back <device path>`: gives the adapter back to Linux's own Bluetooth driver.
- A device path is made up from the USB ID, the USB controller and the ports, as `usb-2c0a:8761-0000:00:14.0-2`.
- SIGTERM, SIGINT and SIGHUP stop the node cleanly (exit 0). The adapter stays off Linux's driver until it is given
  back or plugged in again.

- The data folder holds pairing keys: made owner-only, never synced. An existing folder is used only if it is
  empty or this program made it.
- A second copy for the same adapter or folder is refused. Nothing is shared between copies.
- The device path contains the adapter's USB serial, which can look like a Bluetooth address: keep it out of logs.
- `--log <file>`: the program's text is added to that file and no longer printed. A file it makes is readable
  by its owner only; one already there keeps its access. Its folder must exist (the data folder is a good place:
  it is made first). A log over 4 MB is set aside as `<file>.old` at the next start, replacing the last one. What
  goes wrong before the node starts (a usage error, the adapter, a second copy, the folders) is a few lines and
  still goes to standard error. The log holds what the screen would: Bluetooth addresses of devices, never keys.

| Exit code | Meaning | What the service should do |
|---|---|---|
| 0 | stopped cleanly (Ctrl-C, `pc quit`, `--run-seconds`) | nothing |
| 1 | started, then failed (the radio didn't start or didn't switch off in time) | start it again, with a growing delay |
| 2 | usage: missing, unknown or refused arguments; nothing was started | fix the arguments; starting again won't help |
| 3 | the named adapter can't be used | wait for the adapter |
| 4 | another copy already uses that adapter or data folder | don't start a second |
| 5 | the data folder, the firmware files or the log file can't be used | fix the folders |
| 6 | the adapter was unplugged | start it again when the adapter is back |
| 7 | the service closed the pipe (also: standard output can't be written) | nothing: the service went away |
| 8 | the service asked for a restart (`NODE_SETTINGS` action `0x81`, the window's Restart) | start it again at once |
| 9 | the adapter has another chip (RTL8761A or RTL8761C) than its USB ID stands for; no firmware was loaded | tell the owner; starting again won't help |

## With the service (`--tunnel`)

The tunnel variant only. The service starts one copy per adapter and talks to it in frames (`protocol/tunnel.md`).

- **Standard output carries frames and nothing else**, from the first byte: with `--tunnel` anywhere on the
  command line even the usage text goes to standard error. Standard input carries the service's frames.
- **Text** goes to standard error, or to `--log`. Give `--log` when nothing reads standard error: a full pipe
  would stop the node. With `--log`, standard error is closed once the node has started.
- **No console.** Nothing is read as a command.
- **One connect method, "direct"**, with the usual (half) connect window. `--method`, `--connect-window`,
  `--run-seconds` and `--input-file` are for the stage 1 tests: with `--tunnel` each is refused as a usage error
  (exit 2), before the adapter is looked at.
- **In a tunnel build the method "wait" can't be chosen at all** (not with `--method`, not with `pc method`, with
  or without `--tunnel`), and the test commands `pc ignore`, `pc waitloop` and `pc states` are not there; nor is
  the console's Classic pair target (`hid_classic.c`). The code is still compiled. To use them, build stage 1.
- **The node is silent until the service's first frame**, and reads its first frame when the radio is up, or 5 s
  after the start without it (so the serial in `NODE_BOARD` is the adapter's). After `SYNC` it sends `HELLO`,
  `NODE_BOARD` (board `pc`, no updates over the tunnel, serial `5043` and the adapter's own address),
  `BLUETOOTH_STATE`, `NODE_SETTINGS`, `IDENTITY`, then a `DEV_CONNECTED` for each connected device.
- **Settings.** `NODE_SETTINGS` lists the device limit (`0x01`), choosing a room (`0x04`–`0x08`, `0x0E`) and
  unknown devices (`0x0A`). It leaves out the status light (`0x02`), BOOTSEL pairing (`0x09`) and find-service
  (`0x0B`): a PC node has no light, button or beacon, and the window hides keys a node doesn't list. If the
  service sets one anyway it is skipped like an unknown key: nothing is stored, and the full list answers.
- **Restart** (action `0x81`): the full list answers, the radio is switched off and the program ends with exit 8
  about 0.3 s later. A PC node's restart is the service starting the program again.
- **The service closes the pipe:** the radio is switched off and the program ends with exit 7.

## Test harness

`test/pc_harness.c`, a program of its own in C, for Windows (no BTstack, none of the node's code). It starts the node as the
service will, with pipes, sends it the frames in `protocol/vectors.txt` and prints one `PASS` or `FAIL` line per
check. It ends with 0 when all passed.

```
cmake --build <tunnel build folder> --config Release --target blueteeth-pc-harness
blueteeth-pc-harness [--no-radio] [--node-text] [--board <name>] [--vectors <file>] <node program> [node arguments...]
```

It can also be built alone: `cmake -S firmware/pc/test -B <build folder> -G "Visual Studio 17 2022" -A x64`.

- The node arguments are the service's: `--adapter`, `--data`, `--firmware`, and `--log` if wanted. `--tunnel`
  is added. Use a data folder made for the test.
- First it checks its own frame reader against every `frame` and `stream` line of the vectors.
- **Without an adapter** (all that `--no-radio` runs): `--tunnel` with `--method wait`, `--method direct`,
  `--input-file`, `--run-seconds`, `--connect-window` or an unknown option gives exit 2 and not one byte on
  standard output. The adapter path may be made up for these; the data folder is not made.
- **With the adapter**, the node is started twice:
  1. Nothing is sent before the first frame. `PING` then `SYNC`: `PONG` first (the cookie and the `PING`'s time),
     then `HELLO`, `NODE_BOARD`, `BLUETOOTH_STATE`, `NODE_SETTINGS` (without the three keys above) and `IDENTITY`,
     in that order. A frame type nobody knows is answered `ERROR` 1. Setting the three keys is skipped. Sequence
     numbers run from 0 with none missing. The Restart action is answered and gives exit 8. No byte of the whole
     run is outside a valid frame.
  2. `PING`, `PONG`, then standard input is closed: exit 7, and again no byte outside a frame.
- It prints frame types, lengths and counts only, never a payload (the serial and `IDENTITY` hold the adapter's
  address). The node's own text is thrown away unless `--node-text` is given.

## Files

| File | Part |
|---|---|
| `pc_main.c` | arguments, start-up and stop, the Pico SDK calls the shared code expects, the node serial |
| `pc_adapter.h` | the supported adapters |
| `pc_adapter_windows.c`, `linux/pc_adapter_linux.c` | listing and checking adapters |
| `pc_os.h`, `pc_os_windows.c`, `linux/pc_os_linux.c` | the few other calls to the operating system |
| `pc_transport.c` | BTstack's USB transport limited to the named adapter, with a short event log |
| `linux/pc_transport_libusb.inc` | its libusb side: taking the adapter from Linux's driver, and giving it back |
| `pc_connect.c` | the three reconnect methods (hooked into `hid_le.c` under `BLUETEETH_PC`) |
| `pc_address.c` | gives the adapter the shared address (changed settings and a firmware drop), or its own |
| `pc_link_windows.c`, `linux/pc_link_linux.c` | the tunnel on standard input and output (tunnel variant only) |
| `pc_stdin.c`, `pc_stdin_windows.inc`, `linux/pc_stdin_linux.inc` | console input (not used with `--tunnel`) |
| `pc_storage_windows.c`, `linux/pc_storage_linux.c` | the private data folder, the log file and the per-adapter and per-folder locks |
| `pc_trace.c` | tracing a connect, for the reconnect tests |
| `test/pc_harness.c` | the test harness; `test/harness.cmake` is its target, `test/CMakeLists.txt` builds it alone |
