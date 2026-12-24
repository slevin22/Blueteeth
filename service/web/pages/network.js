import { store, patchSettings, emit, addComputer, removeComputer, openJoinCode, cancelJoinCode, pauseServer, setServerPlays, bringBack, leaveCluster, lostServer, newKeys, setServerAddress, setServerName, LAN, ONLY_HERE, openLanCode, cancelLanCode, removeLanSession, lanQrImage } from '../api.js';
import { scopePicker, scoped } from '../scope.js';
import { h, mark, group, field, badInput, inputNote, savedBadge, notice, folderNotice, num, dbm, realNodes } from '../dom.js';
import { wifiInfo, linkName, offlineText, typicalMs } from '../wifi.js';

export default function network({ chip }) {
  const st = { ...store.state, nodes: realNodes(store.state) }; // main computers' links are in Computers below
  const set = store.settings;
  const n = set?.network;
  const dis = !set;
  const P = (o) => patchSettings({ network: o }, 'network');
  // Per-server settings follow "Change settings for" (scope.js): { value, onPick, tag }.
  const S = (key) => scoped('network/' + key, n?.[key], (v) => P({ [key]: v }));
  const wifiNodes = S('wifi_nodes'), discovery = S('discovery'), port = S('port'), lanWindow = S('lan_window'), quietWifi = S('quiet_wifi');

  const head = h('header', { class: 'panel head' }, h('h1', { class: 'h1' }, 'Network'), chip(),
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
    h('div', { class: 'between' }, h('h2', { id: 'set-h', class: 'h2' }, 'Network settings'), savedBadge(store, 'network')),
    scopePicker('network'),
    h('div', null, h('p', { class: 'lbl' }, 'Allow nodes over Wi-Fi'), group({ label: 'Allow nodes over Wi-Fi', disabled: !set, value: wifiNodes.value, onPick: wifiNodes.onPick, options: [[false, 'Off'], [true, 'On']] }), wifiNodes.tag, h('p', { class: 'note' }, 'Off by default. When off, no node can connect over the network. This PC still listens on the network while it is in a cluster, a join code is showing, or \u201cOpen this window from phones and tablets\u201d is on.')),
    h('div', null, h('p', { class: 'lbl' }, 'Find nodes by'), group({ label: 'Find nodes by', disabled: dis, value: discovery.value, onPick: discovery.onPick, options: [['mdns', 'Automatically'], ['manual', 'Fixed addresses']] }), discovery.tag, h('p', { class: 'note' }, 'Automatically: this PC sends a signed beacon on the network, so nodes on firmware 0.11.11 or later find it again if its address changes. A node only follows it while it can\'t reach this PC. Fixed addresses: nodes keep the address they were given by USB.')),
    h('div', null, h('label', { for: 'port', class: 'lbl block' }, 'Port nodes and servers connect to'), field({ id: 'port', mono: true, type: 'number', min: 1024, max: 65535, value: port.value, label: 'Port nodes and servers connect to', width: 110, disabled: dis, onCommit: (v) => { const x = Math.round(Number(v)); if (!badInput(store.ui.portErr, 'port', v.trim() !== '' && x >= 1024 && x <= 65535, 'Use a number from 1024 to 65535.')) port.onPick(x); else emit(); } }), inputNote(store.ui.portErr, 'port'), port.tag),
    h('div', null, h('p', { class: 'lbl' }, "If a node's Wi-Fi drops"), h('p', { class: 'note nomar' }, 'Its devices are kept for the time set in ',
      h('a', { class: 'link', href: '#/settings', onclick: () => { store.ui.settingsSec = 'rooms'; emit(); } }, 'Settings → Choosing a room → \u201cKeep a dropped controller for\u201d'))),
    h('div', null, h('p', { class: 'lbl' }, 'Warn when the round trip is over'), group({ label: 'Warn when the round trip is over', disabled: !set, value: n?.latency_warn_ms, onPick: (v) => P({ latency_warn_ms: v }), options: [[5, '5 ms'], [15, '15 ms'], [30, '30 ms']] }), h('p', { class: 'note' }, 'A node over it shows its round trip as slow, here and on Home.')),
    st.features?.quiet_wifi ? h('div', null, h('p', { class: 'lbl' }, 'Hold off Wi-Fi scans while playing'), group({ label: 'Hold off Wi-Fi scans while playing', disabled: !set, value: quietWifi.value, onPick: quietWifi.onPick, options: [[false, 'Off'], [true, 'On']] }), quietWifi.tag,
      h('p', { class: 'note' }, 'For a PC on Wi-Fi. Every few minutes it looks for a better access point, and input stutters for about ten seconds. On: it leaves that out while a controller, mouse or keyboard is used over the network, and goes back to normal after. It stays connected, but won’t change access points by itself meanwhile. Opening this PC’s list of Wi-Fi networks still scans.'),
      quietNote(st.wifi_quiet)) : null,
    h('div', null, h('p', { class: 'lbl' }, 'Open this window from phones and tablets'), group({ label: 'Open this window from phones and tablets', disabled: !set, value: lanWindow.value, onPick: lanWindow.onPick, options: [[false, 'Off'], [true, 'On, with sign-in']] }), lanWindow.tag,
      h('p', { class: 'note' }, 'Off by default. On: phones and tablets on your network can open Blueteeth at the address below, over HTTPS, after typing a code this PC shows. Pairings files, reset, flashing boards, and adding, joining or removing servers stay on this PC.')));

  const comp = st.features?.computers && st.computers ? computers(st, set) : null;
  return h('main', { class: 'main' }, head, comp, h('div', { class: 'row grow' }, left, right), lanPanel(st));
}

// What holding off this PC's Wi-Fi scans is doing now (service: wifi_quiet.rs); nothing while it's off.
function quietNote(q) {
  const text = { waiting: 'This PC: ready. Nobody is playing over the network now.', holding: 'This PC: scans are held off now.', no_wifi: 'This PC isn’t on Wi-Fi, so there’s nothing to hold off.' }[q?.state];
  if (q?.state === 'failed') return notice('This PC couldn’t hold off its Wi-Fi scans: ' + (q.error || 'no reason given') + '.', 'warn');
  return text ? h('p', { class: 'note', role: 'status' }, text) : null;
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
      h('p', { class: 'sm' }, 'On a phone, tablet or computer on the same network, open this in a browser:'),
      h('div', { class: 'stack6' }, (l.urls || []).map((u, i) => {
        const qr = lanQrImage(u);
        return h('div', { class: 'urlrow' },
          h('span', { class: 'mono strong wrapany', id: 'lanurl-' + i }, u), copyButton(u, 'lanurl-' + i),
          qr ? h('img', { src: qr, width: 120, height: 120, alt: 'QR code for ' + u + ': point the phone\u2019s camera at it to open this address', style: { background: '#fff', borderRadius: '4px', flex: 'none' } }) : null);
      })),
      h('p', { class: 'note' }, 'The first time, the browser warns that the connection isn\u2019t private: the certificate is made by this PC, not by a company browsers know. Check that the fingerprint the warning page shows (under the certificate\u2019s details) is the one below, then choose to go on. It asks again only if this PC\u2019s address changes.'),
      h('div', null, h('span', { class: 'lbl block' }, 'Certificate fingerprint (SHA-256)'), h('span', { class: 'mono sm wrapany' }, l.fingerprint || '—')))
    : notice(l.error ? 'Can\u2019t open to phones and tablets: ' + l.error : 'Starting\u2026', l.error ? 'warn' : 'info');

  // Another device's browser: an admin's shows codes and the signed-in devices as this PC's window does.
  const away = l.here === 'lan';
  if (away && !l.sessions) {
    return h('section', { class: 'panel c-br', 'aria-labelledby': 'lan-h' }, title,
      h('p', { class: 'sm' }, 'This browser is signed in. Only an admin can sign others in and see which are.'));
  }

  const code = ui.lanCode && l.code_open_s ? ui.lanCode : null;
  if (ui.lanCode && !l.code_open_s) ui.lanCode = null; // used, expired or void
  const paused = l.paused_s ? Math.ceil(l.paused_s / 60) : 0;
  const cluster = !!store.state?.computers?.cluster?.in_cluster;
  const signin = h('div', { class: 'raisedbox' },
    h('h3', { class: 'h3' }, 'Sign in another device'),
    paused ? notice('Too many wrong codes were typed on the network, so signing in is paused. New codes can be shown again in ' + paused + ' minute' + (paused === 1 ? '' : 's') + '.', 'warn')
    : code ? h('div', { class: 'stack6' },
      h('p', { class: 'sm' }, cluster ? 'On the other device, open the address of any server of the cluster in a browser and type:' : 'On the other device, open the address above in a browser and type:'),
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
        h('span', null, h('b', null, 'Remove ' + x.agent + '? '), 'It is signed out at once and needs to sign in again to come back.'),
        h('button', { type: 'button', class: 'act danger', onclick: () => removeLanSession(x.id) }, 'Remove'),
        h('button', { type: 'button', class: 'act', onclick: () => { ui.confirmLan = null; emit(); } }, 'Keep'));
    }
    return h('span', { class: 'wrap gap8' }, err, h('button', { type: 'button', class: 'act danger', 'aria-label': 'Remove ' + x.agent + ' at ' + x.ip,
      disabled: store.saved[key]?.state === 'saving', onclick: () => { ui.confirmLan = x.id; emit(); } }, 'Remove\u2026'));
  };
  const list = sessions.length ? h('div', { class: 'tablewrap' }, h('table', { class: 'tbl' },
    h('thead', null, h('tr', null, ['Device', 'Address', 'Signed in', 'Last seen', ''].map((t) => h('th', { scope: 'col' }, t)))),
    h('tbody', null, sessions.map((x) => h('tr', null,
      h('td', { class: 'strong' }, x.agent, x.id === l.session ? ' (this browser)' : null, x.account || x.role ? h('div', { class: 'muted sm' }, [x.account, x.role].filter(Boolean).join(' · ')) : null),
      h('td', { class: 'mono' }, x.ip),
      h('td', { class: 'muted' }, when(x.signed_in)),
      h('td', { class: 'muted' }, when(x.last_seen)),
      h('td', null, remove(x)))))))
    : h('p', { class: 'sm muted' }, 'No devices are signed in.');

  return h('section', { class: 'panel c-br', 'aria-labelledby': 'lan-h' },
    h('div', { class: 'between wrap gap12' }, title, savedBadge(store, 'lan')),
    where,
    l.running ? signin : null,
    h('h3', { class: 'h3 topgap12' }, 'Signed-in devices'),
    list);
}

// ---------- servers in a cluster (docs/clustering.md) ----------
const STATE = {
  this: ['nodeok', 'This PC'],
  connected: ['nodeok', 'Connected'],
  connecting: ['weak', 'Connecting…'],
  not_linked: ['weak', 'Linking…'],
  away: ['nodeoff', 'Offline: its devices follow “When a server is offline”'],
  refused: ['nodeoff', 'Refused: it no longer has this PC’s key'],
};
// Paused by somebody, or because its version doesn't fit this one's (it resumes by itself once updated).
function serverState(x) {
  const [m, text] = STATE[x.state] || STATE.connecting;
  if (x.paused) return ['weak', 'Paused' + (x.this || x.state === 'connected' ? '' : ' · ' + text.split(':')[0].toLowerCase())];
  if (x.unfit) return ['weak', 'Paused: its version doesn’t fit this PC’s. Update the older one'];
  return [m, text];
}
// What a pause means, while there is one.
function pausedNote(members, cl) {
  // This PC's own pause is said by the strip on every page (paused.js).
  const paused = members.filter((x) => x.paused);
  if (!cl.in_cluster || !paused.length || paused.some((x) => x.this)) return null;
  const who = paused.map((x) => x.name).join(', ') + (paused.length === 1 ? ' is' : ' are');
  return notice(who + ' paused: no settings or pairings are shared, no devices go to or from ' + (paused.length === 1 ? 'it' : 'them') + ', and nodes on Wi-Fi use the other servers. You can still see it and manage its nodes here. Resume it in its ⋯ menu.', 'info');
}

const mmss = (s) => Math.floor(s / 60) + ':' + String(s % 60).padStart(2, '0');

function computers(st, set) {
  const c = st.computers;
  const cl = c.cluster || { members: [], slots: [], in_cluster: false, removed: false };
  const ui = store.ui;
  const comp = set?.computers;
  const members = cl.members || [];
  const others = members.filter((x) => !x.this);
  const join = c.join || {};
  const busy = (x) => store.saved['computer:' + x.id]?.state === 'saving';
  const err = (x) => store.saved['computer:' + x.id]?.state === 'error' ? h('span', { class: 'bad sm', role: 'alert' }, store.saved['computer:' + x.id].msg) : null;
  const ask = (x, kind) => { ui.confirmComputer = { id: x.id, kind }; emit(); };
  const asking = (x) => ui.confirmComputer && ui.confirmComputer.id === x.id ? ui.confirmComputer.kind : null;
  const CONFIRM = {
    remove: (x) => ['Remove ' + x.name + '?', 'Its key slot is disabled on every node, every server drops its link to it, and the devices that play there follow the default again.', 'Remove', () => removeComputer(x.id)],
    lost: (x) => [x.name + ' is lost or compromised?', 'It is removed and its key slot disabled on every node, then every server makes new keys. A node it holds right now keeps it until that link drops: restart the node, or plug it into a server by USB. It still has its copy of your pairings and the shared Bluetooth address, which can’t be taken back: if it was stolen, pair your controllers again.', 'Remove and make new keys', () => lostServer(x.id)],
    leave: () => ['Leave the cluster?', 'This PC’s key slot is disabled on every node and its links to the other servers end. It goes on alone, with new keys and the settings it has now.', 'Leave', () => leaveCluster()],
  };
  // "Change address…": how this PC reaches that server. Empty is automatic: where it was last reached, then its name
  // by DNS, then <name>.local (mDNS).
  const addressRow = (x) => {
    if (ui.editAddress?.id !== x.id) return null;
    const save = async (text) => { if (await setServerAddress(x.id, text)) { ui.editAddress = null; emit(); } };
    return h('tr', null, h('td', { colspan: 6 }, h('form', { class: 'confirm addrform', 'aria-label': 'Address of ' + x.name, onsubmit: (e) => { e.preventDefault(); save(ui.editAddress.text); } },
      h('label', { class: 'grow' }, h('b', null, 'How this PC reaches ' + x.name + ' '),
        h('span', { class: 'sm muted' }, 'An IP address or host name, with :port or not. Leave it empty for automatic: where it was last reached, then its name by DNS, then ' + (x.host_name || x.name) + '.local.'),
        h('input', { type: 'text', class: 'mono', value: ui.editAddress.text, placeholder: 'Automatic', spellcheck: 'false', autocomplete: 'off', 'aria-label': 'Address', oninput: (e) => { ui.editAddress.text = e.target.value; } })),
      h('button', { type: 'submit', class: 'act', disabled: busy(x) }, 'Save'),
      h('button', { type: 'button', class: 'act', onclick: () => { ui.editAddress = null; emit(); } }, 'Cancel'))));
  };
  // "Rename…": the name shown for a server, here and on every server. Its host name stays what the other servers find
  // it by. Empty goes back to the host name.
  const nameRow = (x) => {
    if (ui.editName?.id !== x.id) return null;
    const host = x.host_name || x.name;
    const save = async (text) => { if (await setServerName(x.id, text)) { ui.editName = null; emit(); } };
    return h('tr', null, h('td', { colspan: 6 }, h('form', { class: 'confirm addrform', 'aria-label': 'Name of ' + x.name, onsubmit: (e) => { e.preventDefault(); save(ui.editName.text); } },
      h('label', { class: 'grow' }, h('b', null, 'Name for ' + (x.this ? 'this PC' : host) + ' '),
        h('span', { class: 'sm muted' }, 'Shown on every server, up to 64 characters. The other servers still find it by its host name, ' + host + '. Leave it empty to show the host name.'),
        h('input', { type: 'text', class: 'fld', value: ui.editName.text, placeholder: host, maxlength: 64, spellcheck: 'false', autocomplete: 'off', 'aria-label': 'Name', oninput: (e) => { ui.editName.text = e.target.value; } })),
      h('button', { type: 'submit', class: 'act', disabled: busy(x) }, 'Save'),
      h('button', { type: 'button', class: 'act', onclick: () => { ui.editName = null; emit(); } }, 'Cancel'))));
  };
  const confirmRow = (x) => {
    const kind = asking(x);
    if (!kind && x.moved_away && !LAN) {
      return h('tr', null, h('td', { colspan: 6 }, h('div', { class: 'confirm', role: 'group', 'aria-label': 'Bring devices back to ' + x.name },
        h('span', null, h('b', null, 'Play these on ' + x.name + ' again? '), x.moved_away.join(', ') + ' played there before it was set to play no devices.'),
        h('button', { type: 'button', class: 'act', disabled: busy(x), onclick: () => bringBack(x.id, true) }, 'Bring them back'),
        h('button', { type: 'button', class: 'act', disabled: busy(x), onclick: () => bringBack(x.id, false) }, 'Leave them'))));
    }
    if (!kind) return addressRow(x) || nameRow(x);
    const [title, text, yes, go] = CONFIRM[kind](x);
    return h('tr', null, h('td', { colspan: 6 }, h('div', { class: 'confirm', role: 'alertdialog', 'aria-label': title },
      h('span', null, h('b', null, title + ' '), text),
      h('button', { type: 'button', class: 'act danger', onclick: () => { ui.confirmComputer = null; go(); } }, yes),
      h('button', { type: 'button', class: 'act', onclick: () => { ui.confirmComputer = null; emit(); } }, 'Keep'))));
  };
  const actions = (x) => {
    if (asking(x)) return null;
    const off = LAN || busy(x);
    const title = LAN ? ONLY_HERE : null;
    // One "⋯" menu per row (owner, 2026-12-17): New keys, then Remove and Lost or compromised (Leave the cluster on
    // this PC). Choosing one closes it; the confirming ones ask in the row below, as before.
    const open = ui.serverMenu === x.id;
    const pick = (fn) => () => { ui.serverMenu = null; fn(); };
    const cantKeys = !x.this && x.state !== 'connected';
    const client = st.service?.role === 'client';
    const item = (label, fn, opts = {}) => h('button', { type: 'button', role: 'menuitem', class: 'srvitem' + (opts.danger ? ' danger' : ''), disabled: off || opts.disabled, title: title || opts.title || null, onclick: pick(fn) }, label);
    const given = x.host_name && x.name !== x.host_name ? x.name : '';
    const items = [
      cl.in_cluster ? item(x.paused ? 'Resume' : 'Pause', () => pauseServer(x.id, !x.paused), { title: x.paused ? 'Takes part again; what changed meanwhile is shared' : 'For an update: no shared settings, devices or nodes until you resume it' }) : null,
      !cl.in_cluster || x.plays_devices === undefined ? null
        : x.plays_devices
          ? item('Play no devices', () => setServerPlays(x.id, false), { title: 'For a server nobody sits at: devices never play on it, and quick switches skip it. Its nodes keep working' })
          : item('Play devices', () => setServerPlays(x.id, true), { title: 'Devices can play on it again' }),
      client ? null : item('Rename…', () => { ui.editName = { id: x.id, text: given }; ui.editAddress = null; emit(); }),
      item('New keys', () => newKeys(x.id), { disabled: cantKeys, title: cantKeys ? 'It has to be connected' : 'A new signing key and key slot; the nodes are given them as they report' }),
      x.this
        ? (cl.in_cluster ? item('Leave the cluster…', () => ask(x, 'leave'), { danger: true }) : null)
        : [item('Change address…', () => { ui.editAddress = { id: x.id, text: x.host || '' }; ui.editName = null; emit(); }),
          item('Remove…', () => ask(x, 'remove'), { danger: true }), item('Lost or compromised…', () => ask(x, 'lost'), { danger: true })],
    ];
    return h('span', { class: 'srvacts' }, err(x),
      h('span', { class: 'srvmenu' },
        h('button', { type: 'button', class: 'act srvmore', 'aria-haspopup': 'menu', 'aria-expanded': open ? 'true' : 'false', 'aria-label': 'Actions for ' + (x.this ? 'this PC' : x.name), title: 'Actions', onclick: () => { ui.serverMenu = open ? null : x.id; emit(); } }, '⋯'),
        open ? h('span', { class: 'srvpop', role: 'menu', 'aria-label': 'Actions for ' + (x.this ? 'this PC' : x.name), onkeydown: (e) => { if (e.key === 'Escape') { ui.serverMenu = null; emit(); } } }, items) : null));
  };

  const list = h('div', { class: 'tablewrap srvwrap' }, h('table', { class: 'tbl srvtbl' },
    h('thead', null, h('tr', null, ['Server', 'Address', 'State', 'Round trip', 'Key slot', ''].map((t) => h('th', { scope: 'col' }, t)))),
    h('tbody', null, members.map((x) => {
      const [m, text] = serverState(x);
      const good = (x.this || x.state === 'connected') && !x.paused && !x.unfit;
      return [h('tr', null,
        h('td', null, h('span', { class: 'inl srvname' }, mark(m), h('span', { class: 'strong' }, x.name), x.paused || x.unfit ? h('span', { class: 'pill btbadge' }, 'Paused') : null, x.plays_devices === false ? h('span', { class: 'pill btbadge' }, 'Plays no devices') : null), x.version ? h('span', { class: 'block sm muted' }, 'Version ' + x.version) : null,
          x.host_name && x.host_name !== x.name ? h('span', { class: 'sm muted block' }, 'Host name ' + x.host_name) : null),
        h('td', { class: 'mono', 'data-l': 'Address' }, x.this ? (join.address || '—') : x.host ? h('span', { title: x.address ? 'Reached at ' + x.address : null }, x.host) : (x.address || '—')),
        h('td', { class: good ? 'muted' : 'bad' }, text),
        h('td', { class: 'mono', 'data-l': 'Round trip' }, !x.this && x.state === 'connected' ? num(x.round_trip_ms, 'ms') : '—'),
        h('td', { class: 'mono', 'data-l': 'Key slot' }, x.slot == null ? '—' : String(x.slot)),
        h('td', null, actions(x))),
      confirmRow(x)];
    }))));

  const slots = h('div', { class: 'slots', role: 'list', 'aria-label': 'Key slots' }, (cl.slots || []).map((s) => h('div', {
    class: 'slotcell ' + s.state, role: 'listitem',
    title: s.fingerprint ? 'Signing key ' + s.fingerprint : null,
  }, h('span', { class: 'mono strong' }, String(s.slot)),
    h('span', { class: 'sm' }, s.slot === cl.shared_slot ? 'Every server' : s.state === 'in_use' ? (s.servers.join(', ') || 'In use') : s.state === 'disabled' ? 'Disabled' : 'Empty'))));

  // "Add a server": a code shown here, typed on the new PC. Shown once and held only in this page's memory.
  const code = ui.joinCode && join.open_s ? ui.joinCode : null;
  if (ui.joinCode && !join.open_s) ui.joinCode = null; // used or expired
  const port = join.port && join.port !== 47130 ? ':' + join.port : '';
  const addBox = h('div', { class: 'raisedbox' },
    h('h3', { class: 'h3' }, 'Add a server'),
    join.locked_s ? notice('Too many wrong codes were typed: joining is locked for ' + Math.ceil(join.locked_s / 60) + ' more minute' + (join.locked_s > 60 ? 's' : '') + '.', 'warn')
      : code ? h('ol', { class: 'joinsteps' },
        h('li', null, 'Here: done. This code works once.'),
        h('li', null, 'On the new PC: install Blueteeth, open it, go to Network → Join a cluster, and type:',
          h('div', { class: 'wrap gap12 endalign' },
            h('div', null, h('span', { class: 'lbl block' }, 'Join code'), h('span', { class: 'mono strong joincode big' }, code.code)),
            h('div', null, h('span', { class: 'lbl block' }, 'This PC'), h('span', { class: 'mono strong' }, (c.this.host_name || c.this.name) + port),
              code.address || join.address ? h('span', { class: 'sm muted block' }, 'or its address ' + (code.address || join.address) + port) : null)),
          h('p', { class: 'sm muted', role: 'timer' }, 'Expires in ' + mmss(join.open_s) + '.'),
          h('button', { type: 'button', class: 'act self', onclick: () => cancelJoinCode() }, 'Cancel code')))
        : h('ol', { class: 'joinsteps' },
          h('li', null, 'Here: show a code.', h('button', { type: 'button', class: 'pri self topgap', disabled: LAN, title: LAN ? ONLY_HERE : null, onclick: () => openJoinCode() }, 'Show a code')),
          h('li', { class: 'muted' }, 'On the new PC: Network → Join a cluster, and type the code and this PC’s name (' + (c.this.host_name || c.this.name) + ').')),
    ui.joinError ? h('p', { class: 'bad sm', role: 'alert' }, ui.joinError) : null);

  const added = ui.computer;
  const joinBox = h('div', { class: 'raisedbox' },
    h('h3', { class: 'h3' }, 'Join a cluster'),
    cl.in_cluster ? h('p', { class: 'sm muted' }, 'This PC is in a cluster. To join another, leave this one first.')
      : [h('ol', { class: 'joinsteps' },
        h('li', null, 'On a server already in the cluster (or the first Blueteeth PC): Network → Add a server → Show a code.'),
        h('li', null, 'Here: type that code and that server’s name, or its address if the name isn’t found.')),
      h('form', { class: 'wrap gap12 endalign', onsubmit: (e) => {
        e.preventDefault();
        const codeEl = document.getElementById('jc');
        const address = document.getElementById('ja');
        if (!codeEl.value.trim() || !address.value.trim()) return;
        addComputer(codeEl.value.trim(), address.value.trim()).then((ok) => { if (ok) { codeEl.value = ''; address.value = ''; } });
      } },
      h('div', null, h('label', { for: 'jc', class: 'lbl block' }, 'Join code'),
        h('input', { id: 'jc', class: 'fld mono', 'data-keep': '', autocomplete: 'off', spellcheck: 'false', placeholder: 'XXXX-XXXX-XXXX-XXXX-XXXX', maxlength: 32, style: { width: '260px', maxWidth: '100%' } })),
      h('div', null, h('label', { for: 'ja', class: 'lbl block' }, 'Its name or address'),
        h('input', { id: 'ja', class: 'fld mono', 'data-keep': '', autocomplete: 'off', spellcheck: 'false', placeholder: 'DESK-PC or 192.168.1.23', maxlength: 64, style: { width: '200px', maxWidth: '100%' } })),
      h('button', { type: 'submit', class: 'pri', disabled: LAN || added?.state === 'adding' }, added?.state === 'adding' ? 'Joining…' : 'Join')),
      h('p', { class: 'note' }, 'This PC then takes the cluster’s settings and pairings in place of its own.')],
    added?.state === 'error' ? h('p', { class: 'bad sm', role: 'alert' }, added.msg) : null,
    added?.state === 'added' && Date.now() - added.at < 10000 ? h('p', { class: 'sm', role: 'status' }, 'Joined the cluster through ' + added.name + '.') : null);

  const pick = h('div', { class: 'wrap gap12' },
    h('div', null, h('label', { for: 'cdef', class: 'lbl block' }, 'Devices play on'),
      h('select', { id: 'cdef', class: 'fld', disabled: !comp, onchange: (e) => patchSettings({ computers: { default: e.target.value } }, 'computers') },
        h('option', { value: 'this', selected: comp?.default === 'this' }, 'This PC (' + c.this.name + ')'),
        others.map((x) => h('option', { value: x.id, selected: comp?.default === x.id }, x.name))),
      h('p', { class: 'note' }, 'Unless a device picks its own on the Devices page. Changes apply at once.')),
    h('div', null, h('p', { class: 'lbl' }, 'When a server is offline'),
      group({ label: 'When a server is offline', disabled: !comp, value: comp?.when_away, onPick: (v) => patchSettings({ computers: { when_away: v } }, 'computers'),
        options: [['fallback', 'Play here'], ['wait', 'Wait for it']] }),
      h('p', { class: 'note' }, 'Offline: its link has been down longer than “Keep a dropped controller for”. Play here: its devices play on this PC until it’s back. Wait: they stay connected but play nowhere.')));

  return h('section', { class: 'panel c-br', 'aria-labelledby': 'pc-h' },
    h('div', { class: 'between wrap gap12' },
      h('h2', { id: 'pc-h', class: 'h2' }, 'Servers'),
      savedBadge(store, 'computers')),
    cl.removed ? notice('Another server removed this PC from the cluster. Leave the cluster to go on alone, then join again if you want it back.', 'warn') : null,
    pausedNote(members, cl),
    cl.removed ? h('button', { type: 'button', class: 'act danger self', disabled: LAN, onclick: () => leaveCluster() }, 'Leave the cluster') : null,
    h('p', { class: 'sm' }, cl.in_cluster
      ? 'Every server in the cluster shares settings and pairings, and any of them can manage the nodes. Each has its own key slot on every node.'
      : 'Only this PC. To share the nodes with another PC: on the PC that already has your nodes and pairings, Add a server; on the other, Join a cluster. The PC that joins takes the cluster’s settings and pairings.'),
    list,
    h('h3', { class: 'h3 topgap12' }, 'Key slots'),
    h('p', { class: 'note nomar' }, 'Each node trusts up to 8 key slots: one for each server, and one every server shares, so a node that has been online once can reach any of them. A disabled slot is refused by every node until it gets new keys.'),
    slots,
    others.length ? pick : null,
    LAN ? h('p', { class: 'note' }, ONLY_HERE + ': adding, joining, removing and new keys.') : null,
    h('div', { class: 'row wrap gap12' }, addBox, joinBox));
}
