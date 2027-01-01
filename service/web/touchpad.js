// What a PlayStation controller's touchpad does while it isn't presented as itself (docs/touchpad.md): the choices in
// Settings → Controllers, and a device's own.
import { store } from './api.js';
import { h, choose, row, slider } from './dom.js';
import { buttonLabel, BUTTON_IDS } from './pages/buttons.js';

const USES = [['mouse', 'Mouse'], ['stick', 'Right stick'], ['corners', 'A button in each corner'], ['swipes', 'Swipes press buttons'], ['button', 'One button (View, −)'], ['off', 'Nothing']];
const onConsole = USES.filter(([v]) => v !== 'mouse');
const useName = (v) => (USES.find(([u]) => u === v) || [v, v])[1];
const CORNERS = [['top_left', 'top left'], ['top_right', 'top right'], ['bottom_left', 'bottom left'], ['bottom_right', 'bottom right']];
const WAYS = [['up', 'up'], ['down', 'down'], ['left', 'left'], ['right', 'right']];

const targets = () => [...BUTTON_IDS.map((b) => [b, buttonLabel(b)]), ['Share', 'Capture'], ['none', 'Nothing']];
const picks = (title, names, chosen, save) => h('div', { class: 'tpads' }, names.map(([key, name]) =>
  h('label', { class: 'tpad' }, h('span', { class: 'sm muted' }, name[0].toUpperCase() + name.slice(1)),
    choose({ label: title + ', ' + name, value: chosen[key] || 'none', options: targets(), onPick: (v) => save({ [key]: v }) }))));

// The rows in Settings. `save` patches controllers.touchpad.
export function touchpadRows(t, save) {
  if (!t) return []; // an older service
  const own = (store.state?.devices || []).flatMap((d) => [d.settings?.touchpad, d.settings?.touchpad_console]);
  const used = (v) => t.computer === v || t.console === v || own.includes(v);
  // From before each use had its own (0.9.8-dev.52, on another server): nothing to show.
  const felt = (key, label, hint) => (t.sensitivity ? row({ label, forId: 's-tp-' + key, hint,
    control: slider({ id: 's-tp-' + key, label, min: 5, max: 100, step: 5, value: t.sensitivity[key], fmt: (v) => v + ' %', onCommit: (v) => save({ sensitivity: { [key]: v } }) }) }) : null);
  return [
    row({ label: 'Touchpad on a computer', control: choose({ label: 'Touchpad on a computer', value: t.computer, options: USES, onPick: (v) => save({ computer: v }) }), hint: 'For PlayStation controllers shown as Xbox 360, on a PC or a node set up as a PC’s controllers. As themselves, games get the touchpad as it is. Mouse: slide to move, tap or press to click, two fingers to right-click and scroll. Some games switch between mouse and controller hints as you use both. As a mouse on a node it needs node firmware 0.23.0; before that it’s the right stick.' }),
    row({ label: 'Touchpad on a console', control: choose({ label: 'Touchpad on a console', value: t.console, options: onConsole, onPick: (v) => save({ console: v }) }), hint: 'For a Switch and other consoles. Right stick: slide to move the camera; it stops when your finger does. Pressing the touchpad is − (View), except with buttons in the corners.' }),
    used('mouse') ? felt('mouse', 'Mouse sensitivity', 'How far the pointer goes for the same slide.') : null,
    used('stick') ? felt('stick', 'Right stick sensitivity', 'How fast the camera turns for the same slide.') : null,
    t.glide !== undefined && (used('mouse') || used('stick')) ? row({ label: 'Glide at edge', forId: 's-tp-glide', control: slider({ id: 's-tp-glide', label: 'Glide at edge', min: 0, max: 40, step: 5, value: t.glide, fmt: (v) => (v ? v + ' %' : 'Off'), onCommit: (v) => save({ glide: v }) }), hint: 'Slide to the edge and hold: the pointer or the right stick keeps going that way until you lift or slide back. The percentage is how much of the touchpad counts as the edge, on each side.' }) : null,
    used('corners') ? row({ label: 'Touchpad corners', control: picks('Touchpad corner', CORNERS, t.corners, (o) => save({ corners: o })), hint: 'What pressing the touchpad there does. For just left and right, give both corners of a side the same. Capture works on consoles only.' }) : null,
    used('swipes') ? row({ label: 'Touchpad swipes', control: picks('Swipe', WAYS, t.swipes, (o) => save({ swipes: o })), hint: 'Each swipe with one finger presses the button once.' }) : null,
    used('swipes') ? felt('swipes', 'Swipe sensitivity', 'Higher: a shorter swipe counts. Two-finger swipes stay as they are.') : null,
    row({ label: 'Two-finger swipe', control: h('a', { class: 'link', href: '#/controls/switches' }, 'Quick switches'), hint: 'Swipe with two fingers to move a controller to another PC or console. Add a quick switch and swipe when it asks for buttons. Works whatever the touchpad does, except up and down on a mouse, which scroll.' }),
  ];
}

// A device's own, on its page: every row of the above. `save` patches the device; null or '' follows Settings again.
const steps = (from, to) => Array.from({ length: (to - from) / 5 + 1 }, (_, i) => from + 5 * i);
export function touchpadTune(set, save, ctl) {
  const t = ctl.touchpad;
  if (!t) return null;
  const own = set.touchpad_own || {}, used = (v) => (set.touchpad || t.computer) === v || (set.touchpad_console || t.console) === v;
  const line = (label, mine, usual, options, onPick) => h('div', { class: 'trow' }, h('span', null, label),
    h('select', { class: 'fld tsel', 'aria-label': label, onchange: (e) => onPick(e.target.value) },
      h('option', { value: '', selected: mine == null }, 'Default (' + usual + ')'),
      options.map(([v, name]) => h('option', { value: String(v), selected: mine === v }, name))));
  const use = (key, label, usual, options) => line(label, set[key], useName(usual), options, (v) => save({ [key]: v || null }));
  const mine = (o) => save({ touchpad_own: o });
  const number = (v) => (v === '' ? null : Number(v));
  const pct = (v) => v + ' %', edge = (v) => (v ? v + ' %' : 'Off');
  const felt = (key, label) => (used(key) && t.sensitivity
    ? line(label, own.sensitivity?.[key], pct(t.sensitivity[key]), steps(5, 100).map((v) => [v, pct(v)]), (v) => mine({ sensitivity: { [key]: number(v) } })) : null);
  const target = (v) => (targets().find(([b]) => b === v) || [v, v])[1];
  const buttons = (key, names, title) => (used(key)
    ? names.map(([k, name]) => line(title + ' ' + name, own[key]?.[k], target(t[key][k] || 'none'), targets(), (v) => mine({ [key]: { [k]: v } }))) : null);
  return [
    use('touchpad', 'Touchpad on a computer', t.computer, USES),
    use('touchpad_console', 'Touchpad on a console', t.console, onConsole),
    felt('mouse', 'Mouse sensitivity'), felt('stick', 'Right stick sensitivity'),
    t.glide !== undefined && (used('mouse') || used('stick')) ? line('Glide at edge', own.glide, edge(t.glide), steps(0, 40).map((v) => [v, edge(v)]), (v) => mine({ glide: number(v) })) : null,
    buttons('corners', CORNERS, 'Corner'), buttons('swipes', WAYS, 'Swipe'), felt('swipes', 'Swipe sensitivity'),
    set.presentation === 'native' ? h('p', { class: 'note' }, 'On a computer it’s shown as itself now, so games get the touchpad as it is. The choice for a computer counts when it’s shown as Xbox 360.') : null,
  ];
}
