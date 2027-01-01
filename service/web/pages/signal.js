import { store, emit, fetchSignal, isAdmin, isLimited } from '../api.js';
import { h, s, choose, notice, devLabel, nodeName, nodeOf, nodeBySerial, visibleDevices, halves, sideName, isPad, weakPct, weakLevel, agoText as ago, hhmm } from '../dom.js';
import { isOlder } from './nodes.js';
import { nodeLook } from '../icons.js';

// The first node firmware that reports signal strength (LINK_QUALITY).
const SIGNAL_FIRMWARE = '0.9.5';
const POLL_MS = 3000;

// The chosen device's history is fetched now and then while this page is open, not pushed with the state.
let polled = null, timer = null;
function follow(address) {
  if (address !== polled) { polled = address; if (address) fetchSignal(address); }
  if (timer) return;
  timer = setInterval(() => {
    if (!/^#\/signal\b/.test(location.hash)) { clearInterval(timer); timer = null; polled = null; return; }
    if (polled && !document.hidden) fetchSignal(polled);
  }, POLL_MS);
}

// "Node Bedroom", but not "Node Node 4C27".
function nodeTitle(st, serial) {
  const n = nodeName(st, serial) || '';
  return /^node\b/i.test(n) ? n : 'Node ' + n;
}

// By the order they come in; a node with a colour of its own (looks.js) has its line in that, with the same dashes.
const STYLES = [['var(--live)', ''], ['var(--brand)', '7 4'], ['var(--ok)', '2 4']];
// The drawing is about as wide as it is shown, so its text keeps its size.
let X1 = 636;
const X0 = 40, WINDOW = 10 * 60 * 1000;
const y = (v) => 20 + (-40 - v) * 3;

function chart(st, d, weak, note) {
  X1 = Math.max(360, Math.min(1100, innerWidth - (innerWidth > 640 ? 170 : 60))) - 4;
  const hist = d ? (store.history[d.address] || []) : [];
  const now = Date.now();
  const pts = hist.filter((p) => now - p.t <= WINDOW);
  const nodes = [];
  for (const p of pts) if (!nodes.includes(p.node)) nodes.push(p.node);
  const lines = nodes.map((nd, i) => {
    const mine = pts.filter((p) => p.node === nd);
    const [other, dash] = STYLES[i % STYLES.length];
    const col = nodeLook(nd).color || other;
    return s('polyline', { points: mine.map((p) => (X0 + (1 - (now - p.t) / WINDOW) * (X1 - X0)).toFixed(1) + ',' + y(Math.max(-100, Math.min(-40, p.v))).toFixed(1)).join(' '),
      fill: 'none', stroke: col, 'stroke-width': 2.5, 'stroke-dasharray': dash || null });
  });
  const label = d ? (pts.length ? sideName(st, d) + ': signal over the last 10 minutes, heard by ' + nodes.map((n) => nodeName(st, n) || 'its node').join(' and ') : sideName(st, d) + ': no signal readings') : 'No device chosen';
  const chartEl = s('svg', { viewBox: '0 0 ' + (X1 + 4) + ' 260', role: 'img', 'aria-label': label, class: 'chart' },
    s('g', { 'font-size': 11, fill: 'var(--muted)' },
      [[-40, 24], [-60, 84], [-80, 144], [-100, 204]].map(([t, yy]) => s('text', { x: 0, y: yy }, '−' + Math.abs(t))),
      s('text', { x: 0, y: 10 }, 'dBm'),
      s('text', { x: 40, y: 252 }, '10 min ago'), s('text', { x: (X0 + X1) / 2, y: 252, 'text-anchor': 'middle' }, '5 min'), s('text', { x: X1, y: 252, 'text-anchor': 'end' }, 'now')),
    s('path', { d: 'M40 20H' + X1 + 'M40 80H' + X1 + 'M40 200H' + X1, stroke: 'var(--line)', fill: 'none' }),
    s('rect', { x: 40, y: y(weak), width: X1 - X0, height: 200 - y(weak), fill: 'var(--failed)', opacity: 0.08 }),
    s('path', { d: 'M40 ' + y(weak) + 'H' + X1, stroke: 'var(--failed)', 'stroke-width': 1.5, 'stroke-dasharray': '6 4', fill: 'none' }),
    s('text', { x: X1 - 4, y: y(weak) + 16, 'text-anchor': 'end', 'font-size': 11, fill: 'var(--failed)' }, 'weak-link limit −' + Math.abs(weak) + ' dBm'),
    lines,
    // Said inside the chart, so the page doesn't move when readings start or stop.
    note ? s('text', { x: (X0 + X1) / 2, y: 115, 'text-anchor': 'middle', 'font-size': 14, fill: 'var(--muted)' }, note) : null);
  const legend = h('div', { class: 'legend' }, nodes.map((nd, i) => h('span', { class: 'inl' },
    s('svg', { width: 22, height: 6, 'aria-hidden': 'true' }, s('path', { d: 'M0 3h22', stroke: nodeLook(nd).color || STYLES[i % 3][0], 'stroke-width': 2.5, 'stroke-dasharray': STYLES[i % 3][1] || null })), 'heard by ' + (nodeName(st, nd) || 'its node'))),
    h('span', null, 'A Classic Bluetooth device is heard only by the node it’s connected to.'));
  return [chartEl, legend];
}

// "Connected through Living room (−58 dBm; Bedroom −71)": the device's last room choice.
export function roomLine(d) {
  const c = d.room;
  if (!c) return null;
  const others = (c.readings || []).filter((x) => x.node !== c.node)
    .map((x) => x.node_name + ' ' + dbmText(x.dbm) + (x.skipped ? ', ' + x.skipped : ''));
  const mine = (c.readings || []).find((x) => x.node === c.node);
  const inside = [mine ? dbmText(mine.dbm) + ' dBm' : null, others.join(', ') || null].filter(Boolean).join('; ');
  return (d.connected ? 'Connected through ' : 'Last chose ') + c.node_name + (inside ? ' (' + inside + ')' : '') + ': ' + c.why + '.';
}

// Every node's signal when the device's node was last chosen, the strongest first, and what spoke for or against each.
function choiceTable(st, d) {
  const c = d.room;
  const all = (c.readings || []).slice().sort((a, b) => b.corrected - a.corrected);
  const mine = all.find((x) => x.node === c.node);
  const name = (x) => { const n = nodeBySerial(st, x.node); return x.node_name + (n && n.room_name && n.room_name !== x.node_name ? ' (' + n.room_name + ')' : ''); };
  const note = (x) => {
    const out = [];
    if (x === mine) out.push('chosen');
    if (x.node === c.last) out.push('used before');
    if (x.skipped) out.push('skipped: ' + x.skipped);
    else if (mine && x !== mine) {
      const by = x.corrected - mine.corrected;
      out.push(by === 0 ? 'as strong' : Math.abs(by) + ' dB ' + (by > 0 ? 'stronger' : 'weaker'));
    }
    if (x.usb) out.push('on USB');
    return out.join(', ');
  };
  const row = (x) => h('tr', { class: x === mine ? 'strong500' : null },
    h('td', { class: 'wrapany' }, name(x)),
    h('td', { class: 'mono' }, dbmText(x.dbm) + ' dBm', x.corrected !== x.dbm ? h('span', { class: 'block sm muted' }, dbmText(x.corrected) + ' corrected') : null),
    h('td', { class: 'sigbar' }, h('span', { class: 'bar', 'aria-hidden': 'true' }, h('span', { class: 'fill' + (x === mine ? '' : ' other'), style: { width: weakPct(x.corrected) + '%' } }))),
    h('td', null, note(x)));
  const when = new Date(Date.now() - c.ago_s * 1000).toLocaleString([], { weekday: 'short', hour: '2-digit', minute: '2-digit', hour12: false });
  return h('div', { class: 'tablewrap' }, h('table', { class: 'tbl' },
    h('caption', { class: 'sm muted capleft' }, 'Signal at each node when it was chosen, ' + when + (c.margin_db != null && c.last ? '. Another node had to be ' + c.margin_db + ' dB stronger than the one used before' : '') + '.'),
    h('thead', null, h('tr', null, ['Node', 'Signal', '', 'Why'].map((t) => h('th', { scope: 'col' }, t || h('span', { class: 'sr' }, 'Strength'))))),
    h('tbody', null, all.map(row),
      (c.unheard || []).map((x) => h('tr', { class: 'muted' }, h('td', { class: 'wrapany' }, name(x)), h('td', null, '—'), h('td', null), h('td', null, x.why))))));
}

// Recent handoffs, weak-link drops and failed connects, newest first.
export function roomEvents(d) {
  return (d.room_events || []).slice(0, 4).map((e) => {
    if (e.kind === 'handoff') return 'Handed off by ' + e.node_name + ' at ' + dbmText(e.rssi) + ' dBm, ' + ago(e.ago_s) + '.';
    if (e.kind === 'link_weak') return e.node_name + ' dropped its weak link (' + dbmText(e.rssi) + ' dBm) and refused it for ' + e.seconds + ' s, ' + ago(e.ago_s) + '.';
    return e.node_name + ' couldn’t connect it: ' + e.status + ', ' + ago(e.ago_s) + '.';
  });
}

const dbmText = (v) => (v < 0 ? '−' + Math.abs(v) : String(v));

// The chosen device's own room decisions from the log (not every device's): lines that name it.
function decisions(st, d) {
  const mate = d.pair_with ? st.devices.find((x) => x.address === d.pair_with) : null;
  const names = [devLabel(d), d.name, d.address, mate && mate.name, mate && mate.address].filter(Boolean).map((x) => x.toLowerCase());
  const mine = store.log.filter((l) => /^rooms:|connected|let go|refus/i.test(l.text) && names.some((n) => l.text.toLowerCase().includes(n)));
  if (!mine.length) return h('p', { class: 'sm muted' }, 'No recent log lines about ' + sideName(st, d) + '.');
  return mine.slice(-4).reverse().map((l) => h('div', { class: 'decision' }, h('span', { class: 'mono sm muted' }, hhmm(l.time)), h('span', null, l.text)));
}

export default function signal({ chip }) {
  const st = store.state;
  const f = st.features || {};
  const set = store.settings;
  const r = set?.roaming;
  // Every connected device can be picked, controllers first: keyboards and mice roam too.
  // Each half of a Joy-Con pair has its own signal, so each can be picked.
  const all = [...new Set(visibleDevices(st).flatMap((d) => halves(st, d)))].filter((d) => d.connected && !d.phone);
  const list = all.filter(isPad).concat(all.filter((d) => !isPad(d)));
  const d = list.find((x) => x.address === store.ui.signalDev) || list[0];
  const weak = weakLevel({ roaming: r });
  if (f.signal) follow(d && d.address);
  const nd = nodeOf(d) ? nodeBySerial(st, nodeOf(d)) : null;
  const oldFw = !!(nd && nd.firmware && isOlder(nd.firmware, SIGNAL_FIRMWARE));
  let fwNote = null;
  if (f.signal && oldFw) {
    fwNote = notice(nodeTitle(st, nd.serial) + ' needs firmware ' + SIGNAL_FIRMWARE + ' for signal readings — update it under Nodes → Set up and update.', 'info');
    fwNote.lastChild.append(' ', h('a', { class: 'link', href: '#/nodes/firmware' }, 'Open Firmware'));
  }
  const hist = d ? (store.history[d.address] || []) : [];
  const waiting = f.signal && d && !oldFw && !hist.some((p) => Date.now() - p.t <= WINDOW)
    ? 'No readings yet: they come once a second while it’s used' : null;

  const top = h('section', { class: 'panel c-tl', 'aria-labelledby': 's-h' },
    h('div', { class: 'phead wrap' }, h('h1', { id: 's-h', class: 'h1' }, 'Signal'), chip(),
      list.length ? choose({ label: 'Device', view: true, value: d && d.address, onPick: (v) => { store.ui.signalDev = v; emit(); }, options: list.map((x) => [x.address, sideName(st, x)]) }) : h('span', { class: 'muted' }, 'No device connected.')),
    !f.signal ? notice('This Blueteeth service doesn’t record signal readings. Update Blueteeth on this PC.') : null,
    fwNote,
    chart(st, d, weak, !d ? 'No device connected' : waiting));

  const room = d && roomLine(d);
  const why = h('section', { class: 'panel grow2', 'aria-labelledby': 'dec-h' },
    h('h2', { id: 'dec-h', class: 'h2' }, 'Why it connected where it did'),
    room ? [h('p', { class: 'nomar' }, (d.connected ? 'Connected through ' : 'Last chose ') + d.room.node_name + ': ' + d.room.why + '.'), choiceTable(st, d)]
      : h('p', { class: 'sm muted' }, !d ? 'Connect a device to see which node was chosen for it, and why.'
        : d.transport === 'classic' ? sideName(st, d) + ' uses Classic Bluetooth: it picks its node itself, and only that node hears it. There are no signals from the other nodes to compare.'
          : 'No choice recorded yet. It’s made when a Bluetooth LE device connects while its nodes have firmware 0.11.'),
    d ? roomEvents(d).map((t) => h('p', { class: 'sm muted nomar' }, t)) : null,
    d ? decisions(st, d) : null);

  const more = h('section', { class: 'panel c-br', 'aria-label': 'Related pages' }, h('div', { class: 'wrap gap12' },
    isLimited() ? null : h('a', { class: 'act', href: '#/choosing' }, 'How a node is chosen'),
    isLimited() ? null : h('a', { class: 'act', href: '#/coverage' }, 'Measure the coverage'),
    isAdmin() ? h('a', { class: 'act', href: '#/log' }, 'Open the log') : null));

  return h('main', { class: 'main' }, top, why, isLimited() ? null : more);
}
