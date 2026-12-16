import { store, emit } from '../api.js';
import { h, s, group, notice, devLabel } from '../dom.js';

const HINTS = [
  ['PlayStation', 'Hold Create (Share) and PS until the light flashes'],
  ['Xbox', 'Hold the pair button on top until the logo flashes fast'],
  ['Joy-Con', 'Hold the small sync button on the rail'],
  ['Switch 2', 'Hold the sync button; then choose it below'],
  ['Wii U Pro', 'Press the red sync button by the charging port'],
  ['Keyboard, mouse', 'See its manual; often a long press on a Bluetooth key'],
];
const STEPS = ['Get ready', 'Find', 'Pair', 'Set up'];
const EXAMPLES = [
  ['Joy-Con (R)', 'Nintendo · Classic · 98:B6:E9:xx:xx:7C', [['Living room', -48], ['Bedroom', -81]]],
  ['Keychron K3', 'Keyboard · LE · needs a passkey', [['Living room', -55]]],
];

export default function add({ chip }) {
  const st = store.state;
  const f = st.features || {};
  const nodes = st.nodes.filter((n) => n.plugged_in);
  const which = store.ui.addNode || 'all';

  const steps = h('ol', { class: 'steps' }, STEPS.map((l, i) => {
    const cur = i === 1;
    return h('li', { class: 'step' + (cur ? ' cur' : ''), 'aria-current': cur ? 'step' : null }, h('span', { class: 'sn' + (i === 0 ? ' done' : '') }, i === 0 ? '✓' : String(i + 1)), l);
  }));

  const msg = f.pairing
    ? 'The service can pair devices, but this window does not drive it yet. For now use `scan` and `pair` on the node console.'
    : 'Pairing from this window needs node firmware 0.8. For now use `scan` and `pair` on the node console.';

  const ready = h('section', { class: 'panel col3', 'aria-labelledby': 'ready-h' },
    h('h2', { id: 'ready-h', class: 'h2' }, 'Put it in pairing mode'),
    h('div', { class: 'kv hints' }, HINTS.map(([a, b]) => [h('span', { class: 'muted' }, a), h('span', null, b)])),
    h('div', null, h('p', { class: 'lbl' }, 'Which nodes look'),
      group({ label: 'Which nodes look', value: which, onPick: (v) => { store.ui.addNode = v; emit(); },
        options: [['all', 'All nodes']].concat(nodes.map((n) => [n.serial, n.name || '…' + n.serial.slice(-4)])) }),
      h('p', { class: 'note' }, 'With all nodes, the one that hears it best pairs it. It works in every room afterwards.')),
    h('label', { class: 'check' }, h('input', { type: 'checkbox', checked: store.ui.addAll !== false, onchange: (e) => { store.ui.addAll = e.target.checked; emit(); } }), 'Show keyboards, mice and other devices'));

  const found = h('section', { class: 'panel c-tr grow2', 'aria-labelledby': 'found-h' },
    h('div', { class: 'phead' },
      h('div', { class: 'grow' }, h('h2', { id: 'found-h', class: 'h2' }, 'Looking for devices'),
        h('span', { class: 'sm muted' }, 'Results appear here with the signal each node hears.')),
      h('button', { type: 'button', class: 'pri', disabled: !f.pairing }, 'Start looking')),
    notice(msg),
    store.demo ? [h('p', { class: 'lbl topgap' }, 'Example of what results will look like'),
      h('div', { class: 'stack6', role: 'list' }, EXAMPLES.map(([name, sub, sig]) => h('div', { class: 'res', role: 'listitem' },
        h('span', { class: 'strong' }, name), h('span', { class: 'sm muted' }, sub),
        h('span', { class: 'sigs' }, sig.map(([n, v]) => h('span', { class: 'sig' }, h('span', { class: 'sm muted' }, n),
          h('span', { class: 'bar thin' }, h('span', { class: 'fill', style: { width: ((v + 100) / 70 * 100) + '%' } })), h('span', { class: 'mono sm' }, '−' + Math.abs(v))))),
        h('span', { class: 'fakebtn', 'aria-hidden': 'true' }, 'Pair'))))] : null,
    h('p', { class: 'note topgap' }, "Pairing with Roamba replaces the device's pairing with this PC's own Bluetooth: most devices remember one host."));

  return h('main', { class: 'main' },
    h('header', { class: 'panel head' }, h('h1', { class: 'h1' }, 'Add a device'), chip(), steps),
    h('div', { class: 'row grow' }, ready, found));
}
