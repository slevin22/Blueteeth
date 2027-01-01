// Play → Automations (docs/automations.md): when something happens, only if conditions hold, do things. The parts and
// what they need are the service's (service/config/src/automation.rs); it checks them again.
import { store, emit, saveAutomation, removeAutomation, tryAutomation, listPrograms, listenQuick, stopQuick, LAN, ONLY_HERE } from '../api.js';
import { roomWithin, roomChoices, h, choose, notice, savedBadge, saveFailed, devLabel, visibleDevices, realNodes, hhmm, nodeLabel, confirmBox } from '../dom.js';
import { combo, ruleChoices, ruleName, inRule, HOLDS } from './quick.js';
import { profiles } from './buttons.js';

const MAX = 64;
const MAX_PARTS = 8;
const DAYS = ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'];
const LASTING = ['program_starts', 'full_screen', 'room_first'];
// What each part needs, in the order it's asked for.
const WHEN = {
  program_starts: ['A game or program starts', 'program', 'pcAny'],
  program_ends: ['A game or program ends', 'program', 'pcAny'],
  full_screen: ['Something goes full screen', 'programAny', 'pcAny'],
  device_connects: ['A device connects', 'devicesAny', 'roomAny'],
  device_sleeps: ['A device goes to sleep', 'devicesAny', 'roomAny'],
  device_changes_room: ['A device comes to another room', 'devicesAny', 'roomAny'],
  room_first: ['A room gets its first device', 'roomAny'],
  room_empty: ['The last device leaves a room', 'roomAny'],
  pc_on: ['A PC comes on', 'pcAny'],
  pc_off: ['A PC goes offline', 'pcAny'],
  buttons: ['Buttons are pressed', 'devicesAny', 'press'],
  battery_low: ['A battery runs low', 'devicesAny', 'percent'],
  time: ['At a set time', 'time'],
};
const ONLY_IF = {
  room_has_devices: ['A room has devices in it', 'room'],
  pc_on: ['A PC is on', 'pc'],
  program_runs: ['A program runs on a PC', 'program', 'pc'],
  device_in_room: ['A device is in a room', 'devices', 'room'],
  device_plays_on: ['A device plays on a PC', 'devices', 'pc'],
  time_between: ['It’s between two times', 'between'],
  weekday: ['It’s one of these days', 'days'],
};
const DO = {
  play_on: ['Play devices on a PC', 'devices', 'pc'],
  send_back: ['Send devices back to where they played', 'devices'],
  player: ['Give a device a player number', 'devices', 'number'],
  buttons: ['Use a button profile', 'devices', 'profile'],
  plays: ['Turn playing on a PC on or off', 'pc', 'plays'],
  wake: ['Wake a PC', 'pc'],
  bluetooth: ['Turn a node’s Bluetooth on or off', 'node', 'onoff'],
  notify: ['Show a notification', 'text', 'pcAll'],
};
const KINDS = { when: WHEN, only_if: ONLY_IF, do: DO };

const members = (st) => st.computers?.cluster?.members || (st.computers?.this ? [{ ...st.computers.this, this: true }] : []);
const pcName = (st, id) => { const m = members(st).find((x) => x.id === id); return m ? m.name : 'a removed PC'; };
const roomName = (st, id) => (st.rooms || []).find((r) => r.id === id)?.name || 'a removed room';
const roomPc = (r) => 'The PC in ' + r.name;
const list = (st) => st.automations || [];
// Those that name the device `d`, or a kind it is, in any of their parts (for its own page).
export const automationsOf = (st, d) => list(st).filter((a) => [...a.when, ...a.only_if, ...a.do].some((p) => (p.devices || []).some((s) => s === d.address || (!!d.pair_with && s === d.pair_with) || inRule(d, s))));
const lasting = (f) => f.when.some((p) => LASTING.includes(p.kind));

// ---------- in words ----------
function pcText(st, pc) {
  if (pc === 'here') return 'that PC';
  if (pc === 'room:here') return 'that room’s PC';
  if (pc.startsWith('room:')) return 'the PC in ' + roomName(st, pc.slice(5));
  return pcName(st, pc);
}
const roomText = (st, r) => (r === 'here' ? 'that room' : roomName(st, r));
function deviceText(st, s) {
  if (s === 'it') return 'it';
  if (s === 'room:here') return 'every device in the room where it happened';
  if (s.startsWith('room:')) return 'every device in ' + roomName(st, s.slice(5));
  if (/^(type|console|model|maker):/.test(s)) return 'all ' + ruleName(s);
  const d = st.devices.find((x) => x.address === s);
  return d ? devLabel(d) : 'a forgotten device';
}
const devicesText = (st, p, any) => (p.devices?.length ? p.devices.map((s) => deviceText(st, s)).join(' and ') : any);
const programText = (p) => { const n = (p.program || '').replace(/\.exe$/i, ''); return n ? n[0].toUpperCase() + n.slice(1) : 'a program'; };
const onPc = (st, p) => (p.pc ? ' on ' + pcText(st, p.pc) : ' on any PC');
// 'any controller', 'any PlayStation controller', 'any mouse'
const some = (st, p) => devicesText(st, p, 'any device').replace(/all (.+?)(?= and |$)/g, (_, t) => 'any ' + (t === 'mice' ? 'mouse' : t.replace(/s$/, '')));
const inRoom = (st, p) => (p.room ? ' in ' + roomText(st, p.room) : '');
const profileText = (st, id) => (!id ? 'its usual button profile' : id === 'none' ? 'no button profile' : 'the button profile ' + (profiles(st).find((p) => p.id === id)?.name || 'that was removed'));
const mouseOnly = (p) => p.devices?.[0] === 'type:mouse';

function partText(st, what, p) {
  const not = p.not ? 'not ' : '';
  switch (what + ' ' + p.kind) {
    case 'when program_starts': return programText(p) + ' starts' + onPc(st, p);
    case 'when program_ends': return programText(p) + ' ends' + onPc(st, p);
    case 'when full_screen': return programText(p) + ' goes full screen' + onPc(st, p);
    case 'when device_connects': return some(st, p) + ' connects' + inRoom(st, p);
    case 'when device_sleeps': return some(st, p) + ' goes to sleep' + inRoom(st, p);
    case 'when device_changes_room': return some(st, p) + ' comes to ' + (p.room ? roomName(st, p.room) : 'another room');
    case 'when room_first': return (p.room ? roomName(st, p.room) : 'any room') + ' gets its first device';
    case 'when room_empty': return 'the last device leaves ' + (p.room ? roomName(st, p.room) : 'any room');
    case 'when pc_on': return (p.pc ? pcText(st, p.pc) : 'any PC') + ' comes on';
    case 'when pc_off': return (p.pc ? pcText(st, p.pc) : 'any PC') + ' goes offline';
    case 'when buttons': return (p.buttons?.length ? combo(p.buttons, mouseOnly(p)) : 'buttons') + (p.hold_ms ? ' held ' + p.hold_ms / 1000 + ' s' : ' pressed') + ' on ' + some(st, p);
    case 'when battery_low': return 'the battery of ' + some(st, p) + ' is at ' + p.value + ' % or less';
    case 'when time': return 'it is ' + p.value;
    case 'only_if room_has_devices': return (p.not ? 'no device is in ' : 'a device is in ') + roomText(st, p.room);
    case 'only_if pc_on': return pcText(st, p.pc) + ' is ' + (p.not ? 'offline' : 'on');
    case 'only_if program_runs': return programText(p) + ' is ' + not + 'running on ' + pcText(st, p.pc);
    case 'only_if device_in_room': return devicesText(st, p, 'a device') + ' is ' + not + 'in ' + roomText(st, p.room);
    case 'only_if device_plays_on': return devicesText(st, p, 'a device') + (p.not ? ' doesn’t play on ' : ' plays on ') + pcText(st, p.pc);
    case 'only_if time_between': return 'it’s ' + not + 'between ' + p.value.replace('-', ' and ');
    case 'only_if weekday': return 'it’s ' + not + (p.value === '1,2,3,4,5' ? 'a weekday' : p.value === '6,7' ? 'the weekend' : p.value.split(',').map((d) => DAYS[d - 1]).join(' or '));
    case 'do play_on': return 'play ' + devicesText(st, p, 'devices') + ' on ' + pcText(st, p.pc);
    case 'do send_back': return 'send ' + devicesText(st, p, 'devices') + ' back to where they played before';
    case 'do player': return p.value === 'auto' ? 'set the player number of ' + devicesText(st, p, 'a device') + ' to Auto' : 'make ' + devicesText(st, p, 'a device') + ' player ' + p.value;
    case 'do buttons': return 'use ' + profileText(st, p.value) + ' on ' + devicesText(st, p, 'devices');
    case 'do plays': return (p.value === 'on' ? 'play devices on ' : 'play no devices on ') + pcText(st, p.pc) + (p.value === 'on' ? ' again' : '');
    case 'do wake': return 'wake ' + pcText(st, p.pc);
    case 'do bluetooth': return 'turn the Bluetooth of ' + (st.nodes.find((n) => n.serial === p.node)?.name || 'a removed node') + ' ' + p.value;
    case 'do notify': return 'say ' + (p.value ? '“' + p.value + '”' : 'a message') + (p.pc ? ' on ' + pcText(st, p.pc) : '');
    default: return 'something this version doesn’t know';
  }
}
const capital = (t) => t.charAt(0).toUpperCase() + t.slice(1);

// ---------- ready-made ----------
const couchRoom = (st) => (st.rooms || []).find((r) => /living|lounge|couch|tv/i.test(r.name)) || (st.rooms || [])[0];
const READY = [
  ['Follow the game', 'When a game starts on a PC, your controllers play there. They go back when it ends.', () => ({
    undo: true, when: [{ kind: 'program_starts', program: '' }], do: [{ kind: 'play_on', devices: ['type:controller'], pc: 'here' }] })],
  ['Couch mode', 'When a controller connects in a room, wake that room’s PC and play the controller there.', (st) => ({
    when: [{ kind: 'device_connects', devices: ['type:controller'], room: couchRoom(st)?.id || '' }],
    do: [{ kind: 'wake', pc: 'room:here' }, { kind: 'play_on', devices: ['it'], pc: 'room:here' }] })],
  ['Play where I am', 'When you carry a device to another room, it plays on that room’s PC.', () => ({
    when: [{ kind: 'device_changes_room' }], do: [{ kind: 'play_on', devices: ['it'], pc: 'room:here' }] })],
];

// ---------- the form ----------
const blank = { id: null, name: '', on: true, ask: true, wait_s: 30, on_time_out: 'nothing', undo: false, when: [], only_if: [], do: [] };
function edit(a) {
  stopQuick();
  store.ui.automation = { ...structuredClone(blank), ...structuredClone(a || {}), error: null, tried: null };
  store.saved.automation = undefined;
  emit();
}
function close() { stopQuick(); store.ui.automation = null; emit(); }

const NEEDS = { program: 'the program', devices: 'the devices', pc: 'the PC', room: 'the room', press: 'the buttons', node: 'the node', text: 'what it says' };
// What a part names that has been removed or forgotten since, or null. It stays chosen until another is.
function goneRoom(st, id) { return id && id !== 'here' && !(st.rooms || []).some((r) => r.id === id) ? 'A room that was removed' : null; }
function gonePc(st, pc) {
  if (!pc || pc === 'here' || pc === 'room:here') return null;
  if (pc.startsWith('room:')) return goneRoom(st, pc.slice(5)) && 'The PC of a room that was removed';
  return members(st).some((m) => m.id === pc && m.state !== 'removed') ? null : 'A PC that was removed';
}
const goneNode = (st, serial) => (serial && !realNodes(st).some((n) => n.serial === serial) ? 'A node that was removed' : null);
const goneProfile = (st, id) => (id && id !== 'none' && !profiles(st).some((x) => x.id === id) ? 'A button profile that was removed' : null);
function goneDevice(st, s) {
  if (!s || s === 'it' || s === 'room:here' || /^(type|console|model|maker):/.test(s)) return null;
  if (s.startsWith('room:')) return goneRoom(st, s.slice(5)) && 'Every device in a room that was removed';
  return st.devices.some((d) => d.address === s) ? null : 'A device that was forgotten';
}
const goneIn = (st, what, p) => goneRoom(st, p.room) || gonePc(st, p.pc) || goneNode(st, p.node) || (what === 'do' && p.kind === 'buttons' ? goneProfile(st, p.value) : null)
  || (p.devices || []).map((s) => goneDevice(st, s)).find(Boolean) || null;
// The options with the one chosen among them, whatever became of it: a drop-down would else show the first instead.
function withChosen(options, value, text) {
  const all = options.flatMap((o) => (Array.isArray(o[1]) ? o[1] : [o]));
  return !value || all.some(([v]) => v === value) ? options : [...options, [value, text]];
}

function missing(st, f) {
  if (!f.name.trim()) return 'Give it a name.';
  if (!f.when.length) return 'Choose when it runs.';
  if (!f.do.length) return 'Choose what it does.';
  for (const what of ['when', 'only_if', 'do']) {
    for (const p of f[what]) {
      const has = { program: p.program, devices: p.devices?.length, pc: p.pc, room: p.room, press: p.buttons?.length, node: p.node, text: p.value };
      for (const need of KINDS[what][p.kind]?.slice(1) || []) {
        if (need in NEEDS && !has[need]) return '“' + KINDS[what][p.kind][0] + '”: choose ' + NEEDS[need] + '.';
      }
      const gone = goneIn(st, what, p);
      if (gone) return '“' + KINDS[what][p.kind][0] + '”: “' + gone + '” is still chosen. Choose another.';
      if (p.kind === 'time_between' && p.value.split('-')[0] === p.value.split('-')[1]) return '“' + KINDS[what][p.kind][0] + '”: choose two different times.';
    }
  }
  return null;
}
const bodyOf = (f) => ({ name: f.name.trim(), on: f.on, ask: f.ask, wait_s: f.wait_s, on_time_out: f.on_time_out, undo: f.undo && lasting(f), when: f.when, only_if: f.only_if, do: f.do });
async function save(f) {
  f.error = missing(store.state, f);
  if (f.error) { emit(); return; }
  if (await saveAutomation(f.id, bodyOf(f))) close();
}
async function attempt(f) {
  f.error = missing(store.state, f);
  f.tried = null;
  emit();
  if (f.error) return;
  f.tried = await tryAutomation(bodyOf(f));
  emit();
}

// What a part starts with, so nothing is asked for that has an obvious answer.
function fresh(what, kind, f) {
  const p = { kind };
  const about = f.when.some((w) => /^(device_|buttons|battery)/.test(w.kind));
  for (const need of KINDS[what][kind].slice(1)) {
    if (need === 'percent') p.value = '20';
    if (need === 'time') p.value = '20:00';
    if (need === 'between') p.value = '18:00-23:00';
    if (need === 'days') p.value = '6,7';
    if (need === 'number') p.value = '1';
    if (need === 'plays') p.value = 'on';
    if (need === 'onoff') p.value = 'off';
    if (need === 'devices' && what !== 'when') p.devices = about ? ['it'] : ['type:controller'];
    if (need === 'pc') p.pc = 'here';
    if (need === 'room') p.room = 'here';
  }
  return p;
}

function field(st, f, what, p, need, id) {
  const set = (k, v) => { if (v === '' || v == null) delete p[k]; else p[k] = v; f.tried = null; emit(); };
  const sel = (label, value, options, pick, gone) => h('label', { class: 'autofld' }, h('span', { class: 'sm muted' }, label),
    choose({ label, value: value ?? '', options: gone ? withChosen(options, value, gone) : options, onPick: pick }));
  const rooms = roomChoices(st);
  const here = what !== 'when';
  switch (need) {
    case 'program':
    case 'programAny': return programField(st, p, set, need === 'programAny', id);
    case 'pc':
    case 'pcAny':
    case 'pcAll': {
      const first = need === 'pcAny' ? [['', 'Any PC']] : need === 'pcAll' ? [['', 'Every PC']] : p.pc ? [] : [['', 'Choose a PC']];
      const where = here ? [['here', 'The PC where it happened'], ['room:here', 'That room’s PC']] : [];
      return sel('PC', p.pc, [...first, ...where, ['PCs', members(st).filter((m) => m.state !== 'removed').map((m) => [m.id, m.name])], ['The PC of a room', (st.rooms || []).map((r) => ['room:' + r.id, roomPc(r)])]], (v) => set('pc', v), gonePc(st, p.pc));
    }
    case 'room': return sel('Room', p.room, [...(p.room ? [] : [['', 'Choose a room']]), ...(here ? [['here', 'The room where it happened']] : []), ...rooms], (v) => set('room', v), goneRoom(st, p.room));
    case 'roomAny': return sel('Room', p.room, [['', 'Any room'], ...rooms], (v) => set('room', v), goneRoom(st, p.room));
    case 'devices':
    case 'devicesAny': return devicesField(st, f, what, p, need === 'devicesAny');
    case 'press': return pressField(st, f, p);
    case 'percent': return sel('At or below', p.value, [5, 10, 15, 20, 30, 50].map((n) => [String(n), n + ' %']), (v) => set('value', v));
    case 'time': return h('label', { class: 'autofld' }, h('span', { class: 'sm muted' }, 'Time'), h('input', { type: 'time', class: 'fld', value: p.value, onchange: (e) => e.target.value && set('value', e.target.value) }));
    case 'between': {
      const [a, b] = p.value.split('-');
      const time = (label, value, pick) => h('label', { class: 'autofld' }, h('span', { class: 'sm muted' }, label), h('input', { type: 'time', class: 'fld', value, onchange: (e) => e.target.value && pick(e.target.value) }));
      return [time('From', a, (v) => set('value', v + '-' + b)), time('Until', b, (v) => set('value', a + '-' + v))];
    }
    case 'days': {
      const on = p.value.split(',');
      return h('fieldset', { class: 'days' }, h('legend', { class: 'sr' }, 'Days'), DAYS.map((d, i) => h('label', { class: 'check' },
        h('input', { type: 'checkbox', checked: on.includes(String(i + 1)), onchange: () => {
          const next = DAYS.map((_, j) => String(j + 1)).filter((x) => (x === String(i + 1)) !== on.includes(x));
          if (next.length) set('value', next.join(',')); else emit();
        } }), h('span', null, d.slice(0, 3)))));
    }
    case 'number': return sel('Player', p.value, [['auto', 'Auto'], ...[1, 2, 3, 4, 5, 6, 7, 8].map((n) => [String(n), 'Player ' + n])], (v) => set('value', v));
    case 'profile': return h('label', { class: 'autofld' }, h('span', { class: 'sm muted' }, 'Profile'), choose({ label: 'Profile', value: p.value || '', options: withChosen([['', 'Same as usual'], ['none', 'None'], ...profiles(st).map((x) => [x.id, x.name])], p.value, goneProfile(st, p.value)), onPick: (v) => set('value', v) }));
    case 'plays': return sel('Then it', p.value, [['on', 'plays devices again'], ['off', 'plays no devices']], (v) => set('value', v));
    case 'onoff': return sel('Bluetooth', p.value, [['on', 'On'], ['off', 'Off']], (v) => set('value', v));
    case 'node': return sel('Node', p.node, [...(p.node ? [] : [['', 'Choose a node']]), ...realNodes(st).map((n) => [n.serial, nodeLabel(n)])], (v) => set('node', v), goneNode(st, p.node));
    case 'text': return h('label', { class: 'autofld wide' }, h('span', { class: 'sm muted' }, 'It says'), h('input', { class: 'fld', value: p.value || '', maxlength: 200, placeholder: 'Such as Time for bed', oninput: (e) => { p.value = e.target.value; } }));
    default: return null;
  }
}

function programField(st, p, set, any, id) {
  const pc = p.pc && !/^(here|room:)/.test(p.pc) ? p.pc : st.computers?.this?.id;
  const got = store.ui.programs;
  const mine = got?.part === id;
  return h('div', { class: 'autofld wide' }, h('label', { class: 'sm muted', for: 'pg-' + id }, any ? 'Program (empty: any)' : 'Program'),
    h('div', { class: 'wrap gap8' },
      h('input', { id: 'pg-' + id, class: 'fld', value: p.program || '', maxlength: 128, autocomplete: 'off', spellcheck: 'false', placeholder: 'Such as game.exe', onchange: (e) => set('program', e.target.value.trim()) }),
      h('button', { type: 'button', class: 'act', disabled: LAN || (mine && got.busy), title: LAN ? ONLY_HERE : null, onclick: () => listPrograms(id, pc) }, mine && got.busy ? 'Looking…' : 'Choose an open one'),
      LAN ? h('span', { class: 'sm muted' }, ONLY_HERE) : null),
    mine && got.error ? h('p', { class: 'sm bad nomar', role: 'alert' }, got.error) : null,
    mine && got.list ? (got.list.length
      ? choose({ label: 'Open on ' + pcName(st, got.pc), value: p.program || '', options: [...(got.list.some((x) => x.name === p.program) ? [] : [[p.program || '', 'Open on ' + pcName(st, got.pc) + ' now']]), ...got.list.map((x) => [x.name, x.title && x.title !== x.name ? x.title + ' (' + x.name + ')' : x.name])], onPick: (v) => set('program', v) })
      : h('p', { class: 'sm muted nomar' }, 'No program with a window is open on ' + pcName(st, got.pc) + '.')) : null);
}

function devicesField(st, f, what, p, any) {
  const chosen = p.devices || [];
  const put = (i, v) => { const next = chosen.slice(); if (v) next[i] = v; else next.splice(i, 1); if (next.length) p.devices = Array.from(new Set(next)); else delete p.devices; f.tried = null; stopQuick(); emit(); };
  const options = (now, first) => [
    ...(first ? [['', first]] : []),
    ...(what === 'when' ? [] : [['it', 'The device that set it off'], ['room:here', 'Every device in the room where it happened']]),
    ['Devices', visibleDevices(st).map((d) => [now && d.pair_with === now ? now : d.address, devLabel(d)])], // a saved address can be either half of a Joy-Con pair
    ...ruleChoices(st, /^(type|console|model|maker):/.test(now) ? now : null),
    ...(what === 'when' ? [] : [['Devices in a room', (st.rooms || []).map((r) => ['room:' + r.id, 'Every device in ' + r.name])]]),
  ];
  const label = what === 'when' ? 'Device' : 'Devices';
  const one = (i, first) => choose({ label, value: chosen[i] || '', options: withChosen(options(chosen[i], first), chosen[i], goneDevice(st, chosen[i]) || deviceText(st, chosen[i] || '')), onPick: (v) => put(i, v) });
  return h('div', { class: 'autofld' }, h('span', { class: 'sm muted' }, label),
    chosen.map((_, i) => one(i, i || any ? (i ? 'Remove this one' : 'Any device') : null)),
    chosen.length ? (chosen.length < 8 ? one(chosen.length, 'And another…') : null) : one(0, any ? 'Any device' : 'Choose devices'));
}

function pressField(st, f, p) {
  const all = visibleDevices(st).filter((d) => d.connected && (!p.devices?.length || p.devices.some((s) => s === d.address || s === d.pair_with || (/^(type|console|model|maker):/.test(s) && inRule(d, s)))));
  const dev = all.find((d) => d.address === p.sample) || all.find((d) => d.kind === 'controller') || all[0];
  const l = store.ui.quickListen;
  const on = l && dev && l.address === dev.address && !l.error;
  return h('div', { class: 'autofld wide' }, h('span', { class: 'sm muted' }, 'Buttons'),
    h('div', { class: 'wrap gap8' },
      h('span', { class: 'strong500', role: 'status' }, on ? (l.held.length ? combo(l.held) : 'Press them on ' + devLabel(dev) + ', then let go…') : p.buttons?.length ? combo(p.buttons, mouseOnly(p)) : 'None yet'),
      on ? h('button', { type: 'button', class: 'act', onclick: () => { stopQuick(); emit(); } }, 'Stop')
        : h('button', { type: 'button', class: 'act', disabled: !dev, onclick: () => listenQuick(dev.address, (pressed) => { p.buttons = pressed; emit(); }) }, p.buttons?.length ? 'Set again' : 'Set the buttons'),
      h('label', { class: 'inl' }, h('span', { class: 'sm muted' }, 'Hold'), choose({ label: 'Hold', value: p.hold_ms || 0, options: HOLDS, onPick: (v) => { if (v) p.hold_ms = v; else delete p.hold_ms; emit(); } }))),
    !dev ? h('p', { class: 'note' }, 'Wake the device to set its buttons.') : l?.error ? h('p', { class: 'sm bad nomar', role: 'alert' }, l.error) : null);
}

function parts(st, f, what, title, add, note) {
  const kinds = KINDS[what];
  const all = f[what];
  const put = (i, p) => { stopQuick(); if (p) all[i] = p; else all.splice(i, 1); f.tried = null; f.error = null; emit(); };
  const names = Object.entries(kinds).map(([k, [label]]) => [k, label]);
  return h('fieldset', { class: 'autopart' }, h('legend', { class: 'h3' }, title), note ? h('p', { class: 'note' }, note) : null,
    all.map((p, i) => h('div', { class: 'autorow', 'data-key': what + i + p.kind },
      h('div', { class: 'autokind' },
        choose({ label: title + ' ' + (i + 1), value: p.kind, options: names, onPick: (k) => put(i, fresh(what, k, f)) }),
        what === 'only_if' ? choose({ label: 'Has to be so', value: !!p.not, options: [[false, 'is so'], [true, 'is not so']], onPick: (v) => { if (v) p.not = true; else delete p.not; emit(); } }) : null),
      h('div', { class: 'autofields' }, (kinds[p.kind] || []).slice(1).map((need) => field(st, f, what, p, need, what + i))),
      h('button', { type: 'button', class: 'act self', 'aria-label': 'Remove: ' + (kinds[p.kind] || [p.kind])[0], onclick: () => put(i, null) }, 'Remove'))),
    all.length < MAX_PARTS ? h('div', null, choose({ label: add, value: '', options: [['', all.length ? add : 'Choose…'], ...names], onPick: (k) => k && put(all.length, fresh(what, k, f)) })) : null);
}

function hints(st, f) {
  const out = [];
  const needsTray = f.when.concat(f.only_if).filter((p) => /program|full_screen/.test(p.kind));
  const blind = members(st).filter((m) => m.sees_programs === false && (m.this || m.state === 'connected') && needsTray.some((p) => !p.pc || p.pc === m.id));
  if (blind.length) out.push('Blueteeth sees programs with its tray icon, which isn’t running on ' + blind.map((m) => m.name).join(', ') + '.');
  const wakes = f.do.filter((p) => p.kind === 'wake');
  if (wakes.length) out.push('A PC has to allow Wake-on-LAN, in its firmware settings and for its network card. A server that stays on wakes it.');
  const cant = members(st).filter((m) => m.can_wake === false && wakes.some((p) => p.pc === m.id));
  if (cant.length) out.push(cant.map((m) => m.name).join(', ') + ' has to be on once more before Blueteeth can wake it.');
  // Only the rooms it can happen in: every one, unless each trigger names its own.
  const about = f.when.every((p) => p.room) ? f.when.map((p) => p.room) : null;
  const roomless = (st.rooms || []).filter((r) => !r.pc && (!about || about.some((a) => roomWithin(st, r.id, a))));
  if (f.do.some((p) => p.pc === 'room:here') && roomless.length) out.push('No PC is in ' + roomless.map((r) => r.name).join(', ') + ' yet, so nothing happens there.');
  return out.map((t) => notice(t, 'info'));
}

function triedBox(t) {
  if (!t) return null;
  if (t.error) return h('p', { class: 'sm bad nomar', role: 'alert' }, t.error);
  const fails = t.conditions.filter((c) => !c.holds);
  return h('div', { class: 'raisedbox tried', role: 'status' },
    h('p', { class: 'strong nomar' }, 'What it would do now'),
    t.why ? h('p', { class: 'sm nomar' }, 'If: ' + t.why + '.') : null,
    fails.length ? h('p', { class: 'sm nomar' }, 'Nothing now: it needs that ' + fails.map((c) => c.text).join(', and that ') + '.') : null,
    t.do.length ? h('ul', { class: 'plain sm' }, t.do.map((d) => h('li', null, (fails.length ? 'If it were so: ' : '') + d + '.'))) : null,
    t.not.map((n) => h('p', { class: 'sm muted nomar' }, n + '.')),
    h('p', { class: 'sm muted nomar' }, 'Nothing was changed.'));
}

function form(st, f) {
  const saving = store.saved.automation?.state === 'saving';
  const waits = [[10, '10 s'], [15, '15 s'], [30, '30 s'], [60, '1 min'], [120, '2 min'], [300, '5 min']];
  if (!waits.some(([v]) => v === f.wait_s)) waits.push([f.wait_s, f.wait_s + ' s']);
  return h('form', { class: 'qsform autoform', 'data-key': 'auto-' + (f.id || 'new'), 'aria-label': f.id ? 'Change automation' : 'New automation', onsubmit: (e) => { e.preventDefault(); save(f); } },
    h('h2', { class: 'h2', 'data-focus': '' }, f.id ? 'Change ' + f.name : 'New automation'),
    h('div', null, h('label', { for: 'au-name', class: 'lbl block' }, 'Name'),
      h('input', { id: 'au-name', class: 'fld', value: f.name, maxlength: 64, autocomplete: 'off', placeholder: 'Such as Movie night', oninput: (e) => { f.name = e.target.value; } })),
    parts(st, f, 'when', 'When', 'Or when…', f.when.length > 1 ? 'Any of these sets it off.' : null),
    parts(st, f, 'only_if', 'Only if (optional)', 'And only if…', f.only_if.length > 1 ? 'All of these have to be so.' : null),
    parts(st, f, 'do', 'Do', 'And do…', f.do.length > 1 ? 'Done in this order.' : null),
    h('fieldset', { class: 'autopart' }, h('legend', { class: 'h3' }, 'How'),
      h('label', { class: 'check' }, h('input', { type: 'checkbox', checked: f.ask, onchange: () => { f.ask = !f.ask; emit(); } }),
        h('span', null, h('span', { class: 'strong500' }, 'Ask first'), h('span', { class: 'block sm muted' }, 'A pop-up on the PC where it happened. It never takes the keyboard or controller from a game.'))),
      f.ask ? h('div', { class: 'autofields subset' },
        h('label', { class: 'autofld' }, h('span', { class: 'sm muted' }, 'Wait for'), choose({ label: 'Wait for', value: f.wait_s, options: waits, onPick: (v) => { f.wait_s = v; emit(); } })),
        h('label', { class: 'autofld' }, h('span', { class: 'sm muted' }, 'On time out'), choose({ label: 'On time out', value: f.on_time_out, options: [['nothing', 'Do nothing'], ['do', 'Do it anyway']], onPick: (v) => { f.on_time_out = v; emit(); } }))) : null,
      lasting(f) ? h('label', { class: 'check' }, h('input', { type: 'checkbox', checked: f.undo, onchange: () => { f.undo = !f.undo; emit(); } }),
        h('span', null, h('span', { class: 'strong500' }, 'Put everything back when it’s over'), h('span', { class: 'block sm muted' }, 'When the program ends, or the room is empty. A device you moved by hand stays.'))) : null),
    hints(st, f), triedBox(f.tried),
    f.error ? h('p', { class: 'sm bad nomar', role: 'alert' }, f.error) : saveFailed(store, 'automation'),
    h('div', { class: 'wrap gap8' },
      h('button', { type: 'submit', class: 'pri', disabled: saving }, saving ? 'Saving…' : 'Save'),
      h('button', { type: 'button', class: 'act', onclick: () => attempt(f) }, 'Try it'),
      h('button', { type: 'button', class: 'act', onclick: close }, 'Cancel')));
}

// ---------- the list ----------
export const OUTCOME = { done: 'Done', undone: 'Put back', refused: 'Refused', unanswered: 'Nobody answered', conditions: 'Not done', nothing: 'Nothing to do', over: 'Over', failed: 'Failed' };
// On or off, with the state in words.
const onSwitch = (a) => h('button', { type: 'button', class: 'switch', role: 'switch', 'aria-checked': String(!!a.on), 'aria-label': a.name + ' is ' + (a.on ? 'on' : 'off'), onclick: () => saveAutomation(a.id, { on: !a.on }) },
  h('span', { class: 'knob', 'aria-hidden': 'true' }), h('span', { class: 'swword' }, a.on ? 'On' : 'Off'));

function card(st, a) {
  const asking = store.ui.confirmAutomation === a.id;
  const run = (st.automation_runs || []).find((r) => r.automation === a.id);
  const line = (word, text) => h('p', { class: 'sm nomar' }, h('span', { class: 'autoword muted' }, word), h('span', null, text));
  return h('li', { class: 'qscard autocard' + (a.on ? '' : ' isoff'), id: 'sec-' + a.id, 'data-key': a.id },
    h('div', { class: 'grow' },
      h('p', { class: 'strong nomar wrapany' }, a.name),
      line('When', capital(a.when.map((p) => partText(st, 'when', p)).join(', or ')) || 'Its trigger is gone'),
      a.only_if.length ? line('Only if', capital(a.only_if.map((p) => partText(st, 'only_if', p)).join(', and '))) : null,
      line('Do', capital(a.do.map((p) => partText(st, 'do', p)).join(', then ')) || 'Nothing is left to do'),
      h('p', { class: 'sm muted nomar' }, (a.ask ? 'Asks first' + (a.on_time_out === 'do' ? ', then does it after ' + a.wait_s + ' s' : '') : 'Doesn’t ask') + (a.undo ? ' · puts everything back' : '')
        + (run ? ' · ' + hhmm(run.at) + ' ' + (OUTCOME[run.outcome] || run.outcome).toLowerCase() : ''))),
    asking
      ? confirmBox({ id: 'rmauto-' + a.id, title: 'Remove ' + a.name + '?', yes: 'Remove',
        onYes: () => { store.ui.confirmAutomation = null; removeAutomation(a.id); }, onNo: () => { store.ui.confirmAutomation = null; emit(); } })
      : h('div', { class: 'wrap gap8' },
        onSwitch(a),
        h('button', { type: 'button', class: 'act', 'aria-label': 'Change ' + a.name, onclick: () => edit(a) }, 'Change'),
        h('button', { type: 'button', class: 'act danger', 'aria-label': 'Remove ' + a.name, onclick: () => { store.ui.confirmAutomation = a.id; emit(); } }, 'Remove…')));
}

export default function automations({ chip }) {
  const st = store.state;
  const all = list(st);
  const f = store.ui.automation;
  const full = all.length >= MAX;
  const runs = (st.automation_runs || []).slice(0, 5);
  return h('main', { class: 'main' }, h('section', { class: 'panel c-tl grow2 detail', 'aria-labelledby': 'au-h' },
    h('div', { class: 'phead wrap nomar' }, h('h1', { id: 'au-h', class: 'h1' }, 'Automations'), chip(), h('span', { class: 'push' }, f && store.saved.automation?.state === 'error' ? null : savedBadge(store, 'automation'))),
    h('p', { class: 'nomar' }, 'When something happens, Blueteeth can move devices, switch button profiles, wake a PC and more. A device you moved by hand is left alone until it has slept.'),
    f ? form(st, f) : [
      all.length ? h('ul', { class: 'qslist' }, all.map((a) => card(st, a))) : h('p', { class: 'sm muted nomar' }, 'No automations yet.'),
      h('div', null, h('button', { type: 'button', class: 'pri', disabled: full, onclick: () => edit(null) }, 'Add an automation'),
        full ? h('p', { class: 'note' }, 'There can be ' + MAX + '. Remove one first.') : null),
      full ? null : h('section', { 'aria-labelledby': 'au-r' }, h('h2', { id: 'au-r', class: 'h3' }, 'Start from a ready-made one'),
        h('ul', { class: 'readylist' }, READY.map(([name, text, make]) => h('li', null,
          h('button', { type: 'button', class: 'ready', onclick: () => edit({ ...make(st), name }) }, h('span', { class: 'strong' }, name), h('span', { class: 'sm muted' }, text)))))),
      runs.length ? h('section', { 'aria-labelledby': 'au-l' }, h('h2', { id: 'au-l', class: 'h3' }, 'Lately'), runList(runs), h('a', { class: 'link', href: '#/diagnose' }, 'All of it on Diagnose →')) : null]));
}

// What automations did lately, here and on Diagnose.
export function runList(runs) {
  return h('ol', { class: 'runs' }, runs.map((r) => h('li', { 'data-key': r.at + r.automation },
    h('span', { class: 'mono sm muted' }, hhmm(r.at)),
    h('div', null, h('p', { class: 'nomar' }, h('span', { class: 'strong500' }, r.name), ': ', r.why, '. ', h('span', { class: r.outcome === 'failed' ? 'bad' : 'muted' }, OUTCOME[r.outcome] || r.outcome)),
      h('p', { class: 'sm muted nomar' }, r.text)))));
}
