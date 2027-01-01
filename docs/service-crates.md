# The service's crates

The service is one program made of several Rust crates. A change compiles only its own crate again, and those
built on it. Where new code goes: the lowest crate it fits (docs/CODING_STANDARDS.md §2.1).

## Who uses whom

An arrow means "uses". Nothing points upwards: a lower crate never knows of a higher one.

```mermaid
flowchart TD
    tray["<b>blueteeth-tray</b><br/>the icon by the clock, notifications"]
    service["<b>blueteeth-service</b><br/>the window, MQTT, upgrades,<br/>and the program itself"]
    cluster["<b>blueteeth-cluster</b><br/>joined computers,<br/>and what they share"]
    config["<b>blueteeth-config</b><br/>config.toml and its rules:<br/>automations, rooms, sign-in"]
    devices["<b>blueteeth-devices</b><br/>virtual USB devices, profiles,<br/>consoles, players"]
    core["<b>blueteeth-core</b><br/>the link to the nodes, keys,<br/>firmware images, private files"]
    platform["<b>blueteeth-platform</b><br/>Windows calls that need unsafe code"]

    tray -. "asks over HTTP" .-> service
    tray --> platform
    service --> platform
    service --> cluster
    cluster --> config
    config --> devices
    devices --> core
```

Each crate hands on the ones below it, so `crate::tunnel` means the same in all of them. `config` is built on
`devices` because settings are checked against what devices can do: a button profile's buttons, a console's kinds.

## A button press, from controller to game

```mermaid
sequenceDiagram
    participant Pad as Controller
    participant Node as Node (firmware)
    participant Core as core: tunnel
    participant Program as service: the program
    participant Devices as devices: profile
    participant Usb as devices: server
    participant Game

    Pad->>Node: Bluetooth report
    Node->>Core: encrypted INPUT_REPORT
    Core->>Program: decoded message
    Program->>Devices: convert and remap its buttons
    Devices-->>Program: a report of the controller it's shown as
    alt plays on this PC
        Program->>Usb: virtual USB device
        Usb->>Game: USB/IP
    else plays on a game console
        Program->>Core: console input
        Core->>Node: the node plugged into the console
        Node->>Game: USB
    else plays on another computer
        Program->>Core: passed on by cluster's route
        Core->>Game: that computer does the steps above
    end
    Program-->>Program: then the window, quick switches and battery
```

The window is told last, so it never holds up a press.

## A setting, from the window to every server

```mermaid
sequenceDiagram
    participant Page as Window
    participant Web as service: web
    participant Config as config: settings
    participant Devices as devices: tuning
    participant Cluster as cluster: sharing
    participant Others as Other servers

    Page->>Web: PATCH /api/v1/devices/…
    Web->>Config: is it allowed, is it valid?
    Config-->>Web: the new settings, saved to config.toml
    Web->>Devices: the controller's tuning, in place
    Web->>Cluster: the changed items, stamped
    Cluster->>Others: over the encrypted link (newest wins)
    Web-->>Page: the new state
```

## What is compiled again

| A change in | Compiles again |
|---|---|
| `core` | everything |
| `devices` | `devices`, `config`, `cluster`, the service |
| `config` | `config`, `cluster`, the service |
| `cluster` | `cluster`, the service |
| the service itself (`service/src`) | the service |
| Blueteeth's version | `cluster`, which says it to other servers, and the service |

`cargo test -p blueteeth-devices` stops at that crate: about 2 seconds after a change there, against 7 for all of
them.
