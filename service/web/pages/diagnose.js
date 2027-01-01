// Diagnose → What happened (docs/rooms.md, Pages): what's wrong now with advice, and one timeline of connections, weak
// links, moves and stutters, told from the service's log.
import { store, emit, isAdmin } from '../api.js';
import { h, triIcon, checkIcon, mark, group, hhmmss, dbm, devLabel, batteryOf, halves, sideOf, weakest, nodeName, nodeLabel, nodeOf, realNodes, visibleDevices, weakLevel, seatWait } from '../dom.js';
import { offlineText, recentStutter, stutterParagraphs, typicalMs } from '../wifi.js';
import { bluetoothInfo } from './nodes.js';
import { runList } from './automations.js';

const SPANS = [[10, '10 min'], [60, '1 hour'], [0, 'Everything']];

// ---------- what's wrong now ----------
// For a device picked that isn't connected: what to check, in order.
function checks(st, d) {
  const last = d.room?.node ? realNodes(st).find((n) => n.serial === d.room.node) : null;
  const b = batteryOf(d);
  return [
    'Press a button on it to wake it.',
    b ? 'Check its battery: it was at ' + b.percent + ' %' + (b.old ? ', ' + b.old : '') + '.' : 'Charge it for a while: its battery may be empty.',
    last ? 'It last used ' + nodeLabel(last) + ', which is ' + (!last.plugged_in ? 'offline.' : st.features?.node_bluetooth && bluetoothInfo(last).off ? 'connected, but has Bluetooth off.' : 'connected.')
      : 'Check that a node near it is connected, with Bluetooth on.',
    'Still nothing? Pair it again on the Pair page.',
  ];
}
// -> [{ title, advice, link: [href, text], devices: [addresses], node }], the likeliest cause of trouble first.
function findings(st, weakDbm) {
  const out = [];
  const add = (title, advice, href, text, about = {}) => out.push({ title, advice, link: [href, text], ...about });
  const nodes = realNodes(st);
  if (st.service?.role !== 'client' && !nodes.some((n) => n.plugged_in)) add('No node is connected', nodes.length ? 'No controller can connect until one is. Plug one in by USB, or check its power and Wi-Fi.' : 'No controller can connect without one. Plug a node in by USB: the Firmware page sets up a new board.', '#/nodes', 'Nodes');
  if (st.service?.usbip === false) add('The USB/IP driver isn’t installed', 'Without it, no controller reaches this PC.', '#/', 'Setup steps');
  for (const m of st.computers?.cluster?.members || []) {
    if (m.paused || m.unfit) add(m.name + ' is paused', m.unfit ? 'Its version doesn’t fit this PC’s. Update the older one.' : 'It plays and sends no devices until it’s resumed.', '#/network', 'Network');
  }
  for (const n of nodes) {
    const name = nodeLabel(n);
    const to = '#/nodes/' + encodeURIComponent(n.serial);
    if (!n.plugged_in) { add(name + ' is offline', offlineText(n).replace(/^Offline: /, 'Likely reason: ') + '. Devices connect through your other nodes meanwhile.', to, 'Open ' + name, { node: n.serial }); continue; }
    if (st.features?.node_bluetooth && bluetoothInfo(n).off) add(name + ' has Bluetooth off', 'Nothing connects through it until it’s on again.', to, 'Turn it on', { node: n.serial });
    if (recentStutter(n, 600)) { const [what, why] = stutterParagraphs(n); add('Input stuttered through ' + name, what + ' ' + why, to, 'Open ' + name, { node: n.serial }); }
    else if (n.latency_warning) add(name + ' is slow', 'Inputs take about ' + Math.round(typicalMs(n)) + ' ms to arrive. ' + (n.link === 'wifi' ? 'Its Wi-Fi is weak or busy: move it nearer the router, or plug it into a PC by USB.' : 'Try another USB port.'), to, 'Open ' + name, { node: n.serial });
    if (n.link === 'wifi' && n.wifi?.rssi != null && n.wifi.rssi <= -75) add(name + '’s Wi-Fi is weak (' + dbm(n.wifi.rssi) + ')', 'Input through it can lag or stutter. Move the node or the access point nearer.', to, 'Open ' + name, { node: n.serial });
  }
  for (const d of visibleDevices(st)) {
    if (!d.connected) continue;
    const to = '#/devices/' + d.address;
    if (seatWait(d)) add(devLabel(d) + ' waits for a place', 'It plays on ' + d.plays_on_name + ' once a player there leaves. Or choose another place for it on Home, or let more play there under Play → Consoles.', '#/', 'Home', { device: d.address });
    if (d.waiting) add(devLabel(d) + ' plays nowhere', 'It waits for ' + (d.plays_on_name || 'its PC') + ', which is offline. Choose another PC for it on Home.', '#/', 'Home', { device: d.address });
    const pair = halves(st, d), low = weakest(st, d);
    const flat = pair.filter((x) => x.connected && x.battery != null).sort((a, b) => a.battery - b.battery)[0];
    if (low && low.rssi <= weakDbm) add(devLabel(d) + ' has a weak signal (' + (pair.length > 1 ? sideOf(low) + ', ' : '') + dbm(low.rssi) + ')', 'Inputs can go missing and it may drop. Bring it nearer to ' + (nodeName(st, nodeOf(low)) || 'its node') + ', take that node out from behind the TV or PC, or add a node.', to, 'Open ' + devLabel(d), { device: d.address });
    if (flat && flat.battery <= 10) add(devLabel(d) + '’s battery is at ' + Math.round(flat.battery) + ' %' + (pair.length > 1 ? ' (' + sideOf(flat) + ')' : ''), 'A low battery weakens its signal, and it soon switches off.', to, 'Open ' + devLabel(d), { device: d.address });
  }
  return out;
}

// ---------- the timeline ----------
// What a log line tells a person: the mark, and advice where there is some. null: not about devices.
function told(l) {
  const t = l.text;
  if (/input stuttered/i.test(t)) {
    return { kind: 'weak', advice: /cause: .*scan/i.test(t) ? 'The PC was looking for Wi-Fi networks. A network cable avoids it, or Network → Wi-Fi → “Hold off Wi-Fi scans while playing”.' : 'A busy or weak Wi-Fi link is the usual cause. Try the node on USB.' };
  }
  if (/no word from the server/i.test(t)) return { kind: 'weak', advice: 'The console’s node heard nothing from its server for a moment, so it let go of all buttons. Its Wi-Fi is the usual cause, or a very busy server.' };
  if (/let go|weak|handed off|refus/i.test(t)) return { kind: 'weak', advice: /handed off|let go|weak/i.test(t) ? 'Its signal was weak there, so another node could take it.' : null };
  if (/disconnect|unplugged|lost|dropped|timed out|offline/i.test(t)) return { kind: 'asleep', advice: null };
  if (l.level === 'error' || l.level === 'warn') return { kind: 'weak', advice: null };
  if (/connected|^rooms:|\bplays? on\b|moved to|ready/i.test(t)) return { kind: 'live', advice: null };
  return null;
}

export default function diagnose({ chip }) {
  const st = store.state;
  const found = findings(st, weakLevel(store.settings));
  const ui = store.ui;
  const span = ui.diagSpan ?? 60;
  const devs = visibleDevices(st);
  const about = devs.find((d) => d.address === ui.diagDev) || null;
  const mate = about?.pair_with ? st.devices.find((x) => x.address === about.pair_with) : null;
  const names = about ? [devLabel(about), about.name, about.address, mate?.name, mate?.address, nodeName(st, nodeOf(about))].filter(Boolean).map((x) => x.toLowerCase()) : null;
  const since = span ? Date.now() - span * 60000 : 0;
  const lines = store.log.filter((l) => new Date(l.time).getTime() >= since)
    .map((l) => ({ l, say: told(l) })).filter((x) => x.say)
    .filter(({ l }) => !names || names.some((n) => (l.source + ' ' + l.text).toLowerCase().includes(n))).slice(-100).reverse();
  // What isn't about one device or node (the driver, a paused server, no node at all) shows whatever is picked.
  const its = about && (nodeOf(about) || about.room?.node);
  const shownFinds = about ? found.filter((f) => (!f.device && !f.node) || f.device === about.address || (f.node && f.node === its)) : found;
  if (about && !about.connected) shownFinds.push({ title: devLabel(about) + ' isn’t connected', steps: checks(st, about), link: ['#/devices/' + about.address, 'Open ' + devLabel(about)] });

  const pick = h('label', { class: 'inl push' }, h('span', { class: 'sm muted' }, 'About'),
    h('select', { class: 'fld', 'data-view': '', 'aria-label': 'About which device', onchange: (e) => { ui.diagDev = e.target.value || null; emit(); } },
      h('option', { value: '', selected: !about }, 'Everything'), devs.map((d) => h('option', { value: d.address, selected: d === about }, devLabel(d)))));

  const runs = about ? [] : (st.automation_runs || []).filter((r) => new Date(r.at).getTime() >= since);
  return h('main', { class: 'main' },
    h('section', { class: 'panel c-tl', 'aria-labelledby': 'dg-h' },
      h('div', { class: 'phead wrap' }, h('h1', { id: 'dg-h', class: 'h1' }, 'What happened'), chip(), pick),
      shownFinds.length ? h('ul', { class: 'finds', 'aria-label': 'Needs a look now' }, shownFinds.map((f) => h('li', { class: 'find', 'data-key': f.title.replace(/\(.*?\)/, '') }, triIcon(14),
        h('div', null, h('p', { class: 'strong nomar' }, f.title), f.steps ? h('ol', { class: 'sm muted nomar' }, f.steps.map((t) => h('li', null, t))) : h('p', { class: 'sm muted nomar' }, f.advice)),
        h('a', { class: 'link nomar', href: f.link[0] }, f.link[1]))))
        : h('p', { class: 'inl nomar' }, checkIcon(), about ? 'Nothing wrong with ' + devLabel(about) + ' right now.' : 'Nothing wrong right now.')),
    // Told from the log, which is an admin's.
    !isAdmin() ? h('p', { class: 'sm muted' }, 'An admin also sees a timeline of what happened here.') : h('section', { class: 'panel c-br grow2', 'aria-labelledby': 'tl-h' },
      h('div', { class: 'phead wrap' }, h('h2', { id: 'tl-h', class: 'h2' }, 'Timeline'), group({ label: 'How far back', view: true, value: span, options: SPANS, onPick: (v) => { ui.diagSpan = v; emit(); } })),
      lines.length ? h('ol', { class: 'tl' }, lines.map(({ l, say }) => h('li', { 'data-key': 'l' + l.seq },
        h('span', { class: 'mono sm muted' }, hhmmss(l.time)), mark(say.kind),
        h('div', null, h('p', { class: 'nomar wrapany' }, l.text), say.advice ? h('p', { class: 'sm muted nomar' }, say.advice) : null))))
        : h('p', { class: 'sm muted' }, 'Nothing about ' + (about ? devLabel(about) : 'devices or nodes') + ' in this time.')),
    runs.length ? h('section', { class: 'panel', 'aria-labelledby': 'ar-h' }, h('h2', { id: 'ar-h', class: 'h2' }, 'Automations'), runList(runs)) : null);
}
