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

// Update `old` in place so it matches `neu`, keeping focus, caret, scroll and open <details>.
export function morph(old, neu) {
  syncAttrs(old, neu);
  const ok = Array.from(old.childNodes);
  const nk = Array.from(neu.childNodes);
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
    if (o.nodeType === 3) { if (o.nodeValue !== n.nodeValue) o.nodeValue = n.nodeValue; continue; }
    if (o.nodeType === 1) morph(o, n);
  }
  const tag = old.nodeName;
  if (tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA') {
    if (old !== document.activeElement && !old.hasAttribute('data-keep')) {
      if (old.value !== neu.value) old.value = neu.value;
      if (old.checked !== neu.checked) old.checked = neu.checked;
    }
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
  return notice('Blueteeth couldn’t make its data folder (`%ProgramData%\\Blueteeth`) private. Other people who use this PC may be able to read its keys and settings there, or plant files in it. The Log page says what went wrong.', 'warn');
}

// Shown on Home and the Firmware page when the once-a-day check (Settings → General) found a newer Blueteeth
// in a manifest signed by the release key (state.update.available; docs/releases.md). Installing it is asked for
// in Settings → General (pages/upgrade.js); a client's window can't.
export function updateNotice(st) {
  const a = st?.update?.available;
  if (!a || typeof a.version !== 'string') return null;
  const link = typeof a.notes_url === 'string' && /^https:\/\//.test(a.notes_url)
    ? h('a', { class: 'link', href: a.notes_url, target: '_blank', rel: 'noopener noreferrer' }, 'What’s new') : null;
  return h('div', { class: 'notice info', role: 'note' },
    h('span', null, 'Blueteeth ' + a.version + ' is available (this PC has ' + (st.update.current || 'an older version') + '). ', link,
      st.service?.role === 'client' ? null : [link ? ' · ' : null, h('a', { class: 'link', href: '#/settings' }, 'Upgrade in Settings')]));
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

// One settings row: label | control | hint.
export function row({ label, forId, control, hint }) {
  return h('div', { class: 'set' },
    forId ? h('label', { for: forId }, label) : h('span', { class: 'sl' }, label),
    control,
    hint ? h('span', { class: 'hint' }, hint) : null);
}

// Nothing until something is changed (an "All saved" before any edit says nothing); idleText for a page
// that needs to say something else, such as "Not available yet".
export function savedBadge(store, key, idleText) {
  const st = store.saved[key];
  const idle = idleText ?? '';
  let kind = 'ok', text = idle, mark = idle ? checkIcon() : null;
  if (st && st.state === 'saving') { kind = 'busy'; text = 'Saving…'; mark = h('span', { class: 'spin', 'aria-hidden': 'true' }); }
  else if (st && st.state === 'error') { kind = 'bad'; text = "Couldn't save: " + st.msg; mark = triIcon(14); }
  else if (st && st.state === 'saved' && Date.now() - st.at < 8000) {
    mark = checkIcon();
    if (st.applies === 'stored') text = 'Saved · not used yet';
    else if (st.applies === 'service_restart') text = 'Saved · applies on restart';
    else {
      const when = { now: 'now', conn: 'next connect', restart: 'node restart' }[st.applies] || st.applies || 'now';
      text = 'Saved · applies ' + (when === 'now' ? 'now' : 'at ' + when);
    }
  }
  else if (st && st.state === 'saved') { text = 'All saved'; mark = checkIcon(); }
  return h('span', { class: 'saved ' + kind, role: 'status', 'aria-live': 'polite' }, mark, text);
}

export function mark(kind) { return h('span', { class: 'mark ' + kind, 'aria-hidden': 'true' }); }

export function hhmm(iso) {
  const d = new Date(iso);
  return isNaN(d) ? '' : d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hour12: false });
}
export function hhmmss(iso) {
  const d = new Date(iso);
  return isNaN(d) ? '' : d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false });
}
export function dbm(v) { return v == null ? '—' : '−' + Math.abs(Math.round(v)) + ' dBm'; }
export function pct(v) { return v == null ? '—' : Math.round(v) + ' %'; }
export function num(v, unit, digits = 1) { return v == null ? '—' : (Number.isInteger(v) ? v : v.toFixed(digits)) + (unit ? ' ' + unit : ''); }

// ---------- data helpers ----------
export function devLabel(d) { return d.label || d.settings?.name || d.name || d.address; }
export function nodeBySerial(st, serial) { return st.nodes.find((n) => n.serial === serial); }
// The nodes, without the links of main Blueteeth computers that use this PC (they're no boards: no node actions).
export function realNodes(st) { return st.nodes.filter((n) => !n.computer); }
export function nodeName(st, serial) {
  if (!serial) return null;
  const n = nodeBySerial(st, serial);
  return n ? (n.name || '…' + String(n.serial || '').slice(-4)) : '…' + String(serial).slice(-4);
}
export function isPad(d) { return !/keyboard|mouse|master/i.test((d.family || '') + ' ' + (d.name || '')); }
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
// The number a device is given on a PC (service/src/web/settings.rs): that PC's own, else the one for every PC.
export const playerOn = (d, pc) => d.settings?.player_on?.[pc] || d.settings?.player || 'auto';
// The PCs that play devices, this one first.
export const playPcs = (st) => (st.computers?.cluster?.members || []).filter((m) => m.state !== 'removed' && m.plays_devices !== false).sort((a, b) => !!b.this - !!a.this);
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
