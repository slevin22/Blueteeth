// "Ask me" for unknown devices (Settings, Pairing; protocol/tunnel.md §17).
// While a node waits to hear whether a device that isn't paired may pair,
// every page shows it with Allow and Refuse. Allow pairs it through that node
// and opens the Pair page, which shows the pairing (and any passkey);
// Refuse, or no answer within the node's 20 s, turns it away.
import { store, emit, pairDevice, pairInput } from './api.js';
import { h, nodeName } from './dom.js';

const KIND = { gamepad: 'controller', keyboard: 'keyboard', mouse: 'mouse', audio: 'audio device', other: 'device' };

async function answer(ask, allow) {
  store.ui.askBusy = ask.id;
  store.ui.askError = null;
  emit();
  const ok = allow ? await pairDevice(ask.address, null) : await pairInput('refuse', ask.id);
  store.ui.askBusy = null;
  if (!ok) store.ui.askError = store.ui.pairError;
  else if (allow) location.hash = '#/pair';
  emit();
}

// The banner for the oldest device waiting, or null.
export function askBanner() {
  const st = store.state;
  const asks = (st && st.pairing && st.pairing.asks) || [];
  if (!asks.length) return null;
  const a = asks[0];
  const what = KIND[a.kind] || 'device';
  const name = a.name ? a.name + ' (' + what + ')' : 'A ' + what + ', ' + a.address;
  const near = a.nodes.map((n) => nodeName(st, n)).join(', ');
  const busy = store.ui.askBusy === a.id;
  return h('div', { class: 'notice info', role: 'alert', 'data-key': 'ask-' + a.id },
    h('span', null,
      h('b', null, 'A device wants to connect: '), name, ', near ', near, '. It isn’t paired.',
      h('span', { class: 'muted' }, ' ' + a.seconds_left + ' s left' + (asks.length > 1 ? ' · ' + (asks.length - 1) + ' more waiting' : '')),
      store.ui.askError ? h('span', { class: 'sm' }, ' ' + store.ui.askError) : null),
    h('span', { class: 'act wrap gap8' },
      h('button', { type: 'button', class: 'pri', disabled: busy, 'aria-label': 'Allow ' + name + ' to pair', onclick: () => answer(a, true) }, 'Allow'),
      h('button', { type: 'button', class: 'act', disabled: busy, 'aria-label': 'Refuse ' + name, onclick: () => answer(a, false) }, 'Refuse')));
}
