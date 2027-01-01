# Security

- Wi-Fi links between nodes and the PC are encrypted and authenticated, with fresh keys for every
  connection.
- Nodes install only firmware signed by your PC's key. They go back to an older version only when an
  administrator asks for it in the window, and never to one from before signatures.
- Only the system and its administrators can read Blueteeth's settings and keys. Link keys, Wi-Fi passwords and the window token
  are never logged.
- On the PC, the window gives full control to its administrators only. Other accounts see and move
  devices.
- A node holds your Wi-Fi password and pairings unencrypted. Before giving one away,
  [erase it](boards.md#giving-a-node-away-or-losing-one).
- Switch 2 controllers connect without encryption, because they refuse Bluetooth's own pairing.
  Somebody nearby who copies one's address could send gamepad input in its place, not type.
- The window answers only on the PC unless phone access is on. Phone access needs a sign-in, and
  roles limit what each account may change.
- Blueteeth has no cloud service, account or telemetry. It asks GitHub once a
  day for new versions, unless you turn that off, and installs nothing until you say so.

Found a problem? Report it privately through GitHub's
[security advisories](https://github.com/slevin22/Blueteeth/security/advisories/new), not in a public issue.
