import { store, patchSettings, emit, fetchSignal } from '../api.js';
import { h, s, group, slider, notice, savedBadge, devLabel, nodeName, nodeBySerial, visibleDevices, isPad } from '../dom.js';
import { isOlder } from './nodes.js';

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

const STYLES = [['var(--live)', ''], ['var(--brand)', '7 4'], ['var(--ok)', '2 4']];
const X0 = 40, X1 = 636, WINDOW = 10 * 60 * 1000;
const y = (v) => 20 + (-40 - v) * 3;

// Gauges: -100 to -30 dBm along a half circle; a reading older than FRESH_MS means the node isn't hearing the device now.
const G_MIN = -100, G_MAX = -30, FRESH_MS = 5000;
const quality = (v) => (v >= -60 ? 'strong' : v >= -70 ? 'good' : v >= -80 ? 'fair' : 'weak');
const dbm = (v) => '−' + Math.abs(v);

function gauge(st, d, nd, idx, hist, now) {
  const mine = hist.filter((p) => p.node === nd.serial);
  const last = mine[mine.length - 1];
  const fresh = !!last && now - last.t <= FRESH_MS;
  const here = !!d && d.node === nd.serial;
  const col = fresh ? STYLES[idx % STYLES.length][0] : 'var(--edge)';
  const arc = 'M20 100A80 80 0 0 1 180 100';
  const frac = fresh ? Math.max(0, Math.min(1, (last.v - G_MIN) / (G_MAX - G_MIN))) : 0;
  const label = nodeName(st, nd.serial) + ': ' + (fresh ? dbm(Math.round(last.v)) + ' dBm, ' + quality(last.v) : 'not hearing it') + (here ? ', connected here' : '');
  return h('div', { class: 'gauge' + (fresh ? '' : ' off'), role: 'img', 'aria-label': label },
    s('svg', { viewBox: '0 0 200 118', class: 'gsvg', 'aria-hidden': 'true' },
      s('path', { d: arc, pathLength: 100, fill: 'none', stroke: 'var(--line)', 'stroke-width': 14, 'stroke-linecap': 'round' }),
      fresh ? s('path', { d: arc, pathLength: 100, fill: 'none', stroke: col, 'stroke-width': 14, 'stroke-linecap': 'round', 'stroke-dasharray': (frac * 100).toFixed(1) + ' 100' }) : null,
      s('text', { x: 100, y: 88, 'text-anchor': 'middle', class: 'gnum' }, fresh ? dbm(Math.round(last.v)) : '—'),
      s('text', { x: 100, y: 108, 'text-anchor': 'middle', class: 'gunit' }, 'dBm'),
      s('text', { x: 20, y: 117, 'text-anchor': 'middle', class: 'gunit' }, '−100'),
      s('text', { x: 180, y: 117, 'text-anchor': 'middle', class: 'gunit' }, '−30')),
    h('div', { class: 'gname' }, nodeTitle(st, nd.serial)),
    h('div', { class: 'gq' + (fresh ? ' q-' + quality(last.v) : '') }, fresh ? quality(last.v)[0].toUpperCase() + quality(last.v).slice(1) : 'not hearing it'),
    here ? h('div', { class: 'ghere' }, 'connected here') : null);
}

function gauges(st, d) {
  if (!d) return null;
  const now = Date.now();
  const hist = store.history[d.address] || [];
  const pts = hist.filter((p) => now - p.t <= WINDOW);
  // Same colour order as the chart lines: nodes in the order they first appear, then the rest.
  const order = [];
  for (const p of pts) if (!order.includes(p.node)) order.push(p.node);
  const nodes = (st.nodes || []).filter((n) => n.plugged_in || order.includes(n.serial));
  for (const n of nodes) if (!order.includes(n.serial)) order.push(n.serial);
  const cards = nodes.map((n) => {
    if (n.firmware && isOlder(n.firmware, SIGNAL_FIRMWARE)) {
      return d.node === n.serial ? null : h('div', { class: 'gauge off' }, h('div', { class: 'gname' }, nodeTitle(st, n.serial)),
        h('p', { class: 'sm muted' }, 'Needs firmware ' + SIGNAL_FIRMWARE + ' for signal readings. ', h('a', { class: 'link', href: '#/firmware' }, 'Open Firmware')));
    }
    return gauge(st, d, n, order.indexOf(n.serial), hist, now);
  });
  return cards.some(Boolean) ? h('div', { class: 'gauges' }, cards) : null;
}

function chart(st, d, weak) {
  const hist = d ? (store.history[d.address] || []) : [];
  const now = Date.now();
  const pts = hist.filter((p) => now - p.t <= WINDOW);
  const nodes = [];
  for (const p of pts) if (!nodes.includes(p.node)) nodes.push(p.node);
  const lines = nodes.map((nd, i) => {
    const mine = pts.filter((p) => p.node === nd);
    const [col, dash] = STYLES[i % STYLES.length];
    return s('polyline', { points: mine.map((p) => (X0 + (1 - (now - p.t) / WINDOW) * (X1 - X0)).toFixed(1) + ',' + y(Math.max(-100, Math.min(-40, p.v))).toFixed(1)).join(' '),
      fill: 'none', stroke: col, 'stroke-width': 2.5, 'stroke-dasharray': dash || null });
  });
  const label = d ? (pts.length ? devLabel(d) + ': signal over the last 10 minutes, heard by ' + nodes.map((n) => nodeName(st, n)).join(' and ') : devLabel(d) + ': no signal readings') : 'No device chosen';
  const chartEl = s('svg', { viewBox: '0 0 640 260', width: '100%', role: 'img', 'aria-label': label, class: 'chart' },
    s('g', { 'font-size': 11, fill: 'var(--muted)' },
      [[-40, 24], [-60, 84], [-80, 144], [-100, 204]].map(([t, yy]) => s('text', { x: 0, y: yy }, '−' + Math.abs(t))),
      s('text', { x: 40, y: 252 }, '10 min ago'), s('text', { x: 340, y: 252, 'text-anchor': 'middle' }, '5 min'), s('text', { x: 636, y: 252, 'text-anchor': 'end' }, 'now')),
    s('path', { d: 'M40 20H636M40 80H636M40 200H636', stroke: 'var(--line)', fill: 'none' }),
    s('rect', { x: 40, y: y(weak), width: 596, height: 200 - y(weak), fill: 'var(--failed)', opacity: 0.08 }),
    s('path', { d: 'M40 ' + y(weak) + 'H636', stroke: 'var(--failed)', 'stroke-width': 1.5, 'stroke-dasharray': '6 4', fill: 'none' }),
    s('text', { x: 632, y: y(weak) + 16, 'text-anchor': 'end', 'font-size': 11, fill: 'var(--failed)' }, 'weak-link limit −' + Math.abs(weak)),
    lines);
  const legend = h('div', { class: 'legend' }, nodes.map((nd, i) => h('span', { class: 'inl' },
    s('svg', { width: 22, height: 6, 'aria-hidden': 'true' }, s('path', { d: 'M0 3h22', stroke: STYLES[i % 3][0], 'stroke-width': 2.5, 'stroke-dasharray': STYLES[i % 3][1] || null })), 'heard by ' + nodeName(st, nd))),
    h('span', null, 'Only the node a device is connected to hears a Classic device.'));
  return [chartEl, legend];
}

export default function signal({ chip }) {
  const st = store.state;
  const f = st.features || {};
  const set = store.settings;
  const r = set?.roaming;
  const devs = visibleDevices(st).filter((d) => d.connected && isPad(d));
  const all = visibleDevices(st).filter((d) => d.connected);
  const list = devs.length ? devs : all;
  const d = list.find((x) => x.address === store.ui.signalDev) || list[0];
  const weak = r?.weak_dbm ?? -80;
  const dis = !set;
  if (f.signal) follow(d && d.address);
  const nd = d && d.node ? nodeBySerial(st, d.node) : null;
  const oldFw = !!(nd && nd.firmware && isOlder(nd.firmware, SIGNAL_FIRMWARE));
  let fwNote = null;
  if (f.signal && oldFw) {
    fwNote = notice(nodeTitle(st, nd.serial) + ' needs firmware ' + SIGNAL_FIRMWARE + ' for signal readings — update it from the Firmware page.', 'info');
    fwNote.lastChild.append(' ', h('a', { class: 'link', href: '#/firmware' }, 'Open Firmware'));
  }
  const hist = d ? (store.history[d.address] || []) : [];
  const waiting = f.signal && d && !oldFw && !hist.some((p) => Date.now() - p.t <= WINDOW)
    ? h('p', { class: 'sm muted' }, 'No readings for ' + devLabel(d) + ' yet. They arrive once a second from the node it’s connected to.') : null;
  const P = (o) => patchSettings({ roaming: o }, 'roaming');

  const top = h('section', { class: 'panel c-tl', 'aria-labelledby': 's-h' },
    h('div', { class: 'phead wrap' }, h('h1', { id: 's-h', class: 'h1' }, 'Signal'), chip(),
      list.length ? group({ label: 'Device', value: d && d.address, onPick: (v) => { store.ui.signalDev = v; emit(); }, options: list.map((x) => [x.address, devLabel(x)]) }) : h('span', { class: 'muted' }, 'No device connected.')),
    !f.signal ? notice('This Roamba service doesn’t record signal readings. Update Roamba on this PC.') : null,
    fwNote, waiting,
    f.signal ? gauges(st, d) : null,
    chart(st, d, weak));

  const why = h('section', { class: 'panel grow2', 'aria-labelledby': 'dec-h' },
    h('h2', { id: 'dec-h', class: 'h2' }, 'Why it connected where it did'),
    h('p', { class: 'sm muted' }, 'The reasons for each room choice need node firmware 0.8. Connections so far are in the log.'),
    store.log.filter((l) => /connected|let go|refus/i.test(l.text)).slice(-4).reverse().map((l) => h('div', { class: 'decision' }, h('span', { class: 'mono sm muted' }, new Date(l.time).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hour12: false })), h('span', null, l.text))),
    h('a', { class: 'link', href: '#/log' }, 'Open the log →'));

  const knob = (id, label, min, max, val, fmt, patch, help, step) => h('div', null,
    h('div', { class: 'between' }, h('label', { for: id, class: 'lbl' }, label)),
    slider({ id, label, min, max, step, value: val ?? min, fmt, onCommit: patch, disabled: dis }),
    h('p', { class: 'note tight' }, help));

  const rules = h('section', { class: 'panel c-br col3 stackg', 'aria-labelledby': 'r-h' },
    h('div', { class: 'between' }, h('h2', { id: 'r-h', class: 'h2' }, 'Choosing a room'), savedBadge(store, 'roaming')),
    h('div', null, h('p', { class: 'lbl' }, 'When a device wakes near two nodes (BLE)'), group({ label: 'Choosing a room', disabled: dis, value: r?.by_signal, onPick: (v) => P({ by_signal: v }), options: [[true, 'Strongest signal'], [false, 'First to answer']] })),
    knob('k-win', 'Listening window', 50, 500, r?.window_ms, (v) => v + ' ms', (v) => P({ window_ms: v }), 'How long to compare nodes before connecting. Longer is surer and slower.', 10),
    knob('k-mar', 'Better by at least', 0, 20, r?.margin_db, (v) => v + ' dB', (v) => P({ margin_db: v }), 'A new room must beat the last one by this much.'),
    knob('k-thr', 'Weak-link limit (Classic)', -95, -50, r?.weak_dbm, (v) => '−' + Math.abs(v) + ' dBm', (v) => P({ weak_dbm: v }), 'Below this, a node lets the device go so another can take it.'),
    knob('k-chk', 'Check for', 500, 5000, r?.check_ms, (v) => (v / 1000).toFixed(1) + ' s', (v) => P({ check_ms: v }), 'How long the link is measured after connecting.', 100),
    knob('k-deny', 'Then refuse it for', 2, 60, r?.deny_s, (v) => v + ' s', (v) => P({ deny_s: v }), 'So its next attempt reaches another room. Never locks it out.'),
    h('div', null, h('p', { class: 'lbl' }, 'Prefer the room it used last'), group({ label: 'Prefer the room it used last', disabled: dis, value: r?.prefer_last, onPick: (v) => P({ prefer_last: v }), options: [[true, 'Yes'], [false, 'No']] })),
    h('div', null, h('p', { class: 'lbl' }, 'Move a connected device with a weak link (later)'), group({ label: 'Weak-link handoff', disabled: dis, value: r?.handoff, onPick: (v) => P({ handoff: v }), options: [[false, 'Off'], [true, 'On']] })));

  return h('main', { class: 'main' }, h('div', { class: 'row grow' }, h('div', { class: 'col grow2' }, top, why), rules));
}
