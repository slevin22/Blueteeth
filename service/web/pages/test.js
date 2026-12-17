import { store, emit, LAN } from '../api.js';
import { h, s, notice, devLabel, visibleDevices } from '../dom.js';

// Controller test: shows what the browser's Gamepad API sees, which is exactly what games see.
let sel = null;          // index of the selected gamepad
let argSeen = null;      // the #/test/<address> last acted on
let wantFor = null;      // the device a Devices page Test link asked for (#/test/<address>), until it's found or picked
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
// What Windows sees for a Blueteeth device, from its settings and family.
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
    const phantomGuide = bpressed(gp, 8) && bpressed(gp, 9);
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
  if (!root || document.hidden || !location.hash.startsWith('#/test')) { looping = false; return; }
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
  window.addEventListener('gamepadconnected', (e) => { if (sel == null && e.gamepad) sel = e.gamepad.index; emit(); });
  window.addEventListener('gamepaddisconnected', (e) => { if (e.gamepad && sel === e.gamepad.index) { sel = null; msg = null; } emit(); });
  document.addEventListener('visibilitychange', () => { if (!document.hidden) { emit(); } });
}

export default function test({ route, chip }) {
  wire();
  const list = pads();
  // From a device's Test button: pick its gamepad once the browser lists it and Blueteeth can tell which it is.
  if (route.arg !== argSeen) { argSeen = route.arg; wantFor = route.arg; }
  const want = wantFor && store.state ? store.state.devices.find((d) => d.address === wantFor) : null;
  if (want) {
    const g = list.find((x) => { const m = match(x, list); return m && (m.address === want.address || m.address === want.pair_with || m.pair_with === want.address); });
    if (g) { sel = g.index; wantFor = null; }
  }
  const gp = current(list);
  if (gp) sel = gp.index;
  const waitingFor = want && wantFor ? devLabel(want) : null;

  const head = h('header', { class: 'panel c-tl phead2' },
    h('div', { class: 'phead' }, h('h1', { class: 'h1' }, 'Test'), chip(),
      h('span', { class: 'muted' }, LAN
        ? 'This shows the controllers connected to this phone or tablet, not the ones on the computer. To see what games on the computer see, open Test in Blueteeth on the computer.'
        : 'What this browser sees is what games on this PC see.')),
    waitingFor ? h('p', { class: 'sm', role: 'status' }, 'Looking for ' + waitingFor + ': press a button on it. If several controllers of its kind are connected, pick it below.') : null,
    list.length
      ? h('div', { class: 'wrap gap6', role: 'group', 'aria-label': 'Controllers the browser can see' }, list.map((g) => {
        const m = match(g, list);
        return h('button', { type: 'button', class: 'chipbtn pd-pick', 'aria-pressed': gp && g.index === gp.index, onclick: () => { sel = g.index; wantFor = null; msg = null; emit(); } },
          h('span', { class: 'mono sm' }, '#' + g.index), h('span', { class: 'strong500 ell' }, g.id),
          h('span', { class: 'sm muted' }, g.mapping ? 'mapping ' + g.mapping : 'no mapping'),
          m ? h('span', { class: 'sm muted' }, '· probably ' + devLabel(m)) : null);
      }))
      : h('p', { class: 'strong' }, 'Press any button on a controller'));

  let body;
  if (!list.length) {
    body = h('section', { class: 'panel c-br grow pd-main', 'aria-labelledby': 'pd-h' },
      h('h2', { id: 'pd-h', class: 'h2' }, 'No controller seen yet'),
      h('p', { class: 'muted' }, LAN
        ? 'Browsers only list a controller after it has sent an input. Press any button on a controller connected to this phone or tablet.'
        : 'Browsers only list a controller after it has sent an input. Press any button on a controller that is connected to Blueteeth, and it will appear here.'),
      LAN ? null : h('p', { class: 'note' }, 'Blueteeth presents Bluetooth controllers to Windows as virtual USB controllers, so this is the same view a game gets.'));
  } else {
    const std = gp.mapping === 'standard';
    const m = match(gp, list);
    const rumbleOk = canRumble(gp);
    body = h('section', { class: 'panel c-br grow pd-main', 'aria-labelledby': 'pd-h' },
      h('div', { class: 'between wrap' },
        h('h2', { id: 'pd-h', class: 'h2' }, gp.id),
        h('span', { class: 'sm muted' }, 'Index ' + gp.index + ' · mapping ' + (gp.mapping || 'none') + (gp.connected ? '' : ' · disconnected'))),
      m ? h('p', { class: 'sm' }, 'Probably ', h('a', { class: 'link nomar', href: '#/devices/' + m.address }, devLabel(m)), ' (USB/IP bus id ' + m.busid + ').') : null,
      h('div', { id: 'pad-live', class: 'pd-live', 'data-sig': sigOf(gp) },
        h('div', { class: 'cols' },
          std ? h('div', { class: 'colc pd-left' },
            diagram(),
            h('div', { class: 'pd-sticks' }, stickView('l', 'Left'), stickView('r', 'Right')),
            h('div', { class: 'pd-trigs' }, trigBar(6, 'Left trigger'), trigBar(7, 'Right trigger')))
            : h('div', { class: 'colc' }, notice('This controller does not use the standard mapping, so there is no picture of it. The raw list shows every button and axis as the browser reports them.', 'info')),
          h('div', { class: 'colc' }, raw(gp)))),
      h('div', { class: 'actions' },
        h('span', { class: 'lbl nomar' }, 'Rumble'),
        h('button', { type: 'button', class: 'act', disabled: !rumbleOk, onclick: () => rumble('weak') }, 'Weak, short'),
        h('button', { type: 'button', class: 'act', disabled: !rumbleOk, onclick: () => rumble('strong') }, 'Strong, short'),
        h('button', { type: 'button', class: 'act', disabled: !rumbleOk, onclick: () => rumble('both') }, 'Both, 1 s'),
        !rumbleOk ? h('span', { class: 'sm muted', role: 'status' }, "This controller doesn't report rumble to the browser")
          : msg ? h('span', { class: 'sm bad', role: 'status' }, msg) : null));
  }

  const main = h('main', { class: 'main', 'data-view': '' }, head, body); // the browser's own controllers: works offline
  if (gp) { paint(main, gp); ensureLoop(); }
  return main;
}
