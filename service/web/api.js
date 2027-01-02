// Data layer: talks to /api/v1 (or the demo backend), keeps the store, applies theme.
import { nodeOf } from './dom.js';

export const store = {
  state: null,
  settings: null,
  log: [],
  history: {},        // address -> [{t, v, node}]
  diagnose: {},       // address -> GET /devices/<address>/diagnose, or { error }
  saved: {},          // key -> {state, applies, msg, at}
  ui: { slot: 1, node: null, pairNode: null, pairOthers: true, pairPasskey: '', scanSkipped: null, scanError: null, pairError: null, restartAsk: null, identityAsk: null, signalDev: null, settingsSec: 'general', logFilter: 'all', logQuery: '', confirmForget: null, wifiForm: null, wifiShow: false, wifiForget: null, wifi: {}, wifiScan: {}, wifiPick: {}, update: {}, bluetooth: {}, flash: null, flashAs: {}, serialFlash: null, serialAs: {}, computer: null, joinCode: null, joinError: null, confirmComputer: null, lanCode: null, lanError: null, confirmLan: null, serialAsk: null, portErr: {} },
  demo: false,
  live: false,        // event stream connected
  offlineSince: null, // when the event stream dropped (null: up, or not started yet)
  down: null,         // the service didn't answer at start: { error, next (ms), busy }
  unauthorized: false,
  signIn: null,       // another device without a session: { busy, error } for the sign-in page
  loading: true,
  fatal: null,
};

const subs = new Set();
export function subscribe(fn) { subs.add(fn); return () => subs.delete(fn); }
let queued = false;
export function emit() {
  if (queued) return;
  queued = true;
  requestAnimationFrame(() => { queued = false; subs.forEach((f) => f()); });
}

// ---------- this PC or another device ----------
// This PC opens the window over http://127.0.0.1 with the window token; another device on the network opens it over
// https://<pc>:47801 and signs in with a code the PC shows, which gives it an HttpOnly session cookie (docs/lan-window.md).
// So over HTTPS the cookie is sent (credentials: 'same-origin') and there is no token; on 127.0.0.1 cookies are never
// sent ('omit').
export const LAN = location.protocol === 'https:';
const CREDENTIALS = LAN ? 'same-origin' : 'omit';
export const ONLY_HERE = 'Only on this PC';
// What this window may do (service: web/lan.rs role_allows). Over the network 'admin', 'operator' or 'read_only', by
// who signed in. On the PC itself null, everything, for its administrators; 'limited' for its other accounts.
export const role = () => store.state?.lan?.role || null;
export const isAdmin = () => !role() || role() === 'admin';
// Nothing here can be changed: on a client's own window, or signed in as read-only.
export const looksOnly = () => store.state?.service?.role === 'client' || role() === 'read_only';
export const isLimited = () => role() === 'limited';
export const ONLY_ADMIN = 'Only an admin can change this';
export const ASK_ADMIN = 'ask an administrator of this PC';

// ---------- the window token ----------
// The tray opens this page as /#t=<token> (then &r=<route>, such as /add). The token is never in a cookie (cookies
// ignore ports, so every server on 127.0.0.1 would get it) nor sent as part of an address: it moves to this
// window's sessionStorage and out of the address at once, and every API call sends it in X-Blueteeth-Token.
const TOKEN_KEY = 'blueteeth-token';
let heldToken = null;
function takeToken() {
  const m = location.hash.match(/^#t=([^&]*)(?:&r=(.*))?$/);
  if (!m) return;
  let t = m[1];
  try { t = decodeURIComponent(t); } catch (e) { /* keep as is */ }
  heldToken = t;
  try { sessionStorage.setItem(TOKEN_KEY, t); } catch (e) { /* storage may be blocked: held in memory */ }
  history.replaceState(null, '', location.pathname + location.search + (m[2] ? '#' + m[2] : ''));
}
takeToken();
function token() {
  try { return sessionStorage.getItem(TOKEN_KEY) || heldToken; } catch (e) { return heldToken; }
}
// "Open Blueteeth from the tray icon", Refresh (owner, 2026-12-17): the service gives this page the token (a POST
// from its own origin only), and the page reloads as if the tray had opened it. Resolves to 'opened' (reloading)
// or 'failed'.
export async function reopenFromTray() {
  if (await fetchToken() === null) return 'failed';
  location.reload();
  return 'opened';
}

// Asks the service for the token: whether it's another than this page had, or null if it gave none.
async function fetchToken() {
  try {
    const r = await fetch('/api/v1/reopen', { method: 'POST', cache: 'no-store' });
    const j = r.ok ? await r.json() : null;
    if (!j?.token) return null;
    const other = j.token !== token();
    heldToken = j.token;
    try { sessionStorage.setItem(TOKEN_KEY, j.token); } catch (e) { /* held in memory: reload would lose it */ }
    return other;
  } catch (e) {
    return null;
  }
}

// A page opened from a bookmark has no token, and one from before the service restarted an old one. With "Only open
// from the tray icon" off both still get an answer, but a limited one, whoever asks: with the token, an
// administrator's window has everything again.
const limitedByToken = async (st) => !LAN && st?.lan?.role === 'limited' && await fetchToken() === true;

function authHeaders(more) {
  const t = token();
  return t ? Object.assign({ 'X-Blueteeth-Token': t }, more) : more;
}

// One server-sent event frame ("event: x" and "data: ..." lines) to its handler.
function dispatch(frame, handlers) {
  let event = 'message';
  let data = [];
  // The service's word for "the state is as I last sent it".
  if (frame === ':same' && handlers.last !== null) { event = 'state'; data = [handlers.last]; }
  else for (const line of frame.split('\n')) {
    if (line.startsWith('event:')) event = line.slice(6).trim();
    else if (line.startsWith('data:')) data.push(line.slice(5).replace(/^ /, ''));
  }
  const f = handlers[event];
  if (!f || !data.length) return;
  const text = data.join('\n');
  if (event === 'state') handlers.last = text; // also one not taken (an edit was in flight): it's taken when it comes again
  // The state comes every second, mostly as it was: then it isn't parsed again.
  if (event === 'state' && text === handlers.shown) { if (handlers.same) handlers.same(); return; }
  try { if (f(JSON.parse(text)) !== false && event === 'state') handlers.shown = text; } catch (err) { /* ignore a bad frame */ }
}

// How long a request may take before the page gives up on it: one that never answers would otherwise hold
// back every live update (see applyState). Most are answered at once, or within the 15 s a server waits for
// another; these few work for longer.
const SLOW = [/\/upgrade/, /\/update$/, /\/flash$/, /^\/pairings\//, /^\/computers(\/|$)/, /\/wifi(\/|$)/, /^\/scan/, /^\/pair/, /\/adapters\//, /^\/settings\/reset$/, /^\/tvs\/pair$/];
const timeLimit = (method, path) => (method !== 'GET' && SLOW.some((p) => p.test(path)) ? 150000 : 25000);

class HttpError extends Error { constructor(status, msg) { super(msg || 'HTTP ' + status); this.status = status; } }

// Signing in works without the live connection: it ended with the session.
const SIGN_INS = ['/lan/sign-in', '/lan/password/sign-in'];

// On the network, a 401 lists the account sign-ins offered (docs/sign-in.md).
async function noteAccounts(r) {
  try { const j = await r.json(); if (Array.isArray(j?.accounts)) store.accounts = j.accounts; } catch (x) { /* not JSON */ }
}

const real = {
  async request(method, path, body) {
    // While the live connection is down, changes wait: the page can't show whether they took.
    if (method !== 'GET' && store.offlineSince && !store.live && !SIGN_INS.includes(path)) throw new HttpError(503, 'Not connected to the Blueteeth service. Try again when it’s back');
    const opt = { method, credentials: CREDENTIALS, cache: 'no-store', headers: authHeaders({ Accept: 'application/json' }) };
    if (body !== undefined) { opt.headers['Content-Type'] = 'application/json'; opt.body = JSON.stringify(body); }
    if (typeof AbortSignal !== 'undefined' && AbortSignal.timeout) opt.signal = AbortSignal.timeout(timeLimit(method, path));
    let r;
    try { r = await fetch('/api/v1' + path, opt); } catch (e) {
      if (e && e.name === 'TimeoutError') throw new HttpError(504, 'The Blueteeth service took too long to answer. Check that it’s running, then try again');
      throw e;
    }
    if (r.status === 401) {
      await noteAccounts(r);
      throw new HttpError(401, 'Unauthorized');
    }
    if (!r.ok) {
      let msg = 'The Blueteeth service couldn’t do that (error ' + r.status + '). Try again';
      try { const j = await r.json(); if (j && (j.error || j.message)) msg = String(j.error || j.message); } catch (e) { /* not JSON */ }
      throw new HttpError(r.status, msg);
    }
    const ct = r.headers.get('content-type') || '';
    if (r.status === 202 || r.status === 204) { const txt = await r.text(); if (!txt) return {}; try { return JSON.parse(txt); } catch (e) { return {}; } }
    if (!ct.includes('json')) throw new HttpError(502, 'Not the Blueteeth service');
    return r.json();
  },
  get(path) { return this.request('GET', path); },
  send(method, path, body) { return this.request(method, path, body); },
  // The live stream, read with fetch so it can send the token header (EventSource can't). Reconnects after
  // 1 s, doubling to 15 s while it keeps failing; stops for good on 401 (a new token is needed).
  events(onState, onLog, onStatus) {
    const handlers = { state: onState, log: onLog, same: sameState, shown: null, last: null };
    let asked = false; // on this connection, whether the token is why it's limited
    handlers.state = (st) => {
      if (asked || st?.lan?.role !== 'limited') return onState(st);
      asked = true;
      const c = ctrl;
      limitedByToken(st).then((again) => { if (again) c.abort(); }); // the reconnect sends the new token
      return false;
    };
    let stopped = false;
    let ctrl = null;
    let timer = null;
    let delay = 1000;
    let dog = null;
    let last = 0;
    // The service sends the state about every second. If a sleeping PC or a silent network drop leaves us
    // waiting, abort so the reconnect below runs. A hidden tab throttles timers, so check the time again.
    const watch = (c) => {
      clearTimeout(dog);
      dog = setTimeout(() => {
        if (stopped || c !== ctrl) return;
        if (Date.now() - last >= 10000) c.abort(); else watch(c);
      }, Math.max(1000, 10000 - (Date.now() - last)));
    };
    const connect = async () => {
      ctrl = new AbortController();
      const mine = ctrl;
      asked = false;
      last = Date.now();
      watch(mine); // covers the wait for the response headers too
      try {
        const r = await fetch('/api/v1/events', { credentials: CREDENTIALS, cache: 'no-store', headers: authHeaders({ Accept: 'text/event-stream' }), signal: ctrl.signal });
        // The new version has a new token: as Refresh would, once it's back from an upgrade.
        if (r.status === 401 && !LAN && upgradeRestarts() && await reopenFromTray() === 'opened') { stopped = true; clearTimeout(dog); return; }
        if (r.status === 401) { stopped = true; clearTimeout(dog); await noteAccounts(r); store.unauthorized = true; onStatus(false); return; }
        if (!r.ok || !r.body) throw new HttpError(r.status);
        onStatus(true);
        delay = 1000;
        const reader = r.body.getReader();
        const text = new TextDecoder();
        let buf = '';
        for (;;) {
          const { value, done } = await reader.read();
          if (done) break;
          last = Date.now();
          buf += text.decode(value, { stream: true });
          let end;
          while ((end = buf.indexOf('\n\n')) >= 0) {
            dispatch(buf.slice(0, end), handlers);
            buf = buf.slice(end + 2);
          }
          if (buf.length > 4 * 1024 * 1024) break; // not the Blueteeth service
        }
      } catch (e) { /* dropped, refused or stopped */ }
      clearTimeout(dog);
      if (stopped) return;
      onStatus(false);
      timer = setTimeout(connect, delay);
      delay = Math.min(delay * 2, 15000);
    };
    connect();
    return () => { stopped = true; clearTimeout(timer); clearTimeout(dog); if (ctrl) ctrl.abort(); };
  },
};

let backend = real;
let pending = 0;

// ---------- theme ----------
const mq = window.matchMedia ? window.matchMedia('(prefers-color-scheme: light)') : null;
let themePref = 'dark';
export function applyTheme(pref) {
  themePref = pref || 'dark';
  const light = themePref === 'light' || (themePref === 'system' && mq && mq.matches);
  document.documentElement.className = light ? 'light' : 'dark';
  try { localStorage.setItem('blueteeth-theme', themePref); } catch (e) { /* storage may be blocked */ }
}
if (mq) mq.addEventListener('change', () => { if (themePref === 'system') applyTheme('system'); });
// The older names: the same choice saved before the renames (docs/rename.md).
try { applyTheme(localStorage.getItem('blueteeth-theme') || localStorage.getItem('roambt-theme') || localStorage.getItem('roamba-theme') || 'dark'); } catch (e) { applyTheme('dark'); }

// ---------- loading ----------
// Whether it was taken (the live stream then knows what is shown).
function applyState(st) {
  if (pending > 0) return false; // don't let a poll overwrite an edit that is still in flight
  // Another version of the service: this page is the old one's.
  const had = store.state?.service?.version;
  if (had && st.service?.version && st.service.version !== had && !store.demo) { location.reload(); return false; }
  sentTo(st.service?.go);
  store.state = st;
  noteSignal(st);
  emit();
  return true;
}

// The tray brought this window to the front and says which page to show (service: Shared::send_window). It stays where
// it is while something is being typed.
let sentN = null;
function sentTo(to) {
  if (!to) return;
  const before = sentN;
  sentN = to.n;
  const a = document.activeElement;
  if (before === null || to.n <= before || a?.matches('textarea, input:not([type=checkbox], [type=radio], [type=range])')) return;
  location.hash = '#' + to.route;
}

// Each second's signal strength goes to the graphs' history; whether there was any.
function noteSignal(st) {
  const now = Date.now();
  let any = false;
  for (const d of st.devices || []) {
    if (typeof d.rssi === 'number') {
      const a = (store.history[d.address] ||= []);
      a.push({ t: now, v: d.rssi, node: nodeOf(d), live: true });
      if (a.length > 700) a.splice(0, a.length - 700);
      any = true;
    }
  }
  return any;
}

// The state came again unchanged: nothing to parse or take in, but the graphs move on, and the page is drawn
// for what goes by the clock (countdowns, "2 min ago", notes that fade).
function sameState() {
  if (pending > 0 || !store.state) return;
  noteSignal(store.state);
  emit();
}

let held = null; // log lines that come while the log is read again

function addLog(line) {
  if (held) { held.push(line); return; }
  if (!line || store.log.some((l) => l.seq === line.seq)) return;
  store.log.push(line);
  if (store.log.length > 500) store.log.splice(0, store.log.length - 500);
  emit();
}

// Another server's log, for the Log page: read through this one every few seconds while it's shown.
// store.serverLogs[id]: { lines, last, error, read }; a server that restarted numbers its lines from 1 again, so it's read afresh.
const logReads = new Set(); // servers being read now: a slow one isn't asked twice at once
export async function fetchServerLog(id) {
  if (logReads.has(id)) return;
  logReads.add(id);
  const had = store.serverLogs?.[id] || { lines: [], last: 0, error: null };
  const read = (after) => backend.get('/log?after=' + after + '&server=' + encodeURIComponent(id));
  let next;
  try {
    let r = await read(had.last), lines = had.lines;
    if (r.last < had.last) { r = await read(0); lines = []; }
    lines = lines.concat(r.lines || []).slice(-500);
    next = { lines, last: lines.length ? lines[lines.length - 1].seq : 0, error: null, read: true };
  } catch (e) {
    if (e.status === 401) store.unauthorized = true;
    next = { ...had, error: failed(e) };
  }
  logReads.delete(id);
  store.serverLogs = { ...store.serverLogs, [id]: next };
  emit();
}

// One server's saved log files as text, oldest day first, at most `most` bytes: the newest are kept.
// id '' is this PC. Throws what the service answers.
export async function savedLogs(id, most) {
  const q = id ? 'server=' + encodeURIComponent(id) : '';
  const days = (await backend.get('/logs' + (q && '?' + q))).days || [];
  let left = most;
  const out = [];
  for (const d of days.slice().reverse()) {
    if (left <= 0) { out.unshift('(older log files left out: ' + d.date + ' and before)\n'); break; }
    let from = Math.max(0, d.bytes - left);
    left -= d.bytes - from;
    let text = '-- ' + d.date + (from ? ' (its end)' : '') + ' --\n';
    while (from != null) {
      const part = await backend.get('/logs/' + d.date + '?from=' + from + (q && '&' + q));
      text += part.text;
      from = part.next;
    }
    out.unshift(text);
  }
  return out.join('\n');
}

// The live stream sends only new lines, and a restarted service numbers them from 1 again: after a lost connection
// the log is read afresh, so none are missing and none are taken for ones already here.
async function reloadLog() {
  if (held || !isAdmin()) return;
  held = [];
  let lines = null;
  try { lines = (await backend.get('/log?after=0')).lines; } catch (e) { /* the lines here stay */ }
  const since = held;
  held = null;
  if (Array.isArray(lines)) store.log = lines;
  since.forEach(addLog);
  emit();
}

async function useDemo() {
  const m = await import('./demo.js');
  backend = m.createBackend();
  store.demo = true;
  if (backend.seedHistory) Object.assign(store.history, backend.seedHistory());
}

// Made-up data only when asked for with ?demo, and never over the network (docs/lan-window.md): a service that
// doesn't answer shows as down, with Retry, and is asked again by itself.
export const DEMO = !LAN && new URLSearchParams(location.search).has('demo');
const RETRY_MS = [2000, 4000, 8000, 15000];
let retryTimer = null;
let retries = 0;

let streamed = false; // the live stream has been up once
function setOffline(up) {
  // The settings aren't in the live state: they may have changed meanwhile.
  if (up && store.offlineSince) { reloadLog(); refreshSettings(); }
  // The stream sends lines from when it opens: those written since the log was first read are read now.
  else if (up && !streamed && !store.demo) reloadLog();
  if (up) streamed = true;
  store.live = up;
  if (up) store.offlineSince = null;
  else if (!store.offlineSince) store.offlineSince = Date.now();
  emit();
}

export async function init() {
  clearTimeout(retryTimer);
  retryTimer = null;
  try {
    if (DEMO) await useDemo();
    else {
      try {
        store.state = await real.get('/state');
        if (await limitedByToken(store.state)) store.state = await real.get('/state');
      }
      catch (e) {
        if (e.status === 401) { store.unauthorized = true; if (LAN) store.signIn = {}; store.loading = false; emit(); return; }
        // Down, starting, or not the Blueteeth service: say so and try again shortly.
        const wait = RETRY_MS[Math.min(retries, RETRY_MS.length - 1)];
        retries++;
        store.down = { error: e.message || String(e), next: Date.now() + wait };
        store.loading = false;
        retryTimer = setTimeout(init, wait);
        emit();
        return;
      }
    }
    store.down = null;
    retries = 0;
    if (!store.state) store.state = await backend.get('/state');
    try { store.settings = await backend.get('/settings'); applyTheme(store.settings.general?.theme); } catch (e) { store.settings = null; }
    if (isAdmin()) try { const r = await backend.get('/log?after=0'); (r.lines || []).forEach((l) => addLog(l)); } catch (e) { /* log optional */ }
  } catch (e) {
    store.fatal = e.message || String(e);
    store.loading = false; emit(); return;
  }
  store.loading = false;
  backend.events(applyState, addLog, setOffline);
  emit();
}

// The Retry button on "Can't reach the Blueteeth service": ask now rather than at the next automatic try.
export function retryNow() {
  if (!store.down || store.down.busy) return;
  store.down.busy = true;
  emit();
  init();
}

// As a live update is: not over an edit still in flight, and with the version check and the graphs' history.
export async function refreshState() {
  try { applyState(await backend.get('/state')); } catch (e) { /* the next event will fix it */ }
}
let settingsEdits = 0; // goes up as an edit of the settings starts and ends
let settingsPending = 0;
export async function refreshSettings() {
  const seen = settingsEdits;
  try {
    const got = await backend.get('/settings');
    // Changed here meanwhile: what was read may be from before that, and the edit's own answer is newer.
    if (settingsPending || seen !== settingsEdits) return;
    store.settings = got;
    applyTheme(got.general?.theme);
    emit();
  } catch (e) { /* keep old */ }
}

function setSaved(key, v) {
  store.saved[key] = Object.assign({ at: Date.now() }, v);
  if (v.state === 'saved') setTimeout(emit, 8200);
  emit();
}

// The shape most changes share: marked as saving under store.saved[key], sent, the state read again, then how it
// went. -> the answer ({} for none), or null when it failed.
// applies: what a "saved" says ('now'), or worked out from the answer; false: nothing is said, the key is cleared.
// after: what to read again. what: kept with the "saved", for the page's own words.
async function act(key, method, path, body, { applies = 'now', after = refreshState, what } = {}) {
  setSaved(key, { state: 'saving' });
  try {
    const r = await backend.send(method, path, body);
    await after();
    if (applies === false) { store.saved[key] = undefined; emit(); }
    else setSaved(key, { state: 'saved', applies: typeof applies === 'function' ? applies(r) : applies, what });
    return r || {};
  } catch (e) {
    setSaved(key, { state: 'error', msg: failed(e) });
    return null;
  }
}

// ---------- edits ----------
const isObject = (v) => !!v && typeof v === 'object' && !Array.isArray(v);
// Takes back a refused edit: only what it changed, so another edit made meanwhile stays.
function restore(now, before, changed) {
  for (const [k, v] of Object.entries(changed)) {
    if (isObject(v) && isObject(before?.[k]) && isObject(now[k])) restore(now[k], before[k], v);
    else if (before && k in before) now[k] = before[k];
    else delete now[k];
  }
}

export async function patchDevice(address, partial) {
  const d = store.state.devices.find((x) => x.address === address);
  if (!d) return;
  const key = 'device:' + address;
  const before = { ...d.settings };
  // A gradient is kept beside the settings, which have its first colour (service: src/web/looks.rs).
  const { gradient, ...local } = partial;
  if (gradient) local.color = gradient.stops[0].color;
  const gradients = ((store.state.looks ||= {}).gradients ||= {});
  const had = gradients[address];
  if ('color' in local || gradient === null) { if (gradient) gradients[address] = gradient; else delete gradients[address]; }
  Object.assign(d.settings, local);
  // These have a choice per PC or button: the others stay.
  for (const k of ['player_on', 'buttons_on', 'tv_keys']) if (partial[k]) d.settings[k] = { ...before[k], ...partial[k] };
  pending++;
  setSaved(key, { state: 'saving' });
  try {
    const r = await backend.send('PATCH', '/devices/' + address, partial);
    const cur = store.state.devices.find((x) => x.address === address);
    // Only its settings: the answer leaves out what the state adds to a device, such as its name for the window. While
    // another edit is on its way, the answer doesn't have that one yet; the state read at the end has both.
    if (cur && r.device?.settings && pending === 1) cur.settings = r.device.settings;
    setSaved(key, { state: 'saved', applies: r.applies });
  } catch (e) {
    const cur = store.state.devices.find((x) => x.address === address);
    if (cur) restore(cur.settings, before, local);
    if (had) store.state.looks.gradients[address] = had; else if (gradient) delete store.state.looks.gradients[address];
    if (e.status === 401) store.unauthorized = true;
    setSaved(key, { state: 'error', msg: e.message });
  } finally {
    pending--;
    if (pending === 0) await refreshState(); // slot assignments change with player/joycon edits
    emit();
  }
}

function merge(dst, src) {
  for (const [k, v] of Object.entries(src)) {
    if (v && typeof v === 'object' && !Array.isArray(v)) merge((dst[k] ||= {}), v); else dst[k] = v;
  }
}

export async function patchSettings(partial, key = 'settings') {
  const before = JSON.parse(JSON.stringify(store.settings));
  merge(store.settings, partial);
  if (partial.general && partial.general.theme) applyTheme(partial.general.theme);
  pending++;
  settingsPending++;
  settingsEdits++;
  setSaved(key, { state: 'saving' });
  try {
    const r = await backend.send('PATCH', '/settings', partial);
    // While another edit is on its way, this answer doesn't have it yet; that one's answer has both.
    if (r.settings && settingsPending === 1) store.settings = r.settings;
    applyTheme(store.settings.general?.theme);
    setSaved(key, { state: 'saved', applies: r.applies });
  } catch (e) {
    restore(store.settings, before, partial);
    applyTheme(store.settings.general?.theme);
    if (e.status === 401) store.unauthorized = true;
    setSaved(key, { state: 'error', msg: e.message });
  } finally {
    pending--;
    settingsPending--;
    settingsEdits++;
    if (pending === 0 && partial.players) await refreshState();
    emit();
  }
}

// The window's files from a folder (service: src/web/window_files.rs): { on } makes the folder or turns it off, { open } opens it, { seen } takes the upgrade's note away.
export const windowFiles = (body) => act('settings', 'POST', '/window-files', body,
  { applies: 'on' in body ? 'now' : false, after: () => Promise.all([refreshSettings(), refreshState()]) });

// The sidebar's Progress link, in the default browser: this window may be Edge's own. Without the tray icon, as any link.
export async function openProgress(url) {
  try { await backend.send('POST', '/window-files', { open: 'progress' }); } catch (e) { window.open(url, '_blank', 'noopener,noreferrer'); }
}

// Actions that only exist when the matching feature flag is true.
export async function post(path, body, key) {
  setSaved(key || path, { state: 'saving' });
  try {
    const r = await backend.send('POST', path, body ?? {});
    setSaved(key || path, { state: 'saved', applies: 'now' });
    await refreshState();
    return r;
  } catch (e) {
    setSaved(key || path, { state: 'error', msg: e.message });
    return null;
  }
}

// ---------- signal history ----------
// A device's last ten minutes, by node, for the Signal page. Polled while the page is open rather than
// pushed with every state update, which would make each one much bigger.
// The service sends { device, window_s, now, nodes: [{ node, points: [[unix ms, dBm], …] }] }, by its own clock.
// It may not have every reading (the server that hears the device may not answer, or be too old to): the live ones
// seen here since its last one stay, so the graph never empties by being read again.
export function joinSignal(had, r, now) {
  const shift = typeof r.now === 'number' ? now - r.now : 0;
  const pts = [], last = {};
  for (const n of r.nodes || []) for (const [t, v] of n.points || []) {
    pts.push({ t: t + shift, v, node: n.node });
    last[n.node] = Math.max(last[n.node] ?? 0, t + shift);
  }
  for (const p of had) if (p.live && now - p.t <= 600000 && p.t > (last[p.node] ?? 0) + 1500) pts.push(p);
  return pts.sort((a, b) => a.t - b.t);
}

export async function fetchSignal(address) {
  try {
    const r = await backend.get('/signal?device=' + address);
    store.history[address] = joinSignal(store.history[address] || [], r, Date.now());
    emit();
    return true;
  } catch (e) {
    if (e.status === 401) { store.unauthorized = true; emit(); }
    return false;
  }
}

// The coverage map's spots (pages/coverage.js): one of the same name is replaced; removeSpot(null) removes all.
export const saveSpot = async (spot) => !!await act('coverage', 'POST', '/coverage', spot);
export const removeSpot = (id) => act('coverage', 'DELETE', '/coverage' + (id ? '/' + id : ''));

// What a node's radio heard and carried, each second after number `after`; it reports while this is asked for.
export const fetchRadio = (node, after) => backend.get('/radio?node=' + encodeURIComponent(node) + '&after=' + after);

// A capture of connections on one server (id '' is this PC): what's new after a step's number and a log line's, and
// starting one (seconds 0: stop). Both throw what the service answers.
const onServer = (id) => (id ? '&server=' + encodeURIComponent(id) : '');
export const readCapture = (id, after, log) => backend.get('/capture?after=' + after + '&log=' + log + onServer(id));

// The software nodes' own logs of a server (node-logs.js): which there are, and part of one from byte `from`.
export const nodeLogList = async (id) => (await backend.get('/logs/nodes?' + onServer(id).slice(1))).logs;
export const nodeLogPart = (id, key, from, old) => backend.get('/logs/nodes/' + key + '?from=' + from + (old ? '&old=1' : '') + onServer(id));
export const setCapture = (id, seconds) => backend.send('POST', '/capture' + onServer(id).replace('&', '?'), { seconds });

// A connected device's live facts and controls, from the server it plays on.
export const readControls = (address) => backend.get('/devices/' + address + '/diagnose');

// ---------- Diagnose ----------
// A device's live facts and controls, asked for again a quarter of a second after each answer while its panel
// is open on the Devices page (never two at once: a slow answer, from another server, would pile them up and
// hold back everything else); not while the tab is hidden; stopped when the panel closes or the page shows
// another device.
let diagTimer = null;
export async function fetchDiagnose(address) {
  try {
    store.diagnose[address] = await readControls(address);
  } catch (e) {
    if (e.status === 401) store.unauthorized = true;
    store.diagnose[address] = { error: e.status === 404 ? 'Not connected.' : failed(e) };
  }
  emit();
}
export function watchDiagnose(address) {
  stopDiagnose();
  store.ui.diagnose = address;
  const mine = {};
  watching = mine;
  const tick = async () => {
    if (watching !== mine) return;
    if (store.ui.diagnose !== address || !location.hash.startsWith('#/devices') || (location.hash.split('/')[2] && location.hash.split('/')[2] !== address)) { stopDiagnose(); emit(); return; }
    if (!document.hidden) await fetchDiagnose(address);
    if (watching === mine) diagTimer = setTimeout(tick, 250);
  };
  tick();
  emit();
}
let watching = null;
export function stopDiagnose() {
  watching = null;
  if (diagTimer) clearTimeout(diagTimer);
  diagTimer = null;
  store.ui.diagnose = null;
}

// ---------- rooms (docs/rooms.md) ----------
const roomEdit = (method, path, body) => act('rooms', method, path, body);
export const addRoom = (name) => roomEdit('POST', '/rooms', { name });
export const patchRoom = (id, body) => roomEdit('PATCH', '/rooms/' + id, body);
export const removeRoom = (id) => roomEdit('DELETE', '/rooms/' + id);
export const orderRooms = (ids) => roomEdit('POST', '/rooms/order', { rooms: ids });
// Puts a server or client (its id), or a node (its serial), in a room; null: in none.
export const placeServer = (server, room) => roomEdit('POST', '/rooms/place', { server, room });
export const placeNode = (serial, room) => roomEdit('POST', '/rooms/place', { node: serial, room });

// ---------- quick switching (docs/quick-switching.md) ----------
export const saveQuick = async (id, body) => !!await act('quick', id ? 'PATCH' : 'POST', '/quick-switches' + (id ? '/' + id : ''), body);
// ---------- button profiles (docs/button-profiles.md) ----------
export const saveButtons = (id, body) => act('buttons', id ? 'PATCH' : 'POST', '/button-profiles' + (id ? '/' + id : ''), body);
export const removeButtons = (id) => act('buttons', 'DELETE', '/button-profiles/' + id);
// ---------- console presets (docs/console-usb-plan.md) ----------
// Wakes the Switch 2 node `serial` is plugged into: every node with Bluetooth on calls it.
export const wakeSwitch = (serial) => act('wake:' + serial, 'POST', '/switch2-wake', { node: serial }, { applies: false });
export const saveConsolePreset = (id, body) => act('consoles', id ? 'PATCH' : 'POST', '/console-presets' + (id ? '/' + id : ''), body);
export const resetConsolePreset = (id) => act('consoles', 'POST', '/console-presets/' + id + '/reset', {});
export const removeConsolePreset = (id) => act('consoles', 'DELETE', '/console-presets/' + id);
// A console, TV or PC that nodes are controllers of, by the owner's name (service: web/console_names.rs).
export const saveConsole = (id, body) => act('console', id ? 'PATCH' : 'POST', '/console-names' + (id ? '/' + id : ''), body);
// The floor plan (service: web/floor_plan.rs): every floor as [id, { name, parts, at }], the lowest first. `from`: the
// one it was made of; refused if the plan is another by now. Gives the plan as it's kept.
export const saveFloorPlan = (floors, from) => act('plan', 'POST', '/floor-plan', { floors, from });
export const placeSpot = (id, place) => act('coverage', 'PATCH', '/coverage/' + id, { place });
// What a rebalance would do now, and how often each device that plays on a PC had input (service: web/rebalance.rs, model.rs).
export const rebalancePlan = () => backend.get('/rebalance');
export const inputsOf = (computer) => backend.get('/inputs' + (computer ? '?computer=' + encodeURIComponent(computer) : ''));
export const removeConsole = (id) => act('console', 'DELETE', '/console-names/' + id);
// ---------- TV boxes (docs/tv-plan.md) ----------
export const pairTvNode = (serial, body) => act('tvs', 'POST', '/nodes/' + encodeURIComponent(serial) + '/tv', body, { applies: false });
export const findTvs = (kind) => act('tvs', 'POST', '/tvs/search', { kind }, { applies: false });
export const pairTvNet = (body) => act('tvs', 'POST', '/tvs/pair', body, { applies: false });
export const saveTv = (id, body) => act('tvs', 'PATCH', '/tvs/' + id, body);
export const removeTv = (id) => act('tvs', 'DELETE', '/tvs/' + id);
// ---------- a node as a Bluetooth controller (docs/bt-console-plan.md) ----------
export const askPad = (serial, body) => act('pads', 'POST', '/nodes/' + encodeURIComponent(serial) + '/pad', body, { applies: false });
// ---------- automations (docs/automations.md) ----------
export const saveAutomation = (id, body) => act('automation', id ? 'PATCH' : 'POST', '/automations' + (id ? '/' + id : ''), body);
export const removeAutomation = (id) => act('automation', 'DELETE', '/automations/' + id);
export async function tryAutomation(body) {
  try { return await backend.send('POST', '/automations/try', body); } catch (e) { return { error: failed(e) }; }
}
export async function answerAutomation(id, yes) {
  store.ui.autoBusy = id; store.ui.autoError = null; emit();
  try { await backend.send('POST', '/automations/asks/' + id, { yes }); await refreshState(); } catch (e) { store.ui.autoError = { id, text: failed(e) }; }
  store.ui.autoBusy = null; emit();
}
// The programs open on a PC, for the part `part` of the form: its tray needs a moment to list them.
export async function listPrograms(part, pc) {
  const mine = { part, pc, busy: true, list: null, error: null };
  store.ui.programs = mine; emit();
  try {
    for (let i = 0; i < 8 && store.ui.programs === mine; i++) {
      const r = await backend.send('POST', '/programs/' + pc, {});
      if (r.programs.length || (i === 7 && r.tray)) { mine.list = r.programs; break; }
      if (i === 7) mine.error = 'Blueteeth’s tray icon isn’t running there, so its programs can’t be listed.';
      await new Promise((done) => setTimeout(done, 1000));
    }
  } catch (e) { mine.error = failed(e); }
  mine.busy = false; emit();
}

// Keys that always go to one place (service: web/sent_keys.rs).
export const saveSent = async (id, body) => !!await act('quick', id ? 'PATCH' : 'POST', '/sent-keys' + (id ? '/' + id : ''), body);
export const removeSent = (id) => act('quick', 'DELETE', '/sent-keys/' + id);
export const runSent = (id) => act('sent:' + id, 'POST', '/sent-keys/' + id + '/run', {});
export const removeQuick = (id) => act('quick', 'DELETE', '/quick-switches/' + id);
export async function runQuick(id) {
  setSaved('quick:' + id, { state: 'saving' });
  try {
    const r = await backend.send('POST', '/quick-switches/' + id + '/run', {});
    setSaved('quick:' + id, { state: 'saved', to: r.to });
    await refreshState();
  } catch (e) { setSaved('quick:' + id, { state: 'error', msg: failed(e) }); }
  emit();
}

// Listens for the buttons pressed on a device, on the PC it plays on: store.ui.quickListen {address, held, error}
// while it does. onPressed gets them once they're let go. Leaving the page stops it.
let listenTimer = null;
export function listenQuick(address, onPressed) {
  stopQuick();
  const me = store.ui.quickListen = { address, held: [], error: null }, page = location.hash;
  const ask = async (start) => {
    let r;
    try { r = await backend.send('POST', '/devices/' + address + '/buttons', start ? { start: true } : {}); }
    catch (e) { if (store.ui.quickListen === me) { me.error = failed(e); emit(); } return; }
    if (store.ui.quickListen !== me) return;
    if (location.hash !== page) { stopQuick(); return; }
    me.held = r.held;
    if (r.listening) listenTimer = setTimeout(ask, 200);
    else if (r.pressed.length) { stopQuick(); onPressed(r.pressed); }
    else me.error = 'Nothing was pressed. Try again.';
    emit();
  };
  ask(true);
  emit();
}
export function stopQuick() {
  if (listenTimer) clearTimeout(listenTimer);
  listenTimer = null;
  store.ui.quickListen = null;
}

// ---------- node Wi-Fi ----------
// The password is only ever a function argument: it is sent once and never stored or logged.
function wifiUi(serial, v) {
  store.ui.wifi[serial] = v ? Object.assign({ at: Date.now() }, v) : undefined;
  if (v && v.state === 'sent') setTimeout(emit, 10200);
  emit();
}

export async function setNodeWifi(serial, ssid, password) {
  wifiUi(serial, { state: 'sending' });
  try {
    await backend.send('POST', '/nodes/' + encodeURIComponent(serial) + '/wifi', { ssid, password });
    wifiUi(serial, { state: 'sent' });
    await refreshState();
    return true;
  } catch (e) {
    if (e.status === 401) store.unauthorized = true;
    wifiUi(serial, { state: 'error', msg: e.message });
    return false;
  }
}

// Asks the node to scan; the networks arrive in the node's `wifi_scan` in the state.
export async function scanNodeWifi(serial) {
  store.ui.wifiScan[serial] = { state: 'starting' };
  emit();
  try {
    await backend.send('POST', '/nodes/' + encodeURIComponent(serial) + '/wifi/scan');
    store.ui.wifiScan[serial] = undefined;
    await refreshState();
    return true;
  } catch (e) {
    if (e.status === 401) store.unauthorized = true;
    store.ui.wifiScan[serial] = { state: 'error', msg: e.message };
    emit();
    return false;
  }
}

// The network the node opens to be set up from a phone: asked for when an administrator wants to see it, never in the state.
export async function showSetupNetwork(serial) {
  try {
    store.ui.setupNetwork = { serial, ...(await backend.send('POST', '/nodes/' + encodeURIComponent(serial) + '/wifi/phone')) };
  } catch (e) {
    if (e.status === 401) store.unauthorized = true;
    store.ui.setupNetwork = { serial, error: e.message };
  }
  emit();
}

export async function forgetNodeWifi(serial) {
  wifiUi(serial, { state: 'sending' });
  try {
    await backend.send('DELETE', '/nodes/' + encodeURIComponent(serial) + '/wifi');
    wifiUi(serial, { state: 'forgot' });
    await refreshState();
    return true;
  } catch (e) {
    if (e.status === 401) store.unauthorized = true;
    wifiUi(serial, { state: 'error', msg: e.message });
    return false;
  }
}

// The saved Wi-Fi for new nodes, and a change to several nodes (docs/node-wifi.md). Each gives what went wrong, or null.
async function wifiCall(method, path, body) {
  try {
    await backend.send(method, path, body);
    await refreshState();
    return null;
  } catch (e) {
    if (e.status === 401) store.unauthorized = true;
    return e.message;
  }
}
export const saveWifi = (ssid, password) => wifiCall('POST', '/wifi/saved', { ssid, password });
export const forgetSavedWifi = () => wifiCall('DELETE', '/wifi/saved');
export const changeWifi = (body) => wifiCall('POST', '/wifi/change', body);
export const rebalanceNow = () => wifiCall('POST', '/rebalance');

// ---------- upgrading Blueteeth itself ----------
// Tells this server, or every server of the cluster, to look for a new version and install it (docs/releases.md).
// How it goes is in the state's `update.upgrade`.
export async function upgrade(all) {
  store.ui.upgradeErr = null;
  store.ui.upgradeBusy = true;
  emit();
  try {
    await backend.send('POST', all ? '/upgrade/all' : '/upgrade', {});
    await refreshState();
  } catch (e) {
    if (e.status === 401) store.unauthorized = true;
    store.ui.upgradeErr = e.message;
  }
  store.ui.upgradeBusy = false;
  emit();
}

// Whether this server was installing a new version when it was last heard: it restarts then.
export const upgradeRestarts = () => store.state?.update?.upgrade?.one?.state === 'installing';

// ---------- node firmware update ----------
// Asks the service to send its firmware to the node; progress arrives in the node's `update` in the state.
// `older`: the owner confirmed going back to the older firmware this PC has.
export async function updateNode(serial, older = false) {
  store.ui.update[serial] = { state: 'starting' };
  emit();
  try {
    await backend.send('POST', '/nodes/' + encodeURIComponent(serial) + '/update', older ? { older: true } : undefined);
    store.ui.update[serial] = undefined;
    await refreshState();
    return true;
  } catch (e) {
    if (e.status === 401) store.unauthorized = true;
    store.ui.update[serial] = { state: 'error', msg: e.message };
    emit();
    return false;
  }
}

// Takes the node from the server that holds it, for the newer firmware here; it goes back by itself.
// How it goes arrives in the node's `borrow` in the state.
export async function borrowNode(serial) {
  store.ui.update[serial] = { state: 'starting' };
  emit();
  try {
    await backend.send('POST', '/nodes/' + encodeURIComponent(serial) + '/borrow');
    store.ui.update[serial] = undefined;
    await refreshState();
  } catch (e) {
    if (e.status === 401) store.unauthorized = true;
    store.ui.update[serial] = { state: 'error', msg: e.message };
    emit();
  }
}

// ---------- node Bluetooth on/off ----------
// Soloing: this node's Bluetooth on and every other's off, over their own settings, until it ends.
export async function setNodeSolo(serial, on) {
  store.ui.bluetooth = { [serial]: { state: 'sending', at: Date.now() } };
  emit();
  try {
    await backend.send('POST', '/nodes/' + encodeURIComponent(serial) + '/solo', { on });
    store.ui.bluetooth = {};
    await refreshState();
  } catch (e) {
    if (e.status === 401) store.unauthorized = true;
    store.ui.bluetooth[serial] = { state: 'error', msg: e.message };
    emit();
  }
}
// Keeps the owner's wish in the service; the node's own state arrives in its `bluetooth` in the state.
export async function setNodeBluetooth(serial, enabled) {
  store.ui.bluetooth[serial] = { state: 'sending', enabled, at: Date.now() };
  emit();
  try {
    await backend.send('POST', '/nodes/' + encodeURIComponent(serial) + '/bluetooth', { enabled });
    // Kept until the state shows it (nodes.js bluetoothInfo), so the button doesn't flip back meanwhile.
    store.ui.bluetooth[serial] = { state: 'sent', enabled, at: Date.now() };
    await refreshState();
    return true;
  } catch (e) {
    if (e.status === 401) store.unauthorized = true;
    store.ui.bluetooth[serial] = { state: 'error', msg: e.message };
    emit();
    return false;
  }
}

// ---------- a server's own Bluetooth adapters (the software node; never from a phone) ----------
// store.ui.adapters[server] is GET /adapters ('' for this PC), or GET /computers/<id>/adapters for another server of
// the cluster, which is asked: { supported, why?, system, adapters: [{ key, description, ready, driver, used, stopped,
// node, status, plugged_in }], job: { key, doing, done, ok, message } | null, at (when it came) }.
const adaptersLoading = new Set();
const adaptersPath = (server) => (server ? '/computers/' + encodeURIComponent(server) : '') + '/adapters';
export async function loadAdapters(server = '') {
  if (LAN || adaptersLoading.has(server)) return;
  adaptersLoading.add(server);
  let page;
  try {
    page = await backend.get(adaptersPath(server));
  } catch (e) {
    if (e.status === 401) store.unauthorized = true;
    page = { supported: false, why: failed(e) };
  }
  adaptersLoading.delete(server);
  store.ui.adapters = { ...store.ui.adapters, [server]: { ...page, at: Date.now() } };
  emit();
  pollAdapters(server);
}

const adapterTimers = new Map(); // server -> the one timer set for it
const adapterSoon = {}; // server -> times to look again, after its program was started or stopped
const nodesShown = () => /^#\/nodes\b/.test(location.hash);
function pollAdapters(server) {
  clearTimeout(adapterTimers.get(server));
  adapterTimers.delete(server);
  if (!nodesShown()) return;
  const job = store.ui.adapters?.[server]?.job;
  const now = Date.now();
  const soon = adapterSoon[server] = (adapterSoon[server] || []).filter((t) => t > now);
  const at = job && !job.done ? now + 1500 : soon[0];
  if (at) adapterTimers.set(server, setTimeout(() => { adapterTimers.delete(server); if (nodesShown()) loadAdapters(server); }, at - now));
}
// Asked by the page as it draws: loads a list that is stale, and takes up following a job again after the page was left.
export function wantAdapters(server) {
  if (LAN || adaptersLoading.has(server) || adapterTimers.has(server)) return;
  const page = store.ui.adapters?.[server];
  if (!page || Date.now() - page.at > 10000) adapterTimers.set(server, setTimeout(() => { adapterTimers.delete(server); loadAdapters(server); }, 0));
  else if (page.job && !page.job.done) pollAdapters(server);
}

async function adapterAction(server, key, action, body) {
  store.ui.adapterErrors = { ...store.ui.adapterErrors, [server]: null };
  try {
    await backend.send('POST', adaptersPath(server) + '/' + encodeURIComponent(key) + '/' + action, body);
  } catch (e) {
    if (e.status === 401) store.unauthorized = true;
    store.ui.adapterErrors = { ...store.ui.adapterErrors, [server]: failed(e) };
  }
  await loadAdapters(server);
}
export function useAdapter(server, key) { return adapterAction(server, key, 'use'); }
export function removeAdapter(server, key, giveBack) { return adapterAction(server, key, 'remove', { give_back: !!giveBack }); }
// Its node's program, kept set up: start, stop or restart (restart works on a stuck node too).
export async function adapterRun(server, key, action) {
  await adapterAction(server, key, action);
  // The service acts within a couple of seconds; the program takes a few more to come up.
  adapterSoon[server] = [2500, 6000, 12000].map((ms) => Date.now() + ms);
  pollAdapters(server);
}

// ---------- flashing a new board ----------
// Asks the service to install Blueteeth on a board in boot mode, as `board` (an SDK name from its `boards`; null:
// the default for its chip); progress arrives in `boot_boards` in the state.
export async function flashBoard(drive, board) {
  store.ui.flash = { state: 'starting', drive };
  emit();
  try {
    await backend.send('POST', '/boards/' + encodeURIComponent(drive) + '/flash', board ? { board } : undefined);
    store.ui.flash = null;
    await refreshState();
    return true;
  } catch (e) {
    if (e.status === 401) store.unauthorized = true;
    store.ui.flash = { state: 'error', drive, msg: e.message };
    emit();
    return false;
  }
}

// An ESP32 board on a USB-serial port (docs/esp32.md): the port goes in the body, since on Linux it's a path.
// replace: the node that runs on it, when it is flashed again.
export async function flashSerial(port, board, replace = null) {
  store.ui.serialFlash = { state: 'starting', port };
  emit();
  try {
    await backend.send('POST', '/serial/flash', { port, ...(board ? { board } : {}), ...(replace ? { replace } : {}) });
    store.ui.serialFlash = null;
    await refreshState();
    return true;
  } catch (e) {
    if (e.status === 401) store.unauthorized = true;
    store.ui.serialFlash = { state: 'error', port, msg: e.message };
    emit();
    return false;
  }
}

// ---------- pairing (service: tunnel §12) ----------
// Scan results, the pairing's steps and passkey prompts arrive in `pairing` in the state, once a second.
export function failed(e) {
  if (e.status === 401) store.unauthorized = true;
  return e.message || String(e);
}

// nodes: null for every node that can look.
export async function startScan(nodes) {
  store.ui.scanError = null;
  store.ui.scanSkipped = null;
  store.ui.pairError = null;
  emit();
  try {
    const r = await backend.send('POST', '/scan', { nodes, seconds: null });
    store.ui.scanSkipped = r.skipped && r.skipped.length ? r.skipped : null;
    await refreshState();
    return true;
  } catch (e) {
    store.ui.scanError = failed(e);
    emit();
    return false;
  }
}

export async function stopScan() {
  try { await backend.send('DELETE', '/scan'); await refreshState(); } catch (e) { store.ui.scanError = failed(e); emit(); }
}

// Drops what the search found, on every server.
export async function clearScan() {
  store.ui.pairError = null;
  store.ui.scanError = null;
  store.ui.scanSkipped = null;
  try { await backend.send('DELETE', '/scan/results'); await refreshState(); } catch (e) { store.ui.scanError = failed(e); emit(); }
}

// node: null for the node that hears it best.
export async function pairDevice(address, node) {
  if (store.ui.pairBusy) return false;
  store.ui.pairBusy = address;
  store.ui.pairError = null;
  store.ui.pairPasskey = '';
  emit();
  try {
    await backend.send('POST', '/pair', { address, node });
    store.ui.pairGoneUntil = 0;
    await refreshState();
    return true;
  } catch (e) {
    store.ui.pairError = failed(e);
    return false;
  } finally {
    store.ui.pairBusy = null;
    emit();
  }
}

// answer: 'accept' | 'reject' | 'passkey' (with the number).
export async function pairInput(answer, passkey) {
  store.ui.pairError = null;
  try {
    await backend.send('POST', '/pair/input', passkey == null ? { answer } : { answer, passkey });
    await refreshState();
    return true;
  } catch (e) {
    store.ui.pairError = failed(e);
    emit();
    return false;
  }
}

// Clears a finished pairing (Pair another), or rejects one waiting on a prompt.
export async function dismissPair() {
  store.ui.pairError = null;
  try { await backend.send('DELETE', '/pair'); store.ui.pairGoneUntil = Date.now() + 5000; await refreshState(); return true; } catch (e) { store.ui.pairError = failed(e); emit(); return false; }
}

// completely: its name and settings go too; otherwise they're kept for if it's paired again.
export async function forgetDevice(address, completely = false) {
  const key = 'device:' + address;
  setSaved(key, { state: 'saving' });
  try {
    const r = await backend.send('POST', '/devices/' + address + '/forget', completely ? { completely: true } : {});
    store.saved[key] = undefined;
    await refreshState();
    return r;
  } catch (e) {
    setSaved(key, { state: 'error', msg: failed(e) });
    return null;
  }
}

// The name and settings kept for a forgotten device: removed.
export async function dropForgotten(address) {
  return !!await act('forgotten:' + address, 'DELETE', '/forgotten/' + address, undefined, { applies: false });
}

// ---------- device actions ----------
// Connects a device through a node: drops it from the one it's on, and that one takes it next (service/src/web/through.rs).
export async function connectThrough(address, node) {
  await act('through:' + address, 'POST', '/devices/' + address + '/node', { node });
  setTimeout(emit, 30200); // a failure is said for 30 s (places.js)
}
// action: 'reconnect' (unplug and plug in again, in Windows) | 'disconnect-bluetooth' (the node drops the link and
// nothing waits for it) | 'reconnect-bluetooth' (the node drops the link, tunnel
// §16). The service answers 202 at once; a Bluetooth reconnect's progress is the device's `bluetooth_reconnect`.
export const deviceAction = async (address, action) => !!await act(action + ':' + address, 'POST', '/devices/' + address + '/' + action, {});

// The Test page borrows a device from the PC it plays on: what 'borrow' (it plays here), 'borrow/keep' (the page is
// still open) or 'give-back'. Throws what the service says.
export async function lend(address, what) {
  const r = await backend.send('POST', '/devices/' + address + '/' + what, {});
  if (what !== 'borrow/keep') await refreshState();
  return r;
}

// ---------- node settings (service: tunnel §13) ----------
// partial: { name, signal_offset_db } kept by the service (the name also goes to 0.11.15 nodes for their own page);
// { max_devices, status_light ('on' | 'quiet' | 'off'), tx_power_dbm, status_page } sent to the node,
// which answers with its full list (in the node's `settings` in the state).
export const setNodeSettings = async (serial, partial) => !!await act('node:' + serial, 'POST', '/nodes/' + encodeURIComponent(serial) + '/settings', partial, { applies: (r) => r.applies || 'now' });

// How a node looks: { icon, color }, empty for as it was at first. Kept by the service, for every server.
export const setNodeLook = async (serial, partial) => !!await act('look:' + serial, 'PATCH', '/nodes/' + encodeURIComponent(serial) + '/look', partial);

// action: 'identify' | 'restart'.
export const nodeAction = async (serial, action) => !!await act('node-action:' + serial, 'POST', '/nodes/' + encodeURIComponent(serial) + '/' + action, action === 'identify' ? { seconds: 10 } : {}, { what: action });

// Removes a node from every server's list and settings (docs/clustering.md, "Removing a node"). The service ends its
// Wi-Fi session first; a node on USB is refused until it's unplugged.
export async function removeNode(serial) {
  const key = 'node-remove:' + serial;
  store.ui.removeNodeAsk = null;
  setSaved(key, { state: 'saving' });
  try {
    await backend.send('POST', '/nodes/' + encodeURIComponent(serial) + '/forget', {});
    store.saved[key] = undefined;
    location.hash = '#/nodes';
    await refreshState();
    return true;
  } catch (e) {
    setSaved(key, { state: 'error', msg: failed(e) });
    return false;
  }
}

// ---------- the shared identity (service: tunnel §15) ----------
// Gives a node with pairings of its own the shared Bluetooth identity; the node restarts its Bluetooth, and its
// `identity` in the state follows.
export const useSharedIdentity = async (serial) => !!await act('identity:' + serial, 'POST', '/nodes/' + encodeURIComponent(serial) + '/identity', {});

// ---------- several Blueteeth computers (protocol/tunnel.md §19) ----------
// The join code is only ever a function argument (main) or held in memory while it's shown (the joined PC): it is
// never stored, logged, or sent back by the service after it's first shown.
export async function addComputer(code, address) {
  store.ui.computer = { state: 'adding' };
  emit();
  try {
    const r = await backend.send('POST', '/computers', { code, address });
    store.ui.computer = { state: 'added', name: r.name, at: Date.now() };
    setTimeout(emit, 10200);
    await refreshState();
    return true;
  } catch (e) {
    store.ui.computer = { state: 'error', msg: failed(e) };
    emit();
    return false;
  }
}

export async function removeComputer(id) {
  store.ui.confirmComputer = null;
  setSaved('computer:' + id, { state: 'saving' });
  try {
    await backend.send('DELETE', '/computers/' + encodeURIComponent(id));
    store.saved['computer:' + id] = undefined;
    await refreshState();
    await refreshSettings(); // devices that played there follow the default again
    return true;
  } catch (e) {
    setSaved('computer:' + id, { state: 'error', msg: failed(e) });
    return false;
  }
}

// Cluster actions on a server (docs/clustering.md): lost or compromised, new keys, and leaving.
const serverAction = async (id, path, body, what) => !!await act('computer:' + id, 'POST', path, body, {
  applies: what ? 'now' : false, what, after: async () => { await refreshState(); await refreshSettings(); } });
export const lostServer = (id) => serverAction(id, '/computers/' + encodeURIComponent(id) + '/lost');
// The address this server reaches another at: a host name or an IP address, with :port or not; '' is automatic.
export const setServerAddress = async (id, address) => !!await act('computer:' + id, 'POST', '/computers/' + encodeURIComponent(id) + '/address', { address }, { applies: false });
// The name shown for a server, this one or another, online or not: the owner's, 1 to 64 characters; '' goes back to
// its host name, which the other servers still find it by.
export const setServerName = async (id, name) => !!await act('computer:' + id, 'POST', '/computers/' + encodeURIComponent(id) + '/name', { name }, { applies: false });
export const pauseServer = (id, on) => serverAction(id, '/computers/' + encodeURIComponent(id) + '/pause', { on });
// Whether devices can play on a server (docs/clustering.md): off for one nobody sits at.
export const setServerPlays = (id, on) => serverAction(id, '/computers/' + encodeURIComponent(id) + '/plays', { on });
export const bringBack = (id, yes) => serverAction(id, '/computers/' + encodeURIComponent(id) + '/bring-back', { yes });
export const newKeys = (id) => serverAction(id, '/computers/' + encodeURIComponent(id) + '/new-keys', undefined, 'new-keys');
// Clusters: a setting that can differ per server: the cluster default (server 'default') or one server's own value
// (value null: back to the default). The server applies it if it changes its own value.
export async function setPerServer(server, path, value) {
  setSaved('settings', { state: 'saving' });
  try {
    await backend.send('POST', '/computers/settings', { server, path, value });
    setSaved('settings', { state: 'saved', applies: 'now' });
    await refreshState();
    await refreshSettings();
    return true;
  } catch (e) {
    setSaved('settings', { state: 'error', msg: failed(e) });
    return false;
  }
}
export const leaveCluster = () => serverAction(store.state?.computers?.this?.id || 'this', '/computers/leave');

export async function openJoinCode() {
  store.ui.joinError = null;
  try {
    store.ui.joinCode = await backend.send('POST', '/computers/join-code');
    await refreshState();
    return true;
  } catch (e) {
    store.ui.joinCode = null;
    store.ui.joinError = failed(e);
    emit();
    return false;
  }
}

export async function cancelJoinCode() {
  store.ui.joinCode = null;
  store.ui.joinError = null;
  try { await backend.send('DELETE', '/computers/join-code'); } catch (e) { store.ui.joinError = failed(e); }
  await refreshState();
}

// ---------- other devices on the network (docs/lan-window.md) ----------
// Another device: sign in with the code the PC shows. The answer sets the session cookie; the page then starts afresh.
export async function signIn(code) {
  store.signIn = { busy: true };
  emit();
  try {
    await real.send('POST', '/lan/sign-in', { code });
    location.reload();
  } catch (e) {
    store.signIn = { error: e.message || String(e) };
    emit();
  }
}

// A Blueteeth account, or LDAP (docs/sign-in.md): the password goes in this one request and is kept nowhere in the page.
export async function signInAccount(user, password) {
  store.accountSignIn = { busy: true };
  emit();
  try {
    await real.send('POST', '/lan/password/sign-in', { user, password });
    location.reload();
  } catch (e) {
    store.accountSignIn = { error: e.message || String(e) };
    emit();
  }
}

export async function signOut() {
  try { await backend.send('POST', '/lan/sign-out'); } catch (e) { /* signed out or gone either way */ }
  location.reload();
}

// This PC: the sign-in code is held only in this page's memory while it's shown, like a join code.
export async function openLanCode() {
  store.ui.lanError = null;
  try {
    store.ui.lanCode = await backend.send('POST', '/lan/code');
    await refreshState();
  } catch (e) {
    store.ui.lanCode = null;
    store.ui.lanError = failed(e);
    emit();
  }
}

export async function cancelLanCode() {
  store.ui.lanCode = null;
  store.ui.lanError = null;
  try { await backend.send('DELETE', '/lan/code'); } catch (e) { store.ui.lanError = failed(e); }
  await refreshState();
}

// Phones that play as a controller (pages/playphone.js). The invite is held only in this page's memory, as a code is.
export async function inviteGuests(allows) {
  store.ui.guestError = null;
  try {
    store.ui.invite = { ...await backend.send('POST', '/guests/invite', allows), ...allows, at: Date.now() };
    store.ui.inviteAt = 0;
    await refreshState();
  } catch (e) {
    store.ui.invite = null;
    store.ui.guestError = failed(e);
    emit();
  }
}

export async function closeInvite() {
  store.ui.invite = null;
  store.ui.guestError = null;
  try { await backend.send('DELETE', '/guests/invite'); } catch (e) { store.ui.guestError = failed(e); }
  await refreshState();
}

export async function sendGuestAway(id) {
  const key = 'guest:' + id;
  setSaved(key, { state: 'saving' });
  try {
    await backend.send('DELETE', '/guests/' + encodeURIComponent(id));
    store.saved[key] = undefined;
    await refreshState();
  } catch (e) {
    setSaved(key, { state: 'error', msg: failed(e) });
  }
}

// Blueteeth's own sign-in accounts (Network → Access).
export async function loadAccounts() {
  try { store.signInAccounts = (await backend.get('/accounts')).accounts || []; } catch (e) { store.signInAccounts = null; store.ui.accountsErr = failed(e); }
  emit();
}

export async function saveAccount(user, password) {
  store.ui.accountsErr = null;
  store.ui.accountBusy = true;
  emit();
  try {
    const r = await backend.send('POST', '/accounts', { user, password });
    store.ui.accountsDone = (r.added ? 'Added ' : 'New password for ') + r.user + '.';
    await loadAccounts();
    return true;
  } catch (e) {
    store.ui.accountsErr = failed(e);
    return false;
  } finally {
    store.ui.accountBusy = false;
    emit();
  }
}

export async function removeAccount(user) {
  store.ui.confirmAccount = null;
  store.ui.accountsErr = null;
  try {
    await backend.send('DELETE', '/accounts/' + encodeURIComponent(user));
    store.ui.accountsDone = 'Removed ' + user + '. Devices signed in with it are signed out.';
  } catch (e) {
    store.ui.accountsErr = failed(e);
  }
  await loadAccounts();
}

export async function removeLanSession(id) {
  store.ui.confirmLan = null;
  setSaved('lan:' + id, { state: 'saving' });
  try {
    await backend.send('DELETE', '/lan/sessions/' + encodeURIComponent(id));
    store.saved['lan:' + id] = undefined;
    await refreshState();
  } catch (e) {
    setSaved('lan:' + id, { state: 'error', msg: failed(e) });
  }
}

// ---------- the network address's QR code ----------
// Drawn by the service as SVG (only for the addresses it lists), fetched with the token like the rest of the
// API and shown as a data: image, which the page's rules allow. Kept per address; none in the demo or over
// the network (only this PC shows it). Values: a data: URL, 'loading', or 'failed'.
const lanQr = {};
export function lanQrImage(url) {
  if (DEMO) return null;
  const have = lanQr[url];
  if (have) return have === 'loading' || have === 'failed' ? null : have;
  lanQr[url] = 'loading';
  fetch('/api/v1/lan/qr.svg?u=' + encodeURIComponent(url), { credentials: CREDENTIALS, cache: 'no-store', headers: authHeaders({ Accept: 'image/svg+xml' }) })
    .then((r) => (r.ok && (r.headers.get('content-type') || '').includes('svg') ? r.text() : Promise.reject(new Error('HTTP ' + r.status))))
    .then((svg) => { lanQr[url] = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(svg); emit(); })
    .catch(() => { lanQr[url] = 'failed'; });
  return null;
}

// ---------- MQTT (Settings → Home Assistant, pages/mqtt.js) ----------
export function mqttGet() { return backend.get('/mqtt'); }
export function mqttSend(method, path, body) { return backend.send(method, path, body); }
