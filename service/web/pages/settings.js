import { store, patchSettings, windowFiles, emit, isAdmin, LAN, ONLY_HERE, loadAccounts, saveAccount, removeAccount } from '../api.js';
import { scopePicker, scoped, otherServer } from '../scope.js';
import { h, group, choose, slider, field, row, savedBadge, notice, folderNotice, badInput, inputNote, numberField, confirmBox, hhmm } from '../dom.js';
import { pairingsRow, diagnosticsRow, resetRow } from '../tools.js';
import { ROOM, ON_OFF } from '../rooms.js';
import { touchpadRows } from '../touchpad.js';
import { mqttRows } from './mqtt.js';
import { upgradeRow } from './upgrade.js';
import { linkTo } from '../links.js';

const SECTIONS = [['general', 'General'], ['updates', 'Updates'], ['mqtt', 'Home Assistant'], ['advanced', 'Advanced']];

const minus = (v) => (v < 0 ? '−' + Math.abs(v) : String(v));

// Which room a device connects in (docs/room-choosing.md). Sent to nodes on firmware 0.11. Labels: rooms.js.
const sub = (title) => h('h3', { class: 'h3 setgroup' }, title);
function roomRows(r, p) {
  const weakOn = r.weak_dbm < 0;
  const sl = (id, label, min, max, value, fmt, key, step) =>
    slider({ id, label, min, max, step, value: Math.max(min, Math.min(max, value)), fmt, onCommit: (v) => p({ [key]: v }) });
  const choice = (key, value, onPick, options) => row({ label: ROOM[key].label, hint: ROOM[key].hint, control: group({ label: ROOM[key].label, value, onPick, options: options || ON_OFF }) });
  const knob = (key, id, min, max, value, fmt, step) => row({ label: ROOM[key].label, forId: id, hint: ROOM[key].hint, control: sl(id, ROOM[key].label, min, max, value, fmt, key, step) });
  const bySignal = r.by_signal !== false;
  return [
    sub('Bluetooth LE devices: Blueteeth picks the node'),
    choice('by_signal', r.by_signal, (v) => p({ by_signal: v }), ROOM.by_signal.options),
    !bySignal ? null : [knob('window_ms', 'r-win', 50, 500, r.window_ms, (v) => v + ' ms', 10),
    knob('weak_wait_ms', 'r-weakwait', 0, 3000, r.weak_wait_ms ?? 1500, (v) => (v ? (v / 1000).toFixed(1) + ' s' : 'Off'), 100),
    r.weak_wait_ms === 0 ? null : knob('weak_wait_dbm', 'r-weaklevel', -100, -40, r.weak_wait_dbm ?? -75, (v) => minus(v) + ' dBm'),
    knob('margin_db', 'r-mar', 0, 20, r.margin_db, (v) => v + ' dB'),
    choice('prefer_last', r.prefer_last, (v) => p({ prefer_last: v })),
    r.less_busy === undefined ? null : h('div', { id: 'sec-crowded' }, choice('less_busy', r.less_busy, (v) => p({ less_busy: v }), ROOM.less_busy.options),
      r.less_busy ? knob('crowded_percent', 'r-crowd', 20, 95, r.crowded_percent, (v) => v + ' % busy', 5) : null),
    ['controllers', 'mice', 'keyboards', 'other'].map((k) => wiredRow(r, p, k))],
    sub('Classic Bluetooth devices: they pick the node themselves'),
    choice('weak_on', weakOn, (v) => p({ weak_dbm: v ? -85 : 0 })),
    weakOn ? knob('weak_dbm', 'r-weak', -100, -50, r.weak_dbm, (v) => minus(v) + ' dBm') : null,
    knob('deny_s', 'r-deny', 1, 60, r.deny_s, (v) => v + ' s'),
    sub('While a device is connected'),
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

// Plugged-in nodes over Wi-Fi ones, per kind of device (settings.rs roaming.wired_*; rooms.rs choose_preferring).
const WIRED = { controllers: 'Controllers', mice: 'Mice', keyboards: 'Keyboards', other: 'Other devices' };
function wiredRow(r, p, kind) {
  const key = 'wired_' + kind, label = 'Prefer a plugged-in node: ' + WIRED[kind].toLowerCase(), on = !!r[key], id = 'r-' + key;
  return [row({ label, control: group({ label, value: on, onPick: (v) => p({ [key]: v }), options: ON_OFF }),
    hint: kind === 'controllers' ? 'On: a node plugged into a PC goes before one on Wi-Fi, even one that hears the device better.' : null }),
  on ? h('div', { class: 'subset' }, row({ label: 'Unless it hears it weaker than', forId: id,
    control: slider({ id, label: 'Unless a plugged-in node hears ' + WIRED[kind].toLowerCase() + ' weaker than', min: -100, max: -30, value: Math.max(-100, Math.min(-30, r[key + '_dbm'] ?? -75)), fmt: (v) => minus(v) + ' dBm', onCommit: (v) => p({ [key + '_dbm']: v }) }) })) : null];
}

// A setting that can differ per server: in a cluster it follows "Change settings for" (scope.js), and says whose
// value it shows. make({ value, onPick, id, disabled }) draws the control.
function perServer(path, { label, hint, mine, setMine, make, id }) {
  const x = scoped(path, mine, setMine);
  return row({ label, forId: id, hint: x.tag ? [hint ? hint + ' ' : null, x.tag] : hint, control: make({ value: x.value, onPick: x.onPick, id }) });
}

// Over the network the service refuses changes to these sections. A disabled fieldset disables every input,
// select and button inside it, and it is rebuilt with the page, so nothing can be missed.
// Notifications from the tray icon (owner, 2026-12-17): a master switch on top and one per kind, all off by default.
// Each is a per-server setting (general/notifications/<kind>), so it follows "Change settings for".
const KINDS = [
  ['connections', 'A device connects or disconnects'],
  ['battery', 'A device’s battery is low', 'Below “Warn when battery is below” in Devices → Defaults for every device, or 15 % if that’s off.'],
  ['charge', 'A device should be charged tonight', 'From 17:00, if its battery likely won’t last and you usually play with it on the next day. It takes about two weeks to learn that.'],
  ['update_failed', 'A node’s firmware update fails'],
  ['service_stopped', 'The Blueteeth service stops answering'],
  ['sign_ins', 'A phone or tablet signs in to this window'],
  ['new_version', 'A new version of Blueteeth is out'],
];

function notificationRows(g, p) {
  const n = g.notifications || {};
  const set = (key) => (v) => p({ notifications: { [key]: v } });
  const master = perServer('general/notifications/on', { label: 'Notifications', mine: !!n.on, setMine: set('on'),
    hint: 'Shown by the tray icon. Off turns every one of them off. A node or server going offline is never a notification: the window shows it.',
    make: ({ value, onPick }) => group({ label: 'Notifications', value: !!value, onPick, options: ON_OFF }) });
  const masterOn = scoped('general/notifications/on', !!n.on, set('on')).value;
  // The kinds show only while notifications are on.
  return [master, ...(masterOn ? KINDS.map(([key, label, hint]) => h('div', { class: 'subset' }, perServer('general/notifications/' + key, { label, hint, mine: !!n[key], setMine: set(key),
    make: ({ value, onPick }) => group({ label, value: !!value, onPick, options: ON_OFF }) }))) : [])];
}

function lock(rows, said = false) {
  if (!LAN) return rows;
  return [said ? null : notice(ONLY_HERE + ': change these in Blueteeth on the PC.', 'info'), h('fieldset', { class: 'locked', disabled: true }, rows)];
}

// How the last look for a new version went. A failed one is no problem: it's tried again by itself.
// Which versions are looked for. An Update address of one's own goes before it.
function channelRow(set, p) {
  const own = scoped('advanced/update_url', set.advanced?.update_url || '', () => {}).value;
  return perServer('general/update_channel', { label: 'Channel', mine: set.general.update_channel || 'release', setMine: (v) => p({ update_channel: v }),
    hint: own ? (isAdmin() ? 'Not used while there’s an Update address below.' : 'Not used while an admin has set an Update address.')
      : 'Which versions to look for. Releases: finished versions. Dev (nightly): test builds with the newest changes, which may not work as they should, and each finished version that is newer than them. Back on Releases, a server keeps its dev build until a newer release is out: it never installs an older version.',
    make: ({ value, onPick }) => group({ label: 'Channel', value, onPick, options: [['release', 'Releases'], ['dev', 'Dev (nightly)']], disabled: !!own }) });
}

// Where new versions are looked for, for whoever serves Blueteeth's releases themself.
const updateAddress = (set) => perServer('advanced/update_url', { label: 'Update address', id: 'a-upd', hint: 'Where Blueteeth looks for new versions: an https:// address. Empty: Blueteeth’s own releases on GitHub. To stop checking, turn it off above.',
  mine: set.advanced?.update_url || '', setMine: (x) => patchSettings({ advanced: { update_url: x } }),
  make: ({ value, onPick, id, disabled }) => h('div', null, field({ id, mono: true, value: value || '', label: 'Update address', width: 260, placeholder: 'Blueteeth’s own releases', disabled, onCommit: (v) => { const x = v.trim(); if (!badInput(store.ui.portErr, 'update_url', x === '' || /^https:\/\/\S+$/.test(x), 'Leave it empty, or start with https://.')) onPick(x); else emit(); } }), inputNote(store.ui.portErr, 'update_url')) });

function checkedText() {
  const u = store.state?.update;
  if (!u?.on) return '';
  if (u.error) return ' The last check didn’t get through; it tries again by itself.';
  return u.checked ? ' Last checked at ' + hhmm(u.checked) + '.' : '';
}

// Signing in phones, tablets and other PCs with an account (docs/sign-in.md): OpenID Connect.
// Blueteeth's own accounts: a user name and password kept by Blueteeth (only a salted hash of the password),
// the same on every server of a cluster.
function localRows(o, p) {
  const ui = store.ui;
  if (!LAN && store.signInAccounts === undefined && !ui.accountsLoading) { ui.accountsLoading = true; loadAccounts().finally(() => { ui.accountsLoading = false; }); }
  const list = store.signInAccounts || [];
  const add = (e) => {
    e.preventDefault();
    const u = document.getElementById('a-user'), pw = document.getElementById('a-pass');
    const user = (u.value || '').trim(), password = pw.value || '';
    pw.value = '';
    ui.accountsDone = null;
    if (!user || !password) { ui.accountsErr = 'Type a user name and a password.'; emit(); return; }
    saveAccount(user, password).then((ok) => { if (ok) u.value = ''; });
  };
  const item = (a) => h('li', { class: 'wrap gap12 acct' }, h('b', { class: 'wrapany' }, a.user),
    ui.confirmAccount === a.user
      ? confirmBox({ id: 'rmacct-' + a.user, title: 'Remove ' + a.user + '?', yes: 'Remove', onYes: () => removeAccount(a.user), onNo: () => { ui.confirmAccount = null; emit(); } })
      : h('button', { type: 'button', class: 'act', onclick: () => { ui.confirmAccount = a.user; emit(); } }, 'Remove\u2026'));
  return [
    sub('Blueteeth accounts'),
    row({ label: 'Sign in with a Blueteeth account', control: group({ label: 'Sign in with a Blueteeth account', value: !!o.on, onPick: (v) => p({ on: v }), options: ON_OFF }),
      hint: 'Adds a user name and password form under the code, for the accounts below. Only a salted hash of each password is kept, the same on every server of the cluster. Wrong passwords count like wrong codes.' }),
    !o.on && !list.length ? null : row({ label: 'Accounts', hint: list.length ? 'Removing an account, or giving it a new password, signs out the devices signed in with it.' : 'None yet.',
      control: h('div', { class: 'stack6 tall' },
        list.length ? h('ul', { class: 'plain stack6' }, list.map(item)) : null,
        h('form', { class: 'wrap gap12 endalign', onsubmit: add, 'aria-label': 'Add an account or change its password' },
          h('div', null, h('label', { for: 'a-user', class: 'lbl block' }, 'User name'),
            h('input', { id: 'a-user', class: 'fld', 'data-keep': '', autocomplete: 'off', autocapitalize: 'none', spellcheck: 'false', maxlength: 64, style: { width: '160px' } })),
          h('div', null, h('label', { for: 'a-pass', class: 'lbl block' }, 'Password'),
            h('input', { id: 'a-pass', class: 'fld', type: 'password', 'data-keep': '', autocomplete: 'new-password', maxlength: 256, style: { width: '160px' } })),
          h('button', { type: 'submit', class: 'act', disabled: !!ui.accountBusy }, ui.accountBusy ? 'Saving\u2026' : 'Add or change')),
        h('p', { class: 'note' }, 'At least 8 characters. An existing user name gets the new password.'),
        ui.accountsErr ? h('p', { class: 'bad sm', role: 'alert' }, ui.accountsErr) : null,
        ui.accountsDone ? h('p', { class: 'sm', role: 'status' }, ui.accountsDone) : null) }),
  ];
}

// Under "Who may sign in": an empty list lets nobody in, and the account last turned away can be added.
function whoNote(kind, o, p) {
  const last = store.state?.lan?.not_let_in;
  const account = last && last.with === kind && !(o.allowed || []).some((a) => a.toLowerCase() === last.account.toLowerCase()) ? last.account : null;
  const empty = o.on && !(o.allowed || []).length;
  // At many providers people choose their own user name, or get one somebody else had.
  const names = kind === 'oidc' && o.on ? (o.allowed || []).filter((a) => !a.includes('@') && !a.trim().startsWith('group:')) : [];
  if (!empty && !account && !names.length) return null;
  return h('div', { class: 'stack6' },
    empty ? notice('Nobody can sign in this way yet, because this list is empty.' + (account ? '' : ' Try to sign in once: your account can then be added here with a click.'), 'warn') : null,
    names.length ? notice((names.length === 1 ? names[0] + ' is a user name' : names.join(', ') + ' are user names') + ', not a verified e-mail address. If people can choose or change their own user name at the provider, somebody else could take it and get in. An e-mail address the provider has verified, or a group, is safer.', 'warn') : null,
    account ? h('p', { class: 'sm nomar' }, account + ' tried to sign in and was turned away. ',
      h('button', { type: 'button', class: 'act', onclick: () => p({ allowed: (o.allowed || []).concat(account) }) }, 'Add ' + account)) : null);
}

// A text setting that is checked before it's saved; errKey keeps its message.
const textRows = (o, p, prefix) => (key, id, label, hint, check, why, mono = true) => row({ label, forId: id, hint,
  control: h('div', null, field({ id, mono, value: o[key] || '', label, width: 300, onCommit: (v) => { const x = v.trim(); if (!badInput(store.ui.portErr, prefix + key, check(x), why)) p({ [key]: x }); else emit(); } }), inputNote(store.ui.portErr, prefix + key)) });

function accessRows(o, p) {
  const url = (store.state?.lan?.urls || [])[0];
  const back = url ? url.replace(/\/+$/, '') + '/api/v1/lan/oidc/back' : 'https://<this PC’s name>:47801/api/v1/lan/oidc/back';
  const text = textRows(o, p, 'oidc_');
  return [
    sub('OpenID Connect'),
    h('details', { class: 'provider', 'data-key': 'oidc', open: o.on || o.issuer ? '' : null }, h('summary', null, o.on ? 'On' : o.issuer ? 'Set up, off' : 'Not set up: sign in with Authentik, Keycloak, Microsoft Entra ID, Google and others'),
    notice('Besides the code shown on this PC, phones, tablets and other PCs can sign in with an account from an OpenID Connect provider (such as Authentik, Keycloak, Microsoft Entra ID or Google). Make Blueteeth a public client there with PKCE, and give it this address to send people back to: ' + back, 'info'),
    row({ label: 'Sign in with an account', control: group({ label: 'Sign in with an account', value: !!o.on, onPick: (v) => p({ on: v }), options: ON_OFF }),
      hint: 'Adds a “Sign in with …” button under the code. Needs the issuer and the client id first. The code still works.' }),
    text('name', 'o-name', 'Provider’s name', 'On the button: “Sign in with Authentik”.', (x) => x.length <= 60, 'At most 60 characters.', false),
    text('issuer', 'o-iss', 'Issuer', 'From the provider, an https:// address such as https://auth.example.com/application/o/blueteeth/.', (x) => x === '' || /^https:\/\/\S+$/.test(x), 'Start with https://.'),
    text('client_id', 'o-cid', 'Client id', 'From the provider.', (x) => x.length <= 200, 'Too long.'),
    row({ label: 'Who may sign in', forId: 'o-allow', hint: 'Accounts (e-mail or user name) and groups as group:name, separated by commas. Nobody else gets in; empty lets nobody in.',
      control: h('div', { class: 'stack6' }, field({ id: 'o-allow', value: (o.allowed || []).join(', '), label: 'Who may sign in', width: 300, onCommit: (v) => p({ allowed: v.split(',').map((x) => x.trim()).filter(Boolean) }) }), whoNote('oidc', o, p)) })),
  ];
}

// Accounts and groups typed with commas between them. A directory name (cn=family,ou=groups,dc=example,dc=com) has
// commas of its own: after a piece with an =, pieces like ou=groups belong to it. "\," is a comma in a name.
export function splitNames(text) {
  const out = [];
  for (const piece of text.match(/(?:\\.|[^,\\])+/g) || []) {
    const last = out.length - 1;
    if (last >= 0 && out[last].includes('=') && /^\s*[a-z][a-z0-9.-]*\s*=/i.test(piece)) out[last] += ',' + piece.trim();
    else if (piece.trim()) out.push(piece.trim());
  }
  return out;
}

// LDAP (docs/sign-in.md): a user name and password form on the sign-in page, checked against a directory over LDAPS.
function ldapRows(o, p) {
  const text = textRows(o, p, 'ldap_');
  return [
    sub('LDAP'),
    h('details', { class: 'provider', 'data-key': 'ldap', open: o.on || o.url ? '' : null }, h('summary', null, o.on ? 'On' : o.url ? 'Set up, off' : 'Not set up: sign in with Active Directory, FreeIPA, OpenLDAP and others'),
    row({ label: 'Sign in with a directory', control: group({ label: 'Sign in with a directory', value: !!o.on, onPick: (v) => p({ on: v }), options: ON_OFF }),
      hint: 'Adds a user name and password form under the code, checked against an LDAP directory (such as Active Directory, FreeIPA or OpenLDAP) over LDAPS only. The password is used once and never kept. Wrong passwords count like wrong codes.' }),
    text('name', 'l-name', 'Directory’s name', 'Above the form: “Sign in with Home directory”.', (x) => x.length <= 60, 'At most 60 characters.', false),
    text('url', 'l-url', 'Address', 'ldaps://host, or ldaps://host:port (636 if not given).', (x) => x === '' || /^ldaps:\/\/[^\s/@?]+\/?$/.test(x), 'Start with ldaps:// (never plain ldap://).'),
    text('user_dn', 'l-dn', 'Sign in as', 'With {user} for the typed name: uid={user},ou=people,dc=example,dc=com, or {user}@example.com for Active Directory.', (x) => x === '' || x.split('{user}').length === 2, 'Put {user} in it once.'),
    text('search_base', 'l-base', 'Where users are', 'Only for {user}@domain with groups below: where to look the user up, such as dc=example,dc=com.', () => true, ''),
    text('ca_file', 'l-ca', 'CA file', 'A PEM file of the CA that signed the directory’s certificate, on each server. Empty: the system’s trusted certificates.', () => true, ''),
    row({ label: 'Who may sign in', forId: 'l-allow', hint: 'User names and groups as group:name (its common name or its whole DN, read from memberOf), separated by commas. Nobody else gets in; empty lets nobody in.',
      control: h('div', { class: 'stack6' }, field({ id: 'l-allow', value: (o.allowed || []).join(', '), label: 'Who may sign in', width: 300, onCommit: (v) => p({ allowed: splitNames(v) }) }), whoNote('ldap', o, p)) })),
  ];
}

// Roles (docs/sign-in.md "Roles"): who of those signed in with an account may change what.
function roleRows(o, p) {
  const list = (key, id, label, hint) => row({ label, forId: id, hint,
    control: field({ id, value: (o[key] || []).join(', '), label, width: 300, onCommit: (v) => p({ [key]: splitNames(v) }) }) });
  const none = !(o.admins || []).length && !(o.operators || []).length;
  return [
    sub('Roles'),
    notice(none
      ? 'Everyone who signs in with an account is an admin. Name admins or operators below, and everyone else who may sign in can only look.'
      : 'Everyone else who may sign in can only look. Devices signed in with the code shown on a PC are admins. A change here or under “Who may sign in” counts at once, also for devices signed in now.', 'info'),
    list('admins', 'r-adm', 'Admins', 'Full control. Accounts (e-mail or user name) and groups as group:name, separated by commas, as in “Who may sign in”; groups work with OpenID Connect and LDAP.'),
    list('operators', 'r-op', 'Operators', 'Devices (settings, pairing, forgetting, moving), button profiles, quick switches (only an admin sets their buttons) and rooms, with the nodes and PCs in them. Not a node’s or PC’s own settings, the server’s settings, or accounts.'),
  ];
}

// One section's rows, here or on the page its settings belong to (docs/gui-plan.md §3.2): 'controllers' on Defaults for
// every device, 'pairing' on Pair, 'rooms' on Choosing a node, 'access' on Access.
export function sectionBody(sec, set) {
  const P = (grp) => (o) => patchSettings({ [grp]: o });
  if (sec === 'general') {
    const g = set.general, p = P('general');
    const G = (key, label, options, hint) => perServer('general/' + key, { label, hint, mine: g[key], setMine: (v) => p({ [key]: v }),
      make: ({ value, onPick, disabled }) => (options.length > 2 ? choose : group)({ label, value, onPick, options, disabled }) });
    return [
      G('autostart', 'Start at sign-in', ON_OFF, 'The tray icon. The service always runs.'),
      G('open_on_start', 'Open the window when it starts', [['always', 'Always'], ['first_run', 'First run only'], ['never', 'Never']], 'When the tray icon starts, as at sign-in.'),
      G('window', 'Window opens in', [['app', 'Its own app window'], ['browser', 'My browser']], 'From the tray icon. Its own app window needs Microsoft Edge on Windows, or a Chromium browser on Linux; without one, your browser.'),
      G('reuse_window', 'If a window is already open', [[true, 'Show that one'], [false, 'Open another']], 'What the tray icon does. Showing it brings it to the front on the page it’s on; if it’s in front already, it goes to its home page, unless you are typing in it. Windows only: on Linux another one opens.'),
      G('theme', 'Look', [['dark', 'Dark'], ['light', 'Light'], ['system', 'Follow the system']], 'Follow the system: light or dark as this PC, phone or tablet is set. Changes at once.'),
      ...notificationRows(g, p),
    ];
  }
  if (sec === 'updates') {
    const p = P('general'), label = 'Check for new versions of Blueteeth';
    return [
      perServer('general/check_updates', { label, mine: set.general.check_updates, setMine: (v) => p({ check_updates: v }),
        make: ({ value, onPick }) => group({ label, value, onPick, options: ON_OFF }), hint: 'Once a day. Only a version signed by Blueteeth’s release key is shown, on Home and under Nodes. Nothing is installed until you ask for it below.' + checkedText() }),
      channelRow(set, p),
      upgradeRow(store.state),
      ...(isAdmin() ? lock([updateAddress(set)]) : []),
    ];
  }
  if (sec === 'controllers') {
    const c = set.controllers, p = P('controllers');
    return [
      sub('How they appear'),
      row({ label: 'New controllers appear as', control: group({ label: 'New controllers appear as', value: c.presentation, onPick: (v) => p({ presentation: v }), options: [['native', 'Their own kind'], ['xbox360', 'Xbox 360']] }), hint: 'Xbox 360 changes PlayStation and Switch controllers. Xbox, Steam and Wii U controllers and other controllers already appear as one; keyboards and mice never change. Connected controllers it changes are replugged at once.' }),
      row({ label: 'Nintendo buttons on an Xbox layout', control: group({ label: 'Nintendo buttons on an Xbox layout', value: c.nintendo_layout, onPick: (v) => p({ nintendo_layout: v }), options: [['label', 'By label'], ['position', 'By position']] }), hint: 'For Switch and Wii U controllers shown as Xbox 360. By label: A stays A. By position: the right button is always Xbox B. On a console it’s the preset’s, on the console’s page. Changes at once.' }),
      row({ label: 'Joy-Con halves', control: group({ label: 'Joy-Con halves', value: c.joycon, onPick: (v) => p({ joycon: v }), options: [['pair', 'Together'], ['single', 'On their own']] }), hint: 'For Joy-Cons connecting for the first time. Together: two halves act as one controller. Connected Joy-Cons it changes are replugged at once.' }),
      sub('Sticks and rumble'),
      row({ label: 'Stick dead zone', forId: 's-dz', control: slider({ id: 's-dz', label: 'Stick dead zone', min: 0, max: 30, value: c.deadzone, fmt: (v) => v + ' %', onCommit: (v) => p({ deadzone: v }) }), hint: 'A stick near the centre reads as centred; pushed all the way, it still reaches the edge. 0 leaves it to the game. Not for devices passed through unchanged.' }),
      row({ label: 'Rumble strength', forId: 's-rm', control: slider({ id: 's-rm', label: 'Rumble strength', min: 0, max: 100, value: Math.min(100, c.rumble), fmt: (v) => v + ' %', onCommit: (v) => p({ rumble: v }) }), hint: 'Of the strength the game asks for. 0 turns rumble off. Not for devices passed through unchanged.' }),
      c.touchpad ? sub('Touchpad of PlayStation controllers') : null,
      ...touchpadRows(c.touchpad, (o) => p({ touchpad: o })),
      sub('Battery and idle'),
      row({ label: 'Warn when battery is below', control: group({ label: 'Warn when battery is below', value: c.battery_warning, onPick: (v) => p({ battery_warning: v }), options: [[0, 'Off'], [10, '10 %'], [20, '20 %']] }), hint: 'Where the tray icon’s low-battery notification starts, when Notifications and “A device’s battery is low” are on in General. Off still warns below 15 %.' }),
      row({ label: 'Disconnect idle controllers after', control: choose({ label: 'Disconnect idle controllers after', value: c.idle_minutes, onPick: (v) => p({ idle_minutes: v }), options: [[0, 'Never'], [5, '5 min'], [15, '15 min'], [30, '30 min']] }), hint: 'With no button, stick or trigger moved for that long, the node disconnects it, to save its battery. Keyboards, mice and devices passed through are never disconnected. Nodes on firmware 0.11.1.' }),
      // The service tells it to an admin only.
      ...(set.advanced ? [sub('Passed through unchanged'), ...lock([row({ label: 'Pass these through unchanged', forId: 'a-pass', hint: 'VID:PID, comma separated, for devices the PC should see as they are. For one device, choose Passthrough on its own page.',
        control: field({ id: 'a-pass', mono: true, value: (set.advanced.passthrough || []).join(', '), label: 'Pass-through list', width: 260, onCommit: (v) => P('advanced')({ passthrough: v.split(/[,\s]+/).map((x) => x.trim().toUpperCase()).filter(Boolean) }) }) })])] : []),
    ];
  }
  if (sec === 'pairing') {
    const c = set.pairing, p = P('pairing');
    return [
      row({ label: 'Look for devices for', control: choose({ label: 'Look for devices for', value: c.scan_seconds, onPick: (v) => p({ scan_seconds: v }), options: [[10, '10 s'], [20, '20 s'], [40, '40 s'], [60, '60 s']] }), hint: 'How long it looks each time you press Start looking.' }),
      row({ label: 'Pair from a node’s BOOTSEL button', control: group({ label: 'Pair from a node’s BOOTSEL button', value: c.bootsel_pairing, onPick: (v) => p({ bootsel_pairing: v }), options: ON_OFF }), hint: 'A short press while the node runs pairs the first controller, keyboard or mouse in pairing mode, without this window; its light blinks fast meanwhile. Hold it 2 s to stop. Nodes on firmware 0.11.10.' }),
      row({ label: 'Unknown devices that try to connect', control: group({ label: 'Unknown devices that try to connect', value: c.unknown, onPick: (v) => p({ unknown: v }), options: [['refuse', 'Refuse'], ['ask', 'Ask me']] }), hint: 'A device that isn’t paired is refused. With Ask me, every page shows it for 20 s with Allow and Refuse. Nodes on firmware 0.11.10.' }),
      pairingsRow(),
    ];
  }
  if (sec === 'rooms') return roomRows(set.roaming, P('roaming'));
  if (sec === 'mqtt') {
    const inCluster = store.state?.computers?.cluster?.in_cluster;
    return [inCluster ? notice('One Home Assistant setup for the whole cluster. One server connects to the broker at a time; if it goes offline, another takes over. Only the CA file is each PC’s own.', 'info') : null, ...[].concat(lock(mqttRows(set)))];
  }
  if (sec === 'access') return lock([...(LAN ? [] : localRows(set.access?.local || {}, (o) => patchSettings({ access: { local: o } }))), ...accessRows(set.access?.oidc || {}, (o) => patchSettings({ access: { oidc: o } })),
    ...ldapRows(set.access?.ldap || {}, (o) => patchSettings({ access: { ldap: o } })),
    ...roleRows(set.access?.roles || {}, (o) => patchSettings({ access: { roles: o } }))]);
  const a = set.advanced, p = P('advanced');
  // Both ports are read when the service starts (the badge says "applies on restart"). The service writes the
  // window's port beside its token, where the tray finds it; usbip-win2 is told the USB/IP port.
  const port = (key, id, label, max, hint) => perServer('advanced/' + key, { label, id, hint, mine: a[key], setMine: (x) => p({ [key]: x }),
    make: ({ value, onPick, id: fid, disabled }) => h('div', null, numberField(store.ui.portErr, key, 1024, max, onPick, { id: fid, value, label, width: 100, disabled, redraw: emit })) });
  const A = (key, label, options, hint) => perServer('advanced/' + key, { label, hint, mine: a[key], setMine: (v) => p({ [key]: v }),
    make: ({ value, onPick, disabled }) => group({ label, value, onPick, options, disabled }) });
  const other = otherServer();
  const dev = !LAN && !other && !!a.developer, filesOn = !LAN && !other && !!a.window_files;
  const top = [
    port('usbip_port', 'a-usbip', 'USB/IP port', 65535, 'Default 3240. Applies when Blueteeth restarts. usbip-win2 attaches devices from this port, on this PC only. 1024 to 65535.'),
    port('window_port', 'a-win', 'Window port', 65534, 'Default 47800. Applies when Blueteeth restarts; the tray icon finds the new port by itself. Reachable only from this PC. With “Open this window from other PCs, phones and tablets” on (Network → Access), those use the next port (' + (a.window_port + 1) + '), over HTTPS.'),
    row({ label: 'Read reports when a device connects', control: group({ label: 'Read reports when a device connects', value: a.read_reports, onPick: (v) => p({ read_reports: v }), options: ON_OFF }) }),
    A('log_detail', 'Log detail', [['normal', 'Normal'], ['detailed', 'Detailed']], 'Detailed adds the service’s debug lines, for a bug report. Changes at once. Never records keys, passwords or the window’s token.'),
    A('keep_logs_days', 'Keep logs for', [[0, 'No files'], [1, '1 day'], [7, '7 days'], [30, '30 days']], 'A file a day in ' + (store.state?.service?.system === 'Linux' ? '/var/lib/blueteeth/.config/blueteeth/logs' : '%ProgramData%\\Blueteeth\\logs') + '; older ones are deleted. The Log page always shows the last 500 lines.'),
    A('tray_only', 'Only open from the tray icon', ON_OFF, 'On: this window opens only from the Blueteeth tray icon. Off: http://127.0.0.1:' + a.window_port + ' opens in any browser on this PC. Other websites can’t reach it either way. Phones and tablets sign in either way.'),
    // This PC's own, never another server's, as are the rows it shows.
    LAN ? null : other ? row({ label: 'Developer mode', control: h('span', { class: 'muted' }, 'Set in Blueteeth on ' + other), hint: 'Each server sets this for itself only.' })
      : row({ label: 'Developer mode', hint: 'For working on Blueteeth itself: shows more settings here. For this server only. Turning it off also goes back to the built-in window files.',
      control: group({ label: 'Developer mode', value: !!a.developer, options: ON_OFF, onPick: async (on) => { await p({ developer: on }); if (!on && store.settings.advanced.window_files) windowFiles({ on: false }); } }) }),
    dev ? row({ label: 'Progress page', forId: 'a-prog', hint: 'An https:// address the sidebar links to as Progress, in this server’s window for administrators, while developer mode is on. It opens in your default browser. Empty: no link.',
      control: h('div', null, field({ id: 'a-prog', mono: true, value: a.progress_url || '', label: 'Progress page', width: 260, onCommit: (v) => { const x = v.trim(); if (!badInput(store.ui.portErr, 'progress_url', x === '' || /^https:\/\/\S+$/.test(x), 'Leave it empty, or start with https://.')) p({ progress_url: x }); else emit(); } }), inputNote(store.ui.portErr, 'progress_url')) }) : null,
    // Still shown if the folder is on without developer mode, as after an upgrade (service: src/web/window_files.rs).
    !dev && !filesOn ? null : row({ label: 'Window files from a folder', hint: 'For this server only; the others keep their own. To try changes to this window without a new build: On makes a folder on this PC with the window’s files, for administrators to change; reload the window to see a change. Upgrading Blueteeth upgrades these files too; one you changed is kept in a folder beside them if the new version replaces it. Off uses the built-in files and leaves the folder. If the window no longer opens, go to http://127.0.0.1:' + a.window_port + '/?built-in, which uses the built-in files for 10 minutes.',
      control: group({ label: 'Window files from a folder', value: !!a.window_files, options: ON_OFF, onPick: (on) => { if (on !== !!a.window_files) windowFiles({ on }); } }) }),
    !filesOn ? null : row({ label: 'Folder', forId: 'a-files', hint: 'Can also be one of your own, such as service/web in the source. Nothing is written to that one, so upgrades don’t change it.',
      control: h('div', { class: 'wrap gap8' }, field({ id: 'a-files', mono: true, value: a.window_files, label: 'Folder with the window’s files', width: 260, onCommit: (v) => p({ window_files: v.trim() }) }),
        store.state?.service?.system === 'Linux' ? null : h('button', { type: 'button', class: 'act', onclick: () => windowFiles({ open: true }) }, 'Open folder in Explorer')) }),
  ];
  // The diagnostics row stays usable over the network.
  return [...lock(top), diagnosticsRow(), ...lock([resetRow()], true)];
}

export default function settings({ chip, route }) {
  const set = store.settings;
  // The service gives the last two to an admin only.
  const sections = SECTIONS.filter(([id]) => isAdmin() || !['mqtt', 'advanced'].includes(id));
  // Each section has its own address (#/settings/general); plain #/settings stays on the last one.
  if (sections.some(([id]) => id === route.arg)) store.ui.settingsSec = route.arg;
  const sec = sections.some(([id]) => id === store.ui.settingsSec) ? store.ui.settingsSec : 'general';
  const title = Object.fromEntries(SECTIONS)[sec];
  const navp = h('nav', { class: 'panel snav', 'aria-label': 'Settings sections', 'data-view': '' },
    h('div', { class: 'between' }, h('h1', { class: 'h1 tight2' }, 'Settings'), chip()),
    h('div', { class: 'stabs' }, sections.map(([id, l]) => h('a', { class: 'sbtn', href: '#/settings/' + id, 'aria-current': id === sec ? 'true' : null }, l))),
    isAdmin() ? null : h('p', { class: 'sm muted pad10' }, 'Only an admin sees Home Assistant and Advanced.'),
    h('p', { class: 'sm muted pad10 elsewhere' }, 'Kept with what they’re about: ',
      [['#/defaults', 'Defaults for every device'], ['#/pair/settings', 'Pairing'], ['#/players/rules', 'Playing and players'], ['#/choosing', 'Choosing a node'], isAdmin() ? ['#/access/accounts', 'Accounts'] : null].filter(Boolean)
        .map(([href, text], i) => [i ? ', ' : null, linkTo(href, text, 'Settings')]), '.'));
  const body = h('section', { class: 'panel c-tr grow2 setpage', 'aria-label': title },
    h('div', { class: 'between' }, h('h2', { class: 'h2' }, title), savedBadge(store, 'settings')),
    folderNotice(store.state),
    ['general', 'updates', 'advanced'].includes(sec) ? scopePicker('settings') : null,
    set ? h('div', { class: 'setlist' }, sectionBody(sec, set)) : notice('The service didn’t send its settings. Try reloading this page.'));
  return h('main', { class: 'main' }, h('div', { class: 'row grow' }, navp, body));
}
