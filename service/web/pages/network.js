import { store, patchSettings, emit, addComputer, removeComputer, openJoinCode, cancelJoinCode } from '../api.js';
import { h, triIcon, mark, group, field, savedBadge, notice, folderNotice, num, dbm, realNodes } from '../dom.js';
import { wifiInfo, linkName } from '../wifi.js';

export default function network({ chip }) {
  const st = { ...store.state, nodes: realNodes(store.state) }; // main computers' links are in Computers below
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
    folderNotice(store.state),
    notice(live ? 'Each node shows how it reaches this PC. Turn on "Allow nodes over Wi-Fi" so a node can connect over Wi-Fi once you unplug it from USB.' : 'Proposed: the next piece of work. Everything on this page is shown for planning; its settings are disabled until nodes can join Wi-Fi.'),
    links, table, move);

  const right = h('section', { class: 'panel c-br col3 stackg', 'aria-labelledby': 'set-h' },
    h('div', { class: 'between' }, h('h2', { id: 'set-h', class: 'h2' }, 'Settings'), savedBadge(store, 'network', live ? 'All saved' : 'Not available yet')),
    h('div', null, h('p', { class: 'lbl' }, 'Allow nodes over Wi-Fi'), group({ label: 'Allow nodes over Wi-Fi', disabled: !set, value: n?.wifi_nodes, onPick: (v) => P({ wifi_nodes: v }), options: [[false, 'Off'], [true, 'On']] }), h('p', { class: 'note' }, 'Off by default. When off, nothing listens on the network, unless another Roamba computer uses this PC or a join code is showing.')),
    h('div', null, h('p', { class: 'lbl' }, 'Find nodes by'), group({ label: 'Find nodes by', disabled: dis, value: n?.discovery, onPick: (v) => P({ discovery: v }), options: [['mdns', 'Automatically'], ['manual', 'Fixed addresses']] }), h('p', { class: 'note' }, 'Automatically: this PC sends a signed beacon on the network, so nodes on firmware 0.11.11 or later find it again if its address changes. A node only follows it while it can\'t reach this PC. Fixed addresses: nodes keep the address they were given by USB.')),
    h('div', null, h('label', { for: 'port', class: 'lbl block' }, 'Port nodes and computers connect to'), field({ id: 'port', mono: true, type: 'number', min: 1024, max: 65535, value: n?.port, label: 'Port nodes and computers connect to', width: 110, disabled: dis, onCommit: (v) => { const x = Math.round(Number(v)); if (x >= 1024 && x <= 65535) P({ port: x }); } })),
    h('div', null, h('p', { class: 'lbl' }, "If a node's Wi-Fi drops"), h('p', { class: 'note nomar' }, 'Its devices are kept for the time set in ',
      h('a', { class: 'link', href: '#/settings', onclick: () => { store.ui.settingsSec = 'rooms'; emit(); } }, 'Settings → Choosing a room → \u201cKeep a dropped controller for\u201d'), '.')),
    h('div', null, h('p', { class: 'lbl' }, 'Warn when the round trip is over'), group({ label: 'Latency warning', disabled: !set, value: n?.latency_warn_ms, onPick: (v) => P({ latency_warn_ms: v }), options: [[5, '5 ms'], [15, '15 ms'], [30, '30 ms']] }), h('p', { class: 'note' }, 'A node over it shows its round trip as slow, here and on Home.')),
    h('div', null, h('p', { class: 'lbl' }, 'Open this window from other devices on the network'), group({ label: 'Open from the LAN', disabled: true, value: n?.lan_window, onPick: (v) => P({ lan_window: v }), options: [[false, 'Off'], [true, 'On, with sign-in']] }), h('p', { class: 'note' }, 'Not built yet: needs a sign-in for other devices. Only this PC can open the window.')));

  const comp = st.features?.computers && st.computers ? computers(st, set) : null;
  return h('main', { class: 'main' }, head, h('div', { class: 'row grow' }, left, right), comp);
}

// ---------- several Roamba computers (docs/multi-computer.md) ----------
const STATE = {
  connected: ['nodeok', 'Connected'],
  connecting: ['weak', 'Connecting…'],
  away: ['nodeoff', 'Away: its devices follow “When a computer is away”'],
  refused: ['nodeoff', 'Refused: it removed this PC. Remove it here, then join again'],
};
const ROLE = {
  alone: 'Only this PC. Add a computer to play some devices on another PC.',
  main: 'Main: nodes connect to this PC, and it plays some devices on the computers below.',
  joined: 'Joined: another Roamba computer plays some of its devices on this PC.',
  both: 'Main for the computers below, and joined to another.',
};
const mmss = (s) => Math.floor(s / 60) + ':' + String(s % 60).padStart(2, '0');

function computers(st, set) {
  const c = st.computers;
  const ui = store.ui;
  const comp = set?.computers;
  const joined = c.joined || [];
  const used = c.used_by || [];
  const join = c.join || {};
  const remove = (x, what) => {
    const key = 'computer:' + x.id;
    const err = store.saved[key]?.state === 'error' ? h('span', { class: 'bad sm' }, store.saved[key].msg) : null;
    if (ui.confirmComputer === x.id) {
      return h('div', { class: 'confirm', role: 'alertdialog', 'aria-label': 'Remove ' + x.name + '?' },
        h('span', null, h('b', null, 'Remove ' + x.name + '? '), what),
        h('button', { type: 'button', class: 'act danger', onclick: () => removeComputer(x.id) }, 'Remove'),
        h('button', { type: 'button', class: 'act', onclick: () => { ui.confirmComputer = null; emit(); } }, 'Keep'));
    }
    return h('span', { class: 'wrap gap8' }, err, h('button', { type: 'button', class: 'act danger', 'aria-label': 'Remove ' + x.name,
      disabled: store.saved[key]?.state === 'saving', onclick: () => { ui.confirmComputer = x.id; emit(); } }, 'Remove…'));
  };

  const list = joined.length ? h('div', { class: 'tablewrap' }, h('table', { class: 'tbl' },
    h('thead', null, h('tr', null, ['Computer', 'Address', 'State', 'Round trip', 'Devices', ''].map((t) => h('th', { scope: 'col' }, t)))),
    h('tbody', null, joined.map((x) => {
      const [m, text] = STATE[x.state] || STATE.connecting;
      return [h('tr', null,
        h('td', null, h('span', { class: 'inl' }, mark(m), h('span', { class: 'strong' }, x.name))),
        h('td', { class: 'mono' }, x.address),
        h('td', { class: x.state === 'connected' ? 'muted' : 'bad' }, text),
        h('td', { class: 'mono' }, x.state === 'connected' ? num(x.round_trip_ms, 'ms') : '—'),
        h('td', { class: 'mono' }, String(x.devices)),
        h('td', null, ui.confirmComputer === x.id ? null : remove(x))),
      ui.confirmComputer === x.id ? h('tr', null, h('td', { colspan: 6 }, remove(x, 'Its key is deleted on this PC, and the devices that play there follow the default again.'))) : null];
    })))) : h('p', { class: 'sm muted' }, 'No other computers yet.');

  const added = ui.computer;
  const add = h('div', { class: 'raisedbox' },
    h('h3', { class: 'h3' }, 'Add a computer'),
    h('p', { class: 'sm muted' }, 'On the other PC, open Roamba, then Network → “Let another Roamba computer use this PC”. Type the code and address it shows. The code works once, for 10 minutes.'),
    h('form', { class: 'wrap gap12 endalign', onsubmit: (e) => {
      e.preventDefault();
      const code = document.getElementById('jc');
      const address = document.getElementById('ja');
      if (!code.value.trim() || !address.value.trim()) return;
      addComputer(code.value.trim(), address.value.trim()).then((ok) => { if (ok) { code.value = ''; address.value = ''; } });
    } },
    h('div', null, h('label', { for: 'jc', class: 'lbl block' }, 'Join code'),
      h('input', { id: 'jc', class: 'fld mono', 'data-keep': '', autocomplete: 'off', spellcheck: 'false', placeholder: 'XXXX-XXXX-XXXX-XXXX-XXXX', maxlength: 32, style: { width: '260px', maxWidth: '100%' } })),
    h('div', null, h('label', { for: 'ja', class: 'lbl block' }, 'Its address'),
      h('input', { id: 'ja', class: 'fld mono', 'data-keep': '', autocomplete: 'off', placeholder: '192.168.1.23', maxlength: 64, style: { width: '170px', maxWidth: '100%' } })),
    h('button', { type: 'submit', class: 'pri', disabled: added?.state === 'adding' }, added?.state === 'adding' ? 'Adding…' : 'Add')),
    added?.state === 'error' ? h('p', { class: 'bad sm', role: 'alert' }, added.msg) : null,
    added?.state === 'added' && Date.now() - added.at < 10000 ? h('p', { class: 'sm', role: 'status' }, 'Added ' + added.name + '. Pick the devices that play there on the Devices page.') : null);

  const pick = h('div', { class: 'wrap gap12' },
    h('div', null, h('label', { for: 'cdef', class: 'lbl block' }, 'Devices play on'),
      h('select', { id: 'cdef', class: 'fld', disabled: !comp, onchange: (e) => patchSettings({ computers: { default: e.target.value } }, 'computers') },
        h('option', { value: 'this', selected: comp?.default === 'this' }, 'This PC (' + c.this.name + ')'),
        joined.map((x) => h('option', { value: x.id, selected: comp?.default === x.id }, x.name))),
      h('p', { class: 'note' }, 'Unless a device picks its own on the Devices page. Changes apply at once.')),
    h('div', null, h('p', { class: 'lbl' }, 'When a computer is away'),
      group({ label: 'When a computer is away', disabled: !comp, value: comp?.when_away, onPick: (v) => patchSettings({ computers: { when_away: v } }, 'computers'),
        options: [['fallback', 'Play here'], ['wait', 'Wait for it']] }),
      h('p', { class: 'note' }, 'Away: its link has been down longer than “Keep a dropped controller for”. Play here: its devices play on this PC until it’s back. Wait: they stay connected but play nowhere.')));

  // The joined side: a code to type on main, shown once and held only in this page's memory.
  const code = ui.joinCode && join.open_s ? ui.joinCode : null;
  if (ui.joinCode && !join.open_s) ui.joinCode = null; // used or expired
  const port = join.port && join.port !== 47130 ? ':' + join.port : '';
  const offer = h('div', { class: 'raisedbox' },
    h('h3', { class: 'h3' }, 'Let another Roamba computer use this PC'),
    join.locked_s ? notice('Too many wrong codes were typed: joining is locked for ' + Math.ceil(join.locked_s / 60) + ' more minute' + (join.locked_s > 60 ? 's' : '') + '.', 'warn')
      : code ? h('div', { class: 'stack6' },
        h('p', { class: 'sm' }, 'On the main PC, open Roamba, then Network → Add a computer, and type:'),
        h('div', { class: 'wrap gap12 endalign' },
          h('div', null, h('span', { class: 'lbl block' }, 'Join code'), h('span', { class: 'mono strong joincode' }, code.code)),
          h('div', null, h('span', { class: 'lbl block' }, 'Address'), h('span', { class: 'mono strong' }, (code.address || join.address || 'this PC’s address') + port))),
        h('p', { class: 'sm muted', role: 'timer' }, 'Works once. Expires in ' + mmss(join.open_s) + '.'),
        h('button', { type: 'button', class: 'act self', onclick: () => cancelJoinCode() }, 'Cancel code'))
        : h('div', { class: 'stack6' },
          h('p', { class: 'sm muted' }, 'Shows a code to type on the main PC. The main PC then sends this one the devices you pick for it, as if it were a node.'),
          h('button', { type: 'button', class: 'pri self', onclick: () => openJoinCode() }, 'Show a join code')),
    ui.joinError ? h('p', { class: 'bad sm', role: 'alert' }, ui.joinError) : null,
    used.length ? h('div', { class: 'stack6' }, used.map((x) => h('div', { class: 'between wrap gap8' },
      h('span', { class: 'inl' }, mark(x.connected ? 'nodeok' : 'nodeoff'), 'Used by ', h('b', null, x.name), h('span', { class: 'muted' }, x.connected ? ' · connected' : ' · not connected')),
      remove(x, 'It can no longer use this PC; its key is deleted here.')))) : null);

  return h('section', { class: 'panel c-br', 'aria-labelledby': 'pc-h' },
    h('div', { class: 'between wrap gap12' },
      h('h2', { id: 'pc-h', class: 'h2' }, 'Roamba computers'),
      savedBadge(store, 'computers', 'All saved')),
    h('p', { class: 'sm' }, h('b', null, 'This PC: ' + c.this.name + '. '), ROLE[c.this.role] || ''),
    list,
    joined.length ? pick : null,
    add,
    offer);
}
