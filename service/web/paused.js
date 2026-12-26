// The strip every page has while this PC is paused in its cluster (docs/clustering.md, "Pausing a server").
import { store, pauseServer, isLimited, LAN } from './api.js';
import { h, triIcon } from './dom.js';

export function pausedStrip() {
  const cl = store.state?.computers?.cluster;
  const me = cl?.in_cluster ? (cl.members || []).find((m) => m.this) : null;
  if (!me || !me.paused) return null;
  const busy = store.saved['computer:' + me.id]?.state === 'saving';
  return h('div', { class: 'notice warn ask', role: 'status', 'data-key': 'paused' },
    h('span', { class: 'askbody' }, triIcon(16), h('span', null, h('b', null, 'This PC is paused. '),
      'It shares no settings, devices or nodes with the other servers. Changes made here are shared when you resume it.')),
    h('button', { type: 'button', class: 'pri', disabled: LAN || isLimited() || busy, title: LAN ? 'Only on this PC' : isLimited() ? 'Ask an administrator of this PC' : null, onclick: () => pauseServer(me.id, false) }, busy ? 'Resuming…' : 'Resume'));
}
