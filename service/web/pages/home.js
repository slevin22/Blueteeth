import { store, looksOnly, isAdmin, isLimited } from '../api.js';
import { roomsPanel } from '../places.js';
import { bluetoothInfo, ownAddressNotice, updatable } from './nodes.js';
import { h, s, checkIcon, triIcon, updateNotice, clockNotice, hhmm, devLabel, visibleDevices, liveSlots, realNodes, weakLevel, aboutTime } from '../dom.js';

function ring(taken, total) {
  const f = total ? Math.min(1, taken / total) : 0;
  const a = Math.PI * f;
  const x = (100 - 80 * Math.cos(a)).toFixed(1), y = (100 - 80 * Math.sin(a)).toFixed(1);
  return s('svg', { viewBox: '0 0 200 110', class: 'ringsvg', role: 'img', 'aria-label': taken + ' of ' + total + ' player slots taken' },
    s('path', { d: 'M20 100a80 80 0 0 1 160 0', fill: 'none', stroke: 'var(--line)', 'stroke-width': 14, 'stroke-linecap': 'round' }),
    f > 0 ? s('path', { d: 'M20 100a80 80 0 0 1 ' + (f >= 1 ? '160 0' : (x - 20) + ' ' + (y - 100)), fill: 'none', stroke: 'var(--live)', 'stroke-width': 14, 'stroke-linecap': 'round' }) : null,
    s('text', { x: 100, y: 84, 'text-anchor': 'middle', 'font-size': 30, 'font-weight': 700, fill: 'var(--text)' }, taken + ' of ' + total),
    s('text', { x: 100, y: 104, 'text-anchor': 'middle', 'font-size': 12, fill: 'var(--muted)' }, 'player slots taken'));
}

const driverName = (st) => (st.service.system === 'Linux' ? 'USB/IP driver' : 'usbip-win2 driver');

const DAYS = ['Mondays', 'Tuesdays', 'Wednesdays', 'Thursdays', 'Fridays', 'Saturdays', 'Sundays'];

// What a new installation still needs, in order (docs/gui-plan.md §4.1); null once every step is done.
function setupPanel(st, boards, devs) {
  if (st.service.role === 'client' || isLimited()) return null; // set up from one of the cluster's servers, by an administrator
  const linux = st.service.system === 'Linux';
  const link = (href, text) => h('a', { class: 'link', href }, text);
  const steps = [
    [st.service.usbip, 'Install the ' + driverName(st),
      linux ? 'It hands controllers to this PC. Install the usbip package (linux-tools-generic on Ubuntu); this page notices by itself.'
        : 'It hands controllers to Windows. Install usbip-win2, then restart the PC.'],
    [boards.some((n) => n.plugged_in), 'Connect a node',
      ['Plug a new board into this PC: the ', link('#/firmware', 'Firmware page'), ' sets it up. Or run a spare USB Bluetooth adapter as one, on the ', link('#/nodes', 'Nodes page'), '.']],
    [!!st.shared_identity || st.features?.identity === false, 'Get the shared Bluetooth address',
      ['Taken from the first node by itself, a few seconds after it connects. Every node then uses it. To add this PC to a cluster, ', link('#/network/join', 'join it'), ' before pairing anything here.']],
    [devs.length > 0, 'Pair your first device',
      ['Put a controller in pairing mode, then look for it on the ', link('#/pair', 'Pair page'), '.']],
  ];
  if (steps.every(([done]) => done)) return null;
  if (st.rooms) steps.push([st.rooms.length > 0, 'Put your nodes and PCs in rooms (optional)', 'Once a node is connected, press Edit rooms here. Automations and Home then know what is where.']);
  const next = steps.findIndex(([done]) => !done);
  return h('section', { class: 'panel setup', 'aria-labelledby': 'setup-h', 'data-key': 'setup' },
    h('h2', { id: 'setup-h', class: 'h2' }, 'Finish setting up'),
    h('ol', { class: 'setupsteps' }, steps.map(([done, title, how], i) =>
      h('li', { class: done ? 'done' : i === next ? 'next' : null, 'aria-current': i === next ? 'step' : null },
        h('span', { class: 'sn' + (done ? ' done' : ''), 'aria-hidden': 'true' }, done ? '✓' : String(i + 1)),
        h('div', null, h('p', { class: 'strong' }, title, done ? h('span', { class: 'sr' }, ' (done)') : null),
          done ? null : h('p', { class: 'sm muted' }, how))))));
}

export default function home({ chip }) {
  const st = store.state;
  const devs = visibleDevices(st);
  const weakDbm = weakLevel(store.settings);
  const connected = devs.filter((d) => d.connected);
  const boards = realNodes(st); // without main computers' links
  const plugged = boards.filter((n) => n.plugged_in).length;
  // Switched off by somebody and easily forgotten: counted at the top while there are any.
  const btOff = st.features?.node_bluetooth ? boards.filter((n) => bluetoothInfo(n).off).length : 0;
  const paused = (st.computers?.cluster?.members || []).filter((m) => m.paused || m.unfit).length;
  const slots = st.players?.slots || 4;
  const live = liveSlots(st);
  const taken = live.filter(Boolean).length;
  const unnumbered = st.players?.unnumbered || [];
  const lines = store.log.slice(-4).reverse();

  // The facts are a list; the separators come from CSS and stay at the end of a line when it wraps.
  const header = h('header', { class: 'panel head' },
    h('h1', { class: 'sr' }, 'Home'),
    h('p', { class: 'brand', 'aria-hidden': 'true' }, h('span', { class: 'roam' }, 'Blue'), 'teeth'),
    chip(),
    h('ul', { class: 'facts' },
      store.live
        ? h('li', { class: 'muted' }, s('svg', { width: 12, height: 12, 'aria-hidden': 'true' }, s('circle', { cx: 6, cy: 6, r: 5, fill: 'var(--live)' })), 'Service running')
        : h('li', { class: 'warnt' }, triIcon(12), 'Service offline'),
      h('li', { class: 'muted' }, plugged + ' of ' + boards.length + ' nodes'),
      btOff ? h('li', null, h('a', { class: 'offfact', href: '#/nodes' }, triIcon(12), btOff + (btOff === 1 ? ' node has' : ' nodes have') + ' Bluetooth off')) : null,
      paused ? h('li', null, h('a', { class: 'offfact', href: '#/network' }, triIcon(12), paused + (paused === 1 ? ' server is' : ' servers are') + ' paused')) : null,
      h('li', { class: 'muted' }, connected.length + ' device' + (connected.length === 1 ? '' : 's') + ' connected'),
      st.service.usbip
        ? h('li', { class: 'muted' }, checkIcon(), driverName(st))
        : h('li', { class: 'warnt' }, triIcon(12), driverName(st) + ' not found')),
    looksOnly() || isLimited() ? null : h('a', { class: 'pri add', href: '#/pair' }, s('svg', { width: 16, height: 16, viewBox: '0 0 24 24', fill: 'none', stroke: 'currentColor', 'stroke-width': 2.4, 'stroke-linecap': 'round', 'aria-hidden': 'true' }, s('path', { d: 'M12 5v14M5 12h14' })), 'Pair a device'));

  const rooms = roomsPanel(st, devs, weakDbm, bluetoothInfo);
  // Node firmware behind what this PC has: said once, with the way there.
  const behind = st.service.role === 'client' || isLimited() ? 0 : updatable(st).length;
  const firmware = behind ? h('div', { class: 'notice info', role: 'note' }, h('span', null, behind === 1 ? '1 node can be updated. ' : behind + ' nodes can be updated. ',
    h('a', { class: 'link', href: '#/firmware' }, 'Open the Firmware page'))) : null;

  // Usually played tomorrow, and likely to run out (service: web/forecast.rs).
  const empty = visibleDevices(st).filter((d) => d.charge);
  const charge = empty.length ? h('div', { class: 'notice info', role: 'note' }, h('span', null, 'Charge tonight: ',
    empty.map((d, i) => [i ? ', ' : '', h('a', { class: 'link', href: '#/devices/' + d.address }, devLabel(d)), d.last_battery?.left_s != null ? ' (' + aboutTime(d.last_battery.left_s) + ' left)' : '']),
    '. You usually play on ' + DAYS[empty[0].charge.weekday] + '.')) : null;

  const setup = setupPanel(st, boards, devs);

  const players = h('section', { class: 'panel c-br players', 'aria-labelledby': 'pl-h' },
    h('h2', { id: 'pl-h', class: 'h2' }, 'Players'),
    ring(taken, slots),
    h('div', { class: 'stack2' },
      live.map((p, i) => {
        const n = i + 1;
        const d = p && st.devices.find((x) => x.address === p.address);
        // A slot held for a pinned device that's asleep isn't Free.
        const name = p ? (d ? devLabel(d) : p.name || 'Device …' + p.address.slice(-5)) : 'Free';
        const how = !p ? '' : p.held ? 'held (asleep)' : (p.pinned ? 'pinned' : p.lent_by ? 'auto · borrowing' : 'auto') + (p.connected ? '' : ' · asleep');
        return h('a', { class: 'prow', href: '#/players' },
          h('span', { class: 'disc sm22 ' + (!p ? 'free' : p.connected ? 'on' : 'off'), 'aria-hidden': 'true' }, n),
          h('span', { class: 'ell', title: name }, h('span', { class: 'sr' }, 'Player ' + n + ': '), name),
          h('span', { class: 'sm muted' }, how));
      }),
      unnumbered.length ? h('a', { class: 'prow', href: '#/players' },
        h('span', { class: 'disc sm22 ring', 'aria-hidden': 'true' }, '+'),
        h('span', { class: 'ell' }, unnumbered.map((p) => p.name).join(', ')),
        h('span', { class: 'sm muted' }, 'no number: slots full')) : null));

  // From the log, which is an admin's.
  const recent = !isAdmin() ? null : h('section', { class: 'panel recent', 'aria-labelledby': 'ev-h' },
    h('h2', { id: 'ev-h', class: 'h3' }, 'Recently'),
    lines.length ? lines.map((l) => h('div', { class: 'ev' }, h('span', { class: 'mono muted' }, hhmm(l.time)), h('span', null, l.text))) : h('p', { class: 'sm muted' }, 'Nothing yet.'),
    h('a', { class: 'link', href: '#/diagnose' }, 'What happened →'));

  return h('main', { class: 'main' }, header, updateNotice(st), clockNotice(st), ownAddressNotice(st), charge, firmware,
    h('div', { class: 'row grow' + (setup ? ' insetup' : '') }, h('div', { class: 'col grow2 homemain' }, setup, setup && !boards.length ? null : rooms), h('aside', { class: 'col side homeside' }, players, recent)));
}
