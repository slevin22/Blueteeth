// A node's own page (#/nodes/<serial>, drawn by pages/nodes.js): what it does now, then its settings by subject.
import { store, emit, patchSettings, setNodeWifi, forgetNodeWifi, showSetupNetwork, updateNode, setNodeBluetooth, setNodeSettings, nodeAction, useSharedIdentity, isAdmin, removeNode, setNodeSolo, wakeSwitch, isLimited } from './api.js';
import { spent, h, mark, notice, note, num, group, choose, field, slider, dbm, signalText, signalWord, weakLevel, WIFI_WEAK_DBM, savedBadge, nodeOf, realNodes, badInput, inputNote, confirmBox, errorLine, saveFailed, nodeLabel, devLabel, andList, progressBar, visibleDevices, consoles, isPadNode } from './dom.js';
import { consoleText, roomPicker } from './places.js';
import { linkTo, opens, joined, tile, onMap } from './links.js';
import { ends, endHref } from './ends.js';
import { padCard } from './pads.js';
import { deviceIcon } from './icons.js';
import { nodeLookButton } from './looks.js';
import { presets, presetOf, presetText, presetLimit, shownBy, optionFields, optionsOf } from './pages/consoles.js';
import { changesOverWifi, changeOne, scanBox } from './node-wifi.js';
import { availFor, boardUpdates, isOlder, updateInfo, updateText, updateButton, updateAsk, borrowOffer, bluetoothInfo, RUNNING, OTA_FIRMWARE, BLUETOOTH_FIRMWARE, usedFor, isCrowded } from './pages/nodes.js';
import { wifiInfo, linkName, offlineText, isSoftware, seenLine, typicalMs, delayTitle, recentStutter, stutterParagraphs } from './wifi.js';

// The first node firmware that goes back to older firmware when asked, and the oldest it goes back to
// (older takes unsigned updates); the service and the node hold the same rules.
const GO_BACK_FIRMWARE = '0.11.25';
const GO_BACK_FLOOR = '0.11.13';

// ---------- its Bluetooth ----------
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
  return h('div', { class: 'stack6', 'data-key': 'bt-' + n.serial },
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
    bt.unsupported ? notice('Needs node firmware ' + BLUETOOTH_FIRMWARE + ' — update it under Nodes → Set up and update.', 'info') : null,
    status);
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
    body = h('p', { class: 'sm strong' }, 'The shared one: devices paired through any node connect here too.');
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
  return h('div', { class: 'stack6', 'data-key': 'id-' + n.serial },
    h('p', { class: 'lbl nomar' }, 'Bluetooth address'),
    body, status);
}

// ---------- firmware ----------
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
  let status = n.firmware || 'Not known yet';
  if (avail && !newer && !back && n.firmware && !n.newer_here) status += ' · up to date';
  if (back) status += ' · newer than this PC’s ' + avail;
  if (n.board) status += ' · ' + n.board.name;
  return h('div', { class: 'stack6', 'data-key': 'fw-' + n.serial },
    h('div', { class: 'wifist' }, h('span', { class: newer ? 'strong' : 'muted' }, status),
      newer || n.newer_here ? h('span', { class: 'mono sm changed' }, '▲ ' + (n.newer_here?.version || avail) + (n.newer_here ? ' on this PC' : ' available')) : null),
    borrowOffer(n),
    // A Pico W: no updates over the link, and why (greyed out rather than hidden).
    isSoftware(n) ? h('p', { class: 'sm muted' }, n.board.why) : null,
    !boardUpdates(n) && !isSoftware(n) ? h('div', { class: 'wrap gap8' }, h('button', { type: 'button', class: 'act', disabled: true, title: n.board.why }, 'Update'), h('span', { class: 'sm muted' }, n.board.why)) : null,
    boardUpdates(n) && !avail ? h('p', { class: 'sm muted' }, 'No node firmware ' + (n.board ? 'for the ' + n.board.name + ' ' : '') + 'to install on this PC.') : null,
    newer && !n.plugged_in ? notice('Connect the node, by USB or Wi-Fi, to update it.', 'info') : null,
    newer && n.plugged_in && tooOld ? notice('This node’s firmware can’t update itself. Flash ' + OTA_FIRMWARE + ' or later by USB once (see Nodes → Set up and update); after that, updates come from here.', 'info') : null,
    newer && n.plugged_in && !tooOld && st.firmware_signing && !st.firmware_signing.key && !isOlder(n.firmware, st.firmware_signing.first_signed) ? notice('Make a signing key first: run `' + st.firmware_signing.command + '` on this PC. This node takes only updates signed by it.', 'warn') : null,
    newer && n.plugged_in && !tooOld ? (updateAsk(st, n) || h('div', { class: 'wrap gap8' },
      updateButton(n, 'Update to ' + avail, running),
      h('span', { class: 'sm muted' }, 'Over ' + linkName(n) + '. Controllers stay connected while it sends, then drop for a few seconds while the node restarts.'))) : null,
    back && n.plugged_in && !canBack ? h('p', { class: 'sm muted' }, belowFloor
      ? 'Nodes don’t go back to ' + avail + ' from here: firmware older than ' + GO_BACK_FLOOR + ' takes unsigned updates.'
      : 'Going back to ' + avail + ' from here needs node firmware ' + GO_BACK_FIRMWARE + ' or later. You can still flash it by USB drive (see Nodes → Set up and update).') : null,
    back && n.plugged_in && canBack ? (backAsk(st, n) || h('div', { class: 'wrap gap8' },
      h('button', { type: 'button', class: 'act', disabled: running, onclick: () => { store.ui.backAsk = n.serial; emit(); } }, 'Go back to ' + avail + '…'),
      h('span', { class: 'sm muted' }, 'Installs the older firmware this PC has. You’re asked to confirm first.'))) : null,
    u.state === 'sending' ? progressBar(u.percent, 'Firmware sent') : null,
    u.text ? h('p', { class: 'sm ' + (u.kind === 'bad' ? 'bad' : u.kind === 'ok' ? 'strong' : 'muted'), role: u.kind === 'bad' ? 'alert' : 'status' }, updateText(u)) : null);
}

// ---------- Wi-Fi ----------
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

  return h('div', { class: 'stackg', 'data-key': 'wifi-' + n.serial },
    h('div', { class: 'wifist' }, h('span', { class: info.kind === 'bad' ? 'bad strong' : info.kind === 'ok' ? 'strong' : 'muted' }, info.text)),
    n.wifi && n.wifi.state === 'not_found' ? h('p', { class: 'sm muted' }, 'The node only sees 2.4 GHz networks. Scan to see which it can find.') : null,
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


// ---------- its own settings ----------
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
    note(QUIET_HINT),
    why ? h('p', { class: 'sm muted' }, 'Quiet needs node firmware ' + QUIET_FIRMWARE + ' — update it under Nodes → Set up and update.') : null);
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
  const edit = () => { if (ui.lightDraft?.serial !== n.serial) ui.lightDraft = { serial: n.serial, kind: now.kind, pins: [...now.pins], inverted: !!now.inverted, rgb_order: !!now.rgb_order }; return ui.lightDraft; };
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
    note(shown.kind === 'board'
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
    note('A small read-only page' + (pageOn && url ? ' at ' + url : '') + ' showing this node’s name, how it is connected and how many devices it has to anyone on your network. Off unless you turn it on.'),
    old ? h('p', { class: 'sm muted' }, 'Needs node firmware ' + STATUS_PAGE_FIRMWARE + ' — update it under Nodes → Set up and update.') : null,
    enabled && pageOn && url ? h('a', { href: url, target: '_blank', rel: 'noopener noreferrer' }, 'Open ' + url) : null);
}

// Clusters: the server the node goes back to whenever that server is connected, or any server.
function homeRow(st, n, save) {
  const cl = st.computers?.cluster;
  if (!cl?.in_cluster) return null;
  const servers = (cl.members || []).filter((m) => m.state !== 'removed');
  // A node on USB always stays with the PC it's plugged into (owner, 2026-12-17).
  const usb = n.plugged_in && n.link === 'usb';
  const home = !usb && servers.find((m) => m.id === n.home);
  return h('div', null, h('p', { class: 'lbl' }, 'Home server'),
    joined(choose({ label: 'Home server', value: usb ? '' : n.home || '', disabled: usb, onPick: (v) => save({ home: v || null }),
      options: [['', 'Any server'], ...servers.map((m) => [m.id, m.this ? 'This PC' : m.name])] }), home ? opens('#/network/' + encodeURIComponent(home.id), home.name, nodeLabel(n)) : null),
    note(usb
      ? 'Not available for nodes on USB: it stays with the PC it’s plugged into.'
      : 'With a home server, a node on Wi-Fi goes back to it whenever that server is connected; its devices pause for about 15 s while it moves. If it can’t reach its home, it stays where it is and tries again in 10 minutes. Any server: it stays with whichever server it reached, unless Nodes → Wi-Fi → Rebalance nodes moves it.'));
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
    joined(choose({ id: 'cpreset', label: 'Console preset', value: p.id, disabled: !takes, onPick: (v) => { store.ui.consoleOwn = null; save({ console_preset: v }); }, options: presets(st).map((x) => [x.id, x.name]) }), opens('#/consoles', 'the console presets', nodeLabel(n))),
    takes ? note('It shows itself as ' + presetText(shown) + '. Another choice restarts the node; if the console doesn’t see the controllers then, unplug the node and plug it in again.')
      : notice('It shows itself as 4 wired Pro Controllers. Other consoles need node firmware 0.20.0 — update it under Nodes → Set up and update.', 'info'),
    takes && !own && presetLimit(shown) ? notice(presetLimit(shown)) : null,
    takes && shown.changed ? note('Changed for this node only. Choosing another console drops these changes.') : null,
    takes ? own ? consoleOwn(n, own) : h('div', { class: 'wrap gap8' },
      h('button', { type: 'button', class: 'act', onclick: () => { store.ui.consoleOwn = { serial: n.serial, ...optionsOf(shown) }; emit(); requestAnimationFrame(() => document.getElementById('cp-kind')?.focus()); } }, 'Change for this node…'),
      shown.changed ? h('button', { type: 'button', class: 'act', title: 'As in the preset ' + p.name + ' again', onclick: () => save({ console_own: null }) }, 'Back to the preset') : null) : null);
}

// Waking a sleeping Switch 2 (service: web/console_wake.rs). The nodes send what one of its own controllers would, so
// one is needed once: any node that hears it call the Switch offers it here.
const canWake = (n) => { const [a, b] = (n.firmware || '0.0').split('.').map(Number); return n.plugged_in && (a > 0 || b >= 22); };
// The Switch can cut its node's power as it goes to sleep: that's when this is needed.
const wakesWhileOff = (st, n) => !n.plugged_in && shownBy(st, n)?.shows_as === 'pro' && (!!n.console_wake || consoles(st).some((c) => c.id === 'node:' + n.serial) || (st.console_names || []).some((c) => c.usb?.includes(n.serial)));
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
      note('Tap HOME (PS, Xbox) or + (Options, Menu) on a connected controller that plays here, or press Wake now. No need to hold it: the Switch takes about 7 seconds to start. Every node with Bluetooth on sends the call; one has to be near the Switch.'),
      h('div', { class: 'wrap gap8' },
        h('button', { type: 'button', class: 'act', disabled: store.saved[key]?.state === 'saving', onclick: wake }, 'Wake now'),
        h('button', { type: 'button', class: 'act', onclick: () => change(n.serial) }, 'Set up again…'),
        h('button', { type: 'button', class: 'act', onclick: () => keep(null) }, 'Remove')),
      store.ui.wakeSent === n.serial ? h('p', { class: 'sm muted', role: 'status' }, 'Calling the Switch for 3 seconds.') : null,
      saveFailed(store, key))
    : h('div', null, note('Only a Switch 2 can be woken, not the first Switch. You need one of its own controllers once.'),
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
export function usbPort(st, n, ns, save) {
  const pad = isPadNode(n);
  const value = pad ? 'computer' : ns.usb_port || 'computer';
  const onConsole = !!n.console?.connected; // what it started as: a change counts from its next start
  const wifi = n.link === 'wifi' || n.wifi?.state === 'connected';
  const there = st.devices.filter((d) => d.connected && (d.console_node ? d.console_node === n.serial : d.plays_on === 'node:' + n.serial)).length;
  const pick = (v) => { if (v === value) return; if (v === 'computer' && there) { store.ui.usbAsk = n.serial; emit(); } else save({ usb_port: v }); };
  const done = () => { store.ui.usbAsk = null; emit(); };
  return h('div', { class: 'stack6' }, h('p', { class: 'lbl' }, 'What the USB port is for'),
    group({ label: 'USB port', value, onPick: pick, options: [['computer', 'PC'], ['console', 'Console', pad ? 'It’s a Bluetooth controller now' : !wifi && value !== 'console' ? 'Needs Wi-Fi' : null]] }),
    store.ui.usbAsk === n.serial ? confirmBox({ id: 'usb-' + n.serial, title: 'Stop playing on this console?', why: (there === 1 ? 'The controller' : 'The ' + there + ' controllers') + ' playing there will play on a PC, or wait.', yes: 'Change to PC',
      onYes: () => { store.ui.usbAsk = null; save({ usb_port: 'computer' }); }, onNo: done }) : null,
    note('What it’s plugged into. A change to Console counts from the next time the node is plugged in.'),
    value === 'console' && !onConsole ? notice('Now unplug it and plug it into the console.' + (shownBy(st, n)?.shows_as === 'pro' ? ' On a Switch, turn on System Settings → Controllers and Sensors → Pro Controller Wired Communication first.' : ''), 'info') : null,
    value === 'console' && onConsole ? note(consoleText(n.console) + '. Choose who plays there under Plays on, on Home or in Devices.') : null,
    note(value === 'console' || wifi ? 'As a console’s node it can’t be reached by USB from a PC, only over Wi-Fi. To get it back without Wi-Fi, hold its BOOTSEL button for 10 seconds: three quick flashes mean PC, five mean Console.' : 'Console needs the node on Wi-Fi, as that’s then the only way to reach it. Set up its Wi-Fi first.'),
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
    note('When this node can’t reach any server for this long, it lets its devices go so they connect through another node. It turns Bluetooth on again as soon as a server is back. 0: never.'));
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
      head, h('p', { class: 'sm muted' }, 'This is a Bluetooth adapter run as a software node. To remove it, use Stop using or Give back under Bluetooth adapters at the bottom of Nodes' + (n.held_by ? ', beside ' + n.held_by.name : '') + '.'));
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
        ? [' Or turn on ', linkTo('#/wifi', 'Wi-Fi → “Hold off Wi-Fi scans while playing”', nodeLabel(n)), '.'] : null));
}

// ---------- the page ----------
// A group of settings with its own heading; nothing when it has nothing to show.
const part = (id, title, badge, ...inside) => (inside.flat().some(Boolean)
  ? h('section', { class: 'panel stackg nset', 'data-key': id, 'aria-labelledby': id + '-h' }, h('div', { class: 'between' }, h('h2', { id: id + '-h', class: 'h2' }, title), badge), inside) : null);

// What it does now, side by side.
function readouts(st, n) {
  const box = (label, value, more, title, href) => {
    const kids = [h('span', { class: 'lbl' }, label), h('span', { class: 'strong500' }, value), more ? h('span', { class: 'sm muted wrapany' }, more) : null];
    return href && !isLimited() ? tile(href, nodeLabel(n), kids, { title: title || null }) : h('div', { title: title || null }, kids);
  };
  const holder = n.plugged_in && (st.computers?.cluster?.members || []).find((m) => m.id === (n.held_by?.id || st.computers?.this?.id));
  const on = n.plugged_in;
  const rssi = n.link === 'wifi' ? n.wifi?.rssi : null;
  const avail = availFor(st, n), old = !isSoftware(n) && isOlder(n.firmware, avail);
  return h('div', { class: 'readouts' },
    box('Connected by', !on ? offlineText(n).replace('Offline: ', 'Offline, ') : linkName(n) === 'software' ? 'Its PC’s own adapter' : linkName(n) + (n.wifi?.ssid && n.link === 'wifi' ? ', ' + n.wifi.ssid : ''),
      [rssi != null ? 'Signal: ' + signalText(rssi, WIFI_WEAK_DBM).toLowerCase().replace('dbm', 'dBm') : null, holder ? 'held by ' + (holder.this ? 'this PC' : holder.name) : n.held_by ? 'held by ' + n.held_by.name : null].filter(Boolean).join(', '), null, holder ? '#/network/' + encodeURIComponent(holder.id) : null),
    box('Devices', on ? n.devices + ' of ' + n.max_devices : '—'),
    on && n.busy != null ? box('Busy', h('span', { class: isCrowded(n) ? 'warnv' : null }, n.busy + ' %' + (isCrowded(n) ? ', crowded' : '')), null, 'How much of the time its radio is in use, estimated from what its devices send', '#/choosing/crowded') : null,
    box('Input delay', on ? num(typicalMs(n), 'ms') : '—', on && n.delay ? 'at worst ' + num(n.delay.worst_ms, 'ms') : null, delayTitle(n)),
    box('Firmware', n.firmware || 'not known yet', isSoftware(n) ? 'comes with Blueteeth' : old ? avail + ' is available' : null, null, old ? '#/nodes/firmware' : null));
}

// What is connected to it, each with the way to its page.
function onNow(st, n) {
  const here = visibleDevices(st).filter((d) => d.connected && nodeOf(d) === n.serial);
  if (!n.plugged_in || !here.length) return null;
  return h('div', null, h('p', { class: 'lbl' }, 'On it now'), h('ul', { class: 'qslist' }, here.map((d) => {
    const word = d.rssi != null ? signalWord(d.rssi, weakLevel(store.settings)) : '';
    return h('li', { class: 'qscard', 'data-key': d.address }, h('span', { 'aria-hidden': 'true' }, deviceIcon(d, 22)), h('div', { class: 'grow' }, linkTo('#/devices/' + d.address, devLabel(d), nodeLabel(n), { cls: 'link strong500' })),
      word ? h('span', { class: 'sm ' + (word === 'weak' ? 'warnv' : 'muted') }, word[0].toUpperCase() + word.slice(1) + ' signal') : null);
  })));
}
// What it's used for, or that it has too much to carry.
function newsOf(st, n) {
  const u = usedFor(st, n);
  return [u ? h('div', { class: 'notice info', role: 'note' }, h('span', null, u.e.tv ? 'This node is the remote of ' : 'Used for ', linkTo(endHref(u.e), u.e.name, nodeLabel(n)), u.player ? ', player ' + u.player : '', u.e.tv ? '. Devices still connect through it.' : '. What the console sees is set there.')) : null,
    isCrowded(n) ? h('div', { class: 'notice warn', role: 'note' }, h('span', null, 'Crowded: its radio is in use ' + n.busy + ' % of the time, so input can stutter. ',
      store.settings?.roaming?.less_busy === false ? 'Devices still choose it by signal. ' : 'Bluetooth LE devices that connect now choose another node that hears them well enough. ', linkTo('#/choosing/crowded', 'Change how they choose', nodeLabel(n)))) : null];
}

// The node's serial, addresses and counters: for a bug report, or to find it in a router.
function technical(n) {
  const rows = [['Serial', n.serial], ['Board', n.board?.name], ['Headphones and speakers', n.board ? (n.board.sound ? 'yes, one at a time' : 'no') : null], ['Their microphone', n.board?.sound ? (n.board.microphone ? 'yes, for PCs with Linux' : 'no') : null], ['IP address', n.wifi?.ip], ['Bluetooth address', n.identity?.address],
    ['Its own Bluetooth address', n.identity && n.identity.address !== n.identity.factory ? n.identity.factory : null],
    ['Frames', n.plugged_in ? num(n.frames_per_s, '/s', 0) : null], ['Dropped', n.plugged_in ? n.dropped : null], ['Protocol', n.protocol]];
  return h('details', { class: 'techbox', 'data-key': 'tech-' + n.serial }, h('summary', null, 'Technical details'),
    rows.filter(([, v]) => v != null && v !== '').map(([k, v]) => h('div', { class: 'between sm srow' }, h('span', { class: 'muted' }, k), h('span', { class: 'mono wrapany' }, String(v)))));
}

// Name, room and signal correction are kept by the service; the rest are the node's own, shown only when it lists them.
export function nodePage(st, n, chip) {
  const f = st.features || {};
  const ns = n.settings || { supported: null, keys: [] };
  const on = ns.supported === true && n.plugged_in;
  const has = (k) => on && (ns.keys || []).includes(k);
  const ui = store.ui;
  const act = store.saved['node-action:' + n.serial];
  const save = (partial) => setNodeSettings(n.serial, partial);
  const sets = !!f.node_settings;
  let nodeNote = null;
  if (!sets) nodeNote = notice('Node settings aren’t available yet.');
  else if (ns.supported === false) nodeNote = notice('More settings need node firmware ' + SETTINGS_FIRMWARE + ' — update it under Nodes → Set up and update.', 'info');
  else if (!n.plugged_in) nodeNote = notice('Some settings are kept on the node itself. They show here once it’s connected.', 'info');
  else if (ns.supported !== true) nodeNote = h('p', { class: 'sm muted nomar', role: 'status' }, 'Waiting for the node to send its settings…');
  const askRestart = ui.restartAsk === n.serial;
  let actMsg = null;
  if (act && act.state === 'error') actMsg = errorLine('Couldn’t do that', act.msg, 'Check that the node is connected, then try again.');
  else if (act && act.state === 'saved') actMsg = h('p', { class: 'sm muted' + spent(act.at), role: 'status' }, act.what === 'restart' ? 'Restarting… Its devices drop for a few seconds.' : 'Blinking for 10 seconds.');
  const drops = n.devices > 0 ? 'Its ' + (n.devices === 1 ? 'device drops' : n.devices + ' devices drop') + ' for a few seconds.' : '';

  const head = h('header', { class: 'panel c-tl stackg' },
    h('a', { class: 'backlink', href: '#/nodes' }, '← All nodes'),
    h('div', { class: 'wrap gap12 nodehead' }, nodeLookButton(n),
      h('div', null, h('div', { class: 'phead wrap' }, h('h1', { class: 'h1 wrapany', 'data-focus': '' }, nodeLabel(n)), chip(), mark(n.plugged_in ? 'nodeok' : 'nodeoff'), isLimited() ? null : onMap('n:' + n.serial, nodeLabel(n))),
        seenLine(n) ? h('p', { class: 'sm muted nomar wrapany' }, seenLine(n), '.') : n.room_name && n.room_name !== nodeLabel(n) ? h('p', { class: 'sm muted nomar' }, n.room_name) : null),
      askRestart || !sets ? null : h('div', { class: 'wrap gap8' },
        h('button', { type: 'button', class: 'act', disabled: !on, title: 'Blinks its light for 10 seconds', onclick: () => { nodeAction(n.serial, 'identify'); } }, 'Identify'),
        h('button', { type: 'button', class: 'act', disabled: !on, onclick: () => { ui.restartAsk = n.serial; emit(); } }, 'Restart…'))),
    askRestart ? confirmBox({ id: 'rst-' + n.serial, title: 'Restart ' + (n.name || 'this node') + '?', why: drops, yes: 'Restart',
      onYes: () => { ui.restartAsk = null; nodeAction(n.serial, 'restart'); }, onNo: () => { ui.restartAsk = null; emit(); } }) : null,
    actMsg, readouts(st, n), newsOf(st, n), onNow(st, n), stutterSection(st, n), nodeNote);

  const place = sets ? part('np-place', 'Name and place', savedBadge(store, 'node:' + n.serial),
    h('div', null, h('label', { for: 'nname', class: 'lbl block' }, 'Name'),
      field({ id: 'nname', value: n.name || '', label: 'Name', width: 260, placeholder: 'Such as TV shelf',
        onCommit: (v) => { const t = v.trim(); if (t !== (n.name || '')) save({ name: t || null }); } })),
    st.rooms ? h('div', null, h('label', { for: 'nroom', class: 'lbl block' }, 'Room'),
      roomPicker(st, { id: 'nroom', value: n.room_id, onPick: (room) => save({ room }) }),
      note('A room can hold several nodes. ', linkTo('#/', 'Rooms are named and put in order on Home', nodeLabel(n)), ', under Edit rooms.')) : null,
    homeRow(st, n, save)) : null;
  const bluetooth = part('np-bt', 'Bluetooth', null,
    f.node_bluetooth ? bluetoothSection(st, n) : null,
    sets && has(1) ? h('div', null, h('p', { class: 'lbl' }, 'Most devices at once'),
      choose({ label: 'Most devices at once', value: ns.max_devices, onPick: (v) => save({ max_devices: v }), options: [1, 2, 3, 4, 5, 6, 7, 8].map((x) => [x, String(x)]) }),
      note('Over this, new connections are refused here; the device tries another node.')) : null,
    sets && has(3) ? h('div', null, h('p', { class: 'lbl' }, 'Transmit power'),
      slider({ id: 'txp-' + n.serial, label: 'Transmit power in dBm', min: -12, max: 9, step: 3, value: ns.tx_power_dbm ?? 3,
        fmt: (v) => (v > 0 ? '+' : v < 0 ? '−' : '') + Math.abs(v) + ' dBm', onCommit: (v) => save({ tx_power_dbm: v }) }),
      note('Higher reaches a little further; lower keeps a node from pulling devices out of the next room. It helps the node’s signal reach the device, not the device’s reach the node. ESP32 boards: −12 to +9 dBm, +3 until changed. A change applies as devices next connect; PlayStation and Switch controllers need the node restarted.')) : null,
    sets ? h('div', null, h('p', { class: 'lbl' }, 'Signal correction for this spot'),
      slider({ id: 'corr-' + n.serial, label: 'Signal correction in dB', min: -20, max: 20, value: n.signal_offset_db || 0,
        fmt: (v) => (v > 0 ? '+' : v < 0 ? '−' : '') + Math.abs(v) + ' dB', onCommit: (v) => save({ signal_offset_db: v }) }),
      note('Added to what this node hears when Blueteeth picks the node for a device. Raise it for a node tucked behind a TV; lower it for one that hears the next room too. ', linkTo('#/coverage', 'What it hears where', nodeLabel(n), { before: () => { ui.coverSignal = n.serial; } }))) : null,
    sets && has(REST_AFTER_KEY) ? restAfter(n, ns, save) : null,
    f.identity ? identitySection(st, n) : null);
  const remoteOf = (st.tvs || []).find((t) => t.node === n.serial), box = remoteOf && ends(st).find((e) => e.id === 'tv:' + remoteOf.id);
  // Being a TV box's remote (pages/tvs.js).
  const tv = part('np-tv', 'TV box', null, remoteOf ? h('p', { class: 'nomar' }, 'This node is the Bluetooth remote of ', box ? linkTo(endHref(box), remoteOf.name, nodeLabel(n)) : remoteOf.name, '. Controllers still connect through it.')
    : n.tv ? h('p', { class: 'sm muted nomar' }, 'This node can be the Bluetooth remote of a Google TV, Apple TV or Fire TV near it, beside its controllers. ', linkTo('#/pair/tv', 'Add a TV', nodeLabel(n))) : null);
  const pad = sets ? part('np-pad', 'Bluetooth controller', null, ...padCard(st, n)) : null;
  const usb = sets ? part('np-usb', 'USB port and console', null, has(USB_PORT_KEY) ? usbPort(st, n, ns, save) : wakesWhileOff(st, n) ? wakeBox(st, n) : null) : null;
  const light = sets ? part('np-light', 'Light', null, has(2) ? statusLight(ns, save) : null, has(LIGHT_FITTED_KEY) ? fittedLight(n, ns, save) : null) : null;
  const wifi = part('np-wifi', 'Wi-Fi', null, f.wifi_setup && !isSoftware(n) ? wifiSection(st, n) : null, sets && !isSoftware(n) ? statusPage(n, ns, on, save) : null);
  const firmware = part('np-fw', 'Firmware', null, f.ota ? updateSection(st, n) : null);
  const more = part('np-more', 'More', null, technical(n), f.node_forget ? removeSection(st, n) : null);
  return h('main', { class: 'main nodepage' }, head,
    h('div', { class: 'row loose' }, h('div', { class: 'col col2' }, place, bluetooth, light), h('div', { class: 'col col2' }, wifi, usb, pad, tv, firmware, more)));
}
