// Network → Access: the window over the network and who is signed in to it (docs/lan-window.md), who may connect
// (docs/network-access.md), and signing in with accounts (docs/sign-in.md).
import { store, isAdmin } from '../api.js';
import { h, savedBadge } from '../dom.js';
import { whoMayConnect } from '../reach.js';
import { networkWindow, lanPanel } from './phones.js';
import { phonePanel } from './playphone.js';
import { sectionBody } from './settings.js';

export default function access({ chip }) {
  const st = store.state, set = store.settings;
  return h('main', { class: 'main' },
    h('header', { class: 'panel head' }, h('h1', { class: 'h1' }, 'Access'), chip(),
      h('span', { class: 'muted' }, 'Who gets in: this window on other devices, the networks a server takes connections from, and accounts.')),
    isAdmin() ? networkWindow(set) : null, lanPanel(st),
    // A client has no Pair page.
    st.service?.role === 'client' ? h('div', { id: 'sec-phone' }, phonePanel(st)) : null,
    isAdmin() ? whoMayConnect(st, set) : null,
    isAdmin() && set?.access ? h('section', { id: 'sec-accounts', class: 'panel setpage', 'aria-labelledby': 'acc-h' },
      h('div', { class: 'between' }, h('h2', { id: 'acc-h', class: 'h2' }, 'Sign in with accounts'), savedBadge(store, 'settings')),
      h('div', { class: 'setlist' }, sectionBody('access', set))) : null);
}
