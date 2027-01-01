// Rebalancing nodes (docs/clustering.md, "Rebalance"): what it would do, what counts, and doing it. On Nodes → Wi-Fi,
// and on the map (pages/map.js).
import { store, emit, patchSettings, rebalanceNow, rebalancePlan } from './api.js';
import { h, mark, group, notice, note, agoText, andList, errorLine, savedBadge, nodeLabel } from './dom.js';
import { linkTo } from './links.js';

// What can count, as `network.rebalance_by` names it.
const GOALS = {
  path: ['Most direct and stable path', 'Fewest stops, and least Wi-Fi, to where its devices play.'],
  cable: ['Servers on a network cable', 'Rather than one that’s on Wi-Fi itself.'],
  play: ['Where its devices play most', 'Counted over the last month.'],
  online: ['Servers that are on the most', 'So a node isn’t left without one.'],
  even: ['An even number of nodes', 'So no server carries them all.'],
};
const USUAL = Object.keys(GOALS);
const STAYS = { usb: 'plugged in by USB', home: 'it has a home server', updating: 'updating', best: 'best where it is' };

const ui = () => (store.ui.rebalance ||= { plan: null, err: null, for: null, at: 0, loading: false, open: false, after: false, asked: false });

export const serverName = (st, id) => { const m = (st.computers?.cluster?.members || []).find((x) => x.id === id); return !m ? 'another server' : m.this ? 'this PC' : m.name; };
const nodeWord = (st, serial) => { const n = st.nodes.find((x) => x.serial === serial); return n ? nodeLabel(n) : '…' + serial.slice(-4); };

// What a rebalance would do now: asked for while it's shown, and again when something it depends on changed, or after
// half a minute. Null until the first answer.
export function planNow(st) {
  const u = ui();
  const now = JSON.stringify([store.settings?.network?.rebalance_by, st.rebalance?.moving, st.rebalance?.last?.at, st.nodes.map((n) => [n.serial, n.held_by?.id, n.plugged_in, n.link, n.home])]);
  if (!u.loading && (u.for !== now || Date.now() - u.at > 30000)) {
    u.loading = true;
    rebalancePlan().then((plan) => { u.plan = plan; u.err = null; }, (e) => { u.err = e.message || 'no answer'; })
      .finally(() => { Object.assign(u, { for: now, at: Date.now(), loading: false }); emit(); });
  }
  return u.plan;
}

const moveLine = (st, m, later) => h('li', { 'data-key': m.serial }, h('b', null, nodeWord(st, m.serial)), ': ' + serverName(st, m.from) + ' → ', h('b', null, serverName(st, m.to)),
  h('span', { class: 'muted' }, ' · ' + m.why + (later ? '. Once nobody plays through it' : '')));
const moveList = (st, plan) => h('ul', { class: 'plain sm' }, plan.moves.map((m) => moveLine(st, m, false)), plan.later.map((m) => moveLine(st, m, true)));

// How it's going, or how the last one went.
function progress(st) {
  const r = st.rebalance, last = r.last;
  const text = r.moving ? 'Moving ' + nodeWord(st, r.moving.serial) + ' to ' + serverName(st, r.moving.to) + '…' : r.checking ? 'Looking at the nodes…'
    : !last ? null : (last.by_hand ? 'Last looked ' : 'Last looked by itself ') + agoText(Math.max(0, (Date.now() - new Date(last.at).getTime()) / 1000)) + (last.moved.length ? ':' : '. No node needed to move, or could.');
  return !text ? null : h('div', { role: 'status' }, h('p', { class: 'sm nomar' }, text),
    last?.moved.length && (!r.checking || ui().asked) ? h('ul', { class: 'plain sm' }, last.moved.map((x) => h('li', { 'data-key': x.serial }, mark(x.ok ? 'nodeok' : 'nodeoff'), ' ', h('b', null, nodeWord(st, x.serial)), x.ok ? ' moved to ' + serverName(st, x.to) : ' couldn’t reach ' + serverName(st, x.to)))) : null);
}
const failed = () => (store.ui.rebalanceErr ? errorLine('Couldn’t rebalance the nodes', store.ui.rebalanceErr) : null);
const tooOld = (st) => ((st.rebalance.too_old || []).length ? notice('Upgrade Blueteeth first on ' + andList(st.rebalance.too_old) + '.') : null);
const blocked = (st) => !!(st.rebalance.too_old || []).length || st.rebalance.checking || !!st.rebalance.moving;
async function begin() {
  ui().asked = true;
  store.ui.rebalanceErr = await rebalanceNow();
  emit();
}

// ---------- on Nodes → Wi-Fi ----------
function goals(by) {
  const all = [...by, ...USUAL.filter((g) => !by.includes(g))];
  const save = (to) => patchSettings({ network: { rebalance_by: to } }, 'rebalance');
  const move = (i, step) => { const to = by.slice(); [to[i], to[i + step]] = [to[i + step], to[i]]; save(to); };
  return h('div', null, h('p', { class: 'lbl' }, 'What counts, the most important first'),
    h('ol', { class: 'goals' }, all.map((g, i) => {
      const on = i < by.length, [name, what] = GOALS[g] || [g, ''];
      return h('li', { class: on ? null : 'off', 'data-key': g }, h('span', { class: 'goaln', 'aria-hidden': 'true' }, on ? i + 1 : ''),
        h('label', { class: 'check grow' }, h('input', { type: 'checkbox', checked: on, onchange: () => save(on ? by.filter((x) => x !== g) : by.concat(g)) }), h('span', null, h('b', null, name), h('span', { class: 'block sm muted' }, what))),
        on ? h('span', { class: 'goalmove' },
          h('button', { type: 'button', class: 'act', disabled: i === 0, 'aria-label': name + ': more important', onclick: () => move(i, -1) }, '↑'),
          h('button', { type: 'button', class: 'act', disabled: i === by.length - 1, 'aria-label': name + ': less important', onclick: () => move(i, 1) }, '↓')) : null);
    })),
    by.join() === USUAL.join() ? null : h('button', { type: 'button', class: 'act', onclick: () => save(USUAL) }, 'Back to the usual order'));
}

// Null without another server to move nodes to.
export function rebalanceSection(st) {
  const r = st.rebalance, set = store.settings?.network;
  if (!r || !set) return null;
  const plan = planNow(st);
  const some = plan && plan.moves.length + plan.later.length;
  const onMap = (before) => linkTo('#/map', 'See it on the map', 'Wi-Fi', { cls: 'act', before });
  return h('section', { class: 'panel stackg', id: 'sec-rebalance', 'aria-labelledby': 'reb-h', 'data-key': 'rebalance' },
    h('div', { class: 'between' }, h('h2', { id: 'reb-h', class: 'h2' }, 'Rebalance nodes'), savedBadge(store, 'rebalance')),
    h('p', { class: 'muted nomar' }, 'Moves a Wi-Fi node to the server that suits it best, while nobody uses it. Nodes on USB, or with a home server, stay. A console’s node goes where the controllers played on it connect.'),
    tooOld(st),
    h('div', { class: 'cols' },
      h('div', { class: 'colc stackg' }, set.rebalance_by ? goals(set.rebalance_by) : null),
      h('div', { class: 'colc stackg' },
        h('div', null, h('p', { class: 'lbl' }, 'By itself'), group({ label: 'Rebalance nodes by itself', value: set.rebalance, onPick: (v) => patchSettings({ network: { rebalance: v } }, 'rebalance'), options: [[false, 'Off'], [true, 'On']] }),
          note('On: it looks every hour, and moves a node that was idle for 15 minutes, at most once a day. Blueteeth learns where devices play from now on, so it chooses best after about a week.')),
        (r.on_wifi || []).length ? h('p', { class: 'sm nomar' }, 'On Wi-Fi themselves: ' + andList(r.on_wifi) + '.') : null,
        h('div', null, h('p', { class: 'lbl' }, 'With this order'), !plan ? h('p', { class: 'muted nomar' }, ui().err ? 'Couldn’t work it out: ' + ui().err : 'Working it out…') : some ? moveList(st, plan) : h('p', { class: 'muted nomar' }, 'No node would move.')),
        h('div', { class: 'wrap gap8' }, onMap(openPreview), plan?.moves.length ? h('button', { type: 'button', class: 'pri', disabled: blocked(st), onclick: begin }, 'Begin rebalance') : null),
        progress(st), failed())));
}

// ---------- on the map ----------
export function openPreview() { Object.assign(ui(), { open: true, after: false, asked: false }); store.ui.mapPick = null; store.ui.rebalanceErr = null; }
// What the map draws: null while it's closed, else { moves, later, after }.
export const preview = (st) => (ui().open && st.rebalance ? { moves: planNow(st)?.moves || [], later: planNow(st)?.later || [], after: ui().after } : null);

export function previewBox(st) {
  const u = ui(), plan = planNow(st), r = st.rebalance;
  const k = plan?.moves.length || 0, later = plan?.later.length || 0, going = r.checking || !!r.moving, small = innerWidth <= 860;
  const head = !plan ? (u.err ? 'Couldn’t work it out: ' + u.err : 'Working it out…') : going ? 'Moving…'
    : u.asked && !k ? 'Done. Every node that’s free is where it suits best.' : k ? k + (k === 1 ? ' node would move' : ' nodes would move') : 'No node needs to move now';
  return h('div', { class: 'mapsel rebbox', role: 'region', 'aria-label': 'Rebalance', 'data-key': 'rebbox' },
    h('div', { class: 'grow0' },
      k + later && !going ? h('div', { class: 'inl rebview' }, group({ label: 'Show the map', view: true, value: u.after, onPick: (v) => { u.after = v; emit(); }, options: [[false, 'Before'], [true, 'After']] }), h('span', { class: 'sm muted' }, u.after ? 'Once every node has moved' : 'As it is now')) : null,
      h('p', { class: 'strong nomar', role: 'status' }, head), tooOld(st),
      u.asked ? progress(st) : null, failed(),
      k + later ? h('details', { class: 'sm which', 'data-key': 'which', open: small ? null : '' }, h('summary', { class: 'muted' }, later && k ? 'Which, and ' + later + ' more once it’s free' : 'Which'), moveList(st, plan)) : null,
      k && !going ? h('p', { class: 'sm muted nomar' }, 'Nothing is connected to ' + (k === 1 ? 'it. It' : 'them. Each') + ' is offline for about 15 s while it moves.') : null,
      plan?.stays.length ? h('details', { class: 'sm', 'data-key': 'stays' }, h('summary', { class: 'muted' }, plan.stays.length + (plan.stays.length === 1 ? ' stays' : ' stay')), h('ul', { class: 'plain' }, plan.stays.map((s) => h('li', { 'data-key': s.serial }, nodeWord(st, s.serial) + ': ', h('span', { class: 'muted' }, STAYS[s.why] || s.why))))) : null),
    h('div', { class: 'wrap gap8' },
      k ? h('button', { type: 'button', class: 'pri', disabled: blocked(st), onclick: begin }, 'Begin rebalance') : null,
      linkTo('#/wifi/rebalance', 'Priorities', 'the map', { cls: 'act' }),
      h('button', { type: 'button', class: 'act', 'data-view': '', onclick: () => { u.open = false; emit(); } }, 'Close')));
}
