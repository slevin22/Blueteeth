import { store, init, subscribe, LAN, signIn, retryNow } from './api.js';
import { h, s, morph, icon, triIcon } from './dom.js';
import { askBanner } from './ask.js';

const NAV = [
  ['home', 'Home', '#/', 'M4 11 12 4l8 7v9h-5v-6H9v6H4z'],
  ['devices', 'Devices', '#/devices', 'M7 8h10a4 4 0 0 1 4 4v2a3 3 0 0 1-5.4 1.8L14.5 14h-5l-1.1 1.8A3 3 0 0 1 3 14v-2a4 4 0 0 1 4-4zM8 10v4M6 12h4M15.5 11h.01M17.5 13h.01'],
  ['players', 'Players', '#/players', 'M6 8a3 3 0 1 0 6 0a3 3 0 1 0-6 0M3 20a6 6 0 0 1 12 0M16 5.5a2.6 2.6 0 0 1 0 5M17.5 14a5 5 0 0 1 3.5 6'],
  ['test', 'Test', '#/test', 'M5 8h14a2 2 0 0 1 2 2v5a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-5a2 2 0 0 1 2-2zM8 11v4M6 13h4M15 12h.01M17.5 14h.01M8 5h8'],
  ['pair', 'Pair', '#/pair', 'M12 5v14M5 12h14'],
  ['nodes', 'Nodes', '#/nodes', 'M7 3h10v18H7zM10 7h4M12 17h.01M4 9v6M20 9v6'],
  ['firmware', 'Firmware', '#/firmware', 'M12 3v12M7 10l5 5 5-5M5 19h14'],
  ['signal', 'Signal', '#/signal', 'M4 20v-3M9 20v-7M14 20V9M19 20V5'],
  ['network', 'Network', '#/network', 'M2 9a15 15 0 0 1 20 0M5.5 12.5a10 10 0 0 1 13 0M9 16a5 5 0 0 1 6 0M12 19.5h.01'],
  ['settings', 'Settings', '#/settings', 'M4 7h9M17 7h3M4 17h3M11 17h9M15 5v4M9 15v4'],
  ['log', 'Log', '#/log', 'M5 5h14M5 10h14M5 15h10M5 20h7'],
];
const TITLES = Object.fromEntries(NAV.map((n) => [n[0], n[1]]));
const loaders = Object.fromEntries(NAV.map((n) => [n[0], () => import('./pages/' + n[0] + '.js')]));
const modules = {};

function parseRoute() {
  const parts = location.hash.replace(/^#\/?/, '').split('/').filter(Boolean).map((p) => { try { return decodeURIComponent(p); } catch (e) { return p; } });
  const page = loaders[parts[0]] ? parts[0] : 'home';
  return { page, arg: parts[1] || null };
}

let route = parseRoute();
let root = document.getElementById('app');
let routeChanged = true;

function logo() {
  return s('svg', { width: 40, height: 40, viewBox: '0 0 26 26', 'aria-hidden': 'true' },
    s('path', { fill: 'none', stroke: 'var(--muted)', 'stroke-width': 1.4, 'stroke-linecap': 'round', d: 'M2.2 19.6a10 10 0 0 1 -0.9 -3.4M5.6 22.4a10 10 0 0 1 -1.8 -1.3' }),
    s('circle', { cx: 13, cy: 12, r: 7.6, fill: 'none', stroke: 'var(--brand)', 'stroke-width': 2.2 }),
    s('circle', { cx: 16.1, cy: 8.9, r: 2.1, fill: 'var(--brand)' }),
    s('path', { fill: 'none', stroke: 'var(--brand)', 'stroke-width': 1.5, 'stroke-linecap': 'round', d: 'M19.6 5.4 22.4 2.6' }));
}

function nav() {
  return h('nav', { class: 'nav', 'aria-label': 'Roamba' },
    h('a', { class: 'logo', href: '#/', 'aria-label': 'Roamba home' }, logo()),
    NAV.map(([id, label, href, d]) => h('a', { class: 'navi', href, 'aria-current': id === route.page ? 'page' : null }, icon(d), h('span', null, label))));
}

function chip() {
  return store.demo ? h('span', { class: 'chip demo', title: 'Opened with ?demo: this is made-up data, not the Roamba service' }, 'Demo data') : null;
}

function message(title, body, ...more) {
  return h('main', { class: 'main msgmain', 'data-key': 'msg' },
    h('section', { class: 'panel c-tl msg' }, h('h1', { class: 'h1' }, title), h('p', { class: 'muted' }, body), more));
}

// The service didn't answer when the page started: never made-up data instead (only ?demo shows that).
function downPage() {
  const d = store.down;
  return message('Can’t reach the Roamba service',
    LAN ? 'This device couldn’t get an answer from Roamba on the PC. Check that the PC is on, Roamba is running there, and this device is on the same network.'
      : 'The window couldn’t get an answer from the Roamba service on this PC. It may still be starting, or it has stopped: check the Roamba tray icon.',
    h('p', { class: 'sm muted', role: 'status' }, d.busy ? 'Trying again…' : 'Trying again by itself every few seconds.'),
    h('div', { class: 'wrap gap8' }, h('button', { type: 'button', class: 'pri', disabled: !!d.busy, onclick: () => retryNow() }, 'Retry')),
    h('p', { class: 'note mono wrapany' }, d.error));
}

// The live connection dropped after the page loaded: say so on every page, and hold edits until it's back.
function offlineStrip() {
  return h('div', { class: 'notice warn offline', role: 'status', 'data-key': 'offline' }, triIcon(14),
    h('span', null, h('b', null, 'Lost the connection to the Roamba service. '), 'Reconnecting… What you see may be out of date, and changes wait until it’s back.'));
}

// Controls that change something are disabled while offline; the ones that only change the view (data-view) stay.
function holdEdits(main) {
  for (const el of main.querySelectorAll('button, input, select, textarea')) {
    if (!el.closest('[data-view]')) el.setAttribute('disabled', '');
  }
}

// Another device without a session (docs/lan-window.md): the code the PC shows signs it in.
function signInPage() {
  const si = store.signIn || {};
  const submit = (e) => {
    e.preventDefault();
    const f = document.getElementById('lancode');
    const code = (f.value || '').replace(/\s+/g, '');
    if (!/^\d{6}$/.test(code)) { store.signIn = { error: 'The code is 6 digits.' }; render(); return; }
    signIn(code);
  };
  return h('main', { class: 'main msgmain', 'data-key': 'signin' },
    h('section', { class: 'panel c-tl msg' },
      h('h1', { class: 'h1' }, 'Enter the code shown on the PC'),
      h('p', { class: 'muted' }, 'On the PC, open Roamba, then Network \u2192 \u201cSign in a phone or tablet\u201d. Type the 6-digit code it shows; it works for 2 minutes.'),
      h('form', { class: 'wrap gap12 endalign', onsubmit: submit },
        h('div', null, h('label', { for: 'lancode', class: 'lbl block' }, 'Code'),
          h('input', { id: 'lancode', class: 'fld mono', 'data-keep': '', inputmode: 'numeric', autocomplete: 'one-time-code', maxlength: 8, placeholder: '123456', style: { width: '120px' } })),
        h('button', { type: 'submit', class: 'pri', disabled: !!si.busy }, si.busy ? 'Signing in\u2026' : 'Sign in')),
      si.error ? h('p', { class: 'bad sm', role: 'alert' }, si.error) : null,
      h('p', { class: 'note' }, 'This device then stays signed in for 30 days, until it signs out or the PC removes it.')));
}

function build() {
  let main;
  if (store.unauthorized && LAN) main = signInPage();
  else if (store.unauthorized) main = message('Open Roamba from the tray icon', 'This page can only be opened from the Roamba tray icon. Double-click the tray icon, or choose Open Roamba from its menu.');
  else if (store.fatal) main = message('Roamba could not start this page', store.fatal);
  else if (store.down) main = downPage();
  else if (store.loading || !store.state) main = message('Loading…', 'Asking the Roamba service for its state.');
  else {
    const mod = modules[route.page];
    if (!mod) main = message('Loading…', '');
    else {
      try { main = mod.default({ route, chip }); main.setAttribute('data-key', route.page); }
      catch (e) { console.error(e); main = message('This page hit a problem', String(e.message || e)); }
    }
    // An unknown device waiting for Allow or Refuse shows on every page.
    const ask = askBanner();
    if (ask) main.insertBefore(ask, main.firstChild);
    if (!store.demo && !store.live && store.offlineSince) {
      holdEdits(main);
      main.insertBefore(offlineStrip(), main.firstChild);
    }
  }
  // A message page (signed out, can't start, can't reach the service) has nowhere else to go: no page bar.
  const msgPage = main.classList.contains('msgmain');
  return h('div', { id: 'app', class: 'app' + (msgPage ? ' nonav' : '') }, msgPage ? null : nav(), main);
}

function render() {
  const neu = build();
  document.title = 'Roamba: ' + TITLES[route.page];
  morph(root, neu);
  if (routeChanged) {
    routeChanged = false;
    window.scrollTo(0, 0);
    const m = root.querySelector('main');
    if (m) { m.setAttribute('tabindex', '-1'); m.focus({ preventScroll: true }); }
  }
}

// Old links: #/add became #/pair.
function redirect() {
  const m = location.hash.match(/^#\/?add(\/.*)?$/);
  if (!m) return false;
  location.replace('#/pair' + (m[1] || ''));
  return true;
}

async function go() {
  if (redirect()) return; // the hashchange that follows comes back here
  route = parseRoute();
  routeChanged = true;
  if (!modules[route.page]) modules[route.page] = await loaders[route.page]();
  if (route.page === 'settings' || route.page === 'signal' || route.page === 'players') {
    // settings can change behind our back (tray, other window): refresh when entering
    const { refreshSettings } = await import('./api.js');
    if (!store.demo && store.settings) refreshSettings();
  }
  render();
}

window.addEventListener('hashchange', go);
subscribe(() => { if (modules[route.page] || store.unauthorized || store.fatal || store.down) render(); else go(); });
init().then(go);
