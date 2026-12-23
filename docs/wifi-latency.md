# Wi-Fi delay and stutter

What the window shows about how long inputs take from a node to this PC, why the figure is not the
"round trip", and what a stutter means. Built 2026-12-23.

## 1. Three figures, three jobs

| Figure | Where | What it is | Used for |
|---|---|---|---|
| `round_trip_ms` | `GET /api/v1/state`, each node | The **shortest** of the last 25 `PING` round trips | The clock estimate between node and PC (the shortest is the most exact), and `latency_warning` (Settings, Network, "Warn when the round trip is over"). Meaning unchanged: other servers and older windows read it. |
| `delay` | each node | What each input took from the node to this PC (`typical_ms` is the median, `worst_ms` the largest) over the last 60 s; `from` is `input`. With no input in that time, the round trips of the periodic `PING`s over the last 60 s, and `from` is `checks`. `null` with neither. | What the Nodes page shows as "Delay", and the Network page as the typical delay. |
| `stutter` | each node | The node's last stutter (section 2), or `null` | Home (a line on the node's card for the last 10 minutes) and the Nodes page (in full). |

The shortest round trip hides what a person feels. It is right for the clock, since a short round
trip pins the node's clock down most closely, but one quick answer among 25 says nothing about the
inputs held up around it.

Memory is bounded: delays are grouped by the second, and each second keeps at most 64 samples plus its
exact worst, so a minute is at most about 3,900 numbers however many inputs come (1,000 a second from
several devices is normal). The median weighs each second by how many inputs it saw.

`stutter` is `{ago_s, length_s, stalls, worst_ms, cause, ongoing}`. `ago_s` is 0 while it goes on;
`cause` is `wifi_scan` or `unknown`. Servers pass a node's fields on as they do all the others, so a
node held by another server shows that server's figures; a server too old to have them sends neither
field, and the window shows the round trip as before.

## 2. Stalls and stutters

- A **stall** is an input of a Wi-Fi node held 60 ms or more between the node and this PC. Held
  inputs arriving less than 20 ms after the one before are one clump, so one stall.
- A **stutter** (spell in the code) is 5 or more stalls within 5 s. It ends after 3 s without a
  stall. One slow input never makes one, nor do 4 stalls.
- USB nodes and the links between servers are not judged.
- The service keeps the last stutter per node: when it began, how long it lasted, the number of
  stalls, the worst hold-up.

## 3. Cause

Measured on a real setup: when the PC itself is on Wi-Fi and scans for networks in the background,
its radio leaves the channel for 95 to 155 ms about 4 times a second, for about 10 s. Inputs are held
and then arrive in clumps of about 11. None is lost. Outside that, the delay averaged about 8 ms.

After a stutter ends, or has gone on for 12 s, the service asks **once** (off every node's thread,
from a thread of its own) whether this PC's Wi-Fi was scanning. If it found no scan it asks once more
5 s later, since the scan may not have ended yet. Linux only:

1. Wi-Fi interfaces are the entries of `/sys/class/net` that have `wireless` or `phy80211`.
2. For each, `busctl --system call org.freedesktop.NetworkManager /org/freedesktop/NetworkManager
   org.freedesktop.NetworkManager GetDeviceByIpIface s <name>` gives the device's object path, and
   `busctl --system get-property ... org.freedesktop.NetworkManager.Device.Wireless LastScan` gives
   when its last scan **ended**, in milliseconds on the boot-time clock (-1: never). `/proc/uptime`
   is that clock, so the difference is how long ago.
3. The cause is `wifi_scan` if a scan ended between the stutter's start and 12 s after its end.
   Otherwise it is `unknown`, and the window says "Cause not known" and does not guess. (A later
   scan replaces `LastScan`, so a stutter looked at much later can only be `unknown`.)

`busctl` or NetworkManager missing, a timeout (3 s) or any other error means unknown, without a log
line. Windows and other systems are always unknown. The log has one `info` line per stutter, with its
length, stall count, worst hold-up and cause.

## 4. What to do about a scan stutter

A wired PC does not scan, so a network cable between the PC and the router avoids it. Otherwise, stop
what scans in the background (a Wi-Fi manager, a tray applet or a script asking for the network list).
Blueteeth does not smooth or predict input: the held inputs are delivered as they arrive.

## 5. What Moonlight does

For comparison (from Moonlight's sources):

- **Windows:** `enterLowLatencyMode()` asks the Wi-Fi driver for media streaming mode
  (`WlanSetInterface` with `wlan_intf_opcode_media_streaming_mode`).
- **Linux:** `enterLowLatencyMode()` does nothing.
- **Android:** it takes a low-latency Wi-Fi lock.
- It does no input smoothing; it only groups mouse, pen and scroll events that come within about
  1 ms of each other.
