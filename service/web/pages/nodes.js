import { store, emit } from '../api.js';
import { h, mark, notice, num, group, field, slider } from '../dom.js';

export function newestFirmware(st) {
  const v = (x) => String(x || '0').split('.').map((n) => parseInt(n, 10) || 0);
  let best = null;
  for (const n of st.nodes) if (n.firmware && (!best || cmp(v(n.firmware), v(best)) > 0)) best = n.firmware;
  return best;
}
export function cmp(a, b) { for (let i = 0; i < 3; i++) { const d = (a[i] || 0) - (b[i] || 0); if (d) return d; } return 0; }
export function isOlder(fw, newest) { if (!fw || !newest) return false; const v = (x) => x.split('.').map((n) => parseInt(n, 10) || 0); return cmp(v(fw), v(newest)) < 0; }

function card(st, n, sel, newest) {
  const on = n.serial === sel;
  const old = isOlder(n.firmware, newest);
  const slots = Array.from({ length: n.max_devices || 5 }, (_, i) => i);
  const text = n.plugged_in ? n.devices + ' of ' + n.max_devices + ' device slots in use' : 'unreachable';
  const kv = [
    ['Firmware', n.firmware ? (old ? n.firmware + ' ▲ older' : n.firmware) : '—', old ? 'changed' : ''],
    ['Frames', n.plugged_in ? num(n.frames_per_s, '/s', 0) : '—'],
    ['Dropped', n.plugged_in ? String(n.dropped) : '—'],
    ['USB round trip', n.plugged_in ? num(n.round_trip_ms, 'ms') : '—'],
    ['Protocol', n.protocol != null ? String(n.protocol) : '—'],
  ];
  return h('button', { type: 'button', class: 'ncard' + (on ? ' sel' : ''), 'aria-pressed': on, onclick: () => { store.ui.node = n.serial; emit(); } },
    h('span', { class: 'inl' }, mark(n.plugged_in ? 'nodeok' : 'nodeoff'), h('span', { class: 'h2' }, n.name || '…' + n.serial.slice(-4))),
    h('span', { class: 'sm muted' }, 'Serial …' + n.serial.slice(-8) + ' · ' + (n.plugged_in ? 'USB' : 'not plugged in')),
    h('span', { class: 'slotbar', role: 'img', 'aria-label': text }, slots.map((i) => h('span', { class: i < n.devices ? 'u' : '' }))),
    h('span', { class: 'sm muted' }, text),
    h('span', { class: 'kvs' }, kv.map(([k, v, c]) => [h('span', { class: 'muted' }, k), h('span', { class: 'mono ' + c }, v)])));
}

export default function nodes({ chip }) {
  const st = store.state;
  const f = st.features || {};
  const newest = newestFirmware(st);
  const sel = st.nodes.find((n) => n.serial === store.ui.node) || st.nodes[0];
  const why = 'Node settings need node firmware 0.8.';

  const head = h('header', { class: 'panel head' }, h('h1', { class: 'h1' }, 'Nodes'), chip(),
    h('span', { class: 'muted' }, 'The Picos that listen in each room. All share one Bluetooth identity, so a device can\'t tell them apart.'));

  const cards = h('div', { class: 'cards' },
    st.nodes.map((n) => card(st, n, sel && sel.serial, newest)),
    h('div', { class: 'ncard dashedcard' }, h('span', { class: 'h2' }, 'Adding a node'),
      h('span', { class: 'sm muted' }, 'A new board is flashed first, then plugged in by USB.'),
      h('a', { class: 'pri self', href: '#/firmware' }, 'Firmware page'),
      h('span', { class: 'sm muted' }, 'Setting up the shared identity from this window needs node firmware 0.8.')));

  const settings = sel ? h('section', { class: 'panel c-br grow2 nset', 'aria-labelledby': 'ns-h' },
    h('div', { class: 'cols' },
      h('div', { class: 'colc stackg' },
        h('h2', { id: 'ns-h', class: 'h2' }, (sel.name || '…' + sel.serial.slice(-4)) + ' settings'),
        notice(why),
        h('div', null, h('label', { for: 'room', class: 'lbl block' }, 'Room name'), field({ id: 'room', value: sel.name || '', label: 'Room name', width: 260, disabled: true })),
        h('div', null, h('p', { class: 'lbl' }, 'Connected to the PC by'),
          h('div', { class: 'grp' }, h('button', { type: 'button', 'aria-pressed': true }, 'USB'), h('a', { class: 'grpa', href: '#/network' }, 'Wi-Fi…'))),
        h('div', null, h('p', { class: 'lbl' }, 'Most devices at once'),
          group({ label: 'Most devices at once', disabled: true, value: sel.max_devices, onPick: () => {}, options: [1, 2, 3, 4, 5].map((n) => [n, String(n)]) }))),
      h('div', { class: 'colc stackg' },
        h('div', null, h('p', { class: 'lbl' }, 'Status light'), group({ label: 'Status light', disabled: true, value: 'on', onPick: () => {}, options: [['on', 'On'], ['dim', 'Dim'], ['off', 'Off']] })),
        h('div', null, h('p', { class: 'lbl' }, 'Bluetooth transmit power · applies after a restart'), group({ label: 'Transmit power', disabled: true, value: 'normal', onPick: () => {}, options: [['low', 'Low'], ['normal', 'Normal'], ['high', 'High']] })),
        h('div', null, h('p', { class: 'lbl' }, 'Signal correction for this spot'), slider({ id: 'corr', label: 'Signal correction in dB', min: -20, max: 20, value: 0, fmt: (v) => v + ' dB', onCommit: () => {}, disabled: true })),
        h('div', { class: 'actions' },
          ['Identify (blink)', 'Restart'].map((t) => h('button', { type: 'button', class: 'act', disabled: true }, t)),
          h('a', { class: 'act', href: '#/firmware' }, isOlder(sel.firmware, newest) ? 'Update firmware…' : 'Firmware is current'))))) : h('section', { class: 'panel c-br grow2' }, notice('No nodes yet. Plug one in by USB.', 'info'));

  return h('main', { class: 'main' }, head, cards, settings);
}
