import { store, emit, fetchServerLog } from '../api.js';
import { h, s, group, hhmmss } from '../dom.js';
import { diagnosticsButton, diagnosticsLine } from '../tools.js';
import { clusterServers } from '../scope.js';

// Other servers' logs are read every few seconds while they're shown here (ids: whose).
const POLL_MS = 3000;
let polled = [], view = null, timer = null;
function follow(picked, ids) {
  if (picked !== view) { view = picked; said = null; }
  ids.filter((id) => !polled.includes(id)).forEach(fetchServerLog);
  polled = ids;
  if (timer || !ids.length) return;
  timer = setInterval(() => {
    if (!polled.length || !/^#\/log\b/.test(location.hash)) { clearInterval(timer); timer = null; polled = []; return; }
    if (!document.hidden) polled.forEach(fetchServerLog);
  }, POLL_MS);
}

// The most lines drawn at once: every server keeps 500.
const MOST = 1000;
const ALL = 'all';

// Every shown server's lines as one log, by time; each with its server's name.
function together(servers) {
  return servers.flatMap((m) => (m.this ? store.log : store.serverLogs?.[m.id]?.lines || []).map((l) => ({ ...l, server: m.name, key: m.id + '-' + l.seq })))
    .sort((a, b) => Date.parse(a.time) - Date.parse(b.time)); // a stable sort: one server's lines stay in order
}

// Which server's lines are shown, or all together; null outside a cluster.
function serverPicker(servers, shown) {
  if (servers.length < 2) return null;
  return h('select', { class: 'fld', 'data-view': '', 'aria-label': 'Server', onchange: (e) => { store.ui.logServer = e.target.value; emit(); } },
    h('option', { value: ALL, selected: !shown }, 'All servers'),
    servers.map((m) => h('option', { value: m.id, selected: m === shown, disabled: m.state === 'away' && m !== shown },
      (m.this ? 'This PC (' + m.name + ')' : m.name) + (m.state === 'away' ? ', offline' : ''))));
}

const ICON = {
  info: ['M7 3v1M7 6v5', 'none', 'var(--muted)', 'information'],
  warn: ['M7 1l6 11H1z', 'var(--changed)', 'none', 'warning'],
  error: ['M3 3l8 8M11 3l-8 8', 'none', 'var(--failed)', 'problem'],
};

// The newest line for a screen reader, at most every few seconds: a busy log read out as it comes would never end.
const SAY_MS = 5000;
let said = null; // { seq, text, at }
function newest(l) {
  if (!said) said = { seq: l ? l.seq : null, text: '', at: Date.now() }; // what was there already isn't news
  else if (l && l.seq !== said.seq && Date.now() - said.at >= SAY_MS) said = { seq: l.seq, text: l.text, at: Date.now() };
  return said.text;
}

export default function log({ chip }) {
  const servers = clusterServers();
  const merged = store.ui.logServer === ALL && servers.length > 1;
  const shown = merged ? null : servers.find((m) => m.id === store.ui.logServer) || servers.find((m) => m.this) || null;
  // An offline server keeps the lines read before it went.
  const others = (merged ? servers : [shown]).filter((m) => m && !m.this);
  follow(merged ? ALL : shown?.id, others.filter((m) => m.state !== 'away' || !merged).map((m) => m.id));
  const readOf = (m) => store.serverLogs?.[m.id];
  const all = merged ? together(servers) : others.length ? readOf(others[0])?.lines || [] : store.log;
  const offline = merged ? others.filter((m) => m.state === 'away') : [];
  const failing = others.filter((m) => !offline.includes(m) && readOf(m)?.error);
  const waiting = others.filter((m) => !offline.includes(m) && !readOf(m));
  const f = store.ui.logFilter, q = store.ui.logQuery.trim().toLowerCase();
  const pass = (l) => {
    if (f === 'problems' && l.level !== 'warn' && l.level !== 'error') return false;
    if (f === 'conn' && !/connect/i.test(l.text)) return false;
    return !q || (l.text + ' ' + l.source + ' ' + (l.server || '')).toLowerCase().includes(q);
  };
  const found = all.filter(pass);
  const lines = found.slice(-MOST).reverse();
  return h('main', { class: 'main' },
    h('section', { class: 'panel c-br grow2', 'aria-labelledby': 'log-h' },
      h('div', { class: 'phead wrap gap12' }, h('h1', { id: 'log-h', class: 'h1' }, 'Log'), chip(), serverPicker(servers, shown),
        group({ label: 'Filter', view: true, value: f, onPick: (v) => { store.ui.logFilter = v; emit(); }, options: [['all', 'Everything'], ['conn', 'Connections'], ['problems', 'Problems']] }),
        h('input', { class: 'fld grow2', type: 'search', 'data-view': '', 'aria-label': 'Search the log', placeholder: 'Search the log', value: store.ui.logQuery,
          oninput: (e) => { store.ui.logQuery = e.target.value; emit(); } }),
        merged ? null : diagnosticsButton('Save diagnostics', shown?.id), servers.length > 1 ? diagnosticsButton('Save from all servers', 'all') : null, diagnosticsLine()),
      failing.map((m) => h('p', { class: 'sm', role: 'alert' }, 'Couldn’t read ' + m.name + '’s log: ' + readOf(m).error)),
      offline.length ? h('p', { class: 'sm muted' }, 'Offline, so not up to date here: ' + offline.map((m) => m.name).join(', ') + '.') : null,
      found.length > MOST ? h('p', { class: 'sm muted' }, 'The newest ' + MOST + ' of ' + found.length + ' lines. Search or filter to find older ones.') : null,
      h('p', { class: 'sr', role: 'status' }, newest(lines[0])),
      h('div', { role: 'group', 'aria-label': 'Log lines', class: 'loglist' },
        lines.length ? lines.map((l) => {
          const [d, fill, stroke, kind] = ICON[l.level] || ICON.info;
          return h('div', { class: 'ln' + (merged ? ' of' : ''), 'data-key': 'l' + (l.key || l.seq) }, h('span', { class: 'muted' }, hhmmss(l.time)),
            s('svg', { width: 14, height: 14, viewBox: '0 0 14 14', class: 'lnicon', role: 'img', 'aria-label': kind }, s('path', { d, fill, stroke, 'stroke-width': 2 })),
            merged ? h('span', { class: 'ell', title: l.server }, l.server) : null,
            h('span', { class: 'muted ell' }, l.source), h('span', { class: 'wrapany' }, l.text));
        }) : h('p', { class: 'sm muted' }, all.length ? 'Nothing matches.' : waiting.length ? 'Reading ' + waiting.map((m) => m.name).join(', ') + '…' : failing.length ? '' : 'No log lines yet.'))));
}
