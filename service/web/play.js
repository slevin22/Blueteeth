// The page a guest plays on: a controller, or a touchpad and keyboard, on a phone (docs/phone-controller.md; service:
// src/web/guests.rs). It knows nothing of the window: a guest has a key that can press buttons and leave, no more.
//
// What is held goes out as soon as it changes, one message at a time: the next takes in all that happened while the
// last one was on its way. Without a change one goes now and then, since the service lets go of everything when it
// hears nothing for a second.
const DEMO = location.search === '?demo';
const QUIET = 250;       // ms between messages while nothing changes
const GIVE_UP = 2000;     // ms before a message is taken for lost
const AGAIN = 400;       // ms before trying again when one is lost
const STEPS = 12;        // of keys, and of the mouse, in one message
const STEP_MS = 5;
const SAVED = 'blueteeth-guest';
const B = { Up: 1, Down: 2, Left: 4, Right: 8, Start: 16, Back: 32, LS: 64, RS: 128, LB: 256, RB: 512, Guide: 1024, A: 4096, B: 8192, X: 16384, Y: 32768 };

const app = document.getElementById('app');
const state = {
  me: null,              // {key, keyboard, choose, name}
  places: [],            // [{id, name}]: where it can play, if it may choose
  at: null,              // the one it plays on
  typesOn: null,         // the name of the PC it types on
  mode: 'pad',
  player: null,
  lost: false,
  more: false,           // the function keys are shown
};

// ---------- small tools ----------
function h(tag, props, ...kids) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(props || {})) {
    if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
    else if (k === 'grow') el.style.flexGrow = v;
    else if (v != null && v !== false) el.setAttribute(k, v === true ? '' : v);
  }
  el.append(...kids.flat().filter((x) => x != null && x !== false));
  return el;
}
const post = async (what, body) => {
  // A connection that died without a word would hold up what's pressed next.
  const gone = new AbortController(), timer = setTimeout(() => gone.abort(), what === 'input' ? GIVE_UP : 15000);
  try { return await ask(what, body, gone.signal); } finally { clearTimeout(timer); }
};
const ask = async (what, body, signal) => {
  const r = await fetch('/api/v1/guest/' + what, { signal, method: 'POST', cache: 'no-store', credentials: 'omit', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
  const said = await r.json().catch(() => ({}));
  if (!r.ok) throw Object.assign(new Error(said.error || 'The PC answered with an error (' + r.status + ')'), { status: r.status });
  return said;
};
const remember = (me) => { try { if (me) sessionStorage.setItem(SAVED, JSON.stringify(me)); else sessionStorage.removeItem(SAVED); } catch (e) { /* private mode: a reload then needs a new scan */ } };

// ---------- what is held ----------
const held = new Map();  // pointer -> what it holds: a button's name, 'dpad:<bits>'
const sticks = { l: [0, 0], r: [0, 0] };
let tapped = new Set();  // pressed since the last message: one let go of meanwhile is still told
let changed = false;
let keySteps = [];       // [modifiers, [6 keys]], in order
let mouseSteps = [];     // [buttons, x, y, wheel], in order
let wake = null;         // ends the wait before the next message

const touch = () => { changed = true; wake?.(); };
const names = () => new Set([...held.values(), ...tapped]);
function pad() {
  let buttons = 0;
  const now = names();
  for (const n of now) buttons |= n.startsWith('dpad:') ? Number(n.slice(5)) : B[n] || 0;
  const axis = (v) => Math.max(-32768, Math.min(32767, Math.round(v * 32767)));
  return { buttons, triggers: [now.has('LT') ? 255 : 0, now.has('RT') ? 255 : 0], sticks: [...sticks.l, ...sticks.r].map(axis) };
}

async function pump() {
  const me = state.me;
  while (state.me === me) {
    if (!changed) await new Promise((done) => { wake = done; setTimeout(done, QUIET); });
    wake = null;
    if (state.me !== me) return;
    const body = { key: me.key };
    if (state.mode === 'pad') body.pad = pad();
    const sentKeys = keySteps.slice(0, STEPS), sentMouse = mouseSteps.slice(0, STEPS), sentTaps = tapped;
    if (sentKeys.length) body.keys = sentKeys;
    if (sentMouse.length) body.mouse = sentMouse;
    keySteps = keySteps.slice(STEPS); mouseSteps = mouseSteps.slice(STEPS);
    tapped = new Set();
    // What was only tapped is let go of in the next message.
    changed = keySteps.length > 0 || mouseSteps.length > 0 || sentTaps.size > 0;
    const sent = performance.now();
    try {
      const said = DEMO ? { rumble: [0, 0], player: 2 } : await post('input', body);
      if (state.me !== me) return;
      rumble(said.rumble);
      // It had let go of everything meanwhile: what is held still is pressed again.
      if (said.let_go && state.mode === 'keys') { keySteps.push(keysNow()); mouseSteps.push([mouseHeld, 0, 0, 0]); changed = true; }
      if (state.lost || said.player !== state.player) { state.lost = false; state.player = said.player; head(); }
      // The PC takes one step every 4 ms: a word at once has to wait its turn.
      const due = (sentKeys.length + sentMouse.length) * STEP_MS - (performance.now() - sent);
      if (due > 0) await new Promise((done) => setTimeout(done, due));
    } catch (e) {
      if (state.me !== me) return;
      if (e.status === 403) { end(e.message); return; }
      const lost = e.status === 409 ? e.message : true; // the PC's own reason, or no answer
      if (state.lost !== lost) { state.lost = lost; head(); }
      // How things are now: what was pressed meanwhile is old by the time it arrives.
      keySteps = [keysNow()]; mouseSteps = [[mouseHeld, 0, 0, 0]];
      changed = true;
      await new Promise((done) => setTimeout(done, AGAIN));
    }
  }
}

// Phones have one motor, on or off; iPhones don't let a page use it.
let shaking = false;
function rumble([strong, weak]) {
  const on = Math.max(strong, weak) > 30;
  if (!navigator.vibrate || (!on && !shaking)) return;
  shaking = on;
  navigator.vibrate(on ? 400 : 0);
}

// ---------- the controller ----------
const button = (name, label = name, cls = '') => h('div', { 'data-b': name, class: cls, role: 'button', 'aria-label': name }, label);
function paintPad() {
  const now = new Set(held.values());
  for (const el of app.querySelectorAll('[data-b]')) el.classList.toggle('on', now.has(el.dataset.b));
  const dirs = [...now].filter((n) => n.startsWith('dpad:')).reduce((a, n) => a | Number(n.slice(5)), 0);
  for (const el of app.querySelectorAll('.dpad i')) el.classList.toggle('on', !!(dirs & Number(el.dataset.d)));
}
function press(pointer, name) {
  if (held.get(pointer) === name) return;
  if (name) { held.set(pointer, name); tapped.add(name); } else held.delete(pointer);
  touch(); paintPad();
}
// Fingers slide from one button to the next without lifting.
function buttonsUnder(area) {
  const at = (e) => document.elementFromPoint(e.clientX, e.clientY)?.closest('[data-b]')?.dataset.b || null;
  const mine = new Set();
  area.addEventListener('pointerdown', (e) => { const b = at(e); if (!b) return; mine.add(e.pointerId); press(e.pointerId, b); });
  area.addEventListener('pointermove', (e) => { if (mine.has(e.pointerId)) press(e.pointerId, at(e)); });
  for (const t of ['pointerup', 'pointercancel']) area.addEventListener(t, (e) => { if (mine.delete(e.pointerId)) press(e.pointerId, null); });
}
function dpad() {
  const el = h('div', { class: 'dpad', role: 'group', 'aria-label': 'D-pad' }, [['u', 1, '▲'], ['d', 2, '▼'], ['l', 4, '◀'], ['r', 8, '▶']].map(([c, bit, t]) => h('i', { class: 'd-' + c, 'data-d': bit }, t)));
  const dir = (e) => {
    const r = el.getBoundingClientRect();
    const x = (e.clientX - r.left) / r.width - 0.5, y = (e.clientY - r.top) / r.height - 0.5;
    if (Math.hypot(x, y) < 0.1) return null;
    const part = Math.round(Math.atan2(-y, x) / (Math.PI / 4) + 8) % 8; // 0 right, then anticlockwise
    return 'dpad:' + [8, 9, 1, 5, 4, 6, 2, 10][part];
  };
  track(el, { down: (e) => press(e.pointerId, dir(e)), move: (e) => press(e.pointerId, dir(e)), up: (e) => press(e.pointerId, null) });
  return el;
}
function stick(side) {
  const knob = h('div', { class: 'knob' });
  const el = h('div', { class: 'stick', role: 'group', 'aria-label': side === 'l' ? 'Left stick' : 'Right stick' }, knob);
  let from = null;
  const set = (x, y) => { sticks[side] = [x, -y]; knob.style.transform = 'translate(' + x * 64 + '%,' + y * 64 + '%)'; touch(); };
  track(el, {
    one: true,
    // The centre is where the finger lands, so nobody has to look.
    down: (e) => { from = [e.clientX, e.clientY]; el.classList.add('held'); },
    move: (e) => {
      const reach = el.getBoundingClientRect().width * 0.36;
      const x = (e.clientX - from[0]) / reach, y = (e.clientY - from[1]) / reach, far = Math.max(1, Math.hypot(x, y));
      set(x / far, y / far);
    },
    up: () => { el.classList.remove('held'); set(0, 0); },
  });
  return el;
}
// Follows fingers that land on `el`, also outside it; `one`: only the first.
function track(el, { down, move, up, one }) {
  const mine = new Set();
  el.addEventListener('pointerdown', (e) => {
    if (one && mine.size) return;
    mine.add(e.pointerId);
    el.setPointerCapture(e.pointerId);
    down(e);
  });
  el.addEventListener('pointermove', (e) => { if (mine.has(e.pointerId)) move(e); });
  for (const t of ['pointerup', 'pointercancel']) el.addEventListener(t, (e) => { if (mine.delete(e.pointerId)) up(e); });
}
function controller() {
  const row = h('div', { class: 'row' }, [['LT'], ['LB'], ['LS', 'L3'], ['Back', 'View'], ['Guide', 'Home'], ['Start', 'Menu'], ['RS', 'R3'], ['RB'], ['RT']].map(([n, l]) => button(n, l)));
  const face = h('div', { class: 'abxy' }, ['Y', 'X', 'B', 'A'].map((n) => button(n, n, 'b-' + n.toLowerCase())));
  buttonsUnder(row); buttonsUnder(face);
  const areas = { ls: stick('l'), dp: dpad(), rs: stick('r'), abxy: face };
  for (const [name, el] of Object.entries(areas)) el.style.gridArea = name;
  return h('div', { class: 'play pad' }, row, Object.values(areas));
}

// ---------- touchpad and keyboard ----------
// Typing is the phone's own keyboard's; the page has the keys it lacks. A virtual keyboard sends keys, not letters, so
// text is turned into the keys a US keyboard has it on: a PC set to another layout types what it has there.
const ROWS = [
  [['Esc', 0x29], ['Tab', 0x2B], ['Del', 0x4C], ['Home', 0x4A], ['End', 0x4D], ['PgUp', 0x4B], ['PgDn', 0x4E], ['Fn', 'more']],
  [['Ctrl', 0xE0], ['Shift', 0xE1], ['Super', 0xE3], ['Alt', 0xE2], ['←', 0x50], ['↓', 0x51], ['↑', 0x52], ['→', 0x4F]],
];
const F = (a, b) => Array.from({ length: b - a + 1 }, (_, i) => ['F' + (a + i), 0x3A + a + i - 1]);
const MORE = [[...F(1, 6), ['Ins', 0x49], ['PrtSc', 0x46]], [...F(7, 12), ['Caps', 0x39], ['Menu', 0x65]]];
const LAST = [['⌫', 0x2A], ['Space', 0x2C], ['Enter', 0x28], ['AltGr', 0xE6]];
const SPOKEN = { '⌫': 'Backspace', '←': 'Left', '↓': 'Down', '↑': 'Up', '→': 'Right', Fn: 'More keys' };
const TYPED = new Map([[' ', [0x2C, false]], ['\n', [0x28, false]], ['\t', [0x2B, false]]]); // text -> [usage, with Shift]
[['abcdefghijklmnopqrstuvwxyz', 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 0x04], ['1234567890', '!@#$%^&*()', 0x1E], ['-=[]\\', '_+{}|', 0x2D], [";'`,./", ':"~<>?', 0x33]].forEach(([plain, shifted, first]) => {
  [...plain].forEach((c, i) => TYPED.set(c, [first + i, false]));
  [...shifted].forEach((c, i) => TYPED.set(c, [first + i, true]));
});
// Phones write these for the plain ones.
for (const [c, as] of [['‘', "'"], ['’', "'"], ['“', '"'], ['”', '"'], ['–', '-'], ['—', '-'], ['\u00a0', ' ']]) TYPED.set(c, TYPED.get(as));
// Keys of a keyboard paired with the phone that write nothing.
const NAMED = { Tab: 0x2B, Escape: 0x29, ArrowLeft: 0x50, ArrowRight: 0x4F, ArrowUp: 0x52, ArrowDown: 0x51, Home: 0x4A, End: 0x4D, PageUp: 0x4B, PageDown: 0x4E, Delete: 0x4C };

const keysHeld = new Map(); // pointer -> usage
const latched = new Set();  // modifiers tapped, for the next key
let used = new Set();       // pointers on a modifier while another key was pressed: then it isn't latched
const isModifier = (u) => u >= 0xE0;
function keysNow() {
  const all = [...keysHeld.values(), ...latched];
  const modifiers = all.filter(isModifier).reduce((a, u) => a | (1 << (u - 0xE0)), 0);
  const keys = [...new Set(all.filter((u) => !isModifier(u)))].slice(0, 6);
  return [modifiers, [...keys, 0, 0, 0, 0, 0, 0].slice(0, 6)];
}
const sendKeys = () => { keySteps.push(keysNow()); touch(); paintKeys(); };
function paintKeys() {
  const now = new Set(keysHeld.values());
  for (const el of app.querySelectorAll('[data-k]')) {
    const u = Number(el.dataset.k);
    el.classList.toggle('on', now.has(u));
    el.classList.toggle('latched', latched.has(u) && !now.has(u));
    if (isModifier(u)) el.setAttribute('aria-pressed', String(latched.has(u)));
  }
}
function keyDown(pointer, usage) {
  keysHeld.set(pointer, usage);
  if (!isModifier(usage)) for (const [p, u] of keysHeld) if (isModifier(u)) used.add(p);
  sendKeys();
}
function keyUp(pointer) {
  const usage = keysHeld.get(pointer);
  if (usage == null) return;
  keysHeld.delete(pointer);
  if (isModifier(usage)) {
    // A tap keeps it for the next key; a second tap lets go. Alone it also counts as pressed, as Super opens the menu.
    if (!used.delete(pointer)) { if (!latched.delete(usage)) latched.add(usage); }
  } else latched.clear();
  sendKeys();
}
// A key pressed and let go of at once, with the modifiers waiting for it.
function tapKey(usage, shift) {
  const [waiting] = keysNow();
  // Ctrl+C is meant, also if the phone wrote a capital.
  const modifiers = waiting | (shift && !(waiting & ~0x22) ? 0x02 : 0);
  latched.clear();
  for (const [p, u] of keysHeld) if (isModifier(u)) used.add(p);
  keySteps.push([modifiers, [usage, 0, 0, 0, 0, 0]], keysNow());
  touch(); paintKeys();
}

// The phone's keyboard writes here; what changed is what was typed. That holds for swiping, suggestions and
// corrections too, which change whole words. It starts with a mark, so that deleting is seen when it's empty.
const MARK = '\u200b';
const writing = h('textarea', { class: 'writing', rows: 1, 'aria-label': 'Typing on the PC', autocapitalize: 'off', autocomplete: 'off', autocorrect: 'off', spellcheck: 'false', enterkeyhint: 'enter' });
let wrote = MARK;
const clearWriting = () => { writing.value = wrote = MARK; };
writing.addEventListener('input', (e) => {
  const was = [...wrote], now = [...writing.value];
  let same = 0;
  while (same < was.length && same < now.length && was[same] === now[same]) same++;
  for (let i = same; i < was.length; i++) tapKey(0x2A);
  const lost = [];
  for (const c of now.slice(same)) { const key = TYPED.get(c); if (key) tapKey(...key); else if (c !== MARK) lost.push(c); }
  if (lost.length) tell('“' + lost.join('') + '” can’t be typed from here.');
  wrote = writing.value;
  if (!wrote.startsWith(MARK) || (!e.isComposing && (wrote.length > 200 || /\s$/.test(wrote)))) clearWriting();
});
writing.addEventListener('keydown', (e) => { const u = NAMED[e.key]; if (u && !e.isComposing) { e.preventDefault(); tapKey(u); } });
writing.addEventListener('focus', () => { clearWriting(); typing(true); });
writing.addEventListener('blur', () => typing(false));
function typing(on) { const b = app.querySelector('[data-write]'); if (b) b.setAttribute('aria-pressed', String(on)); }
function tell(text) {
  const el = app.querySelector('.tell');
  if (!el) return;
  el.textContent = text;
  clearTimeout(tell.timer);
  tell.timer = setTimeout(() => { el.textContent = ''; }, 4000);
}

function keyboard() {
  const key = ([label, usage]) => (usage === 'more'
    ? h('div', { 'data-more': '', role: 'button', 'aria-label': SPOKEN[label], 'aria-pressed': String(state.more) }, label)
    : h('div', { 'data-k': usage, role: 'button', 'aria-label': SPOKEN[label] || label }, label));
  const row = (keys, ...rest) => h('div', { class: 'krow' }, keys.map(key), rest);
  let open = false;
  const write = h('button', { type: 'button', class: 'write', 'data-write': '', 'aria-pressed': 'false',
    onpointerdown: () => { open = document.activeElement === writing; },
    onclick: () => { if (open) writing.blur(); else writing.focus({ preventScroll: true }); } }, '⌨ Type');
  const el = h('div', { class: 'keys', role: 'group', 'aria-label': 'Keys' }, h('p', { class: 'tell', role: 'status' }),
    state.more ? MORE.map((r) => row(r)) : null, ROWS.map((r) => row(r)), row(LAST, write));
  el.addEventListener('pointerdown', (e) => {
    if (e.target.closest('[data-more]')) { state.more = !state.more; el.replaceWith(keyboard()); paintKeys(); return; }
    const it = e.target.closest('[data-k]');
    if (!it) return;
    it.setPointerCapture(e.pointerId);
    keyDown(e.pointerId, Number(it.dataset.k));
  });
  for (const t of ['pointerup', 'pointercancel']) el.addEventListener(t, (e) => keyUp(e.pointerId));
  return el;
}

const SPEED = 1.6, TAP_MS = 250, TAP_PX = 10, WHEEL_PX = 24;
let mouseHeld = 0;
function mouse(x, y, wheel) {
  const last = mouseSteps.at(-1);
  if (last && last[0] === mouseHeld && Math.abs(last[1] + x) < 30000 && Math.abs(last[2] + y) < 30000 && Math.abs(last[3] + wheel) < 120) { last[1] += x; last[2] += y; last[3] += wheel; } else mouseSteps.push([mouseHeld, x, y, wheel]);
  touch();
}
function click(bit) { if (mouseHeld & bit) return; mouseHeld |= bit; mouseSteps.push([mouseHeld, 0, 0, 0]); mouseHeld &= ~bit; mouseSteps.push([mouseHeld, 0, 0, 0]); touch(); }
// One finger moves, two scroll; a tap is a click, with two fingers a right click.
function touchpad() {
  const el = h('div', { class: 'touch', role: 'img', 'aria-label': 'Touchpad' }, 'Move with one finger, scroll with two. Tap to click, with two fingers to right-click.');
  const on = new Map();
  let began = 0, most = 0, far = 0, rest = [0, 0], wheel = 0;
  const up = (e) => {
    on.delete(e.pointerId);
    if (on.size) return;
    el.classList.remove('held');
    if (e.type === 'pointerup' && performance.now() - began < TAP_MS && far < TAP_PX) click(most > 1 ? 2 : 1);
  };
  track(el, {
    down: (e) => { if (!on.size) { began = performance.now(); most = 0; far = 0; rest = [0, 0]; wheel = 0; } on.set(e.pointerId, [e.clientX, e.clientY]); most = Math.max(most, on.size); el.classList.add('held'); },
    move: (e) => {
      const from = on.get(e.pointerId), dx = e.clientX - from[0], dy = e.clientY - from[1];
      on.set(e.pointerId, [e.clientX, e.clientY]);
      far += Math.hypot(dx, dy);
      if (far < TAP_PX && performance.now() - began < TAP_MS) return;
      if (most > 1) {
        wheel += dy / on.size;
        const steps = Math.trunc(wheel / WHEEL_PX);
        if (steps) { wheel -= steps * WHEEL_PX; mouse(0, 0, steps); }
        return;
      }
      rest = [rest[0] + dx * SPEED, rest[1] + dy * SPEED];
      const x = Math.trunc(rest[0]), y = Math.trunc(rest[1]);
      if (x || y) { rest = [rest[0] - x, rest[1] - y]; mouse(x, y, 0); }
    },
    up,
  });
  return el;
}
function mouseButtons() {
  const one = (label, bit) => {
    const el = h('div', { 'data-m': bit, role: 'button', 'aria-label': label + ' mouse button' }, label);
    const set = (on) => { mouseHeld = on ? mouseHeld | bit : mouseHeld & ~bit; mouseSteps.push([mouseHeld, 0, 0, 0]); el.classList.toggle('on', on); touch(); };
    track(el, { one: true, down: () => set(true), move: () => {}, up: () => set(false) });
    return el;
  };
  return h('div', { class: 'krow' }, one('Left', 1), one('Middle', 4), one('Right', 2));
}
function desk() {
  const el = h('div', { class: 'play desk' }, writing, touchpad(), mouseButtons(), keyboard());
  // A touch here mustn't take the phone's keyboard away, except on the button for it.
  el.addEventListener('touchstart', (e) => { if (!e.target.closest('button')) e.preventDefault(); }, { passive: false });
  el.addEventListener('mousedown', (e) => { if (!e.target.closest('button')) e.preventDefault(); });
  return el;
}
// What the phone's keyboard leaves of the screen.
function fit() {
  const v = window.visualViewport;
  if (!v) return;
  app.style.height = v.height + 'px';
  app.style.transform = v.offsetTop ? 'translateY(' + v.offsetTop + 'px)' : '';
  app.classList.toggle('tight', v.height < 300);
}

// ---------- the page ----------
function letGo() {
  held.clear(); tapped = new Set(); sticks.l = [0, 0]; sticks.r = [0, 0];
  keysHeld.clear(); latched.clear(); used = new Set(); mouseHeld = 0;
  keySteps = state.me?.keyboard ? [keysNow()] : []; mouseSteps = state.me?.keyboard ? [[0, 0, 0, 0]] : [];
  touch();
}
function head() { app.querySelector('.who')?.replaceWith(who()); }
function who() {
  return h('span', { class: 'who' + (state.lost ? ' lost' : ''), role: 'status' }, state.lost ? (state.lost === true ? 'Connecting again…' : state.lost) : state.me.name + (state.mode === 'pad' ? (state.player ? ', player ' + state.player : '') : state.typesOn && state.places.length > 1 ? ', typing on ' + state.typesOn : ''));
}

// Where the controller plays, for a guest who may choose. An open list isn't drawn again under the finger.
const PLACES_MS = 5000;
function where() {
  if (state.places.length < 2) return h('span', { class: 'where', hidden: true });
  return h('select', { class: 'where', 'aria-label': 'Play on', onchange: (e) => { const to = e.target.value; e.target.blur(); playOn(to); } },
    state.at ? null : h('option', { value: '', selected: true }, 'Play on…'),
    state.places.map((p) => h('option', { value: p.id, selected: p.id === state.at }, p.name)));
}
function drawWhere() { const el = app.querySelector('.where'); if (el && el !== document.activeElement) el.replaceWith(where()); }
async function askPlaces(place) {
  if (DEMO) return { places: [{ id: 'this', name: 'GAMING-PC' }, { id: 'desk', name: 'DESK-PC' }, { id: 'node:1', name: 'Switch' }], at: place || state.at || 'this', types_on: (place || state.at) === 'desk' ? 'DESK-PC' : 'GAMING-PC' };
  return post('place', place ? { key: state.me.key, place } : { key: state.me.key });
}
async function playOn(place) {
  const me = state.me;
  letGo();
  try { const said = await askPlaces(place); if (state.me !== me) return; state.at = said.at; state.typesOn = said.types_on; head(); } catch (e) {
    if (state.me !== me) return;
    state.lost = e.status ? e.message : true; head(); // until the next answer
  }
  drawWhere();
}
async function followPlaces() {
  const me = state.me;
  while (me.choose && state.me === me) {
    try {
      const said = await askPlaces();
      if (state.me !== me) return;
      if (JSON.stringify([said.places, said.at, said.types_on]) !== JSON.stringify([state.places, state.at, state.typesOn])) { state.places = said.places; state.at = said.at; state.typesOn = said.types_on; drawWhere(); head(); }
    } catch (e) { /* not connected yet, or the connection is gone: input says so */ }
    await new Promise((done) => setTimeout(done, state.places.length ? PLACES_MS : 1000));
  }
}
function top() {
  const mode = (id, label) => h('button', { type: 'button', 'aria-pressed': String(state.mode === id), onclick: () => { if (state.mode === id) return; letGo(); leavePad(); state.mode = id; draw(); } }, label);
  return h('div', { class: 'top' },
    who(), where(),
    state.me.keyboard ? [mode('pad', 'Controller'), mode('keys', 'Keyboard')] : null,
    document.documentElement.requestFullscreen ? h('button', { type: 'button', 'aria-label': 'Full screen', onclick: full }, '⛶') : null,
    h('button', { type: 'button', onclick: () => { if (!DEMO) post('leave', { key: state.me.key }).catch(() => {}); end('You’ve left the game.'); } }, 'Leave'));
}
// The controller is let go of with its last message before the keyboard takes over.
function leavePad() { if (state.mode === 'pad' && !DEMO) post('input', { key: state.me.key, pad: pad() }).catch(() => {}); }
function full() {
  if (document.fullscreenElement) document.exitFullscreen(); else document.documentElement.requestFullscreen({ navigationUI: 'hide' }).catch(() => {});
}
function draw() { app.replaceChildren(top(), state.mode === 'pad' ? controller() : desk()); }
function end(why) {
  state.me = null; remember(null); navigator.vibrate?.(0);
  app.replaceChildren(h('p', { class: 'say', role: 'status' }, why));
}
let awake = null;
async function stayAwake() {
  try { awake = await navigator.wakeLock?.request('screen'); } catch (e) { awake = null; /* not allowed now: the screen may dim */ }
}
function begin(me) {
  state.me = me; remember(me);
  state.places = []; state.at = null; state.typesOn = null;
  letGo(); draw(); stayAwake(); pump(); followPlaces();
}

function joinForm(code) {
  const say = h('p', { class: 'lost', role: 'alert' });
  const name = h('input', { name: 'name', maxlength: 24, autocomplete: 'nickname', placeholder: 'Guest' });
  const go = h('button', { type: 'submit', class: 'go' }, 'Play');
  app.replaceChildren(h('form', { onsubmit: async (e) => {
    e.preventDefault(); go.disabled = true; say.textContent = '';
    try {
      const said = DEMO ? { key: '', keyboard: true, choose: true } : await post('join', { code, name: name.value });
      begin({ ...said, name: name.value.trim() || 'Guest' });
    } catch (x) { say.textContent = x.status ? x.message : 'The PC doesn’t answer. Is the phone on the same network?'; go.disabled = false; }
  } }, h('h1', null, 'Play with your phone'), h('p', { class: 'muted' }, 'Your phone becomes a controller. It reacts a little later than a real one.'), h('label', null, 'Your name', name), go, say));
}

document.addEventListener('visibilitychange', () => { if (!state.me) return; letGo(); if (!document.hidden) { paintPad(); paintKeys(); stayAwake(); } });
addEventListener('contextmenu', (e) => { if (state.me) e.preventDefault(); });
for (const t of ['resize', 'scroll']) window.visualViewport?.addEventListener(t, fit);
fit();

const code = location.hash.slice(1);
if (code) history.replaceState(null, '', location.pathname + location.search); // not kept in the history
let saved = null;
try { saved = JSON.parse(sessionStorage.getItem(SAVED)); } catch (e) { saved = null; }
if (code || DEMO) joinForm(code);
else if (saved?.key) begin(saved);
else end('Scan the code that the PC shows under Play, Phone controller.');
