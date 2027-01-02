// What is where and what goes through what, for the map (pages/map.js, graph.js) and the floor plan (plan.js).
// Things are called by what they are and their id, as the saved floor plan calls them: n:<node>, d:<device>,
// s:<server or client>, p:<TV or console>, and h:net for the home network in the middle.
import { store } from './api.js';
import { visibleDevices, realNodes, nodeOf, nodeLabel, playsAt, devLabel, weakLevel, isSound, isTv, isConsole, roomById, cantPlayOn, tvs } from './dom.js';
import { members, playOn } from './places.js';
import { isSoftware } from './wifi.js';
import { isCrowded } from './pages/nodes.js';
import { ends, endOf, wayLive } from './ends.js';

export const HUB = 'h:net';
const LAN = 'n:lan', OUT = 'o:lan'; // in Columns: over the network, without a node

// How the map is shown, kept in this browser.
const KEPT = 'blueteeth-map';
export const view = (() => {
  const usual = { view: 'net', asleep: false, move: 'timer', simple: false, one: true, usb: false, room: '' };
  try { return { ...usual, ...JSON.parse(localStorage.getItem(KEPT)) }; } catch { return usual; }
})();
export function setView(change) {
  Object.assign(view, change);
  try { localStorage.setItem(KEPT, JSON.stringify(view)); } catch { /* not kept */ }
}

// A colour per device, kept in this browser so it never changes: a new device takes the one used least.
const HUES = 8, COLOURS = 'blueteeth-map-colours';
let hues = null;
export function hueOf(address) {
  if (!hues) try { hues = JSON.parse(localStorage.getItem(COLOURS)) || {}; } catch { hues = {}; }
  if (!(hues[address] >= 0 && hues[address] < HUES)) {
    const used = Array(HUES).fill(0);
    for (const d of store.state.devices) if (hues[d.address] >= 0) used[hues[d.address]]++;
    hues[address] = used.indexOf(Math.min(...used));
    try { localStorage.setItem(COLOURS, JSON.stringify(hues)); } catch { /* not kept */ }
  }
  return 'var(--hue' + hues[address] + ')';
}

// ---------- who is where ----------
const here = (st) => st.computers?.this?.id || 'this';
const computers = (st) => { const all = members(st); return all.length ? all : [{ id: here(st), name: st.computers?.this?.name || 'This PC', this: true, state: 'this', role: 'server' }]; };
export const isUp = (m) => m.state === 'this' || m.state === 'connected';
// `moved`: servers of nodes where a rebalance would put them.
const serverOf = (st, n, moved) => moved?.get(n.serial) || n.held_by?.id || here(st);
// A PC's own Bluetooth is part of it, shown as one unless asked otherwise; the nodes on its USB ports only if asked.
const inPc = (n) => (isSoftware(n) ? view.one : view.usb && n.plugged_in && n.link !== 'wifi');
export const nodesIn = (st, k, moved) => realNodes(st).filter((n) => n.plugged_in && inPc(n) && nodeKey(st, n, moved) === k);
export const nodeKey = (st, n, moved) => (inPc(n) ? 's:' + serverOf(st, n, moved) : 'n:' + n.serial);
const nodeBy = (st, serial) => realNodes(st).find((n) => n.serial === serial);
// Its own link to the network: a cable, Wi-Fi, or one it doesn't say (an older version).
const lineOf = (m) => (m?.wifi === true ? 'wifi' : m?.wifi === false ? 'cable' : 'net');

// ---------- a device's way ----------
// { d, stops, hops, waits, off }: each hop is how it gets to the next stop: 'bt', 'le', 'usb', 'in' (a PC's own
// Bluetooth) or [from, to] through the home network, each 'cable', 'wifi' or 'net' (not known which). Of a device that's
// asleep it's the last one known, with `last`: how many seconds ago.
export function wayOf(st, d, moved) {
  if (d.connected) return wayNow(st, d, moved);
  const l = d.last_path, n = l && nodeBy(st, l.node);
  if (!n) return null;
  const was = { ...d, connected: true, via: null, node: l.node, held_by: { id: l.server }, plays_on: l.plays_on, transport: l.transport, waiting: false, console_full: false, console_node: null };
  return { ...wayNow(st, was, n.plugged_in ? moved : new Map([[l.node, l.server]])), d, last: l.ago_s };
}
function wayNow(st, d, moved) {
  const all = computers(st), line = (id) => lineOf(all.find((m) => m.id === id));
  const n = nodeBy(st, nodeOf(d)), stops = ['d:' + d.address], hops = [];
  const toNode = (x) => (x.link === 'wifi' ? ['wifi', line(serverOf(st, x, moved))] : isSoftware(x) ? 'in' : 'usb');
  let at;
  if (n) {
    at = serverOf(st, n, moved);
    stops.push('n:' + n.serial, 's:' + at);
    hops.push(d.transport === 'le' ? 'le' : 'bt', toNode(n));
  } else {
    at = all.some((m) => m.id === nodeOf(d)) ? nodeOf(d) : here(st);
    stops.push(LAN, 's:' + at);
    hops.push('wifi', ['', line(at)]);
  }
  const to = playsAt(st, d);
  const go = (s) => { if (s !== at) { stops.push('s:' + s); hops.push([line(at), line(s)]); at = s; } };
  if (!isTv(to) && !isConsole(to)) { if (all.some((m) => m.id === to)) go(to); return { d, stops, hops, waits: !!d.waiting }; }
  const e = endOf(st, to);
  if (!e) return { d, stops, hops, waits: true };
  const t = e.t, x = nodeBy(st, e.tv ? t.node : d.console_node || to.slice(5));
  if (e.tv && (t.way === 'network' || !x)) {
    go(t.network?.server || at);
    stops.push(OUT, 'p:' + e.id);
    hops.push([line(at), ''], 'net');
  } else if (x) {
    go(serverOf(st, x, moved));
    const how = toNode(x);
    stops.push('o:' + x.serial, 'p:' + e.id);
    hops.push(Array.isArray(how) ? [how[1], how[0]] : how, e.tv ? 'le' : e.usb.includes(x.serial) ? 'usb' : e.pad ? 'bt' : 'usb');
  }
  return { d, stops, hops, waits: !!(d.waiting || d.console_full), off: !e.on };
}

// The same through the picture, as [thing, how it got there]: nodes lose their side, a PC's own node is the PC, and what
// goes over the network goes through the middle.
export function track(st, w, moved) {
  const key = (s) => { if (s === LAN || s === OUT) return HUB; const n = /^[no]:/.test(s) && nodeBy(st, s.slice(2)); return n ? nodeKey(st, n, moved) : s; };
  const out = [[key(w.stops[0]), null]];
  const add = (k, how) => { if (out.at(-1)[0] !== k) out.push([k, how]); };
  w.hops.forEach((hop, i) => {
    const b = key(w.stops[i + 1]);
    if (!Array.isArray(hop)) { add(b, hop); return; }
    if (hop[0]) add(HUB, hop[0]);
    if (b !== HUB) add(b, hop[1]);
  });
  return out;
}
export const through = (st, w, k) => w.stops.includes(k) || track(st, w).some(([s]) => s === k);

// Sound goes the other way: from the PC to the headphones.
export const flow = (st, w, moved) => {
  const t = track(st, w, moved);
  return isSound(w.d) ? t.map(([k], i) => [k, t[i + 1]?.[1] ?? null]).reverse() : t;
};

// ---------- words ----------
const HOPS = { bt: 'Bluetooth Classic', le: 'Bluetooth LE', usb: 'USB', in: 'its own Bluetooth', wifi: 'Wi-Fi', cable: 'network cable', net: 'network' };
const netWord = (hop) => { const p = hop.filter(Boolean); return p.includes('wifi') ? 'wifi' : p.includes('net') ? 'net' : 'cable'; };
// How one hop is drawn in Columns, and said.
export const hopLine = (hop) => (Array.isArray(hop) ? netWord(hop) : hop === 'in' ? 'usb' : hop);
export const hopText = (hop) => HOPS[Array.isArray(hop) ? netWord(hop) : hop];
// Whether its way over the home network is all cable.
export function networkText(w) {
  const over = w.hops.flatMap((hop) => (Array.isArray(hop) ? hop.filter(Boolean) : hop === 'wifi' || hop === 'net' ? [hop] : []));
  return !over.length ? 'Never goes over your network.' : over.includes('wifi') ? 'Partly over Wi-Fi.'
    : over.includes('net') ? 'Over your network; Blueteeth can’t tell whether all of it is cable.' : 'Network cable all the way.';
}
export const isWeak = (d) => d.connected && d.rssi != null && d.rssi <= weakLevel(store.settings);
export function nameOf(st, k) {
  const id = k.slice(2);
  if (k === HUB || k === LAN || k === OUT) return 'Home network';
  if (k[0] === 'd') { const d = st.devices.find((x) => x.address === id); return d ? devLabel(d) : 'A removed device'; }
  if (k[0] === 'p') return ends(st).find((e) => e.id === id)?.name || 'A removed TV or console';
  if (k[0] === 's') return computers(st).find((m) => m.id === id)?.name || 'Another PC';
  const n = nodeBy(st, id);
  return n ? nodeLabel(n) : 'A removed node';
}
// A device's way in words: [name, how it goes on], without a PC's own node.
export function steps(st, w) {
  const keep = w.stops.map((s, i) => [s, w.hops[i]]), out = [];
  keep.forEach(([s, hop], i) => {
    const n = /^[no]:/.test(s) && nodeBy(st, s.slice(2)), own = !!n && inPc(n);
    if (own && s[0] === 'n') return;          // its PC follows
    if (own) { out.at(-1)[1] = hop; return; } // its PC came before
    out.push([nameOf(st, s), hop]);
  });
  return out;
}

// ---------- rooms ----------
export function roomOf(st, k) {
  const id = k.slice(2);
  if (k[0] === 'd') { const d = st.devices.find((x) => x.address === id); return d?.room_id || (d && !d.connected && nodeBy(st, d.last_path?.node)?.room_id) || null; }
  if (k[0] === 'n') return nodeBy(st, id)?.room_id || null;
  if (k[0] === 's') return computers(st).find((m) => m.id === id)?.room_id || null;
  if (k[0] !== 'p') return null;
  const e = ends(st).find((x) => x.id === id), n = e && nodeBy(st, e.tv ? e.t.node : e.usb[0] || e.players[0].id.slice(5)); // a dock stays put
  return n?.room_id || null;
}
export const roomName = (st, id) => (id ? roomById(st, id)?.name || 'No room' : 'No room');

// ---------- everything ----------
// The devices shown, with their ways: those connected, and those asleep if asked.
export function shown(st, moved) {
  const inRoom = (d) => view.view !== 'path' || !view.room || roomOf(st, 'd:' + d.address) === view.room;
  const devs = visibleDevices(st).filter((d) => (d.connected || view.asleep) && inRoom(d));
  return { devs, ways: devs.map((d) => wayOf(st, d, moved)).filter(Boolean) };
}
const battery = (d) => (d.battery != null ? d.battery + ' %' : 'Connected');

// What the picture shows: items { k, kind, name, sub, of }, links { k, a, b, how, ds: devices on it, live: one of
// them is awake, spare, weak }.
export function graphData(st, moved) {
  const { devs, ways } = shown(st, moved), links = new Map();
  const items = [{ k: HUB, kind: 'hub', name: 'Home network', sub: 'Router and Wi-Fi' }];
  const link = (a, b, how, spare) => {
    const k = [a, b].sort().join('|');
    if (!links.has(k)) links.set(k, { k, a, b, how, spare, ds: [] });
    return links.get(k);
  };
  const nodes = realNodes(st), all = computers(st);
  for (const m of all) {
    const own = nodesIn(st, 's:' + m.id, moved), busy = own.filter(isCrowded).length;
    items.push({ k: 's:' + m.id, kind: 'pc' + (own.length ? ' withnode' : '') + (isUp(m) ? '' : ' away'), name: m.name, of: m,
      sub: !isUp(m) ? 'Offline' : (m.this ? 'This PC' : m.role === 'client' ? 'Client' : 'Server') + (own.length > 1 ? ' and ' + own.length + ' nodes' : own.length ? ' and node' : '') + (busy ? ', crowded' : '') });
    if (isUp(m)) link(HUB, 's:' + m.id, lineOf(m));
  }
  for (const n of nodes) {
    if (inPc(n)) continue;
    const busy = isCrowded(n);
    items.push({ k: 'n:' + n.serial, kind: 'node' + (n.plugged_in ? '' : ' away') + (busy ? ' low' : ''), name: nodeLabel(n), sub: !n.plugged_in ? 'Offline' : busy ? 'Crowded' : 'Node', of: n });
    if (n.plugged_in) link(n.link === 'wifi' ? HUB : 's:' + serverOf(st, n, moved), 'n:' + n.serial, n.link === 'wifi' ? 'wifi' : isSoftware(n) ? 'in' : 'usb');
  }
  const at = (serial) => { const n = nodeBy(st, serial); return n?.plugged_in ? nodeKey(st, n, moved) : null; };
  for (const e of ends(st)) {
    const k = 'p:' + e.id;
    items.push({ k, kind: 'place' + (e.on ? '' : ' away'), name: e.name, sub: e.on ? 'Connected' : 'Off or asleep', of: e });
    if (e.tv) {
      if (at(e.t.node)) link(at(e.t.node), k, 'le', e.t.way === 'network');
      if (e.t.network) link(HUB, k, 'net', !!at(e.t.node) && e.t.way !== 'network');
    } else {
      const way = (serial, how) => { if (at(serial)) link(at(serial), k, how, e.usb.length > 0 && !wayLive(st, serial)); };
      for (const s of e.usb) way(s, 'usb');
      for (const p of e.players) way(p.id.slice(5), e.pad ? 'bt' : 'usb');
    }
  }
  for (const d of devs) {
    const low = isWeak(d);
    items.push({ k: 'd:' + d.address, kind: 'dev' + (d.connected ? '' : ' away') + (low ? ' low' : ''), name: devLabel(d), sub: !d.connected ? 'Asleep' : low ? 'Weak signal' : battery(d), of: d });
  }
  const known = new Set(items.map((i) => i.k));
  const tracks = ways.map((w) => flow(st, w, moved));
  ways.forEach((w, n) => tracks[n].forEach(([k, how], i, t) => {
    if (!i || !known.has(k) || !known.has(t[i - 1][0])) return;
    const l = link(t[i - 1][0], k, how);
    if (!l.ds.includes(w.d.address)) l.ds.push(w.d.address);
    if (w.last == null) { l.live = true; l.spare = false; }
    if (isWeak(w.d) && (k[0] === 'd' || t[i - 1][0][0] === 'd')) l.weak = true;
  }));
  return { items, links: [...links.values()], ways, tracks };
}

// ---------- dragging a device somewhere ----------
function spotFor(st, d, k) {
  if (k[0] === 's') { const m = computers(st).find((x) => x.id === k.slice(2)); return m && isUp(m) && m.plays_devices !== false ? m : null; }
  const e = ends(st).find((x) => x.id === k.slice(2));
  const taken = (p) => st.devices.some((x) => x !== d && x.settings?.computer === p.id);
  const open = !e ? [] : (e.tv ? tvs(st).filter((t) => t.id === e.id) : e.players).filter((p) => !cantPlayOn(st, d, p));
  return open.find((p) => !taken(p)) || open[0] || null;
}
export const canDrop = (st, d, k) => !!spotFor(st, d, k);
export function dropOn(st, d, k) { const m = spotFor(st, d, k); if (m) playOn(st, d, m); return !!m; }
