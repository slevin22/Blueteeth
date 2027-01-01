// Network → Servers: the cluster (docs/clustering.md).
import { store, emit, addComputer, removeComputer, openJoinCode, cancelJoinCode, pauseServer, setServerPlays, bringBack, leaveCluster, lostServer, newKeys, setServerAddress, setServerName, placeServer, LAN, ONLY_HERE } from '../api.js';
import { openPopup, closePopup } from '../popup.js';
import { playsAt, roomById, devLabel, visibleDevices, nodeLabel, h, mark, badInput, inputNote, savedBadge, notice, num, mmss, confirmBox, errorLine, realNodes, clockNotice } from '../dom.js';
import { linkTo } from '../links.js';
import { listing } from '../listing.js';
import { roomPicker, editsRooms } from '../places.js';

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

// #/network/join opens its pop-up: the guide and the first steps on Home link there.
export default function network({ chip, route }) {
  const st = store.state;
  const one = route.arg && st.computers?.cluster?.members?.find((m) => m.id === route.arg);
  if (one) return h('main', { class: 'main' }, computers(st, one, chip));
  if (route.arg === 'join' && store.ui.popup?.id !== 'join' && !st.computers?.cluster?.in_cluster) openJoin();
  const head = h('header', { class: 'panel head' }, h('h1', { class: 'h1' }, 'Servers'), chip(),
    h('span', { class: 'muted' }, 'The PCs that share your nodes and controllers.'));
  return h('main', { class: 'main' }, head, st.features?.computers && st.computers ? computers(st) : null);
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

// ---------- adding a PC: two pop-ups, needed once per PC ----------
const openAdd = () => openPopup({ id: 'add-server', wide: true, title: () => 'Add a server', body: addServer });
const openJoin = () => openPopup({ id: 'join', wide: true, typing: true, title: () => 'Join a cluster', body: joinCluster, onClose: () => {
  const ui = store.ui;
  ui.joinAsk = null; ui.joinErr = {};
  if (ui.computer?.state === 'error') ui.computer = null;
  // In place of the address that opened it, so Back doesn't open it again.
  if (location.hash === '#/network/join') location.replace('#/network');
} });

function addServer() {
  const ui = store.ui, c = store.state.computers, join = c?.join || {};
  if (!c) return null;
  // "Add a server": a code shown here, typed on the new PC. Shown once and held only in this page's memory.
  const code = ui.joinCode && join.open_s ? ui.joinCode : null;
  if (ui.joinCode && !join.open_s) ui.joinCode = null; // used or expired
  const port = join.port && join.port !== 47130 ? ':' + join.port : '';
  return h('div', { class: 'stackg' },
    join.locked_s ? notice('Too many wrong codes were typed: joining is locked for ' + Math.ceil(join.locked_s / 60) + ' more minute' + (join.locked_s > 60 ? 's' : '') + '.', 'warn')
      : code ? h('ol', { class: 'joinsteps' },
        h('li', null, 'Here: done. This code works once.'),
        h('li', null, 'On the new PC: install Blueteeth, open it, go to Network → Servers → Join a cluster, and type:',
          h('div', { class: 'cols' },
            h('div', null, h('span', { class: 'lbl block' }, 'Join code'), h('span', { class: 'mono strong joincode big' }, code.code)),
            h('div', null, h('span', { class: 'lbl block' }, 'This PC'), h('span', { class: 'mono strong' }, (c.this.host_name || c.this.name) + port),
              code.address || join.address ? h('span', { class: 'sm muted block' }, 'or its address ' + (code.address || join.address) + port) : null)),
          h('p', { class: 'sm muted', role: 'timer' }, 'Expires in ' + mmss(join.open_s) + '.'),
          h('button', { type: 'button', class: 'act self', onclick: () => cancelJoinCode() }, 'Cancel code')))
        : h('ol', { class: 'joinsteps' },
          h('li', null, 'Here: show a code.', h('button', { type: 'button', class: 'pri self topgap', disabled: LAN, title: LAN ? ONLY_HERE : null, onclick: () => openJoinCode() }, 'Show a code')),
          h('li', { class: 'muted' }, 'On the new PC: Network → Servers → Join a cluster, and type the code and this PC’s name (' + (c.this.host_name || c.this.name) + ').')),
    ui.joinError ? h('p', { class: 'bad sm', role: 'alert' }, ui.joinError) : null);
}

function joinCluster() {
  const ui = store.ui, st = store.state, c = st.computers;
  if (!c) return null;
  if (c.cluster?.in_cluster) return h('div', { class: 'stackg' }, h('p', { class: 'nomar', role: 'status' }, ui.computer?.state === 'added' ? 'Joined the cluster through ' + ui.computer.name + '.' : 'This PC is in a cluster.'),
    h('button', { type: 'button', class: 'pri self', onclick: closePopup }, 'Done'));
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
  return h('div', { class: 'stackg' },
    [h('ol', { class: 'joinsteps' },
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
          h('a', { class: 'link', href: '#/pair/settings' }, 'export them first under Devices → Pair'), '.'],
        onYes: () => { join_(); emit(); }, onNo: () => { ui.joinAsk = false; emit(); } }) : null,
      h('p', { class: 'note' }, 'This PC then takes the cluster’s settings and pairings in place of its own.')],
    added?.state === 'error' ? errorLine('Couldn’t join', added.msg, 'Check the code and the server’s name or address, then try again.') : null,
    added?.state === 'added' && Date.now() - added.at < 10000 ? h('p', { class: 'sm', role: 'status' }, 'Joined the cluster through ' + added.name + '.') : null);
}

// What a server is connected to the network by; null where nobody knows yet (an older one, or one that's offline).
const networkBy = (x) => (x.wifi === true ? 'Wi-Fi' : x.wifi === false ? 'Network cable' : null);
const whoThis = (x) => (x.this ? 'This PC' : x.role === 'client' ? 'Client' : 'Server');

// The list of them, or the page of `one`.
function computers(st, one = null, chip = null) {
  const c = st.computers;
  const cl = c.cluster || { members: [], slots: [], in_cluster: false, removed: false };
  const ui = store.ui;
  const members = cl.members || [];
  const others = members.filter((x) => !x.this);
  const join = c.join || {}; // also this PC's address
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
    return h('form', { class: 'confirm addrform', 'aria-label': 'Address of ' + x.name, onsubmit: (e) => { e.preventDefault(); save(ui.editAddress.text); } },
      h('label', { class: 'grow' }, h('b', null, 'How this PC reaches ' + x.name + ' '),
        h('span', { class: 'sm muted' }, 'An IP address or host name, with :port or not. Leave it empty for automatic: where it was last reached, then its name by DNS, then ' + (x.host_name || x.name) + '.local.'),
        h('input', { type: 'text', class: 'mono', value: ui.editAddress.text, placeholder: 'Automatic', spellcheck: 'false', autocomplete: 'off', 'aria-label': 'Address', oninput: (e) => { ui.editAddress.text = e.target.value; } })),
      h('button', { type: 'submit', class: 'act', disabled: busy(x) }, 'Save'),
      h('button', { type: 'button', class: 'act', onclick: () => { ui.editAddress = null; emit(); } }, 'Cancel'));
  };
  // "Rename…": the name shown for a server, here and on every server. Its host name stays what the other servers find
  // it by. Empty goes back to the host name.
  const nameRow = (x) => {
    if (ui.editName?.id !== x.id) return null;
    const host = x.host_name || x.name;
    const save = async (text) => { if (await setServerName(x.id, text)) { ui.editName = null; emit(); } };
    return h('form', { class: 'confirm addrform', 'aria-label': 'Name of ' + x.name, onsubmit: (e) => { e.preventDefault(); save(ui.editName.text); } },
      h('label', { class: 'grow' }, h('b', null, 'Name for ' + (x.this ? 'this PC' : host) + ' '),
        h('span', { class: 'sm muted' }, 'Shown on every server, up to 64 characters. The other servers still find it by its host name, ' + host + '. Leave it empty to show the host name.'),
        h('input', { type: 'text', class: 'fld', value: ui.editName.text, placeholder: host, maxlength: 64, spellcheck: 'false', autocomplete: 'off', 'aria-label': 'Name', oninput: (e) => { ui.editName.text = e.target.value; } })),
      h('button', { type: 'submit', class: 'act', disabled: busy(x) }, 'Save'),
      h('button', { type: 'button', class: 'act', onclick: () => { ui.editName = null; emit(); } }, 'Cancel'));
  };
  const question = (kind, x) => {
    const [title, why, yes, go] = CONFIRM[kind](x);
    return confirmBox({ id: 'srv-' + kind + '-' + x.id, title, why, yes, onYes: () => { ui.confirmComputer = null; go(); }, onNo: () => { ui.confirmComputer = null; emit(); } });
  };
  // What is asked about it, or its name or address being changed.
  const asked = (x) => {
    const kind = asking(x);
    // What was just asked for comes before a question that waits.
    const form = kind ? null : addressRow(x) || nameRow(x);
    if (form) return form;
    if (!kind && x.moved_away && !LAN) {
      return h('div', { class: 'confirm', role: 'group', 'aria-label': 'Bring devices back to ' + x.name },
        h('span', null, h('b', null, 'Play these on ' + x.name + ' again? '), x.moved_away.join(', ') + ' played there before it was set to play no devices.'),
        h('button', { type: 'button', class: 'act', disabled: busy(x), onclick: () => bringBack(x.id, true) }, 'Bring them back'),
        h('button', { type: 'button', class: 'act', disabled: busy(x), onclick: () => bringBack(x.id, false) }, 'Leave them'));
    }
    return kind ? question(kind, x) : null;
  };
  // What can be done with it, each as `item(text, run, { danger, disabled, why, title })` draws it.
  const doable = (x, item) => {
    const cantKeys = !x.this && x.state !== 'connected';
    const given = x.host_name && x.name !== x.host_name ? x.name : '';
    return [
      cl.in_cluster ? item(x.paused ? 'Resume' : 'Pause', () => pauseServer(x.id, !x.paused), { title: x.paused ? 'Takes part again; what changed meanwhile is shared' : 'For an update: no shared settings, devices or nodes until you resume it' }) : null,
      !cl.in_cluster || x.plays_devices === undefined ? null
        : x.plays_devices
          ? item('Play no devices', () => setServerPlays(x.id, false), { title: 'For a server nobody sits at: devices never play on it, and quick switches skip it. Its nodes keep working' })
          : item('Play devices', () => setServerPlays(x.id, true), { title: 'Devices can play on it again' }),
      st.service?.role === 'client' ? null : item('Rename…', () => { ui.editName = { id: x.id, text: given }; ui.editAddress = null; emit(); }),
      item('New keys…', () => ask(x, 'keys'), { disabled: cantKeys, why: 'It has to be connected', title: cantKeys ? 'It has to be connected' : 'A new signing key and key slot; the nodes are given them as they report' }),
      x.this
        ? (cl.in_cluster ? item('Leave the cluster…', () => ask(x, 'leave'), { danger: true }) : null)
        : [item('Change address…', () => { ui.editAddress = { id: x.id, text: x.host || '' }; ui.editName = null; emit(); }),
          item('Remove…', () => ask(x, 'remove'), { danger: true }), item('Lost or compromised…', () => ask(x, 'lost'), { danger: true })],
    ];
  };
  const actions = (x) => {
    if (asking(x)) return null;
    const off = LAN || busy(x);
    const title = LAN ? ONLY_HERE : null;
    // One "⋯" menu per row (owner, 2026-12-17): New keys, then Remove and Lost or compromised (Leave the cluster on
    // this PC). Choosing one closes it; the confirming ones ask in the row below, as before.
    const open = ui.serverMenu === x.id;
    const pick = (fn) => () => { ui.serverMenu = null; fn(); };
    const item = (label, fn, opts = {}) => h('button', { type: 'button', role: 'menuitem', class: 'srvitem' + (opts.danger ? ' danger' : ''), disabled: off || opts.disabled, title: title || opts.title || null, onclick: pick(fn) }, label,
      // Why it's greyed out, in words: a phone shows no title.
      LAN || (opts.disabled && opts.why) ? h('span', { class: 'sm muted block' }, LAN ? ONLY_HERE : opts.why) : null);
    return h('span', { class: 'srvacts' }, err(x),
      h('span', { class: 'srvmenu' },
        h('button', { type: 'button', id: moreId(x), class: 'act srvmore', 'aria-haspopup': 'menu', 'aria-expanded': open ? 'true' : 'false', 'aria-label': 'Actions for ' + (x.this ? 'this PC' : x.name), title: 'Actions', onclick: () => {
          ui.serverMenu = open ? null : x.id;
          emit();
          // Once it's drawn, the arrow keys start at its first choice.
          if (!open) requestAnimationFrame(() => { const m = document.querySelector('.srvpop'); (m?.querySelector('button:not(:disabled)') || m)?.focus(); });
        } }, '⋯'),
        open ? h('span', { class: 'srvpop', role: 'menu', tabindex: '-1', 'aria-label': 'Actions for ' + (x.this ? 'this PC' : x.name), onkeydown: (e) => menuKeys(e, x) }, doable(x, item)) : null));
  };

  const pills = (x) => [x.role === 'client' ? h('span', { class: 'pill quiet' }, 'Client') : null, x.paused || x.unfit ? h('span', { class: 'pill btbadge' }, 'Paused') : null, x.plays_devices === false ? h('span', { class: 'pill btbadge' }, 'Plays no devices') : null];
  const good = (x) => (x.this || x.state === 'connected') && !x.paused && !x.unfit;
  const address = (x) => (x.this ? join.address : x.host || x.address) || null;
  const playing = (x) => visibleDevices(st).filter((d) => d.connected && playsAt(st, d) === x.id);
  const holds = (x) => realNodes(st).filter((n) => n.plugged_in && (n.held_by?.id || c.this?.id) === x.id);
  if (one) return serverPage();
  const dash = () => h('span', { class: 'muted' }, '—');
  const list = listing({ id: 'servers', rows: members, key: (x) => x.id, name: (x) => x.name, noun: 'servers', find: 'Search by name or address', sort: 'name', cls: 'lt srvtbl',
    words: (x) => [x.name, x.host_name, x.address, x.host, x.version, x.room_id && roomById(st, x.room_id)?.name].filter(Boolean).join(' '), below: asked,
    columns: [
      { id: 'name', label: 'Server', fixed: true, of: (x) => x.name, cell: (x) => [h('span', { class: 'inl srvname' }, mark(serverState(x)[0]), h('a', { class: 'dlink strong500 wrapany', href: '#/network/' + encodeURIComponent(x.id) }, x.name), pills(x)),
        x.host_name && x.host_name !== x.name ? h('span', { class: 'sm muted block' }, 'Host name ' + x.host_name) : null] },
      { id: 'state', label: 'State', of: (x) => serverState(x)[1], cell: (x) => h('span', { class: good(x) ? 'muted' : 'bad' }, serverState(x)[1]) },
      { id: 'net', label: 'Network', of: (x) => networkBy(x), cell: (x) => networkBy(x) || dash() },
      { id: 'devices', label: 'Playing there', of: (x) => -playing(x).length, cell: (x) => { const all = playing(x); return all.length ? all.map(devLabel).join(', ') : h('span', { class: 'muted' }, 'Nothing'); } },
      { id: 'nodes', label: 'Nodes', of: (x) => -holds(x).length, cell: (x) => String(holds(x).length) },
      { id: 'address', label: 'Address', of: address, cell: (x) => h('span', { class: 'mono' }, address(x) || '—') },
      { id: 'trip', label: 'Round trip', of: (x) => x.round_trip_ms, cell: (x) => (!x.this && x.state === 'connected' ? num(x.round_trip_ms, 'ms') : dash()) },
      { id: 'version', label: 'Version', of: (x) => x.version, cell: (x) => x.version || dash() },
      { id: 'acts', label: 'Actions', fixed: true, cell: (x) => actions(x) },
    ],
    filters: [{ id: 'role', label: 'Kind', all: 'Servers and clients', options: [['server', 'Servers'], ['client', 'Clients']], test: (x, v) => (x.role === 'client') === (v === 'client') }],
    groups: [['room', 'room', (x) => x.room_id && roomById(st, x.room_id)?.name], ['role', 'kind', (x) => (x.role === 'client' ? 'Clients' : 'Servers')], ['net', 'network', networkBy]] });

  // One server's own page (#/network/<id>).
  function serverPage() {
    const x = one, [m, text] = serverState(x), its = playing(x), nodes = holds(x);
    const off = LAN || busy(x);
    const box = (label, value, more) => h('div', null, h('span', { class: 'lbl' }, label), h('span', { class: 'strong500 wrapany' }, value || '—'), more ? h('span', { class: 'sm muted wrapany' }, more) : null);
    const item = (label, fn, o = {}) => h('button', { type: 'button', class: 'act' + (o.danger ? ' danger' : ''), disabled: off || o.disabled, title: LAN ? ONLY_HERE : o.why && o.disabled ? o.why : o.title || null, onclick: fn }, label);
    const links = (all, none) => (all.length ? h('ul', { class: 'plain' }, all.map(([href, name, more]) => h('li', { 'data-key': href }, linkTo(href, name, x.name), more ? h('span', { class: 'sm muted' }, ' ' + more) : null))) : h('p', { class: 'muted nomar' }, none));
    const question = asked(x);
    return h('section', { class: 'panel c-tl stackg', 'aria-labelledby': 'srv-h', 'data-key': x.id },
      h('a', { class: 'backlink', href: '#/network' }, '← All servers'),
      h('div', { class: 'between wrap gap12' },
        h('div', null, h('div', { class: 'phead wrap' }, h('h1', { id: 'srv-h', class: 'h1 wrapany', 'data-focus': '' }, x.name), chip(), mark(m), pills(x)),
          h('p', { class: 'muted nomar' }, whoThis(x) + (x.this ? '' : ', ' + text[0].toLowerCase() + text.slice(1)) + (x.host_name && x.host_name !== x.name ? ', host name ' + x.host_name : '') + '.')),
        savedBadge(store, 'computers')),
      h('div', { class: 'readouts' }, box('Version', x.version), box('Address', address(x), x.address && x.host && x.address !== x.host ? 'reached at ' + x.address : null), box('Network', networkBy(x) || 'Not known'), x.this ? null : box('Round trip', x.state === 'connected' ? num(x.round_trip_ms, 'ms') : null)),
      h('div', { class: 'two' },
        h('div', null, h('p', { class: 'lbl' }, 'Devices playing here'), links(its.map((d) => ['#/devices/' + d.address, devLabel(d)]), x.plays_devices === false ? 'None: it’s set to play no devices.' : 'None now.')),
        h('div', null, h('p', { class: 'lbl' }, 'Nodes it holds'), links(nodes.map((n) => ['#/nodes/' + encodeURIComponent(n.serial), nodeLabel(n), n.link === 'wifi' ? 'Wi-Fi' : n.link === 'usb' ? 'USB' : '']), x.role === 'client' ? 'None. A client only plays.' : 'None now.'))),
      editsRooms() ? h('div', null, h('label', { for: 'srv-room', class: 'lbl block' }, 'Room'), roomPicker(st, { id: 'srv-room', value: x.room_id, onPick: (r) => placeServer(x.id, r) })) : x.room_id ? h('p', { class: 'nomar' }, 'Room: ' + (roomById(st, x.room_id)?.name || '')) : null,
      h('div', { class: 'wrap gap8' }, linkTo('#/map', 'Show it on the map', x.name, { cls: 'act', before: () => { ui.mapPick = 's:' + x.id; } }), linkTo('#/players', 'Players', x.name, { cls: 'act' }), linkTo('#/access', 'Who may use it', x.name, { cls: 'act' })),
      err(x), question,
      h('div', { class: 'wrap gap8 actions' }, doable(x, item)),
      LAN ? h('p', { class: 'note nomar' }, ONLY_HERE + ': pausing, renaming, new keys and removing.') : null);
  }

  const slots = h('div', { class: 'keyslots', role: 'list', 'aria-label': 'Key slots' }, (cl.slots || []).map((s) => h('div', {
    class: 'slotcell ' + s.state, role: 'listitem',
    title: s.fingerprint ? 'Signing key ' + s.fingerprint : null,
  }, h('span', { class: 'mono strong' }, String(s.slot)),
    h('span', { class: 'sm' }, s.slot === cl.shared_slot ? 'Every server' : s.state === 'in_use' ? (s.servers.join(', ') || 'In use') : s.state === 'disabled' ? 'Disabled' : 'Empty'))));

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
    h('div', { class: 'wrap gap8 topgap12' },
      h('button', { type: 'button', class: cl.in_cluster ? 'act' : 'pri', 'aria-haspopup': 'dialog', onclick: openAdd }, 'Add a server…'),
      cl.in_cluster ? null : h('button', { type: 'button', class: 'act', 'aria-haspopup': 'dialog', onclick: openJoin }, 'Join a cluster…')),
    st.reach?.refused?.length ? h('p', { class: 'sm nomar' }, 'This PC refused ' + (st.reach.refused.length === 1 ? 'a connection' : st.reach.refused.length + ' connections') + ' from networks that aren’t let in. ', linkTo('#/access/who', 'See who, under Access', 'Servers')) : null,
    others.length ? h('p', { class: 'sm nomar' }, 'Where devices play by default, and what they do while a server is offline, is under ', linkTo('#/players/rules', 'Play → Players', 'Servers'), '.') : null,
    h('details', { class: 'techbox topgap12', 'data-key': 'keyslots' }, h('summary', null, 'Key slots'),
      h('p', { class: 'note nomar' }, 'Each node trusts up to 8 key slots: one for each server, and one every server shares, so a node that has been online once can reach any of them. A disabled slot is refused by every node until it gets new keys.'),
      slots));
}
