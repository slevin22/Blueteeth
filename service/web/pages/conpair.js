// Devices → Pair → Console (docs/bt-console-plan.md, docs/console-usb-plan.md): a node becomes a console's controller,
// over Bluetooth or plugged into it. What is at the other end gets a name here, so two nodes on one are one console with
// two players. Its own page: ends.js.
import { store, emit, setNodeSettings, askPad, saveConsole } from '../api.js';
import { h, group, choose, note, notice, saveFailed, nodeLabel, nodeBySerial, realNodes, isPadNode, devLabel, visibleDevices, isSound } from '../dom.js';
import { cant, cantPass, pairing } from '../pads.js';
import { ends, endHref, endOf, joined, KINDS } from '../ends.js';
import { linkTo } from '../links.js';
import { presets, presetText, presetLimit } from './consoles.js';

const USB_PORT_KEY = 18; // the node's firmware can be a console's over USB
const PRESETS_KEY = 19;  // and takes a preset
const onWifi = (n) => n.link === 'wifi' || n.wifi?.state === 'connected';
const taken = (n) => isPadNode(n) || n.settings?.usb_port === 'console' || !!n.console?.connected;

// The nodes that could be one, each with why not: [node, why].
function choices(st, way) {
  return realNodes(st).filter((n) => n.plugged_in && !taken(n)).map((n) => [n, way === 'bluetooth'
    ? (!n.pad ? 'Can’t, or needs newer firmware' : cant(st, n) ? 'A TV box’s remote' : null)
    : !(n.settings?.keys || []).includes(USB_PORT_KEY) ? 'Can’t, or needs newer firmware' : !onWifi(n) ? 'Needs Wi-Fi first' : null])
    .sort((a, b) => !!a[1] - !!b[1]);
}

const fresh = () => ({ way: 'bluetooth', join: 'new', kind: 'switch', preset: null, name: '', node: null, as: '', step: 'ask' });
const form = () => (store.ui.conPair = Object.assign(store.ui.conPair?.step ? store.ui.conPair : { ...fresh(), ...store.ui.conPair }));
const stop = () => { store.ui.conPair = null; emit(); };

async function start(st, f, serial) {
  const end = f.join !== 'new' && ends(st).find((e) => e.id === f.join);
  const name = f.name.trim();
  f.error = f.join === 'new' && !name ? 'Give it a name.' : null;
  if (f.error) { emit(); return; }
  f.node = serial; f.busy = true; emit();
  const n = nodeBySerial(st, serial);
  const usb = f.way === 'usb';
  const ok = await setNodeSettings(serial, usb ? { usb_port: 'console', ...((n.settings?.keys || []).includes(PRESETS_KEY) && f.preset ? { console_preset: f.preset } : {}) } : { usb_port: 'bluetooth' });
  const kind = usb ? (/^switch2?$/.test(f.preset || '') ? f.preset : 'other') : f.kind;
  const nodes = end ? joined(end, [serial], !usb) : { nodes: [serial] };
  const saved = ok && await (end?.named ? saveConsole(end.named, nodes) : saveConsole(null, { name: end ? end.name.slice(0, 40) : name, kind: end ? end.kind : kind, ...nodes }));
  f.busy = false;
  if (saved && store.ui.conPair === f) { f.step = 'pair'; f.ask = true; }
  emit();
}

// The last step: what to do at the console, and whether it's there.
function waiting(st, f) {
  const n = nodeBySerial(st, f.node);
  const end = endOf(st, 'node:' + f.node);
  const title = h('h2', { id: 'cn-h', class: 'h2' }, 'Pair ' + (end?.name || f.name));
  const done = (text) => [title, h('p', { class: 'nomar', role: 'status' }, text + (end?.usb.length ? ' Which way goes first is on its page. Devices that play there already need nothing.' : ' Now choose it under Plays on, for each device that should play there.')),
    h('div', null, h('button', { type: 'button', class: 'pri', onclick: () => { stop(); location.hash = end ? endHref(end) : '#/devices'; } }, 'Done'))];
  const wait = (text) => [title, h('p', { class: 'inl nomar', role: 'status' }, h('span', { class: 'spin', 'aria-hidden': 'true' }), ' ' + text)];
  const leave = h('div', { class: 'wrap gap8' }, h('button', { type: 'button', class: 'act', onclick: () => { stop(); location.hash = end ? endHref(end) : '#/devices'; } }, 'Do this later'), h('span', { class: 'sm muted' }, 'It’s in Devices already, where you can go on or forget it.'));
  if (!n) return [title, notice('The node was removed.'), leave];
  if (f.way === 'usb') {
    if (n.console?.connected) return done('It’s connected.');
    return [wait('Unplug ' + nodeLabel(n) + ' and plug it into the console’s USB port.'), /^switch/.test(f.preset || '') ? note('On a Switch, turn on System Settings → Controllers and Sensors → Pro Controller Wired Communication first.') : null,
      note('From then on it’s only reached over Wi-Fi. To get it back without Wi-Fi, hold its BOOTSEL button for 10 seconds.'), leave];
  }
  const pad = n.pad;
  if (!n.plugged_in || !isPadNode(n) || !pad?.link || pad.link === 'starting') return [wait(nodeLabel(n) + ' restarts…'), leave];
  if (pad.link === 'connected') return done('It’s connected.');
  // Reached by USB meanwhile, it leaves again soon.
  if (pad.link === 'pairing') f.paired = true;
  if (pad.link === 'away' && f.paired) return done('It’s paired.');
  // Each asked for once: the device it's to be, then pairing.
  if (f.as && pad.device !== f.as) {
    if (f.be !== f.as) { f.be = f.as; setTimeout(() => askPad(n.serial, { action: 'be', device: f.as })); }
    return [wait('Telling ' + nodeLabel(n) + ' which device to be…'), saveFailed(store, 'pads'), leave];
  }
  const d = f.as && st.devices.find((x) => x.address === f.as);
  if (f.as && !pad.known) return [wait('Connect ' + (d ? devLabel(d) : 'the device') + ' and press something on it, so the node can be it.'), leave];
  if (f.ask && pad.link === 'none') { f.ask = false; setTimeout(() => askPad(n.serial, { action: 'pair' })); }
  return [title, pairing(n, pad, true), saveFailed(store, 'pads'), leave];
}

export function conPair(st) {
  const f = form();
  const box = (...x) => h('section', { class: 'panel stackg', 'aria-labelledby': 'cn-h', 'data-key': 'conpair' }, ...x);
  if (f.step === 'pair') return box(waiting(st, f));
  const set = (change) => { Object.assign(f, change, { error: null }); emit(); };
  const usb = f.way === 'usb';
  const nodes = choices(st, f.way);
  const able = nodes.filter(([, why]) => !why);
  const serial = able.some(([n]) => n.serial === f.node) ? f.node : able[0]?.[0].serial;
  // Another player, or the other way to it.
  const same = ends(st).filter((e) => !e.tv && (usb ? e.pad && e.usb.length < 4 : e.pad ? e.players.length < 8 : e.players.length <= 4));
  const join = same.some((e) => e.id === f.join) ? f.join : f.join = 'new';
  const to = same.find((e) => e.id === join);
  const all = presets(st);
  if (usb && !all.some((p) => p.id === f.preset)) f.preset = all[0]?.id || null;
  const preset = all.find((p) => p.id === f.preset);
  const others = realNodes(st).some((n) => n.serial !== serial && n.plugged_in && !taken(n));
  const devs = visibleDevices(st).filter((d) => !isSound(d) && !d.phone);
  const there = st.devices.filter((d) => d.connected && d.node === serial).length;
  const col = (...x) => h('div', { class: 'colc' }, ...x);
  return box(
    h('h2', { id: 'cn-h', class: 'h2' }, to ? (to.pad && !usb ? 'Add a player to ' : usb ? 'Reach by USB too: ' : 'Reach by Bluetooth too: ') + to.name : 'Pair a console'),
    h('div', { class: 'cols' },
      col(h('p', { class: 'lbl' }, 'How'), group({ label: 'How', value: f.way, onPick: (way) => set({ way, join: 'new' }), options: [['bluetooth', 'Bluetooth'], ['usb', 'USB']] }),
        note(usb ? 'A node plugs into the console’s USB port. One node can be several players.' : 'No cable. One player per node. Also for a TV or another PC.')),
      usb ? col(h('label', { for: 'cn-preset', class: 'lbl block' }, 'What it is'), choose({ id: 'cn-preset', label: 'What it is', value: f.preset, onPick: (v) => set({ preset: v }), options: all.map((p) => [p.id, p.name]) }),
        note((preset ? 'The node shows itself as ' + presetText(preset) + '. ' : '') + 'Xbox and PlayStation 4 and 5 only take controllers with their maker’s chip.'), preset && presetLimit(preset) ? notice(presetLimit(preset)) : null)
        : to ? null : col(h('label', { for: 'cn-kind', class: 'lbl block' }, 'What it is'), choose({ id: 'cn-kind', label: 'What it is', value: f.kind, onPick: (kind) => set({ kind }), options: KINDS }), note('Blueteeth can’t tell, so you say.'))),
    h('div', { class: 'cols' },
      same.length ? col(h('label', { for: 'cn-join', class: 'lbl block' }, 'Is it one you have already?'), choose({ id: 'cn-join', label: 'Is it one you have already?', value: join, onPick: (v) => set({ join: v }),
        options: [['new', 'No, a new one'], ...same.map((e) => [e.id, e.name + (usb ? ', by USB too' : e.pad ? ', another player' : ', by Bluetooth too')])] }), note(to?.pad && !usb ? 'So two nodes on one console show as one console with two players.' : usb || to ? 'Such as a Switch by USB in its dock, and by Bluetooth out of it. Blueteeth then changes over by itself.' : 'Choose it for another player, or if you reach it another way too.')) : null,
      col(h('label', { for: 'cn-node', class: 'lbl block' }, 'Node'), nodes.length ? choose({ id: 'cn-node', label: 'Node', value: serial, onPick: (v) => set({ node: v }), options: [...(serial ? [] : [['', 'No node can do it now']]), ...nodes.map(([n, why]) => [n.serial, nodeLabel(n), why])] }) : h('p', { class: 'nomar' }, 'No node is free.'),
        note(usb ? 'It needs Wi-Fi, which is then the only way to reach it.' : 'It takes no controllers itself meanwhile, so you need another node for those.'))),
    !usb ? h('div', null, h('p', { class: 'lbl' }, 'What it sees'),
      group({ label: 'What it sees', value: f.one || f.as ? 'one' : 'any', onPick: (v) => set({ one: v === 'one', as: v === 'one' ? f.as : '' }), options: [['any', 'Any controller'], ['one', 'One device, as it is']] }),
      f.one || f.as ? [choose({ label: 'The device', value: f.as, onPick: (v) => set({ as: v }), options: [...(f.as ? [] : [['', 'Choose a device…']]), ...devs.map((d) => [d.address, devLabel(d), cantPass(d)])] }),
        note('For keyboards, mice, remotes and controllers it takes by Bluetooth itself. Button profiles don’t count there. Not for Switch 2 controllers, sound or an Xbox.')]
        : note('A Switch Pro Controller, whatever controller plays there. Only for a Switch or Switch 2.')) : null,
    join === 'new' ? h('div', null, h('label', { for: 'cn-name', class: 'lbl block' }, 'Name'),
      h('input', { id: 'cn-name', class: 'fld', value: f.name, maxlength: 40, autocomplete: 'off', placeholder: 'Such as Bedroom Switch', oninput: (e) => { f.name = e.target.value; } })) : null,
    serial && !others ? notice('No other node is connected, so no controller could play through this one.') : null,
    serial ? note(nodeLabel(nodeBySerial(st, serial)) + ' restarts.' + (there ? ' The ' + (there === 1 ? 'device' : there + ' devices') + ' connected through it move to another node in reach, or disconnect.' : '')) : null,
    f.error ? h('p', { class: 'sm bad nomar', role: 'alert' }, f.error) : [saveFailed(store, 'node:' + serial), saveFailed(store, 'console')],
    h('div', { class: 'wrap gap12' }, h('button', { type: 'button', class: 'pri', disabled: !serial || !!f.busy || (!!f.one && !f.as), onclick: () => start(st, f, serial) }, f.busy ? 'Starting…' : 'Start pairing'),
      linkTo('#/consoles', 'Console presets →', 'Pair'), h('a', { class: 'link', href: '#/guide/console' }, 'How it works')));
}
