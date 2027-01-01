import { store, windowFiles, openProgress, init, subscribe, LAN, signIn, signInAccount, signOut, retryNow, reopenFromTray, emit, upgradeRestarts, refreshSettings, role, isAdmin, isLimited, ASK_ADMIN } from './api.js';
import { h, s, morph, icon, triIcon } from './dom.js';
import { askBanner, automationAsk } from './ask.js';
import { pausedStrip } from './paused.js';
import { closeResetAsk } from './tools.js';
import { popupBox } from './popup.js';
import { cameFrom, forgetWay } from './links.js';

// The bar's pages (docs/rooms.md, Pages). One with several parts shows them as tabs; each part keeps its own address,
// so links from before the tabs still open the right one (redirect, below). What each of the bar's pages is for:
// docs/gui-plan.md §3.2. A part marked OWN is no tab: another page of the same section leads to it.
const OWN = true;
const NAV = [
  ['home', 'Home', '#/', 'M4 11 12 4l8 7v9h-5v-6H9v6H4z', [['home', 'Rooms'], ['map', 'Map']]],
  ['devices', 'Devices', '#/devices', 'M7 8h10a4 4 0 0 1 4 4v2a3 3 0 0 1-5.4 1.8L14.5 14h-5l-1.1 1.8A3 3 0 0 1 3 14v-2a4 4 0 0 1 4-4zM8 10v4M6 12h4M15.5 11h.01M17.5 13h.01', [['devices', 'All devices'], ['pair', 'Pair'], ['defaults', 'Defaults for every device', OWN], ['consoles', 'Console presets', OWN]]],
  ['play', 'Play', '#/players', 'M6 8a3 3 0 1 0 6 0a3 3 0 1 0-6 0M3 20a6 6 0 0 1 12 0M16 5.5a2.6 2.6 0 0 1 0 5M17.5 14a5 5 0 0 1 3.5 6', [['players', 'Players'], ['controls', 'Controls'], ['automations', 'Automations']]],
  ['nodes', 'Nodes', '#/nodes', 'M7 3h10v18H7zM10 7h4M12 17h.01M4 9v6M20 9v6', [['nodes', 'Nodes'], ['coverage', 'Coverage'], ['wifi', 'Wi-Fi'], ['choosing', 'Choosing a node', OWN]]],
  ['diagnose', 'Diagnose', '#/diagnose', 'M3 12h4l3-8 4 16 3-8h4', [['diagnose', 'What happened'], ['test', 'Test'], ['signal', 'Signal'], ['radio', 'Radio'], ['capture', 'Capture'], ['log', 'Log']]],
  ['network', 'Network', '#/network', 'M2 9a15 15 0 0 1 20 0M5.5 12.5a10 10 0 0 1 13 0M9 16a5 5 0 0 1 6 0M12 19.5h.01', [['network', 'Servers'], ['access', 'Access']]],
  ['settings', 'Settings', '#/settings', 'M4 7h9M17 7h3M4 17h3M11 17h9M15 5v4M9 15v4', [['settings', 'Settings']]],
  ['guide', 'Guide', '#/guide', 'M5 4h9a5 5 0 0 1 5 5v11H10a5 5 0 0 1-5-5zM9 9h6M9 13h6', [['guide', 'Guide']]],
];
const PAGES = NAV.flatMap((n) => n[4].map(([id]) => id));
const partOf = (page) => NAV.find((n) => n[4].some(([id]) => id === page));
// Each page's ? opens the guide's part about it (pages/guide.js SECTIONS).
const OTHERS = ['computers', 'Other PCs and phones'], TROUBLE = ['trouble', 'When something’s wrong'], ADD = ['add', 'Add a controller'], MOVING = ['rooms', 'Moving between nodes'], NODES = ['nodes', 'Nodes'];
const HELP = { home: ['how', 'How Blueteeth works'], map: ['how', 'How Blueteeth works'], devices: ADD, pair: ADD, defaults: ADD, consoles: ['console', 'Play on a console'],
  players: ['players', 'Players'], controls: ['buttons', 'What buttons do'], automations: OTHERS, nodes: NODES, wifi: NODES, coverage: MOVING, choosing: MOVING,
  diagnose: TROUBLE, test: TROUBLE, signal: MOVING, radio: TROUBLE, capture: TROUBLE, log: TROUBLE, network: OTHERS, access: OTHERS, settings: ['how', 'How Blueteeth works'] };
// By the part of a page that is open, where that has its own part of the guide.
const PART_HELP = { settings: { updates: OTHERS, mqtt: OTHERS, advanced: TROUBLE }, pair: { phone: OTHERS, tv: ['tv', 'Control a TV box'], console: ['console', 'Play on a console'] }, access: { accounts: ['signin', 'Signing in with accounts'] } };
const TITLES = Object.fromEntries(NAV.flatMap((n) => n[4].map(([id, label]) => [id, id === n[0] && !['network', 'home'].includes(n[0]) ? n[1] : id === 'home' ? 'Home' : label])));
// A client (docs/clustering.md, Clients) shows these, and changes nothing but joining and leaving.
const CLIENT_NAV = ['home', 'devices', 'diagnose', 'network', 'guide'];
const clientPage = (page) => !['pair', 'defaults', 'consoles'].includes(page) && CLIENT_NAV.includes(partOf(page)[0]);
const isClient = () => store.state?.service?.role === 'client';
// What this PC's window shows to someone who isn't an administrator of the PC (service: web/limited.rs).
const LIMITED_PAGES = ['home', 'map', 'devices', 'players', 'controls', 'nodes', 'signal', 'guide'];
// The log is an admin's, as is a capture, which has log lines too; Radio is an operator's too.
const HIDDEN = { operator: ['log', 'capture'], read_only: ['log', 'radio', 'capture'] };
const mayOpen = (page) => (isClient() && !clientPage(page) ? false : isLimited() ? LIMITED_PAGES.includes(page) : !HIDDEN[role()]?.includes(page));
// What a role changes (service: web/lan.rs role_allows): an admin everything, an operator these pages, and on these
// others there's nothing an operator can't do; read-only changes nothing, and a limited window only what's marked
// data-limited.
const OPERATOR_PAGES = ['home', 'map', 'devices', 'pair', 'players', 'controls', 'coverage', 'diagnose', 'test', 'radio', 'log', 'guide'];
const lookOnly = (page) => role() === 'read_only' || (isLimited() && page !== 'guide') || (role() === 'operator' && !OPERATOR_PAGES.includes(page));
// A bar page whose own first part isn't there opens the first that is.
const navPages = () => NAV.map(([id, label, href, d, parts]) => {
  const open = parts.filter(([p, , own]) => !own && mayOpen(p));
  return open.length ? [id, label, open.includes(parts[0]) ? href : '#/' + open[0][0], d, open] : null;
}).filter(Boolean);
const loaders = Object.fromEntries(PAGES.map((p) => [p, () => import('./pages/' + p + '.js')]));
const modules = {};

function parseRoute() {
  const parts = location.hash.replace(/^#\/?/, '').split('/').filter(Boolean).map((p) => { try { return decodeURIComponent(p); } catch (e) { return p; } });
  const page = loaders[parts[0]] ? parts[0] : 'home';
  return { page, arg: parts[1] || null, sub: parts[2] || null };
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

const SIGN_OUT = 'M14 4H6v16h8M10 12h11M17 8l4 4-4 4';

// On a phone the bar holds these four and More, which lists the rest.
const PRIMARY = ['home', 'devices', 'play', 'nodes'];
let moreOpen = false;

function closeMore(refocus) {
  if (!moreOpen) return;
  moreOpen = false;
  render();
  if (refocus) { const b = document.getElementById('morebtn'); if (b) b.focus(); }
}

function moreKeys(e) {
  const items = Array.from(document.querySelectorAll('#moremenu a, #moremenu button'));
  const i = items.indexOf(document.activeElement);
  if (e.key === 'Escape') { e.preventDefault(); closeMore(true); }
  else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
    e.preventDefault();
    const n = items.length;
    const next = i < 0 ? (e.key === 'ArrowDown' ? 0 : n - 1) : (i + (e.key === 'ArrowDown' ? 1 : n - 1)) % n;
    items[next].focus();
  } else if (e.key === 'Home' || e.key === 'End') { e.preventDefault(); items[e.key === 'Home' ? 0 : items.length - 1].focus(); }
}

const AWAY = { target: '_blank', rel: 'noopener noreferrer' };
const openAway = (e, url) => { if (!LAN && !e.ctrlKey && !e.shiftKey) { e.preventDefault(); openProgress(url); } };

function nav() {
  const here = partOf(route.page)[0];
  const hereName = partOf(route.page)[1];
  const link = ([id, label, href, d, parts]) => h('a', { class: 'navi' + (PRIMARY.includes(id) ? '' : ' navx'), href, ...(parts ? {} : { ...AWAY, onclick: (e) => openAway(e, href) }), 'aria-current': id === here ? 'page' : null }, icon(d), h('span', null, label));
  const pages = navPages();
  // Settings → Advanced, Developer mode. Its own page elsewhere, so it opens in the browser.
  const adv = store.settings?.advanced;
  if (isAdmin() && !isLimited() && adv?.developer && adv.progress_url) pages.push(['progress', 'Progress', adv.progress_url, 'M9 6h11M9 12h11M9 18h11M4 6l1 1 2-2M4 12l1 1 2-2M4 18l1 1 2-2']);
  const rest = pages.filter((n) => !PRIMARY.includes(n[0]));
  // Only a browser signed in over the network has something to sign out of.
  const away = store.state?.lan?.here === 'lan';
  const account = away ? store.state.lan.account : null; // such as "ana via Authentik"
  const who = account ? account.split(' via ')[0] : null;
  const inMore = rest.some((n) => n[0] === here);
  return h('nav', { class: 'nav', 'aria-label': 'Blueteeth', 'data-key': 'nav', 'data-view': '' },
    h('a', { class: 'logo', href: '#/', 'aria-label': 'Blueteeth home' }, logo()),
    pages.map(link),
    h('button', { type: 'button', id: 'morebtn', class: 'navi navmore' + (inMore ? ' cur' : ''), 'aria-expanded': moreOpen ? 'true' : 'false', 'aria-controls': 'moremenu',
      'aria-label': inMore ? 'More pages, now on ' + hereName : 'More pages',
      onkeydown: (e) => { if (e.key === 'Escape') closeMore(true); },
      onclick: () => {
        moreOpen = !moreOpen;
        render();
        if (moreOpen) { const cur = document.querySelector('#moremenu [aria-current="page"]') || document.querySelector('#moremenu a'); if (cur) cur.focus(); }
      },
    }, icon('M5 12h.01M12 12h.01M19 12h.01', 22, { 'stroke-width': 3 }), h('span', null, inMore ? hereName : 'More')),
    moreOpen ? h('div', { id: 'moremenu', class: 'moremenu', role: 'group', 'aria-label': 'More pages', onkeydown: moreKeys },
      rest.map(([id, label, href, d, parts]) => h('a', { href, ...(parts ? {} : AWAY), 'aria-current': id === here ? 'page' : null, onclick: (e) => { if (!parts) openAway(e, href); moreOpen = false; setTimeout(render); } }, icon(d, 18), label)),
      away ? h('button', { type: 'button', onclick: () => signOut() }, icon(SIGN_OUT, 18), h('span', null, 'Sign out' + (who ? ' ' + who : ''))) : null) : null,
    away ? h('button', { type: 'button', class: 'navi navx navout', title: account ? 'Signed in as ' + account : 'Sign out this browser', 'aria-label': 'Sign out' + (who ? ' ' + who : ' this browser'), onclick: () => signOut() }, icon(SIGN_OUT), h('span', null, 'Sign out')) : null,
    store.state?.service?.version ? h('span', { class: 'navver', title: 'Blueteeth version ' + store.state.service.version }, 'v' + store.state.service.version) : null);
}

// Clicking or tabbing anywhere outside More closes it.
document.addEventListener('click', (e) => { if (moreOpen && !e.target.closest('#moremenu, #morebtn')) closeMore(false); });
document.addEventListener('focusin', (e) => { if (moreOpen && !e.target.closest('#moremenu, #morebtn')) closeMore(false); });

// The parts of a page with several, above it.
function tabs() {
  const parts = partOf(route.page)[4].filter(([id, , own]) => !own && mayOpen(id));
  if (parts.length < 2) return null;
  const here = partOf(route.page)[4].find(([id]) => id === route.page)[2] ? partOf(route.page)[0] : route.page;
  return h('nav', { class: 'tabs', 'aria-label': partOf(route.page)[1], 'data-key': 'tabs', 'data-view': '' },
    parts.map(([id, label]) => h('a', { href: '#/' + id, 'aria-current': id === here ? 'page' : null }, label)));
}

function chip() {
  return store.demo ? h('span', { class: 'chip demo', title: 'Opened with ?demo: this is made-up data, not the Blueteeth service' }, 'Demo data') : null;
}

function message(title, body, ...more) {
  return h('main', { class: 'main msgmain', 'data-key': 'msg' },
    h('section', { class: 'panel c-tl msg' }, h('h1', { class: 'h1' }, title), h('p', { class: 'muted' }, body), more));
}

// The service didn't answer when the page started: never made-up data instead (only ?demo shows that).
function downPage() {
  const d = store.down;
  return message('Can’t reach the Blueteeth service',
    LAN ? 'This phone or tablet couldn’t get an answer from Blueteeth on the PC. Check that the PC is on, Blueteeth is running there, and this phone or tablet is on the same network.'
      : 'The window couldn’t get an answer from the Blueteeth service on this PC. It may still be starting, or it has stopped: check the Blueteeth tray icon.',
    h('p', { class: 'sm muted', role: 'status' }, d.busy ? 'Trying again…' : 'Trying again by itself every few seconds.'),
    h('div', { class: 'wrap gap8' }, h('button', { type: 'button', class: 'pri', disabled: !!d.busy, onclick: () => retryNow() }, 'Retry')),
    h('p', { class: 'note mono wrapany' }, d.error));
}

// The way back of a link from one thing to another (links.js): there while its page is the one open.
function wayBack() {
  const b = cameFrom(route.page);
  return b ? h('div', { class: 'wayback', 'data-key': 'wayback', 'data-view': '' }, h('a', { class: 'link', href: b.from, onclick: () => forgetWay() }, '← Back to ' + b.label)) : null;
}

// The live connection dropped after the page loaded: say so on every page, and hold edits until it's back.
function clientStrip() {
  return h('div', { class: 'notice', role: 'note', 'data-key': 'client' },
    h('span', null, h('b', null, 'This PC is a Blueteeth client. '), 'It plays controllers and runs its nodes, but changes are made from one of the cluster’s servers.'));
}

// As a browser's hard refresh, which an app window has no button for: every file is fetched anew, then the page.
async function hardReload() {
  const files = performance.getEntriesByType('resource').map((r) => r.name).filter((u) => u.startsWith(location.origin + '/') && !u.includes('/api/'));
  await Promise.allSettled([location.origin + '/', ...new Set(files)].map((u) => fetch(u, { cache: 'reload' })));
  location.reload();
}

// The window's files come from a folder (Settings → Advanced): said on every page, so it isn't left on by accident.
function filesStrip() {
  const f = store.state?.service?.window_files;
  if (!f) return null;
  const up = !f.problem && !f.paused && f.upgraded;
  return h('div', { class: 'notice' + (f.problem || up?.moved.length ? ' warn' : ' info'), role: 'note', 'data-key': 'files' },
    h('span', null, h('b', null, f.problem ? 'The window’s folder isn’t used. ' : f.paused ? 'Built-in window files for now. ' : 'Window files from a folder. '),
      f.problem ? f.problem + '. These are the built-in files. ' : f.paused ? 'The folder’s are back 10 minutes after you asked for these. ' : [h('button', { type: 'button', class: 'linkbtn', onclick: hardReload }, 'Reload'), ' to see a change. '],
      up ? 'Its files were upgraded to Blueteeth ' + up.version + '. ' : null,
      up?.moved.length ? 'The new version replaces files you had changed. Yours are kept in the folder, to copy your changes from: ' + up.moved.join(', ') + '. ' : null,
      h('a', { class: 'link', href: '#/settings/advanced' }, 'Settings')),
    up ? h('button', { type: 'button', class: 'act sm', onclick: () => windowFiles({ seen: true }) }, 'OK') : null);
}

// Signed in with a role that can't change this page: there as long as the page is, so it may push the rest down.
function roleStrip() {
  if (isLimited()) {
    return h('div', { class: 'notice info', role: 'note', 'data-key': 'role' },
      h('span', null, h('b', null, 'Your account on this PC sees devices and moves them. '), 'For anything else: ' + ASK_ADMIN + '. ',
        h('a', { class: 'link', href: '#/guide/computers' }, 'Are you one?')));
  }
  const all = role() === 'read_only';
  return h('div', { class: 'notice info', role: 'note', 'data-key': 'role' },
    h('span', null, h('b', null, 'You can look, but not change anything' + (all ? '. ' : ' on this page. ')), all ? 'This browser is signed in as read-only.' : 'You’re signed in as an operator; an admin can change it.'));
}

function offlineStrip() {
  if (upgradeRestarts()) {
    return h('div', { class: 'notice info offline', role: 'status', 'data-key': 'offline' },
      h('span', null, h('b', null, 'Blueteeth is restarting on the new version. '), 'This window comes back by itself, usually within a minute.'));
  }
  return h('div', { class: 'notice warn offline', role: 'status', 'data-key': 'offline' }, triIcon(14),
    h('span', null, h('b', null, 'Lost the connection to the Blueteeth service. '), 'Reconnecting… What you see may be out of date, and changes wait until it’s back.'));
}

// Controls that change something are disabled while offline, on a client and for a role that may not; the ones that only
// change the view (data-view) stay. `but`: an element left alone too; `free`: a selector for more of them.
function holdEdits(main, but = null, free = null) {
  for (const el of main.querySelectorAll('button, input, select, textarea')) {
    if (el !== but && !el.closest('[data-view]') && !(free && el.closest(free))) el.setAttribute('disabled', '');
  }
}

// In the page being built, the text field someone is typing in now: disabling it would throw the text away.
function typingIn(main) {
  const a = document.activeElement;
  if (!a || !root.contains(a) || !a.matches('textarea, input') || ['checkbox', 'radio', 'range', 'color', 'file'].includes(a.type)) return null;
  const k = focusKey(a);
  return Array.from(main.querySelectorAll(a.nodeName)).filter((e) => (k.id ? e.id === k.id : labelOf(e) === k.label))[k.id ? 0 : k.nth] || null;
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
      h('h1', { class: 'h1' }, 'Enter a sign-in code'),
      h('p', { class: 'muted' }, 'In Blueteeth on the PC or another server of its cluster, or in any browser already signed in as an admin, open Network \u2192 Access \u2192 \u201cSign in another device\u201d. Type the 6-digit code it shows; it works for 2 minutes. On a server without a desktop, run \u201cblueteeth-setup sign-in-code\u201d.'),
      h('form', { class: 'wrap gap12 endalign', onsubmit: submit },
        h('div', null, h('label', { for: 'lancode', class: 'lbl block' }, 'Code'),
          h('input', { id: 'lancode', class: 'fld mono', 'data-keep': '', inputmode: 'numeric', autocomplete: 'one-time-code', maxlength: 8, placeholder: '123456', style: { width: '120px' } })),
        h('button', { type: 'submit', class: 'pri', disabled: !!si.busy }, si.busy ? 'Signing in\u2026' : 'Sign in')),
      si.error ? h('p', { class: 'bad sm', role: 'alert' }, si.error) : null,
      accountButtons(),
      h('p', { class: 'note' }, 'This browser then stays signed in for 30 days, until it signs out or the PC removes it.')));
}

// "Sign in with …" for each account sign-in the PC has set up (Network → Access).
function accountButtons() {
  const all = store.accounts || [];
  const links = all.filter((a) => typeof a.start === 'string' && a.start.startsWith('/api/v1/lan/'));
  const form = all.find((a) => a.form === '/api/v1/lan/password/sign-in');
  if (!links.length && !form) return null;
  const as = store.accountSignIn || {};
  const submit = (e) => {
    e.preventDefault();
    const user = document.getElementById('acuser'), pw = document.getElementById('acpass');
    const u = (user.value || '').trim(), p = pw.value || '';
    pw.value = '';
    if (!u || !p) { store.accountSignIn = { error: 'Type your user name and password.' }; render(); return; }
    signInAccount(u, p);
  };
  return h('div', { class: 'stack6' }, h('p', { class: 'muted sm' }, 'Or:'),
    links.length ? h('div', { class: 'wrap gap8' }, links.map((a) => h('a', { class: 'btn', href: a.start }, String(a.label || 'Sign in with your account')))) : null,
    form ? h('form', { class: 'stack6', onsubmit: submit, 'aria-label': String(form.label) },
      h('b', null, String(form.label)),
      h('div', { class: 'wrap gap12 endalign' },
        h('div', null, h('label', { for: 'acuser', class: 'lbl block' }, 'User name'),
          h('input', { id: 'acuser', class: 'fld', 'data-keep': '', autocomplete: 'username', autocapitalize: 'none', spellcheck: 'false', maxlength: 128, style: { width: '180px' } })),
        h('div', null, h('label', { for: 'acpass', class: 'lbl block' }, 'Password'),
          h('input', { id: 'acpass', class: 'fld', type: 'password', 'data-keep': '', autocomplete: 'current-password', maxlength: 256, style: { width: '180px' } })),
        h('button', { type: 'submit', class: 'pri', disabled: !!as.busy }, as.busy ? 'Signing in\u2026' : 'Sign in')),
      as.error ? h('p', { class: 'bad sm', role: 'alert' }, as.error) : null) : null);
}

// The page's ? link, beside its heading (on Home, whose heading is hidden, beside the name).
function helpLink(main) {
  const to = PART_HELP[route.page]?.[route.page === 'settings' ? store.ui.settingsSec : route.arg] || HELP[route.page];
  const h1 = to && main.querySelector('h1');
  if (!h1) return;
  const a = h('a', { class: 'help', href: '#/guide/' + to[0], 'aria-label': 'Guide: ' + to[1], title: 'Guide: ' + to[1] }, '?');
  if (h1.classList.contains('sr') && h1.nextElementSibling) { h1.nextElementSibling.after(a); return; }
  const t = h('div', { class: 'htitle' });
  h1.replaceWith(t);
  t.append(h1, a);
}

async function refreshFromTray() {
  store.ui.reopen = 'asking';
  emit();
  store.ui.reopen = await reopenFromTray();
  emit();
}

function build() {
  let main;
  if (store.unauthorized && LAN) main = signInPage();
  else if (store.unauthorized) main = message('Open Blueteeth from the tray icon', 'This page can only be opened from the Blueteeth tray icon. Double-click the tray icon, or choose Open Blueteeth from its menu.',
    h('div', { class: 'wrap gap8' }, h('button', { type: 'button', class: 'pri', disabled: store.ui.reopen === 'asking', onclick: refreshFromTray }, 'Refresh')),
    h('p', { class: 'sm muted', role: 'status' }, store.ui.reopen === 'failed'
      ? 'The service didn’t answer. Check that it’s running (the tray icon’s Service menu), then press Refresh again.'
      : 'Refresh opens this page as the tray icon would.'));
  else if (store.fatal) main = message('Blueteeth could not start this page', store.fatal);
  else if (store.down) main = downPage();
  else if (store.loading || !store.state) main = message('Loading…', 'Asking the Blueteeth service for its state.');
  else {
    const mod = modules[route.page];
    if (isClient() && !clientPage(route.page)) {
      main = message('Not on a client', 'This PC is a Blueteeth client. Open this page on one of the cluster’s servers.', h('a', { class: 'btn', href: '#/' }, 'Home'));
      main.classList.remove('msgmain');
    }
    else if (!mayOpen(route.page)) {
      main = message('Not for this account', isLimited() ? 'Your account on this PC sees devices and moves them. For this page: ' + ASK_ADMIN + '.'
        : route.page === 'log' ? 'Only an admin can see the log.' : 'Only an operator or an admin can see this page.', h('a', { class: 'btn', href: '#/' }, 'Home'));
      main.classList.remove('msgmain');
    }
    else if (!mod) main = message('Loading…', '');
    else {
      try { main = mod.default({ route, chip }); main.setAttribute('data-key', route.page); helpLink(main); }
      catch (e) { console.error(e); main = message('This page hit a problem', String(e.message || e)); }
    }
    const parts = main.classList.contains('msgmain') ? null : tabs();
    const back = main.classList.contains('msgmain') ? null : wayBack();
    if (back) main.prepend(back);
    if (parts) main.prepend(parts);
    // Before edits are held below: who may only look can't change anything there either.
    let popup = null;
    try { popup = main.classList.contains('msgmain') ? null : popupBox(); } catch (e) { console.error(e); store.ui.popup = null; }
    if (popup) main.append(popup);
    // The banners have a place of their own, there even with none: morph() goes by position, so one coming or
    // going would otherwise rebuild the page below it, and lose what is being typed there.
    const banners = h('div', { class: 'banners', 'data-key': 'banners' });
    main.prepend(banners);
    // Before what shows over the page: an operator may answer what is asked there.
    if (lookOnly(route.page) && !main.classList.contains('msgmain')) {
      holdEdits(main, null, isLimited() ? '[data-limited]' : null);
      banners.prepend(roleStrip());
    }
    // What comes and goes by itself shows over the page, so nobody loses their place while reading.
    const over = h('div', { class: 'over', 'data-key': 'over' });
    main.append(over);
    // An unknown device waiting for Allow or Refuse shows on every page.
    const ask = isClient() ? null : askBanner();
    if (ask) over.prepend(ask);
    const auto = isClient() ? null : automationAsk();
    if (auto) over.prepend(auto);
    // This PC paused: said on every page, since its changes stay here until it's resumed.
    const paused = pausedStrip();
    if (paused) banners.prepend(paused);
    const files = filesStrip();
    if (files) banners.prepend(files);
    if (isClient() && clientPage(route.page) && !main.classList.contains('msgmain')) {
      // Joining and leaving stay (Network → Servers); everything else only shows.
      // So does playing with a phone (Network → Access).
      if (route.page !== 'network') holdEdits(main, null, '#sec-phone');
      banners.prepend(clientStrip());
    }
    if (!store.demo && !store.live && store.offlineSince) {
      holdEdits(main, typingIn(main));
      over.prepend(offlineStrip());
    }
  }
  // A message page (signed out, can't start, can't reach the service) has nowhere else to go: no page bar.
  const msgPage = main.classList.contains('msgmain');
  main.id = 'main';
  // Headings that take focus keep tabindex in every build, or the next rebuild would take it away (and the focus).
  main.setAttribute('tabindex', '-1');
  for (const el of main.querySelectorAll('h1, [data-focus]')) el.setAttribute('tabindex', '-1');
  return h('div', { id: 'app', class: 'app' + (msgPage ? ' nonav' : '') },
    h('button', { type: 'button', class: 'skip', 'data-key': 'skip', 'data-view': '', onclick: () => focusPage(true) }, 'Skip to content'),
    msgPage ? null : nav(), main);
}

const phone = () => window.matchMedia('(max-width: 640px)').matches;

// The page's heading (or the one a page marks with data-focus, such as a device's on a phone) takes focus.
function focusPage(preferMarked) {
  const m = root.querySelector('main');
  if (!m) return;
  const t = (preferMarked !== false && m.querySelector('[data-focus]')) || m.querySelector('h1') || m;
  t.focus({ preventScroll: true });
  if (t.hasAttribute('data-scroll')) t.scrollIntoView({ block: 'start' });
}

// What identifies a control well enough to find it again after the page is rebuilt.
const labelOf = (e) => e.getAttribute('aria-label') || (e.textContent || '').trim();
function focusKey(el) {
  const label = labelOf(el);
  const same = Array.from(root.querySelectorAll(el.nodeName)).filter((e) => labelOf(e) === label);
  return { id: el.id || null, tag: el.nodeName, label, nth: same.indexOf(el), dialog: !!el.closest('[role="alertdialog"]') };
}
function findByKey(k) {
  if (!k) return null;
  if (k.id) { const e = document.getElementById(k.id); if (e && root.contains(e)) return e; }
  const same = Array.from(root.querySelectorAll(k.tag)).filter((e) => labelOf(e) === k.label && !e.disabled);
  return same[Math.max(0, Math.min(k.nth, same.length - 1))] || null;
}
let opener = null; // the control that opened the confirm now showing

// When a rebuild removes the focused control (a confirm opening or closing, a button that changes),
// focus goes to the closest sensible place instead of the top of the page.
function keepFocus(before) {
  if (!before || root.contains(document.activeElement) && document.activeElement !== document.body) return;
  const dialog = root.querySelector('[role="alertdialog"]');
  if (dialog && !before.dialog) {
    const btns = dialog.querySelectorAll('button:not(:disabled)');
    if (btns.length) { opener = before; btns[btns.length - 1].focus(); return; } // the safe choice (Keep, Cancel)
  }
  const again = findByKey(before) || (before.dialog && findByKey(opener));
  if (before.dialog) opener = null;
  if (again) { again.focus(); return; }
  // In a pop-up it stays there: the page behind it can't be used.
  const box = root.querySelector('.popbox');
  if (box) { (box.querySelector('button:not(:disabled), a[href], input:not(:disabled), select:not(:disabled)') || box).focus(); return; }
  focusPage(false);
}

// A pop-up takes the focus when it opens, and gives it back when it closes.
let popOpener = null, popOpen = false;
function popupFocus(before) {
  const box = root.querySelector('.popbox');
  if (!!box === popOpen) return;
  popOpen = !!box;
  if (box) {
    popOpener = before;
    (box.querySelector('[aria-pressed="true"]:not(:disabled)') || box.querySelector(':is(button, select, input):not(:disabled):not(.popclose)') || box).focus({ preventScroll: true });
  } else {
    const back = findByKey(popOpener);
    popOpener = null;
    if (back) back.focus({ preventScroll: true });
  }
}

let lastPage = null;
function render() {
  const a = document.activeElement;
  const before = a && a !== document.body && root.contains(a) ? focusKey(a) : null;
  draw(before);
  popupFocus(before);
}

function draw(before) {
  const neu = build();
  // The tray looks for this title (tray: WINDOW_TITLE): a page that lost the service, or another server's, isn't one to bring back.
  const lost = store.unauthorized || store.fatal || store.down;
  document.title = (lost ? 'Blueteeth (not connected)' : LAN ? 'Blueteeth on ' + location.hostname + ': ' + TITLES[route.page] : 'Blueteeth: ' + TITLES[route.page]);
  morph(root, neu);
  if (routeChanged) {
    routeChanged = false;
    const samePage = lastPage === route.page;
    lastPage = route.page;
    // An address of a part of a page, such as #/controls/keys, goes to that part.
    const part = route.arg && /^[a-z0-9-]+$/.test(route.arg) && document.getElementById('sec-' + route.arg);
    if (part) { part.scrollIntoView({ block: 'start' }); (part.querySelector('h2') || part).focus({ preventScroll: true }); return; }
    // Picking another device on a wide window keeps the place; a new page, or a phone
    // (where the list gives way to the detail), starts at the top with focus on its heading.
    // The guide's own links move to their section.
    if (route.page === 'pair' && samePage) { keepFocus(before); return; }
    if (samePage && (!phone() || route.page === 'settings') && route.page !== 'guide' && route.page !== 'nodes') { keepFocus(before); return; }
    window.scrollTo(0, 0);
    if (root.querySelector('main')) focusPage(!!route.arg);
    return;
  }
  keepFocus(before);
}

// Addresses from before, and where each is now. `add` and `pair` keep what follows them.
const MOVED = { play: 'players', quick: 'controls/switches', 'devices/quick': 'controls/switches', macros: 'controls', buttons: 'controls/profiles', playphone: 'pair/phone', tvs: 'devices/places', tv: 'devices/places',
  firmware: 'nodes/firmware', reach: 'access/who', phones: 'access', 'settings/controllers': 'defaults', 'settings/pairing': 'pair/settings', 'settings/rooms': 'choosing', 'settings/access': 'access/accounts' };
function redirect() {
  const at = location.hash.replace(/^#\/?/, '').replace(/\/$/, '');
  // A client has no Pair page: its phones are added under Access.
  const to = at === 'playphone' && isClient() ? 'access' : Object.hasOwn(MOVED, at) ? MOVED[at] : at === 'add' || at.startsWith('add/') ? 'pair' + at.slice(3) : null;
  if (to === null) return false;
  location.replace('#/' + to);
  return true;
}

// The questions asked before something is lost (store.ui): none is still open on the next page, or on coming back.
const ASKS = ['roomAsk', 'confirmForget', 'dropAsk', 'serialAsk', 'confirmComputer', 'joinAsk', 'confirmAutomation', 'confirmButtons', 'confirmQuick', 'confirmLan', 'confirmAccount',
  'adapterAsk', 'adapterBackAsk', 'backAsk', 'btAsk', 'soloAsk', 'updateAsk', 'updateAllAsk', 'identityAsk', 'removeNodeAsk', 'restartAsk', 'upgradeAsk', 'wifiForget', 'confirmSavedWifi', 'serverMenu', 'confirmCoverage', 'popup'];
function closeAsks() {
  for (const k of ASKS) store.ui[k] = null;
  store.ui.joinErr = {};
  closeResetAsk();
}

async function go() {
  if (redirect()) return; // the hashchange that follows comes back here
  const from = route.page;
  route = parseRoute();
  routeChanged = true;
  moreOpen = false;
  closeAsks();
  forgetWay(route.page);
  if (!modules[route.page]) modules[route.page] = await loaders[route.page]();
  // Settings can change behind our back (the tray, another window or server) and aren't in the live state: read again
  // on the way into a page. The page is rebuilt around what is being typed or chosen there (dom.js morph).
  if (!store.demo && store.state && route.page !== from) refreshSettings();
  render();
}

window.addEventListener('hashchange', go);
subscribe(() => { if (modules[route.page] || store.unauthorized || store.fatal || store.down) render(); else go(); });
init().then(go);
