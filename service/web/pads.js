// A node that is a Bluetooth controller to a console, TV or PC (docs/bt-console-plan.md), on its own page: what it is
// there, and pairing. Service: web/pads.rs.
import { store, emit, setNodeSettings, askPad } from './api.js';
import { h, notice, note, group, choose, confirmBox, saveFailed, nodeLabel, devLabel, visibleDevices, realNodes, isSound, isJoyCon, nodeOf, isPadNode } from './dom.js';

const LINKS = {
  starting: 'Getting ready.',
  none: 'Not paired with anything yet.',
  pairing: 'Ready to pair.',
  away: 'Paired. What it’s paired with is off, asleep or out of reach.',
  connected: 'Connected.',
};

// Whether a node can't be one now, and why; null: it can, or is one.
export function cant(st, n) {
  if ((st.tvs || []).some((t) => t.node === n.serial)) return 'This node is a TV box’s remote. Use another node, or forget the box first.';
  if (n.settings?.usb_port === 'console' || n.console?.connected) return 'This node is a console’s over USB. Set its USB port to PC first.';
  return null;
}

function off(st, n) {
  const key = 'node:' + n.serial;
  const why = cant(st, n);
  const there = st.devices.filter((d) => d.connected && nodeOf(d) === n.serial).length;
  const others = realNodes(st).some((o) => o.serial !== n.serial && o.plugged_in && !isPadNode(o));
  const ask = (v) => { store.ui.padAsk = v; emit(); };
  const start = async () => { ask(null); await setNodeSettings(n.serial, { usb_port: 'bluetooth' }); };
  return [
    h('p', { class: 'nomar' }, 'This node can connect to a console by Bluetooth, as a controller. No cable, and no need to be plugged into the console.'),
    h('p', { class: 'sm muted nomar' }, 'One player per node. It takes no controllers itself meanwhile, so you need another node for those.'),
    why ? notice(why, 'info') : null,
    !why && !others ? notice('No other node is connected, so no controller could play through this one.') : null,
    store.ui.padAsk === n.serial ? confirmBox({ id: 'pad-' + n.serial, title: 'Use ' + nodeLabel(n) + ' as a Bluetooth controller?', danger: false, yes: 'Use it',
      why: 'It restarts.' + (there ? ' The ' + (there === 1 ? 'device' : there + ' devices') + ' connected through it move to another node in reach, or disconnect.' : ''), onYes: start, onNo: () => ask(null) })
      : why ? null : h('button', { type: 'button', class: 'act', onclick: () => ask(n.serial) }, 'Use as a Bluetooth controller…'),
    saveFailed(store, key)];
}

// Why a device can't be passed on as it is; null: it can, as far as is known here.
export const cantPass = (d) => (/Joy-Con 2|Switch 2|Controller 2/i.test(d.name || '') ? 'Made for the Switch 2: it doesn’t use standard Bluetooth'
  : isJoyCon(d) && d.settings?.joycon === 'pair' && d.pair_with ? 'Two Joy-Cons are two devices. Use them singly first' : null);

export function pairing(n, pad, ready) {
  const busy = store.saved.pads?.state === 'saving';
  const ask = (action) => { store.ui.padForget = null; askPad(n.serial, { action }); };
  if (!ready) return null;
  if (pad.link === 'pairing') {
    return h('div', { class: 'stack6' },
      h('p', { class: 'nomar', role: 'status' }, 'On the console, TV or PC, add a Bluetooth controller now and pick this one. On a Switch: Controllers → Change Grip/Order. It can be found for 3 minutes.'),
      h('button', { type: 'button', class: 'act', disabled: busy, onclick: () => ask('stop') }, 'Stop pairing'));
  }
  const paired = pad.link === 'away' || pad.link === 'connected';
  return h('div', { class: 'stack6' },
    store.ui.padForget === n.serial ? confirmBox({ id: 'padf-' + n.serial, title: 'Forget what it’s paired with?', why: 'To use it there again, pair it again. Remove it there too.', yes: 'Forget', onYes: () => ask('forget'), onNo: () => { store.ui.padForget = null; emit(); } }) : null,
    h('div', { class: 'wrap gap8' },
      h('button', { type: 'button', class: paired ? 'act' : 'pri', disabled: busy || pad.link === 'starting' || !pad.link, title: paired ? 'It’s paired with one thing at a time: this forgets what it has' : null, onclick: () => ask('pair') }, paired ? 'Pair with something else' : 'Pair'),
      paired ? h('button', { type: 'button', class: 'act', disabled: busy, onclick: () => { store.ui.padForget = n.serial; emit(); } }, 'Forget…') : null));
}

function on(st, n) {
  const pad = n.pad;
  const all = visibleDevices(st).filter((d) => !isSound(d) && !d.phone);
  const choosing = store.ui.padAsIs === n.serial && !pad.device;
  const asIs = !!pad.device || choosing;
  const known = !pad.device || pad.known;
  const be = (device) => { store.ui.padAsIs = null; askPad(n.serial, { action: 'be', device }); };
  const pick = (v) => {
    if (v === 'any') { if (pad.device) be(null); else { store.ui.padAsIs = null; emit(); } } else { store.ui.padAsIs = n.serial; emit(); }
  };
  const chosen = all.find((d) => d.address === pad.device);
  const elsewhere = chosen?.settings && chosen.settings.computer !== 'node:' + n.serial;
  return [
    h('p', { class: 'lbl' }, 'What plays through it'),
    group({ label: 'What plays through it', value: asIs ? 'one' : 'any', onPick: pick, options: [['any', 'Any controller'], ['one', 'One device, as it is']] }),
    asIs ? note('What it’s paired with sees the device itself. Your button mapping doesn’t count there.')
      : note('It’s a Nintendo Switch Pro Controller, for a Switch or Switch 2. Whatever controller plays on this node is turned into that, one at a time. Choose it under Plays on, on Home or in Devices.'),
    asIs ? notice('For controllers, keyboards, mice and remotes that the console, TV or PC takes by Bluetooth. Not for sound, not on an Xbox, and not for Switch 2 controllers. Whether a PlayStation takes it isn’t known.', 'info') : null,
    asIs ? choose({ label: 'The device', value: pad.device || '', onPick: (v) => { if (v) be(v); }, options: [...(pad.device ? [] : [['', 'Choose a device…']]), ...(pad.device && !chosen ? [[pad.device, 'A removed device']] : []), ...all.map((d) => [d.address, devLabel(d), cantPass(d)])] }) : null,
    pad.device ? note('Another device here means pairing again.') : null,
    pad.device && !known ? notice('Connect ' + (chosen ? devLabel(chosen) : 'the device') + ' and press something on it. Then this node can be paired.', 'info') : null,
    pad.device && elsewhere ? notice(devLabel(chosen) + ' is set to play elsewhere. Choose ' + nodeLabel(n) + ' under Plays on in Devices.', 'info') : null,
    h('p', { class: 'lbl' }, 'Connection'),
    choosing ? note('Choose the device first.') : known ? h('p', { class: 'nomar' }, LINKS[pad.link] || 'The node restarts.') : null,
    pairing(n, pad, known && !choosing),
    saveFailed(store, 'pads'),
    h('div', { class: 'wrap gap8' }, h('button', { type: 'button', class: 'act', onclick: () => setNodeSettings(n.serial, { usb_port: 'computer' }) }, 'Use as a normal node again')),
    note('It restarts then, and takes controllers again. What it’s paired with is kept.'),
    saveFailed(store, 'node:' + n.serial)];
}

// The card on a node's page; null where the node can't be one.
export const padCard = (st, n) => (!n.pad ? [] : isPadNode(n) ? on(st, n) : off(st, n));
