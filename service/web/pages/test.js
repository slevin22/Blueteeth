import { store, emit, LAN, readControls, deviceAction } from '../api.js';
import { h, s, notice, mark, dbm, pct, num, devLabel, visibleDevices, nodeBySerial, nodeName, isPlayer, weakPct } from '../dom.js';

// Controller test. A controller this browser sees is shown as the browser's Gamepad API has it, which is exactly
// what games see. Any other of Blueteeth's, on whichever server it plays, is shown as that server reads it.
let sel = null;          // index of the selected gamepad
let dev = null;          // address of the selected Blueteeth device; null: a gamepad by index
let argSeen = null;      // the #/test/<address> last acted on
let msg = null;          // last rumble result
let looping = false;
let wired = false;

function pads() {
  try { return Array.from(navigator.getGamepads ? navigator.getGamepads() : []).filter(Boolean); } catch (e) { return []; }
}
function current(list) {
  return list.find((g) => g.index === sel) || list[0] || null;
}

// What this gamepad claims to be, from its id: 'switch' (057e:2009), 'xbox360' or null.
function presented(id) {
  const m = /vendor:\s*([0-9a-f]{4})[^]*?product:\s*([0-9a-f]{4})/i.exec(id || '');
  if (m && m[1].toLowerCase() === '057e' && m[2].toLowerCase() === '2009') return 'switch';
  if (/xbox 360|xinput/i.test(id || '')) return 'xbox360';
  return null;
}
// What the PC sees for a Blueteeth device, from its settings and family.
function devicePresented(d) {
  const p = d.settings?.presentation;
  if (p === 'xbox360') return 'xbox360';
  if (p === 'passthrough') return d.vendor_id === 0x057e && d.product_id === 0x2009 ? 'switch' : null;
  return /switch pro|joy-con/i.test((d.family || '') + ' ' + (d.name || '')) ? 'switch' : null;
}
// Only an unambiguous match: one gamepad of that type, one attached Blueteeth device of that type.
function match(gp, list) {
  const type = presented(gp.id);
  if (LAN || !type || !store.state) return null; // over the network these are the phone's own controllers
  if (list.filter((g) => presented(g.id) === type).length !== 1) return null;
  const c = visibleDevices(store.state).filter((d) => d.connected && d.busid && devicePresented(d) === type);
  return c.length === 1 ? c[0] : null;
}

// ---------- live, from the server it plays on ----------
const EVERY = 60;        // ms between readings
const ORDER = ['A', 'B', 'X', 'Y', 'LB', 'RB', null, null, 'Back', 'Start', 'LS', 'RS', 'Up', 'Down', 'Left', 'Right', 'Guide'];
let live = null;         // {address, pad, error, facts}
let reading = null;      // the address being read

// The service's reading in the shape a browser gives a standard gamepad.
function asPad(address, c) {
  const axis = (v) => Math.max(-1, Math.min(1, v / 32767));
  const buttons = ORDER.map((name) => { const on = !!name && c.buttons.includes(name); return { pressed: on, value: on ? 1 : 0 }; });
  for (const [i, v] of [[6, c.left_trigger], [7, c.right_trigger]]) buttons[i] = { pressed: v > 30, value: v / 255 };
  return { index: address, id: address, mapping: 'standard', live: true, buttons, axes: [axis(c.left_x), -axis(c.left_y), axis(c.right_x), -axis(c.right_y)] };
}
const shown = () => !document.hidden && location.hash.startsWith('#/test');
async function readLive(address) {
  if (reading === address) return;
  reading = address;
  if (live?.address !== address) live = { address, pad: null, error: null, facts: null };
  while (reading === address && shown()) {
    const before = live.pad ? 'pad' : live.error;
    let next;
    try {
      const r = await readControls(address);
      next = { address, facts: r, pad: r.controls ? asPad(address, r.controls) : null,
        error: r.controls ? null : r.controls_error ? 'Its buttons couldn’t be read: ' + r.controls_error
          : !r.last_input_s && r.last_input_s !== 0 ? 'Press a button on it.' : 'It is passed through unchanged, so Blueteeth doesn’t read its buttons. Open this page on the PC it plays on to test it.' };
    } catch (e) {
      next = { address, pad: null, facts: null, error: e && e.status === 404 ? 'It isn’t connected now. Wake it.' : 'Its buttons couldn’t be read: ' + (e && e.message ? e.message : e) };
    }
    if (reading !== address) return;
    live = next;
    if ((live.pad ? 'pad' : live.error) !== before) emit(); // another view
    else if (live.pad) { const root = document.getElementById('pad-live'); if (root && root.getAttribute('data-sig') === sigOf(live.pad)) paint(root, live.pad); }
    await new Promise((done) => setTimeout(done, live.pad ? EVERY : 1000));
  }
  if (reading === address) reading = null;
}

// ---------- how it's connected ----------
function connection(st, d) {
  const set = store.settings?.roaming?.weak_dbm;
  const weakAt = set < 0 ? set : -80;
  const weak = typeof d.rssi === 'number' && d.rssi <= weakAt;
  // Playing here through another server's node: `via` says which.
  const node = d.via?.node || d.node;
  const n = nodeBySerial(st, node);
  const cluster = !!st.computers?.cluster?.in_cluster;
  const holder = d.via?.server || d.held_by?.name || n?.held_by?.name || null;
  const link = n?.link === 'wifi' ? 'Wi-Fi' : n?.link === 'usb' ? 'USB' : null;
  const facts = [
    ['Node', (nodeName(st, node) || '—') + (link ? ', on ' + link : '')],
    cluster ? ['Node’s server', holder || st.computers.this.name + ' (this PC)'] : null,
    ['Bluetooth', d.transport === 'le' ? 'Low Energy' : 'Classic'],
    cluster ? ['Plays on', d.plays_on_name ? (d.waiting ? 'Waiting for ' : '') + d.plays_on_name : d.held_by?.name || st.computers.this.name + ' (this PC)'] : null,
    ['Battery', d.battery == null ? '—' : pct(d.battery)],
    ['Reports', num(d.reports_per_s, '/s', 0)],
  ].filter(Boolean);
  return h('div', { class: 'pd-conn', role: 'group', 'aria-label': 'How ' + devLabel(d) + ' is connected' },
    h('div', { class: 'pd-signal' },
      h('div', { class: 'between sm' }, h('span', { class: 'inl' }, mark(d.rssi == null ? 'asleep' : weak ? 'weak' : 'live'), 'Signal'),
        h('span', { class: 'mono' }, dbm(d.rssi) + (d.rssi == null ? '' : weak ? ', weak' : d.rssi >= -60 ? ', strong' : ', good'))),
      h('span', { class: 'bar', 'aria-hidden': 'true' },
        d.rssi != null ? h('span', { class: 'fill' + (weak ? ' weak' : ''), style: { width: weakPct(d.rssi) + '%' } }) : null,
        h('span', { class: 'tick', style: { left: weakPct(weakAt) + '%' } }))),
    h('div', { class: 'dgrid' }, facts.map(([k, v]) => h('div', { class: 'between sm srow' }, h('span', { class: 'muted' }, k), h('span', { class: 'wrapany' }, v)))));
}

// ---------- rumble ----------
async function rumble(kind) {
  const gp = pads().find((g) => g.index === sel);
  if (!gp) return;
  const fx = {
    weak: { startDelay: 0, duration: 300, weakMagnitude: 1, strongMagnitude: 0 },
    strong: { startDelay: 0, duration: 300, weakMagnitude: 0, strongMagnitude: 1 },
    both: { startDelay: 0, duration: 1000, weakMagnitude: 1, strongMagnitude: 1 },
  }[kind];
  try {
    if (gp.vibrationActuator && typeof gp.vibrationActuator.playEffect === 'function') {
      await gp.vibrationActuator.playEffect('dual-rumble', fx);
      msg = null;
    } else if (gp.hapticActuators && gp.hapticActuators[0] && typeof gp.hapticActuators[0].pulse === 'function') {
      await gp.hapticActuators[0].pulse(Math.max(fx.weakMagnitude, fx.strongMagnitude), fx.duration);
      msg = null;
    } else msg = "This controller doesn't report rumble to the browser";
  } catch (e) { msg = 'The rumble was refused: ' + (e && e.message ? e.message : e); }
  emit();
}
function canRumble(gp) {
  return !!(gp && ((gp.vibrationActuator && typeof gp.vibrationActuator.playEffect === 'function') ||
    (gp.hapticActuators && gp.hapticActuators[0] && typeof gp.hapticActuators[0].pulse === 'function')));
}

// ---------- the picture ----------
const BTN = (i, shape, label) => s('g', { class: 'pd-b', 'data-b': i }, shape, label ? s('text', { x: shape.__x, y: shape.__y + 3.5, 'text-anchor': 'middle', 'font-size': 10, 'font-weight': 700 }, label) : null);
function circ(cx, cy, r) { const c = s('circle', { cx, cy, r }); c.__x = cx; c.__y = cy; return c; }
function rect(x, y, w, hh, rx = 3) { return s('rect', { x, y, width: w, height: hh, rx }); }

function diagram() {
  return s('svg', { class: 'pd-svg', viewBox: '0 0 340 210', role: 'img', 'aria-label': 'Controller diagram: buttons light up when pressed' },
    s('path', { class: 'pd-body', d: 'M70 40H270C305 40 330 80 322 140C316 180 300 195 280 190C255 185 245 160 225 150H115C95 160 85 185 60 190C40 195 24 180 18 140C10 80 35 40 70 40Z' }),
    BTN(6, rect(66, 4, 50, 14, 5), null), BTN(7, rect(224, 4, 50, 14, 5), null),
    BTN(4, rect(58, 22, 66, 12, 5), null), BTN(5, rect(216, 22, 66, 12, 5), null),
    BTN(10, circ(88, 76, 17), 'L3'), BTN(11, circ(212, 140, 17), 'R3'),
    BTN(12, rect(122, 118, 12, 14), null), BTN(13, rect(122, 146, 12, 14), null),
    BTN(14, rect(106, 134, 14, 12), null), BTN(15, rect(136, 134, 14, 12), null),
    BTN(3, circ(252, 64, 9), 'Y'), BTN(0, circ(252, 104, 9), 'A'), BTN(2, circ(232, 84, 9), 'X'), BTN(1, circ(272, 84, 9), 'B'),
    BTN(8, circ(150, 80, 6), null), BTN(9, circ(190, 80, 6), null), BTN(16, circ(170, 58, 9), null),
    s('text', { class: 'pd-cap', x: 150, y: 98, 'text-anchor': 'middle', 'font-size': 8 }, 'Select'),
    s('text', { class: 'pd-cap', x: 190, y: 98, 'text-anchor': 'middle', 'font-size': 8 }, 'Start'),
    null);
}

function stickView(key, name) {
  return h('div', { class: 'pd-stick' },
    s('svg', { viewBox: '-50 -50 100 100', width: 110, height: 110, role: 'img', 'aria-label': name + ' stick position' },
      s('circle', { class: 'pd-ring', cx: 0, cy: 0, r: 44 }),
      s('path', { class: 'pd-cross', d: 'M-44 0H44M0 -44V44' }),
      s('circle', { class: 'pd-dot', 'data-stick': key, cx: 0, cy: 0, r: 6 })),
    h('p', { class: 'lbl nomar' }, name + ' stick'),
    h('p', { class: 'mono sm nomar', 'data-sv': key }, 'x 0.00  y 0.00'));
}

function trigBar(i, name) {
  return h('div', { class: 'pd-trig' },
    h('span', { class: 'sm' }, name),
    s('svg', { viewBox: '0 0 100 8', width: '100%', height: 8, preserveAspectRatio: 'none', 'aria-hidden': 'true' },
      s('rect', { class: 'pd-track', x: 0, y: 0, width: 100, height: 8, rx: 3 }),
      s('rect', { class: 'pd-fill', 'data-t': i, x: 0, y: 0, width: 0, height: 8, rx: 3 })),
    h('span', { class: 'mono sm', 'data-tv': i }, '0.00'));
}

function raw(gp) {
  return h('div', { class: 'pd-raw' },
    h('p', { class: 'lbl' }, 'Buttons (' + gp.buttons.length + ')'),
    h('div', { class: 'pd-grid' }, gp.buttons.map((b, i) =>
      h('div', { class: 'pd-cell', 'data-rb': i }, h('span', { class: 'muted sm' }, 'B' + i), h('span', { class: 'mono sm', 'data-rbv': i }, '0.00')))),
    h('p', { class: 'lbl topgap12' }, 'Axes (' + gp.axes.length + ')'),
    h('div', { class: 'pd-grid' }, gp.axes.map((a, i) =>
      h('div', { class: 'pd-cell', 'data-ra': i }, h('span', { class: 'muted sm' }, 'A' + i), h('span', { class: 'mono sm', 'data-rav': i }, '0.00')))));
}

const f2 = (v) => (v < 0 ? '−' : ' ') + Math.abs(v).toFixed(2);
function setText(el, t) { if (el.textContent !== t) el.textContent = t; }
function bval(gp, i) { const b = gp.buttons[i]; return b ? (typeof b === 'object' ? b.value : Number(b)) : 0; }
function bpressed(gp, i) { const b = gp.buttons[i]; return !!b && (typeof b === 'object' ? b.pressed || b.value > 0.5 : b > 0.5); }

// Writes the gamepad's current values into the (already built) live view. Idempotent.
function paint(root, gp) {
  const std = gp.mapping === 'standard';
  if (std) {
    // Chromium on Windows reports Back + Start held together as the Xbox
    // button as well (button 16), though Windows itself doesn't: checked with
    // XInput on 2026-12-16. With 8 and 9 held, 16 is that phantom, so the
    // picture leaves it dark. The raw list still shows what the browser says.
    const phantomGuide = !gp.live && bpressed(gp, 8) && bpressed(gp, 9);
    for (const el of root.querySelectorAll('[data-b]')) {
      const i = Number(el.getAttribute('data-b'));
      el.classList.toggle('on', bpressed(gp, i) && !(i === 16 && phantomGuide));
    }
    for (const [key, ax, ay] of [['l', 0, 1], ['r', 2, 3]]) {
      const x = gp.axes[ax] || 0, y = gp.axes[ay] || 0;
      const dot = root.querySelector('[data-stick="' + key + '"]');
      if (dot) { dot.setAttribute('cx', (x * 38).toFixed(1)); dot.setAttribute('cy', (y * 38).toFixed(1)); }
      const t = root.querySelector('[data-sv="' + key + '"]');
      if (t) setText(t, 'x' + f2(x) + '  y' + f2(y));
    }
    for (const i of [6, 7]) {
      const v = bval(gp, i);
      const bar = root.querySelector('[data-t="' + i + '"]');
      if (bar) bar.setAttribute('width', String(Math.max(0, Math.min(1, v)) * 100));
      const t = root.querySelector('[data-tv="' + i + '"]');
      if (t) setText(t, v.toFixed(2));
    }
  }
  for (const el of root.querySelectorAll('[data-rb]')) {
    const i = Number(el.getAttribute('data-rb'));
    el.classList.toggle('on', bpressed(gp, i));
    const t = el.querySelector('[data-rbv]');
    if (t) setText(t, bval(gp, i).toFixed(2));
  }
  for (const el of root.querySelectorAll('[data-ra]')) {
    const i = Number(el.getAttribute('data-ra'));
    const v = gp.axes[i] || 0;
    el.classList.toggle('on', Math.abs(v) > 0.15);
    const t = el.querySelector('[data-rav]');
    if (t) setText(t, f2(v));
  }
}

// Shape of the view: when this changes the page is rebuilt (different controller, button count...).
const sigOf = (gp) => gp.index + '|' + gp.id + '|' + gp.mapping + '|' + gp.buttons.length + '|' + gp.axes.length;

function tick() {
  const root = document.getElementById('pad-live');
  if (!root || !shown() || root.hasAttribute('data-server')) { looping = false; return; }
  const gp = pads().find((g) => g.index === sel);
  if (gp) {
    if (root.getAttribute('data-sig') !== sigOf(gp)) { looping = false; emit(); return; }
    paint(root, gp);
  } else { looping = false; emit(); return; }
  requestAnimationFrame(tick);
}
function ensureLoop() {
  if (looping || document.hidden) return;
  looping = true;
  requestAnimationFrame(tick);
}

function wire() {
  if (wired) return;
  wired = true;
  window.addEventListener('gamepadconnected', (e) => { if (sel == null && !dev && e.gamepad) sel = e.gamepad.index; emit(); });
  window.addEventListener('gamepaddisconnected', (e) => { if (e.gamepad && sel === e.gamepad.index) { sel = null; msg = null; } emit(); });
  document.addEventListener('visibilitychange', () => { if (!document.hidden) { emit(); } });
}

export default function test({ route, chip }) {
  wire();
  const list = pads();
  const st = store.state;
  const mine = st ? visibleDevices(st).filter((d) => d.connected && (isPlayer(d) || d.kind === 'controller')) : [];
  // From a device's Test button, whichever half of a pair it was.
  if (route.arg !== argSeen) { argSeen = route.arg; if (route.arg) dev = route.arg; }
  const find = (a) => mine.find((d) => d.address === a || (!!d.pair_with && d.pair_with === a));
  if (!dev && sel == null && mine.length) dev = mine[0].address;
  const asked = dev && st ? st.devices.find((d) => d.address === dev) : null;
  let d = dev ? find(dev) : null;
  if (dev && !d && !asked) dev = null; // forgotten meanwhile
  // The browser's own view of it, if there's no doubt which gamepad it is.
  let gp = null;
  if (d) gp = list.find((g) => match(g, list)?.address === d.address) || null;
  else if (!dev) { gp = current(list); d = gp ? match(gp, list) : null; }
  if (gp) sel = gp.index;
  const fromServer = !!d && !gp;
  if (fromServer) { readLive(d.address); if (live?.address === d.address) gp = live.pad; } else reading = null;
  const where = d ? d.plays_on_name || d.held_by?.name || (LAN ? st.computers?.this?.name || 'the PC' : 'this PC') : '';

  const pick = (on, onclick, ...kids) => h('button', { type: 'button', class: 'chipbtn pd-pick', 'aria-pressed': on, onclick }, ...kids);
  const others = list.filter((g) => !match(g, list));
  const head = h('header', { class: 'panel c-tl phead2' },
    h('div', { class: 'phead' }, h('h1', { class: 'h1' }, 'Test'), chip(),
      h('span', { class: 'muted' }, 'Any connected controller, whichever PC it plays on.')),
    mine.length
      ? h('div', { class: 'wrap gap6', role: 'group', 'aria-label': 'Blueteeth’s controllers' }, mine.map((x) =>
        pick(!!d && x.address === d.address, () => { dev = x.address; msg = null; emit(); },
          h('span', { class: 'strong500 ell' }, devLabel(x)),
          x.plays_on_name || x.held_by ? h('span', { class: 'sm muted' }, 'plays on ' + (x.plays_on_name || x.held_by.name)) : null)))
      : null,
    others.length
      ? h('div', { class: 'wrap gap6', role: 'group', 'aria-label': 'Other controllers this browser sees' },
        h('span', { class: 'sm muted' }, LAN ? 'Connected to this phone or tablet:' : mine.length ? 'As this browser sees them:' : 'This browser sees:'),
        others.map((g) => pick(!dev && !!gp && g.index === gp.index, () => { dev = null; sel = g.index; msg = null; emit(); },
          h('span', { class: 'mono sm' }, '#' + g.index), h('span', { class: 'strong500 ell' }, g.id))))
      : null);

  let body;
  if (!d && !gp) {
    body = h('section', { class: 'panel c-br grow pd-main', 'aria-labelledby': 'pd-h' },
      h('h2', { id: 'pd-h', class: 'h2' }, asked ? devLabel(asked) + ' is asleep' : 'No controller connected'),
      h('p', { class: 'muted' }, asked ? 'Wake it, and it appears here.' : 'Wake a controller that is paired with Blueteeth, or press any button on one connected to this ' + (LAN ? 'phone or tablet' : 'PC') + ' another way.'));
  } else {
    const std = !!gp && gp.mapping === 'standard';
    const rumbleOk = !fromServer && canRumble(gp);
    const idBusy = !!d && store.saved['identify:' + d.address]?.state === 'saving';
    body = h('section', { class: 'panel c-br grow pd-main', 'aria-labelledby': 'pd-h' },
      h('div', { class: 'between wrap' },
        h('h2', { id: 'pd-h', class: 'h2' }, d ? h('a', { class: 'link nomar', href: '#/devices/' + d.address }, devLabel(d)) : gp.id),
        h('span', { class: 'sm muted' }, fromServer ? 'As ' + where + ' reads it' : 'As this browser and games see it · index ' + gp.index)),
      d ? connection(st, d) : null,
      gp ? h('div', { id: 'pad-live', class: 'pd-live', 'data-sig': sigOf(gp), 'data-server': fromServer ? '' : null },
        h('div', { class: 'cols' },
          std ? h('div', { class: 'colc pd-left' },
            diagram(),
            h('div', { class: 'pd-sticks' }, stickView('l', 'Left'), stickView('r', 'Right')),
            h('div', { class: 'pd-trigs' }, trigBar(6, 'Left trigger'), trigBar(7, 'Right trigger')))
            : h('div', { class: 'colc' }, notice('This controller does not use the standard mapping, so there is no picture of it. The raw list shows every button and axis as the browser reports them.', 'info')),
          h('div', { class: 'colc' }, raw(gp))))
        : h('p', { class: 'nomar', role: 'status' }, (live?.address === d.address && live.error) || 'Reading its buttons…'),
      fromServer ? h('div', { class: 'actions' },
        h('button', { type: 'button', class: 'act', disabled: !d.identify || idBusy, title: d.identify ? null : 'Blueteeth can’t rumble this device', onclick: () => deviceAction(d.address, 'identify') }, 'Rumble'))
        : h('div', { class: 'actions' },
        h('span', { class: 'lbl nomar' }, 'Rumble'),
        h('button', { type: 'button', class: 'act', disabled: !rumbleOk, onclick: () => rumble('weak') }, 'Weak, short'),
        h('button', { type: 'button', class: 'act', disabled: !rumbleOk, onclick: () => rumble('strong') }, 'Strong, short'),
        h('button', { type: 'button', class: 'act', disabled: !rumbleOk, onclick: () => rumble('both') }, 'Both, 1 s'),
        !rumbleOk ? h('span', { class: 'sm muted', role: 'status' }, "This controller doesn't report rumble to the browser")
          : msg ? h('span', { class: 'sm bad', role: 'status' }, msg) : null));
  }

  const main = h('main', { class: 'main', 'data-view': '' }, head, body); // the browser's own controllers: works offline
  if (gp) { paint(main, gp); if (!fromServer) ensureLoop(); }
  return main;
}
