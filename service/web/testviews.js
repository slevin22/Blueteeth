// The Test page's pictures: one per kind of controller, a keyboard, a mouse, and movement (gyro). Each is drawn once;
// `paint…` then lights what's pressed. Buttons are numbered as the browser's standard gamepad has them.
import { h, s } from './dom.js';

// ---------- which controller it is ----------
// From what Blueteeth knows of a device, or a browser gamepad's name. null: not recognized.
export function familyOf(d, id) {
  const name = ((d ? d.name + ' ' + (d.family || '') : id) || '').toLowerCase();
  if (/joy-con/.test(name)) return d && (!d.pair_with || d.settings?.joycon === 'single') ? (/\(l\)/.test((d.name || '').toLowerCase()) ? 'joyl' : 'joyr') : 'joycon';
  const console = d?.traits?.console;
  if (console === 'playstation' || /dualsense|dualshock|054c/.test(name)) return /dualshock 3|sixaxis/.test(name) ? 'ds3' : 'playstation';
  if (console === 'switch' || /switch|057e/.test(name)) return 'switch';
  if (console === 'steam' || /steam|28de/.test(name)) return 'steam';
  if (console === 'wii' || /wii/.test(name)) return 'wiiu';
  if (console === 'xbox' || /xbox|xinput|045e/.test(name)) return 'xbox';
  return null;
}

const XBOX = { name: 'Xbox controller', labels: ['A', 'B', 'X', 'Y'], names: ['A', 'B', 'X', 'Y', 'LB', 'RB', 'LT', 'RT', 'View', 'Menu', 'LS', 'RS', 'D-pad up', 'D-pad down', 'D-pad left', 'D-pad right', 'Guide'] };
const SWITCH = { labels: ['B', 'A', 'Y', 'X'], names: ['B', 'A', 'Y', 'X', 'L', 'R', 'ZL', 'ZR', '−', '+', 'Left stick', 'Right stick', 'D-pad up', 'D-pad down', 'D-pad left', 'D-pad right', 'Home'] };
const FAMILY = {
  xbox: XBOX,
  playstation: { name: 'PlayStation controller', even: true, pad: true, labels: ['✕', '○', '□', '△'], names: ['Cross', 'Circle', 'Square', 'Triangle', 'L1', 'R1', 'L2', 'R2', 'Create', 'Options', 'L3', 'R3', 'D-pad up', 'D-pad down', 'D-pad left', 'D-pad right', 'PS'] },
  ds3: { name: 'DualShock 3', even: true, labels: ['✕', '○', '□', '△'], names: ['Cross', 'Circle', 'Square', 'Triangle', 'L1', 'R1', 'L2', 'R2', 'Select', 'Start', 'L3', 'R3', 'D-pad up', 'D-pad down', 'D-pad left', 'D-pad right', 'PS'] },
  switch: { ...SWITCH, name: 'Switch Pro Controller' },
  joycon: { ...SWITCH, name: 'Joy-Con pair', joy: true, names: SWITCH.names.map((n) => n.replace('D-pad ', '').replace(/^(up|down|left|right)$/, (x) => x[0].toUpperCase() + x.slice(1))) },
  joyl: { ...SWITCH, name: 'Joy-Con (L), sideways', side: true, labels: ['▼', '▶', '◀', '▲'], names: ['Bottom', 'Right', 'Left', 'Top', 'SL', 'SR', 'L', 'ZL', '−', '−', 'Stick', '', '', '', '', '', 'Capture'] },
  joyr: { ...SWITCH, name: 'Joy-Con (R), sideways', side: true, names: ['Bottom', 'Right', 'Left', 'Top', 'SL', 'SR', 'R', 'ZR', '+', '+', 'Stick', '', '', '', '', '', 'Home'] },
  steam: { ...XBOX, name: 'Steam Controller', pads2: true, names: XBOX.names.map((n) => (n === 'View' ? 'Back' : n === 'Menu' ? 'Start' : n === 'Guide' ? 'Steam' : n)) },
  wiiu: { ...SWITCH, name: 'Wii U Pro Controller', high: true },
  generic: { ...XBOX, name: 'Controller', names: ['Bottom', 'Right', 'Left', 'Top', 'Left bumper', 'Right bumper', 'Left trigger', 'Right trigger', 'Select', 'Start', 'Left stick', 'Right stick', 'D-pad up', 'D-pad down', 'D-pad left', 'D-pad right', 'Home'], labels: ['', '', '', ''] },
};
export const familyInfo = (family) => FAMILY[family] || FAMILY.generic;

// ---------- the controllers ----------
const circle = (x, y, r) => ({ el: s('circle', { cx: x, cy: y, r }), x, y });
const box = (x, y, w, hh, rx = 4) => ({ el: s('rect', { x, y, width: w, height: hh, rx }), x: x + w / 2, y: y + hh / 2 });
const button = (i, shape, label, title, size = 10) => s('g', { class: 'pd-b', 'data-b': i }, s('title', null, title), shape.el,
  label ? s('text', { x: shape.x, y: shape.y + size * 0.36, 'text-anchor': 'middle', 'font-size': size, 'font-weight': 700 }, label) : null);
const caption = (x, y, text) => s('text', { class: 'pd-cap', x, y, 'text-anchor': 'middle', 'font-size': 8 }, text);
const cross = (x, y, n, pad) => [
  pad ? s('path', { class: 'pd-shape', d: 'M' + (x - 7) + ' ' + (y - 22) + 'h14v15h15v14h-15v15h-14v-15h-15v-14h15z' }) : null,
  button(12, pad ? box(x - 6, y - 21, 12, 14, 3) : circle(x, y - 16, 8), pad ? null : '▲', n[12], 7), button(13, pad ? box(x - 6, y + 7, 12, 14, 3) : circle(x, y + 16, 8), pad ? null : '▼', n[13], 7),
  button(14, pad ? box(x - 21, y - 6, 14, 12, 3) : circle(x - 16, y, 8), pad ? null : '◀', n[14], 7), button(15, pad ? box(x + 7, y - 6, 14, 12, 3) : circle(x + 16, y, 8), pad ? null : '▶', n[15], 7)];
const face = (x, y, f) => [button(3, circle(x, y - 19, 9.5), f.labels[3], f.names[3]), button(0, circle(x, y + 19, 9.5), f.labels[0], f.names[0]), button(2, circle(x - 19, y, 9.5), f.labels[2], f.names[2]), button(1, circle(x + 19, y, 9.5), f.labels[1], f.names[1])];
// A stick moves in its well, and its rim lights when it's pressed in.
const stick = (key, i, x, y, title) => s('g', { class: 'pd-b pd-well', 'data-b': i }, s('title', null, title), s('circle', { cx: x, cy: y, r: 20 }),
  s('circle', { class: 'pd-knob', 'data-knob': key, 'data-x': x, 'data-y': y, cx: x, cy: y, r: 12 }));

function shoulders(f, x = 58, r = 216) {
  const n = f.names;
  return [button(6, box(x + 8, 4, 50, 16, 6), n[6].length < 4 ? n[6] : null, n[6], 9), button(7, box(r + 8, 4, 50, 16, 6), n[7].length < 4 ? n[7] : null, n[7], 9),
    button(4, box(x, 24, 66, 13, 6), n[4].length < 4 ? n[4] : null, n[4], 9), button(5, box(r, 24, 66, 13, 6), n[5].length < 4 ? n[5] : null, n[5], 9)];
}
const HANDLES = 'M70 40H270C305 40 330 80 322 140C316 180 300 195 280 190C255 185 245 160 225 154H115C95 160 85 185 60 190C40 195 24 180 18 140C10 80 35 40 70 40Z';

export function controller(family) {
  const f = familyInfo(family), n = f.names;
  let inside, view = '0 0 340 200';
  if (f.side) {
    view = '0 0 340 170';
    inside = [s('rect', { class: 'pd-body', x: 40, y: 44, width: 260, height: 96, rx: 46 }),
      button(4, box(72, 28, 70, 13, 6), 'SL', 'SL', 9), button(5, box(198, 28, 70, 13, 6), 'SR', 'SR', 9),
      stick('l', 10, 98, 92, n[10]), face(236, 92, f),
      button(8, circle(160, 72, 7), n[8], n[8], 10), button(16, circle(160, 110, 7), null, n[16]), caption(160, 130, n[16]),
      button(6, box(44, 148, 60, 14, 6), n[6], n[6], 9), button(7, box(236, 148, 60, 14, 6), n[7], n[7], 9)];
  } else if (f.joy) {
    inside = [shoulders(f, 60, 214),
      s('path', { class: 'pd-body', d: 'M128 40V192H102Q60 192 60 150V82Q60 40 102 40Z' }), s('path', { class: 'pd-body', d: 'M212 40V192H238Q280 192 280 150V82Q280 40 238 40Z' }),
      button(8, circle(116, 52, 6), '−', n[8], 10), button(9, circle(224, 52, 6), '+', n[9], 10),
      stick('l', 10, 94, 84, n[10]), cross(94, 138, n, false), face(246, 90, f), stick('r', 11, 246, 146, n[11]), button(16, circle(222, 176, 6), null, n[16]), caption(236, 188, '')];
  } else {
    const [lx, ly, cx, cy, fx, fy, rx, ry] = f.even ? [122, 126, 74, 84, 266, 84, 218, 126] : f.high ? [80, 74, 92, 132, 246, 132, 260, 74] : [80, 78, 122, 130, 260, 80, 216, 130];
    inside = [shoulders(f), s('path', { class: 'pd-body', d: HANDLES }),
      f.pad ? s('g', { class: 'pd-touch' }, s('title', null, 'Touchpad'), s('rect', { x: 122, y: 48, width: 96, height: 46, rx: 8, 'data-touchpad': '' }), s('circle', { 'data-touch': 0, r: 5, cx: -20, cy: -20 }), s('circle', { 'data-touch': 1, r: 5, cx: -20, cy: -20 })) : null,
      button(8, f.pad ? box(105, 50, 9, 18, 4) : circle(148, 78, 7), f.pad ? null : n[8].length < 2 ? n[8] : null, n[8]), button(9, f.pad ? box(226, 50, 9, 18, 4) : circle(192, 78, 7), f.pad ? null : n[9].length < 2 ? n[9] : null, n[9]),
      f.pad || n[8].length < 2 ? null : [caption(148, 96, n[8]), caption(192, 96, n[9])],
      button(16, circle(170, f.pad ? 112 : 56, f.pad ? 7 : 10), f.pad ? 'PS' : null, n[16], 6),
      stick('l', 10, lx, ly, n[10]), stick('r', 11, rx, ry, n[11]), cross(cx, cy, n, true), face(fx, fy, f)];
  }
  return s('svg', { class: 'pd-svg', viewBox: view, role: 'img', 'aria-label': f.name + ': buttons light up when pressed' }, inside);
}
export function paintKnobs(root, axes) {
  for (const [key, ax, ay] of [['l', 0, 1], ['r', 2, 3]]) {
    const k = root.querySelector('[data-knob="' + key + '"]');
    if (!k) continue;
    k.setAttribute('cx', (Number(k.getAttribute('data-x')) + (axes[ax] || 0) * 9).toFixed(1));
    k.setAttribute('cy', (Number(k.getAttribute('data-y')) + (axes[ay] || 0) * 9).toFixed(1));
  }
}
// Fingers on a touchpad: [{x, y}], each 0 to 1.
export function paintTouch(root, touches) {
  const pad = root.querySelector('[data-touchpad]');
  if (!pad) return;
  for (const dot of root.querySelectorAll('[data-touch]')) {
    const t = touches?.[Number(dot.getAttribute('data-touch'))];
    dot.setAttribute('cx', t ? (122 + t.x * 96).toFixed(1) : -20);
    dot.setAttribute('cy', t ? (48 + t.y * 46).toFixed(1) : -20);
  }
}

// ---------- movement ----------
const TURN = [['Tilt forward and back', 'pitch'], ['Turn left and right', 'yaw'], ['Roll left and right', 'roll']];
// A bar goes right for back and for right; the gyro counts back and left up.
const SHOWN = [1, -1, -1];
const FULL = 500; // degrees a second at a bar's end
// title: which half of a Joy-Con pair it is; without one, the whole controller.
export function motionView(title) {
  return h('div', { class: 'pd-motion', role: 'group', 'aria-label': title ? 'Movement, ' + title : 'Movement' },
    s('svg', { viewBox: '-70 -50 140 100', class: 'pd-tilt', role: 'img', 'aria-label': 'How it is held' },
      s('path', { class: 'pd-cross', d: 'M-66 0H66M0 -46V46' }), s('polygon', { 'data-slab': '', points: '-50,-26 50,-26 50,26 -50,26' }), s('line', { 'data-nose': '', x1: 0, y1: 0, x2: 0, y2: -26 })),
    h('div', { class: 'pd-turns' }, h('p', { class: 'lbl nomar' }, title ? 'Gyro, ' + title : 'Gyro'), TURN.map(([name], i) => h('div', { class: 'pd-turn' }, h('span', { class: 'sm' }, name),
      s('svg', { viewBox: '-50 0 100 8', width: '100%', height: 8, preserveAspectRatio: 'none', 'aria-hidden': 'true' }, s('rect', { class: 'pd-track', x: -50, y: 0, width: 100, height: 8 }), s('rect', { class: 'pd-fill', 'data-gyro': i, x: 0, y: 0, width: 0, height: 8 })),
      h('span', { class: 'mono sm', 'data-gyrov': i }, '0 °/s')))));
}
// m: { gyro: [pitch, yaw, roll] in degrees a second, accel: [right, up, back] in g }.
export function paintMotion(root, m) {
  if (!m) return;
  m.gyro.forEach((turning, i) => {
    const v = turning * SHOWN[i];
    const bar = root.querySelector('[data-gyro="' + i + '"]');
    if (!bar) return;
    const w = Math.min(50, Math.abs(v) / FULL * 50);
    bar.setAttribute('x', (v < 0 ? -w : 0).toFixed(1)); bar.setAttribute('width', w.toFixed(1));
    const t = root.querySelector('[data-gyrov="' + i + '"]'), text = (v < -0.5 ? '−' : '') + Math.abs(Math.round(v)) + ' °/s';
    if (t.textContent !== text) t.textContent = text;
  });
  const slab = root.querySelector('[data-slab]');
  if (!slab) return;
  const [x, y, z] = m.accel;
  // Which way is up, as the controller has it: with its front raised, up is towards its front (z below 0);
  // with its right side lowered, towards its left (x below 0). Both angles are above 0 then.
  const pitch = Math.atan2(-z, Math.hypot(x, y)), roll = Math.atan2(-x, y || 0.001);
  // Seen from behind and a little above; tilting shortens or lengthens the slab's depth.
  const depth = (px, py) => {
    const cx = px * Math.cos(roll), down = px * Math.sin(roll) + py * Math.sin(pitch + 0.6);
    return [cx * (1 + py / 260), down];
  };
  slab.setAttribute('points', [[-50, -26], [50, -26], [50, 26], [-50, 26]].map(([a, b]) => depth(a, b).map((v) => v.toFixed(1)).join(',')).join(' '));
  const nose = root.querySelector('[data-nose]'), [nx, ny] = depth(0, -26);
  nose.setAttribute('x2', nx.toFixed(1)); nose.setAttribute('y2', ny.toFixed(1));
}

// ---------- a keyboard ----------
// [usage, label, width in keys]; a number alone is a gap.
const KB = [
  [['29', 'Esc'], 1, ['3A', 'F1'], ['3B', 'F2'], ['3C', 'F3'], ['3D', 'F4'], 0.5, ['3E', 'F5'], ['3F', 'F6'], ['40', 'F7'], ['41', 'F8'], 0.5, ['42', 'F9'], ['43', 'F10'], ['44', 'F11'], ['45', 'F12'], 0.25, ['46', 'PrtSc'], ['47', 'ScrLk'], ['48', 'Pause']],
  [['35', '`'], ['1E', '1'], ['1F', '2'], ['20', '3'], ['21', '4'], ['22', '5'], ['23', '6'], ['24', '7'], ['25', '8'], ['26', '9'], ['27', '0'], ['2D', '-'], ['2E', '='], ['2A', 'Backspace', 2], 0.25, ['49', 'Ins'], ['4A', 'Home'], ['4B', 'PgUp'], 0.25, ['53', 'Num'], ['54', '/'], ['55', '*'], ['56', '−']],
  [['2B', 'Tab', 1.5], ['14', 'Q'], ['1A', 'W'], ['08', 'E'], ['15', 'R'], ['17', 'T'], ['1C', 'Y'], ['18', 'U'], ['0C', 'I'], ['12', 'O'], ['13', 'P'], ['2F', '['], ['30', ']'], ['31', '\\', 1.5], 0.25, ['4C', 'Del'], ['4D', 'End'], ['4E', 'PgDn'], 0.25, ['5F', '7'], ['60', '8'], ['61', '9'], ['57', '+']],
  [['39', 'Caps', 1.75], ['04', 'A'], ['16', 'S'], ['07', 'D'], ['09', 'F'], ['0A', 'G'], ['0B', 'H'], ['0D', 'J'], ['0E', 'K'], ['0F', 'L'], ['33', ';'], ['34', '\''], ['28', 'Enter', 2.25], 3.5, ['5C', '4'], ['5D', '5'], ['5E', '6']],
  [['E1', 'Shift', 2.25], ['1D', 'Z'], ['1B', 'X'], ['06', 'C'], ['19', 'V'], ['05', 'B'], ['11', 'N'], ['10', 'M'], ['36', ','], ['37', '.'], ['38', '/'], ['E5', 'Shift', 2.75], 1.25, ['52', '↑'], 1.25, ['59', '1'], ['5A', '2'], ['5B', '3'], ['58', 'Ent']],
  [['E0', 'Ctrl', 1.25], ['E3', 'Win', 1.25], ['E2', 'Alt', 1.25], ['2C', 'Space', 6.25], ['E6', 'Alt', 1.25], ['E7', 'Win', 1.25], ['65', 'Menu', 1.25], ['E4', 'Ctrl', 1.25], 0.25, ['50', '←'], ['51', '↓'], ['4F', '→'], 0.25, ['62', '0', 2], ['63', '.']],
];
export function keyboard() {
  const U = 30;
  return s('svg', { class: 'pd-kb', viewBox: '0 0 ' + 22.6 * U + ' ' + 6.5 * U, role: 'img', 'aria-label': 'Keyboard: keys light up while pressed, and stay marked once tried' },
    KB.map((line, r) => {
      let x = 0;
      const y = r * U + (r ? 10 : 0);
      return line.map((k) => {
        if (typeof k === 'number') { x += k; return null; }
        const [code, label, w = 1] = k;
        const at = x * U; x += w;
        return s('g', { class: 'pd-b pd-key', 'data-k': 'key:' + code }, s('rect', { x: at + 1, y: y + 1, width: w * U - 3, height: U - 3, rx: 4 }), s('text', { x: at + w * U / 2 - 0.5, y: y + 18, 'text-anchor': 'middle', 'font-size': label.length > 2 ? 8 : 11 }, label));
      });
    }));
}

// ---------- a mouse ----------
export function mouse() {
  const b = (n, shape, title) => s('g', { class: 'pd-b', 'data-k': 'button:' + n }, s('title', null, title), shape);
  return s('svg', { class: 'pd-mouse', viewBox: '0 0 160 200', role: 'img', 'aria-label': 'Mouse: buttons light up while pressed' },
    s('rect', { class: 'pd-body', x: 30, y: 6, width: 100, height: 188, rx: 50 }),
    b(1, s('path', { d: 'M76 8V80H32V56Q32 10 76 8Z' }), 'Left button'), b(2, s('path', { d: 'M84 8V80H128V56Q128 10 84 8Z' }), 'Right button'),
    b(3, s('rect', { x: 72, y: 28, width: 16, height: 34, rx: 8 }), 'Wheel button'), b(5, s('rect', { x: 22, y: 84, width: 12, height: 26, rx: 5 }), 'Forward button'), b(4, s('rect', { x: 22, y: 114, width: 12, height: 26, rx: 5 }), 'Back button'),
    s('text', { class: 'pd-cap', 'data-wheel': '', x: 80, y: 104, 'text-anchor': 'middle', 'font-size': 14 }, ''),
    s('line', { class: 'pd-move', 'data-move': '', x1: 80, y1: 140, x2: 80, y2: 140 }), s('circle', { class: 'pd-dot', cx: 80, cy: 140, r: 4 }));
}
// held: ['key:04', 'button:1', …]; tried collects what was ever pressed. moved: {x, y, wheel} since the last reading.
export function paintHeld(root, held, tried, moved) {
  const known = new Set();
  for (const el of root.querySelectorAll('[data-k]')) {
    const k = el.getAttribute('data-k');
    known.add(k);
    el.classList.toggle('on', held.includes(k));
    el.classList.toggle('tried', tried.has(k));
  }
  const line = root.querySelector('[data-move]');
  if (line) {
    const len = Math.hypot(moved?.x || 0, moved?.y || 0), k = len ? Math.min(40, 6 + len) / len : 0;
    line.setAttribute('x2', (80 + (moved?.x || 0) * k).toFixed(1)); line.setAttribute('y2', (140 + (moved?.y || 0) * k).toFixed(1));
    const w = root.querySelector('[data-wheel]'), text = moved?.wheel > 0 ? '▲' : moved?.wheel < 0 ? '▼' : '';
    if (w.textContent !== text) w.textContent = text;
  }
  return known;
}
