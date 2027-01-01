// Nodes → Wi-Fi: how each node reaches its server, the Wi-Fi they use, and how servers listen for them.
import { store, patchSettings, emit, isAdmin } from '../api.js';
import { h, mark, group, savedBadge, notice, note, folderNotice, num, signalText, WIFI_WEAK_DBM, numberField, realNodes, nodeLabel } from '../dom.js';
import { nodeIcon } from '../icons.js';
import { linkTo } from '../links.js';
import { savedWifi, changeNodes } from '../node-wifi.js';
import { rebalanceSection } from '../rebalance.js';
import { ON_OFF } from '../rooms.js';
import { scopePicker, scoped } from '../scope.js';
import { wifiInfo, offlineText, isSoftware, typicalMs, delayTitle } from '../wifi.js';

// How a server listens for nodes and the other servers. Per server where the cluster has a value for each (scope.js).
function netSettings(st, set) {
  const n = set?.network;
  const dis = !n;
  const S = (key) => scoped('network/' + key, n?.[key], (v) => patchSettings({ network: { [key]: v } }, 'network'));
  const wifiNodes = S('wifi_nodes'), discovery = S('discovery'), port = S('port'), quietWifi = S('quiet_wifi');
  return h('section', { class: 'panel c-br stackg', 'aria-labelledby': 'net-h' },
    h('div', { class: 'between' }, h('h2', { id: 'net-h', class: 'h2' }, 'How servers reach your nodes'), savedBadge(store, 'network')),
    scopePicker('network'),
    h('div', { class: 'cols' },
      h('div', { class: 'colc stackg' },
        h('div', null, h('p', { class: 'lbl' }, 'Allow nodes over Wi-Fi'), group({ label: 'Allow nodes over Wi-Fi', disabled: dis, value: wifiNodes.value, onPick: wifiNodes.onPick, options: ON_OFF }), wifiNodes.tag, note('Off by default. When off, no node can connect over the network. This PC still listens on the network while it is in a cluster, a join code is showing, or \u201cOpen this window from other PCs, phones and tablets\u201d is on.')),
        h('div', null, h('label', { for: 'port', class: 'lbl block' }, 'Port nodes and servers connect to'), numberField(store.ui.portErr, 'port', 1024, 65535, port.onPick, { id: 'port', value: port.value, label: 'Port nodes and servers connect to', width: 110, disabled: dis, redraw: emit }), port.tag),
        h('div', null, h('p', { class: 'lbl' }, 'Call a node slow over'), group({ label: 'Call a node slow over', disabled: dis, value: n?.latency_warn_ms, onPick: (v) => patchSettings({ network: { latency_warn_ms: v } }, 'network'), options: [[5, '5 ms'], [15, '15 ms'], [30, '30 ms']] }), note('Its round trip then shows as slow, here and on Home.'))),
      h('div', { class: 'colc stackg' },
        h('div', null, h('p', { class: 'lbl' }, 'Find nodes by'), group({ label: 'Find nodes by', disabled: dis, value: discovery.value, onPick: discovery.onPick, options: [['mdns', 'Automatically'], ['manual', 'Fixed addresses']] }), discovery.tag, note('Automatically: this PC sends a signed beacon on the network, so nodes on firmware 0.11.11 or later find it again if its address changes. A node only follows it while it can’t reach this PC. Fixed addresses: nodes keep the address they were given by USB.')),
        st.features?.quiet_wifi ? h('div', null, h('p', { class: 'lbl' }, 'Hold off Wi-Fi scans while playing'), group({ label: 'Hold off Wi-Fi scans while playing', disabled: dis, value: quietWifi.value, onPick: quietWifi.onPick, options: ON_OFF }), quietWifi.tag,
          note('For a PC on Wi-Fi. Every few minutes it looks for a better access point, and input stutters for about ten seconds. On: it leaves that out while a controller, mouse or keyboard is used over the network, and goes back to normal after. It stays connected, but won’t change access points by itself meanwhile. Opening this PC’s list of Wi-Fi networks still scans.'),
          quietNote(st.wifi_quiet)) : null)),
    note('If a node’s Wi-Fi drops, its devices are kept for the time set under ', linkTo('#/choosing', 'Choosing a node → “Keep a dropped controller for”', 'Wi-Fi'), '. Which subnets may connect is set under ', linkTo('#/access/who', 'Access → Who may connect', 'Wi-Fi'), '.'));
}

// What holding off this PC's Wi-Fi scans is doing now (service: wifi_quiet.rs); nothing while it's off.
function quietNote(q) {
  const text = { waiting: 'This PC: ready. Nobody is playing over the network now.', holding: 'This PC: scans are held off now.', no_wifi: 'This PC isn’t on Wi-Fi, so there’s nothing to hold off.' }[q?.state];
  if (q?.state === 'failed') return notice('This PC couldn’t hold off its Wi-Fi scans: ' + (q.error || 'no reason given') + '.', 'warn');
  return text ? h('p', { class: 'note', role: 'status' }, text) : null;
}

// One node: its server, what is between them, and the node with its delay.
function link(nd, slowOver) {
  const wifi = nd.link === 'wifi', on = nd.plugged_in, info = wifiInfo(nd);
  const weak = on && wifi && nd.wifi?.rssi != null && nd.wifi.rssi <= WIFI_WEAK_DBM;
  const between = !on ? offlineText(nd) : isSoftware(nd) ? 'Its own adapter' : !wifi ? 'USB cable' : [nd.wifi?.ssid || 'Wi-Fi', nd.wifi?.channel ? 'channel ' + nd.wifi.channel : null].filter(Boolean).join(', ');
  return [
    h('span', { class: 'pcbox wrapany' }, nd.held_by ? nd.held_by.name : 'This PC'),
    h('span', { class: 'wirecell' }, h('span', { class: 'wire ' + (!on ? 'off' : wifi ? 'wifi' : 'usb'), 'aria-hidden': 'true' }),
      h('span', { class: 'wirelbl' }, h('span', { class: 'block' }, between),
        on && wifi && nd.wifi?.rssi != null ? h('span', { class: 'block' + (weak ? ' warnv' : '') }, signalText(nd.wifi.rssi, WIFI_WEAK_DBM)) : null,
        info.kind === 'bad' || info.kind === 'busy' ? h('span', { class: 'block' + (info.kind === 'bad' ? ' bad' : '') }, info.text) : null)),
    h('a', { class: 'nodebox', href: '#/nodes/' + encodeURIComponent(nd.serial) }, mark(on ? 'nodeok' : 'nodeoff'), nodeIcon(nd.serial, 18),
      h('span', null, h('span', { class: 'block strong' }, nodeLabel(nd)),
        // Over the limit (network.latency_warn_ms): the service says so for each node.
        h('span', { class: 'block sm ' + (nd.latency_warning ? 'warnv' : 'muted'), title: nd.latency_warning ? 'Its round trip is over ' + slowOver + ' ms' : delayTitle(nd) },
          on ? num(typicalMs(nd), 'ms') + (nd.latency_warning ? ', slow' : ' delay') : 'offline'))),
  ];
}

export default function wifi({ chip }) {
  const st = { ...store.state, nodes: realNodes(store.state) }; // main computers' links are on the Servers tab
  const set = store.settings;
  const n = set?.network;

  const head = h('header', { class: 'panel head' }, h('h1', { class: 'h1' }, 'Wi-Fi'), chip(),
    h('span', { class: 'muted' }, 'Nodes can join Wi-Fi instead of a USB cable to this PC. They still need power from any USB charger.'));
  const map = h('section', { class: 'panel', 'aria-labelledby': 'map-h' },
    h('h2', { id: 'map-h', class: 'h2' }, store.state?.computers?.cluster?.in_cluster ? 'How each node reaches its server' : 'How each node reaches this PC'),
    folderNotice(store.state),
    n && !n.wifi_nodes ? h('div', { class: 'notice info', role: 'note' },
      h('span', null, 'Allowing nodes over Wi-Fi is off, so nodes connect by USB only.'),
      h('button', { type: 'button', class: 'act solid', onclick: () => patchSettings({ network: { wifi_nodes: true } }, 'network') }, 'Allow nodes over Wi-Fi')) : null,
    h('div', { class: 'links' }, st.nodes.map((nd) => link(nd, n?.latency_warn_ms ?? '—'))),
    h('p', { class: 'note' }, 'To move a node to Wi-Fi, open it here while it’s still plugged in by USB: the network’s name and password go over the cable. Unplugged, it connects over Wi-Fi.'));
  const own = st.node_wifi && !st.node_wifi.client ? h('section', { class: 'panel', 'aria-label': 'The Wi-Fi your nodes use' }, savedWifi(st), changeNodes(st)) : null;
  return h('main', { class: 'main' }, head, rebalanceSection(st), map, own, isAdmin() ? netSettings(st, set) : null);
}
