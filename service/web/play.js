// The page a guest plays on: a controller on a phone, or a TV's remote (docs/phone-controller.md; service:
// src/web/guests.rs). It knows nothing of the window: a guest has a key that can press buttons and leave, no more.
//
// What is held goes out as soon as it changes, one message at a time: the next takes in all that happened while the
// last one was on its way. Without a change one goes now and then, since the service lets go of everything when it
// hears nothing for a second.
const DEMO = location.search.startsWith('?demo');
const QUIET = 250;       // ms between messages while nothing changes
const RESTING = 2000;    // the same of a remote with nothing held
const GIVE_UP = 2000;     // ms before a message is taken for lost
const AGAIN = 400;       // ms before trying again when one is lost
const SAVED = 'blueteeth-guest';
const B = { Up: 1, Down: 2, Left: 4, Right: 8, Start: 16, Back: 32, LS: 64, RS: 128, LB: 256, RB: 512, Guide: 1024, A: 4096, B: 8192, X: 16384, Y: 32768 };

const app = document.getElementById('app');
const state = {
  me: null,              // {key, choose, name, remote}
  tv: null,              // of a remote: {tv: its name, ready, buttons}
  places: [],            // [{id, name}]: where it can play, if it may choose
  at: null,              // the one it plays on
  player: null,
  lost: false,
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
    if (!changed) await new Promise((done) => { wake = done; setTimeout(done, me.remote && !held.size ? RESTING : QUIET); });
    wake = null;
    if (state.me !== me) return;
    const body = me.remote ? { key: me.key, remote: [...names()] } : { key: me.key, pad: pad() };
    // What was only tapped is let go of in the next message.
    changed = tapped.size > 0;
    tapped = new Set();
    try {
      const said = DEMO ? (me.remote ? demoTv() : { rumble: [0, 0], player: 2 }) : await post('input', body);
      if (state.me !== me) return;
      if (me.remote) { heardTv(said); continue; }
      rumble(said.rumble);
      if (state.lost || said.player !== state.player) { state.lost = false; state.player = said.player; head(); }
    } catch (e) {
      if (state.me !== me) return;
      if (e.status === 403) { end(me.remote ? 'This remote has ended. Open it again in Blueteeth, or scan a new code.' : e.message); return; }
      const lost = e.status === 409 ? e.message : true; // the PC's own reason, or no answer
      if (state.lost !== lost) { state.lost = lost; head(); }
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

// ---------- the remote ----------
const ICONS = {
  Up: 'M6 15l6-6 6 6', Down: 'M6 9l6 6 6-6', Left: 'M15 6l-6 6 6 6', Right: 'M9 6l6 6-6 6',
  Back: 'M9 7l-5 5 5 5M4 12h11a5 5 0 0 1 0 10h-2', Home: 'M4 11l8-7 8 7v9h-5v-6H9v6H4z', Menu: 'M4 7h16M4 12h16M4 17h16', Search: 'M10.5 4a6.5 6.5 0 1 0 0 13 6.5 6.5 0 0 0 0-13zM15.5 15.5L21 21',
  PlayPause: 'M4 5v14l9-7zM16 5v14M20 5v14', Rewind: 'M12 6l-8 6 8 6zM21 6l-8 6 8 6z', Forward: 'M3 6l8 6-8 6zM12 6l8 6-8 6z', Power: 'M12 3v9M6.5 6.5a8 8 0 1 0 11 0',
  Mute: 'M4 9v6h4l5 4V5L8 9zM17 9.5l5 5M22 9.5l-5 5', VolumeUp: 'M12 5v14M5 12h14', VolumeDown: 'M5 12h14', ChannelUp: 'M6 15l6-6 6 6', ChannelDown: 'M6 9l6 6 6-6',
};
const SAID = { PlayPause: 'Play or pause', VolumeUp: 'Volume up', VolumeDown: 'Volume down', ChannelUp: 'Channel up', ChannelDown: 'Channel down', Forward: 'Fast forward', Power: 'TV on or off' };
function drawing(name) {
  const ns = 'http://www.w3.org/2000/svg', svg = document.createElementNS(ns, 'svg'), path = document.createElementNS(ns, 'path');
  svg.setAttribute('viewBox', '0 0 24 24'); svg.setAttribute('aria-hidden', 'true'); path.setAttribute('d', ICONS[name]);
  svg.append(path);
  return svg;
}
// A finger holds the button it landed on until it lifts: sliding off one mustn't press the next, as Select.
function remoteKey(name, cls = '') {
  const el = h('div', { 'data-b': name, class: cls, role: 'button', tabindex: 0, 'aria-label': SAID[name] || name }, name === 'Select' ? 'OK' : drawing(name));
  const up = (e) => press(e.pointerId, null), key = (e) => e.key === 'Enter' || e.key === ' ';
  el.addEventListener('pointerdown', (e) => { el.setPointerCapture(e.pointerId); press(e.pointerId, name); navigator.vibrate?.(12); });
  for (const t of ['pointerup', 'pointercancel']) el.addEventListener(t, up);
  el.addEventListener('keydown', (e) => { if (key(e) && !e.repeat) { e.preventDefault(); press('key' + name, name); } });
  for (const t of ['keyup', 'blur']) el.addEventListener(t, (e) => { if (t === 'blur' || key(e)) press('key' + name, null); });
  return el;
}
// Only what does something on this TV.
function remote() {
  const has = (n) => state.tv?.buttons.includes(n);
  const row = (cls, list) => { const keys = list.filter(has).map((n) => remoteKey(n)); return keys.length ? h('div', { class: cls }, keys) : null; };
  const rocker = (label, up, down) => (has(up) ? h('div', { class: 'rocker' }, remoteKey(down), h('span', { 'aria-hidden': 'true' }, label), remoteKey(up)) : null);
  const sides = [rocker('Volume', 'VolumeUp', 'VolumeDown'), rocker('Channel', 'ChannelUp', 'ChannelDown')].filter(Boolean);
  return h('div', { class: 'play remote' },
    row('keys', ['Power', 'Search', 'Menu', 'Mute']),
    h('div', { class: 'ring' }, ['Up', 'Left', 'Select', 'Right', 'Down'].filter(has).map((n) => remoteKey(n, 'r-' + n.toLowerCase()))),
    h('div', { class: 'low' }, row('keys', ['Back', 'Home']), row('keys', ['Rewind', 'PlayPause', 'Forward']), sides.length ? h('div', { class: 'rockers' }, sides) : null));
}
function heardTv(said) {
  const was = state.tv, other = JSON.stringify(was?.buttons) !== JSON.stringify(said.buttons);
  state.tv = said;
  if (other && !held.size) draw(); else if (state.lost || was?.tv !== said.tv || was?.ready !== said.ready) { state.lost = false; head(); }
  state.lost = false;
}
const demoTv = () => ({ tv: state.at === 'b' ? 'Bedroom TV' : 'Living room TV', ready: true, buttons: Object.keys(ICONS).concat('Select').filter((n) => state.at !== 'b' || !/Channel|Search/.test(n)) });

// ---------- the page ----------
function letGo() {
  held.clear(); tapped = new Set(); sticks.l = [0, 0]; sticks.r = [0, 0];
  touch();
}
function head() { app.querySelector('.who')?.replaceWith(who()); }
function who() {
  if (state.me.remote && !state.lost && state.tv?.ready && state.places.length > 1) return h('span', { class: 'who', hidden: true }); // the list beside it names it
  if (state.me.remote && !state.lost) return h('span', { class: 'who' + (state.tv && !state.tv.ready ? ' lost' : ''), role: 'status' }, !state.tv ? 'Connecting…' : state.tv.tv + (state.tv.ready ? '' : ' can’t be reached now'));
  return h('span', { class: 'who' + (state.lost ? ' lost' : ''), role: 'status' }, state.lost ? (state.lost === true ? 'Connecting again…' : state.lost) : state.me.name + (state.player ? ', player ' + state.player : ''));
}

// Where the controller plays, for a guest who may choose. An open list isn't drawn again under the finger.
const PLACES_MS = 5000;
function where() {
  if (state.places.length < 2) return h('span', { class: 'where', hidden: true });
  return h('select', { class: 'where', 'aria-label': state.me.remote ? 'Which TV' : 'Play on', onchange: (e) => { const to = e.target.value; e.target.blur(); playOn(to); } },
    state.at ? null : h('option', { value: '', selected: true }, 'Play on…'),
    state.places.map((p) => h('option', { value: p.id, selected: p.id === state.at }, p.name)));
}
function drawWhere() { const el = app.querySelector('.where'); if (el && el !== document.activeElement) el.replaceWith(where()); head(); }
async function askPlaces(place) {
  if (DEMO && state.me.remote) return { places: [{ id: 'a', name: 'Living room TV' }, { id: 'b', name: 'Bedroom TV' }], at: place || state.at || 'a' };
  if (DEMO) return { places: [{ id: 'this', name: 'GAMING-PC' }, { id: 'desk', name: 'DESK-PC' }, { id: 'node:1', name: 'Switch' }], at: place || state.at || 'this' };
  return post('place', place ? { key: state.me.key, place } : { key: state.me.key });
}
async function playOn(place) {
  const me = state.me;
  letGo();
  try { const said = await askPlaces(place); if (state.me !== me) return; state.at = said.at; } catch (e) {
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
      if (JSON.stringify([said.places, said.at]) !== JSON.stringify([state.places, state.at])) { state.places = said.places; state.at = said.at; drawWhere(); }
    } catch (e) { /* not connected yet, or the connection is gone: input says so */ }
    await new Promise((done) => setTimeout(done, state.places.length ? PLACES_MS : 1000));
  }
}
function top() {
  return h('div', { class: 'top' },
    who(), where(),
    document.documentElement.requestFullscreen ? h('button', { type: 'button', 'aria-label': 'Full screen', onclick: full }, '⛶') : null,
    h('button', { type: 'button', onclick: () => { if (!DEMO) post('leave', { key: state.me.key }).catch(() => {}); end(state.me.remote ? 'The remote is closed.' : 'You’ve left the game.'); } }, state.me.remote ? 'Close' : 'Leave'));
}
function full() {
  if (document.fullscreenElement) document.exitFullscreen(); else document.documentElement.requestFullscreen({ navigationUI: 'hide' }).catch(() => {});
}
function draw() { app.replaceChildren(top(), state.me.remote ? (state.tv ? remote() : h('p', { class: 'say', role: 'status' }, 'Connecting…')) : controller()); }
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
  state.places = []; state.at = null; state.tv = null;
  if (me.remote) document.title = 'TV remote';
  letGo(); draw(); if (!me.remote) stayAwake(); // a remote may sleep through the film
  pump(); followPlaces();
}

function joinForm(code) {
  const say = h('p', { class: 'lost', role: 'alert' });
  const name = h('input', { name: 'name', maxlength: 24, autocomplete: 'nickname', placeholder: 'Guest' });
  const go = h('button', { type: 'submit', class: 'go' }, 'Play');
  app.replaceChildren(h('form', { onsubmit: async (e) => {
    e.preventDefault(); go.disabled = true; say.textContent = '';
    try {
      const said = DEMO ? { key: '', choose: true } : await post('join', { code, name: name.value });
      begin({ ...said, name: name.value.trim() || 'Guest' });
    } catch (x) { say.textContent = x.status ? x.message : 'The PC doesn’t answer. Is the phone on the same network?'; go.disabled = false; }
  } }, h('h1', null, 'Play with your phone'), h('p', { class: 'muted' }, 'Your phone becomes a controller. It reacts a little later than a real one.'), h('label', null, 'Your name', name), go, say));
}

// A remote asks nothing first.
async function joinRemote(code) {
  app.replaceChildren(h('p', { class: 'say', role: 'status' }, 'Connecting…'));
  try { begin({ ...(DEMO ? { key: '', choose: true, remote: true } : await post('join', { code, name: '' })), name: '' }); } catch (x) {
    if (x.status) { end(x.message); return; }
    app.replaceChildren(h('p', { class: 'say', role: 'alert' }, 'The PC doesn’t answer. Is the phone on the same network?'), h('button', { type: 'button', class: 'go', onclick: () => joinRemote(code) }, 'Try again'));
  }
}

document.addEventListener('visibilitychange', () => { if (!state.me) return; letGo(); if (!document.hidden) { paintPad(); if (!state.me.remote) stayAwake(); } });
addEventListener('contextmenu', (e) => { if (state.me) e.preventDefault(); });

const code = location.hash.slice(1);
if (code) history.replaceState(null, '', location.pathname + location.search); // not kept in the history
let saved = null;
try { saved = JSON.parse(sessionStorage.getItem(SAVED)); } catch (e) { saved = null; }
if (code.startsWith('tv.') || location.search === '?demo=remote') joinRemote(code.slice(3));
else if (code || DEMO) joinForm(code);
else if (saved?.key) begin(saved);
else end('Scan the code that the PC shows under Devices, Pair, Phone.');
