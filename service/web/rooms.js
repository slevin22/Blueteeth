// Room-choosing settings (docs/room-choosing.md): one set of labels and hints, on the Settings page.
// Each control's aria-label is its visible label.
export const ROOM = {
  by_signal: { label: 'When a device wakes near two nodes', hint: 'Bluetooth LE devices, with every node on firmware 0.11. Classic Bluetooth devices go to the node they call.', options: [[true, 'Strongest signal'], [false, 'First to answer']] },
  window_ms: { label: 'Listen for', hint: 'How long to compare nodes before connecting. Longer is surer and slower.' },
  weak_wait_ms: { label: 'If the signal is weak, wait up to', hint: 'When only far nodes hear a device, how much longer to wait for a nearer one. A strong signal never waits.' },
  weak_wait_dbm: { label: 'Count it as weak below', hint: 'If the best signal is weaker than this, wait for a nearer node. Closer to 0 waits more often.' },
  margin_db: { label: 'Better by at least', hint: 'Another node must beat the last one by this much.' },
  prefer_last: { label: 'Prefer the node it used last', hint: 'On: another node must beat the last one by “Better by at least” to take it.' },
  weak_on: { label: 'Drop a weak new Classic Bluetooth link', hint: 'A node lets go of a Classic Bluetooth device whose new link is weak, so its next try reaches another node.', off: 'Off: weak Classic Bluetooth links are never dropped.' },
  weak_dbm: { label: 'Weak means below', hint: 'Below this, a newly connected Classic Bluetooth device is let go.' },
  deny_s: { label: 'Then refuse it for', hint: 'Also how long a node that couldn’t connect it is skipped. Never locks a device out.' },
  handoff: { label: 'Move devices mid-session (experimental)', hint: 'A node lets go of a connected device whose signal stays weak, so a nearer node can take it. Expect a short pause.' },
  handoff_mice: { label: 'Mice', hint: 'Mice, trackpads and other pointers.' },
  handoff_keyboards: { label: 'Keyboards', hint: 'Keyboards and keypads, also with a touchpad.' },
  handoff_controllers: { label: 'Controllers', hint: 'Including Switch and Steam controllers.' },
  handoff_other: { label: 'Other devices', hint: 'Remotes and anything else. Each device’s page can choose Always or Never for that device. Nodes before firmware 0.11.18 move every device.' },
  less_busy: { label: 'When a node is crowded', hint: 'A crowded node has so much to carry that input can stutter. Uses a less busy node: a Bluetooth LE device that connects then goes to another node that hears it well enough, even with less signal. How busy a node is, is estimated from what its devices send; Classic Bluetooth devices pick for themselves.', options: [[true, 'Uses a less busy node'], [false, 'Goes by signal only']] },
  crowded_percent: { label: 'Crowded from', hint: 'Of the time its radio is in use. Headphones alone take about a third.' },
  grace_s: { label: 'Keep a dropped controller for', hint: 'If it comes back through any node in time, the PC and games see a pause, not an unplug. Joy-Cons used together and passthrough devices are always unplugged.' },
};
export const ON_OFF = [[true, 'On'], [false, 'Off']];

// A device's kind as the nodes judge it (service hid_kind.rs): the word on its page, and the switch that moves it.
export const KIND = {
  mouse: { word: 'Mouse', key: 'handoff_mice' },
  keyboard: { word: 'Keyboard', key: 'handoff_keyboards' },
  controller: { word: 'Controller', key: 'handoff_controllers' },
  other: { word: 'Other device', key: 'handoff_other' },
};
