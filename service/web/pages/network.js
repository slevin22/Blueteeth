import { store, patchSettings, emit, addComputer, removeComputer, openJoinCode, cancelJoinCode, LAN, ONLY_HERE, signOut, openLanCode, cancelLanCode, removeLanSession, lanQrImage } from '../api.js';
import { h, mark, group, field, badInput, inputNote, savedBadge, notice, folderNotice, num, dbm, realNodes } from '../dom.js';
import { wifiInfo, linkName, offlineText } from '../wifi.js';

export default function network({ chip }) {
  const st = { ...store.state, nodes: realNodes(store.state) }; // main computers' links are in Computers below
  const set = store.settings;
  const n = set?.network;
  const dis = !set;
  const P = (o) => patchSettings({ network: o }, 'network');

  const head = h('header', { class: 'panel head' }, h('h1', { class: 'h1' }, 'Network'), chip(),
    h('span', { class: 'muted' }, 'Nodes can join Wi-Fi instead of a USB cable to this PC. They still need power from any USB charger.'));

  const wifiOn = (nd) => nd.link === 'wifi';
  // Over the latency warning (network.latency_warn_ms): the service says so for each node.
  const rt = (nd) => h('span', { class: nd.latency_warning ? 'warnv' : null, title: nd.latency_warning ? 'Over the latency warning (' + (n?.latency_warn_ms ?? '—') + ' ms)' : null },
    num(nd.round_trip_ms, 'ms'), nd.latency_warning ? ', slow' : '');
  const links = h('div', { class: 'links' }, st.nodes.map((nd) => [
    h('span', { class: 'pcbox' }, 'This PC'),
    h('span', { class: 'wirecell' }, h('span', { class: 'wire ' + (!nd.plugged_in ? 'off' : wifiOn(nd) ? 'wifi' : 'usb'), 'aria-hidden': 'true' }),
      h('span', { class: 'wirelbl' }, !nd.plugged_in ? offlineText(nd) : wifiOn(nd) ? 'Wi-Fi' + (nd.wifi && nd.wifi.rssi != null ? ' · ' + dbm(nd.wifi.rssi) : '') : 'USB cable')),
    h('span', { class: 'nodebox' }, mark(nd.plugged_in ? 'nodeok' : 'nodeoff'), h('span', null, h('span', { class: 'block strong' }, nd.name || '…' + nd.serial.slice(-4)), h('span', { class: 'block mono sm muted' }, nd.plugged_in ? [rt(nd), ' round trip'] : 'offline'))),
  ]));

  const table = h('div', { class: 'tablewrap' }, h('table', { class: 'tbl' },
    h('thead', null, h('tr', null, ['Node', 'By', 'Wi-Fi network', 'Wi-Fi state', 'Wi-Fi signal', 'Round trip'].map((t) => h('th', { scope: 'col' }, t)))),
    h('tbody', null, st.nodes.map((nd) => {
      const info = wifiInfo(nd);
      return h('tr', null, h('td', null, nd.name || '…' + nd.serial.slice(-4)), h('td', null, linkName(nd)),
        h('td', { class: nd.wifi && nd.wifi.ssid ? '' : 'muted' }, nd.wifi && nd.wifi.ssid ? nd.wifi.ssid : '—'),
        h('td', { class: info.kind === 'bad' ? 'bad' : 'muted' }, info.short),
        h('td', { class: nd.wifi && nd.wifi.rssi != null ? 'mono' : 'muted' }, nd.wifi && nd.wifi.rssi != null ? dbm(nd.wifi.rssi) : '—'),
        h('td', { class: nd.plugged_in ? 'mono' : 'muted' }, nd.plugged_in ? rt(nd) : offlineText(nd)));
    }))));

  // Every Blueteeth service with this window sets up Wi-Fi from the Nodes page (features.wifi_setup).
  const move = h('div', { class: 'raisedbox' },
    h('h3', { class: 'h3' }, 'Move a node to Wi-Fi'),
    h('p', { class: 'sm muted' }, 'Do this while it\'s still plugged in by USB: the network name and password go over the cable to the node.'),
    h('a', { class: 'pri self', href: '#/nodes' }, 'Set up on the Nodes page'));

  const left = h('section', { class: 'panel c-tl grow2', 'aria-labelledby': 'map-h' },
    h('h2', { id: 'map-h', class: 'h2 indent' }, 'How each node reaches this PC'),
    folderNotice(store.state),
    notice(n?.wifi_nodes ? 'Each node shows how it reaches this PC. A node set up for Wi-Fi connects over it once you unplug it from USB.'
      : 'Each node shows how it reaches this PC. Turn on "Allow nodes over Wi-Fi" so a node can connect over Wi-Fi once you unplug it from USB.', 'info'),
    links, table, move);

  const right = h('section', { class: 'panel c-br col3 stackg', 'aria-labelledby': 'set-h' },
    h('div', { class: 'between' }, h('h2', { id: 'set-h', class: 'h2' }, 'Network settings'), savedBadge(store, 'network')),
    h('div', null, h('p', { class: 'lbl' }, 'Allow nodes over Wi-Fi'), group({ label: 'Allow nodes over Wi-Fi', disabled: !set, value: n?.wifi_nodes, onPick: (v) => P({ wifi_nodes: v }), options: [[false, 'Off'], [true, 'On']] }), h('p', { class: 'note' }, 'Off by default. When off, no node can connect over the network. This PC still listens on the network while another Blueteeth computer uses it, a join code is showing, or \u201cOpen this window from phones and tablets\u201d is on.')),
    h('div', null, h('p', { class: 'lbl' }, 'Find nodes by'), group({ label: 'Find nodes by', disabled: dis, value: n?.discovery, onPick: (v) => P({ discovery: v }), options: [['mdns', 'Automatically'], ['manual', 'Fixed addresses']] }), h('p', { class: 'note' }, 'Automatically: this PC sends a signed beacon on the network, so nodes on firmware 0.11.11 or later find it again if its address changes. A node only follows it while it can\'t reach this PC. Fixed addresses: nodes keep the address they were given by USB.')),
    h('div', null, h('label', { for: 'port', class: 'lbl block' }, 'Port nodes and computers connect to'), field({ id: 'port', mono: true, type: 'number', min: 1024, max: 65535, value: n?.port, label: 'Port nodes and computers connect to', width: 110, disabled: dis, onCommit: (v) => { const x = Math.round(Number(v)); if (!badInput(store.ui.portErr, 'port', v.trim() !== '' && x >= 1024 && x <= 65535, 'Use a number from 1024 to 65535.')) P({ port: x }); else emit(); } }), inputNote(store.ui.portErr, 'port')),
    h('div', null, h('p', { class: 'lbl' }, "If a node's Wi-Fi drops"), h('p', { class: 'note nomar' }, 'Its devices are kept for the time set in ',
      h('a', { class: 'link', href: '#/settings', onclick: () => { store.ui.settingsSec = 'rooms'; emit(); } }, 'Settings → Choosing a room → \u201cKeep a dropped controller for\u201d'))),
    h('div', null, h('p', { class: 'lbl' }, 'Warn when the round trip is over'), group({ label: 'Warn when the round trip is over', disabled: !set, value: n?.latency_warn_ms, onPick: (v) => P({ latency_warn_ms: v }), options: [[5, '5 ms'], [15, '15 ms'], [30, '30 ms']] }), h('p', { class: 'note' }, 'A node over it shows its round trip as slow, here and on Home.')),
    h('div', null, h('p', { class: 'lbl' }, 'Open this window from phones and tablets'), group({ label: 'Open this window from phones and tablets', disabled: !set, value: n?.lan_window, onPick: (v) => P({ lan_window: v }), options: [[false, 'Off'], [true, 'On, with sign-in']] }),
      h('p', { class: 'note' }, 'Off by default. On: phones and tablets on your network can open Blueteeth at the address below, over HTTPS, after typing a code this PC shows. Pairings files, reset, flashing boards and adding computers stay on this PC.')));

  const comp = st.features?.computers && st.computers ? computers(st, set) : null;
  return h('main', { class: 'main' }, head, h('div', { class: 'row grow' }, left, right), lanPanel(st), comp);
}

// ---------- other devices on the network (docs/lan-window.md) ----------
const mmssL = (s) => Math.floor(s / 60) + ':' + String(s % 60).padStart(2, '0');
const when = (iso) => { const d = new Date(iso); return isNaN(d) ? '—' : d.toLocaleString([], { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' }); };

// Copies an address for pasting into a message to the phone. Without clipboard access (an unfocused window,
// say) it tries the older copy command, and failing that selects the address so Ctrl+C copies it.
const copied = {};
function copyOld(text) {
  const t = document.createElement('textarea');
  t.value = text;
  t.setAttribute('readonly', '');
  t.className = 'sr';
  document.body.appendChild(t);
  t.select();
  let ok = false;
  try { ok = document.execCommand('copy'); } catch (e) { ok = false; }
  t.remove();
  return ok;
}
function copyButton(text, id) {
  const st = copied[text];
  const done = (v) => {
    copied[text] = v;
    emit();
    if (v === 'sel') requestAnimationFrame(() => requestAnimationFrame(() => { const el = document.getElementById(id); if (el) window.getSelection().selectAllChildren(el); }));
    setTimeout(() => { if (copied[text] === v) { copied[text] = null; emit(); } }, 4000);
  };
  const fallback = () => done(copyOld(text) ? 'ok' : 'sel');
  return h('span', { class: 'wrap gap8' },
    h('button', { type: 'button', class: 'act', 'data-view': '', 'aria-label': 'Copy ' + text, onclick: () => {
      if (navigator.clipboard && window.isSecureContext) navigator.clipboard.writeText(text).then(() => done('ok'), fallback);
      else fallback();
    } }, 'Copy'),
    st ? h('span', { class: 'sm ' + (st === 'ok' ? 'okline' : 'muted'), role: 'status' }, st === 'ok' ? 'Copied' : 'Selected: press Ctrl+C to copy it') : null);
}

function lanPanel(st) {
  const l = st.lan;
  if (!l || (!l.on && !l.running && LAN)) return null;
  const ui = store.ui;
  const title = h('h2', { id: 'lan-h', class: 'h2' }, 'Phone access');
  if (!l.on) {
    return h('section', { class: 'panel c-br', 'aria-labelledby': 'lan-h' }, title,
      h('p', { class: 'sm muted' }, 'Turn on \u201cOpen this window from phones and tablets\u201d in this page\u2019s Settings to use Blueteeth from a phone or tablet on your network.'));
  }
  const where = l.running
    ? h('div', { class: 'stack6' },
      h('p', { class: 'sm' }, 'On a phone or tablet on the same network, open:'),
      h('div', { class: 'stack6' }, (l.urls || []).map((u, i) => {
        const qr = l.here === 'pc' ? lanQrImage(u) : null;
        return h('div', { class: 'urlrow' },
          h('span', { class: 'mono strong wrapany', id: 'lanurl-' + i }, u), copyButton(u, 'lanurl-' + i),
          qr ? h('img', { src: qr, width: 120, height: 120, alt: 'QR code for ' + u + ': point the phone\u2019s camera at it to open this address', style: { background: '#fff', borderRadius: '4px', flex: 'none' } }) : null);
      })),
      h('p', { class: 'note' }, 'The first time, the browser warns that the connection isn\u2019t private: the certificate is made by this PC, not by a company browsers know. Check that the fingerprint the warning page shows (under the certificate\u2019s details) is the one below, then choose to go on. It asks again only if this PC\u2019s address changes.'),
      h('div', null, h('span', { class: 'lbl block' }, 'Certificate fingerprint (SHA-256)'), h('span', { class: 'mono sm wrapany' }, l.fingerprint || '—')))
    : notice(l.error ? 'Can\u2019t open to phones and tablets: ' + l.error : 'Starting\u2026', l.error ? 'warn' : 'info');

  if (l.here === 'lan') {
    return h('section', { class: 'panel c-br', 'aria-labelledby': 'lan-h' }, title,
      h('p', { class: 'sm' }, 'This phone or tablet is signed in. Signing others in, and seeing which are, is ' + ONLY_HERE.toLowerCase() + '.'),
      h('button', { type: 'button', class: 'act self', onclick: () => signOut() }, 'Sign out this device'));
  }

  const code = ui.lanCode && l.code_open_s ? ui.lanCode : null;
  if (ui.lanCode && !l.code_open_s) ui.lanCode = null; // used, expired or void
  const paused = l.paused_s ? Math.ceil(l.paused_s / 60) : 0;
  const signin = h('div', { class: 'raisedbox' },
    h('h3', { class: 'h3' }, 'Sign in a phone or tablet'),
    paused ? notice('Too many wrong codes were typed on the network, so signing in is paused. New codes can be shown again in ' + paused + ' minute' + (paused === 1 ? '' : 's') + '.', 'warn')
    : code ? h('div', { class: 'stack6' },
      h('p', { class: 'sm' }, 'On the phone or tablet, open the address above and type:'),
      h('span', { class: 'mono strong joincode' }, code.code),
      h('p', { class: 'sm muted', role: 'timer' }, 'Works once. Expires in ' + mmssL(l.code_open_s) + '. Five wrong tries and it stops working.'),
      h('button', { type: 'button', class: 'act self', onclick: () => cancelLanCode() }, 'Cancel code'))
      : h('div', { class: 'stack6' },
        h('p', { class: 'sm muted' }, 'Shows a 6-digit code for 2 minutes. Typing it on the other device signs that browser in for 30 days.'),
        h('button', { type: 'button', class: 'pri self', disabled: !l.running, onclick: () => openLanCode() }, 'Show a sign-in code')),
    ui.lanError ? h('p', { class: 'bad sm', role: 'alert' }, ui.lanError) : null);

  const sessions = l.sessions || [];
  const remove = (x) => {
    const key = 'lan:' + x.id;
    const err = store.saved[key]?.state === 'error' ? h('span', { class: 'bad sm' }, store.saved[key].msg) : null;
    if (ui.confirmLan === x.id) {
      return h('div', { class: 'confirm', role: 'alertdialog', 'aria-label': 'Remove ' + x.agent + '?' },
        h('span', null, h('b', null, 'Remove ' + x.agent + '? '), 'It is signed out at once and needs a new code to come back.'),
        h('button', { type: 'button', class: 'act danger', onclick: () => removeLanSession(x.id) }, 'Remove'),
        h('button', { type: 'button', class: 'act', onclick: () => { ui.confirmLan = null; emit(); } }, 'Keep'));
    }
    return h('span', { class: 'wrap gap8' }, err, h('button', { type: 'button', class: 'act danger', 'aria-label': 'Remove ' + x.agent + ' at ' + x.ip,
      disabled: store.saved[key]?.state === 'saving', onclick: () => { ui.confirmLan = x.id; emit(); } }, 'Remove\u2026'));
  };
  const list = sessions.length ? h('div', { class: 'tablewrap' }, h('table', { class: 'tbl' },
    h('thead', null, h('tr', null, ['Device', 'Address', 'Signed in', 'Last seen', ''].map((t) => h('th', { scope: 'col' }, t)))),
    h('tbody', null, sessions.map((x) => h('tr', null,
      h('td', { class: 'strong' }, x.agent),
      h('td', { class: 'mono' }, x.ip),
      h('td', { class: 'muted' }, when(x.signed_in)),
      h('td', { class: 'muted' }, when(x.last_seen)),
      h('td', null, remove(x)))))))
    : h('p', { class: 'sm muted' }, 'No devices are signed in.');

  return h('section', { class: 'panel c-br', 'aria-labelledby': 'lan-h' },
    h('div', { class: 'between wrap gap12' }, title, savedBadge(store, 'lan')),
    where,
    l.running ? signin : null,
    h('h3', { class: 'h3 topgap12' }, 'Signed-in phones and tablets'),
    list);
}

// ---------- several Blueteeth computers (docs/multi-computer.md) ----------
const STATE = {
  connected: ['nodeok', 'Connected'],
  connecting: ['weak', 'Connecting…'],
  away: ['nodeoff', 'Offline: its devices follow “When a computer is offline”'],
  refused: ['nodeoff', 'Refused: it removed this PC. Remove it here, then join again'],
};
const ROLE = {
  alone: 'Only this PC. Add a computer to play some devices on another computer.',
  main: 'Main: nodes connect to this PC, and it plays some devices on the computers below.',
  joined: 'Joined: another Blueteeth computer plays some of its devices on this PC.',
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
      disabled: LAN || store.saved[key]?.state === 'saving', title: LAN ? ONLY_HERE : null, onclick: () => { ui.confirmComputer = x.id; emit(); } }, 'Remove…'));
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
    h('p', { class: 'sm muted' }, 'On the other PC, open Blueteeth, then Network → “Let another Blueteeth computer use this PC”. Type the code and address it shows. The code works once, for 10 minutes.'),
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
    h('button', { type: 'submit', class: 'pri', disabled: LAN || added?.state === 'adding' }, added?.state === 'adding' ? 'Adding…' : 'Add')),
    LAN ? h('p', { class: 'note' }, ONLY_HERE + ': adding or removing a computer, and join codes.') : null,
    added?.state === 'error' ? h('p', { class: 'bad sm', role: 'alert' }, added.msg) : null,
    added?.state === 'added' && Date.now() - added.at < 10000 ? h('p', { class: 'sm', role: 'status' }, 'Added ' + added.name + '. Pick the devices that play there on the Devices page.') : null);

  const pick = h('div', { class: 'wrap gap12' },
    h('div', null, h('label', { for: 'cdef', class: 'lbl block' }, 'Devices play on'),
      h('select', { id: 'cdef', class: 'fld', disabled: !comp, onchange: (e) => patchSettings({ computers: { default: e.target.value } }, 'computers') },
        h('option', { value: 'this', selected: comp?.default === 'this' }, 'This PC (' + c.this.name + ')'),
        joined.map((x) => h('option', { value: x.id, selected: comp?.default === x.id }, x.name))),
      h('p', { class: 'note' }, 'Unless a device picks its own on the Devices page. Changes apply at once.')),
    h('div', null, h('p', { class: 'lbl' }, 'When a computer is offline'),
      group({ label: 'When a computer is offline', disabled: !comp, value: comp?.when_away, onPick: (v) => patchSettings({ computers: { when_away: v } }, 'computers'),
        options: [['fallback', 'Play here'], ['wait', 'Wait for it']] }),
      h('p', { class: 'note' }, 'Offline: its link has been down longer than “Keep a dropped controller for”. Play here: its devices play on this PC until it’s back. Wait: they stay connected but play nowhere.')));

  // The joined side: a code to type on main, shown once and held only in this page's memory.
  const code = ui.joinCode && join.open_s ? ui.joinCode : null;
  if (ui.joinCode && !join.open_s) ui.joinCode = null; // used or expired
  const port = join.port && join.port !== 47130 ? ':' + join.port : '';
  const offer = h('div', { class: 'raisedbox' },
    h('h3', { class: 'h3' }, 'Let another Blueteeth computer use this PC'),
    join.locked_s ? notice('Too many wrong codes were typed: joining is locked for ' + Math.ceil(join.locked_s / 60) + ' more minute' + (join.locked_s > 60 ? 's' : '') + '.', 'warn')
      : code ? h('div', { class: 'stack6' },
        h('p', { class: 'sm' }, 'On the main computer, open Blueteeth, then Network → Add a computer, and type:'),
        h('div', { class: 'wrap gap12 endalign' },
          h('div', null, h('span', { class: 'lbl block' }, 'Join code'), h('span', { class: 'mono strong joincode' }, code.code)),
          h('div', null, h('span', { class: 'lbl block' }, 'Address'), h('span', { class: 'mono strong' }, (code.address || join.address || 'this PC’s address') + port))),
        h('p', { class: 'sm muted', role: 'timer' }, 'Works once. Expires in ' + mmss(join.open_s) + '.'),
        h('button', { type: 'button', class: 'act self', onclick: () => cancelJoinCode() }, 'Cancel code'))
        : h('div', { class: 'stack6' },
          h('p', { class: 'sm muted' }, 'Shows a code to type on the main computer. The main computer then sends this one the devices you pick for it, as if it were a node.'),
          h('button', { type: 'button', class: 'pri self', disabled: LAN, title: LAN ? ONLY_HERE : null, onclick: () => openJoinCode() }, 'Show a join code'),
          LAN ? h('p', { class: 'note' }, ONLY_HERE + '.') : null),
    ui.joinError ? h('p', { class: 'bad sm', role: 'alert' }, ui.joinError) : null,
    used.length ? h('div', { class: 'stack6' }, used.map((x) => h('div', { class: 'between wrap gap8' },
      h('span', { class: 'inl' }, mark(x.connected ? 'nodeok' : 'nodeoff'), 'Used by ', h('b', null, x.name), h('span', { class: 'muted' }, x.connected ? ' · connected' : ' · not connected')),
      remove(x, 'It can no longer use this PC; its key is deleted here.')))) : null);

  return h('section', { class: 'panel c-br', 'aria-labelledby': 'pc-h' },
    h('div', { class: 'between wrap gap12' },
      h('h2', { id: 'pc-h', class: 'h2' }, 'Blueteeth computers'),
      savedBadge(store, 'computers')),
    h('p', { class: 'sm' }, h('b', null, 'This PC: ' + c.this.name + '. '), ROLE[c.this.role] || ''),
    list,
    joined.length ? pick : null,
    add,
    offer);
}
