// Network → Wi-Fi: how each node reaches its server, and nodes over Wi-Fi.
import { store, patchSettings } from '../api.js';
import { h, mark, group, savedBadge, notice, folderNotice, num, dbm, realNodes, nodeLabel } from '../dom.js';
import { nodeIcon } from '../icons.js';
import { savedWifi, changeNodes, rebalance } from '../node-wifi.js';
import { wifiInfo, linkName, offlineText, typicalMs } from '../wifi.js';

export default function wifi({ chip }) {
  const st = { ...store.state, nodes: realNodes(store.state) }; // main computers' links are on the Servers tab
  const set = store.settings;
  const n = set?.network;
  const P = (o) => patchSettings({ network: o }, 'network');

  const head = h('header', { class: 'panel head' }, h('h1', { class: 'h1' }, 'Wi-Fi'), chip(),
    h('span', { class: 'muted' }, 'Nodes can join Wi-Fi instead of a USB cable to this PC. They still need power from any USB charger.'));

  const wifiOn = (nd) => nd.link === 'wifi';
  // Over the latency warning (network.latency_warn_ms): the service says so for each node.
  const rt = (nd) => h('span', { class: nd.latency_warning ? 'warnv' : null, title: nd.latency_warning ? 'Over the latency warning (' + (n?.latency_warn_ms ?? '—') + ' ms)' : null },
    num(typicalMs(nd), 'ms'), nd.latency_warning ? ', slow' : '');
  const links = h('div', { class: 'links' }, st.nodes.map((nd) => [
    h('span', { class: 'pcbox' }, nd.held_by ? nd.held_by.name : 'This PC'),
    h('span', { class: 'wirecell' }, h('span', { class: 'wire ' + (!nd.plugged_in ? 'off' : wifiOn(nd) ? 'wifi' : 'usb'), 'aria-hidden': 'true' }),
      h('span', { class: 'wirelbl' }, !nd.plugged_in ? offlineText(nd) : wifiOn(nd) ? 'Wi-Fi' + (nd.wifi && nd.wifi.rssi != null ? ' · ' + dbm(nd.wifi.rssi) : '') : 'USB cable')),
    h('span', { class: 'nodebox' }, mark(nd.plugged_in ? 'nodeok' : 'nodeoff'), nodeIcon(nd.serial, 18), h('span', null, h('span', { class: 'block strong' }, nodeLabel(nd)), h('span', { class: 'block mono sm muted' }, nd.plugged_in ? [rt(nd), nd.delay ? ' typical delay' : ' round trip'] : 'offline'))),
  ]));

  const table = h('div', { class: 'tablewrap' }, h('table', { class: 'tbl' },
    h('thead', null, h('tr', null, ['Node', 'By', 'Wi-Fi network', 'Wi-Fi state', 'Wi-Fi signal', 'Typical delay'].map((t) => h('th', { scope: 'col' }, t)))),
    h('tbody', null, st.nodes.map((nd) => {
      const info = wifiInfo(nd);
      return h('tr', null, h('td', null, h('span', { class: 'iconrow' }, nodeIcon(nd.serial, 16), nodeLabel(nd))), h('td', null, linkName(nd)),
        h('td', { class: nd.wifi && nd.wifi.ssid ? '' : 'muted' }, nd.wifi && nd.wifi.ssid ? nd.wifi.ssid : '—'),
        h('td', { class: info.kind === 'bad' ? 'bad' : 'muted' }, info.short),
        h('td', { class: nd.wifi && nd.wifi.rssi != null ? 'mono' : 'muted' }, nd.wifi && nd.wifi.rssi != null ? dbm(nd.wifi.rssi) + (nd.wifi.channel ? ', channel ' + nd.wifi.channel : '') : '—'),
        h('td', { class: nd.plugged_in ? 'mono' : 'muted' }, nd.plugged_in ? rt(nd) : offlineText(nd)));
    }))));

  // Every Blueteeth service with this window sets up Wi-Fi from the Nodes page (features.wifi_setup).
  const move = h('div', { class: 'raisedbox' },
    h('h3', { class: 'h3' }, 'Move a node to Wi-Fi'),
    h('p', { class: 'sm muted' }, 'Do this while it’s still plugged in by USB: the network name and password go over the cable to the node.'),
    h('a', { class: 'pri self', href: '#/nodes' }, 'Set up on the Nodes page'));

  const left = h('section', { class: 'panel c-tl grow2', 'aria-labelledby': 'map-h' },
    h('h2', { id: 'map-h', class: 'h2 indent' }, store.state?.computers?.cluster?.in_cluster ? 'How each node reaches its server' : 'How each node reaches this PC'),
    folderNotice(store.state),
    n && !n.wifi_nodes ? h('div', { class: 'notice info', role: 'note' },
      h('span', null, 'Allowing nodes over Wi-Fi is off, so nodes connect by USB only.'),
      h('button', { type: 'button', class: 'act solid', onclick: () => P({ wifi_nodes: true }) }, 'Allow nodes over Wi-Fi'))
      : notice('A node set up for Wi-Fi connects over it once you unplug it from USB.', 'info'),
    links, table, move,
    st.node_wifi && !st.node_wifi.client ? [savedWifi(st), changeNodes(st), rebalance(st)] : null,
    h('p', { class: 'note' }, 'How servers listen for nodes is under ', h('a', { class: 'link', href: '#/network' }, 'Network → Servers → Network settings'), '.'));

  const right = h('section', { class: 'panel c-br col3 stackg', 'aria-labelledby': 'set-h' },
    h('div', { class: 'between' }, h('h2', { id: 'set-h', class: 'h2' }, 'When Wi-Fi is weak'), savedBadge(store, 'network')),
    h('div', null, h('p', { class: 'lbl' }, 'If a node’s Wi-Fi drops'), h('p', { class: 'note nomar' }, 'Its devices are kept for the time set in ',
      h('a', { class: 'link', href: '#/settings/rooms', }, 'Settings → Choosing a node → \u201cKeep a dropped controller for\u201d'))),
    h('div', null, h('p', { class: 'lbl' }, 'Warn when the round trip is over'), group({ label: 'Warn when the round trip is over', disabled: !set, value: n?.latency_warn_ms, onPick: (v) => P({ latency_warn_ms: v }), options: [[5, '5 ms'], [15, '15 ms'], [30, '30 ms']] }), h('p', { class: 'note' }, 'A node over it shows its round trip as slow, here and on Home.')));

  return h('main', { class: 'main' }, head, h('div', { class: 'row grow' }, left, right));
}
