import { store, emit, role, patchDevice } from '../api.js';
import { h, devLabel, errorLine, notice } from '../dom.js';

// The check-up of a controller's sticks, on the Test page: where they rest when let go, and how far they reach.
// It reads them before the dead zone (service: src/web/testing.rs, `sticks`), so one that is set hides nothing.
const REST_S = 3;        // how long the sticks are let alone, twice
const SETTLE_MS = 600;   // first let them come to rest
const PARTS = 8;         // directions of the edge each stick is pushed to
const PUSHED = 0.6;      // as far as this counts as pushed there
const MOVED = 0.3;       // a stick that wanders this far is being moved
const FINE = 0.02;       // rests this near the centre: nothing to hide
const MARGIN = 0.03;     // dead zone beyond where it rests
const MOST = 30;         // the widest dead zone there is, in %
const FULL = 0.9;        // reaches this far in each direction

let run = null; // {address, one, step, at, seen, rest: [[x, y]…] per stick, edge: [furthest per direction] per stick, error}

export const measuring = (address) => run?.address === address && ['rest', 'edge', 'again'].includes(run.step);
const dist = ([x, y]) => Math.hypot(x, y);
const names = (r) => (r.one ? ['Stick'] : ['Left stick', 'Right stick']);

function start(address, one) {
  const sticks = one ? [0] : [0, 1];
  run = { address, one, step: 'rest', at: performance.now(), seen: false, rest: sticks.map(() => []), edge: sticks.map(() => Array(PARTS).fill(0)), far: sticks.map(() => Array(PARTS).fill(0)), now: sticks.map(() => []) };
  emit();
}
function step(to) { run.step = to; run.at = performance.now(); run.now = run.now.map(() => []); emit(); }

// How wide a set of positions is.
const spread = (at) => Math.max(...[0, 1].map((i) => Math.max(...at.map((p) => p[i])) - Math.min(...at.map((p) => p[i]))));

// A reading of the device: `sticks` is [left x, left y, right x, right y], each -1 to 1, or null.
export function sample(address, sticks) {
  if (!measuring(address)) return;
  if (!sticks) {
    if (performance.now() - run.at > 8000 && !run.seen) { run.error = 'Its sticks couldn’t be read. If it plays on another server, that one needs this version of Blueteeth too.'; step('failed'); }
    return;
  }
  const first = !run.seen;
  // The page or its tab wasn't shown for a while: what was held then isn't known.
  const now = performance.now(), gap = now - (run.last ?? now);
  run.last = now;
  if (gap > 1500 && run.step !== 'edge') { run.at = now; run.now = run.now.map(() => []); }
  run.seen = true;
  if (first) { run.at = performance.now(); emit(); }
  const at = run.now.map((_, i) => [sticks[i * 2], sticks[i * 2 + 1]]);
  const passed = performance.now() - run.at;
  if (run.step === 'edge') {
    at.forEach((p, i) => {
      const part = Math.round(Math.atan2(p[1], p[0]) / (2 * Math.PI) * PARTS + PARTS) % PARTS;
      run.far[i][part] = Math.max(run.far[i][part], dist(p));
      if (dist(p) < PUSHED) return;
      run.edge[i][part] = Math.max(run.edge[i][part], dist(p));
    });
    paint();
    // Once round and let go again.
    // Let go is near where it rested: a worn stick may rest far from the centre.
    const home = run.rest.map((all) => all[all.length - 1] || [0, 0]);
    if (run.edge.every((e) => e.every(Boolean)) && at.every((p, i) => Math.hypot(p[0] - home[i][0], p[1] - home[i][1]) < MOVED)) step('again');
    return;
  }
  if (passed < SETTLE_MS) return;
  at.forEach((p, i) => run.now[i].push(p));
  paint();
  if (run.now.some((all) => spread(all) > MOVED)) { run.at = performance.now(); run.now = run.now.map(() => []); run.nudged = true; emit(); return; }
  if (passed < SETTLE_MS + REST_S * 1000 || run.now[0].length < 3) return;
  run.now.forEach((all, i) => run.rest[i].push(...all));
  run.nudged = false;
  step(run.step === 'rest' ? 'edge' : 'done');
}

// What came out, per stick, and the dead zone that hides it: {sticks: [{name, rests, reaches}], zone}, in %.
export function result(r) {
  const sticks = names(r).map((name, i) => ({ name, rests: Math.max(...r.rest[i].map(dist)), reaches: Math.min(1, ...r.edge[i]) }));
  const worst = Math.max(...sticks.map((x) => x.rests));
  return { sticks, worst, zone: worst <= FINE ? 0 : Math.ceil((worst + MARGIN) * 100) };
}

const pct = (v) => Math.round(v * 100) + ' %';
function progress() {
  if (!run.seen) return 'Press a button on it, so it starts to report.';
  if (run.step === 'edge') return names(run).map((n, i) => n + ': ' + run.edge[i].filter(Boolean).length + ' of ' + PARTS + ' directions').join(' · ');
  const left = Math.ceil((SETTLE_MS + REST_S * 1000 - (performance.now() - run.at)) / 1000);
  return 'Measuring, ' + Math.max(0, left) + ' s…';
}
function paint() {
  const el = document.getElementById('cu-now');
  const text = progress();
  if (el && el.textContent !== text) el.textContent = text;
}

// `all`: the addresses a setting goes to (both halves of a pair).
export function checkup(d, { one, all }) {
  const mine = run?.address === d.address ? run : null;
  const again = (label) => h('button', { type: 'button', class: 'act', onclick: () => start(d.address, one) }, label);
  const stop = h('button', { type: 'button', class: 'act', onclick: () => { run = null; emit(); } }, 'Stop');
  let body;
  if (!mine) {
    body = [h('p', { class: 'muted nomar' }, 'Finds out whether the sticks drift, and suggests a dead zone that hides it. Takes about 15 seconds.'), h('div', { class: 'actions' }, again('Check the sticks'))];
  } else if (mine.step === 'failed') {
    body = [errorLine('The check-up didn’t work', mine.error, ''), h('div', { class: 'actions' }, again('Try again'))];
  } else if (mine.step !== 'done') {
    const says = { rest: ['1 of 3', 'Let go of ' + (one ? 'the stick' : 'both sticks') + '. Hold the controller still, or put it down.'],
      edge: ['2 of 3', 'Push ' + (one ? 'the stick' : 'each stick') + ' all the way and turn it slowly once around the edge. Then let go.'],
      again: ['3 of 3', 'Let go once more: a worn stick rests somewhere else each time.'] }[mine.step];
    body = [h('p', { class: 'nomar', role: 'status' }, h('strong', null, says[0] + '. '), says[1]),
      mine.nudged ? h('p', { class: 'sm bad nomar', role: 'status' }, 'A stick moved, so this step starts again.') : null,
      h('p', { id: 'cu-now', class: 'mono sm nomar' }, progress()), h('div', { class: 'actions' },
        mine.step === 'edge' ? h('button', { type: 'button', class: 'act', title: 'For a stick that doesn’t reach every direction', onclick: () => { mine.edge = mine.far; step('again'); } }, 'It goes no further') : null, stop)];
  } else {
    const r = result(mine);
    const set = store.state?.devices.find((x) => x.address === d.address)?.settings || {};
    const now = set.deadzone ?? store.settings?.controllers?.deadzone ?? 0;
    const zone = Math.min(MOST, r.zone);
    const saved = now >= r.zone;
    const why = role() === 'read_only' ? 'You’re signed in as read-only.' : null;
    const verdict = !r.zone ? 'No drift: ' + (one ? 'the stick rests' : 'both sticks rest') + ' in the centre. It needs no dead zone.'
      : saved ? 'The dead zone of ' + now + ' % hides the drift.'
        : r.worst > 0.1 ? 'It drifts: games would see a stick pushed that nobody touches.' : 'It’s a little off the centre, as most controllers are.';
    body = [h('p', { class: 'strong500 nomar', role: 'status' }, verdict),
      h('div', { class: 'dgrid' }, r.sticks.map((x) => h('div', { class: 'between sm srow' }, h('span', { class: 'muted' }, x.name),
        h('span', null, 'rests up to ' + pct(x.rests) + ' off the centre, reaches ' + pct(x.reaches))))),
      r.zone > MOST ? notice('That is more than the widest dead zone, ' + MOST + ' %. The stick is worn: it needs cleaning, calibrating or replacing.', 'warn') : null,
      r.sticks.some((x) => x.reaches < FULL) ? h('p', { class: 'sm muted nomar' }, 'A stick that doesn’t reach 90 % in every direction can’t run at full speed there in some games. If you turned it loosely, check again.') : null,
      h('div', { class: 'actions' },
        now < zone ? h('button', { type: 'button', class: 'pri', disabled: !!why, onclick: () => { for (const a of all) patchDevice(a, { deadzone: zone }); } }, 'Set the dead zone to ' + zone + ' %') : null,
        again('Check again'), why && now < zone ? h('span', { class: 'sm muted' }, why) : null),
      !saved ? h('p', { class: 'note' }, 'Now ' + now + ' %' + (set.deadzone == null ? ', from Settings' : '') + '. This changes ' + devLabel(d) + ' only, and you can change it on its page.') : null];
  }
  return h('section', { class: 'raisedbox checkup', 'aria-labelledby': 'cu-h' }, h('h3', { id: 'cu-h', class: 'h3' }, 'Stick check-up'), body);
}
