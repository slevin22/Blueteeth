// Network → Remote access: the window over the network (docs/lan-window.md), and the devices signed in to it.
import { store, patchSettings, emit, isAdmin, LAN, openLanCode, cancelLanCode, removeLanSession, lanQrImage } from '../api.js';
import { scopePicker, scoped } from '../scope.js';
import { copyButton } from '../tools.js';
import { h, group, savedBadge, notice, mmss, confirmBox, errorLine } from '../dom.js';
import playPhone from './playphone.js';
import { whoMayConnect } from '../reach.js';

export default function phones({ chip }) {
  const st = store.state;
  const set = store.settings;
  const lanWindow = scoped('network/lan_window', set?.network?.lan_window, (v) => patchSettings({ network: { lan_window: v } }, 'network'));
  const head = h('header', { class: 'panel head' }, h('h1', { class: 'h1' }, 'Remote access'), chip(),
    h('span', { class: 'muted' }, 'Use this window from a phone, tablet or another PC on your network, after signing in.'));
  const choose = h('section', { class: 'panel c-tl stackg', 'aria-labelledby': 'pset-h' },
    h('div', { class: 'between' }, h('h2', { id: 'pset-h', class: 'h2' }, 'Network window'), savedBadge(store, 'network')),
    scopePicker('network'),
    h('div', null, h('p', { class: 'lbl' }, 'Open this window from other PCs, phones and tablets'), group({ label: 'Open this window from other PCs, phones and tablets', disabled: !set, value: lanWindow.value, onPick: lanWindow.onPick, options: [[false, 'Off'], [true, 'On, with sign-in']] }), lanWindow.tag,
      h('p', { class: 'note' }, 'Off by default. On: other PCs, phones and tablets on your network can open Blueteeth at an address shown here, over HTTPS, after typing a code this PC shows. Pairings files, reset, flashing boards, and adding, joining or removing servers stay on this PC.')));
  return h('main', { class: 'main' }, head, isAdmin() ? choose : null, lanPanel(st), isAdmin() && st.reach ? whoMayConnect(st, set) : null, st.service?.role === 'client' ? playPhone(st) : null);
}

const when = (iso) => { const d = new Date(iso); return isNaN(d) ? '—' : d.toLocaleString([], { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit', hour12: false }); };

function lanPanel(st) {
  const l = st.lan;
  if (!l || (!l.on && !l.running && LAN)) return null;
  const ui = store.ui;
  const title = h('h2', { id: 'lan-h', class: 'h2' }, 'Sign in and devices');
  if (!l.on) {
    return h('section', { class: 'panel c-br', 'aria-labelledby': 'lan-h' }, title,
      h('p', { class: 'sm muted' }, 'Turn on \u201cOpen this window from other PCs, phones and tablets\u201d under Network window on this page to use Blueteeth from another PC, a phone or a tablet on your network.'));
  }
  const where = l.running
    ? h('div', { class: 'stack6' },
      h('p', { class: 'sm' }, 'On a phone, tablet or PC on the same network, open this in a browser:'),
      h('div', { class: 'urls' }, (l.urls || []).map((u, i) => {
        const qr = lanQrImage(u);
        return h('div', { class: 'urlrow' },
          h('span', { class: 'mono strong wrapany', id: 'lanurl-' + i }, u), copyButton(u, 'lanurl-' + i),
          qr ? h('img', { src: qr, width: 120, height: 120, alt: 'QR code for ' + u + ': point the phone\u2019s camera at it to open this address', style: { background: '#fff', borderRadius: '4px', flex: 'none' } }) : null);
      })),
      h('p', { class: 'note' }, 'The first time, the browser warns that the connection isn\u2019t private: the certificate is made by this PC, not by a company browsers know. Check that the fingerprint the warning page shows (under the certificate\u2019s details) is the one below, then choose to go on. It asks again only if this PC\u2019s address changes.'),
      h('div', null, h('span', { class: 'lbl block' }, 'Certificate fingerprint (SHA-256)'), h('span', { class: 'mono sm wrapany' }, l.fingerprint || '—')))
    : notice(l.error ? 'Can\u2019t open to other devices: ' + l.error : 'Starting\u2026', l.error ? 'warn' : 'info');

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
      h('p', { class: 'sm muted', role: 'timer' }, 'Works once. Expires in ' + mmss(l.code_open_s) + '. Five wrong tries and it stops working.'),
      h('button', { type: 'button', class: 'act self', onclick: () => cancelLanCode() }, 'Cancel code'))
      : h('div', { class: 'stack6' },
        h('p', { class: 'sm muted' }, 'Shows a 6-digit code for 2 minutes. Typing it on the other device signs that browser in for 30 days.'),
        h('button', { type: 'button', class: 'pri self', disabled: !l.running, onclick: () => openLanCode() }, 'Show a sign-in code')),
    ui.lanError ? h('p', { class: 'bad sm', role: 'alert' }, ui.lanError) : null);

  const sessions = l.sessions || [];
  const remove = (x) => {
    const key = 'lan:' + x.id;
    const err = store.saved[key]?.state === 'error' ? errorLine('Couldn’t remove it', store.saved[key].msg, 'Try again.') : null;
    if (ui.confirmLan === x.id) {
      return confirmBox({ id: 'rmlan-' + x.id, title: 'Remove ' + x.agent + '?', why: 'It is signed out at once and needs to sign in again to come back.', yes: 'Remove',
        onYes: () => removeLanSession(x.id), onNo: () => { ui.confirmLan = null; emit(); } });
    }
    return h('span', { class: 'wrap gap8' }, err, h('button', { type: 'button', class: 'act danger', 'aria-label': 'Remove ' + x.agent + ' at ' + x.ip,
      disabled: store.saved[key]?.state === 'saving', onclick: () => { ui.confirmLan = x.id; emit(); } }, 'Remove\u2026'));
  };
  const list = sessions.length ? h('div', { class: 'tablewrap' }, h('table', { class: 'tbl lantbl' },
    h('thead', null, h('tr', null, ['Device', 'Address', 'Signed in', 'Last seen', ''].map((t) => h('th', { scope: 'col' }, t)))),
    h('tbody', null, sessions.map((x) => h('tr', null,
      h('td', { class: 'strong wrapany' }, x.agent, x.id === l.session ? ' (this browser)' : null, x.account || x.role ? h('div', { class: 'muted sm' }, [x.account, x.role === 'read_only' ? 'read only' : x.role].filter(Boolean).join(' · ')) : null),
      h('td', { class: 'mono', 'data-l': 'Address' }, x.ip),
      h('td', { class: 'muted', 'data-l': 'Signed in' }, when(x.signed_in)),
      h('td', { class: 'muted', 'data-l': 'Last seen' }, when(x.last_seen)),
      h('td', { class: ui.confirmLan === x.id ? 'asking' : null }, remove(x)))))))
    : h('p', { class: 'sm muted' }, 'No devices are signed in.');

  return h('section', { class: 'panel c-br', 'aria-labelledby': 'lan-h' },
    h('div', { class: 'between wrap gap12' }, title, savedBadge(store, 'lan')),
    where,
    l.running ? signin : null,
    h('h3', { class: 'h3 topgap12' }, 'Signed-in devices'),
    list);
}
