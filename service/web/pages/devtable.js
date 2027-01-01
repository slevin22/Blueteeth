// The Devices page's table (docs/gui-plan.md): every device a row, with search, filters and sorting by column. A row
// opens the device's details beside it; the table then keeps its first three columns.
import { store } from '../api.js';
import { listing } from '../listing.js';
import { roomsAround, roomWithin, roomChoices, h, group, choose, mark, icon, signalText, signalBar, devLabel, nodeName, nodeOf, playsAt, slotOf, batteries, batteryMark, weakest, cantPlayOn, placeName, seatWait } from '../dom.js';
import { deviceIcon, nodeIcon } from '../icons.js';
import { choices, asSetting, playOn, wishLine } from '../places.js';

const LOW = 15; // percent, as batteryMark
const TYPES = [['controller', 'Controllers'], ['keyboard', 'Keyboards'], ['mouse', 'Mice'], ['audio', 'Headphones and speakers'], ['other', 'Other devices']];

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
  const node = d.phone ? 'Phone’s browser' : d.connected && nodeOf(d) ? nodeName(st, nodeOf(d)) : '';
  const server = d.connected && st.computers?.cluster?.in_cluster ? d.via?.server || d.held_by?.name || '' : '';
  const rssi = d.connected ? weakest(st, d)?.rssi ?? null : null;
  const weak = rssi != null && rssi <= weakDbm;
  const status = !d.connected ? 'Asleep' : seatWait(d) ? seatWait(d) : d.waiting ? 'Waiting for ' + (d.plays_on_name || 'its PC') : 'Connected';
  const around = room ? roomsAround(st, room.id).map((r) => r.name).join(' ') : '';
  return { d, pc, room, around, node, server, rssi, weak, status, name: devLabel(d), battery: lowest(st, d), slot: slotOf(st, d) };
}

const words = (r) => [r.name, r.d.name, r.d.settings?.name, r.d.family, r.status, r.node, r.around, r.server, r.pc?.name, r.slot ? 'Player ' + r.slot : '', r.d.address].filter(Boolean).join(' ');
const rank = (r) => (!r.d.connected ? 2 : r.d.waiting || r.d.console_full ? 1 : 0);

// ---------- the table ----------
function playCell(st, r) {
  const all = choices(st);
  return choose({ label: 'Where ' + r.name + ' plays', value: r.pc?.id ?? null, onPick: (id) => { const m = all.find((x) => x.id === id); if (m) playOn(st, r.d, m); },
    options: [...(r.pc ? [] : [[null, '—']]), ...all.map((m) => { const why = cantPlayOn(st, r.d, m); return [m.id, placeName(m), why ? m.name + ': ' + why : null]; })] });
}

const dash = () => h('span', { class: 'muted' }, '—');

// The search, filters and table for `devs`; `cur` is the address of the one whose details are open, or null.
export function deviceTable(st, devs, cur, weakDbm) {
  const pcs = choices(st);
  const rows = devs.map((d) => row(st, d, weakDbm));
  const nConn = rows.filter((r) => r.d.connected).length;
  const columns = [
    { id: 'name', label: 'Device', fixed: true, of: (r) => r.name, cell: (r) => h('div', { class: 'iconrow' }, deviceIcon(r.d, 22),
      h('div', { class: 'grow0' },
        h('a', { id: 'dl-' + r.d.address, class: 'dlink strong500 wrapany', href: r.d.address === cur ? '#/devices' : '#/devices/' + r.d.address, 'aria-expanded': r.d.address === cur ? 'true' : 'false' }, r.name),
        r.slot ? h('span', { class: 'block sm muted' }, 'Player ' + r.slot) : null,
        wishLine(r.d))) },
    { id: 'status', label: 'Status', fixed: true, of: rank, cell: (r) => [h('span', { class: 'inl' }, mark(!r.d.connected ? 'asleep' : r.weak ? 'weak' : 'live'), h('span', { class: r.d.connected ? null : 'muted' }, r.status)),
      h('span', { class: 'dphone sm muted' }, [r.node || (r.room ? r.room.name : ''), r.weak ? 'weak signal' : ''].filter(Boolean).map((t) => ' · ' + t).join(''))] },
    { id: 'battery', label: 'Battery', of: (r) => r.battery, cell: (r) => batteryMark(st, r.d) || dash() },
    pcs.length > 1 ? { id: 'pc', label: 'Plays on', of: (r) => r.pc?.name, cell: (r) => playCell(st, r) } : null,
    { id: 'node', label: 'Node and room', of: (r) => r.node || r.room?.name, cell: (r) => {
      const place = [r.room && r.room.name !== r.node ? r.room.name : '', r.server ? 'on ' + r.server : ''].filter(Boolean).join(', ');
      return r.node ? [h('span', { class: 'iconrow' }, r.d.phone ? null : nodeIcon(nodeOf(r.d), 16), h('span', { class: 'wrapany' }, r.node)), place ? h('span', { class: 'block sm muted wrapany' }, place) : null]
        : r.room ? h('span', { class: 'muted wrapany', title: 'Its home room' }, r.room.name) : dash();
    } },
    { id: 'signal', label: 'Signal', of: (r) => (r.rssi == null ? null : -r.rssi), cell: (r) => (r.rssi != null
      ? [signalBar(r.rssi, weakDbm, ' thin'), h('span', { class: 'sm nowrap ' + (r.weak ? 'changed' : 'muted') }, signalText(r.rssi, weakDbm))] : dash()) },
  ].filter(Boolean);
  return listing({ id: 'devices', rows, key: (r) => r.d.address, columns, words, name: (r) => r.name, noun: 'devices', find: 'Search by name, room, node or PC', sort: 'status', cur,
    none: h('p', { class: 'muted' }, 'No paired devices yet.'),
    filters: [
      { id: 'show', always: true, test: (r, v) => v === 'all' || (v === 'conn') === !!r.d.connected, pick: ({ value, set }) => group({ label: 'Show', view: true, value: value || 'all', onPick: set,
        options: [['all', 'All ' + rows.length], ['conn', 'Connected ' + nConn], ['asleep', 'Asleep ' + (rows.length - nConn)]] }) },
      { id: 'type', label: 'Type', all: 'Any type', options: TYPES.filter(([t]) => rows.some((r) => typeOf(r.d) === t)), test: (r, v) => typeOf(r.d) === v },
      { id: 'room', label: 'Room', all: 'Any room', options: roomChoices(st), test: (r, v) => !!r.room && roomWithin(st, r.room.id, v) },
      { id: 'pc', label: 'Plays on', all: 'Any PC', options: pcs.map((m) => [m.id, placeName(m)]), test: (r, v) => r.pc?.id === v },
      { id: 'battery', label: 'Battery', all: 'Any battery', options: [['low', 'Low battery'], ['ok', 'Above ' + LOW + ' %']], test: (r, v) => r.battery != null && (r.battery <= LOW) === (v === 'low') },
    ],
    groups: [['room', 'room', (r) => r.room?.name], ['type', 'type', (r) => TYPES.find(([t]) => t === typeOf(r.d))[1]], ['pc', 'where it plays', (r) => (r.pc ? placeName(r.pc) : null)], ['node', 'node', (r) => r.node],
      ['server', 'server', (r) => (r.d.connected ? r.server || store.state.computers?.this?.name : null)], ['status', 'status', (r) => r.status]] });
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
