// Network → Servers: the cluster (docs/clustering.md).
import { store, patchSettings, emit, addComputer, removeComputer, openJoinCode, cancelJoinCode, pauseServer, setServerPlays, bringBack, leaveCluster, lostServer, newKeys, setServerAddress, setServerName, isAdmin, LAN, ONLY_HERE } from '../api.js';
import { scopePicker, scoped } from '../scope.js';
import { refused } from '../reach.js';
import { h, mark, group, badInput, inputNote, numberField, savedBadge, notice, num, mmss, confirmBox, errorLine, realNodes, clockNotice } from '../dom.js';

// A server's ⋯ menu closes when something else is clicked or tabbed to.
const closeMenu = (e) => { if (store.ui.serverMenu && !e.target.closest?.('.srvmenu')) { store.ui.serverMenu = null; emit(); } };
document.addEventListener('click', closeMenu);
document.addEventListener('focusin', closeMenu);
const moreId = (x) => 'srvmore-' + x.id;
function menuKeys(e, x) {
  if (e.key === 'Escape') {
    e.preventDefault();
    store.ui.serverMenu = null;
    document.getElementById(moreId(x))?.focus();
    emit();
    return;
  }
  if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(e.key)) return;
  e.preventDefault();
  const items = Array.from(e.currentTarget.querySelectorAll('[role="menuitem"]:not(:disabled)'));
  if (!items.length) return;
  const n = items.length, i = items.indexOf(document.activeElement);
  items[e.key === 'Home' ? 0 : e.key === 'End' ? n - 1 : e.key === 'ArrowDown' ? (i + 1) % n : (i <= 0 ? n : i) - 1].focus();
}

export default function network({ chip }) {
  const st = store.state;
  const head = h('header', { class: 'panel head' }, h('h1', { class: 'h1' }, 'Servers'), chip(),
    h('span', { class: 'muted' }, 'The PCs that share your nodes and controllers.'));
  return h('main', { class: 'main' }, head, st.features?.computers && st.computers ? computers(st, store.settings) : null,
    isAdmin() ? netSettings(st, store.settings) : null);
}

// How a server listens for nodes and the other servers. Per server where the cluster has a value for each (scope.js).
function netSettings(st, set) {
  const n = set?.network;
  const dis = !n;
  const S = (key) => scoped('network/' + key, n?.[key], (v) => patchSettings({ network: { [key]: v } }, 'network'));
  const wifiNodes = S('wifi_nodes'), discovery = S('discovery'), port = S('port'), quietWifi = S('quiet_wifi');
  const shutOut = refused(st);
  return h('section', { class: 'panel', 'aria-labelledby': 'net-h' },
    h('div', { class: 'between' }, h('h2', { id: 'net-h', class: 'h2' }, 'Network settings'), savedBadge(store, 'network')),
    h('p', { class: 'sm' }, 'How a server listens for nodes and for the other servers.'),
    scopePicker('network'),
    h('div', { class: 'cols gapabove' },
      h('div', { class: 'colc stackg' },
        h('div', null, h('p', { class: 'lbl' }, 'Allow nodes over Wi-Fi'), group({ label: 'Allow nodes over Wi-Fi', disabled: dis, value: wifiNodes.value, onPick: wifiNodes.onPick, options: [[false, 'Off'], [true, 'On']] }), wifiNodes.tag, h('p', { class: 'note' }, 'Off by default. When off, no node can connect over the network. This PC still listens on the network while it is in a cluster, a join code is showing, or \u201cOpen this window from other PCs, phones and tablets\u201d is on.')),
        h('div', null, h('label', { for: 'port', class: 'lbl block' }, 'Port nodes and servers connect to'), numberField(store.ui.portErr, 'port', 1024, 65535, port.onPick, { id: 'port', value: port.value, label: 'Port nodes and servers connect to', width: 110, disabled: dis, redraw: emit }), port.tag)),
      h('div', { class: 'colc stackg' },
        h('div', null, h('p', { class: 'lbl' }, 'Find nodes by'), group({ label: 'Find nodes by', disabled: dis, value: discovery.value, onPick: discovery.onPick, options: [['mdns', 'Automatically'], ['manual', 'Fixed addresses']] }), discovery.tag, h('p', { class: 'note' }, 'Automatically: this PC sends a signed beacon on the network, so nodes on firmware 0.11.11 or later find it again if its address changes. A node only follows it while it can’t reach this PC. Fixed addresses: nodes keep the address they were given by USB.')),
        st.features?.quiet_wifi ? h('div', null, h('p', { class: 'lbl' }, 'Hold off Wi-Fi scans while playing'), group({ label: 'Hold off Wi-Fi scans while playing', disabled: dis, value: quietWifi.value, onPick: quietWifi.onPick, options: [[false, 'Off'], [true, 'On']] }), quietWifi.tag,
          h('p', { class: 'note' }, 'For a PC on Wi-Fi. Every few minutes it looks for a better access point, and input stutters for about ten seconds. On: it leaves that out while a controller, mouse or keyboard is used over the network, and goes back to normal after. It stays connected, but won’t change access points by itself meanwhile. Opening this PC’s list of Wi-Fi networks still scans.'),
          quietNote(st.wifi_quiet)) : null)),
    shutOut, h('p', { class: 'note' }, 'Which subnets may connect is set under ', h('a', { href: '#/reach' }, 'Who may connect'), '.'));
}

// What holding off this PC's Wi-Fi scans is doing now (service: wifi_quiet.rs); nothing while it's off.
function quietNote(q) {
  const text = { waiting: 'This PC: ready. Nobody is playing over the network now.', holding: 'This PC: scans are held off now.', no_wifi: 'This PC isn’t on Wi-Fi, so there’s nothing to hold off.' }[q?.state];
  if (q?.state === 'failed') return notice('This PC couldn’t hold off its Wi-Fi scans: ' + (q.error || 'no reason given') + '.', 'warn');
  return text ? h('p', { class: 'note', role: 'status' }, text) : null;
}

// ---------- servers in a cluster (docs/clustering.md) ----------
const STATE = {
  this: ['nodeok', 'This PC'],
  connected: ['nodeok', 'Connected'],
  connecting: ['weak', 'Connecting…'],
  not_linked: ['weak', 'Linking…'],
  away: ['nodeoff', 'Offline: its devices follow “When a server is offline”'],
  refused: ['nodeoff', 'Refused: it no longer has this PC’s key'],
};
// Paused by somebody, or because its version doesn't fit this one's (it resumes by itself once updated).
function serverState(x) {
  const [m, text] = STATE[x.state] || STATE.connecting;
  if (x.paused) return ['weak', 'Paused' + (x.this || x.state === 'connected' ? '' : ' · ' + text.split(':')[0].toLowerCase())];
  if (x.unfit) return ['weak', 'Paused: its version doesn’t fit this PC’s. Update the older one'];
  return [m, text];
}
// What a pause means, while there is one.
function pausedNote(members, cl) {
  // This PC's own pause is said by the strip on every page (paused.js).
  const paused = members.filter((x) => x.paused);
  if (!cl.in_cluster || !paused.length || paused.some((x) => x.this)) return null;
  const who = paused.map((x) => x.name).join(', ') + (paused.length === 1 ? ' is' : ' are');
  return notice(who + ' paused: no settings or pairings are shared, no devices go to or from ' + (paused.length === 1 ? 'it' : 'them') + ', and nodes on Wi-Fi use the other servers. You can still see it and manage its nodes here. Resume it in its ⋯ menu.', 'info');
}


function computers(st, set) {
  const c = st.computers;
  const cl = c.cluster || { members: [], slots: [], in_cluster: false, removed: false };
  const ui = store.ui;
  const comp = set?.computers;
  const members = cl.members || [];
  const others = members.filter((x) => !x.this);
  const join = c.join || {};
  const busy = (x) => store.saved['computer:' + x.id]?.state === 'saving';
  const err = (x) => {
    const said = store.saved['computer:' + x.id];
    if (said?.state === 'error') return errorLine('That didn’t work', said.msg, 'Check that the server is connected, then try again.');
    return said?.what === 'new-keys' && Date.now() - said.at < 8000 ? h('span', { class: 'sm muted', role: 'status' }, 'New keys made.') : null;
  };
  const ask = (x, kind) => { ui.confirmComputer = { id: x.id, kind }; emit(); };
  const asking = (x) => ui.confirmComputer && ui.confirmComputer.id === x.id ? ui.confirmComputer.kind : null;
  const CONFIRM = {
    keys: (x) => ['Make new keys for ' + (x.this ? 'this PC' : x.name) + '?', 'The nodes are given its new key and key slot as they report, and the old slot is disabled. A node that is off gets the new key when it next connects.', 'Make new keys', () => newKeys(x.id)],
    remove: (x) => ['Remove ' + x.name + '?', 'Its key slot is disabled on every node, every server drops its link to it, and the devices that play there follow the default again.', 'Remove', () => removeComputer(x.id)],
    lost: (x) => [x.name + ' is lost or compromised?', 'It is removed and its key slot disabled on every node, then every server makes new keys. A node it holds right now keeps it until that link drops: restart the node, or plug it into a server by USB. It still has its copy of your pairings and the shared Bluetooth address, which can’t be taken back: if it was stolen, pair your controllers again.', 'Remove and make new keys', () => lostServer(x.id)],
    leave: () => ['Leave the cluster?', 'This PC’s key slot is disabled on every node and its links to the other servers end. It goes on alone, with new keys and the settings it has now.', 'Leave', () => leaveCluster()],
  };
  // "Change address…": how this PC reaches that server. Empty is automatic: where it was last reached, then its name
  // by DNS, then <name>.local (mDNS).
  const addressRow = (x) => {
    if (ui.editAddress?.id !== x.id) return null;
    const save = async (text) => { if (await setServerAddress(x.id, text)) { ui.editAddress = null; emit(); } };
    return h('tr', null, h('td', { colspan: 6 }, h('form', { class: 'confirm addrform', 'aria-label': 'Address of ' + x.name, onsubmit: (e) => { e.preventDefault(); save(ui.editAddress.text); } },
      h('label', { class: 'grow' }, h('b', null, 'How this PC reaches ' + x.name + ' '),
        h('span', { class: 'sm muted' }, 'An IP address or host name, with :port or not. Leave it empty for automatic: where it was last reached, then its name by DNS, then ' + (x.host_name || x.name) + '.local.'),
        h('input', { type: 'text', class: 'mono', value: ui.editAddress.text, placeholder: 'Automatic', spellcheck: 'false', autocomplete: 'off', 'aria-label': 'Address', oninput: (e) => { ui.editAddress.text = e.target.value; } })),
      h('button', { type: 'submit', class: 'act', disabled: busy(x) }, 'Save'),
      h('button', { type: 'button', class: 'act', onclick: () => { ui.editAddress = null; emit(); } }, 'Cancel'))));
  };
  // "Rename…": the name shown for a server, here and on every server. Its host name stays what the other servers find
  // it by. Empty goes back to the host name.
  const nameRow = (x) => {
    if (ui.editName?.id !== x.id) return null;
    const host = x.host_name || x.name;
    const save = async (text) => { if (await setServerName(x.id, text)) { ui.editName = null; emit(); } };
    return h('tr', null, h('td', { colspan: 6 }, h('form', { class: 'confirm addrform', 'aria-label': 'Name of ' + x.name, onsubmit: (e) => { e.preventDefault(); save(ui.editName.text); } },
      h('label', { class: 'grow' }, h('b', null, 'Name for ' + (x.this ? 'this PC' : host) + ' '),
        h('span', { class: 'sm muted' }, 'Shown on every server, up to 64 characters. The other servers still find it by its host name, ' + host + '. Leave it empty to show the host name.'),
        h('input', { type: 'text', class: 'fld', value: ui.editName.text, placeholder: host, maxlength: 64, spellcheck: 'false', autocomplete: 'off', 'aria-label': 'Name', oninput: (e) => { ui.editName.text = e.target.value; } })),
      h('button', { type: 'submit', class: 'act', disabled: busy(x) }, 'Save'),
      h('button', { type: 'button', class: 'act', onclick: () => { ui.editName = null; emit(); } }, 'Cancel'))));
  };
  const question = (kind, x) => {
    const [title, why, yes, go] = CONFIRM[kind](x);
    return confirmBox({ id: 'srv-' + kind + '-' + x.id, title, why, yes, onYes: () => { ui.confirmComputer = null; go(); }, onNo: () => { ui.confirmComputer = null; emit(); } });
  };
  const confirmRow = (x) => {
    const kind = asking(x);
    // What was just asked for comes before a question that waits.
    const form = kind ? null : addressRow(x) || nameRow(x);
    if (form) return form;
    if (!kind && x.moved_away && !LAN) {
      return h('tr', null, h('td', { colspan: 6 }, h('div', { class: 'confirm', role: 'group', 'aria-label': 'Bring devices back to ' + x.name },
        h('span', null, h('b', null, 'Play these on ' + x.name + ' again? '), x.moved_away.join(', ') + ' played there before it was set to play no devices.'),
        h('button', { type: 'button', class: 'act', disabled: busy(x), onclick: () => bringBack(x.id, true) }, 'Bring them back'),
        h('button', { type: 'button', class: 'act', disabled: busy(x), onclick: () => bringBack(x.id, false) }, 'Leave them'))));
    }
    return kind ? h('tr', null, h('td', { colspan: 6 }, question(kind, x))) : null;
  };
  const actions = (x) => {
    if (asking(x)) return null;
    const off = LAN || busy(x);
    const title = LAN ? ONLY_HERE : null;
    // One "⋯" menu per row (owner, 2026-12-17): New keys, then Remove and Lost or compromised (Leave the cluster on
    // this PC). Choosing one closes it; the confirming ones ask in the row below, as before.
    const open = ui.serverMenu === x.id;
    const pick = (fn) => () => { ui.serverMenu = null; fn(); };
    const cantKeys = !x.this && x.state !== 'connected';
    const client = st.service?.role === 'client';
    const item = (label, fn, opts = {}) => h('button', { type: 'button', role: 'menuitem', class: 'srvitem' + (opts.danger ? ' danger' : ''), disabled: off || opts.disabled, title: title || opts.title || null, onclick: pick(fn) }, label,
      // Why it's greyed out, in words: a phone shows no title.
      LAN || (opts.disabled && opts.why) ? h('span', { class: 'sm muted block' }, LAN ? ONLY_HERE : opts.why) : null);
    const given = x.host_name && x.name !== x.host_name ? x.name : '';
    const items = [
      cl.in_cluster ? item(x.paused ? 'Resume' : 'Pause', () => pauseServer(x.id, !x.paused), { title: x.paused ? 'Takes part again; what changed meanwhile is shared' : 'For an update: no shared settings, devices or nodes until you resume it' }) : null,
      !cl.in_cluster || x.plays_devices === undefined ? null
        : x.plays_devices
          ? item('Play no devices', () => setServerPlays(x.id, false), { title: 'For a server nobody sits at: devices never play on it, and quick switches skip it. Its nodes keep working' })
          : item('Play devices', () => setServerPlays(x.id, true), { title: 'Devices can play on it again' }),
      client ? null : item('Rename…', () => { ui.editName = { id: x.id, text: given }; ui.editAddress = null; emit(); }),
      item('New keys…', () => ask(x, 'keys'), { disabled: cantKeys, why: 'It has to be connected', title: cantKeys ? 'It has to be connected' : 'A new signing key and key slot; the nodes are given them as they report' }),
      x.this
        ? (cl.in_cluster ? item('Leave the cluster…', () => ask(x, 'leave'), { danger: true }) : null)
        : [item('Change address…', () => { ui.editAddress = { id: x.id, text: x.host || '' }; ui.editName = null; emit(); }),
          item('Remove…', () => ask(x, 'remove'), { danger: true }), item('Lost or compromised…', () => ask(x, 'lost'), { danger: true })],
    ];
    return h('span', { class: 'srvacts' }, err(x),
      h('span', { class: 'srvmenu' },
        h('button', { type: 'button', id: moreId(x), class: 'act srvmore', 'aria-haspopup': 'menu', 'aria-expanded': open ? 'true' : 'false', 'aria-label': 'Actions for ' + (x.this ? 'this PC' : x.name), title: 'Actions', onclick: () => {
          ui.serverMenu = open ? null : x.id;
          emit();
          // Once it's drawn, the arrow keys start at its first choice.
          if (!open) requestAnimationFrame(() => { const m = document.querySelector('.srvpop'); (m?.querySelector('button:not(:disabled)') || m)?.focus(); });
        } }, '⋯'),
        open ? h('span', { class: 'srvpop', role: 'menu', tabindex: '-1', 'aria-label': 'Actions for ' + (x.this ? 'this PC' : x.name), onkeydown: (e) => menuKeys(e, x) }, items) : null));
  };

  const list = h('div', { class: 'tablewrap srvwrap' }, h('table', { class: 'tbl srvtbl' },
    h('thead', null, h('tr', null, ['Server', 'Address', 'State', 'Round trip', 'Key slot', ''].map((t) => h('th', { scope: 'col' }, t)))),
    h('tbody', null, members.map((x) => {
      const [m, text] = serverState(x);
      const good = (x.this || x.state === 'connected') && !x.paused && !x.unfit;
      return [h('tr', null,
        h('td', null, h('span', { class: 'inl srvname' }, mark(m), h('span', { class: 'strong' }, x.name), x.role === 'client' ? h('span', { class: 'pill quiet' }, 'Client') : null, x.paused || x.unfit ? h('span', { class: 'pill btbadge' }, 'Paused') : null, x.plays_devices === false ? h('span', { class: 'pill btbadge' }, 'Plays no devices') : null), x.version ? h('span', { class: 'block sm muted' }, 'Version ' + x.version) : null,
          x.host_name && x.host_name !== x.name ? h('span', { class: 'sm muted block' }, 'Host name ' + x.host_name) : null),
        h('td', { class: 'mono', 'data-l': 'Address' }, x.this ? (join.address || '—') : x.host ? h('span', { title: x.address ? 'Reached at ' + x.address : null }, x.host) : (x.address || '—')),
        h('td', { class: good ? 'muted' : 'bad' }, text),
        h('td', { class: 'mono', 'data-l': 'Round trip' }, !x.this && x.state === 'connected' ? num(x.round_trip_ms, 'ms') : '—'),
        h('td', { class: 'mono', 'data-l': 'Key slot' }, x.slot == null ? '—' : String(x.slot)),
        h('td', null, actions(x))),
      confirmRow(x)];
    }))));

  const slots = h('div', { class: 'keyslots', role: 'list', 'aria-label': 'Key slots' }, (cl.slots || []).map((s) => h('div', {
    class: 'slotcell ' + s.state, role: 'listitem',
    title: s.fingerprint ? 'Signing key ' + s.fingerprint : null,
  }, h('span', { class: 'mono strong' }, String(s.slot)),
    h('span', { class: 'sm' }, s.slot === cl.shared_slot ? 'Every server' : s.state === 'in_use' ? (s.servers.join(', ') || 'In use') : s.state === 'disabled' ? 'Disabled' : 'Empty'))));

  // "Add a server": a code shown here, typed on the new PC. Shown once and held only in this page's memory.
  const code = ui.joinCode && join.open_s ? ui.joinCode : null;
  if (ui.joinCode && !join.open_s) ui.joinCode = null; // used or expired
  const port = join.port && join.port !== 47130 ? ':' + join.port : '';
  const addBox = h('div', { class: 'raisedbox' },
    h('h3', { class: 'h3' }, 'Add a server'),
    join.locked_s ? notice('Too many wrong codes were typed: joining is locked for ' + Math.ceil(join.locked_s / 60) + ' more minute' + (join.locked_s > 60 ? 's' : '') + '.', 'warn')
      : code ? h('ol', { class: 'joinsteps' },
        h('li', null, 'Here: done. This code works once.'),
        h('li', null, 'On the new PC: install Blueteeth, open it, go to Network → Servers → Join a cluster, and type:',
          h('div', { class: 'wrap gap12 endalign' },
            h('div', null, h('span', { class: 'lbl block' }, 'Join code'), h('span', { class: 'mono strong joincode big' }, code.code)),
            h('div', null, h('span', { class: 'lbl block' }, 'This PC'), h('span', { class: 'mono strong' }, (c.this.host_name || c.this.name) + port),
              code.address || join.address ? h('span', { class: 'sm muted block' }, 'or its address ' + (code.address || join.address) + port) : null)),
          h('p', { class: 'sm muted', role: 'timer' }, 'Expires in ' + mmss(join.open_s) + '.'),
          h('button', { type: 'button', class: 'act self', onclick: () => cancelJoinCode() }, 'Cancel code')))
        : h('ol', { class: 'joinsteps' },
          h('li', null, 'Here: show a code.', h('button', { type: 'button', class: 'pri self topgap', disabled: LAN, title: LAN ? ONLY_HERE : null, onclick: () => openJoinCode() }, 'Show a code')),
          h('li', { class: 'muted' }, 'On the new PC: Network → Servers → Join a cluster, and type the code and this PC’s name (' + (c.this.host_name || c.this.name) + ').')),
    ui.joinError ? h('p', { class: 'bad sm', role: 'alert' }, ui.joinError) : null);

  const added = ui.computer;
  // Joining replaces what is here: asked first when there is something to lose.
  const paired = st.devices.filter((d) => d.paired).length, nodes = realNodes(st).length;
  const joinErr = ui.joinErr || (ui.joinErr = {});
  const typed = () => [document.getElementById('jc'), document.getElementById('ja')];
  const join_ = () => {
    const [codeEl, address] = typed();
    ui.joinAsk = false;
    addComputer(codeEl.value.trim(), address.value.trim()).then((ok) => { if (ok) { codeEl.value = ''; address.value = ''; } });
  };
  const joinSubmit = (e) => {
    e.preventDefault();
    const [codeEl, address] = typed();
    const noCode = badInput(joinErr, 'jc', !!codeEl.value.trim(), 'Type the join code.');
    const noName = badInput(joinErr, 'ja', !!address.value.trim(), 'Type the server’s name or address.');
    if (noCode || noName) { emit(); return; }
    if (paired || nodes) { ui.joinAsk = true; emit(); } else { join_(); emit(); }
  };
  const joinBox = h('div', { class: 'raisedbox' },
    h('h3', { class: 'h3', 'data-focus': '', 'data-scroll': '' }, 'Join a cluster'),
    cl.in_cluster ? h('p', { class: 'sm muted' }, 'This PC is in a cluster. To join another, leave this one first.')
      : [h('ol', { class: 'joinsteps' },
        h('li', null, 'On a server already in the cluster (or the first Blueteeth PC): Network → Servers → Add a server → Show a code.'),
        h('li', null, 'Here: type that code and that server’s name, or its address if the name isn’t found.')),
      h('form', { class: 'wrap gap12 endalign', onsubmit: joinSubmit },
      h('div', null, h('label', { for: 'jc', class: 'lbl block' }, 'Join code'),
        h('input', { id: 'jc', class: 'fld mono', 'data-keep': '', autocomplete: 'off', spellcheck: 'false', placeholder: 'XXXX-XXXX-XXXX-XXXX-XXXX', maxlength: 32, style: { width: '260px', maxWidth: '100%' } }), inputNote(joinErr, 'jc')),
      h('div', null, h('label', { for: 'ja', class: 'lbl block' }, 'Its name or address'),
        h('input', { id: 'ja', class: 'fld mono', 'data-keep': '', autocomplete: 'off', spellcheck: 'false', placeholder: 'DESK-PC or 192.168.1.23', maxlength: 64, style: { width: '200px', maxWidth: '100%' } }), inputNote(joinErr, 'ja')),
      h('button', { type: 'submit', class: 'pri', disabled: LAN || ui.joinAsk || added?.state === 'adding' }, added?.state === 'adding' ? 'Joining…' : 'Join')),
      ui.joinAsk ? confirmBox({ id: 'join', title: 'Join and replace this PC’s settings and pairings?', yes: 'Join and replace',
        why: ['This PC has ' + paired + ' paired device' + (paired === 1 ? '' : 's') + ' and ' + nodes + ' node' + (nodes === 1 ? '' : 's') + '. It takes the cluster’s settings and pairings in place of its own. To keep a copy of its pairings, ',
          h('a', { class: 'link', href: '#/settings/pairing' }, 'export them first under Settings → Pairing'), '.'],
        onYes: () => { join_(); emit(); }, onNo: () => { ui.joinAsk = false; emit(); } }) : null,
      h('p', { class: 'note' }, 'This PC then takes the cluster’s settings and pairings in place of its own.')],
    added?.state === 'error' ? errorLine('Couldn’t join', added.msg, 'Check the code and the server’s name or address, then try again.') : null,
    added?.state === 'added' && Date.now() - added.at < 10000 ? h('p', { class: 'sm', role: 'status' }, 'Joined the cluster through ' + added.name + '.') : null);

  const pick = h('div', { class: 'wrap gap12' },
    h('div', { class: 'gapabove' }, h('label', { for: 'cdef', class: 'lbl block' }, 'Devices play on by default'),
      h('select', { id: 'cdef', class: 'fld', disabled: !comp, onchange: (e) => patchSettings({ computers: { default: e.target.value } }, 'computers') },
        h('option', { value: 'this', selected: comp?.default === 'this' }, 'This PC (' + c.this.name + ')'),
        // One that plays no devices is no choice, but shows while it's the one chosen.
        others.filter((x) => x.plays_devices !== false || comp?.default === x.id).map((x) => h('option', { value: x.id, selected: comp?.default === x.id }, x.name + (x.plays_devices === false ? ' (plays no devices)' : ''))),
        comp?.default && comp.default !== 'this' && !others.some((x) => x.id === comp.default) ? h('option', { value: comp.default, selected: true }, 'A PC that was removed') : null),
      h('p', { class: 'note' }, 'Unless a device picks its own on the Devices page. Changes apply at once.')),
    h('div', null, h('p', { class: 'lbl' }, 'When a server is offline'),
      group({ label: 'When a server is offline', disabled: !comp, value: comp?.when_away, onPick: (v) => patchSettings({ computers: { when_away: v } }, 'computers'),
        options: [['fallback', 'Play here'], ['wait', 'Wait for it']] }),
      h('p', { class: 'note' }, 'Offline: its link has been down longer than “Keep a dropped controller for”. Play here: its devices play on this PC until it’s back. Wait: they stay connected but play nowhere.')));

  return h('section', { class: 'panel c-br', 'aria-labelledby': 'pc-h' },
    h('div', { class: 'between wrap gap12' },
      h('h2', { id: 'pc-h', class: 'h2' }, 'Servers in the cluster'),
      savedBadge(store, 'computers')),
    cl.removed ? notice('Another server removed this PC from the cluster. Leave the cluster to go on alone, then join again if you want it back.', 'warn') : null,
    pausedNote(members, cl), clockNotice(st),
    !cl.removed ? null : asking({ id: 'removed' }) ? question('leave', { id: 'removed' })
      : h('button', { type: 'button', class: 'act danger self', disabled: LAN || busy({ id: c.this.id }), title: LAN ? ONLY_HERE : null, onclick: () => ask({ id: 'removed' }, 'leave') }, 'Leave the cluster…'),
    h('p', { class: 'sm' }, cl.in_cluster
      ? 'Every server in the cluster shares settings and pairings, and any of them can manage the nodes. Each has its own key slot on every node.'
      : 'Only this PC. To share the nodes with another PC: on the PC that already has your nodes and pairings, Add a server; on the other, Join a cluster. The PC that joins takes the cluster’s settings and pairings.'),
    list,
    LAN ? h('p', { class: 'note' }, ONLY_HERE + ': adding, joining, removing and new keys.') : null,
    h('div', { class: 'row wrap gap12' }, addBox, joinBox),
    others.length ? pick : null,
    h('details', { class: 'techbox topgap12', 'data-key': 'keyslots' }, h('summary', null, 'Key slots'),
      h('p', { class: 'note nomar' }, 'Each node trusts up to 8 key slots: one for each server, and one every server shares, so a node that has been online once can reach any of them. A disabled slot is refused by every node until it gets new keys.'),
      slots));
}
