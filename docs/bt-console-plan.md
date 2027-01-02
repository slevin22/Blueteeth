# A node as a Bluetooth controller: plan

Asked for by the owner on 2027-01-01: console mode without the cable, and, as an option, a device paired with Blueteeth
passed through one node to one receiver. Status: built (firmware 0.26.0). **Nothing here has been tried on a console yet.**

## 1. What it is

A node pairs with a console, or anything else that takes Bluetooth controllers, keyboards or mice, and is **one**
device to it. Two ways, chosen per node:

| | **As it is** | **Converted** |
|---|---|---|
| The receiver sees | The device itself: its name, IDs, report descriptor | A Nintendo Switch Pro Controller |
| Reports | Passed on both ways, unchanged | Made by the node from what the player holds, as over USB |
| Plays there | The one device it was set up with | Any controller, one at a time |
| Button profiles, turbo, face buttons | No: unchanged means unchanged | Yes |
| For | A receiver that already takes that device | A Switch, with any controller |

## 2. Limits

- **One player per node** (accepted by the owner). Receivers tell devices apart by address, and a radio has one.
- **Such a node takes no controllers itself.** Nodes share one address so that devices can roam; towards a receiver this
  one needs an address of its own. Controllers connect through the other nodes, so it takes two nodes.
- **As it is works for input devices (HID) only:** controllers, keyboards, mice, remotes. Not sound, and not devices
  with a protocol of their own (watches, trackers, locks).
- **Not the Switch 2's own controllers as they are:** their protocol isn't HID. Converted, they work like any other.
- **Not Xbox consoles:** their controllers don't use Bluetooth there.
- **PlayStation is unknown:** the console checks that a controller is genuine. The questions reach the real controller,
  but whether that is enough, and in time, only a test can say.
- **Over Wi-Fi twice:** controller, node, server, node, receiver. A question to the real controller takes that way there and
  back, which a receiver may find too slow. Converted answers at the node.
- **It can't wake a console** as far as is known.
- **Pico 2 W and Pimoroni only** at first, like console mode over USB.
- **Classic Bluetooth first.** A device that is Bluetooth LE can be passed on too, but the receiver sees it as Classic;
  one that takes LE devices only won't find it.

## 3. The node

- Setting `0x12` gets value 2: **a Bluetooth controller**. The USB port stays a computer's. Counts from the next start.
- At start it is set up as a device, not as a host: no scan, no room choosing, no shared
  bonds. Both would want the same two L2CAP channels, and the class of device has to be set before the radio starts.
  BTstack's own `hid_device` isn't used: it wants the answer to a question at once, which a device passed on can't give.
- **Its address:** the radio's own with the "locally administered" bit, as the radio's own may be the shared one.
- **Pairing:** it is discoverable only while pairing, for the time the server says; the receiver connects. Only that
  receiver is let in afterwards. Its key stays on the node.
- **Afterwards** the node connects to the receiver when somebody plays, and then now and then while it doesn't answer. It never
  asks for sniff mode.
- **Converted:** `pro_pad.c` and `console_slots.c`, as over USB, with slot 0 only. Reports begin with `0xA1`.
- **Nothing sticks:** converted, as §23 of the protocol. As it is, the server sends the neutral report when the
  device goes, and the node does by itself when it hears nothing from the server for a second.

Facts used, from other projects ([joycontrol](https://github.com/mart1nro/joycontrol),
[NXBT](https://github.com/Brikwerk/nxbt), [Bluetooth NES Advantage](https://hackaday.io/project/206290-bluetooth-nes-advantage/details)):
class `0x002508`; name "Pro Controller"; one report sent unasked after connecting; about 15 reports a second until
the console has taken it; a Switch 2 can refuse every pairing until it is restarted.

## 4. Between server and node

Free range `0xB8`–`0xBC`; converted uses §23's messages.

| Type | Direction | What |
|---|---|---|
| `PAD_SET` `0xB8` | server → node | Pair (for how long), stop, forget, connect |
| `PAD_IDENTITY` `0xB9` | server → node | What to be: converted, or a device's name, class, IDs, descriptor. Kept; a change restarts the node and forgets the receiver |
| `PAD_STATUS` `0xBA` | node → server | No receiver, pairing, away, connected, in use |
| `PAD_REPORT` `0xBB` | either | A report as it is: type, then its bytes |
| `PAD_ASK` `0xBC` | node → server | The receiver asks for a report: type, id |

## 5. The window

- **Nodes → a node → Use as:** Normal node, Console by USB, **Bluetooth controller**. The last says at once that the node
  takes no controllers then.
- **Pair → Add something else → Console over Bluetooth** leads there: choose the node, choose Converted or As it is (and
  which device), then pair.
- It's a choice under **Plays on**, like a console by USB.

### One console, by USB and by Bluetooth

Asked for on 2027-01-02: a Switch in its dock has a node on its USB, and out of it one by Bluetooth. Built with firmware
0.27.0 (`web/console_ways.rs`, `config/src/console_names.rs`), not tried on a console yet.

- **One console in the window,** with the way to **use first** on its page (USB unless changed), as a TV box has. Its players
  are its Bluetooth nodes; `usb` in its saved entry lists the nodes plugged into it. A device set to either way is set to a player.
- **The order:** the first way, if the console is on there; else the other. With neither, the player's own Bluetooth node, as it
  can call the console. A way counts as gone after 2 seconds without it.
- **The way not in use lets go** (`PAD_SET` 5, 5 seconds after): the Switch would keep an idle controller as player 1. A node
  with older firmware stays connected.
- **With Bluetooth first,** a player's node calls the console every 30 seconds while it's on USB and somebody is set to play there.
- **Limits:** the console may ask for the controller again at each change, and it takes some seconds. A node that passes one
  device on as it is keeps to Bluetooth. Every server needs this version.

## 6. Buttons that always go to one place

Also asked for on 2027-01-01: a combination that mutes a certain PC, one that pauses the TV box on any controller of a
kind, a keyboard's volume knob that always turns one PC's volume.

**Where:** Play → Controls. Those already have "pressed on a device, or any of a kind", the buttons, and a hold;
what they do becomes a choice: **Move devices**, as now, or **Press a key in one place**: a place (a PC or a TV
box) and what is pressed there (mute, play or pause, volume, ... or the same key).

- **On a PC** it's pressed on a small virtual media keyboard, plugged in there as long as any go there: the first press would be lost otherwise. On a TV box it goes
  the way everything goes there.
- **Held as long as it's held,** so volume repeats. With a hold time it's pressed once.
- **Instead of or as well as:** a single media key or keyboard key doesn't reach the place the device plays on any more, unless
  that's ticked. A combination's buttons still do: holding each back until it's clear whether the others follow would
  delay every press.
- **A knob** works when it sends volume up and down as keys, as nearly all do. One that only the keyboard itself knows
  of can't be used.
- **A place that is off:** nothing happens, and nothing is kept for later.
- **Not to consoles:** they have no such keys.
- **Servers** that are older don't act on such a one.
- **Only an admin** sets them up: keys on another PC could type commands there.

## 7. Steps

1. Firmware, with host tests for what has no radio in it.
2. Service: the setting, messages, converted play, then as it is.
3. Window for both.
4. Buttons that go to one place.
5. The owner's tests: converted on the Switch 2 first.
