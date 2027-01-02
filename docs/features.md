# What Blueteeth does

The [README](../README.md) has the short list. This is the whole of it, with where each part is in the
window. **New** means built and tested on a PC, but not yet tried on real hardware.

## Devices: what you play with

- **Controllers:** Xbox, DualShock 4, DualSense and DualSense Edge, Switch Pro, Joy-Con (as a pair or one
  each), Switch 2 Pro, Joy-Con 2 and GameCube, Steam, Wii U Pro and generic gamepads. Each is shown to
  the PC as the matching wired controller, or as an Xbox 360 controller.
- **Keyboards, mice and Bluetooth remotes.**
- **Headphones and speakers**, for listening only. *New.* See [Limitations](../README.md#limitations).
- **A phone as a controller** for a guest, from a code on the screen ([how](phone-controller.md)). *New.*
- **A phone as a TV's remote,** the same way ([how](phone-controller.md#as-a-tvs-remote)). *Not tried on a real TV yet.*
- **Consoles:** a node plugged into a Nintendo Switch is up to four wired controllers
  ([how](console-usb-plan.md)). It can also show itself as controllers of some older consoles. *Those are new.*
- **Consoles without a cable:** a node can be one Bluetooth controller ([how](bt-console-plan.md)). *New.*
- **One console, two ways:** a Switch by USB in its dock and by Bluetooth out of it is one console, with the way to use
  first. *New.*
- **TVs and TV boxes:** Google TV or Android TV, through a node by Bluetooth, or over your network for keys
  only ([how](tv-plan.md)). Apple TV, Fire TV, and Samsung, LG, Hisense and Roku TVs too, *none of them tried on a
  real one yet*.
- **Waking a Switch 2** with HOME or + on any controller.
- **Batteries:** levels, about how long one lasts, and a reminder to charge the evening before you usually play.
- **PlayStation touchpads** as a mouse on a PC or a right stick on a console ([how](touchpad.md)). *New.*

## Play: how you play

- **Player numbers** that are automatic or pinned to a controller, shown on its lights.
- **Button profiles:** swap buttons, turn one off, turbo and macros, per device and per PC
  ([how](button-profiles.md)).
- **Quick switches:** a button moves a controller, or a keyboard and mouse together, to the next PC, TV
  or console ([how](quick-switching.md)).
- **Keys that always go to one place**, such as a volume knob that always turns one PC's sound. *New.*
- **Automations:** when a game starts, or a controller comes into a room, move devices, set a
  player number or a profile, and ask first if you like ([how](automations.md)).

## Nodes and network: what is behind it

- **Rooms and a map:** what is connected to what, the way each device's input takes, and your own floor plan.
- **Room choosing:** the best node by signal, the last room, and how crowded a node is
  ([how](room-choosing.md)). A coverage walk shows where a node is missing ([how](coverage.md)).
- **Nodes on USB or Wi-Fi**, or a PC's own Bluetooth adapter ([how](software-node.md)).
- **Signed node updates** from the window ([how](ota.md)), and Wi-Fi changed on many nodes at once
  ([how](node-wifi.md)).
- **Clusters:** several servers share settings and pairings and carry on when one is off; clients play
  without managing ([how](clustering.md)). Nodes can be spread over the servers again with **Rebalance**. *New.*
- **The window on any phone, tablet or PC**, with codes, Blueteeth accounts, OpenID Connect or LDAP, and
  roles ([how](sign-in.md)).
- **Home Assistant** over MQTT ([how](mqtt.md)).
- **A server without a desktop**, set up in a terminal ([how](headless.md)).

## Diagnose: when something is wrong

- **What happened** says what is wrong now and what to do.
- **Test** shows any controller's buttons, sticks, motion and touchpad live.
- **Signal, Radio and Capture** show why a device connected where it did, how busy a node's radio is, and
  each try of a device that won't connect.
- **Log** keeps what happened on every server, shows each software node's own log, and saves a file for a bug report without keys or passwords.
