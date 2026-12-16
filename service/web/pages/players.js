import { store, patchDevice, patchSettings, emit } from '../api.js';
import { h, group, savedBadge, devLabel, nodeName, visibleDevices, isPad, mark } from '../dom.js';

export default function players({ chip }) {
  const st = store.state;
  const set = store.settings;
  const slots = st.players?.slots || 4;
  const assigned = st.players?.assigned || {};
  const devs = visibleDevices(st);
  // An away pinned slot: the device's name, else its address tail.
  const awayName = (n) => st.players?.names?.[n] || 'Device …' + assigned[n].slice(-5);
  const byAddr = (a) => (a ? st.devices.find((d) => d.address === a) : null);
  let sel = store.ui.slot;
  if (sel > slots) sel = store.ui.slot = 1;
  const occupant = byAddr(assigned[sel]);
  const usedElsewhere = new Set(Object.entries(assigned).filter(([k, v]) => v && Number(k) !== sel).map(([, v]) => v));

  const put = async (d) => {
    const before = occupant;
    await patchDevice(d.address, { player: String(sel) });
    if (before && before.address !== d.address) await patchDevice(before.address, { player: 'auto' });
  };
  const pool = devs.filter((d) => isPad(d) && !usedElsewhere.has(d.address));

  const slotEls = Array.from({ length: slots }, (_, i) => i + 1).map((n) => {
    const d = byAddr(assigned[n]);
    const chosen = n === sel;
    return h('button', {
      type: 'button', class: 'slot' + (chosen ? ' chosen' : ''), 'aria-pressed': chosen,
      'aria-label': 'Player ' + n + (d ? ': ' + devLabel(d) : assigned[n] ? ': kept for ' + (st.players?.names?.[n] || 'device ' + assigned[n]) + ', away' : ': free'), onclick: () => { store.ui.slot = n; emit(); },
    },
      h('span', { class: 'bignum' }, n),
      d ? [h('span', { class: 'bigdisc' + (d.connected ? ' on' : ' off'), 'aria-hidden': 'true' }),
        h('span', { class: 'strong center' }, devLabel(d)),
        h('span', { class: 'sm muted' }, (d.settings.player === 'auto' ? 'auto' : 'pinned') + ' · ' + (d.connected ? 'connected' : 'asleep'))]
        : assigned[n]
          // Pinned to a device not seen since the service started: kept for it.
          ? [h('span', { class: 'bigdisc off', 'aria-hidden': 'true' }), h('span', { class: 'strong center' }, awayName(n)), h('span', { class: 'sm muted' }, 'pinned · away')]
          : [h('span', { class: 'bigdisc free', 'aria-hidden': 'true' }), h('span', { class: 'muted' }, 'Free'), h('span', { class: 'sm muted' }, 'next device to connect')]);
  });

  const top = h('section', { class: 'panel c-tl pl-top', 'aria-labelledby': 'p-h' },
    h('div', { class: 'phead wrap' }, h('h1', { id: 'p-h', class: 'h1' }, 'Players'), chip(), h('span', { class: 'muted' }, 'Choose a slot, then the device that should be that player.'),
      h('span', { class: 'push' }, savedBadge(store, Object.keys(store.saved).filter((k) => k.startsWith('device:')).sort((a, b) => store.saved[b].at - store.saved[a].at)[0] || 'none'))),
    h('div', { class: 'slots', style: { '--cols': slots } }, slotEls),
    h('div', { class: 'baseline', 'aria-hidden': 'true' }),
    h('div', { class: 'putbox' },
      h('p', { class: 'lbl' }, 'Put a device in slot ' + sel),
      h('div', { class: 'wrap gap6' },
        pool.map((d) => h('button', { type: 'button', class: 'chipbtn', onclick: () => put(d), 'aria-pressed': occupant && occupant.address === d.address },
          mark(d.connected ? 'live' : 'asleep'), devLabel(d), h('span', { class: 'sm muted' }, d.connected ? nodeName(st, d.node) : 'asleep'))),
        h('button', { type: 'button', class: 'chipbtn dashedbtn', disabled: !occupant, onclick: () => occupant && patchDevice(occupant.address, { player: 'auto' }) }, 'Leave it free')),
      !pool.length ? h('p', { class: 'sm muted' }, 'No controllers to place.') : null));

  const dis = !set;
  const rules = h('section', { class: 'panel col2', 'aria-labelledby': 'r-h' },
    h('div', { class: 'between' }, h('h2', { id: 'r-h', class: 'h2' }, 'Rules'), savedBadge(store, 'players')),
    h('div', null, h('p', { class: 'lbl' }, 'Slots'), group({ label: 'Slots', disabled: dis, value: set?.players.slots, onPick: (v) => patchSettings({ players: { slots: v } }, 'players'), options: [[4, '4'], [8, '8']] })),
    h('div', null, h('p', { class: 'lbl' }, 'When a player disconnects'), group({ label: 'When a player disconnects', disabled: dis, value: set?.players.on_leave, onPick: (v) => patchSettings({ players: { on_leave: v } }, 'players'), options: [['keep', 'Keep the numbers'], ['close', 'Close the gap']] })),
    h('div', null, h('p', { class: 'lbl' }, "A pinned device's slot, while it's away"), group({ label: 'Pinned slot while away', disabled: dis, value: set?.players.pinned_away, onPick: (v) => patchSettings({ players: { pinned_away: v } }, 'players'), options: [['hold', 'Hold it'], ['lend', 'Lend it out']] })));

  const what = h('section', { class: 'panel c-br col2', 'aria-labelledby': 'w-h' },
    h('h2', { id: 'w-h', class: 'h2' }, 'What a number does'),
    h('div', { class: 'kv' },
      h('span', { class: 'muted' }, 'Switch, Wii U'), h('span', null, 'Player lights show the number.'),
      h('span', { class: 'muted' }, 'PlayStation'), h('span', null, 'Light bar colour per slot: blue, red, green, pink. Player dots too.'),
      h('span', { class: 'muted' }, 'Xbox 360 mode'), h('span', null, 'The ring light, and Roamba attaches the virtual pads in slot order so XInput numbers usually match. Windows has the last word, so this is best effort.'),
      h('span', { class: 'muted' }, 'Keyboards, mice'), h('span', null, 'No player number.')));

  return h('main', { class: 'main' }, top, h('div', { class: 'row grow' }, rules, what));
}
