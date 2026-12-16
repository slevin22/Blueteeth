import { store, patchDevice, forgetDevice, deviceAction, emit } from '../api.js';
import { roomLine, roomEvents } from './signal.js';
import { h, s, group, notice, savedBadge, mark, icon, dbm, pct, num, devLabel, nodeName, visibleDevices, slotOf, isJoyCon, weakPct } from '../dom.js';

function listRow(st, d, cur, weakDbm) {
  const weak = typeof d.rssi === 'number' && d.rssi <= weakDbm;
  const where = d.connected ? (nodeName(st, d.node) || 'Connected') + (d.rssi != null ? ' · ' + dbm(d.rssi) + (weak ? ', weak' : '') : '') : 'Asleep';
  const slot = slotOf(st, d);
  return h('a', { class: 'lrow' + (d.address === cur ? ' sel' : ''), href: '#/devices/' + d.address, 'aria-current': d.address === cur ? 'true' : null },
    mark(!d.connected ? 'asleep' : weak ? 'weak' : 'live'),
    h('span', { class: 'grow0' }, h('span', { class: 'block strong500 ell' }, devLabel(d)), h('span', { class: 'block sm muted' }, where)),
    h('span', { class: 'sm muted nowrap' }, slot ? 'P' + slot : ''));
}

function spark(st, d, weakDbm) {
  const hist = (store.history[d.address] || []).slice(-25);
  if (hist.length < 2) return null;
  const pts = hist.map((p, i) => ((i * 240) / (hist.length - 1)).toFixed(1) + ',' + (48 - Math.max(0, Math.min(100, weakPct(p.v))) / 100 * 48).toFixed(1)).join(' ');
  const wy = (48 - weakPct(weakDbm) / 100 * 48).toFixed(1);
  return s('svg', { viewBox: '0 0 240 48', width: '100%', height: 48, 'aria-hidden': 'true', preserveAspectRatio: 'none' },
    s('path', { d: 'M0 ' + wy + 'H240', stroke: 'var(--edge)', 'stroke-dasharray': '3 3', fill: 'none' }),
    s('polyline', { points: pts, fill: 'none', stroke: 'var(--live)', 'stroke-width': 2 }));
}

function joyPic(single) {
  return s('svg', { width: 220, height: 96, viewBox: '0 0 220 96', role: 'img', 'aria-label': single ? 'Two Joy-Cons held sideways, each its own controller' : 'Two Joy-Cons joined as one controller' },
    single ? [
      s('rect', { x: 8, y: 26, width: 88, height: 44, rx: 18, fill: 'none', stroke: 'var(--live)', 'stroke-width': 3 }),
      s('rect', { x: 124, y: 26, width: 88, height: 44, rx: 18, fill: 'none', stroke: 'var(--brand)', 'stroke-width': 3 }),
      s('circle', { cx: 30, cy: 48, r: 7, fill: 'var(--live)' }), s('circle', { cx: 190, cy: 48, r: 7, fill: 'var(--brand)' }),
    ] : [
      s('rect', { x: 62, y: 10, width: 44, height: 76, rx: 18, fill: 'none', stroke: 'var(--live)', 'stroke-width': 3 }),
      s('rect', { x: 114, y: 10, width: 44, height: 76, rx: 18, fill: 'none', stroke: 'var(--live)', 'stroke-width': 3 }),
      s('path', { d: 'M106 48h8', stroke: 'var(--live)', 'stroke-width': 3 }),
      s('circle', { cx: 84, cy: 34, r: 7, fill: 'var(--live)' }), s('circle', { cx: 136, cy: 56, r: 7, fill: 'var(--live)' }),
    ]);
}

const PRES_NOTE = {
  native: 'Wired form of the same controller, so Steam and games use their own support for it.',
  xbox360: 'Works in every game that takes an Xbox controller. Gyro, touchpad and lights are lost.',
  passthrough: 'The raw Bluetooth device, unchanged. For testing and tools that read it directly.',
  already: 'Already appears as an Xbox 360 controller, which every game that takes an Xbox controller can use.',
  none: 'Windows sees it as it is. Keyboards, mice and other devices that aren’t game controllers are never changed.',
};

const SONY_PADS = { 0x05c4: 'DualShock 4', 0x09cc: 'DualShock 4', 0x0ce6: 'DualSense', 0x0df2: 'DualSense Edge' };
const SWITCH_PADS = [0x2006, 0x2007, 0x2009, 0x2066, 0x2067, 0x2069, 0x2073];

// What Xbox 360 means for a device, as the service says ('available': PlayStation and Switch
// controllers; 'native': already an Xbox 360 controller; 'none': not a game controller).
// Guessed from its IDs and name if it hasn't connected since the service started.
function xboxOption(d) {
  if (d.xbox360 && d.xbox360 !== 'unknown') return d.xbox360;
  if (d.vendor_id === 0x054c && SONY_PADS[d.product_id]) return 'available';
  if (isJoyCon(d) || d.name === 'Pro Controller' || (d.vendor_id === 0x057e && SWITCH_PADS.includes(d.product_id))) return 'available';
  if (/^Xbox/.test(d.family || '') || /Xbox|Steam|Wii U/.test(d.name || '')) return 'native';
  return 'none';
}

// The "How Windows sees it" choices that apply to a device, and which one is current.
function presentation(d, set, single) {
  const kind = xboxOption(d);
  if (kind === 'none') return { kind, options: null, value: 'native', note: PRES_NOTE.none };
  if (kind === 'native') {
    const value = set.presentation === 'passthrough' ? 'passthrough' : 'native';
    return { kind, value, note: value === 'native' ? PRES_NOTE.already : PRES_NOTE.passthrough,
      options: [['native', 'Xbox 360 (native)'], ['passthrough', 'Passthrough']] };
  }
  const own = d.vendor_id === 0x054c && SONY_PADS[d.product_id] ? SONY_PADS[d.product_id] : 'Switch Pro Controller';
  const value = set.presentation || 'native';
  return { kind, value, note: PRES_NOTE[value] || '',
    options: [['native', single ? 'As Joy-Con (sideways)' : 'As ' + own], ['xbox360', 'Xbox 360'], ['passthrough', 'Passthrough']] };
}

const short = (address) => '…' + String(address).slice(-5);

// The Player note: what the number does for this device (service/src/players.rs and each
// profile's show_player), and which number it has now.
function playerNote(st, d, set, kind) {
  if (kind === 'none') return 'Keyboards, mice and other devices that aren’t game controllers get no player number.';
  const slot = slotOf(st, d);
  const pin = set.player && set.player !== 'auto';
  const now = slot ? 'Player ' + slot + ' now. '
    : d.connected ? 'No number now: every slot is taken. ' : pin ? 'Its slot is ' + ((store.settings?.players?.pinned_away === 'lend') ? 'lent out' : 'kept') + ' while it’s away. ' : '';
  const slots = st.players?.slots || 4;
  const rule = pin && Number(set.player) > slots ? 'Pinned past the ' + slots + ' slots, so it plays as Auto. '
    : pin ? 'Pinned: it gets this number whenever it connects. ' : 'Auto takes the lowest free slot when it connects. ';
  const sony = d.vendor_id === 0x054c ? SONY_PADS[d.product_id] : null;
  let lights;
  if (set.presentation === 'passthrough') lights = 'Passed through, Roamba sets no lights.';
  else if (kind === 'native' || set.presentation === 'xbox360') lights = 'As an Xbox 360 controller its virtual pad is attached in slot order, so XInput’s number usually matches; Windows has the last word, and its lights follow Windows’ number.';
  else if (sony === 'DualShock 4') lights = 'Sets its light bar colour.';
  else if (sony) lights = 'Sets its player dots and light bar colour.';
  else lights = 'Sets its player lights.';
  return now + rule + lights;
}

// "Pair with": automatic, or one of the other-side Joy-Cons the service knows (connected or
// remembered); and who it's paired with now, through which node.
function partnerBox(st, d, set) {
  const jc = d.joycon || { choices: [] };
  const chosen = set.joycon_partner || '';
  const mate = d.pair_with ? st.devices.find((x) => x.address === d.pair_with) : null;
  const pick = jc.choices.find((c) => c.address === chosen);
  let now;
  if (mate) {
    const through = mate.node ? nodeName(st, mate.node) : null;
    now = 'Paired with ' + (mate.settings?.name || mate.name) + ' ' + short(mate.address) + (through ? ', through ' + through : '') + '.';
  } else if (d.connected && chosen) {
    const who = (pick ? pick.name : 'Joy-Con') + ' ' + short(chosen);
    now = pick && pick.connected
      ? 'Waiting for ' + who + ': it’s connected, but in single mode or paired by choice with another.'
      : 'Waiting for ' + who + ' to connect.';
  } else if (d.connected) {
    now = 'Waiting for the other half to connect in pair mode.';
  } else now = null;
  return h('div', { class: 'partner' },
    h('label', { for: 'jp', class: 'lbl block' }, 'Pair with'),
    h('select', { id: 'jp', class: 'fld', onchange: (e) => patchDevice(d.address, { joycon_partner: e.target.value }) },
      h('option', { value: '', selected: !chosen }, 'Automatic (the most recently connected)'),
      jc.choices.map((c) => h('option', { value: c.address, selected: c.address === chosen },
        c.name + ' ' + short(c.address) + (c.connected ? ' · connected' : ' · not connected')))),
    now ? h('p', { class: 'sm nomar', role: 'status' }, now) : null);
}

const RECONNECT_HINT = 'Unplugs and plugs it back in, in Windows. Bluetooth stays connected.';
const RECONNECT_BT_HINT = 'Drops the Bluetooth link so it connects again. Some controllers switch off instead; press their home button.';
const BT_PHASE = {
  asked: 'Reconnecting…',
  dropped: 'Reconnecting… waiting for it to connect again.',
  away: "It hasn't come back. If it switched off, press its home button.",
  back: 'Connected again.',
  not_connected: 'The node says it wasn’t connected there, so nothing was dropped.',
};

// "Reconnect" and "Reconnect Bluetooth": what each is doing, or how it went.
function reconnectStatus(d) {
  const rc = store.saved['reconnect:' + d.address];
  const rb = store.saved['reconnect-bluetooth:' + d.address];
  const line = (text, bad) => h('p', { class: 'sm nomar ' + (bad ? 'bad' : 'muted'), role: bad ? 'alert' : 'status' }, text);
  const out = [];
  if (rc && rc.state === 'saving') out.push(line('Reconnecting…'));
  else if (rc && rc.state === 'error') out.push(line("Couldn't reconnect: " + rc.msg, true));
  else if (rc && rc.state === 'saved' && Date.now() - rc.at < 8000) out.push(line('Plugged back in, in Windows.'));
  if (rb && rb.state === 'saving') out.push(line('Reconnecting…'));
  else if (rb && rb.state === 'error') out.push(line("Couldn't reconnect Bluetooth: " + rb.msg, true));
  else if (BT_PHASE[d.bluetooth_reconnect]) out.push(line(BT_PHASE[d.bluetooth_reconnect], d.bluetooth_reconnect === 'away'));
  return out;
}

function detail(st, d, features, weakDbm) {
  const set = d.settings || {};
  const key = 'device:' + d.address;
  const slots = st.players?.slots || 4;
  const joy = isJoyCon(d);
  const single = joy && set.joycon === 'single';
  const own = d.name;
  const nm = set.name == null ? own : set.name;
  const nodeN = nodeName(st, d.node);
  const status = d.connected
    ? 'Connected to ' + (nodeN || 'a node') + ' · ' + (d.family || '—') + ' · ' + (d.transport === 'le' ? 'Low Energy' : 'Classic') + ' Bluetooth'
    : 'Asleep. It connects again when you wake it.';
  const pres = presentation(d, set, single);
  const ctl = store.settings?.controllers;
  const tuning = ctl ? [
    ['Stick dead zone', ctl.deadzone + ' %'], ['Rumble strength', ctl.rumble + ' %'],
    ['Face buttons', ctl.nintendo_layout === 'label' ? 'by label' : 'by position'],
    ['Warn at battery', ctl.battery_warning ? ctl.battery_warning + ' %' : 'off'],
    ['Disconnect after idle', ctl.idle_minutes ? ctl.idle_minutes + ' min' : 'never'],
  ] : [];
  const stats = [
    ['Reports', num(d.reports_per_s, '/s', 0)], ['Through the tunnel', num(d.latency_ms, 'ms')],
    ['Battery', d.battery == null ? '—' : pct(d.battery)], ['Signal', dbm(d.rssi)],
    ['Address', d.address], ['Transport', d.transport || '—'],
    ['USB/IP bus id', d.busid || '—'],
    ['Paired on', d.paired ? d.paired.on + ' of ' + d.paired.of + (d.paired.of === 1 ? ' node' : ' nodes') : '—'],
    ['VID:PID', d.vendor_id || d.product_id ? d.vendor_id.toString(16).toUpperCase().padStart(4, '0') + ':' + d.product_id.toString(16).toUpperCase().padStart(4, '0') : '—'],
  ];
  const sp = spark(st, d, weakDbm);
  const rcBusy = store.saved['reconnect:' + d.address]?.state === 'saving';
  const rbBusy = store.saved['reconnect-bluetooth:' + d.address]?.state === 'saving' || ['asked', 'dropped'].includes(d.bluetooth_reconnect);
  const canRc = !!features.reconnect && d.connected;
  const canRb = canRc && !!d.reconnect_bluetooth;
  const rcWhy = !features.reconnect ? 'Needs a newer Roamba service' : 'Connect it first';
  const rbWhy = !canRc ? rcWhy : 'Needs node firmware 0.11.1';
  const canForget = features.forget;
  const askForget = store.ui.confirmForget === d.address;
  const nNodes = d.paired ? d.paired.of : st.nodes.length;
  const where = nNodes === 1 ? 'the node' : nNodes > 1 ? 'all ' + nNodes + ' nodes' : 'every node';

  return h('section', { class: 'panel c-tr detail', 'aria-labelledby': 'det-h' },
    h('div', { class: 'between wrap gap12' },
      h('div', { class: 'grow' },
        h('label', { for: 'nm', class: 'lbl block' }, 'Name'),
        h('input', {
          id: 'nm', class: 'fld bigname', value: nm, placeholder: own, maxlength: 60,
          onchange: (e) => {
            const v = e.target.value.trim();
            patchDevice(d.address, { name: !v || v === own ? null : v });
          },
        }),
        h('h2', { id: 'det-h', class: 'status' }, status),
        roomLine(d) ? h('p', { class: 'sm nomar' }, roomLine(d)) : null,
        roomEvents(d).map((t) => h('p', { class: 'sm muted nomar' }, t))),
      savedBadge(store, key)),
    h('div', { class: 'cols' },
      h('div', { class: 'colc' },
        h('p', { class: 'lbl' }, 'How Windows sees it'),
        pres.options ? group({ label: 'How Windows sees it', value: pres.value, onPick: (v) => patchDevice(d.address, { presentation: v }),
          options: pres.options }) : null,
        h('p', { class: 'note' }, pres.note)),
      h('div', { class: 'colc' },
        h('p', { class: 'lbl' }, 'Player'),
        group({ label: 'Player', value: set.player, onPick: (v) => patchDevice(d.address, { player: v }), disabled: pres.kind === 'none',
          options: [['auto', 'Auto']].concat(Array.from({ length: slots }, (_, i) => [String(i + 1), String(i + 1)])) }),
        h('p', { class: 'note' }, playerNote(st, d, set, pres.kind)))),
    joy ? h('div', { class: 'joybox' },
      h('div', { class: 'grow' },
        h('p', { class: 'lbl' }, 'Joy-Con'),
        group({ label: 'Joy-Con mode', value: set.joycon, onPick: (v) => patchDevice(d.address, { joycon: v }),
          options: [['pair', 'One controller (pair)'], ['single', 'Two controllers (single)']] }),
        h('p', { class: 'note' }, single
          ? 'Each half is its own controller, held sideways: SL and SR become shoulder buttons. Each takes its own player slot.'
          : 'Both halves act as one Pro Controller, through the same node or two.'),
        single ? null : partnerBox(st, d, set)),
      joyPic(single)) : null,
    h('div', { class: 'cols' },
      h('div', { class: 'colc' },
        h('p', { class: 'lbl' }, 'Tuning (controller defaults)'),
        tuning.map(([k, v]) => h('div', { class: 'trow muted' }, h('span', null, k), h('span', null, v), h('span', { class: 'sm muted r84' }, 'not built yet'))),
        h('p', { class: 'note' }, 'Not built yet: none of these change a controller today. They are set for every controller in ', h('a', { class: 'link', href: '#/settings' }, 'Settings'), '; per-device overrides will follow.')),
      h('div', { class: 'colc' },
        h('p', { class: 'lbl' }, 'Right now'),
        h('div', { class: 'sparkbox' },
          h('div', { class: 'between sm muted' }, h('span', null, 'Signal, last minutes'), h('span', { class: 'mono text' }, dbm(d.rssi))),
          sp || h('p', { class: 'sm muted nomar' }, d.connected ? 'No signal readings yet. They need node firmware 0.9.5.' : 'Asleep.')),
        stats.map(([k, v]) => h('div', { class: 'between sm srow' }, h('span', { class: 'muted' }, k), h('span', { class: 'mono' }, v))))),
    h('div', { class: 'actions' },
      h('a', { class: 'act', href: '#/test' }, 'Test'),
      h('button', { type: 'button', class: 'act', disabled: !canRc || rcBusy, title: canRc ? RECONNECT_HINT : rcWhy,
        onclick: () => deviceAction(d.address, 'reconnect') }, 'Reconnect'),
      h('button', { type: 'button', class: 'act', disabled: !canRb || rbBusy, title: canRb ? RECONNECT_BT_HINT : rbWhy,
        onclick: () => deviceAction(d.address, 'reconnect-bluetooth') }, 'Reconnect Bluetooth'),
      ['Identify (rumble)', 'Diagnose'].map((t) => h('button', { type: 'button', class: 'act', disabled: true, title: 'Not built yet.' }, t)),
      askForget
        ? h('div', { class: 'confirm', role: 'alertdialog', 'aria-label': 'Forget ' + devLabel(d) + '?', 'aria-describedby': 'fg-why' },
          h('span', { id: 'fg-why' }, h('b', null, 'Forget ' + devLabel(d) + '? '), 'It will need pairing mode to connect again. Removed from ' + where + '.'),
          h('button', { type: 'button', class: 'act danger', onclick: async () => { const r = await forgetDevice(d.address); store.ui.confirmForget = null; if (r) location.hash = '#/devices'; else emit(); } }, 'Forget ' + devLabel(d)),
          h('button', { type: 'button', class: 'act', onclick: () => { store.ui.confirmForget = null; emit(); } }, 'Keep'))
        : h('button', { type: 'button', class: 'act danger right', disabled: !canForget, title: canForget ? null : 'Needs a newer Roamba service',
          onclick: () => { store.ui.confirmForget = d.address; emit(); } },
          icon('M6 6l12 12M18 6 6 18', 14), 'Forget device…'),
      h('div', { class: 'rchints' },
        reconnectStatus(d),
        h('p', { class: 'note nomar' }, h('b', null, 'Reconnect: '), RECONNECT_HINT),
        h('p', { class: 'note nomar' }, h('b', null, 'Reconnect Bluetooth: '), canRb || !d.connected ? RECONNECT_BT_HINT : RECONNECT_BT_HINT + ' ' + rbWhy + '.'),
        h('p', { class: 'note nomar' }, 'Identify and Diagnose: not built yet.'))));
}

export default function devices({ route, chip }) {
  const st = store.state;
  const weakSet = store.settings?.roaming?.weak_dbm;
  const weakDbm = weakSet < 0 ? weakSet : -80; // 0: never dropped; still shown as weak below −80
  const all = visibleDevices(st);
  const nConn = all.filter((d) => d.connected).length;
  const flt = store.ui.devFilter;
  const shown = all.filter((d) => flt === 'all' || (flt === 'conn' ? d.connected : !d.connected));
  const cur = all.find((d) => d.address === route.arg) || (route.arg ? null : all[0]);

  const list = h('section', { class: 'panel listp', 'aria-labelledby': 'list-h' },
    h('div', { class: 'between pad8' }, h('h1', { id: 'list-h', class: 'h1' }, 'Devices'), chip(),
      h('a', { class: 'plus', href: '#/pair', 'aria-label': 'Pair a device' }, icon('M12 5v14M5 12h14', 16))),
    h('div', { class: 'pad8' }, group({ label: 'Show', value: flt, onPick: (v) => { store.ui.devFilter = v; emit(); },
      options: [['all', 'All ' + all.length], ['conn', 'Connected ' + nConn], ['asleep', 'Asleep ' + (all.length - nConn)]] })),
    shown.length ? h('div', { class: 'stack2' }, shown.map((d) => listRow(st, d, cur && cur.address, weakDbm))) : h('p', { class: 'sm muted pad8' }, all.length ? 'None in this view.' : 'No paired devices yet.'));

  let right;
  if (cur) right = detail(st, cur, st.features || {}, weakDbm);
  else right = h('section', { class: 'panel c-tr detail' }, route.arg ? notice('No device with address ' + route.arg + '. It may have been forgotten.') : notice('No devices are paired yet. Use Pair to pair one.', 'info'));

  return h('main', { class: 'main' }, h('div', { class: 'row grow' }, list, right));
}
