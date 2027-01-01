// Play → TV boxes (docs/tv-plan.md): Google TV and Android TV boxes that devices here play on, through a node that is
// the box's Bluetooth remote, or over the home network.
import { buttonLabel, BUTTON_IDS } from './buttons.js';
import { xboxOption } from './devices.js';
import { buttonName } from './quick.js';
import { store, emit, patchDevice, listenQuick, stopQuick, isAdmin, pairTvNode, findTvs, pairTvNet, saveTv, removeTv } from '../api.js';
import { h, savedBadge, saveFailed, notice, confirmBox, group, choose, nodeLabel, nodeBySerial, realNodes, devLabel, visibleDevices, isSound } from '../dom.js';

const MAX_TVS = 16;
const all = (st) => st.tvs || [];
const tvById = (st, id) => all(st).find((t) => t.id === id);
const nameOfNode = (st, serial) => { const n = nodeBySerial(st, serial); return n ? nodeLabel(n) : 'a removed node'; };

// ---------- how each is reached ----------
const STATES = { ready: 'ready', connected: 'connecting…', pairing: 'pairing…', away: 'asleep, or too far from the node', none: 'no longer paired: pair the node again' };
function bluetoothText(st, t) {
  if (!t.node) return null;
  return 'Bluetooth through ' + nameOfNode(st, t.node) + ': ' + (STATES[t.bluetooth] || 'the node is offline');
}
function networkText(st, t) {
  const n = t.network;
  if (!n) return null;
  const from = n.server && n.server !== st.computers?.this?.id ? ' from ' + (n.server_name || 'a removed server') : '';
  return 'Home network' + from + ', ' + n.host + ': ' + (n.ready ? 'ready' : 'not connected' + (n.problem ? ' (' + n.problem + ')' : ''));
}

// ---------- adding one ----------
const open = (f) => { store.ui.tvAdd = { way: 'node', tv: null, node: null, sent: false, seen: false, found: null, host: '', code: null, busy: null, ...f }; store.saved.tvs = undefined; emit(); };
function close() {
  const f = store.ui.tvAdd;
  store.ui.tvAdd = null;
  if (f?.sent) pairTvNode(f.node, { action: 'stop' });
  if (f?.code != null) pairTvNet({ stop: true });
  emit();
}
// Runs `what` for the form `f`, which may have been closed meanwhile.
async function run(f, busy, what) {
  f.busy = busy; store.saved.tvs = undefined; emit();
  const r = await what();
  f.busy = null; emit();
  return store.ui.tvAdd === f ? r : null;
}

// Nodes that can be a remote, and aren't another box's. A console's node, which is rarely meant, comes last.
const freeNodes = (st, f) => realNodes(st).filter((n) => n.plugged_in && n.tv && !all(st).some((t) => t.node === n.serial && t.id !== f.tv)).sort((a, b) => !!a.console - !!b.console);

function byNode(st, f) {
  const nodes = freeNodes(st, f);
  const serial = nodes.some((n) => n.serial === f.node) ? f.node : nodes[0]?.serial;
  const n = nodeBySerial(st, f.sent ? f.node : serial);
  const state = n?.tv?.state;
  if (f.sent && state === 'pairing') f.seen = true;
  if (f.seen && ['away', 'connected', 'ready'].includes(state)) { f.sent = false; f.done = true; }
  if (f.done) return [notice('Paired. Now choose it under Plays on, for each device that should control it.', 'info'), h('div', null, h('button', { type: 'button', class: 'pri', onclick: () => { store.ui.tvAdd = null; emit(); } }, 'Done'))];
  const start = async () => { f.node = serial; f.seen = false; if (await run(f, 'pair', () => pairTvNode(serial, { action: 'pair', ...(f.tv ? { tv: f.tv } : {}) }))) { f.sent = true; emit(); } };
  if (f.sent && !(f.seen && state !== 'pairing')) {
    return [h('div', { role: 'status' }, h('p', null, 'On the TV, open ', h('b', null, 'Settings → Remotes & Accessories → Pair accessory'), ' and choose ', h('b', null, n ? nodeLabel(n) : 'the node'), '. It waits for 3 minutes.')),
      h('div', null, h('button', { type: 'button', class: 'act', onclick: close }, 'Stop'))];
  }
  if (!nodes.length) return [notice('No node can do it now. It takes a Pico node or a software node with firmware 0.25.0 that isn’t another box’s remote, connected and within a few metres of the TV. An ESP32 node can’t.', 'info')];
  return [
    f.sent ? notice('No TV box paired. Try again, with the node nearer to it.') : null,
    h('div', null, h('label', { for: 'tv-node', class: 'lbl block' }, 'Node near the TV'),
      choose({ id: 'tv-node', label: 'Node near the TV', value: serial, onPick: (v) => { f.node = v; emit(); }, options: nodes.map((x) => [x.serial, nodeLabel(x)]) }),
      h('p', { class: 'note' }, 'It stays a normal node: its controllers keep working beside this. It can be one box’s remote.')),
    h('div', { class: 'wrap gap8' }, h('button', { type: 'button', class: 'pri', disabled: !!f.busy, onclick: start }, 'Start pairing'), h('button', { type: 'button', class: 'act', onclick: close }, 'Cancel'))];
}

function byNetwork(st, f) {
  const look = async () => { const r = await run(f, 'look', () => findTvs()); if (r) { f.found = r.tvs || []; emit(); } };
  const ask = async (host, name) => { if (await run(f, 'pair', () => pairTvNet({ host }))) { f.code = ''; f.name = name || null; emit(); } };
  const finish = async (e) => {
    e.preventDefault();
    if (await run(f, 'code', () => pairTvNet({ code: f.code, ...(f.tv ? { tv: f.tv } : f.name ? { name: f.name.slice(0, 40) } : {}) }))) { f.code = null; f.done = true; emit(); }
  };
  if (f.done) return [notice('Paired. Now choose it under Plays on, for each device that should control it.', 'info'), h('div', null, h('button', { type: 'button', class: 'pri', onclick: () => { store.ui.tvAdd = null; emit(); } }, 'Done'))];
  if (f.code != null) {
    return [h('form', { class: 'stack', onsubmit: finish }, h('div', null, h('label', { for: 'tv-code', class: 'lbl block' }, 'Code on the TV'),
      h('input', { id: 'tv-code', class: 'fld mono', 'data-focus': '', value: f.code, maxlength: 6, autocomplete: 'off', spellcheck: 'false', oninput: (e) => { f.code = e.target.value; } }),
      h('p', { class: 'note' }, 'Six characters: digits and the letters A to F.')),
    h('div', { class: 'wrap gap8' }, h('button', { type: 'submit', class: 'pri', disabled: !!f.busy }, f.busy ? 'Pairing…' : 'Pair'), h('button', { type: 'button', class: 'act', onclick: close }, 'Cancel')))];
  }
  return [
    notice('Over the home network there is no mouse and no game controller, and some apps ignore these keys (Netflix is said to). Bluetooth through a node does more. ' + (st.computers?.this?.name || 'This PC') + ' sends the keys, so it has to be on.', 'info'),
    h('div', null, h('button', { type: 'button', class: 'pri', disabled: !!f.busy, onclick: look }, f.busy === 'look' ? 'Looking…' : 'Look for TV boxes')),
    f.found ? f.found.length ? h('div', { class: 'picklist' }, f.found.map((x) => h('button', { type: 'button', class: 'pickrow', 'data-key': x.host, disabled: !!f.busy || (!!x.tv && x.tv !== f.tv), onclick: () => ask(x.host, x.name) },
      h('span', { class: 'ell' }, x.name), h('span', { class: 'sm muted' }, x.tv ? 'added already' : x.host)))) : h('p', { class: 'sm' }, 'None answered. Wake the TV box, or type its address.') : null,
    h('form', { onsubmit: (e) => { e.preventDefault(); ask(f.host); } }, h('label', { for: 'tv-host', class: 'lbl block' }, 'Or its address'),
      h('div', { class: 'wrap gap8' }, h('input', { id: 'tv-host', class: 'fld mono', value: f.host, placeholder: '192.168.1.20', autocomplete: 'off', oninput: (e) => { f.host = e.target.value; } }),
        h('button', { type: 'submit', class: 'act', disabled: !!f.busy }, f.busy === 'pair' ? 'Asking the TV…' : 'Pair')),
      h('p', { class: 'note' }, 'On the TV: Settings → Network & Internet, your network. If the address changes later, Blueteeth finds the box again by itself, unless a router separates them.')),
    h('div', null, h('button', { type: 'button', class: 'act', onclick: close }, 'Cancel'))];
}

function addForm(st, f) {
  const t = f.tv && tvById(st, f.tv);
  const body = f.way === 'node' ? byNode(st, f) : byNetwork(st, f); // first: it notices that pairing ended
  return h('div', { class: 'qsform', 'data-key': 'tv-add', role: 'group', 'aria-label': 'Add a TV box' },
    h('h2', { class: 'h3' }, t ? 'Another way to reach ' + t.name : 'Add a TV box'),
    f.sent || f.code != null || f.done || t ? null : group({ label: 'How to reach it', value: f.way, onPick: (way) => { f.way = way; store.saved.tvs = undefined; emit(); }, options: [['node', 'Bluetooth, through a node'], ['network', 'Home network']] }),
    body,
    saveFailed(store, 'tvs'));
}

// ---------- changing one ----------
export function addTvBox() { if (!store.ui.tvAdd) open({}); }

// Reached both ways: one of them goes first.
const both = (t) => !!t.node && !!t.network;

function editForm(t) {
  const f = store.ui.tvEdit;
  const shut = () => { store.ui.tvEdit = null; store.saved.tvs = undefined; emit(); };
  const save = async (e) => {
    e.preventDefault();
    const name = f.name.trim(), host = (f.host ?? t.network?.host ?? '').trim();
    const next = { ...(both(t) && f.first !== !!t.network_first ? { network_first: f.first } : {}), ...(name !== t.name ? { name } : {}), ...(t.network && host !== t.network.host ? { host } : {}) };
    if (!Object.keys(next).length) return shut();
    f.busy = true; emit();
    const r = await saveTv(t.id, next);
    f.busy = false;
    if (r && store.ui.tvEdit === f) store.ui.tvEdit = null;
    emit();
  };
  return h('li', { class: 'qscard tvedit', 'data-key': t.id }, h('form', { class: 'stackg', 'aria-label': 'Edit ' + t.name, onsubmit: save },
    h('div', { class: 'cols' },
      h('div', { class: 'colc' }, h('label', { for: 'tve-name', class: 'lbl block' }, 'Name'),
        h('input', { id: 'tve-name', class: 'fld', 'data-focus': '', value: f.name, maxlength: 40, required: true, autocomplete: 'off', oninput: (e) => { f.name = e.target.value; } })),
      t.network ? h('div', { class: 'colc' }, h('label', { for: 'tve-host', class: 'lbl block' }, 'Address on the home network'),
        h('input', { id: 'tve-host', class: 'fld mono', value: f.host ?? t.network.host, required: true, autocomplete: 'off', spellcheck: 'false', oninput: (e) => { f.host = e.target.value; } }),
        h('p', { class: 'note' }, 'You rarely need to: a box that gets another address is found again by itself. It has to be the same box, as another one needs its own pairing.')) : null),
    both(t) ? h('div', null, h('p', { class: 'lbl' }, 'Use first'),
      group({ label: 'Which way to use first', value: f.first, onPick: (first) => { f.first = first; emit(); }, options: [[false, 'Bluetooth'], [true, 'Home network']] }),
      h('p', { class: 'note' }, f.first ? 'Bluetooth is used only while the home network doesn’t work. Over the home network a mouse does nothing, and controllers are only remotes.' : 'The home network is used only while Bluetooth doesn’t work.')) : null,
    saveFailed(store, 'tvs'),
    h('div', { class: 'wrap gap8' }, h('button', { type: 'submit', class: 'pri', disabled: !!f.busy }, 'Save'), h('button', { type: 'button', class: 'act', onclick: shut }, 'Cancel'))));
}

// ---------- the list ----------
function card(st, t) {
  if (isAdmin() && store.ui.tvEdit?.id === t.id) return editForm(t);
  const asking = store.ui.tvRemove === t.id;
  const ask = (on) => { store.ui.tvRemove = on ? t.id : null; emit(); };
  const there = st.devices.filter((d) => d.settings?.computer === 'tv:' + t.id).length;
  const remove = async () => { ask(false); const r = await removeTv(t.id); store.ui.tvBack = r && r.told === false ? t.name : null; emit(); };
  const may = isAdmin();
  return h('li', { class: 'qscard tvcard', 'data-key': t.id },
    h('div', { class: 'grow' },
      h('p', { class: 'strong nomar wrapany' }, t.name),
      [bluetoothText(st, t), networkText(st, t)].filter(Boolean).map((x) => h('p', { class: 'sm nomar' }, x)),
      both(t) ? h('p', { class: 'sm muted nomar' }, (t.network_first ? 'Home network' : 'Bluetooth') + ' first' + (t.way ? '; using ' + (t.way === 'network' ? 'the home network' : 'Bluetooth') + ' now' : '')) : null,
      h('p', { class: 'sm muted nomar' }, there === 0 ? 'No device plays here yet: choose it under Plays on.' : there === 1 ? '1 device set to play here' : there + ' devices set to play here')),
    h('div', null, h('p', { class: 'lbl nomar' }, 'Controllers are'),
      group({ label: 'What controllers are on ' + t.name, disabled: !may, value: t.game, onPick: (game) => saveTv(t.id, { game }), options: [[false, 'A remote'], [true, 'A game controller']] }),
      t.game && !t.node ? h('p', { class: 'note' }, 'Only through a node. Over the home network they stay a remote.') : t.game ? h('p', { class: 'note' }, 'One at a time: the one used last.') : null),
    !may ? null : asking ? confirmBox({ id: 'rmtv-' + t.id, title: 'Remove ' + t.name + '?', why: (there ? 'Devices that play there go by the default again. ' : '') + 'To use it again you pair it again. Remove Blueteeth from the TV’s own list of accessories too.', yes: 'Remove', onYes: remove, onNo: () => ask(false) })
      : h('div', { class: 'wrap gap8' },
        h('button', { type: 'button', class: 'act', 'aria-label': 'Edit ' + t.name, onclick: () => { store.ui.tvEdit = { id: t.id, name: t.name, host: null, first: !!t.network_first }; store.saved.tvs = undefined; emit(); } }, 'Edit…'),
        t.node && t.bluetooth !== 'none' ? null : h('button', { type: 'button', class: 'act', onclick: () => open({ way: 'node', tv: t.id, node: t.node || null }) }, t.node ? 'Pair the node again…' : 'Add Bluetooth…'),
        t.network?.ready ? null : h('button', { type: 'button', class: 'act', onclick: () => open({ way: 'network', tv: t.id }) }, t.network ? 'Pair over the network again…' : 'Add home network…'),
        h('button', { type: 'button', class: 'act danger', 'aria-label': 'Remove ' + t.name, onclick: () => ask(true) }, 'Remove…')));
}

// ---------- what buttons do there ----------
const DOES = [
  ['Move and choose', [['key:52', 'Up'], ['key:51', 'Down'], ['key:50', 'Left'], ['key:4F', 'Right'], ['media:0041', 'Select'], ['media:0224', 'Back'], ['media:0223', 'Home'], ['media:0040', 'Menu'], ['media:0221', 'Search']]],
  ['Play', [['media:00CD', 'Play or pause'], ['media:00B0', 'Play'], ['media:00B1', 'Pause'], ['media:00B7', 'Stop'], ['media:00B4', 'Rewind'], ['media:00B3', 'Fast forward'], ['media:00B6', 'Previous'], ['media:00B5', 'Next'], ['media:0061', 'Subtitles']]],
  ['Sound and TV', [['media:00E9', 'Volume up'], ['media:00EA', 'Volume down'], ['media:00E2', 'Mute'], ['media:009C', 'Channel up'], ['media:009D', 'Channel down'], ['media:008D', 'TV guide'], ['media:0060', 'Info'], ['media:0030', 'Power'], ['media:0034', 'Sleep']]],
  ['Keys', [['key:28', 'Enter'], ['key:2C', 'Space'], ['key:2A', 'Backspace']]],
];
const doesName = (v) => (v === 'none' ? 'Nothing' : (DOES.flatMap(([, all]) => all).find(([x]) => x === v) || [v, buttonName(v)])[1]);
// A controller's usual ones (service/devices/src/tv.rs).
const USUAL = { A: 'media:0041', B: 'media:0224', X: 'media:0221', Y: 'media:00E2', Guide: 'media:0223', Start: 'media:00CD', Back: 'media:0040', LB: 'media:00B4', RB: 'media:00B3', LT: 'media:00EA', RT: 'media:00E9', Up: 'key:52', Down: 'key:51', Left: 'key:50', Right: 'key:4F', LS: 'none', RS: 'none' };
// Read as a controller, so its buttons are known; any other's are learned by pressing them.
const known = (d) => xboxOption(d) !== 'none';
const canMap = (d) => !isSound(d) && !d.phone;

export const tvButtonsOf = (address) => { store.ui.tvKeysFor = address; };

function buttonsPanel(st) {
  const here = (d) => !String(d.settings?.computer || '').startsWith('tv:');
  const devices = visibleDevices(st).filter(canMap).sort((a, b) => here(a) - here(b) || devLabel(a).localeCompare(devLabel(b)));
  if (!devices.length) return null;
  const d = devices.find((x) => x.address === store.ui.tvKeysFor) || devices[0];
  const set = d.settings?.tv_keys || {};
  const save = (keys) => patchDevice(d.address, { tv_keys: keys });
  const pick = (button, usual) => {
    const value = set[button] || '';
    const other = value && value !== 'none' && !DOES.some(([, all]) => all.some(([v]) => v === value));
    return choose({ id: 'tk-' + button.replace(':', '-'), label: 'What ' + name(button) + ' does', value, disabled: !isAdmin(), onPick: (v) => { if (!v) store.ui.tvKeysNew = null; save({ [button]: v }); },
      options: [['', usual], ['none', 'Nothing'], ...(other ? [[value, doesName(value)]] : []), ...DOES] });
  };
  const pad = known(d);
  const name = (button) => (button.startsWith('pad:') ? buttonLabel(button.slice(4)) : buttonName(button, d.kind === 'mouse'));
  const row = (button, usual) => h('div', { class: 'btnrow' + (set[button] ? ' remapped' : ''), 'data-key': button }, h('label', { for: 'tk-' + button.replace(':', '-'), class: 'strong500' }, name(button)), pick(button, usual));
  const like = devices.filter((x) => x !== d && Object.keys(x.settings?.tv_keys || {}).length && known(x) === pad && (pad || x.kind === d.kind));
  const copy = (from) => { const other = devices.find((x) => x.address === from); if (other) save({ ...Object.fromEntries(Object.keys(set).map((k) => [k, ''])), ...other.settings.tv_keys }); };
  const changed = Object.keys(set).length;
  return h('section', { class: 'panel c-br grow2 detail stackg', 'aria-labelledby': 'tk-h' },
    h('div', { class: 'between wrap gap12' }, h('h2', { id: 'tk-h', class: 'h2' }, 'What buttons do on a TV box'), savedBadge(store, 'device:' + d.address)),
    h('div', { class: 'cols' },
      h('div', { class: 'colc' }, h('label', { for: 'tk-dev', class: 'lbl block' }, 'Device'),
        choose({ id: 'tk-dev', label: 'Device', view: true, value: d.address, onPick: (v) => { stopQuick(); store.ui.tvKeysNew = null; store.ui.tvKeysFor = v; emit(); }, options: devices.map((x) => [x.address, devLabel(x)]) }),
        h('p', { class: 'note' }, 'Each device has its own. They count on every TV box, and nowhere else.')),
      like.length && isAdmin() ? h('div', { class: 'colc' }, h('label', { for: 'tk-copy', class: 'lbl block' }, 'Copy from'),
        choose({ id: 'tk-copy', label: 'Copy from', value: '', onPick: copy, options: [['', 'Choose…'], ...like.map((x) => [x.address, devLabel(x)])] })) : null),
    pad ? [h('p', { class: 'sm muted nomar' }, 'While controllers are a remote. Changed ones are marked; the first choice is the usual one. The left stick always moves. A button profile counts first.'),
      h('div', { class: 'btnmap' }, BUTTON_IDS.map((b) => row('pad:' + b, doesName(USUAL[b]))))]
      : learned(d, set, row),
    saveFailed(store, 'device:' + d.address),
    changed && isAdmin() ? h('div', null, h('button', { type: 'button', class: 'act', onclick: () => { store.ui.tvKeysNew = null; save(Object.fromEntries(Object.keys(set).map((k) => [k, '']))); } }, 'All as usual again')) : null);
}

// A remote's or keyboard's buttons: those that were changed, and the one just pressed.
function learned(d, set, row) {
  const l = store.ui.quickListen;
  const on = l && l.address === d.address;
  const fresh = store.ui.tvKeysNew?.address === d.address ? store.ui.tvKeysNew.button : null;
  const all = [...new Set([...Object.keys(set), ...(fresh ? [fresh] : [])])];
  const learn = () => listenQuick(d.address, (pressed) => { store.ui.tvKeysNew = { address: d.address, button: pressed[0] }; emit(); });
  return [
    all.length ? h('div', { class: 'btnmap' }, all.map((b) => row(b, 'As usual'))) : h('p', { class: 'sm muted nomar' }, 'Every button does its usual work.'),
    on && !l.error
      ? h('div', { class: 'wrap gap8 center' }, h('span', { class: 'spin', 'aria-hidden': 'true' }), h('span', { class: 'sm', role: 'status' }, 'Press the button on ' + devLabel(d) + ' now, then let go…'), h('button', { type: 'button', class: 'act', onclick: () => { stopQuick(); emit(); } }, 'Stop'))
      : isAdmin() ? h('div', null, h('button', { type: 'button', class: 'act', disabled: !d.connected, onclick: learn }, 'Change a button…')) : null,
    on && l.error ? h('p', { class: 'sm bad nomar', role: 'alert' }, l.error) : null,
    h('p', { class: 'note' }, d.connected ? 'Buttons that send infrared, and a voice button, can’t be found this way: Blueteeth never hears them.' : 'Wake it to change a button: you press the one you mean.')];
}

export default function tvsPage({ chip }) {
  const st = store.state;
  const list = all(st);
  const f = store.ui.tvAdd;
  return h('main', { class: 'main' }, h('section', { class: 'panel c-tl grow2 detail', 'aria-labelledby': 'tv-h' },
    h('div', { class: 'phead wrap nomar' }, h('h1', { id: 'tv-h', class: 'h1' }, 'TV boxes'), chip(), h('span', { class: 'push' }, f || store.saved.tvs?.state === 'error' ? null : savedBadge(store, 'tvs'))),
    h('p', { class: 'nomar' }, 'Use controllers, keyboards, mice and Bluetooth remotes with a Google TV or Android TV box, without plugging anything into it. ', h('a', { class: 'link', href: '#/guide/tv' }, 'How it works')),
    store.ui.tvBack ? notice(store.ui.tvBack + '’s node wasn’t connected, so it still has the box, which comes back to this list with it. Remove it again then.') : null,
    list.length ? h('ul', { class: 'qslist' }, list.map((t) => card(st, t))) : null,
    f ? addForm(st, f) : store.ui.tvEdit ? null : saveFailed(store, 'tvs'),
    f || !isAdmin() ? null : h('div', null, h('button', { type: 'button', class: 'pri', disabled: list.length >= MAX_TVS, onclick: () => open({}) }, 'Add a TV box'))),
    list.length ? buttonsPanel(st) : null);
}
