// Nodes → Coverage (docs/coverage.md): walk around with a controller and measure at each spot which node hears it how
// well. A connected device is heard only by its own node, so a Bluetooth LE one is asked to reconnect: as it calls,
// every node in reach hears it, and the service notes them all (the device's `room` in the state). Classic ones call
// only their own node: for them just the node in use can be measured.
import { store, emit, fetchSignal, deviceAction, looksOnly, isAdmin, saveSpot, removeSpot } from '../api.js';
import { h, choose, notice, savedBadge, sideName, halves, visibleDevices, isPad, nodeName, nodeOf, nodeBySerial, realNodes, weakLevel, agoText, confirmBox, errorLine, isPlayer, GOOD_DBM as GOOD, signalWord } from '../dom.js';

const LISTEN_MS = 6000;   // standing still
const CALL_MS = 30000;    // for the device to come back
const NOTED_MS = 5000;    // after that, for what the nodes heard

// The measuring under way: kept here, as the page is drawn again every second.
let run = null; // {name, address, began, until, phase: 'listen' | 'call' | 'save', own}
let timer = null;

const dbm = (v) => (v < 0 ? '−' + Math.abs(v) : String(v));
const median = (list) => list.slice().sort((a, b) => a - b)[Math.floor(list.length / 2)];
const deviceOf = (address) => store.state.devices.find((d) => d.address === address);

function stop(problem) {
  clearTimeout(timer);
  run = null;
  store.ui.coverageError = problem || null;
  emit();
}
const wait = (ms) => new Promise((done) => { timer = setTimeout(done, ms); });

async function measure(d, name, ask) {
  store.ui.coverageError = null;
  const mine = run = { name, address: d.address, label: sideName(store.state, d), phase: 'listen', until: Date.now() + LISTEN_MS };
  emit();
  const began = Date.now();
  await wait(LISTEN_MS);
  if (run !== mine) return;
  await fetchSignal(d.address);
  if (run !== mine) return;
  const readings = {};
  const heard = (store.history[d.address] || []).filter((p) => p.t >= began);
  for (const node of new Set(heard.map((p) => p.node))) readings[node] = median(heard.filter((p) => p.node === node).map((p) => p.v));
  let all = false, couldSay = null;
  if (ask) {
    mine.phase = 'call'; mine.until = Date.now() + CALL_MS;
    emit();
    const asked = Date.now();
    if (!await deviceAction(d.address, 'reconnect-bluetooth')) { if (run === mine) stop('The controller couldn’t be asked to reconnect. Try again.'); return; }
    while (run === mine && Date.now() < mine.until) {
      await wait(500);
      const now = deviceOf(d.address), c = now?.room;
      if (!now?.connected) mine.dropped = true;
      else if (mine.dropped && !mine.back) { mine.back = true; mine.until = Date.now() + NOTED_MS; emit(); }
      // A choice made since it was asked; its age is in whole seconds.
      if (!now?.connected || !c || Date.now() - c.ago_s * 1000 < asked) continue;
      for (const x of c.readings || []) readings[x.node] = x.dbm;
      // Who could say: not those that were full, off or too old.
      couldSay = Object.keys(readings).concat((c.unheard || []).filter((x) => x.why === UNHEARD).map((x) => x.node));
      all = true;
      break;
    }
    if (run !== mine) return;
    if (!all && deviceOf(d.address)?.connected) { stop('It came back, but the nodes’ readings weren’t noted, so this spot isn’t saved. “When a device wakes near two nodes” must be on “Strongest signal”, and the nodes need firmware 0.11 or newer.'); return; }
    if (!all) { stop('It didn’t come back in time, so this spot isn’t saved. Press a button on it, then measure again.'); return; }
  }
  if (!Object.keys(readings).length) { stop('No readings came. Press buttons or move a stick while it measures: a controller at rest says little.'); return; }
  mine.phase = 'save';
  emit();
  if (await saveSpot({ name, device: mine.label, all_nodes: all, asked: couldSay || Object.keys(readings), readings })) store.ui.spotName = '';
  if (run === mine) stop();
}

function measuring() {
  const left = Math.max(0, Math.ceil((run.until - Date.now()) / 1000));
  const d = deviceOf(run.address);
  const text = run.phase === 'listen' ? 'Stand still and move a stick, or the mouse. ' + left + ' s left.'
    : run.phase === 'call' ? (run.back ? 'It’s back. Getting what every node heard…' : d?.connected ? 'Disconnecting it, so every node can hear it call…' : 'If it doesn’t come back by itself, press a button on it. ' + left + ' s left.')
      : 'Saving…';
  return h('div', { class: 'raisedbox' }, h('h3', { class: 'h3' }, 'Measuring “' + run.name + '”'), h('p', { role: 'status' }, text),
    h('button', { type: 'button', class: 'act', onclick: () => stop() }, 'Stop'));
}

function start(st) {
  const all = [...new Set(visibleDevices(st).flatMap((d) => halves(st, d)))].filter((d) => d.connected && !d.synthetic && !d.phone);
  const list = all.filter(isPad).concat(all.filter((d) => !isPad(d)));
  const ui = store.ui;
  // One that every node can measure, unless another is chosen.
  const canAsk = (x) => x.transport !== 'classic' && !!x.reconnect_bluetooth;
  const d = list.find((x) => x.address === ui.coverageDev) || list.find((x) => canAsk(x) && isPlayer(x)) || list.find(canAsk) || list[0];
  if (!d) return h('p', null, 'Connect a controller, then come back here.');
  const le = canAsk(d);
  const ask = le && ui.coverageAsk !== false;
  const name = (ui.spotName || '').trim();
  const rooms = (st.rooms || []).map((r) => r.name);
  const go = () => { if (name) measure(d, name, ask); };
  return h('form', { class: 'stackg', onsubmit: (e) => { e.preventDefault(); go(); } },
    h('div', { class: 'wrap gap12 endalign' },
      h('div', null, h('p', { class: 'lbl' }, 'With'), choose({ label: 'Device to measure with', view: true, value: d.address, onPick: (v) => { ui.coverageDev = v; emit(); }, options: list.map((x) => [x.address, sideName(st, x)]) })),
      h('div', null, h('label', { class: 'lbl block', for: 'spot' }, 'Where you are'),
        h('input', { id: 'spot', class: 'fld', list: 'spot-rooms', maxlength: 48, placeholder: 'Sofa, kitchen table…', autocomplete: 'off', value: ui.spotName || '', oninput: (e) => { ui.spotName = e.target.value; emit(); } }),
        h('datalist', { id: 'spot-rooms' }, [...new Set([...(st.coverage || []).map((x) => x.name), ...rooms])].map((r) => h('option', { value: r })))),
      h('button', { type: 'submit', class: 'pri', disabled: !name }, 'Measure here')),
    le ? h('label', { class: 'checkline' }, h('input', { type: 'checkbox', checked: ask, onchange: (e) => { ui.coverageAsk = e.target.checked; emit(); } }),
      h('span', null, 'Ask every node. ', h('span', { class: 'muted' }, 'It disconnects for some seconds, so not while you play. Without this, only ' + nodeName(st, nodeOf(d)) + ' is measured.')))
      : h('p', { class: 'note nomar' }, sideName(st, d) + (d.transport === 'classic' ? ' uses Classic Bluetooth: only the node it’s connected to hears it, so that’s the only one measured. An Xbox controller or another Bluetooth LE device can measure every node.' : ' can only measure the node it’s connected to, ' + nodeName(st, nodeOf(d)) + '. Its firmware is too old to ask the others.')));
}

// ---------- what was found ----------
const UNHEARD = "didn't hear it"; // rooms.rs DIDNT_HEAR
// Spots of older versions don't say which nodes were asked, only that it was all of them.
const wasAsked = (x, n) => (x.asked?.length ? x.asked.includes(n) : x.all_nodes);
const LOOK = { good: 'good', fair: 'fair', weak: 'poor', '': 'none' };

function table(st, spots, weak, may) {
  const known = realNodes(st).map((n) => n.serial);
  const seen = new Set(spots.flatMap((x) => Object.keys(x.readings)));
  // Nodes that were measured, and those that were asked and heard nothing anywhere.
  const nodes = known.filter((n) => seen.has(n) || spots.some((x) => wasAsked(x, n)));
  const cell = (x, n) => {
    const v = x.readings[n], best = v != null && v === Math.max(...nodes.map((k) => x.readings[k] ?? -999));
    if (v == null && !wasAsked(x, n)) return h('td', { class: 'muted', 'data-l': nodeName(st, n) }, 'not asked');
    const word = signalWord(v, weak);
    return h('td', { 'data-l': nodeName(st, n) }, h('span', { class: 'cov ' + LOOK[word] + (best ? ' best' : '') }, v == null ? 'not heard' : dbm(v) + ' dBm', v == null ? null : h('span', null, word)));
  };
  return h('div', { class: 'tablewrap' }, h('table', { class: 'tbl covtbl' },
    h('thead', null, h('tr', null, h('th', { scope: 'col' }, 'Spot'), nodes.map((n) => h('th', { scope: 'col' }, nodeName(st, n))), h('th', { scope: 'col' }, h('span', { class: 'sr' }, 'Remove')))),
    h('tbody', null, spots.map((x) => h('tr', null,
      h('th', { scope: 'row' }, x.name, h('span', { class: 'block sm muted' }, x.device + ', ' + agoText(Math.max(0, Date.now() / 1000 - x.at)))),
      nodes.map((n) => cell(x, n)),
      h('td', null, may ? h('button', { type: 'button', class: 'act', 'aria-label': 'Remove ' + x.name, onclick: () => removeSpot(x.id) }, 'Remove') : null))))));
}

// What to do about it, the worst first.
function advice(st, spots, weak) {
  const out = [];
  for (const x of spots) {
    const list = Object.entries(x.readings).filter(([n]) => nodeBySerial(st, n)).sort((a, b) => b[1] - a[1]);
    const best = list[0];
    if (!best) out.push([0, x.name + ': no node hears it there. Put one nearer.']);
    else if (best[1] <= weak) out.push([1, x.name + ': weak everywhere' + (x.all_nodes ? '' : ' it was measured') + '; the best is ' + nodeName(st, best[0]) + ' at ' + dbm(best[1]) + ' dBm. Move a node nearer, or add one.']);
    else if (best[1] < GOOD) out.push([2, x.name + ': fair, through ' + nodeName(st, best[0]) + '. Fine for most play; a wall or a person in between can make it stutter.']);
  }
  const bestAnywhere = new Set(spots.map((x) => Object.entries(x.readings).sort((p, q) => q[1] - p[1])[0]?.[0]));
  const idle = realNodes(st).filter((n) => n.plugged_in && !n.console && !bestAnywhere.has(n.serial) && spots.every((x) => x.all_nodes && wasAsked(x, n.serial))).map((n) => nodeName(st, n.serial));
  if (idle.length && spots.length > 2) out.push([3, 'Best at none of these spots: ' + idle.join(', ') + (out.some(([k]) => k < 2) ? '. Moving one to where the signal is weak would help more.' : '.')]);
  return out.sort((a, b) => a[0] - b[0]);
}

export default function coverage({ chip }) {
  const st = store.state;
  const ui = store.ui;
  const spots = st.coverage || [];
  const weak = store.settings?.roaming?.weak_dbm < 0 ? weakLevel(store.settings) : -80;
  const may = !looksOnly();
  const head = h('header', { class: 'panel head' }, h('h1', { class: 'h1' }, 'Coverage'), chip(),
    h('span', { class: 'muted' }, 'Which node hears a controller best in each place, and where none does.'));
  const walk = h('section', { class: 'panel c-tl stackg', 'aria-labelledby': 'cov-w' },
    h('div', { class: 'between' }, h('h2', { id: 'cov-w', class: 'h2' }, 'Walk around'), savedBadge(store, 'coverage')),
    h('p', { class: 'sm muted nomar' }, 'Take a controller to a place where you play, name it and measure. Then go to the next. It’s easiest with this page open on a phone', isAdmin() ? [', through ', h('a', { href: '#/phones' }, 'Remote access')] : null, '.'),
    run ? measuring() : start(st),
    ui.coverageError ? h('p', { class: 'bad sm nomar', role: 'alert' }, ui.coverageError) : null,
    store.saved.coverage?.state === 'error' ? errorLine('Couldn’t save it', store.saved.coverage.msg, 'Try again.') : null);
  const tips = spots.length ? advice(st, spots, weak) : [];
  const found = h('section', { class: 'panel c-br stackg', 'aria-labelledby': 'cov-f' },
    h('div', { class: 'between' }, h('h2', { id: 'cov-f', class: 'h2' }, 'What was found'),
      spots.length && may && !ui.confirmCoverage ? h('button', { type: 'button', class: 'act danger', onclick: () => { ui.confirmCoverage = true; emit(); } }, 'Remove all…') : null),
    ui.confirmCoverage ? confirmBox({ id: 'cov-all', title: 'Remove every spot?', why: 'To measure again after moving nodes, you can also just measure the same names: each replaces the old one.', yes: 'Remove all',
      onYes: () => { ui.confirmCoverage = null; removeSpot(null); }, onNo: () => { ui.confirmCoverage = null; emit(); } }) : null,
    spots.length ? [tips.length ? h('ul', { class: 'covtips' }, tips.map(([, t]) => h('li', null, t))) : notice('Every spot has a node that hears well there.', 'info'), table(st, spots, weak, may),
      h('p', { class: 'note' }, 'From ' + dbm(GOOD) + ' dBm up is good, ' + dbm(weak) + ' dBm or less is weak. The readings differ by some dB with how you hold it, and between kinds of controller: measure all spots with the same one. They’re kept on this PC.')]
      : h('p', { class: 'sm muted' }, 'Nothing measured yet.'));
  return h('main', { class: 'main' }, head, may ? walk : null, found);
}
