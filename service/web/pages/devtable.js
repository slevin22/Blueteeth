// The Devices page's table (docs/gui-plan.md): every device a row, with search, filters and sorting by column. A row
// opens the device's details beside it; the table then keeps its first three columns.
import { store, emit } from '../api.js';
import { roomsAround, roomWithin, roomChoices, h, group, choose, mark, icon, dbm, devLabel, nodeName, nodeOf, playsAt, slotOf, weakPct, batteries, batteryMark, weakest, cantPlayOn, placeName, seatWait } from '../dom.js';
import { deviceIcon, nodeIcon } from '../icons.js';
import { choices, asSetting, playOn, wishLine } from '../places.js';

// Fewer devices than this are seen at a glance: search and the finer filters would only be in the way.
const MANY = 8;
const LOW = 15; // percent, as batteryMark
const KEPT = 'blueteeth-devices-view';
const NONE = { show: 'all', type: '', room: '', pc: '', low: false };
const TYPES = [['controller', 'Controllers'], ['keyboard', 'Keyboards'], ['mouse', 'Mice'], ['other', 'Other devices']];

// ---------- what's chosen ----------
// Kept in this browser, but for the search: coming back to a list cut short by an old search would puzzle.
const view = { ...NONE, sort: 'status', down: false, search: '', open: false };
try {
  const kept = JSON.parse(localStorage.getItem(KEPT) || '{}');
  for (const k of ['show', 'type', 'room', 'pc', 'low', 'sort', 'down']) if (typeof kept[k] === typeof view[k]) view[k] = kept[k];
} catch (e) { /* storage may be blocked, or hold something else */ }

function set(change) {
  Object.assign(view, change);
  order = null;
  const { show, type, room, pc, low, sort, down } = view;
  try { localStorage.setItem(KEPT, JSON.stringify({ show, type, room, pc, low, sort, down })); } catch (e) { /* kept until the window closes */ }
  emit();
}
function clear() {
  const box = document.getElementById('dsearch');
  if (box) box.value = ''; // a focused field keeps its text through a rebuild
  set({ ...NONE, search: '' });
}

// ---------- what a row says ----------
const typeOf = (d) => (TYPES.some(([t]) => t === d.kind) ? d.kind : 'other');
const lowest = (st, d) => { const all = batteries(st, d).map(([, b]) => b.percent); return all.length ? Math.min(...all) : null; };

// The room it's in: its node's while connected, else its home room.
function roomOf(st, d) {
  const id = d.connected ? d.room_id : d.settings?.room;
  return (st.rooms || []).find((r) => r.id === id) || null;
}

// The PC it plays on now; asleep, the one it will.
function pcOf(st, d) {
  const all = choices(st);
  const at = playsAt(st, d);
  if (at) return all.find((m) => m.id === at) || null;
  const own = d.settings?.computer;
  const wanted = own && own !== 'default' ? own : store.settings?.computers?.default || 'this';
  return all.find((m) => asSetting(m) === wanted) || null;
}

function row(st, d, weakDbm) {
  const pc = pcOf(st, d);
  const room = roomOf(st, d);
  const node = d.connected && nodeOf(d) ? nodeName(st, nodeOf(d)) : '';
  const server = d.connected && st.computers?.cluster?.in_cluster ? d.via?.server || d.held_by?.name || '' : '';
  const rssi = d.connected ? weakest(st, d)?.rssi ?? null : null;
  const weak = rssi != null && rssi <= weakDbm;
  const status = !d.connected ? 'Asleep' : seatWait(d) ? seatWait(d) : d.waiting ? 'Waiting for ' + (d.plays_on_name || 'its PC') : 'Connected';
  const around = room ? roomsAround(st, room.id).map((r) => r.name).join(' ') : '';
  return { d, pc, room, around, node, server, rssi, weak, status, name: devLabel(d), battery: lowest(st, d), slot: slotOf(st, d) };
}

// ---------- filters ----------
const words = (r) => [r.name, r.d.name, r.d.settings?.name, r.d.family, r.status, r.node, r.around, r.server, r.pc?.name, r.slot ? 'Player ' + r.slot : '', r.d.address]
  .filter(Boolean).join(' ').toLowerCase();

function shows(r, f) {
  if (f.show !== 'all' && (f.show === 'conn') !== !!r.d.connected) return false;
  if (f.type && typeOf(r.d) !== f.type) return false;
  if (f.room && !(r.room && roomWithin(f.st, r.room.id, f.room))) return false;
  if (f.pc && r.pc?.id !== f.pc) return false;
  if (f.low && !(r.battery != null && r.battery <= LOW)) return false;
  const said = words(r);
  return f.search.toLowerCase().split(/\s+/).every((w) => said.includes(w));
}

// ---------- order ----------
const byName = (a, b) => a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: 'base' });
const text = (of) => (a, b) => of(a).localeCompare(of(b), undefined, { numeric: true, sensitivity: 'base' });
const rank = (r) => (!r.d.connected ? 2 : r.d.waiting || r.d.console_full ? 1 : 0);
// [column, heading, what is sorted (null, '' and NaN last either way), how]
const COLUMNS = [
  ['name', 'Device', (r) => r.name, byName],
  ['status', 'Status', rank, (a, b) => rank(a) - rank(b)],
  ['battery', 'Battery', (r) => r.battery, (a, b) => a.battery - b.battery],
  ['pc', 'Plays on', (r) => r.pc?.name, text((r) => r.pc.name)],
  ['node', 'Node and room', (r) => r.node || r.room?.name, text((r) => r.node || r.room.name)],
  ['signal', 'Signal', (r) => r.rssi, (a, b) => b.rssi - a.rssi],
];

// The addresses in the order last sorted. It holds while the page is open, so that no row moves under the pointer when
// a signal or battery changes; choosing a column or filter, or coming back to the page, sorts again.
let order = null;
window.addEventListener('hashchange', () => { if (!/^#\/devices(\/|$)/.test(location.hash)) order = null; });

function sorted(rows) {
  if (!order) {
    const [, , of, how] = COLUMNS.find(([k]) => k === view.sort) || COLUMNS[1];
    const empty = (r) => { const v = of(r); return v == null || v === ''; };
    order = rows.slice().sort((a, b) => empty(a) - empty(b) || (empty(a) ? 0 : how(a, b) * (view.down ? -1 : 1)) || byName(a, b)).map((r) => r.d.address);
  }
  for (const r of rows) if (!order.includes(r.d.address)) order.push(r.d.address);
  const at = new Map(order.map((a, i) => [a, i]));
  return rows.slice().sort((a, b) => at.get(a.d.address) - at.get(b.d.address));
}

function heading([key, label]) {
  const on = view.sort === key;
  return h('th', { scope: 'col', class: 'dc-' + key, 'aria-sort': on ? (view.down ? 'descending' : 'ascending') : null },
    h('button', { type: 'button', class: 'dsort', 'data-view': '', onclick: () => set({ sort: key, down: on ? !view.down : false }) },
      label, h('span', { class: 'darrow' + (on ? '' : ' off'), 'aria-hidden': 'true' }, on && view.down ? '↓' : '↑')));
}

// ---------- the table ----------
function playCell(st, r) {
  const all = choices(st);
  return choose({ label: 'Where ' + r.name + ' plays', value: r.pc?.id ?? null, onPick: (id) => { const m = all.find((x) => x.id === id); if (m) playOn(st, r.d, m); },
    options: [...(r.pc ? [] : [[null, '—']]), ...all.map((m) => { const why = cantPlayOn(st, r.d, m); return [m.id, placeName(m), why ? m.name + ': ' + why : null]; })] });
}

function line(st, r, cur, weakDbm, withPcs) {
  const { d } = r;
  const open = d.address === cur;
  const place = [r.room && r.room.name !== r.node ? r.room.name : '', r.server ? 'on ' + r.server : ''].filter(Boolean).join(', ');
  return h('tr', { 'data-key': d.address, class: open ? 'sel' : null },
    h('td', { class: 'dc-name' }, h('div', { class: 'iconrow' }, deviceIcon(d, 22),
      h('div', { class: 'grow0' },
        h('a', { id: 'dl-' + d.address, class: 'dlink strong500 wrapany', href: open ? '#/devices' : '#/devices/' + d.address, 'aria-expanded': open ? 'true' : 'false' }, r.name),
        r.slot ? h('span', { class: 'block sm muted' }, 'Player ' + r.slot) : null,
        wishLine(d)))),
    h('td', { class: 'dc-status' }, h('span', { class: 'inl' }, mark(!d.connected ? 'asleep' : r.weak ? 'weak' : 'live'), h('span', { class: d.connected ? null : 'muted' }, r.status)),
      h('span', { class: 'dphone sm muted' }, [r.node || (r.room ? r.room.name : ''), r.weak ? 'weak signal' : ''].filter(Boolean).map((t) => ' · ' + t).join(''))),
    h('td', { class: 'dc-battery' }, batteryMark(st, d) || h('span', { class: 'muted' }, '—')),
    withPcs ? h('td', { class: 'dc-pc' }, playCell(st, r)) : null,
    h('td', { class: 'dc-node' }, r.node ? [h('span', { class: 'iconrow' }, nodeIcon(nodeOf(r.d), 16), h('span', { class: 'wrapany' }, r.node)), place ? h('span', { class: 'block sm muted wrapany' }, place) : null]
      : r.room ? h('span', { class: 'muted wrapany', title: 'Its home room' }, r.room.name) : h('span', { class: 'muted' }, '—')),
    h('td', { class: 'dc-signal' }, r.rssi != null
      ? [h('span', { class: 'bar thin', 'aria-hidden': 'true' }, h('span', { class: 'fill' + (r.weak ? ' weak' : ''), style: { width: weakPct(r.rssi) + '%' } })),
        h('span', { class: 'sm nowrap ' + (r.weak ? 'changed' : 'muted') }, dbm(r.rssi) + (r.weak ? ', weak' : ''))]
      : h('span', { class: 'muted' }, '—')));
}

function tools(st, rows, f, any) {
  const nConn = rows.filter((r) => r.d.connected).length;
  const show = group({ label: 'Show', view: true, value: f.show, onPick: (v) => set({ show: v }),
    options: [['all', 'All ' + rows.length], ['conn', 'Connected ' + nConn], ['asleep', 'Asleep ' + (rows.length - nConn)]] });
  if (rows.length < MANY && !any) return h('div', { class: 'dtools' }, show);
  const types = TYPES.filter(([t]) => t === f.type || rows.some((r) => typeOf(r.d) === t));
  const pcs = choices(st);
  const pick = (label, key, all, options) => choose({ label, view: true, value: f[key], onPick: (v) => set({ [key]: v }), options: [['', all], ...options] });
  const finer = [f.type, f.room, f.pc, f.low].filter(Boolean).length;
  return h('div', { class: 'dtools' },
    h('input', { id: 'dsearch', type: 'search', class: 'fld', 'data-view': '', 'aria-label': 'Search devices', placeholder: 'Search by name, room, node or PC', value: view.search,
      autocomplete: 'off', spellcheck: 'false', oninput: (e) => set({ search: e.target.value }) }),
    show,
    h('button', { type: 'button', class: 'act dmore', 'data-view': '', 'aria-expanded': view.open ? 'true' : 'false', onclick: () => { view.open = !view.open; emit(); } }, 'Filters' + (finer ? ' (' + finer + ')' : '')),
    h('div', { class: 'dfine' + (view.open ? ' open' : '') },
      types.length > 1 ? pick('Type', 'type', 'Any type', types) : null,
      (st.rooms || []).length ? pick('Room', 'room', 'Any room', roomChoices(st)) : null,
      pcs.length > 1 ? pick('Plays on', 'pc', 'Any PC', pcs.map((m) => [m.id, placeName(m)])) : null,
      h('button', { type: 'button', class: 'act dlow', 'data-view': '', 'aria-pressed': f.low ? 'true' : 'false', title: LOW + ' % or less, or was when last known', onclick: () => set({ low: !f.low }) }, 'Low battery'),
      any ? h('button', { type: 'button', class: 'link', 'data-view': '', onclick: clear }, 'Clear') : null));
}

// The search, filters and table for `devs`; `cur` is the address of the one whose details are open, or null.
export function deviceTable(st, devs, cur, weakDbm) {
  if (!devs.length) return h('p', { class: 'muted' }, 'No paired devices yet.');
  const pcs = choices(st);
  // A room or PC that's gone since filters nothing.
  const f = { ...view, st, search: view.search.trim(), room: (st.rooms || []).some((r) => r.id === view.room) ? view.room : '', pc: pcs.length > 1 && pcs.some((m) => m.id === view.pc) ? view.pc : '' };
  const any = !!(f.type || f.room || f.pc || f.low || f.search);
  const all = devs.map((d) => row(st, d, weakDbm));
  const shown = sorted(all).filter((r) => shows(r, f));
  const cols = COLUMNS.filter(([k]) => k !== 'pc' || pcs.length > 1);
  return [
    tools(st, all, f, any),
    h('p', { class: 'sr', role: 'status' }, any ? shown.length + ' of ' + all.length + ' devices shown' : ''),
    shown.length
      ? h('table', { class: 'tbl devtbl' + (cur ? ' short' : '') }, h('thead', null, h('tr', null, cols.map(heading))),
        h('tbody', null, shown.map((r) => line(st, r, cur, weakDbm, pcs.length > 1))))
      : h('div', { class: 'dnone' }, h('p', null, 'No device matches.'), h('button', { type: 'button', class: 'act', 'data-view': '', onclick: clear }, 'Show all devices')),
  ];
}

// ---------- closing the details ----------
let back = null; // the row that takes focus when the details have closed
const opened = () => { const m = location.hash.match(/^#\/devices\/([^/]+)$/); return m ? decodeURIComponent(m[1]) : null; };
export function closeDetails() { back = opened(); location.hash = '#/devices'; }
export const closeButton = () => h('button', { type: 'button', class: 'dclose', 'data-view': '', 'aria-label': 'Close details', title: 'Close (Esc)', onclick: closeDetails }, icon('M6 6l12 12M18 6 6 18', 18));
document.addEventListener('keydown', (e) => {
  if (e.key !== 'Escape' || e.defaultPrevented || !opened() || document.querySelector('[role="alertdialog"], #moremenu')) return;
  if (e.target.closest?.('input, select, textarea')) return;
  closeDetails();
});
window.addEventListener('hashchange', () => {
  const a = back;
  back = null;
  if (a && location.hash === '#/devices') requestAnimationFrame(() => document.getElementById('dl-' + a)?.focus({ preventScroll: true }));
});
