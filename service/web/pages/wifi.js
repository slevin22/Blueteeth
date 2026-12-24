// Network → Wi-Fi: how each node reaches its server, and nodes over Wi-Fi.
import { store, patchSettings, emit } from '../api.js';
import { scopePicker, scoped } from '../scope.js';
import { h, mark, group, field, badInput, inputNote, savedBadge, notice, folderNotice, num, dbm, realNodes } from '../dom.js';
import { wifiInfo, linkName, offlineText, typicalMs } from '../wifi.js';

export default function wifi({ chip }) {
  const st = { ...store.state, nodes: realNodes(store.state) }; // main computers' links are on the Servers tab
  const set = store.settings;
  const n = set?.network;
  const dis = !set;
  const P = (o) => patchSettings({ network: o }, 'network');
  // Per-server settings follow "Change settings for" (scope.js): { value, onPick, tag }.
  const S = (key) => scoped('network/' + key, n?.[key], (v) => P({ [key]: v }));
  const wifiNodes = S('wifi_nodes'), discovery = S('discovery'), port = S('port'), quietWifi = S('quiet_wifi');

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
    h('span', { class: 'nodebox' }, mark(nd.plugged_in ? 'nodeok' : 'nodeoff'), h('span', null, h('span', { class: 'block strong' }, nd.name || '…' + nd.serial.slice(-4)), h('span', { class: 'block mono sm muted' }, nd.plugged_in ? [rt(nd), nd.delay ? ' typical delay' : ' round trip'] : 'offline'))),
  ]));

  const table = h('div', { class: 'tablewrap' }, h('table', { class: 'tbl' },
    h('thead', null, h('tr', null, ['Node', 'By', 'Wi-Fi network', 'Wi-Fi state', 'Wi-Fi signal', 'Typical delay'].map((t) => h('th', { scope: 'col' }, t)))),
    h('tbody', null, st.nodes.map((nd) => {
      const info = wifiInfo(nd);
      return h('tr', null, h('td', null, nd.name || '…' + nd.serial.slice(-4)), h('td', null, linkName(nd)),
        h('td', { class: nd.wifi && nd.wifi.ssid ? '' : 'muted' }, nd.wifi && nd.wifi.ssid ? nd.wifi.ssid : '—'),
        h('td', { class: info.kind === 'bad' ? 'bad' : 'muted' }, info.short),
        h('td', { class: nd.wifi && nd.wifi.rssi != null ? 'mono' : 'muted' }, nd.wifi && nd.wifi.rssi != null ? dbm(nd.wifi.rssi) + (nd.wifi.channel ? ', channel ' + nd.wifi.channel : '') : '—'),
        h('td', { class: nd.plugged_in ? 'mono' : 'muted' }, nd.plugged_in ? rt(nd) : offlineText(nd)));
    }))));

  // Every Blueteeth service with this window sets up Wi-Fi from the Nodes page (features.wifi_setup).
  const move = h('div', { class: 'raisedbox' },
    h('h3', { class: 'h3' }, 'Move a node to Wi-Fi'),
    h('p', { class: 'sm muted' }, 'Do this while it\'s still plugged in by USB: the network name and password go over the cable to the node.'),
    h('a', { class: 'pri self', href: '#/nodes' }, 'Set up on the Nodes page'));

  const left = h('section', { class: 'panel c-tl grow2', 'aria-labelledby': 'map-h' },
    h('h2', { id: 'map-h', class: 'h2 indent' }, store.state?.computers?.cluster?.in_cluster ? 'How each node reaches its server' : 'How each node reaches this PC'),
    folderNotice(store.state),
    notice(n?.wifi_nodes ? 'Each node shows how it reaches this PC. A node set up for Wi-Fi connects over it once you unplug it from USB.'
      : 'Each node shows how it reaches this PC. Turn on "Allow nodes over Wi-Fi" so a node can connect over Wi-Fi once you unplug it from USB.', 'info'),
    links, table, move);

  const right = h('section', { class: 'panel c-br col3 stackg', 'aria-labelledby': 'set-h' },
    h('div', { class: 'between' }, h('h2', { id: 'set-h', class: 'h2' }, 'Settings'), savedBadge(store, 'network')),
    scopePicker('network'),
    h('div', null, h('p', { class: 'lbl' }, 'Allow nodes over Wi-Fi'), group({ label: 'Allow nodes over Wi-Fi', disabled: !set, value: wifiNodes.value, onPick: wifiNodes.onPick, options: [[false, 'Off'], [true, 'On']] }), wifiNodes.tag, h('p', { class: 'note' }, 'Off by default. When off, no node can connect over the network. This PC still listens on the network while it is in a cluster, a join code is showing, or \u201cOpen this window from phones and tablets\u201d is on.')),
    h('div', null, h('p', { class: 'lbl' }, 'Find nodes by'), group({ label: 'Find nodes by', disabled: dis, value: discovery.value, onPick: discovery.onPick, options: [['mdns', 'Automatically'], ['manual', 'Fixed addresses']] }), discovery.tag, h('p', { class: 'note' }, 'Automatically: this PC sends a signed beacon on the network, so nodes on firmware 0.11.11 or later find it again if its address changes. A node only follows it while it can\'t reach this PC. Fixed addresses: nodes keep the address they were given by USB.')),
    h('div', null, h('label', { for: 'port', class: 'lbl block' }, 'Port nodes and servers connect to'), field({ id: 'port', mono: true, type: 'number', min: 1024, max: 65535, value: port.value, label: 'Port nodes and servers connect to', width: 110, disabled: dis, onCommit: (v) => { const x = Math.round(Number(v)); if (!badInput(store.ui.portErr, 'port', v.trim() !== '' && x >= 1024 && x <= 65535, 'Use a number from 1024 to 65535.')) port.onPick(x); else emit(); } }), inputNote(store.ui.portErr, 'port'), port.tag),
    h('div', null, h('p', { class: 'lbl' }, "If a node's Wi-Fi drops"), h('p', { class: 'note nomar' }, 'Its devices are kept for the time set in ',
      h('a', { class: 'link', href: '#/settings', onclick: () => { store.ui.settingsSec = 'rooms'; emit(); } }, 'Settings → Choosing a room → \u201cKeep a dropped controller for\u201d'))),
    h('div', null, h('p', { class: 'lbl' }, 'Warn when the round trip is over'), group({ label: 'Warn when the round trip is over', disabled: !set, value: n?.latency_warn_ms, onPick: (v) => P({ latency_warn_ms: v }), options: [[5, '5 ms'], [15, '15 ms'], [30, '30 ms']] }), h('p', { class: 'note' }, 'A node over it shows its round trip as slow, here and on Home.')),
    st.features?.quiet_wifi ? h('div', null, h('p', { class: 'lbl' }, 'Hold off Wi-Fi scans while playing'), group({ label: 'Hold off Wi-Fi scans while playing', disabled: !set, value: quietWifi.value, onPick: quietWifi.onPick, options: [[false, 'Off'], [true, 'On']] }), quietWifi.tag,
      h('p', { class: 'note' }, 'For a PC on Wi-Fi. Every few minutes it looks for a better access point, and input stutters for about ten seconds. On: it leaves that out while a controller, mouse or keyboard is used over the network, and goes back to normal after. It stays connected, but won’t change access points by itself meanwhile. Opening this PC’s list of Wi-Fi networks still scans.'),
      quietNote(st.wifi_quiet)) : null);

  return h('main', { class: 'main' }, head, h('div', { class: 'row grow' }, left, right));
}

// What holding off this PC's Wi-Fi scans is doing now (service: wifi_quiet.rs); nothing while it's off.
function quietNote(q) {
  const text = { waiting: 'This PC: ready. Nobody is playing over the network now.', holding: 'This PC: scans are held off now.', no_wifi: 'This PC isn’t on Wi-Fi, so there’s nothing to hold off.' }[q?.state];
  if (q?.state === 'failed') return notice('This PC couldn’t hold off its Wi-Fi scans: ' + (q.error || 'no reason given') + '.', 'warn');
  return text ? h('p', { class: 'note', role: 'status' }, text) : null;
}
