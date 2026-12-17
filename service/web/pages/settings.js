import { store, patchSettings, emit, LAN, ONLY_HERE, setPerServer } from '../api.js';
import { h, group, slider, field, row, savedBadge, notice, folderNotice, badInput, inputNote, hhmm } from '../dom.js';
import { pairingsRow, diagnosticsRow, resetRow } from '../tools.js';
import { ROOM, ON_OFF } from '../rooms.js';
import { mqttRows } from './mqtt.js';

const SECTIONS = [['general', 'General'], ['controllers', 'Controller defaults'], ['pairing', 'Pairing'], ['rooms', 'Choosing a room'], ['mqtt', 'Home Assistant'], ['advanced', 'Advanced']];
const onOff = [[true, 'On'], [false, 'Off']];

const minus = (v) => (v < 0 ? '−' + Math.abs(v) : String(v));

// Which room a device connects in (docs/room-choosing.md). Sent to nodes on firmware 0.11. Labels: rooms.js.
function roomRows(r, p) {
  const weakOn = r.weak_dbm < 0;
  const sl = (id, label, min, max, value, fmt, key, step) =>
    slider({ id, label, min, max, step, value: Math.max(min, Math.min(max, value)), fmt, onCommit: (v) => p({ [key]: v }) });
  const choice = (key, value, onPick, options) => row({ label: ROOM[key].label, hint: ROOM[key].hint, control: group({ label: ROOM[key].label, value, onPick, options: options || ON_OFF }) });
  const knob = (key, id, min, max, value, fmt, step) => row({ label: ROOM[key].label, forId: id, hint: ROOM[key].hint, control: sl(id, ROOM[key].label, min, max, value, fmt, key, step) });
  return [
    choice('by_signal', r.by_signal, (v) => p({ by_signal: v }), ROOM.by_signal.options),
    knob('window_ms', 'r-win', 50, 500, r.window_ms, (v) => v + ' ms', 10),
    knob('margin_db', 'r-mar', 0, 20, r.margin_db, (v) => v + ' dB'),
    choice('prefer_last', r.prefer_last, (v) => p({ prefer_last: v })),
    choice('weak_on', weakOn, (v) => p({ weak_dbm: v ? -85 : 0 })),
    weakOn ? knob('weak_dbm', 'r-weak', -100, -50, r.weak_dbm, (v) => minus(v) + ' dBm') : null,
    knob('deny_s', 'r-deny', 1, 60, r.deny_s, (v) => v + ' s'),
    choice('handoff', r.handoff, (v) => p({ handoff: v })),
    r.handoff ? [
      row({ label: 'When signal stays below', forId: 'r-hdb', control: sl('r-hdb', 'When signal stays below', -100, -50, r.handoff_dbm, (v) => minus(v) + ' dBm', 'handoff_dbm') }),
      row({ label: 'For', forId: 'r-hs', control: sl('r-hs', 'For', 1, 30, r.handoff_s, (v) => v + ' s', 'handoff_s') }),
      row({ label: 'Not again for', forId: 'r-hc', control: sl('r-hc', 'Not again for', 5, 120, r.handoff_cooldown_s, (v) => v + ' s', 'handoff_cooldown_s', 5) }),
      // Which kinds move (node key 0x0E); all On, so turning moving on moves every device.
      ['handoff_mice', 'handoff_keyboards', 'handoff_controllers', 'handoff_other'].map((k) => choice(k, r[k] !== false, (v) => p({ [k]: v }))),
    ] : null,
    choice('grace_s', r.grace_s, (v) => p({ grace_s: v }), [[0, 'Off'], [2, '2 s'], [5, '5 s'], [10, '10 s']]),
  ];
}

// Over the network the service refuses changes to these sections. A disabled fieldset disables every input,
// select and button inside it, and it is rebuilt with the page, so nothing can be missed.
// A setting that can differ per server. Outside a cluster the row is this PC's value, as before. In a cluster the row
// is the cluster default, and under it each server ("This PC" first): the default greyed out with "Set its own", or
// its own value with "Use the default". make({ value, onPick, id, disabled }) draws the control.
function perServer(path, { label, hint, mine, setMine, make, id }) {
  const cl = store.state?.computers?.cluster;
  const ps = cl?.per_server;
  if (!ps || !ps.fields?.includes(path)) return row({ label, forId: id, hint, control: make({ value: mine, onPick: setMine, id }) });
  const def = path in ps.defaults ? ps.defaults[path] : mine;
  const members = (cl.members || []).filter((m) => m.state !== 'removed').sort((a, b) => (b.this ? 1 : 0) - (a.this ? 1 : 0));
  const own = members.filter((m) => path in (ps.servers[m.id] || {}));
  const lines = members.map((m) => {
    const name = m.this ? 'This PC' : m.name;
    const mineHere = ps.servers[m.id] || {};
    const sub = id ? id + '-' + m.id : null;
    if (!(path in mineHere)) {
      return h('div', { class: 'psrow' }, h('span', { class: 'psname' }, name),
        h('span', { class: 'psdef', title: 'Uses the cluster default' }, make({ value: def, onPick: () => {}, id: sub, disabled: true })),
        h('button', { type: 'button', class: 'act', 'aria-label': 'Set its own ' + label.toLowerCase() + ' for ' + name, onclick: () => setPerServer(m.id, path, def) }, 'Set its own'));
    }
    return h('div', { class: 'psrow own' }, h('span', { class: 'psname' }, name, h('span', { class: 'psmark', title: 'Its own value' }, ' •')),
      make({ value: mineHere[path], onPick: (v) => setPerServer(m.id, path, v), id: sub }),
      h('button', { type: 'button', class: 'act', 'aria-label': 'Use the default ' + label.toLowerCase() + ' on ' + name, onclick: () => setPerServer(m.id, path, null) }, 'Use the default'));
  });
  return h('div', { class: 'psset' },
    row({ label, forId: id, hint: (hint ? hint + ' ' : '') + 'Cluster default' + (own.length ? '; ' + own.length + ' of ' + members.length + ' servers use their own.' : ', used by every server.'),
      control: make({ value: def, onPick: (v) => setPerServer('default', path, v), id }) }),
    h('div', { class: 'pslist', role: 'group', 'aria-label': label + ' on each server' }, lines));
}

function lock(rows, said = false) {
  if (!LAN) return rows;
  return [said ? null : notice(ONLY_HERE + ': change these in Blueteeth on the computer.', 'info'), h('fieldset', { class: 'locked', disabled: true }, rows)];
}

// How the last look for a new version went. A failed one is no problem: it's tried again by itself.
function checkedText() {
  const u = store.state?.update;
  if (!u?.on) return '';
  if (u.error) return ' The last check didn’t get through; it tries again by itself.';
  return u.checked ? ' Last checked at ' + hhmm(u.checked) + '.' : '';
}

function sectionBody(sec, set) {
  const P = (grp) => (o) => patchSettings({ [grp]: o });
  if (sec === 'general') {
    const g = set.general, p = P('general');
    const G = (key, label, options, hint) => perServer('general/' + key, { label, hint, mine: g[key], setMine: (v) => p({ [key]: v }),
      make: ({ value, onPick, disabled }) => group({ label, value, onPick, options, disabled }) });
    return [
      G('autostart', 'Start with Windows', onOff, 'The service always runs; this is the tray icon.'),
      G('open_on_start', 'Open the window when it starts', [['always', 'Always'], ['first_run', 'First run only'], ['never', 'Never']], 'When the tray icon starts, as at sign-in.'),
      G('window', 'Window opens in', [['app', 'Its own app window'], ['browser', 'My browser']], 'From the tray icon. Its own app window needs Microsoft Edge; without it, your browser.'),
      G('theme', 'Look', [['dark', 'Dark'], ['light', 'Light'], ['system', 'Follow Windows']], 'Follow Windows: light or dark as Windows (or this device) is set. Changes at once.'),
      G('notifications', 'Notifications', [['connections', 'Connections'], ['battery', 'Low battery'], ['problems', 'Problems only'], ['off', 'Off']], 'Shown by the tray icon. Each includes the ones after it. Problems: a node goes offline, an update fails, the service stops.'),
      G('check_updates', 'Check for new versions of Blueteeth', onOff, 'Once a day. Only a version signed by Blueteeth’s release key is shown, on Home and the Firmware page; nothing is downloaded or installed.' + checkedText()),
    ];
  }
  if (sec === 'controllers') {
    const c = set.controllers, p = P('controllers');
    return [
      row({ label: 'New controllers appear as', control: group({ label: 'New controllers appear as', value: c.presentation, onPick: (v) => p({ presentation: v }), options: [['native', 'Their own kind'], ['xbox360', 'Xbox 360']] }), hint: 'Xbox 360 changes PlayStation and Switch controllers. Xbox, Steam and Wii U controllers and other controllers already appear as one; keyboards and mice never change. Connected controllers it changes are plugged back in, in Windows, at once.' }),
      row({ label: 'Nintendo buttons on an Xbox layout', control: group({ label: 'Nintendo buttons on an Xbox layout', value: c.nintendo_layout, onPick: (v) => p({ nintendo_layout: v }), options: [['position', 'By position'], ['label', 'By label']] }), hint: 'For Switch and Wii U controllers shown as Xbox 360. By position: the right button is always Xbox B. By label: A stays A. Changes at once.' }),
      row({ label: 'Joy-Con halves', control: group({ label: 'Joy-Con halves', value: c.joycon, onPick: (v) => p({ joycon: v }), options: [['pair', 'Together'], ['single', 'On their own']] }), hint: 'For Joy-Cons connecting for the first time. Together: two halves act as one controller. Connected Joy-Cons it changes are plugged back in, in Windows, at once.' }),
      row({ label: 'Stick dead zone', forId: 's-dz', control: slider({ id: 's-dz', label: 'Stick dead zone', min: 0, max: 30, value: c.deadzone, fmt: (v) => v + ' %', onCommit: (v) => p({ deadzone: v }) }), hint: 'A stick near the centre reads as centred; pushed all the way, it still reaches the edge. 0 leaves it to the game. Not for devices passed through unchanged.' }),
      row({ label: 'Rumble strength', forId: 's-rm', control: slider({ id: 's-rm', label: 'Rumble strength', min: 0, max: 100, value: Math.min(100, c.rumble), fmt: (v) => v + ' %', onCommit: (v) => p({ rumble: v }) }), hint: 'Of the strength the game asks for. 0 turns rumble off. Not for devices passed through unchanged.' }),
      row({ label: 'Warn when battery is below', control: group({ label: 'Warn when battery is below', value: c.battery_warning, onPick: (v) => p({ battery_warning: v }), options: [[0, 'Off'], [10, '10 %'], [20, '20 %']] }), hint: 'A notification from the tray icon when a controller’s battery drops below this. With Notifications on Connections, Off means no battery warnings; on Low battery, Off still warns below 15 %. Problems only and Off never warn.' }),
      row({ label: 'Disconnect idle controllers after', control: group({ label: 'Disconnect idle controllers after', value: c.idle_minutes, onPick: (v) => p({ idle_minutes: v }), options: [[0, 'Never'], [5, '5 min'], [15, '15 min'], [30, '30 min']] }), hint: 'With no button, stick or trigger moved for that long, the node disconnects it, to save its battery. Keyboards, mice and devices passed through are never disconnected. Nodes on firmware 0.11.1.' }),
    ];
  }
  if (sec === 'pairing') {
    const c = set.pairing, p = P('pairing');
    return [
      row({ label: 'Look for devices for', control: group({ label: 'Look for devices for', value: c.scan_seconds, onPick: (v) => p({ scan_seconds: v }), options: [[10, '10 s'], [20, '20 s'], [40, '40 s'], [60, '60 s']] }), hint: 'How long the Pair page looks each time you press Start looking.' }),
      row({ label: "Pair from a node's BOOTSEL button", control: group({ label: "Pair from a node's BOOTSEL button", value: c.bootsel_pairing, onPick: (v) => p({ bootsel_pairing: v }), options: onOff }), hint: 'A short press while the node runs pairs the first controller, keyboard or mouse in pairing mode, without this window; its light blinks fast meanwhile. Hold it 2 s to stop. Nodes on firmware 0.11.10.' }),
      row({ label: 'Unknown devices that try to connect', control: group({ label: 'Unknown devices that try to connect', value: c.unknown, onPick: (v) => p({ unknown: v }), options: [['refuse', 'Refuse'], ['ask', 'Ask me']] }), hint: 'A device that isn’t paired is refused. With Ask me, every page shows it for 20 s with Allow and Refuse. Nodes on firmware 0.11.10.' }),
      pairingsRow(),
    ];
  }
  if (sec === 'rooms') return roomRows(set.roaming, P('roaming'));
  if (sec === 'mqtt') {
    const inCluster = store.state?.computers?.cluster?.in_cluster;
    return [inCluster ? notice('In a cluster, these are this PC’s own: each server keeps its own Home Assistant settings.', 'info') : null, ...[].concat(lock(mqttRows(set)))];
  }
  const a = set.advanced, p = P('advanced');
  // Both ports are read when the service starts (the badge says "applies on restart"). The service writes the
  // window's port beside its token, where the tray finds it; usbip-win2 is told the USB/IP port.
  const port = (key, id, label, max, hint) => perServer('advanced/' + key, { label, id, hint, mine: a[key], setMine: (x) => p({ [key]: x }),
    make: ({ value, onPick, id: fid, disabled }) => h('div', null, field({ id: fid, mono: true, type: 'number', min: 1024, max, value, label, width: 100, disabled, onCommit: (v) => { const x = Math.round(Number(v)); if (!badInput(store.ui.portErr, key, v.trim() !== '' && x >= 1024 && x <= max, 'Use a number from 1024 to ' + max + '.')) onPick(x); else emit(); } }), inputNote(store.ui.portErr, key)) });
  const A = (key, label, options, hint) => perServer('advanced/' + key, { label, hint, mine: a[key], setMine: (v) => p({ [key]: v }),
    make: ({ value, onPick, disabled }) => group({ label, value, onPick, options, disabled }) });
  const top = [
    port('usbip_port', 'a-usbip', 'USB/IP port', 65535, 'Default 3240. Applies when Blueteeth restarts. usbip-win2 attaches devices from this port, on this PC only. 1024 to 65535.'),
    port('window_port', 'a-win', 'Window port', 65534, 'Default 47800. Applies when Blueteeth restarts; the tray icon finds the new port by itself. Reachable only from this PC. With “Open this window from phones and tablets” on (Network), phones and tablets use the next port (' + (a.window_port + 1) + '), over HTTPS.'),
    row({ label: 'Pass these through unchanged', forId: 'a-pass', hint: 'VID:PID, comma separated. Same as --passthrough today.',
      control: field({ id: 'a-pass', mono: true, value: (a.passthrough || []).join(', '), label: 'Pass-through list', width: 260, onCommit: (v) => p({ passthrough: v.split(/[,\s]+/).map((x) => x.trim().toUpperCase()).filter(Boolean) }) }) }),
    row({ label: 'Read reports when a device connects', control: group({ label: 'Read reports when a device connects', value: a.read_reports, onPick: (v) => p({ read_reports: v }), options: onOff }) }),
    A('log_detail', 'Log detail', [['normal', 'Normal'], ['detailed', 'Detailed']], 'Detailed adds the service’s debug lines, for a bug report. Changes at once. Never records keys, passwords or the window’s token.'),
    A('keep_logs_days', 'Keep logs for', [[0, 'No files'], [1, '1 day'], [7, '7 days'], [30, '30 days']], 'A file a day in %ProgramData%\\Blueteeth\\logs; older ones are deleted. The Log page always shows the last 500 lines.'),
    perServer('advanced/update_url', { label: 'Update address', id: 'a-upd', hint: 'Where Blueteeth looks for new versions: an https:// address. Empty: Blueteeth’s own releases on GitHub. To stop checking, turn it off in General.',
      mine: a.update_url || '', setMine: (x) => p({ update_url: x }),
      make: ({ value, onPick, id, disabled }) => h('div', null, field({ id, mono: true, value: value || '', label: 'Update address', width: 260, disabled, onCommit: (v) => { const x = v.trim(); if (!badInput(store.ui.portErr, 'update_url', x === '' || /^https:\/\/\S+$/.test(x), 'Leave it empty, or start with https://.')) onPick(x); else emit(); } }), inputNote(store.ui.portErr, 'update_url')) }),
  ];
  // The diagnostics row stays usable over the network.
  return [...lock(top), diagnosticsRow(), ...lock([resetRow()], true)];
}

export default function settings({ chip }) {
  const set = store.settings;
  const sec = store.ui.settingsSec;
  const title = Object.fromEntries(SECTIONS)[sec];
  const navp = h('nav', { class: 'panel snav', 'aria-label': 'Settings sections', 'data-view': '' },
    h('div', { class: 'between' }, h('h1', { class: 'h1 tight2' }, 'Settings'), chip()),
    h('div', { class: 'stabs' }, SECTIONS.map(([id, l]) => h('button', { type: 'button', class: 'sbtn', 'aria-current': id === sec ? 'true' : null, onclick: () => { store.ui.settingsSec = id; emit(); } }, l))),
    h('p', { class: 'sm muted pad10' }, 'Each device can override the controller defaults on its own page. Players live on the Players page; each node’s signal correction on the Nodes page.'));
  const body = h('section', { class: 'panel c-tr grow2', 'aria-label': title },
    h('div', { class: 'between' }, h('h2', { class: 'h2' }, title), savedBadge(store, 'settings')),
    folderNotice(store.state),
    set ? h('div', { class: 'setlist' }, sectionBody(sec, set)) : notice("The service didn't send its settings. Try reloading this page."));
  return h('main', { class: 'main' }, h('div', { class: 'row grow' }, navp, body));
}
