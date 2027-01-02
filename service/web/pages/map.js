// Home → Map (docs/gui-plan.md §3.2): everything there is and the way each device's input takes, as a picture (graph.js),
// by room, on the floor plan (plan.js), or in columns. What goes where is worked out in paths.js.
import { store, emit, looksOnly, isLimited, inputsOf } from '../api.js';
import { h, s, icon, group, choose, notice, num, savedBadge, saveFailed, playsAt, devLabel, cantPlayOn, placeName, isSound, seatWait, roomChoices, realNodes, nodeOf, nodeLabel, agoText } from '../dom.js';
import { isSoftware } from '../wifi.js';
import { deviceIcon, nodeIcon } from '../icons.js';
import { choices, playOn, wishLine } from '../places.js';
import { linkTo } from '../links.js';
import { ends, endHref, endIcon } from '../ends.js';
import { isCrowded } from './nodes.js';
import { openPreview, preview, previewBox } from '../rebalance.js';
import { HUB, view, setView, graphData, shown, steps, hopText, hopLine, networkText, isWeak, nameOf, hueOf, roomOf, roomName, canDrop, dropOn, nodesIn, isUp, through } from '../paths.js';
import { graphBox, arrange, zoom, refit, tidy, sent } from '../graph.js';
import { plan, planKey, planLayout, planUnder, planTools, planBox, planClick, planKeys, edits, clearPicks, hasPlan } from '../plan.js';

const LABEL = 'the map'; // as a page left from here names it on its way back
const wide = (text, short) => [h('span', { class: 'widetext' }, text), h('span', { class: 'shorttext' }, short)];
const btn = (text, onclick, more = {}) => h('button', { type: 'button', class: 'act', 'data-view': '', ...more, onclick }, text);
const ui = store.ui;
const pick = (k) => { ui.mapPick = k; clearPicks(); if (k && ui.rebalance?.open) ui.rebalance.open = false; emit(); };

// ---------- real input ----------
// Each device's number of inputs, asked from the servers a few times a second while the map shows them.
const counts = new Map();
let asking = null;
// A limited account isn't told of input (service: web/lan.rs).
const moveNow = () => (view.move === 'real' && isLimited() ? 'timer' : view.move);
function listen() {
  if (asking || moveNow() !== 'real') return;
  const ask = async () => {
    asking = null;
    if (moveNow() !== 'real' || !document.getElementById('gsvg') || !location.hash.startsWith('#/map')) { counts.clear(); return; }
    if (!document.hidden && store.live !== false) {
      const st = store.state, own = st.computers?.this?.id, pcs = new Set((st.computers?.cluster?.members || []).filter(isUp).map((m) => m.id)), from = new Set([own]);
      for (const d of st.devices) if (d.connected) for (const id of [playsAt(st, d), realNodes(st).find((n) => n.serial === nodeOf(d))?.held_by?.id]) if (pcs.has(id)) from.add(id);
      await Promise.all([...from].map(async (id) => {
        try {
          for (const [address, n] of Object.entries((await inputsOf(id === own ? null : id)).inputs || {})) {
            const k = id + address, was = counts.get(k);
            counts.set(k, n);
            if (was !== undefined && was !== n) sent(address);
          }
        } catch { /* that server is away, or too old */ }
      }));
      // Sound has no presses: it runs while it plays.
      for (const d of st.devices) if (d.sound?.state === 'playing') sent(d.address);
    }
    asking = setTimeout(ask, 220);
  };
  asking = setTimeout(ask, 220);
}

// ---------- what is chosen ----------
const box = (...kids) => h('div', { class: 'mapsel', 'data-key': 'mapbox-' + (ui.mapPick || '') }, ...kids);
const clear = () => btn('Clear', () => pick(null));
const openPage = (href, text = 'Open its page') => linkTo(href, text, LABEL, { cls: 'act' });

function deviceBox(st, d, ways) {
  const w = ways.find((x) => x.d.address === d.address), way = w && steps(st, w), all = choices(st), at = all.find((m) => m.id === playsAt(st, d));
  const say = !w ? 'Asleep. Its path shows once it has been connected.' : w.last != null ? 'Asleep. This is its last known path, ' + agoText(w.last) + '.' : isWeak(d) ? 'Weak signal. Another node nearer to it would help.' : seatWait(d) ? seatWait(d) + '.' : w.off ? nameOf(st, w.stops.at(-1)) + ' is off or asleep, so nothing arrives there now.'
    : w.waits ? 'It waits for ' + (d.plays_on_name || 'the place it plays') + '.' : (d.latency_ms != null && !isSound(d) ? 'Delay to the PC: ' + num(d.latency_ms, 'ms') + '. ' : '') + networkText(w);
  const may = !looksOnly() && all.length > 1;
  return box(h('div', { class: 'grow0' }, h('p', { class: 'strong nomar inl' }, h('i', { class: 'hue', style: { background: view.simple ? 'var(--live)' : hueOf(d.address) } }), devLabel(d)),
    way ? h('p', { class: 'nomar crumbs' }, way.map(([name, hop], i) => [h('span', null, name), hop && i < way.length - 1 ? h('span', { class: 'hop' }, ' ' + hopText(hop) + ' → ') : ' '])) : null,
    h('p', { class: 'sm nomar ' + (w && (isWeak(d) || w.waits || w.off) ? 'warnv' : 'muted') }, say), wishLine(d), saveFailed(store, 'device:' + d.address)),
  h('div', { class: 'wrap gap8 endalign' }, !may ? null : h('div', { 'data-limited': '' }, h('p', { class: 'lbl' }, 'Plays on'),
    choose({ id: 'mapplays', label: 'Plays on', value: at?.id ?? '', onPick: (id) => { const m = all.find((x) => x.id === id); if (m) playOn(st, d, m); },
      options: [...(at ? [] : [['', 'Choose…']]), ...all.map((m) => [m.id, placeName(m), m.id === at?.id ? null : cantPlayOn(st, d, m)])] })),
  savedBadge(store, 'device:' + d.address), openPage('#/devices/' + d.address), isLimited() ? null : linkTo('#/signal', 'Its signal', LABEL, { cls: 'act', before: () => { ui.signalDev = d.address; } }), clear()));
}

function pickBox(st, ways) {
  const k = ui.mapPick, id = k?.slice(2);
  if (!k) return box(h('p', { class: 'muted nomar' }, 'Choose anything to follow the paths through it.', looksOnly() || view.view === 'path' ? null : h('span', { class: 'dragsay' }, ' Drag a device onto a PC, TV or console to play it there.'),
    moveNow() === 'real' && view.view !== 'path' ? ' A streak leaves when a device sends something. For keyboards and mice it says only that, never which key.' : null));
  const d = k[0] === 'd' && st.devices.find((x) => x.address === id);
  if (d) return deviceBox(st, d, ways);
  const n = k[0] === 'n' && realNodes(st).find((x) => x.serial === id), m = k[0] === 's' && (st.computers?.cluster?.members || []).find((x) => x.id === id), e = k[0] === 'p' && ends(st).find((x) => x.id === id);
  const on = ways.filter((w) => through(st, w, k)).map((w) => devLabel(w.d) + (w.last != null ? ' (asleep)' : '')), own = m ? nodesIn(st, k) : [], soft = own.some(isSoftware), usb = own.filter((x) => !isSoftware(x)).length;
  const room = roomName(st, roomOf(st, k));
  const text = k === HUB ? 'Joins your PCs, the nodes on Wi-Fi, phones, and TV boxes reached without a node.'
    : n ? ['Node in ' + room + (n.plugged_in ? ', on ' + nameOf(st, 's:' + (n.held_by?.id || st.computers?.this?.id)) + ' by ' + (n.link === 'wifi' ? 'Wi-Fi' : 'USB') : ', offline') + '. ', isCrowded(n) ? [h('span', { class: 'warnv' }, 'Crowded: ' + n.busy + ' % busy. '), linkTo('#/choosing/crowded', 'How devices choose then', LABEL)] : null]
      : m ? (m.role === 'client' ? 'Client' : 'Server') + ' in ' + room + (!isUp(m) ? ', offline' : m.wifi === true ? ', on Wi-Fi' : m.wifi === false ? ', on a network cable' : '') + '.' + (soft ? ' Its own Bluetooth is a node too.' : '') + (usb ? ' Shown with ' + (usb === 1 ? 'the node' : 'the ' + usb + ' nodes') + ' on its USB.' : '')
        : e ? 'Reached by ' + e.reached.replace(/^Home/, 'home').replace(/Home/g, 'home') + '.' + (e.tv && e.t.way === 'network' ? ' Blueteeth can’t see whether it’s on a cable or Wi-Fi.' : '') : 'It’s no longer here.';
  return box(h('div', { class: 'grow0' }, h('p', { class: 'strong nomar' }, nameOf(st, k)), h('p', { class: 'nomar' }, on.length ? on.join(', ') : 'No device goes through it now.'), h('p', { class: 'sm muted nomar' }, text)),
    h('div', { class: 'wrap gap8' }, n ? openPage('#/nodes/' + encodeURIComponent(n.serial)) : m ? [isLimited() ? null : openPage('#/network/' + encodeURIComponent(m.id)), own.map((x) => openPage('#/nodes/' + encodeURIComponent(x.serial), own.length > 1 ? 'Open ' + nodeLabel(x) : 'Open its node'))] : e ? openPage(endHref(e)) : null, clear()));
}

// ---------- in columns ----------
function columns(st, { devs, ways }) {
  const at = (pre) => [...new Set(ways.flatMap((w) => w.stops.filter((x) => x.startsWith(pre))))];
  const live = ways.filter((w) => w.last == null);
  const count = (k) => { const n = live.filter((w) => w.stops.includes(k)).length; return n === 1 ? '1 device' : n ? n + ' devices' : 'No devices'; };
  const card = (k, pic, name, sub, cls = '') => h('button', { type: 'button', class: 'mcard ' + cls, 'data-view': '', 'data-k': k, 'data-key': k, 'aria-pressed': ui.mapPick === k, onclick: () => pick(ui.mapPick === k ? null : k) },
    pic, h('span', { class: 'grow0' }, h('span', { class: 'block strong500 wrapany' }, name), h('span', { class: 'block sm muted' }, sub)));
  const node = (k) => realNodes(st).find((n) => n.serial === k.slice(2)), lan = (k) => k.slice(2) === 'lan';
  const col = (title, items) => h('div', { class: 'mcol' }, h('h2', { class: 'lbl' }, title), h('div', { class: 'mitems' }, items.length ? items : h('p', { class: 'sm muted' }, 'None')));
  const order = at('n:'), rank = (d) => { const w = ways.find((x) => x.d === d); return w ? order.indexOf(w.stops[1]) : 99; };
  const nodes = realNodes(st).filter((n) => n.plugged_in && !at('o:').includes('o:' + n.serial) && !order.includes('n:' + n.serial)).map((n) => 'n:' + n.serial);
  const nodeCard = (k) => (lan(k) ? card(k, null, 'Home network', 'No node needed', 'net') : card(k, nodeIcon(k.slice(2), 20), nameOf(st, k), count(k)));
  const pcs = (st.computers?.cluster?.members || []).filter((m) => m.state !== 'removed').map((m) => 's:' + m.id);
  for (const k of at('s:')) if (!pcs.includes(k)) pcs.push(k);
  queueMicrotask(columnLines);
  return [h('div', { class: 'map', id: 'mapcols', 'data-key': 'cols' }, s('svg', { id: 'mlines', 'aria-hidden': 'true', 'data-own': '' }, s('g')),
    col('Devices', devs.slice().sort((a, b) => rank(a) - rank(b)).map((d) => card('d:' + d.address, deviceIcon(d, 20), devLabel(d), !d.connected ? 'Asleep' : isWeak(d) ? h('span', { class: 'warnv' }, 'Weak signal') : d.battery != null ? d.battery + ' %' : 'Connected', d.connected ? '' : 'off'))),
    col('Nodes they’re on', order.concat(nodes).map(nodeCard)),
    col('Servers and clients', pcs.map((k) => { const ending = live.filter((w) => w.stops.at(-1) === k).length; return card(k, icon('M3 5h18v11H3zM8 20h8M12 16v4', 20), nameOf(st, k), ending ? ending + (ending === 1 ? ' plays here' : ' play here') : 'Nothing plays here', 'mpc'); })),
    col('Ways out', at('o:').map(nodeCard)),
    col('TVs and consoles', ends(st).map((e) => card('p:' + e.id, endIcon(e, 20), e.name, e.on ? 'Connected' : 'Off or asleep', e.on ? '' : 'off')))),
  h('div', { class: 'maplist', 'data-key': 'list' }, [...new Set(ways.map((w) => w.stops.at(-1)))].map((end) => h('div', { 'data-key': end }, h('h2', { class: 'h3' }, 'Playing on ' + nameOf(st, end)),
    h('ul', { class: 'qslist' }, ways.filter((w) => w.stops.at(-1) === end).map((w) => h('li', { 'data-key': w.d.address }, h('button', { type: 'button', class: 'qscard', 'data-view': '', 'aria-pressed': ui.mapPick === 'd:' + w.d.address, onclick: () => pick(ui.mapPick === 'd:' + w.d.address ? null : 'd:' + w.d.address) },
      deviceIcon(w.d, 22), h('span', { class: 'grow0' }, h('span', { class: 'block strong500' }, devLabel(w.d)), h('span', { class: 'block sm ' + (isWeak(w.d) ? 'warnv' : 'muted') }, (w.last != null ? 'Asleep. Last through ' : '') + steps(st, w).slice(1).map(([n]) => n).join(' → ') + (isWeak(w.d) ? ' · weak signal' : ''))))))))))];
}
// One line per device, each with its own place on a card's edge, so how much goes through a card is seen at once.
function columnLines() {
  const map = document.getElementById('mapcols'), svg = document.getElementById('mlines');
  if (!map?.clientWidth || !svg) return;
  const st = store.state, { ways } = shown(st), frame = map.getBoundingClientRect(), at = {}, edges = {};
  for (const c of map.querySelectorAll('[data-k]')) { const r = c.getBoundingClientRect(); at[c.dataset.k] = { l: r.left - frame.left, r: r.right - frame.left, y: r.top - frame.top + r.height / 2, h: r.height }; }
  const segs = ways.flatMap((w) => w.hops.map((hop, i) => ({ w, how: hopLine(hop), a: w.stops[i], b: w.stops[i + 1], same: w.stops[i][0] === 's' && w.stops[i + 1][0] === 's', last: i === w.hops.length - 1 }))).filter((x) => at[x.a] && at[x.b]);
  for (const x of segs) { x.ea = x.a + '>'; x.eb = x.b + (x.same ? '>' : '<'); (edges[x.ea] ||= []).push([x, at[x.b].y]); (edges[x.eb] ||= []).push([x, at[x.a].y]); }
  for (const [k, list] of Object.entries(edges)) {
    const c = at[k.slice(0, -1)], gap = Math.min(7, (c.h - 14) / list.length);
    list.sort((p, q) => p[1] - q[1]).forEach(([x], i) => { x[k === x.ea ? 'ya' : 'yb'] = c.y + (i - (list.length - 1) / 2) * gap; });
  }
  const k = ui.mapPick, on = k ? ways.filter((w) => w.stops.includes(k)) : [], keys = new Set(on.flatMap((w) => w.stops).concat(k || []));
  const state = (w) => (!k ? '' : on.includes(w) ? ' lit' : ' dim');
  svg.setAttribute('viewBox', '0 0 ' + map.clientWidth + ' ' + map.clientHeight);
  svg.replaceChildren(...segs.flatMap((x) => {
    const x1 = at[x.a].r, x2 = x.same ? at[x.b].r : at[x.b].l, m = (x2 - x1) / 2;
    return (x.how === 'cable' ? [-1.8, 1.8] : [0]).map((o) => s('path', { class: x.how + (isWeak(x.w.d) && x.a[0] === 'd' ? ' weak' : '') + (x.w.last != null ? ' was' : '') + state(x.w),
      d: x.same ? `M${x1} ${x.ya + o}C${x1 + 34 + o} ${x.ya + o} ${x2 + 34 + o} ${x.yb - o} ${x2} ${x.yb - o}` : `M${x1} ${x.ya + o}C${x1 + m} ${x.ya + o} ${x2 - m} ${x.yb + o} ${x2} ${x.yb + o}` }));
  }), ...segs.filter((x) => x.last).map((x) => s('circle', { class: ((x.w.last != null ? 'was' : '') + state(x.w)).trim(), r: 3.5, cx: x.same ? at[x.b].r : at[x.b].l, cy: x.yb })));
  for (const c of map.querySelectorAll('[data-k]')) c.classList.toggle('dim', !!k && !keys.has(c.dataset.k));
}
addEventListener('resize', () => columnLines());

// ---------- the page ----------
function legend(data) {
  const line = (cls, text) => h('span', null, h('i', { class: cls }), text), net = (how) => data.links?.some((l) => l.how === how);
  return h('span', { class: 'mlegend sm muted' }, view.view !== 'path' && !view.simple ? h('span', { class: 'widetext' }, 'Each colour is one device') : null,
    line('bt', 'Bluetooth Classic'), line('bt le', 'Bluetooth LE'), line('usb', 'USB'), line('cable', 'Network cable'), line('wifi', 'Wi-Fi'), net('net') ? line('net', 'Network, cable or Wi-Fi unknown') : null, line('weak', 'Weak signal'), view.asleep ? line('was', 'Asleep: last known path') : null);
}
function options(st) {
  const tick = (key, text, id) => h('label', { class: 'check' }, h('input', { type: 'checkbox', id, 'data-view': '', checked: view[key], onchange: (e) => { setView({ [key]: e.target.checked }); pick(null); } }), h('span', null, text));
  const picture = view.view !== 'path';
  return h('details', { class: 'mopts', 'data-key': 'mopts' }, h('summary', { class: 'act' }, 'Options', h('span', { class: 'shorttext' }, ' and key')),
    h('div', { class: 'moptbox' }, tick('asleep', 'Devices that are asleep, with their last path', 'mapasleep'),
      picture ? [h('label', { class: 'inl sm' }, 'Movement ', choose({ id: 'mapmove', label: 'Movement', view: true, value: moveNow(), options: [['off', 'Off'], ['timer', 'On a timer'], ...(isLimited() ? [] : [['real', 'Real input']])], onPick: (v) => { setView({ move: v }); emit(); } })), tick('simple', 'Simple lines', 'mapsimple')]
        : (st.rooms || []).length ? h('label', { class: 'inl sm' }, 'Room ', choose({ id: 'maproom', label: 'Room', view: true, value: view.room, options: [['', 'Any room'], ...roomChoices(st)], onPick: (v) => { setView({ room: v }); pick(null); } })) : null,
      picture ? [tick('one', 'PCs and their own Bluetooth as one', 'mapone'), tick('usb', 'PCs and the nodes on their USB ports as one', 'mapusb')] : null));
}
addEventListener('pointerdown', (e) => { if (innerWidth > 860 && !e.target.closest?.('.mopts')) document.querySelector('.mopts[open]')?.removeAttribute('open'); });
addEventListener('keydown', (e) => { if (e.key === 'Escape' && ui.mapFull) { ui.mapFull = false; emit(); } });
addEventListener('hashchange', () => { if (!location.hash.startsWith('#/map')) ui.mapFull = false; });

function scene(st, reb) {
  const planned = view.view === 'plan', moved = reb?.after ? new Map([...reb.moves, ...reb.later].map((m) => [m.serial, m.to])) : null, data = graphData(st, moved);
  const device = (k) => st.devices.find((d) => 'd:' + d.address === k);
  return { id: planned ? planKey() : view.view + (view.one ? '1' : '') + (view.usb ? 'u' : ''), rev: planned ? plan.rev : 0, still: plan.edit, data, plan: planned, simple: view.simple, move: plan.edit ? 'off' : moveNow(), sel: ui.mapPick, pick, after: !!reb?.after,
    cls: planned && plan.signal && !ui.mapPick ? 'sigon' : plan.tool || plan.picking ? 'aiming' : '',
    layout: planned ? (d, tall, svg) => planLayout(st, tall, svg, d) : (d, tall) => arrange(d, tall, view.view === 'room' ? (k) => roomName(st, roomOf(st, k)) : null),
    under: planned ? () => planUnder(store.state, plan.signal) : null,
    moves: reb ? [...reb.moves.map((m) => ({ ...m, later: false })), ...reb.later.map((m) => ({ ...m, later: true }))].map((m) => ({ node: 'n:' + m.serial, to: 's:' + (reb.after ? m.to : m.from), later: m.later })) : null,
    drop: looksOnly() ? null : (k, to) => { const d = device(k); if (d && dropOn(st, d, to)) pick(k); }, canDrop: (k, to) => { const d = device(k); return !!d && canDrop(st, d, to); },
    click: planned ? planClick : null, key: planned ? planKeys : null, edit: planned && plan.edit ? edits : null };
}

let boxed = false; // a phone shows the details over the picture, so that goes to the top as they open

export default function map({ chip }) {
  const st = store.state;
  if (plan.edit && view.view !== 'plan') setView({ view: 'plan' });
  const picture = view.view !== 'path', planned = view.view === 'plan', reb = picture && !planned ? preview(st) : null;
  const sc = picture ? scene(st, reb) : null, ways = sc ? sc.data.ways : null, cols = picture ? null : shown(st);
  if (picture) listen();
  const was = boxed;
  boxed = picture && !!(ui.mapPick || reb);
  if (boxed && !was && innerWidth <= 860) requestAnimationFrame(() => document.querySelector('.gpanel')?.scrollIntoView({ block: 'start' }));
  const head = h('section', { class: 'panel c-tl mhead' },
    h('div', { class: 'phead' }, h('h1', { class: 'h1' }, 'Map'), chip(), h('span', { class: 'muted grow0 widetext' }, 'What is connected to what, and the way each device’s input takes.')),
    h('div', { class: 'dtools' }, group({ label: 'Arrange by', view: true, value: view.view, disabled: plan.edit, onPick: (v) => { setView({ view: v }); document.querySelector('.mopts[open]')?.removeAttribute('open'); pick(null); },
      options: [['net', wide('By connection', 'Connection')], ['room', wide('By room', 'Room')], ['plan', 'Floor plan'], ['path', 'Columns']] }), options(st), legend(sc?.data || {})));
  const body = !picture ? h('section', { class: 'panel c-br', 'aria-label': 'Map', 'data-key': 'cols' }, pickBox(st, cols.ways), columns(st, cols))
    : h('section', { class: 'panel c-br gpanel' + (ui.mapFull ? ' full' : '') + (ui.mapPick || reb || plan.part >= 0 || plan.spot ? ' chosen' : '') + (planned && (plan.edit || !hasPlan(st)) ? ' beside say' : reb ? ' beside' : ''), 'aria-label': 'Map', 'data-key': 'picture' },
      h('div', { class: 'gtools' }, btn('+', () => zoom(1.3), { 'aria-label': 'Zoom in' }), btn('−', () => zoom(0.77), { 'aria-label': 'Zoom out' }), btn('Fit', refit),
        planned ? planTools(st) : [btn('Tidy up', tidy, { title: 'Puts everything back where it was before you moved it' }),
          st.rebalance && !isLimited() && !looksOnly() && (st.computers?.cluster?.members || []).length > 1 ? btn('Preview rebalance', () => { if (reb) ui.rebalance.open = false; else openPreview(); emit(); }, { 'aria-pressed': !!reb }) : null],
        btn(ui.mapFull ? 'Close' : 'Full screen', () => { ui.mapFull = !ui.mapFull; refit(); emit(); requestAnimationFrame(refit); }, { class: 'act right' })),
      graphBox(sc, 'Your network'),
      planned ? planBox(st, ui.mapPick ? pickBox(st, ways) : null) : reb ? previewBox(st) : pickBox(st, ways));
  return h('main', { class: 'main' }, head, !realNodes(st).length ? notice('No nodes yet, so nothing connects. Nodes → Set up and update shows how.', 'info') : null, body);
}
