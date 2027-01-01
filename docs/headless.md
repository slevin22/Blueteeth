# A server without a desktop

Blueteeth's Linux service needs no desktop: it starts at boot and runs with nobody signed in. Its
window answers only on the server itself until you open it to your network, so the first steps are
done over SSH with `blueteeth-setup`, which the `.rpm` and `.deb` install.

## Set it up

1. Install the package on the server. `--no-install-recommends` (Debian, Ubuntu) or
   `--setopt=install_weak_deps=False` (Fedora) leaves out what only a desktop uses.
2. If the server has a firewall, open **47130**, TCP for nodes and other servers and UDP for quicker input
   from nodes on Wi-Fi, and, for phone access, TCP **47801**. With firewalld:

   ```bash
   sudo firewall-cmd --permanent --add-port=47130/tcp --add-port=47130/udp --add-port=47801/tcp && sudo firewall-cmd --reload
   ```
3. Then one of these:

**You already run Blueteeth on another PC.** On that PC, open **Network → Servers → Add a
server → Show a code**. On the new server, with that PC's name or address:

```bash
blueteeth-setup join KQ7M-2XPA-9RTV-HC4D-W8NB DESK-PC
```

A node on Wi-Fi reaches the new server by itself once it has been linked to any updated server of the
cluster. If nobody plays on the new server, say so, there or in any server's window (**Network → Servers →
⋯ → Play no devices**):

```bash
blueteeth-setup play-devices off
```

No device plays on it then, and quick switches skip it; the nodes it holds work as usual. From then on,
manage the server from the window of any server in the cluster. Settings to look at there:

- **Nodes → Wi-Fi → Allow nodes over Wi-Fi**: the new server has it as the cluster does. If it's off for
  the whole cluster, turn it on there.
- **Nodes →** a Wi-Fi node **→ Home server**: choose the new server, so the node stays with it.
- **Play → Players → When a server is offline**: **Wait for it** keeps a keyboard from typing on another server
  while the PC it plays on is off. Devices never fall back to a server that plays none.

**This is your only server.** Open its window to your network and sign in from a browser:

```bash
blueteeth-setup phone-access on
```

```bash
blueteeth-setup sign-in-code
```

The first shows the addresses and the certificate's fingerprint, which should match the one in the
browser's warning. A code lasts 2 minutes; the browser then stays signed in for 30 days.

**A Bluetooth adapter plugged into the server** can be a node too ([software node](software-node.md)). In
a cluster, set it up from another server's window: **Nodes → Bluetooth adapters**, beside the server's
name.

## The commands

| Command | Does |
|---|---|
| `status` | Shows this server, its cluster and phone access |
| `join CODE SERVER` | Joins the cluster of that server (name or address) |
| `add-server` | Shows a code for another server to join this one |
| `allow-subnet SUBNET` | Also lets in devices from another subnet, such as `192.168.2.0/24` ([who may connect](network-access.md)) |
| `phone-access on\|off` | Opens this server's window to your network, or closes it; other servers keep their own setting |
| `sign-in-code` | Shows a code to sign in from a browser |
| `play-devices on\|off` | In a cluster: whether devices can play on this server |

Servers and nodes can be changed afterwards from any server's window, also on a PC that has none of
its own: Network → Servers → ⋯ has Rename… and Change address…, and a node's page has Remove node…
(`POST /api/v1/computers/<id>/name` and `POST /api/v1/nodes/<serial>/forget`, with the window token
or a signed-in session). A headless server's name is its host name until someone renames it.

Joining takes the cluster's settings and Bluetooth address in place of the server's own, so devices
paired with it may need pairing again. If it has any, `join` stops and asks for `--replace`.

## Limits

- Some things work only in the window on the server itself, even with phone access on: Home
  Assistant, the Advanced settings, flashing boards, and exporting or importing pairings
  ([phone access](lan-window.md)). In a cluster, Home Assistant is one setup for every server, so set
  it up in the window of another one.
- A virtual machine works, given the node or adapter's USB device if you plug one in. A container
  sharing its host's kernel can hold Wi-Fi nodes, but devices can't play on it unless the host has
  `vhci-hcd`.

## How it works

`blueteeth-setup` (`service/src/setup.rs`) asks the running service over the window's API on
`127.0.0.1`, as the tray does. An administrator of the server (in `sudo`, `wheel` or `admin`) needs no
`sudo` for it; others are told to use it ([packaging.md](packaging.md), "Who controls the window").
`sudo blueteeth-setup window` shows an address that opens the window with full control, for a server
whose administrator is in none of those groups. Over `ssh -L 47800:127.0.0.1:47800 you@server` the
window is as good as your account there. The
service makes the same checks as for the window, and the window stays closed to the network until you
open it.
