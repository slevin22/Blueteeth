import { store } from '../api.js';
import { offlineText, recentStutter, stutterShort } from '../wifi.js';
import { bluetoothInfo } from './nodes.js';
import { h, s, checkIcon, triIcon, notice, updateNotice, mark, hhmm, dbm, devLabel, visibleDevices, slotOf, liveSlots, weakPct, nodeName, realNodes } from '../dom.js';

function disc(n, kind) {
  return h('span', { class: 'disc ' + kind, 'aria-hidden': 'true' }, n || '');
}

function deviceRow(st, d, weakDbm) {
  const weak = typeof d.rssi === 'number' && d.rssi <= weakDbm;
  const slot = slotOf(st, d);
  const extra = [];
  // Joy-Con used together: each half's battery, left first.
  const mate = d.settings?.joycon === 'pair' && d.pair_with ? st.devices.find((x) => x.address === d.pair_with) : null;
  if (mate) {
    const isLeft = d.joycon?.side ? d.joycon.side === 'left' : /\(L\)/.test(d.name || '');
    const left = isLeft ? d : mate, right = isLeft ? mate : d;
    const b = (x) => (x.battery != null ? Math.round(x.battery) + '%' : '—');
    extra.push(left.battery != null || right.battery != null ? 'L ' + b(left) + ' · R ' + b(right) : 'together');
  } else if (d.battery != null) extra.push('battery ' + Math.round(d.battery) + '%');
  if (!extra.length && !slot && !d.plays_on) extra.push('no player');
  const bar = h('span', { class: 'bar' },
    d.rssi != null ? h('span', { class: 'fill' + (weak ? ' weak' : ''), style: { width: weakPct(d.rssi) + '%' } }) : null,
    h('span', { class: 'tick', style: { left: weakPct(weakDbm) + '%' } }));
  return h('a', { class: 'dev', href: '#/devices/' + d.address },
    disc(slot, weak ? 'weak' : slot ? 'on' : 'ring'),
    h('span', { class: 'devbody' },
      h('span', { class: 'between' }, h('span', { class: 'devname' }, slot ? h('span', { class: 'sr' }, 'Player ' + slot + ': ') : null, devLabel(d)), h('span', { class: 'mono muted sm' }, dbm(d.rssi))),
      bar,
      h('span', { class: 'between sm muted' }, h('span', null, weak ? '▲ Weak, watching' : where(d)), h('span', null, extra.join(' · ')))));
}

// Where a connected device plays: here, or on another Blueteeth computer.
function where(d) {
  if (d.held_by && !d.plays_on) return 'Connected, held by ' + d.held_by.name;
  if (!d.plays_on) return 'Connected';
  return (d.waiting ? 'Waiting for ' : 'Plays on ') + (d.plays_on_name || 'another computer');
}

function nodeColumn(st, n, devs, weakDbm) {
  const mine = devs.filter((d) => d.connected && d.node === n.serial);
  return h('div', { class: 'room' },
    // The heading opens the Nodes page with this node selected (owner, 2026-12-16).
    h('a', { class: 'roomhead roomlink', href: '#/nodes/' + encodeURIComponent(n.serial) },
      mark(n.plugged_in ? 'nodeok' : 'nodeoff'),
      h('div', { class: 'grow' }, h('div', { class: 'strong' }, n.name || '…' + n.serial.slice(-4)),
        h('div', { class: 'sm muted' }, n.plugged_in ? (n.link === 'wifi' ? 'Wi-Fi' : 'USB') + ' · ' + n.devices + ' of ' + n.max_devices : offlineText(n),
          // Over Settings' latency warning (network.latency_warn_ms).
          n.plugged_in && n.latency_warning ? h('span', { class: 'warnv' }, ' · slow, ' + n.round_trip_ms + ' ms') : null,
          // Clusters: a node another server holds.
          n.held_by ? ' · held by ' + n.held_by.name : null),
        // A stutter in the last 10 minutes (state `stutter`); the Nodes page has the whole account.
        recentStutter(n, 600) ? h('div', { class: 'sm warnv inl' }, triIcon(12), stutterShort(n.stutter)) : null),
      st.features?.node_bluetooth && bluetoothInfo(n).off ? h('span', { class: 'pill btbadge' }, 'Bluetooth off') : null),
    h('div', { class: 'stack6' },
      mine.map((d) => deviceRow(st, d, weakDbm)),
      !n.plugged_in ? h('div', { class: 'dashed' }, offlineText(n) + '. Its devices connect in the other rooms.') : null,
      n.plugged_in && !mine.length ? h('div', { class: 'dashed' }, 'No devices connected in this room.') : null));
}

// Servers have their own area on Home (owner, 2026-12-17), not a column among the rooms: every server in the cluster,
// this PC first, with the devices another server sends here. Outside a cluster, the computers this PC links to.
function serverCards(st, devs, weakDbm) {
  const links = st.nodes.filter((n) => n.computer);
  const members = st.computers?.cluster?.members || [];
  const list = members.length > 1
    ? members.map((m) => ({ m, n: links.find((n) => n.serial === m.id) }))
    : links.map((n) => ({ m: null, n }));
  if (!list.length) return null;
  const STATE = { connected: 'Connected', connecting: 'Connecting', away: 'Offline', refused: 'Refused', not_linked: 'Not linked' };
  const badge = (m) => (m && (m.paused || m.unfit) ? h('span', { class: 'pill btbadge' }, 'Paused') : null);
  const idleNote = (m) => (m && m.plays_devices === false ? h('div', { class: 'dashed' }, 'Plays no devices. Its nodes work as usual.') : null);
  return list.map(({ m, n }) => {
    if (m?.this) {
      return h('div', { class: 'room' + (m.paused ? ' pausedroom' : '') },
        h('div', { class: 'roomhead' }, mark(m.paused ? 'weak' : 'nodeok'),
          h('div', { class: 'grow' }, h('div', { class: 'strong' }, m.name), h('div', { class: 'sm muted' }, 'This PC')), badge(m)),
        m.paused ? h('div', { class: 'dashed' }, 'Shares nothing with the other servers until you resume it.') : idleNote(m));
    }
    const id = m ? m.id : n.serial;
    const name = m ? m.name : (n.name || '…' + n.serial.slice(-4));
    const up = m ? m.state === 'connected' : n.plugged_in;
    const mine = devs.filter((d) => d.connected && d.node === id);
    const status = (m ? STATE[m.state] || 'Connecting' : up ? 'Connected' : 'Offline') + (up && m?.plays_devices !== false ? ' · ' + mine.length + ' playing here' : '');
    const paused = !!m && (m.paused || m.unfit);
    return h('div', { class: 'room' + (paused ? ' pausedroom' : '') },
      h('div', { class: 'roomhead' }, mark(!up ? 'nodeoff' : paused ? 'weak' : 'nodeok'),
        h('div', { class: 'grow' }, h('div', { class: 'strong' }, name), h('div', { class: 'sm muted' }, status)), badge(m)),
      h('div', { class: 'stack6' },
        mine.map((d) => deviceRow(st, d, weakDbm)),
        up && paused ? h('div', { class: 'dashed' }, m.paused ? 'Paused: it plays and sends no devices until it is resumed.' : 'Paused: its version doesn’t fit this PC’s. Update the older one.') : null,
        !up ? h('div', { class: 'dashed' }, 'Offline. It sends the devices it plays here when it is back.') : null,
        up && !paused ? idleNote(m) : null,
        up && !paused && !mine.length && m?.plays_devices !== false ? h('div', { class: 'dashed' }, 'It sends no devices to this PC now.') : null));
  });
}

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

// What a new installation still needs, in order (docs/gui-plan.md §4.1); null once every step is done.
function setupPanel(st, boards, devs) {
  if (st.service.role === 'client') return null; // set up from one of the cluster's servers
  const linux = st.service.system === 'Linux';
  const link = (href, text) => h('a', { class: 'link', href }, text);
  const steps = [
    [st.service.usbip, 'Install the ' + driverName(st),
      linux ? 'It hands controllers to this PC. Install the usbip package (linux-tools-generic on Ubuntu); this page notices by itself.'
        : 'It hands controllers to Windows. Install usbip-win2, then restart the PC.'],
    [boards.some((n) => n.plugged_in), 'Connect a node',
      ['Plug a new board into this PC: the ', link('#/firmware', 'Firmware page'), ' sets it up. Or run a spare USB Bluetooth adapter as one, on the ', link('#/nodes', 'Nodes page'), '.']],
    [!!st.shared_identity || st.features?.identity === false, 'Get the shared Bluetooth address',
      'Taken from the first node by itself, a few seconds after it connects. Every node then uses it. To add this PC to a cluster, join before pairing anything here.'],
    [devs.length > 0, 'Pair your first device',
      ['Put a controller in pairing mode, then look for it on the ', link('#/pair', 'Pair page'), '.']],
  ];
  if (steps.every(([done]) => done)) return null;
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
  const weakSet = store.settings?.roaming?.weak_dbm;
  const weakDbm = weakSet < 0 ? weakSet : -80; // 0: never dropped; still shown as weak below −80
  const connected = devs.filter((d) => d.connected);
  const boards = realNodes(st); // without main computers' links
  const plugged = boards.filter((n) => n.plugged_in).length;
  const asleep = devs.filter((d) => !d.connected);
  // Switched off by somebody and easily forgotten: counted at the top while there are any.
  const btOff = st.features?.node_bluetooth ? boards.filter((n) => bluetoothInfo(n).off).length : 0;
  const paused = (st.computers?.cluster?.members || []).filter((m) => m.paused || m.unfit).length;
  const known = new Set(st.nodes.map((n) => n.serial));
  const strays = connected.filter((d) => !d.node || !known.has(d.node));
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
        : h('li', { class: 'warnt' }, triIcon(12), 'Not connected to the service'),
      h('li', { class: 'muted' }, plugged + ' of ' + boards.length + ' nodes'),
      btOff ? h('li', null, h('a', { class: 'offfact', href: '#/nodes' }, triIcon(12), btOff + (btOff === 1 ? ' node has' : ' nodes have') + ' Bluetooth off')) : null,
      paused ? h('li', null, h('a', { class: 'offfact', href: '#/network' }, triIcon(12), paused + (paused === 1 ? ' server is' : ' servers are') + ' paused')) : null,
      h('li', { class: 'muted' }, connected.length + ' device' + (connected.length === 1 ? '' : 's') + ' connected'),
      st.service.usbip
        ? h('li', { class: 'muted' }, checkIcon(), driverName(st))
        : h('li', { class: 'warnt' }, triIcon(12), driverName(st) + ' not found')),
    h('a', { class: 'pri add', href: '#/pair' }, s('svg', { width: 16, height: 16, viewBox: '0 0 24 24', fill: 'none', stroke: 'currentColor', 'stroke-width': 2.4, 'stroke-linecap': 'round', 'aria-hidden': 'true' }, s('path', { d: 'M12 5v14M5 12h14' })), 'Pair a device'));

  const rooms = h('section', { class: 'panel c-tl grow2', 'aria-labelledby': 'map-h' },
    h('div', { class: 'phead' }, h('h2', { id: 'map-h', class: 'h2' }, 'Rooms'),
      h('span', { class: 'sm muted' }, 'Where each device is connected now. Signal bars show −100 to −40 dBm, as on the Signal page; the tick is the weak-link limit (−' + Math.abs(weakDbm) + ' dBm).')),
    boards.length === 0
      ? notice('No nodes yet. Plug a node in by USB. The Firmware page shows how to set up a new board.', 'info')
      : h('div', { class: 'rooms' },
        boards.map((n) => nodeColumn(st, n, devs, weakDbm)),
        strays.length ? h('div', { class: 'room' }, h('div', { class: 'roomhead' }, mark('nodeoff'), h('div', { class: 'strong' }, 'Elsewhere')), h('div', { class: 'stack6' }, strays.map((d) => deviceRow(st, d, weakDbm)))) : null),
    h('div', { class: 'sleepers' }, h('span', { class: 'sm muted' }, asleep.length ? 'Paired, asleep:' : 'No sleeping devices.'),
      asleep.map((d) => h('a', { class: 'pill', href: '#/devices/' + d.address }, s('svg', { width: 12, height: 12, 'aria-hidden': 'true' }, s('circle', { cx: 6, cy: 6, r: 4.5, fill: 'none', stroke: 'var(--skipped)', 'stroke-width': 1.5 })), devLabel(d)))));

  const setup = setupPanel(st, boards, devs);
  const cards = serverCards(st, devs, weakDbm);
  const servers = cards ? h('section', { class: 'panel', 'aria-labelledby': 'srv-h' },
    h('div', { class: 'phead' }, h('h2', { id: 'srv-h', class: 'h2' }, 'Servers'),
      h('span', { class: 'sm muted' }, 'The PCs running Blueteeth. Each lists the devices it sends to this PC.')),
    h('div', { class: 'rooms' }, cards)) : null;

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
          h('span', { class: 'ell' }, h('span', { class: 'sr' }, 'Player ' + n + ': '), name),
          h('span', { class: 'sm muted' }, how));
      }),
      unnumbered.length ? h('a', { class: 'prow', href: '#/players' },
        h('span', { class: 'disc sm22 ring', 'aria-hidden': 'true' }, '+'),
        h('span', { class: 'ell' }, unnumbered.map((p) => p.name).join(', ')),
        h('span', { class: 'sm muted' }, 'no number: slots full')) : null));

  const recent = h('section', { class: 'panel recent', 'aria-labelledby': 'ev-h' },
    h('h2', { id: 'ev-h', class: 'h3' }, 'Recently'),
    lines.length ? lines.map((l) => h('div', { class: 'ev' }, h('span', { class: 'mono muted' }, hhmm(l.time)), h('span', null, l.text))) : h('p', { class: 'sm muted' }, 'Nothing yet.'),
    h('a', { class: 'link', href: '#/log' }, 'Open the log →'));

  return h('main', { class: 'main' }, header, updateNotice(st),
    h('div', { class: 'row grow' + (setup ? ' insetup' : '') }, h('div', { class: 'col grow2 homemain' }, setup, setup && !boards.length ? null : rooms, servers), h('aside', { class: 'col side homeside' }, players, recent)));
}
