// Settings that can differ per server, in a cluster (docs/clustering.md "Per-server settings").
// Pages with such settings show "Change settings for" at the top: the whole cluster (the default) or one server.
// Every server's window shows the same choices and values: each server keeps the cluster's per-server table.
// Outside a cluster nothing changes: the setting is this PC's, saved as before.
import { store, emit, setPerServer } from './api.js';
import { h } from './dom.js';

const DEFAULT = 'default';

// The cluster as the window draws per-server settings, or null outside one.
function cluster() {
  const cl = store.state?.computers?.cluster;
  return cl?.in_cluster && cl.per_server ? cl : null;
}

// The servers, this PC first, then by name.
function members(cl) {
  return (cl.members || []).filter((m) => m.state !== 'removed')
    .sort((a, b) => (b.this ? 1 : 0) - (a.this ? 1 : 0) || String(a.name).localeCompare(String(b.name)));
}

// The cluster's servers for a page that shows one of them at a time (the Log page); [] outside a cluster.
export function clusterServers() {
  const cl = cluster();
  return cl ? members(cl) : [];
}

const nameOf = (m) => (m.this ? 'This PC' : m.name);

// The picked server's id, or 'default' for the whole cluster (also when the picked one has left).
function picked(cl) {
  const s = store.ui.scope || DEFAULT;
  return s === DEFAULT || members(cl).some((m) => m.id === s) ? s : DEFAULT;
}

const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);

// The name of the server picked, if it isn't this PC: for a setting each server changes only for itself.
export function otherServer() {
  const cl = cluster();
  const m = cl && members(cl).find((x) => x.id === picked(cl));
  return m && !m.this ? m.name : null;
}

// "Change settings for" with the whole cluster and each server; null outside a cluster.
export function scopePicker(where) {
  const cl = cluster();
  if (!cl) return null;
  const s = picked(cl);
  const m = members(cl).find((x) => x.id === s);
  const id = 'scope-' + where;
  return h('div', { class: 'scope' },
    h('label', { for: id, class: 'lbl' }, 'Change settings for'),
    h('select', { id, class: 'fld', 'data-view': '', onchange: (e) => { store.ui.scope = e.target.value; emit(); } },
      h('option', { value: DEFAULT, selected: s === DEFAULT }, 'The whole cluster'),
      members(cl).map((x) => h('option', { value: x.id, selected: s === x.id },
        (x.this ? 'This PC (' + x.name + ')' : x.name) + (x.state === 'away' ? ', offline' : '')))),
    h('span', { class: 'note nomar' }, s === DEFAULT
      ? 'Settings marked “Per server” change for every server without its own value.'
      : 'Settings marked “Per server” change only for ' + nameOf(m) + '; the rest are the same on every server.'));
}

// One per-server setting as the picker shows it: { value, onPick, tag } for the page's own control and layout.
// mine/setMine: this PC's value and saving it, used outside a cluster. tag says whose value it is (null outside
// a cluster) and, for a server with its own, offers going back to the cluster default.
export function scoped(path, mine, setMine) {
  const cl = cluster();
  const ps = cl?.per_server;
  if (!ps || !ps.fields?.includes(path)) return { value: mine, onPick: setMine, tag: null };
  const def = path in ps.defaults ? ps.defaults[path] : mine;
  const s = picked(cl);
  const all = members(cl);
  if (s === DEFAULT) {
    const own = all.filter((m) => path in (ps.servers[m.id] || {}));
    return {
      value: def,
      onPick: (v) => setPerServer(DEFAULT, path, v),
      // The picker above says what "Per server" means; only a server that differs is worth a line of its own.
      tag: h('span', { class: 'pstag' }, h('b', null, 'Per server'),
        own.length ? ' · ' + own.map(nameOf).join(', ') + (own.length === 1 ? ' has its own' : ' have their own') : null),
    };
  }
  const m = all.find((x) => x.id === s);
  const theirs = ps.servers[s] || {};
  const has = path in theirs;
  return {
    value: has ? theirs[path] : def,
    onPick: (v) => { if (has || !same(v, def)) setPerServer(s, path, v); },
    tag: h('span', { class: 'pstag' + (has ? ' own' : '') }, h('b', null, 'Per server'),
      has ? ' · ' + nameOf(m) + '’s own value ' : ' · the cluster default; change it to give ' + nameOf(m) + ' its own',
      has ? h('button', { type: 'button', class: 'act sm', 'aria-label': 'Use the cluster default on ' + nameOf(m), onclick: () => setPerServer(s, path, null) }, 'Use the cluster default') : null),
  };
}
