// Network → Phones: the window over the network (docs/lan-window.md), and the devices signed in to it.
import { store, patchSettings, emit, LAN, openLanCode, cancelLanCode, removeLanSession, lanQrImage } from '../api.js';
import { scopePicker, scoped } from '../scope.js';
import { h, group, savedBadge, notice } from '../dom.js';

export default function phones({ chip }) {
  const st = store.state;
  const set = store.settings;
  const lanWindow = scoped('network/lan_window', set?.network?.lan_window, (v) => patchSettings({ network: { lan_window: v } }, 'network'));
  const head = h('header', { class: 'panel head' }, h('h1', { class: 'h1' }, 'Phones and tablets'), chip(),
    h('span', { class: 'muted' }, 'Use this window from other devices on your network, after signing in.'));
  const choose = h('section', { class: 'panel c-tl stackg', 'aria-labelledby': 'pset-h' },
    h('div', { class: 'between' }, h('h2', { id: 'pset-h', class: 'h2' }, 'Network window'), savedBadge(store, 'network')),
    scopePicker('network'),
    h('div', null, h('p', { class: 'lbl' }, 'Open this window from phones and tablets'), group({ label: 'Open this window from phones and tablets', disabled: !set, value: lanWindow.value, onPick: lanWindow.onPick, options: [[false, 'Off'], [true, 'On, with sign-in']] }), lanWindow.tag,
      h('p', { class: 'note' }, 'Off by default. On: phones and tablets on your network can open Blueteeth at an address shown here, over HTTPS, after typing a code this PC shows. Pairings files, reset, flashing boards, and adding, joining or removing servers stay on this PC.')));
  return h('main', { class: 'main' }, head, choose, lanPanel(st));
}

const mmssL = (s) => Math.floor(s / 60) + ':' + String(s % 60).padStart(2, '0');
const when = (iso) => { const d = new Date(iso); return isNaN(d) ? '—' : d.toLocaleString([], { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit', hour12: false }); };

// Copies an address for pasting into a message to the phone. Without clipboard access (an unfocused window,
// say) it tries the older copy command, and failing that selects the address so Ctrl+C copies it.
const copied = {};
function copyOld(text) {
  const t = document.createElement('textarea');
  t.value = text;
  t.setAttribute('readonly', '');
  t.className = 'sr';
  document.body.appendChild(t);
  t.select();
  let ok = false;
  try { ok = document.execCommand('copy'); } catch (e) { ok = false; }
  t.remove();
  return ok;
}
function copyButton(text, id) {
  const st = copied[text];
  const done = (v) => {
    copied[text] = v;
    emit();
    if (v === 'sel') requestAnimationFrame(() => requestAnimationFrame(() => { const el = document.getElementById(id); if (el) window.getSelection().selectAllChildren(el); }));
    setTimeout(() => { if (copied[text] === v) { copied[text] = null; emit(); } }, 4000);
  };
  const fallback = () => done(copyOld(text) ? 'ok' : 'sel');
  return h('span', { class: 'wrap gap8' },
    h('button', { type: 'button', class: 'act', 'data-view': '', 'aria-label': 'Copy ' + text, onclick: () => {
      if (navigator.clipboard && window.isSecureContext) navigator.clipboard.writeText(text).then(() => done('ok'), fallback);
      else fallback();
    } }, 'Copy'),
    st ? h('span', { class: 'sm ' + (st === 'ok' ? 'okline' : 'muted'), role: 'status' }, st === 'ok' ? 'Copied' : 'Selected: press Ctrl+C to copy it') : null);
}

function lanPanel(st) {
  const l = st.lan;
  if (!l || (!l.on && !l.running && LAN)) return null;
  const ui = store.ui;
  const title = h('h2', { id: 'lan-h', class: 'h2' }, 'Sign in and devices');
  if (!l.on) {
    return h('section', { class: 'panel c-br', 'aria-labelledby': 'lan-h' }, title,
      h('p', { class: 'sm muted' }, 'Turn on \u201cOpen this window from phones and tablets\u201d under Network window on this page to use Blueteeth from a phone or tablet on your network.'));
  }
  const where = l.running
    ? h('div', { class: 'stack6' },
      h('p', { class: 'sm' }, 'On a phone, tablet or PC on the same network, open this in a browser:'),
      h('div', { class: 'stack6' }, (l.urls || []).map((u, i) => {
        const qr = lanQrImage(u);
        return h('div', { class: 'urlrow' },
          h('span', { class: 'mono strong wrapany', id: 'lanurl-' + i }, u), copyButton(u, 'lanurl-' + i),
          qr ? h('img', { src: qr, width: 120, height: 120, alt: 'QR code for ' + u + ': point the phone\u2019s camera at it to open this address', style: { background: '#fff', borderRadius: '4px', flex: 'none' } }) : null);
      })),
      h('p', { class: 'note' }, 'The first time, the browser warns that the connection isn\u2019t private: the certificate is made by this PC, not by a company browsers know. Check that the fingerprint the warning page shows (under the certificate\u2019s details) is the one below, then choose to go on. It asks again only if this PC\u2019s address changes.'),
      h('div', null, h('span', { class: 'lbl block' }, 'Certificate fingerprint (SHA-256)'), h('span', { class: 'mono sm wrapany' }, l.fingerprint || '—')))
    : notice(l.error ? 'Can\u2019t open to phones and tablets: ' + l.error : 'Starting\u2026', l.error ? 'warn' : 'info');

  // Another device's browser: an admin's shows codes and the signed-in devices as this PC's window does.
  const away = l.here === 'lan';
  if (away && !l.sessions) {
    return h('section', { class: 'panel c-br', 'aria-labelledby': 'lan-h' }, title,
      h('p', { class: 'sm' }, 'This browser is signed in. Only an admin can sign others in and see which are.'));
  }

  const code = ui.lanCode && l.code_open_s ? ui.lanCode : null;
  if (ui.lanCode && !l.code_open_s) ui.lanCode = null; // used, expired or void
  const paused = l.paused_s ? Math.ceil(l.paused_s / 60) : 0;
  const cluster = !!store.state?.computers?.cluster?.in_cluster;
  const signin = h('div', { class: 'raisedbox' },
    h('h3', { class: 'h3' }, 'Sign in another device'),
    paused ? notice('Too many wrong codes were typed on the network, so signing in is paused. New codes can be shown again in ' + paused + ' minute' + (paused === 1 ? '' : 's') + '.', 'warn')
    : code ? h('div', { class: 'stack6' },
      h('p', { class: 'sm' }, cluster ? 'On the other device, open the address of any server of the cluster in a browser and type:' : 'On the other device, open the address above in a browser and type:'),
      h('span', { class: 'mono strong joincode' }, code.code),
      h('p', { class: 'sm muted', role: 'timer' }, 'Works once. Expires in ' + mmssL(l.code_open_s) + '. Five wrong tries and it stops working.'),
      h('button', { type: 'button', class: 'act self', onclick: () => cancelLanCode() }, 'Cancel code'))
      : h('div', { class: 'stack6' },
        h('p', { class: 'sm muted' }, 'Shows a 6-digit code for 2 minutes. Typing it on the other device signs that browser in for 30 days.'),
        h('button', { type: 'button', class: 'pri self', disabled: !l.running, onclick: () => openLanCode() }, 'Show a sign-in code')),
    ui.lanError ? h('p', { class: 'bad sm', role: 'alert' }, ui.lanError) : null);

  const sessions = l.sessions || [];
  const remove = (x) => {
    const key = 'lan:' + x.id;
    const err = store.saved[key]?.state === 'error' ? h('span', { class: 'bad sm' }, store.saved[key].msg) : null;
    if (ui.confirmLan === x.id) {
      return h('div', { class: 'confirm', role: 'alertdialog', 'aria-label': 'Remove ' + x.agent + '?' },
        h('span', null, h('b', null, 'Remove ' + x.agent + '? '), 'It is signed out at once and needs to sign in again to come back.'),
        h('button', { type: 'button', class: 'act danger', onclick: () => removeLanSession(x.id) }, 'Remove'),
        h('button', { type: 'button', class: 'act', onclick: () => { ui.confirmLan = null; emit(); } }, 'Cancel'));
    }
    return h('span', { class: 'wrap gap8' }, err, h('button', { type: 'button', class: 'act danger', 'aria-label': 'Remove ' + x.agent + ' at ' + x.ip,
      disabled: store.saved[key]?.state === 'saving', onclick: () => { ui.confirmLan = x.id; emit(); } }, 'Remove\u2026'));
  };
  const list = sessions.length ? h('div', { class: 'tablewrap' }, h('table', { class: 'tbl' },
    h('thead', null, h('tr', null, ['Device', 'Address', 'Signed in', 'Last seen', ''].map((t) => h('th', { scope: 'col' }, t)))),
    h('tbody', null, sessions.map((x) => h('tr', null,
      h('td', { class: 'strong wrapany' }, x.agent, x.id === l.session ? ' (this browser)' : null, x.account || x.role ? h('div', { class: 'muted sm' }, [x.account, x.role === 'read_only' ? 'read only' : x.role].filter(Boolean).join(' · ')) : null),
      h('td', { class: 'mono' }, x.ip),
      h('td', { class: 'muted' }, when(x.signed_in)),
      h('td', { class: 'muted' }, when(x.last_seen)),
      h('td', null, remove(x)))))))
    : h('p', { class: 'sm muted' }, 'No devices are signed in.');

  return h('section', { class: 'panel c-br', 'aria-labelledby': 'lan-h' },
    h('div', { class: 'between wrap gap12' }, title, savedBadge(store, 'lan')),
    where,
    l.running ? signin : null,
    h('h3', { class: 'h3 topgap12' }, 'Signed-in devices'),
    list);
}
