// The picture on Home → Map and Nodes → Coverage: things, the lines between them, what moves along those, and moving and
// zooming it. What it shows is a scene (pages/map.js, pages/coverage.js):
//   id        another id starts again: nothing moved by hand, all of it in view
//   data      graphData() (paths.js)
//   layout    (data, tall, svg) => { at: {key: {x, y}}, boxes: [{x, y, w, h, name}] }
//   under     () => what is drawn below it all, as the rooms of a floor plan
//   plan      symbols keep their size on the screen, and names go where there's room
//   sel, pick(key), simple, move ('off', 'timer', 'real'), moves [{ from, to, later }], after, cls
//   drop(device key, place key), canDrop(…)   to drag a device somewhere
//   edit { down, move, up, placed }           while the floor plan is changed
import { h, s, morph, icon } from './dom.js';
import { deviceIcon, iconById, autoIcon, nodeLook } from './icons.js';
import { endIcon } from './ends.js';
import { HUB, hueOf } from './paths.js';

const calm = matchMedia('(prefers-reduced-motion: reduce)');
const small = () => innerWidth <= 860;
const NET = 'M4 13h16v6H4zM8 16h.01M12 13V9.5M8.8 7.2a4.6 4.6 0 0 1 6.4 0M6.2 4.4a8.4 8.4 0 0 1 11.6 0';
const PC = 'M3 5h18v11H3zM8 20h8M12 16v4';
const LANE = 5.5, SPEED = 120, FAST = 420, GAP = 130, RUNS = 5;

const G = { scene: null, key: '', id: '', at: {}, to: {}, from: null, boxes: [], hand: {}, view: { x: 0, y: 0, k: 1 }, moved: false, began: 0, raf: 0, shown: null, back: null, runs: new Map() };
const svgNow = () => document.getElementById('gsvg');
const pair = (a, b) => [a, b].sort().join('|');

// The picture's own place on the page; `cls` sizes it.
export function graphBox(scene, label, cls = '') {
  G.scene = scene;
  queueMicrotask(draw);
  return h('div', { class: 'gbox' + cls, id: 'mapbox', 'data-own': '', 'data-key': 'mapbox' },
    s('svg', { id: 'gsvg', 'aria-label': label, onwheel: wheel, onpointerdown: down, onpointerover: hover, onclick: click, onkeydown: keys }, s('g', { id: 'gview' })));
}

// ---------- where everything goes ----------
// A tree around the middle, then pushed apart until nothing covers anything. With `roomOf`, each room is a box that
// keeps what is in it.
export function arrange({ items, links }, tall, roomOf) {
  const P = {}, kids = {}, seen = new Set([HUB]), queue = [HUB], keys = items.map((i) => i.k);
  while (queue.length) {
    const a = queue.shift();
    kids[a] = [];
    for (const l of links) for (const [x, y] of [[l.a, l.b], [l.b, l.a]]) if (x === a && !seen.has(y) && !l.spare) { seen.add(y); kids[a].push(y); queue.push(y); }
  }
  const size = (k) => Math.max(1, kids[k].reduce((n, c) => n + size(c), 0));
  (function fan(k, from, to, r) {
    P[k] = { x: Math.cos((from + to) / 2) * r * (tall ? 1.05 : 1.5), y: Math.sin((from + to) / 2) * r * (tall ? 1.3 : 1) };
    let a = from;
    for (const c of kids[k]) { const b = a + ((to - from) * size(c)) / size(k); fan(c, a, b, r + 130); a = b; }
  })(HUB, -Math.PI * 0.95, Math.PI * 1.05, 0);
  let left = 0;
  for (const k of keys) P[k] ||= tall ? { x: -195 + 130 * (left % 4), y: 560 + 100 * Math.floor(left++ / 4) } : { x: -520 + 130 * left++, y: 430 };
  const boxes = {}, inBox = {};
  if (roomOf) {
    const by = new Map();
    for (const k of keys) if (k !== HUB) { const r = (inBox[k] = roomOf(k)); by.set(r, (by.get(r) || []).concat(k)); }
    roomBoxes([...by].sort((a, b) => b[1].length - a[1].length), tall, boxes);
    for (const [room, ks] of by) {
      const b = boxes[room], c = Math.ceil(Math.sqrt((ks.length * b.w) / b.h));
      ks.forEach((k, i) => { P[k] = { x: b.x + ((i % c) + 0.5) * (b.w / c), y: b.y + (Math.floor(i / c) + 0.5) * (b.h / Math.ceil(ks.length / c)) }; });
    }
    P[HUB] = { x: 0, y: 0 };
  }
  const real = links.filter((l) => !l.spare && P[l.a] && P[l.b]), turns = keys.length > 90 ? 250 : 600;
  for (let t = 0; t < turns; t++) {
    const cool = 1 - t / turns, F = {};
    for (const k of keys) F[k] = [0, 0];
    const push = (k, x, y) => { F[k][0] += x; F[k][1] += y; };
    for (const l of real) {
      const dx = P[l.b].x - P[l.a].x, dy = P[l.b].y - P[l.a].y, d = Math.hypot(dx, dy) || 1, f = ((d - (l.a === HUB || l.b === HUB ? 165 : 118)) / d) * (roomOf ? 0.03 : 0.07);
      push(l.a, dx * f, dy * f); push(l.b, -dx * f, -dy * f);
    }
    for (let i = 0; i < keys.length; i++) for (let j = i + 1; j < keys.length; j++) {
      const a = keys[i], b = keys[j], dx = P[b].x - P[a].x || 0.1, dy = P[b].y - P[a].y || 0.1, d2 = dx * dx + dy * dy, d = Math.sqrt(d2), f = Math.min(9, (roomOf ? 9000 : 22000) / d2);
      push(a, (-dx / d) * f, (-dy / d) * f); push(b, (dx / d) * f, (dy / d) * f);
      const ox = 122 - Math.abs(dx), oy = 96 - Math.abs(dy); // the room a symbol and its name take
      if (ox > 0 && oy > 0) {
        const m = ox / 122 < oy / 96 ? [Math.sign(dx) * ox * 0.25, 0] : [0, Math.sign(dy) * oy * 0.25];
        push(a, -m[0], -m[1]); push(b, m[0], m[1]);
      }
    }
    for (const k of keys) {
      if (k === HUB) continue;
      const p = P[k], b = roomOf && boxes[inBox[k]], go = 0.35 + 0.65 * cool;
      p.x += F[k][0] * go - (roomOf ? 0 : p.x * (tall ? 0.007 : 0.002));
      p.y += F[k][1] * go - (roomOf ? 0 : p.y * (tall ? 0.0025 : 0.006));
      if (b) { p.x = Math.max(b.x + 58, Math.min(b.x + b.w - 58, p.x)); p.y = Math.max(b.y + 62, Math.min(b.y + b.h - 58, p.y)); }
    }
  }
  return { at: P, boxes: Object.entries(boxes).map(([name, b]) => ({ name, ...b })) };
}
// The rooms' boxes round the network in the middle: the fullest on one side, or above it where there's more height.
function roomBoxes(list, tall, boxes) {
  if (!list.length) return;
  const [[first, most], ...rest] = list, big = rest.filter((r) => r[1].length > 2), few = rest.filter((r) => r[1].length <= 2);
  if (tall) {
    const W = 540, high = Math.max(300, (most.length * 21000) / W);
    boxes[first] = { x: -W / 2, y: -high - 80, w: W, h: high };
    let y = 105;
    for (const [r, ks] of big) { const hi = Math.max(230, (ks.length * 21000) / W); boxes[r] = { x: -W / 2, y, w: W, h: hi }; y += hi + 16; }
    few.forEach(([r], i) => { const alone = i % 2 === 0 && i === few.length - 1; boxes[r] = { x: -W / 2 + (i % 2) * (W / 2 + 8), y, w: alone ? W : W / 2 - 8, h: 160 }; if (i % 2 || alone) y += 176; });
    return;
  }
  const share = (r) => Math.max(1, Math.ceil(r[1].length / 3)), rows = big.reduce((n, r) => n + share(r), 0) + Math.ceil(few.length / 2);
  const H = Math.max(660, rows * 190), W = Math.max(420, (most.length * 23000) / H), unit = (H + 16) / (rows || 1);
  boxes[first] = { x: -W - 75, y: -H / 2, w: W, h: H };
  let y = -H / 2;
  for (const r of big) { const hi = unit * share(r) - 16; boxes[r[0]] = { x: 75, y, w: 440, h: hi }; y += hi + 16; }
  few.forEach(([r], i) => { const alone = i % 2 === 0 && i === few.length - 1; boxes[r] = { x: 75 + (i % 2) * 228, y, w: alone ? 440 : 212, h: unit - 16 }; if (i % 2 || alone) y += unit; });
}

// ---------- drawing ----------
// A long name on two lines.
function two(name) {
  if (name.length < 15 || !name.includes(' ')) return [name];
  const w = name.split(' ');
  let a = w.shift();
  while (w.length > 1 && (a + ' ' + w[0]).length <= name.length / 2 + 2) a += ' ' + w.shift();
  return [a, w.join(' ')];
}
const HEX = 'M-13-24h26l14 24-14 24h-26l-14-24z';
function shape(kind) {
  const is = (k) => kind.split(' ').includes(k);
  if (is('hub')) return [s('circle', { class: 'halo', r: 45 }), s('circle', { class: 'sh', r: 35 })];
  if (is('pc')) return [is('withnode') ? s('rect', { class: 'ring', x: -37, y: -35, width: 74, height: 70, rx: 21 }) : null, s('rect', { class: 'sh', x: -31, y: -29, width: 62, height: 58, rx: 16 }),
    is('withnode') ? s('path', { class: 'badge', transform: 'translate(-31 -29) scale(.5)', d: HEX }) : null];
  if (is('node')) return s('path', { class: 'sh', d: HEX });
  if (is('place')) return s('rect', { class: 'sh', x: -31, y: -23, width: 62, height: 46, rx: 10 });
  return s('circle', { class: 'sh', r: 22 });
}
function picture(it) {
  const size = 28, look = it.k[0] === 'n' ? nodeLook(it.of.serial) : null;
  let el = it.k === HUB ? icon(NET, size) : it.k[0] === 's' ? icon(PC, size) : look ? iconById(look.icon || 'node', size, look.color || null) : it.k[0] === 'p' ? endIcon(it.of, size) : deviceIcon(it.of, size);
  if (el.nodeName !== 'svg') el = iconById(autoIcon(it.of), size); // a pair with two icons of its own
  el.setAttribute('x', -size / 2);
  el.setAttribute('y', -size / 2);
  return el;
}
const below = (kind) => (/hub/.test(kind) ? 62 : /withnode/.test(kind) ? 52 : /pc/.test(kind) ? 47 : 41);
function thing(it) {
  const { scene } = G, y = below(it.kind) + (scene.plan ? 9 : 0), step = scene.plan ? 21 : 15, lines = two(it.name);
  const hue = it.k[0] === 'd' && !scene.simple ? { '--k': hueOf(it.of.address) } : null;
  return s('g', { class: 'gn ' + it.kind + ((scene.moves || []).some((m) => m.node === it.k) ? ' movedto' : ''), 'data-key': it.k, 'data-k': it.k, 'data-place': /^[sp]/.test(it.k) ? '' : null, role: 'button', tabindex: 0, id: 'g-' + it.k.replace(/\W/g, '_'),
    style: hue || {}, 'aria-label': it.name + ', ' + it.sub, 'aria-pressed': scene.sel === it.k },
  shape(it.kind), picture(it),
  s('text', { y }, lines.map((x, i) => s('tspan', { x: 0, dy: i ? step : 0 }, x)), s('tspan', { class: 'sub', x: 0, dy: step - 1 }, scene.plan && !/low/.test(it.kind) ? '' : it.sub)),
  scene.simple ? null : s('g', { class: 'step', transform: 'translate(25 -25)' }, s('circle', { r: 11 }), s('text', { y: 4.5 })));
}
// A line between two things; a network cable is a double one.
const stroke = (how, attrs) => (how === 'cable' ? [-1, 1] : [0]).map((side) => s('line', { ...attrs, class: attrs.class + ' ' + how, 'data-o': side * 1.9 }));

function draw() {
  const svg = svgNow(), { scene } = G;
  if (!svg || !scene || !svg.clientWidth) return;
  const { data } = scene, tall = svg.clientWidth < svg.clientHeight * 0.95;
  const key = [scene.id, tall, scene.rev || 0, data.items.map((i) => i.k).join(), data.links.map((l) => l.k + (l.spare ? '-' : '')).join()].join('|');
  if (key !== G.key) {
    const a = scene.layout(data, tall, svg), fresh = scene.id !== G.id;
    if (fresh) { G.hand = {}; G.moved = false; G.shown = null; G.back = null; }
    G.to = a.at; G.boxes = a.boxes;
    for (const [k, p] of Object.entries(G.hand)) if (G.to[k]) G.to[k] = p;
    G.from = Object.fromEntries(Object.keys(G.to).map((k) => [k, G.at[k] || G.to[k]]));
    G.began = calm.matches || !G.key || scene.still ? 0 : performance.now();
    G.key = key; G.id = scene.id;
    if (G.began) setTimeout(() => { if (G.key === key && svgNow()) place(); }, 650); // also where nothing is animated, as in a covered window
  }
  G.at = Object.fromEntries(Object.entries(G.at).filter(([k]) => G.to[k]));
  const moving = scene.move !== 'off' && !calm.matches && !(scene.moves || []).length, runs = scene.move === 'real' ? RUNS : 1;
  const neu = s('g', { id: 'gview' },
    s('defs', { 'data-key': 'defs' }, s('marker', { id: 'arr', viewBox: '0 0 10 10', refX: 8, refY: 5, markerWidth: 5, markerHeight: 5, orient: 'auto' }, s('path', { d: 'M0 0 10 5 0 10z' }))),
    s('g', { 'data-key': 'under' }, scene.under ? scene.under() : null),
    s('g', { class: 'grooms', 'data-key': 'rooms' }, scene.plan ? null : G.boxes.map((b) => [s('rect', { x: b.x, y: b.y, width: b.w, height: b.h, rx: 26 }), s('text', { x: b.x + 20, y: b.y + 25 }, b.name)])),
    s('g', { class: 'glinks', 'data-key': 'links' }, data.links.map((l) => stroke(l.how, { class: (l.weak ? 'weak ' : '') + (l.live ? 'used ' : l.ds.length ? 'used was ' : '') + (l.spare ? 'spare' : ''), 'data-l': l.k, 'data-d': l.ds.join(), 'stroke-width': l.how === 'cable' ? 1.4 : l.ds.length ? 2 + Math.min(4, l.ds.length - 1) * 0.9 : 1.5 }))),
    s('g', { class: 'glanes', 'data-key': 'lanes' }, scene.simple ? null : data.ways.map((w, n) => data.tracks[n].map(([, how], i) => (!i ? null
      : stroke(how, { class: w.last == null ? 'lane' : 'lane was', 'data-d': w.d.address, 'data-i': i, style: { stroke: hueOf(w.d.address) } }))))),
    s('g', { class: 'gflow', 'data-key': 'flow' }, !moving ? null : data.ways.filter((w) => w.last == null).map((w) => s('g', { 'data-d': w.d.address, 'data-key': w.d.address, style: { '--c': scene.simple ? 'var(--live)' : hueOf(w.d.address) } },
      Array.from({ length: runs }, () => s('g', { class: 'run' }, s('circle', { class: 'pulse' }), s('circle', { class: 'pulse' }), [30, 20, 10].map((n) => s('path', { class: 'tail', 'data-n': n })), s('circle', { class: 'tip' })))))),
    s('g', { class: 'gmoves', 'data-key': 'moves' }, (scene.moves || []).map((m) => s('line', { 'data-m': m.node, 'data-to': m.to, class: (m.later ? 'later' : '') + (scene.after ? ' new' : ''), 'marker-end': scene.after ? 'url(#arr)' : null }))),
    s('g', { 'data-key': 'things' }, data.items.map((it) => (G.to[it.k] ? thing(it) : null))));
  svg.setAttribute('class', [scene.simple ? 'simple' : 'many', (scene.moves || []).length ? 'rebon' : '', scene.plan ? 'planned' : '', scene.edit ? 'editing' : '', scene.cls || ''].join(' '));
  morph(svg.querySelector('#gview'), neu);
  const all = (q) => [...svg.querySelectorAll(q)];
  G.things = new Map(all('.gn').map((g) => [g.dataset.k, g]));
  G.linkEls = all('.glinks line'); G.laneEls = all('.glanes line'); G.moveEls = all('.gmoves line'); G.flowEls = all('.gflow>g');
  G.index = new Map(data.ways.map((w, i) => [w.d.address, i]));
  place();
  if (G.moved) look(); else fit();
  reveal();
  light(scene.sel);
  flow(performance.now()); // what was drawn again has no place on its way yet
  if (!G.raf) G.raf = requestAnimationFrame(frame);
}

// Where a device's line runs: beside the others on the same link, in an order that crosses least.
function lanes() {
  const { data, simple } = G.scene, side = {};
  if (!simple) for (const l of data.links) {
    const a = G.at[l.a], b = G.at[l.b];
    if (!l.ds.length || !a || !b) continue;
    const nx = -(b.y - a.y), ny = b.x - a.x, d = Math.hypot(nx, ny) || 1;
    const lean = (id) => {
      const t = data.tracks[G.index.get(id)].map(([k]) => k), i = t.findIndex((k, j) => j && pair(k, t[j - 1]) === l.k);
      return [t[i - 2], t[i + 1]].reduce((n, k) => (G.at[k] ? n + ((G.at[k].x - a.x) * nx + (G.at[k].y - a.y) * ny) / d : n), 0);
    };
    const order = l.ds.map((id) => [id, lean(id)]).sort((p, q) => p[1] - q[1]);
    side[l.k] = { nx: nx / d, ny: ny / d, at: new Map(order.map(([id], i) => [id, (i - (order.length - 1) / 2) * LANE])) };
  }
  G.points = data.ways.map((w, n) => data.tracks[n].slice(1).flatMap(([k], i) => {
    const from = data.tracks[n][i][0], o = side[pair(from, k)], by = o?.at.get(w.d.address) || 0;
    return [from, k].map((e) => { const p = G.at[e] || G.at[HUB] || { x: 0, y: 0 }; return o ? [p.x + o.nx * by, p.y + o.ny * by] : [p.x, p.y]; });
  }));
}
function line(el, a, b, off = 0) {
  const d = Math.hypot(b[0] - a[0], b[1] - a[1]) || 1, x = (-(b[1] - a[1]) / d) * off, y = ((b[0] - a[0]) / d) * off;
  el.setAttribute('x1', a[0] + x); el.setAttribute('y1', a[1] + y); el.setAttribute('x2', b[0] + x); el.setAttribute('y2', b[1] + y);
}
function place() {
  const t = G.began ? Math.min(1, (performance.now() - G.began) / 600) : 1, e = 1 - (1 - t) ** 3, size = symbols();
  if (t === 1) G.began = 0;
  for (const [k, to] of Object.entries(G.to)) {
    const f = G.from?.[k] || to;
    G.at[k] = { x: f.x + (to.x - f.x) * e, y: f.y + (to.y - f.y) * e };
    G.things.get(k)?.setAttribute('transform', 'translate(' + G.at[k].x + ' ' + G.at[k].y + ')' + (size !== 1 ? ' scale(' + size + ')' : ''));
  }
  const xy = (k) => G.at[k] && [G.at[k].x, G.at[k].y], links = new Map(G.scene.data.links.map((l) => [l.k, l]));
  for (const el of G.linkEls) { const l = links.get(el.dataset.l), a = xy(l.a), b = xy(l.b); if (a && b) line(el, a, b, +el.dataset.o); }
  for (const el of G.moveEls) {
    const a = xy(el.dataset.m), b = xy(el.dataset.to);
    if (!a || !b) continue;
    const d = Math.hypot(b[0] - a[0], b[1] - a[1]) || 1, ux = (b[0] - a[0]) / d, uy = (b[1] - a[1]) / d;
    line(el, [a[0] + ux * 30, a[1] + uy * 30], [b[0] - ux * 46, b[1] - uy * 46]);
  }
  if (G.scene.plan) names();
  lanes();
  for (const el of G.laneEls) { const p = G.points[G.index.get(el.dataset.d)], i = (el.dataset.i - 1) * 2; line(el, p[i], p[i + 1], +el.dataset.o * 0.9); }
  for (const g of G.flowEls) {
    const p = G.points[G.index.get(g.dataset.d)], d = 'M' + p.map((q) => q.join(' ')).join('L'), tr = G.scene.data.tracks[G.index.get(g.dataset.d)];
    g.len = p.slice(1).reduce((n, q, i) => n + Math.hypot(q[0] - p[i][0], q[1] - p[i][1]), 0);
    for (const x of g.querySelectorAll('.tail')) x.setAttribute('d', d);
    g.querySelectorAll('.pulse').forEach((x, i) => { const c = G.at[i % 2 ? tr.at(-1)[0] : tr[0][0]]; if (c) { x.setAttribute('cx', c.x); x.setAttribute('cy', c.y); } });
  }
}
// On a floor plan things stand close together: a name goes above its symbol when there's no room below, and waits for a
// closer look when there's none at all.
function names() {
  const z = symbols(), put = [], order = 'shnpd', hit = (a, b) => a.l < b.r && b.l < a.r && a.t < b.b && b.t < a.b, { sel } = G.scene;
  const signs = [...G.things.keys()].map((k) => [k, { l: G.at[k].x - 24 * z, r: G.at[k].x + 24 * z, t: G.at[k].y - 22 * z, b: G.at[k].y + 22 * z }]);
  const kinds = new Map(G.scene.data.items.map((i) => [i.k, i.kind]));
  for (const [k, g] of [...G.things].sort(([a], [b]) => (b === sel) - (a === sel) || order.indexOf(a[0]) - order.indexOf(b[0]))) {
    const t = g.querySelector('text'), rows = [...t.children].filter((x) => x.textContent), c = G.at[k], low = below(kinds.get(k)) + 9, n = rows.length, w = Math.max(...rows.map((x) => x.textContent.length)) * 10.6 * z;
    const box = (y) => ({ l: c.x - w / 2, r: c.x + w / 2, t: c.y + (y - 17) * z, b: c.y + (y + (n - 1) * 21 + 5) * z });
    const y = [low, -low + 14 - (n - 1) * 21].find((v) => { const b = box(v); return !put.some((o) => hit(o, b)) && !signs.some(([o, q]) => o !== k && hit(q, b)); });
    t.style.display = y === undefined && k !== sel ? 'none' : '';
    t.setAttribute('y', y ?? low);
    if (y !== undefined) put.push(box(y));
  }
}

// ---------- what moves ----------
// A streak leaves as its device pulses, and the place it plays on pulses as it arrives. On a timer there's one a device;
// with real input one leaves for what the device sends, a few a second at most.
export function sent(address) {
  const now = performance.now(), i = G.index?.get(address), len = G.flowEls?.find((g) => g.dataset.d === address)?.len || 0;
  if (i == null || !len) return;
  const r = G.runs.get(address) || { last: 0, at: Array(RUNS).fill(0) };
  G.runs.set(address, r);
  if (now - r.last < 250) return;
  const free = r.at.findIndex((t) => !t || ((now - t) / 1000) * FAST > len + 90);
  if (free >= 0) { r.at[free] = now; r.last = now; }
}
const shift = (address) => [...address].reduce((n, c) => n + c.charCodeAt(0), 0) * 173;
function frame(now) {
  const { scene } = G;
  if (!svgNow() || !scene) { G.raf = 0; return; }
  if (G.began) place();
  flow(now);
  G.raf = requestAnimationFrame(frame);
}
function flow(now) {
  const { scene } = G;
  const one = scene.sel?.[0] === 'd' ? 1.7 : 1;
  for (const g of G.flowEls) {
    if (g.classList.contains('dim')) continue;
    const p = G.points[G.index.get(g.dataset.d)], real = scene.move === 'real', mine = real ? G.runs.get(g.dataset.d)?.at : null;
    [...g.children].forEach((run, i) => {
      const at = !real ? ((now / 1000) * SPEED + shift(g.dataset.d)) % (g.len + GAP) : mine?.[i] ? ((now - mine[i]) / 1000) * FAST : 1e9;
      const on = at < g.len + 90;
      run.style.display = on ? '' : 'none';
      if (on) streak(run, p, g.len, at, one);
    });
  }
}
function streak(run, p, len, at, big) {
  const [p1, p2, ...rest] = run.children, tip = rest.pop();
  for (const x of rest) {
    const long = x.dataset.n * big, from = Math.max(0, at - long), to = Math.min(len, at);
    x.style.display = to > from ? '' : 'none';
    x.setAttribute('stroke-dasharray', '0 ' + from + ' ' + Math.max(0, to - from) + ' ' + (len + 99));
  }
  tip.style.display = at < len ? '' : 'none';
  if (at < len) {
    let j = 0, left = at, d;
    while (j < p.length - 2 && left > (d = Math.hypot(p[j + 1][0] - p[j][0], p[j + 1][1] - p[j][1]))) { left -= d; j++; }
    d = Math.hypot(p[j + 1][0] - p[j][0], p[j + 1][1] - p[j][1]) || 1;
    tip.setAttribute('cx', p[j][0] + ((p[j + 1][0] - p[j][0]) * left) / d);
    tip.setAttribute('cy', p[j][1] + ((p[j + 1][1] - p[j][1]) * left) / d);
    tip.setAttribute('r', 3.2 * big);
  }
  [p1, p2].forEach((x, i) => {
    const q = (i ? at - len : at) / 85, on = q >= 0 && q < 1;
    x.style.display = on ? '' : 'none';
    if (on) { x.setAttribute('r', 24 + q * 26); x.style.opacity = 1 - q; }
  });
}

// What goes through `k` stands out, the rest steps back.
function light(k) {
  const svg = svgNow();
  if (!svg || !G.scene) return;
  const { data } = G.scene, on = k ? data.ways.map((w, i) => [w, data.tracks[i].map(([x]) => x)]).filter(([, t]) => t.includes(k)) : [];
  const ids = on.map(([w]) => w.d.address), keys = new Set(on.flatMap(([, t]) => t).concat(k || []));
  const mark = (el, lit) => { el.classList.toggle('lit', lit); el.classList.toggle('dim', !!k && !lit); };
  for (const el of [...G.laneEls, ...G.flowEls]) mark(el, ids.includes(el.dataset.d));
  for (const el of G.linkEls) mark(el, on.some(([, t]) => t.some((x, i) => i && pair(x, t[i - 1]) === el.dataset.l)));
  const steps = k?.[0] === 'd' && on[0] ? on[0][1].filter((x) => x !== HUB) : [];
  for (const [id, g] of G.things) {
    g.classList.toggle('dim', !!k && !keys.has(id));
    const n = g.querySelector('.step'), i = steps.indexOf(id);
    if (n) { n.style.display = i < 0 ? 'none' : ''; n.querySelector('text').textContent = i < 0 ? '' : i + 1; }
  }
}

// ---------- moving and zooming ----------
// Symbols of a floor plan keep their size on the screen, so names stay readable.
export const symbols = () => (G.scene?.plan ? Math.min(1.6, Math.max(0.5, (small() ? 0.46 : 0.58) / G.view.k)) : 1);
function look() {
  const v = G.view;
  document.getElementById('gview')?.setAttribute('transform', 'translate(' + v.x + ' ' + v.y + ') scale(' + v.k + ')');
  if (G.scene.plan) { place(); for (const x of document.querySelectorAll('.gspot[data-x]')) x.setAttribute('transform', 'translate(' + x.dataset.x + ' ' + x.dataset.y + ') scale(' + symbols() + ')'); }
}
// How much of the picture's height nothing lies over: on a phone the details are fixed above the bar.
function roomy(svg) {
  const box = small() && document.querySelector('.gpanel.chosen .mapsel'), r = svg.getBoundingClientRect();
  return box && getComputedStyle(box).position === 'fixed' ? Math.max(180, Math.min(r.height, box.getBoundingClientRect().top - Math.max(0, r.top))) : r.height;
}
function frameOn(l, r, t, b, most) {
  const svg = svgNow(), W = svg.clientWidth, H = roomy(svg), k = Math.max(0.18, Math.min(most, (W - 24) / (r - l), (H - 24) / (b - t)));
  G.view = { k, x: W / 2 - ((l + r) / 2) * k, y: H / 2 - ((t + b) / 2) * k };
  look();
}
const extent = (ps, bs) => [Math.min(...ps.map((p) => p.x - 66), ...bs.map((b) => b.x)), Math.max(...ps.map((p) => p.x + 66), ...bs.map((b) => b.x + b.w)), Math.min(...ps.map((p) => p.y - 44), ...bs.map((b) => b.y)), Math.max(...ps.map((p) => p.y + 76), ...bs.map((b) => b.y + b.h))];
export function fit() {
  const ps = Object.values(G.to);
  if (svgNow()?.clientWidth && ps.length + G.boxes.length) frameOn(...extent(ps, G.boxes), 1.25);
}
export const refit = () => { G.moved = false; G.back = null; fit(); };
export function tidy() { G.hand = {}; G.key = ''; G.moved = false; draw(); }
// Keeps the view as it is from here on, as while the floor plan is changed.
export const hold = () => { G.moved = true; };
// On a phone the details lie over the picture's foot: the whole path moves into the room above, and back once it's cleared.
function reveal() {
  const sel = G.scene.sel || null, was = G.shown;
  if (!small() || sel === was || G.scene.edit) { G.shown = sel; return; }
  G.shown = sel;
  if (!sel) { if (G.back) { G.view = G.back; G.back = null; look(); } return; }
  if (!was) G.back = { ...G.view };
  const { data } = G.scene, ks = new Set(data.tracks.map((t) => t.map(([k]) => k)).filter((t) => t.includes(sel)).flat().concat(sel)), ps = [...ks].map((k) => G.to[k]).filter(Boolean);
  if (ps.length) { frameOn(...extent(ps, []), 1.3); G.moved = true; }
}
export function zoom(f, cx, cy) {
  const svg = svgNow(), v = G.view, k = Math.max(0.15, Math.min(2.6, v.k * f));
  cx ??= svg.clientWidth / 2; cy ??= svg.clientHeight / 2;
  G.view = { k, x: cx - ((cx - v.x) * k) / v.k, y: cy - ((cy - v.y) * k) / v.k };
  G.moved = true;
  look();
}
// Where on the picture an event is.
export function spotOf(e) { const r = svgNow().getBoundingClientRect(); return [(e.clientX - r.left - G.view.x) / G.view.k, (e.clientY - r.top - G.view.y) / G.view.k]; }

// ---------- fingers, mouse and keys ----------
const fingers = new Map();
let held = null, drag = null, dragged = false;
const justDragged = () => { dragged = true; setTimeout(() => { dragged = false; }, 50); };
function wheel(e) { e.preventDefault(); const r = svgNow().getBoundingClientRect(); zoom(Math.exp(-e.deltaY * 0.0015), e.clientX - r.left, e.clientY - r.top); }
function hover(e) { if (!drag && !held && e.pointerType === 'mouse') light(e.target.closest('.gn')?.dataset.k || G.scene.sel); }
function click(e) {
  const g = e.target.closest('.gn'), { scene } = G;
  if (dragged) { dragged = false; return; }
  if (scene.click?.(e)) return;
  if (g) scene.pick(scene.sel === g.dataset.k ? null : g.dataset.k);
}
function keys(e) {
  const g = e.target.closest?.('.gn'), { scene } = G;
  if (scene.key?.(e)) { e.preventDefault(); return; }
  if (!g) return;
  if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); scene.pick(scene.sel === g.dataset.k ? null : g.dataset.k); return; }
  const by = { ArrowLeft: [-20, 0], ArrowRight: [20, 0], ArrowUp: [0, -20], ArrowDown: [0, 20] }[e.key];
  if (!by || !scene.edit) return;
  e.preventDefault();
  const p = G.to[g.dataset.k];
  scene.edit.placed(g.dataset.k, p.x + by[0], p.y + by[1]);
}
function down(e) {
  if (e.button) return;
  const { scene } = G, g = e.target.closest('.gn');
  dragged = false;
  fingers.set(e.pointerId, [e.clientX, e.clientY]);
  if (fingers.size > 1) { held = null; stopDrag(); scene.edit?.cancel(); return; }
  if (scene.edit && !g && scene.edit.down(e, ...spotOf(e))) { held = { edit: true }; return; }
  if (g && scene.drop && !scene.edit && g.dataset.k[0] === 'd') { drag = { k: g.dataset.k, name: scene.data.items.find((i) => i.k === g.dataset.k)?.name, x: e.clientX, y: e.clientY }; return; }
  held = { k: scene.plan && !scene.edit ? null : g?.dataset.k, x: e.clientX, y: e.clientY, far: false };
}
addEventListener('pointermove', (e) => {
  const was = fingers.get(e.pointerId);
  if (!was || !svgNow()) return;
  if (fingers.size > 1) {
    const o = [...fingers].find(([id]) => id !== e.pointerId)[1], r = svgNow().getBoundingClientRect();
    zoom(Math.hypot(e.clientX - o[0], e.clientY - o[1]) / (Math.hypot(was[0] - o[0], was[1] - o[1]) || 1), (e.clientX + o[0]) / 2 - r.left, (e.clientY + o[1]) / 2 - r.top);
    fingers.set(e.pointerId, [e.clientX, e.clientY]);
    return;
  }
  fingers.set(e.pointerId, [e.clientX, e.clientY]);
  if (drag) { dragTo(e); return; }
  if (!held) return;
  if (held.edit) { G.scene.edit?.move(...spotOf(e)); return; }
  if (!held.far && Math.hypot(e.clientX - held.x, e.clientY - held.y) < 5) return;
  held.far = true;
  const dx = e.clientX - was[0], dy = e.clientY - was[1];
  G.moved = true;
  if (!held.k) { G.view.x += dx; G.view.y += dy; look(); return; }
  const p = G.to[held.k];
  if (!p) return;
  G.began = 0; G.from = null;
  G.to[held.k] = G.hand[held.k] = { x: p.x + dx / G.view.k, y: p.y + dy / G.view.k };
  place();
});
for (const type of ['pointerup', 'pointercancel']) addEventListener(type, (e) => {
  if (!fingers.delete(e.pointerId)) return;
  const was = held;
  held = null;
  if (drag) { dropAt(e, type === 'pointerup'); return; }
  if (!was || !svgNow()) return;
  if (was.edit) { if (G.scene.edit?.up()) justDragged(); return; }
  if (!was.far) return;
  justDragged();
  if (was.k && G.scene.edit) { const p = G.to[was.k]; G.hand = {}; G.scene.edit.placed(was.k, p.x, p.y); }
});

// A device dragged onto a PC, TV or console plays there.
function stopDrag() {
  drag?.ghost?.remove();
  drag = null;
  for (const g of document.querySelectorAll('.gn.target,.gn.over1')) g.classList.remove('target', 'over1');
}
const placeAt = (e) => { const g = document.elementFromPoint(e.clientX, e.clientY)?.closest('.gn[data-place]'); return g && G.scene.canDrop(drag.k, g.dataset.k) ? g : null; };
function dragTo(e) {
  if (!drag.ghost) {
    if (Math.hypot(e.clientX - drag.x, e.clientY - drag.y) < 7) return;
    drag.ghost = h('div', { class: 'mghost' }, drag.name);
    document.body.append(drag.ghost);
    light(drag.k);
    for (const [k, g] of G.things) if ('place' in g.dataset && G.scene.canDrop(drag.k, k)) { g.classList.remove('dim'); g.classList.add('target'); }
  }
  drag.ghost.style.transform = 'translate(' + (e.clientX + 12) + 'px,' + (e.clientY + 8) + 'px)';
  const on = placeAt(e);
  for (const g of G.things.values()) g.classList.toggle('over1', g === on);
}
function dropAt(e, done) {
  const { ghost, k } = drag, g = ghost && done ? placeAt(e) : null;
  stopDrag();
  if (!ghost) return;
  justDragged();
  if (g) G.scene.drop(k, g.dataset.k); else light(G.scene.sel);
}
addEventListener('resize', () => { if (svgNow()) draw(); });
