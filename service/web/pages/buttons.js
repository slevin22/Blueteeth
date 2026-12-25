// Play → Buttons (docs/button-profiles.md): what each button of a controller does. A profile is a list of changes; a
// device takes one on its own page, and a different one per PC. Automations can set one while a game runs.
import { store, emit, saveButtons, removeButtons } from '../api.js';
import { h, savedBadge, saveFailed, devLabel, visibleDevices, notice } from '../dom.js';

const MAX = 64;
// The buttons by position, with what they are on the other controllers.
const BUTTONS = [
  ['A', 'A', 'Cross, Switch B'], ['B', 'B', 'Circle, Switch A'], ['X', 'X', 'Square, Switch Y'], ['Y', 'Y', 'Triangle, Switch X'],
  ['LB', 'LB', 'L1, L'], ['RB', 'RB', 'R1, R'], ['LT', 'LT', 'L2, ZL'], ['RT', 'RT', 'R2, ZR'],
  ['Back', 'View (Back)', 'Create, Share, −'], ['Start', 'Menu (Start)', 'Options, +'], ['Guide', 'Guide', 'PS, Home'],
  ['LS', 'Left stick click', 'L3'], ['RS', 'Right stick click', 'R3'],
  ['Up', 'D-pad up', ''], ['Down', 'D-pad down', ''], ['Left', 'D-pad left', ''], ['Right', 'D-pad right', ''],
];
export const buttonLabel = (id) => (BUTTONS.find(([b]) => b === id) || [id, id])[1];
export const profiles = (st) => (st.button_profiles || []).slice().sort((a, b) => a.name.localeCompare(b.name));

// "A ↔ B, Guide off"
export function mapText(buttons) {
  const out = [];
  for (const [from] of BUTTONS) {
    const to = buttons[from];
    if (!to) continue;
    if (to === 'none') out.push(buttonLabel(from) + ' off');
    else if (buttons[to] === from) { if (BUTTONS.findIndex(([b]) => b === from) < BUTTONS.findIndex(([b]) => b === to)) out.push(buttonLabel(from) + ' ↔ ' + buttonLabel(to)); }
    else out.push(buttonLabel(from) + ' → ' + buttonLabel(to));
  }
  return out.length ? out.join(', ') : 'Changes nothing yet';
}

const users = (st, id) => visibleDevices(st).filter((d) => d.settings?.buttons === id || Object.values(d.settings?.buttons_on || {}).includes(id));
const edit = (p) => { store.ui.buttons = p ? { id: p.id, name: p.name, buttons: { ...p.buttons }, error: null } : { id: null, name: '', buttons: {}, error: null }; store.saved.buttons = undefined; emit(); };
const close = () => { store.ui.buttons = null; emit(); };

async function save(f) {
  const name = f.name.trim();
  const taken = profiles(store.state).some((p) => p.id !== f.id && p.name.toLowerCase() === name.toLowerCase());
  f.error = !name ? 'Give it a name.' : taken ? 'Another button profile has that name.' : null;
  if (f.error) { emit(); return; }
  if (await saveButtons(f.id, { name, buttons: f.buttons })) close();
}

function form(f) {
  const saving = store.saved.buttons?.state === 'saving';
  const set = (from, to) => { if (to === from) delete f.buttons[from]; else f.buttons[from] = to; emit(); };
  const swap = (a, b) => { f.buttons[a] = b; f.buttons[b] = a; emit(); };
  const lost = BUTTONS.filter(([b]) => f.buttons[b] && !BUTTONS.some(([x]) => (f.buttons[x] || x) === b)).map(([b]) => buttonLabel(b));
  return h('form', { class: 'qsform', 'data-key': 'buttons-' + (f.id || 'new'), 'aria-label': f.id ? 'Change button profile' : 'New button profile', onsubmit: (e) => { e.preventDefault(); save(f); } },
    h('h2', { class: 'h3', 'data-focus': '' }, f.id ? 'Change ' + f.name : 'New button profile'),
    h('div', null, h('label', { for: 'bp-name', class: 'lbl block' }, 'Name'),
      h('input', { id: 'bp-name', class: 'fld', value: f.name, maxlength: 64, autocomplete: 'off', placeholder: 'Such as Swapped triggers', oninput: (e) => { f.name = e.target.value; } })),
    h('div', { class: 'wrap gap8' }, h('span', { class: 'sm muted' }, 'Start from:'),
      h('button', { type: 'button', class: 'act', onclick: () => { swap('A', 'B'); swap('X', 'Y'); } }, 'Swap A/B and X/Y'),
      h('button', { type: 'button', class: 'act', onclick: () => { swap('LB', 'LT'); swap('RB', 'RT'); } }, 'Swap bumpers and triggers'),
      h('button', { type: 'button', class: 'act', disabled: !Object.keys(f.buttons).length, onclick: () => { f.buttons = {}; emit(); } }, 'Clear all')),
    h('div', { class: 'btnmap' }, BUTTONS.map(([id, label, other]) => h('div', { class: 'btnrow' + (f.buttons[id] ? ' changed' : '') },
      h('label', { for: 'bm-' + id }, h('span', { class: 'strong500' }, label), other ? h('span', { class: 'block sm muted' }, other) : null),
      h('select', { id: 'bm-' + id, class: 'fld', onchange: (e) => set(id, e.target.value) },
        h('option', { value: id, selected: !f.buttons[id] }, 'As pressed'),
        BUTTONS.filter(([b]) => b !== id).map(([b, l]) => h('option', { value: b, selected: f.buttons[id] === b }, l)),
        h('option', { value: 'none', selected: f.buttons[id] === 'none' }, 'Nothing'))))),
    lost.length ? notice('No button does ' + lost.join(', ') + ' any more.', 'info') : null,
    f.error ? h('p', { class: 'sm bad nomar', role: 'alert' }, f.error) : saveFailed(store, 'buttons'),
    h('div', { class: 'wrap gap8' },
      h('button', { type: 'submit', class: 'pri', disabled: saving }, saving ? 'Saving…' : 'Save'),
      h('button', { type: 'button', class: 'act', onclick: close }, 'Cancel')));
}

function card(st, p) {
  const used = users(st, p.id);
  const asking = store.ui.confirmButtons === p.id;
  return h('li', { class: 'qscard', 'data-key': p.id },
    h('div', { class: 'grow' }, h('p', { class: 'strong nomar wrapany' }, p.name), h('p', { class: 'sm nomar' }, mapText(p.buttons)),
      h('p', { class: 'sm muted nomar' }, used.length ? 'Used by ' + used.map(devLabel).join(', ') : 'No device uses it. Choose it on a device’s page.')),
    asking
      ? h('div', { class: 'confirm', role: 'alertdialog', 'aria-label': 'Remove ' + p.name + '?' },
        h('span', null, h('b', null, 'Remove ' + p.name + '? '), used.length ? 'The buttons of devices that use it do their own work again.' : 'No device uses it.'),
        h('button', { type: 'button', class: 'act danger', onclick: () => { store.ui.confirmButtons = null; removeButtons(p.id); } }, 'Remove'),
        h('button', { type: 'button', class: 'act', onclick: () => { store.ui.confirmButtons = null; emit(); } }, 'Cancel'))
      : h('div', { class: 'wrap gap8' },
        h('button', { type: 'button', class: 'act', 'aria-label': 'Change ' + p.name, onclick: () => edit(p) }, 'Change'),
        h('button', { type: 'button', class: 'act danger', 'aria-label': 'Remove ' + p.name, onclick: () => { store.ui.confirmButtons = p.id; emit(); } }, 'Remove…')));
}

export default function buttons({ chip }) {
  const st = store.state;
  const all = profiles(st);
  const f = store.ui.buttons;
  return h('main', { class: 'main' }, h('section', { class: 'panel c-tl grow2 detail', 'aria-labelledby': 'bp-h' },
    h('div', { class: 'phead wrap nomar' }, h('h1', { id: 'bp-h', class: 'h1' }, 'Button profiles'), chip(), h('span', { class: 'push' }, f && store.saved.buttons?.state === 'error' ? null : savedBadge(store, 'buttons'))),
    h('p', { class: 'nomar' }, 'What a controller’s buttons do. Make a profile here, then choose it on a device’s page, for every PC or a certain one. Automations can set one while a game runs. Not for controllers passed through unchanged.'),
    all.length ? h('ul', { class: 'qslist' }, all.map((p) => card(st, p))) : f ? null : h('p', { class: 'sm muted nomar' }, 'No button profiles yet.'),
    f ? form(f) : h('div', null, h('button', { type: 'button', class: 'pri', disabled: all.length >= MAX, onclick: () => edit(null) }, 'Add a button profile'))));
}
