// Rooms on Home (docs/rooms.md): each holds its nodes, its PCs and the devices connected there. A device's card opens the
// choice of the PC it plays on; it can also be dragged onto a PC. "Edit rooms" adds, renames, orders and removes rooms
// and puts nodes and PCs in them; dragging one into another room does the same.
import { store, emit, patchDevice, addRoom, patchRoom, removeRoom, orderRooms, placeServer, placeNode } from './api.js';
import { offlineText, linkName, recentStutter, stutterShort } from './wifi.js';
import { h, icon, triIcon, mark, dbm, devLabel, slotOf, weakPct, nodeName, realNodes, isJoyCon, savedBadge, notice } from './dom.js';

const NODE = 'M7 3h10v18H7zM10 7h4M12 17h.01';
const PC = 'M3 5h18v11H3zM9 20h6M12 16v4';
const STATE = { this: 'This PC', connected: 'Connected', connecting: 'Connecting', away: 'Offline', refused: 'Refused', not_linked: 'Not linked' };
const isClient = (st) => st.service?.role === 'client';

export const members = (st) => (st.computers?.cluster?.members || []).filter((m) => m.state !== 'removed');
// The id of the PC a connected device plays on, or waits for.
export const playsAt = (st, d) => (!d.connected ? null : d.plays_on || d.held_by?.id || st.computers?.this?.id || null);

// ---------- where a device plays ----------
// A PC as a device's setting names it.
const asSetting = (m) => (m.this ? 'this' : m.id);
export function playOn(st, d, m) {
  // Joy-Cons used together play where the right half's setting says, so both get it.
  const both = d.settings?.joycon === 'pair' && d.pair_with ? [d.address, d.pair_with] : [d.address];
  for (const a of both) patchDevice(a, { computer: asSetting(m) });
}
// The PCs a device can play on: those that play devices, and are there to play them.
const choices = (st) => members(st).filter((m) => m.plays_devices !== false);

function playPicker(st, d) {
  const all = choices(st);
  const at = playsAt(st, d);
  const saved = store.saved['device:' + d.address];
  return h('div', { class: 'playpick', role: 'group', 'aria-label': 'Where ' + devLabel(d) + ' plays' },
    all.length > 1 ? [h('p', { class: 'lbl nomar' }, d.connected ? 'Play on' : 'Play on, when it wakes'),
      h('div', { class: 'picklist' }, all.map((m) => {
        const chosen = d.connected ? m.id === at : d.settings?.computer === asSetting(m);
        const off = m.state !== 'this' && m.state !== 'connected';
        return h('button', { type: 'button', class: 'pickrow', 'aria-pressed': chosen, disabled: off,
          onclick: () => { playOn(st, d, m); store.ui.playPick = null; emit(); } },
        h('span', { class: 'ell' }, m.name), h('span', { class: 'sm muted' }, off ? 'off' : m.this ? 'this PC' : m.room_name || ''));
      }))] : h('p', { class: 'sm muted nomar' }, 'It plays on this PC. Add another PC on the Network page to choose between them.'),
    saved?.state === 'error' ? h('p', { class: 'sm bad nomar', role: 'alert' }, saved.msg) : null,
    h('a', { class: 'link nomar', href: '#/devices/' + d.address }, 'All its settings →'));
}

// ---------- dragging ----------
// What is dragged: { kind: 'device' | 'node' | 'pc', id }. Kept here, since a page can't read it from the event until it's dropped.
let dragged = null, over = null;
const drag = (kind, id) => ({
  draggable: 'true',
  ondragstart: (e) => { dragged = { kind, id }; e.dataTransfer.effectAllowed = 'move'; e.dataTransfer.setData('text/plain', id); },
  ondragend: () => { dragged = null; over = null; emit(); },
});
const target = (key, takes, drop) => ({
  ondragover: (e) => { if (!dragged || !takes(dragged)) return; e.preventDefault(); e.stopPropagation(); if (over !== key) { over = key; emit(); } },
  ondragleave: (e) => { if (over === key && !e.currentTarget.contains(e.relatedTarget)) { over = null; emit(); } },
  ondrop: (e) => { if (!dragged || !takes(dragged)) return; e.preventDefault(); e.stopPropagation(); const what = dragged; dragged = null; over = null; drop(what); emit(); },
});

// ---------- what's in a room ----------
function deviceCard(st, d, weakDbm, many) {
  const weak = d.connected && typeof d.rssi === 'number' && d.rssi <= weakDbm;
  const slot = d.connected ? slotOf(st, d) : 0;
  const open = store.ui.playPick === d.address;
  const extra = [];
  // Joy-Con used together: each half's battery, left first.
  const mate = d.settings?.joycon === 'pair' && d.pair_with ? st.devices.find((x) => x.address === d.pair_with) : null;
  if (mate) {
    const isLeft = d.joycon?.side ? d.joycon.side === 'left' : /\(L\)/.test(d.name || '');
    const [left, right] = isLeft ? [d, mate] : [mate, d];
    const b = (x) => (x.battery != null ? Math.round(x.battery) + '%' : '—');
    extra.push(left.battery != null || right.battery != null ? 'L ' + b(left) + ' · R ' + b(right) : 'together');
  } else if (d.battery != null && d.connected) extra.push('battery ' + Math.round(d.battery) + '%');
  const at = members(st).find((m) => m.id === playsAt(st, d));
  const where = !d.connected ? 'Asleep' : d.waiting ? 'Waiting for ' + (d.plays_on_name || 'its PC')
    : members(st).length > 1 || d.plays_on ? 'Plays on ' + (at ? (at.this ? 'this PC' : at.name) : d.plays_on_name || 'another PC') : 'Connected';
  const via = many && d.connected ? nodeName(st, d.via?.node || d.node) : null;
  const inside = [
    h('span', { class: 'disc ' + (!d.connected ? 'off' : weak ? 'weak' : slot ? 'on' : 'ring'), 'aria-hidden': 'true' }, slot || ''),
    h('span', { class: 'devbody' },
      h('span', { class: 'between' }, h('span', { class: 'devname' }, slot ? h('span', { class: 'sr' }, 'Player ' + slot + ': ') : null, devLabel(d)), d.connected ? h('span', { class: 'mono muted sm' }, dbm(d.rssi)) : null),
      d.connected ? h('span', { class: 'bar' },
        d.rssi != null ? h('span', { class: 'fill' + (weak ? ' weak' : ''), style: { width: weakPct(d.rssi) + '%' } }) : null,
        h('span', { class: 'tick', style: { left: weakPct(weakDbm) + '%' } })) : null,
      h('span', { class: 'between sm muted' }, h('span', null, where + (via ? ' · through ' + via : '')), h('span', null, (weak ? ['weak signal'] : []).concat(extra).join(' · '))))];
  // A client changes nothing: its cards open the device's page.
  if (isClient(st)) return h('a', { class: 'dev', href: '#/devices/' + d.address }, inside);
  return h('div', { class: 'stack2', 'data-key': 'dev-' + d.address },
    h('button', { type: 'button', class: 'dev' + (open ? ' open' : ''), 'aria-expanded': open ? 'true' : 'false', title: members(st).length > 1 ? 'Choose where it plays, or drag it onto a PC' : null,
      ...drag('device', d.address), onclick: () => { store.ui.playPick = open ? null : d.address; emit(); } }, inside),
    open ? playPicker(st, d) : null);
}

function pcRow(st, m, room) {
  const off = m.state !== 'this' && m.state !== 'connected';
  const held = m.paused || m.unfit;
  const n = st.devices.filter((d) => d.connected && playsAt(st, d) === m.id && !(isJoyCon(d) && /\(L\)/.test(d.name || '') && d.settings?.joycon === 'pair' && d.pair_with)).length;
  const say = [m.this ? 'This PC' : STATE[m.state] || 'Connecting', m.role === 'client' ? 'client' : null,
    m.plays_devices === false ? 'plays no devices' : off ? null : n === 1 ? '1 playing here' : n + ' playing here'].filter(Boolean).join(' · ');
  const key = 'pc-' + m.id;
  const can = !isClient(st);
  const takes = (x) => x.kind === 'device' && m.plays_devices !== false && !off;
  return h('div', { class: 'pcrow' + (held ? ' paused' : '') + (over === key ? ' over' : ''), 'data-key': key, ...(can ? drag('pc', m.id) : {}),
    ...(can ? target(key, takes, (x) => { const d = st.devices.find((y) => y.address === x.id); if (d) playOn(st, d, m); }) : {}) },
    icon(PC, 20, { class: 'kindicon' }),
    h('div', { class: 'grow0' }, h('div', { class: 'strong500 wrapany' }, m.name), h('div', { class: 'sm muted' }, say)),
    held ? h('span', { class: 'pill btbadge' }, 'Paused') : room && room.pc === m.id ? h('span', { class: 'pill', title: '“The room’s PC”, for automations' }, 'Room’s PC') : null);
}

function nodeRow(st, n, bluetoothInfo) {
  const can = !isClient(st);
  return h('a', { class: 'pcrow', href: '#/nodes/' + encodeURIComponent(n.serial), 'data-key': 'node-' + n.serial, ...(can ? drag('node', n.serial) : {}) },
    icon(NODE, 20, { class: 'kindicon' }),
    h('div', { class: 'grow0' }, h('div', { class: 'strong500 wrapany' }, n.name || '…' + n.serial.slice(-4)),
      h('div', { class: 'sm muted' }, n.plugged_in ? 'Node · ' + linkName(n) + ' · ' + n.devices + ' of ' + n.max_devices : offlineText(n),
        n.plugged_in && n.latency_warning ? h('span', { class: 'warnv' }, ' · slow, ' + n.round_trip_ms + ' ms') : null,
        n.held_by ? ' · held by ' + n.held_by.name : null),
      recentStutter(n, 600) ? h('div', { class: 'sm warnv inl' }, triIcon(12), stutterShort(n.stutter)) : null),
    st.features?.node_bluetooth && bluetoothInfo(n).off ? h('span', { class: 'pill btbadge' }, 'Bluetooth off') : mark(n.plugged_in ? 'nodeok' : 'nodeoff'));
}

// ---------- editing ----------
function roomSelect(st, id, label, value, onPick) {
  return [h('label', { for: id, class: 'wrapany' }, label),
    h('select', { id, class: 'fld', onchange: (e) => onPick(e.target.value || null) },
      h('option', { value: '', selected: !value }, 'No room'),
      st.rooms.map((r) => h('option', { value: r.id, selected: r.id === value }, r.name)))];
}

function editBox(st, room, nodes, pcs, at) {
  const ids = st.rooms.map((r) => r.id);
  const move = (by) => { const next = ids.slice(); next.splice(at, 1); next.splice(at + by, 0, room.id); orderRooms(next); };
  const asking = store.ui.roomAsk === room?.id;
  return h('div', { class: 'stack6' },
    room && pcs.length > 1 ? h('div', { class: 'placeedit' }, h('label', { for: 'rpc-' + room.id }, 'Room’s PC'),
      h('select', { id: 'rpc-' + room.id, class: 'fld', onchange: (e) => patchRoom(room.id, { pc: e.target.value }) },
        h('option', { value: '', selected: !room.pc }, 'None chosen'), pcs.map((m) => h('option', { value: m.id, selected: room.pc === m.id }, m.name)))) : null,
    pcs.length + nodes.length ? h('div', { class: 'placeedit' },
      pcs.map((m) => roomSelect(st, 'rs-' + m.id, m.name, room?.id, (r) => placeServer(m.id, r))),
      nodes.map((n) => roomSelect(st, 'rn-' + n.serial, n.name || '…' + n.serial.slice(-4), room?.id, (r) => placeNode(n.serial, r)))) : null,
    !room ? null : asking
      ? h('div', { class: 'confirm', role: 'alertdialog', 'aria-label': 'Remove ' + room.name + '?' },
        h('span', null, h('b', null, 'Remove ' + room.name + '? '), 'What’s in it stays set up, in no room.'),
        h('button', { type: 'button', class: 'act danger', onclick: () => { store.ui.roomAsk = null; removeRoom(room.id); } }, 'Remove'),
        h('button', { type: 'button', class: 'act', onclick: () => { store.ui.roomAsk = null; emit(); } }, 'Keep'))
      : h('div', { class: 'wrap gap6' },
        h('button', { type: 'button', class: 'act', disabled: at === 0, 'aria-label': 'Move ' + room.name + ' earlier', onclick: () => move(-1) }, '←'),
        h('button', { type: 'button', class: 'act', disabled: at === ids.length - 1, 'aria-label': 'Move ' + room.name + ' later', onclick: () => move(1) }, '→'),
        h('button', { type: 'button', class: 'act danger', 'aria-label': 'Remove ' + room.name, onclick: () => { store.ui.roomAsk = room.id; emit(); } }, 'Remove…')));
}

function placeCard(st, room, at, has, weakDbm, bluetoothInfo) {
  const { nodes, pcs, devs } = has;
  const editing = store.ui.editRooms && !isClient(st);
  const key = 'room-' + (room ? room.id : 'none');
  const takes = (x) => x.kind !== 'device';
  const drop = (x) => { if (x.kind === 'pc') placeServer(x.id, room ? room.id : null); else placeNode(x.id, room ? room.id : null); };
  const awake = devs.filter((d) => d.connected).length;
  return h('section', { class: 'place' + (over === key ? ' over' : ''), 'data-key': key, 'aria-label': room ? room.name : 'No room', ...(isClient(st) ? {} : target(key, takes, drop)) },
    h('div', { class: 'placehead' },
      editing && room
        ? h('input', { class: 'fld grow0', value: room.name, maxlength: 64, 'aria-label': 'Name of ' + room.name, onchange: (e) => { const v = e.target.value.trim(); if (v && v !== room.name) patchRoom(room.id, { name: v }); else { e.target.value = room.name; } } })
        : h('h3', { class: 'h3 wrapany' }, room ? room.name : 'No room'),
      h('span', { class: 'sm muted' }, awake ? awake + ' connected' : '')),
    pcs.length || nodes.length ? h('div', { class: 'stack6' }, pcs.map((m) => pcRow(st, m, room)), nodes.map((n) => nodeRow(st, n, bluetoothInfo))) : null,
    devs.length ? h('div', { class: 'stack6' }, devs.map((d) => deviceCard(st, d, weakDbm, nodes.length > 1)))
      : nodes.length ? null : pcs.length ? h('p', { class: 'sm muted nomar' }, 'No node here, so no device connects in this room.') : h('div', { class: 'dashed' }, 'Empty. Drag a node or a PC here, or use Edit rooms.'),
    editing ? editBox(st, room, nodes, pcs, at) : null);
}

// The Rooms panel. `devs` without the hidden Joy-Con halves; bluetoothInfo from pages/nodes.js.
export function roomsPanel(st, devs, weakDbm, bluetoothInfo) {
  const rooms = st.rooms || [];
  const boards = realNodes(st);
  const inRoom = (id) => ({
    nodes: boards.filter((n) => (n.room_id || null) === id),
    pcs: members(st).filter((m) => (m.room_id || null) === id),
    // Awake first; asleep ones without a home room are listed below the rooms.
    devs: devs.filter((d) => (d.room_id || null) === id && (d.connected || id)).sort((a, b) => b.connected - a.connected),
  });
  const none = inRoom(null);
  const asleep = devs.filter((d) => !d.connected && !d.room_id);
  const editing = store.ui.editRooms;
  const add = async (e) => {
    e.preventDefault();
    const f = document.getElementById('newroom');
    if (f.value.trim() && await addRoom(f.value.trim())) f.value = '';
  };
  return h('section', { class: 'panel c-tl grow2', 'aria-labelledby': 'map-h' },
    h('div', { class: 'phead' }, h('h2', { id: 'map-h', class: 'h2' }, 'Rooms'),
      h('span', { class: 'sm muted grow0' }, isClient(st) ? 'What is in each room, and the devices connected there now.'
        : choices(st).length > 1 ? 'Click a device to choose where it plays, or drag it onto a PC.' : 'What is in each room, and the devices connected there now.'),
      savedBadge(store, 'rooms'),
      isClient(st) ? null : h('button', { type: 'button', class: 'act', 'aria-pressed': editing ? 'true' : 'false', onclick: () => { store.ui.editRooms = !editing; store.ui.roomAsk = null; emit(); } }, editing ? 'Done' : 'Edit rooms')),
    !boards.length ? notice('No nodes yet. Plug a node in by USB: the Firmware page shows how to set up a new board.', 'info') : null,
    editing ? h('form', { class: 'newroom topgap12', onsubmit: add }, h('label', { for: 'newroom', class: 'sr' }, 'New room’s name'),
      h('input', { id: 'newroom', class: 'fld', 'data-keep': '', maxlength: 64, autocomplete: 'off', placeholder: 'New room, such as Den' }),
      h('button', { type: 'submit', class: 'act' }, 'Add room')) : null,
    h('div', { class: 'places topgap12' },
      rooms.map((r, i) => placeCard(st, r, i, inRoom(r.id), weakDbm, bluetoothInfo)),
      none.nodes.length + none.pcs.length + none.devs.length ? placeCard(st, null, 0, none, weakDbm, bluetoothInfo) : null),
    h('div', { class: 'sleepers' }, h('span', { class: 'sm muted' }, asleep.length ? 'Paired, asleep:' : 'No other sleeping devices.'),
      asleep.map((d) => h('a', { class: 'pill', href: '#/devices/' + d.address }, mark('asleep'), devLabel(d)))));
}
