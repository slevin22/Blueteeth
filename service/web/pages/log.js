import { store, emit, fetchServerLog } from '../api.js';
import { h, s, group, hhmmss } from '../dom.js';
import { diagnosticsButton, diagnosticsLine } from '../tools.js';
import { softwareNodeLogs, fetchNodeLogList, fetchNodeLog, shownNodeLog } from '../node-logs.js';
import { clusterServers } from '../scope.js';

// What is shown here of other servers and software nodes is read every few seconds.
const POLL_MS = 3000;
const NOTHING = { servers: [], node: null };
let polled = NOTHING; // servers: the ids whose logs are read; node: the software node whose own log is
let listed = []; // the ids asked for their software nodes since the page was opened
let view = null, timer = null;

function poll() {
  polled.servers.forEach(fetchServerLog);
  if (polled.node) fetchNodeLog(polled.node);
}

function stop() {
  clearInterval(timer);
  timer = null;
  polled = NOTHING;
  listed = [];
}

// picked: what the picker shows; wanted: as `polled`; lists: the ids to ask for their software nodes, once each.
function follow(picked, wanted, lists) {
  if (picked !== view) { view = picked; said = null; }
  lists.filter((id) => !listed.includes(id)).forEach((id) => { listed.push(id); fetchNodeLogList(id); });
  wanted.servers.filter((id) => !polled.servers.includes(id)).forEach(fetchServerLog);
  if (wanted.node && wanted.node.value !== polled.node?.value) fetchNodeLog(wanted.node);
  polled = wanted;
  timer ??= setInterval(() => {
    if (!/^#\/log\b/.test(location.hash)) stop();
    else if (!document.hidden) poll();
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

// What the picker has chosen: a software node's own log, every server's (`merged`), or one server's (`shown`).
function chosen(servers, nodes) {
  const node = nodes.find((n) => n.value === store.ui.logServer) || null;
  if (node) return { node, merged: false, shown: servers.find((m) => m === node.server) || null };
  if (store.ui.logServer === ALL && servers.length > 1) return { node, merged: true, shown: null };
  return { node, merged: false, shown: servers.find((m) => m.id === store.ui.logServer) || servers.find((m) => m.this) || null };
}

const isAway = (server) => server.state === 'away';

function serverOptions(servers, { node, merged, shown }) {
  if (servers.length < 2) return h('option', { value: '', selected: !node }, 'This PC');
  const name = (m) => (m.this ? 'This PC (' + m.name + ')' : m.name) + (isAway(m) ? ', offline' : '');
  return [h('option', { value: ALL, selected: merged }, 'All servers'),
    servers.map((m) => h('option', { value: m.id, selected: !node && m === shown, disabled: isAway(m) && m !== shown }, name(m)))];
}

function nodeOptions(servers, nodes, { node }) {
  const name = (n) => n.name + (servers.length > 1 ? ', on ' + n.server.name : '');
  return h('optgroup', { label: 'Software nodes' },
    nodes.map((n) => h('option', { value: n.value, selected: n === node, disabled: isAway(n.server) && n !== node }, name(n))));
}

// Whose log is shown; null with only one to show.
function logPicker(servers, nodes, choice) {
  if (servers.length < 2 && !nodes.length) return null;
  return h('select', { class: 'fld', 'data-view': '', 'aria-label': 'Whose log', onchange: (e) => { store.ui.logServer = e.target.value; emit(); } },
    serverOptions(servers, choice), nodes.length ? nodeOptions(servers, nodes, choice) : null);
}

// Why no line of a software node's log is shown.
function noNodeLines(node, log) {
  if (log?.error) return '';
  if (!log) return 'Reading ' + node.name + '’s log…';
  return log.lines.length ? 'Nothing matches.' : 'No log lines yet.';
}

// A software node's own log, newest first: its program's text as it is.
function nodeLines(node) {
  const log = shownNodeLog(node);
  const query = store.ui.logQuery.trim().toLowerCase();
  const found = (log?.lines || []).filter((l) => l.text.toLowerCase().includes(query));
  const lines = found.slice(-MOST).reverse();
  return [
    h('p', { class: 'sm muted' }, 'What ' + node.name + '’s own program writes, newest first, with Bluetooth’s status codes. Its lines have no times.'),
    isAway(node.server) ? h('p', { class: 'sm muted' }, node.server.name + ' is offline, so this isn’t up to date.') : null,
    log?.error ? h('p', { class: 'sm', role: 'alert' }, 'Couldn’t read ' + node.name + '’s log: ' + log.error) : null,
    found.length > MOST ? h('p', { class: 'sm muted' }, 'The newest ' + MOST + ' of ' + found.length + ' lines. Search to find older ones.') : null,
    h('div', { role: 'group', 'aria-label': 'Log lines', class: 'loglist' },
      lines.map((l) => h('div', { class: 'ln own', 'data-key': node.value + '-' + l.seq }, h('span', { class: 'wrapany' }, l.text))),
      lines.length ? null : h('p', { class: 'sm muted' }, noNodeLines(node, log))),
  ];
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
  const nodes = softwareNodeLogs(servers), choice = chosen(servers, nodes);
  const { node, merged, shown } = choice;
  const idOf = (m) => (m.this ? '' : m.id);
  const online = servers.filter((m) => !isAway(m));
  // An offline server keeps the lines read before it went.
  const others = (merged ? servers : [node ? null : shown]).filter((m) => m && !m.this);
  follow(node ? node.value : merged ? ALL : shown?.id,
    { servers: others.filter((m) => !isAway(m) || !merged).map((m) => m.id), node: node && !isAway(node.server) ? node : null },
    servers.length ? online.map(idOf) : ['']);
  const listError = (m) => store.nodeLogLists?.[idOf(m)]?.error;
  const unlisted = (servers.length ? online : [{ name: 'this PC', this: true }]).filter(listError);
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
      h('div', { class: 'phead wrap gap12' }, h('h1', { id: 'log-h', class: 'h1' }, 'Log'), chip(), logPicker(servers, nodes, choice),
        node ? null : group({ label: 'Filter', view: true, value: f, onPick: (v) => { store.ui.logFilter = v; emit(); }, options: [['all', 'Everything'], ['conn', 'Connections'], ['problems', 'Problems']] }),
        h('input', { class: 'fld grow2', type: 'search', 'data-view': '', 'aria-label': 'Search the log', placeholder: 'Search the log', value: store.ui.logQuery,
          oninput: (e) => { store.ui.logQuery = e.target.value; emit(); } }),
        merged ? null : diagnosticsButton('Save diagnostics', shown?.id), servers.length > 1 ? diagnosticsButton('Save from all servers', 'all') : null, diagnosticsLine()),
      unlisted.map((m) => h('p', { class: 'sm muted' }, 'Couldn’t ask ' + m.name + ' for its software nodes’ logs: ' + listError(m))),
      node ? nodeLines(node) : [failing.map((m) => h('p', { class: 'sm', role: 'alert' }, 'Couldn’t read ' + m.name + '’s log: ' + readOf(m).error)),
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
        }) : h('p', { class: 'sm muted' }, all.length ? 'Nothing matches.' : waiting.length ? 'Reading ' + waiting.map((m) => m.name).join(', ') + '…' : failing.length ? '' : 'No log lines yet.'))]));
}
