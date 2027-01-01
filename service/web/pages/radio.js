// What a node's Bluetooth radio does with its time, hears and carries, second by second (service: web/radio.rs;
// firmware/src/radio_watch.c). A node reports only while this page asks for it.
import { store, emit, fetchRadio } from '../api.js';
import { h, s, choose, notice, sideName, nodeLabel, errorLine } from '../dom.js';
import { isSoftware } from '../wifi.js';

const EVERY = 1000;     // ms between asking for the new seconds
const WINDOW = 300;     // s in the graphs
const TIME_WINDOW = 60; // s in the time chart

// ---------- the seconds so far ----------
let data = { node: null, last: 0, points: [], error: null };
let timer = null, asking = false;
let hover = null; // {chart, ago} in seconds, while the pointer is on a graph

async function ask() {
  const mine = data;
  if (asking || !mine.node || document.hidden) return;
  asking = true;
  try {
    const r = await fetchRadio(mine.node, mine.last);
    if (r.last < mine.last) mine.points = []; // the service was restarted
    mine.last = r.last;
    const now = Date.now();
    mine.points = mine.points.concat(r.points.map((p) => ({ ...p, t: now - p.ago_ms }))).filter((p) => now - p.t < WINDOW * 1000);
    mine.error = null;
  } catch (e) { mine.error = e && e.message ? e.message : String(e); }
  asking = false;
  if (mine === data) emit();
}
function follow(node) {
  if (node !== data.node) { data = { node, last: 0, points: [], error: null }; ask(); }
  if (timer) return;
  timer = setInterval(() => {
    if (!/^#\/radio\b/.test(location.hash)) { clearInterval(timer); timer = null; data = { node: null, last: 0, points: [], error: null }; return; }
    ask();
  }, EVERY);
}

// ---------- how a second is spent: worked out, since no adapter reports it ----------
// LE: each meeting is a packet each way and two gaps, 0.46 ms at least, and 8 µs per byte carried (1 Mbit/s).
// Classic: packets take 1, 3 or 5 slots of 0.625 ms (2 Mbit/s), and every packet one way has a slot the other way.
// Listening: its share of the time as the node set it, as far as the devices leave room.
const LE_MEETING = 0.46, LE_BYTE = 0.008, SLOT = 0.625;
const slots = (packets, bytes) => { const size = packets ? bytes / packets : 0; return packets * (size <= 54 ? 1 : size <= 367 ? 3 : 5); };
export function spent(p) {
  const k = 1000 / (p.period_ms || 1000);
  let le = 0, classic = 0;
  for (const l of p.links) {
    if (l.interval_ms) le += (1000 / l.interval_ms) * LE_MEETING + (l.bytes_in + l.bytes_out) * LE_BYTE * k;
    else classic += (slots(l.packets_in, l.bytes_in) + slots(l.packets_out, l.bytes_out) + Math.abs(l.packets_in - l.packets_out)) * SLOT * k;
  }
  le = Math.min(1000, le);
  classic = Math.min(1000 - le, classic);
  const rest = 1000 - le - classic;
  const listen = p.listening && p.scan_interval_ms ? Math.min(rest, 1000 * p.scan_window_ms / p.scan_interval_ms) : 0;
  return { le, classic, listen, free: rest - listen };
}
const PARTS = [['le', 'Bluetooth LE devices', 'var(--live)'], ['classic', 'Classic Bluetooth devices', 'var(--brand)'], ['listen', 'Listening for other devices', 'var(--ok)'], ['free', 'Nothing we know of', 'var(--line)']];

// ---------- graphs ----------
// Stretched to the width they get, so what is written stands beside them in HTML and keeps its size on a phone.
const W = 600, H = 100;
const rate = (p, v) => v * 1000 / (p.period_ms || 1000);
const num = (v) => (v >= 100 || v === 0 ? Math.round(v).toLocaleString() : v >= 10 ? v.toFixed(0) : v.toFixed(1));
const top = (v) => { const e = 10 ** Math.floor(Math.log10(Math.max(v, 1))); return [1, 2, 5, 10].map((m) => m * e).find((x) => x >= v); };
const sum = (p, key) => p.links.reduce((n, l) => n + l[key], 0);

function hoverable(chart, span) {
  return {
    onpointermove: (e) => {
      const box = e.currentTarget.getBoundingClientRect();
      hover = { chart, ago: Math.max(0, Math.min(1, 1 - (e.clientX - box.left) / box.width)) * span };
      emit();
    },
    onpointerleave: () => { hover = null; emit(); },
  };
}
// The second under the pointer, else the newest.
function pointed(chart, now) {
  const pts = data.points;
  if (hover?.chart !== chart) return { p: pts[pts.length - 1], when: 'now' };
  const p = pts.reduce((best, x) => (!best || Math.abs((now - x.t) / 1000 - hover.ago) < Math.abs((now - best.t) / 1000 - hover.ago) ? x : best), null);
  return { p, when: Math.round((now - p.t) / 1000) + ' s ago' };
}
const axis = (left) => h('div', { class: 'between sm muted' }, h('span', null, left), h('span', null, 'now'));
const cross = (chart, span) => (hover?.chart === chart ? s('path', { d: 'M' + (W * (1 - hover.ago / span)).toFixed(1) + ' 0V' + H, stroke: 'var(--text)', 'stroke-width': 1, 'vector-effect': 'non-scaling-stroke' }) : null);

function timeChart(now, wifi) {
  const { p, when } = pointed('time', now);
  const at = spent(p);
  const width = W / TIME_WINDOW;
  const paths = Object.fromEntries(PARTS.map(([k]) => [k, '']));
  const newest = data.points[data.points.length - 1].t; // the last column, so the columns don't jump about
  for (const x of data.points) {
    const ago = Math.round((newest - x.t) / 1000);
    if (ago >= TIME_WINDOW) continue;
    const left = (W - (ago + 1) * width).toFixed(1);
    let y = H;
    const part = spent(x);
    for (const [k] of PARTS) {
      const tall = part[k] * H / 1000;
      if (tall > 0.2) paths[k] += 'M' + left + ' ' + y.toFixed(1) + 'h' + (width - 1.5).toFixed(1) + 'v-' + tall.toFixed(1) + 'h-' + (width - 1.5).toFixed(1) + 'z';
      y -= tall;
    }
  }
  return h('section', { class: 'panel', 'aria-labelledby': 'rt-h' },
    h('h2', { id: 'rt-h', class: 'h2' }, 'How it spends each second'),
    h('p', { class: 'sm muted nomar' }, 'Worked out from each device’s connection and its packets: the radio doesn’t report it. Repeats after interference aren’t in it' + (wifi ? ', nor is this node’s Wi-Fi, which shares the antenna.' : '.')),
    h('ul', { class: 'timeparts' }, PARTS.map(([k, label, col]) => h('li', null, h('span', { class: 'partmark', style: { background: col }, 'aria-hidden': 'true' }),
      h('span', null, label), h('strong', { class: 'mono' }, Math.round(at[k] / 10) + ' %')))),
    h('p', { class: 'sm muted nomar', 'aria-hidden': 'true' }, 'Each column is one second. Figures: ' + when + '.'),
    s('svg', { viewBox: '0 0 ' + W + ' ' + H, preserveAspectRatio: 'none', class: 'rgraph tall', role: 'img',
      'aria-label': 'How the last ' + TIME_WINDOW + ' seconds were spent. Now: ' + PARTS.map(([k, label]) => label + ' ' + Math.round(at[k] / 10) + ' percent').join(', '), ...hoverable('time', TIME_WINDOW) },
      PARTS.map(([k, , col]) => s('path', { d: paths[k] || 'M0 0', fill: col })), cross('time', TIME_WINDOW)),
    axis('1 min ago'));
}

// lines: [name, colour, dash, value of a second]; the first is drawn plain.
function graph(id, title, unit, note, lines, now) {
  const pts = data.points;
  const { p, when } = pointed(id, now);
  const max = top(Math.max(1, ...pts.flatMap((x) => lines.map((l) => l[3](x) || 0))));
  const x = (q) => (W * (1 - (now - q.t) / 1000 / WINDOW)).toFixed(1);
  // A gap in the seconds, or a second without the figure, is a gap in the line.
  const path = (value) => {
    let d = '', before = null;
    for (const q of pts) {
      const v = value(q);
      if (v == null) { before = null; continue; }
      d += (before && q.t - before.t < 3500 ? 'L' : 'M') + x(q) + ' ' + (H - v / max * H).toFixed(1);
      before = q;
    }
    return d || 'M0 0';
  };
  const said = lines.map(([name, , , value]) => (name ? name + ' ' : '') + (value(p) == null ? '–' : num(value(p)))).join(', ') + ' ' + unit;
  return h('section', { class: 'panel', 'aria-labelledby': 'rg-' + id },
    h('div', { class: 'between wrap' }, h('h2', { id: 'rg-' + id, class: 'h2 nomar' }, title), h('span', { class: 'mono sm' }, said + (when === 'now' ? '' : ', ' + when))),
    h('p', { class: 'sm muted nomar' }, note),
    h('p', { class: 'sm muted nomar', 'aria-hidden': 'true' }, num(max)),
    s('svg', { viewBox: '0 0 ' + W + ' ' + H, preserveAspectRatio: 'none', class: 'rgraph', role: 'img', 'aria-label': title + ', the last 5 minutes. Now: ' + said, ...hoverable(id, WINDOW) },
      s('path', { d: 'M0 0H' + W + 'M0 ' + H / 2 + 'H' + W + 'M0 ' + H + 'H' + W, stroke: 'var(--line)', 'vector-effect': 'non-scaling-stroke' }),
      lines.map(([, col, dash, value]) => s('path', { d: path(value), fill: 'none', stroke: col, 'stroke-width': 2, 'stroke-dasharray': dash || null, 'stroke-linejoin': 'round', 'vector-effect': 'non-scaling-stroke' })),
      cross(id, WINDOW)),
    axis('5 min ago'),
    lines.length > 1 ? h('div', { class: 'legend' }, lines.map(([name, col, dash]) => h('span', { class: 'inl' },
      s('svg', { width: 22, height: 6, 'aria-hidden': 'true' }, s('path', { d: 'M0 3h22', stroke: col, 'stroke-width': 2, 'stroke-dasharray': dash || null })), name))) : null);
}

// ---------- the channels each device's connection avoids ----------
// 2400 to 2483.5 MHz. LE channels are 2 MHz wide, Classic ones 1; Wi-Fi's 1, 6 and 11 are the usual ones, 20 MHz.
const LOW = 2400, SPAN = 83.5;
const pc = (mhz) => ((mhz - LOW) / SPAN * 100).toFixed(2) + '%';
const leMhz = (c) => (c <= 10 ? 2404 + 2 * c : 2428 + 2 * (c - 11));
const WIFI = [[1, 2402], [6, 2427], [11, 2452]];

function band(st, p) {
  const known = p.links.filter((l) => l.avoided);
  const row = (l) => {
    const d = st.devices.find((x) => x.address === l.address);
    const le = !!l.interval_ms;
    const count = le ? 37 : 79, wide = le ? 2 : 1;
    const off = new Set(l.avoided || []);
    let on = '', out = '';
    for (let c = 0; c < count; c++) {
      const left = ((le ? leMhz(c) : 2402 + c) - wide / 2 - LOW + wide * 0.08).toFixed(2), w = (wide * 0.84).toFixed(2);
      if (off.has(c)) out += 'M' + left + ' 8h' + w + 'v2h-' + w + 'z'; else on += 'M' + left + ' 0h' + w + 'v10h-' + w + 'z';
    }
    const facts = [le ? 'meets every ' + l.interval_ms + ' ms' : 'Classic', num(rate(p, l.packets_in)) + ' packets/s in, ' + num(rate(p, l.packets_out)) + ' out',
      d && typeof d.rssi === 'number' ? 'signal −' + Math.abs(d.rssi) + ' dBm' : null];
    const avoids = l.avoided ? (off.size ? 'avoids ' + off.size + ' of ' + count + ' channels' : 'uses all ' + count + ' channels') : 'channels not known';
    return h('div', { class: 'bandrow', key: l.address || 'x' },
      h('div', { class: 'between wrap' }, h('strong', null, d ? sideName(st, d) : 'A device'), h('span', { class: 'sm' }, avoids)),
      l.avoided ? s('svg', { viewBox: '0 0 ' + SPAN + ' 10', preserveAspectRatio: 'none', class: 'bandstrip', role: 'img', 'aria-label': avoids }, s('path', { d: on || 'M0 0', fill: 'var(--live)' }), s('path', { d: out || 'M0 0', fill: 'var(--failed)' })) : null,
      h('p', { class: 'sm muted nomar' }, facts.filter(Boolean).join(' · ')));
  };
  return h('section', { class: 'panel', 'aria-labelledby': 'rb-h' },
    h('h2', { id: 'rb-h', class: 'h2' }, 'Noise: the channels it avoids'),
    h('p', { class: 'sm muted nomar' }, 'Bluetooth radios don’t report a noise level. They do drop channels where they met interference, most often from Wi-Fi: a low red mark is a channel this connection avoids now. Some radios say they use them all whatever they meet.'),
    known.length ? h('div', { class: 'wifimarks', 'aria-hidden': 'true' }, WIFI.map(([n, from]) => h('span', { style: { left: pc(from), width: (20 / SPAN * 100).toFixed(2) + '%' } }, 'Wi-Fi ' + n))) : null,
    p.links.length ? p.links.map(row) : h('p', { class: 'sm muted' }, 'No device is connected through this node, so there is no connection whose channels could be shown.'));
}

// ---------- the numbers ----------
function numbers(now, usb) {
  const rows = data.points.slice(-10).reverse();
  const cell = (v) => h('td', { class: 'mono' }, v);
  return h('details', { class: 'by-hand' }, h('summary', null, 'The last 10 seconds as numbers'),
    h('div', { class: 'tablewrap' }, h('table', { class: 'tbl' },
      h('thead', null, h('tr', null, ['When', 'Adverts/s', 'From about', 'Longest silence', 'Packets/s in', 'Packets/s out', 'KB/s', usb ? 'Events behind another' : null].filter(Boolean).map((t) => h('th', { scope: 'col' }, t)))),
      h('tbody', null, rows.map((p) => h('tr', null, cell(Math.round((now - p.t) / 1000) + ' s ago'), cell(num(rate(p, p.adverts))), cell(p.senders + ' devices'), cell(p.listening ? p.silence_ms + ' ms' : 'not listening'),
        cell(num(rate(p, sum(p, 'packets_in')))), cell(num(rate(p, sum(p, 'packets_out')))), cell(num(rate(p, sum(p, 'bytes_in') + sum(p, 'bytes_out')) / 1000)), usb ? cell(p.events_behind + ' of ' + p.events) : null))))));
}

export default function radio({ chip }) {
  const st = store.state;
  const nodes = st.nodes.filter((n) => n.radio);
  const n = nodes.find((x) => x.serial === store.ui.radioNode) || nodes[0];
  if (n) follow(n.serial);
  const now = Date.now();
  const p = data.points[data.points.length - 1];
  const live = p && now - p.t < 5000;
  const head = h('section', { class: 'panel c-tl', 'aria-labelledby': 'r-h' },
    h('div', { class: 'phead wrap' }, h('h1', { id: 'r-h', class: 'h1' }, 'Radio'), chip(),
      nodes.length > 1 ? choose({ label: 'Node', view: true, value: n.serial, onPick: (v) => { store.ui.radioNode = v; emit(); }, options: nodes.map((x) => [x.serial, nodeLabel(x)]) }) : null),
    h('p', { class: 'sm muted nomar' }, n ? 'What the Bluetooth radio of ' + nodeLabel(n) + ' does, once a second.' : 'What a node’s Bluetooth radio does, once a second.'),
    h('p', { class: 'sm muted nomar' }, 'Nodes report here from firmware 0.15.0, and only while this page is open.'),
    !n ? notice('No node that is online has firmware 0.15.0 yet. Update nodes under Nodes → Set up and update; a PC’s own adapter gets it with Blueteeth itself.', 'info') : null,
    n && data.error ? errorLine('Couldn’t read it', data.error, '') : null,
    n && !data.error && !live ? h('p', { class: 'sm muted', role: 'status' }, 'Waiting for its next report…') : null);
  if (!n || !live) return h('main', { class: 'main' }, head);
  const usb = isSoftware(n);
  return h('main', { class: 'main' }, head, timeChart(now, n.link === 'wifi'),
    h('div', { class: 'radiogrid' },
      graph('adverts', 'Adverts heard', 'a second', 'From any device around, yours or not. If it falls when devices connect, the node hears less while it’s busy.', [['', 'var(--live)', '', (x) => (x.listening ? rate(x, x.adverts) : null)]], now),
      graph('silence', 'Longest silence', 'ms', 'The longest it went without hearing any advert. Not drawn while it doesn’t listen.', [['', 'var(--live)', '', (x) => (x.listening ? x.silence_ms : null)]], now),
      graph('traffic', 'Traffic', 'packets a second', 'What your connected devices send, and what goes to them.', [['in', 'var(--live)', '', (x) => rate(x, sum(x, 'packets_in'))], ['out', 'var(--brand)', '7 4', (x) => rate(x, sum(x, 'packets_out'))]], now),
      usb && graph('events', 'Events over USB', 'a second', 'What the adapter tells the PC. Those right behind another in one USB read were lost on Windows up to 0.9.2.', [['all', 'var(--live)', '', (x) => rate(x, x.events)], ['behind another', 'var(--brand)', '7 4', (x) => rate(x, x.events_behind)]], now)),
    band(st, p),
    h('section', { class: 'panel' }, numbers(now, usb)));
}
