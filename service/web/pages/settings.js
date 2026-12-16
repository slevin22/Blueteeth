import { store, patchSettings, emit } from '../api.js';
import { h, group, slider, field, row, savedBadge, notice } from '../dom.js';

const SECTIONS = [['general', 'General'], ['controllers', 'Controller defaults'], ['pairing', 'Pairing'], ['advanced', 'Advanced']];
const onOff = [[true, 'On'], [false, 'Off']];

function sectionBody(sec, set) {
  const P = (grp) => (o) => patchSettings({ [grp]: o });
  if (sec === 'general') {
    const g = set.general, p = P('general');
    return [
      row({ label: 'Start with Windows', control: group({ label: 'Start with Windows', value: g.autostart, onPick: (v) => p({ autostart: v }), options: onOff }), hint: 'The service always runs; this is the tray icon.' }),
      row({ label: 'Open the window when it starts', control: group({ label: 'Open the window when it starts', value: g.open_on_start, onPick: (v) => p({ open_on_start: v }), options: [['always', 'Always'], ['first_run', 'First run only'], ['never', 'Never']] }) }),
      row({ label: 'Window opens in', control: group({ label: 'Window opens in', value: g.window, onPick: (v) => p({ window: v }), options: [['app', 'Its own app window'], ['browser', 'My browser']] }) }),
      row({ label: 'Look', control: group({ label: 'Look', value: g.theme, onPick: (v) => p({ theme: v }), options: [['dark', 'Dark'], ['light', 'Light'], ['system', 'Follow Windows']] }) }),
      row({ label: 'Notifications', control: group({ label: 'Notifications', value: g.notifications, onPick: (v) => p({ notifications: v }), options: [['connections', 'Connections'], ['battery', 'Low battery'], ['problems', 'Problems only'], ['off', 'Off']] }) }),
      row({ label: 'Check for Roamba updates', control: group({ label: 'Check for Roamba updates', value: g.check_updates, onPick: (v) => p({ check_updates: v }), options: onOff }) }),
    ];
  }
  if (sec === 'controllers') {
    const c = set.controllers, p = P('controllers');
    return [
      row({ label: 'New controllers appear as', control: group({ label: 'New controllers appear as', value: c.presentation, onPick: (v) => p({ presentation: v }), options: [['native', 'Their own kind'], ['xbox360', 'Xbox 360']] }), hint: 'Generic pads with no profile always appear as Xbox 360.' }),
      row({ label: 'Nintendo buttons on an Xbox layout', control: group({ label: 'Nintendo buttons on an Xbox layout', value: c.nintendo_layout, onPick: (v) => p({ nintendo_layout: v }), options: [['position', 'By position'], ['label', 'By label']] }), hint: 'By position: the right button is always Xbox B. By label: A stays A.' }),
      row({ label: 'New Joy-Cons', control: group({ label: 'New Joy-Cons', value: c.joycon, onPick: (v) => p({ joycon: v }), options: [['pair', 'Pair halves on one node'], ['single', 'Each on its own']] }) }),
      row({ label: 'Stick dead zone', forId: 's-dz', control: slider({ id: 's-dz', label: 'Stick dead zone', min: 0, max: 30, value: c.deadzone, fmt: (v) => v + ' %', onCommit: (v) => p({ deadzone: v }) }), hint: '0 leaves it to the game.' }),
      row({ label: 'Rumble strength', forId: 's-rm', control: slider({ id: 's-rm', label: 'Rumble strength', min: 0, max: 150, value: c.rumble, fmt: (v) => v + ' %', onCommit: (v) => p({ rumble: v }) }) }),
      row({ label: 'Warn when battery is below', control: group({ label: 'Warn when battery is below', value: c.battery_warning, onPick: (v) => p({ battery_warning: v }), options: [[0, 'Off'], [10, '10 %'], [20, '20 %']] }) }),
      row({ label: 'Disconnect idle controllers after', control: group({ label: 'Disconnect idle controllers after', value: c.idle_minutes, onPick: (v) => p({ idle_minutes: v }), options: [[0, 'Never'], [5, '5 min'], [15, '15 min'], [30, '30 min']] }), hint: 'Saves their battery. Keyboards and mice are never disconnected.' }),
    ];
  }
  if (sec === 'pairing') {
    const c = set.pairing, p = P('pairing');
    return [
      row({ label: 'Look for devices for', control: group({ label: 'Look for devices for', value: c.scan_seconds, onPick: (v) => p({ scan_seconds: v }), options: [[10, '10 s'], [20, '20 s'], [40, '40 s'], [60, '60 s']] }) }),
      row({ label: "Pair from a node's BOOTSEL button", control: group({ label: 'Pair from BOOTSEL', value: c.bootsel_pairing, onPick: (v) => p({ bootsel_pairing: v }), options: onOff }), hint: 'A short press while running pairs the first device in pairing mode, without this window.' }),
      row({ label: 'Unknown devices that try to connect', control: group({ label: 'Unknown devices that try to connect', value: c.unknown, onPick: (v) => p({ unknown: v }), options: [['refuse', 'Refuse'], ['ask', 'Ask me']] }) }),
      row({ label: 'Pairings', control: h('div', { class: 'wrap gap8' }, ['Export…', 'Import…'].map((t) => h('button', { type: 'button', class: 'act', disabled: true }, t))), hint: 'Saving pairings to a file is not built yet.' }),
    ];
  }
  const a = set.advanced, p = P('advanced');
  const port = (key, id, label, hint) => row({ label, forId: id, hint, control: field({ id, mono: true, type: 'number', min: 1024, max: 65535, value: a[key], label, width: 100, onCommit: (v) => { const x = Math.round(Number(v)); if (x >= 1024 && x <= 65535) p({ [key]: x }); else emit(); } }) });
  return [
    port('usbip_port', 'a-usbip', 'USB/IP port', 'usbip-win2 attaches devices from here, on this PC only. Applies after the service restarts.'),
    port('window_port', 'a-win', 'Window port', 'Only reachable from this PC. Applies after the service restarts.'),
    row({ label: 'Pass these through unchanged', forId: 'a-pass', hint: 'VID:PID, comma separated. Same as --passthrough today.',
      control: field({ id: 'a-pass', mono: true, value: (a.passthrough || []).join(', '), label: 'Pass-through list', width: 260, onCommit: (v) => p({ passthrough: v.split(/[,\s]+/).map((x) => x.trim().toUpperCase()).filter(Boolean) }) }) }),
    row({ label: 'Read reports when a device connects', control: group({ label: 'Read reports when a device connects', value: a.read_reports, onPick: (v) => p({ read_reports: v }), options: onOff }) }),
    row({ label: 'Log detail', control: group({ label: 'Log detail', value: a.log_detail, onPick: (v) => p({ log_detail: v }), options: [['normal', 'Normal'], ['detailed', 'Detailed']] }), hint: 'Never records pairing keys.' }),
    row({ label: 'Keep logs for', control: group({ label: 'Keep logs for', value: a.keep_logs_days, onPick: (v) => p({ keep_logs_days: v }), options: [[1, '1 day'], [7, '7 days'], [30, '30 days']] }) }),
    row({ label: 'Diagnostics', control: h('button', { type: 'button', class: 'act', disabled: true }, 'Save a diagnostics file…'), hint: 'Not built yet.' }),
    row({ label: 'Start over', control: h('button', { type: 'button', class: 'act danger', disabled: true }, 'Reset settings to defaults…'), hint: 'Not built yet. Pairings are kept.' }),
  ];
}

export default function settings({ chip }) {
  const set = store.settings;
  const sec = store.ui.settingsSec;
  const title = Object.fromEntries(SECTIONS)[sec];
  const navp = h('nav', { class: 'panel snav', 'aria-label': 'Settings sections' },
    h('div', { class: 'between' }, h('h1', { class: 'h1 tight2' }, 'Settings'), chip()),
    SECTIONS.map(([id, l]) => h('button', { type: 'button', class: 'sbtn', 'aria-current': id === sec ? 'true' : null, onclick: () => { store.ui.settingsSec = id; emit(); } }, l)),
    h('p', { class: 'sm muted pad10' }, 'Each device can override the controller defaults on its own page. Players and signal settings live on the Players and Signal pages.'));
  const body = h('section', { class: 'panel c-tr grow2', 'aria-label': title },
    h('div', { class: 'between' }, h('h2', { class: 'h2' }, title), savedBadge(store, 'settings')),
    set ? h('div', { class: 'setlist' }, sectionBody(sec, set)) : notice("The service didn't send its settings. Try reloading this page."));
  return h('main', { class: 'main' }, h('div', { class: 'row grow' }, navp, body));
}
