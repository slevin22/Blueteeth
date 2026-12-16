import { store, patchSettings, emit } from '../api.js';
import { h, triIcon, mark, group, field, savedBadge, notice, num, dbm } from '../dom.js';
import { wifiInfo, linkName } from '../wifi.js';

export default function network({ chip }) {
  const st = store.state;
  const set = store.settings;
  const n = set?.network;
  const live = !!(st.features?.network || st.features?.wifi_setup);
  const dis = !live || !set;
  const P = (o) => patchSettings({ network: o }, 'network');

  const head = h('header', { class: 'panel head' }, h('h1', { class: 'h1' }, 'Network'), chip(),
    live ? null : h('span', { class: 'proposed' }, triIcon(12), 'Proposed: the next piece of work'),
    h('span', { class: 'muted' }, 'Nodes can join Wi-Fi instead of a USB cable to this PC. They still need power from any USB charger.'));

  const wifiOn = (nd) => nd.link === 'wifi';
  // Over the latency warning (network.latency_warn_ms): the service says so for each node.
  const rt = (nd) => h('span', { class: nd.latency_warning ? 'warnv' : null, title: nd.latency_warning ? 'Over the latency warning (' + (n?.latency_warn_ms ?? '—') + ' ms)' : null },
    num(nd.round_trip_ms, 'ms'), nd.latency_warning ? ', slow' : '');
  const links = h('div', { class: 'links' }, st.nodes.map((nd) => [
    h('span', { class: 'pcbox' }, 'This PC'),
    h('span', { class: 'wirecell' }, h('span', { class: 'wire ' + (!nd.plugged_in ? 'off' : wifiOn(nd) ? 'wifi' : 'usb'), 'aria-hidden': 'true' }),
      h('span', { class: 'wirelbl' }, !nd.plugged_in ? linkName(nd) + ' · not reachable' : wifiOn(nd) ? 'Wi-Fi' + (nd.wifi && nd.wifi.rssi != null ? ' · ' + dbm(nd.wifi.rssi) : '') : 'USB cable')),
    h('span', { class: 'nodebox' }, mark(nd.plugged_in ? 'nodeok' : 'nodeoff'), h('span', null, h('span', { class: 'block strong' }, nd.name || '…' + nd.serial.slice(-4)), h('span', { class: 'block mono sm muted' }, nd.plugged_in ? [rt(nd), ' round trip'] : 'unreachable'))),
  ]));

  const table = h('div', { class: 'tablewrap' }, h('table', { class: 'tbl' },
    h('thead', null, h('tr', null, ['Node', 'By', 'Wi-Fi network', 'Wi-Fi state', 'Wi-Fi signal', 'Round trip'].map((t) => h('th', { scope: 'col' }, t)))),
    h('tbody', null, st.nodes.map((nd) => {
      const info = wifiInfo(nd);
      return h('tr', null, h('td', null, nd.name || '…' + nd.serial.slice(-4)), h('td', null, linkName(nd)),
        h('td', { class: nd.wifi && nd.wifi.ssid ? '' : 'muted' }, nd.wifi && nd.wifi.ssid ? nd.wifi.ssid : '—'),
        h('td', { class: info.kind === 'bad' ? 'bad' : 'muted' }, info.short),
        h('td', { class: nd.wifi && nd.wifi.rssi != null ? 'mono' : 'muted' }, nd.wifi && nd.wifi.rssi != null ? dbm(nd.wifi.rssi) : '—'),
        h('td', { class: 'mono' }, nd.plugged_in ? rt(nd) : 'not plugged in'));
    }))));

  const move = st.features?.wifi_setup ? h('div', { class: 'raisedbox' },
    h('h3', { class: 'h3' }, 'Move a node to Wi-Fi'),
    h('p', { class: 'sm muted' }, 'Do this while it\'s still plugged in by USB: the network name and password go over the cable to the node.'),
    h('a', { class: 'pri self', href: '#/nodes' }, 'Set up on the Nodes page')) : h('div', { class: 'raisedbox' },
    h('h3', { class: 'h3' }, 'Move a node to Wi-Fi'),
    h('p', { class: 'sm muted' }, 'Do this while it\'s still plugged in by USB: the password and a key only the two of them know are handed over by cable, never over the air.'),
    h('div', { class: 'wrap gap12 endalign' },
      h('div', null, h('label', { for: 'nd', class: 'lbl block' }, 'Node'), h('select', { id: 'nd', class: 'fld', disabled: true }, st.nodes.map((x) => h('option', null, x.name || x.serial)))),
      h('div', null, h('label', { for: 'ss', class: 'lbl block' }, 'Wi-Fi network'), field({ id: 'ss', value: '', label: 'Wi-Fi network', width: 160, disabled: true })),
      h('div', null, h('label', { for: 'pw', class: 'lbl block' }, 'Password'), field({ id: 'pw', type: 'password', value: '', label: 'Password', width: 160, disabled: true })),
      h('button', { type: 'button', class: 'pri', disabled: true }, 'Move to Wi-Fi')));

  const left = h('section', { class: 'panel c-tl grow2', 'aria-labelledby': 'map-h' },
    h('h2', { id: 'map-h', class: 'h2 indent' }, 'How each node reaches this PC'),
    notice(live ? 'Each node shows how it reaches this PC. Turn on "Allow nodes over Wi-Fi" so a node can connect over Wi-Fi once you unplug it from USB.' : 'Proposed: the next piece of work. Everything on this page is shown for planning; its settings are disabled until nodes can join Wi-Fi.'),
    links, table, move);

  const right = h('section', { class: 'panel c-br col3 stackg', 'aria-labelledby': 'set-h' },
    h('div', { class: 'between' }, h('h2', { id: 'set-h', class: 'h2' }, 'Settings'), savedBadge(store, 'network', live ? 'All saved' : 'Not available yet')),
    h('div', null, h('p', { class: 'lbl' }, 'Allow nodes over Wi-Fi'), group({ label: 'Allow nodes over Wi-Fi', disabled: !set, value: n?.wifi_nodes, onPick: (v) => P({ wifi_nodes: v }), options: [[false, 'Off'], [true, 'On']] }), h('p', { class: 'note' }, 'Off by default. When off, nothing listens on the network.')),
    h('div', null, h('p', { class: 'lbl' }, 'Find nodes by'), group({ label: 'Find nodes by', disabled: dis, value: n?.discovery, onPick: (v) => P({ discovery: v }), options: [['mdns', 'Automatically'], ['manual', 'Fixed addresses']] }), h('p', { class: 'note' }, 'Automatically: this PC sends a signed beacon on the network, so nodes on firmware 0.11.11 or later find it again if its address changes. A node only follows it while it can\'t reach this PC. Fixed addresses: nodes keep the address they were given by USB.')),
    h('div', null, h('label', { for: 'port', class: 'lbl block' }, 'Port nodes connect to'), field({ id: 'port', mono: true, type: 'number', min: 1024, max: 65535, value: n?.port, label: 'Port nodes connect to', width: 110, disabled: dis, onCommit: (v) => { const x = Math.round(Number(v)); if (x >= 1024 && x <= 65535) P({ port: x }); } })),
    h('div', null, h('p', { class: 'lbl' }, "If a node's Wi-Fi drops"), h('p', { class: 'note nomar' }, 'Its devices are kept for the time set in ',
      h('a', { class: 'link', href: '#/settings', onclick: () => { store.ui.settingsSec = 'rooms'; emit(); } }, 'Settings → Choosing a room → \u201cKeep a dropped controller for\u201d'), '.')),
    h('div', null, h('p', { class: 'lbl' }, 'Warn when the round trip is over'), group({ label: 'Latency warning', disabled: !set, value: n?.latency_warn_ms, onPick: (v) => P({ latency_warn_ms: v }), options: [[5, '5 ms'], [15, '15 ms'], [30, '30 ms']] }), h('p', { class: 'note' }, 'A node over it shows its round trip as slow, here and on Home.')),
    h('div', null, h('p', { class: 'lbl' }, 'Open this window from other devices on the network'), group({ label: 'Open from the LAN', disabled: true, value: n?.lan_window, onPick: (v) => P({ lan_window: v }), options: [[false, 'Off'], [true, 'On, with sign-in']] }), h('p', { class: 'note' }, 'Not built yet: needs a sign-in for other devices. Only this PC can open the window.')));

  return h('main', { class: 'main' }, head, h('div', { class: 'row grow' }, left, right));
}
