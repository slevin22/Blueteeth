// The window's own reckoning, without a browser: `node --test service/web-tests/window.test.mjs`.
// What it looks like is checked in the demo (service/README.md).
import test from 'node:test';
import assert from 'node:assert/strict';

// What the modules ask of a browser as they load.
const nothing = () => {};
const store = new Map();
globalThis.location ??= new URL('http://localhost/?demo');
globalThis.localStorage = { getItem: (k) => store.get(k) ?? null, setItem: (k, v) => store.set(k, String(v)), removeItem: (k) => store.delete(k) };
globalThis.addEventListener ??= nothing;
globalThis.matchMedia ??= () => ({ matches: false, addEventListener: nothing });
globalThis.document ??= {
  addEventListener: nothing, querySelector: () => null, querySelectorAll: () => [], getElementById: () => null,
  documentElement: { classList: { add: nothing, remove: nothing, toggle: nothing }, style: {} }, body: {}, visibilityState: 'visible',
};
globalThis.window ??= globalThis;

const { joinSignal } = await import('../web/api.js');
const { aboutTime, halves, sideOf } = await import('../web/dom.js');
const { isOlder } = await import('../web/pages/nodes.js');
const { ends, joined } = await import('../web/ends.js');
const { createBackend } = await import('../web/demo.js');

test('versions are compared by number', () => {
  assert.equal(isOlder('0.9.0', '0.11.0'), true);
  assert.equal(isOlder('0.11.0', '0.9.0'), false);
  assert.equal(isOlder('0.26.1', '0.26.1'), false);
  assert.equal(isOlder(null, '0.26.1'), false, 'unknown is not old');
});

test('a signal history keeps the live readings the service lacks', () => {
  const now = 1_000_000;
  const answer = { now: now - 500, nodes: [{ node: 'A', points: [[now - 10_500, -60]] }] };
  const had = [{ t: now - 1000, v: -50, node: 'A', live: true }, { t: now - 9000, v: -55, node: 'A', live: true }, { t: now - 2000, v: -70, node: 'A' }];
  const joined = joinSignal(had, answer, now);
  assert.deepEqual(joined.map((p) => p.v), [-60, -50], 'not the one the service has, nor one that was not live');
  assert.equal(joined[0].t, now - 10_000, "by the window's clock");
});

test('times are said roughly', () => {
  assert.equal(aboutTime(60), 'about 5 min');
  assert.equal(aboutTime(3 * 3600), 'about 3 h');
  assert.equal(aboutTime(72 * 3600), 'about 3 days');
});

test('a pair of Joy-Cons is shown left first', () => {
  const left = { address: 'L', name: 'Joy-Con (L)' };
  const right = { address: 'R', name: 'Joy-Con (R)', settings: { joycon: 'pair' }, pair_with: 'L' };
  assert.equal(sideOf(left), 'left');
  assert.deepEqual(halves({ devices: [left, right] }, right).map((d) => d.address), ['L', 'R']);
});

test('a console reached both ways is one, whichever it was joined from', () => {
  const pad = { serial: 'P', name: 'Pad', plugged_in: true, settings: { usb_port: 'bluetooth' }, pad: { link: 'connected' }, console: { connected: true } };
  const dock = { serial: 'D', name: 'Dock', plugged_in: true, settings: { usb_port: 'console' }, console: { connected: true, on: true } };
  const st = { nodes: [pad, dock], devices: [], computers: {}, console_names: [] };
  const apart = ends(st), by = (p) => apart.find((e) => e.pad === p);
  assert.equal(apart.length, 2);
  const want = { nodes: ['P'], usb: ['D'] };
  assert.deepEqual(joined(by(true), ['D'], false), want);
  assert.deepEqual(joined(by(false), ['P'], true), want);
  const one = ends({ ...st, console_names: [{ id: 'c', name: 'Switch', kind: 'switch2', ...want }] });
  assert.deepEqual(one.map((e) => [e.id, e.on, e.usb]), [['con:c', true, ['D']]]);
});

test('the demo answers what the window asks first', async () => {
  const backend = createBackend();
  const state = await backend.get('/state');
  assert.ok(state.devices.length > 0 && state.nodes.length > 0);
  assert.ok(await backend.get('/settings'));
});
