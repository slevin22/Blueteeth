import { store, emit, flashBoard, flashSerial, updateNode, LAN, ONLY_HERE } from '../api.js';
import { h, s, mark, notice, updateNotice, checkIcon, nodeName, nodeLabel, realNodes, confirmBox } from '../dom.js';
import { nodeIcon } from '../icons.js';
import { newestFirmware, isOlder, OTA_FIRMWARE, updateInfo, updateText, updateButton, updateAsk, borrowOffer, availFor, boardUpdates, updatable } from './nodes.js';
import { offlineText, isSoftware } from '../wifi.js';

const STEPS = [
  ['Check the board', 'A Pimoroni Pico Plus 2 W, a Raspberry Pi Pico 2 W or a Raspberry Pi Pico W. A Pico W takes updates by USB only.'],
  ['Hold BOOTSEL and plug it into this PC', 'Plug it straight in for now. It can move to its room or to Wi-Fi afterwards.'],
  ['Flash it', 'Blueteeth notices a board in boot mode and offers to flash it. Nothing is written until you say so.'],
  ['Wait for it to restart', 'About 20 seconds. It comes back as a Blueteeth node with its own, temporary Bluetooth address.'],
  ['It joins automatically', 'When the new node connects, Blueteeth copies the shared Bluetooth address and every pairing to it. Then name it and choose its room on its page under Nodes.'],
];

function board() {
  return s('svg', { width: 190, height: 76, viewBox: '0 0 190 76', role: 'img', 'aria-label': 'The board: the BOOTSEL button is the small white button near the USB port' },
    s('rect', { x: 22, y: 8, width: 160, height: 60, rx: 6, fill: 'var(--raised)', stroke: 'var(--edge)', 'stroke-width': 2 }),
    s('rect', { x: 4, y: 27, width: 22, height: 22, rx: 3, fill: 'none', stroke: 'var(--edge)', 'stroke-width': 2 }),
    s('rect', { x: 88, y: 24, width: 30, height: 28, rx: 2, fill: 'var(--line)' }),
    s('circle', { cx: 52, cy: 54, r: 7, fill: 'var(--text)' }),
    s('circle', { cx: 52, cy: 54, r: 12, fill: 'none', stroke: 'var(--brand)', 'stroke-width': 2.5 }),
    s('text', { x: 52, y: 22, 'text-anchor': 'middle', 'font-size': 11, fill: 'var(--brand)', 'font-weight': 600 }, 'BOOTSEL'),
    s('text', { x: 12, y: 62, 'text-anchor': 'middle', 'font-size': 9, fill: 'var(--muted)' }, 'USB'));
}

const FLASH_STEPS = [
  ['flashing_table', 'Partition table', 'So later updates can come over USB or Wi-Fi.'],
  ['flashing_firmware', 'Blueteeth firmware', 'The drive disappears and the board restarts.'],
  ['waiting_for_node', 'Waiting for the node to say hello', 'It has about 16 seconds to hear from Blueteeth. Leave it plugged in.'],
  ['done', 'Done', null],
];
const BUSY = ['flashing_table', 'flashing_firmware', 'waiting_for_node'];

const driveText = (d) => (/^[A-Za-z]$/.test(d) ? d + ':' : d);
const sentence = (t) => t + (/[.!?]$/.test(t) ? '' : '.');

function flashProgress(st, b) {
  // A Pico W (RP2040) has no partition table and no trial to pass.
  const pico1 = b.board === 'RP2040';
  const steps = FLASH_STEPS.filter(([k]) => !(pico1 && k === 'flashing_table'))
    .map(([k, t, sub]) => [k, t, pico1 && k === 'waiting_for_node' ? 'Leave it plugged in.' : sub]);
  const at = steps.findIndex(([k]) => k === b.state);
  return h('ol', { class: 'flsteps', 'aria-label': 'Flashing progress' }, steps.map(([k, t, sub], i) => {
    const done = i < at || b.state === 'done';
    const cur = i === at && b.state !== 'done';
    const title = k === 'flashing_firmware' && b.version ? t + ' ' + b.version : k === 'done' && b.serial ? 'Done: ' + nodeName(st, b.serial) + ' is a Blueteeth node' : t;
    return h('li', { class: 'flstep' + (cur ? ' cur' : done ? ' did' : ''), 'aria-current': cur ? 'step' : null },
      h('span', { class: 'sn' + (done ? ' done' : '') }, done ? checkIcon() : i + 1),
      h('span', null, h('span', { class: 'block' }, title + (cur ? '…' : '')), cur && sub ? h('span', { class: 'block sm muted' }, sub) : null));
  }));
}

// Step 3 of the guide: the boards in boot mode, the Flash Blueteeth button and the flash's progress.
function flashArea(st) {
  const boards = st.boot_boards || [];
  const local = store.ui.flash;
  const starting = local && local.state === 'starting';
  const job = boards.find((b) => BUSY.includes(b.state) || b.state === 'done' || b.state === 'failed');
  const busy = starting || (job && BUSY.includes(job.state));
  const ready = boards.filter((b) => b.state === 'ready');
  const out = [];
  if (job) {
    if (job.state !== 'failed') out.push(flashProgress(st, job));
    if (job.state === 'failed') out.push(h('span', { class: 'block sm bad topgap12', role: 'alert' }, 'Flashing failed. ' + sentence(job.error || 'Try again')));
  }
  for (const b of ready) {
    const kinds = b.boards || [];
    // The drive names the chip only: an RP2350 may be a Pimoroni Pico Plus 2 W or a Pico 2 W, whose builds differ.
    const as = store.ui.flashAs[b.drive] || (kinds[0] && kinds[0].sdk) || null;
    const shown = kinds.length === 1 ? kinds[0].name : b.board;
    out.push(h('span', { class: 'block sm topgap12' }, 'Found a board in boot mode on drive ', h('b', { class: 'mono' }, driveText(b.drive)), ' (' + shown + ').'));
    if (kinds.length > 1) {
      const id = 'flash-as-' + b.drive;
      out.push(h('span', { class: 'block sm topgap12' }, h('label', { for: id }, 'Which board is it? '),
        h('select', { id, class: 'fld', disabled: busy, onchange: (e) => { store.ui.flashAs[b.drive] = e.target.value; emit(); } },
          kinds.map((k) => h('option', { value: k.sdk, selected: k.sdk === as }, k.name)))));
    }
    if (b.error) out.push(h('span', { class: 'block sm bad', role: 'alert' }, 'The last try failed. ' + sentence(b.error)));
    out.push(h('button', { type: 'button', class: 'pri topgap12', disabled: busy || LAN, title: LAN ? ONLY_HERE : null, onclick: () => { flashBoard(b.drive, as); } },
      busy && local?.drive === b.drive ? 'Starting…' : (b.error ? 'Flash Blueteeth again' : ready.length > 1 ? 'Flash Blueteeth onto ' + driveText(b.drive) : 'Flash Blueteeth')));
    // Over the network (docs/lan-window.md), flashing a board stays on this PC.
    if (LAN) out.push(h('span', { class: 'block sm muted' }, ONLY_HERE + ': flash a board from Blueteeth on the PC it is plugged into.'));
  }
  if (!ready.length && !busy) {
    if (!job || job.state === 'failed') out.push(h('button', { type: 'button', class: 'pri topgap12', disabled: true, title: 'Waiting for a board in boot mode' }, 'Flash Blueteeth'));
    if (!job) out.push(h('span', { class: 'block sm muted topgap12' }, 'Waiting for a board in boot mode…'));
  }
  if (local && local.state === 'error') out.push(h('span', { class: 'block sm bad topgap12', role: 'alert' }, sentence(local.msg)));
  return h('span', { class: 'block', 'aria-live': 'polite' }, out);
}

// ESP32 boards (docs/esp32.md): flashed over their USB-serial port through the chip's own loader.
const ESP_STEPS = [
  ['Check the board', 'An original ESP32 (not an S2, S3, C3 or C6) with 4 MB of flash. Blueteeth has firmware for the M5Stack ATOM U so far.'],
  ['Plug it into this PC', 'Most ESP32 boards start their loader by themselves: no button to hold.'],
  ['Flash it', 'Blueteeth lists boards on USB-serial ports. Nothing is written until you say so.'],
  ['It joins automatically', 'About 3 minutes in all. Then name it and choose its room on its page under Nodes.'],
];
const SERIAL_STEPS = [
  ['connecting', 'Reaching the board’s loader', 'The board restarts into it.'],
  ['writing', 'Blueteeth firmware', 'About 2 minutes. Leave it plugged in.'],
  ['waiting_for_node', 'Waiting for the node to say hello', 'It restarts as a Blueteeth node.'],
  ['done', 'Done', null],
];
const SERIAL_BUSY = ['connecting', 'writing', 'waiting_for_node'];

function serialProgress(st, job) {
  const at = SERIAL_STEPS.findIndex(([k]) => k === job.state);
  const pct = job.total ? Math.floor((100 * job.done) / job.total) : 0;
  return h('ol', { class: 'flsteps', 'aria-label': 'Flashing progress' }, SERIAL_STEPS.map(([k, t, sub], i) => {
    const done = i < at || job.state === 'done';
    const cur = i === at && job.state !== 'done';
    const title = k === 'writing' && job.version ? t + ' ' + job.version : k === 'done' && job.serial ? 'Done: ' + nodeName(st, job.serial) + ' is a Blueteeth node' : t;
    return h('li', { class: 'flstep' + (cur ? ' cur' : done ? ' did' : ''), 'aria-current': cur ? 'step' : null },
      h('span', { class: 'sn' + (done ? ' done' : '') }, done ? checkIcon() : i + 1),
      h('span', null, h('span', { class: 'block' }, title + (cur ? '…' : ''),
        // Not read out each time it changes: the bar below says it when asked.
        cur && k === 'writing' ? h('span', { 'aria-hidden': 'true' }, ' ' + pct + ' %') : null),
        cur && k === 'writing' ? h('span', { class: 'bar', role: 'progressbar', 'aria-valuenow': pct, 'aria-valuemin': 0, 'aria-valuemax': 100, 'aria-label': 'Written' }, h('span', { class: 'fill', style: { width: pct + '%' } })) : null,
        cur && sub ? h('span', { class: 'block sm muted' }, sub) : null));
  }));
}

// Step 3 of the ESP32 guide: boards on USB-serial ports, the Flash Blueteeth button and the flash's progress.
function serialArea(st) {
  const ports = st.serial_boards || [];
  const kinds = (st.esp32_boards || []).filter((b) => b.version);
  const local = store.ui.serialFlash;
  const job = st.serial_flash;
  const busy = (local && local.state === 'starting') || (job && SERIAL_BUSY.includes(job.state));
  const out = [];
  if (job && job.state !== 'failed') out.push(serialProgress(st, job));
  if (job && job.state === 'failed') out.push(h('span', { class: 'block sm bad topgap12', role: 'alert' }, 'Flashing failed. ' + sentence(job.error || 'Try again')));
  if (!kinds.length) {
    out.push(h('span', { class: 'block sm muted topgap12' }, 'This PC has no ESP32 firmware to flash.'));
    return h('span', { class: 'block', 'aria-live': 'polite' }, out);
  }
  const asked = store.ui.serialAsk; // the port, and the node on it then: another one there is asked about anew
  if (asked && !ports.some((p) => p.port === asked.port && (p.node || null) === asked.node)) store.ui.serialAsk = null;
  for (const p of ports) {
    const node = p.node ? st.nodes.find((n) => n.serial === p.node) : null;
    const who = p.node ? nodeName(st, p.node) : null;
    const own = kinds.find((k) => k.sdk === node?.board?.sdk);
    const as = store.ui.serialAs[p.port] || (own || kinds[0]).sdk;
    const version = kinds.find((k) => k.sdk === as)?.version;
    out.push(h('span', { class: 'block sm topgap12' }, p.node
      ? [h('b', null, who), ' runs on ', h('b', { class: 'mono' }, p.port), node?.firmware ? ', firmware ' + node.firmware : '', '. Update it from the list of nodes, or reflash it here if that doesn’t work.']
      : ['Found a USB-serial board on ', h('b', { class: 'mono' }, p.port), '.']));
    if (kinds.length > 1) {
      const id = 'serial-as-' + p.port;
      out.push(h('span', { class: 'inl topgap12' }, h('label', { for: id, class: 'sm' }, 'Which board is it?'),
        h('select', { id, class: 'fld', disabled: busy, onchange: (e) => { store.ui.serialAs[p.port] = e.target.value; emit(); } },
          kinds.map((k) => h('option', { value: k.sdk, selected: k.sdk === as }, k.name)))));
    }
    if (store.ui.serialAsk?.port === p.port && !busy && !LAN) {
      // Asked first: a node goes away for a while, and a board without one could be someone's other project.
      const on = node?.devices || 0;
      const title = p.node ? 'Reflash ' + who + ' with ' + version + '?' : 'Flash Blueteeth onto ' + p.port + '?';
      const why = p.node
        ? 'It is offline for about 3 minutes' + (on ? ', and its ' + (on === 1 ? 'device disconnects' : on + ' devices disconnect') : '') + '. Its pairings, Wi-Fi and settings stay. Leave it plugged in.'
        : 'This replaces whatever is on the board on that port. It can’t be undone.';
      out.push(confirmBox({ id: 'ser-' + p.port, cls: 'topgap12', title, why, yes: p.node ? 'Reflash it' : 'Replace it and flash',
        onYes: () => { store.ui.serialAsk = null; flashSerial(p.port, as, p.node); }, onNo: () => { store.ui.serialAsk = null; emit(); } }));
      continue;
    }
    out.push(h('button', { type: 'button', class: (p.node ? 'act' : 'pri') + ' topgap12', disabled: busy || LAN, title: LAN ? ONLY_HERE : null, onclick: () => { store.ui.serialAsk = { port: p.port, node: p.node || null }; emit(); } },
      busy && local?.port === p.port ? 'Starting…' : p.node ? 'Reflash ' + who + '…' : 'Flash Blueteeth onto ' + p.port + '…'));
  }
  if (!ports.length && !busy) out.push(h('span', { class: 'block sm muted topgap12' }, 'Waiting for an ESP32 board on a USB-serial port…'));
  if (LAN) out.push(h('span', { class: 'block sm muted' }, ONLY_HERE + ': flash a board from Blueteeth on the PC it is plugged into.'));
  if (local && local.state === 'error') out.push(h('span', { class: 'block sm bad topgap12', role: 'alert' }, sentence(local.msg)));
  return h('span', { class: 'block', 'aria-live': 'polite' }, out);
}

// The steps for a Pico, in BOOTSEL mode.
function picoGuide(st, flashing) {
  return [
    h('p', { class: 'sm muted' }, 'About two minutes. You need the board and a USB cable that carries data (some charging cables don’t).'),
    h('ol', { class: 'guide' }, STEPS.map(([t, b], i) => h('li', { class: 'gstep' },
      h('span', { class: 'gnum' }, i + 1),
      h('span', { class: 'gbody' }, h('span', { class: 'strong block' }, t), h('span', { class: 'block muted g13' }, b),
        i === 1 ? h('span', { class: 'inl topgap12' }, board(), h('span', { class: 'sm muted' }, 'Hold it, plug in, then let go.', h('br'), 'The board’s light stays off: that’s normal.')) : null,
        i === 2 && !flashing ? h('span', { class: 'block sm muted topgap12' }, 'This Blueteeth service can’t flash boards itself: copy the files by hand, as described below.') : null,
        i === 2 && flashing ? flashArea(st) : null,
        i === 4 ? h('a', { class: 'pri inlineb topgap12', href: '#/nodes' }, 'See your nodes') : null)))),
    h('details', { class: 'by-hand' },
      h('summary', null, 'Doing it by hand, or Blueteeth doesn’t see the board'),
      h('ol', { class: 'sm muted handlist' },
        h('li', null, 'With BOOTSEL held as above, the board shows up as a drive named ', h('b', { class: 'mono text' }, 'RP2350'), ' (a Pico W: ', h('b', { class: 'mono text' }, 'RPI-RP2'), '). Take the files from the folder for your board: ', h('code', { class: 'mono' }, 'pimoroni'), ', ', h('code', { class: 'mono' }, 'pico2_w'), ' or ', h('code', { class: 'mono' }, 'pico_w'), '.'),
        h('li', null, 'Copy ', h('code', { class: 'mono' }, 'blueteeth_pt.uf2'), ' (the partition table) onto that drive. The drive disappears and comes back by itself. (A Pico W has none: skip this.)'),
        h('li', null, 'Then copy ', h('code', { class: 'mono' }, 'blueteeth_m4.uf2'), ' onto it. The drive disappears again and the node starts, with Blueteeth running so it keeps the new firmware.'),
        h('li', null, 'No drive at all? Try another cable or USB port, and hold BOOTSEL until it’s fully plugged in.')))];
}

// The steps for an ESP32, on a USB-serial port. A node that won't take an update is reflashed here too.
function esp32Guide(st, flashing) {
  return [
    h('p', { class: 'sm muted' }, 'Sets up a new board, or reflashes a node. ESP32 boards work like the Picos, a little slower: an update takes about 3 minutes over USB. The Nodes part of the guide says which models work and their limits.'),
    h('ol', { class: 'guide' }, ESP_STEPS.map(([t, b], i) => h('li', { class: 'gstep' },
      h('span', { class: 'gnum' }, i + 1),
      h('span', { class: 'gbody' }, h('span', { class: 'strong block' }, t), h('span', { class: 'block muted g13' }, b),
        i === 2 && flashing ? serialArea(st) : null,
        i === 2 && !flashing ? h('span', { class: 'block sm muted topgap12' }, 'This Blueteeth service can’t flash ESP32 boards itself.') : null,
        i === 3 ? h('a', { class: 'pri inlineb topgap12', href: '#/nodes' }, 'See your nodes') : null))))];
}

// What the tab that isn't open has to say: a board waiting there, or one being flashed.
function tabNews(st, kind) {
  if (kind === 'pico') {
    const boards = st.boot_boards || [];
    return boards.some((b) => BUSY.includes(b.state)) ? 'flashing' : boards.some((b) => b.state === 'ready') ? 'board found' : boards.some((b) => b.state === 'failed') ? 'failed' : null;
  }
  const job = st.serial_flash?.state;
  return SERIAL_BUSY.includes(job) ? 'flashing' : job === 'failed' ? 'failed' : (st.serial_boards || []).some((p) => !p.node) ? 'board found' : null;
}

// One panel for both kinds of board, the Picos first. ESP32 boards only from a service that knows them.
const BOARD_TABS = [['pico', 'Pico'], ['esp32', 'ESP32']];
function setUp(st, flashing, corner) {
  const both = Array.isArray(st.serial_boards);
  const open = both && store.ui.boardTab === 'esp32' ? 'esp32' : 'pico';
  const pick = (kind) => { store.ui.boardTab = kind; emit(); requestAnimationFrame(() => document.getElementById('board-' + kind)?.focus()); };
  const keys = (e) => {
    const to = { ArrowLeft: 'pico', Home: 'pico', ArrowRight: 'esp32', End: 'esp32' }[e.key];
    if (to) { e.preventDefault(); pick(to); }
  };
  const guide = open === 'esp32' ? esp32Guide(st, flashing) : picoGuide(st, flashing);
  return h('section', { class: 'panel grow2 ' + corner, 'aria-labelledby': 'new-h' },
    h('div', { class: 'between wrap gap12 panelhead' }, h('h2', { id: 'new-h', class: 'h2' }, 'Set up a node'),
      both ? h('div', { class: 'tabs inpanel', role: 'tablist', 'aria-labelledby': 'new-h', 'data-view': '', onkeydown: keys }, BOARD_TABS.map(([kind, label]) => {
        const news = kind === open ? null : tabNews(st, kind);
        return h('button', { type: 'button', role: 'tab', id: 'board-' + kind, 'aria-selected': kind === open ? 'true' : 'false', 'aria-controls': 'board-guide', tabindex: kind === open ? 0 : -1, onclick: () => pick(kind) },
          label, news ? h('span', { class: 'sm ' + (news === 'failed' ? 'bad' : 'live') }, news) : null);
      })) : null),
    both ? h('div', { id: 'board-guide', role: 'tabpanel', 'aria-labelledby': 'board-' + open }, guide) : guide);
}

// Signed updates (docs/ota.md §9): whether this PC has its signing key.
function signingNote(st) {
  const sg = st.firmware_signing;
  if (!sg) return null;
  if (sg.key) return h('p', { class: 'sm muted' }, 'Signed by this PC: updates carry this PC’s Blueteeth key (', h('span', { class: 'mono' }, sg.fingerprint), '). Nodes on ' + sg.first_signed + ' or later take no others.');
  return notice('Make a signing key first: run `' + sg.command + '` on this PC. Nodes on ' + sg.first_signed + ' or later take only updates signed by it.', 'warn');
}

// "Update all": one node after the other, so no two rooms are without their node at once. It goes on if the page is
// left; it stops at the first that fails, leaving the rest as they were. store.ui.updateAll: { at, of, failed }.
const UPDATING = ['sending', 'verifying', 'restarting', 'confirming'];
async function updateAll(serials) {
  const run = store.ui.updateAll = { at: 0, of: serials.length, failed: null };
  const node = (serial) => store.state.nodes.find((n) => n.serial === serial);
  for (const serial of serials) {
    run.at += 1; emit();
    const n = node(serial);
    if (!n || !updatable(store.state).some((x) => x.serial === serial)) continue; // updated or gone meanwhile
    let ok = await updateNode(serial);
    // Until the node says how it ended; ten minutes is far beyond any update.
    for (let i = 0; ok && i < 600 && UPDATING.includes(node(serial)?.update?.state); i++) await new Promise((done) => setTimeout(done, 1000));
    const state = node(serial)?.update?.state;
    ok = ok && state !== 'failed' && !UPDATING.includes(state);
    if (!ok) { run.failed = nodeLabel(n); break; }
  }
  run.done = true;
  emit();
}
export function updateAllRow(st) {
  const run = store.ui.updateAll;
  if (run && !run.done) return h('p', { class: 'sm muted nomar', role: 'status' }, 'Updating all: node ' + run.at + ' of ' + run.of + '. Keep this window open until the last one is done.');
  const due = updatable(st).map((n) => n.serial);
  const failed = run?.failed ? h('p', { class: 'sm bad nomar', role: 'alert' }, 'Stopped: ' + run.failed + ' didn’t update. The nodes after it were left as they are.') : null;
  if (due.length < 2) return failed;
  return h('div', null, failed, store.ui.updateAllAsk
    ? confirmBox({ id: 'updall', title: 'Update ' + due.length + ' nodes?', yes: 'Update all',
      why: 'They update one at a time. Each restarts: its devices drop for a few seconds and may reconnect through another node meanwhile. Keep this window open until the last one is done.',
      onYes: () => { store.ui.updateAllAsk = null; updateAll(due); }, onNo: () => { store.ui.updateAllAsk = null; emit(); } })
    : h('button', { type: 'button', class: 'act solid', onclick: () => { store.ui.updateAllAsk = true; emit(); } }, 'Update all…'));
}

// Nodes → Set up a node: a new board, and the firmware of those there are.
export function setUpPage({ chip }) {
  const st = { ...store.state, nodes: realNodes(store.state) }; // no main computers' links
  const flashing = !!st.features?.flashing;
  const ota = !!st.features?.ota;
  const newest = newestFirmware(st);

  const head = h('header', { class: 'panel head' }, h('a', { class: 'link', href: '#/nodes' }, '← All nodes'), h('h1', { class: 'h1' }, 'Set up and update'), chip(),
    h('span', { class: 'muted' }, newest ? ['Newest node firmware seen: ', h('b', { class: 'mono text' }, newest), '.'] : 'Node firmware for the Pimoroni Pico Plus 2 W, the Pico 2 W, the Pico W and ESP32 boards.'));

  // With nodes, they come first and the setup guide after.
  const first = st.nodes.length > 0;
  const guide = setUp(st, flashing, first ? 'c-br' : 'c-tl');

  // Every Blueteeth service with this window updates nodes itself (features.ota); without it, by hand.
  const list = h('section', { class: 'panel col3 ' + (first ? 'c-tl' : 'c-br'), 'aria-labelledby': 'up-h' },
    h('h2', { id: 'up-h', class: 'h2' }, 'Your nodes'),
    ota ? updateAllRow(st) : null,
    st.nodes.length ? st.nodes.map((n) => {
      const avail = availFor(st, n);
      // A software node is updated with Blueteeth itself, never from here.
      const soft = isSoftware(n);
      const old = !soft && isOlder(n.firmware, avail || newest);
      const u = updateInfo(st, n);
      const can = ota && old && n.plugged_in && avail && boardUpdates(n) && !isOlder(n.firmware, OTA_FIRMWARE);
      const busy = ['starting', 'sending', 'verifying', 'restarting', 'confirming'].includes(u.state);
      const ask = can ? updateAsk(st, n) : null;
      const there = n.newer_here; // this PC has newer firmware than the server that holds it
      return h('div', { class: 'frow', 'data-key': 'fw-' + n.serial },
        h('span', { class: 'iconrow' }, mark(n.plugged_in ? 'nodeok' : 'nodeoff'), nodeIcon(n.serial, 18)),
        h('span', { class: 'grow0' }, h('span', { class: 'block strong' }, nodeLabel(n)),
          h('span', { class: 'mono sm block ' + (old || there ? 'changed' : 'muted') }, (n.firmware || '?') + (n.board ? ' · ' + n.board.name : '') + (there ? ' ▲ ' + there.version + ' on this PC' : old ? ' ▲ ' + (avail || newest) + ' available' : '')),
          can || there || u.state === 'borrowing' ? null : h('span', { class: 'sm muted block' }, !n.plugged_in ? offlineText(n) : soft ? 'Comes with Blueteeth' : !old && avail && isOlder(avail, n.firmware) ? 'Newer than ' + (n.held_by?.name || 'this PC') + '’s' : !old ? 'Up to date' : !boardUpdates(n) ? 'USB drive only' : ota ? 'Flash by USB once' : 'Flash by hand'),
          u.text ? h('span', { class: 'sm block ' + (u.kind === 'bad' ? 'bad' : 'muted') }, updateText(u)) : null,
          !boardUpdates(n) && n.board.why ? h('span', { class: 'sm muted block' }, n.board.why) : null),
        can && !ask ? updateButton(n, 'Update', busy) : h('span'),
        ask || borrowOffer(n));
    }) : h('p', { class: 'sm muted' }, 'No nodes yet.'),
    ota ? signingNote(st) : null,
    ota ? h('p', { class: 'sm muted' }, 'Nodes on firmware 0.9.0 or later update over USB or Wi-Fi from here. Older ones need the new .uf2 flashed by USB once (see the guide).')
      : notice('This Blueteeth service can’t update nodes from the window. Flash the new .uf2 by hand (see the guide), or update Blueteeth on this PC.', 'info'),
    h('p', { class: 'sm muted' }, 'An update restarts the node by itself, no button needed. Its devices drop for a few seconds and may reconnect through another node meanwhile.'));

  return h('main', { class: 'main' }, head, updateNotice(store.state), h('div', { class: 'row grow' }, first ? [list, guide] : [guide, list]));
}
