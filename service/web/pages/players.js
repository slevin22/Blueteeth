import { store, patchDevice, patchSettings, emit, isAdmin, ONLY_ADMIN } from '../api.js';
import { h, group, choose, savedBadge, devLabel, nodeName, nodeOf, visibleDevices, isPlayer, liveSlots, playPcs, playersAt, notice, consoles } from '../dom.js';
import { deviceIcon } from '../icons.js';
import { swatches } from '../looks.js';
import playPhone from './playphone.js';

// The service's player slots (service/devices/src/players.rs): pinned devices own their slot, Auto ones
// take the lowest free one when they connect. Choosing a slot then a device pins it there.
export default function players({ chip }) {
  // Each PC counts its own players: which one this page shows.
  const pcs = playPcs(store.state);
  const pc = pcs.find((m) => m.id === store.ui.playersPc) || pcs[0] || null;
  const st = playersAt(store.state, pc?.id);
  const set = store.settings;
  const slots = st.players?.slots || 4;
  const assigned = st.players?.assigned || {};
  const live = liveSlots(st);
  const unnumbered = st.players?.unnumbered || [];
  const devs = visibleDevices(st);
  const byAddr = (a) => (a ? st.devices.find((d) => d.address === a) : null);
  // A device's name: its label if the service knows it, else the name the slot gives.
  const nameOf = (p) => { const d = byAddr(p.address); return d ? devLabel(d) : p.name || 'Device …' + p.address.slice(-5); };
  const pinnedName = (n) => { const d = byAddr(assigned[n]); return d ? devLabel(d) : st.players?.names?.[n] || 'Device …' + assigned[n].slice(-5); };
  // A player's device: in its colour while it's connected, else greyed out.
  const pic = (address, name, on) => h('span', { class: 'bigicon' + (on ? ' on' : ' off'), 'aria-hidden': 'true' }, deviceIcon(byAddr(address) || { name: name || '' }, 40));
  const colours = set?.controllers?.player_colours || {};
  let sel = store.ui.slot;
  if (!(sel >= 1 && sel <= slots)) sel = store.ui.slot = 1;
  const here = live[sel - 1];
  const pinnedHere = assigned[sel] || null;
  const inSlot = (d, p) => !!p && (p.addresses || [p.address]).some((a) => a === d.address || a === d.pair_with);
  const usedElsewhere = new Set(Object.entries(assigned).filter(([k, v]) => v && Number(k) !== sel).map(([, v]) => v));

  // Pinning moves the number: the service makes the device that had it Auto.
  const several = pcs.length > 1;
  // A device's own number on this PC counts before its number everywhere, also when only one PC is left.
  const pcId = pc?.id || st.computers?.this?.id;
  const give = (address, value) => patchDevice(address, several || byAddr(address)?.settings?.player_on?.[pcId] ? { player_on: { [pcId]: value } } : { player: value });
  const pool = devs.filter((d) => isPlayer(d) && !usedElsewhere.has(d.address));

  const slotEls = live.map((p, i) => {
    const n = i + 1;
    const chosen = n === sel;
    let body, aria;
    if (p && p.held) {
      // Pinned to a device that's asleep: the slot is held for it.
      aria = 'held for ' + nameOf(p) + ' (asleep)';
      body = [pic(p.address, p.name, false), h('span', { class: 'strong center' }, nameOf(p)), h('span', { class: 'sm muted' }, 'held (asleep)')];
    } else if (p) {
      const how = (p.pinned ? 'pinned' : p.lent_by ? 'auto, borrowing' : p.given ? 'auto, set by the PC' : 'auto') + ' · ' + (p.connected ? 'playing' : 'asleep a moment');
      aria = nameOf(p) + ', ' + how + (p.lent_by ? ', lent by ' + pinnedName(n) : '');
      body = [pic(p.address, p.name, p.connected),
        h('span', { class: 'strong center' }, nameOf(p)),
        h('span', { class: 'sm muted' }, how)];
    } else {
      aria = 'free' + (assigned[n] ? ', lent out while ' + pinnedName(n) + ' is asleep' : '');
      body = [assigned[n] ? pic(assigned[n], pinnedName(n), false) : h('span', { class: 'bigdisc free', 'aria-hidden': 'true' }), h('span', { class: 'muted' }, 'Free'),
        h('span', { class: 'sm muted' }, assigned[n] ? 'lent out while ' + pinnedName(n) + ' is asleep' : 'next device to connect')];
    }
    return h('button', {
      type: 'button', class: 'slot' + (chosen ? ' chosen' : ''), 'aria-pressed': chosen, 'data-view': '',
      'aria-label': 'Player ' + n + ': ' + aria, onclick: () => { store.ui.slot = n; emit(); },
    }, h('span', { class: 'bignum' }, n, colours[n] ? h('span', { class: 'pcolour', title: 'Its own colour', style: { background: colours[n] } }) : null), body);
  });

  const hereAuto = here && !here.pinned && !here.held;
  const top = h('section', { class: 'panel c-tl pl-top', 'aria-labelledby': 'p-h' },
    h('div', { class: 'phead wrap' }, h('h1', { id: 'p-h', class: 'h1' }, 'Players'), chip(),
      several ? h('label', { class: 'inl' }, h('span', { class: 'sm muted' }, 'On'), choose({ label: 'Players on which PC', view: true, value: pc.id, options: pcs.map((m) => [m.id, m.name + (m.this ? ' (this PC)' : m.state === 'connected' ? '' : ' (offline)')]), onPick: (v) => { store.ui.playersPc = v; store.ui.slot = 1; emit(); } })) : null,
      h('span', { class: 'muted' }, several ? 'Each PC has its own players.' : 'Choose a slot, then the device that should be that player.'),
      h('span', { class: 'push' }, savedBadge(store, Object.keys(store.saved).filter((k) => k.startsWith('device:') && store.saved[k]).sort((a, b) => store.saved[b].at - store.saved[a].at)[0] || 'none'))),
    h('div', { class: 'slots', style: { '--cols': slots } }, slotEls),
    h('div', { class: 'baseline', 'aria-hidden': 'true' }),
    unnumbered.length ? notice('More players than slots: ' + unnumbered.map((p) => p.name).join(', ') + (unnumbered.length === 1 ? ' has' : ' have') + ' no number until a slot frees up' + (slots < 8 ? ', or choose 8 slots under Rules.' : '.'), 'warn') : null,
    h('div', { class: 'putbox' },
      h('label', { for: 'pl-pin', class: 'lbl block' }, 'Player ' + sel + (several ? ' on ' + pc.name : '') + ' is'),
      choose({ id: 'pl-pin', label: 'The device pinned to slot ' + sel, value: pinnedHere || '', disabled: !pool.length && !pinnedHere,
        options: [['', 'Auto'], ['Pin a device', pool.map((d) => [d.address, devLabel(d) + (d.connected ? ', on ' + nodeName(st, nodeOf(d)) : ', asleep')])],
          ...(pinnedHere && !pool.some((d) => d.address === pinnedHere) ? [[pinnedHere, pinnedName(sel)]] : [])],
        onPick: (v) => { if (v) give(v, String(sel)); else if (pinnedHere) give(pinnedHere, 'auto'); } }),
      hereAuto ? h('p', { class: 'sm muted' }, nameOf(here) + ' is here on Auto' + (here.lent_by ? ', borrowing ' + pinnedName(sel) + '’s slot while it’s asleep' : '') + '. Pin another device to move it to the next free slot, or pin it to keep it here.')
        : pinnedHere ? null : h('p', { class: 'sm muted' }, 'Auto: the next controller to connect takes the lowest free number.'),
      set && isAdmin() ? h('div', { class: 'pcolours' }, h('p', { class: 'lbl inl' }, 'Colour of player ' + sel, savedBadge(store, 'player_colours')),
        swatches({ label: 'Colour of player ' + sel, color: colours[sel] || '', none: true, noneName: 'Auto: the controller’s colour, or the usual one', onPick: (c) => patchSettings({ controllers: { player_colours: { [sel]: c || null } } }, 'player_colours') }),
        h('p', { class: 'note' }, (colours[sel] ? '' : 'Auto: the controller’s own colour if it has one, else the usual one. ') + 'It’s on the light of a DualSense or DualShock 4' + (sel <= 4 ? ', and on the grips of controller ' + sel + ' as a Switch draws it' : '') + (several ? ', on every PC' : '') + '.'),
        sel <= 4 && consoles(st).length ? h('p', { class: 'note' }, 'A Switch reads colours only as its controllers are plugged in: on a change, the console’s node restarts and play there stops for some seconds. On Auto it gets a controller’s colour only if that is pinned here, and a console preset’s own grip colours come first.') : null) : null));

  const dis = !set || !isAdmin();
  const rules = h('section', { class: 'panel col2', 'aria-labelledby': 'r-h' },
    h('div', { class: 'between' }, h('h2', { id: 'r-h', class: 'h2' }, 'Rules'), savedBadge(store, 'players')),
    isAdmin() ? null : h('p', { class: 'note nomar' }, ONLY_ADMIN + '.'),
    h('div', null, h('p', { class: 'lbl' }, 'Slots'), group({ label: 'Slots', disabled: dis, value: set?.players.slots, onPick: (v) => patchSettings({ players: { slots: v } }, 'players'), options: [[4, '4'], [8, '8']] })),
    h('div', null, h('p', { class: 'lbl' }, 'When a player disconnects'), group({ label: 'When a player disconnects', disabled: dis, value: set?.players.on_leave, onPick: (v) => patchSettings({ players: { on_leave: v } }, 'players'), options: [['keep', 'Keep the numbers'], ['close', 'Close the gap']] }),
      h('p', { class: 'note' }, set?.players.on_leave === 'close' ? 'Auto players above the gap move down. Pinned players never move.' : 'Everyone keeps their number; the next to connect fills the gap.')),
    h('div', null, h('p', { class: 'lbl' }, 'A pinned device’s slot, while it’s asleep'), group({ label: 'A pinned device’s slot, while it’s asleep', disabled: dis, value: set?.players.pinned_away, onPick: (v) => patchSettings({ players: { pinned_away: v } }, 'players'), options: [['hold', 'Hold it'], ['lend', 'Lend it out']] }),
      h('p', { class: 'note' }, set?.players.pinned_away === 'lend' ? 'An Auto player may use it. When the pinned device wakes, that player moves to the lowest free slot.' : 'Nobody else gets it, so the number is waiting when the device wakes.')));

  const what = h('section', { class: 'panel c-br col2', 'aria-labelledby': 'w-h' },
    h('h2', { id: 'w-h', class: 'h2' }, 'What a number does'),
    h('div', { class: 'kv' },
      h('span', { class: 'muted' }, 'Switch'), h('span', null, 'Pro Controller, Joy-Con (each half, also when used together) and Switch 2 controllers: the player lights show the number. 1-4 light the first lights; 5-8 use the Switch’s own patterns.'),
      h('span', { class: 'muted' }, 'PlayStation'), h('span', null, 'DualSense: the player dots and the light bar. DualShock 4: the light bar. The usual colours: 1 blue, 2 red, 3 green, 4 pink, 5 yellow, 6 cyan, 7 purple, 8 white. On a console the light has the colour the console draws that controller in.'),
      h('span', { class: 'muted' }, 'When it’s set'), h('span', null, 'When a controller connects and whenever its number changes. A game that sets the lights afterwards wins.'),
      h('span', { class: 'muted' }, 'Xbox 360 mode'), h('span', null, 'Xbox, Wii U Pro, Steam and other controllers, and anything set to Xbox 360: Blueteeth attaches the virtual controllers in slot order when several start together, so the player numbers games see usually match. The PC has the last word, so this is best effort. Switch and Wii U player lights follow the number the PC gives; PlayStation lights show the number here.'),
      h('span', { class: 'muted' }, 'Keyboards, mice'), h('span', null, 'No player number.')));

  return h('main', { class: 'main' }, top, playPhone(store.state), h('div', { class: 'row grow' }, rules, what));
}
