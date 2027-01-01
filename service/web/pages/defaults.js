// Devices → Defaults for every device: what a device does unless its own page says otherwise.
import { store } from '../api.js';
import { h, savedBadge, notice } from '../dom.js';
import { linkTo } from '../links.js';
import { sectionBody } from './settings.js';

export default function defaults({ chip }) {
  const set = store.settings;
  return h('main', { class: 'main' }, h('section', { class: 'panel c-tl setpage', 'aria-labelledby': 'df-h' },
    h('a', { class: 'link self', href: '#/devices' }, '← All devices'),
    h('div', { class: 'phead wrap nomar' }, h('h1', { id: 'df-h', class: 'h1' }, 'Defaults for every device'), chip(), h('span', { class: 'push' }, savedBadge(store, 'settings'))),
    h('p', { class: 'nomar' }, 'Each device can have its own on its page, under What games get and Fine adjustments.'),
    set ? h('div', { class: 'setlist' }, sectionBody('controllers', set)) : notice('The service didn’t send its settings. Try reloading this page.'),
    h('p', { class: 'note' }, 'Where devices play unless they say otherwise is under ', linkTo('#/players/rules', 'Players', 'Defaults for every device'), '.')));
}
