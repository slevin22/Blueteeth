import { store, emit, LAN, readControls, deviceAction, role, lend } from '../api.js';
import { h, s, mark, choose, signalText, signalBar, num, batteryText, devLabel, visibleDevices, nodeBySerial, nodeName, nodeOf, isPlayer, weakLevel, errorLine, isConsole } from '../dom.js';
import { controller, familyOf, familyInfo, paintKnobs, paintTouch, motionView, paintMotion, keyboard, mouse, paintHeld } from '../testviews.js';
import { buttonName } from './quick.js';
import { checkup, measuring, sample } from './checkup.js';
import { halves } from './devices.js';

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

// What this gamepad claims to be, from its id: 'xbox360', the vendor and product of another ('054c:0ce6'), or null.
function presented(id) {
  const m = /vendor:\s*([0-9a-f]{4})[^]*?product:\s*([0-9a-f]{4})/i.exec(id || '');
  const ids = m ? (m[1] + ':' + m[2]).toLowerCase() : null;
  if (ids === '045e:028e' || (!ids && /xbox 360|xinput/i.test(id || ''))) return 'xbox360';
  return ids;
}
// What the PC sees for a Blueteeth device (service/devices/src/profile/mod.rs, build): most are an Xbox 360 controller to it,
// Xbox ones among them. The rest are told by their own ids; Joy-Con and Switch controllers are all a Pro Controller.
function devicePresented(d) {
  const p = d.settings?.presentation;
  const own = d.vendor_id == null || d.product_id == null ? null : [d.vendor_id, d.product_id].map((v) => v.toString(16).padStart(4, '0')).join(':');
  if (p === 'passthrough') return own;
  if (p === 'xbox360' || d.xbox360 === 'native') return 'xbox360';
  return /switch|joy-con/i.test((d.family || '') + ' ' + (d.name || '')) ? '057e:2009' : own;
}
// Whether it plays on the PC this browser is on.
function playsHere(d) {
  if (LAN || !d.connected || d.waiting) return false;
  return d.plays_on ? d.plays_on === store.state.computers?.this?.id : !!d.busid && !d.held_by;
}
// Gamepads told apart by what was pressed (tell): index -> {id, address}.
const told = new Map();
function toldOf(gp) {
  const t = told.get(gp.index);
  const d = t && t.id === gp.id ? store.state?.devices.find((x) => x.address === t.address) : null;
  return d && playsHere(d) ? d : null;
}
// The Blueteeth device a gamepad is: the one told apart, else the only one left of its type if it's the only gamepad
// left of it. Over the network these are the phone's own controllers.
function match(gp, list) {
  const type = presented(gp.id);
  if (LAN || !type || !store.state) return null;
  const known = toldOf(gp);
  if (known) return known;
  const taken = list.map(toldOf).filter(Boolean).map((d) => d.address);
  if (list.filter((g) => presented(g.id) === type && !toldOf(g)).length !== 1) return null;
  const c = visibleDevices(store.state).filter((d) => playsHere(d) && !taken.includes(d.address) && devicePresented(d) === type);
  return c.length === 1 ? c[0] : null;
}
// Two of one type look the same to a browser. While the server's reading of a device shows something pressed, the
// one gamepad of its type that shows the same is it: seen twice, on readings that differ or a moment apart.
let guess = null; // {address, index, at}
function tell(address, pad) {
  const d = store.state?.devices.find((x) => x.address === address);
  if (!d || !playsHere(d)) return;
  const type = devicePresented(d), list = pads();
  const held = (g) => ORDER.map((name, i) => (name && name !== 'Guide' && bpressed(g, i) ? name : '')).join(' ').trim();
  const its = held(pad);
  if (!its) return;
  const same = list.filter((g) => g.mapping === 'standard' && presented(g.id) === type && !toldOf(g) && held(g) === its);
  if (same.length !== 1) { guess = null; return; }
  const now = performance.now();
  if (guess?.address !== address || guess.index !== same[0].index) { guess = { address, index: same[0].index, at: now }; return; }
  if (now - guess.at < 40) return;
  guess = null;
  told.set(same[0].index, { id: same[0].id, address });
  emit(); // from now on as the browser sees it
}

// ---------- live, from the server it plays on ----------
// ms from one reading to the next, or as long as one takes: of a device here, of one on another server, and of one the
// browser shows itself, for what only the server knows (movement, touchpad) or in case there comes to be any.
const EVERY = { here: 16, away: 30, extra: 30, none: 1000 };
function pause(address) {
  if (!live.pad) return 1000;
  if (measuring(address)) return EVERY.here;
  const root = document.getElementById('pad-live');
  if (root && !root.hasAttribute('data-server')) return live.motion || live.touches?.length ? EVERY.extra : EVERY.none;
  const d = store.state?.devices.find((x) => x.address === address);
  return d && playsHere(d) ? EVERY.here : EVERY.away;
}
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
    const began = performance.now();
    const viewOf = (l) => (l.pad ? 'pad' + !!l.motion + !!l.right : l.error);
    const before = viewOf(live);
    let next;
    try {
      const r = await readControls(address);
      const keys = r.held ? { live: true, index: address, id: address, mapping: 'keys', buttons: [], axes: [], held: r.held, moved: r.moved } : null;
      next = { address, facts: r, pad: keys || (r.controls ? asPad(address, r.controls) : null), motion: r.motion || null, right: r.motion_right || null, touches: r.touches || null,
        error: keys || r.controls ? null : r.keys_hidden ? 'What is typed on it is shown to an admin only.' : r.controls_error ? 'Its buttons couldn’t be read: ' + r.controls_error
          : !r.last_input_s && r.last_input_s !== 0 ? 'Press a button on it.' : 'It is passed through unchanged, so Blueteeth doesn’t read its buttons. Open this page on the PC it plays on to test it.' };
    } catch (e) {
      next = { address, pad: null, facts: null, error: e && e.status === 404 ? 'It isn’t connected now. Wake it.' : 'Its buttons couldn’t be read: ' + (e && e.message ? e.message : e) };
    }
    if (reading !== me) return;
    live = next;
    if (live.facts) sample(address, live.facts.sticks);
    if (viewOf(live) !== before) emit(); // another view
    else if (live.pad) { const root = document.getElementById('pad-live'); if (root && root.getAttribute('data-sig') === sigOf(live.pad)) paint(root, live.pad); if (root) paintExtra(root); }
    if (live.pad && !live.pad.held && document.getElementById('pad-live')?.hasAttribute('data-server')) tell(address, live.pad);
    const wait = pause(address);
    await new Promise((done) => setTimeout(done, wait >= 1000 ? wait : Math.max(4, wait - (performance.now() - began))));
  }
  if (reading === me) reading = null;
}

// ---------- borrowed from another PC for the test ----------
// The service gives it back by itself once this page is silent about it (service: plays.rs), so closing the browser
// is enough; leaving the page or choosing another device does it at once.
const KEEP = 3000;       // ms between saying the page is open
let loan = null;         // {address, from, state: 'asking' | 'on' | 'over' | 'failed', msg, hash}
async function borrow(d, from) {
  const mine = loan = { address: d.address, from, state: 'asking', hash: location.hash };
  emit();
  try { await lend(d.address, 'borrow'); } catch (e) {
    if (loan === mine) { mine.state = 'failed'; mine.msg = e && e.message ? e.message : String(e); emit(); }
    return;
  }
  if (loan !== mine) { lend(d.address, 'give-back').catch(() => {}); return; } // left meanwhile
  mine.state = 'on';
  emit();
  while (loan === mine && mine.state === 'on') {
    await new Promise((done) => setTimeout(done, KEEP));
    if (loan !== mine || mine.state !== 'on') return;
    if (!shown()) continue; // hidden: it goes back unless the page is seen again soon
    try { await lend(d.address, 'borrow/keep'); } catch (e) {
      if (e && e.status === 404 && loan === mine) { mine.state = 'over'; emit(); }
    }
  }
}
function giveBack() {
  const it = loan;
  loan = null;
  if (it?.state === 'on') lend(it.address, 'give-back').catch(() => {});
}
// Where it plays, if that isn't this PC, and borrowing it.
function elsewhere(d, where) {
  const it = loan?.address === d.address || (d.pair_with && loan?.address === d.pair_with) ? loan : null;
  if (it?.state === 'on') {
    return h('div', { class: 'raisedbox between wrap gap12', role: 'status' },
      h('span', null, 'Borrowed from ' + it.from + ' for this test. It goes back when you leave, hide or close this page.'),
      h('button', { type: 'button', class: 'act', onclick: () => { giveBack(); emit(); } }, 'Give it back now'));
  }
  if (playsHere(d) || (LAN && !d.plays_on && !d.held_by)) return null;
  if (d.waiting) return h('p', { class: 'raisedbox nomar' }, 'It waits for ' + where + ', which is offline.');
  const can = !LAN && store.state.service?.role !== 'client';
  return h('div', { class: 'raisedbox between wrap gap12' },
    h('span', null, 'It plays on ' + where + ', so this shows what ' + (isConsole(d.plays_on) ? 'its server' : 'that PC') + ' reads, a little later.' + (can ? ' Borrow it to test it on this PC: ' + where + ' does without it until you leave this page.' : ''),
      it?.state === 'over' ? h('span', { class: 'block sm muted', role: 'status' }, 'It went back because this page was hidden, or because it was moved.') : null,
      it?.state === 'failed' ? errorLine('Couldn’t borrow it', it.msg, '') : null),
    can ? h('button', { type: 'button', class: 'act', disabled: it?.state === 'asking', onclick: () => borrow(d, where) }, it?.state === 'asking' ? 'Borrowing…' : 'Borrow for this test') : null);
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
    d.phone ? null : ['Node', (nodeName(st, node) || '—') + (link ? ', on ' + link : '')],
    cluster ? [d.phone ? 'Its server' : 'Node’s server', holder || st.computers.this.name + ' (this PC)'] : null,
    ['Connection', d.phone ? 'Phone’s browser' : d.transport === 'le' ? 'Bluetooth LE' : 'Classic Bluetooth'],
    cluster ? ['Plays on', d.plays_on_name ? (d.waiting ? 'Waiting for ' : '') + d.plays_on_name : d.held_by?.name || st.computers.this.name + ' (this PC)'] : null,
    d.phone ? null : ['Battery', batteryText(st, d)],
    ['Reports', num(d.reports_per_s, '/s', 0)],
  ].filter(Boolean);
  return h('div', { class: 'pd-conn', role: 'group', 'aria-label': 'How ' + devLabel(d) + ' is connected' },
    d.phone ? null : h('div', { class: 'pd-signal' },
      h('div', { class: 'between sm' }, h('span', { class: 'inl' }, mark(d.rssi == null ? 'asleep' : weak ? 'weak' : 'live'), 'Signal'),
        h('span', { class: 'mono' }, signalText(d.rssi, weakAt))),
      signalBar(d.rssi, weakAt)),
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
const stickText = (key, name) => h('div', { class: 'pd-trig' }, h('span', { class: 'sm' }, name), h('span', { class: 'mono sm', 'data-sv': key }, 'x  0.00   y  0.00'));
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
      h('div', { class: 'pd-cell', 'data-rb': i }, h('span', { class: 'muted sm ell' }, (names && names[i]) || 'Button ' + i), h('span', { class: 'mono sm', 'data-rbv': i })))),
    // The picture has the sticks' numbers already.
    names && gp.axes.length <= 4 ? null : h('p', { class: 'lbl topgap12' }, 'Axes (' + gp.axes.length + ')'),
    names && gp.axes.length <= 4 ? null : h('div', { class: 'pd-grid' }, gp.axes.map((a, i) =>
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
      if (t) setText(t, 'x ' + f2(x) + '   y ' + f2(y));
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
    // A number only for one that is pressed part of the way.
    const v = bval(gp, i);
    if (t) setText(t, v > 0 && v < 1 ? v.toFixed(2) : '');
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
function paintExtra(root) {
  const views = root.querySelectorAll('.pd-motion');
  if (views[0]) paintMotion(views[0], live?.motion);
  if (views[1]) paintMotion(views[1], live?.right);
  paintTouch(root, live?.touches);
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
  window.addEventListener('gamepaddisconnected', (e) => { if (e.gamepad) told.delete(e.gamepad.index); if (e.gamepad && sel === e.gamepad.index) { sel = null; msg = null; } emit(); });
  window.addEventListener('hashchange', () => { if (loan && location.hash !== loan.hash) giveBack(); });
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
        onPick: (v) => { giveBack(); if (v[0] === 'd') dev = v.slice(1); else if (v) { dev = null; sel = Number(v.slice(1)); } msg = null; emit(); } })) : null),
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
      d ? elsewhere(d, where) : null,
      d ? connection(st, d) : null,
      gp ? h('div', { id: 'pad-live', class: 'pd-live', 'data-sig': sigOf(gp), 'data-server': fromServer ? '' : null },
        keys ? keysView(gp, isMouse) : h('div', { class: 'cols' },
          h('div', { class: 'colc pd-left' },
            std ? [controller(family), h('p', { class: 'sm muted center nomar' }, family ? info.name : 'Blueteeth doesn’t know this controller, so this is a general picture.')]
              : h('p', { class: 'sm muted nomar' }, 'This controller has no standard layout, so there’s no picture. The list shows all its buttons and sticks.'),
            std ? h('div', { class: 'pd-trigs' }, stickText('l', info.side ? 'Stick' : 'Left stick'), info.side ? null : stickText('r', 'Right stick'), info.side ? null : [trigBar(6, info.names[6]), trigBar(7, info.names[7])]) : null,
            !motion ? null : live.right ? [motionView('left Joy-Con'), motionView('right Joy-Con'), h('p', { class: 'note' }, 'Games get the left Joy-Con’s.')] : motionView()),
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
          : msg ? h('span', { class: 'sm bad', role: 'status' }, msg) : null),
      d && gp && !keys && d.settings?.presentation !== 'passthrough' ? checkup(d, { one: !!info.side, all: halves(st, d, d.settings || {}).all }) : null);
  }

  const main = h('main', { class: 'main', 'data-view': '' }, head, body); // the browser's own controllers: works offline
  if (gp) { paint(main, gp); if (live?.address === d?.address) paintExtra(main); if (!fromServer) ensureLoop(); }
  return main;
}
