// Diagnose → Capture: every step of every Bluetooth connection, on all servers and their nodes together, and what
// became of each try (service: web/capture.rs; firmware/src/bt_capture.c). It runs on with the page closed.
import { store, emit, readCapture, setCapture } from '../api.js';
import { h, s, group, notice, errorLine, mark, devLabel, nodeName } from '../dom.js';
import { clusterServers } from '../scope.js';
import { download } from '../tools.js';

const EVERY = 2000;                 // ms between asking for what's new
const LENGTHS = [[120, '2 min'], [600, '10 min'], [3600, '1 hour']];
const MOST = 600;                   // rows drawn at once
const KEPT = 4000;                  // steps kept for each server, as the service does

// ---------- what each server captured ----------
// By server id ('' outside a cluster): { started, last, log, steps, lines, attempts, nodes, running, leftAt, lost, error }
let got = {};
let timer = null, busy = false, failed = [];
const asking = new Set();
const fresh = () => ({ started: null, last: 0, log: 0, steps: [], lines: [], attempts: [], nodes: [], running: false, leftAt: 0, lost: 0, error: null, read: false });

function servers() {
  const all = clusterServers();
  return all.length ? all : [{ id: '', this: true, name: 'This PC', state: 'ok' }];
}
const pathId = (m) => (m.this ? '' : m.id);

async function read(m) {
  if (asking.has(m.id)) return;
  asking.add(m.id);
  let had = got[m.id] || fresh();
  try {
    let r = await readCapture(pathId(m), had.last, had.log);
    // A new capture, or the service was restarted: from its start.
    if (r.started_ms !== had.started && had.last + had.log > 0) { had = fresh(); r = await readCapture(pathId(m), 0, 0); }
    got[m.id] = { started: r.started_ms, last: r.last, log: r.log_last, steps: had.steps.concat(r.steps).slice(-KEPT), lines: had.lines.concat(r.log).slice(-KEPT),
      attempts: r.attempts, nodes: r.nodes, running: r.running, leftAt: Date.now() + r.left_ms, lost: r.lost, error: null, read: true };
  } catch (e) {
    got[m.id] = { ...had, running: false, error: e.status === 404 || e.status === 403 ? 'it needs a newer Blueteeth' : e.message || String(e) };
  }
  asking.delete(m.id);
  emit();
}
const readAll = () => servers().filter((m) => m.state !== 'away').forEach(read);

function follow() {
  if (timer) return;
  readAll();
  timer = setInterval(() => {
    if (!/^#\/capture\b/.test(location.hash)) { clearInterval(timer); timer = null; return; }
    if (!document.hidden) readAll();
  }, EVERY);
}

async function run(seconds) {
  busy = true; failed = []; emit();
  await Promise.all(servers().filter((m) => m.state !== 'away').map(async (m) => {
    try { await setCapture(pathId(m), seconds); } catch (e) { failed.push(m.name + ' (' + (e.status === 404 || e.status === 403 ? 'needs a newer Blueteeth' : e.message || e) + ')'); }
  }));
  busy = false;
  readAll();
  emit();
}

// ---------- in words ----------
const clock = (ms) => {
  const d = new Date(ms), two = (n) => String(n).padStart(2, '0');
  return two(d.getHours()) + ':' + two(d.getMinutes()) + ':' + two(d.getSeconds()) + '.' + String(d.getMilliseconds()).padStart(3, '0');
};
const who = (st, address) => {
  if (!address) return '';
  const d = (st.devices || []).find((x) => x.address === address);
  return d ? devLabel(d) : address;
};
const left = (ms) => { const sec = Math.max(0, Math.round(ms / 1000)); return sec >= 60 ? Math.ceil(sec / 60) + ' min' : sec + ' s'; };

// All servers' steps (and log lines) as one list, by time.
function together(st, all) {
  return all.flatMap((m) => {
    const g = got[m.id];
    if (!g) return [];
    return g.steps.map((x) => ({ key: m.id + 's' + x.number, at: x.at_ms, server: m.name, node: nodeName(st, x.node) || x.node, address: x.address, text: x.text, bad: x.bad, raw: x.raw }))
      .concat(g.lines.map((l) => ({ key: m.id + 'l' + l.seq, at: Date.parse(l.time), server: m.name, node: m.name, log: true, text: l.text, bad: l.level !== 'info' })));
  }).sort((a, b) => a.at - b.at);
}
function tries(st, all) {
  return all.flatMap((m) => (got[m.id]?.attempts || []).map((a) => ({ ...a, server: m.name, key: m.id + a.node + a.address + a.at_ms, nodeText: nodeName(st, a.node) || a.node })))
    .sort((a, b) => b.at_ms - a.at_ms);
}
const way = (a) => (a.le ? 'connected through ' : a.called ? 'called ' : 'was called by ') + a.nodeText;

function save(st, all, rows, list) {
  const away = all.filter((m) => !got[m.id]?.read || got[m.id].error);
  const lines = ['Blueteeth connection capture', 'Saved ' + new Date().toISOString() + '; times are this PC’s time zone, by each server’s clock', ''];
  for (const m of all) {
    const g = got[m.id];
    lines.push('Server ' + m.name + ': ' + (away.includes(m) ? 'not included: ' + (g?.error || 'it is offline') : g.steps.length + ' steps' + (g.lost ? ', ' + g.lost + ' lost' : '')));
    for (const n of g?.nodes || []) lines.push('  node ' + (nodeName(st, n.serial) || n.serial) + ' (' + n.serial + '): ' + (!n.connected ? 'offline' : n.takes_part ? 'taking part' : 'not taking part: older firmware'));
  }
  lines.push('', '== What became of each try ==');
  for (const a of list) lines.push(clock(a.at_ms) + '  ' + who(st, a.address) + ' [' + a.address + '] ' + way(a) + ' (' + a.server + '): ' + a.outcome);
  lines.push('', '== Every step ==');
  for (const r of rows) lines.push(clock(r.at) + '  ' + (r.log ? 'log ' + r.server : r.node + ' (' + r.server + ')') + '  ' + (r.address ? '[' + r.address + '] ' : '') + r.text + (r.raw ? '  {' + r.raw + '}' : ''));
  const t = new Date().toISOString();
  download('Blueteeth capture ' + t.slice(0, 10) + ' ' + t.slice(11, 13) + t.slice(14, 16) + '.txt', lines.join('\n') + '\n');
}

// ---------- the page ----------
export default function capture({ chip }) {
  follow();
  const st = store.state, ui = store.ui;
  const all = servers();
  const online = all.filter((m) => m.state !== 'away');
  const running = online.filter((m) => got[m.id]?.running);
  const until = Math.max(0, ...running.map((m) => got[m.id].leftAt));
  const started = all.some((m) => got[m.id]?.started);
  const length = ui.capFor || 600;
  const rows = together(st, all), list = tries(st, all);

  const known = [...new Set(list.map((a) => a.address).concat(rows.map((r) => r.address)).filter(Boolean))];
  const about = known.includes(ui.capDev) ? ui.capDev : '';
  const show = ui.capShow || 'all';
  const name = about ? who(st, about).toLowerCase() : '';
  const shown = rows.filter((r) => (show !== 'bad' || r.bad) && (show !== 'steps' || !r.log)
    && (!about || r.address === about || (r.log && (r.text.includes(about) || r.text.toLowerCase().includes(name)))));
  const shownTries = list.filter((a) => !about || a.address === about);

  // Who can't take part, so an empty list isn't taken for "nothing called".
  const old = all.flatMap((m) => (got[m.id]?.nodes || []).filter((n) => n.connected && !n.takes_part).map((n) => nodeName(st, n.serial) || n.serial));
  const away = all.filter((m) => m.state === 'away').map((m) => m.name);
  const errors = online.filter((m) => got[m.id]?.error);
  const lost = all.reduce((n, m) => n + (got[m.id]?.lost || 0), 0);

  return h('main', { class: 'main' },
    h('section', { class: 'panel', 'aria-labelledby': 'cp-h' },
      h('div', { class: 'phead wrap gap12' }, h('h1', { id: 'cp-h', class: 'h1' }, 'Capture'), chip(),
        running.length ? null : group({ label: 'How long', view: true, value: length, options: LENGTHS, onPick: (v) => { ui.capFor = v; emit(); } }),
        running.length ? h('button', { type: 'button', class: 'act', disabled: busy, onclick: () => run(0) }, 'Stop')
          : h('button', { type: 'button', class: 'pri', disabled: busy, onclick: () => run(length) }, busy ? 'Starting…' : 'Start capture'),
        h('button', { type: 'button', class: 'act', disabled: !started, onclick: () => save(st, all, rows, list) }, 'Save')),
      h('p', { class: 'nomar', role: 'status' }, running.length
        ? 'Capturing on ' + (online.length > 1 ? running.length + ' of ' + all.length + ' servers' : 'this PC') + ', ' + left(until - Date.now()) + ' left. Now wake or connect the controller. You can close this page meanwhile.'
        : 'Records every step when a controller connects, fails to, or drops, on all your servers and nodes. Start it, then wake the controller that gives trouble. Starting again clears the last one.'),
      h('p', { class: 'sm muted nomar' }, 'No keys and nothing you press or type. It does hold your devices’ addresses and the servers’ log lines from that time.'),
      failed.length ? errorLine('Not on every server', failed.join(', ')) : null,
      errors.map((m) => errorLine('Couldn’t read ' + m.name, got[m.id].error)),
      away.length ? notice('Offline, so not captured: ' + away.join(', ') + '.') : null,
      old.length ? notice('Not taking part until updated under Nodes → Set up and update: ' + old.join(', ') + '.') : null,
      lost ? notice(lost + ' steps were lost because too much happened at once.') : null),
    started ? h('section', { class: 'panel', 'aria-labelledby': 'ct-h' },
      h('div', { class: 'phead wrap' }, h('h2', { id: 'ct-h', class: 'h2' }, 'What became of each try'),
        known.length > 1 || about ? h('label', { class: 'inl push' }, h('span', { class: 'sm muted' }, 'About'),
          h('select', { class: 'fld', 'data-view': '', 'aria-label': 'About which device', onchange: (e) => { ui.capDev = e.target.value; emit(); } },
            h('option', { value: '', selected: !about }, 'Every device'), known.map((a) => h('option', { value: a, selected: a === about }, who(st, a))))) : null),
      shownTries.length ? h('ol', { class: 'tl' }, shownTries.map((a) => h('li', { 'data-key': 't' + a.key },
        h('span', { class: 'mono sm muted' }, clock(a.at_ms).slice(0, 8)), mark(a.good ? 'live' : a.good === false ? 'weak' : 'asleep'),
        h('div', null, h('p', { class: 'nomar wrapany' }, h('b', null, who(st, a.address)), ' ' + way(a) + (all.length > 1 ? ' (' + a.server + ')' : '')),
          h('p', { class: 'sm nomar ' + (a.good === false ? 'bad' : 'muted') }, a.outcome.charAt(0).toUpperCase() + a.outcome.slice(1) + '.')))))
        : h('p', { class: 'sm muted nomar' }, running.length ? 'No controller has tried to connect yet. If you woke one and nothing shows here, no node heard it call.' : 'No controller tried to connect.')) : null,
    started ? h('section', { class: 'panel c-br grow2', 'aria-labelledby': 'cs-h' },
      h('div', { class: 'phead wrap' }, h('h2', { id: 'cs-h', class: 'h2' }, 'Every step'),
        group({ label: 'Show', view: true, value: show, options: [['all', 'Steps and log'], ['steps', 'Steps'], ['bad', 'Problems']], onPick: (v) => { ui.capShow = v; emit(); } })),
      shown.length > MOST ? h('p', { class: 'sm muted' }, 'The newest ' + MOST + ' of ' + shown.length + '. Save holds them all.') : null,
      h('div', { role: 'group', 'aria-label': 'Steps', class: 'loglist' }, shown.length ? shown.slice(-MOST).reverse().map((r) => h('div', { class: 'ln cap', 'data-key': r.key },
        h('span', { class: 'muted' }, clock(r.at)),
        s('svg', { width: 14, height: 14, viewBox: '0 0 14 14', class: 'lnicon', role: 'img', 'aria-label': r.bad ? 'problem' : r.log ? 'log line' : 'step' },
          s('path', r.bad ? { d: 'M7 1l6 11H1z', fill: 'var(--changed)' } : r.log ? { d: 'M2 4h10M2 7h10M2 10h6', stroke: 'var(--muted)', 'stroke-width': 1.5, fill: 'none' } : { d: 'M7 4a3 3 0 1 0 0 6a3 3 0 1 0 0-6', fill: 'var(--live)' })),
        h('span', { class: 'ell', title: r.server }, r.node), h('span', { class: 'muted ell', title: r.address || '' }, r.log ? 'Log' : who(st, r.address)), h('span', { class: 'wrapany' }, r.text)))
        : h('p', { class: 'sm muted' }, rows.length ? 'Nothing matches.' : 'Nothing yet.'))) : null);
}
