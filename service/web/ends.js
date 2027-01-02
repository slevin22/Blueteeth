// TVs and consoles: where devices can play besides the PCs, as the Devices page lists them and shows one
// (docs/gui-plan.md §3.2). A TV box is its own thing (pages/tvs.js). A console is what one or more nodes are
// controllers of, by USB or Bluetooth; nodes the owner said are on one console are one here. One can have both ways
// (service: web/console_ways.rs): `players` are its Bluetooth nodes then, and `usb` the serials of those plugged in.
import { store, emit, patchDevice, saveConsole, removeConsole, setNodeSettings, isAdmin } from './api.js';
import { h, mark, choose, group, note, confirmBox, saveFailed, savedBadge, devLabel, visibleDevices, nodeBySerial, nodeLabel, consoles, consoleOf, cantPlayOn, isPadNode, isSound, icon } from './dom.js';
import { listing } from './listing.js';
import { linkTo } from './links.js';
import { padCard } from './pads.js';
import { usbPort } from './node-page.js';
import { presetOf } from './pages/consoles.js';
import { tvPage, tvLabel } from './pages/tvs.js';
import { closeButton } from './pages/devtable.js';

export const KINDS = [['switch', 'Nintendo Switch'], ['switch2', 'Nintendo Switch 2'], ['tv', 'TV'], ['pc', 'PC'], ['other', 'Something else']];
const PICS = {
  tv: 'M3 6h18v12H3zM8 21h8M10 3l2 3 2-3', pc: 'M5 5h14v10H5zM2 19h20l-2-4H4z',
  console: 'M10 3H7.5A3.5 3.5 0 0 0 4 6.5v11A3.5 3.5 0 0 0 7.5 21H10zM14 3h2.5A3.5 3.5 0 0 1 20 6.5v11a3.5 3.5 0 0 1-3.5 3.5H14zM7 8.5h.01M17 14.5h.01',
};
export const endIcon = (e, size = 22) => icon(PICS[e.tv ? 'tv' : e.kind] || PICS.console, size);

// Whether a console is there by this node, and on.
export const wayLive = (st, serial) => { const n = nodeBySerial(st, serial); return isPadNode(n) ? n.pad?.link === 'connected' : !!n?.console?.connected && (n.console.awake ?? n.console.on) !== false; };

// Every TV and console: { id, name, tv | players: the nodes' places (dom.js consoles), kind, on }.
export function ends(st) {
  const all = consoles(st);
  const one = (id, players, c) => {
    const pad = players.some((p) => p.pad), usb = (c?.usb || []).filter((s) => nodeBySerial(st, s));
    const n = nodeBySerial(st, players[0].id.slice(5));
    const preset = !pad && n ? presetOf(st, n) : null;
    const kind = c?.kind || (/^switch2?$/.test(preset?.id || '') ? preset.id : 'other');
    return { id, named: c?.id || null, name: c?.name || players[0].name, kind, players, pad, usb, first: c?.bluetooth_first ? 'bluetooth' : 'usb',
      label: c && kind !== 'other' ? KINDS.find(([k]) => k === kind)[1] : preset?.name || (pad ? 'Console, TV or PC' : 'Console'),
      on: usb.some((s) => wayLive(st, s)) || players.some((p) => (p.pad || usb.length ? wayLive(st, p.id.slice(5)) : p.state === 'connected')),
      reached: (usb.length ? (c.bluetooth_first ? 'Bluetooth first, then USB' : 'USB first, then Bluetooth') : pad ? 'Bluetooth' : 'USB') + (players.length > 1 ? ', ' + players.length + ' players' : '') };
  };
  const named = (st.console_names || []).map((c) => { const players = c.nodes.map((s) => all.find((p) => p.id === 'node:' + s)).filter(Boolean); return players.length ? one('con:' + c.id, players, c) : null; }).filter(Boolean);
  const alone = all.filter((p) => !consoleOf(st, p.id.slice(5))).map((p) => one(p.id, [p], null));
  const boxes = (st.tvs || []).map((t) => ({ id: 'tv:' + t.id, tv: true, t, name: t.name, kind: 'tv', label: tvLabel(t), on: !!t.ready,
    reached: t.node && t.network ? (t.network_first ? 'Home network first, then Bluetooth' : 'Bluetooth first, then home network') : t.node ? 'Bluetooth' : 'Home network' }));
  return boxes.concat(named, alone);
}
// The page of the TV or console that the place `id` (as "Plays on" has it) is, or null.
export const endOf = (st, id) => ends(st).find((e) => e.id === id || (e.players || []).some((p) => p.id === id) || (e.usb || []).some((s) => 'node:' + s === id)) || null;
export const endHref = (e) => '#/devices/' + encodeURIComponent(e.id);
const placesOf = (e) => (e.tv ? [e.id] : e.players.map((p) => p.id));
const setHere = (st, e) => { const ids = placesOf(e); return visibleDevices(st).filter((d) => ids.includes(d.settings?.computer)); };

// ---------- the table ----------
export function endsTable(st, cur) {
  const rows = ends(st).map((e) => ({ e, there: setHere(st, e) }));
  const columns = [
    { id: 'name', label: 'Name', fixed: true, of: (r) => r.e.name, cell: (r) => h('div', { class: 'iconrow' }, endIcon(r.e), h('div', { class: 'grow0' },
      h('a', { id: 'dl-' + r.e.id, class: 'dlink strong500 wrapany', href: r.e.id === cur ? '#/devices' : endHref(r.e), 'aria-expanded': r.e.id === cur ? 'true' : 'false' }, r.e.name), h('span', { class: 'block sm muted' }, r.e.label))) },
    { id: 'status', label: 'Status', fixed: true, of: (r) => (r.e.on ? 0 : 1), cell: (r) => h('span', { class: 'inl' }, mark(r.e.on ? 'live' : 'asleep'), h('span', { class: r.e.on ? null : 'muted' }, r.e.on ? 'Connected' : 'Off or asleep')) },
    { id: 'reached', label: 'Reached by', of: (r) => r.e.reached, cell: (r) => r.e.reached },
    { id: 'there', label: 'Playing there', of: (r) => r.there.length || null, cell: (r) => (r.there.length ? r.there.map(devLabel).join(', ') : h('span', { class: 'muted' }, 'Nothing')) },
  ];
  return listing({ id: 'ends', rows, key: (r) => r.e.id, columns, name: (r) => r.e.name, noun: 'TVs and consoles', find: 'Search by name or device', sort: 'name', cur, cls: 'lt',
    words: (r) => [r.e.name, r.e.label, r.e.reached, ...r.there.map(devLabel)].join(' '),
    filters: [{ id: 'kind', label: 'Kind', all: 'Any kind', options: [...new Set(rows.map((r) => r.e.label))].map((k) => [k, k]), test: (r, v) => r.e.label === v },
      { id: 'on', label: 'Status', all: 'Any status', options: [['on', 'Connected'], ['off', 'Off or asleep']], test: (r, v) => r.e.on === (v === 'on') }],
    groups: [['kind', 'kind', (r) => r.e.label], ['reached', 'how it’s reached', (r) => r.e.reached.split(/,| first/)[0]], ['status', 'status', (r) => (r.e.on ? 'Connected' : 'Off or asleep')]] });
}

// ---------- one of them ----------
export const endTop = (e) => [
  h('a', { class: 'back', href: '#/devices' }, '← All devices'),
  h('h2', { id: 'end-h', class: 'sr', 'data-focus': '' }, e.name),
  h('div', { class: 'between wrap gap12' }, h('span', { class: 'bigicon' + (e.on ? ' on' : ' off'), 'aria-hidden': 'true' }, endIcon(e, 40)),
    h('div', { class: 'grow' }, h('label', { for: 'end-name', class: 'lbl block' }, 'Name'),
      h('input', { id: 'end-name', class: 'fld bigname', value: e.own, maxlength: 40, disabled: !e.may, autocomplete: 'off', onchange: (ev) => { const v = ev.target.value.trim(); if (v && v !== e.own) e.save(v); } }),
      h('p', { class: 'status' }, e.kind + (e.on ? ', connected' : ', off, asleep or out of reach'))),
    savedBadge(store, e.key), closeButton())];

// The devices set to play at `spots` (as Plays on has them), with the way to add and take off.
export function playingThere(st, spots, label) {
  const ids = spots.map((p) => p.id);
  const here = visibleDevices(st).filter((d) => ids.includes(d.settings?.computer));
  // A device goes to the first of its nodes that nobody plays through.
  const spotFor = (d) => spots.find((p) => !cantPlayOn(st, d, p) && !here.some((x) => x.settings.computer === p.id)) || spots.find((p) => !cantPlayOn(st, d, p));
  const others = visibleDevices(st).filter((d) => !here.includes(d) && !isSound(d) && !(d.pair_with && here.some((x) => x.address === d.pair_with)));
  const why = (d) => (spotFor(d) ? null : spots.map((p) => cantPlayOn(st, d, p)).find(Boolean));
  return [h('h3', { class: 'h3 part' }, 'Playing there'),
    here.length ? h('ul', { class: 'qslist' }, here.map((d) => h('li', { class: 'qscard', 'data-key': d.address },
      h('div', { class: 'grow' }, linkTo('#/devices/' + d.address, devLabel(d), label, { cls: 'link strong500' }), spots.length > 1 ? h('p', { class: 'sm muted nomar' }, 'Player ' + (ids.indexOf(d.settings.computer) + 1)) : null),
      h('span', { class: 'inl sm' }, mark(d.connected ? 'live' : 'asleep'), d.connected ? 'Connected' : 'Asleep'),
      h('button', { type: 'button', class: 'act', 'aria-label': 'Take ' + devLabel(d) + ' off ' + label, onclick: () => patchDevice(d.address, { computer: 'default' }) }, 'Take off'))))
      : h('p', { class: 'sm muted nomar' }, 'Nothing yet.'),
    others.length ? h('div', null, h('label', { for: 'end-add', class: 'lbl block' }, 'Play here too'),
      choose({ id: 'end-add', label: 'Play here too', value: '', onPick: (a) => { const d = others.find((x) => x.address === a); const p = d && spotFor(d); if (p) patchDevice(d.address, { computer: p.id }); },
        options: [['', 'Choose a device…'], ...others.map((d) => [d.address, devLabel(d), why(d)])] })) : null];
}

// Names a console, or changes its name, kind or nodes. One without a name is its node's until then.
const keep = (e, change) => saveConsole(e.named, e.named ? change : { name: e.name.slice(0, 40), kind: e.kind, nodes: e.players.map((p) => p.id.slice(5)), ...change })
  .then((r) => { if (r?.id && !e.named) location.hash = '#/devices/con:' + r.id; });

// A node stops being a console's.
async function letGo(e, serial) {
  if (!await setNodeSettings(serial, { usb_port: 'computer' }) || !e.named) return;
  const nodes = e.players.map((p) => p.id.slice(5)).filter((s) => s !== serial), usb = e.usb.filter((s) => s !== serial);
  await saveConsole(e.named, nodes.length ? { nodes, usb } : { nodes: usb, usb: [] });
}
// The console is forgotten, with all its nodes.
async function forget(e) {
  for (const s of serialsOf(e)) if (!await setNodeSettings(s, { usb_port: 'computer' })) return;
  if (e.named) await removeConsole(e.named);
  location.hash = '#/devices';
}
const serialsOf = (e) => e.players.map((p) => p.id.slice(5)).concat(e.usb);

// ---------- reached both ways ----------
// What saving `e` and a console or node reached the other way as one takes.
export const joined = (e, serials, pad) => {
  const own = e.players.map((p) => p.id.slice(5));
  return pad ? (e.pad ? { nodes: own.concat(serials), usb: e.usb } : { nodes: serials, usb: own }) : { nodes: own, usb: e.usb.concat(serials) };
};
// Which way goes first, or what it could be made one with.
function waysPart(st, e, may) {
  if (e.usb.length) {
    const by = e.usb.some((s) => wayLive(st, s)) && !(e.first === 'bluetooth' && e.players.some((p) => wayLive(st, p.id.slice(5)))) ? 'USB' : e.players.some((p) => wayLive(st, p.id.slice(5))) ? 'Bluetooth' : null;
    return h('div', null, h('p', { class: 'lbl' }, 'Use first'),
      group({ label: 'Which way to use first', disabled: !may, value: e.first, onPick: (first) => saveConsole(e.named, { bluetooth_first: first === 'bluetooth' }), options: [['usb', 'USB'], ['bluetooth', 'Bluetooth']] }),
      note((e.first === 'usb' ? 'Bluetooth is used only while the console isn’t on by USB, such as out of its dock.' : 'USB is used only while Bluetooth isn’t connected.') + (by ? ' Using ' + by + ' now.' : ' It’s off, asleep or out of reach now.')),
      note('Blueteeth changes over by itself, which takes some seconds. The console may ask for the controller again then: press a button on it.'),
      e.players.some((p) => p.only) ? note('A node that passes one device on as it is always uses Bluetooth.') : null);
  }
  const others = may ? ends(st).filter((o) => !o.tv && o.id !== e.id && o.pad !== e.pad && !o.usb.length && (e.pad ? o : e).players.length <= 4) : [];
  if (!others.length) return null;
  return h('div', null, h('label', { for: 'end-same', class: 'lbl block' }, 'Is it also one of these?'),
    choose({ id: 'end-same', label: 'Is it also one of these?', value: '', options: [['', 'No'], ...others.map((o) => [o.id, o.name + ', by ' + (o.pad ? 'Bluetooth' : 'USB')])],
      onPick: (id) => { const o = others.find((x) => x.id === id); if (o) keep(e, joined(e, serialsOf(o), o.pad)); } }),
    note('For one console reached both ways, such as a Switch by USB in its dock and by Bluetooth out of it. They become one here, and you choose which way goes first.'));
}

function consolePage(st, e) {
  const may = isAdmin();
  const asking = store.ui.endForget === e.id;
  const ask = (on) => { store.ui.endForget = on ? e.id : null; emit(); };
  const node = (p) => nodeBySerial(st, p.id.slice(5));
  const offline = serialsOf(e).filter((s) => !nodeBySerial(st, s)?.plugged_in);
  const body = (n) => (isPadNode(n) ? padCard(st, n) : usbPort(st, n, n.settings || { keys: [] }, (o) => setNodeSettings(n.serial, o)));
  return h('section', { class: 'panel c-tr detail stackg', 'aria-labelledby': 'end-h', 'data-key': e.id },
    endTop({ ...e, own: e.name, may, kind: e.label, key: 'console', save: (name) => keep(e, { name }) }),
    playingThere(st, e.players, e.name),
    h('h3', { class: 'h3 part' }, 'What it is'),
    h('div', null, choose({ label: 'What it is', value: e.named ? e.kind : '', disabled: !may, onPick: (kind) => keep(e, { kind }), options: [...(e.named ? [] : [['', 'Not said yet']]), ...KINDS] }),
      note('For its picture and name here only.' + (e.pad ? ' Blueteeth can’t tell what is at the other end.' : ''))),
    h('h3', { class: 'h3 part' }, 'How it’s reached'),
    waysPart(st, e, may),
    e.usb.map((s) => { const n = nodeBySerial(st, s); return h('div', { class: 'raisedbox stackg', 'data-key': 'usb:' + s },
      h('div', { class: 'between wrap gap8' }, h('p', { class: 'strong500 nomar' }, 'By USB: ', linkTo('#/nodes/' + encodeURIComponent(s), nodeLabel(n), e.name)),
        may ? h('button', { type: 'button', class: 'act', title: 'It shows as a console of its own again', onclick: () => saveConsole(e.named, { usb: e.usb.filter((x) => x !== s) }) }, 'Separate') : null),
      n.plugged_in ? may ? body(n) : null : h('p', { class: 'sm muted nomar' }, 'The node is offline. In a dock without power that’s normal.')); }),
    e.pad ? note('By Bluetooth, each player needs a node of its own.') : null,
    e.players.map((p, i) => { const n = node(p); return n ? h('div', { class: 'raisedbox stackg', 'data-key': p.id },
      h('div', { class: 'between wrap gap8' }, h('p', { class: 'strong500 nomar' }, e.players.length > 1 ? 'Player ' + (i + 1) + ': ' : e.usb.length ? 'By Bluetooth: ' : 'Node: ', linkTo('#/nodes/' + encodeURIComponent(n.serial), nodeLabel(n), e.name)),
        may && (e.players.length > 1 || e.usb.length) ? h('button', { type: 'button', class: 'act danger', disabled: !n.plugged_in, onclick: () => letGo(e, n.serial) }, e.players.length > 1 ? 'Remove this player' : 'Remove') : null),
      n.plugged_in ? may ? body(n) : null : h('p', { class: 'sm muted nomar' }, 'The node is offline, so nothing plays there.')) : null; }),
    may && e.pad && e.players.length < 8 ? h('div', null, linkTo('#/pair/console', 'Add a player…', e.name, { cls: 'act', before: () => { store.ui.conPair = { way: 'bluetooth', join: e.id }; } })) : null,
    saveFailed(store, 'console'),
    may ? h('div', { class: 'actions' }, asking ? confirmBox({ id: 'fgcon', title: 'Forget ' + e.name + '?', yes: 'Forget',
      why: (serialsOf(e).length > 1 ? 'Its nodes restart and are' : 'Its node restarts and is') + ' normal again, and devices that play there play on a PC, or wait.' + (e.pad ? ' Remove the controller from its own list too.' : ''),
      onYes: () => { ask(false); forget(e); }, onNo: () => ask(false) })
      : h('button', { type: 'button', class: 'act danger right', disabled: !!offline.length, title: offline.length ? (serialsOf(e).length > 1 ? 'All its nodes have' : 'Its node has') + ' to be connected' : null, onclick: () => ask(true) }, 'Forget…')) : null);
}

export const endPage = (st, e) => (e.tv ? tvPage(st, e.t) : consolePage(st, e));
