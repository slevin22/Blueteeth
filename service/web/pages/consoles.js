// Play → Consoles (docs/console-usb-plan.md §4.1): console presets. One says what a console's node shows itself as, how
// many controllers it is, and what the face buttons do there. A node takes one on its own page.
import { store, emit, saveConsolePreset, resetConsolePreset, removeConsolePreset } from '../api.js';
import { h, savedBadge, saveFailed, notice, confirmBox, group, choose, nodeLabel, realNodes, andList } from '../dom.js';

const MAX_ADDED = 32;
// What a node can show itself as: its name, one and several, and the most one node can be.
const KINDS = {
  pro: ['wired Pro Controller', 'wired Pro Controllers', 4],
  xbox360: ['Xbox 360 controller', 'Xbox 360 controllers', 4],
  dualshock3: ['DualShock 3', null, 1],
  gamecube: ['controller on a GameCube adapter', 'controllers on a GameCube adapter', 4],
  xbox: ['controller of the first Xbox', null, 1],
  psclassic: ['PlayStation Classic controller', null, 1],
};
const LABELS = { pro: 'Wired Pro Controller (Switch)', xbox360: 'Xbox 360 controller (PC)', dualshock3: 'DualShock 3 (PlayStation 3)', gamecube: 'GameCube adapter (Wii U)', xbox: 'Controller of the first Xbox', psclassic: 'PlayStation Classic controller' };
// What to know of a kind before choosing it.
const LIMITS = {
  dualshock3: 'Not tried on a console yet. One controller per node.',
  gamecube: 'Not tried on a console yet. Only games that take the GameCube adapter see it: in practice Super Smash Bros.',
  xbox: 'Not tried on a console yet. One controller per node, and it needs a cable from USB to the console’s controller port.',
  psclassic: 'Not tried on a console yet. One controller per node, and no analogue sticks.',
};
const NO_LABELS = ['dualshock3', 'psclassic']; // their buttons have shapes: always by position
export const presets = (st) => st.console_presets || [];
export const presetOf = (st, n) => presets(st).find((p) => p.id === n.console_preset) || presets(st)[0] || null;
const count = (p) => p.controllers + ' ' + (KINDS[p.shows_as][p.controllers === 1 ? 0 : 1] || KINDS[p.shows_as][0]);
const facesText = (p) => (NO_LABELS.includes(p.shows_as) || p.faces === 'same' ? null : p.faces === 'label' ? 'buttons by label' : 'buttons by position');
// What a node shows itself as: its preset with its own changes.
export const shownBy = (st, n) => n.console_shows || presetOf(st, n);
export const presetText = (p) => [count(p), facesText(p)].filter(Boolean).join(', ');
export const presetLimit = (p) => LIMITS[p.shows_as] || null;

const users = (st, id) => realNodes(st).filter((n) => n.console_preset === id && (n.console || n.settings?.usb_port === 'console'));
export const optionsOf = (p) => ({ shows_as: p.shows_as, controllers: p.controllers, colours: p.colours.slice(), faces: p.faces });
const edit = (p) => { store.ui.consolePreset = { id: p.id, name: p.name, from: p.from, ...optionsOf(p), error: null }; store.saved.consoles = undefined; emit(); };
const add = (st) => { const p = presets(st)[0]; store.ui.consolePreset = { id: null, name: '', from: p.id, ...optionsOf(p), error: null }; store.saved.consoles = undefined; emit(); };
const close = () => { store.ui.consolePreset = null; emit(); };

async function save(f) {
  const name = f.name.trim();
  const taken = presets(store.state).some((p) => p.id !== f.id && p.name.toLowerCase() === name.toLowerCase());
  f.error = !name ? 'Give it a name.' : taken ? 'Another preset has that name.' : null;
  if (f.error) { emit(); return; }
  const body = { name, shows_as: f.shows_as, controllers: f.controllers, colours: f.colours, faces: f.faces };
  if (await saveConsolePreset(f.id, f.id ? body : { ...body, from: f.from })) close();
}

// The fields for what the console sees, of a preset or of one node (pages/nodes.js). `f` is what is being changed.
export function optionFields(f, set) {
  const most = KINDS[f.shows_as][2];
  return [
    h('div', null, h('label', { for: 'cp-kind', class: 'lbl block' }, 'Controllers show up as'),
      choose({ id: 'cp-kind', label: 'Controllers show up as', value: f.shows_as, onPick: (v) => set({ shows_as: v, controllers: KINDS[v][2] }), options: Object.keys(KINDS).map((k) => [k, LABELS[k]]) }),
      LIMITS[f.shows_as] ? notice(LIMITS[f.shows_as]) : null),
    most > 1 ? h('div', null, h('p', { class: 'lbl' }, 'How many controllers'),
      group({ label: 'How many controllers', value: f.controllers, onPick: (v) => set({ controllers: v }), options: [1, 2, 3, 4].map((n) => [n, String(n)]) }),
      h('p', { class: 'note' }, 'The most who can play at once. The console sees them all, also those nobody holds.')) : null,
    f.shows_as === 'pro' ? h('div', null, h('p', { class: 'lbl' }, 'Grip colours'),
      h('div', { class: 'wrap gap8' }, f.colours.slice(0, f.controllers).map((c, i) => h('label', { class: 'swatch custom on', title: 'Controller ' + (i + 1), style: { background: c } },
        h('input', { type: 'color', class: 'sr', value: c, 'aria-label': 'Grip colour of controller ' + (i + 1), onchange: (e) => { f.colours[i] = e.target.value; emit(); } })))),
      h('p', { class: 'note' }, 'How the console draws each controller, first to last. The light of a DualSense or DualShock 4 playing there has the same colour. Unless changed here, they are the players’ colours, from the Players page.')) : null,
    NO_LABELS.includes(f.shows_as) ? null : h('div', null, h('p', { class: 'lbl' }, 'Face buttons'),
      group({ label: 'Face buttons', value: f.faces, onPick: (v) => set({ faces: v }), options: [['same', 'As in Settings'], ['label', 'By label'], ['position', 'By position']] }),
      h('p', { class: 'note' }, 'By label: A is A, wherever it is on the controller. By position: the bottom button is the bottom one. As in Settings: as Nintendo buttons on an Xbox layout, under Controller defaults.')),
  ];
}

function form(st, f) {
  const saving = store.saved.consoles?.state === 'saving';
  const used = f.id ? users(st, f.id) : [];
  const set = (change) => { Object.assign(f, change); emit(); };
  const start = (id) => set({ from: id, ...optionsOf(presets(st).find((p) => p.id === id)) });
  return h('form', { class: 'qsform', 'data-key': 'console-' + (f.id || 'new'), 'aria-label': f.id ? 'Change console preset' : 'New console preset', onsubmit: (e) => { e.preventDefault(); save(f); } },
    h('h2', { class: 'h3', 'data-focus': '' }, f.id ? 'Change ' + f.name : 'New console preset'),
    f.id ? null : h('div', null, h('label', { for: 'cp-from', class: 'lbl block' }, 'Made from'),
      choose({ id: 'cp-from', label: 'Made from', value: f.from, onPick: start, options: presets(st).filter((p) => p.built_in).map((p) => [p.id, p.name]) }),
      h('p', { class: 'note' }, 'Where it starts, and what “Put back” returns it to.')),
    h('div', null, h('label', { for: 'cp-name', class: 'lbl block' }, 'Name'),
      h('input', { id: 'cp-name', class: 'fld', value: f.name, maxlength: 64, autocomplete: 'off', placeholder: 'Such as Two players', oninput: (e) => { f.name = e.target.value; } })),
    optionFields(f, set),
    used.length ? notice(andList(used.map(nodeLabel)) + (used.length === 1 ? ' restarts' : ' restart') + ' if what the console sees changes, and play stops for some seconds. Face buttons change at once. If the console doesn’t see the controllers afterwards, unplug the node and plug it in again.', 'info') : null,
    f.error ? h('p', { class: 'sm bad nomar', role: 'alert' }, f.error) : saveFailed(store, 'consoles'),
    h('div', { class: 'wrap gap8' },
      h('button', { type: 'submit', class: 'pri', disabled: saving }, saving ? 'Saving…' : 'Save'),
      h('button', { type: 'button', class: 'act', onclick: close }, 'Cancel')));
}

function card(st, p) {
  const used = users(st, p.id);
  const asking = store.ui.confirmConsole?.id === p.id ? store.ui.confirmConsole.what : null;
  const ask = (what) => { store.ui.confirmConsole = what ? { id: p.id, what } : null; emit(); };
  const from = presets(st).find((b) => b.id === p.from)?.name;
  const stops = used.length ? andList(used.map(nodeLabel)) + (used.length === 1 ? ' uses' : ' use') + ' it, and may restart. ' : '';
  return h('li', { class: 'qscard', 'data-key': p.id },
    h('div', { class: 'grow' },
      h('p', { class: 'strong nomar wrapany' }, p.name, p.changed && p.built_in ? h('span', { class: 'sm muted' }, ' · changed') : null),
      h('p', { class: 'sm nomar' }, presetText(p)),
      presetLimit(p) ? h('p', { class: 'sm muted nomar' }, presetLimit(p)) : null,
      used.length || !p.built_in ? h('p', { class: 'sm muted nomar' }, [p.built_in ? null : 'Made from ' + from, used.length ? 'Used by ' + used.map(nodeLabel).join(', ') : null].filter(Boolean).join(' · ')) : null),
    asking === 'reset'
      ? confirmBox({ id: 'rscon-' + p.id, title: 'Put ' + p.name + ' back?', why: stops + 'Its options are as Blueteeth has them' + (p.built_in ? '' : ' for ' + from) + ' again.', yes: 'Put back', danger: false,
        onYes: () => { ask(null); resetConsolePreset(p.id); }, onNo: () => ask(null) })
      : asking === 'remove'
        ? confirmBox({ id: 'rmcon-' + p.id, title: 'Remove ' + p.name + '?', why: used.length ? stops + 'Then ' + from + ' is used instead.' : 'No node uses it.', yes: 'Remove',
          onYes: () => { ask(null); removeConsolePreset(p.id); }, onNo: () => ask(null) })
        : h('div', { class: 'wrap gap8' },
          h('button', { type: 'button', class: 'act', 'aria-label': 'Change ' + p.name, onclick: () => edit(p) }, 'Change'),
          p.changed ? h('button', { type: 'button', class: 'act', 'aria-label': 'Put ' + p.name + ' back', onclick: () => ask('reset') }, 'Put back…') : null,
          p.built_in ? null : h('button', { type: 'button', class: 'act danger', 'aria-label': 'Remove ' + p.name, onclick: () => ask('remove') }, 'Remove…')));
}

export default function consolesPage({ chip }) {
  const st = store.state;
  const all = presets(st);
  const f = store.ui.consolePreset;
  return h('main', { class: 'main' }, h('section', { class: 'panel c-tl grow2 detail', 'aria-labelledby': 'cp-h' },
    h('div', { class: 'phead wrap nomar' }, h('h1', { id: 'cp-h', class: 'h1' }, 'Console presets'), chip(), h('span', { class: 'push' }, f && store.saved.consoles?.state === 'error' ? null : savedBadge(store, 'consoles'))),
    h('p', { class: 'nomar' }, 'What a node plugged into a console shows itself as. Choose one on the ', h('a', { class: 'link', href: '#/nodes' }, 'node’s page'), ', under USB port. To change it for one node only, do that there.'),
    h('p', { class: 'sm muted nomar' }, 'Xbox 360, Xbox One, Xbox Series, PlayStation 4 and PlayStation 5 aren’t here: they only take controllers with their maker’s security chip.'),
    h('ul', { class: 'qslist' }, all.map((p) => card(st, p))),
    f ? form(st, f) : h('div', null, h('button', { type: 'button', class: 'pri', disabled: all.filter((p) => !p.built_in).length >= MAX_ADDED, onclick: () => add(st) }, 'Add a console preset'))));
}
