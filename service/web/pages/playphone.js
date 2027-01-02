// Devices → Pair → Phone as a controller (docs/phone-controller.md); on a client, which has no Pair page, its panel is
// on Network → Access. The phone's own page is play.html.
import { store, emit, LAN, patchSettings, isAdmin, looksOnly, isLimited, inviteGuests, closeInvite, sendGuestAway } from '../api.js';
import { h, group, choose as list, note, savedBadge, notice, mmss, errorLine, playsElsewhere, places } from '../dom.js';
import { copyButton } from '../tools.js';
import { linkTo } from '../links.js';
import { ON_OFF } from '../rooms.js';
import { scopePicker, scoped } from '../scope.js';

export function phonePanel(st) {
  const g = st.guests;
  if (!g) return null;
  const ui = store.ui;
  const client = st.service?.role === 'client';
  const may = !isLimited() && (!looksOnly() || client);
  const others = !client && ((st.computers?.joined || []).length > 0 || places(st).length > 0);
  const running = !!st.lan?.running;
  // Expired, closed, or another window made a new one. A state from just before it was made doesn't count.
  if (ui.invite && Date.now() - ui.invite.at > 2000 && (!g.open_s || (g.invite && g.invite !== ui.invite.id))) ui.invite = null;
  // A TV's id: the phone is its remote, no controller.
  const all = st.tvs || [], tv = all.find((t) => t.id === ui.phoneTv);
  const title = h('div', { class: 'between wrap gap12' }, h('h2', { id: 'pp-h', class: 'h2' }, 'Use a phone'), savedBadge(store, 'guests'));
  const what = !all.length || !g.on || ui.invite ? null : h('div', { class: 'wrap gap12 endalign' },
    h('div', null, h('p', { class: 'lbl' }, 'The phone becomes'), group({ label: 'The phone becomes', view: true, value: !!tv, onPick: (on) => { ui.phoneTv = on ? all[0].id : null; emit(); }, options: [[false, 'A controller'], [true, 'A TV’s remote']] })),
    tv && all.length > 1 ? h('div', null, h('label', { for: 'pp-tv', class: 'lbl block' }, 'Which TV'), list({ id: 'pp-tv', label: 'Which TV', view: true, value: tv.id, onPick: (id) => { ui.phoneTv = id; emit(); }, options: all.map((t) => [t.id, t.name]) })) : null);
  const about = h('p', { class: 'sm muted nomar' }, tv ? 'The phone gets the buttons of ' + tv.name + '’s remote. Nothing to install: it scans a code and opens in its browser. It can press a remote’s buttons on that TV, and nothing on a PC.' : 'A guest’s phone becomes an Xbox 360 controller. Nothing to install: it scans a code and plays in its browser. Then it’s a controller like any other, with a player number, under Devices. Up to ' + g.most + ' at once.');
  const limits = h('p', { class: 'note' }, tv ? 'Good for 12 hours, then it takes a new code; also after Blueteeth restarts. It can’t type or move a mouse. This PC has to stay on for it.' : 'A phone reacts later than a real controller, and has no buttons to feel: fine for party games, not for fast ones. An iPhone can’t vibrate.'
    + (others ? ' It starts on this PC and can be moved to another PC or a console like any controller, with a little more delay. This PC has to stay on for it.' : ''));
  return h('section', { class: 'panel stackg', 'aria-labelledby': 'pp-h' }, title, what, about,
    !g.on ? h('p', { class: 'sm' }, 'Phones are turned off. ', isAdmin() ? 'Turn them on below' : 'An admin can turn them on', '.')
    : !g.can && !tv ? notice((g.why || 'This PC can’t take phones now') + '.', 'info')
      : !running ? h('p', { class: 'sm' }, 'Phones reach this PC through the network window, which is off. ', isAdmin() ? linkTo('#/access', 'Turn it on under Access', 'Pair') : 'An admin can turn it on under Network, Access', '. Guests still can’t open Blueteeth itself.')
        : !may ? null : ui.invite ? invite(ui, g) : g.may_add ? ask(ui, tv, tv ? all.length > 1 : others) : h('p', { class: 'sm' }, 'Only an admin can add a phone here.'),
    ui.guestError ? h('p', { class: 'bad sm', role: 'alert' }, ui.guestError) : null,
    g.playing.length ? playing(st, g, may) : null, limits);
}

// What an invite allows is chosen before it's shown.
function ask(ui, tv, others) {
  const choose = isAdmin() && others;
  return h('div', { class: 'stack6' },
    choose ? h('label', { class: 'inl' }, h('input', { type: 'checkbox', checked: !!ui.inviteChoose, onchange: (e) => { ui.inviteChoose = e.target.checked; emit(); } }), h('span', null, tv ? 'Let it change to another TV on the phone' : 'Let them choose on the phone which PC or console they play on')) : null,
    h('div', { class: 'wrap gap8' },
      tv && LAN ? h('button', { type: 'button', class: 'pri', onclick: () => remoteHere(tv, choose && !!ui.inviteChoose) }, 'Open it on this device') : null,
      h('button', { type: 'button', class: tv && LAN ? 'act' : 'pri', onclick: () => inviteGuests({ choose: choose && !!ui.inviteChoose, ...(tv ? { remote: tv.id } : {}) }) }, 'Show a code to scan')));
}

// The remote of TV `t` in this browser, which is another device's: the same as scanning the code.
async function remoteHere(t, choose) {
  store.ui.invite = null;
  await inviteGuests({ choose, remote: t.id });
  const url = store.ui.invite?.links?.[0]?.url;
  if (url) location.href = '/play.html' + url.slice(url.indexOf('#'));
  else location.hash = '#/pair/phone'; // says why
}
// The button for it on the TV's own page, or the way to a code. Phone access off: the Phone page says so.
export function remoteButton(st, t) {
  const g = st.guests;
  if (!g?.on || !g.may_add) return null;
  const phone = () => { store.ui.phoneTv = t.id; if (LAN) remoteHere(t, false); else { closeInviteIfOther(t); location.hash = '#/pair/phone'; } };
  return h('button', { type: 'button', class: 'act', onclick: phone }, LAN ? 'Open its remote here' : 'Use a phone as its remote…');
}
const closeInviteIfOther = (t) => { if (store.ui.invite && store.ui.invite.remote !== t.id) closeInvite(); };

function invite(ui, g) {
  const links = ui.invite.links || [];
  const at = Math.min(ui.inviteAt || 0, links.length - 1);
  const link = links[at];
  if (!link) return notice('This PC has no address that phones can reach.', 'warn');
  const host = (u) => u.replace(/^https:\/\//, '').replace(/\/.*$/, '');
  return h('div', { class: 'raisedbox guestcode' },
    h('img', { src: 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(link.qr), width: 176, height: 176, alt: 'QR code that opens it on a phone' }),
    h('div', { class: 'stack6' },
      h('p', null, 'Scan it with the phone’s camera, on the same network as this PC.'),
      h('p', { class: 'sm muted' }, 'The first time, the browser warns that the connection isn’t private, because this PC made its own certificate. Choose to go on.'),
      links.length > 1 ? h('div', { class: 'wrap gap8' }, h('span', { class: 'sm muted' }, 'Doesn’t open? Try another address:'),
        links.map((l, i) => h('button', { type: 'button', class: 'act', 'aria-pressed': String(i === at), onclick: () => { ui.inviteAt = i; emit(); } }, host(l.url)))) : null,
      h('div', { class: 'wrap gap8' }, copyButton(link.url, 'guestlink'), h('button', { type: 'button', class: 'act', onclick: () => closeInvite() }, 'Close the code')),
      h('p', { class: 'sm muted', role: 'timer' }, (ui.invite.remote ? 'For a remote' + (store.state.tvs?.find((t) => t.id === ui.invite.remote) ? ' of ' + store.state.tvs.find((t) => t.id === ui.invite.remote).name : '') + '. ' : ui.invite.choose ? 'They choose where they play. ' : '') + 'Works for everyone who scans it, for ' + mmss(g.open_s) + ' more. Phones here already stay.')));
}

function playing(st, g, may) {
  return h('ul', { class: 'guestlist', 'aria-label': 'Phones in use' }, g.playing.map((x) => {
    const saved = store.saved['guest:' + x.id];
    const d = st.devices.find((y) => y.address === x.device);
    const tv = x.remote && ((st.tvs || []).find((t) => t.id === x.remote)?.name || 'a removed TV');
    const where = tv ? 'remote of ' + tv : d ? 'plays on ' + (playsElsewhere(st, d) || 'this PC') : null;
    return h('li', null,
      h('span', null, d ? h('a', { class: 'strong', href: '#/devices/' + d.address }, x.name) : h('span', { class: 'strong' }, x.name), h('span', { class: 'sm muted' }, ' ' + [x.agent, x.player ? 'player ' + x.player : null, where, x.choose ? (tv ? 'may change to another TV' : 'may choose where it plays') : null, x.silent && !tv ? 'not answering' : null].filter(Boolean).join(' · '))),
      saved?.state === 'error' ? errorLine('Couldn’t send it away', saved.msg, 'Try again.') : null,
      may ? h('button', { type: 'button', class: 'act', disabled: saved?.state === 'saving', 'aria-label': 'Send ' + x.name + ' away', onclick: () => sendGuestAway(x.id) }, 'Send away') : null);
  }));
}

// ---------- phones that play as controllers (docs/phone-controller.md) ----------
export function phoneRules(st, set) {
  const n = set?.network;
  if (!st.guests || n?.phone_controllers === undefined) return null;
  const S = (key) => scoped('network/' + key, n[key], (v) => patchSettings({ network: { [key]: v } }, 'network'));
  const on = S('phone_controllers'), operators = S('operators_add_phones');
  return h('section', { class: 'panel stackg', 'aria-labelledby': 'phc-h' },
    h('div', { class: 'between wrap gap12' }, h('h2', { id: 'phc-h', class: 'h2' }, 'Phones as controllers and remotes'), savedBadge(store, 'network')),
    scopePicker('phones'),
    h('div', { class: 'cols' },
      h('div', { class: 'colc' }, h('p', { class: 'lbl' }, 'Phones can be used'),
        group({ label: 'Phones can be used', value: on.value, onPick: on.onPick, options: ON_OFF }), on.tag,
        note('A phone is a controller or a TV’s remote in its browser after scanning a code. Off: no code can be shown, and phones in use are disconnected at once.')),
      h('div', { class: 'colc' }, h('p', { class: 'lbl' }, 'Who can add phones'),
        group({ label: 'Who can add phones', value: operators.value, onPick: operators.onPick, disabled: on.value === false, options: [[false, 'Admins'], [true, 'Admins and operators']] }), operators.tag,
        note('Only an admin’s code can also let them choose where to play.'))));
}
