// The editors for how things look, each in a pop-up: a device's icon, colour or gradient, and a node's icon and colour (service:
// src/web/looks.rs).
import { store, emit, patchDevice, setNodeLook } from './api.js';
import { h, group, field, slider, savedBadge, halves, devLabel, nodeLabel } from './dom.js';
import { DEVICE_ICONS, JOYCON_ICONS, DEVICE_COLORS, NODE_ICONS, autoIcon, gradientOf, gradientCss, iconById, nodeLook, deviceIcon, nodeIcon } from './icons.js';
import { openPopup } from './popup.js';

const FIRST = '#3b82f6';
const MOST = 8;

// ---------- icon and colour ----------
// `groups`: [heading, icons]; with one, the heading isn't shown.
function iconGrid({ groups, chosen, auto, autoTitle, color, onPick }) {
  const pick = (id, label, shown) => h('button', {
    type: 'button', class: 'iconpick' + (shown ? ' auto' : ''), 'aria-pressed': id === chosen ? 'true' : 'false', title: label, 'aria-label': label,
    onclick: () => onPick(id),
  }, iconById(shown || id, 22, color), shown ? h('span', null, 'Auto') : null);
  return groups.map(([heading, icons], i) => [
    groups.length > 1 ? h('p', { class: 'sm muted iconhead' }, heading) : null,
    h('div', { class: 'icongrid', role: 'group', 'aria-label': heading }, i ? null : pick('auto', autoTitle, auto), icons.map(([id, label]) => pick(id, label)))]);
}

// The presets, and any other colour. `none`: whether it can have no colour. `onOpen`: the chooser for another opens;
// `onCustom`: what was chosen there (else `onPick`). `noneName`: what no colour is called.
export function swatches({ label, color, none, noneName = 'No colour', onPick, onOpen, onCustom = onPick }) {
  const one = (c, name) => h('button', {
    type: 'button', class: 'swatch' + (c ? '' : ' none'), 'aria-pressed': c === color ? 'true' : 'false', title: name, 'aria-label': name,
    style: c ? { background: c } : null, onclick: () => onPick(c),
  });
  const custom = !!color && !DEVICE_COLORS.some(([c]) => c === color);
  return h('div', { class: 'swatches', role: 'group', 'aria-label': label },
    none ? one('', noneName) : null,
    DEVICE_COLORS.map(([c, name]) => one(c, name)),
    h('label', { class: 'swatch custom' + (custom ? ' on' : ''), title: 'Another colour', style: { background: custom ? color : '' } },
      h('input', { type: 'color', class: 'sr', value: color || FIRST, 'aria-label': 'Another colour', onclick: onOpen, onchange: (e) => onCustom(e.target.value) }),
      custom ? null : '+'));
}

// ---------- gradient ----------
const PRESETS = [
  ['Sunset', '#f97316', '#ec4899'], ['Ocean', '#14b8a6', '#3b82f6'], ['Meadow', '#eab308', '#22c55e'], ['Berry', '#6366f1', '#ec4899'],
  ['Fire', '#eab308', '#f97316', '#ef4444'], ['Aurora', '#22c55e', '#0ea5e9', '#a855f7'],
  ['Rainbow', '#ef4444', '#f97316', '#eab308', '#22c55e', '#3b82f6', '#a855f7'],
];
const DIRECTIONS = [[0, '↑', 'Up'], [45, '↗', 'Up and right'], [90, '→', 'Right'], [135, '↘', 'Down and right'], [180, '↓', 'Down'], [225, '↙', 'Down and left'], [270, '←', 'Left'], [315, '↖', 'Up and left']];

const spread = (colors) => colors.map((color, i) => ({ at: Math.round((i * 100) / (colors.length - 1)), color }));
const inOrder = (stops) => stops.slice().sort((a, b) => a.at - b.at);
const within = (at) => Math.max(0, Math.min(100, Math.round(at)));
// The colour between two of them there, for one added.
function colorAt(stops, at) {
  const all = inOrder(stops);
  const next = all.find((s) => s.at >= at) || all[all.length - 1];
  const last = all.filter((s) => s.at <= at).pop() || all[0];
  const part = next.at > last.at ? (at - last.at) / (next.at - last.at) : 0;
  const channel = (c, i) => parseInt(c.slice(1 + 2 * i, 3 + 2 * i), 16);
  return '#' + [0, 1, 2].map((i) => Math.round(channel(last.color, i) + (channel(next.color, i) - channel(last.color, i)) * part).toString(16).padStart(2, '0')).join('');
}

// Which colour is picked (`sel`), the one the colour chooser was opened for (`picking`), and while one is moved, the
// gradient as it is then (`draft`). What is moved is saved once let go; until then the colours keep their order here, so
// the one held stays the one held.
const editing = (address) => (store.ui.gradient?.address === address ? store.ui.gradient : (store.ui.gradient = { address, sel: 0, picking: 0, draft: null }));

function gradientEditor(d, saved) {
  const ui = editing(d.address);
  const { stops } = ui.draft || saved;
  const sel = Math.min(ui.sel, stops.length - 1);
  const cur = stops[sel];
  // As it is by now. Whatever is changed starts from this, never from what was drawn: a colour chooser closed by a click
  // on another control changes the colour and that control's own part before the page is drawn again.
  const live = () => ui.draft || gradientOf(d.address, d.settings.color) || saved;
  const at = () => Math.min(ui.sel, live().stops.length - 1);
  // `part`: { angle } or { stops }; `picked`: the one of them that is picked then.
  const save = (part, picked) => {
    const next = { ...live(), ...part };
    const sorted = inOrder(next.stops);
    const held = picked || next.stops[Math.min(ui.sel, next.stops.length - 1)];
    ui.draft = null;
    ui.sel = Math.max(0, sorted.indexOf(held));
    patchDevice(d.address, { gradient: { angle: next.angle, stops: sorted } });
    // The keyboard stays with the colour, also when it passed another.
    if (document.activeElement?.classList.contains('gradstop')) requestAnimationFrame(() => document.querySelector('.gradstop[data-sel]')?.focus());
  };
  const change = (i, part) => save({ stops: live().stops.map((s, k) => (k === i ? { ...s, ...part } : s)) });
  const moveTo = (i, to) => { const g = live(); ui.sel = i; ui.draft = { ...g, stops: g.stops.map((s, k) => (k === i ? { ...s, at: within(to) } : s)) }; emit(); };
  const letGo = () => { if (ui.draft) save({}); };
  const add = (to, color) => { const now = live().stops; if (now.length >= MOST) return; const s = { at: within(to), color: color || colorAt(now, to) }; save({ stops: [...now, s] }, s); };
  const remove = () => { const now = live().stops, i = at(); if (now.length > 2) save({ stops: now.filter((_, k) => k !== i) }, now[i ? i - 1 : 1]); };
  const reverse = () => { const next = live().stops.map((s) => ({ ...s, at: 100 - s.at })).reverse(); save({ stops: next }, next[next.length - 1 - at()]); };
  // A new one goes in the widest gap.
  const widest = () => {
    const ends = [0, ...inOrder(live().stops).map((s) => s.at), 100];
    let best = 0;
    for (let i = 1; i < ends.length - 1; i++) if (ends[i + 1] - ends[i] > ends[best + 1] - ends[best]) best = i;
    return (ends[best] + ends[best + 1]) / 2;
  };
  // The chooser for a marker's own colour, opened there: a double click, or Enter.
  const choose = (i) => {
    const input = document.querySelector('.gradbar .gradpick');
    if (!input) return;
    ui.sel = ui.picking = i;
    input.value = live().stops[i].color;
    input.style.left = live().stops[i].at + '%';
    try { input.showPicker(); } catch (e) { input.click(); }
    emit();
  };
  const along = (e) => { const r = e.currentTarget.closest('.gradbar').getBoundingClientRect(); return ((e.clientX - r.left) / r.width) * 100; };
  const keys = (e) => {
    if (e.key === 'Enter') { e.preventDefault(); choose(at()); return; }
    const i = at(), from = live().stops[i].at, by = e.shiftKey ? 10 : 1;
    const to = { ArrowLeft: from - by, ArrowDown: from - by, ArrowRight: from + by, ArrowUp: from + by, Home: 0, End: 100 }[e.key];
    if (to !== undefined) { e.preventDefault(); moveTo(i, to); } else if (e.key === 'Delete' && live().stops.length > 2) { e.preventDefault(); remove(); }
  };
  const full = stops.length >= MOST;
  const shown = { angle: saved.angle, stops: inOrder(stops) };
  return h('div', { class: 'gradedit' },
    h('p', { class: 'lbl' }, 'Presets'),
    h('div', { class: 'swatches', role: 'group', 'aria-label': 'Gradient presets' }, PRESETS.map(([name, ...colors]) => {
      const next = spread(colors);
      return h('button', { type: 'button', class: 'swatch wide', title: name, 'aria-label': name, 'aria-pressed': JSON.stringify(next) === JSON.stringify(shown.stops) ? 'true' : 'false',
        style: { background: gradientCss({ angle: 90, stops: next }) }, onclick: () => save({ stops: next }, next[0]) });
    })),
    h('p', { class: 'lbl' }, 'Colours'),
    h('div', { class: 'gradbar', title: full ? null : 'Click to add a colour here', style: { background: gradientCss({ angle: 90, stops: shown.stops }) },
      onclick: (e) => { if (e.target === e.currentTarget) add(along(e)); } },
    stops.map((s, i) => h('button', { type: 'button', role: 'slider', class: 'gradstop', 'data-key': 'gs-' + i, 'aria-label': 'Colour ' + (i + 1) + ' of ' + stops.length, 'aria-valuemin': 0, 'aria-valuemax': 100, 'aria-valuenow': s.at, 'aria-valuetext': s.at + ' %, ' + s.color, title: 'Drag to move, double-click to choose its colour',
      'data-sel': i === sel, style: { left: s.at + '%', background: s.color },
      onpointerdown: (e) => { if (e.button) return; e.currentTarget.setPointerCapture(e.pointerId); if (ui.sel !== i) { ui.sel = i; emit(); } },
      onpointermove: (e) => { if (e.currentTarget.hasPointerCapture(e.pointerId) && within(along(e)) !== live().stops[i]?.at) moveTo(i, along(e)); },
      onpointerup: letGo, onpointercancel: () => { ui.draft = null; emit(); },
      onfocus: () => { if (!ui.draft && ui.sel !== i) { ui.sel = i; emit(); } },
      onkeydown: keys, onkeyup: letGo, onblur: letGo, ondblclick: () => choose(i) })),
    // Kept as it is while the page is drawn again: the chooser may be open.
    h('input', { type: 'color', class: 'sr gradpick', 'data-key': 'gs-pick', 'data-keep': '', tabindex: -1, 'aria-hidden': 'true', style: { left: cur.at + '%' }, onchange: (e) => change(ui.picking, { color: e.target.value }) })),
    h('div', { class: 'wrap gap8 gradrow' },
      h('span', { class: 'strong500' }, 'Colour ' + (sel + 1) + ' of ' + stops.length),
      h('label', { class: 'inl' }, 'at', field({ id: 'gradat', type: 'number', min: 0, max: 100, width: 72, value: cur.at, label: 'Where this colour is, in percent',
        onCommit: (v) => { const to = Number(v); if (v !== '' && Number.isFinite(to) && within(to) !== cur.at) change(sel, { at: within(to) }); else emit(); } }), '%'),
      h('button', { type: 'button', class: 'act', disabled: full, title: full ? 'A gradient has ' + MOST + ' colours at most' : 'Adds one between the others', onclick: () => add(widest()) }, 'Add colour'),
      // The chooser opens at once, and what is chosen there is added.
      h('label', { class: 'act pick' + (full ? ' off' : ''), title: full ? 'A gradient has ' + MOST + ' colours at most' : 'Choose any colour to add' }, 'Add custom colour',
        h('input', { type: 'color', class: 'sr', value: cur.color, disabled: full, 'aria-label': 'Add custom colour', onchange: (e) => add(widest(), e.target.value) })),
      h('button', { type: 'button', class: 'act', disabled: stops.length <= 2, title: stops.length <= 2 ? 'A gradient has at least two colours' : null, onclick: remove }, 'Remove'),
      h('button', { type: 'button', class: 'act', onclick: reverse }, 'Reverse')),
    swatches({ label: 'Colour ' + (sel + 1), color: cur.color, onPick: (color) => change(at(), { color }), onOpen: () => { ui.picking = at(); }, onCustom: (color) => change(ui.picking, { color }) }),
    h('p', { class: 'lbl' }, 'Direction'),
    h('div', { class: 'graddir' },
      h('span', { class: 'gradshow', 'aria-hidden': 'true', style: { background: gradientCss(shown) } }),
      h('div', { class: 'stack6' },
        h('div', { class: 'grp', role: 'group', 'aria-label': 'Direction' }, DIRECTIONS.map(([angle, arrow, name]) => h('button', { type: 'button', title: name, 'aria-label': name, 'aria-pressed': angle === saved.angle, onclick: () => save({ angle }) }, arrow))),
        slider({ id: 'gradangle', label: 'Direction in degrees', min: 0, max: 359, value: saved.angle, fmt: (v) => v + '°', onCommit: (angle) => save({ angle }) }))));
}

// ---------- a device's ----------
// Its icon and colour: in the window, and in Home Assistant (docs/mqtt.md). Chosen once, if at all, so they open from
// the icon itself. Joy-Cons used together: each half's own, one at a time.
export const deviceLookButton = (d) => lookButton(deviceIcon(d, 40), devLabel(d), () => store.state.devices.find((x) => x.address === d.address), deviceLook);
export const nodeLookButton = (n) => lookButton(nodeIcon(n.serial, 32), nodeLabel(n), () => store.state.nodes.find((x) => x.serial === n.serial), nodeLookChoice);
const lookButton = (pic, name, now, draw) => h('button', { type: 'button', class: 'headicon', title: 'Change its icon and colour', 'aria-label': 'Icon and colour of ' + name, 'aria-haspopup': 'dialog',
  onclick: () => openPopup({ id: 'look', wide: true, title: () => 'Icon and colour', body: () => { const x = now(); return x && h('div', { class: 'lookbox' }, draw(x)); } }) },
pic, h('span', { class: 'sm' }, 'Change'));

function deviceLook(d) {
  const both = halves(store.state, d);
  if (both.length < 2) return lookEditor(d);
  const at = store.ui.lookHalf === 'left' ? 0 : 1;
  const half = both[at], other = both[1 - at];
  const same = () => {
    const color = half.settings.color || '', gradient = gradientOf(half.address, color);
    patchDevice(other.address, { icon: half.settings.icon || 'auto', ...(gradient ? { gradient } : { color }) });
  };
  return [h('div', { class: 'wrap gap8' },
      group({ label: 'Which half', view: true, value: at, options: [[0, 'Left half'], [1, 'Right half']], onPick: (v) => { store.ui.lookHalf = v ? 'right' : 'left'; emit(); } }),
      h('button', { type: 'button', class: 'act', onclick: same }, at ? 'Use on the left half too' : 'Use on the right half too'),
      both.filter((x) => x !== d).map((x) => savedBadge(store, 'device:' + x.address))),
    h('p', { class: 'note' }, 'Each half keeps its own look. Together they’re shown side by side.'),
    lookEditor(half)];
}

const iconName = (id) => DEVICE_ICONS.concat(JOYCON_ICONS).find(([i]) => i === id)[1];

function lookEditor(d) {
  const set = d.settings || {};
  const auto = autoIcon(d);
  const color = set.color || '';
  const gradient = gradientOf(d.address, color);
  // The one it had before One colour was chosen here, else a new one.
  const kept = (store.ui.keptGradients ||= {});
  const start = () => {
    if (kept[d.address]) { patchDevice(d.address, { gradient: kept[d.address] }); return; }
    const from = color || FIRST;
    const at = DEVICE_COLORS.findIndex(([c]) => c === from);
    patchDevice(d.address, { gradient: { angle: 90, stops: [{ at: 0, color: from }, { at: 100, color: DEVICE_COLORS[(at + 3) % DEVICE_COLORS.length][0] }] } });
  };
  // Keyed: what is typed or dragged for one half is never saved for the other.
  return h('div', { 'data-key': 'lookof-' + d.address },
    h('p', { class: 'lbl' }, 'Icon'),
    iconGrid({ groups: [['Icon', DEVICE_ICONS]], chosen: set.icon && set.icon !== 'auto' ? set.icon : 'auto', auto, autoTitle: 'Auto: by what it is (' + iconName(auto) + ')', color: gradient || color,
      onPick: (icon) => patchDevice(d.address, { icon }) }),
    h('p', { class: 'lbl' }, 'Colour'),
    h('div', { class: 'mb14' }, group({ label: 'Colour', value: gradient ? 'gradient' : 'one', options: [['one', 'One colour'], ['gradient', 'Gradient']],
      onPick: (v) => { if (v === 'one' && gradient) { kept[d.address] = gradient; editing(d.address).draft = null; patchDevice(d.address, { color }); } else if (v === 'gradient' && !gradient) start(); } })),
    gradient ? gradientEditor(d, gradient) : swatches({ label: 'Colour', color, none: true, onPick: (c) => patchDevice(d.address, { color: c }) }),
    h('p', { class: 'note' }, gradient ? 'Home Assistant, and servers with an older Blueteeth, get the first colour only.' : 'Shown in the lists here and in Home Assistant, which also gets the colour. The light of a DualSense or DualShock 4 has it too, unless its player has a colour of its own on the Players page.'));
}

// ---------- a node's ----------
function nodeLookChoice(n) {
  const { icon, color } = nodeLook(n.serial);
  const save = (part) => setNodeLook(n.serial, part);
  return [h('p', { class: 'lbl inl' }, 'Icon', savedBadge(store, 'look:' + n.serial)),
    iconGrid({ groups: NODE_ICONS, chosen: icon || 'auto', auto: 'node', autoTitle: 'Auto: a node', color, onPick: (id) => save({ icon: id === 'auto' ? '' : id }) }),
    h('p', { class: 'lbl' }, 'Colour'),
    swatches({ label: 'Colour', color, none: true, onPick: (c) => save({ color: c }) }),
    h('p', { class: 'note' }, 'Shown wherever this node is, on every server. Its line on the Signal page has the colour too.')];
}
