// Play → Phone controller (docs/phone-controller.md); on a client, which has no Play pages, its panel is on
// Network → Remote access. The phone's own page is play.html.
import { store, emit, isAdmin, looksOnly, isLimited, inviteGuests, closeInvite, sendGuestAway } from '../api.js';
import { h, savedBadge, notice, mmss, errorLine, playsElsewhere, consoles, group } from '../dom.js';
import { copyButton } from '../tools.js';

export default function playphone({ chip }) {
  return h('main', { class: 'main' },
    h('header', { class: 'panel head' }, h('h1', { class: 'h1' }, 'Phone controller'), chip(), h('span', { class: 'muted' }, 'Short of a controller? Use a phone.')),
    phonePanel(store.state) || h('section', { class: 'panel' }, notice('This server can’t take phones as controllers.', 'info')));
}

export function phonePanel(st) {
  const g = st.guests;
  if (!g) return null;
  const ui = store.ui;
  const client = st.service?.role === 'client';
  const may = !isLimited() && (!looksOnly() || client);
  const others = !client && ((st.computers?.joined || []).length > 0 || consoles(st).length > 0);
  const running = !!st.lan?.running;
  // Expired, closed, or another window made a new one. A state from just before it was made doesn't count.
  if (ui.invite && Date.now() - ui.invite.at > 2000 && (!g.open_s || (g.invite && g.invite !== ui.invite.id))) ui.invite = null;
  const title = h('div', { class: 'between wrap gap12' }, h('h2', { id: 'pp-h', class: 'h2' }, 'Play with a phone'), savedBadge(store, 'guests'));
  const about = h('p', { class: 'sm muted nomar' }, 'A guest’s phone becomes an Xbox 360 controller. Nothing to install: it scans a code and plays in its browser. Then it’s a controller like any other, with a player number, under Devices. Up to ' + g.most + ' at once.');
  const limits = h('p', { class: 'note' }, 'A phone reacts later than a real controller, and has no buttons to feel: fine for party games, not for fast ones. An iPhone can’t vibrate.'
    + (others ? ' It starts on this PC and can be moved to another PC or a console like any controller, with a little more delay. This PC has to stay on for it.' : ''));
  return h('section', { class: 'panel stackg', 'aria-labelledby': 'pp-h' }, title, about,
    !g.on ? h('p', { class: 'sm' }, 'Phones as controllers are turned off. ', isAdmin() ? h('a', { href: '#/network' }, 'Turn them on under Servers') : 'An admin can turn them on under Network, Servers', '.')
    : !g.can ? notice((g.why || 'This PC can’t take phones now') + '.', 'info')
      : !running ? h('p', { class: 'sm' }, 'Phones reach this PC through the network window, which is off. ', isAdmin() ? h('a', { href: '#/phones' }, 'Turn it on under Remote access') : 'An admin can turn it on under Network, Remote access', '. Guests still can’t open Blueteeth itself.')
        : !may ? null : ui.invite ? invite(ui, g) : g.may_add ? ask(ui, g, others) : h('p', { class: 'sm' }, 'Only an admin can add a phone here.'),
    ui.guestError ? h('p', { class: 'bad sm', role: 'alert' }, ui.guestError) : null,
    g.playing.length ? playing(st, g, may) : null, limits);
}

// What an invite allows is chosen before it's shown.
function ask(ui, g, others) {
  const box = (key, text) => h('label', { class: 'inl' }, h('input', { type: 'checkbox', checked: !!ui[key], onchange: (e) => { ui[key] = e.target.checked; emit(); } }), h('span', null, text));
  const choose = isAdmin() && others, keyboard = isAdmin() && (g.types || g.types_every_pc);
  // Where they type is a choice only if there's another PC; a PC that plays nothing leaves the others.
  const everyPc = g.types_every_pc && (!g.types || !!ui.inviteEveryPc) && others;
  return h('div', { class: 'stack6' },
    choose ? box('inviteChoose', 'Let them choose on the phone which PC or console they play on') : null,
    keyboard ? box('inviteKeys', 'Also let them use a keyboard and mouse') : null,
    keyboard && ui.inviteKeys && g.types && others && g.types_every_pc ? h('div', null, h('p', { class: 'lbl' }, 'Keyboard and mouse work on'),
      group({ label: 'Keyboard and mouse work on', value: everyPc, onPick: (v) => { ui.inviteEveryPc = v; emit(); }, options: [[false, 'This PC only'], [true, 'Every PC they play on']] })) : null,
    keyboard && ui.inviteKeys ? notice('Whoever scans this code can do anything that you can on ' + (everyPc ? 'each PC their controller is moved to, by you, an operator, an automation' + (choose && ui.inviteChoose ? ' or themselves' : '') : 'this PC') + ': open programs, read files, type passwords. Only for people you trust with it.', 'warn') : null,
    h('button', { type: 'button', class: 'pri self', onclick: () => inviteGuests({ keyboard: keyboard && !!ui.inviteKeys, every_pc: keyboard && !!ui.inviteKeys && everyPc, choose: choose && !!ui.inviteChoose }) }, 'Show a code to scan'));
}

function invite(ui, g) {
  const links = ui.invite.links || [];
  const at = Math.min(ui.inviteAt || 0, links.length - 1);
  const link = links[at];
  if (!link) return notice('This PC has no address that phones can reach.', 'warn');
  const host = (u) => u.replace(/^https:\/\//, '').replace(/\/.*$/, '');
  return h('div', { class: 'raisedbox guestcode' },
    h('img', { src: 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(link.qr), width: 176, height: 176, alt: 'QR code that opens the controller on a phone' }),
    h('div', { class: 'stack6' },
      h('p', null, 'Scan it with the phone’s camera, on the same network as this PC.'),
      h('p', { class: 'sm muted' }, 'The first time, the browser warns that the connection isn’t private, because this PC made its own certificate. Choose to go on.'),
      links.length > 1 ? h('div', { class: 'wrap gap8' }, h('span', { class: 'sm muted' }, 'Doesn’t open? Try another address:'),
        links.map((l, i) => h('button', { type: 'button', class: 'act', 'aria-pressed': String(i === at), onclick: () => { ui.inviteAt = i; emit(); } }, host(l.url)))) : null,
      h('div', { class: 'wrap gap8' }, copyButton(link.url, 'guestlink'), h('button', { type: 'button', class: 'act', onclick: () => closeInvite() }, 'Close the code')),
      h('p', { class: 'sm muted', role: 'timer' }, (ui.invite.choose ? 'They choose where they play. ' : '') + (ui.invite.keyboard ? 'With keyboard and mouse on ' + (ui.invite.every_pc ? 'every PC they play on. ' : 'this PC. ') : '') + 'Works for everyone who scans it, for ' + mmss(g.open_s) + ' more. Who plays already stays.')));
}

function playing(st, g, may) {
  return h('ul', { class: 'guestlist', 'aria-label': 'Phones that play' }, g.playing.map((x) => {
    const saved = store.saved['guest:' + x.id];
    const d = st.devices.find((y) => y.address === x.device);
    const where = d ? 'plays on ' + (playsElsewhere(st, d) || 'this PC') : null;
    return h('li', null,
      h('span', null, d ? h('a', { class: 'strong', href: '#/devices/' + d.address }, x.name) : h('span', { class: 'strong' }, x.name), h('span', { class: 'sm muted' }, ' ' + [x.agent, x.player ? 'player ' + x.player : null, where, x.choose ? 'may choose where it plays' : null, x.keyboard ? 'keyboard and mouse on ' + (x.every_pc ? 'every PC' : 'this PC') : null, x.silent ? 'not answering' : null].filter(Boolean).join(' · '))),
      saved?.state === 'error' ? errorLine('Couldn’t send it away', saved.msg, 'Try again.') : null,
      may ? h('button', { type: 'button', class: 'act', disabled: saved?.state === 'saving', 'aria-label': 'Send ' + x.name + ' away', onclick: () => sendGuestAway(x.id) }, 'Send away') : null);
  }));
}
