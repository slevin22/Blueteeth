import { store, emit, patchSettings, setNodeWifi, forgetNodeWifi, scanNodeWifi, showSetupNetwork, updateNode, setNodeBluetooth, setNodeSettings, nodeAction, useSharedIdentity, isLimited, isAdmin, LAN, wantAdapters, useAdapter, removeAdapter, adapterRun } from '../api.js';
import { removeNode, borrowNode, setNodeSolo, wakeSwitch } from '../api.js';
import { roomChoices, spent, h, mark, notice, num, triIcon, group, choose, field, slider, dbm, savedBadge, nodeOf, realNodes, badInput, inputNote, confirmBox, errorLine, saveFailed, refusal, nodeLabel, andList, progressBar, visibleDevices, consoles } from '../dom.js';
import { consoleText } from '../places.js';
import { nodeIcon } from '../icons.js';
import { nodeLookBox } from '../looks.js';
import { presets, presetOf, presetText, presetLimit, shownBy, optionFields, optionsOf } from './consoles.js';
import { changesOverWifi, changeOne } from '../node-wifi.js';
import { wifiInfo, linkName, offlineText, isSoftware, seenLine, seenShort, typicalMs, delayTitle, recentStutter, stutterShort, stutterParagraphs } from '../wifi.js';

export function newestFirmware(st) {
  const v = (x) => String(x || '0').split('.').map((n) => parseInt(n, 10) || 0);
  let best = st.firmware_available || null;
  for (const n of st.nodes) if (n.firmware && (!best || cmp(v(n.firmware), v(best)) > 0)) best = n.firmware;
  return best;
}
// The firmware the service would install on this node: its board's (the Pico 2 W and Pico W have their own builds).
export function availFor(st, n) { return n.firmware_available !== undefined ? n.firmware_available : st.firmware_available; }
// Whether the node's board takes updates over its link (not the Pico W: USB drive only).
export function boardUpdates(n) { return !n.board || n.board.updates !== false; }
export function cmp(a, b) { for (let i = 0; i < 3; i++) { const d = (a[i] || 0) - (b[i] || 0); if (d) return d; } return 0; }
export function isOlder(fw, newest) { if (!fw || !newest) return false; const v = (x) => x.split('.').map((n) => parseInt(n, 10) || 0); return cmp(v(fw), v(newest)) < 0; }

// The first node firmware that can update itself over its link.
const OTA_FIRMWARE = '0.9.0';
// The first that goes back to older firmware when asked, and the oldest it goes back to
// (older takes unsigned updates); the service and the node hold the same rules.
const GO_BACK_FIRMWARE = '0.11.25';
const GO_BACK_FLOOR = '0.11.13';
const RUNNING = ['sending', 'verifying', 'restarting', 'confirming'];
// Whether this window can update a node: it's behind what this PC has for its board, and takes it over its link.
export function canUpdate(st, n) {
  const avail = availFor(st, n);
  return !!st.features?.ota && !isSoftware(n) && n.plugged_in && !!avail && isOlder(n.firmware, avail) && boardUpdates(n) && !isOlder(n.firmware, OTA_FIRMWARE);
}
// Those that can be updated now: not already updating, and with the key their firmware asks for.
export function updatable(st) {
  const key = st.firmware_signing;
  return realNodes(st).filter((n) => canUpdate(st, n) && !RUNNING.includes(n.update?.state) && !(key && !key.key && !isOlder(n.firmware, key.first_signed)));
}
// The first node firmware that can switch its Bluetooth off.
const BLUETOOTH_FIRMWARE = '0.9.2';

// A node's update as the window shows it: the state from the service, or the request still on its way.
// -> { state, percent, version, text, kind: 'busy' | 'ok' | 'bad' | null }
export function updateInfo(st, n) {
  const local = store.ui.update[n.serial];
  const u = n.update || { state: 'idle', percent: 0 };
  const to = u.version || availFor(st, n);
  if (local && local.state === 'starting') return { state: 'starting', percent: 0, text: 'Starting the update…', kind: 'busy' };
  if (local && local.state === 'error') return { state: 'error', percent: 0, text: refusal(local.msg), kind: 'bad' };
  const b = n.borrow;
  const home = b && b.server;
  if (b) switch (b.state) {
    case 'coming': return { state: 'borrowing', percent: 0, text: 'Coming over from ' + home + '… Its devices drop meanwhile.', kind: 'busy' };
    case 'returning': return { state: 'borrowing', percent: 100, text: (b.error ? 'Not updated. ' + sentence(b.error) : 'Updated to ' + b.version + '.') + ' Going back to ' + home + '…', kind: 'busy' };
    case 'failed': return { state: 'failed', percent: 0, text: 'Not updated. ' + sentence(b.error) + (b.stayed ? ' It’s still on this PC.' : ''), kind: 'bad' };
    case 'done': return { state: 'done', percent: 100, text: 'Updated to ' + b.version + (b.stayed ? '. It couldn’t go back to ' + home + ', so it’s still on this PC.' : ', and back on ' + home + '.'), kind: 'ok' };
    default: break; // updating: the update says how far it is
  }
  switch (u.state) {
    case 'sending': return { state: u.state, percent: u.percent, text: 'Sending firmware ' + to + '…', kind: 'busy' };
    case 'verifying': return { state: u.state, percent: 100, text: 'Sent. The node is checking the firmware…', kind: 'busy' };
    case 'restarting': return { state: u.state, percent: 100, text: 'The node is restarting into ' + to + '. Its devices drop for a few seconds.', kind: 'busy' };
    case 'confirming': return { state: u.state, percent: 100, text: 'Confirming… The node is back on ' + to + ' and has about a minute to keep it, or it goes back to the old firmware.', kind: 'busy' };
    case 'done': return n.newer_here ? { state: 'idle', percent: 0, text: null, kind: null } : { state: u.state, percent: 100, text: 'Updated to ' + to + '.', kind: 'ok' };
    case 'failed': return { state: u.state, percent: 0, text: 'Update failed. ' + (u.error || 'Try again.') + (u.error && !/[.!?]$/.test(u.error) ? '.' : ''), kind: 'bad' };
    default: return { state: 'idle', percent: 0, text: null, kind: null };
  }
}

// Its text with the percent sent, which isn't read out each time it changes (the bar says it when asked).
export const updateText = (u) => [u.text, u.state === 'sending' ? h('span', { 'aria-hidden': 'true' }, ' ' + u.percent + ' %') : null];

// A node's Bluetooth switch as the window shows it.
// -> { wanted, enabled (true | false | null), unsupported, off (it is or will be off), waiting }
export function bluetoothInfo(n) {
  const bt = { ...(n.bluetooth || { enabled: null, wanted: true, supported: null }) };
  // Shown as pressed at once: the choice just made counts until the state says so (a node on another server
  // reaches it with the next shared status, up to a few seconds later).
  const pending = store.ui.bluetooth[n.serial];
  if (pending && typeof pending.enabled === 'boolean') {
    if (pending.enabled === bt.wanted || (pending.state !== 'sending' && Date.now() - pending.at > 8000)) {
      if (pending.state !== 'sending') store.ui.bluetooth[n.serial] = undefined;
    } else bt.wanted = pending.enabled;
  }
  const unsupported = bt.supported === false || (!!n.firmware && isOlder(n.firmware, BLUETOOTH_FIRMWARE));
  const enabled = unsupported ? null : bt.enabled;
  const waiting = !unsupported && enabled !== bt.wanted && !(enabled === null && bt.wanted);
  const off = !unsupported && (enabled === false || !bt.wanted);
  return { wanted: bt.wanted, enabled, unsupported, off, waiting };
}

function card(st, n, sel) {
  const on = n.serial === sel;
  const bt = st.features?.node_bluetooth ? bluetoothInfo(n) : null;
  const avail = availFor(st, n); // the firmware for this node's own board
  const old = isOlder(n.firmware, avail);
  const slots = Array.from({ length: n.max_devices || 5 }, (_, i) => i);
  const text = n.plugged_in ? n.devices + ' of ' + n.max_devices + ' device slots in use' : offlineText(n);
  const kv = [
    ['Firmware', n.firmware ? (old ? n.firmware + ' ▲ older' : n.firmware) : '—', old ? 'changed' : ''],
    // The delay of the last minute; a node an older server holds has no such figures, and shows its round trip as before.
    // Two rows of one figure each: on one row it wrapped at times, and moved everything below.
    ...(n.delay !== undefined
      ? [['Delay', n.plugged_in ? num(typicalMs(n), 'ms') : '—', '', delayTitle(n)],
        ['Worst', n.plugged_in && n.delay ? num(n.delay.worst_ms, 'ms') : '—', '', delayTitle(n)]]
      : [[n.link === 'wifi' ? 'Wi-Fi round trip' : 'USB round trip', n.plugged_in ? num(n.round_trip_ms, 'ms') : '—']]),
  ];
  const id = st.features?.identity ? n.identity : null;
  if (id) kv.push([id.shared === false ? 'Own address' : 'Bluetooth', id.address, id.shared === false ? 'changed' : '']);
  // A link with a short name: the whole card read out would be far too long (the details follow it).
  const label = nodeLabel(n) + ', ' + (n.held_by ? 'held by ' + n.held_by.name + ', ' : '') + (n.plugged_in ? linkName(n) + ', ' + text : offlineText(n)) + (old && boardUpdates(n) ? ', firmware update available' : '');
  return h('a', { class: 'ncard' + (on ? ' sel' : '') + (bt && bt.off ? ' btoff' : ''), href: '#/nodes/' + encodeURIComponent(n.serial), 'aria-current': on ? 'true' : null, 'aria-label': label,
    onclick: () => { store.ui.node = n.serial; } },
    h('span', { class: 'inl' }, mark(n.plugged_in ? 'nodeok' : 'nodeoff'), nodeIcon(n.serial, 20), h('span', { class: 'h2' }, nodeLabel(n)),
      bt && bt.off ? h('span', { class: 'pill btbadge' }, bt.enabled === false ? 'Bluetooth off' : 'Bluetooth off soon') : null),
    h('span', { class: 'sm muted' }, 'Serial …' + n.serial.slice(-8) + ' · ' + linkName(n)),
    // Clusters: a node another server holds; changes made here are passed on to it.
    n.held_by ? h('span', { class: 'sm muted' }, 'Held by ' + n.held_by.name) : null,
    h('span', { class: 'slotbar', role: 'img', 'aria-label': text }, slots.map((i) => h('span', { class: i < n.devices ? 'u' : '' }))),
    h('span', { class: 'sm muted' }, text),
    seenShort(n) ? h('span', { class: 'sm muted wrapany' }, seenShort(n)) : null,
    st.features?.wifi_setup && !isSoftware(n) ? h('span', { class: 'sm ' + (wifiInfo(n).kind === 'bad' ? 'bad' : 'muted') }, wifiInfo(n).text) : null,
    h('span', { class: 'kvs' }, kv.map(([k, v, c, t]) => [h('span', { class: 'muted' }, k), h('span', { class: 'mono ' + (c || ''), title: t || null }, v)])),
    // The line is there on every Wi-Fi node, so a stutter doesn't move what is below.
    recentStutter(n, 600) ? h('span', { class: 'sm warnv inl' }, triIcon(12), stutterShort(n.stutter))
      : n.link === 'wifi' && n.delay !== undefined ? h('span', { class: 'sm', 'aria-hidden': 'true' }, '\u00a0') : null,
    st.features?.ota ? cardUpdate(st, n) : null,
    id && id.shared === false ? h('span', { class: 'sm bad' }, 'Own address: not the shared Bluetooth address') : null);
}

// Home: connected nodes that stay on their own Bluetooth address. A server before 0.9.8 doesn't say `own_address`.
export function ownAddressNotice(st) {
  const own = realNodes(st).filter((n) => n.plugged_in && n.identity && (n.identity.own_address ?? (n.identity.shared === false && !n.identity.pushing)));
  if (!st.features?.identity || !own.length) return null;
  const link = (n) => h('a', { class: 'link', href: '#/nodes/' + encodeURIComponent(n.serial), onclick: () => { store.ui.node = n.serial; } }, nodeLabel(n));
  return h('div', { class: 'notice warn', role: 'note', 'data-key': 'own-address' }, triIcon(14),
    h('span', null, own.map((n, i) => [i ? (i === own.length - 1 ? ' and ' : ', ') : null, link(n)]),
      own.length === 1 ? ' uses its own Bluetooth address, not the shared one. Devices paired on other nodes can’t connect to it. Open it to give it the shared address.'
        : ' use their own Bluetooth addresses, not the shared one. Devices paired on other nodes can’t connect to them. Open each to give it the shared address.'));
}

// The node's Bluetooth address, and whether it's the shared one every node uses. Shown only for nodes that report
// it (firmware 0.10.1 and later).
function identitySection(st, n) {
  const id = n.identity;
  if (!id) return null;
  const ui = store.ui;
  const act = store.saved['identity:' + n.serial];
  const ask = ui.identityAsk === n.serial;
  let status = null;
  if (act && act.state === 'error') status = errorLine('Couldn’t give it the shared address', act.msg, 'Check that the node is connected, then try again.');
  else if (id.pushing || (act && act.state === 'saving')) status = h('p', { class: 'sm muted', role: 'status' }, 'Giving it the shared Bluetooth address… Its Bluetooth restarts, so its devices drop for a moment.');
  else if (id.push && id.push.status === 'busy') status = h('p', { class: 'sm muted', role: 'status' }, 'It is pairing a device. It gets the shared Bluetooth address when that ends.');
  else if (id.push && id.push.status === 'stored' && !id.shared) status = h('p', { class: 'sm muted', role: 'status' }, 'Stored. It takes the shared Bluetooth address when its Bluetooth is switched on.');
  // Stored, but the node reports another address still: a software node's adapter takes a few seconds to change.
  else if (id.push && id.push.status === 'applied' && id.shared === false) {
    status = id.own_address
      ? h('p', { class: 'sm bad', role: 'alert' }, 'The node stored the shared address, but still uses its own. Try again. If that doesn’t help, unplug it and plug it in again.')
      : h('p', { class: 'sm muted', role: 'status' }, 'Changing to the shared Bluetooth address…');
  } else if (id.push && id.push.status === 'refused') status = h('p', { class: 'sm bad', role: 'alert' }, 'The node couldn’t store the shared Bluetooth address. Try again, or restart it.');
  let body;
  if (id.shared === true) {
    body = h('p', { class: 'sm strong' }, 'Shared Bluetooth address. Devices paired through any node connect here too.');
  } else if (id.shared === null) {
    body = h('p', { class: 'sm muted' }, 'Blueteeth doesn’t have the shared Bluetooth address yet. It takes it from the first node that has one.');
  } else if (id.own_bonds === 0 && !id.own_address) {
    body = h('p', { class: 'sm muted' }, 'Own address for now. Blueteeth gives it the shared one by itself.');
  } else {
    const name = n.name || 'this node';
    body = [
      notice('Own address: it doesn’t use the shared Bluetooth address, so devices paired on other nodes can’t connect to it.', 'info'),
      ask
        ? confirmBox({ id: 'idn-' + n.serial, title: 'Use the shared Bluetooth address on ' + name + '?', why: 'Devices paired only on this node will need pairing again.', yes: 'Use the shared address',
          onYes: () => { ui.identityAsk = null; useSharedIdentity(n.serial); }, onNo: () => { ui.identityAsk = null; emit(); } })
        : h('div', { class: 'wrap gap8' },
          h('button', { type: 'button', class: 'act solid', disabled: !n.plugged_in || id.pushing, onclick: () => { ui.identityAsk = n.serial; emit(); } }, 'Use the shared address…'),
          h('span', { class: 'sm muted' }, n.plugged_in ? 'Devices paired only on this node will need pairing again.' : 'Connect the node first. Devices paired only on it will need pairing again.')),
    ];
  }
  return h('div', { class: 'wifibox', 'data-key': 'id-' + n.serial, 'aria-labelledby': 'id-h' },
    h('h3', { id: 'id-h', class: 'h3' }, 'Bluetooth address'),
    h('div', { class: 'wifist' }, h('span', { class: 'mono' }, id.address),
      id.address !== id.factory ? h('span', { class: 'sm muted' }, 'own address: ' + id.factory) : null),
    body, status);
}

// The card's short update line: a bar while sending, then how it went.
function cardUpdate(st, n) {
  const u = updateInfo(st, n);
  if (!u.text || u.state === 'error') return null;
  const words = { starting: 'Starting update…', sending: 'Updating… ' + u.percent + ' %', verifying: 'Checking firmware…', restarting: 'Restarting…', confirming: 'Confirming…', done: u.text, failed: 'Update failed' };
  return h('span', { class: 'cardupd' },
    u.state === 'sending' ? progressBar(u.percent, 'Firmware sent') : null,
    h('span', { class: 'sm ' + (u.kind === 'bad' ? 'bad' : 'muted') }, words[u.state] || u.text));
}


// An update with devices connected (they drop while it restarts) asks first, inline, like Forget and
// Restart. Used here and on the Firmware page.
export function updateButton(n, label, busy) {
  const risky = n.devices > 0;
  return h('button', { type: 'button', class: 'act solid', disabled: busy,
    onclick: () => { if (risky) { store.ui.updateAsk = n.serial; emit(); } else updateNode(n.serial); } }, label + (risky ? '…' : ''));
}
// This PC has newer firmware than the server the node is connected to: what to do about it, and an offer to
// take the node for the update. Null when there's nothing to say.
export function borrowOffer(n) {
  const newer = n.newer_here;
  const going = n.borrow && ['coming', 'updating', 'returning'].includes(n.borrow.state);
  if (!newer || going || store.ui.update[n.serial]?.state === 'starting') return null;
  const holder = n.held_by.name;
  const name = nodeLabel(n);
  if (store.ui.borrowAsk === n.serial) return confirmBox({ id: 'brw-' + n.serial, title: 'Take ' + name + ' from ' + holder + ' to update it?', yes: 'Take and update',
    why: 'It comes over to this PC, gets ' + newer.version + ' and goes back to ' + holder + '. That takes a few minutes. Its devices drop when it moves and when it restarts, and may reconnect through another node meanwhile.',
    onYes: () => { store.ui.borrowAsk = null; borrowNode(n.serial); }, onNo: () => { store.ui.borrowAsk = null; emit(); } });
  return h('div', { class: 'offer' },
    h('p', { class: 'sm muted nomar' }, 'It’s connected to ' + holder + ', which doesn’t have ' + newer.version + ' yet. Update Blueteeth on ' + holder + (newer.why_not ? '. ' + sentence(newer.why_not) : ', or take the node for a few minutes.')),
    newer.why_not ? null : h('button', { type: 'button', class: 'act topgap12', onclick: () => { store.ui.borrowAsk = n.serial; emit(); } }, 'Take it to update…'));
}
const sentence = (t) => (/[.!?]$/.test(t) ? t : t + '.');

export function updateAsk(st, n) {
  if (store.ui.updateAsk !== n.serial) return null;
  const name = n.name || 'this node';
  const wifi = n.link === 'wifi';
  const why = [];
  if (n.devices > 0) why.push('Its ' + (n.devices === 1 ? 'device drops' : n.devices + ' devices drop') + ' for a few seconds while it restarts, and may reconnect through another node meanwhile.');
  return confirmBox({ id: 'upd-' + n.serial, title: 'Update ' + name + ' to ' + availFor(st, n) + (wifi ? ' over Wi-Fi' : '') + '?', why: why.join(' '), yes: wifi ? 'Update over Wi-Fi' : 'Update',
    onYes: () => { store.ui.updateAsk = null; updateNode(n.serial); }, onNo: () => { store.ui.updateAsk = null; emit(); } });
}

// Going back to the older firmware this PC has: always asked first.
function backAsk(st, n) {
  if (store.ui.backAsk !== n.serial) return null;
  const name = n.name || 'this node';
  const avail = availFor(st, n);
  const wifi = n.link === 'wifi';
  const why = ['It replaces ' + n.firmware + ' with older firmware: fixes and features added since ' + avail + ' stop working on this node until you update it again.'];
  if (n.devices > 0) why.push('Its ' + (n.devices === 1 ? 'device drops' : n.devices + ' devices drop') + ' for a few seconds while it restarts, and may reconnect through another node meanwhile.');
  return confirmBox({ id: 'back-' + n.serial, title: 'Go back to ' + avail + ' on ' + name + '?', why: why.join(' '), yes: 'Go back to ' + avail,
    onYes: () => { store.ui.backAsk = null; updateNode(n.serial, true); }, onNo: () => { store.ui.backAsk = null; emit(); } });
}

// Firmware: the version, the update button when the service has a newer one (or going back,
// asked first, when the node's is newer), progress and the result.
function updateSection(st, n) {
  const avail = boardUpdates(n) ? availFor(st, n) : null;
  const u = updateInfo(st, n);
  const running = u.state === 'starting' || RUNNING.includes(u.state);
  const newer = !!avail && isOlder(n.firmware, avail);
  const tooOld = !!n.firmware && isOlder(n.firmware, OTA_FIRMWARE);
  const back = !!avail && !!n.firmware && isOlder(avail, n.firmware);
  const belowFloor = back && isOlder(avail, GO_BACK_FLOOR);
  const canBack = back && !belowFloor && !isOlder(n.firmware, GO_BACK_FIRMWARE);
  let status = 'Firmware ' + (n.firmware || 'not known yet');
  if (avail && !newer && !back && n.firmware && !n.newer_here) status += ' · up to date';
  if (back) status += ' · newer than this PC’s ' + avail;
  if (n.board) status += ' · ' + n.board.name;
  return h('div', { class: 'wifibox', 'data-key': 'fw-' + n.serial, 'aria-labelledby': 'fw-h' },
    h('h3', { id: 'fw-h', class: 'h3' }, 'Firmware'),
    h('div', { class: 'wifist' }, h('span', { class: newer ? 'strong' : 'muted' }, status),
      newer || n.newer_here ? h('span', { class: 'mono sm changed' }, '▲ ' + (n.newer_here?.version || avail) + (n.newer_here ? ' on this PC' : ' available')) : null),
    borrowOffer(n),
    // A Pico W: no updates over the link, and why (greyed out rather than hidden).
    isSoftware(n) ? h('p', { class: 'sm muted' }, n.board.why) : null,
    !boardUpdates(n) && !isSoftware(n) ? h('div', { class: 'wrap gap8' }, h('button', { type: 'button', class: 'act', disabled: true, title: n.board.why }, 'Update'), h('span', { class: 'sm muted' }, n.board.why)) : null,
    boardUpdates(n) && !avail ? h('p', { class: 'sm muted' }, 'No node firmware ' + (n.board ? 'for the ' + n.board.name + ' ' : '') + 'to install on this PC.') : null,
    newer && !n.plugged_in ? notice('Connect the node, by USB or Wi-Fi, to update it.', 'info') : null,
    newer && n.plugged_in && tooOld ? notice('This node’s firmware can’t update itself. Flash ' + OTA_FIRMWARE + ' or later by USB once (see the Firmware page); after that, updates come from here.', 'info') : null,
    newer && n.plugged_in && !tooOld && st.firmware_signing && !st.firmware_signing.key && !isOlder(n.firmware, st.firmware_signing.first_signed) ? notice('Make a signing key first: run `' + st.firmware_signing.command + '` on this PC. This node takes only updates signed by it.', 'warn') : null,
    newer && n.plugged_in && !tooOld ? (updateAsk(st, n) || h('div', { class: 'wrap gap8' },
      updateButton(n, 'Update to ' + avail, running),
      h('span', { class: 'sm muted' }, 'Over ' + linkName(n) + '. Controllers stay connected while it sends, then drop for a few seconds while the node restarts.'))) : null,
    back && n.plugged_in && !canBack ? h('p', { class: 'sm muted' }, belowFloor
      ? 'Nodes don’t go back to ' + avail + ' from here: firmware older than ' + GO_BACK_FLOOR + ' takes unsigned updates.'
      : 'Going back to ' + avail + ' from here needs node firmware ' + GO_BACK_FIRMWARE + ' or later. You can still flash it by USB drive (see the Firmware page).') : null,
    back && n.plugged_in && canBack ? (backAsk(st, n) || h('div', { class: 'wrap gap8' },
      h('button', { type: 'button', class: 'act', disabled: running, onclick: () => { store.ui.backAsk = n.serial; emit(); } }, 'Go back to ' + avail + '…'),
      h('span', { class: 'sm muted' }, 'Installs the older firmware this PC has. You’re asked to confirm first.'))) : null,
    u.state === 'sending' ? progressBar(u.percent, 'Firmware sent') : null,
    u.text ? h('p', { class: 'sm ' + (u.kind === 'bad' ? 'bad' : u.kind === 'ok' ? 'strong' : 'muted'), role: u.kind === 'bad' ? 'alert' : 'status' }, updateText(u)) : null);
}

// Bluetooth on or off for the whole node; the service remembers it and the node keeps it across restarts.
const andNames = (list) => andList(list.map(nodeLabel));


function bluetoothSection(st, n) {
  const bt = bluetoothInfo(n);
  const local = store.ui.bluetooth[n.serial];
  const sending = !!(local && local.state === 'sending');
  const ask = store.ui.btAsk === n.serial;
  const askSolo = store.ui.soloAsk === n.serial;
  // Solo: Bluetooth on here and off on every other node (of every server), so devices connect only through this one.
  // It lies over the nodes' own settings: any other choice, on any node, ends it and those count again.
  const others = (st.nodes || []).filter((o) => o.serial !== n.serial && o.link !== 'computer' && !bluetoothInfo(o).unsupported);
  const othersOn = others.filter((o) => bluetoothInfo(o).wanted);
  // Nodes too old to turn Bluetooth off still take devices while soloing.
  const stuck = (st.nodes || []).filter((o) => o.serial !== n.serial && o.link !== 'computer' && bluetoothInfo(o).unsupported);
  const soloing = (st.nodes || []).find((o) => o.solo) || null;
  const solo = !!n.solo;
  const dropping = othersOn.reduce((sum, o) => sum + (o.plugged_in ? o.devices || 0 : 0), 0);
  const goSolo = () => { store.ui.soloAsk = null; setNodeSolo(n.serial, true); };
  const endSolo = () => { store.ui.soloAsk = null; setNodeSolo(n.serial, false); };
  // Off with devices connected through it disconnects them: ask first.
  const pick = (v) => {
    if (askSolo || ask) { store.ui.soloAsk = store.ui.btAsk = null; emit(); } // another choice answers the question
    if (v === 'solo') {
      if (solo ? n.bluetooth_set === false && n.plugged_in && n.devices > 0 : dropping > 0) { store.ui.soloAsk = n.serial; emit(); return; }
      if (solo) endSolo(); else goSolo();
      return;
    }
    if ((v === 'on') === bt.wanted && !soloing) return;
    if (v === 'off' && n.plugged_in && n.devices > 0) { store.ui.btAsk = n.serial; emit(); return; }
    setNodeBluetooth(n.serial, v === 'on');
  };
  const name = n.name || 'this node';
  const confirmSolo = askSolo && solo ? confirmBox({ id: 'solo-' + n.serial, title: 'Stop soloing ' + name + '?', yes: 'Stop soloing',
    why: 'Its Bluetooth was off before, so it goes off again and the ' + (n.devices === 1 ? 'device' : n.devices + ' devices') + ' connected through it disconnect now. Choose On to keep it on.',
    onYes: endSolo, onNo: () => { store.ui.soloAsk = null; emit(); } }) : askSolo ? confirmBox({ id: 'solo-' + n.serial, title: 'Solo ' + name + '?', yes: 'Solo',
    why: 'Bluetooth goes off on ' + (othersOn.length === 1 ? (othersOn[0].name || 'the other node') : othersOn.length + ' other nodes') + ', and the ' + (dropping === 1 ? 'device' : dropping + ' devices') + ' connected through ' + (othersOn.length === 1 ? 'it' : 'them') + ' disconnect now.',
    onYes: goSolo, onNo: () => { store.ui.soloAsk = null; emit(); } }) : null;
  const confirm = ask ? confirmBox({ id: 'bt-' + n.serial, title: 'Turn Bluetooth off on ' + name + '?', yes: 'Turn off', no: 'Keep it on',
    why: 'The ' + (n.devices === 1 ? 'device' : n.devices + ' devices') + ' connected through it disconnect now, and no controllers connect through it until you turn it back on.',
    onYes: () => { store.ui.btAsk = null; setNodeBluetooth(n.serial, false); }, onNo: () => { store.ui.btAsk = null; emit(); } }) : null;
  let status = null;
  if (local && local.state === 'error') status = errorLine('Couldn’t change its Bluetooth', local.msg, 'Check that the node is connected, then try again.');
  else if (sending) status = h('p', { class: 'sm muted', role: 'status' }, 'Saving…');
  else if (bt.waiting) status = h('p', { class: 'sm muted', role: 'status' }, 'Waiting for the node…' + (n.plugged_in ? '' : ' It changes when the node next connects.'));
  else if (bt.enabled === false) status = h('p', { class: 'sm strong', role: 'status' }, 'The node has Bluetooth off.');
  const drops = bt.wanted && n.plugged_in && n.devices > 0
    ? ' Turning it off disconnects the ' + (n.devices === 1 ? 'device' : n.devices + ' devices') + ' connected through it now.' : '';
  return h('div', { class: 'wifibox', 'data-key': 'bt-' + n.serial, 'aria-labelledby': 'bt-h' },
    h('h3', { id: 'bt-h', class: 'h3' }, 'Bluetooth'),
    group({ label: 'Bluetooth', disabled: bt.unsupported || sending, value: solo ? 'solo' : bt.wanted ? 'on' : 'off', onPick: pick,
      options: others.length ? [['on', 'On'], ['off', 'Off'], ['solo', 'Solo']] : [['on', 'On'], ['off', 'Off']] }),
    confirm,
    confirmSolo,
    h('p', { class: 'sm muted' }, 'Off: no controllers connect through this node. It stays off after restarts.' + drops +
      (others.length ? ' Solo: on here and off on every other node, so devices connect only through this one.' : '')),
    soloing ? h('p', { class: 'sm muted', role: 'status' }, solo ? 'Soloing. Click Solo again, or On, to put the other nodes back as they were.'
      : nodeLabel(soloing) + ' is soloing, so this one is off. On or Off here ends that and puts the other nodes back as they were.') : null,
    solo && stuck.length ? h('p', { class: 'sm bad', role: 'status' }, andNames(stuck) + ' can’t' +
      ' turn Bluetooth off (firmware before ' + BLUETOOTH_FIRMWARE + '), so devices may still connect through ' + (stuck.length === 1 ? 'it' : 'them') + '.') : null,
    bt.unsupported ? notice('Needs node firmware ' + BLUETOOTH_FIRMWARE + ' — update it from the Firmware page.', 'info') : null,
    status);
}

// 1 to 4 bars for a signal in dBm.
function bars(rssi) {
  const on = rssi == null ? 0 : rssi >= -55 ? 4 : rssi >= -67 ? 3 : rssi >= -78 ? 2 : 1;
  return h('span', { class: 'sigbars', role: 'img', 'aria-label': 'Signal ' + on + ' of 4' }, [1, 2, 3, 4].map((i) => h('span', { class: i <= on ? 'u' : '' })));
}

// The scan button and its results: clicking a network fills in the form, whose fields are `id`-ssid and `id`-pw.
// key: whose choice it is in ui.wifiPick. before: what goes in front of the button.
export function scanBox(n, blocked, { id = 'wf', key = n.serial, before = null } = {}) {
  const ui = store.ui;
  const scan = n.wifi_scan;
  const local = ui.wifiScan[n.serial];
  const scanning = (local && local.state === 'starting') || !!(scan && scan.scanning);
  const tooOld = isOlder(n.firmware, '0.8.3');
  const pick = (net) => {
    const sEl = document.getElementById(id + '-ssid');
    const pEl = document.getElementById(id + '-pw');
    if (sEl) sEl.value = net.ssid;
    ui.wifiPick[key] = { ssid: net.ssid, secured: net.secured };
    emit();
    if (pEl && net.secured) pEl.focus();
  };
  const nets = scan && scan.networks || [];
  const picked = ui.wifiPick[key];
  let status = null;
  if (local && local.state === 'error') status = errorLine('Couldn’t look for networks', local.msg, 'Try again, or type the network’s name.');
  else if (scanning) status = h('p', { class: 'sm muted', role: 'status' }, 'Scanning… (2.4 GHz networks only)');
  else if (scan && scan.ok === false) status = h('p', { class: 'sm bad', role: 'alert' }, 'The node couldn’t scan. Try again.');
  else if (scan && !nets.length) status = h('p', { class: 'sm muted', role: 'status' }, 'No networks found. The node only sees 2.4 GHz networks.');
  return h('div', { class: 'scanbox' },
    h('div', { class: 'wrap gap8' }, before,
      h('button', { type: 'button', class: 'act solid', disabled: blocked || scanning || tooOld, onclick: () => { scanNodeWifi(n.serial); } }, 'Scan for networks'),
      tooOld ? h('span', { class: 'sm muted' }, 'Update the node to firmware 0.8.3 to scan.') : null),
    status,
    nets.length ? h('ul', { class: 'netlist', 'aria-label': 'Networks found, strongest first' },
      nets.map((net) => h('li', null,
        h('button', { type: 'button', class: 'netrow' + (picked && picked.ssid === net.ssid ? ' sel' : ''), disabled: blocked, onclick: () => pick(net) },
          h('span', { class: 'netname' }, net.ssid),
          bars(net.rssi),
          h('span', { class: 'mono sm muted' }, dbm(net.rssi)),
          net.secured ? h('span', { class: 'lock', role: 'img', 'aria-label': 'Secured', title: 'Secured' }, '🔒') : h('span', { class: 'sm muted' }, 'open'))))) : null,
    picked && !picked.secured ? h('p', { class: 'sm muted', role: 'status' }, picked.ssid + ' is an open network: no password needed.') : null);
}

function wifiSection(st, n) {
  const set = store.settings;
  const info = wifiInfo(n);
  const ui = store.ui;
  const sent = ui.wifi[n.serial];
  const open = ui.wifiForm === n.serial;
  const onWifi = n.link === 'wifi';
  const stale = !n.wifi;
  const busy = sent && sent.state === 'sending';
  const blocked = onWifi || !n.plugged_in || stale || busy;
  const configured = !!(n.wifi && n.wifi.configured);
  const joining = n.wifi && (n.wifi.state === 'joining' || n.wifi.state === 'no_address');

  const submit = async (e) => {
    e.preventDefault();
    const sEl = document.getElementById('wf-ssid');
    const pEl = document.getElementById('wf-pw');
    const ssid = sEl ? sEl.value.trim() : '';
    const pw = pEl ? pEl.value : '';
    if (pEl) pEl.value = ''; // gone from the page before anything is sent
    if (!ssid) { ui.wifi[n.serial] = { state: 'error', msg: 'Type the network name.', at: Date.now() }; emit(); return; }
    if (new TextEncoder().encode(ssid).length > 32) { ui.wifi[n.serial] = { state: 'error', msg: 'A network name is at most 32 bytes.', at: Date.now() }; emit(); return; }
    const ok = await setNodeWifi(n.serial, ssid, pw);
    if (ok) { ui.wifiForm = null; ui.wifiPick[n.serial] = undefined; }
    emit();
  };

  let msg = null;
  if (sent && sent.state === 'error') msg = errorLine('Couldn’t change the node’s Wi-Fi', sent.msg, 'Check that the node is connected, then try again.');
  else if (sent && sent.state === 'sending') msg = h('p', { class: 'sm muted', role: 'status' }, 'Sending…');
  else if (sent && sent.state === 'sent' && (joining || Date.now() - sent.at < 10000)) msg = h('p', { class: 'sm muted', role: 'status' }, 'Sent. The node is joining…');
  else if (sent && sent.state === 'forgot' && Date.now() - sent.at < 10000) msg = h('p', { class: 'sm muted', role: 'status' }, 'Sent. The node is forgetting the network.');

  const form = open ? h('form', { class: 'wifiform', onsubmit: submit, autocomplete: 'off' },
    st.features && st.features.wifi_scan ? scanBox(n, blocked) : null,
    h('div', null, h('label', { for: 'wf-ssid', class: 'lbl block' }, st.features && st.features.wifi_scan ? 'or type a hidden network’s name' : 'Network name'),
      h('input', { id: 'wf-ssid', class: 'fld', type: 'text', name: 'ssid', value: n.wifi && n.wifi.ssid || '', maxlength: 32, autocomplete: 'off', autocapitalize: 'off', spellcheck: 'false', disabled: blocked, 'data-keep': '1', oninput: () => { if (ui.wifiPick[n.serial]) { ui.wifiPick[n.serial] = undefined; emit(); } }, style: { width: '200px' } })),
    h('div', null, h('label', { for: 'wf-pw', class: 'lbl block' }, 'Password'),
      h('div', { class: 'pwrow' },
        h('input', { id: 'wf-pw', class: 'fld', type: ui.wifiShow ? 'text' : 'password', name: 'wifi-password', autocomplete: 'off', autocapitalize: 'off', spellcheck: 'false', disabled: blocked, 'data-keep': '1', style: { width: '200px' } }),
        h('button', { type: 'button', class: 'act', 'aria-pressed': ui.wifiShow, disabled: blocked, onclick: () => { ui.wifiShow = !ui.wifiShow; emit(); } }, ui.wifiShow ? 'Hide' : 'Show'))),
    h('button', { type: 'submit', class: 'pri', disabled: blocked }, 'Send to node'),
    h('button', { type: 'button', class: 'act', onclick: () => { ui.wifiForm = null; ui.wifiPick[n.serial] = undefined; emit(); } }, 'Cancel')) : null;

  const askForget = ui.wifiForget === n.serial;
  const actions = h('div', { class: 'wrap gap8' },
    open ? null : h('button', { type: 'button', class: 'act solid', disabled: blocked, onclick: () => { ui.wifiForm = n.serial; ui.wifiForget = null; if (ui.wifi[n.serial] && ui.wifi[n.serial].state === 'error') ui.wifi[n.serial] = undefined; emit(); } }, configured ? 'Change network' : 'Set up Wi-Fi'),
    configured && !askForget ? h('button', { type: 'button', class: 'act danger', disabled: blocked, onclick: () => { ui.wifiForget = n.serial; emit(); } }, 'Forget network…') : null,
    configured && askForget ? confirmBox({ id: 'wff-' + n.serial, title: 'Forget ' + (n.wifi.ssid || 'this network') + ' on ' + (n.name || 'this node') + '?', why: 'It will only work over USB until you set Wi-Fi up again.', yes: 'Forget network', disabled: blocked,
      onYes: async () => { ui.wifiForget = null; await forgetNodeWifi(n.serial); }, onNo: () => { ui.wifiForget = null; emit(); } }) : null);

  const allow = set && set.network && !set.network.wifi_nodes ? h('div', { class: 'notice info', role: 'note' },
    h('span', null, 'Allowing nodes over Wi-Fi is off. Turn it on and this node will connect to this PC over Wi-Fi when you unplug it from USB.'),
    h('button', { type: 'button', class: 'act solid', onclick: () => patchSettings({ network: { wifi_nodes: true } }, 'network') }, 'Allow nodes over Wi-Fi')) : null;

  return h('div', { class: 'wifibox', 'data-key': 'wifi-' + n.serial, 'aria-labelledby': 'wf-h' },
    h('h3', { id: 'wf-h', class: 'h3' }, 'Wi-Fi'),
    h('div', { class: 'wifist' }, h('span', { class: info.kind === 'bad' ? 'bad strong' : info.kind === 'ok' ? 'strong' : 'muted' }, info.text)),
    n.wifi && n.wifi.state === 'not_found' ? h('p', { class: 'sm muted' }, 'The node only sees 2.4 GHz networks. Scan to see which it can find.') : null,
    h('p', { class: 'sm muted' }, !n.plugged_in ? offlineText(n) + '.' : isSoftware(n) ? 'Runs on ' + (n.held_by ? n.held_by.name : 'this PC') + ', with its own Bluetooth adapter.' : 'Talking to this PC by ' + linkName(n) + '.'),
    allow,
    onWifi && n.plugged_in && changesOverWifi(st, n) ? h('div', { class: 'notice info', role: 'note' },
      h('span', null, 'It can change to another network without a cable, and goes back if that one doesn’t work.'),
      h('button', { type: 'button', class: 'act solid', onclick: () => changeOne(n.serial) }, 'Change on the Wi-Fi page'))
      : onWifi ? notice('Set up and change Wi-Fi while the node is plugged in by USB.', 'info') : null,
    !onWifi && !n.plugged_in ? notice('Plug the node in by USB to set up Wi-Fi.', 'info') : null,
    !onWifi && n.plugged_in && stale ? notice('This node has not reported Wi-Fi. Update its firmware to 0.8 or newer first.', 'info') : null,
    actions, form, msg, isSoftware(n) || !isAdmin() ? null : phoneSetup(n));
}

// Setting up Wi-Fi from a phone: the node's own network and its password, shown only when asked for.
function phoneSetup(n) {
  const ui = store.ui;
  const known = ui.setupNetwork && ui.setupNetwork.serial === n.serial ? ui.setupNetwork : null;
  return h('details', { class: 'techbox', 'data-key': 'phone-' + n.serial },
    h('summary', null, 'Set up from a phone instead'),
    h('p', { class: 'sm muted' }, 'With no working Wi-Fi, hold the node’s button for 5 s. It opens its own network for 10 minutes; join it with the phone and choose your Wi-Fi there.'),
    !known ? h('button', { type: 'button', class: 'act', onclick: () => showSetupNetwork(n.serial) }, 'Show its network and password')
      : known.error ? errorLine('Couldn’t show it', known.error, '')
        : h('p', null, 'Network ', h('span', { class: 'mono' }, known.ssid), ', password ', h('span', { class: 'mono strong' }, known.password), ' ',
          h('button', { type: 'button', class: 'act', onclick: () => { ui.setupNetwork = null; emit(); } }, 'Hide')));
}

// The first node firmware with NODE_SETTINGS (most devices, status light, transmit power, identify, restart).
const SETTINGS_FIRMWARE = '0.10';

// The first node firmware whose status light can be Quiet (tunnel §13 key 0x02 = 2).
const QUIET_FIRMWARE = '0.11.18';
const QUIET_HINT = 'Quiet: solid while a device is connected, otherwise off with a short blink every few seconds. It still blinks fast while pairing and for Identify.';

// Status light On · Quiet · Off. Older nodes skip Quiet, so it's greyed out with the reason.
function statusLight(ns, save) {
  const value = ns.status_light === true ? 'on' : ns.status_light === false ? 'off' : ns.status_light || 'on';
  const why = ns.quiet_light ? null : 'Needs node firmware ' + QUIET_FIRMWARE;
  return h('div', null, h('p', { class: 'lbl' }, 'Status light'),
    group({ label: 'Status light', value, onPick: (v) => save({ status_light: v }), options: [['on', 'On'], ['quiet', 'Quiet', why], ['off', 'Off']] }),
    h('p', { class: 'note' }, QUIET_HINT),
    why ? h('p', { class: 'sm muted' }, 'Quiet needs node firmware ' + QUIET_FIRMWARE + ' — update it from the Firmware page.') : null);
}

// The light fitted to a Pico node (tunnel §13 keys 0x0F, 0x10; firmware 0.13.0): the board's own LED, one LED on
// a pin, red/green/blue pins, or a WS2812/SK6812. Picking a kind with pins opens a small form (kept in
// store.ui.lightDraft until "Use this light"); the board's own is saved at once. Brightness only for a fitted light.
const LIGHT_FITTED_KEY = 15;
const LIGHT_KINDS = [['board', 'Board’s own'], ['pin', 'One LED'], ['rgb_pins', 'Red, green, blue'], ['ws2812', 'WS2812 / SK6812']];
const LIGHT_PINS = { board: [], pin: ['Pin'], rgb_pins: ['Red', 'Green', 'Blue'], ws2812: ['Data pin'] };
function fittedLight(n, ns, save) {
  const now = ns.light_fitted || { kind: 'board', pins: [] };
  const ui = store.ui;
  const draft = ui.lightDraft && ui.lightDraft.serial === n.serial ? ui.lightDraft : null;
  const shown = draft || now;
  const labels = LIGHT_PINS[shown.kind] || [];
  const pick = (kind) => {
    if (kind === 'board') { ui.lightDraft = null; if (now.kind !== 'board') save({ light_fitted: { kind: 'board' } }); else emit(); return; }
    ui.lightDraft = { serial: n.serial, kind, pins: kind === now.kind ? [...now.pins] : [], inverted: now.inverted || false, rgb_order: now.rgb_order || false };
    emit();
  };
  const edit = () => { if (!draft) ui.lightDraft = { serial: n.serial, kind: now.kind, pins: [...now.pins], inverted: !!now.inverted, rgb_order: !!now.rgb_order }; return ui.lightDraft; };
  const pinsOk = draft && labels.every((_, i) => Number.isInteger(draft.pins[i]));
  const use = () => {
    const d = ui.lightDraft;
    const body = { kind: d.kind, pins: d.pins.slice(0, labels.length) };
    if (d.kind === 'pin' || d.kind === 'rgb_pins') body.inverted = !!d.inverted;
    if (d.kind === 'ws2812') body.rgb_order = !!d.rgb_order;
    save({ light_fitted: body }).then((ok) => { if (ok) { ui.lightDraft = null; emit(); } });
  };
  const level = ns.light_level ?? 100;
  return h('div', null, h('p', { class: 'lbl' }, 'Light fitted'),
    choose({ label: 'Light fitted', value: shown.kind, onPick: pick, options: LIGHT_KINDS }),
    labels.length ? h('div', { class: 'lightpins' },
      labels.map((l, i) => h('label', { class: 'sm' }, l + ' GPIO ',
        field({ id: 'lp-' + n.serial + '-' + i, mono: true, type: 'number', min: 2, max: 46, width: 64, label: l + ' GPIO',
          value: shown.pins[i] ?? '', onCommit: (v) => { const d = edit(); const x = Number(v); d.pins[i] = v.trim() !== '' && Number.isInteger(x) ? x : undefined; emit(); } }))),
      shown.kind === 'ws2812'
        ? choose({ label: 'Colour order', value: shown.rgb_order ? 'rgb' : 'grb', onPick: (v) => { edit().rgb_order = v === 'rgb'; emit(); }, options: [['grb', 'Green, red, blue (most)'], ['rgb', 'Red, green, blue']] })
        : choose({ label: 'Lit when the pin is', value: shown.inverted ? 'low' : 'high', onPick: (v) => { edit().inverted = v === 'low'; emit(); }, options: [['high', 'Lit when high'], ['low', 'Lit when low (common anode)']] }),
      draft ? h('div', { class: 'actions' },
        h('button', { type: 'button', class: 'act solid', disabled: !pinsOk, onclick: use }, 'Use this light'),
        h('button', { type: 'button', class: 'act', onclick: () => { ui.lightDraft = null; emit(); } }, 'Cancel'),
        saveFailed(store, 'node:' + n.serial)) : null) : null,
    h('p', { class: 'note' }, shown.kind === 'board'
      ? 'The LED on the board: on or off only. Fit your own on a GPIO for colours and dimming.'
      : 'Blue: a computer’s node. Purple: a game console’s. Standing by: a slow pulse. Pairing: flashing. Connected: steady. On a console’s node: climbing while it joins Wi-Fi, faster while it looks for its server, then steady, or a faint glow with a short flash while the console isn’t using it. Bluetooth off: three amber flashes. A one-colour LED shows the same in its colour. GPIO 0, 1, 23, 24, 25, 29 and 47 are the board’s own.'),
    now.kind !== 'board' && !draft ? h('div', null, h('p', { class: 'lbl' }, 'Brightness'),
      slider({ id: 'lvl-' + n.serial, label: 'Brightness in percent', min: 5, max: 100, step: 5, value: level,
        fmt: (v) => v + ' %', onCommit: (v) => save({ light_level: v }) })) : null);
}

// The first node firmware with its own status page and room name (tunnel §13 keys 0x0C, 0x0D).
const STATUS_PAGE_FIRMWARE = '0.11.15';
const STATUS_PAGE_KEY = 12;

// The node's own read-only page (port 80 of its Wi-Fi address): On/Off, applies now. Older nodes don't list
// the key, so the switch is shown off with the reason; the link shows only while it's on and the address is known.
function statusPage(n, ns, on, save) {
  const listed = (ns.keys || []).includes(STATUS_PAGE_KEY);
  const enabled = on && listed;
  const pageOn = listed && ns.status_page !== false;
  const ip = n.plugged_in && n.link === 'wifi' && n.wifi && n.wifi.state === 'connected' && n.wifi.ip ? n.wifi.ip : null;
  const url = ip ? 'http://' + ip + '/' : null;
  const old = ns.supported === false || (ns.supported === true && !listed);
  return h('div', null, h('p', { class: 'lbl' }, 'Status page'),
    group({ label: 'Status page', value: pageOn ? 'on' : 'off', disabled: !enabled, onPick: (v) => save({ status_page: v === 'on' }), options: [['on', 'On'], ['off', 'Off']] }),
    h('p', { class: 'note' }, 'A small read-only page' + (pageOn && url ? ' at ' + url : '') + ' showing this node’s name, how it is connected and how many devices it has to anyone on your network. Off unless you turn it on.'),
    old ? h('p', { class: 'sm muted' }, 'Needs node firmware ' + STATUS_PAGE_FIRMWARE + ' — update it from the Firmware page.') : null,
    enabled && pageOn && url ? h('a', { href: url, target: '_blank', rel: 'noopener noreferrer' }, 'Open ' + url) : null);
}

// Clusters: the server the node goes back to whenever that server is connected, or any server.
function homeRow(st, n, save) {
  const cl = st.computers?.cluster;
  if (!cl?.in_cluster) return null;
  const servers = (cl.members || []).filter((m) => m.state !== 'removed');
  // A node on USB always stays with the PC it's plugged into (owner, 2026-12-17).
  const usb = n.plugged_in && n.link === 'usb';
  return h('div', null, h('p', { class: 'lbl' }, 'Home server'),
    choose({ label: 'Home server', value: usb ? '' : n.home || '', disabled: usb, onPick: (v) => save({ home: v || null }),
      options: [['', 'Any server'], ...servers.map((m) => [m.id, m.this ? 'This PC' : m.name])] }),
    h('p', { class: 'note' }, usb
      ? 'Not available for nodes on USB: it stays with the PC it’s plugged into.'
      : 'With a home server, a node on Wi-Fi goes back to it whenever that server is connected; its devices pause for about 15 s while it moves. If it can’t reach its home, it stays where it is and tries again in 10 minutes. Any server: it stays with whichever server it reached, unless Network → Wi-Fi → Rebalance nodes moves it.'));
}

// What the node's USB port is for (tunnel §13 key 0x12): a PC, or a game console it's the controllers of.
const USB_PORT_KEY = 18;
const CONSOLE_KINDS_KEY = 19; // it takes a console preset
function consolePreset(st, n, ns, save) {
  const p = presetOf(st, n);
  if (!p) return null;
  const takes = (ns.keys || []).includes(CONSOLE_KINDS_KEY);
  const shown = shownBy(st, n);
  const own = store.ui.consoleOwn?.serial === n.serial ? store.ui.consoleOwn : null;
  return h('div', null, h('label', { for: 'cpreset', class: 'lbl block' }, 'Console'),
    choose({ id: 'cpreset', label: 'Console preset', value: p.id, disabled: !takes, onPick: (v) => { store.ui.consoleOwn = null; save({ console_preset: v }); }, options: presets(st).map((x) => [x.id, x.name]) }),
    takes ? h('p', { class: 'note' }, 'It shows itself as ' + presetText(shown) + '. Another choice restarts the node; if the console doesn’t see the controllers then, unplug the node and plug it in again.')
      : notice('It shows itself as 4 wired Pro Controllers. Other consoles need node firmware 0.20.0 — update it from the Firmware page.', 'info'),
    takes && !own && presetLimit(shown) ? notice(presetLimit(shown)) : null,
    takes && shown.changed ? h('p', { class: 'note' }, 'Changed for this node only. Choosing another console drops these changes.') : null,
    takes ? own ? consoleOwn(n, own) : h('div', { class: 'wrap gap8' },
      h('button', { type: 'button', class: 'act', onclick: () => { store.ui.consoleOwn = { serial: n.serial, ...optionsOf(shown) }; emit(); requestAnimationFrame(() => document.getElementById('cp-kind')?.focus()); } }, 'Change for this node…'),
      shown.changed ? h('button', { type: 'button', class: 'act', title: 'As in the preset ' + p.name + ' again', onclick: () => save({ console_own: null }) }, 'Back to the preset') : null) : null,
    h('a', { class: 'link', href: '#/consoles' }, 'Console presets →'));
}

// Waking a sleeping Switch 2 (service: web/console_wake.rs). The nodes send what one of its own controllers would, so
// one is needed once: any node that hears it call the Switch offers it here.
const canWake = (n) => { const [a, b] = (n.firmware || '0.0').split('.').map(Number); return n.plugged_in && (a > 0 || b >= 22); };
// The Switch can cut its node's power as it goes to sleep: that's when this is needed.
const wakesWhileOff = (st, n) => !n.plugged_in && shownBy(st, n)?.shows_as === 'pro' && (!!n.console_wake || consoles(st).some((c) => c.id === 'node:' + n.serial));
function wakeBox(st, n) {
  const key = 'wake:' + n.serial;
  const setting = store.ui.wakeSet === n.serial;
  const change = (v) => { store.ui.wakeSet = v; store.ui.wakeSent = null; emit(); };
  const keep = async (wake) => { if (await setNodeSettings(n.serial, { console_wake: wake })) change(null); };
  const wake = async () => {
    store.ui.wakeSent = null;
    if (await wakeSwitch(n.serial)) { store.ui.wakeSent = n.serial; emit(); setTimeout(() => { if (store.ui.wakeSent === n.serial) { store.ui.wakeSent = null; emit(); } }, 10000); }
  };
  const nodes = realNodes(st);
  const heard = nodes.filter((o) => o.plugged_in && o.switch2_heard).map((o) => ({ ...o.switch2_heard, by: nodeLabel(o) }))
    .sort((a, b) => b.rssi - a.rssi).filter((c, i, all) => all.findIndex((o) => o.controller === c.controller && o.console === c.console) === i);
  const body = !nodes.some((o) => o.serial !== n.serial && canWake(o)) ? notice('Waking a Switch 2 needs another node near it with firmware 0.22.0, as this one may have no power while the Switch sleeps.', 'info')
    : setting ? h('div', { class: 'qsform' },
      h('p', null, 'Take a Joy-Con 2 or Pro Controller 2 that’s paired with the Switch itself. With the Switch asleep, press HOME on it near a node. The node plugged into the Switch may be off meanwhile. The Switch wakes, and the controller shows up here for a minute.'),
      heard.length ? h('div', { class: 'stack gap8' }, heard.map((c) => h('div', { class: 'wrap gap8', 'data-key': c.controller + c.console },
        h('button', { type: 'button', class: 'pri', onclick: () => keep({ controller: c.controller, product: c.product, console: c.console }) }, 'Use this ' + c.model),
        h('span', { class: 'sm muted' }, 'heard by ' + c.by + ', ' + dbm(c.rssi)))))
        : h('p', { class: 'sm muted', role: 'status' }, 'Listening…'),
      saveFailed(store, 'node:' + n.serial),
      h('div', { class: 'wrap gap8' }, h('button', { type: 'button', class: 'act', onclick: () => change(null) }, 'Cancel')))
    : n.console_wake ? h('div', null,
      h('p', { class: 'note' }, 'Tap HOME (PS, Xbox) or + (Options, Menu) on a connected controller that plays here, or press Wake now. No need to hold it: the Switch takes about 7 seconds to start. Every node with Bluetooth on sends the call; one has to be near the Switch.'),
      h('div', { class: 'wrap gap8' },
        h('button', { type: 'button', class: 'act', disabled: store.saved[key]?.state === 'saving', onclick: wake }, 'Wake now'),
        h('button', { type: 'button', class: 'act', onclick: () => change(n.serial) }, 'Set up again…'),
        h('button', { type: 'button', class: 'act', onclick: () => keep(null) }, 'Remove')),
      store.ui.wakeSent === n.serial ? h('p', { class: 'sm muted', role: 'status' }, 'Calling the Switch for 3 seconds.') : null,
      saveFailed(store, key))
    : h('div', null, h('p', { class: 'note' }, 'Only a Switch 2 can be woken, not the first Switch. You need one of its own controllers once.'),
      h('button', { type: 'button', class: 'act', onclick: () => change(n.serial) }, 'Set up…'));
  return h('div', null, h('p', { class: 'lbl block' }, 'Wake the Switch 2'), body);
}

// What the console sees of this node only: its preset stays as it is.
function consoleOwn(n, f) {
  const key = 'node:' + n.serial;
  const saving = store.saved[key]?.state === 'saving';
  const close = () => { store.ui.consoleOwn = null; emit(); };
  const send = async () => {
    if (await setNodeSettings(n.serial, { console_own: optionsOf(f) }) && store.ui.consoleOwn === f) close();
  };
  return h('form', { class: 'qsform', 'data-key': 'console-own-' + n.serial, 'aria-label': 'Change for this node', onsubmit: (e) => { e.preventDefault(); send(); } },
    h('h3', { class: 'h3' }, 'For this node only'),
    optionFields(f, (change) => { Object.assign(f, change); emit(); }),
    notice('The node restarts if what the console sees changes, and play stops for some seconds. Face buttons change at once. If the console doesn’t see the controllers afterwards, unplug the node and plug it in again.', 'info'),
    saveFailed(store, key),
    h('div', { class: 'wrap gap8' },
      h('button', { type: 'submit', class: 'pri', disabled: saving }, saving ? 'Saving…' : 'Save'),
      h('button', { type: 'button', class: 'act', onclick: close }, 'Cancel')));
}
function usbPort(st, n, ns, save) {
  const value = ns.usb_port || 'computer';
  const onConsole = !!n.console?.connected; // what it started as: a change counts from its next start
  const wifi = n.link === 'wifi' || n.wifi?.state === 'connected';
  const there = st.devices.filter((d) => d.connected && d.plays_on === 'node:' + n.serial).length;
  const pick = (v) => { if (v === 'computer' && there) { store.ui.usbAsk = n.serial; emit(); } else save({ usb_port: v }); };
  const done = () => { store.ui.usbAsk = null; emit(); };
  return h('div', null, h('p', { class: 'lbl' }, 'USB port'),
    group({ label: 'USB port', value, onPick: pick, options: [['computer', 'PC'], ['console', 'Console', !wifi && value !== 'console' ? 'Needs Wi-Fi' : null]] }),
    store.ui.usbAsk === n.serial ? confirmBox({ id: 'usb-' + n.serial, title: 'Stop playing on this console?', why: (there === 1 ? 'The controller' : 'The ' + there + ' controllers') + ' playing there will play on a PC, or wait.', yes: 'Change to PC',
      onYes: () => { store.ui.usbAsk = null; save({ usb_port: 'computer' }); }, onNo: done }) : null,
    h('p', { class: 'note' }, 'What it’s plugged into. A change to Console counts from the next time the node is plugged in.'),
    value === 'console' && !onConsole ? notice('Now unplug it and plug it into the console.' + (shownBy(st, n)?.shows_as === 'pro' ? ' On a Switch, turn on System Settings → Controllers and Sensors → Pro Controller Wired Communication first.' : ''), 'info') : null,
    value === 'console' && onConsole ? h('p', { class: 'note' }, consoleText(n.console) + '. Choose who plays there under Plays on, on Home or in Devices.') : null,
    h('p', { class: 'note' }, value === 'console' || wifi ? 'As a console’s node it can’t be reached by USB from a PC, only over Wi-Fi. To get it back without Wi-Fi, hold its BOOTSEL button for 10 seconds: three quick flashes mean PC, five mean Console.' : 'Console needs the node on Wi-Fi, as that’s then the only way to reach it. Set up its Wi-Fi first.'),
    value === 'console' ? consolePreset(st, n, ns, save) : null,
    value === 'console' && shownBy(st, n)?.shows_as === 'pro' ? wakeBox(st, n) : null,
    h('a', { class: 'link', href: '#/guide/console' }, 'Play on a console →'));
}

// Bluetooth off while no server uses the node: a device connected to it would reach nobody.
const REST_AFTER_KEY = 17;
function restAfter(n, ns, save) {
  const id = 'rest-' + n.serial;
  return h('div', null, h('label', { for: id, class: 'lbl block' }, 'Turn Bluetooth off without a server after'),
    h('div', { class: 'wrap gap8' },
      field({ id, mono: true, type: 'number', min: 0, max: 3600, width: 90, value: ns.rest_after_s ?? 30, label: 'Seconds without a server before Bluetooth goes off',
        onCommit: (v) => {
          const x = Math.round(Number(v));
          const good = v.trim() !== '' && (x === 0 || (x >= 5 && x <= 3600));
          if (!badInput(store.ui.portErr, id, good, 'Use 5 to 3600 seconds, or 0 for never.')) save({ rest_after_s: x }); else emit();
        } }),
      h('span', { class: 'sm muted' }, 'seconds')),
    inputNote(store.ui.portErr, id),
    h('p', { class: 'note' }, 'When this node can’t reach any server for this long, it lets its devices go so they connect through another node. It turns Bluetooth on again as soon as a server is back. 0: never.'));
}

// Name, room and signal correction are kept by the service; the rest are the node's own, shown only when it lists them.
function settingsSection(st, n, f) {
  const ns = n.settings || { supported: null, keys: [] };
  const has = (k) => (ns.keys || []).includes(k);
  const on = ns.supported === true && n.plugged_in;
  const ui = store.ui;
  const act = store.saved['node-action:' + n.serial];
  const save = (partial) => setNodeSettings(n.serial, partial);
  let nodeNote = null;
  if (ns.supported === false) nodeNote = notice('Needs node firmware ' + SETTINGS_FIRMWARE + ' — update it from the Firmware page.', 'info');
  else if (!n.plugged_in) nodeNote = notice('Connect the node to change its own settings.', 'info');
  else if (ns.supported !== true) nodeNote = h('p', { class: 'sm muted', role: 'status' }, 'Waiting for the node to send its settings…');
  const askRestart = ui.restartAsk === n.serial;
  let actMsg = null;
  if (act && act.state === 'error') actMsg = errorLine('Couldn’t do that', act.msg, 'Check that the node is connected, then try again.');
  else if (act && act.state === 'saved') actMsg = h('p', { class: 'sm muted' + spent(act.at), role: 'status' }, act.what === 'restart' ? 'Restarting… Its devices drop for a few seconds.' : 'Blinking for 10 seconds.');
  const drops = n.devices > 0 ? ' Its ' + (n.devices === 1 ? 'device drops' : n.devices + ' devices drop') + ' for a few seconds.' : '';
  return h('div', { class: 'cols', 'data-key': 'node-' + n.serial }, // by node: what is typed stays with it
    h('div', { class: 'colc stackg' },
      h('div', null, h('label', { for: 'nname', class: 'lbl block' }, 'Name'),
        field({ id: 'nname', value: n.name || '', label: 'Name', width: 260, placeholder: 'Such as TV shelf',
          onCommit: (v) => { const t = v.trim(); if (t !== (n.name || '')) save({ name: t || null }); } })),
      st.rooms ? h('div', null, h('label', { for: 'nroom', class: 'lbl block' }, 'Room'),
        h('select', { id: 'nroom', class: 'fld', onchange: (e) => save({ room: e.target.value || null }) },
          h('option', { value: '', selected: !n.room_id }, 'No room'), roomChoices(st).map(([id, name]) => h('option', { value: id, selected: id === n.room_id }, name))),
        h('p', { class: 'note' }, 'A room can hold several nodes. Add rooms on Home, under Edit rooms.')) : null,
      f.wifi_setup ? null : h('div', null, h('p', { class: 'lbl' }, 'Connected to the PC by'),
        h('div', { class: 'grp' }, h('button', { type: 'button', 'aria-pressed': true }, 'USB'), h('a', { class: 'grpa', href: '#/wifi' }, 'Wi-Fi…'))),
      h('div', null, h('p', { class: 'lbl' }, 'Signal correction for this spot'),
        slider({ id: 'corr-' + n.serial, label: 'Signal correction in dB', min: -20, max: 20, value: n.signal_offset_db || 0,
          fmt: (v) => (v > 0 ? '+' : v < 0 ? '−' : '') + Math.abs(v) + ' dB', onCommit: (v) => save({ signal_offset_db: v }) }),
        h('p', { class: 'note' }, 'Added to what this node hears when Blueteeth picks the node that pairs a device. Raise it for a node tucked behind a TV; lower it for one that hears the next room too.')),
      homeRow(st, n, save),
      on && has(USB_PORT_KEY) ? usbPort(st, n, ns, save) : wakesWhileOff(st, n) ? wakeBox(st, n) : null,
      on && has(1) ? h('div', null, h('p', { class: 'lbl' }, 'Most devices at once'),
        choose({ label: 'Most devices at once', value: ns.max_devices, onPick: (v) => save({ max_devices: v }), options: [1, 2, 3, 4, 5, 6, 7, 8].map((x) => [x, String(x)]) }),
        h('p', { class: 'note' }, 'Over this, new connections are refused here; the device tries another node.')) : null,
      on && has(REST_AFTER_KEY) ? restAfter(n, ns, save) : null),
    h('div', { class: 'colc stackg' },
      nodeNote,
      on && has(2) ? statusLight(ns, save) : null,
      on && has(LIGHT_FITTED_KEY) ? fittedLight(n, ns, save) : null,
      on && has(3) ? h('div', null, h('p', { class: 'lbl' }, 'Bluetooth transmit power'),
        slider({ id: 'txp-' + n.serial, label: 'Transmit power in dBm', min: -12, max: 9, step: 3, value: ns.tx_power_dbm ?? 3,
          fmt: (v) => (v > 0 ? '+' : v < 0 ? '−' : '') + Math.abs(v) + ' dBm', onCommit: (v) => save({ tx_power_dbm: v }) }),
        h('p', { class: 'note' }, 'Higher reaches a little further: it helps the node’s signal reach the device, not the device’s reach the node. Lower keeps a node from pulling devices out of the next room. ESP32 boards: −12 to +9 dBm, +3 until changed. A change applies as devices next connect; PlayStation and Switch controllers need the node restarted.')) : null,
      statusPage(n, ns, on, save),
      h('div', { class: 'actions' },
        h('button', { type: 'button', class: 'act', disabled: !on, title: 'Blinks its light for 10 seconds', onclick: () => { nodeAction(n.serial, 'identify'); } }, 'Identify'),
        askRestart
          ? confirmBox({ id: 'rst-' + n.serial, title: 'Restart ' + (n.name || 'this node') + '?', why: drops.trim(), yes: 'Restart',
            onYes: () => { ui.restartAsk = null; nodeAction(n.serial, 'restart'); }, onNo: () => { ui.restartAsk = null; emit(); } })
          : h('button', { type: 'button', class: 'act', disabled: !on, onclick: () => { ui.restartAsk = n.serial; emit(); } }, 'Restart…'),
        !on ? h('span', { class: 'sm muted' }, !n.plugged_in ? 'Identify and Restart need the node connected.' : ns.supported === false ? 'Identify and Restart need node firmware ' + SETTINGS_FIRMWARE + '.' : 'Waiting for the node…') : null),
      actMsg,
      // The link's technical counters, for a bug report: folded away.
      h('details', { class: 'techbox' }, h('summary', null, 'Link details'),
        h('span', { class: 'kvs' },
          h('span', { class: 'muted' }, 'Frames'), h('span', { class: 'mono' }, n.plugged_in ? num(n.frames_per_s, '/s', 0) : '—'),
          h('span', { class: 'muted' }, 'Dropped'), h('span', { class: 'mono' }, n.plugged_in ? String(n.dropped) : '—'),
          h('span', { class: 'muted' }, 'Protocol'), h('span', { class: 'mono' }, n.protocol != null ? String(n.protocol) : '—')))));
}

// The servers' own Bluetooth adapters, which can run as software nodes (docs/pc-adapter-plan.md §12). Never from a phone:
// using one may install a driver (Windows; on Linux its own driver lets go of it while it's used).
// A section of its own, apart from the nodes: every connected server of the cluster has a part, this PC first; '' is
// this PC. Null with nothing to show (from a phone, or before the first answer).
function adaptersPanel(st) {
  if (LAN || isLimited()) return null;
  const cluster = st.computers?.cluster;
  const others = st.service?.role !== 'client' && cluster?.in_cluster ? (cluster.members || []).filter((m) => !m.this && m.state === 'connected') : [];
  const parts = [adaptersOf('', st.computers?.this?.name), ...others.map((m) => adaptersOf(m.id, m.name))].filter(Boolean);
  if (!parts.length) return null;
  return h('section', { class: 'panel adpanel', 'aria-labelledby': 'adapters-h' },
    h('h2', { id: 'adapters-h', class: 'h2' }, 'Bluetooth adapters'),
    h('p', { class: 'sm muted nomar' }, 'A spare USB Bluetooth adapter plugged into a ' + (others.length ? 'server' : 'PC') + ' can run as a node, without a board. Once it does, it shows up with the nodes above.'),
    parts);
}

function adaptersOf(server, name) {
  const where = server ? name : 'this PC';
  const part = (system, ...inside) => h('div', { class: 'adserver', role: 'group', 'aria-label': 'Adapters on ' + where, 'data-key': 'adapters-' + (server || 'this') },
    h('div', { class: 'adhead' }, h('h3', { class: 'h3' }, server ? name : name || 'This PC'), !server && name ? h('span', { class: 'pill' }, 'This PC') : null, system ? h('span', { class: 'sm muted' }, system) : null),
    inside);
  const page = store.ui.adapters?.[server];
  wantAdapters(server);
  if (!page) return null;
  if (!page.supported) {
    return server ? part(null, h('p', { class: 'sm muted nomar' }, (page.why || 'It can’t run adapters as nodes').replace(/\.$/, '') + '.')) : null;
  }
  const system = page.system || 'Windows';
  const windows = system === 'Windows';
  const list = page.adapters || [];
  const job = page.job;
  const busy = !!(job && !job.done);
  const id = (key) => server + '/' + key; // the same adapter model can be on two servers
  const askUse = store.ui.adapterAsk;
  const askBack = store.ui.adapterBackAsk;
  const rows = list.map((a) => {
    const working = busy && job.key === a.key;
    let state;
    if (a.used && a.stopped) state = 'Its software node is stopped.';
    else if (a.used) state = a.plugged_in ? 'Runs as a software node.' : 'Runs as a software node when it’s plugged in.';
    else if (a.ready) state = 'Ready to use.';
    else state = system + ' uses it for its own Bluetooth now.';
    // What the service says about its program, unless it's simply running or stopped as asked.
    const runner = a.used && a.status && a.status !== 'running' && a.status !== 'stopped'
      ? h('span', { class: 'block sm ' + (/^(not started|can’t|can't|ended|its node)/.test(a.status) ? 'bad' : 'muted') }, 'The program: ' + a.status + '.') : null;
    const buttons = a.used
      ? [a.stopped
          ? h('button', { type: 'button', class: 'act solid', disabled: busy, onclick: () => adapterRun(server, a.key, 'start') }, 'Start')
          : h('button', { type: 'button', class: 'act', disabled: busy, onclick: () => adapterRun(server, a.key, 'stop') }, 'Stop'),
        a.stopped ? h('span', { class: 'adgap' }) : h('button', { type: 'button', class: 'act', disabled: busy, title: 'Ends the software node’s program and starts it again, also when it’s stuck', onclick: () => adapterRun(server, a.key, 'restart') }, 'Restart'),
        h('button', { type: 'button', class: 'act', disabled: busy, onclick: () => removeAdapter(server, a.key, false) }, 'Stop using'),
        a.plugged_in ? h('button', { type: 'button', class: 'act', disabled: busy, onclick: () => { store.ui.adapterBackAsk = id(a.key); emit(); } }, 'Give back to ' + system + '…') : null]
      : [h('button', { type: 'button', class: 'pri self', disabled: busy, onclick: () => {
        if (a.ready) useAdapter(server, a.key); else { store.ui.adapterAsk = id(a.key); emit(); }
      } }, a.ready ? 'Use as a node' : 'Use as a node…')];
    const confirmUse = askUse === id(a.key) ? confirmBox({ id: 'ad-' + server + a.key, title: 'Use this adapter as a node?', yes: 'Use it',
      why: [server ? 'This is on ' + where + ': make sure nobody there needs it for a keyboard or mouse. ' : null,
        windows ? 'Windows stops using it for its own Bluetooth. Blueteeth gives it Windows’ WinUSB driver, signed with a certificate made for that PC only, whose private key is deleted straight away. You can give it back to Windows later.'
          : 'Linux stops using it for its own Bluetooth, and devices connected through it now disconnect. Nothing is installed, and you can give it back to Linux later.'],
      onYes: () => { store.ui.adapterAsk = null; useAdapter(server, a.key); }, onNo: () => { store.ui.adapterAsk = null; emit(); } }) : null;
    const confirmBack = askBack === id(a.key) ? confirmBox({ id: 'adb-' + server + a.key, title: 'Give this adapter back to ' + system + '?', yes: 'Give back',
      why: 'Its software node stops and leaves the Nodes page, and devices connected through it disconnect. ' + (windows ? 'Blueteeth removes its driver and certificate, and Windows' : 'Linux') + ' uses the adapter for its own Bluetooth again.',
      onYes: () => { store.ui.adapterBackAsk = null; removeAdapter(server, a.key, true); }, onNo: () => { store.ui.adapterBackAsk = null; emit(); } }) : null;
    let result = null;
    if (working) result = h('p', { class: 'sm muted', role: 'status' }, job.doing === 'use' ? 'Setting it up… This can take a minute.' : 'Stopping it…');
    else if (job && job.done && job.key === a.key && !job.ok) result = h('p', { class: 'sm bad', role: 'alert' }, job.message);
    return h('div', { class: 'adapter', 'data-key': 'ad-' + server + a.key },
      h('div', { class: 'adrow' },
        h('div', { class: 'adwhat' }, h('span', { class: 'block strong' }, a.description || 'Bluetooth adapter'),
          h('span', { class: 'block sm muted' }, 'Realtek RTL8761B. ' + state),
          runner),
        h('div', { class: 'adbtns' + (a.used ? ' four' : '') }, buttons)),
      confirmUse, confirmBack, result);
  });
  return part(system,
    list.length ? rows : h('p', { class: 'sm muted nomar' }, 'No supported adapter plugged in. It needs a Realtek RTL8761B chip.'),
    store.ui.adapterErrors?.[server] ? h('p', { class: 'sm bad', role: 'alert' }, store.ui.adapterErrors[server]) : null);
}

// "Remove node…": takes the node out of every server's list and settings (docs/clustering.md, "Removing a node").
// Not for a PC's own adapter (it has Stop using and Give back above) and not while it's plugged in by USB (it would
// simply show up again): the service refuses those too.
function removeSection(st, n) {
  if (st.service?.role === 'client') return null; // changes are made from a server
  const ui = store.ui;
  const saved = store.saved['node-remove:' + n.serial];
  const name = nodeLabel(n);
  const head = h('h3', { class: 'h3' }, 'Remove this node');
  if (isSoftware(n)) {
    return h('div', { class: 'wifibox removebox', 'data-key': 'remove-' + n.serial },
      head, h('p', { class: 'sm muted' }, 'This is a Bluetooth adapter run as a software node. To remove it, use Stop using or Give back under Bluetooth adapters at the bottom of the Nodes page' + (n.held_by ? ', beside ' + n.held_by.name : '') + '.'));
  }
  const usb = n.plugged_in && n.link === 'usb';
  const asking = ui.removeNodeAsk === n.serial;
  const on = (st.devices || []).filter((d) => d.connected && nodeOf(d) === n.serial);
  const shown = visibleDevices(st); // a Joy-Con pair with both halves here is named once
  const devices = on.filter((d) => shown.includes(d) || !on.some((x) => x.address === d.pair_with)).map((d) => d.label || d.name || d.address);
  const busy = saved?.state === 'saving';
  const drops = devices.length
    ? 'Devices connected through it disconnect now: ' + devices.join(', ') + '. Their pairings are kept, and they work through your other nodes.'
    : 'No device is connected through it, and pairings are kept either way.';
  return h('div', { class: 'wifibox removebox', 'data-key': 'remove-' + n.serial },
    head,
    asking
      ? confirmBox({ id: 'rmn-' + n.serial, title: 'Remove ' + name + '?', yes: 'Remove node',
        why: drops + ' The node leaves the list and the settings of every server in the cluster. To use it again, plug it into a PC by USB once.',
        onYes: () => removeNode(n.serial), onNo: () => { ui.removeNodeAsk = null; emit(); } })
      : h('div', { class: 'wrap gap8' },
        h('button', { type: 'button', class: 'act danger', disabled: busy || usb, title: usb ? 'Unplug it from its PC first' : null, onclick: () => { ui.removeNodeAsk = n.serial; emit(); } }, 'Remove node…'),
        usb ? h('span', { class: 'sm muted' }, 'Unplug it from its PC first: while it’s plugged in by USB it stays connected, and would just show up again.')
          : h('span', { class: 'sm muted' }, n.plugged_in ? 'Its connection ends, and it leaves every server’s list.' : 'It leaves every server’s list.')),
    saved?.state === 'error' ? errorLine('Couldn’t remove it', saved.msg, 'Try again.') : null);
}

// A Wi-Fi node's last stutter, said in full, with its cause only when it is known (state `stutter`). It is there
// without one too, and keeps room for the longest account, so the settings below stay where they are.
function stutterSection(st, n) {
  const text = stutterParagraphs(n) || (n.link === 'wifi' && n.plugged_in && n.delay !== undefined ? ['No stutters seen yet.', '\u00a0'] : null);
  if (!text) return null;
  return h('div', { class: 'wifibox stutbox', 'data-key': 'stutter-' + n.serial, 'aria-labelledby': 'stutter-h' },
    h('h3', { id: 'stutter-h', class: 'h3' }, 'Input delay'),
    notice(text[0], recentStutter(n, 600) ? 'warn' : 'info'),
    h('p', { class: 'sm nomar' }, text[1],
      // This PC's own scans can be held off (wifi_quiet.rs); another server's are its own window's to say.
      n.stutter?.cause === 'wifi_scan' && !n.held_by && st.features?.quiet_wifi && st.wifi_quiet?.state === 'off'
        ? [' Or turn on ', h('a', { class: 'link', href: '#/network' }, 'Network → Servers → “Hold off Wi-Fi scans while playing”'), '.'] : null));
}

export default function nodes({ route, chip }) {
  const st = { ...store.state, nodes: realNodes(store.state) }; // no main computers' links
  const f = st.features || {};
  const picked = route.arg && st.nodes.find((n) => n.serial === route.arg);
  const sel = picked || st.nodes.find((n) => n.serial === store.ui.node) || st.nodes[0];

  const head = h('header', { class: 'panel head' }, h('h1', { class: 'h1' }, 'Nodes'), chip(),
    h('span', { class: 'muted' }, 'Your controllers see all nodes as one Bluetooth adapter.'));

  const adapters = adaptersPanel(st);
  const cards = h('div', { class: 'cards' },
    st.nodes.map((n) => card(st, n, sel && sel.serial)),
    isLimited() ? null : h('div', { class: 'ncard dashedcard' }, h('span', { class: 'h2' }, 'Adding a node'),
      h('span', { class: 'sm muted' }, 'Plug the new board into this PC by USB, then install Blueteeth on it from the Firmware page.'),
      h('a', { class: 'pri self', href: '#/firmware' }, 'Firmware page'),
      adapters ? h('button', { type: 'button', class: 'linkbtn self sm', onclick: () => document.getElementById('adapters-h')?.scrollIntoView({ block: 'start' }) }, 'Or use a Bluetooth adapter') : null));

  const settings = isLimited() ? null : sel ? h('section', { class: 'panel c-br grow2 nset', 'aria-labelledby': 'ns-h' },
    h('a', { class: 'back', href: '#/nodes' }, '← All nodes'),
    h('div', { class: 'between wrap gap12' },
      h('div', { class: 'iconrow' }, nodeIcon(sel.serial, 24), h('h2', { id: 'ns-h', class: 'h2', 'data-focus': '' }, nodeLabel(sel) + ' settings')),
      f.node_settings ? savedBadge(store, 'node:' + sel.serial) : null),
    seenLine(sel) ? h('p', { class: 'sm muted nomar wrapany' }, offlineText(sel) + '. ', seenLine(sel), '.') : null,
    stutterSection(st, sel),
    f.node_bluetooth ? bluetoothSection(st, sel) : null,
    f.node_settings ? settingsSection(st, sel, f) : notice('Node settings aren’t available yet.'),
    nodeLookBox(sel),
    f.identity ? identitySection(st, sel) : null,
    f.ota ? updateSection(st, sel) : null,
    f.wifi_setup && !isSoftware(sel) ? wifiSection(st, sel) : null,
    f.node_forget ? removeSection(st, sel) : null) : h('section', { class: 'panel c-br grow2' }, notice('No nodes yet. Plug one in by USB.', 'info'));

  // On a phone the cards and one node's settings take turns (app.css .split).
  return h('main', { class: 'main split' + (picked && settings ? ' picked' : '') }, head, cards, settings, adapters);
}
