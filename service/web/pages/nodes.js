// Nodes: every node in short, and the PCs' own Bluetooth adapters. One node's settings are its own page (node-page.js).
// Also what several pages say of a node: its firmware, its Bluetooth.
import { store, emit, updateNode, isLimited, LAN, wantAdapters, useAdapter, removeAdapter, adapterRun, borrowNode } from '../api.js';
import { h, mark, group, notice, signalWord, WIFI_WEAK_DBM, num, triIcon, realNodes, confirmBox, refusal, nodeLabel, progressBar } from '../dom.js';
import { ends, endHref } from '../ends.js';
import { nodeIcon } from '../icons.js';
import { linkTo } from '../links.js';
import { listing } from '../listing.js';
import { nodePage } from '../node-page.js';
import { wifiInfo, linkName, offlineText, isSoftware, seenShort, typicalMs, delayTitle, recentStutter, stutterShort } from '../wifi.js';
import { setUpPage, updateAllRow } from './firmware.js';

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
export const OTA_FIRMWARE = '0.9.0';
export const RUNNING = ['sending', 'verifying', 'restarting', 'confirming'];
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
export const BLUETOOTH_FIRMWARE = '0.9.2';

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
    // Of an earlier update, once there is newer firmware again.
    case 'done': return n.newer_here || isOlder(n.firmware, availFor(st, n)) ? { state: 'idle', percent: 0, text: null, kind: null } : { state: u.state, percent: 100, text: 'Updated to ' + to + '.', kind: 'ok' };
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

// ---------- what it's for, and how busy its radio is ----------
// The console or TV box node `n` is a controller or remote of: { e, player }, or null.
export function usedFor(st, n) {
  for (const e of ends(st)) {
    if (e.tv) { if (e.t.node === n.serial) return { e, player: 0 }; continue; }
    const i = e.players.findIndex((p) => p.id === 'node:' + n.serial);
    if (i >= 0 || e.usb.includes(n.serial)) return { e, player: i >= 0 && e.players.length > 1 ? i + 1 : 0 };
  }
  return null;
}
// A TV box's remote still takes devices; what is a console's controller takes none.
export const usedText = (u) => (u.e.tv ? 'Remote of ' : 'Used for ') + u.e.name + (u.player ? ', player ' + u.player : '');
// A node is crowded from a setting on (docs/room-choosing.md); its `busy` is the service's estimate (web/busy.rs).
export const isCrowded = (n) => !!n.plugged_in && n.busy != null && n.busy >= (store.settings?.roaming?.crowded_percent ?? 50);

// A node in short: what it is connected to, how full it is, how quick, and only then what is wrong or to be done.
function card(st, n) {
  const bt = st.features?.node_bluetooth ? bluetoothInfo(n) : null;
  const avail = availFor(st, n); // the firmware for this node's own board
  const old = isOlder(n.firmware, avail) && !isSoftware(n);
  const slots = Array.from({ length: n.max_devices || 5 }, (_, i) => i);
  const used = usedFor(st, n), crowded = isCrowded(n);
  const text = n.plugged_in ? n.devices + ' of ' + n.max_devices + ' devices' : offlineText(n);
  const wifi = st.features?.wifi_setup && !isSoftware(n) ? wifiInfo(n) : null;
  const own = st.features?.identity && n.identity?.shared === false;
  const u = st.features?.ota ? cardUpdate(st, n) : null;
  // A link with a short name: the whole card read out would be far too long (the details follow it).
  const label = nodeLabel(n) + ', ' + (n.held_by ? 'held by ' + n.held_by.name + ', ' : '') + (n.plugged_in ? linkName(n) + ', ' + text : offlineText(n)) + (old && boardUpdates(n) ? ', firmware update available' : '') + (crowded ? ', crowded' : '');
  const warn = (...what) => h('span', { class: 'sm warnv inl' }, triIcon(12), h('span', null, what));
  const inside = [
    h('span', { class: 'inl' }, mark(n.plugged_in ? 'nodeok' : 'nodeoff'), nodeIcon(n.serial, 20), h('span', { class: 'h2' }, nodeLabel(n)),
      bt && bt.off ? h('span', { class: 'pill btbadge' }, bt.enabled === false ? 'Bluetooth off' : 'Bluetooth off soon') : null),
    // Clusters: a node another server holds; changes made here are passed on to it.
    h('span', { class: 'sm muted' }, [n.plugged_in ? (isSoftware(n) ? 'Bluetooth adapter' : linkName(n)) : null, n.held_by ? 'held by ' + n.held_by.name : n.plugged_in ? 'this PC' : null,
      n.room_name && n.room_name !== nodeLabel(n) ? n.room_name : null].filter(Boolean).join(' · ') || '\u00a0'),
    n.plugged_in ? h('span', { class: 'slotbar', role: 'img', 'aria-label': text }, slots.map((i) => h('span', { class: i < n.devices ? 'u' : '' }))) : null,
    h('span', { class: 'sm' + (n.plugged_in ? '' : ' muted') }, !used || !n.plugged_in ? text : used.e.tv ? text + ' · ' + usedText(used).toLowerCase().slice(0, 9) + used.e.name : usedText(used)),
    n.plugged_in && n.busy != null ? crowded ? warn('Crowded: busy ' + n.busy + ' % of the time') : h('span', { class: 'sm muted' }, 'Busy ' + n.busy + ' % of the time') : null,
    seenShort(n) ? h('span', { class: 'sm muted wrapany' }, seenShort(n)) : null,
    n.plugged_in ? h('span', { class: 'sm muted', title: delayTitle(n) }, 'Delay ' + num(typicalMs(n), 'ms') + (n.delay ? ', at worst ' + num(n.delay.worst_ms, 'ms') : '')) : null,
    // The line is there on every Wi-Fi node, so a stutter doesn't move what is below.
    recentStutter(n, 600) ? warn(stutterShort(n.stutter)) : n.link === 'wifi' && n.delay !== undefined ? h('span', { class: 'sm', 'aria-hidden': 'true' }, '\u00a0') : null,
    wifi && (wifi.kind === 'bad' || wifi.kind === 'busy') ? (wifi.kind === 'bad' ? warn(wifi.text) : h('span', { class: 'sm muted' }, wifi.text)) : null,
    own ? warn('Doesn’t use the shared Bluetooth address') : null,
    u || (old ? h('span', { class: 'sm changed' }, '▲ Firmware ' + avail + ' available') : null)];
  return isLimited() ? h('div', { class: 'ncard' + (bt && bt.off ? ' btoff' : '') }, inside)
    : h('a', { class: 'ncard' + (bt && bt.off ? ' btoff' : ''), href: '#/nodes/' + encodeURIComponent(n.serial), 'aria-label': label }, inside);
}

// Home: connected nodes that stay on their own Bluetooth address. A server before 0.9.8 doesn't say `own_address`.
export function ownAddressNotice(st) {
  const own = realNodes(st).filter((n) => n.plugged_in && n.identity && (n.identity.own_address ?? (n.identity.shared === false && !n.identity.pushing)));
  if (!st.features?.identity || !own.length) return null;
  const link = (n) => h('a', { class: 'link', href: '#/nodes/' + encodeURIComponent(n.serial) }, nodeLabel(n));
  return h('div', { class: 'notice warn', role: 'note', 'data-key': 'own-address' }, triIcon(14),
    h('span', null, own.map((n, i) => [i ? (i === own.length - 1 ? ' and ' : ', ') : null, link(n)]),
      own.length === 1 ? ' uses its own Bluetooth address, not the shared one. Devices paired on other nodes can’t connect to it. Open it to give it the shared address.'
        : ' use their own Bluetooth addresses, not the shared one. Devices paired on other nodes can’t connect to them. Open each to give it the shared address.'));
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
// Restart. Used here and under Nodes → Set up and update.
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
      why: 'Its software node stops and is no longer listed, and devices connected through it disconnect. ' + (windows ? 'Blueteeth removes its driver and certificate, and Windows' : 'Linux') + ' uses the adapter for its own Bluetooth again.',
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

const KEPT_VIEW = 'blueteeth-nodes-view';
function viewNow() {
  if (!store.ui.nodeView) { try { store.ui.nodeView = localStorage.getItem(KEPT_VIEW) === 'table' ? 'table' : 'cards'; } catch (e) { store.ui.nodeView = 'cards'; } }
  return store.ui.nodeView;
}
function setView(v) {
  store.ui.nodeView = v;
  try { localStorage.setItem(KEPT_VIEW, v); } catch (e) { /* kept until the window closes */ }
  emit();
}

const serverOf = (st, n) => n.held_by?.name || st.computers?.this?.name || 'This PC';
const byOf = (n) => (isSoftware(n) ? 'Bluetooth adapter' : n.link === 'wifi' ? 'Wi-Fi' : 'USB');
const some = (rows, of) => [...new Set(rows.map(of).filter(Boolean))].sort((a, b) => a.localeCompare(b)).map((x) => [x, x]);

function nodeList(st) {
  const cards = viewNow() === 'cards', rows = st.nodes;
  const old = (n) => !isSoftware(n) && isOlder(n.firmware, availFor(st, n));
  const dash = () => h('span', { class: 'muted' }, '—');
  const columns = [
    { id: 'name', label: 'Name', fixed: true, of: nodeLabel, cell: (n) => h('div', { class: 'iconrow' }, nodeIcon(n.serial, 20), isLimited() ? h('b', null, nodeLabel(n)) : h('a', { class: 'dlink strong500 wrapany', href: '#/nodes/' + encodeURIComponent(n.serial) }, nodeLabel(n))) },
    { id: 'status', label: 'Status', fixed: true, of: (n) => (n.plugged_in ? 0 : 1), cell: (n) => h('span', { class: 'inl' }, mark(n.plugged_in ? 'nodeok' : 'nodeoff'), n.plugged_in ? 'Online' : 'Offline') },
    { id: 'devs', label: 'Devices', of: (n) => (n.plugged_in ? -n.devices : null), cell: (n) => { const u = usedFor(st, n); return !n.plugged_in ? dash() : [u && !u.e.tv ? null : n.devices + ' of ' + n.max_devices, u ? linkTo(endHref(u.e), usedText(u), 'Nodes', { cls: 'link tblink' }) : null]; } },
    { id: 'busy', label: 'Busy', of: (n) => (n.plugged_in && n.busy != null ? -n.busy : null), cell: (n) => (!n.plugged_in || n.busy == null ? dash() : h('span', { class: isCrowded(n) ? 'warnv' : null }, n.busy + ' %' + (isCrowded(n) ? ', crowded' : ''))) },
    { id: 'room', label: 'Room', of: (n) => n.room_name, cell: (n) => n.room_name || dash() },
    { id: 'server', label: 'Server', of: (n) => serverOf(st, n), cell: (n) => serverOf(st, n) },
    { id: 'link', label: 'Connected by', of: byOf, cell: (n) => (n.plugged_in ? byOf(n) + (n.link === 'wifi' && n.wifi?.rssi != null ? ', ' + signalWord(n.wifi.rssi, WIFI_WEAK_DBM) + ' signal' : '') : dash()) },
    { id: 'delay', label: 'Delay', of: (n) => (n.plugged_in ? typicalMs(n) : null), cell: (n) => (n.plugged_in ? h('span', { title: delayTitle(n) }, num(typicalMs(n), 'ms')) : dash()) },
    { id: 'fw', label: 'Firmware', of: (n) => n.firmware, cell: (n) => (isSoftware(n) ? 'Comes with Blueteeth' : [n.firmware || dash(), old(n) ? h('span', { class: 'changed' }, ' (old)') : null]) },
    { id: 'board', label: 'Board', of: (n) => n.board?.name, cell: (n) => n.board?.name || dash() },
  ];
  const status = [['on', 'Online'], ['off', 'Offline'], ['crowded', 'Crowded'], ['old', 'Firmware to update']];
  return listing({ id: 'nodes', rows, key: (n) => n.serial, noun: 'nodes', find: 'Search by name, room or server', name: nodeLabel, cls: 'lt', listCls: 'cards',
    ...(cards ? { asIs: true, card: (n) => h('li', { 'data-key': n.serial }, card(st, n)) } : { columns, sort: 'name' }),
    words: (n) => [nodeLabel(n), n.room_name, serverOf(st, n), n.board?.name, usedFor(st, n)?.e.name].filter(Boolean).join(' '),
    filters: [{ id: 'room', label: 'Room', all: 'Any room', options: some(rows, (n) => n.room_name), test: (n, v) => n.room_name === v },
      { id: 'server', label: 'Server', all: 'Any server', options: some(rows, (n) => serverOf(st, n)), test: (n, v) => serverOf(st, n) === v },
      { id: 'status', label: 'Status', all: 'Any status', options: status, test: (n, v) => (v === 'crowded' ? isCrowded(n) : v === 'old' ? old(n) : n.plugged_in === (v === 'on')) }],
    groups: [['room', 'room', (n) => n.room_name], ['server', 'server', (n) => serverOf(st, n)], ['board', 'board', (n) => n.board?.name], ['fw', 'firmware', (n) => (isSoftware(n) ? 'Comes with Blueteeth' : n.firmware)], ['status', 'status', (n) => (n.plugged_in ? 'Online' : 'Offline')]] });
}

export default function nodes({ route, chip }) {
  const st = { ...store.state, nodes: realNodes(store.state) }; // no main computers' links
  if (route.arg === 'firmware' && !isLimited()) return setUpPage({ chip });
  const picked = route.arg && !isLimited() ? st.nodes.find((n) => n.serial === route.arg) : null;
  if (picked) return nodePage(st, picked, chip);

  const adapters = adaptersPanel(st);
  const due = isLimited() ? [] : updatable(st);
  return h('main', { class: 'main' },
    h('section', { class: 'panel c-tl stackg', 'aria-labelledby': 'n-h' },
      h('div', { class: 'phead wrap nomar' }, h('h1', { id: 'n-h', class: 'h1' }, 'Nodes'), chip(),
        st.nodes.length ? group({ label: 'Show as', view: true, value: viewNow(), onPick: setView, options: [['cards', 'Cards'], ['table', 'Table']] }) : null,
        isLimited() ? null : linkTo('#/choosing', 'How devices choose a node', 'Nodes'),
        isLimited() ? null : h('a', { class: 'pri push', href: '#/nodes/firmware' }, '+ Set up a node')),
      route.arg && route.arg !== 'firmware' && !isLimited() ? notice('No node with serial ' + route.arg + '. It may have been removed.') : null,
      due.length || store.ui.updateAll ? h('div', { class: 'notice info', role: 'note', 'data-key': 'fwnews' },
        h('span', { class: 'grow' }, due.length ? 'New firmware is ready for ' + (due.length === 1 ? nodeLabel(due[0]) : due.length + ' nodes') + '. ' : '', due.length ? h('a', { class: 'link', href: '#/nodes/firmware' }, due.length === 1 ? 'Update it' : 'See them') : null), updateAllRow(st)) : null,
      st.nodes.length ? nodeList(st) : h('p', { class: 'nomar' }, isLimited() ? 'No nodes yet. An admin can add one.' : 'No nodes yet. A node is a small board, or a spare Bluetooth adapter, that your controllers connect to.')),
    adapters);
}
