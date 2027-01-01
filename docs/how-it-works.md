# How Blueteeth works

## The parts

Every node shares one Bluetooth address and one set of pairings. The service picks the room,
converts the input, and hands it to Windows or Linux through a USB/IP driver on the same PC. Rumble
and lights go back the same way.

```mermaid
flowchart TB
    D["Controllers, keyboards, mice"] <-->|Bluetooth Classic or LE| N
    subgraph N["Nodes"]
        direction LR
        P["Pico boards<br>USB or Wi-Fi"]
        E["ESP32 boards<br>USB serial or Wi-Fi"]
        A["Software node<br>a PC's own USB adapter"]
    end
    N <--> S["<b>Blueteeth service</b><br>picks the room, converts input"]
    O["Blueteeth on other PCs<br>shared settings and pairings"] <--> S
    S <--> W["Window and tray<br>PC or phone"]
    S <-->|MQTT| H["Home Assistant"]
    S <--> U["USB/IP driver<br>on the same PC"]
    U <--> G["Windows or Linux games<br>see a wired controller"]
```

## Inside the service: the path input takes

```mermaid
flowchart TB
    L["Node links<br>USB, Wi-Fi, software node"] --> R["Rooms and hand-off<br>holds a device through short gaps"]
    R --> C["Controller profiles<br>convert or pass through"]
    C --> P["Player slots<br>attached in player order"]
    P --> U["USB/IP server<br>virtual wired USB devices"]
    B["Identity and pairings<br>copied to every node"] <--> L
    T["Settings<br>shared between linked PCs"] --> R
    T --> C
    P --> V["Live state<br>window, tray, Home Assistant"]
```

## Starting up: what the service does first

```mermaid
flowchart TB
    A["Load saved data<br>settings, keys, pairings, Bluetooth identity"] --> B["Start linked PCs, the window and MQTT"]
    B --> C["Start the USB/IP server<br>clear leftover virtual devices"]
    C --> D["Look for nodes<br>USB, serial, Wi-Fi, software node"]
    D -->|repeats| D
    D --> E["Open a session for each node<br>Wi-Fi nodes prove their key"]
```

## One device: from waking up to being unplugged

```mermaid
flowchart TB
    A["Paired device wakes near one or more nodes"] --> B{"Bluetooth LE?"}
    B -->|Yes| C["Service chooses the best node<br>by signal and last room"]
    B -->|"No: Classic devices<br>connect themselves"| D["Node connects it<br>and tells the service"]
    C --> D
    D --> E{"Plays on<br>another PC?"}
    E -->|Yes| F["Send it to that PC,<br>which plugs it in there"]
    E -->|No| G{"Still being held?"}
    G -->|Yes| H["Carry on with the same virtual device<br>games see a pause"]
    G -->|No| I["Build a virtual device<br>and plug it in, in player order"]
    H --> J["Pass input and rumble<br>until the device leaves"]
    I --> J
    J --> K{"Moved, or<br>lost signal?"}
    K -->|Yes| M["Hold it for 5 seconds<br>with all buttons released"]
    K -->|No| X["Unplug it"]
    M -->|Comes back| A
    M -->|Time runs out| X
```

Joy-Con pairs are never held, and the 5 seconds can be changed in the settings.

Input can go to other places than a PC: a console or TV box takes it from a node, over USB or Bluetooth
([consoles by USB](console-usb-plan.md), [by Bluetooth](bt-console-plan.md), [TV boxes](tv-plan.md)).
The messages between nodes and the service are in [protocol/tunnel.md](../protocol/tunnel.md).
