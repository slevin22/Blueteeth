// Play → Controls, two of its sections (docs/quick-switching.md): quick switches move a device, or a group, to the next
// computer; one-place keys always go to one PC or TV box (service: web/sent_keys.rs).
import { looksOnly, isLimited, store, emit, patchSettings, saveSent, removeSent, runSent, saveQuick, removeQuick, runQuick, listenQuick, stopQuick, isAdmin, ONLY_ADMIN } from '../api.js';
import { linkTo, goBack } from '../links.js';
import { roomsAround, roomWithin, roomChoices, spent, h, group, choose, notice, savedBadge, saveFailed, devLabel, visibleDevices, isPlayer, idleServers, confirmBox, errorLine, places, placeName, isPlace, removedPlace } from '../dom.js';

const MAX = 16, MAX_KEYS = 32;
export const HOLDS = [[0, 'At once'], [500, '½ s'], [1000, '1 s'], [2000, '2 s']];

// ---------- button names ----------
// The settings' text for a button (service/devices/src/quick_switch.rs) as a person knows it.
const KEYS = {
  '28': 'Enter', '29': 'Esc', '2A': 'Backspace', '2B': 'Tab', '2C': 'Space', '2D': '-', '2E': '=', '2F': '[', '30': ']', '31': '\\',
  '33': ';', '34': "'", '35': '`', '36': ',', '37': '.', '38': '/', '39': 'Caps Lock', '46': 'Print Screen', '47': 'Scroll Lock', '48': 'Pause',
  '49': 'Insert', '4A': 'Home', '4B': 'Page Up', '4C': 'Delete', '4D': 'End', '4E': 'Page Down', '4F': 'Right', '50': 'Left', '51': 'Down', '52': 'Up',
  '53': 'Num Lock', '54': 'Num /', '55': 'Num *', '56': 'Num -', '57': 'Num +', '58': 'Num Enter', '62': 'Num 0', '63': 'Num .', '65': 'Menu',
  E0: 'Left Ctrl', E1: 'Left Shift', E2: 'Left Alt', E3: 'Left Win', E4: 'Right Ctrl', E5: 'Right Shift', E6: 'Right Alt', E7: 'Right Win',
};
const MEDIA = { '00B5': 'Next track', '00B6': 'Previous track', '00B7': 'Stop', '00CD': 'Play/Pause', '00E2': 'Mute', '00E9': 'Volume up', '00EA': 'Volume down', '0192': 'Calculator', '0221': 'Search', '0223': 'Browser home',
  // A remote's.
  '0030': 'Power', '0034': 'Sleep', '0040': 'Menu', '0041': 'Select', '0042': 'Menu up', '0043': 'Menu down', '0044': 'Menu left', '0045': 'Menu right', '0046': 'Menu back',
  '0060': 'Info', '0061': 'Subtitles', '008D': 'Guide', '009C': 'Channel up', '009D': 'Channel down', '00B0': 'Play', '00B1': 'Pause', '00B3': 'Fast forward', '00B4': 'Rewind', '0224': 'Back' };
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
export function buttonName(b, mouse) {
  const [kind, name] = String(b).split(':');
  if (kind === 'key') return keyName(name);
  if (kind === 'media') return MEDIA[name] || 'Media key ' + name;
  if (kind === 'button') return (mouse && MOUSE[name]) || 'Button ' + name;
  if (kind === 'swipe') return 'Two-finger swipe ' + name.toLowerCase();
  return PAD[name] || name;
}
// Modifiers first, as people say them.
const isModifier = (b) => /^key:E[0-7]$/.test(b);
const inOrder = (list) => list.slice().sort((a, b) => isModifier(b) - isModifier(a));
export const combo = (list, mouse) => inOrder(list).map((b) => buttonName(b, mouse)).join(' + ');

// One ordinary key or button, at once: it would also fire in ordinary use. F keys, Pause, Scroll Lock and the like,
// a mouse's side buttons and the Guide button are what people keep for this.
function ordinary(list) {
  if (list.length !== 1) return false;
  const [kind, name] = list[0].split(':');
  if (kind === 'key') { const n = parseInt(name, 16); return !((n >= 0x3A && n <= 0x48) || (n >= 0x68 && n <= 0x73)); }
  if (kind === 'button') return Number(name) <= 3;
  return kind === 'pad' && name !== 'Guide';
}

// ---------- one-place keys ----------
const PRESSES = [['media:00E2', 'Mute'], ['media:00E9', 'Volume up'], ['media:00EA', 'Volume down'], ['media:00CD', 'Play/Pause'], ['media:00B5', 'Next track'], ['media:00B6', 'Previous track'],
  ['media:0223', 'Home'], ['media:0224', 'Back']];
const MODS = [['key:E0', 'Ctrl'], ['key:E1', 'Shift'], ['key:E2', 'Alt'], ['key:E3', 'Win']];
const hex2 = (n) => n.toString(16).toUpperCase().padStart(2, '0');
const range = (a, b) => Array.from({ length: b - a + 1 }, (_, i) => 'key:' + hex2(a + i));
const PLAIN = [...range(0x04, 0x27), ...range(0x3A, 0x45), ...range(0x68, 0x73), ...range(0x28, 0x2C), ...range(0x46, 0x52), 'key:2D', 'key:2E', 'key:2F', 'key:30', 'key:33', 'key:36', 'key:37', 'key:38'];
// The one key a set of buttons is, which can be passed on as it is.
const oneKey = (list) => list.length === 1 && /^(key|media):/.test(list[0]);
const OTHER_WAY = { 'media:00E9': 'media:00EA', 'media:00EA': 'media:00E9' };
const sent = (st) => st.sent_keys || [];
// Keys on another PC could type commands there, so only an admin sets these up.
const mayKeys = (st) => !!st.sent_keys && isAdmin();
const pressText = (q) => (q.keys.length ? combo(q.keys) : combo(q.buttons));
function editSent(q, back) {
  edit(null, 'keys', { back });
  const f = store.ui.quick;
  const mods = q.keys.filter(isModifier);
  Object.assign(f, { setOn: undefined, does: 'keys', id: q.id, name: q.name, device: q.device, rule: q.device_match || '', except: (q.device_except || []).slice(), anyOf: !!q.device_match, buttons: q.buttons.slice(), hold_ms: q.hold_ms,
    place: q.place, also: !!q.also, press: !q.keys.length ? 'same' : q.keys.length === 1 && PRESSES.some(([k]) => k === q.keys[0]) ? q.keys[0] : 'keys', mods, key: q.keys.find((k) => !isModifier(k)) || '' });
  emit();
}
const pressed = (f) => (f.press === 'same' ? [] : f.press === 'keys' ? [...f.mods, ...(f.key ? [f.key] : [])] : f.press ? [f.press] : []);
function sentFields(st, f, check) {
  const pcs = members(st).filter((m) => m.state !== 'removed');
  const boxes = places(st).filter((m) => m.tv);
  const gone = f.place && !pcs.concat(boxes).some((m) => m.id === f.place);
  const same = oneKey(f.buttons);
  const keep = same && !f.hold_ms;
  return [h('div', { class: 'cols' },
    h('div', { class: 'colc' }, h('label', { for: 'qs-place', class: 'lbl' }, 'Always on'),
      choose({ id: 'qs-place', label: 'Where the key is pressed', value: f.place, onPick: (v) => { f.place = v; emit(); },
        options: [...(f.place ? [] : [['', 'Choose a PC or TV box']]), ...(gone ? [[f.place, pcName(st, f.place)]] : []), ...pcs.concat(boxes).map((m) => [m.id, pcName(st, m.id)])] }),
      h('p', { class: 'note' }, 'Wherever the device plays. If that PC or TV box is off, nothing happens.')),
    h('div', { class: 'colc' }, h('label', { for: 'qs-press', class: 'lbl' }, 'What is pressed there'),
      choose({ id: 'qs-press', label: 'What is pressed there', value: f.press, onPick: (v) => { f.press = v; emit(); },
        options: [...(f.press ? [] : [['', 'Choose a key']]), ...(same || f.press === 'same' ? [['same', 'The same key']] : []), ...PRESSES, ['keys', 'A keyboard key or combination…']] }),
      f.press === 'keys' ? [h('div', { class: 'wrap gap8' }, MODS.map(([k, name]) => check(name, f.mods.includes(k), () => { f.mods = toggled(f.mods, k); emit(); }))),
        choose({ id: 'qs-key', label: 'Key', value: f.key, onPick: (v) => { f.key = v; emit(); }, options: [['', 'No other key'], ...PLAIN.map((k) => [k, buttonName(k)]), ...(f.key && !PLAIN.includes(f.key) ? [[f.key, buttonName(f.key)]] : [])] })] : null,
      h('p', { class: 'note' }, f.hold_ms ? 'Pressed once each time.' : 'Held for as long as you hold the buttons, so volume goes on changing.'))),
  keep ? check('Also where the device plays', f.also, () => { f.also = !f.also; emit(); }) : null,
  h('p', { class: 'note' }, keep ? (f.also ? 'Both get it.' : 'The PC the device plays on doesn’t get this key any more.') : 'The PC the device plays on still gets these buttons: pick ones that do nothing there.'),
  !f.id && f.press === 'same' && f.buttons.length === 1 && OTHER_WAY[f.buttons[0]] ? check(buttonName(OTHER_WAY[f.buttons[0]]) + ' too, for a volume knob', f.both, () => { f.both = !f.both; emit(); }) : null];
}
function missingSent(st, f) {
  if (f.anyOf ? !f.rule : !f.device) return f.anyOf ? 'Choose which devices the buttons are on.' : 'Choose the device the buttons are on.';
  if (!f.anyOf && !isDevice(st, f.device)) return 'The device the buttons are on was forgotten. Choose another.';
  if (!f.buttons.length) return 'Set the buttons.';
  if (strange(st, f)) return strange(st, f);
  if (!f.place || !isPc(st, f.place)) return 'Choose the PC or TV box.';
  if (f.press === 'same' ? !oneKey(f.buttons) : !pressed(f).length) return 'Choose what is pressed there.';
  return null;
}
async function saveKeys(st, f) {
  f.error = missingSent(st, f);
  if (f.error) { emit(); return; }
  const keys = pressed(f);
  const on = { device: f.anyOf ? '' : f.device, device_match: f.anyOf ? f.rule : '', device_except: f.anyOf ? f.except : [], hold_ms: f.hold_ms, place: f.place, keys, also: f.also };
  const where = places(st).concat(members(st)).find((m) => m.id === f.place)?.name || '';
  const one = (buttons, name) => ({ ...on, buttons, name: (name || combo(keys.length ? keys : buttons) + ' on ' + where).slice(0, 64) });
  const other = f.both && !f.id && f.press === 'same' && OTHER_WAY[f.buttons[0]];
  if (await saveSent(f.id, one(f.buttons, f.name.trim())) && (!other || await saveSent(null, one([other], f.name.trim() && f.name.trim().slice(0, 48) + ', ' + buttonName(other).toLowerCase())))) close();
}
function sentCard(st, q) {
  const asking = store.ui.confirmQuick === q.id;
  const run = store.saved['sent:' + q.id];
  const mouse = mouseLike(st, q);
  const hold = q.hold_ms ? ', held ' + (q.hold_ms === 500 ? '½ s' : q.hold_ms / 1000 + ' s') : '';
  return h('li', { class: 'qscard', 'data-key': q.id },
    h('div', { class: 'grow' },
      h('p', { class: 'strong nomar wrapany' }, q.name || 'Unnamed'),
      q.complete ? [h('p', { class: 'sm nomar' }, h('b', null, combo(q.buttons, mouse)), hold + ', on ', onDevice(st, q)),
        h('p', { class: 'sm muted nomar' }, 'Presses ' + pressText(q) + ' on ' + pcName(st, q.place) + ', wherever the device plays.')]
        : h('p', { class: 'sm bad nomar' }, 'Not complete, so it does nothing. Change it or remove it.'),
      run?.state === 'saved' ? h('p', { class: 'sm nomar' + spent(run.at), role: 'status' }, 'Pressed.') : null,
      run?.state === 'error' ? errorLine('Couldn’t press it', run.msg, 'Check that it’s on and connected.') : null),
    asking ? confirmBox({ id: 'rmquick-' + q.id, title: 'Remove ' + q.name + '?', why: 'Its buttons do what they did before.', yes: 'Remove',
      onYes: () => { store.ui.confirmQuick = null; removeSent(q.id); }, onNo: () => { store.ui.confirmQuick = null; emit(); } })
      : h('div', { class: 'wrap gap8' },
        h('button', { type: 'button', class: 'act', 'data-limited': '', disabled: !q.complete || run?.state === 'saving', 'aria-label': 'Press now: ' + q.name, onclick: () => runSent(q.id) }, 'Press now'),
        h('button', { type: 'button', class: 'act', disabled: !isAdmin(), title: isAdmin() ? null : ONLY_ADMIN, 'aria-label': 'Change ' + q.name, onclick: () => editSent(q) }, 'Change'),
        h('button', { type: 'button', class: 'act danger', disabled: !isAdmin(), title: isAdmin() ? null : ONLY_ADMIN, 'aria-label': 'Remove ' + q.name, onclick: () => { store.ui.confirmQuick = q.id; emit(); } }, 'Remove…')));
}

// ---------- the form ----------
const list = (st) => st.quick_switches || [];
const members = (st) => st.computers?.cluster?.members || [];
const nameOf = (st, address) => { const d = st.devices.find((x) => x.address === address); return d ? devLabel(d) : 'A forgotten device (' + address.slice(-5) + ')'; };
const pcName = (st, id) => { if (isPlace(id)) { const c = places(st).find((x) => x.id === id); return c ? placeName(c) : removedPlace(id); } const m = members(st).find((x) => x.id === id); return m ? m.name + (m.this ? ' (this PC)' : '') : 'A removed PC'; };
// Whether a device or a PC a quick switch names is still there.
const isDevice = (st, address) => st.devices.some((d) => d.address === address);
const isPc = (st, id) => members(st).concat(places(st)).some((m) => m.id === id && m.state !== 'removed');
const isMouse = (st, address) => st.devices.find((x) => x.address === address)?.kind === 'mouse';

// ---------- devices of a kind ----------
// A rule as the settings keep it (service/core/src/traits.rs): 'type:controller', 'console:playstation', 'model:…', 'maker:sony'.
const TYPES = { controller: 'controllers', keyboard: 'keyboards', mouse: 'mice' };
const CONSOLES = { playstation: 'PlayStation', xbox: 'Xbox', switch: 'Nintendo Switch', wii: 'Wii', steam: 'Steam' };
const MAKERS = { '8bitdo': '8BitDo', apple: 'Apple', google: 'Google', keychron: 'Keychron', logitech: 'Logitech', microsoft: 'Microsoft', nintendo: 'Nintendo', razer: 'Razer', sony: 'Sony', valve: 'Valve' };
const split = (rule) => { const at = rule.indexOf(':'); return [rule.slice(0, at), rule.slice(at + 1)]; };
const traitOf = (d, what) => d.traits?.[what] ?? null;
export function inRule(d, rule) {
  if (!rule) return false;
  const [what, value] = split(rule);
  const has = traitOf(d, what);
  return !!has && (what === 'model' ? has.toLowerCase() === value.toLowerCase() : has === value);
}
// 'all PlayStation controllers', 'all Logitech devices'…
export function ruleName(rule) {
  const [what, value] = split(rule);
  if (what === 'type') return TYPES[value] || value;
  if (what === 'console') return (CONSOLES[value] || value) + ' controllers';
  if (what === 'maker') return (MAKERS[value] || 'vendor ' + value) + ' devices';
  return '“' + value + '” devices';
}
// The rules to choose from: every type and console, and the models and makers of the devices there are.
export function ruleChoices(st, now) {
  const seen = (what) => Array.from(new Set(st.devices.map((d) => traitOf(d, what)).filter(Boolean))).sort((a, b) => a.localeCompare(b));
  const groups = [
    ['Type', Object.keys(TYPES).map((t) => ['type:' + t, 'All ' + TYPES[t]])],
    ['Console', Object.keys(CONSOLES).map((c) => ['console:' + c, CONSOLES[c] + ' controllers'])],
    ['Model', seen('model').map((m) => ['model:' + m, m])],
    ['Maker', seen('maker').map((m) => ['maker:' + m, st.devices.find((d) => traitOf(d, 'maker') === m).traits.maker_name])],
  ];
  if (now && !groups.some(([, list]) => list.some(([v]) => v === now))) groups.push(['Chosen before', [[now, ruleName(now)]]]);
  return groups.filter(([, list]) => list.length);
}
// Left out: a Joy-Con pair goes by either half.
const leftOut = (d, except) => except.includes(d.address) || (!!d.pair_with && except.includes(d.pair_with));
const members4 = (st, rule) => visibleDevices(st).filter((d) => inRule(d, rule));
const holdsFor = (st, rule, except) => members4(st, rule).filter((d) => !leftOut(d, except));
const pressedOn = (st, q) => (q.device_match ? ruleText(st, q.device_match, q.device_except) : nameOf(st, q.device));
// The same, as a link to the device if it's one.
function onDevice(st, q) {
  const d = q.device_match ? null : st.devices.find((x) => x.address === q.device);
  return d ? linkTo('#/devices/' + d.address, devLabel(d), 'Controls') : pressedOn(st, q);
}
function ruleText(st, rule, except) {
  const out = (except || []).map((a) => nameOf(st, a));
  return 'any of the ' + ruleName(rule) + (out.length ? ' except ' + out.join(', ') : '');
}
function movesText(st, q) {
  if (q.devices_match) return ruleText(st, q.devices_match, q.devices_except).replace('any of the', 'all');
  if (q.devices.length) return q.devices.map((a) => nameOf(st, a)).join(', ');
  return 'the one it’s pressed on';
}
const roomOf = (st, id) => (st.rooms || []).find((r) => r.id === id);
// The PCs of a room that can be played on.
// With none in it, those of the nearest room around it that has one (service/src/web/quick.rs).
function roomPcs(st, id) {
  const all = members(st).filter((m) => m.room_id && m.plays_devices !== false);
  const own = all.filter((m) => roomWithin(st, m.room_id, id));
  if (own.length) return own;
  return roomsAround(st, id).map((r) => all.filter((m) => m.room_id === r.id)).find((there) => there.length) || [];
}
function toText(st, q) {
  if (q.room === 'here') return 'the next PC in the room it’s in';
  if (q.room) return roomOf(st, q.room) ? 'the next PC in ' + roomOf(st, q.room).name : 'a room that was removed';
  return q.computers.length ? 'the next of ' + q.computers.map((id) => pcName(st, id)).join(' → ') : 'the next PC';
}
const mouseLike = (st, q) => (q.device_match ? q.device_match === 'type:mouse' : isMouse(st, q.device));

// `back`: opened from a device's page, which it returns to; `on`: the device its buttons are on.
export function edit(q, does = 'move', { back = false, on = null } = {}) {
  stopQuick();
  store.ui.quick = q
    ? { id: q.id, name: q.name, device: q.device, rule: q.device_match || '', except: (q.device_except || []).slice(), anyOf: !!q.device_match,
      buttons: q.buttons.slice(), hold_ms: q.hold_ms, devices: q.devices.slice(), moveRule: q.devices_match || '', moveExcept: (q.devices_except || []).slice(),
      moves: q.devices_match ? 'kind' : q.devices.length ? 'list' : 'pressed', computers: q.computers.slice(), to: q.room ? 'room' : q.computers.length ? 'list' : 'all', room: q.room || 'here' }
    : { id: null, name: '', device: '', rule: '', except: [], anyOf: false, buttons: [], hold_ms: 0, devices: [], moveRule: '', moveExcept: [], moves: 'list', computers: [], to: 'all', room: 'here' };
  if (on && !q) Object.assign(store.ui.quick, { device: on, devices: [on] });
  Object.assign(store.ui.quick, { back, does, place: '', press: '', mods: [], key: '', also: false, both: false });
  store.saved.quick = undefined;
  emit();
}
function close() {
  const back = store.ui.quick?.back;
  stopQuick();
  store.ui.quick = null;
  emit();
  if (back) goBack();
}

const toggled = (arr, v) => (arr.includes(v) ? arr.filter((x) => x !== v) : arr.concat(v));

// What's missing before it can be saved, or null.
function missing(st, f) {
  if (f.anyOf ? !f.rule : !f.device) return f.anyOf ? 'Choose which devices the buttons are on.' : 'Choose the device the buttons are on.';
  if (!f.anyOf && !isDevice(st, f.device)) return 'The device the buttons are on was forgotten. Choose another.';
  if (!f.buttons.length) return 'Set the buttons.';
  if (strange(st, f)) return strange(st, f);
  if (f.moves === 'list' && !f.devices.length) return 'Choose at least one device to move.';
  if (f.moves === 'list' && f.devices.some((a) => !isDevice(st, a))) return 'Untick the forgotten device under “Move these”.';
  if (f.moves === 'kind' && !f.moveRule) return 'Choose which devices to move.';
  if (f.to === 'list' && f.computers.length < 2) return 'Choose at least two of them, or every PC.';
  if (f.to === 'list' && f.computers.some((id) => !isPc(st, id))) return 'Untick the removed PC under “To the next of”.';
  if (f.to === 'room' && f.room !== 'here' && !roomOf(st, f.room)) return 'That room was removed. Choose another.';
  return null;
}

async function save(st, f) {
  f.error = missing(st, f);
  if (f.error) { emit(); return; }
  const body = {
    name: f.name.trim() || combo(f.buttons, formMouse(st, f)), device: f.anyOf ? '' : f.device, buttons: f.buttons, hold_ms: f.hold_ms,
    devices: f.moves === 'list' ? f.devices : [], computers: f.to === 'list' ? f.computers : [], room: f.to === 'room' ? f.room : '',
  };
  // Left out where nothing uses them, so a service from before them takes the rest.
  if (rulesKnown(st)) {
    Object.assign(body, { device_match: f.anyOf ? f.rule : '', device_except: f.anyOf ? f.except : [],
      devices_match: f.moves === 'kind' ? f.moveRule : '', devices_except: f.moves === 'kind' ? f.moveExcept : [] });
  }
  const ok = await saveQuick(f.id, body);
  if (ok) close();
}

const rulesKnown = (st) => !st.devices.length || st.devices.some((d) => d.traits);
const formMouse = (st, f) => (f.anyOf ? f.rule === 'type:mouse' : isMouse(st, f.device));
// The device its buttons are set on: the one, or whichever of its kind is chosen or awake.
function sampleOf(st, f) {
  if (!f.anyOf) return st.devices.find((d) => d.address === f.device);
  const all = holdsFor(st, f.rule, f.except);
  return all.find((d) => d.address === f.sample && d.connected) || all.find((d) => d.connected) || all[0];
}

// The buttons stay when another device is chosen, as long as it can have them: a controller's are no keyboard's.
// `f.setOn`: what they were set on, where they're right whatever it is.
const buttonsOf = (f) => (f.anyOf ? 'rule:' + f.rule : f.device);
function strange(st, f) {
  const d = f.buttons.length && buttonsOf(f) !== f.setOn ? sampleOf(st, f) : null;
  if (!d) return null;
  // Only what is sure: many remotes, and keyboards with a touchpad, have some of each.
  const not = { controller: /^(key|media|button):/, keyboard: /^(pad|swipe):/, mouse: /^(pad|swipe|key):/ }[d.kind];
  const wrong = !!not && f.buttons.some((b) => not.test(b));
  return wrong ? devLabel(d) + ' doesn’t have these buttons. Set them again.' : null;
}

function buttonsBox(st, f) {
  const l = store.ui.quickListen;
  const dev = sampleOf(st, f);
  const on = l && !!dev && l.address === dev.address;
  const awake = f.anyOf ? holdsFor(st, f.rule, f.except).filter((d) => d.connected) : [];
  const mouse = formMouse(st, f);
  const chips = (all) => inOrder(all).map((b) => h('span', { class: 'dbtn' }, buttonName(b, mouse)));
  const start = () => { f.error = null; listenQuick(dev.address, (pressed) => { f.buttons = pressed; f.setOn = buttonsOf(f); }); };
  const odd = on ? null : strange(st, f);
  return h('div', { class: 'colc' },
    h('p', { class: 'lbl' }, 'Buttons'),
    awake.length > 1 ? h('label', { class: 'sm' }, 'Set them on ', h('select', { class: 'fld', onchange: (e) => { stopQuick(); f.sample = e.target.value; emit(); } },
      awake.map((d) => h('option', { value: d.address, selected: d === dev }, devLabel(d))))) : null,
    h('div', { class: 'wrap gap8 qsbuttons', role: 'status' },
      on && !l.error
        ? [h('span', { class: 'spin', 'aria-hidden': 'true' }), l.held.length ? chips(l.held) : h('span', { class: 'sm' }, 'Press them together on ' + devLabel(dev) + ' now, then let go…')]
        : f.buttons.length ? chips(f.buttons) : h('span', { class: 'sm muted' }, 'None yet')),
    h('div', { class: 'wrap gap8' },
      on && !l.error
        ? h('button', { type: 'button', class: 'act', onclick: () => { stopQuick(); emit(); } }, 'Stop')
        : h('button', { type: 'button', class: 'act', disabled: !dev || !dev.connected || !isAdmin(), title: isAdmin() ? null : ONLY_ADMIN, onclick: start }, f.buttons.length ? 'Set again' : 'Set the buttons')),
    odd ? h('p', { class: 'sm warnv nomar', role: 'status' }, odd) : null,
    on && l.error ? h('p', { class: 'sm bad nomar', role: 'alert' }, l.error) : null,
    h('p', { class: 'note' }, !dev ? (f.anyOf ? (f.rule ? 'None of these devices is here now.' : 'Choose the devices first.') : 'Choose the device first.')
      : !dev.connected ? 'Wake ' + devLabel(dev) + ' to set its buttons.'
        : !isAdmin() ? 'Only an admin can set the buttons: Blueteeth listens to the device for it.'
        : 'Up to 4 together. Blueteeth listens only until you let go, and keeps nothing but these.'));
}

function form(st, f) {
  if (f.setOn === undefined) f.setOn = f.buttons.length ? buttonsOf(f) : null;
  const devs = visibleDevices(st);
  const pcs = members(st).filter((m) => m.state !== 'removed');
  const saving = store.saved.quick?.state === 'saving';
  const kind = (d) => (d.kind === 'mouse' || d.kind === 'keyboard' ? d.kind : isPlayer(d) ? 'controller' : 'device');
  const pickDevice = (address) => {
    stopQuick();
    f.device = address;
    if (address && !f.devices.length) f.devices = [address];
    emit();
  };
  const check = (label, checked, onchange, extra) => h('label', { class: 'check' }, h('input', { type: 'checkbox', checked, onchange }), h('span', { class: 'wrapany' }, label), extra);
  // Which devices of a kind, and which of them not.
  const ruleBox = (id, label, rule, except, pick, out) => {
    const all = members4(st, rule);
    const gone = except.filter((a) => !all.some((d) => d.address === a || d.pair_with === a));
    return [
      h('label', { for: id, class: 'sr' }, label),
      h('select', { id, class: 'fld', onchange: (e) => { stopQuick(); pick(e.target.value); emit(); } },
        h('option', { value: '', selected: !rule }, 'Choose which devices'),
        ruleChoices(st, rule).map(([name, list]) => h('optgroup', { label: name }, list.map(([v, text]) => h('option', { value: v, selected: v === rule }, text))))),
      rule ? h('p', { class: 'note' }, all.length ? 'Untick the ones to leave out. Devices you pair later are included.' : 'None here now. Devices you pair later are included.') : null,
      all.map((d) => check(devLabel(d), !leftOut(d, except), () => { stopQuick(); out(leftOut(d, except) ? except.filter((a) => a !== d.address && a !== d.pair_with) : except.concat(d.address)); emit(); }, h('span', { class: 'sm muted' }, kind(d)))),
      gone.map((a) => check(nameOf(st, a), false, () => { out(except.filter((x) => x !== a)); emit(); })),
    ];
  };
  // A saved address can be either half of a Joy-Con pair.
  const is = (d, a) => d.address === a || (!!d.pair_with && d.pair_with === a);
  const idle = idleServers(st);
  const isIdle = (m) => idle.includes(m.this ? 'this' : m.id);
  const rules = rulesKnown(st);
  const setAny = (v) => {
    stopQuick();
    f.anyOf = v;
    if (v && f.moves === 'list' && f.devices.length < 2) f.moves = 'pressed';
    if (!v && f.moves === 'pressed') { f.moves = 'list'; f.devices = f.device ? [f.device] : []; }
    emit();
  };
  const keys = f.does === 'keys';
  return h('form', { class: 'qsform', 'data-key': 'quick-' + (f.id || 'new'), 'aria-label': (f.id ? 'Change ' : 'New ') + (keys ? 'one-place key' : 'quick switch'), onsubmit: (e) => { e.preventDefault(); if (keys) saveKeys(st, f); else save(st, f); } },
    h('h3', { class: 'h3', 'data-focus': '' }, f.id ? 'Change ' + f.name : keys ? 'New one-place key' : 'New quick switch'),
    h('div', { class: 'cols' },
      h('fieldset', { class: 'colc qsset' }, h('legend', { class: 'lbl' }, 'Pressed on'),
        rules ? group({ label: 'Pressed on', value: f.anyOf, options: [[false, 'One device'], [true, 'Any of a kind']], onPick: setAny }) : null,
        f.anyOf ? ruleBox('qs-rule', 'Devices of a kind', f.rule, f.except, (v) => { f.rule = v; f.except = []; }, (v) => { f.except = v; }) : null,
        f.anyOf ? null : h('label', { for: 'qs-dev', class: 'sr' }, 'Device'),
        f.anyOf ? null : h('select', { id: 'qs-dev', class: 'fld', onchange: (e) => pickDevice(e.target.value) },
          h('option', { value: '', selected: !f.device }, 'Choose a device'),
          devs.map((d) => h('option', { value: is(d, f.device) ? f.device : d.address, selected: is(d, f.device) }, devLabel(d) + (d.connected ? '' : ' (asleep)'))),
          f.device && !devs.some((d) => is(d, f.device)) ? h('option', { value: f.device, selected: true }, nameOf(st, f.device)) : null),
        h('p', { class: 'note' }, 'A controller, keyboard or mouse. Sticks, movement and the wheel don’t count. On a PlayStation controller’s touchpad, a two-finger swipe does.')),
      buttonsBox(st, f)),
    h('div', null,
      h('p', { class: 'lbl' }, 'Hold'),
      group({ label: 'Hold', value: f.hold_ms, options: HOLDS.concat(HOLDS.some(([v]) => v === f.hold_ms) ? [] : [[f.hold_ms, f.hold_ms / 1000 + ' s']]), onPick: (v) => { f.hold_ms = v; emit(); } }),
      !keys && f.hold_ms === 0 && ordinary(f.buttons)
        ? notice(combo(f.buttons, formMouse(st, f)) + ' on its own moves the devices every time you press it, in games and typing too. Add a second button, or a hold.', 'warn') : null,
      keys ? null : h('p', { class: 'note' }, 'The buttons still reach the PC: pick ones that do nothing there.')),
    keys ? sentFields(st, f, check) : h('div', { class: 'cols' },
      h('fieldset', { class: 'colc qsset' }, h('legend', { class: 'lbl' }, 'Move these'),
        rules ? group({ label: 'Move these', value: f.moves, onPick: (v) => { f.moves = v; emit(); },
          options: (f.anyOf ? [['pressed', 'The one pressed on']] : []).concat([['list', 'Chosen devices'], ['kind', 'All of a kind']]) }) : null,
        f.moves === 'pressed' ? h('p', { class: 'note' }, 'Each device moves only itself.') : null,
        f.moves === 'kind' ? ruleBox('qs-mrule', 'Devices of a kind to move', f.moveRule, f.moveExcept, (v) => { f.moveRule = v; f.moveExcept = []; }, (v) => { f.moveExcept = v; }) : null,
        f.moves !== 'list' ? null : [devs.map((d) => check(devLabel(d), f.devices.some((a) => is(d, a)), () => { f.devices = f.devices.some((a) => is(d, a)) ? f.devices.filter((a) => !is(d, a)) : f.devices.concat(d.address); emit(); }, h('span', { class: 'sm muted' }, kind(d)))),
          f.devices.filter((a) => !devs.some((d) => is(d, a))).map((a) => check(nameOf(st, a), true, () => { f.devices = toggled(f.devices, a); emit(); }))]),
      h('fieldset', { class: 'colc qsset' }, h('legend', { class: 'lbl' }, 'To the next of'),
        group({ label: 'To the next of', value: f.to, options: [['all', 'Every PC'], ['room', 'PCs in a room'], ['list', 'These, in order']], onPick: (v) => { f.to = v; if (v === 'list' && !f.computers.length) f.computers = pcs.filter((m) => !isIdle(m)).map((m) => m.id); emit(); } }),
        f.to === 'room' ? [choose({ id: 'qs-room', label: 'Which room', value: f.room, onPick: (v) => { f.room = v; emit(); },
          options: [['here', 'The room the device is in']].concat(roomChoices(st), f.room !== 'here' && !roomOf(st, f.room) ? [[f.room, 'A room that was removed']] : []) }),
        h('p', { class: 'note' }, f.room === 'here' ? 'The room of the node it’s connected through.' : !roomOf(st, f.room) ? null : roomPcs(st, f.room).length ? 'Now: ' + roomPcs(st, f.room).map((m) => m.name).join(', ') + '.' : 'No PC is in that room or around it yet. Put one there on Home.')] : null,
        f.to === 'list' ? pcs.filter((m) => !isIdle(m)).concat(places(st)).map((m) => m.id).concat(f.computers.filter((id) => !isPc(st, id) || pcs.some((m) => m.id === id && isIdle(m)))).map((id) => check(pcName(st, id), f.computers.includes(id), () => { f.computers = toggled(f.computers, id); emit(); },
          f.computers.includes(id) ? h('span', { class: 'sm muted' }, String(f.computers.indexOf(id) + 1)) : null)) : null,
        h('p', { class: 'note' }, 'PCs that are offline' + (idle.length ? ' or play no devices' : '') + ' are skipped, and after the last comes the first again.' + (f.to === 'list' ? ' The order is the one you tick them in.' : places(st).length ? ' For a console or a TV box, choose “These, in order”.' : '')))),
    h('div', null,
      h('label', { for: 'qs-name', class: 'lbl block' }, 'Name'),
      h('input', { id: 'qs-name', class: 'fld', value: f.name, maxlength: 64, autocomplete: 'off', placeholder: keys ? 'Such as Mute the living room' : f.buttons.length ? combo(f.buttons, formMouse(st, f)) : 'Such as Desk to sofa', oninput: (e) => { f.name = e.target.value; } })),
    f.error ? h('p', { class: 'sm bad nomar', role: 'alert' }, f.error) : saveFailed(store, 'quick'),
    h('div', { class: 'wrap gap8' },
      h('button', { type: 'submit', class: 'pri', disabled: saving }, saving ? 'Saving…' : 'Save'),
      h('button', { type: 'button', class: 'act', onclick: close }, 'Cancel')));
}

// ---------- the list ----------
function card(st, q) {
  const asking = store.ui.confirmQuick === q.id;
  const run = store.saved['quick:' + q.id];
  const mouse = mouseLike(st, q);
  const hold = q.hold_ms ? ', held ' + (q.hold_ms === 500 ? '½ s' : q.hold_ms / 1000 + ' s') : '';
  const whole = q.buttons.length && (q.device_match || (q.device && (q.devices.length || q.devices_match)));
  const byItself = q.device_match && !q.devices.length && !q.devices_match;
  return h('li', { class: 'qscard', 'data-key': q.id },
    h('div', { class: 'grow' },
      h('p', { class: 'strong nomar wrapany' }, q.name || 'Unnamed'),
      whole
        ? [h('p', { class: 'sm nomar' }, h('b', null, combo(q.buttons, mouse)), hold + ', on ', onDevice(st, q)),
          h('p', { class: 'sm muted nomar' }, 'Moves ' + movesText(st, q) + ' to ' + toText(st, q) + '.')]
        : h('p', { class: 'sm bad nomar' }, 'Not complete, so it does nothing. Change it or remove it.'),
      run?.state === 'saved' ? h('p', { class: 'sm nomar' + spent(run.at), role: 'status' }, 'Moving to ' + run.to + '.') : null,
      run?.state === 'error' ? errorLine('Couldn’t switch', run.msg, 'Check that the devices are awake and that PC is connected.') : null),
    asking
      ? confirmBox({ id: 'rmquick-' + q.id, title: 'Remove ' + q.name + '?', why: 'The devices stay where they are.', yes: 'Remove',
        onYes: () => { store.ui.confirmQuick = null; removeQuick(q.id); }, onNo: () => { store.ui.confirmQuick = null; emit(); } })
      : h('div', { class: 'wrap gap8' },
        byItself ? null : h('button', { type: 'button', class: 'act', 'data-limited': '', disabled: !whole || run?.state === 'saving', 'aria-label': 'Switch now: ' + q.name, onclick: () => runQuick(q.id) }, 'Switch now'),
        h('button', { type: 'button', class: 'act', 'aria-label': 'Change ' + q.name, onclick: () => edit(q) }, 'Change'),
        h('button', { type: 'button', class: 'act danger', 'aria-label': 'Remove ' + q.name, onclick: () => { store.ui.confirmQuick = q.id; emit(); } }, 'Remove…')));
}

// ---------- the pop-up (docs/quick-switching.md) ----------
// A small list of the PCs, with the one just chosen lit, drawn by each PC's tray icon over whatever is there.
const SHOW_ON = [['all', 'Every PC that plays devices'], ['ends', 'The PC they leave and the one they go to'], ['from', 'Only the PC they leave'], ['to', 'Only the PC they go to'], ['list', 'Only the PCs I choose'], ['off', 'No PC (off)']];
const CORNERS = [['top', 'Top, in the middle'], ['bottom', 'Bottom, in the middle'], ['top_left', 'Top left'], ['top_right', 'Top right'], ['bottom_left', 'Bottom left'], ['bottom_right', 'Bottom right']];
export function popupPicture(pcs, now, what) {
  return h('div', { class: 'swpop', role: 'img', 'aria-label': 'The pop-up: ' + what + ' goes to ' + (pcs[now]?.name || '') },
    h('p', { class: 'sm muted nomar' }, what), h('ul', { class: 'plain' }, pcs.map((m, i) => h('li', { class: i === now ? 'on' : null }, h('span', { class: 'swdot', 'aria-hidden': 'true' }), m.name))));
}
function popupPanel(st) {
  const set = store.settings?.quick_popup;
  if (!set) return null;
  const p = (o) => patchSettings({ quick_popup: o }, 'popup');
  const pcs = members(st).filter((m) => m.plays_devices !== false);
  const play = store.ui.popPreview || 0;
  const disabled = !isAdmin();
  return h('details', { class: 'keptbox', 'data-view': '' },
    h('summary', { class: 'strong500' }, 'Pop-up when you switch: ' + (SHOW_ON.find(([v]) => v === set.show_on)?.[1] || set.show_on).replace(/^./, (c) => c.toLowerCase()), ' ', savedBadge(store, 'popup')),
    h('div', { class: 'cols' },
      h('div', { class: 'colc stackg' },
        h('p', { class: 'nomar' }, 'When you switch, a small list shows your PCs, with the one the devices go to lit. Press the buttons again to go on to the next.'),
        disabled ? h('p', { class: 'note nomar' }, ONLY_ADMIN + '.') : null,
        h('div', null, h('label', { for: 'pop-on', class: 'lbl block' }, 'Show it on'), choose({ id: 'pop-on', label: 'Show the pop-up on', value: set.show_on, options: SHOW_ON, disabled, onPick: (v) => p(v === 'list' && !set.computers.length ? { show_on: v, computers: pcs.map((m) => m.id) } : { show_on: v }) })),
        set.show_on === 'list' ? h('fieldset', { class: 'qsset' }, h('legend', { class: 'sr' }, 'PCs that show it'), pcs.map((m) => h('label', { class: 'check' },
          h('input', { type: 'checkbox', disabled, checked: set.computers.includes(m.id), onchange: () => p({ computers: toggled(set.computers, m.id) }) }), h('span', null, pcName(st, m.id))))) : null,
        set.show_on !== 'off' ? h('div', null, h('label', { for: 'pop-at', class: 'lbl block' }, 'Where on the screen'), choose({ id: 'pop-at', label: 'Where on the screen', value: set.corner, options: CORNERS, disabled, onPick: (v) => p({ corner: v }) })) : null,
        h('p', { class: 'note' }, 'It never takes the keyboard, mouse or controller from a game: you can’t click it, and it goes away after 2 seconds. A game in exclusive full screen simply hides it.')),
      set.show_on !== 'off' && pcs.length > 1 ? h('div', { class: 'colc popcol' }, popupPicture(pcs, play % pcs.length, st.quick_switches?.[0]?.name || 'Desk set'),
        h('button', { type: 'button', class: 'act', 'data-view': '', onclick: () => { store.ui.popPreview = play + 1; emit(); } }, 'Press again')) : null));
}

// One section: what it's for, what there is, and its form or the button to add one.
function part({ id, title, why, none, cards, f, st, add, most, extra, end }) {
  return h('section', { class: 'panel stackg', id: 'sec-' + id, 'aria-labelledby': id + '-h' },
    h('div', null,
      h('div', { class: 'between' }, h('h2', { id: id + '-h', class: 'h2' }, title), f && store.saved.quick?.state !== 'error' ? savedBadge(store, 'quick') : null),
      h('p', { class: 'muted nomar' }, why)), extra,
    cards.length ? h('ul', { class: 'qslist' }, cards) : f ? null : h('p', { class: 'sm muted nomar' }, none),
    f ? form(st, f) : store.ui.quick ? null : h('div', null, add, cards.length >= most ? h('p', { class: 'note' }, 'There can be ' + most + '. Remove one first.') : null),
    end);
}

export function switchesPart(st) {
  const all = list(st), f = store.ui.quick;
  const alone = members(st).length < 2;
  return part({ id: 'switches', title: 'Quick switches', why: 'Press buttons on a controller, keyboard or mouse to move it, or a group of devices, to your next PC, TV or console. The same buttons can work on every device of a kind. Press again to go on to the one after.',
    none: 'No quick switches yet.', cards: all.map((q) => card(st, q)), f: f?.does === 'move' ? f : null, st, most: MAX,
    add: h('button', { type: 'button', class: 'pri', disabled: all.length >= MAX, onclick: () => edit(null) }, 'Add a quick switch'),
    extra: alone ? notice(['To move devices, you need a second PC running Blueteeth. Add one under ', linkTo('#/network', 'Network → Servers', 'Controls'), '.'], 'info') : null,
    end: alone ? null : popupPanel(st) });
}

export function keysPart(st) {
  if (!st.sent_keys) return null; // an older service
  const keys = sent(st), f = store.ui.quick;
  return part({ id: 'keys', title: 'One-place keys', why: 'Press buttons to mute one PC, pause the TV box or turn one PC’s volume, wherever the controller or keyboard plays. Nothing moves.',
    none: 'No one-place keys yet.', cards: keys.map((q) => sentCard(st, q)), f: f?.does === 'keys' ? f : null, st, most: MAX_KEYS,
    add: h('button', { type: 'button', class: 'pri', disabled: !mayKeys(st) || keys.length >= MAX_KEYS, title: mayKeys(st) ? null : ONLY_ADMIN, onclick: () => edit(null, 'keys') }, 'Add a one-place key'),
    end: h('p', { class: 'note' }, 'Only an admin can add or change these: keys on another PC could type commands there.') });
}

// ---------- on a device's page ----------
const isOn = (st, q, d) => (q.device_match ? inRule(d, q.device_match) && !leftOut(d, q.device_except || []) : q.device === d.address || (!!d.pair_with && q.device === d.pair_with));
// The quick switches, or the one-place keys, of the device: what there is, with the way to change it and to add one.
export function onThis(st, d, kind) {
  const keys = kind === 'keys';
  if (keys && !st.sent_keys) return null;
  const mine = (keys ? sent(st) : list(st)).filter((q) => isOn(st, q, d));
  const may = keys ? mayKeys(st) : !looksOnly() && !isLimited();
  const open = (text, label, before) => linkTo('#/controls/' + (keys ? 'keys' : 'switches'), text, devLabel(d), { cls: 'act', before, 'aria-label': label });
  const held = (q) => (q.hold_ms ? ', held ' + (q.hold_ms === 500 ? '½ s' : q.hold_ms / 1000 + ' s') : '');
  return h('div', { class: 'bpart' }, h('h4', { class: 'lbl' }, keys ? 'Press a key on one PC or TV (one-place keys)' : 'Move it to another PC (quick switches)'),
    mine.length ? h('ul', { class: 'qslist' }, mine.map((q) => h('li', { class: 'qscard', 'data-key': q.id },
      h('div', { class: 'grow' }, h('p', { class: 'nomar' }, h('b', null, combo(q.buttons, mouseLike(st, q))), held(q), h('span', { class: 'muted' }, ' · ' + (q.name || 'Unnamed'))),
        h('p', { class: 'sm muted nomar' }, keys ? 'Presses ' + pressText(q) + ' on ' + pcName(st, q.place) + '.' : 'Moves ' + movesText(st, q) + ' to ' + toText(st, q) + '.'),
        q.device_match ? h('p', { class: 'sm nomar shared' }, 'Shared: works on ' + pressedOn(st, q)) : null),
      may ? open('Change', 'Change ' + q.name, () => (keys ? editSent(q, true) : edit(q, 'move', { back: true }))) : null)))
      : h('p', { class: 'sm muted nomar' }, 'None on this device yet.'),
    may ? h('div', null, open(keys ? 'Add a one-place key' : 'Add a quick switch', null, () => edit(null, keys ? 'keys' : 'move', { back: true, on: d.address }))) : null);
}
