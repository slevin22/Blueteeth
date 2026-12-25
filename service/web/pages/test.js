import { store, emit, LAN, readControls, deviceAction, role } from '../api.js';
import { h, s, mark, choose, dbm, num, batteryText, devLabel, visibleDevices, nodeBySerial, nodeName, nodeOf, isPlayer, weakPct, weakLevel, errorLine } from '../dom.js';
import { controller, familyOf, familyInfo, paintKnobs, paintTouch, motionView, paintMotion, keyboard, mouse, paintHeld } from '../testviews.js';
import { buttonName } from './quick.js';

// Test. A controller this browser sees is shown as the browser's Gamepad API has it, which is exactly what games
// see. Any other of Blueteeth's devices, on whichever server it plays, is shown as that server reads it; movement
// (gyro) and touchpads always are, since browsers don't tell. Keyboards and mice are read only while this page is open.
let sel = null;          // index of the selected gamepad
let dev = null;          // address of the selected Blueteeth device; null: a gamepad by index
let argSeen = null;      // the #/test/<address> last acted on
let msg = null;          // last rumble result
let looping = false;
let wired = false;
const tried = new Map(); // address -> keys and buttons pressed since the page was opened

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
let reading = null;      // {address}: the loop reading now; another one, or null, ends it

// The service's reading in the shape a browser gives a standard gamepad.
function asPad(address, c) {
  const axis = (v) => Math.max(-1, Math.min(1, v / 32767));
  const buttons = ORDER.map((name) => { const on = !!name && c.buttons.includes(name); return { pressed: on, value: on ? 1 : 0 }; });
  for (const [i, v] of [[6, c.left_trigger], [7, c.right_trigger]]) buttons[i] = { pressed: v > 30, value: v / 255 };
  return { index: address, id: address, mapping: 'standard', live: true, buttons, axes: [axis(c.left_x), -axis(c.left_y), axis(c.right_x), -axis(c.right_y)] };
}
const shown = () => !document.hidden && location.hash.startsWith('#/test');
async function readLive(address) {
  if (reading?.address === address) return;
  const me = reading = { address };
  if (live?.address !== address) live = { address, pad: null, error: null, facts: null };
  while (reading === me && shown()) {
    const before = live.pad ? 'pad' + !!live.motion : live.error;
    let next;
    try {
      const r = await readControls(address);
      const keys = r.held ? { live: true, index: address, id: address, mapping: 'keys', buttons: [], axes: [], held: r.held, moved: r.moved } : null;
      next = { address, facts: r, pad: keys || (r.controls ? asPad(address, r.controls) : null), motion: r.motion || null, touches: r.touches || null,
        error: keys || r.controls ? null : r.keys_hidden ? 'What is typed on it is shown to an admin only.' : r.controls_error ? 'Its buttons couldn’t be read: ' + r.controls_error
          : !r.last_input_s && r.last_input_s !== 0 ? 'Press a button on it.' : 'It is passed through unchanged, so Blueteeth doesn’t read its buttons. Open this page on the PC it plays on to test it.' };
    } catch (e) {
      next = { address, pad: null, facts: null, error: e && e.status === 404 ? 'It isn’t connected now. Wake it.' : 'Its buttons couldn’t be read: ' + (e && e.message ? e.message : e) };
    }
    if (reading !== me) return;
    live = next;
    if ((live.pad ? 'pad' + !!live.motion : live.error) !== before) emit(); // another view
    else if (live.pad) { const root = document.getElementById('pad-live'); if (root && root.getAttribute('data-sig') === sigOf(live.pad)) paint(root, live.pad); if (root) paintExtra(root); }
    await new Promise((done) => setTimeout(done, live.pad ? EVERY : 1000));
  }
  if (reading === me) reading = null;
}

// ---------- how it's connected ----------
function connection(st, d) {
  const weakAt = weakLevel(store.settings);
  const weak = typeof d.rssi === 'number' && d.rssi <= weakAt;
  const node = nodeOf(d);
  const n = nodeBySerial(st, node);
  const cluster = !!st.computers?.cluster?.in_cluster;
  const holder = d.via?.server || d.held_by?.name || n?.held_by?.name || null;
  const link = n?.link === 'wifi' ? 'Wi-Fi' : n?.link === 'usb' ? 'USB' : null;
  const facts = [
    ['Node', (nodeName(st, node) || '—') + (link ? ', on ' + link : '')],
    cluster ? ['Node’s server', holder || st.computers.this.name + ' (this PC)'] : null,
    ['Connection', d.transport === 'le' ? 'Bluetooth LE' : 'Classic Bluetooth'],
    cluster ? ['Plays on', d.plays_on_name ? (d.waiting ? 'Waiting for ' : '') + d.plays_on_name : d.held_by?.name || st.computers.this.name + ' (this PC)'] : null,
    ['Battery', batteryText(st, d)],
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
    } else msg = 'This controller doesn’t report rumble to the browser';
  } catch (e) { msg = 'The rumble was refused: ' + (e && e.message ? e.message : e); }
  emit();
}
function canRumble(gp) {
  return !!(gp && ((gp.vibrationActuator && typeof gp.vibrationActuator.playEffect === 'function') ||
    (gp.hapticActuators && gp.hapticActuators[0] && typeof gp.hapticActuators[0].pulse === 'function')));
}

// ---------- the picture ----------
const stickText = (key, name) => h('div', { class: 'pd-trig' }, h('span', { class: 'sm' }, name), h('span', { class: 'mono sm', 'data-sv': key }, 'x 0.00  y 0.00'));
function trigBar(i, name) {
  return h('div', { class: 'pd-trig' },
    h('span', { class: 'sm' }, name),
    s('svg', { viewBox: '0 0 100 8', width: '100%', height: 8, preserveAspectRatio: 'none', 'aria-hidden': 'true' },
      s('rect', { class: 'pd-track', x: 0, y: 0, width: 100, height: 8, rx: 3 }),
      s('rect', { class: 'pd-fill', 'data-t': i, x: 0, y: 0, width: 0, height: 8, rx: 3 })),
    h('span', { class: 'mono sm', 'data-tv': i }, '0.00'));
}

const AXES = ['Left stick x', 'Left stick y', 'Right stick x', 'Right stick y'];
function raw(gp, names) {
  return h('div', { class: 'pd-raw' },
    h('p', { class: 'lbl' }, 'Buttons (' + gp.buttons.length + ')'),
    h('div', { class: 'pd-grid' }, gp.buttons.map((b, i) =>
      h('div', { class: 'pd-cell', 'data-rb': i }, h('span', { class: 'muted sm ell' }, (names && names[i]) || 'Button ' + i), h('span', { class: 'mono sm', 'data-rbv': i }, '0.00')))),
    h('p', { class: 'lbl topgap12' }, 'Axes (' + gp.axes.length + ')'),
    h('div', { class: 'pd-grid' }, gp.axes.map((a, i) =>
      h('div', { class: 'pd-cell', 'data-ra': i }, h('span', { class: 'muted sm ell' }, (names && AXES[i]) || 'Axis ' + i), h('span', { class: 'mono sm', 'data-rav': i }, '0.00')))));
}

const f2 = (v) => (v < 0 ? '−' : ' ') + Math.abs(v).toFixed(2);
function setText(el, t) { if (el.textContent !== t) el.textContent = t; }
function bval(gp, i) { const b = gp.buttons[i]; return b ? (typeof b === 'object' ? b.value : Number(b)) : 0; }
function bpressed(gp, i) { const b = gp.buttons[i]; return !!b && (typeof b === 'object' ? b.pressed || b.value > 0.5 : b > 0.5); }

// Writes the gamepad's current values into the (already built) live view. Idempotent.
function paint(root, gp) {
  if (gp.held) {
    if (!tried.has(gp.id)) tried.set(gp.id, new Set());
    const seen = tried.get(gp.id);
    for (const k of gp.held) seen.add(k);
    paintHeld(root, gp.held, seen, gp.moved);
    const now = root.querySelector('[data-now]');
    if (now) setText(now, gp.held.length ? gp.held.map((k) => buttonName(k, gp.moved)).join(' + ') : 'Nothing pressed');
    const count = root.querySelector('[data-count]');
    if (count) setText(count, seen.size + ' tried');
    return;
  }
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
      const t = root.querySelector('[data-sv="' + key + '"]');
      if (t) setText(t, 'x' + f2(x) + '  y' + f2(y));
    }
    paintKnobs(root, gp.axes);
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

// What only the server knows: movement, and fingers on a touchpad.
function paintExtra(root) { paintMotion(root, live?.motion); paintTouch(root, live?.touches); }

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

// Keys typed here would press this page's buttons too: the picture takes them while it has the focus.
function keysView(gp, isMouse) {
  const box = h('div', { class: 'pd-keys', id: 'pd-keys', tabindex: '0', role: 'group', 'aria-label': isMouse ? 'Mouse test' : 'Keyboard test. Shift and Escape together leave it.',
    onkeydown: (e) => { if (e.key === 'Escape' && e.shiftKey) { e.currentTarget.blur(); return; } e.preventDefault(); }, oncontextmenu: (e) => e.preventDefault() }, isMouse ? mouse() : keyboard());
  return [h('div', { class: 'between wrap' }, h('p', { class: 'strong nomar', 'data-now': '' }, ''), h('span', { class: 'inl' }, h('span', { class: 'sm muted', 'data-count': '' }, ''),
    h('button', { type: 'button', class: 'act', onclick: () => { tried.delete(gp.id); emit(); } }, 'Start over'))), box,
  h('p', { class: 'note' }, isMouse ? 'Buttons light up while pressed and stay marked once tried. The line shows how it moves, the arrow the wheel.'
    : 'Click the keyboard first, so what you type does nothing on this page; Shift+Esc leaves it. What you press is shown here only, and never kept or logged.')];
}

export default function test({ route, chip }) {
  wire();
  const list = pads();
  const st = store.state;
  const mine = st ? visibleDevices(st).filter((d) => d.connected && (isPlayer(d) || ['controller', 'keyboard', 'mouse'].includes(d.kind))) : [];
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
  if (d) readLive(d.address); else reading = null;
  if (fromServer && live?.address === d.address) gp = live.pad;
  const motion = !!d && live?.address === d.address && !!live.motion;
  const where = d ? d.plays_on_name || d.held_by?.name || (LAN ? st.computers?.this?.name || 'the PC' : 'this PC') : '';

  const others = list.filter((g) => !match(g, list));
  const say = (x) => devLabel(x) + (x.plays_on_name || x.held_by ? ', plays on ' + (x.plays_on_name || x.held_by.name) : '');
  const of = (kind) => mine.filter((x) => (x.kind === 'keyboard' || x.kind === 'mouse' ? x.kind : 'controller') === kind).map((x) => ['d' + x.address, say(x)]);
  const at = d && mine.some((x) => x.address === d.address) ? 'd' + d.address : gp ? 'g' + gp.index : '';
  const head = h('header', { class: 'panel c-tl phead2' },
    h('div', { class: 'phead wrap' }, h('h1', { class: 'h1' }, 'Test'), chip(),
      mine.length + others.length ? h('label', { class: 'inl push' }, h('span', { class: 'sm muted' }, 'Device'), choose({ label: 'Device to test', view: true, value: at,
        options: [...(at ? [] : [['', 'Choose a device']]), ['Controllers', of('controller')], ['Keyboards', of('keyboard')], ['Mice', of('mouse')],
          [LAN ? 'On this phone or tablet' : 'Others this browser sees', others.map((g) => ['g' + g.index, g.id])]],
        onPick: (v) => { if (v[0] === 'd') dev = v.slice(1); else if (v) { dev = null; sel = Number(v.slice(1)); } msg = null; emit(); } })) : null),
    h('p', { class: 'muted nomar' }, 'Any connected controller, keyboard or mouse, whichever PC it plays on.'));

  let body;
  if (!d && !gp) {
    body = h('section', { class: 'panel c-br grow pd-main', 'aria-labelledby': 'pd-h' },
      h('h2', { id: 'pd-h', class: 'h2' }, asked ? devLabel(asked) + ' is asleep' : 'No device connected'),
      h('p', { class: 'muted' }, asked ? 'Wake it, and it appears here.' : 'Wake a device that is paired with Blueteeth, or press any button on a controller connected to this ' + (LAN ? 'phone or tablet' : 'PC') + ' another way.'));
  } else {
    const std = !!gp && gp.mapping === 'standard';
    const keys = !!gp?.held;
    const family = keys ? null : familyOf(d, gp?.id);
    const info = familyInfo(family);
    const isMouse = d?.kind === 'mouse';
    const rumbleOk = !fromServer && canRumble(gp);
    const id = d ? store.saved['identify:' + d.address] : null;
    const idWhy = !d ? null : !d.identify ? 'Blueteeth can’t rumble this device' : role() === 'read_only' ? 'You’re signed in as read-only' : null;
    body = h('section', { class: 'panel c-br grow pd-main', 'aria-labelledby': 'pd-h' },
      h('div', { class: 'between wrap' },
        h('h2', { id: 'pd-h', class: 'h2' }, d ? h('a', { class: 'link nomar', href: '#/devices/' + d.address }, devLabel(d)) : gp.id),
        h('span', { class: 'sm muted' }, fromServer ? 'As ' + where + ' reads it' : 'As this browser and games see it · index ' + gp.index)),
      d ? connection(st, d) : null,
      gp ? h('div', { id: 'pad-live', class: 'pd-live', 'data-sig': sigOf(gp), 'data-server': fromServer ? '' : null },
        keys ? keysView(gp, isMouse) : h('div', { class: 'cols' },
          h('div', { class: 'colc pd-left' },
            std ? [controller(family), h('p', { class: 'sm muted center nomar' }, family ? info.name : 'Blueteeth doesn’t know this controller, so this is a general picture.')]
              : h('p', { class: 'sm muted nomar' }, 'This controller has no standard layout, so there’s no picture. The list shows all its buttons and sticks.'),
            std ? h('div', { class: 'pd-trigs' }, stickText('l', info.side ? 'Stick' : 'Left stick'), info.side ? null : stickText('r', 'Right stick'), info.side ? null : [trigBar(6, info.names[6]), trigBar(7, info.names[7])]) : null,
            motion ? motionView() : null),
          h('div', { class: 'colc' }, raw(gp, std ? info.names : null))))
        : h('p', { class: 'nomar', role: 'status' }, (live?.address === d.address && live.error) || 'Reading its buttons…'),
      keys ? null : fromServer ? h('div', { class: 'actions' },
        h('button', { type: 'button', class: 'act', disabled: !!idWhy || id?.state === 'saving', title: idWhy || 'Rumbles it for a moment and flashes its lights where it has them', onclick: () => deviceAction(d.address, 'identify') }, 'Identify'),
        idWhy ? h('span', { class: 'sm muted' }, idWhy + '.') : null,
        id?.state === 'error' ? errorLine('Couldn’t identify it', id.msg, 'Check that it’s awake, then try again.') : null)
        : h('div', { class: 'actions' },
        h('span', { class: 'lbl nomar' }, 'Rumble'),
        h('button', { type: 'button', class: 'act', disabled: !rumbleOk, onclick: () => rumble('weak') }, 'Weak, short'),
        h('button', { type: 'button', class: 'act', disabled: !rumbleOk, onclick: () => rumble('strong') }, 'Strong, short'),
        h('button', { type: 'button', class: 'act', disabled: !rumbleOk, onclick: () => rumble('both') }, 'Both, 1 s'),
        !rumbleOk ? h('span', { class: 'sm muted', role: 'status' }, 'This controller doesn’t report rumble to the browser')
          : msg ? h('span', { class: 'sm bad', role: 'status' }, msg) : null));
  }

  const main = h('main', { class: 'main', 'data-view': '' }, head, body); // the browser's own controllers: works offline
  if (gp) { paint(main, gp); if (live?.address === d?.address) paintExtra(main); if (!fromServer) ensureLoop(); }
  return main;
}
