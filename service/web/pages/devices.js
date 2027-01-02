// Devices → All devices (docs/gui-plan.md §3.2): what you play with, and the TVs and consoles you play on, as two
// tables, and the page of the one chosen beside them (a TV's or console's: ends.js).
import { tvButtons } from './tvs.js';
import { linkTo, opens, joined, tile, onMap } from '../links.js';
import { endsTable, endPage, endOf, endHref, ends } from '../ends.js';
import { onThis } from './quick.js';
import { automationsOf } from './automations.js';
import { store, patchDevice, isAdmin, sendGuestAway, forgetDevice, dropForgotten, deviceAction, watchDiagnose, stopDiagnose, emit, looksOnly, isLimited } from '../api.js';
import { deviceIcon } from '../icons.js';
import { deviceLookButton } from '../looks.js';
import { touchpadTune } from '../touchpad.js';
import { roomLine, roomEvents } from './signal.js';
import { profiles, mapText, editProfile } from './buttons.js';
import { KIND, ROOM } from '../rooms.js';
import { throughPick, wishLine, roomPicker } from '../places.js';
import { deviceTable, closeButton } from './devtable.js';
import { nodeBySerial, spent, batteryText, ownChoicePcs, playerOn, nodeOf, playsAt, playsElsewhere, h, s, group, choose, notice, savedBadge, note, icon, dbm, signalText, pct, num, devLabel, nodeName, visibleDevices, slotOf, isJoyCon, isSound, weakPct, idleServers, weakLevel, realNodes, confirmBox, errorLine, places as otherPlaces, isPlace, removedPlace, cantPlayOn, placeName, seatWait, isConsole, agoText } from '../dom.js';

// In a cluster: which server the device connects through (its node's), when it isn't this one.
function viaServer(st, d) {
  const server = d.via?.server || d.held_by?.name;
  if (!d.connected || !server || !st.computers?.cluster?.in_cluster) return '';
  return ' on ' + server;
}

// Where a connected device plays, when it isn't this PC (several Blueteeth PCs).
function playsOn(st, d) {
  const name = playsElsewhere(st, d);
  if (!name) return '';
  if (seatWait(d)) return ' · ' + seatWait(d).replace('Waiting', 'waiting');
  return d.waiting ? ' · waiting for ' + name : ' · plays on ' + name;
}

// "Plays on": the default, this PC, one of the PCs this one is main for, or a console.
function computerBox(st, d, set) {
  const c = st.computers;
  const value = set.computer || 'default';
  const def = store.settings?.computers?.default || 'this';
  const byDefault = d.phone ? 'where it joined' : null;
  const nameOf = (id) => (id === 'this' ? 'This PC' : (c.joined.find((x) => x.id === id) || {}).name || 'a removed PC');
  // A server that plays no devices is no choice, but shows if an older server chose it.
  const idle = idleServers(st).filter((id) => id !== value);
  const places = otherPlaces(st);
  const chosen = places.find((m) => m.id === value);
  const now = !d.connected ? null
    : seatWait(d) ? seatWait(d) + '. It plays there once one leaves.'
    : chosen?.console && !isConsole(playsAt(st, d)) ? 'Plays on ' + (playsElsewhere(st, d) || 'this PC') + ' now: the console is ' + (cantPlayOn(st, d, chosen) || 'offline') + '.'
    : d.waiting && chosen?.tv ? 'Plays on ' + chosen.name + ', which isn’t ready: it may be asleep, or out of reach.'
    : d.waiting ? 'Waiting for ' + (d.plays_on_name || 'its PC') + ', which is offline: connected, but playing nowhere.'
      : 'Plays on ' + (playsElsewhere(st, d) || 'this PC') + ' now.';
  return h('div', { class: 'colc' },
    h('label', { for: 'pc', class: 'lbl block' }, 'Plays on'),
    joined(h('select', { id: 'pc', class: 'fld', 'data-limited': '', onchange: (e) => patchDevice(d.address, { computer: e.target.value }) },
      h('option', { value: 'default', selected: value === 'default' }, 'Default (' + (byDefault || nameOf(def)) + ')'),
      idle.includes('this') ? null : h('option', { value: 'this', selected: value === 'this' }, 'This PC (' + c.this.name + ')'),
      c.joined.filter((x) => !idle.includes(x.id)).map((x) => h('option', { value: x.id, selected: value === x.id }, x.name)),
      places.map((m) => { const why = cantPlayOn(st, d, m); return h('option', { value: m.id, selected: value === m.id, disabled: !!why && value !== m.id }, placeName(m) + (why ? ', ' + why : '')); }),
      isPlace(value) && !chosen ? h('option', { value, selected: true }, removedPlace(value)) : null), placeLink(st, d)),
    note((now ? now + ' ' : '') + (isJoyCon(d) && set.joycon !== 'single' ? 'Joy-Cons used together play where the right half’s setting says. ' : '') + 'Changes apply at once.'));
}

// The page of what it plays on: a TV's or console's, a PC's under Network.
function placeLink(st, d) {
  if (isLimited()) return null;
  const at = d.connected ? playsAt(st, d) : d.settings?.computer;
  const end = endOf(st, at);
  if (end) return opens(endHref(end), end.name, devLabel(d));
  const pc = (st.computers?.cluster?.members || []).find((m) => m.id === at);
  return pc ? opens('#/network/' + encodeURIComponent(pc.id), pc.name, devLabel(d)) : null;
}

// The addresses a choice is saved for: both halves of Joy-Cons used together, which go by the right one's. The other
// half is the one it's with, else the one chosen for it; not known while an automatic pair is asleep.
export function halves(st, d, set) {
  if (!isJoyCon(d) || set.joycon === 'single') return { all: [d.address], unknown: false };
  const mate = [d.pair_with, set.joycon_partner].find((a) => a && st.devices.some((x) => x.address === a));
  return { all: mate ? [d.address, mate] : [d.address], unknown: !mate };
}
const RIGHT_HALF = 'Joy-Cons used together go by the right half’s.';

// What its buttons do in games: a button profile, and another one on certain PCs. Joy-Cons used together share theirs.
function profileBox(st, d, set, pres) {
  const all = profiles(st);
  const both = halves(st, d, set);
  const save = (patch) => { for (const a of both.all) patchDevice(a, patch); };
  const passed = set.presentation === 'passthrough';
  const on = set.buttons_on || {};
  const pcs = ownChoicePcs(st, on);
  const pick = (id, label, value, first, onPick) => h('select', { id, class: 'fld', 'aria-label': label, onchange: (e) => onPick(e.target.value) },
    first.map(([v, t]) => h('option', { value: v, selected: v === value }, t)), all.map((p) => h('option', { value: p.id, selected: p.id === value }, p.name)));
  // What counts now: an automation's while it lasts ('none': no profile), else the PC's own choice, else the one for every PC.
  const lent = set.buttons_now;
  const now = all.find((p) => p.id === (lent || on[playsAt(st, d) || st.computers?.this?.id] || set.buttons));
  const chosen = all.find((p) => p.id === set.buttons);
  const others = chosen ? visibleDevices(st).filter((x) => x.address !== d.address && x.address !== d.pair_with && x.settings?.buttons === chosen.id) : [];
  const edits = (p) => ({ before: () => editProfile(p, { back: true, to: p ? null : d.address }) });
  if (pres.kind === 'none') return null;
  return h('div', { class: 'bpart' }, h('h4', { class: 'lbl' }, 'In games'),
    h('div', { class: 'wrap gap8' }, joined(pick('bprof', 'Button profile', set.buttons || '', [['', 'As pressed']], (v) => save({ buttons: v })),
      chosen && !looksOnly() ? opens('#/controls/profiles', chosen.name, devLabel(d), edits(chosen)) : null),
      looksOnly() ? null : linkTo('#/controls/profiles', 'New profile', devLabel(d), { cls: 'act', ...edits(null) })),
    note(passed ? 'Passed through unchanged, so a profile does nothing.' : now ? mapText(now) + '.' : 'Every button does its own work.'),
    others.length ? h('p', { class: 'sm nomar shared' }, 'Shared: ' + others.map(devLabel).join(', ') + (others.length === 1 ? ' uses' : ' use') + ' it too') : null,
    // It comes and goes by itself, so it keeps its room.
    all.length ? h('p', { class: 'note' + (lent && !passed ? '' : ' spent') }, 'Set by an automation until it’s over.') : null,
    all.length && both.unknown ? note(RIGHT_HALF) : null,
    all.length && pcs.length ? h('details', { class: 'techbox', 'data-key': 'bpc-' + d.address, open: Object.values(on).some(Boolean) ? '' : null }, h('summary', null, 'Different on a PC'),
      pcs.map((m) => h('div', { class: 'between sm srow' }, h('label', { for: 'bp-' + m.id }, m.name),
        pick('bp-' + m.id, 'Button profile on ' + m.name, on[m.id] || '', [['', 'Same as usual'], ['none', 'None']], (v) => save({ buttons_on: { [m.id]: v } }))))) : null);
}

// A console's node that shows itself as this very device: no profile counts there.
const asItIs = (st, d) => realNodes(st).find((n) => n.pad?.device === d.address) || null;

function buttonsPart(st, d, set, pres) {
  if (isSound(d)) return null;
  const pad = asItIs(st, d);
  const end = pad && endOf(st, 'node:' + pad.serial);
  return [h('h3', { class: 'h3 part' }, 'What its buttons do'),
    end ? notice([linkTo(endHref(end), end.name, devLabel(d)), ' sees this device as it is, so the button profile doesn’t count there.'], 'info') : null,
    profileBox(st, d, set, pres), isLimited() ? null : [onThis(st, d, 'moves'), onThis(st, d, 'keys')], tvButtons(st, d)];
}

// What uses it elsewhere, each a way there.
function usedBy(st, d) {
  const all = isLimited() ? [] : automationsOf(st, d);
  return all.length ? [h('h3', { class: 'h3 part' }, 'Automations that use it'),
    h('ul', { class: 'plain' }, all.map((a) => h('li', { 'data-key': a.id }, linkTo('#/automations/' + a.id, a.name || 'Unnamed', devLabel(d)), a.on === false ? h('span', { class: 'sm muted' }, ' (off)') : null)))] : null;
}

function spark(st, d, weakDbm) {
  const hist = (store.history[d.address] || []).slice(-25);
  if (hist.length < 2) return null;
  const pts = hist.map((p, i) => ((i * 240) / (hist.length - 1)).toFixed(1) + ',' + (48 - Math.max(0, Math.min(100, weakPct(p.v))) / 100 * 48).toFixed(1)).join(' ');
  const wy = (48 - weakPct(weakDbm) / 100 * 48).toFixed(1);
  return s('svg', { viewBox: '0 0 240 48', width: '100%', height: 48, 'aria-hidden': 'true', preserveAspectRatio: 'none' },
    s('path', { d: 'M0 ' + wy + 'H240', stroke: 'var(--edge)', 'stroke-dasharray': '3 3', fill: 'none' }),
    s('polyline', { points: pts, fill: 'none', stroke: 'var(--live)', 'stroke-width': 2 }));
}

function joyPic(single) {
  return s('svg', { width: 220, height: 96, viewBox: '0 0 220 96', role: 'img', 'aria-label': single ? 'Two Joy-Cons held sideways, each on its own' : 'Two Joy-Cons used together as one controller' },
    single ? [
      s('rect', { x: 8, y: 26, width: 88, height: 44, rx: 18, fill: 'none', stroke: 'var(--live)', 'stroke-width': 3 }),
      s('rect', { x: 124, y: 26, width: 88, height: 44, rx: 18, fill: 'none', stroke: 'var(--brand)', 'stroke-width': 3 }),
      s('circle', { cx: 30, cy: 48, r: 7, fill: 'var(--live)' }), s('circle', { cx: 190, cy: 48, r: 7, fill: 'var(--brand)' }),
    ] : [
      s('rect', { x: 62, y: 10, width: 44, height: 76, rx: 18, fill: 'none', stroke: 'var(--live)', 'stroke-width': 3 }),
      s('rect', { x: 114, y: 10, width: 44, height: 76, rx: 18, fill: 'none', stroke: 'var(--live)', 'stroke-width': 3 }),
      s('path', { d: 'M106 48h8', stroke: 'var(--live)', 'stroke-width': 3 }),
      s('circle', { cx: 84, cy: 34, r: 7, fill: 'var(--live)' }), s('circle', { cx: 136, cy: 56, r: 7, fill: 'var(--live)' }),
    ]);
}

const PRES_NOTE = {
  native: 'Wired form of the same controller, so Steam and games use their own support for it.',
  xbox360: 'Works in every game that takes an Xbox controller. Gyro, touchpad and lights are lost.',
  passthrough: 'The raw Bluetooth device, unchanged. For testing and tools that read it directly.',
  already: 'Already appears as an Xbox 360 controller, which every game that takes an Xbox controller can use.',
  none: 'The PC sees it as it is. Keyboards, mice and other devices that aren’t game controllers are never changed.',
};

const SONY_PADS = { 0x05c4: 'DualShock 4', 0x09cc: 'DualShock 4', 0x0ce6: 'DualSense', 0x0df2: 'DualSense Edge' };
const SWITCH_PADS = [0x2006, 0x2007, 0x2009, 0x2066, 0x2067, 0x2069, 0x2073];

// A PlayStation controller, by its IDs, or by name while it's asleep and they aren't known.
const isSony = (d) => (d.vendor_id ? d.vendor_id === 0x054c && !!SONY_PADS[d.product_id] : /DualSense|DualShock 4/.test((d.family || '') + ' ' + (d.name || '')));

// What Xbox 360 means for a device, as the service says ('available': PlayStation and Switch
// controllers; 'native': already an Xbox 360 controller; 'none': not a game controller).
// Guessed from its IDs and name if it hasn't connected since the service started.
export function xboxOption(d) {
  if (d.xbox360 && d.xbox360 !== 'unknown') return d.xbox360;
  if (isSony(d)) return 'available';
  if (isJoyCon(d) || /^(Switch.* )?Pro Controller$/.test(d.name || '') || (d.vendor_id === 0x057e && SWITCH_PADS.includes(d.product_id))) return 'available';
  if (/^Xbox/.test(d.family || '') || /Xbox|Steam|Wii U/.test(d.name || '')) return 'native';
  return 'none';
}

// The "How the PC sees it" choices that apply to a device, and which one is current.
function presentation(d, set, single) {
  const kind = xboxOption(d);
  if (kind === 'none') return { kind, options: null, value: 'native', note: PRES_NOTE.none };
  if (d.phone) return { kind, options: null, value: 'native', note: PRES_NOTE.already };
  if (kind === 'native') {
    const value = set.presentation === 'passthrough' ? 'passthrough' : 'native';
    return { kind, value, note: value === 'native' ? PRES_NOTE.already : PRES_NOTE.passthrough,
      options: [['native', 'Xbox 360 (native)'], ['passthrough', 'Passthrough']] };
  }
  const own = d.vendor_id === 0x054c && SONY_PADS[d.product_id] ? SONY_PADS[d.product_id] : 'Switch Pro Controller';
  const value = set.presentation || 'native';
  return { kind, value, note: PRES_NOTE[value] || '',
    options: [['native', single ? 'As Joy-Con (sideways)' : 'As ' + own], ['xbox360', 'Xbox 360'], ['passthrough', 'Passthrough']] };
}

const short = (address) => '…' + String(address).slice(-5);

// The Player note: what the number does for this device (service/devices/src/players.rs and each
// profile's show_player), and which number it has now.
function playerNote(st, d, set, kind) {
  if (kind === 'none') return 'Keyboards, mice and other devices that aren’t game controllers get no player number.';
  const slot = slotOf(st, d);
  const given = playerOn(d, playsAt(st, d) || st.computers?.this?.id);
  const pin = given !== 'auto';
  const now = slot ? 'Player ' + slot + ' now. '
    : d.connected ? 'No number now: every slot is taken. ' : pin ? 'Its slot is ' + ((store.settings?.players?.pinned_away === 'lend') ? 'lent out' : 'kept') + ' while it’s asleep. ' : '';
  const slots = st.players?.slots || 4;
  const rule = pin && Number(given) > slots ? 'Pinned past the ' + slots + ' slots, so it plays as Auto. '
    : pin ? 'Pinned: it gets this number whenever it connects. ' : 'Auto takes the lowest free slot when it connects, or the number the PC, Steam or a game gives it. ';
  const sony = d.vendor_id === 0x054c ? SONY_PADS[d.product_id] : null;
  let lights;
  if (set.presentation === 'passthrough') lights = 'Passed through, Blueteeth sets no lights.';
  else if (kind === 'native' || set.presentation === 'xbox360') lights = 'As an Xbox 360 controller its virtual controller is attached in slot order, so the player number games see usually matches; the PC has the last word, and its lights follow the PC’s number.';
  else if (sony === 'DualShock 4') lights = 'Sets its light bar colour.';
  else if (sony) lights = 'Sets its player dots and light bar colour.';
  else lights = 'Sets its player lights.';
  return now + rule + lights;
}

// "Pair with": automatic, or one of the other-side Joy-Cons the service knows (connected or
// remembered); and who it's paired with now, through which node.
function partnerBox(st, d, set) {
  const jc = d.joycon || { choices: [] };
  const chosen = set.joycon_partner || '';
  const mate = d.pair_with ? st.devices.find((x) => x.address === d.pair_with) : null;
  const pick = jc.choices.find((c) => c.address === chosen);
  let now;
  if (mate) {
    const through = nodeOf(mate) ? nodeName(st, nodeOf(mate)) : null;
    now = 'Together with ' + (mate.settings?.name || mate.name) + ' ' + short(mate.address) + (through ? ', connected through ' + through : '') + '.';
  } else if (d.connected && chosen) {
    const who = (pick ? pick.name : 'Joy-Con') + ' ' + short(chosen);
    now = pick && pick.connected
      ? 'Waiting for ' + who + ': it’s connected, but on its own, or set to go together with another.'
      : 'Waiting for ' + who + ' to connect.';
  } else if (d.connected) {
    now = 'Waiting for the other half to connect, set to Together.';
  } else now = null;
  return h('div', { class: 'partner' },
    h('label', { for: 'jp', class: 'lbl block' }, 'Together with'),
    h('select', { id: 'jp', class: 'fld', onchange: (e) => patchDevice(d.address, { joycon_partner: e.target.value }) },
      h('option', { value: '', selected: !chosen }, 'Automatic (the most recently connected)'),
      jc.choices.map((c) => h('option', { value: c.address, selected: c.address === chosen },
        c.name + ' ' + short(c.address) + (c.connected ? ' · connected' : ' · asleep')))),
    now ? h('p', { class: 'sm nomar', role: 'status' }, now) : null);
}

// Per-device tuning (service: DeviceSettings deadzone, rumble, idle_minutes; unset follows Settings).
const TUNE = [
  ['deadzone', 'Stick dead zone', [0, 5, 10, 15, 20, 30], (v) => v + ' %'],
  ['rumble', 'Rumble strength', [0, 25, 50, 75, 100], (v) => (v ? v + ' %' : 'off')],
  ['idle_minutes', 'Disconnect after idle', [0, 5, 15, 30, 60], (v) => (v ? v + ' min' : 'never')],
];

function tuneSelect(d, set, save, ctl, [key, label, values, fmt]) {
  const own = set[key] ?? null;
  const opts = own == null || values.includes(own) ? values : values.concat([own]).sort((a, b) => a - b);
  return h('select', { class: 'fld tsel', 'aria-label': label + ' for ' + devLabel(d),
    onchange: (e) => save({ [key]: e.target.value === '' ? null : Number(e.target.value) }) },
  h('option', { value: '', selected: own == null }, 'Default (' + fmt(ctl[key]) + ')'),
  opts.map((v) => h('option', { value: String(v), selected: own === v }, fmt(v))));
}

// ---------- headphones and speakers ----------
const SOUND_STATE = { stopped: 'Silent', filling: 'Starting', playing: 'Playing' };
function soundText(d) {
  if (!d.connected) return '—';
  if (!d.sound) return 'Getting ready';
  return d.sound.kbit_s == null ? 'Can’t play' : SOUND_STATE[d.sound.state] || '—';
}

// Its microphone. On Windows it's blocked (service.carries_microphone; attach_driver.rs says why): turning it on is for
// where it may be used, turning it off for everywhere.
const MIC_STATE = { opening: 'Opening', open: 'In use', refused: 'Couldn’t open' };
export function micNotes(st, d, set) {
  const here = !playsElsewhere(st, d);
  const blocked = here && st.service?.carries_microphone === false;
  const node = d.connected ? nodeBySerial(st, nodeOf(d)) : null;
  const cant = !!node?.board && !node.board.microphone;
  return { blocked, cant,
    notices: [
      blocked ? 'Microphones are blocked on Windows. A fault in usbip-win2, the driver that plugs devices into this PC, can crash Windows while a program records (usbip-win2 issue 209). It’s mended there, but not in a version that’s out. Blueteeth leaves the microphone out on every Windows PC until then'
        + (set.microphone ? ', so turning it on has no effect here.' : '. On a Linux PC it can be turned on.') : null,
      set.microphone && cant ? 'The node it’s connected to can’t open a microphone: that takes a Pico 2 board with firmware 0.28 or newer.' : null,
    ].filter(Boolean) };
}
function micRow(st, d, set) {
  const { blocked, notices } = micNotes(st, d, set);
  const on = !!set.microphone, now = d.connected ? d.sound : null;
  const why = blocked ? 'Blocked on Windows' : !isAdmin() ? 'Only an admin can turn it on' : null;
  return [h('p', { class: 'lbl' }, 'Microphone'),
    group({ label: 'Microphone', value: on, onPick: (v) => patchDevice(d.address, { microphone: v }), disabled: !set.sound || looksOnly(),
      options: [[false, 'Off'], [true, 'On', on ? null : why]] }),
    notices.map((t) => notice(t)),
    on && !blocked && MIC_STATE[now?.microphone] ? h('p', { class: 'strong500', role: 'status' }, MIC_STATE[now.microphone] + (now.microphone_why ? ': ' + now.microphone_why + '.' : '')) : null,
    note('The PC gets a microphone under the same name. While a program records from it, all sound in the headphones drops to one channel in the quality of a phone call, and goes back after. Changing this plugs them into the PC anew.'),
    !blocked ? note(h('b', null, 'New and untried: '), 'it changes the node’s radio while it’s in use. If that goes wrong the node restarts, and everything connected to it with it.') : null,
    playsElsewhere(st, d) && on ? note('On a PC with Windows it stays off.') : null];
}

// Connecting when it's switched on (service/src/web/switched_on.rs): whether a node knows its LE signal, which not every
// one has.
export function heardText(st, d, set) {
  if (set.connect_when_on === false) return null;
  const heard = d.switched_on;
  const able = (n) => n.board?.sound && (n.firmware || '').split('.').map(Number).reduce((v, x) => v * 1000 + x, 0) >= 29000;
  if (!heard && !(st.nodes || []).some(able)) return 'This needs a node that plays sound with firmware 0.29 or newer.';
  if (!heard) return 'No node has recognised its signal yet. Until one does, connect it by hand.';
  return 'Its signal is recognised. ' + heard.node_name + (heard.now ? ' hears it now.' : ' last heard it ' + agoText(Math.max(0, Date.now() / 1000 - heard.at)) + '.');
}
function whenOnRow(st, d, set) {
  const text = heardText(st, d, set);
  return [h('p', { class: 'lbl' }, 'Connect when switched on'),
    group({ label: 'Connect when switched on', value: set.connect_when_on !== false, onPick: (v) => patchDevice(d.address, { connect_when_on: v }), disabled: !set.sound || looksOnly(),
      options: [[false, 'Off'], [true, 'On']] }),
    text ? h('p', { class: 'strong500', role: 'status' }, text) : null,
    note('The node that hears it best calls it, up to 3 times. It may take it from a phone it’s in use with. Turn this off if that bothers you, or if controllers on that node stutter meanwhile.')];
}

// Its sound (protocol/tunnel.md §25): how loud, how much waits at the node, how it goes, and what it can't do.
function soundBox(st, d, set) {
  const now = d.connected ? d.sound : null;
  const here = !playsElsewhere(st, d);
  const lost = now ? [[now.missing, 'lost on the way'], [now.late, 'too late'], [now.empty, now.empty === 1 ? 'gap' : 'gaps']].filter(([n]) => n) : [];
  return [
    here && st.service?.carries_sound === false && st.service.usbip !== false ? notice('This PC’s USB/IP driver is too old for sound: it needs usbip-win2 0.9.8. Blueteeth’s installer has it; run it again, then restart the PC.') : null,
    now && now.kbit_s == null ? notice('It takes only sound formats Blueteeth doesn’t make.') : null,
    h('div', { class: 'cols' },
      h('div', { class: 'colc' }, h('p', { class: 'lbl' }, 'Delay'),
        group({ label: 'Delay', value: set.sound || 'normal', onPick: (v) => patchDevice(d.address, { sound: v }), disabled: !set.sound,
          options: [['lowest', 'Lowest'], ['short', 'Short'], ['normal', 'Normal'], ['long', 'Long']] }),
        note('How much sound the node keeps ready: 15, 40, 80 or 180 ms. The headphones add 100 to 200 ms of their own, which nothing here changes. Choose Long if it drops out, such as through a node on Wi-Fi.'),
        set.sound === 'lowest' ? note('Lowest is for a node on USB. Sound drops out more easily, and controllers on the same node get less of its radio.') : null),
      h('div', { class: 'colc' }, micRow(st, d, set)),
      h('div', { class: 'colc' }, whenOnRow(st, d, set)),
      h('div', { class: 'colc' }, h('p', { class: 'lbl' }, 'Volume'),
        h('p', { class: 'nomar strong500' }, !now ? '—' : now.volume == null ? 'Set on the PC only' : now.volume + ' %'),
        note(now && now.volume == null ? 'It doesn’t let its own volume be set, so the PC’s volume makes the sound quieter before it’s sent.'
          : 'The PC’s volume sets the headphones’ own. Changed on the headphones, the PC’s slider stays where it was.')),
      h('div', { class: 'colc' }, h('p', { class: 'lbl' }, 'Since it connected'),
        h('p', { class: 'nomar strong500' }, !now ? '—' : lost.length ? lost.map(([n, t]) => n + ' ' + t).join(', ') : 'No dropouts'),
        now && now.kbit_s != null ? note('SBC, ' + now.rate / 1000 + ' kHz, ' + (now.stereo ? 'stereo' : 'mono') + ', ' + now.kbit_s + ' kbit/s' + (now.state === 'playing' && now.waiting_ms != null ? '. ' + now.waiting_ms + ' ms ready at the node' : '') + '.') : null)),
    note('The PC has it as a sound output under its own name; choose it there if the PC didn’t switch by itself. Its buttons are the PC’s media keys.'),
    note(h('b', null, 'What it can’t do: '), 'one pair for each node at a time. It never moves to another node by itself: in another room, switch it off and on again.'),
  ];
}

// The tray's battery warning: the device's own, or as the tray works it out (tray/src/settings.rs battery_threshold).
function batteryRow(d, set, save, ctl) {
  const n = store.settings?.general?.notifications || {};
  return [h('div', { class: 'trow' }, h('span', null, 'Warn when battery is below'),
    tuneSelect(d, set, save, { battery_warning: ctl.battery_warning || 15 }, ['battery_warning', 'Warn when battery is below', [0, 10, 15, 20, 30, 40, 50], (v) => (v ? v + ' %' : 'never')])),
  n.on && n.battery ? null : note('Battery notifications are off on this PC (Settings → General), so nothing warns now.')];
}

function layoutRow(d, set, save, ctl) {
  const name = (v) => (v === 'label' ? 'by label' : 'by position');
  const label = 'Nintendo buttons on an Xbox layout';
  return h('div', { class: 'trow' }, h('span', null, label),
    h('select', { class: 'fld tsel', 'aria-label': label + ' for ' + devLabel(d), onchange: (e) => save({ nintendo_layout: e.target.value || null }) },
      h('option', { value: '', selected: !set.nintendo_layout }, 'Default (' + name(ctl.nintendo_layout) + ')'),
      ['label', 'position'].map((v) => h('option', { value: v, selected: set.nintendo_layout === v }, name(v)))));
}

function tuningBox(st, d, set, pres) {
  const ctl = store.settings?.controllers;
  if (!ctl) return [note('The service didn’t send its settings.')];
  const both = halves(st, d, set);
  const save = (patch) => { for (const a of both.all) patchDevice(a, patch); };
  const part = (title, ...rows) => (rows.flat(3).some(Boolean) ? h('div', { class: 'colc' }, h('h4', { class: 'lbl' }, title), rows) : null);
  if (pres.kind === 'none') return [part('Battery', batteryRow(d, set, save, ctl)), note('Keyboards, mice and other devices that aren’t game controllers are passed on as they are: no dead zone, rumble or idle disconnect.')];
  const through = set.presentation === 'passthrough';
  const nintendo = /Switch|Joy-Con|Wii U/i.test((d.family || '') + ' ' + (d.name || ''));
  const tune = (key) => { const t = TUNE.find(([k]) => k === key); return h('div', { class: 'trow' }, h('span', null, t[1]), tuneSelect(d, set, save, ctl, t)); };
  return [
    h('div', { class: 'cols' },
      part('Sticks and rumble', tune('deadzone'), tune('rumble'), nintendo ? layoutRow(d, set, save, ctl) : null),
      d.phone ? null : part('Battery', batteryRow(d, set, save, ctl), tune('idle_minutes')),
      isSony(d) ? part('Touchpad', touchpadTune(set, save, ctl)) : null),
    h('p', { class: 'note nomar' }, through ? 'Passed through unchanged, so only the battery warning applies to it now.' : ['Each applies at once. Default follows ', linkTo('#/defaults', 'Defaults for every device', devLabel(d)), '.', both.unknown ? ' ' + RIGHT_HALF : null]),
  ];
}

// The Diagnose panel: live facts and the controls as the PC gets them (after the dead zone and face buttons).
function stick(x, y, label) {
  const px = 28 + (x / 32768) * 24, py = 28 - (y / 32768) * 24;
  return s('svg', { width: 56, height: 56, viewBox: '0 0 56 56', role: 'img', 'aria-label': label + ' ' + x + ', ' + y },
    s('circle', { cx: 28, cy: 28, r: 25, fill: 'none', stroke: 'var(--edge)', 'stroke-width': 2 }),
    s('path', { d: 'M28 6v44M6 28h44', stroke: 'var(--line)' }),
    s('circle', { cx: px.toFixed(1), cy: py.toFixed(1), r: 5, fill: 'var(--live)' }));
}

function trigger(v, label) {
  return h('div', { class: 'dtrig', role: 'img', 'aria-label': label + ' ' + v + ' of 255' },
    h('span', { class: 'sm muted' }, label), h('span', { class: 'dbar' }, h('span', { style: { width: Math.round((v / 255) * 100) + '%' } })));
}

function diagnosePanel(d) {
  const r = store.diagnose[d.address];
  const close = h('button', { type: 'button', class: 'act', onclick: () => { stopDiagnose(); emit(); } }, 'Close');
  if (!r || r.error) return h('div', { class: 'diag', role: 'region', 'data-view': '', 'aria-label': 'Live view' }, h('div', { class: 'between' }, r ? errorLine('Couldn’t read it', r.error, 'Wake it and try again.') : h('p', { class: 'sm nomar' }, 'Reading…'), close));
  const ago = r.last_input_s == null ? '—' : r.last_input_s < 1 ? 'just now' : num(r.last_input_s, 's ago', 0);
  const facts = [
    ['Reports', num(r.reports_per_s, '/s', 0)], ['Last input', ago],
    ['Node', r.node_name || '—'], ['Link', r.link === 'wifi' ? 'Wi-Fi' : r.link === 'usb' ? 'USB' : '—'],
    ['Node round trip', num(r.round_trip_ms, 'ms')], ['Delay', num(r.latency_ms, 'ms')],
    ['Signal', dbm(r.rssi)], ['Battery', r.battery == null ? '—' : pct(r.battery)],
  ];
  const c = r.controls;
  return h('div', { class: 'diag', role: 'region', 'data-view': '', 'aria-label': 'Live view of ' + devLabel(d) },
    h('div', { class: 'between' }, h('p', { class: 'lbl nomar' }, 'Live view'), close),
    h('div', { class: 'dgrid' }, facts.map(([k, v]) => h('div', { class: 'between sm srow' }, h('span', { class: 'muted' }, k), h('span', { class: 'mono' }, v)))),
    c ? h('div', { class: 'dctl' },
      stick(c.left_x, c.left_y, 'Left stick'), stick(c.right_x, c.right_y, 'Right stick'),
      h('div', { class: 'dtrigs' }, trigger(c.left_trigger, 'LT'), trigger(c.right_trigger, 'RT')),
      h('div', { class: 'dbtns', 'aria-label': 'Buttons held' },
        c.buttons.length ? c.buttons.map((b) => h('span', { class: 'dbtn' }, b)) : h('span', { class: 'sm muted' }, 'No buttons held')))
      : h('p', { class: 'sm muted nomar' }, r.controls_error ? 'Its controls couldn’t be read: ' + r.controls_error : 'Passed through unchanged: Blueteeth doesn’t read its controls.'));
}

// "Move mid-session": its type, its own choice (Default follows its type's switch in Settings), and why it
// does or doesn't move. The main switch still rules; nodes before 0.11.18 move every device whatever this says.
function moveBox(d, set) {
  const r = store.settings?.roaming || {};
  const kind = KIND[d.kind];
  const choice = set.handoff || 'default';
  const typeOn = kind ? r[kind.key] !== false : false;
  const plural = kind ? ROOM[kind.key].label : '';
  let why;
  if (!r.handoff) why = 'No device moves now: “' + ROOM.handoff.label + '” is off in Nodes → Choosing a node.';
  else if (choice === 'never') why = 'Never: it stays with its node even when its signal stays weak.';
  else if (!kind) why = 'It doesn’t move until its type is known: that shows once it connects.';
  else if (choice === 'always') why = 'Always: it moves to a nearer node when its signal stays weak' + (typeOn ? '.' : ', though ' + plural.toLowerCase() + ' don’t.');
  else why = 'Default: ' + plural + (typeOn ? ' move, so it moves to a nearer node when its signal stays weak.' : ' stay put (Nodes → Choosing a node), so it does too.');
  const older = d.moving?.older_nodes || [];
  const wouldMove = r.handoff && kind && (choice === 'always' || (choice === 'default' && typeOn));
  const nowhere = wouldMove && d.moving?.nowhere === true;
  return h('div', { class: 'colc' },
    h('p', { class: 'lbl' }, 'Move mid-session'),
    group({ label: 'Move mid-session', value: choice, onPick: (v) => patchDevice(d.address, { handoff: v }),
      options: [['default', 'Default'], ['always', 'Always'], ['never', 'Never']] }),
    note(why),
    nowhere ? note('It stays for now: no other node that is connected with Bluetooth on could take it.') : null,
    r.handoff && older.length ? note(older.join(' and ') + (older.length === 1 ? ' has' : ' have') + ' older node firmware that moves every device whatever this says. Update to 0.11.18 under Nodes → Firmware updates.') : null);
}

const IDENTIFY_HINT = 'Rumbles it for a moment and flashes its lights where it has them.';

const RECONNECT_HINT = 'Unplugs it from the PC and plugs it back in. Bluetooth stays connected.';
const DISCONNECT_BT_HINT = 'Drops the Bluetooth link and lets it sleep, as when it’s left idle. Most controllers switch off; a few connect again by themselves.';
const RECONNECT_BT_HINT = 'Drops the Bluetooth link so it connects again. Some controllers switch off instead; press their home button.';
const BT_PHASE = {
  asked: 'Reconnecting…',
  dropped: 'Reconnecting… waiting for it to connect again.',
  away: 'It hasn’t come back. If it switched off, press its home button.',
  back: 'Connected again.',
  not_connected: 'The node says it wasn’t connected there, so nothing was dropped.',
};

// Replug, Reconnect Bluetooth and Disconnect Bluetooth: what each is doing, or how it went.
function reconnectStatus(d) {
  const rc = store.saved['reconnect:' + d.address];
  const rb = store.saved['reconnect-bluetooth:' + d.address];
  const line = (text, bad, at) => h('p', { class: 'sm nomar ' + (bad ? 'bad' : 'muted') + (at ? spent(at) : ''), role: bad ? 'alert' : 'status' }, text);
  const out = [];
  const db = store.saved['disconnect-bluetooth:' + d.address];
  if (db && db.state === 'error') out.push(errorLine('Couldn’t disconnect', db.msg, 'Try again.'));
  else if (db && db.state === 'saved') out.push(line('Disconnected. Wake it to connect again.', false, db.at));
  if (rc && rc.state === 'saving') out.push(line('Replugging…'));
  else if (rc && rc.state === 'error') out.push(errorLine('Couldn’t replug', rc.msg, 'Try again.'));
  else if (rc && rc.state === 'saved') out.push(line('Plugged back in.', false, rc.at));
  if (rb && rb.state === 'saving') out.push(line('Reconnecting…'));
  else if (rb && rb.state === 'error') out.push(errorLine('Couldn’t reconnect Bluetooth', rb.msg, 'Wake it and try again.'));
  else if (BT_PHASE[d.bluetooth_reconnect]) out.push(line(BT_PHASE[d.bluetooth_reconnect], d.bluetooth_reconnect === 'away'));
  return out;
}

// What happened to it in the last while, and where all of it is.
function lately(st, d) {
  if (d.phone) return null;
  const events = roomEvents(d);
  return h('details', { class: 'techbox', 'data-key': 'lately-' + d.address, 'data-view': '' }, h('summary', null, 'Lately'),
    events.length ? events.map((t) => h('p', { class: 'sm nomar' }, t)) : h('p', { class: 'sm muted nomar' }, 'Nothing since Blueteeth started.'),
    isLimited() ? null : h('p', { class: 'sm nomar' }, linkTo('#/diagnose', 'All that happened to it', devLabel(d), { before: () => { store.ui.diagDev = d.address; } })));
}

function detail(st, d, features, weakDbm) {
  const set = d.settings || {};
  const key = 'device:' + d.address;
  const slots = st.players?.slots || 4;
  const numbers = Array.from({ length: slots }, (_, i) => [String(i + 1), 'Player ' + (i + 1)]);
  const joy = isJoyCon(d);
  const single = joy && set.joycon === 'single';
  // Joy-Cons together have one name, kept with the right half (service: Model::label).
  const mate = joy && !single && d.pair_with ? st.devices.find((x) => x.address === d.pair_with) : null;
  const right = mate && (d.joycon?.side ? d.joycon.side === 'left' : /\(L\)/.test(d.name || '')) ? mate : d;
  const own = mate ? (/^Joy-Con 2/.test(d.name + mate.name) ? 'Joy-Con 2 (L) + (R)' : 'Joy-Con (L) + (R)') : d.name;
  const nm = mate ? devLabel(d) : set.name == null ? own : set.name;
  const nodeN = nodeName(st, nodeOf(d));
  const ownPcs = ownChoicePcs(st, set.player_on);
  const status = d.phone ? 'A phone’s browser, through ' + (nodeN || 'this PC') + playsOn(st, d)
    : d.connected ? ['Connected through ', nodeN && !isLimited() ? linkTo('#/nodes/' + encodeURIComponent(nodeOf(d)), nodeN, devLabel(d)) : nodeN || 'a node', (d.room_name && d.room_name !== nodeN ? ' in ' + d.room_name : '') + viaServer(st, d) + ' · ' + (isSound(d) ? 'Headphones or speaker' : d.family || '—') + ' · ' + (d.transport === 'le' ? 'Bluetooth LE' : 'Classic Bluetooth') + playsOn(st, d)]
    : 'Asleep. It connects again when you wake it.';
  const pres = presentation(d, set, single);
  // The technical facts, for a bug report or a curious owner: folded away.
  const tech = [
    ['Address', d.address], ['Transport', d.phone ? 'Network' : d.transport === 'le' ? 'Bluetooth LE' : d.transport ? 'Classic Bluetooth' : '—'],
    ['USB/IP bus id', d.busid || '—'], ['Reports', num(d.reports_per_s, '/s', 0)],
    ['Paired on', d.paired ? d.paired.on + ' of ' + d.paired.of + (d.paired.of === 1 ? ' node' : ' nodes') : '—'],
    ['VID:PID', d.vendor_id || d.product_id ? d.vendor_id.toString(16).toUpperCase().padStart(4, '0') + ':' + d.product_id.toString(16).toUpperCase().padStart(4, '0') : '—'],
  ];
  const sp = spark(st, d, weakDbm);
  const signal = (kids) => (isLimited() ? h('div', null, kids) : tile('#/signal', devLabel(d), kids, { title: 'Open its signal', before: () => { store.ui.signalDev = d.address; } }));
  const rcBusy = store.saved['reconnect:' + d.address]?.state === 'saving';
  const rbBusy = store.saved['reconnect-bluetooth:' + d.address]?.state === 'saving' || ['asked', 'dropped'].includes(d.bluetooth_reconnect);
  const dbBusy = store.saved['disconnect-bluetooth:' + d.address]?.state === 'saving';
  const canRc = !!features.reconnect && d.connected;
  const canRb = canRc && !!d.reconnect_bluetooth;
  const rcWhy = !features.reconnect ? 'Needs a newer Blueteeth service' : 'Connect it first';
  const rbWhy = !canRc ? rcWhy : 'Needs node firmware 0.11.1';
  const canId = d.connected && !!d.identify;
  const idWhy = !d.connected ? 'Connect it first' : 'Blueteeth can’t rumble this device';
  const identified = store.saved['identify:' + d.address];
  const idBusy = identified?.state === 'saving';
  const diagOpen = store.ui.diagnose === d.address;
  const canForget = features.forget;
  const askForget = store.ui.confirmForget === d.address;
  const busy = store.saved[key]?.state === 'saving'; // also while it's being forgotten
  const guest = d.phone ? st.guests?.playing?.find((x) => x.device === d.address) : null;

  // Keyed by the device: a name typed for one is never saved to the next one shown.
  return h('section', { class: 'panel c-tr detail', 'aria-labelledby': 'det-h', 'data-key': 'dev-' + d.address },
    backLink(),
    h('h2', { id: 'det-h', class: 'sr', 'data-focus': '' }, devLabel(d)),
    h('div', { class: 'between wrap gap12' },
      deviceLookButton(d),
      h('div', { class: 'grow' },
        h('label', { for: 'nm', class: 'lbl block' }, 'Name'),
        h('input', {
          id: 'nm', class: 'fld bigname', value: nm, placeholder: own, maxlength: 60,
          onchange: (e) => {
            const v = e.target.value.trim();
            const name = !v || v === own ? null : v;
            patchDevice(right.address, { name });
            const other = right === d ? mate : d;
            if (!name && other?.settings?.name) patchDevice(other.address, { name: null });
          },
        }),
        h('p', { class: 'status' }, status),
        roomLine(d) ? h('p', { class: 'sm nomar' }, roomLine(d)) : null),
      savedBadge(store, key), isLimited() || d.phone ? null : onMap('d:' + d.address, devLabel(d)), closeButton()),
    d.phone ? note('It’s in this list while it plays. Its settings go when it leaves. ', linkTo('#/pair/phone', 'Phones as controllers', devLabel(d))) : h('div', { class: 'readouts' },
      signal([h('span', { class: 'lbl' }, 'Signal'), h('span', { class: 'strong500' + (d.connected && d.rssi != null && d.rssi <= weakDbm ? ' changed' : '') }, d.connected ? signalText(d.rssi, weakDbm) : '—'),
        d.connected ? sp || h('span', { class: 'sm muted' }, d.rssi == null ? 'No readings yet. They need node firmware 0.9.5.' : 'Its last minutes show here soon.') : null]),
      h('div', null, h('span', { class: 'lbl' }, 'Battery'), h('span', { class: 'strong500' }, batteryText(st, d))),
      isSound(d) ? h('div', null, h('span', { class: 'lbl' }, 'Sound'), h('span', { class: 'strong500' }, soundText(d)))
        : h('div', null, h('span', { class: 'lbl' }, 'Delay to the PC'), h('span', { class: 'strong500' }, d.connected ? num(d.latency_ms, 'ms') : '—'))),
    h('div', { class: 'wrap gap8' },
      isLimited() || isSound(d) ? null : h('a', { class: 'act', href: '#/test/' + d.address }, 'Test'),
      isSound(d) ? null : h('button', { type: 'button', class: 'act', 'data-limited': '', disabled: !canId || idBusy, title: canId ? IDENTIFY_HINT : idWhy,
        onclick: () => deviceAction(d.address, 'identify') }, 'Identify'),
      isLimited() || isSound(d) ? null : h('button', { type: 'button', class: 'act', 'data-view': '', disabled: !d.connected, title: d.connected ? 'Live facts and controls' : 'Connect it first', 'aria-expanded': diagOpen ? 'true' : 'false',
        onclick: () => { if (diagOpen) { stopDiagnose(); emit(); } else watchDiagnose(d.address); } }, 'Live view'),
      isSound(d) ? null : !d.connected ? h('span', { class: 'sm muted' }, isLimited() ? 'Identify needs it connected.' : 'Identify and Live view need it connected.')
        : !d.identify ? h('span', { class: 'sm muted' }, 'Identify: ' + idWhy + '.') : null),
    identified?.state === 'error' ? errorLine('Couldn’t identify it', identified.msg, 'Check that it’s awake, then try again.') : null,
    diagOpen && d.connected ? diagnosePanel(d) : null,
    lately(st, d),
    // Where it plays and connects, what it is to games, what its buttons do, then the fine adjustments.
    h('h3', { class: 'h3 part' }, 'Where it plays'),
    h('div', { class: 'cols' },
      features.computers && st.computers && (st.computers.joined.length || otherPlaces(st).length) ? computerBox(st, d, set) : null,
      isSound(d) ? null : h('div', { class: 'colc' },
        h('label', { for: 'plno', class: 'lbl block' }, 'Player'),
        joined(choose({ id: 'plno', label: 'Player', value: set.player, onPick: (v) => patchDevice(d.address, { player: v }), disabled: pres.kind === 'none', options: [['auto', 'Auto'], ...numbers] }),
          pres.kind === 'none' || isLimited() ? null : slotOf(st, d) ? opens('#/players/' + slotOf(st, d), 'player ' + slotOf(st, d), devLabel(d)) : opens('#/players', 'Players', devLabel(d))),
        pres.kind !== 'none' && ownPcs.length ? h('details', { class: 'techbox', 'data-key': 'ppc-' + d.address, open: Object.values(set.player_on || {}).some(Boolean) ? '' : null }, h('summary', null, 'Another player number on one PC'),
          ownPcs.map((m) => h('div', { class: 'between sm srow' }, h('label', { for: 'pn-' + m.id }, m.name),
            choose({ id: 'pn-' + m.id, label: 'Player on ' + m.name, value: set.player_on?.[m.id] || '', onPick: (v) => patchDevice(d.address, { player_on: { [m.id]: v } }), options: [['', 'Same as usual'], ['auto', 'Auto'], ...numbers] })))) : null,
        note(playerNote(st, d, set, pres.kind)))),
    d.phone ? null : h('h3', { class: 'h3 part' }, 'How it connects'),
    d.phone ? null : h('div', { class: 'cols' },
      !looksOnly() && realNodes(st).length > 1 ? h('div', { class: 'colc' }, throughPick(st, d), wishLine(d)) : null,
      isSound(d) ? null : moveBox(d, set),
      (st.rooms || []).length ? h('div', { class: 'colc' }, h('label', { for: 'hroom', class: 'lbl block' }, 'Home room'),
        roomPicker(st, { id: 'hroom', value: set.room, none: 'None', onPick: (room) => patchDevice(d.address, { room }) }),
        note('Where Home shows it while it’s asleep. Connected, it’s in the room of the node it’s connected to.')) : null),
    isSound(d) ? [h('h3', { class: 'h3 part' }, 'Sound'), soundBox(st, d, set)] : null,
    isSound(d) ? null : h('h3', { class: 'h3 part' }, pres.kind === 'none' ? 'What games and apps get' : 'What games get'),
    isSound(d) ? null : h('div', { class: 'cols' },
      h('div', { class: 'colc' },
        h('p', { class: 'lbl' }, 'How the PC sees it'),
        pres.options ? group({ label: 'How the PC sees it', value: pres.value, onPick: (v) => patchDevice(d.address, { presentation: v }),
          options: pres.options }) : null,
        note(pres.note))),
    joy ? h('div', { class: 'joybox' },
      h('div', { class: 'grow' },
        h('p', { class: 'lbl', id: 'jc-l' }, 'Joy-Con'),
        group({ label: 'Joy-Con', value: set.joycon, onPick: (v) => patchDevice(d.address, { joycon: v }),
          options: [['pair', 'Together'], ['single', 'On its own']] }),
        note(single
          ? 'Each half is its own controller, held sideways: SL and SR become shoulder buttons. Each takes its own player slot.'
          : 'Both halves act as one Pro Controller, connected through one node or two.'),
        single ? null : partnerBox(st, d, set)),
      joyPic(single)) : null,
    buttonsPart(st, d, set, pres),
    isSound(d) ? null : h('h3', { class: 'h3 part' }, 'Fine adjustments'),
    isSound(d) ? null : h('div', { class: 'tuning' }, tuningBox(st, d, set, pres)),
    h('details', { class: 'techbox', 'data-key': 'tech-' + d.address }, h('summary', null, 'Technical details'),
      tech.map(([k, v]) => h('div', { class: 'between sm srow' }, h('span', { class: 'muted' }, k), h('span', { class: 'mono' }, v)))),
    usedBy(st, d),
    h('div', { class: 'actions' },
      h('button', { type: 'button', class: 'act', 'data-limited': '', disabled: !canRc || rcBusy, title: canRc ? RECONNECT_HINT : rcWhy,
        onclick: () => deviceAction(d.address, 'reconnect') }, 'Replug'),
      d.phone || isSound(d) ? null : h('button', { type: 'button', class: 'act', 'data-limited': '', disabled: !canRb || rbBusy, title: canRb ? RECONNECT_BT_HINT : rbWhy,
        onclick: () => deviceAction(d.address, 'reconnect-bluetooth') }, 'Reconnect Bluetooth'),
      d.phone ? null : h('button', { type: 'button', class: 'act', disabled: !canRb || dbBusy, title: canRb ? DISCONNECT_BT_HINT : rbWhy,
        onclick: () => deviceAction(d.address, 'disconnect-bluetooth') }, 'Disconnect Bluetooth'),
      d.phone ? (guest && !looksOnly() && !isLimited() ? h('button', { type: 'button', class: 'act danger right', onclick: () => { sendGuestAway(guest.id); location.hash = '#/devices'; } }, 'Send it away') : null) : askForget
        ? h('div', { class: 'confirm', role: 'alertdialog', 'aria-label': 'Forget ' + devLabel(d) + '?', 'aria-describedby': 'fg-why' },
          h('span', { id: 'fg-why' }, h('b', null, 'Forget ' + devLabel(d) + '? '), 'It will need pairing mode to connect again. Removed from every node on every server; one that’s off now is told when it’s back. Forget keeps its name, icon and settings, so it comes back as it was if you pair it again; Forget completely removes them too.'),
          h('button', { type: 'button', class: 'act danger', disabled: busy, onclick: async () => { const r = await forgetDevice(d.address); store.ui.confirmForget = null; if (r) location.hash = '#/devices'; else emit(); } }, 'Forget'),
          h('button', { type: 'button', class: 'act danger', disabled: busy, onclick: async () => { const r = await forgetDevice(d.address, true); store.ui.confirmForget = null; if (r) location.hash = '#/devices'; else emit(); } }, 'Forget completely'),
          h('button', { type: 'button', class: 'act', onclick: () => { store.ui.confirmForget = null; emit(); } }, 'Cancel'))
        : h('button', { type: 'button', class: 'act danger right', disabled: !canForget, title: canForget ? null : 'Needs a newer Blueteeth service',
          onclick: () => { store.ui.confirmForget = d.address; emit(); } },
          icon('M6 6l12 12M18 6 6 18', 14), 'Forget device…'),
      h('div', { class: 'rchints' },
        reconnectStatus(d),
        !d.connected ? h('p', { class: 'note nomar' }, 'Asleep: Replug and the Bluetooth buttons need it connected. Wake it, and it connects again.') : null,
        d.connected && !features.reconnect ? h('p', { class: 'note nomar' }, 'Replug and the Bluetooth buttons: ' + rcWhy + '.') : null,
        d.connected && canRc && !canRb && !d.phone ? h('p', { class: 'note nomar' }, 'Reconnect and Disconnect Bluetooth: ' + rbWhy + '.') : null,
        !canForget && !d.phone ? h('p', { class: 'note nomar' }, h('b', null, 'Forget: '), 'needs a newer Blueteeth service.') : null,
        d.phone ? note(RECONNECT_HINT.replace('Bluetooth stays connected', 'The phone stays connected')) : h('details', { class: 'techbox', 'data-key': 'rchelp-' + d.address }, h('summary', null, isSound(d) ? 'What Replug and Disconnect do' : 'What Replug, Reconnect and Disconnect do'),
          h('p', { class: 'note nomar' }, h('b', null, 'Replug: '), RECONNECT_HINT),
          isSound(d) ? null : h('p', { class: 'note nomar' }, h('b', null, 'Reconnect Bluetooth: '), RECONNECT_BT_HINT),
          h('p', { class: 'note nomar' }, h('b', null, 'Disconnect Bluetooth: '), isSound(d) ? 'Drops the Bluetooth link. Switch it off and on to connect again.' : DISCONNECT_BT_HINT)))));
}

// Forgotten devices whose name and settings are kept for if they're paired again.
function forgottenBox(st) {
  const kept = st.forgotten || [];
  if (!kept.length) return null;
  return h('details', { class: 'pad8 keptbox' },
    h('summary', { class: 'sm muted' }, 'Forgotten, settings kept (' + kept.length + ')'),
    note('Pair one of these again and its name, icon and settings come back.'),
    kept.map((f) => {
      const name = f.name || f.address;
      const said = store.saved['forgotten:' + f.address];
      return [h('div', { class: 'between sm srow', 'data-key': 'kept-' + f.address },
        h('span', { class: 'iconrow' }, deviceIcon({ name: f.name || '' }, 18, f), h('span', { class: 'wrapany' }, name)),
        store.ui.dropAsk === f.address
          ? confirmBox({ id: 'drop-' + f.address, title: 'Remove what’s kept for ' + name + '?', why: 'Its name, icon and settings are deleted: pairing it again starts fresh.', yes: 'Remove',
            onYes: () => { store.ui.dropAsk = null; dropForgotten(f.address); }, onNo: () => { store.ui.dropAsk = null; emit(); } })
          : h('button', { type: 'button', class: 'act sm', 'aria-label': 'Remove what’s kept for ' + name, onclick: () => { store.ui.dropAsk = f.address; emit(); } }, 'Remove…')),
      said?.state === 'error' ? errorLine('Couldn’t remove it', said.msg, 'Try again.') : null];
    }));
}

// On a phone the list and one device take turns (app.css .split): this goes back to the list.
const backLink = () => h('a', { class: 'back', href: '#/devices' }, '← All devices');

export default function devices({ route, chip }) {
  const st = store.state;
  const weakDbm = weakLevel(store.settings);
  const all = visibleDevices(st);
  // The half of a pair that isn't listed opens the pair.
  const half = st.devices.find((d) => d.address === route.arg);
  const cur = all.find((d) => d.address === route.arg) || (half && all.find((d) => d.address === half.pair_with)) || null;

  const end = cur || !/^(tv|con|node):/.test(route.arg || '') ? null : endOf(st, route.arg);
  const places = isLimited() ? [] : ends(st);
  const arg = route.arg === 'places' ? null : route.arg;

  const list = h('section', { class: 'panel listp' + (arg ? '' : ' c-tr'), 'aria-labelledby': 'list-h' },
    h('div', { class: 'between wrap dhead' }, h('h1', { id: 'list-h', class: 'h1' }, 'Devices'), chip(),
      looksOnly() || isLimited() ? null : h('a', { class: 'pri right', href: '#/pair' }, icon('M12 5v14M5 12h14', 16), 'Pair a device')),
    deviceTable(st, all, cur ? cur.address : end?.id, weakDbm),
    forgottenBox(st),
    isLimited() ? null : h('section', { id: 'sec-places', class: 'endsbox', 'aria-labelledby': 'ends-h' },
      h('div', { class: 'between wrap dhead' }, h('h2', { id: 'ends-h', class: 'h2' }, 'TVs and consoles')),
      places.length ? endsTable(st, end?.id) : h('p', { class: 'sm muted pad8' }, 'None yet. A controller can also play on a TV box, a Nintendo Switch or another console. ',
        isAdmin() ? [linkTo('#/pair/tv', 'Pair a TV', 'Devices'), ' or ', linkTo('#/pair/console', 'a console', 'Devices'), '.'] : null)));

  const gone = /^(tv|con|node):/.test(arg || '') ? 'This TV or console isn’t here any more.' : 'No device with address ' + arg + '. It may have been forgotten.';
  const side = cur ? detail(st, cur, st.features || {}, weakDbm)
    : end ? endPage(st, end)
    : arg ? h('section', { class: 'panel c-tr detail' }, backLink(), h('div', { class: 'between' }, notice(gone), closeButton())) : null;

  return h('main', { class: 'main split devs' + (arg ? ' picked' : '') }, h('div', { class: 'row grow' }, list, side));
}
