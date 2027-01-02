// Rooms on Home (docs/rooms.md): each holds its nodes, its PCs and the devices connected there. A device's card opens the
// choice of the PC it plays on and the node it connects through; it can also be dragged onto either. "Edit rooms" adds, renames, orders and removes rooms
// and puts nodes, PCs and other rooms in them; dragging one into another room does the same.
import { store, emit, patchDevice, connectThrough, addRoom, patchRoom, removeRoom, orderRooms, placeServer, placeNode, looksOnly, isLimited } from './api.js';
import { offlineText, linkName, recentStutter, stutterShort } from './wifi.js';
import { nodeIcon, deviceIcon } from './icons.js';
import { openPopup, closePopup } from './popup.js';
import { ends, endHref, endIcon } from './ends.js';
import { roomOf } from './paths.js';
import { linkTo } from './links.js';
import { isOlder } from './pages/nodes.js';
import { roomById, roomsAround, roomWithin, roomChoices, h, icon, triIcon, mark, signalText, signalBar, devLabel, slotOf, nodeName, nodeLabel, realNodes, visibleDevices, batteries, battSaid, weakest, savedBadge, saveFailed, spent, refusal, confirmBox, notice, nodeOf, playsAt, consoles, places as otherPlaces, cantPlayOn, placeName, seatWait, isSound, isPadNode } from './dom.js';

const PC = 'M3 5h18v11H3zM9 20h6M12 16v4';
const STATE = { this: 'This PC', connected: 'Connected', connecting: 'Connecting', away: 'Offline', refused: 'Refused', not_linked: 'Not linked' };

export const members = (st) => (st.computers?.cluster?.members || []).filter((m) => m.state !== 'removed');

// ---------- where a device plays ----------
// A PC as a device's setting names it.
export const asSetting = (m) => (m.this ? 'this' : m.id);
export function playOn(st, d, m) {
  // Joy-Cons used together play where the right half's setting says, so both get it.
  const both = d.settings?.joycon === 'pair' && d.pair_with ? [d.address, d.pair_with] : [d.address];
  for (const a of both) patchDevice(a, { computer: asSetting(m) });
}
// ---------- the node it connects through ----------
// A console's Bluetooth controller takes no devices.
const nodeReady = (n) => n.plugged_in && !isPadNode(n) && n.bluetooth?.enabled !== false && n.bluetooth?.wanted !== false;
// Why it can't have these headphones, or null (service: web/through.rs). They don't come by themselves: the node calls them.
const noSound = (st, d, n) => (!n.board?.sound ? 'can’t play sound' : isOlder(n.firmware, '0.27.0') ? 'needs an update'
  : st.devices.some((x) => isSound(x) && x.connected && x.address !== d.address && nodeOf(x) === n.serial) ? 'has others on it' : null);
const waiting = (d) => d.wish?.state === 'waiting';
// What became of choosing a node, or null.
function wishText(d) {
  const asked = store.saved['through:' + d.address];
  // A failed try is said for a while, not for ever.
  if (asked?.state === 'error' && Date.now() - asked.at < 30000) return { bad: true, text: 'Couldn’t connect it through that node: ' + refusal(asked.msg).replace(/[.\s]+$/, '') + '. Wake it and try again.' };
  if (waiting(d)) return { text: 'Connecting through ' + d.wish.node_name + (isSound(d) ? '… It has to be on, and near that node.' : '… If it doesn’t come, press its home button, or a key.') };
  return d.wish ? { bad: true, text: 'It didn’t reach ' + d.wish.node_name + '.' + (d.connected ? '' : isSound(d) ? ' Switch it off and on near that node, or choose another.' : ' Wake it closer to that node.') } : null;
}
export const wishLine = (d) => { const w = wishText(d); return w ? h('p', { class: 'sm nomar ' + (w.bad ? 'warnv' : 'muted'), role: 'status' }, w.text) : null; };

// The nodes it can connect through, to pick one; null with fewer than two. Home's card and the device page show it.
// Rooms are changed by those who may change more than where a device is.
export const editsRooms = () => !looksOnly() && !isLimited();

export function throughPick(st, d, after) {
  const nodes = realNodes(st), sound = isSound(d);
  if (nodes.length < 2 || d.phone) return null;
  return [h('p', { class: 'lbl nomar' }, 'Connect through'),
    h('div', { class: 'picklist', 'data-limited': '' }, nodes.map((n) => {
      const now = d.connected && nodeOf(d) === n.serial;
      return h('button', { type: 'button', class: 'pickrow', 'aria-pressed': now || (waiting(d) && d.wish.node === n.serial), disabled: !now && (!nodeReady(n) || (sound && !!noSound(st, d, n))),
        onclick: () => { if (now) return; connectThrough(d.address, n.serial); after?.(); emit(); } },
      h('span', { class: 'iconrow' }, nodeIcon(n.serial, 16), h('span', { class: 'ell', title: n.name || null }, nodeLabel(n))), h('span', { class: now ? 'sm' : 'sm muted' }, now ? 'connected here' : !n.plugged_in ? 'offline' : isPadNode(n) ? 'a console’s controller' : !nodeReady(n) ? 'Bluetooth off' : sound && noSound(st, d, n) ? noSound(st, d, n) : n.room_name && n.room_name !== n.name ? n.room_name : ''));
    })), sound ? h('p', { class: 'note' }, 'The sound stops for some seconds while it changes.') : null];
}

// How a change of "Plays on" went, on the card (the picker it was made in has closed by then).
function playSaved(st, d) {
  const keys = [d.address].concat(d.settings?.joycon === 'pair' && d.pair_with ? [d.pair_with] : []).map((a) => 'device:' + a);
  const failed = keys.find((k) => store.saved[k]?.state === 'error' && Date.now() - store.saved[k].at < 30000);
  if (failed) return saveFailed(store, failed);
  const saved = store.saved[keys[0]];
  return saved?.state === 'saved' && Date.now() - saved.at < 8000 ? h('p', { class: 'sm muted nomar' + spent(saved.at), role: 'status' }, 'Saved') : null;
}

// The PCs a device can play on: those that play devices, and are there to play them. Then the consoles and TV boxes.
export const choices = (st) => members(st).filter((m) => m.plays_devices !== false).concat(otherPlaces(st));

// Where a device plays and connects, over the page.
const pickWhere = (address) => {
  const now = () => store.state.devices.find((x) => x.address === address);
  openPopup({ id: 'where-' + address, title: () => devLabel(now()), body: () => { const d = now(); return d && playPicker(store.state, d); } });
};

function playPicker(st, d) {
  const all = choices(st);
  const at = playsAt(st, d);
  return h('div', { class: 'playpick', role: 'group', 'aria-label': 'Where ' + devLabel(d) + ' plays and connects' },
    all.length > 1 ? [h('p', { class: 'lbl nomar' }, d.connected ? 'Plays on' : 'Plays on, when it wakes'),
      h('div', { class: 'picklist', 'data-limited': '' }, all.map((m) => {
        const chosen = d.connected ? m.id === at : d.settings?.computer === asSetting(m);
        const why = cantPlayOn(st, d, m);
        return h('button', { type: 'button', class: 'pickrow', 'aria-pressed': chosen, disabled: !!why,
          onclick: () => { playOn(st, d, m); closePopup(); } },
        h('span', { class: 'ell', title: m.name }, m.name), h('span', { class: 'sm muted' }, [m.this ? 'this PC' : m.console ? 'console' : m.tv ? 'TV box' : null, why || (m.tv && m.state !== 'connected' ? 'not ready' : null) || (m.this ? null : m.room_name)].filter(Boolean).join(' · ')));
      }))] : isLimited() ? h('p', { class: 'sm muted nomar' }, 'It plays on this PC.')
      : h('p', { class: 'sm muted nomar' }, 'It plays on this PC. To choose between PCs, add one under ', h('a', { class: 'link nomar', href: '#/network' }, 'Network → Servers'), '.'),
    throughPick(st, d, closePopup),
    h('a', { class: 'link nomar', href: '#/devices/' + d.address }, 'All its settings →'));
}

// ---------- dragging ----------
// What is dragged: { kind: 'device' | 'node' | 'pc' | 'room', id }. Kept here, since a page can't read it from the event until it's dropped.
let dragged = null, over = null;
let addingRoom = false;
const drag = (kind, id) => ({
  draggable: 'true',
  ondragstart: (e) => { dragged = { kind, id }; e.dataTransfer.effectAllowed = 'move'; e.dataTransfer.setData('text/plain', id); },
  ondragend: () => { dragged = null; over = null; emit(); },
});
// A room goes in the card it's dropped on, or nowhere: never in one around it, or out, because that card can't take it.
const stays = (key, e) => { if (dragged?.kind === 'room' && key.startsWith('room-')) e.stopPropagation(); };
const target = (key, takes, drop) => ({
  ondragover: (e) => { if (!dragged || !takes(dragged)) { stays(key, e); return; } e.preventDefault(); e.stopPropagation(); if (over !== key) { over = key; emit(); } },
  ondragleave: (e) => { if (over === key && !e.currentTarget.contains(e.relatedTarget)) { over = null; emit(); } },
  ondrop: (e) => { if (!dragged || !takes(dragged)) { stays(key, e); return; } e.preventDefault(); e.stopPropagation(); const what = dragged; dragged = null; over = null; drop(what); emit(); },
});

// ---------- rooms in rooms ----------
const MAX_LEVELS = 3; // as service/src/web/places.rs
const roomsIn = (st, id) => (st.rooms || []).filter((r) => (r.inside || null) === id);
// Whether room `id` can go in `outer`: not in itself, nor too deep.
function fits(st, id, outer) {
  if (roomWithin(st, outer, id)) return false;
  const depth = (r) => roomsAround(st, r).length;
  const levels = Math.max(...st.rooms.filter((r) => roomWithin(st, r.id, id)).map((r) => depth(r.id) - depth(id) + 1));
  return depth(outer) + levels <= MAX_LEVELS;
}
const putIn = (id, outer) => patchRoom(id, { inside: outer });

// Rooms folded away, on this screen only.
const FOLDED = 'blueteeth.folded-rooms';
let folded = [];
try { folded = JSON.parse(localStorage.getItem(FOLDED) || '[]'); } catch (e) { /* none */ }
if (!Array.isArray(folded)) folded = [];
function fold(id) {
  folded = folded.includes(id) ? folded.filter((x) => x !== id) : [...folded, id];
  try { localStorage.setItem(FOLDED, JSON.stringify(folded)); } catch (e) { /* kept until the window closes */ }
  emit();
}

// The automations that go by a room around `room`: they count what is in it too.
function autosAround(st, room) {
  const around = roomsAround(st, room.id).slice(1);
  const by = (a, r) => ['when', 'only_if', 'do'].some((k) => (a[k] || []).some((p) => p.room === r.id || (p.devices || []).includes('room:' + r.id)));
  return (st.automations || []).filter((a) => around.some((r) => by(a, r))).map((a) => a.name);
}

// ---------- what's in a room ----------
function deviceCard(st, d, weakDbm, many) {
  const rssi = d.connected ? weakest(st, d)?.rssi ?? null : null;
  const weak = rssi != null && rssi <= weakDbm;
  const slot = d.connected ? slotOf(st, d) : 0;
  const extra = [];
  // Joy-Con used together: each half's battery, left first.
  // The last level known while it isn't connected; how long it lasts only once that's soon, for the card is narrow.
  const batts = batteries(st, d).map(([who, b]) => [who, b.left != null && b.left > 3 * 3600 ? { ...b, left: null } : b]);
  if (d.settings?.joycon === 'pair' && d.pair_with) extra.push(batts.length ? batts.map(([who, b]) => who.charAt(0) + ' ' + battSaid(b)).join(' · ') : 'together');
  else if (batts.length) extra.push('battery ' + battSaid(batts[0][1]));
  const at = choices(st).concat(members(st)).find((m) => m.id === playsAt(st, d));
  const where = !d.connected ? 'Asleep' : seatWait(d) ? seatWait(d) : d.waiting ? 'Waiting for ' + (d.plays_on_name || 'its PC')
    : members(st).length > 1 || d.plays_on || otherPlaces(st).length ? 'Plays on ' + (at ? (at.this ? 'this PC' : placeName(at)) : d.plays_on_name || 'another PC') : 'Connected';
  const via = many && d.connected && !d.phone ? nodeName(st, nodeOf(d)) : null;
  const inside = [
    // A player's number; anything that has none shows what it is.
    slot ? h('span', { class: 'disc ' + (weak ? 'weak' : 'on'), 'aria-hidden': 'true' }, slot) : h('span', { class: 'discicon' + (d.connected ? '' : ' off'), 'aria-hidden': 'true' }, deviceIcon(d, 24)),
    h('span', { class: 'devbody' },
      h('span', { class: 'between' }, h('span', { class: 'devname' }, slot ? h('span', { class: 'sr' }, 'Player ' + slot + ': ') : null, devLabel(d)), d.connected && !d.phone ? h('span', { class: 'sm ' + (weak ? 'changed' : 'muted'), title: 'Signal' }, signalText(rssi, weakDbm)) : null),
      d.connected && !d.phone ? signalBar(rssi, weakDbm) : null,
      h('span', { class: 'between sm muted' }, h('span', null, where + (via ? ' · through ' + via : '')), h('span', null, extra.join(' · '))), wishLine(d), playSaved(st, d))];
  // Where nothing can be changed, its cards open the device's page.
  if (looksOnly()) return h('a', { class: 'dev', href: '#/devices/' + d.address }, inside);
  return h('button', { type: 'button', 'data-limited': '', class: 'dev', id: 'dev-' + d.address, 'data-key': 'dev-' + d.address, 'aria-haspopup': 'dialog', title: 'Choose where it plays and connects, or drag it onto a PC or a node',
      ...drag('device', d.address), onclick: () => pickWhere(d.address) }, inside);
}

function pcRow(st, m, room) {
  const off = m.state !== 'this' && m.state !== 'connected';
  const held = m.paused || m.unfit;
  const n = visibleDevices(st).filter((d) => d.connected && playsAt(st, d) === m.id).length;
  const say = [m.this ? 'This PC' : STATE[m.state] || 'Connecting', m.role === 'client' ? 'client' : null,
    m.plays_devices === false ? 'plays no devices' : off ? null : n === 1 ? '1 playing here' : n + ' playing here'].filter(Boolean).join(' · ');
  const key = 'pc-' + m.id;
  const can = !looksOnly();
  const takes = (x) => x.kind === 'device' && m.plays_devices !== false && !off;
  return h('div', { class: 'pcrow' + (held ? ' paused' : '') + (over === key ? ' dropping' : ''), 'data-key': key, ...(editsRooms() ? drag('pc', m.id) : {}),
    ...(can ? target(key, takes, (x) => { const d = st.devices.find((y) => y.address === x.id); if (d) playOn(st, d, m); }) : {}) },
    h('span', { class: 'rowicon' }, icon(PC, 20, { class: 'kindicon' })),
    h('div', { class: 'grow0' }, h('div', null, linkTo('#/network/' + encodeURIComponent(m.id), m.name, 'Home', { cls: 'rowlink strong500 wrapany' })), h('div', { class: 'sm muted' }, say)),
    held ? h('span', { class: 'pill btbadge' }, 'Paused') : room && room.pc === m.id ? h('span', { class: 'pill', title: '“The room’s PC”, for automations' }, 'Room’s PC') : null);
}

// What a console's node says of it on Home.
export function consoleText(c) {
  const on = c.on == null ? 'Console' : c.on ? 'Console on' : 'Console off or asleep';
  return on + ', ' + c.playing + ' playing here' + (c.waiting ? ', ' + c.waiting + ' waiting for a place' : '');
}

function nodeRow(st, n, bluetoothInfo) {
  const can = !looksOnly();
  const key = 'node-' + n.serial;
  // On a console's node a device is dropped to play there; connecting through it is in the device's own choices.
  const place = consoles(st).find((m) => m.id === 'node:' + n.serial && n.console?.connected);
  const takes = (x) => {
    const d = x.kind === 'device' && st.devices.find((y) => y.address === x.id);
    if (d && place) return !cantPlayOn(st, d, place) && playsAt(st, d) !== place.id;
    return !!d && !d.phone && nodeReady(n) && !(isSound(d) && noSound(st, d, n)) && !(d.connected && nodeOf(d) === n.serial);
  };
  const drop = (x) => { if (place) playOn(st, st.devices.find((y) => y.address === x.id), place); else connectThrough(x.id, n.serial); };
  return h('a', { class: 'pcrow' + (over === key ? ' dropping' : ''), ...(can ? target(key, takes, drop) : {}), href: '#/nodes/' + encodeURIComponent(n.serial), 'data-key': 'node-' + n.serial, ...(editsRooms() ? drag('node', n.serial) : {}) },
    h('span', { class: 'rowicon' }, nodeIcon(n.serial, 20)),
    h('div', { class: 'grow0' }, h('div', { class: 'strong500 wrapany' }, nodeLabel(n)),
      h('div', { class: 'sm muted' }, n.plugged_in ? 'Node · ' + linkName(n) + ' · ' + n.devices + ' of ' + n.max_devices + ' devices' : offlineText(n),
        n.plugged_in && n.latency_warning ? h('span', { class: 'warnv' }, ' · slow, ' + n.round_trip_ms + ' ms') : null,
        n.held_by ? ' · held by ' + n.held_by.name : null),
      isPadNode(n) ? h('div', { class: 'sm muted' }, 'Bluetooth controller, ' + (n.pad?.link === 'connected' ? 'connected' : 'not connected')) : place ? h('div', { class: 'sm muted' }, consoleText(n.console)) : null,
      recentStutter(n, 600) ? h('div', { class: 'sm warnv inl' }, triIcon(12), stutterShort(n.stutter)) : null),
    st.features?.node_bluetooth && bluetoothInfo(n).off ? h('span', { class: 'pill btbadge' }, 'Bluetooth off') : mark(n.plugged_in ? 'nodeok' : 'nodeoff'));
}

// A TV or console, in the room of the node it's reached through. A device dropped on it plays there.
function endRow(st, e) {
  const spots = otherPlaces(st).filter((p) => (e.tv ? p.id === e.id : e.players.some((x) => x.id === p.id)));
  const there = visibleDevices(st).filter((d) => spots.some((p) => p.id === playsAt(st, d)));
  const key = 'end-' + e.id;
  const dev = (x) => x.kind === 'device' && st.devices.find((d) => d.address === x.id);
  const spot = (x) => { const d = dev(x); return d && !there.includes(d) ? spots.find((p) => !cantPlayOn(st, d, p)) : null; };
  return h('a', { class: 'pcrow' + (over === key ? ' dropping' : ''), 'data-key': key, href: endHref(e), ...(looksOnly() ? {} : target(key, (x) => !!spot(x), (x) => playOn(st, dev(x), spot(x)))) },
    h('span', { class: 'rowicon' }, endIcon(e, 20)),
    h('div', { class: 'grow0' }, h('div', { class: 'strong500 wrapany' }, e.name), h('div', { class: 'sm muted' }, e.label + ' · ' + (there.length ? there.length + ' playing here' : e.on ? 'connected' : 'off or asleep'))),
    mark(e.on ? 'live' : 'asleep'));
}

// ---------- editing ----------
// The rooms to put something in, with a new one: choosing that asks its name right there.
export function roomPicker(st, { id, value, onPick, none = 'No room' }) {
  const ui = store.ui, done = () => { ui.newRoomIn = null; emit(); };
  const add = async () => {
    const name = document.getElementById(id + '-new')?.value.trim();
    if (!name || addingRoom) return;
    addingRoom = true;
    try { if (await addRoom(name)) { const r = store.state.rooms.find((x) => x.name === name); ui.newRoomIn = null; if (r) onPick(r.id); } } finally { addingRoom = false; emit(); }
  };
  if (ui.newRoomIn === id) {
    return h('div', { class: 'wrap gap6', 'data-key': id + '-new' }, h('input', { id: id + '-new', class: 'fld', 'data-keep': '', maxlength: 64, autocomplete: 'off', placeholder: 'Name, such as Den', 'aria-label': 'New room’s name', onkeydown: (e) => { if (e.key === 'Enter') { e.preventDefault(); add(); } else if (e.key === 'Escape') done(); } }),
      h('button', { type: 'button', class: 'act', onclick: add }, 'Add room'), h('button', { type: 'button', class: 'act', onclick: done }, 'Cancel'), saveFailed(store, 'rooms'));
  }
  const all = roomChoices(st);
  return h('select', { id, class: 'fld', 'data-key': id, onchange: (e) => { if (e.target.value !== '+') { onPick(e.target.value || null); return; } ui.newRoomIn = id; emit(); requestAnimationFrame(() => document.getElementById(id + '-new')?.focus()); } },
    h('option', { value: '', selected: !all.some(([r]) => r === value) }, none), all.map(([r, name]) => h('option', { value: r, selected: r === value }, name)), editsRooms() ? h('option', { value: '+' }, 'New room…') : null);
}

function roomSelect(st, id, label, value, onPick) {
  return [h('label', { for: id, class: 'wrapany' }, label),
    h('select', { id, class: 'fld', 'data-key': id, onchange: (e) => onPick(e.target.value || null) },
      h('option', { value: '', selected: !value }, 'No room'),
      roomChoices(st).map(([r, name]) => h('option', { value: r, selected: r === value }, name)))];
}

function editBox(st, room, nodes, pcs) {
  // Its place is among the rooms beside it; the others stay where they are.
  const beside = room ? roomsIn(st, room.inside || null).map((r) => r.id) : [];
  const at = room ? beside.indexOf(room.id) : 0;
  const move = (by) => {
    const next = beside.slice(); next.splice(at, 1); next.splice(at + by, 0, room.id);
    orderRooms(st.rooms.map((r) => (beside.includes(r.id) ? next.shift() : r.id)));
  };
  const outers = room ? roomChoices(st).filter(([id]) => fits(st, room.id, id)) : [];
  const autos = room ? autosAround(st, room) : [];
  const asking = store.ui.roomAsk === room?.id;
  return h('div', { class: 'stack6' },
    outers.length ? h('div', { class: 'placeedit' }, h('label', { for: 'rin-' + room.id }, 'Inside'),
      h('select', { id: 'rin-' + room.id, class: 'fld', 'data-key': 'rin-' + room.id, onchange: (e) => putIn(room.id, e.target.value || null) },
        h('option', { value: '', selected: !room.inside }, 'No other room'), outers.map(([id, name]) => h('option', { value: id, selected: id === room.inside }, name)))) : null,
    autos.length ? h('p', { class: 'sm muted nomar' }, (autos.length > 1 ? 'These automations count' : 'This automation counts') + ' what is in here too: ' + autos.join(', ') + '.') : null,
    room && pcs.length > 1 ? h('div', { class: 'placeedit' }, h('label', { for: 'rpc-' + room.id }, 'Room’s PC'),
      h('select', { id: 'rpc-' + room.id, class: 'fld', 'data-key': 'rpc-' + room.id, onchange: (e) => patchRoom(room.id, { pc: e.target.value }) },
        h('option', { value: '', selected: !room.pc }, 'None chosen'), pcs.map((m) => h('option', { value: m.id, selected: room.pc === m.id }, m.name)))) : null,
    pcs.length + nodes.length ? h('div', { class: 'placeedit' },
      pcs.map((m) => roomSelect(st, 'rs-' + m.id, m.name, room?.id, (r) => placeServer(m.id, r))),
      nodes.map((n) => roomSelect(st, 'rn-' + n.serial, nodeLabel(n), room?.id, (r) => placeNode(n.serial, r)))) : null,
    !room ? null : asking
      ? confirmBox({ id: 'rmroom-' + room.id, title: 'Remove ' + room.name + '?', why: 'What’s in it stays set up, ' + (room.inside ? 'in ' + roomById(st, room.inside).name : 'in no room') + '.', yes: 'Remove',
        onYes: () => { store.ui.roomAsk = null; removeRoom(room.id); }, onNo: () => { store.ui.roomAsk = null; emit(); } })
      : h('div', { class: 'wrap gap6' },
        h('button', { type: 'button', class: 'act', disabled: at === 0, 'aria-label': 'Move ' + room.name + ' earlier', onclick: () => move(-1) }, '←'),
        h('button', { type: 'button', class: 'act', disabled: at === beside.length - 1, 'aria-label': 'Move ' + room.name + ' later', onclick: () => move(1) }, '→'),
        h('button', { type: 'button', class: 'act danger', 'aria-label': 'Remove ' + room.name, onclick: () => { store.ui.roomAsk = room.id; emit(); } }, 'Remove…')));
}

function placeCard(st, room, inRoom, weakDbm, bluetoothInfo) {
  const { nodes, pcs, devs, others } = inRoom(room ? room.id : null);
  const inner = room ? roomsIn(st, room.id) : [];
  const editing = store.ui.editRooms && editsRooms();
  const key = 'room-' + (room ? room.id : 'none');
  const takes = (x) => (x.kind === 'room' ? !!room && x.id !== room.id && roomById(st, x.id)?.inside !== room.id && fits(st, x.id, room.id) : x.kind !== 'device');
  const drop = (x) => { if (x.kind === 'room') putIn(x.id, room.id); else if (x.kind === 'pc') placeServer(x.id, room ? room.id : null); else placeNode(x.id, room ? room.id : null); };
  const within = room ? st.rooms.filter((r) => roomWithin(st, r.id, room.id)).flatMap((r) => inRoom(r.id).devs) : devs;
  const awake = within.filter((d) => d.connected).length;
  const shut = !editing && inner.length > 0 && folded.includes(room.id);
  return h('section', { class: 'place' + (inner.length ? ' outer' : '') + (room?.inside ? ' inner' : '') + (over === key ? ' dropping' : ''), 'data-key': key, 'aria-label': room ? room.name : 'No room', ...(editsRooms() ? target(key, takes, drop) : {}) },
    h('div', { class: 'placehead' },
      editing && room && st.rooms.length > 1 ? h('span', { class: 'grip', title: 'Drag ' + room.name + ' into another room, or out of one', 'aria-hidden': 'true', ...drag('room', room.id) }, '⠿') : null,
      editing && room
        ? h('input', { class: 'fld grow0', value: room.name, maxlength: 64, 'aria-label': 'Name of ' + room.name, onchange: (e) => { const v = e.target.value.trim(); if (v && v !== room.name) patchRoom(room.id, { name: v }); else { e.target.value = room.name; } } })
        : h('h3', { class: 'h3 wrapany' }, room ? room.name : 'No room'),
      h('span', { class: 'sm muted' }, awake ? awake + ' connected' : ''),
      inner.length && !editing ? h('button', { type: 'button', class: 'act', 'data-view': '', 'aria-expanded': shut ? 'false' : 'true', 'aria-label': (shut ? 'Show' : 'Hide') + ' what is in ' + room.name, onclick: () => fold(room.id) }, shut ? 'Show' : 'Hide') : null),
    shut ? null : [pcs.length || nodes.length || others.length ? h('div', { class: 'stack6' }, pcs.map((m) => pcRow(st, m, room)), others.map((e) => endRow(st, e)), nodes.map((n) => nodeRow(st, n, bluetoothInfo))) : null,
    devs.length ? h('div', { class: 'stack6' }, devs.map((d) => deviceCard(st, d, weakDbm, nodes.length > 1)))
      : nodes.length || inner.length ? null : pcs.length || others.length ? h('p', { class: 'sm muted nomar' }, 'No node here, so no device connects in this room.') : h('div', { class: 'dashed' }, !editsRooms() ? 'Empty.' : 'Empty. Drag a node or a PC here, or use Edit rooms.'),
    editing ? editBox(st, room, nodes, pcs) : null,
    inner.length ? h('div', { class: 'places' }, inner.map((r) => placeCard(st, r, inRoom, weakDbm, bluetoothInfo))) : null]);
}

// The Rooms panel. `devs` without the hidden Joy-Con halves; bluetoothInfo from pages/nodes.js.
export function roomsPanel(st, devs, weakDbm, bluetoothInfo) {
  const rooms = st.rooms || [];
  const boards = realNodes(st);
  // One on its way to a node shows there already.
  const roomFor = (d) => (waiting(d) ? boards.find((n) => n.serial === d.wish.node)?.room_id : d.room_id) || null;
  const all = ends(st).map((e) => [e, roomOf(st, 'p:' + e.id)]);
  const inRoom = (id) => ({
    others: all.filter(([, r]) => r === id).map(([e]) => e),
    nodes: boards.filter((n) => (n.room_id || null) === id),
    pcs: members(st).filter((m) => (m.room_id || null) === id),
    // Awake first; asleep ones without a home room are listed below the rooms.
    devs: devs.filter((d) => roomFor(d) === id && (d.connected || id || waiting(d))).sort((a, b) => b.connected - a.connected),
  });
  const none = inRoom(null);
  const asleep = devs.filter((d) => !d.connected && !d.room_id && !waiting(d));
  const editing = store.ui.editRooms && editsRooms();
  // Dropped beside the cards, a room is in no other.
  const out = target('rooms-out', (x) => x.kind === 'room' && !!roomById(st, x.id)?.inside, (x) => putIn(x.id, null));
  const add = async (e) => {
    e.preventDefault();
    const f = document.getElementById('newroom');
    if (addingRoom || !f.value.trim()) return; // a second Enter would add it twice
    addingRoom = true; emit();
    try { if (await addRoom(f.value.trim())) f.value = ''; } finally { addingRoom = false; emit(); }
  };
  return h('section', { class: 'panel c-tl grow2', 'aria-labelledby': 'map-h' },
    h('div', { class: 'phead' }, h('h2', { id: 'map-h', class: 'h2' }, 'Rooms'),
      h('span', { class: 'sm muted grow0' }, looksOnly() ? 'What is in each room, and the devices connected there now.'
        : choices(st).length > 1 || boards.length > 1 ? 'Click a device to choose where it plays and connects, or drag it onto a PC' + (consoles(st).length ? ', a console' : '') + ' or a node.' : 'What is in each room, and the devices connected there now.'),
      savedBadge(store, 'rooms'),
      !editsRooms() ? null : h('button', { type: 'button', class: 'act', 'aria-pressed': editing ? 'true' : 'false', onclick: () => { store.ui.editRooms = !editing; store.ui.roomAsk = null; emit(); } }, editing ? 'Done' : 'Edit rooms')),
    !boards.length ? notice('No nodes yet. Plug a node in by USB: Nodes → Set up and update shows how to set up a new board.', 'info') : null,
    editing ? h('form', { class: 'newroom topgap12', onsubmit: add }, h('label', { for: 'newroom', class: 'sr' }, 'New room’s name'),
      h('input', { id: 'newroom', class: 'fld', 'data-keep': '', maxlength: 64, autocomplete: 'off', placeholder: 'New room, such as Den' }),
      h('button', { type: 'submit', class: 'act', disabled: addingRoom }, addingRoom ? 'Adding…' : 'Add room')) : null,
    h('div', { class: 'places topgap12' + (editing ? ' editing' : '') + (over === 'rooms-out' ? ' dropping' : ''), ...(editing ? out : {}) },
      roomsIn(st, null).map((r) => placeCard(st, r, inRoom, weakDbm, bluetoothInfo)),
      none.nodes.length + none.pcs.length + none.devs.length + none.others.length ? placeCard(st, null, inRoom, weakDbm, bluetoothInfo) : null),
    editing && rooms.some((r) => r.inside) ? h('p', { class: 'sm muted nomar' }, 'To take a room out of another, drag it here or choose “No other room”.') : null,
    h('div', { class: 'sleepers' }, h('span', { class: 'sm muted' }, asleep.length ? 'Paired, asleep:' : 'No other sleeping devices.'),
      asleep.map((d) => h('a', { class: 'pill', href: '#/devices/' + d.address, ...(looksOnly() ? {} : drag('device', d.address)), title: wishText(d)?.text || null }, mark('asleep'), devLabel(d), wishText(d)?.bad ? h('span', { class: 'warnv' }, ' · ' + wishText(d).text) : null))));
}
