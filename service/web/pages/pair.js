// Devices → Pair: the four things that can be paired, each with its own part (docs/gui-plan.md §3.2): a Bluetooth
// device (here), a phone (playphone.js), a TV box (tvs.js) and a console (conpair.js).
import { store, emit, patchSettings, startScan, stopScan, clearScan, pairDevice, pairInput, dismissPair, isAdmin, LAN } from '../api.js';
import { addTv } from './tvs.js';
import { phonePanel, phoneRules } from './playphone.js';
import { conPair } from './conpair.js';
import { usedFor, usedText } from './nodes.js';
import { endHref } from '../ends.js';
import { sectionBody } from './settings.js';
import { linkTo } from '../links.js';
import { h, group, choose, notice, note, savedBadge, nodeName, nodeLabel, andList, refusal, weakPct, realNodes, isPadNode, icon } from '../dom.js';

const HINTS = [
  ['PlayStation', 'Hold Create (Share) and PS until the light flashes'],
  ['Xbox', 'Hold the pair button on top until the logo flashes fast'],
  ['Joy-Con', 'Hold the small sync button on the rail'],
  ['Switch 2', 'Hold the sync button; then choose it in the list. This replaces its pairing with a Switch 2'],
  ['Wii U Pro', 'Press the red sync button by the charging port'],
  ['Keyboard, mouse', 'See its manual; often a long press on a Bluetooth key'],
  ['Headphones, speaker', 'See its manual; often hold the power or Bluetooth button until a light flashes'],
];
const STEPS = ['Get ready', 'Find', 'Pair', 'Done'];
const PAIR_STEPS = ['Connecting', 'Pairing', 'Reading the device', 'Connected'];
const KIND = { gamepad: 'Controller', keyboard: 'Keyboard', mouse: 'Mouse', audio: 'Headphones or speaker', other: 'Other device' };
const NODE_STATE = {
  scanning: 'looking…', done: 'done', stopped: 'stopped', bluetooth_off: 'Bluetooth is off', busy: 'busy pairing',
  gone: 'disconnected', old_firmware: 'needs firmware 0.10', failed: 'couldn’t look',
};
const RESULT = {
  not_found: 'Couldn’t find it. Put it in pairing mode again, then look again.',
  timed_out: 'It didn’t answer in time. Put it in pairing mode again and try once more.',
  refused: 'The device said no, or the passkey was wrong. Try again.',
  busy: 'That node is busy pairing something else. Wait a moment and try again.',
  bluetooth_off: 'That node has Bluetooth off. Turn it on under Nodes.',
  cancelled: 'Pairing was cancelled.',
  table_full: 'That node can’t hold another device. Forget one you no longer use from Devices, then try again.',
  node_gone: 'The node went offline while pairing. Check it is connected and try again.',
  failed: 'Pairing failed. Try again.',
};
// Names joined for a sentence: "A", "A and B", "A, B and C".

// Six digits in two groups of three, spaced by CSS: a typed-in space would be a wrong passkey.
function passkeyText(n) {
  const t = String(n ?? 0).padStart(6, '0');
  return [h('span', { class: 'pkhalf' }, t.slice(0, 3)), h('span', null, t.slice(3))];
}

function signalRow(st, r, s) {
  return h('span', { class: 'sig' + (s.node === r.best && r.signals.length > 1 ? ' best' : '') },
    h('span', { class: 'sm muted ell' }, nodeName(st, s.node)),
    h('span', { class: 'bar thin' }, s.rssi == null ? null : h('span', { class: 'fill', style: { width: weakPct(s.rssi) + '%' } })),
    h('span', { class: 'mono sm', title: s.rssi == null ? 'Heard, but no signal reading' : null }, s.rssi == null ? '—' : '−' + Math.abs(s.rssi) + ' dBm'));
}

// Whether a connected node plays sound (firmware 0.24 on a Pico 2 board or a PC’s own Bluetooth).
const soundNode = (st) => st.nodes.some((n) => n.plugged_in && n.board?.sound);
const NO_SOUND_NODE = 'No node here plays sound now. It needs a Pico 2 board, or a PC’s own Bluetooth as a node, with firmware 0.24 or newer.';

function resultRow(st, r, which, busy) {
  const name = r.name || r.address;
  const sub = [KIND[r.kind] || 'Device', r.transport === 'le' ? 'Bluetooth LE' : 'Classic Bluetooth', r.name ? r.address : null,
    r.known ? 'paired already' : r.signals.some((s) => s.paired_here) ? 'paired on a node' : r.pairing_mode ? 'in pairing mode' : null].filter(Boolean).join(' · ');
  const again = r.known;
  return h('div', { class: 'res', role: 'listitem', 'data-key': r.address },
    h('span', { class: 'strong ell' }, name),
    h('span', { class: 'sm muted' }, sub, again ? h('span', { class: 'block' }, 'Pairing it again replaces the old pairing. Its name, icon and settings stay.') : null),
    h('span', { class: 'sigs', 'aria-label': 'Signal by node' }, r.signals.map((s) => signalRow(st, r, s))),
    h('button', { type: 'button', class: 'pri pairbtn', disabled: busy, 'aria-label': 'Pair ' + name + (again ? ' again' : ''), 'aria-busy': store.ui.pairBusy === r.address ? 'true' : null,
      onclick: () => { pairDevice(r.address, which === 'all' ? null : which); } }, again ? 'Pair again' : 'Pair'));
}

function findPanel(st, scan, able, which, old) {
  const ui = store.ui;
  const running = !!(scan && scan.running);
  const left = scan ? Math.max(0, scan.seconds - scan.elapsed_s) : 0;
  // Rows keep the place they were first heard in, so they don't jump as signals change (the service
  // sends them strongest first); a new look starts the order again.
  const order = ui.pairOrder || (ui.pairOrder = { seq: 0, at: {}, elapsed: -1 });
  if (!scan || scan.elapsed_s < order.elapsed) { order.seq = 0; order.at = {}; }
  order.elapsed = scan ? scan.elapsed_s : -1;
  const all = (Array.isArray(scan?.results) ? scan.results : []).slice();
  for (const r of all) if (!(r.address in order.at)) order.at[r.address] = order.seq++;
  // Strongest first is the service's own order (it moves as signals change); first heard holds still.
  const bySignal = ui.pairSort === 'signal';
  if (!bySignal) all.sort((a, b) => order.at[a.address] - order.at[b.address]);
  const controllers = all.filter((r) => r.controller);
  const sound = all.filter((r) => !r.controller && r.kind === 'audio');
  const others = all.filter((r) => !r.controller && r.kind !== 'audio');
  const shown = ui.pairOthers ? all : controllers.concat(sound);
  const hidden = all.length - shown.length;
  const look = () => { startScan(which === 'all' ? null : [which]); };

  let status;
  if (running) status = 'Looking… Results appear as they are heard.';
  else if (scan) status = 'Done looking. ' + (all.length ? 'Pick one and press Pair.' + (st.features?.scan_clear ? ' The list clears itself after a minute.' : '') : '');
  else status = 'Put the device in pairing mode, then press Start looking.';

  const nodes = scan && scan.nodes.length ? h('div', { class: 'wrap gap8 sm' }, scan.nodes.map((n) =>
    h('span', { class: 'pill' + (n.state === 'scanning' ? '' : ' quiet') }, nodeName(st, n.node) + ': ' + (NODE_STATE[n.state] || n.state)))) : null;
  // A node that can't look is said once: here unless the node list beside it already says why (old firmware).
  const said = new Set(old.map((n) => n.serial));
  const lower = (t) => String(t || '').replace(/^\p{Lu}(?!\p{Lu})/u, (c) => c.toLowerCase()).replace(/[.!?]$/, '');
  const skipped = ui.scanSkipped ? ui.scanSkipped.filter((s) => !said.has(s.node)).map((s) => notice(nodeName(st, s.node) + ' does not look: ' + lower(s.why) + '.', 'info')) : null;

  let list;
  const foundGroup = (id, title, rows) => h('div', { class: 'stack6', 'data-key': 'grp-' + id },
    h('h3', { class: 'h3', id: 'found-' + id }, title + ' (' + rows.length + ')'),
    h('div', { class: 'stack6', role: 'list', 'aria-labelledby': 'found-' + id }, rows.map((r) => resultRow(st, r, which, !able.length || !!ui.pairBusy))));
  if (shown.length) {
    list = h('div', { class: 'stack12' },
      h('div', { class: 'wrap gap12 center' }, h('span', { class: 'sm muted' }, 'Order'),
        group({ label: 'Order', view: true, value: bySignal ? 'signal' : 'heard', onPick: (v) => { ui.pairSort = v; emit(); },
          options: [['heard', 'First heard'], ['signal', 'Strongest signal']] })),
      controllers.length ? foundGroup('ctl', 'Controllers', controllers) : h('p', { class: 'sm muted' }, running ? 'No controllers yet…' : 'No controllers found.'),
      sound.length ? [foundGroup('snd', 'Headphones and speakers', sound), soundNode(st) ? null : note(NO_SOUND_NODE)] : null,
      ui.pairOthers && others.length ? foundGroup('oth', 'Other devices', others) : null);
  }
  else if (running) list = h('p', { class: 'sm muted' }, hidden ? 'Only other kinds of devices so far.' : 'Nothing yet…');
  else if (scan) list = h('p', { class: 'sm muted' }, hidden ? 'No controllers found.' : 'Nothing found. Is it in pairing mode? Many devices stop after a minute: start it again, then look again.');

  return h('section', { class: 'panel c-tr grow2', 'aria-labelledby': 'found-h' },
    h('div', { class: 'phead' },
      h('h2', { id: 'found-h', class: 'h2 grow' }, 'Looking for devices'),
      running
        ? h('button', { type: 'button', class: 'act', onclick: () => { stopScan(); } }, 'Stop')
        : h('span', { class: 'wrap gap8' },
          st.features?.scan_clear && all.length ? h('button', { type: 'button', class: 'act', onclick: () => { clearScan(); } }, 'Clear') : null,
          h('button', { type: 'button', class: 'pri', disabled: !able.length, onclick: look }, scan ? 'Look again' : 'Start looking'))),
    h('p', { class: 'sm muted nomar' }, h('span', { role: 'status' }, status), running ? ' ' + left + ' s left.' : null), // the countdown isn't read out
    ui.scanError ? notice(ui.scanError) : null,
    ui.pairError ? notice(refusal(ui.pairError)) : null,
    nodes, skipped, list,
    hidden ? h('p', { class: 'sm muted' }, hidden + ' other ' + (hidden === 1 ? 'device' : 'devices') + ' hidden. Tick “Show keyboards, mice and other devices” to see ' + (hidden === 1 ? 'it' : 'them') + '.') : null,
    h('p', { class: 'note topgap' }, 'Most devices remember only one host, so once paired with Blueteeth a device forgets its pairing with this PC’s own Bluetooth.'));
}

function promptBox(job) {
  const p = job.prompt;
  if (!p) return null;
  const ui = store.ui;
  if (p.kind === 'display') {
    return h('div', { class: 'promptbox', role: 'alert' },
      h('p', null, 'Type this on ' + job.name + ', then press Enter:'),
      h('p', { class: 'passkey mono', 'aria-label': 'Passkey ' + String(p.passkey).padStart(6, '0') }, passkeyText(p.passkey)),
      h('div', { class: 'wrap gap8' }, h('span', { class: 'sm muted' }, 'Waiting for the device…'),
        h('button', { type: 'button', class: 'act', onclick: () => { pairInput('reject'); } }, 'Cancel')));
  }
  if (p.kind === 'confirm') {
    return h('div', { class: 'promptbox', role: 'alert' },
      h('p', null, 'Does ' + job.name + ' show this number?'),
      h('p', { class: 'passkey mono', 'aria-label': 'Number ' + String(p.passkey).padStart(6, '0') }, passkeyText(p.passkey)),
      h('div', { class: 'wrap gap8' },
        h('button', { type: 'button', class: 'pri', onclick: () => { pairInput('accept'); } }, 'Yes, it matches'),
        h('button', { type: 'button', class: 'act', onclick: () => { pairInput('reject'); } }, 'No')));
  }
  const send = (e) => {
    e.preventDefault();
    const el = document.getElementById('pk');
    const v = el ? el.value.replace(/\s/g, '') : '';
    if (!/^\d{1,6}$/.test(v)) { ui.pairError = 'Type the 6-digit number the device shows.'; emit(); return; }
    pairInput('passkey', Number(v));
  };
  return h('form', { class: 'promptbox', onsubmit: send, autocomplete: 'off' },
    h('label', { for: 'pk' }, 'Type the passkey ' + job.name + ' shows:'),
    h('input', { id: 'pk', class: 'fld mono passkeyin', type: 'text', inputmode: 'numeric', pattern: '[0-9 ]*', maxlength: 7, autocomplete: 'off', 'data-keep': '1' }),
    h('div', { class: 'wrap gap8' },
      h('button', { type: 'submit', class: 'pri' }, 'Send'),
      h('button', { type: 'button', class: 'act', onclick: () => { pairInput('reject'); } }, 'Cancel')));
}

function pairPanel(st, job) {
  const ui = store.ui;
  const via = nodeName(st, job.node);
  if (job.result === 'paired') {
    let copies;
    if (job.no_bond) {
      copies = job.remembers === undefined ? 'It works now, but ' + (job.server || 'the server') + ', which paired it, needs a newer Blueteeth to save your nodes in it. Until then only its sync button reconnects it.'
        : job.remembers === true ? 'It works with all your nodes. Press any button on it to reconnect.'
        : job.remembers === false ? 'It works now, but didn’t save your nodes: only its sync button reconnects it. Pair it again to retry.'
          : job.left_early ? 'It switched off before it saved your nodes. Hold its sync button again near ' + via + ': the rest happens by itself.'
            : 'Saving your nodes in the controller…';
    } else if (job.copying) copies = 'Copying it to the other nodes…';
    else if (job.copied_to > 0) copies = 'Copied to ' + job.copied_to + ' other ' + (job.copied_to === 1 ? 'node' : 'nodes') + ', so it works with all of them.';
    else if (job.nodes_total > 1) copies = 'The other nodes get it when they next connect.';
    else copies = 'Nodes you add later get it when they join.';
    return h('section', { class: 'panel c-tr grow2', 'aria-labelledby': 'done-h' },
      h('h2', { id: 'done-h', class: 'h2' }, 'Paired: ' + job.name),
      h('div', { class: 'kv' },
        h('span', { class: 'muted' }, 'Kind'), h('span', null, KIND[job.kind] || 'Device'),
        h('span', { class: 'muted' }, 'Address'), h('span', { class: 'mono' }, job.device || job.address),
        h('span', { class: 'muted' }, 'Paired through'), h('span', null, via),
        h('span', { class: 'muted' }, 'Other nodes'), h('span', { role: 'status' }, copies)),
      job.full_on && job.full_on.length ? notice('No space left on ' + job.full_on.map((n) => nodeName(st, n)).join(', ') + ': forget a device you no longer use there.') : null,
      h('div', { class: 'wrap gap8 topgap' },
        h('button', { type: 'button', class: 'pri', onclick: () => { dismissPair(); } }, 'Pair another'),
        h('a', { class: 'act', href: '#/devices/' + (job.device || job.address) }, 'Set it up')));
  }
  if (job.result) {
    return h('section', { class: 'panel c-tr grow2', 'aria-labelledby': 'fail-h' },
      h('h2', { id: 'fail-h', class: 'h2' }, 'Couldn’t pair ' + job.name),
      h('p', { role: 'alert' }, RESULT[job.result] || RESULT.failed),
      ui.pairError ? notice(refusal(ui.pairError)) : null,
      h('div', { class: 'wrap gap8' },
        h('button', { type: 'button', class: 'pri', disabled: !!ui.pairBusy, onclick: async () => { if (await dismissPair()) pairDevice(job.address, job.node || null); } }, 'Try again'),
        h('button', { type: 'button', class: 'act', onclick: () => { dismissPair(); } }, 'Back to the list')));
  }
  return h('section', { class: 'panel c-tr grow2', 'aria-labelledby': 'pairing-h' },
    h('h2', { id: 'pairing-h', class: 'h2' }, 'Pairing ' + job.name),
    h('p', { class: 'sm muted' }, 'In ' + via + '. Keep it close and in pairing mode.'),
    h('ol', { class: 'flsteps', 'aria-label': 'Pairing steps' }, PAIR_STEPS.map((t, i) => {
      const n = i + 1;
      const cls = n < job.step ? ' did' : n === job.step || (job.step === 0 && n === 1) ? ' cur' : '';
      return h('li', { class: 'flstep' + cls, 'aria-current': cls === ' cur' ? 'step' : null },
        h('span', { class: 'sn' + (n < job.step ? ' done' : '') }, n < job.step ? '✓' : String(n)), h('span', null, t));
    })),
    promptBox(job),
    ui.pairError ? notice(refusal(ui.pairError)) : null,
    job.again ? h('p', { role: 'status' }, job.name + ' switched off or stopped answering. Hold its sync button again: pairing goes on by itself.') : null,
    job.elapsed_s > 25 && !job.prompt && !job.again ? h('p', { class: 'sm muted', role: 'status' }, 'Taking a while… The node gives up after 30 seconds.') : null,
    job.prompt ? null : h('div', { class: 'wrap gap8 topgap' }, h('button', { type: 'button', class: 'act', onclick: () => { pairInput('reject'); } }, 'Cancel')));
}

// ---------- what can be paired ----------
const PAD = 'M7 8h10a4 4 0 0 1 4 4v2a3 3 0 0 1-5.4 1.8L14.5 14h-5l-1.1 1.8A3 3 0 0 1 3 14v-2a4 4 0 0 1 4-4zM8 10v4M6 12h4M15.5 11h.01M17.5 13h.01';
const KINDS = [
  ['', 'Bluetooth device', 'Controller, keyboard, mouse, remote or headphones', PAD, () => true],
  ['phone', 'Phone', 'As a controller or a TV’s remote, in its browser', 'M8 2.5h8a1.5 1.5 0 0 1 1.5 1.5v16a1.5 1.5 0 0 1-1.5 1.5H8A1.5 1.5 0 0 1 6.5 20V4A1.5 1.5 0 0 1 8 2.5zM10.5 18.5h3', (st) => !!st.guests],
  ['tv', 'TV or TV box', 'Google TV, Apple TV, Samsung, LG, Hisense, Roku, Fire TV', 'M3 6h18v12H3zM8 21h8M10 3l2 3 2-3', (st) => isAdmin() && Array.isArray(st.tvs)],
  ['console', 'Console', 'Nintendo Switch and others, by Bluetooth or USB', 'M10 3H7.5A3.5 3.5 0 0 0 4 6.5v11A3.5 3.5 0 0 0 7.5 21H10zM14 3h2.5A3.5 3.5 0 0 1 20 6.5v11a3.5 3.5 0 0 1-3.5 3.5H14zM7 8.5h.01M17 14.5h.01', () => isAdmin()],
];

export default function pair({ chip, route }) {
  const st = store.state;
  const kinds = KINDS.filter((k) => k[4](st));
  const cur = kinds.find(([id]) => id && id === route.arg) ? route.arg : '';
  const pick = h('nav', { class: 'kinds', 'aria-label': 'What to pair' }, kinds.map(([id, title, text, d]) =>
    h('a', { class: 'kind', href: '#/pair' + (id ? '/' + id : ''), 'aria-current': id === cur ? 'true' : null }, icon(d, 26), h('span', null, h('b', null, title), h('span', { class: 'block sm' }, text)))));
  const body = cur === 'phone' ? [phonePanel(st), isAdmin() ? phoneRules(st, store.settings) : null]
    : cur === 'tv' ? h('section', { class: 'panel stackg', 'aria-label': 'Pair a TV' }, addTv(st))
      : cur === 'console' ? conPair(st) : bluetooth(route);
  return h('main', { class: 'main pairmain' },
    h('header', { class: 'panel head stackg' }, h('div', { class: 'phead wrap nomar' }, h('h1', { class: 'h1' }, 'Pair'), chip()), kinds.length > 1 ? pick : null), body,
    isAdmin() ? h('p', { class: 'sm muted pad8 otherway' }, 'Looking for something else? ', linkTo('#/nodes/firmware', 'Set up a node', 'Pair'), !LAN && st.features?.computers ? [' or ', linkTo('#/network', 'add another PC', 'Pair')] : null, '.') : null);
}

// Another place to look: what was found belongs to the old one, whose devices the new one may never have heard.
function lookAt(which, found) {
  store.ui.pairNode = which;
  if (found) clearScan();
  if (isAdmin()) patchSettings({ pairing: { search_node: which === 'all' ? '' : which } }, 'pairnode');
  else emit();
}

function bluetooth(route) {
  const st = { ...store.state, nodes: realNodes(store.state) }; // no main computers' links
  const f = st.features || {};
  const ui = store.ui;
  const p = st.pairing || { scan: null, pair: null };
  // A search without its lists (never sent now; from a server on another version) counts as none.
  const scan = p.scan && Array.isArray(p.scan.results) && Array.isArray(p.scan.nodes) ? p.scan : null;
  // Just cleared: another server's word that it is comes up to a few seconds later.
  const job = p.pair && p.pair.result && Date.now() < (ui.pairGoneUntil || 0) ? null : p.pair;
  // Every node of the cluster, whichever server holds it (each server starts its own nodes' search);
  // another server linked in as a node isn't one.
  const live = st.nodes.filter((n) => n.plugged_in && !n.computer);
  // One that is a console's Bluetooth controller takes no devices: that's its job now, not its firmware.
  const pads = live.filter(isPadNode);
  const padWhy = (n) => { const u = usedFor(st, n); return u ? usedText(u) : 'Used as a Bluetooth controller'; };
  const able = f.pairing ? live.filter((n) => n.pairing === true && !isPadNode(n)) : [];
  // The choice made here, else the one remembered by each server for its own window (pairing.search_node), which only an
  // admin can change.
  const picked = ui.pairNode ?? store.settings?.pairing?.search_node ?? '';
  const which = picked && able.some((n) => n.serial === picked) ? picked : 'all';
  const cur = job ? (job.result === 'paired' ? 3 : 2) : scan ? 1 : 0;

  const steps = h('ol', { class: 'steps' }, STEPS.map((l, i) => h('li', { class: 'step' + (i === cur ? ' cur' : ''), 'aria-current': i === cur ? 'step' : null },
    h('span', { class: 'sn' + (i < cur ? ' done' : '') }, i < cur ? '✓' : String(i + 1)), l)));

  let why = null;
  if (!f.pairing) why = notice('This Blueteeth service cannot pair from the window yet. Use `scan` and `pair` on the node console.');
  else if (!live.length) why = notice('No node is connected. Plug one in by USB, or connect it over Wi-Fi.', 'info');
  const old = live.filter((n) => n.pairing === false && !isPadNode(n));
  const names = (ns) => andList(ns.map((n) => nodeName(st, n.serial)));
  if (!why && !able.length) {
    if (old.length) {
      why = notice(names(old) + (old.length === 1 ? ' needs' : ' need') + ' node firmware 0.10 or later to pair — update ' + (old.length === 1 ? 'it' : 'them') + ' under Nodes → Firmware updates.', 'info');
    } else if (pads.length === live.length) {
      why = notice((pads.length === 1 ? names(pads) + ' is a console’s controller now' : 'Every connected node is a console’s controller now') + ', so it can’t look for devices. Connect another node, or remove this one from the console on its page.', 'info');
    } else {
      const rest = live.filter((n) => !isPadNode(n));
      why = notice('Waiting for ' + names(rest) + ' to say whether ' + (rest.length === 1 ? 'it pairs' : 'they pair') + '…', 'info');
    }
  }

  const ready = h('section', { class: 'panel col3', 'aria-labelledby': 'ready-h' }, steps,
    h('h2', { id: 'ready-h', class: 'h2' }, 'Put it in pairing mode'),
    h('div', { class: 'kv hints' }, HINTS.map(([a, b]) => [h('span', { class: 'muted' }, a), h('span', null, b)])),
    h('div', null, h('div', { class: 'between' }, h('p', { class: 'lbl' }, 'Where to look'), savedBadge(store, 'pairnode')),
      choose({ label: 'Where to look', value: which, disabled: !!job, onPick: (v) => { if (v !== which) lookAt(v, !!scan && !!f.scan_clear); },
        options: [['all', 'Every node']].concat(able.map((n) => [n.serial, nodeLabel(n)]), pads.map((n) => [n.serial, nodeLabel(n) + ' · ' + padWhy(n).replace(/^U/, 'u'), 'It takes no devices itself'])) }),
      h('p', { class: 'note' }, 'With every node, the one that hears it best pairs it. It works with all of them afterwards.'),
      pads.length && able.length ? h('p', { class: 'note' }, pads.map((n, i) => { const u = usedFor(st, n); return [i ? ' ' : null, nodeLabel(n) + ' doesn’t look: it’s the controller of ', u ? linkTo(endHref(u.e), u.e.name, 'Pair') : 'a console', ' now, and takes no devices itself.']; })) : null,
      old.length && able.length ? h('p', { class: 'note' }, names(old) + (old.length === 1 ? ' needs' : ' need') + ' node firmware 0.10 or later to look.') : null),
    h('label', { class: 'check', 'data-view': '' }, h('input', { type: 'checkbox', checked: ui.pairOthers !== false, onchange: (e) => { ui.pairOthers = e.target.checked; emit(); } }), 'Show keyboards, mice and other devices'),
    why);

  const open = route.arg === 'settings';
  return [h('div', { class: 'row grow pairrow' }, ready, job ? pairPanel(st, job) : findPanel(st, scan, able, which, old)),
    store.settings?.pairing && isAdmin() ? h('details', { class: 'panel setpage', id: 'sec-settings', 'data-key': 'pairset', open: open ? '' : null },
      h('summary', null, h('h2', { class: 'h3 inl' }, 'Pairing settings')), h('div', { class: 'between' }, h('span', null), savedBadge(store, 'settings')), h('div', { class: 'setlist' }, sectionBody('pairing', store.settings))) : null];
}
