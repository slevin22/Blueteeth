# Who may connect over the network

Network → Remote access → **Who may connect**. Since 2026-12-31 a server lets in only connections from
the subnets it is on itself, unless told otherwise. Before, any private address was let in.

The rule (`service/core/src/subnets.rs`, `admitted`), in this order:

1. The PC itself: always.
2. **Never let in** (`network.block_subnets`): refused, whatever comes below.
3. **Also let in** (`network.allow_subnets`): let in.
4. The other servers of the cluster, at the address they were last reached: let in.
5. **Let in** (`network.only_local`): only the server's own subnets (the default), or any private
   address (10/8, 172.16/12, 192.168/16, 169.254/16, and 100.64/10 as Tailscale uses).

It holds for both ports that other devices reach: the window (47801: browsers and
[phones that play](phone-controller.md)) and the link (47130: nodes on Wi-Fi, other servers, joining a
cluster). A refused connection is closed unread. Each server has its own values.

## After updating

These were let in before and now need their subnet under **Also let in**:

- nodes or browsers on another subnet or VLAN than the server;
- a VPN such as Tailscale (100.64.0.0/10), whose computers have no subnet in common;
- a server in a container with its own network, if that shows the devices' real addresses;
- a new server on another subnet that joins the cluster. Once joined it's known.

Network → Servers and Remote access list whom a server refused, with a button to let that subnet in.
The log has a line for the first refusal of each address. On a server without a desktop:
`blueteeth-setup allow-subnet 192.168.2.0/24`.

## Limits

- It comes on top of the sign-in and the nodes' keys, and replaces neither: on the same network an
  address can be made up.
- It counts for new connections. A node or browser that's connected stays until it connects again.
- IPv4 only, as both ports are.
- The firewall rules of the Windows installer let in private addresses only ([packaging](packaging.md)),
  so a public subnet under **Also let in** also needs a firewall rule.
- A change from a browser on the network that would shut out that browser is refused.
- A client can't change its own list in its window.
