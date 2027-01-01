// Network → Who may connect (docs/network-access.md): the subnets a server lets in, and whom this one refused.
import { store } from '../api.js';
import { h } from '../dom.js';
import { whoMayConnect } from '../reach.js';

export default function reach({ chip }) {
  return h('main', { class: 'main' },
    h('header', { class: 'panel head' }, h('h1', { class: 'h1' }, 'Who may connect'), chip(),
      h('span', { class: 'muted' }, 'Which parts of your network reach a server: browsers, phones that play, nodes on Wi-Fi and other servers.')),
    whoMayConnect(store.state, store.settings));
}
