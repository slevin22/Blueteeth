// Nodes → Choosing a node (docs/room-choosing.md): which node a device connects through, and when it moves.
import { store } from '../api.js';
import { h, savedBadge, notice } from '../dom.js';
import { linkTo } from '../links.js';
import { sectionBody } from './settings.js';

export default function choosing({ chip }) {
  const set = store.settings;
  return h('main', { class: 'main' }, h('section', { class: 'panel c-tl setpage', 'aria-labelledby': 'ch-h' },
    h('a', { class: 'link self', href: '#/nodes' }, '← All nodes'),
    h('div', { class: 'phead wrap nomar' }, h('h1', { id: 'ch-h', class: 'h1' }, 'Choosing a node'), chip(), h('span', { class: 'push' }, savedBadge(store, 'settings'))),
    h('p', { class: 'nomar' }, 'Which node a device connects through, and when it moves to another. A device’s own page can set one node for it. ',
      linkTo('#/coverage', 'Coverage', 'Choosing a node'), ' shows what each node hears where, and ', linkTo('#/signal', 'Signal', 'Choosing a node'), ' what it hears now.'),
    set ? h('div', { class: 'setlist' }, sectionBody('rooms', set)) : notice('The service didn’t send its settings. Try reloading this page.')));
}
