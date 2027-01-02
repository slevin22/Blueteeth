// TV boxes (docs/tv-plan.md): adding one (Devices → Pair), its own page in Devices, and what a device's buttons do on
// one (on the device's page). They're reached through a node that is the box's Bluetooth remote, or over the home
// network; what each kind has is in TV.
import { buttonLabel, BUTTON_IDS } from './buttons.js';
import { xboxOption } from './devices.js';
import { buttonName } from './quick.js';
import { store, emit, patchDevice, listenQuick, stopQuick, isAdmin, pairTvNode, findTvs, pairTvNet, saveTv, removeTv } from '../api.js';
import { linkTo } from '../links.js';
import { playingThere, endTop } from '../ends.js';
import { remoteButton } from './playphone.js';
import { h, saveFailed, notice, confirmBox, group, choose, nodeLabel, nodeBySerial, realNodes, devLabel, visibleDevices, isSound } from '../dom.js';

const MAX_TVS = 16;

// Each kind (service/config/src/tvs.rs). `node`: where to pair a node on it, if it takes one; `net`: what to know of the
// home network's way, if there is one; `code`: what its code looks like; `allow`: it asks on its screen instead;
// `where`: where its address is; `tried`: on a real one.
const ON_SCREEN = 'The TV asks on its screen whether to allow this: choose Allow with its own remote. It waits for a minute.';
export const TV = {
  google: { name: 'Google TV or Android TV', games: true, tried: true, node: 'Settings → Remotes & Accessories → Pair accessory',
    net: 'Over the home network there is no mouse and no game controller, and some apps ignore these keys (Netflix is said to). Bluetooth through a node does more.',
    code: [6, 'Six characters: digits and the letters A to F.'], where: 'Settings → Network & Internet, your network' },
  apple: { name: 'Apple TV', node: 'Settings → Remotes and Devices → Bluetooth',
    nodeSays: 'An Apple TV sees the node as a keyboard: controllers are remotes there, and a mouse does nothing.',
    net: 'Over the home network you can move, choose, play and change the volume. Typing, search and mute need Bluetooth.',
    code: [4, 'Four digits. A wrong one ends the pairing, and you start again.'], once: true, where: 'Settings → Network',
    more: 'If it refuses: Settings → AirPlay and HomeKit → Allow Access, and choose Anyone on the Same Network.' },
  samsung: { name: 'Samsung TV', tv: true, net: 'For Samsung TVs of 2016 and later. Only keys work: no mouse, no typing and no game controller. Blueteeth can’t turn the TV on.', allow: ON_SCREEN, where: 'Settings → General → Network → Network Status → IP Settings' },
  lg: { name: 'LG TV', tv: true, net: 'For LG TVs with webOS. Only keys work: no mouse, no typing and no game controller. Blueteeth can’t turn the TV on.', allow: ON_SCREEN, where: 'Settings → Network, your network',
    more: 'If it refuses, look for LG Connect Apps in its network settings and turn it on.' },
  hisense: { name: 'Hisense TV (VIDAA)', tv: true, net: 'Only older Hisense TVs with VIDAA work: many from 2022 on let in nothing but Hisense’s own app. If yours has Google TV, Roku or Fire TV, choose that instead. Only keys work: no mouse, no typing and no game controller.',
    code: [4, 'Four digits.'], where: 'Settings → Network → Network Information' },
  roku: { name: 'Roku', net: 'Only keys work: no mouse, no typing and no game controller. It needs no pairing, but a setting on the Roku: Settings → System → Advanced system settings → Control by mobile apps, Enabled. Roku’s rules for developers don’t allow other companies’ products to send it keys, so Roku may stop this.', where: 'Settings → Network → About' },
  firetv: { name: 'Fire TV', games: true, node: 'Settings → Controllers & Bluetooth Devices → Other Bluetooth Devices → Add' },
};
const kindOf = (t) => (TV[t?.kind] ? t.kind : 'google');
// Only said of what nobody has tried: it's made from what others found out.
const untried = (k) => (k.tried ? null : notice('Not tried on a real ' + k.name.replace(/ \(.*/, '') + ' yet, so it may not work. If it doesn’t, tell us what happened.', 'info'));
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
  return 'Home network' + from + (n.host ? ', ' + n.host : '') + ': ' + (n.ready ? 'ready' : 'not connected' + (n.problem ? ' (' + n.problem + ')' : ''));
}

// ---------- adding one ----------
const open = (f) => { store.ui.tvAdd = { kind: 'google', way: 'node', tv: null, node: null, sent: false, seen: false, found: null, host: '', code: null, busy: null, ...f }; store.saved.tvs = undefined; emit(); };
function close() {
  const f = store.ui.tvAdd;
  store.ui.tvAdd = null;
  if (f?.sent) pairTvNode(f.node, { action: 'stop' });
  if (f?.code != null || f?.busy === 'pair') pairTvNet({ stop: true });
  emit();
}
// Runs `what` for the form `f`, which may have been closed meanwhile.
async function run(f, busy, what) {
  f.busy = busy; store.saved.tvs = undefined; emit();
  const r = await what();
  f.busy = null; emit();
  return store.ui.tvAdd === f ? r : null;
}

// The box that was added: the network's answer names it; over Bluetooth it's the node's.
const added = (st, f) => f.tv || f.made || all(st).find((t) => t.node === f.node)?.id;
// Nodes that can be a remote, and aren't another box's. A console's node, which is rarely meant, comes last.
const freeNodes = (st, f) => realNodes(st).filter((n) => n.plugged_in && n.tv && !all(st).some((t) => t.node === n.serial && t.id !== f.tv)).sort((a, b) => !!a.console - !!b.console);

function byNode(st, f) {
  const nodes = freeNodes(st, f);
  const serial = nodes.some((n) => n.serial === f.node) ? f.node : nodes[0]?.serial;
  const n = nodeBySerial(st, f.sent ? f.node : serial);
  const state = n?.tv?.state;
  if (f.sent && state === 'pairing') f.seen = true;
  const full = f.sent && !!n?.tv?.full;
  if (f.seen && ['away', 'connected', 'ready'].includes(state)) { f.sent = false; f.done = true; }
  if (f.done) return [notice('Paired. Now choose it under Plays on, for each device that should control it.', 'info'), h('div', null, h('button', { type: 'button', class: 'pri', onclick: () => { store.ui.tvAdd = null; emit(); const t = added(st, f); if (t) location.hash = '#/devices/tv:' + t; } }, 'Done'))];
  const start = async () => { f.node = serial; f.seen = false; if (await run(f, 'pair', () => pairTvNode(serial, { action: 'pair', ...(f.tv ? { tv: f.tv } : { kind: f.kind }) }))) { f.sent = true; emit(); } };
  if (f.sent && !full && !(f.seen && state !== 'pairing')) {
    return [h('div', { role: 'status' }, h('p', null, 'On the TV, open ', h('b', null, TV[f.kind].node), ' and choose ', h('b', null, n ? nodeLabel(n) : 'the node'), '. It waits for 3 minutes.')),
      h('div', null, h('button', { type: 'button', class: 'act', onclick: close }, 'Stop'))];
  }
  if (!nodes.length) return [notice('No node can do it now. It takes a Pico node or a software node with firmware 0.25.0 that isn’t another box’s remote, connected and within a few metres of the TV. An ESP32 node can’t.', 'info')];
  return [
    full ? notice('This node has no room for a TV box: it keeps all the Bluetooth LE pairings it can. Forget a device you no longer use, then try again.') : f.sent ? notice('No TV box paired. Try again, with the node nearer to it.') : null,
    h('div', null, h('label', { for: 'tv-node', class: 'lbl block' }, 'Node near the TV'),
      choose({ id: 'tv-node', label: 'Node near the TV', value: serial, onPick: (v) => { f.node = v; emit(); }, options: nodes.map((x) => [x.serial, nodeLabel(x)]) }),
      h('p', { class: 'note' }, 'It stays a normal node: its controllers keep working beside this. It can be one box’s remote.' + (TV[f.kind].nodeSays ? ' ' + TV[f.kind].nodeSays : ''))),
    h('div', { class: 'wrap gap8' }, h('button', { type: 'button', class: 'pri', disabled: !!f.busy, onclick: start }, 'Start pairing'), h('button', { type: 'button', class: 'act', onclick: close }, 'Cancel'))];
}

function byNetwork(st, f) {
  const look = async () => { const r = await run(f, 'look', () => findTvs(f.kind)); if (r) { f.found = r.tvs || []; emit(); } };
  const k = TV[f.kind];
  const called = (name) => (f.tv ? { tv: f.tv } : name ? { name: name.slice(0, 40) } : {});
  const ask = async (host, name) => {
    const r = await run(f, 'pair', () => pairTvNet({ host, kind: f.kind, ...called(name) }));
    if (r?.id) { f.made = r.id; f.done = true; emit(); } else if (r) { f.code = ''; f.name = name || null; emit(); }
  };
  const finish = async (e) => {
    e.preventDefault();
    const made = await run(f, 'code', () => pairTvNet({ code: f.code, ...called(f.name) }));
    if (!made && k.once && /^\d{4}$/.test(f.code)) { f.code = null; emit(); } // it shows another one next time
    if (made) { f.made = made.id; f.code = null; f.done = true; emit(); }
  };
  if (f.done) return [notice('Paired. Now choose it under Plays on, for each device that should control it.', 'info'), h('div', null, h('button', { type: 'button', class: 'pri', onclick: () => { store.ui.tvAdd = null; emit(); const t = added(st, f); if (t) location.hash = '#/devices/tv:' + t; } }, 'Done'))];
  if (f.code != null) {
    return [h('form', { class: 'stack', onsubmit: finish }, h('div', null, h('label', { for: 'tv-code', class: 'lbl block' }, 'Code on the TV'),
      h('input', { id: 'tv-code', class: 'fld mono', 'data-focus': '', value: f.code, maxlength: k.code[0], autocomplete: 'off', spellcheck: 'false', oninput: (e) => { f.code = e.target.value; } }),
      h('p', { class: 'note' }, k.code[1])),
    h('div', { class: 'wrap gap8' }, h('button', { type: 'submit', class: 'pri', disabled: !!f.busy }, f.busy ? 'Pairing…' : 'Pair'), h('button', { type: 'button', class: 'act', onclick: close }, 'Cancel')))];
  }
  return [
    f.busy === 'pair' && k.allow ? h('p', { class: 'strong500 nomar', role: 'status' }, k.allow) : null,
    notice(k.net + ' ' + (st.computers?.this?.name || 'This PC') + ' sends the keys, so it has to be on.', 'info'),
    h('div', null, h('button', { type: 'button', class: 'pri', disabled: !!f.busy, onclick: look }, f.busy === 'look' ? 'Looking…' : 'Look for it')),
    f.found ? f.found.length ? h('div', { class: 'picklist' }, f.found.map((x) => h('button', { type: 'button', class: 'pickrow', 'data-key': x.host, disabled: !!f.busy || (!!x.tv && x.tv !== f.tv), onclick: () => ask(x.host, x.name) },
      h('span', { class: 'ell' }, x.name), h('span', { class: 'sm muted' }, x.tv ? 'added already' : x.host)))) : h('p', { class: 'sm' }, 'None answered. Turn it on, or type its address.') : null,
    h('form', { onsubmit: (e) => { e.preventDefault(); ask(f.host); } }, h('label', { for: 'tv-host', class: 'lbl block' }, 'Or its address'),
      h('div', { class: 'wrap gap8' }, h('input', { id: 'tv-host', class: 'fld mono', value: f.host, placeholder: '192.168.1.20', autocomplete: 'off', oninput: (e) => { f.host = e.target.value; } }),
        h('button', { type: 'submit', class: 'act', disabled: !!f.busy }, f.busy === 'pair' ? 'Asking the TV…' : 'Pair')),
      h('p', { class: 'note' }, 'On the TV: ' + k.where + '. If the address changes later, Blueteeth finds it again by itself, unless a router separates them.')),
    k.more ? h('p', { class: 'sm muted nomar' }, k.more) : null,
    h('div', null, h('button', { type: 'button', class: 'act', onclick: close }, 'Cancel'))];
}

function addForm(st, f) {
  const t = f.tv && tvById(st, f.tv);
  if (t) f.kind = kindOf(t);
  const k = TV[f.kind], started = f.sent || f.code != null || f.done || f.busy === 'pair';
  if (!k.node) f.way = 'network'; else if (!k.net) f.way = 'node';
  const body = f.way === 'node' ? byNode(st, f) : byNetwork(st, f); // first: it notices that pairing ended
  return h('div', { class: 'qsform', 'data-key': 'tv-add', role: 'group', 'aria-label': 'Add a TV' },
    h('h2', { class: 'h3' }, t ? 'Another way to reach ' + t.name : 'Add a TV'),
    started || t ? null : h('div', null, h('label', { for: 'tv-kind', class: 'lbl block' }, 'What it is'),
      choose({ id: 'tv-kind', label: 'What it is', value: f.kind, onPick: (kind) => { Object.assign(f, { kind, way: TV[kind].node ? 'node' : 'network', found: null }); store.saved.tvs = undefined; emit(); }, options: Object.entries(TV).map(([id, x]) => [id, x.name]) })),
    f.done ? null : untried(k),
    started || t || !k.node || !k.net ? null : group({ label: 'How to reach it', value: f.way, onPick: (way) => { f.way = way; store.saved.tvs = undefined; emit(); }, options: [['node', 'Bluetooth, through a node'], ['network', 'Home network']] }),
    body,
    saveFailed(store, 'tvs'));
}

// ---------- changing one ----------
// The form under Pair.
export function addTv(st) {
  if (all(st).length >= MAX_TVS && !store.ui.tvAdd) return notice('There can be ' + MAX_TVS + ' TV boxes. Forget one first.');
  return [h('p', { class: 'nomar' }, 'Use controllers, keyboards, mice and Bluetooth remotes with a TV or a TV box, without plugging anything into it. ', h('a', { class: 'link', href: '#/guide/tv' }, 'How it works')),
    store.ui.tvAdd ? addForm(st, store.ui.tvAdd) : h('div', null, h('button', { type: 'button', class: 'pri', onclick: () => open({}) }, 'Add a TV'))];
}

// What one is called beside its name.
export const tvLabel = (t) => (TV[kindOf(t)].tv ? 'TV' : 'TV box');

// Reached both ways: one of them goes first.
const both = (t) => !!t.node && !!t.network;

// A TV box's own page: who plays there, and how it's reached.
export function tvPage(st, t) {
  const f = store.ui.tvAdd?.tv === t.id ? store.ui.tvAdd : null;
  const may = isAdmin();
  const k = TV[kindOf(t)];
  const asking = store.ui.tvRemove === t.id;
  const ask = (on) => { store.ui.tvRemove = on ? t.id : null; emit(); };
  const there = st.devices.filter((d) => d.settings?.computer === 'tv:' + t.id).length;
  const remove = async () => { ask(false); const r = await removeTv(t.id); store.ui.tvBack = r && r.told === false ? t.name : null; if (r) location.hash = '#/devices'; else emit(); };
  const host = (v) => { const x = v.trim(); if (x && x !== t.network.host) saveTv(t.id, { host: x }); };
  const way = (text, serial) => h('li', null, h('span', null, text, serial && nodeBySerial(st, serial) ? [' ', linkTo('#/nodes/' + encodeURIComponent(serial), 'Open its node', t.name)] : null));
  return h('section', { class: 'panel c-tr detail stackg', 'aria-labelledby': 'end-h', 'data-key': 'tv-' + t.id },
    endTop({ id: 'tv:' + t.id, tv: true, name: t.name, own: t.name, may, on: t.ready, kind: tvLabel(t), save: (name) => saveTv(t.id, { name }), key: 'tvs' }),
    playingThere(st, [{ id: 'tv:' + t.id, name: t.name, tv: true, state: t.ready ? 'connected' : 'away' }], t.name),
    remoteButton(st, t),
    h('h3', { class: 'h3 part' }, 'How it’s reached'),
    h('ul', { class: 'plain' }, t.node ? way(bluetoothText(st, t), t.node) : null, t.network ? way(networkText(st, t)) : null),
    h('div', { class: 'cols' },
      t.network ? null : h('div', { class: 'colc' }, h('label', { for: 'tve-kind', class: 'lbl block' }, 'What it is'),
        choose({ id: 'tve-kind', label: 'What it is', value: kindOf(t), disabled: !may, onPick: (kind) => saveTv(t.id, { kind }), options: Object.entries(TV).filter(([, x]) => x.node).map(([id, x]) => [id, x.name]) })),
      both(t) ? h('div', { class: 'colc' }, h('p', { class: 'lbl' }, 'Use first'),
        group({ label: 'Which way to use first', disabled: !may, value: !!t.network_first, onPick: (first) => saveTv(t.id, { network_first: first }), options: [[false, 'Bluetooth'], [true, 'Home network']] }),
        h('p', { class: 'note' }, (t.network_first ? 'Bluetooth is used only while the home network doesn’t work. Over the home network a mouse does nothing, and controllers are only remotes.' : 'The home network is used only while Bluetooth doesn’t work.') + (t.way ? ' Using ' + (t.way === 'network' ? 'the home network' : 'Bluetooth') + ' now.' : ''))) : null,
      t.network && may ? h('div', { class: 'colc' }, h('label', { for: 'tve-host', class: 'lbl block' }, 'Address on the home network'),
        h('input', { id: 'tve-host', class: 'fld mono', value: t.network.host, autocomplete: 'off', spellcheck: 'false', onchange: (e) => host(e.target.value) }),
        h('p', { class: 'note' }, 'You rarely need to change it: a box that gets another address is found again by itself. It has to be the same box, as another one needs its own pairing.')) : null),
    f ? addForm(st, f) : !may ? null : h('div', { class: 'wrap gap8' },
      !k.node || (t.node && t.bluetooth !== 'none') ? null : h('button', { type: 'button', class: 'act', onclick: () => open({ way: 'node', tv: t.id, node: t.node || null }) }, t.node ? 'Pair the node again…' : 'Add Bluetooth…'),
      !k.net || t.network?.ready ? null : h('button', { type: 'button', class: 'act', onclick: () => open({ way: 'network', tv: t.id }) }, t.network ? 'Pair over the network again…' : 'Add home network…')),
    h('h3', { class: 'h3 part' }, 'What plays there'),
    !k.games ? h('p', { class: 'note nomar' }, 'Controllers are remotes here. What each button does is set on the device’s own page, under What its buttons do.') : h('div', null, h('p', { class: 'lbl' }, 'Controllers are'),
      group({ label: 'What controllers are on ' + t.name, disabled: !may, value: t.game, onPick: (game) => saveTv(t.id, { game }), options: [[false, 'A remote'], [true, 'A game controller']] }),
      h('p', { class: 'note' }, t.game && !t.node ? 'Only through a node. Over the home network they stay a remote.' : t.game ? 'One at a time: the one used last.' : 'What each button does here is set on the device’s own page, under What its buttons do.')),
    f ? null : saveFailed(store, 'tvs'),
    may ? h('div', { class: 'actions' }, asking ? confirmBox({ id: 'rmtv-' + t.id, title: 'Forget ' + t.name + '?', why: (there ? 'Devices that play there go by the default again. ' : '') + 'To use it again you pair it again. Remove Blueteeth from the TV’s own list of accessories too.', yes: 'Forget', onYes: remove, onNo: () => ask(false) })
      : h('button', { type: 'button', class: 'act danger right', onclick: () => ask(true) }, 'Forget…')) : null);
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

// What the device `d` does on a TV box, for its page; null where there's no TV box, or nothing to map.
export function tvButtons(st, d) {
  if (!all(st).length || !canMap(d)) return null;
  const set = d.settings?.tv_keys || {};
  const save = (keys) => patchDevice(d.address, { tv_keys: keys });
  const pad = known(d);
  const name = (button) => (button.startsWith('pad:') ? buttonLabel(button.slice(4)) : buttonName(button, d.kind === 'mouse'));
  const pick = (button, usual) => {
    const value = set[button] || '';
    const other = value && value !== 'none' && !DOES.some(([, list]) => list.some(([v]) => v === value));
    return choose({ id: 'tk-' + button.replace(':', '-'), label: 'What ' + name(button) + ' does', value, disabled: !isAdmin(), onPick: (v) => { if (!v) store.ui.tvKeysNew = null; save({ [button]: v }); },
      options: [['', usual], ['none', 'Nothing'], ...(other ? [[value, doesName(value)]] : []), ...DOES] });
  };
  const row = (button, usual) => h('div', { class: 'btnrow' + (set[button] ? ' remapped' : ''), 'data-key': button }, h('label', { for: 'tk-' + button.replace(':', '-'), class: 'strong500' }, name(button)), pick(button, usual));
  const like = visibleDevices(st).filter((x) => canMap(x) && x.address !== d.address && Object.keys(x.settings?.tv_keys || {}).length && known(x) === pad && (pad || x.kind === d.kind));
  const copy = (from) => { const other = like.find((x) => x.address === from); if (other) save({ ...Object.fromEntries(Object.keys(set).map((k) => [k, ''])), ...other.settings.tv_keys }); };
  const changed = Object.values(set).filter(Boolean).length;
  const there = String(d.settings?.computer || '').startsWith('tv:');
  return h('details', { class: 'bpart techbox', 'data-key': 'tvb-' + d.address, open: there || changed ? '' : null },
    h('summary', null, 'On a TV box: ' + (changed ? changed + ' changed' : 'as usual')),
    h('div', { class: 'stackg' },
      h('p', { class: 'note nomar' }, pad ? 'While controllers are a remote there. They count on every TV box, and nowhere else. The left stick always moves. A button profile counts first.' : 'They count on every TV box, and nowhere else.'),
      like.length && isAdmin() ? h('div', null, h('label', { for: 'tk-copy', class: 'lbl block' }, 'Copy from'),
        choose({ id: 'tk-copy', label: 'Copy from', value: '', onPick: copy, options: [['', 'Choose…'], ...like.map((x) => [x.address, devLabel(x)])] })) : null,
      pad ? h('div', { class: 'btnmap' }, BUTTON_IDS.map((b) => row('pad:' + b, doesName(USUAL[b])))) : learned(d, set, row),
      changed && isAdmin() ? h('div', null, h('button', { type: 'button', class: 'act', onclick: () => { store.ui.tvKeysNew = null; save(Object.fromEntries(Object.keys(set).map((k) => [k, '']))); } }, 'All as usual again')) : null));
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
