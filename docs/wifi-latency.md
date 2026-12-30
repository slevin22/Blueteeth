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

A PC on a network cable isn't held up by scans. Otherwise turn on Network → Servers → "Hold off Wi-Fi scans while
playing" (docs/wifi-quiet.md, also what Moonlight does), and keep the desktop's list of networks closed
while playing: opening it scans.
Blueteeth does not smooth or predict input: the held inputs are delivered as they arrive.

## 5. What the node's own scanning costs

A node keeps scanning for Bluetooth devices that wake, on the antenna its Wi-Fi uses. Measured on a
Pimoroni Pico Plus 2 W at -50 dBm with an Xbox controller in use (about 110 reports a second, 4.7 s
each, two runs of each on 2026-12-23):

| Scanning | Gaps over 40 ms at the PC | Worst | Typical ping | Slowest 1% of pings |
|---|---|---|---|---|
| 30 ms of every 100 | 3.9 and 2.0 a second | 168 ms | 35 and 20 ms | 344 and 159 ms |
| 20 ms of every 130 | 2.2 and 1.9 | 109 ms | 15 and 10 ms | 96 and 113 ms |
| none | 0.7 and 0.7 | 98 ms | 8 and 7 ms | 67 and 69 ms |

The controller's own reports reached the node evenly throughout. So from firmware 0.14.6 a node scans
20 ms of every second while input flows from one of its devices over Wi-Fi: at least 10 reports in a
second, and for 5 s after. The cost: another **LE** device waking near that node meanwhile (Xbox, Switch
2, LE mice and keyboards) is noticed later, within a few seconds if it keeps calling. Classic devices
(PlayStation, Switch) connect by paging and aren't affected. Looking for a device or pairing one uses
the normal scan.

**A console's node** (firmware 0.19.0) scans as little while anybody plays there. Before, only a device of its own
counted. On 2026-12-29 a Joy-Con pair played on a Switch 2 through another node, so the console's node (-43 dBm)
scanned without a break: pings took 195 ms typically and up to 1.4 s, and it let go of everything 4 times in 15 s
as it heard nothing for 0.5 s. With its Bluetooth off: 38 ms, 90 ms at worst, and never. The fix itself hasn't been
measured yet.

## 6. Which access point a node joins

Given only the network's name, both radios join any access point that has it, however weak. The same
Pimoroni in one evening came back from a restart at -73 dBm rather than -50, and went from 3 to 6 gaps
over 40 ms a second. So a node looks for the strongest access point first and joins that one: an ESP32
from firmware 0.14.1, a Pico board from 0.14.7. That takes a Pico 2 or 3 s more. If the access point
refuses it, a Pico tries once by name. A node chooses only when it joins: after moving one, unplug it
and plug it back in. The Network page shows the channel, which tells most access points apart.
