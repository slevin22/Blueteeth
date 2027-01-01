// Who on the network may connect (docs/network-access.md; service: src/web/reach.rs), for pages/access.js, and
// whom this PC refused, which Network → Servers shows too: a node or server that can't connect is looked for there.
import { store, patchSettings, setPerServer, emit } from './api.js';
import { scoped, scopePicker, otherServer } from './scope.js';
import { h, group, field, badInput, inputNote, savedBadge, agoText } from './dom.js';

const reachOf = (set, field) => scoped('network/' + field, set?.network?.[field], (v) => patchSettings({ network: { [field]: v } }, 'network'));

// '192.168.1.20/24' as the service writes it, '192.168.1.0/24'; null if it isn't a subnet or an address.
function subnet(text) {
  const m = text.trim().match(/^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})(?:\/(\d{1,2}))?$/);
  if (!m || m.slice(1, 5).some((p) => p > 255) || (m[5] || 0) > 32) return null;
  const bits = m[5] === undefined ? 32 : Number(m[5]);
  const ip = m.slice(1, 5).reduce((n, p) => n * 256 + Number(p), 0);
  const size = 2 ** (32 - bits), base = Math.floor(ip / size) * size;
  return [24, 16, 8, 0].map((s) => Math.floor(base / 2 ** s) % 256).join('.') + '/' + bits;
}
const shown = (s) => s.replace(/\/32$/, '');

function subnetList({ set, name, id, label, note }) {
  const at = reachOf(set, name);
  const list = at.value || [];
  const ui = store.ui.subnets ||= {};
  const add = (text) => {
    if (!text.trim()) { badInput(ui, id, true); emit(); return; }
    const s = subnet(text);
    if (badInput(ui, id, !!s, 'Type a subnet such as 192.168.2.0/24, or one address.')) { emit(); return; }
    ui[id + 'n'] = (ui[id + 'n'] || 0) + 1; // a new, empty field
    if (list.includes(s)) emit(); else at.onPick([...list, s]);
  };
  return h('div', null, h('label', { class: 'lbl block', for: id + (ui[id + 'n'] || 0) }, label),
    list.length ? h('ul', { class: 'subnets' }, list.map((s) => h('li', null, h('span', { class: 'mono' }, shown(s)),
      h('button', { type: 'button', class: 'act', 'aria-label': 'Remove ' + shown(s), onclick: () => at.onPick(list.filter((x) => x !== s)) }, 'Remove')))) : null,
    field({ id: id + (ui[id + 'n'] || 0), value: '', label, mono: true, width: 220, placeholder: 'Add, such as 192.168.2.0/24', disabled: !set, onCommit: add }),
    inputNote(ui, id), at.tag, h('p', { class: 'note' }, note));
}

export function whoMayConnect(st, set) {
  const only = reachOf(set, 'only_local');
  const local = st.reach?.local || [];
  return h('section', { id: 'sec-who', class: 'panel stackg', 'aria-labelledby': 'who-h' },
    h('div', { class: 'between' }, h('h2', { id: 'who-h', class: 'h2' }, 'Who may connect'), savedBadge(store, 'network')),
    h('p', { class: 'sm muted nomar' }, 'Which parts of your network reach a server: browsers, phones that play, nodes on Wi-Fi and other servers. Anyone else is refused before they can sign in.'),
    scopePicker('network'),
    h('div', null, h('p', { class: 'lbl' }, 'Let in'), group({ label: 'Let in', disabled: !set, value: only.value, onPick: only.onPick, options: [[true, 'The PC’s own subnets'], [false, 'Any private network']] }), only.tag,
      h('p', { class: 'note' }, (otherServer() ? '' : local.length ? 'This PC is on ' + local.join(', ') + '. ' : 'This PC is on no network now. ') + 'The servers of a cluster are let in too, also from another subnet. Any private network also takes other subnets at home or work, and VPNs such as Tailscale, never the internet.')),
    h('div', { class: 'cols' },
      subnetList({ set, name: 'allow_subnets', id: 'allow', label: 'Also let in', note: 'For example a separate Wi-Fi for your nodes, or a VPN.' }),
      subnetList({ set, name: 'block_subnets', id: 'block', label: 'Never let in', note: 'Comes before everything above, also before the cluster’s servers. A node or browser that’s connected now stays until it connects again.' })),
    refused(st));
}

// The connections this PC refused, each with a way to let it in. Nothing when there are none.
export function refused(st) {
  const list = st.reach?.refused || [];
  if (!list.length) return null;
  const allow = (s) => {
    const mine = store.settings?.network?.allow_subnets || [];
    if (mine.includes(s)) return;
    const cluster = st.computers?.cluster;
    // This PC refused it, so this PC's own list takes it.
    if (cluster?.in_cluster) setPerServer('this', 'network/allow_subnets', [...mine, s]); else patchSettings({ network: { allow_subnets: [...mine, s] } }, 'network');
  };
  return h('div', { class: 'refused', role: 'group', 'aria-labelledby': 'refused-h' }, h('h3', { id: 'refused-h', class: 'h3' }, 'Refused by this PC'),
    h('ul', { class: 'subnets wide' }, list.map((r) => h('li', null,
      h('span', null, h('span', { class: 'mono strong' }, r.ip), h('span', { class: 'sm muted' }, ' · ' + (r.window ? 'a browser' : 'a node or server') + ' · ' + (r.times > 1 ? r.times + ' times, last ' : '') + agoText(r.ago_s) + (r.blocked ? ' · in “Never let in”' : ''))),
      r.blocked ? null : h('button', { type: 'button', class: 'act', onclick: () => allow(r.subnet) }, 'Let in ' + shown(r.subnet))))));
}
