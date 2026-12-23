// Quick switching (docs/quick-switching.md): buttons or keys that move a device, or a group, to the next computer.
// Shown in the Devices page's right side at #/devices/quick (pages/devices.js).
import { store, emit, saveQuick, removeQuick, runQuick, listenQuick, stopQuick } from '../api.js';
import { h, group, notice, savedBadge, devLabel, visibleDevices, isPlayer } from '../dom.js';

const MAX = 16;
const HOLDS = [[0, 'At once'], [500, '½ s'], [1000, '1 s'], [2000, '2 s']];

// ---------- button names ----------
// The settings' text for a button (service/src/quick_switch.rs) as a person knows it.
const KEYS = {
  '28': 'Enter', '29': 'Esc', '2A': 'Backspace', '2B': 'Tab', '2C': 'Space', '2D': '-', '2E': '=', '2F': '[', '30': ']', '31': '\\',
  '33': ';', '34': "'", '35': '`', '36': ',', '37': '.', '38': '/', '39': 'Caps Lock', '46': 'Print Screen', '47': 'Scroll Lock', '48': 'Pause',
  '49': 'Insert', '4A': 'Home', '4B': 'Page Up', '4C': 'Delete', '4D': 'End', '4E': 'Page Down', '4F': 'Right', '50': 'Left', '51': 'Down', '52': 'Up',
  '53': 'Num Lock', '54': 'Num /', '55': 'Num *', '56': 'Num -', '57': 'Num +', '58': 'Num Enter', '62': 'Num 0', '63': 'Num .', '65': 'Menu',
  E0: 'Left Ctrl', E1: 'Left Shift', E2: 'Left Alt', E3: 'Left Win', E4: 'Right Ctrl', E5: 'Right Shift', E6: 'Right Alt', E7: 'Right Win',
};
const MEDIA = { '00B5': 'Next track', '00B6': 'Previous track', '00B7': 'Stop', '00CD': 'Play/Pause', '00E2': 'Mute', '00E9': 'Volume up', '00EA': 'Volume down', '0192': 'Calculator', '0221': 'Search', '0223': 'Browser home' };
const MOUSE = { 1: 'Left button', 2: 'Right button', 3: 'Middle button', 4: 'Back button', 5: 'Forward button' };
const PAD = { Up: 'D-pad up', Down: 'D-pad down', Left: 'D-pad left', Right: 'D-pad right', LS: 'Left stick click', RS: 'Right stick click' };

function keyName(hex) {
  const n = parseInt(hex, 16);
  if (n >= 0x04 && n <= 0x1D) return String.fromCharCode(65 + n - 0x04);
  if (n >= 0x1E && n <= 0x27) return String((n - 0x1D) % 10);
  if (n >= 0x3A && n <= 0x45) return 'F' + (n - 0x39);
  if (n >= 0x59 && n <= 0x61) return 'Num ' + (n - 0x58);
  if (n >= 0x68 && n <= 0x73) return 'F' + (n - 0x5B);
  return KEYS[hex] || 'Key ' + hex;
}
function buttonName(b, mouse) {
  const [kind, name] = String(b).split(':');
  if (kind === 'key') return keyName(name);
  if (kind === 'media') return MEDIA[name] || 'Media key ' + name;
  if (kind === 'button') return (mouse && MOUSE[name]) || 'Button ' + name;
  return PAD[name] || name;
}
// Modifiers first, as people say them.
const isModifier = (b) => /^key:E[0-7]$/.test(b);
const inOrder = (list) => list.slice().sort((a, b) => isModifier(b) - isModifier(a));
const combo = (list, mouse) => inOrder(list).map((b) => buttonName(b, mouse)).join(' + ');

// One ordinary key or button, at once: it would also fire in ordinary use. F keys, Pause, Scroll Lock and the like,
// a mouse's side buttons and the Guide button are what people keep for this.
function ordinary(list) {
  if (list.length !== 1) return false;
  const [kind, name] = list[0].split(':');
  if (kind === 'key') { const n = parseInt(name, 16); return !((n >= 0x3A && n <= 0x48) || (n >= 0x68 && n <= 0x73)); }
  if (kind === 'button') return Number(name) <= 3;
  return kind === 'pad' && name !== 'Guide';
}

// ---------- the form ----------
const list = (st) => st.quick_switches || [];
const members = (st) => st.computers?.cluster?.members || [];
const nameOf = (st, address) => { const d = st.devices.find((x) => x.address === address); return d ? devLabel(d) : 'A forgotten device (' + address.slice(-5) + ')'; };
const pcName = (st, id) => { const m = members(st).find((x) => x.id === id); return m ? m.name + (m.this ? ' (this PC)' : '') : 'A removed PC'; };
const isMouse = (st, address) => st.devices.find((x) => x.address === address)?.kind === 'mouse';

function edit(q) {
  stopQuick();
  store.ui.quick = q
    ? { id: q.id, name: q.name, device: q.device, buttons: q.buttons.slice(), hold_ms: q.hold_ms, devices: q.devices.slice(), computers: q.computers.slice(), chosen: q.computers.length > 0 }
    : { id: null, name: '', device: '', buttons: [], hold_ms: 0, devices: [], computers: [], chosen: false };
  emit();
}
function close() { stopQuick(); store.ui.quick = null; emit(); }

const toggled = (arr, v) => (arr.includes(v) ? arr.filter((x) => x !== v) : arr.concat(v));

// What's missing before it can be saved, or null.
function missing(f) {
  if (!f.device) return 'Choose the device the buttons are on.';
  if (!f.buttons.length) return 'Set the buttons.';
  if (!f.devices.length) return 'Choose at least one device to move.';
  if (f.chosen && f.computers.length < 2) return 'Choose at least two PCs, or every PC.';
  return null;
}

async function save(st, f) {
  f.error = missing(f);
  if (f.error) { emit(); return; }
  const mouse = isMouse(st, f.device);
  const ok = await saveQuick(f.id, {
    name: f.name.trim() || combo(f.buttons, mouse), device: f.device, buttons: f.buttons, hold_ms: f.hold_ms,
    devices: f.devices, computers: f.chosen ? f.computers : [],
  });
  if (ok) close(); // its error shows in the saved badge
}

function buttonsBox(st, f) {
  const l = store.ui.quickListen;
  const on = l && l.address === f.device;
  const dev = st.devices.find((d) => d.address === f.device);
  const mouse = isMouse(st, f.device);
  const chips = (all) => inOrder(all).map((b) => h('span', { class: 'dbtn' }, buttonName(b, mouse)));
  const start = () => { f.error = null; listenQuick(f.device, (pressed) => { f.buttons = pressed; }); };
  return h('div', { class: 'colc' },
    h('p', { class: 'lbl' }, 'Buttons'),
    h('div', { class: 'wrap gap8 qsbuttons', role: 'status' },
      on && !l.error
        ? [h('span', { class: 'spin', 'aria-hidden': 'true' }), l.held.length ? chips(l.held) : h('span', { class: 'sm' }, 'Press them together on ' + devLabel(dev) + ' now, then let go…')]
        : f.buttons.length ? chips(f.buttons) : h('span', { class: 'sm muted' }, 'None yet')),
    h('div', { class: 'wrap gap8' },
      on && !l.error
        ? h('button', { type: 'button', class: 'act', onclick: () => { stopQuick(); emit(); } }, 'Stop')
        : h('button', { type: 'button', class: 'act', disabled: !dev || !dev.connected, onclick: start }, f.buttons.length ? 'Set again' : 'Set the buttons')),
    on && l.error ? h('p', { class: 'sm bad nomar', role: 'alert' }, l.error) : null,
    h('p', { class: 'note' }, !dev ? 'Choose the device first.'
      : !dev.connected ? 'Wake ' + devLabel(dev) + ' to set its buttons.'
        : 'Up to 4 together. Blueteeth listens only until you let go, and keeps nothing but these.'));
}

function form(st, f) {
  const devs = visibleDevices(st);
  const pcs = members(st);
  const saving = store.saved.quick?.state === 'saving';
  const kind = (d) => (d.kind === 'mouse' || d.kind === 'keyboard' ? d.kind : isPlayer(d) ? 'controller' : 'device');
  const pickDevice = (address) => {
    stopQuick();
    if (address !== f.device) f.buttons = [];
    f.device = address;
    if (address && !f.devices.length) f.devices = [address];
    emit();
  };
  const check = (label, checked, onchange, extra) => h('label', { class: 'check' }, h('input', { type: 'checkbox', checked, onchange }), h('span', { class: 'wrapany' }, label), extra);
  return h('form', { class: 'qsform', 'data-key': 'quick-' + (f.id || 'new'), 'aria-label': f.id ? 'Change quick switch' : 'New quick switch', onsubmit: (e) => { e.preventDefault(); save(st, f); } },
    h('h3', { class: 'h3', 'data-focus': '' }, f.id ? 'Change ' + f.name : 'New quick switch'),
    h('div', { class: 'cols' },
      h('div', { class: 'colc' },
        h('label', { for: 'qs-dev', class: 'lbl block' }, 'Pressed on'),
        h('select', { id: 'qs-dev', class: 'fld', onchange: (e) => pickDevice(e.target.value) },
          h('option', { value: '', selected: !f.device }, 'Choose a device'),
          devs.map((d) => h('option', { value: d.address, selected: d.address === f.device }, devLabel(d) + (d.connected ? '' : ' (asleep)')))),
        h('p', { class: 'note' }, 'A controller, keyboard or mouse. Sticks, movement and the wheel don’t count.')),
      buttonsBox(st, f)),
    h('div', null,
      h('p', { class: 'lbl' }, 'Hold'),
      group({ label: 'Hold', value: f.hold_ms, options: HOLDS.concat(HOLDS.some(([v]) => v === f.hold_ms) ? [] : [[f.hold_ms, f.hold_ms / 1000 + ' s']]), onPick: (v) => { f.hold_ms = v; emit(); } }),
      f.hold_ms === 0 && ordinary(f.buttons)
        ? notice(combo(f.buttons, isMouse(st, f.device)) + ' on its own moves the devices every time you press it, in games and typing too. Add a second button, or a hold.', 'warn') : null,
      h('p', { class: 'note' }, 'The buttons still reach the PC: pick ones that do nothing there.')),
    h('div', { class: 'cols' },
      h('fieldset', { class: 'colc qsset' }, h('legend', { class: 'lbl' }, 'Move these'),
        devs.map((d) => check(devLabel(d), f.devices.includes(d.address), () => { f.devices = toggled(f.devices, d.address); emit(); }, h('span', { class: 'sm muted' }, kind(d))))),
      h('fieldset', { class: 'colc qsset' }, h('legend', { class: 'lbl' }, 'To the next of'),
        group({ label: 'To the next of', value: f.chosen, options: [[false, 'Every PC'], [true, 'These, in order']], onPick: (v) => { f.chosen = v; if (v && !f.computers.length) f.computers = pcs.map((m) => m.id); emit(); } }),
        f.chosen ? pcs.map((m) => check(pcName(st, m.id), f.computers.includes(m.id), () => { f.computers = toggled(f.computers, m.id); emit(); },
          f.computers.includes(m.id) ? h('span', { class: 'sm muted' }, String(f.computers.indexOf(m.id) + 1)) : null)) : null,
        h('p', { class: 'note' }, 'PCs that are off are skipped, and after the last comes the first again.' + (f.chosen ? ' The order is the one you tick them in.' : '')))),
    h('div', null,
      h('label', { for: 'qs-name', class: 'lbl block' }, 'Name'),
      h('input', { id: 'qs-name', class: 'fld', value: f.name, maxlength: 64, autocomplete: 'off', placeholder: f.buttons.length ? combo(f.buttons, isMouse(st, f.device)) : 'Such as Desk to sofa', oninput: (e) => { f.name = e.target.value; } })),
    f.error ? h('p', { class: 'sm bad nomar', role: 'alert' }, f.error) : null,
    h('div', { class: 'wrap gap8' },
      h('button', { type: 'submit', class: 'pri', disabled: saving }, saving ? 'Saving…' : 'Save'),
      h('button', { type: 'button', class: 'act', onclick: close }, 'Cancel')));
}

// ---------- the list ----------
function card(st, q) {
  const asking = store.ui.confirmQuick === q.id;
  const run = store.saved['quick:' + q.id];
  const mouse = isMouse(st, q.device);
  const hold = q.hold_ms ? ', held ' + (q.hold_ms === 500 ? '½ s' : q.hold_ms / 1000 + ' s') : '';
  const whole = q.buttons.length && q.devices.length && q.device;
  return h('li', { class: 'qscard', 'data-key': q.id },
    h('div', { class: 'grow' },
      h('p', { class: 'strong nomar wrapany' }, q.name || 'Unnamed'),
      whole
        ? [h('p', { class: 'sm nomar' }, h('b', null, combo(q.buttons, mouse)), hold + ', on ' + nameOf(st, q.device)),
          h('p', { class: 'sm muted nomar' }, 'Moves ' + q.devices.map((a) => nameOf(st, a)).join(', ') + ' to the next of ' + (q.computers.length ? q.computers.map((id) => pcName(st, id)).join(' → ') : 'every PC') + '.')]
        : h('p', { class: 'sm bad nomar' }, 'Not complete, so it does nothing. Change it or remove it.'),
      run?.state === 'saved' && Date.now() - run.at < 8000 ? h('p', { class: 'sm nomar', role: 'status' }, 'Moving to ' + run.to + '.') : null,
      run?.state === 'error' ? h('p', { class: 'sm bad nomar', role: 'alert' }, run.msg) : null),
    asking
      ? h('div', { class: 'confirm', role: 'alertdialog', 'aria-label': 'Remove ' + q.name + '?' },
        h('span', null, h('b', null, 'Remove ' + q.name + '? '), 'The devices stay where they are.'),
        h('button', { type: 'button', class: 'act danger', onclick: () => { store.ui.confirmQuick = null; removeQuick(q.id); } }, 'Remove'),
        h('button', { type: 'button', class: 'act', onclick: () => { store.ui.confirmQuick = null; emit(); } }, 'Keep'))
      : h('div', { class: 'wrap gap8' },
        h('button', { type: 'button', class: 'act', disabled: !whole || run?.state === 'saving', 'aria-label': 'Switch now: ' + q.name, onclick: () => runQuick(q.id) }, 'Switch now'),
        h('button', { type: 'button', class: 'act', 'aria-label': 'Change ' + q.name, onclick: () => edit(q) }, 'Change'),
        h('button', { type: 'button', class: 'act danger', 'aria-label': 'Remove ' + q.name, onclick: () => { store.ui.confirmQuick = q.id; emit(); } }, 'Remove…')));
}

// The Devices list's way in, under the devices.
export function quickRow(st, here) {
  if (!('quick_switches' in st)) return null; // an older service
  const n = list(st).length;
  return h('a', { class: 'lrow qsrow' + (here ? ' sel' : ''), href: '#/devices/quick', 'aria-current': here ? 'true' : null },
    h('span', { class: 'mark tri', 'aria-hidden': 'true' }),
    h('span', { class: 'grow0' }, h('span', { class: 'block strong500' }, 'Quick switching'), h('span', { class: 'block sm muted' }, 'Move devices to another PC with a button')),
    h('span', { class: 'sm muted nowrap' }, n ? String(n) : ''));
}

export function quickPanel(st, back) {
  const all = list(st);
  const f = store.ui.quick;
  const alone = members(st).length < 2;
  return h('section', { class: 'panel c-tr detail', 'aria-labelledby': 'qs-h' },
    back,
    h('div', { class: 'between wrap gap12' }, h('h2', { id: 'qs-h', class: 'h2', 'data-focus': f ? null : '' }, 'Quick switching'), savedBadge(store, 'quick')),
    h('p', { class: 'nomar' }, 'Press buttons on a controller, keyboard or mouse to move it, or a group of devices, to your next PC. Press again to go on to the one after.'),
    alone ? notice('It needs a second PC running Blueteeth. Add one on the Network page, under Servers.', 'info') : null,
    all.length ? h('ul', { class: 'qslist' }, all.map((q) => card(st, q))) : f ? null : h('p', { class: 'sm muted nomar' }, 'No quick switches yet.'),
    f ? form(st, f)
      : h('div', null, h('button', { type: 'button', class: 'pri', disabled: all.length >= MAX, onclick: () => edit(null) }, 'Add a quick switch'),
        all.length >= MAX ? h('p', { class: 'note' }, 'There can be ' + MAX + '. Remove one first.') : null));
}
