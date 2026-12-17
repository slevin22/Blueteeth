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
certificate authority. Without a valid certificate it doesn't connect.

To try it without Home Assistant: run `mosquitto -v` on this PC, set the broker to `127.0.0.1`,
and watch with `mosquitto_sub -v -t 'blueteeth/#' -t 'homeassistant/#'`.

## Topics

`<base>` is the base topic (default `blueteeth`). Give each Blueteeth computer on one broker its own.

| Topic | Retained | Payload |
|---|---|---|
| `<base>/status` | yes; also the last will | `online` / `offline` |
| `<base>/state` | yes | `{"computer", "looking", "pairing", "nodes", "nodes_online", "devices_connected"}` |
| `<base>/node/<serial>/state` | yes | `{"online", "status": "Online" or "Offline: no Wi-Fi", "offline_reason", "room", "firmware", "link": "USB"/"Wi-Fi", "devices", "bluetooth": true/false/null}` |
| `<base>/device/<id>/state` | yes | `{"name", "connected", "state": "connected"/"asleep", "room", "signal" (dBm), "battery" (%), "player", "plays_on": "This PC" or a computer's name, "bluetooth": "Classic Bluetooth"/"Bluetooth LE"}` |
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
| | `pair` | Looks for devices in that room and pairs the first one in pairing mode |
| `<base>/device/<id>/command` | `reconnect` | Unplugs it and plugs it in again, in Windows |
| | `reconnect_bluetooth` | Its node drops the Bluetooth link so it connects again |
| | `forget` | Unpairs it on every node, and removes it from Home Assistant |
| `<base>/pairing/command` | `start` | Looks for devices in every room and pairs the first one in pairing mode |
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
- Pairing from MQTT works like the node's BOOTSEL button: it pairs the first controller, keyboard
  or mouse found in pairing mode that isn't paired yet. A device that asks for a passkey is shown
  in the window.

## Home Assistant entities

All entities are available while `<base>/status` is `online`.

| Device | Entities |
|---|---|
| Blueteeth on <computer> | Looking for devices (binary sensor); Pair a device, Stop pairing (buttons) |
| <room> node (in the area of its room) | Online (connectivity); Status, Room, Link, Firmware, Devices connected (sensors); Bluetooth (switch); Restart, Identify, Pair a device here (buttons) |
| each device, by the name the window shows | Connected (connectivity); State, Room, Signal (dBm), Battery (%), Player, Plays on (sensors); Reconnect, Reconnect Bluetooth, Forget (buttons) |

Discovery configs are retained under `<prefix>/<component>/blueteeth_<hub|node|device>_<id>/<entity>/config`.
A forgotten device's configs and state are cleared (empty retained messages). Devices forgotten
while the service was off are cleared the next time it connects. Turning discovery off removes
Blueteeth's entities from Home Assistant.

### To do (owner, 2026-12-17)

- **A fixed hub name.** The hub is "Blueteeth" (not "Blueteeth on <computer>"), so its name
  doesn't change when another server takes over, with a "Connected through" sensor naming the
  server connected to the broker now.
- **A "Server" sensor on each node and device,** naming the server that holds it.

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
