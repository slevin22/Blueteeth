import { store, post, updateNode } from '../api.js';
import { h, s, mark, notice } from '../dom.js';
import { newestFirmware, isOlder, updateInfo } from './nodes.js';

const STEPS = [
  ['Check the board', 'A Pimoroni Pico Plus 2 W. Other boards aren’t supported yet.'],
  ['Hold BOOTSEL and plug it into this PC', 'Plug it straight in for now. It can move to its room or to Wi-Fi afterwards.'],
  ['Flash it', 'Roamba notices a board in boot mode and offers to flash it. Nothing is written until you say so.'],
  ['Wait for it to restart', 'About 20 seconds. It comes back as a Roamba node with its own, temporary Bluetooth address.'],
  ['Give it the shared identity', 'On the Nodes page, Set up copies the shared address and every pairing to it. Then put it in its room.'],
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

export default function firmware({ chip }) {
  const st = store.state;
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
        i === 2 && !flashing ? h('span', { class: 'block topgap12' }, notice('Flashing from this window needs node firmware 0.8. For now copy the `.uf2` file onto the board’s drive by hand, as described below.')) : null,
        i === 2 && flashing ? h('button', { type: 'button', class: 'pri topgap12', disabled: true, title: 'Waiting for a board in boot mode' }, 'Flash Roamba') : null,
        i === 4 ? h('a', { class: 'pri inlineb topgap12', href: '#/nodes' }, 'Open the Nodes page') : null)))),
    h('details', { class: 'by-hand' },
      h('summary', null, 'Doing it by hand, or Roamba doesn’t see the board'),
      h('ol', { class: 'sm muted handlist' },
        h('li', null, 'With BOOTSEL held as above, the board shows up as a drive named ', h('b', { class: 'mono text' }, 'RP2350'), '.'),
        h('li', null, 'Copy the Roamba node ', h('code', { class: 'mono' }, '.uf2'), ' file onto that drive.'),
        h('li', null, 'The drive disappears by itself when the copy is done; the node restarts.'),
        h('li', null, 'No drive at all? Try another cable or USB port, and hold BOOTSEL until it’s fully plugged in.'))));

  const list = h('section', { class: 'panel c-br col3', 'aria-labelledby': 'up-h' },
    h('h2', { id: 'up-h', class: 'h2' }, 'Your nodes'),
    st.nodes.length ? st.nodes.map((n) => {
      const old = isOlder(n.firmware, newest);
      if (ota) {
        const u = updateInfo(st, n);
        const can = old && n.plugged_in && st.firmware_available && !isOlder(n.firmware, '0.9.0');
        const busy = ['starting', 'sending', 'verifying', 'restarting'].includes(u.state);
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
          ? h('button', { type: 'button', class: 'act solid', disabled: !flashing, title: flashing ? null : 'Needs node firmware 0.8', onclick: () => post('/nodes/' + n.serial + '/update', {}, 'node:' + n.serial) }, 'Update')
          : h('span', { class: 'sm muted' }, n.plugged_in ? 'Up to date' : 'Unreachable'));
    }) : h('p', { class: 'sm muted' }, 'No nodes yet.'),
    ota ? h('p', { class: 'sm muted' }, 'Nodes on firmware 0.9.0 or later update over USB or Wi-Fi from here. Older ones need the new .uf2 flashed by USB once (see the guide).')
      : !flashing ? notice('Updating a node from this window needs node firmware 0.8. Until then, flash the new .uf2 by hand (see the guide).') : null,
    h('p', { class: 'sm muted' }, 'An update restarts the node by itself, no button needed. Its devices drop for about 10 seconds and may reconnect in another room meanwhile.'));

  return h('main', { class: 'main' }, head, h('div', { class: 'row grow' }, guide, list));
}
