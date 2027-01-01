// Play → Controls, Button profiles (docs/button-profiles.md): what each button of a controller does. A profile is a list of changes; a
// device takes one on its own page, and a different one per PC. Automations can set one while a game runs. A button
// can also be turbo (presses itself while held) or play a macro (a short sequence of buttons).
import { store, emit, saveButtons, removeButtons, patchDevice } from '../api.js';
import { linkTo, goBack } from '../links.js';
import { h, savedBadge, saveFailed, devLabel, visibleDevices, notice, confirmBox } from '../dom.js';

const MAX = 64;
// The buttons by position, with what they are on the other controllers.
const BUTTONS = [
  ['A', 'A', 'Cross, Switch B'], ['B', 'B', 'Circle, Switch A'], ['X', 'X', 'Square, Switch Y'], ['Y', 'Y', 'Triangle, Switch X'],
  ['LB', 'LB', 'L1, L'], ['RB', 'RB', 'R1, R'], ['LT', 'LT', 'L2, ZL'], ['RT', 'RT', 'R2, ZR'],
  ['Back', 'View (Back)', 'Create, Share, −'], ['Start', 'Menu (Start)', 'Options, +'], ['Guide', 'Guide', 'PS, Home'],
  ['LS', 'Left stick click', 'L3'], ['RS', 'Right stick click', 'R3'],
  ['Up', 'D-pad up', ''], ['Down', 'D-pad down', ''], ['Left', 'D-pad left', ''], ['Right', 'D-pad right', ''],
];
export const BUTTON_IDS = BUTTONS.map(([b]) => b);
export const buttonLabel = (id) => (BUTTONS.find(([b]) => b === id) || [id, id])[1];
export const profiles = (st) => (st.button_profiles || []).slice().sort((a, b) => a.name.localeCompare(b.name));

const RATES = [5, 10, 15, 20];
const MAX_STEPS = 32;
const stepText = (s) => s.buttons.map(buttonLabel).join(' + ');

// "A ↔ B, Guide off, RT turbo"
export function mapText(p) {
  const { buttons, turbo = {}, macros = {} } = p;
  const out = [];
  for (const [from] of BUTTONS) {
    const to = buttons[from];
    if (!to) continue;
    if (to === 'none') out.push(buttonLabel(from) + ' off');
    else if (buttons[to] === from) { if (BUTTONS.findIndex(([b]) => b === from) < BUTTONS.findIndex(([b]) => b === to)) out.push(buttonLabel(from) + ' ↔ ' + buttonLabel(to)); }
    else out.push(buttonLabel(from) + ' → ' + buttonLabel(to));
  }
  for (const [b, label] of BUTTONS) {
    if (turbo[b]) out.push(label + ' turbo (' + turbo[b] + ' a second)');
    if (macros[b]) out.push(label + ' plays ' + macros[b].slice(0, 4).map(stepText).join(', ') + (macros[b].length > 4 ? '…' : ''));
  }
  return out.length ? out.join('; ') : 'Changes nothing yet';
}

const users = (st, id) => visibleDevices(st).filter((d) => d.settings?.buttons === id || Object.values(d.settings?.buttons_on || {}).includes(id));
// `back`: opened from a device's page, which it returns to; `to`: the device that takes a new one.
export const editProfile = (p, { back = false, to = null } = {}) => { store.ui.buttons = { id: p?.id || null, name: p?.name || '', buttons: { ...p?.buttons }, turbo: { ...p?.turbo }, macros: structuredClone(p?.macros || {}), error: null, back, to }; store.saved.buttons = undefined; emit(); };
function close() {
  const back = store.ui.buttons?.back;
  store.ui.buttons = null;
  emit();
  if (back) goBack();
}

async function save(f) {
  const name = f.name.trim();
  const taken = profiles(store.state).some((p) => p.id !== f.id && p.name.toLowerCase() === name.toLowerCase());
  const empty = BUTTON_IDS.find((b) => f.macros[b]?.some((s) => !s.buttons.length));
  f.error = !name ? 'Give it a name.' : taken ? 'Another button profile has that name.' : empty ? 'Choose a button for every step of ' + buttonLabel(empty) + '’s macro, or remove the step.' : null;
  if (f.error) { emit(); return; }
  const saved = await saveButtons(f.id, { name, buttons: f.buttons, turbo: f.turbo, macros: f.macros });
  if (!saved) return;
  if (f.to && !f.id && saved.id) patchDevice(f.to, { buttons: saved.id });
  close();
}

// A time in ms, typed.
const msField = (id, label, min, value, set) => h('label', { class: 'msfld' }, h('span', { class: 'sm muted' }, label),
  h('input', { id, class: 'fld', type: 'number', min, max: 5000, step: 10, required: true, value, onchange: (e) => { set(Math.min(5000, Math.max(min, Math.round(+e.target.value) || min))); emit(); } }), h('span', { class: 'sm muted' }, 'ms'));

// What button `id` plays: its steps, in order.
function macroEditor(f, id, label) {
  const steps = f.macros[id];
  const long = steps.reduce((ms, s) => ms + s.hold + s.wait, 0);
  return h('fieldset', { class: 'macro', 'data-key': 'macro-' + id }, h('legend', { class: 'sm strong500' }, 'What ' + label + ' plays, ' + (long / 1000).toFixed(1) + ' s in all'),
    h('ol', { class: 'steps' }, steps.map((s, i) => {
      const at = 'mc-' + id + '-' + i, name = 'Step ' + (i + 1);
      return h('li', { class: 'wrap gap8', 'aria-label': name },
        s.buttons.map((b) => h('button', { type: 'button', class: 'act', 'aria-label': 'Take ' + buttonLabel(b) + ' out of step ' + (i + 1), onclick: () => { s.buttons = s.buttons.filter((x) => x !== b); emit(); } }, buttonLabel(b) + ' ×')),
        h('select', { id: at, class: 'fld addbtn', 'aria-label': name + ': add a button', onchange: (e) => { if (e.target.value) s.buttons.push(e.target.value); emit(); } },
          h('option', { value: '', selected: true }, s.buttons.length ? '+ with…' : 'Press…'),
          BUTTONS.filter(([b]) => !s.buttons.includes(b)).map(([b, l]) => h('option', { value: b }, l))),
        msField(at + '-h', 'for', 20, s.hold, (v) => { s.hold = v; }), msField(at + '-w', 'then wait', 0, s.wait, (v) => { s.wait = v; }),
        steps.length > 1 ? h('button', { type: 'button', class: 'act', 'aria-label': 'Remove step ' + (i + 1), onclick: () => { steps.splice(i, 1); emit(); } }, 'Remove') : null);
    })),
    h('button', { type: 'button', class: 'act', disabled: steps.length >= MAX_STEPS, onclick: () => { steps.push({ buttons: [], hold: 50, wait: 50 }); emit(); } }, 'Add a step'));
}

function form(f) {
  const saving = store.saved.buttons?.state === 'saving';
  const set = (from, to) => {
    for (const part of [f.buttons, f.turbo, f.macros]) delete part[from];
    if (to === 'turbo') f.turbo[from] = 10;
    else if (to === 'macro') f.macros[from] = [{ buttons: [], hold: 50, wait: 50 }];
    else if (to !== from) f.buttons[from] = to;
    emit();
  };
  const does = (id) => (f.macros[id] ? 'macro' : f.turbo[id] ? 'turbo' : f.buttons[id] || id);
  const swap = (a, b) => { set(a, b); set(b, a); };
  const changed = BUTTONS.some(([b]) => does(b) !== b);
  const lost = BUTTONS.filter(([b]) => (f.buttons[b] || f.macros[b]) && !Object.values(f.macros).some((steps) => steps.some((s) => s.buttons.includes(b))) && !BUTTONS.some(([x]) => (f.macros[x] ? null : f.buttons[x] || x) === b)).map(([b]) => buttonLabel(b));
  return h('form', { class: 'qsform', 'data-key': 'buttons-' + (f.id || 'new'), 'aria-label': f.id ? 'Change button profile' : 'New button profile', onsubmit: (e) => { e.preventDefault(); save(f); } },
    h('h3', { class: 'h3', 'data-focus': '' }, f.id ? 'Change ' + f.name : 'New button profile'),
    h('div', null, h('label', { for: 'bp-name', class: 'lbl block' }, 'Name'),
      h('input', { id: 'bp-name', class: 'fld', value: f.name, maxlength: 64, autocomplete: 'off', placeholder: 'Such as Swapped triggers', oninput: (e) => { f.name = e.target.value; } })),
    h('div', { class: 'wrap gap8' }, h('span', { class: 'sm muted' }, 'Start from:'),
      h('button', { type: 'button', class: 'act', onclick: () => { swap('A', 'B'); swap('X', 'Y'); } }, 'Swap A/B and X/Y'),
      h('button', { type: 'button', class: 'act', onclick: () => { swap('LB', 'LT'); swap('RB', 'RT'); } }, 'Swap bumpers and triggers'),
      h('button', { type: 'button', class: 'act', disabled: !changed, onclick: () => { Object.assign(f, { buttons: {}, turbo: {}, macros: {} }); emit(); } }, 'Clear all')),
    h('div', { class: 'btnmap' }, BUTTONS.map(([id, label, other]) => h('div', { class: 'btnrow' + (does(id) !== id ? ' remapped' : '') + (f.macros[id] ? ' wide' : '') },
      h('label', { for: 'bm-' + id }, h('span', { class: 'strong500' }, label), other ? h('span', { class: 'block sm muted' }, other) : null),
      h('select', { id: 'bm-' + id, class: 'fld', onchange: (e) => set(id, e.target.value) },
        h('option', { value: id, selected: does(id) === id }, 'As pressed'),
        h('option', { value: 'turbo', selected: does(id) === 'turbo' }, 'Turbo'),
        h('option', { value: 'macro', selected: does(id) === 'macro' }, 'Macro'),
        h('option', { value: 'none', selected: does(id) === 'none' }, 'Nothing'),
        h('optgroup', { label: 'Work as' }, BUTTONS.filter(([b]) => b !== id).map(([b, l]) => h('option', { value: b, selected: does(id) === b }, l)))),
      f.turbo[id] ? h('label', { class: 'btnmore' }, h('span', { class: 'sm muted' }, 'Presses a second'),
        h('select', { id: 'bt-' + id, class: 'fld', onchange: (e) => { f.turbo[id] = +e.target.value; emit(); } },
          [...new Set([...RATES, f.turbo[id]])].sort((a, b) => a - b).map((r) => h('option', { value: r, selected: f.turbo[id] === r }, String(r))))) : null,
      f.macros[id] ? macroEditor(f, id, label) : null))),
    Object.keys(f.turbo).length || Object.keys(f.macros).length ? notice('Many online games don’t allow turbo or macros, and may ban an account for them. To be safe, keep this profile for games you play offline.', 'warn') : null,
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
    h('div', { class: 'grow' }, h('p', { class: 'strong nomar wrapany' }, p.name), h('p', { class: 'sm nomar' }, mapText(p)),
      h('p', { class: 'sm muted nomar' }, used.length ? ['Used by ', used.map((d, i) => [i ? ', ' : null, linkTo('#/devices/' + d.address, devLabel(d), 'Button profiles')])] : 'No device uses it. Choose it on a device’s page.')),
    asking
      ? confirmBox({ id: 'rmbtn-' + p.id, title: 'Remove ' + p.name + '?', why: used.length ? 'The buttons of devices that use it do their own work again.' : 'No device uses it.', yes: 'Remove',
        onYes: () => { store.ui.confirmButtons = null; removeButtons(p.id); }, onNo: () => { store.ui.confirmButtons = null; emit(); } })
      : h('div', { class: 'wrap gap8' },
        h('button', { type: 'button', class: 'act', 'aria-label': 'Change ' + p.name, onclick: () => editProfile(p) }, 'Change'),
        h('button', { type: 'button', class: 'act danger', 'aria-label': 'Remove ' + p.name, onclick: () => { store.ui.confirmButtons = p.id; emit(); } }, 'Remove…')));
}

// The section of the Controls page.
export function profilesPart(st) {
  const all = profiles(st);
  const f = store.ui.buttons;
  return h('section', { class: 'panel stackg', id: 'sec-profiles', 'aria-labelledby': 'bp-h' },
    h('div', null,
      h('div', { class: 'between' }, h('h2', { id: 'bp-h', class: 'h2' }, 'Button profiles'), f && store.saved.buttons?.state === 'error' ? null : savedBadge(store, 'buttons')),
      h('p', { class: 'muted nomar' }, 'Change what a game gets from a controller: another button, turbo while held, or a macro. A profile counts once you choose it on a controller’s page, for every PC or a certain one. Automations can set one while a game runs. Not for controllers passed through unchanged.')),
    all.length ? h('ul', { class: 'qslist' }, all.map((p) => card(st, p))) : f ? null : h('p', { class: 'sm muted nomar' }, 'No button profiles yet.'),
    f ? form(f) : h('div', null, h('button', { type: 'button', class: 'pri', disabled: all.length >= MAX, onclick: () => editProfile(null) }, 'Add a button profile')));
}
