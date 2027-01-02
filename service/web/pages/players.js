import { store, patchDevice, patchSettings, emit, isAdmin, ONLY_ADMIN } from '../api.js';
import { h, group, choose, note, savedBadge, devLabel, nodeName, nodeOf, visibleDevices, isPlayer, liveSlots, playPcs, playersAt, notice, consoles } from '../dom.js';
import { deviceIcon } from '../icons.js';
import { linkTo, opens, joined } from '../links.js';
import { swatches } from '../looks.js';

// The service's player slots (service/devices/src/players.rs): pinned devices own their slot, Automatic ones take the
// lowest free one when they connect. Choosing a device for a slot pins it there.
export default function players({ chip }) {
  // Each PC counts its own players: which one this page shows.
  const pcs = playPcs(store.state);
  const pc = pcs.find((m) => m.id === store.ui.playersPc) || pcs[0] || null;
  const st = playersAt(store.state, pc?.id);
  const set = store.settings;
  const slots = st.players?.slots || 4;
  const assigned = st.players?.assigned || {};
  const unnumbered = st.players?.unnumbered || [];
  const devs = visibleDevices(st);
  const byAddr = (a) => (a ? st.devices.find((d) => d.address === a) : null);
  // A device's name: its label if the service knows it, else the name the slot gives.
  const nameOf = (p) => { const d = byAddr(p.address); return d ? devLabel(d) : p.name || 'Device …' + p.address.slice(-5); };
  const pinnedName = (n) => { const d = byAddr(assigned[n]); return d ? devLabel(d) : st.players?.names?.[n] || 'Device …' + assigned[n].slice(-5); };
  const colours = set?.controllers?.player_colours || {};
  // Pinning moves the number: the service makes the device that had it Automatic.
  const several = pcs.length > 1;
  // A device's own number on this PC counts before its number everywhere, also when only one PC is left.
  const pcId = pc?.id || st.computers?.this?.id;
  const give = (address, value) => patchDevice(address, several || byAddr(address)?.settings?.player_on?.[pcId] ? { player_on: { [pcId]: value } } : { player: value });

  const player = (p, i) => {
    const n = i + 1, pinned = assigned[n] || null;
    const pool = devs.filter((d) => isPlayer(d) && !Object.entries(assigned).some(([k, v]) => v === d.address && Number(k) !== n));
    const auto = p && !p.pinned && !p.held ? nameOf(p) : null;
    const now = !p ? pinned ? 'Free: lent out while ' + pinnedName(n) + ' is asleep' : 'Free: the next controller to connect takes the lowest free number'
      : p.held ? 'Held for it while it’s asleep' : p.connected ? p.lent_by ? 'Playing, on ' + pinnedName(n) + '’s number while that is asleep' : p.given ? 'Playing. The PC gave it this number' : 'Playing' : 'Asleep a moment';
    const d = p && byAddr(p.address);
    const open = store.ui.playerColour === n;
    return h('li', { class: 'player', id: 'sec-' + n, 'data-key': 'player-' + n },
      h('span', { class: 'disc' + (!p ? ' free' : p.connected ? ' on' : ' off'), 'aria-hidden': 'true' }, n),
      h('span', { class: 'playerpic', 'aria-hidden': 'true' }, p ? deviceIcon(d || { name: p.name || '' }, 28) : null),
      h('div', { class: 'playeris' }, h('label', { for: 'pl-' + n, class: 'lbl block' }, 'Player ' + n + ' is'),
        joined(choose({ id: 'pl-' + n, label: 'Player ' + n + ' is', value: pinned || '', disabled: !pool.length && !pinned,
          options: [['', 'Automatic' + (auto ? ' (' + auto + ')' : '')], ...pool.map((x) => [x.address, devLabel(x) + (x.connected ? ', on ' + nodeName(st, nodeOf(x)) : ', asleep')]),
            ...(pinned && !pool.some((x) => x.address === pinned) ? [[pinned, pinnedName(n)]] : [])],
          onPick: (v) => { if (v) give(v, String(n)); else if (pinned) give(pinned, 'auto'); } }), d || pinned ? opens('#/devices/' + (d ? d.address : pinned), d ? devLabel(d) : pinnedName(n), 'Players') : null),
        h('p', { class: 'note' }, now + '.')),
      !set || !isAdmin() ? null : h('div', { class: 'playercol' }, h('p', { class: 'lbl' }, 'Colour of player ' + n),
        open ? swatches({ label: 'Colour of player ' + n, color: colours[n] || '', none: true, noneName: 'Automatic: the controller’s colour, or the usual one', onPick: (c) => { store.ui.playerColour = null; patchSettings({ controllers: { player_colours: { [n]: c || null } } }, 'player_colours'); } })
          : h('button', { type: 'button', class: 'act', 'aria-expanded': 'false', onclick: () => { store.ui.playerColour = n; emit(); } }, colours[n] ? h('span', { class: 'pcolour', style: { background: colours[n] } }) : null, colours[n] ? 'Change' : 'Automatic')));
  };
  const top = h('section', { class: 'panel c-tl', 'aria-labelledby': 'p-h' },
    h('div', { class: 'phead wrap' }, h('h1', { id: 'p-h', class: 'h1' }, 'Players'), chip(),
      h('span', { class: 'muted' }, 'Who is player 1, 2, 3 and so on' + (several ? ', on each PC.' : '.')),
      h('span', { class: 'push' }, savedBadge(store, Object.keys(store.saved).filter((k) => (k.startsWith('device:') || k === 'player_colours') && store.saved[k]).sort((x, y) => store.saved[y].at - store.saved[x].at)[0] || 'none'))),
    h('div', { class: 'between wrap gap12' }, h('h2', { class: 'h2' }, 'Who plays'),
      several ? h('label', { class: 'inl' }, h('span', { class: 'sm muted' }, 'On'), choose({ label: 'Players on which PC', view: true, value: pc.id, options: pcs.map((m) => [m.id, m.name + (m.this ? ' (this PC)' : m.state === 'connected' ? '' : ' (offline)')]), onPick: (v) => { store.ui.playersPc = v; emit(); } })) : null),
    unnumbered.length ? notice('More players than numbers: ' + unnumbered.map((p) => p.name).join(', ') + (unnumbered.length === 1 ? ' has' : ' have') + ' none until one is free' + (slots < 8 ? ', or choose 8 under Rules.' : '.'), 'warn') : null,
    h('ol', { class: 'players1' }, liveSlots(st).map(player)),
    set && isAdmin() ? note('A colour is on the light of a DualSense or DualShock 4, and for players 1 to 4 on the grips as a Switch draws them' + (several ? ', on every PC' : '') + '. Automatic: the controller’s own colour if it has one, else the usual one.') : null,
    set && isAdmin() && consoles(st).length ? note('A Switch reads colours only as its controllers are plugged in: on a change, the console’s node restarts and play there stops for some seconds. On Automatic it gets a controller’s colour only if that is pinned here, and a console preset’s own grip colours come first.') : null);

  const dis = !set || !isAdmin();
  const rules = h('section', { class: 'panel col2 stackg', id: 'sec-rules', 'aria-labelledby': 'r-h' },
    h('div', { class: 'between' }, h('h2', { id: 'r-h', class: 'h2' }, 'Rules'), savedBadge(store, 'players')),
    isAdmin() ? null : h('p', { class: 'note nomar' }, ONLY_ADMIN + '.'),
    h('div', null, h('p', { class: 'lbl' }, 'Player numbers'), group({ label: 'Player numbers', disabled: dis, value: set?.players.slots, onPick: (v) => patchSettings({ players: { slots: v } }, 'players'), options: [[4, '4'], [8, '8']] })),
    h('div', null, h('p', { class: 'lbl' }, 'When a player disconnects'), group({ label: 'When a player disconnects', disabled: dis, value: set?.players.on_leave, onPick: (v) => patchSettings({ players: { on_leave: v } }, 'players'), options: [['keep', 'Keep the numbers'], ['close', 'Close the gap']] }),
      h('p', { class: 'note' }, set?.players.on_leave === 'close' ? 'Automatic players above the gap move down. Pinned players never move.' : 'Everyone keeps their number; the next to connect fills the gap.')),
    h('div', null, h('p', { class: 'lbl' }, 'A pinned device’s number, while it’s asleep'), group({ label: 'A pinned device’s number, while it’s asleep', disabled: dis, value: set?.players.pinned_away, onPick: (v) => patchSettings({ players: { pinned_away: v } }, 'players'), options: [['hold', 'Hold it'], ['lend', 'Lend it out']] }),
      h('p', { class: 'note' }, set?.players.pinned_away === 'lend' ? 'An Automatic player may use it. When the pinned device wakes, that player moves to the lowest free number.' : 'Nobody else gets it, so the number is waiting when the device wakes.')));

  // Where a device plays that has no place of its own (docs/clustering.md).
  const comp = set?.computers, cluster = store.state.computers, others = (cluster?.cluster?.members || []).filter((m) => !m.this);
  const where = !others.length ? null : h('section', { class: 'panel stackg', id: 'sec-where', 'aria-labelledby': 'wh-h' },
    h('div', { class: 'between' }, h('h2', { id: 'wh-h', class: 'h2' }, 'Where devices play'), savedBadge(store, 'computers')),
    h('div', null, h('label', { for: 'cdef', class: 'lbl block' }, 'Devices play on by default'),
      // One that plays no devices is no choice, but shows while it's the one chosen.
      choose({ id: 'cdef', label: 'Devices play on by default', value: comp?.default, disabled: dis, onPick: (v) => patchSettings({ computers: { default: v } }, 'computers'),
        options: [['this', 'This PC (' + cluster.this.name + ')'], ...others.filter((x) => x.plays_devices !== false || comp?.default === x.id).map((x) => [x.id, x.name + (x.plays_devices === false ? ' (plays no devices)' : '')]),
          ...(comp?.default && comp.default !== 'this' && !others.some((x) => x.id === comp.default) ? [[comp.default, 'A PC that was removed']] : [])] }),
      note('For devices without a place of their own, which each has on its page. Changes apply at once.')),
    h('div', null, h('p', { class: 'lbl' }, 'When a server is offline'),
      group({ label: 'When a server is offline', disabled: dis, value: comp?.when_away, onPick: (v) => patchSettings({ computers: { when_away: v } }, 'computers'), options: [['fallback', 'Play here'], ['wait', 'Wait for it']] }),
      note('Offline: its link has been down longer than “Keep a dropped controller for”, under ', linkTo('#/choosing', 'Choosing a node', 'Players'), '. Play here: its devices play on this PC until it’s back. Wait: they stay connected but play nowhere.')));

  const what = h('details', { class: 'techbox', 'data-key': 'what-number' }, h('summary', null, 'What a number does'),
    h('div', { class: 'kv' },
      h('span', { class: 'muted' }, 'Switch'), h('span', null, 'Pro Controller, Joy-Con (each half, also when used together) and Switch 2 controllers: the player lights show the number. 1-4 light the first lights; 5-8 use the Switch’s own patterns.'),
      h('span', { class: 'muted' }, 'PlayStation'), h('span', null, 'DualSense: the player dots and the light bar. DualShock 4: the light bar. The usual colours: 1 blue, 2 red, 3 green, 4 pink, 5 yellow, 6 cyan, 7 purple, 8 white. On a console the light has the colour the console draws that controller in.'),
      h('span', { class: 'muted' }, 'When it’s set'), h('span', null, 'When a controller connects and whenever its number changes. A game that sets the lights afterwards wins.'),
      h('span', { class: 'muted' }, 'Xbox 360 mode'), h('span', null, 'Xbox, Wii U Pro, Steam and other controllers, and anything set to Xbox 360: Blueteeth attaches the virtual controllers in slot order when several start together, so the player numbers games see usually match. The PC has the last word, so this is best effort. Switch and Wii U player lights follow the number the PC gives; PlayStation lights show the number here.'),
      h('span', { class: 'muted' }, 'Keyboards, mice'), h('span', null, 'No player number.')));

  return h('main', { class: 'main' }, top, h('div', { class: 'row' }, h('div', { class: 'col col2' }, rules), h('div', { class: 'col col2' }, where, h('section', { class: 'panel c-br', 'aria-label': 'What a number does' }, what))));
}
