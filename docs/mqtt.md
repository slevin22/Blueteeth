# MQTT control and Home Assistant

**In a cluster** (docs/clustering.md): one Home Assistant setup for the whole cluster, shared
with its password and device ids. One server connects at a time, the lowest key slot not
offline; the others stand by and take over when it goes offline. It publishes every node and
device of the cluster, and passes commands on to the server holding the node or device. The CA
file is each PC's own.

The Blueteeth service can connect to an MQTT broker, publish what each node and device is doing,
and take commands back. With Home Assistant discovery on, every node and paired device appears in
Home Assistant by itself. Code: `service/src/mqtt/`. Settings: **Settings → Home Assistant** in
the window.

## Pointing Home Assistant at it

1. In Home Assistant, install the **Mosquitto broker** add-on (or use any MQTT broker) and the
   **MQTT** integration. Make a Home Assistant user for Blueteeth (Settings → People → Users).
2. In the Blueteeth window, **Settings → Home Assistant**: turn on **Connect to an MQTT broker**, set
   **Broker address** (such as `homeassistant.local`), **Port** 1883, **User name**, then type the
   **Password** and press **Save password**.
3. The panel shows "Connected to homeassistant.local:1883". In Home Assistant, Settings → Devices
   shows "Blueteeth on <this PC>", one "<room> node" per node and one device per paired controller,
   keyboard or mouse.

TLS: turn **TLS** on (the port moves to 8883). The broker's certificate is checked against the
certificates Windows trusts, or against **CA file** (a PEM file) for a broker with its own
certificate authority. Without a valid certificate it doesn't connect. With TLS off the password
crosses the network unencrypted, and the window says so; it is never turned on by itself, as a broker
without it would be cut off.

To try it without Home Assistant: run `mosquitto -v` on this PC, set the broker to `127.0.0.1`,
and watch with `mosquitto_sub -v -t 'blueteeth/#' -t 'homeassistant/#'`.

## Topics

`<base>` is the base topic (default `blueteeth`). Give each Blueteeth computer on one broker its own.

| Topic | Retained | Payload |
|---|---|---|
| `<base>/status` | yes; also the last will | `online` / `offline` |
| `<base>/state` | yes | `{"computer", "looking", "pairing", "nodes", "nodes_online", "devices_connected"}` |
| `<base>/node/<serial>/state` | yes | `{"online", "status": "Online" or "Offline: no Wi-Fi", "offline_reason", "room", "firmware", "link": "USB"/"Wi-Fi", "devices", "bluetooth": true/false/null}` |
| `<base>/device/<id>/state` | yes | `{"name", "connected", "state": "connected"/"asleep", "room", "signal" (dBm), "battery" (%), "player" (now), "plays_on" (the computer it plays on now, by its name: its hostname unless it was named otherwise, never "This PC"), "player_choice": "Auto" or "1"…"8" (its Player setting), "plays_on_choice": a computer's name or "Default (<name>)" (its Plays on setting), "icon" (a Material Design icon, `mdi:…`), "color" (`#rrggbb` or empty), "bluetooth": "Classic Bluetooth"/"Bluetooth LE"}` |
| `<base>/result` | no | `{"topic", "ok", "message"}`: what the last command did |

Values that aren't known are `null`. State is read once a second and only changes are sent. A
device's signal is sent at once when it moves 3 dB or more, otherwise at most every 5 s.

`<id>` is 16 hex digits of HMAC-SHA256 of the device's Bluetooth address, keyed with 32 random
bytes kept in the secrets folder (`mqtt-id.key`): stable on this computer, and not the address.
Bluetooth addresses are never published. Nodes are named by their serial number.

## Commands

| Topic | Payload | Does |
|---|---|---|
| `<base>/node/<serial>/bluetooth/set` | `ON` / `OFF` | Node Bluetooth on or off (kept in the settings, sent now or when it connects) |
| `<base>/node/<serial>/command` | `restart` | Restarts the node |
| | `identify` | Blinks its light |
| | `pair` | Looks for devices in that room and pairs the first controller in pairing mode |
| `<base>/device/<id>/command` | `reconnect` | Unplugs it and plugs it in again, in Windows |
| | `reconnect_bluetooth` | Its node drops the Bluetooth link so it connects again |
| | `disconnect_bluetooth` | Its node drops the Bluetooth link and lets it sleep (most controllers switch off) |
| | `identify` | Rumbles it briefly (through the server whose node holds it) |
| | `forget` | Unpairs it on every node, and removes it from Home Assistant |
| `<base>/device/<id>/player/set` | `Auto`, `1` … `8` | Sets its Player, as the window does |
| `<base>/device/<id>/plays_on/set` | a computer's name, or `Default (<name>)` | Sets where it plays, as the window does |
| `<base>/pairing/command` | `start` | Looks for devices in every room and pairs the first controller in pairing mode |
| | `stop` | Stops looking |

- Each command goes through the same code and checks as the window's buttons, and is refused
  the same way (an offline node, old firmware, a device that isn't connected); the refusal is in
  `<base>/result` and the log.
- Every command is logged with its topic and broker ("mqtt: forget DualSense, asked by MQTT topic
  … on homeassistant.local:1883"). MQTT 3.1.1 doesn't say which client sent a message: anyone who
  can publish to the broker can send these, so give Blueteeth's topics an ACL on a shared broker.
- Retained messages are never run (a retained `forget` would run again at every connect).
- Restart and Forget need their own word as payload; in Home Assistant they are buttons, never
  switches.
- Pairing from MQTT pairs the first controller found in pairing mode that isn't paired yet, on
  whichever server of a cluster holds the node. If none turns up in 8 s, one that is paired already
  is paired again. **Never a keyboard or mouse** (0.9.4 and older did): with one, somebody nearby who can
  send to the broker could type on the PC. What the search found is on the window's Pair page, where
  a person picks it. A device that asks for a passkey is shown there too. The kind is what the device
  says it is, so this doesn't replace the broker's own user names and ACLs.

## Home Assistant entities

All entities are available while `<base>/status` is `online`.

| Device | Entities |
|---|---|
| Blueteeth (one name whichever server is connected) | Looking for devices (binary sensor); Connected through (sensor: the server connected to the broker); Last automation (sensor: its name, with what it did in the attribute `did`); Pair a device, Stop pairing (buttons) |
| <room> node (in the area of its room) | Online (connectivity); Status, Room, Link, Firmware, Devices connected, Server (sensors: Server is the one holding it); Bluetooth (switch); Restart, Identify, Pair a device here (buttons) |
| each device, by the name the window shows | Connected (connectivity); State, Room, Signal (dBm), Battery (%), Player now, Playing on now, Server (sensors: Server is the one it connects through); Player and Plays on (selects: its settings, changed from Home Assistant as in the window; Plays on lists every computer of the cluster by name); Replug in Windows, Reconnect Bluetooth, Disconnect Bluetooth, Identify, Forget (buttons); Colour (sensor: `#rrggbb` or empty). State has the icon chosen on the device's page, else one of what it is (Xbox, PlayStation, Switch, Steam, keyboard, mouse, Bluetooth or gamepad, by USB vendor, else its name), and the attributes `icon` and `color` for cards that colour by them |

Discovery configs are retained under `<prefix>/<component>/blueteeth_<hub|node|device>_<id>/<entity>/config`.
A forgotten device's configs and state are cleared (empty retained messages). Devices forgotten
while the service was off are cleared the next time it connects. Turning discovery off removes
Blueteeth's entities from Home Assistant.

## Security

- **Never published:** keys, Wi-Fi passwords or network names, the window token, join codes,
  signing keys, the broker password, Bluetooth addresses.
- **The password** is kept in the secrets folder (`%ProgramData%\Blueteeth\secrets\mqtt-password.json`,
  readable by this user, SYSTEM and Administrators only), never in `config.toml`, never logged.
  The window's API (`GET /api/v1/mqtt`) only says `set`, `none` or `other_broker`, and the
  password routes work only on this PC, not from phones and tablets.
- **Bound to its broker:** the password is stored with the host, port and user name it was given
  for. Change any of them (the settings can be changed from a signed-in phone) and it isn't sent
  until it's entered again, so a changed address can't collect it.
- TLS uses the service's own rustls with `aws-lc-rs` and checks the certificate; there is no
  setting to skip the check.

## Connection

Its own thread; nothing is sent to it by the node threads, and it takes only the short locks the
window's event stream takes. Messages wait in a queue holding one per topic, so a slow broker gets
the newest state, not a backlog. A lost connection is retried after 1 s, doubling to a minute;
everything is published again after each reconnect. Changing the settings or the password
reconnects at once; turning it off publishes `offline` first.

**Commands during a lost connection.** The broker keeps Blueteeth's session, so a command sent with
QoS 1 while the connection is down runs once it is back, and only once. Home Assistant's buttons,
switches and lists ask for QoS 1 themselves; an automation of your own that publishes a command needs
`qos: 1` for it. After a break of more than 70 seconds, or when the service starts or another server of
the cluster takes over, what the broker kept is dropped: nobody expects an old `restart` to run later.
