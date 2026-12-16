import { store, post, updateNode, flashBoard, LAN, ONLY_HERE } from '../api.js';
import { h, s, mark, notice, checkIcon, nodeName, realNodes } from '../dom.js';
import { newestFirmware, isOlder, updateInfo } from './nodes.js';

const STEPS = [
  ['Check the board', 'A Pimoroni Pico Plus 2 W. Other boards aren’t supported yet.'],
  ['Hold BOOTSEL and plug it into this PC', 'Plug it straight in for now. It can move to its room or to Wi-Fi afterwards.'],
  ['Flash it', 'Roamba notices a board in boot mode and offers to flash it. Nothing is written until you say so.'],
  ['Wait for it to restart', 'About 20 seconds. It comes back as a Roamba node with its own, temporary Bluetooth address.'],
  ['It joins automatically', 'When the new node connects, Roamba copies the shared Bluetooth address and every pairing to it. Then name its room on the Nodes page.'],
];

function board() {
  return s('svg', { width: 190, height: 76, viewBox: '0 0 190 76', role: 'img', 'aria-label': 'Pico board: the BOOTSEL button is the small white button near the USB port' },
    s('rect', { x: 22, y: 8, width: 160, height: 60, rx: 6, fill: 'var(--raised)', stroke: 'var(--edge)', 'stroke-width': 2 }),
    s('rect', { x: 4, y: 27, width: 22, height: 22, rx: 3, fill: 'none', stroke: 'var(--edge)', 'stroke-width': 2 }),
    s('rect', { x: 88, y: 24, width: 30, height: 28, rx: 2, fill: 'var(--line)' }),
    s('circle', { cx: 52, cy: 54, r: 7, fill: 'var(--text)' }),
    s('circle', { cx: 52, cy: 54, r: 12, fill: 'none', stroke: 'var(--brand)', 'stroke-width': 2.5 }),
    s('text', { x: 52, y: 22, 'text-anchor': 'middle', 'font-size': 11, fill: 'var(--brand)', 'font-weight': 600 }, 'BOOTSEL'),
    s('text', { x: 15, y: 66, 'text-anchor': 'middle', 'font-size': 10, fill: 'var(--muted)' }, 'USB'));
}

const FLASH_STEPS = [
  ['flashing_table', 'Partition table', 'So later updates can come over USB or Wi-Fi.'],
  ['flashing_firmware', 'Roamba firmware', 'The drive disappears and the board restarts.'],
  ['waiting_for_node', 'Waiting for the node to say hello', 'It has about 16 seconds to hear from Roamba. Leave it plugged in.'],
  ['done', 'Done', null],
];
const BUSY = ['flashing_table', 'flashing_firmware', 'waiting_for_node'];

const driveText = (d) => (/^[A-Za-z]$/.test(d) ? d + ':' : d);
const sentence = (t) => t + (/[.!?]$/.test(t) ? '' : '.');

function flashProgress(st, b) {
  const at = FLASH_STEPS.findIndex(([k]) => k === b.state);
  return h('ol', { class: 'flsteps', 'aria-label': 'Flashing progress' }, FLASH_STEPS.map(([k, t, sub], i) => {
    const done = i < at || b.state === 'done';
    const cur = i === at && b.state !== 'done';
    const title = k === 'flashing_firmware' && b.version ? t + ' ' + b.version : k === 'done' && b.serial ? 'Done: ' + nodeName(st, b.serial) + ' is a Roamba node' : t;
    return h('li', { class: 'flstep' + (cur ? ' cur' : done ? ' did' : ''), 'aria-current': cur ? 'step' : null },
      h('span', { class: 'sn' + (done ? ' done' : '') }, done ? checkIcon() : i + 1),
      h('span', null, h('span', { class: 'block' }, title + (cur ? '…' : '')), cur && sub ? h('span', { class: 'block sm muted' }, sub) : null));
  }));
}

// Step 3 of the guide: the boards in boot mode, the Flash Roamba button and the flash's progress.
function flashArea(st) {
  const boards = st.boot_boards || [];
  const local = store.ui.flash;
  const starting = local && local.state === 'starting';
  const job = boards.find((b) => BUSY.includes(b.state) || b.state === 'done' || b.state === 'failed');
  const busy = starting || (job && BUSY.includes(job.state));
  const ready = boards.filter((b) => b.state === 'ready');
  const other = boards.filter((b) => b.state === 'unsupported');
  const out = [];
  if (job) {
    if (job.state !== 'failed') out.push(flashProgress(st, job));
    if (job.state === 'failed') out.push(h('span', { class: 'block sm bad topgap12', role: 'alert' }, 'Flashing failed. ' + sentence(job.error || 'Try again')));
  }
  for (const b of ready) {
    out.push(h('span', { class: 'block sm topgap12' }, 'Found a board in boot mode on drive ', h('b', { class: 'mono' }, driveText(b.drive)), ' (' + b.board + ').'));
    if (b.error) out.push(h('span', { class: 'block sm bad', role: 'alert' }, 'The last try failed. ' + sentence(b.error)));
    out.push(h('button', { type: 'button', class: 'pri topgap12', disabled: busy || LAN, title: LAN ? ONLY_HERE : null, onclick: () => { flashBoard(b.drive); } },
      busy && local?.drive === b.drive ? 'Starting…' : (b.error ? 'Flash Roamba again' : ready.length > 1 ? 'Flash Roamba onto ' + driveText(b.drive) : 'Flash Roamba')));
    // Over the network (docs/lan-window.md), flashing a board stays on this PC.
    if (LAN) out.push(h('span', { class: 'block sm muted' }, ONLY_HERE + ': flash a board from Roamba on the PC it is plugged into.'));
  }
  for (const b of other) {
    out.push(h('span', { class: 'block sm topgap12' }, 'Drive ', h('b', { class: 'mono' }, driveText(b.drive)), ' is an ' + b.board + ' board (such as a Pico 1). It isn’t supported: Roamba needs an RP2350 board, the Pimoroni Pico Plus 2 W.'));
  }
  if (!ready.length && !busy) {
    if (!job || job.state === 'failed') out.push(h('button', { type: 'button', class: 'pri topgap12', disabled: true, title: 'Waiting for a board in boot mode' }, 'Flash Roamba'));
    if (!job) out.push(h('span', { class: 'block sm muted topgap12' }, 'Waiting for a board in boot mode…'));
  }
  if (local && local.state === 'error') out.push(h('span', { class: 'block sm bad topgap12', role: 'alert' }, sentence(local.msg)));
  return h('span', { class: 'block', 'aria-live': 'polite' }, out);
}

// Signed updates (docs/ota.md §9): whether this PC has its signing key.
function signingNote(st) {
  const sg = st.firmware_signing;
  if (!sg) return null;
  if (sg.key) return h('p', { class: 'sm muted' }, 'Signed by this PC: updates carry this PC’s Roamba key (', h('span', { class: 'mono' }, sg.fingerprint), '). Nodes on ' + sg.first_signed + ' or later take no others.');
  return notice('Make a signing key first: run `' + sg.command + '` on this PC. Nodes on ' + sg.first_signed + ' or later take only updates signed by it.', 'warn');
}

export default function firmware({ chip }) {
  const st = { ...store.state, nodes: realNodes(store.state) }; // no main computers' links
  const flashing = !!st.features?.flashing;
  const ota = !!st.features?.ota;
  const newest = newestFirmware(st);

  const head = h('header', { class: 'panel head' }, h('h1', { class: 'h1' }, 'Firmware'), chip(),
    h('span', { class: 'muted' }, newest ? ['Newest node firmware seen: ', h('b', { class: 'mono text' }, newest), ' (for the Pimoroni Pico Plus 2 W).'] : 'Node firmware for the Pimoroni Pico Plus 2 W.'));

  const guide = h('section', { class: 'panel c-tl grow2', 'aria-labelledby': 'new-h' },
    h('h2', { id: 'new-h', class: 'h2 indent' }, 'Set up a new node'),
    h('p', { class: 'sm muted indent' }, 'About two minutes. You need the board and a USB cable that carries data (some charging cables don’t).'),
    h('ol', { class: 'guide' }, STEPS.map(([t, b], i) => h('li', { class: 'gstep' },
      h('span', { class: 'gnum' }, i + 1),
      h('span', { class: 'gbody' }, h('span', { class: 'strong block' }, t), h('span', { class: 'block muted g13' }, b),
        i === 1 ? h('span', { class: 'inl topgap12' }, board(), h('span', { class: 'sm muted' }, 'Hold it, plug in, then let go.', h('br'), 'The board’s light stays off: that’s normal.')) : null,
        i === 2 && !flashing ? h('span', { class: 'block sm muted topgap12' }, 'This Roamba service can’t flash boards itself: copy the files by hand, as described below.') : null,
        i === 2 && flashing ? flashArea(st) : null,
        i === 4 ? h('a', { class: 'pri inlineb topgap12', href: '#/nodes' }, 'Open the Nodes page') : null)))),
    h('details', { class: 'by-hand' },
      h('summary', null, 'Doing it by hand, or Roamba doesn’t see the board'),
      h('ol', { class: 'sm muted handlist' },
        h('li', null, 'With BOOTSEL held as above, the board shows up as a drive named ', h('b', { class: 'mono text' }, 'RP2350'), '.'),
        h('li', null, 'Copy ', h('code', { class: 'mono' }, 'roamba_pt.uf2'), ' (the partition table) onto that drive. The drive disappears and comes back by itself.'),
        h('li', null, 'Then copy ', h('code', { class: 'mono' }, 'roamba_m4.uf2'), ' onto it. The drive disappears again and the node starts, with Roamba running so it keeps the new firmware.'),
        h('li', null, 'No drive at all? Try another cable or USB port, and hold BOOTSEL until it’s fully plugged in.'))));

  const list = h('section', { class: 'panel c-br col3', 'aria-labelledby': 'up-h' },
    h('h2', { id: 'up-h', class: 'h2' }, 'Your nodes'),
    st.nodes.length ? st.nodes.map((n) => {
      const old = isOlder(n.firmware, newest);
      if (ota) {
        const u = updateInfo(st, n);
        const can = old && n.plugged_in && st.firmware_available && !isOlder(n.firmware, '0.9.0');
        const busy = ['starting', 'sending', 'verifying', 'restarting', 'confirming'].includes(u.state);
        return h('div', { class: 'frow' },
          mark(n.plugged_in ? 'nodeok' : 'nodeoff'),
          h('span', { class: 'grow0' }, h('span', { class: 'block strong' }, n.name || '…' + n.serial.slice(-4)),
            h('span', { class: 'mono sm block ' + (old ? 'changed' : 'muted') }, (n.firmware || '?') + (old ? ' ▲ ' + newest + ' available' : n.plugged_in ? ' · current' : ' · not plugged in')),
            u.text ? h('span', { class: 'sm block ' + (u.kind === 'bad' ? 'bad' : 'muted') }, u.text) : null),
          can
            ? h('button', { type: 'button', class: 'act solid', disabled: busy, onclick: () => { updateNode(n.serial); } }, 'Update')
            : h('span', { class: 'sm muted' }, !n.plugged_in ? 'Unreachable' : old ? 'Flash by USB once' : 'Up to date'));
      }
      return h('div', { class: 'frow' },
        mark(n.plugged_in ? 'nodeok' : 'nodeoff'),
        h('span', { class: 'grow0' }, h('span', { class: 'block strong' }, n.name || '…' + n.serial.slice(-4)),
          h('span', { class: 'mono sm block ' + (old ? 'changed' : 'muted') }, (n.firmware || '?') + (old ? ' ▲ ' + newest + ' available' : n.plugged_in ? ' · current' : ' · not plugged in'))),
        old && n.plugged_in
          ? h('button', { type: 'button', class: 'act solid', disabled: !flashing, title: flashing ? null : 'Not ready yet', onclick: () => post('/nodes/' + n.serial + '/update', {}, 'node:' + n.serial) }, 'Update')
          : h('span', { class: 'sm muted' }, n.plugged_in ? 'Up to date' : 'Unreachable'));
    }) : h('p', { class: 'sm muted' }, 'No nodes yet.'),
    ota && st.nodes.some((x) => x.link === 'wifi') ? notice('Updating over Wi-Fi is broken right now: the node may not come back until it is plugged in by USB, and may roll back. Updating over USB works.', 'warn') : null,
    ota ? signingNote(st) : null,
    ota ? h('p', { class: 'sm muted' }, 'Nodes on firmware 0.9.0 or later update over USB or Wi-Fi from here. Older ones need the new .uf2 flashed by USB once (see the guide).')
      : !flashing ? notice('Updating a node from this window isn’t ready yet. Until then, flash the new .uf2 by hand (see the guide).') : null,
    h('p', { class: 'sm muted' }, 'An update restarts the node by itself, no button needed. Its devices drop for about 10 seconds and may reconnect in another room meanwhile.'));

  return h('main', { class: 'main' }, head, h('div', { class: 'row grow' }, guide, list));
}
