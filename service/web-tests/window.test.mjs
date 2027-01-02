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
const { readOn, readToEnd } = await import('../web/node-logs.js');
const { createBackend } = await import('../web/demo.js');
const { micNotes, heardText } = await import('../web/pages/devices.js');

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

// A log file as the service reads it out, `most` characters at a time.
const fileOf = (text, most = 1e6) => async (from) => {
  const part = text.slice(from, from + most);
  return { text: part, end: from + part.length, more: part.length === most, size: text.length };
};
const unread = { lines: [], seq: 0, end: null, error: null };

test('a software node’s log is read on from where it was', async () => {
  const first = await readOn(unread, fileOf('one\ntwo\n'), 8);
  assert.deepEqual(first.lines.map((l) => l.text), ['one', 'two']);
  const more = await readOn(first, fileOf('one\ntwo\nthree\n'), 8);
  assert.deepEqual(more.lines, [{ seq: 1, text: 'one' }, { seq: 2, text: 'two' }, { seq: 3, text: 'three' }]);
});

test('a software node’s log begun again is read from its start', async () => {
  const had = { ...unread, lines: [{ seq: 1, text: 'old' }], seq: 1, end: 400 };
  const log = await readOn(had, fileOf('new\n'), 400);
  assert.deepEqual([log.lines, log.end], [[{ seq: 2, text: 'new' }], 4]);
});

test('a long software node’s log begins with a whole line', async () => {
  const text = 'a line of it\n'.repeat(40_000);
  const log = await readOn(unread, fileOf(text, 65_536), text.length);
  assert.ok(log.lines.every((l) => l.text === 'a line of it'));
  assert.equal(log.end, text.length);
  assert.equal((await readToEnd(fileOf(text, 65_536), 0)).text, text, 'its parts join up');
});

test('headphones say whether a node has recognised their signal', () => {
  const st = (firmware) => ({ nodes: [{ board: { sound: true }, firmware }] });
  const heard = { node_name: 'Den', now: false, at: Date.now() / 1000 - 300 };
  assert.match(heardText(st('0.28.9'), {}, {}), /firmware 0\.29/);
  assert.match(heardText(st('0.29.0'), {}, {}), /No node has recognised/);
  assert.match(heardText(st('1.0.0'), { switched_on: heard }, {}), /Den last heard it 5 min ago/);
  assert.match(heardText(st('0.29.0'), { switched_on: { ...heard, now: true } }, {}), /hears it now/);
  assert.equal(heardText(st('0.29.0'), {}, { connect_when_on: false }), null);
});

test('a microphone is blocked on Windows, and says so', () => {
  const st = { computers: { this: { id: 'me' } }, service: { carries_microphone: false }, nodes: [{ serial: 'N', board: { sound: true, microphone: false } }], devices: [] };
  const d = { connected: true, node: 'N' };
  const on = micNotes(st, d, { sound: 'normal', microphone: true });
  assert.equal(on.blocked, true);
  assert.match(on.notices[0], /blocked on Windows/);
  assert.match(on.notices[1], /Pico 2/);
  assert.equal(micNotes(st, d, { sound: 'normal' }).notices.length, 1);
  assert.equal(micNotes(st, { ...d, plays_on: 'other', plays_on_name: 'LINUX-PC' }, { sound: 'normal' }).blocked, false, 'another PC sees to itself');
  const linux = { ...st, service: { carries_microphone: true }, nodes: [{ serial: 'N', board: { sound: true, microphone: true } }] };
  assert.deepEqual(micNotes(linux, d, { sound: 'normal', microphone: true }).notices, []);
});
