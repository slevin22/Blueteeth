// Play → Controls: what buttons do. Button profiles change what a game gets (buttons.js), quick switches move devices,
// and one-place keys act on one PC or TV wherever the device plays (quick.js). A device's own page shows all of its own.
import { store, isLimited } from '../api.js';
import { h } from '../dom.js';
import { linkTo } from '../links.js';
import { profilesPart } from './buttons.js';
import { switchesPart, keysPart } from './quick.js';

export default function controls({ chip }) {
  const st = store.state;
  return h('main', { class: 'main stackmain' },
    h('header', { class: 'panel head' }, h('h1', { class: 'h1' }, 'Controls'), chip(),
      h('span', { class: 'muted' }, 'What buttons do. To see everything for one controller or keyboard, open it in ', linkTo('#/devices', 'Devices', 'Controls'), '.')),
    isLimited() ? null : profilesPart(st), switchesPart(st), keysPart(st));
}
