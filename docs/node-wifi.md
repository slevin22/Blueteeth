# Wi-Fi for many nodes

Network → Wi-Fi in the window has two things for an administrator: a **saved Wi-Fi** that new nodes are given,
and a **change** sent to several nodes at once. Code: `service/src/web/node_wifi.rs` (API and state),
`firmware/src/wifi_change.c` (the test on the node), protocol/tunnel.md §8.

## Saved Wi-Fi

- One network, shared by the servers of a cluster as a secret (`secret/wifi/saved`). Clients never get it. The
  window shows its name; its password is never shown, logged or in the state.
- The network can be picked from a scan by a chosen node, or typed. A node on USB scans with firmware 0.8.3; one on
  Wi-Fi needs 0.21.1, and the server holding it must be new enough to ask it. Nodes see 2.4 GHz networks only, and
  not hidden ones. The node stays connected, but its controllers may stutter for the few seconds it takes. Not tried
  on a node over Wi-Fi yet.
- A new node is given it when it's plugged in by USB and has no network, if "Allow nodes over Wi-Fi" is on. Its
  firmware must be 0.8.2 or newer. One plugged into a client is given it by a server, through the client.
- New means: not known when a Wi-Fi was first saved, and not given one since. A node that forgets its network is
  therefore left alone, until it's removed from Blueteeth and comes back. Known nodes are changed with a change.

## Changing several nodes

- Nodes need firmware 0.21.0. Older ones take a change only over USB and without the test. Software nodes have no
  Wi-Fi of their own. A node that's offline is not changed, now or later.
- With the test (the default), a node keeps the new network only once a Blueteeth server has reached it there, and
  otherwise goes back within about 2 minutes. Its devices drop while it moves.
- The test needs the new network to be there already. Before renaming the router's network, or changing its
  password, send the change without the test: the node stores it and keeps trying until the network is there.
- One change runs at a time. Its list is in the server's memory: after the service restarts, the log
  still says how each node's last change went (a node tells it when it connects).
- A node that says nothing for 4 minutes is shown as not heard from.
