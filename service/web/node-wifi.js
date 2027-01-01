// Network → Wi-Fi: the saved Wi-Fi for new nodes, and changing it on several nodes (docs/node-wifi.md).
// A password is only ever read from its field when it is sent, and the field is emptied first.
import { store, emit, patchSettings, rebalanceNow, scanNodeWifi, saveWifi, forgetSavedWifi, changeWifi } from './api.js';
import { h, mark, group, choose, notice, agoText, andList, errorLine, confirmBox, nodeLabel, dbm } from './dom.js';
import { nodeIcon } from './icons.js';
import { isOlder } from './pages/nodes.js';
import { isSoftware, linkName, offlineText } from './wifi.js';

// The first firmware that takes a change over Wi-Fi, and tests it.
const CHANGE_FIRMWARE = '0.21.0';
const SETUP_FIRMWARE = '0.8.2';
// The first that look for networks: over USB, and over Wi-Fi.
const SCAN_FIRMWARE = { usb: '0.8.3', wifi: '0.21.1' };

const ui = () => (store.ui.nodeWifi ||= { picked: {}, use: null, test: true, busy: false, err: null, form: false, saveErr: null, hide: null, scanWith: null });

// Whether a node on Wi-Fi can be given another network from there.
export const changesOverWifi = (st, n) => !!st.node_wifi && !st.node_wifi.client && !!n.firmware && !isOlder(n.firmware, CHANGE_FIRMWARE);

// ---------- looking for networks ----------
// 1 to 4 bars for a signal in dBm.
function bars(rssi) {
  const on = rssi == null ? 0 : rssi >= -55 ? 4 : rssi >= -67 ? 3 : rssi >= -78 ? 2 : 1;
  return h('span', { class: 'sigbars', role: 'img', 'aria-label': 'Signal ' + on + ' of 4' }, [1, 2, 3, 4].map((i) => h('span', { class: i <= on ? 'u' : '' })));
}

// The scan button and its results: clicking a network fills in the form, whose fields are `id`-ssid and `id`-pw.
// key: whose choice it is in ui.wifiPick. before: what goes in front of the button.
export function scanBox(n, blocked, { id = 'wf', key = n.serial, before = null } = {}) {
  const ui = store.ui;
  const scan = n.wifi_scan;
  const local = ui.wifiScan[n.serial];
  const scanning = (local && local.state === 'starting') || !!(scan && scan.scanning);
  const tooOld = isOlder(n.firmware, '0.8.3');
  const pick = (net) => {
    const sEl = document.getElementById(id + '-ssid');
    const pEl = document.getElementById(id + '-pw');
    if (sEl) sEl.value = net.ssid;
    ui.wifiPick[key] = { ssid: net.ssid, secured: net.secured };
    emit();
    if (pEl && net.secured) pEl.focus();
  };
  const nets = scan && scan.networks || [];
  const picked = ui.wifiPick[key];
  let status = null;
  if (local && local.state === 'error') status = errorLine('Couldn’t look for networks', local.msg, 'Try again, or type the network’s name.');
  else if (scanning) status = h('p', { class: 'sm muted', role: 'status' }, 'Scanning… (2.4 GHz networks only)');
  else if (scan && scan.ok === false) status = h('p', { class: 'sm bad', role: 'alert' }, 'The node couldn’t scan. Try again.');
  else if (scan && !nets.length) status = h('p', { class: 'sm muted', role: 'status' }, 'No networks found. The node only sees 2.4 GHz networks.');
  return h('div', { class: 'scanbox' },
    h('div', { class: 'wrap gap8' }, before,
      h('button', { type: 'button', class: 'act solid', disabled: blocked || scanning || tooOld, onclick: () => { scanNodeWifi(n.serial); } }, 'Scan for networks'),
      tooOld ? h('span', { class: 'sm muted' }, 'Update the node to firmware 0.8.3 to scan.') : null),
    status,
    nets.length ? h('ul', { class: 'netlist', 'aria-label': 'Networks found, strongest first' },
      nets.map((net) => h('li', null,
        h('button', { type: 'button', class: 'netrow' + (picked && picked.ssid === net.ssid ? ' sel' : ''), disabled: blocked, onclick: () => pick(net) },
          h('span', { class: 'netname' }, net.ssid),
          bars(net.rssi),
          h('span', { class: 'mono sm muted' }, dbm(net.rssi)),
          net.secured ? h('span', { class: 'lock', role: 'img', 'aria-label': 'Secured', title: 'Secured' }, '🔒') : h('span', { class: 'sm muted' }, 'open'))))) : null,
    picked && !picked.secured ? h('p', { class: 'sm muted', role: 'status' }, picked.ssid + ' is an open network: no password needed.') : null);
}

// Opens the page with just this node ticked and another network to type.
export function changeOne(serial) {
  Object.assign(ui(), { picked: { [serial]: true }, use: 'other', err: null });
  location.hash = '#/wifi';
}

// Why a node can't be changed now; null if it can.
function cant(n, test) {
  if (!n.plugged_in) return offlineText(n);
  if (!n.firmware || isOlder(n.firmware, SETUP_FIRMWARE)) return 'Needs newer firmware';
  if (!isOlder(n.firmware, CHANGE_FIRMWARE)) return null;
  if (n.link === 'wifi') return 'Needs firmware ' + CHANGE_FIRMWARE + ', or a USB cable';
  return test ? 'Needs firmware ' + CHANGE_FIRMWARE + ' for the test' : null;
}

// Reads and empties the two fields. { ssid, password } or { err }.
function typed(id) {
  const name = document.getElementById(id + '-ssid');
  const pw = document.getElementById(id + '-pw');
  const ssid = name ? name.value.trim() : '';
  const password = pw ? pw.value : '';
  if (!ssid) return { err: 'Type the network name.' };
  if (new TextEncoder().encode(ssid).length > 32) return { err: 'A network name is at most 32 bytes.' };
  if (password && (password.length < 8 || password.length > 63)) return { err: 'A password is 8 to 63 characters. Leave it empty for an open network.' };
  if (pw) pw.value = '';
  return { ssid, password };
}

// Why a node can't look for networks now; null if it can.
function cantScan(n) {
  if (!n.plugged_in) return offlineText(n);
  const needs = SCAN_FIRMWARE[n.link === 'wifi' ? 'wifi' : 'usb'];
  if (n.firmware && !isOlder(n.firmware, needs)) return null;
  return 'Needs firmware ' + needs + (n.link === 'wifi' ? ', or a USB cable' : '');
}

// ---------- rebalancing: idle nodes without a home server move to the server that suits them (docs/clustering.md) ----------
export function rebalance(st) {
  const r = st.rebalance;
  if (!r) return null; // no other server
  const on = store.settings?.network?.rebalance;
  const members = st.computers?.cluster?.members || [];
  const server = (id) => { const m = members.find((x) => x.id === id); return !m ? 'another server' : m.this ? 'this PC' : m.name; };
  const node = (serial) => { const n = st.nodes.find((x) => x.serial === serial); return n ? nodeLabel(n) : '…' + serial.slice(-4); };
  const old = r.too_old || [];
  const now = async () => { store.ui.rebalanceErr = await rebalanceNow(); emit(); };
  const last = r.last;
  const status = r.moving ? 'Moving ' + node(r.moving.serial) + ' to ' + server(r.moving.to) + '…' : r.checking ? 'Looking at the nodes…'
    : !last ? null : (last.by_hand ? 'Last looked ' : 'Last looked by itself ') + agoText(Math.max(0, (Date.now() - new Date(last.at).getTime()) / 1000)) + (last.moved.length ? ':' : '. No node needed to move, or could.');
  return h('div', { class: 'raisedbox', 'data-key': 'rebalance' },
    h('h3', { class: 'h3' }, 'Rebalance nodes'),
    h('p', { class: 'sm muted' }, 'Moves Wi-Fi nodes without a home server, while nothing is connected to them: to a server with a network cable if there is one, then to the one their devices play on most, then to one that’s online more, then to one with fewer nodes. A console’s node goes where the controllers played on it connect, and only while nobody plays on it. A node is offline for about 15 s while it moves, and its console loses its controllers.'),
    old.length ? notice('Upgrade Blueteeth first on ' + andList(old) + '.') : null,
    (r.on_wifi || []).length ? h('p', { class: 'sm' }, 'Chosen only if there’s no other, being on Wi-Fi: ' + andList(r.on_wifi) + '.') : null,
    group({ label: 'Rebalance nodes by itself', value: on, disabled: on == null, onPick: (v) => patchSettings({ network: { rebalance: v } }, 'network'), options: [[false, 'Off'], [true, 'On']] }),
    h('p', { class: 'note' }, 'On: it looks every hour, and moves a node that was idle for 15 minutes, at most once a day. Blueteeth learns where devices play from now on, so it chooses best after about a week.'),
    h('button', { type: 'button', class: 'act solid self', disabled: !!old.length || r.checking, onclick: now }, 'Rebalance now'),
    status ? h('div', { role: 'status' }, h('p', { class: 'sm' }, status),
      !r.checking && last && last.moved.length ? h('ul', { class: 'plain' }, last.moved.map((x) => h('li', { 'data-key': x.serial }, mark(x.ok ? 'nodeok' : 'nodeoff'), ' ', h('span', { class: 'strong' }, node(x.serial)), x.ok ? ' moved to ' + server(x.to) : ' couldn’t reach ' + server(x.to)))) : null) : null,
    store.ui.rebalanceErr ? errorLine('Couldn’t rebalance the nodes', store.ui.rebalanceErr) : null);
}

// The networks a chosen node finds, to pick one instead of typing it. Null without any node.
function scanWith(st) {
  const u = ui();
  const nodes = st.nodes.filter((n) => !isSoftware(n));
  if (!nodes.length) return null;
  const can = nodes.filter((n) => !cantScan(n));
  const node = can.find((n) => n.serial === u.scanWith) || can[0];
  if (!node) return h('p', { class: 'sm muted' }, 'No node can scan for networks now. It takes one on USB, or one on Wi-Fi with firmware ' + SCAN_FIRMWARE.wifi + '.');
  return [
    scanBox(node, false, { id: 'sw', key: 'saved', before: choose({
      label: 'Node to scan with', id: 'sw-node', value: node.serial, onPick: (v) => { u.scanWith = v; emit(); },
      options: nodes.map((n) => { const why = cantScan(n); return [n.serial, nodeLabel(n) + (why ? ' (' + why + ')' : ''), why]; }),
    }) }),
    h('p', { class: 'note nomar' }, 'Controllers on that node may stutter for a few seconds while it scans.')];
}

function fields(id, ssid, pick) {
  const show = store.ui.wifiShow;
  // Typed over: no longer the network picked from the list.
  const unpick = pick ? () => { if (store.ui.wifiPick[pick]) { store.ui.wifiPick[pick] = undefined; emit(); } } : null;
  return [
    h('div', null, h('label', { for: id + '-ssid', class: 'lbl block' }, 'Network name'),
      h('input', { id: id + '-ssid', class: 'fld', type: 'text', value: ssid || '', oninput: unpick, maxlength: 32, autocomplete: 'off', autocapitalize: 'off', spellcheck: 'false', 'data-keep': '1', style: { width: '200px' } })),
    h('div', null, h('label', { for: id + '-pw', class: 'lbl block' }, 'Password'),
      h('div', { class: 'pwrow' },
        h('input', { id: id + '-pw', class: 'fld', type: show ? 'text' : 'password', autocomplete: 'off', autocapitalize: 'off', spellcheck: 'false', 'data-keep': '1', style: { width: '200px' } }),
        h('button', { type: 'button', class: 'act', 'aria-pressed': !!show, onclick: () => { store.ui.wifiShow = !show; emit(); } }, show ? 'Hide' : 'Show'))),
  ];
}

export function savedWifi(st) {
  const u = ui();
  const saved = st.node_wifi.saved;
  const close = () => { u.form = false; store.ui.wifiPick.saved = undefined; };
  const save = async (e) => {
    e.preventDefault();
    const net = typed('sw');
    if (net.err) { u.saveErr = net.err; emit(); return; }
    u.saveErr = await saveWifi(net.ssid, net.password);
    if (!u.saveErr) close();
    emit();
  };
  return h('div', { class: 'raisedbox', 'data-key': 'saved-wifi' },
    h('h3', { class: 'h3' }, 'Saved Wi-Fi for new nodes'),
    h('p', { class: 'sm muted' }, 'A new node is given this network when you plug it in by USB, if “Allow nodes over Wi-Fi” is on. Nodes you already have aren’t changed.'),
    saved ? h('p', { class: 'strong' }, saved.ssid, saved.open ? h('span', { class: 'muted' }, ' (open network)') : null) : null,
    u.form ? h('form', { class: 'wifiform', onsubmit: save, autocomplete: 'off' }, scanWith(st), fields('sw', saved && saved.ssid, 'saved'),
      h('button', { type: 'submit', class: 'pri' }, 'Save'),
      h('button', { type: 'button', class: 'act', onclick: () => { close(); u.saveErr = null; emit(); } }, 'Cancel'))
      : h('div', { class: 'wrap gap8' },
        h('button', { type: 'button', class: 'act solid', onclick: () => { u.form = true; u.saveErr = null; emit(); } }, saved ? 'Change…' : 'Save a network'),
        saved && !store.ui.confirmSavedWifi ? h('button', { type: 'button', class: 'act danger', onclick: () => { store.ui.confirmSavedWifi = true; emit(); } }, 'Remove…') : null,
        saved && store.ui.confirmSavedWifi ? confirmBox({ id: 'swf', title: 'Remove the saved Wi-Fi?', why: 'New nodes are no longer given it. Nodes that have it keep it.', yes: 'Remove',
          onYes: async () => { store.ui.confirmSavedWifi = null; u.saveErr = await forgetSavedWifi(); emit(); }, onNo: () => { store.ui.confirmSavedWifi = null; emit(); } }) : null),
    u.saveErr ? errorLine('Couldn’t change the saved Wi-Fi', u.saveErr) : null);
}

const WENT = {
  trying: ['nodeok', () => 'Changing…'],
  joining: ['nodeok', () => 'Has the new network. Joining…'],
  kept: ['nodeok', (c) => 'On ' + c.ssid],
  went_back: ['nodeoff', (c, x) => 'Went back to its old network. ' + x.why + '.'],
  refused: ['nodeoff', (c, x) => 'Not changed. ' + x.why + '.'],
  lost: ['nodeoff', () => 'Not heard from since. Plug it in by USB to check its Wi-Fi.'],
};

function results(st, change) {
  const u = ui();
  if (!change || (!change.running && u.hide === change.id)) return null;
  const name = (serial) => { const n = st.nodes.find((x) => x.serial === serial); return n ? nodeLabel(n) : '…' + serial.slice(-4); };
  return h('div', { class: 'notice info', 'data-key': 'wifi-change' },
    h('div', { role: 'status' }, h('p', { class: 'strong nomar' }, (change.running ? 'Changing to ' : 'Last change, to ') + change.ssid + (change.running && change.test ? '. This can take 2 minutes.' : '')),
      h('ul', { class: 'plain' }, change.nodes.map((x) => {
        const [kind, text] = WENT[x.state] || WENT.trying;
        return h('li', { 'data-key': x.serial }, mark(kind), ' ', h('span', { class: 'strong' }, name(x.serial)), ': ', text(change, x));
      }))),
    change.running ? null : h('button', { type: 'button', class: 'act', onclick: () => { u.hide = change.id; emit(); } }, 'Hide'));
}

export function changeNodes(st) {
  const u = ui();
  const { saved, change } = st.node_wifi;
  const nodes = st.nodes.filter((n) => !isSoftware(n));
  const use = u.use === 'other' || !saved ? 'other' : 'saved';
  const can = nodes.filter((n) => !cant(n, u.test));
  const chosen = can.filter((n) => u.picked[n.serial]);
  const running = !!(change && change.running);
  const send = async (e) => {
    e.preventDefault();
    const net = use === 'saved' ? { saved: true } : typed('cw');
    if (net.err) { u.err = net.err; emit(); return; }
    u.busy = true; u.err = null; emit();
    u.err = await changeWifi({ ...net, nodes: chosen.map((n) => n.serial), test: u.test });
    u.busy = false;
    if (!u.err) u.picked = {};
    emit();
  };
  return h('form', { class: 'raisedbox', 'data-key': 'change-wifi', onsubmit: send, autocomplete: 'off' },
    h('h3', { class: 'h3' }, 'Change Wi-Fi on nodes'),
    h('p', { class: 'sm muted' }, 'Controllers on these nodes disconnect while they change, for up to 2 minutes. Offline nodes aren’t changed.'),
    results(st, change),
    saved ? h('div', { class: 'mb14' }, group({ label: 'Network', value: use, onPick: (v) => { u.use = v; u.err = null; emit(); }, options: [['saved', 'Saved: ' + saved.ssid], ['other', 'Another network']] })) : null,
    use === 'other' ? h('div', { class: 'wifiform mb14' }, fields('cw')) : null,
    nodes.length ? h('fieldset', { class: 'picknodes' }, h('legend', { class: 'lbl' }, 'Nodes'),
      nodes.map((n) => {
        const why = cant(n, u.test);
        return h('label', { class: 'check', 'data-key': n.serial },
          h('input', { type: 'checkbox', checked: !why && !!u.picked[n.serial], disabled: !!why, onchange: (e) => { u.picked[n.serial] = e.target.checked; emit(); } }),
          nodeIcon(n.serial, 16), h('span', { class: 'wrapany' }, nodeLabel(n), h('span', { class: 'sm muted' }, ' · ' + (why || (n.wifi && n.wifi.ssid ? n.wifi.ssid : 'no Wi-Fi yet') + ', on ' + linkName(n)))));
      }),
      can.length > 1 ? h('button', { type: 'button', class: 'act self', onclick: () => { const all = chosen.length < can.length; for (const n of can) u.picked[n.serial] = all; emit(); } }, chosen.length < can.length ? 'Choose all' : 'Choose none') : null)
      : h('p', { class: 'sm muted' }, 'No nodes yet.'),
    h('label', { class: 'check' }, h('input', { type: 'checkbox', checked: u.test, onchange: (e) => { u.test = e.target.checked; emit(); } }), 'Test the connection, and go back if it doesn’t work'),
    u.test ? h('p', { class: 'note' }, 'The new network must be running already. About to change your router’s network name or password? Turn this off, change the nodes, then the router.')
      : notice('Nodes won’t go back. One that can’t join is offline until you plug it in by USB, or the network is there.'),
    h('button', { type: 'submit', class: 'pri self', disabled: !chosen.length || running || u.busy }, u.busy ? 'Sending…' : chosen.length > 1 ? 'Change ' + chosen.length + ' nodes' : 'Change node'),
    u.err ? errorLine('Couldn’t change the Wi-Fi', u.err) : null);
}
