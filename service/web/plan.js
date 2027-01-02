// The floor plan (docs/gui-plan.md §3.2; kept by service/config/src/floor_plan.rs): rooms as rectangles on floors, where
// things stand, and what the signal was where it was measured. Home → Map → Floor plan changes it; Nodes → Coverage shows
// the same plan. Half a metre is 40.
import { store, emit, saveFloorPlan, placeSpot, removeSpot, looksOnly, isAdmin } from './api.js';
import { h, s, choose, saveFailed, savedBadge, signalWord, weakLevel, agoText, nodeName, nodeOf, realNodes, nodeLabel } from './dom.js';
import { roomPicker } from './places.js';
import { usedFor } from './pages/nodes.js';
import { ends } from './ends.js';
import { spotOf, symbols, refit, hold } from './graph.js';
import { nodeKey, nameOf, roomName } from './paths.js';

const GRID = 20, LEAST = 80;
const P = { floor: null, edit: false, draft: null, from: null, undo: [], tool: '', part: -1, spot: null, ghost: null, signal: '', picking: null, mark: null, side: null, rev: 0, strips: [] };
export const plan = P;

// ---------- the plan as it is now ----------
const copy = (x) => JSON.parse(JSON.stringify(x));
const floors = (st) => P.draft || st.floor_plan || [];
export const hasPlan = (st) => floors(st).some(([, f]) => f.parts.length);
function floorNow(st) {
  const all = floors(st), at = all.find(([id]) => id === P.floor) || all[0] || null;
  P.floor = at ? at[0] : null;
  return at;
}
const partsNow = (st) => floorNow(st)?.[1].parts || [];
// Where a thing stands: [floor, x, y]. A console keeps its place when it gets a name.
function standing(st, k) {
  const e = k.startsWith('p:con:') ? ends(st).find((x) => 'p:' + x.id === k) : null;
  for (const key of [k, ...(e?.players || []).map((p) => 'p:' + p.id)]) for (const [id, f] of floors(st)) if (f.at[key]) return [id, ...f.at[key]];
  return null;
}
const inside = (r, x, y) => x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h;
function roomAt(st, k) {
  const p = standing(st, k), f = p && floors(st).find(([id]) => id === p[0]);
  return f ? f[1].parts.find((r) => inside(r, p[1], p[2])) || null : null;
}

// Every change is saved as it's made, one after the other; until the last is, the window shows its own. One that is
// refused ends the editing, and the plan as it's kept is shown again: somebody else may have changed it meanwhile.
let saving = Promise.resolve();
function save() {
  P.rev++;
  const now = copy(P.draft);
  saving = saving.then(async () => {
    if (!P.from) return;
    const r = await saveFloorPlan(now, P.from);
    P.from = r ? r.floors || now : null;
    if (!r) { P.draft = null; stopEdit(); emit(); }
  });
  saving.then(() => { if (!P.edit && P.draft && JSON.stringify(P.draft) === JSON.stringify(now)) { P.draft = null; emit(); } });
  emit();
}
const keep = () => { P.undo.push(copy(P.draft)); if (P.undo.length > 40) P.undo.shift(); };
const change = (what) => { keep(); what(P.draft.find(([id]) => id === P.floor)?.[1]); save(); };
const newId = () => crypto.getRandomValues(new Uint8Array(4)).reduce((t, b) => t + b.toString(16).padStart(2, '0'), '');

export function startEdit() {
  const st = store.state;
  P.from = copy(st.floor_plan || []);
  P.draft = copy(floors(st));
  if (!P.draft.length) P.draft.push([newId(), { name: 'Ground floor', parts: [], at: {} }]);
  Object.assign(P, { edit: true, undo: [], tool: P.draft.some(([, f]) => f.parts.length) ? '' : 'draw', part: -1, spot: null, picking: null, side: null });
  floorNow(st);
  store.ui.mapPick = null;
  refit();
  hold();
  emit();
}
function stopEdit() {
  Object.assign(P, { edit: false, tool: '', part: -1, ghost: null, undo: [], side: null });
  store.ui.mapPick = null;
  refit();
}
export function endEdit() {
  stopEdit();
  saving.then(() => { if (!P.edit) { P.draft = null; emit(); } });
  emit();
}
export const clearPicks = () => Object.assign(P, { part: -1, spot: null, picking: null, mark: null });

// ---------- where things go on it ----------
export const planKey = () => 'plan' + P.floor;
export function planLayout(st, tall, svg, data) {
  const at = {}, loose = [], away = [], f = floorNow(st), parts = f?.[1].parts || [];
  const byKey = new Map(data.items.map((i) => [i.k, i]));
  for (const k of byKey.keys()) {
    const p = standing(st, k);
    if (p && p[0] === P.floor) at[k] = { x: p[1], y: p[2] }; else if (p) away.push(k);
  }
  for (const [k, it] of byKey) {
    if (at[k] || away.includes(k)) continue;
    const d = k[0] === 'd' ? it.of : null, n = d && realNodes(st).find((x) => x.serial === (d.connected ? nodeOf(d) : d.last_path?.node));
    // One that wasn't placed is drawn beside the node it's on, in that node's room.
    const near = d && [n ? nodeKey(st, n) : 's:' + nodeOf(d), n && 's:' + (n.held_by?.id || st.computers?.this?.id)].find((x) => x && standing(st, x));
    if (near && at[near]) at[k] = beside(at, at[near], parts.filter((r) => { const own = parts.find((q) => inside(q, at[near].x, at[near].y)); return own && (own.room ? r.room === own.room : r === own); }));
    else if (near) away.push(k);
    else loose.push(k);
  }
  const R = parts.length ? Math.max(...parts.map((r) => r.x + r.w)) : 0, B = parts.length ? Math.max(...parts.map((r) => r.y + r.h)) : 0;
  const L = parts.length ? Math.min(...parts.map((r) => r.x)) : 0, T = parts.length ? Math.min(...parts.map((r) => r.y)) : 0;
  // What isn't in a room waits beside the plan, where the picture has more space.
  const side = P.edit && P.side !== null ? P.side : parts.length > 0 && svg.clientWidth / svg.clientHeight > (R - L + 300) / (B - T);
  P.side = side;
  P.strips = [];
  const x = side ? R + 60 : L, most = side ? 2 : 6;
  let y = side ? T + 16 : B + 60;
  for (const [name, ks] of [['Not placed yet', loose], ['On another floor', away]]) {
    if (!ks.length) continue;
    const cols = Math.min(most, ks.length), rows = Math.ceil(ks.length / cols);
    ks.forEach((k, i) => { at[k] = { x: x + 80 + (i % cols) * 180, y: y + 62 + Math.floor(i / cols) * 125 }; });
    P.strips.push({ name, x, y: y - 16, w: cols * 180 - 20, h: rows * 125 + 44 });
    y += rows * 125 + 70;
  }
  return { at, boxes: parts.length || P.strips.length ? [...parts, ...P.strips] : [{ x: 0, y: 0, w: 800, h: 560 }] };
}
function beside(at, from, room) {
  const within = (o) => !room.length || room.some((r) => o.x > r.x + 50 && o.x < r.x + r.w - 50 && o.y > r.y + 30 && o.y < r.y + r.h - 50);
  let best = -1e9, spot = null;
  for (let i = 0; i < 16; i++) {
    const a = (i / 16) * Math.PI * 2, o = { x: from.x + Math.cos(a) * 150, y: from.y + Math.sin(a) * 112 };
    const gap = Math.min(...Object.values(at).map((z) => Math.max(Math.abs(z.x - o.x) / 165, Math.abs(z.y - o.y) / 92))), score = Math.min(1, gap) + (within(o) ? 0.5 : 0);
    if (score > best + 0.01) { best = score; spot = o; }
  }
  return spot;
}

// ---------- drawing it ----------
const LOOK = { good: 'good', fair: 'fair', weak: 'poor', '': 'none' };
export const weakAt = () => (store.settings?.roaming?.weak_dbm < 0 ? weakLevel(store.settings) : -80);
export const lookOf = (v) => LOOK[signalWord(v, weakAt())];
const dbm = (v) => '−' + Math.abs(v) + ' dBm';
const spotsHere = (st) => (st.coverage || []).filter((x) => x.place && x.place.floor === P.floor);
// What is shown of a spot: the best node there, or the chosen one.
function reading(st, x, signal) {
  const own = Object.entries(x.readings).filter(([n]) => signal === 'best' || n === signal).sort((a, b) => b[1] - a[1])[0];
  return own ? own[1] : null;
}
export function planUnder(st, signal) {
  const parts = partsNow(st).map((r, i) => ({ ...r, i })), key = (r) => r.room || '#' + r.i, chosen = P.edit ? parts[P.part] : null;
  const box = (r, cls, by = 0, more = {}) => s('rect', { class: cls, x: r.x - by, y: r.y - by, width: r.w + 2 * by, height: r.h + 2 * by, ...more });
  const spots = signal ? spotsHere(st) : [];
  return [
    s('g', { class: 'groomsp', 'data-key': 'plan' }, [...new Set(parts.map(key))].map((n) => {
      const mine = parts.filter((r) => key(r) === n), big = mine.slice().sort((a, b) => b.w * b.h - a.w * a.h)[0];
      return s('g', { class: chosen && key(chosen) === n ? 'picked' : '', 'data-key': n }, mine.map((r) => box(r, 'wall', 3)), mine.map((r) => box(r, 'floor', 0, { 'data-part': r.i })),
        s('text', { x: big.x + 16, y: big.y + big.h - 14 }, big.room ? roomName(st, big.room) : 'No name yet'));
    })),
    !signal ? null : s('g', { 'data-key': 'heat' },
      s('defs', null, s('clipPath', { id: 'inrooms' }, parts.map((r) => box(r, ''))),
        ['good', 'fair', 'poor', 'none'].map((c) => s('radialGradient', { id: 'heat-' + c, class: 'heat ' + c }, [[0, 0.5], [0.55, 0.22], [1, 0]].map(([offset, o]) => s('stop', { offset, 'stop-opacity': o }))))),
      s('g', { 'clip-path': 'url(#inrooms)' }, spots.map((x) => s('circle', { cx: x.place.x, cy: x.place.y, r: 170, fill: 'url(#heat-' + lookOf(reading(st, x, signal)) + ')' }))),
      spots.map((x) => {
        const v = reading(st, x, signal), word = v == null ? 'not heard' : signalWord(v, weakAt()) + ', ' + dbm(v), { x: px, y: py } = x.place;
        return s('g', { class: 'gspot ' + lookOf(v) + (P.spot === x.id ? ' sel' : ''), 'data-key': x.id, 'data-spot': x.id, role: 'button', tabindex: 0, 'aria-label': x.name + ', ' + word, 'data-x': px, 'data-y': py, transform: 'translate(' + px + ' ' + py + ') scale(' + symbols() + ')' },
          s('circle', { r: 9 }), s('text', { y: 26 }, s('tspan', { x: 0 }, x.name), s('tspan', { class: 'sub', x: 0, dy: 19 }, word)));
      })),
    P.mark ? s('g', { class: 'gspot new', 'data-key': 'mark', 'data-x': P.mark.x, 'data-y': P.mark.y, transform: 'translate(' + P.mark.x + ' ' + P.mark.y + ') scale(' + symbols() + ')' }, s('circle', { r: 12 }), s('text', { y: 30 }, 'Here')) : null,
    P.strips.map((b) => s('g', { class: 'strip', 'data-key': b.name }, s('rect', { x: b.x, y: b.y, width: b.w, height: b.h, rx: 14 }), s('text', { x: b.x + 14, y: b.y + 20 }, b.name))),
    chosen ? s('g', { class: 'hands', 'data-key': 'hands' }, ['nw', 'ne', 'sw', 'se'].map((c) => {
      const at = { cx: chosen.x + (c[1] === 'e' ? chosen.w : 0), cy: chosen.y + (c[0] === 's' ? chosen.h : 0) };
      return s('g', { 'data-corner': c }, s('circle', { class: 'grab', r: 26, ...at }), s('circle', { class: 'dot', r: 9, ...at }));
    })) : null,
    P.ghost ? box(P.ghost, 'drawn', 0, { 'data-key': 'ghost' }) : null,
  ];
}

// ---------- changing it with a finger, the mouse or the keys ----------
const snap = (v) => Math.round(v / GRID) * GRID;
let act = null;
const redraw = () => { P.rev++; emit(); };
export const edits = {
  down(e, x, y) {
    const corner = e.target.closest('[data-corner]')?.dataset.corner, i = e.target.closest('[data-part]')?.dataset.part, parts = P.draft.find(([id]) => id === P.floor)[1].parts;
    act = P.tool === 'draw' ? { what: 'draw', x: snap(x), y: snap(y) }
      : corner && parts[P.part] ? { what: 'size', corner, x, y, was: { ...parts[P.part] } }
        : i != null && +i === P.part ? { what: 'move', x, y, was: { ...parts[P.part] }, things: this.within(parts[P.part]) } : null;
    return !!act;
  },
  // What stands in a room moves with it.
  within(r) { return Object.entries(P.draft.find(([id]) => id === P.floor)[1].at).filter(([, p]) => inside(r, p[0], p[1])).map(([k, p]) => [k, p.slice()]); },
  move(x, y) {
    if (!act) return;
    if (!act.far) { if (Math.hypot(x - act.x, y - act.y) < 8) return; act.far = true; if (act.what !== 'draw') keep(); }
    const f = P.draft.find(([id]) => id === P.floor)[1], r = f.parts[P.part], dx = snap(x - act.x), dy = snap(y - act.y), o = act.was;
    if (act.what === 'draw') P.ghost = { x: Math.min(act.x, snap(x)), y: Math.min(act.y, snap(y)), w: Math.abs(snap(x) - act.x), h: Math.abs(snap(y) - act.y) };
    else if (act.what === 'move') { r.x = o.x + dx; r.y = o.y + dy; for (const [k, p] of act.things) f.at[k] = [p[0] + dx, p[1] + dy]; }
    else {
      const west = act.corner[1] === 'w', north = act.corner[0] === 'n', w = Math.max(LEAST, o.w + (west ? -dx : dx)), high = Math.max(LEAST, o.h + (north ? -dy : dy));
      Object.assign(r, { w, h: high, x: west ? o.x + o.w - w : o.x, y: north ? o.y + o.h - high : o.y });
    }
    redraw();
  },
  // True when something was changed or drawn: no click then.
  up() {
    const a = act, g = P.ghost;
    act = null; P.ghost = null;
    if (!a?.far) return a?.what === 'draw';
    if (a.what !== 'draw') { save(); return true; }
    if (g && g.w >= LEAST && g.h >= LEAST) change((f) => { f.parts.push({ room: '', ...g }); P.part = f.parts.length - 1; P.tool = ''; });
    else redraw();
    return true;
  },
  cancel() {
    if (!act) return;
    if (act.far && act.what !== 'draw' && P.undo.length) P.draft = P.undo.pop();
    act = null; P.ghost = null;
    redraw();
  },
  placed(k, x, y) {
    keep();
    for (const [, f] of P.draft) delete f.at[k];
    P.draft.find(([id]) => id === P.floor)[1].at[k] = [Math.round(x / 10) * 10, Math.round(y / 10) * 10];
    P.part = -1;
    store.ui.mapPick = k;
    save();
  },
};
// A click on a room, a spot, or the place being chosen; true: it was for the plan.
export function planClick(e) {
  const spot = e.target.closest('[data-spot]')?.dataset.spot, part = e.target.closest('[data-part]')?.dataset.part;
  if (P.picking) {
    const [x, y] = spotOf(e), at = { x: Math.round(x), y: Math.round(y) };
    if (P.picking === 'new') P.mark = { floor: P.floor, ...at }; else placeSpot(P.picking, { floor: P.floor, ...at });
    P.picking = null;
    redraw();
    return true;
  }
  if (spot) { P.spot = P.spot === spot ? null : spot; store.ui.mapPick = null; redraw(); return true; }
  if (P.edit && !P.tool && part != null && !e.target.closest('.gn')) { P.part = P.part === +part ? -1 : +part; store.ui.mapPick = null; redraw(); return true; }
  return !!P.tool;
}
export function planKeys(e) {
  const id = e.target.closest?.('[data-spot]')?.dataset.spot;
  if (!id || (e.key !== 'Enter' && e.key !== ' ')) return false;
  P.spot = P.spot === id ? null : id;
  redraw();
  return true;
}

// ---------- its tools ----------
const btn = (text, onclick, more = {}) => h('button', { type: 'button', class: 'act', 'data-view': '', ...more, onclick }, text);
export function floorPick(st) {
  const all = floors(st);
  return all.length < 2 ? null : h('label', { class: 'inl sm' }, 'Floor ', choose({ id: 'planfloor', label: 'Floor', view: true, value: P.floor, options: all.map(([id, f]) => [id, f.name]),
    onPick: (id) => { Object.assign(P, { floor: id, part: -1, spot: null, mark: null }); store.ui.mapPick = null; refit(); emit(); } }));
}
export function signalPick(st, value, onPick, none) {
  const nodes = realNodes(st).filter((n) => { const u = usedFor(st, n); return !u || u.e.tv; });
  return h('label', { class: 'inl sm' }, 'Signal ', choose({ id: 'plansig', label: 'Signal', view: true, value, onPick, options: [...(none ? [['', 'Not shown']] : []), ['best', 'Best node at each spot'], ...nodes.map((n) => [n.serial, nodeLabel(n)])] }));
}
export function planTools(st) {
  if (!P.edit) return [!floors(st).length || !isAdmin() ? null : btn('Edit plan', startEdit, { 'data-view': null }), floorPick(st), (st.coverage || []).length ? signalPick(st, P.signal, (v) => { P.signal = v; P.spot = null; redraw(); }, true) : null];
  return [btn('Draw a room', () => { P.tool = P.tool ? '' : 'draw'; P.part = -1; store.ui.mapPick = null; redraw(); }, { 'aria-pressed': P.tool === 'draw' }),
    btn('Undo', () => { const was = P.undo.pop(); if (!was) return; P.draft = was; P.part = -1; store.ui.mapPick = null; floorNow(st); save(); }, { disabled: !P.undo.length }),
    floorPick(st),
    btn('Add a floor', () => { keep(); const id = newId(); P.draft.push([id, { name: 'Floor ' + (P.draft.length + 1), parts: [], at: {} }]); Object.assign(P, { floor: id, part: -1, tool: 'draw' }); store.ui.mapPick = null; refit(); hold(); save(); }, { disabled: P.draft.length >= 12 }),
    savedBadge(store, 'plan'), btn('Done', endEdit, { class: 'pri' })];
}

const metres = (v) => (v / 80).toFixed(1).replace('.0', '');
const sel = (...kids) => h('div', { class: 'mapsel', 'data-key': 'planbox' }, ...kids);
const close = () => btn('Close', () => { clearPicks(); store.ui.mapPick = null; redraw(); });
export function spotBox(st) {
  const x = (st.coverage || []).find((c) => c.id === P.spot);
  if (!x) return null;
  const list = Object.entries(x.readings).sort((a, b) => b[1] - a[1]), may = !looksOnly();
  return sel(h('div', { class: 'grow0' }, h('p', { class: 'strong nomar' }, x.name),
    h('p', { class: 'nomar wrap gap12' }, list.length ? list.map(([n, v]) => h('span', { class: 'cov ' + lookOf(v) }, nodeName(st, n) + ': ' + dbm(v), h('span', null, signalWord(v, weakAt())))) : 'No node heard it there.'),
    h('p', { class: 'sm muted nomar' }, 'Measured with ' + x.device + ', ' + agoText(Math.max(0, Date.now() / 1000 - x.at)) + '.')),
  h('div', { class: 'wrap gap8' }, may ? [h('button', { type: 'button', class: 'act', onclick: () => { P.picking = x.id; P.spot = null; redraw(); } }, 'Move…'),
    h('button', { type: 'button', class: 'act danger', 'aria-label': 'Remove ' + x.name, onclick: () => { P.spot = null; removeSpot(x.id); } }, 'Remove')] : null, close()));
}
// Beside the plan: what is chosen, or what to do.
export function planBox(st, picked) {
  if (P.picking) return sel(h('p', { class: 'nomar' }, h('b', null, 'Choose where it is on the plan.')), btn('Cancel', () => { P.picking = null; redraw(); }));
  if (!P.edit) {
    const spot = P.signal && P.spot ? spotBox(st) : null;
    if (spot || picked) return spot || picked;
    if (hasPlan(st)) return sel(saveFailed(store, 'plan'), h('p', { class: 'muted nomar' }, 'Your home as you drew it. Choose anything to follow its path. Devices you didn’t place are drawn beside the node they’re on. Zoom in to read every name.'));
    return sel(h('div', { class: 'grow0' }, saveFailed(store, 'plan'), h('p', { class: 'strong nomar' }, 'No floor plan yet'), h('p', { class: 'muted nomar' }, 'Draw your rooms, then drag your nodes, PCs, TVs and consoles to where they are. It’s saved for every server.')),
      isAdmin() ? btn('Draw your rooms', startEdit, { class: 'pri', 'data-view': null }) : null);
  }
  const f = floorNow(st)[1], r = f.parts[P.part], k = store.ui.mapPick, failed = saveFailed(store, 'plan');
  if (r) {
    return sel(h('div', { class: 'grow0' }, h('label', { for: 'proom', class: 'lbl block' }, 'Which room this is'),
      roomPicker(st, { id: 'proom', value: r.room || null, none: 'Choose…', onPick: (id) => change((now) => { now.parts[P.part].room = id || ''; }) }),
      h('p', { class: 'sm muted nomar' }, metres(r.w) + ' × ' + metres(r.h) + ' m. Drag it, or its corners. For an L shape, draw a second part that touches it and choose the same room.'), failed),
    h('div', { class: 'wrap gap8' }, btn('Take this part off', () => change((now) => { now.parts.splice(P.part, 1); P.part = -1; }), { class: 'act danger' }), close()));
  }
  if (k) {
    const at = standing(st, k), room = at && roomAt(st, k);
    return sel(h('div', { class: 'grow0' }, h('p', { class: 'strong nomar' }, nameOf(st, k)),
      h('p', { class: 'sm muted nomar' }, at ? 'In ' + (room?.room ? roomName(st, room.room) : 'no room') + ' on the plan. Drag it, or use the arrow keys.' : k[0] === 'd' ? 'Drawn beside the node it’s on, wherever that is. Drag it to give it a place of its own.' : 'Not placed yet. Drag it into a room.'), failed),
    h('div', { class: 'wrap gap8' }, at && P.draft.length > 1 ? h('label', { class: 'inl sm' }, 'On ', choose({ id: 'pf', label: 'Which floor it’s on', view: true, value: at[0], options: P.draft.map(([id, x]) => [id, x.name]),
      onPick: (id) => { keep(); for (const [, x] of P.draft) delete x.at[k]; P.draft.find(([i]) => i === id)[1].at[k] = [at[1], at[2]]; P.floor = id; save(); } })) : null,
    at ? btn('Take it off the plan', () => { keep(); for (const [, x] of P.draft) { delete x.at[k]; for (const p of ends(st).find((e) => 'p:' + e.id === k)?.players || []) delete x.at['p:' + p.id]; } store.ui.mapPick = null; save(); }) : null, close()));
  }
  if (P.tool) return sel(h('p', { class: 'muted nomar' }, h('b', null, 'Drag across the grid to draw a room.'), ' It snaps to quarter metres, and the dots are half a metre apart.'), failed);
  return sel(h('div', { class: 'grow0' }, h('p', { class: 'muted nomar' }, 'Drag things to where they are. Choose a room to move it, size it or say which it is. Everything is saved as you go.'), failed),
    h('div', { class: 'wrap gap8' }, h('label', { class: 'inl sm' }, 'This floor ', h('input', { class: 'fld', id: 'pfname', value: f.name, maxlength: 40, 'aria-label': 'This floor’s name', onchange: (e) => { const name = e.target.value.trim(); if (name && name !== f.name) change((now) => { now.name = name; }); } })),
      P.draft.length > 1 ? btn('Remove floor', () => { keep(); P.draft = P.draft.filter(([id]) => id !== P.floor); P.floor = null; floorNow(st); refit(); hold(); save(); }, { class: 'act danger' }) : null));
}
