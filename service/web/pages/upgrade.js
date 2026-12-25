// Upgrading Blueteeth itself (Settings → General, under "Check for new versions of Blueteeth"; docs/releases.md):
// this server, or every server of the cluster one after the other. The request only says "go"; how it goes is in
// state.update.upgrade: { why_not, one, all } (service/src/upgrade).
import { store, emit, upgrade } from '../api.js';
import { h, row, notice } from '../dom.js';

const DROPS = 'Controllers drop for a moment while a server restarts';

const WORDS = { waiting: 'Not yet', checking: 'Checking…', downloading: 'Downloading…', installing: 'Installing…', restarting: 'Restarting…', up_to_date: 'Up to date', done: 'Upgraded', failed: 'Failed', skipped: 'Skipped' };

function bar(percent, label) {
  const p = Math.max(0, Math.min(100, Math.round(percent || 0)));
  return h('span', { class: 'progbar', role: 'progressbar', 'aria-label': label, 'aria-valuemin': 0, 'aria-valuemax': 100, 'aria-valuenow': p },
    h('span', { style: { width: p + '%' } }));
}

const running = (one) => !!one && !['up_to_date', 'done', 'failed'].includes(one.state);

// This server's own upgrade, in a sentence.
function oneText(one) {
  const v = one.version ? 'Blueteeth ' + one.version : 'the new version';
  switch (one.state) {
    case 'checking': return 'Checking for a new version…';
    case 'up_to_date': return 'Up to date: Blueteeth ' + one.from + ' is the newest version.';
    case 'downloading': return 'Downloading ' + v + '…';
    case 'installing': return 'Installing ' + v + '. Blueteeth restarts, and this window comes back by itself.';
    case 'done': return 'Upgraded from Blueteeth ' + one.from + ' to ' + one.version + '.';
    default: return 'Not upgraded. ' + sentence(one.error || 'It failed');
  }
}

// Beside what is read out, not in it: it changes every second.
const percent = (n) => (n == null ? null : h('span', { 'aria-hidden': 'true' }, ' ' + n + ' %'));

const sentence = (text) => (/[.!?…]$/.test(text) ? text : text + '.');

function serverLine(s, running) {
  const word = s.state === 'waiting' && !running ? 'Not upgraded' : s.state === 'done' && s.version ? 'Upgraded to ' + s.version : WORDS[s.state] || s.state;
  const bad = s.state === 'failed';
  return h('li', { 'data-key': s.id }, h('b', null, s.name + (s.this ? ' (this server)' : s.client ? ' (client)' : '')), ': ',
    h('span', { class: bad ? 'bad' : null }, word + (s.why ? '. ' + sentence(s.why) : '')), s.state === 'downloading' ? percent(s.percent) : null);
}

function allStatus(all) {
  const failed = all.servers.find((s) => s.state === 'failed');
  const skipped = all.servers.some((s) => s.state === 'skipped');
  const say = all.running ? 'Upgrading every server and client, one at a time:'
    : failed ? 'Stopped at ' + failed.name + '. Those after it weren’t touched:'
      : skipped ? 'Finished, but some were skipped:' : 'Finished:';
  return h('div', { class: 'stack6', role: 'status' }, h('p', { class: 'sm nomar' }, say), h('ul', { class: 'plain stack6 sm' }, all.servers.map((s) => serverLine(s, all.running))));
}

function ask(which, members) {
  const all = which === 'all';
  const title = all ? 'Upgrade every server and client?' : 'Upgrade this server?';
  const text = all
    ? 'Each server, then each client, checks for a new version and installs it, one at a time and this server last. It stops at the first that fails, and skips any that is offline or too old for this. '
    : 'If there is a new version, it is downloaded and installed, and Blueteeth restarts. ';
  const close = () => { store.ui.upgradeAsk = null; };
  return h('div', { class: 'confirm', role: 'alertdialog', 'aria-label': title, 'aria-describedby': 'upgrade-why' },
    h('span', { id: 'upgrade-why' }, h('b', null, title + ' '), text + DROPS + '.',
      all && members.length ? ' Besides this server: ' + members.map((m) => m.name + (m.role === 'client' ? ' (client)' : '')).join(', ') + '.' : null),
    h('button', { type: 'button', class: 'act danger', onclick: () => { close(); upgrade(all); } }, all ? 'Upgrade all servers' : 'Upgrade'),
    h('button', { type: 'button', class: 'act', onclick: () => { close(); emit(); } }, 'Cancel'));
}

export function upgradeRow(st) {
  const u = st?.update?.upgrade;
  // A client is upgraded from one of the servers, as it is managed from there.
  if (!u || st.service?.role === 'client') return null;
  const cluster = !!st.computers?.cluster?.in_cluster;
  const { one, all } = u;
  const busy = running(one) || !!all?.running || !!store.ui.upgradeBusy;
  const open = (which) => () => { store.ui.upgradeAsk = which; store.ui.upgradeErr = null; emit(); };
  const members = (st.computers?.cluster?.members || []).filter((m) => !m.this);
  const asking = !busy && store.ui.upgradeAsk;
  // In a round that is under way or came later, this server is one of its lines.
  const inRound = all && (all.running || !one || all.at >= one.at);
  return row({ label: 'Upgrade Blueteeth',
    hint: 'Checks now, also while the daily check is off, and installs a newer version signed by Blueteeth’s release key. Settings and pairings are kept.',
    control: h('div', { class: 'stack6' },
      h('div', { class: 'wrap gap8' },
        h('button', { type: 'button', class: 'act', disabled: busy || !!u.why_not, title: u.why_not || null, onclick: open('one') }, 'Check now and upgrade…'),
        cluster ? h('button', { type: 'button', class: 'act', disabled: busy, onclick: open('all') }, 'Check now and upgrade all servers…') : null),
      cluster ? h('p', { class: 'note nomar' }, 'All servers includes the cluster’s clients.') : null,
      asking ? ask(asking, members) : null,
      u.why_not ? notice('This server can’t upgrade itself: ' + sentence(u.why_not) + ' Upgrade it by hand.', 'info') : null,
      store.ui.upgradeErr ? h('p', { class: 'bad sm nomar', role: 'alert' }, sentence(store.ui.upgradeErr)) : null,
      inRound ? allStatus(all) : one ? h('p', { class: 'sm nomar' + (one.state === 'failed' ? ' bad' : ''), role: 'status' }, oneText(one), one.state === 'downloading' ? percent(one.percent || 0) : null) : null,
      one?.state === 'downloading' ? bar(one.percent, 'Downloaded') : null) });
}
