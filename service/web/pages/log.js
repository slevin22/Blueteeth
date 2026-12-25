import { store, emit, fetchServerLog } from '../api.js';
import { h, s, group, hhmmss } from '../dom.js';
import { diagnosticsButton, diagnosticsLine } from '../tools.js';
import { clusterServers } from '../scope.js';

// Another server's log is read every few seconds while it's shown here.
const POLL_MS = 3000;
let polled = null, timer = null;
function follow(id) {
  if (id !== polled) { polled = id; said = null; if (id) fetchServerLog(id); }
  if (timer || !id) return;
  timer = setInterval(() => {
    if (!polled || !/^#\/log\b/.test(location.hash)) { clearInterval(timer); timer = null; polled = null; return; }
    if (!document.hidden) fetchServerLog(polled);
  }, POLL_MS);
}

// "Log of": which server's lines are shown; null outside a cluster.
function serverPicker(servers, shown) {
  if (servers.length < 2) return null;
  return h('select', { class: 'fld', 'data-view': '', 'aria-label': 'Server', onchange: (e) => { store.ui.logServer = e.target.value; emit(); } },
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
  const shown = servers.find((m) => m.id === store.ui.logServer) || servers.find((m) => m.this) || null;
  const other = shown && !shown.this ? shown : null;
  follow(other ? other.id : null);
  const theirs = other && store.serverLog?.id === other.id ? store.serverLog : null;
  const all = other ? theirs?.lines || [] : store.log;
  const f = store.ui.logFilter, q = store.ui.logQuery.trim().toLowerCase();
  const pass = (l) => {
    if (f === 'problems' && l.level !== 'warn' && l.level !== 'error') return false;
    if (f === 'conn' && !/connect/i.test(l.text)) return false;
    return !q || (l.text + ' ' + l.source).toLowerCase().includes(q);
  };
  const lines = all.filter(pass).slice().reverse();
  return h('main', { class: 'main' },
    h('section', { class: 'panel c-br grow2', 'aria-labelledby': 'log-h' },
      h('div', { class: 'phead wrap gap12' }, h('h1', { id: 'log-h', class: 'h1' }, 'Log'), chip(), serverPicker(servers, shown),
        group({ label: 'Filter', view: true, value: f, onPick: (v) => { store.ui.logFilter = v; emit(); }, options: [['all', 'Everything'], ['conn', 'Connections'], ['problems', 'Problems']] }),
        h('input', { class: 'fld grow2', type: 'search', 'data-view': '', 'aria-label': 'Search the log', placeholder: 'Search the log', value: store.ui.logQuery,
          oninput: (e) => { store.ui.logQuery = e.target.value; emit(); } }),
        diagnosticsButton('Save diagnostics', shown?.id), servers.length > 1 ? diagnosticsButton('Save from all servers', 'all') : null, diagnosticsLine()),
      theirs?.error ? h('p', { class: 'sm', role: 'alert' }, 'Couldn’t read ' + other.name + '’s log: ' + theirs.error) : null,
      h('p', { class: 'sr', role: 'status' }, newest(lines[0])),
      h('div', { role: 'group', 'aria-label': 'Log lines', class: 'loglist' },
        lines.length ? lines.map((l) => {
          const [d, fill, stroke, kind] = ICON[l.level] || ICON.info;
          return h('div', { class: 'ln', 'data-key': 'l' + l.seq }, h('span', { class: 'muted' }, hhmmss(l.time)),
            s('svg', { width: 14, height: 14, viewBox: '0 0 14 14', class: 'lnicon', role: 'img', 'aria-label': kind }, s('path', { d, fill, stroke, 'stroke-width': 2 })),
            h('span', { class: 'muted ell' }, l.source), h('span', { class: 'wrapany' }, l.text));
        }) : h('p', { class: 'sm muted' }, all.length ? 'Nothing matches.' : other && !theirs?.read ? (theirs?.error ? '' : 'Reading ' + other.name + '’s log…') : 'No log lines yet.'))));
}
