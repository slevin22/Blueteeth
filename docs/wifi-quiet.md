# Holding off Wi-Fi scans while playing

Built 2026-12-23. **Network → Servers → "Hold off Wi-Fi scans while playing"** (`network.quiet_wifi`, off by
default, per server). Code: `service/src/wifi_quiet.rs`, `service/platform/src/wlan.rs`,
`packaging/linux/blueteeth-wifi-quiet*`.

## The problem

A PC on Wi-Fi looks for a better access point now and then. Its radio leaves the network's channel
for 95 to 155 ms, about four times a second, for about ten seconds. What is sent to it waits, then
arrives in clumps: nothing is lost, but input stutters. Measured on Linux with a node that sent a
report every 7 to 15 ms all through: the hold-up was in the PC, and pings to the router stalled too.

On Linux, NetworkManager asks wpa_supplicant for this (`bgscan`). If it has seen the network on more
than one access point it is `simple:30:-65:300`: every 5 minutes on a good signal, every 30 s on a
weak one. A PC on a network cable doesn't have the problem.

Stutters and their cause are shown in the window (docs/wifi-latency.md).

## What Moonlight does

Read in its source, 2026-12-23:

- **Windows** (and Sunshine): media streaming mode, `WlanSetInterface` with
  `wlan_intf_opcode_media_streaming_mode`, for as long as a stream runs.
- **Android**: high-performance and low-latency Wi-Fi locks.
- **Linux**: nothing; the function is empty.
- It doesn't smooth or predict input. It groups mouse, pen and scroll events about 1 ms apart.

Blueteeth doesn't smooth input either: hiding a gap of 150 ms means adding that delay to every
input, and guessing a stick's path overshoots when it turns.

## What Blueteeth does

Every 2 s the service looks whether a device sent input over a network link (a node on Wi-Fi, or
another server) in the last 2 minutes. While one did and the option is on:

- **Linux**: it starts `blueteeth-wifi-quiet@<interface>.service` for each connected Wi-Fi
  interface. As root, that empties `bgscan` of the current network over wpa_supplicant's D-Bus
  interface, which stops the timer at once **without reconnecting**. It looks again every 10 s, as a
  reconnection starts with NetworkManager's value, and puts the value back when it stops. Nothing is
  written to a file, so a restart of the PC or of wpa_supplicant also ends it. It stops with
  `blueteeth.service`.
- **Windows**: it asks for media streaming mode on each connected Wi-Fi interface, and again every
  30 s. Windows ends the mode when the handle closes, so also if the service is killed.

The window shows whether it's ready, holding, not on Wi-Fi, or failed and why (`wifi_quiet` in the
state).

**Meanwhile the PC doesn't change access points by itself**; it still reconnects if it loses the one
it's on. That's why the option is off by default.

**Not covered:** scans someone asks for (the desktop's list of networks, `nmcli device wifi
rescan`), and iwd instead of wpa_supplicant (the window says it failed). wpa_supplicant has taken
this change on a live connection since 2.10.

## Rights on Linux

wpa_supplicant takes changes only from root, so this follows the attach helper (docs/packaging.md):
a template unit and a polkit rule that lets the `blueteeth` user, or the person at the computer,
start and stop that unit and nothing else. The helper takes only the name of a Wi-Fi interface and
only ever changes `bgscan`; it never prints the network's other properties. Its unit has no
capabilities and no network.

## Not tested

Windows: the module compiles for it, but hasn't run there.
