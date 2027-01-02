// Small DOM helpers. Everything is built with createElement/textContent/setAttribute:
// no innerHTML, no inline handlers, no style attributes (CSP: default-src 'self').
const SVGNS = 'http://www.w3.org/2000/svg';

export function h(tag, props, ...kids) { return build(document.createElement(tag), props, kids); }
export function s(tag, props, ...kids) { return build(document.createElementNS(SVGNS, tag), props, kids); }

function on(el, type, fn) {
  (el.__h ||= {})[type] = fn;
  const reg = (el.__r ||= new Set());
  if (!reg.has(type)) {
    reg.add(type);
    el.addEventListener(type, (e) => { const f = el.__h[type]; if (f) f(e); });
  }
}

function build(el, props, kids) {
  if (props) {
    for (const [k, v] of Object.entries(props)) {
      if (v == null) continue;
      if (k.startsWith('on') && typeof v === 'function') on(el, k.slice(2), v);
      else if (k === 'style') {
        for (const [p, val] of Object.entries(v)) {
          if (val == null) continue;
          if (p.startsWith('--')) el.style.setProperty(p, String(val)); else el.style[p] = val;
        }
      } else if (k === 'value') el.value = v;
      else if (k === 'checked') el.checked = !!v;
      else if (k.startsWith('aria-')) el.setAttribute(k, String(v));
      else if (v === false) continue;
      else el.setAttribute(k, v === true ? '' : String(v));
    }
  }
  add(el, kids);
  return el;
}

function add(el, kids) {
  for (const k of kids) {
    if (k == null || k === false) continue;
    if (Array.isArray(k)) add(el, k);
    else if (k instanceof Node) el.appendChild(k);
    else el.appendChild(document.createTextNode(String(k)));
  }
}

// What a drop-down offers and which choice is saved, as last built.
const offered = (el) => JSON.stringify([el.id, el.getAttribute('aria-label'), Array.from(el.options, (o) => [o.value, o.text, o.hasAttribute('selected')])]);

// Update `old` in place so it matches `neu`, keeping focus, caret, scroll and open <details>.
export function morph(old, neu) {
  // A focused drop-down is left alone while someone moves through it, unless it now offers something else, is
  // another row's, or another choice was saved: then it would show a choice nobody made.
  const stale = old.nodeName === 'SELECT' && neu.nodeName === 'SELECT' && offered(old) !== offered(neu);
  syncAttrs(old, neu);
  // What is in it is drawn by its own code (graph.js), not here.
  if (neu.nodeType === 1 && neu.hasAttribute('data-own') && old.firstChild) return;
  const nk = Array.from(neu.childNodes);
  if (nk.some((n) => keyOf(n) !== null)) morphKeyed(old, nk); else morphInPlace(old, nk);
  const tag = old.nodeName;
  if (tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA') {
    if ((old !== document.activeElement || stale) && !old.hasAttribute('data-keep')) {
      if (old.value !== neu.value) old.value = neu.value;
      if (old.checked !== neu.checked) old.checked = neu.checked;
    }
  }
}

const keyOf = (n) => (n.nodeType === 1 ? n.getAttribute('data-key') : null);
const sameKind = (o, n) => o.nodeType === n.nodeType && o.nodeName === n.nodeName;
function morphText(o, n) { if (o.nodeValue !== n.nodeValue) o.nodeValue = n.nodeValue; }

// Children with a `data-key` (rows of a list) are matched by it and moved, not rebuilt: a new log line or a
// device that wakes leaves the others as they are (a selection, a drag and a focused field stay), and a form
// with another key is never taken for the one it replaces.
function morphKeyed(old, nk) {
  const wanted = new Set(nk.map(keyOf).filter((k) => k !== null));
  const have = new Map();
  for (const o of Array.from(old.childNodes)) {
    const k = keyOf(o);
    if (k === null) continue;
    if (wanted.has(k) && !have.has(k)) have.set(k, o); else o.remove(); // gone, or a second with its key
  }
  nk.forEach((n, i) => {
    const cur = old.childNodes[i] || null;
    const k = keyOf(n);
    const o = k !== null ? have.get(k) : null;
    if (o && sameKind(o, n)) {
      have.delete(k);
      if (o !== cur) old.insertBefore(o, cur);
      morph(o, n);
    } else if (k === null && cur && keyOf(cur) === null && sameKind(cur, n)) {
      if (cur.nodeType === 3) morphText(cur, n); else if (cur.nodeType === 1) morph(cur, n);
    } else {
      if (o) { have.delete(k); o.remove(); } // its key on another kind of element
      old.insertBefore(n, old.childNodes[i] || null);
    }
  });
  while (old.childNodes.length > nk.length) old.lastChild.remove();
}

function morphInPlace(old, nk) {
  const ok = Array.from(old.childNodes);
  const max = Math.max(ok.length, nk.length);
  for (let i = 0; i < max; i++) {
    const o = ok[i], n = nk[i];
    if (!n) { o.remove(); continue; }
    if (!o) { old.appendChild(n); continue; }
    if (o.nodeType !== n.nodeType || o.nodeName !== n.nodeName ||
        (o.nodeType === 1 && o.getAttribute('data-key') !== n.getAttribute('data-key'))) {
      old.replaceChild(n, o);
      continue;
    }
    if (o.nodeType === 3) { morphText(o, n); continue; }
    if (o.nodeType === 1) morph(o, n);
  }
}

function syncAttrs(o, n) {
  if (o.nodeType !== 1) return;
  const keepOpen = o.nodeName === 'DETAILS';
  for (const a of Array.from(o.attributes)) {
    if (a.name === 'style' || (keepOpen && a.name === 'open')) continue;
    if (!n.hasAttribute(a.name)) o.removeAttribute(a.name);
  }
  for (const a of Array.from(n.attributes)) {
    if (a.name === 'style' || (keepOpen && a.name === 'open')) continue;
    if (o.getAttribute(a.name) !== a.value) o.setAttribute(a.name, a.value);
  }
  if (o.style.cssText !== n.style.cssText) o.style.cssText = n.style.cssText;
  o.__h = {};
  if (n.__h) for (const [t, f] of Object.entries(n.__h)) on(o, t, f);
}

// ---------- shared pieces ----------
export const CHECK = 'M1 6l4 4 8-8';

export function checkIcon() {
  return s('svg', { width: 14, height: 12, 'aria-hidden': 'true' }, s('path', { d: CHECK, fill: 'none', stroke: 'currentColor', 'stroke-width': 2 }));
}
export function triIcon(size = 12) {
  return s('svg', { width: size, height: size, viewBox: '0 0 12 12', 'aria-hidden': 'true' }, s('path', { d: 'M6 1l5 10H1z', fill: 'currentColor' }));
}
// A device's battery: what it says now, else the last level any PC read (service: web/batteries.rs).
// { percent, old, left }: left is how many seconds that lasts, null until it's learned (web/forecast.rs); old says how long ago, null while it's current. null: never read.
export function batteryOf(d) {
  if (d.connected && d.battery != null) return { percent: Math.round(d.battery), old: null, left: d.last_battery?.left_s ?? null };
  const last = d.last_battery;
  if (!last) return null;
  const m = Math.round(last.ago_s / 60);
  // Read by the PC it plays on, which says so every few minutes.
  const left = last.left_s ?? null;
  const old = d.connected && m <= 11 ? null
    : m < 1 ? 'just now' : m < 60 ? m + ' min ago' : m < 48 * 60 ? Math.round(m / 60) + ' h ago' : Math.round(m / 1440) + ' days ago';
  return { percent: last.percent, old, left };
}

// "about 3 h"
export function aboutTime(s) {
  const m = s / 60, hours = Math.round(m / 60);
  return 'about ' + (m < 55 ? Math.max(5, Math.round(m / 5) * 5) + ' min' : hours < 36 ? hours + ' h' : Math.round(hours / 24) + ' days');
}
export const battSaid = (b) => b.percent + ' %' + (b.left != null ? ', ' + aboutTime(b.left) + ' left' : '') + (b.old ? ', ' + b.old : '');

// Joy-Cons used together are two devices behind one row: both halves, left first. Any other device is just itself.
export const sideOf = (d) => d.joycon?.side || (/\(L\)/.test(d.name || '') ? 'left' : 'right');
export function halves(st, d) {
  const mate = d.settings?.joycon === 'pair' && d.pair_with ? st.devices.find((x) => x.address === d.pair_with) : null;
  return !mate ? [d] : sideOf(d) === 'left' ? [d, mate] : [mate, d];
}
export const sideName = (st, d) => devLabel(d) + (halves(st, d).length > 1 ? ', ' + sideOf(d) : '');
// The connected half with the weaker signal (null: no reading), which speaks for the row.
export const weakest = (st, d) => halves(st, d).filter((x) => x.connected && typeof x.rssi === 'number').sort((a, b) => a.rssi - b.rssi)[0] || null;

// The batteries behind one row: [text, level], both halves of Joy-Cons used together, left first.
export function batteries(st, d) {
  const mate = d.settings?.joycon === 'pair' && d.pair_with ? st.devices.find((x) => x.address === d.pair_with) : null;
  if (!mate) return [['', batteryOf(d)]].filter(([, b]) => b);
  const left = d.joycon?.side ? d.joycon.side === 'left' : /\(L\)/.test(d.name || '');
  return [['Left ', batteryOf(left ? d : mate)], ['Right ', batteryOf(left ? mate : d)]].filter(([, b]) => b);
}

export const batteryText = (st, d) => batteries(st, d).map(([who, b]) => who + battSaid(b)).join(' · ') || '—';

// Its battery as a small picture and percent (a pair's lower one); dim if it's the last level known.
export function batteryMark(st, d) {
  const all = batteries(st, d);
  if (!all.length) return null;
  const b = all.map(([, x]) => x).reduce((a, x) => (x.percent < a.percent ? x : a));
  const say = (b.old ? 'Battery, last known: ' : 'Battery: ') + batteryText(st, d);
  return h('span', { class: 'batt' + (b.old ? ' old' : '') + (b.percent <= 15 ? ' low' : ''), title: say, role: 'img', 'aria-label': say },
    s('svg', { width: 18, height: 10, viewBox: '0 0 18 10', 'aria-hidden': 'true' },
      s('rect', { x: 0.5, y: 0.5, width: 14, height: 9, rx: 2, fill: 'none', stroke: 'currentColor' }),
      s('path', { d: 'M16.5 3.5v3', stroke: 'currentColor', 'stroke-width': 1.5, 'stroke-linecap': 'round' }),
      s('rect', { x: 2, y: 2, width: (11 * Math.max(4, Math.min(100, b.percent)) / 100).toFixed(1), height: 6, rx: 1, fill: 'currentColor' })),
    h('span', null, b.percent + ' %'));
}

export function icon(d, size = 22, extra) {
  return s('svg', Object.assign({ width: size, height: size, viewBox: '0 0 24 24', fill: 'none', stroke: 'currentColor', 'stroke-width': 1.8, 'stroke-linecap': 'round', 'stroke-linejoin': 'round', 'aria-hidden': 'true' }, extra), s('path', { d }));
}

// Plain text with `code` segments: still built from text nodes only.
export function rich(text) {
  return String(text).split('`').map((part, i) => (i % 2 ? h('code', { class: 'mono' }, part) : part));
}

export function notice(text, kind = 'warn') {
  return h('div', { class: 'notice ' + kind, role: 'note' }, kind === 'warn' ? triIcon(14) : null, h('span', null, rich(text)));
}

// Shown on Network and Settings when the service couldn't make its data folder private
// (state.security.folder_protected).
export function folderNotice(st) {
  if (!st || !st.security || st.security.folder_protected !== false) return null;
  return notice('Blueteeth couldn’t make its data folder (`' + (st.service?.system === 'Linux' ? '/var/lib/blueteeth' : '%ProgramData%\\Blueteeth') + '`) private. Other people who use this PC may be able to read its keys and settings there, or plant files in it. The Log page says what went wrong.', 'warn');
}

// Shown on Home and under Nodes when the once-a-day check (Settings → Updates) found a newer Blueteeth
// in a manifest signed by the release key (state.update.available; docs/releases.md). Installing it is asked for
// in Settings → Updates (pages/upgrade.js); a client's window can't.
// A server whose clock is off: nodes can miss their home server, and logs don't line up.
export function clockNotice(st) {
  const off = (st?.computers?.cluster?.members || []).filter((m) => m.clock_ahead_s && m.state === 'connected');
  if (!off.length) return null;
  const by = (s) => (Math.abs(s) < 120 ? Math.abs(s) + ' s' : Math.round(Math.abs(s) / 60) + ' min');
  return notice(off.map((m) => m.name + '’s clock is ' + by(m.clock_ahead_s) + (m.clock_ahead_s > 0 ? ' ahead of' : ' behind') + ' this PC’s').join(', and ') + '. One of them is wrong. Set them right in each PC’s date and time settings: until then, nodes can miss their home server.', 'warn');
}

export function updateNotice(st) {
  const a = st?.update?.available;
  if (!a || typeof a.version !== 'string') return null;
  const link = typeof a.notes_url === 'string' && /^https:\/\//.test(a.notes_url)
    ? h('a', { class: 'link', href: a.notes_url, target: '_blank', rel: 'noopener noreferrer' }, 'What’s new') : null;
  return h('div', { class: 'notice info', role: 'note' },
    h('span', null, 'Blueteeth ' + a.version + ' is available (this PC has ' + (st.update.current || 'an older version') + '). ', link,
      st.service?.role === 'client' ? null : [link ? ' · ' : null, h('a', { class: 'link', href: '#/settings/updates' }, 'Upgrade in Settings')]));
}

// view: the choice only changes what the page shows (a filter, a tab), so it stays usable while offline.
// options: [value, label] or [value, label, why it can't be picked] (that one is greyed out, the reason as its title).
export function group({ label, options, value, onPick, disabled, view }) {
  return h('div', { class: 'grp', role: 'group', 'aria-label': label, 'data-view': view ? '' : null },
    options.map(([v, l, why]) => h('button', { type: 'button', 'aria-pressed': v === value, disabled: !!disabled || !!why, title: why || null, onclick: () => onPick(v) }, l)));
}

// A drop-down, for a choice with many, long or changing options; `group` is for a few short ones. Options as `group`
// takes them, or [heading, [options]].
export function choose({ label, options, value, onPick, disabled, view, id }) {
  const flat = options.flatMap((o) => (Array.isArray(o[1]) ? o[1] : [o]));
  const opt = (o) => h('option', { value: String(flat.indexOf(o)), selected: o[0] === value, disabled: !!o[2], title: o[2] || null }, o[1]);
  return h('select', { id: id || null, class: 'fld choose', 'aria-label': label, disabled: !!disabled, 'data-view': view ? '' : null, onchange: (e) => onPick(flat[Number(e.target.value)][0]) },
    options.map((o) => (Array.isArray(o[1]) ? (o[1].length ? h('optgroup', { label: o[0] }, o[1].map(opt)) : null) : opt(o))));
}

// The slider being moved: { id, value }. The page is rebuilt every second, also during a drag, and morph() keeps
// the old elements: so the number is found by its id, and a rebuild shows this value rather than the saved one.
let sliding = null;

export function slider({ id, label, min, max, step, value, fmt, onCommit, disabled }) {
  const moving = sliding && sliding.id === id;
  const out = h('span', { class: 'mono val', id: id + '-out' }, fmt(moving ? sliding.value : value));
  const input = h('input', {
    id, type: 'range', min, max, step: step || 1, value, 'aria-label': label, disabled: !!disabled,
    oninput: (e) => {
      const v = Number(e.target.value);
      sliding = { id, value: v };
      const shown = document.getElementById(id + '-out');
      if (shown) shown.textContent = fmt(v);
    },
    onchange: (e) => { sliding = null; onCommit(Number(e.target.value)); },
    // Moved and put back where it was: no change event comes.
    onpointerup: () => { setTimeout(() => { if (sliding && sliding.id === id) sliding = null; }); },
    onblur: () => { if (sliding && sliding.id === id) sliding = null; },
  });
  return h('div', { class: 'slider' }, input, out);
}

export function field({ id, value, label, mono, width, onCommit, type, disabled, placeholder, min, max }) {
  return h('input', {
    id, class: 'fld' + (mono ? ' mono' : ''), type: type || 'text', value: value ?? '', 'aria-label': label,
    placeholder, disabled: !!disabled, min, max, style: width ? { width: width + 'px' } : null,
    onchange: (e) => onCommit(e.target.value),
  });
}

// A number or text field that refused its value: the message lives in a store.ui object (errs), because the page is
// rebuilt from the store every second and morph() keeps the old elements. badInput() sets or clears it;
// inputNote() is the message to put by the field.
export function badInput(errs, key, ok, msg) { if (ok) delete errs[key]; else errs[key] = msg; return !ok; }
export function inputNote(errs, key) { return errs[key] ? h('p', { class: 'sm bad nomar', role: 'alert' }, errs[key]) : null; }

// A hint: what the setting does in a line or two, and the rest, if that is long, under More. What is kept from nobody's
// eyes (a cost, a risk) belongs in the first sentence.
export function fold(text) {
  if (typeof text !== 'string' || text.length < 200) return text;
  const ends = [...text.matchAll(/[.!?] (?=[A-Z“0])/g)].map((m) => m.index + 1);
  const at = ends.find((i) => i >= 45);
  if (!at || text.length - at < 90) return text;
  return [text.slice(0, at) + ' ', h('details', { class: 'more' }, h('summary', null, 'More'), text.slice(at + 1))];
}
export const note = (...text) => h('div', { class: 'note' }, text.length === 1 ? fold(text[0]) : text);

// One settings row: label | control | hint.
export function row({ label, forId, control, hint }) {
  return h('div', { class: 'set' },
    forId ? h('label', { for: forId }, label) : h('span', { class: 'sl' }, label),
    control,
    hint ? h('div', { class: 'hint' }, Array.isArray(hint) ? hint.map(fold) : fold(hint)) : null);
}

// For what is said a while after something was done: then hidden, but it keeps its room, so nothing moves.
export const spent = (at) => (Date.now() - at < 8000 ? '' : ' spent');

// The service's refusal as a sentence: it says which setting it is about first, by the name in the file ("name: another
// button profile has that name").
export function refusal(msg) {
  const m = /^([a-z_]+(?:[.[][a-z0-9_\]]+)*): (.+)$/s.exec(String(msg || ''));
  if (!m) return String(msg || 'Something went wrong');
  const what = m[1].split(/[.[]/).filter((p) => !/^\d+\]?$/.test(p)).pop().replace(/_/g, ' ');
  // "isn't right for this" needs to say what isn't; "another button profile has that name" doesn't.
  const text = /^(is|isn['’]t|must|can|can['’]t|has|needs?|should|may)\b/.test(m[2]) ? 'the ' + what + ' ' + m[2] : m[2];
  return (text.charAt(0).toUpperCase() + text.slice(1)).replace(/(\p{L})'(\p{L})/gu, '$1’$2');
}
// Why a form's Save failed, by its buttons (the badge beside the page's heading may be out of sight).
export function saveFailed(store, key) {
  const st = store.saved[key];
  return st?.state === 'error' ? h('p', { class: 'sm bad nomar wrapany', role: 'alert' }, 'Couldn’t save: ' + refusal(st.msg)) : null;
}

function savedText(st) {
  if (st.applies === 'stored') return 'Saved · not used yet';
  if (st.applies === 'service_restart') return 'Saved · applies on restart';
  const when = { now: 'now', conn: 'next connect', restart: 'node restart' }[st.applies] || st.applies || 'now';
  return 'Saved · applies ' + (when === 'now' ? 'now' : 'at ' + when);
}

// Why something that isn't a Save failed: what couldn't be done, the reason, and what to do next where it's known.
export function errorLine(what, msg, next) {
  const why = refusal(msg).replace(/[.\s]+$/, '');
  return h('p', { class: 'sm bad nomar wrapany', role: 'alert' }, what + ': ' + why + '.' + (next ? ' ' + next : ''));
}

// Asks before something is lost or hard to undo. The safe choice comes last, so it gets the focus (app.js keepFocus).
// why may be left out; danger: false for a choice that loses nothing.
export function confirmBox({ id, title, why, yes, no = 'Cancel', danger = true, disabled, cls, onYes, onNo }) {
  return h('div', { class: 'confirm' + (cls ? ' ' + cls : ''), role: 'alertdialog', 'aria-labelledby': id + '-t', 'aria-describedby': why ? id + '-why' : null },
    h('span', null, h('b', { id: id + '-t' }, title + (why ? ' ' : '')), why ? h('span', { id: id + '-why' }, why) : null),
    h('button', { type: 'button', class: 'act ' + (danger ? 'danger' : 'solid'), disabled, onclick: onYes }, yes),
    h('button', { type: 'button', class: 'act', onclick: onNo }, no));
}

// A number field that only passes on what is in range (a port). redraw (emit) shows the note when it isn't.
export function numberField(errs, key, min, max, onPick, { redraw, ...opts }) {
  return [field({ mono: true, type: 'number', min, max, ...opts, onCommit: (v) => {
    const x = Math.round(Number(v));
    if (!badInput(errs, key, v.trim() !== '' && x >= min && x <= max, 'Use a number from ' + min + ' to ' + max + '.')) onPick(x); else redraw();
  } }), inputNote(errs, key)];
}

// Nothing until something is changed (an "All saved" before any edit says nothing); idleText for a page
// that needs to say something else, such as "Not available yet".
export function savedBadge(store, key, idleText) {
  const st = store.saved[key];
  const idle = idleText ?? '';
  let kind = 'ok', text = idle, mark = idle ? checkIcon() : null, space = null;
  if (st && st.state === 'saving') { kind = 'busy'; text = 'Saving…'; mark = h('span', { class: 'spin', 'aria-hidden': 'true' }); }
  else if (st && st.state === 'error') { kind = 'bad'; text = 'Couldn’t save: ' + refusal(st.msg); mark = triIcon(14); }
  else if (st && st.state === 'saved' && Date.now() - st.at < 8000) {
    mark = checkIcon();
    text = savedText(st);
  }
  else if (st && st.state === 'saved') { text = 'All saved'; mark = checkIcon(); space = savedText(st); }
  // The shorter text comes by itself: it keeps the room of the longer one, so nothing around it moves.
  return h('span', { class: 'saved ' + kind + (space ? ' settled' : ''), role: 'status', 'aria-live': 'polite', 'data-space': space }, h('span', { class: 'inl' }, mark, text));
}

export function mark(kind) { return h('span', { class: 'mark ' + kind, 'aria-hidden': 'true' }); }

// "just now", "40 s ago", "3 min ago", "2 h ago", "3 days ago".
export function agoText(sec) {
  if (sec < 10) return 'just now';
  if (sec < 60) return Math.round(sec) + ' s ago';
  const m = Math.round(sec / 60);
  if (m < 60) return m + ' min ago';
  if (m < 48 * 60) return Math.round(m / 60) + ' h ago';
  return Math.round(m / 1440) + ' days ago';
}
// A countdown: "4:05".
export const mmss = (s) => Math.floor(s / 60) + ':' + String(s % 60).padStart(2, '0');

export function progressBar(percent, label) {
  const p = Math.max(0, Math.min(100, Math.round(percent || 0)));
  return h('span', { class: 'progbar', role: 'progressbar', 'aria-label': label, 'aria-valuemin': 0, 'aria-valuemax': 100, 'aria-valuenow': p },
    h('span', { style: { width: p + '%' } }));
}

export function hhmm(iso) {
  const d = new Date(iso);
  return isNaN(d) ? '' : d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hour12: false });
}
export function hhmmss(iso) {
  const d = new Date(iso);
  return isNaN(d) ? '' : d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false });
}
export function dbm(v) { return v == null ? '—' : '−' + Math.abs(Math.round(v)) + ' dBm'; }
// What a signal means, the same words everywhere: good from GOOD_DBM up, weak at the weak limit or below.
export const GOOD_DBM = -65;
export const WIFI_WEAK_DBM = -75;
export const signalWord = (v, weak) => (v == null ? '' : v <= weak ? 'weak' : v >= GOOD_DBM ? 'good' : 'fair');
// "Good, −58 dBm": the word first, for the number says little by itself.
export function signalText(v, weak) { if (v == null) return '—'; const w = signalWord(v, weak); return w[0].toUpperCase() + w.slice(1) + ', ' + dbm(v); }
// Its bar, with a mark where weak begins.
export const signalBar = (v, weak, cls = '') => h('span', { class: 'bar' + cls, 'aria-hidden': 'true', title: 'Weak left of the mark (' + dbm(weak) + ')' },
  v != null ? h('span', { class: 'fill' + (v <= weak ? ' weak' : ''), style: { width: weakPct(v) + '%' } }) : null,
  h('span', { class: 'tick', style: { left: weakPct(weak) + '%' } }));
export function pct(v) { return v == null ? '—' : Math.round(v) + ' %'; }
export function num(v, unit, digits = 1) { return v == null ? '—' : (Number.isInteger(v) ? v : v.toFixed(digits)) + (unit ? ' ' + unit : ''); }

// ---------- data helpers ----------
export function devLabel(d) { return d.label || d.settings?.name || d.name || d.address; }
// ---------- rooms in rooms (docs/rooms.md) ----------
export const roomById = (st, id) => (st.rooms || []).find((r) => r.id === id) || null;
// A room and those around it, outwards. The service never sends a ring.
export function roomsAround(st, id) {
  const out = [];
  for (let r = roomById(st, id); r && !out.includes(r); r = roomById(st, r.inside)) out.push(r);
  return out;
}
export const roomWithin = (st, id, outer) => id === outer || roomsAround(st, id).some((r) => r.id === outer);
// The rooms to choose from, [id, name]: each below the one it's in, and set in from it.
export const roomChoices = (st) => (st.rooms || []).map((r) => [r.id, '\u2003'.repeat(roomsAround(st, r.id).length - 1) + r.name]);
export function nodeBySerial(st, serial) { return st.nodes.find((n) => n.serial === serial); }
// The nodes, without the links of main Blueteeth computers that use this PC (they're no boards: no node actions).
export function realNodes(st) { return st.nodes.filter((n) => !n.computer); }
// Its name, else the end of its serial.
export const nodeLabel = (n) => n.name || '…' + String(n.serial || '').slice(-4);
export function nodeName(st, serial) {
  if (!serial) return null;
  const n = nodeBySerial(st, serial);
  // A phone is connected to a server itself, which is no node.
  const server = n ? null : (st.computers?.cluster?.members || []).find((m) => m.id === serial);
  return n ? nodeLabel(n) : server ? server.name : '…' + String(serial).slice(-4);
}
// Below this a signal shows as weak (settings.roaming.weak_dbm; 0, "never dropped", still shows weak below −80).
export const weakLevel = (settings) => { const w = settings?.roaming?.weak_dbm; return w < 0 ? w : -80; };
export const andList = (xs) => (xs.length < 2 ? xs.join('') : xs.slice(0, -1).join(', ') + ' and ' + xs[xs.length - 1]);
// The node a device is connected to. Playing here through another server's node, `node` is the link to that server and
// `via` says which node it is.
export const nodeOf = (d) => d?.via?.node || d?.node || null;
// The id of the PC a connected device plays on, or waits for.
export const playsAt = (st, d) => (!d.connected ? null : d.plays_on || d.held_by?.id || st.computers?.this?.id || null);
// That PC's name if it isn't this one, else null.
export function playsElsewhere(st, d) {
  const id = playsAt(st, d);
  if (!id || id === st.computers?.this?.id) return null;
  if (isConsole(id)) return (d.plays_on_name || 'a removed node') + (isPadNode(nodeBySerial(st, d.console_node || id.slice(5))) ? ' (Bluetooth)' : d.console_node ? ' (USB)' : ' (console)');
  if (isTv(id)) return (d.plays_on_name || 'a removed TV box') + ' (TV box)';
  return d.plays_on ? d.plays_on_name || 'another PC' : d.held_by.name || 'another PC';
}
// ---------- game consoles (docs/console-usb-plan.md) ----------
// A console is named by the node plugged into it; settings call it 'node:<serial>'.
export const isConsole = (id) => String(id || '').startsWith('node:');
// A node that is a Bluetooth controller to a console (pads.js) is such a place too. `only`: the one device it passes on.
export const isPadNode = (n) => n?.settings?.usb_port === 'bluetooth';
// The consoles there are, listed as the cluster's PCs are: those a node is plugged into now, and those a device is set to.
// The owner's name for the console at a node's other end (service/config/src/console_names.rs), or null.
export const consoleOf = (st, serial) => (st.console_names || []).find((c) => c.nodes.includes(serial) || c.usb?.includes(serial)) || null;
function consoleName(st, n) {
  const c = consoleOf(st, n.serial);
  return !c ? nodeLabel(n) : c.nodes.length > 1 && c.nodes.includes(n.serial) ? c.name + ', player ' + (c.nodes.indexOf(n.serial) + 1) : c.name;
}
// One reached both ways is listed by its players, the Bluetooth nodes; those plugged into it are `usb` (ends.js).
export function consoles(st) {
  const usb = new Set((st.console_names || []).flatMap((c) => c.usb || []));
  const there = (n) => [n.serial, ...(consoleOf(st, n.serial)?.usb || [])].some((s) => nodeBySerial(st, s)?.console?.connected);
  const set = new Set(st.devices.map((d) => d.settings?.computer).filter(isConsole));
  return realNodes(st).filter((n) => !usb.has(n.serial) && (n.console || consoleOf(st, n.serial) || (!n.plugged_in && n.settings?.usb_port === 'console') || isPadNode(n) || set.has('node:' + n.serial))).map((n) => ({
    id: 'node:' + n.serial, name: consoleName(st, n), named: !!consoleOf(st, n.serial), console: true, pad: isPadNode(n), only: (isPadNode(n) && n.pad?.device) || null, state: there(n) ? 'connected' : 'away',
    room_name: n.room_name, server: n.held_by?.id || null }));
}
// ---------- TV boxes (docs/tv-plan.md) ----------
// Settings call one 'tv:<id>'.
export const isTv = (id) => String(id || '').startsWith('tv:');
export const tvs = (st) => (st.tvs || []).map((t) => ({ id: 'tv:' + t.id, name: t.name, tv: true, state: t.ready ? 'connected' : 'away' }));
// Where a device can play besides the PCs, and what one that is no longer there was.
export const places = (st) => consoles(st).concat(tvs(st));
export const isPlace = (id) => isConsole(id) || isTv(id);
export const removedPlace = (id) => (isTv(id) ? 'A removed TV box' : 'A removed node (console)');
// Why a device can't be sent to a PC, a console or a TV box now, in a word or two; null: it can. A TV box may be asleep:
// it's chosen all the same.
export function cantPlayOn(st, d, m) {
  if (m.only ? m.only !== d.address : m.console && !isPlayer(d)) return m.only ? 'passes another device on' : 'controllers only';
  if (m.tv) {
    if (isSound(d)) return 'no sound';
    const by = d.connected ? nodeBySerial(st, nodeOf(d)) : null;
    return by && !('tv' in by) ? 'update ' + (by.held_by?.name || 'this PC') + ' first' : null;
  }
  if (m.state !== 'this' && m.state !== 'connected') return 'offline';
  // Its node's server passes it on to the console's: an older one can't.
  const node = m.console && d.connected ? nodeBySerial(st, nodeOf(d)) : null;
  const elsewhere = !!node && (node.held_by?.id || null) !== m.server;
  return elsewhere && !node.any_console ? 'update ' + (node.held_by?.name || 'this PC') + ' first' : null;
}
export const placeName = (m) => (m.this ? 'This PC' : m.named ? m.name : m.pad ? m.name + ' (Bluetooth)' : m.console ? m.name + ' (console)' : m.tv ? m.name + ' (TV box)' : m.name);
// It waits for one of the console's places, or null.
export const seatWait = (d) => (d.connected && d.console_full ? 'Waiting: ' + (d.plays_on_name || 'its console') + ' has all the players it can take' : null);
export const isSound = (d) => d.kind === 'audio'; // headphones and speakers
export function isPad(d) { return !isSound(d) && !/keyboard|mouse|master/i.test((d.family || '') + ' ' + (d.name || '')); }
export function isJoyCon(d) { return /^Joy-Con/i.test(d.name || ''); }
// Joy-Con halves merged into one controller show as one row (the L half is hidden).
export function visibleDevices(st) {
  return st.devices.filter((d) => {
    if (d.settings?.joycon !== 'pair' || !/^Joy-Con (2 )?\(L\)/i.test(d.name || '') || !d.pair_with) return true;
    const mate = st.devices.find((x) => x.address === d.pair_with);
    return !(mate && /^Joy-Con (2 )?\(R\)/i.test(mate.name || '') && mate.settings?.joycon === 'pair');
  });
}
// The servers that play no devices (Network > Servers), as settings name them: 'this' or an id.
export function idleServers(st) {
  return (st.computers?.cluster?.members || []).filter((m) => m.plays_devices === false).map((m) => (m.this ? 'this' : m.id));
}
// Whether a device can be a player: it has a gamepad profile (the service says so in xbox360);
// keyboards and mice never get a number.
export function isPlayer(d) {
  if (d.xbox360 === 'available' || d.xbox360 === 'native') return true;
  if (d.xbox360 === 'none') return false;
  return isPad(d);
}
// The player slot a device has now (0: none). A Joy-Con pair's halves share one.
export function slotOf(st, d) {
  if ('player_slot' in d) return d.player_slot || 0;
  for (const [k, v] of Object.entries(st.players?.assigned || {})) {
    if (v && (v === d.address || (d.settings?.joycon === 'pair' && v === d.pair_with))) return Number(k);
  }
  return 0;
}
// The number a device is given on a PC (service/config/src/settings.rs): that PC's own, else the one for every PC.
export const playerOn = (d, pc) => d.settings?.player_on?.[pc] || d.settings?.player || 'auto';
// The PCs that play devices, this one first.
export const playPcs = (st) => (st.computers?.cluster?.members || []).filter((m) => m.state !== 'removed' && m.plays_devices !== false).sort((a, b) => !!b.this - !!a.this);
// The PCs to offer a choice of their own ("Different on a PC"), given the choices made (`on`: by PC id): none with one PC,
// unless one was made while there were more. It still counts, so it must show.
export function ownChoicePcs(st, on) {
  const pcs = playPcs(st);
  const ids = Object.keys(on || {}).filter((id) => on[id]);
  if (pcs.length < 2 && !ids.length) return [];
  const all = st.computers?.cluster?.members || [];
  return pcs.concat(ids.filter((id) => !pcs.some((m) => m.id === id)).map((id) => ({ id, name: all.find((m) => m.id === id)?.name || 'A removed PC' })));
}
// The state as the players of another PC see it.
export const playersAt = (st, pc) => (!pc || pc === st.computers?.this?.id ? st : { ...st, players: st.players_on?.[pc] || { ...st.players, live: {}, assigned: {}, names: {}, unnumbered: [] } });
// Who has each slot now, 1..slots: {address, addresses, name, connected, pinned, held, lent_by} or null.
// From the service's live table; an older service only knows the pinned devices.
export function liveSlots(st) {
  const slots = st.players?.slots || 4;
  const live = st.players?.live;
  const assigned = st.players?.assigned || {};
  return Array.from({ length: slots }, (_, i) => {
    const n = i + 1;
    if (live) return live[n] || null;
    const a = assigned[n];
    if (!a) return null;
    const d = st.devices.find((x) => x.address === a);
    return { address: a, addresses: [a], name: d ? devLabel(d) : st.players?.names?.[n] || null, connected: !!d?.connected, pinned: true, held: !d?.connected, lent_by: null };
  });
}
// −100 to −40 dBm, the same scale as the Signal page's chart.
export function weakPct(dbmv) { return Math.max(0, Math.min(100, ((dbmv + 100) / 60) * 100)); }
