// "Ask me" for unknown devices (Settings, Pairing; protocol/tunnel.md §17).
// While a node waits to hear whether a device that isn't paired may pair,
// every page shows it with Allow and Refuse. Allow pairs it through that node
// and opens the Pair page, which shows the pairing (and any passkey);
// Refuse, or no answer within the node's 20 s, turns it away.
// A device that is connected but that nobody paired from a window (`held`; docs/clustering.md) is asked about the
// same way, for as long as it's connected. Allow lets it play; nothing is paired.
import { store, emit, pairDevice, pairInput, answerAutomation, role, isAdmin } from './api.js';
import { h, nodeName, triIcon, refusal } from './dom.js';

const KIND = { gamepad: 'controller', keyboard: 'keyboard', mouse: 'mouse', audio: 'audio device', other: 'device' };

async function answer(ask, allow) {
  store.ui.askBusy = ask.id;
  store.ui.askError = null;
  emit();
  const ok = allow ? await pairDevice(ask.address, null) : await pairInput('refuse', ask.id);
  store.ui.askBusy = null;
  if (!ok) store.ui.askError = { id: ask.id, text: refusal(store.ui.pairError) }; // said by this ask only
  else if (allow && !ask.held) location.hash = '#/pair';
  emit();
}

// A name as a person reads it: no invisible characters, spaces collapsed, any case.
function plain(name) {
  return String(name || '').normalize('NFKC').replace(/[\p{Cf}\p{Cc}]/gu, '').replace(/\s+/g, ' ').trim().toLowerCase();
}

// Whether a paired or remembered device (another address) already goes by `name`: a device can call itself
// anything, so one may pose as a controller the owner knows.
function nameTaken(st, ask) {
  const want = plain(ask.name);
  if (!want) return false;
  return (st.devices || []).some((d) => d.address !== ask.address
    && [d.name, d.label, d.settings && d.settings.name].some((n) => plain(n) === want));
}

// What an automation asks (Ask first; docs/automations.md): the PC it's about shows a pop-up, and every window this.
export function automationAsk() {
  const st = store.state;
  const a = st?.automation_asks?.[0];
  if (!a) return null;
  const pc = (st.computers?.cluster?.members || []).find((m) => m.id === a.pc);
  const busy = store.ui.autoBusy === a.id;
  const failed = store.ui.autoError?.id === a.id ? store.ui.autoError.text : null;
  // Over the network, only an admin's answer is taken. On the PC itself there's no role.
  const mayAnswer = isAdmin();
  return h('div', { class: 'notice ask info', 'data-key': 'auto-ask-' + a.id },
    h('span', { class: 'askbody' }, h('span', { role: 'alert' }, h('b', null, a.title + '? '), a.text),
      h('span', { class: 'muted' }, ' ' + a.left_s + ' s left, then ' + (a.does_it ? 'it’s done anyway' : 'nothing happens') + '.' + (pc && !pc.this ? ' Also asked on ' + pc.name + '.' : '')),
      failed ? h('span', { class: 'sm block bad', role: 'alert' }, failed) : null),
    !mayAnswer ? h('span', { class: 'sm muted' }, 'An admin can answer this.') : h('span', { class: 'askbtns' },
      h('button', { type: 'button', class: 'pri', disabled: busy, onclick: () => answerAutomation(a.id, true) }, 'Yes'),
      h('button', { type: 'button', class: 'act', disabled: busy, onclick: () => answerAutomation(a.id, false) }, 'No')));
}

// The banner for the oldest device waiting, or null. The address always shows; the name only as what the
// device says it is.
export function askBanner() {
  const st = store.state;
  const asks = (st && st.pairing && st.pairing.asks) || [];
  if (!asks.length) return null;
  const a = asks.find((x) => !x.held) || asks[0]; // held ones have no time limit
  const what = KIND[a.kind] || 'device';
  const name = 'a ' + what + ' at ' + a.address + (a.name ? ' that calls itself “' + a.name + '”' : '');
  const pcs = st.computers?.cluster?.members || [];
  const near = a.nodes.map((n) => pcs.find((m) => m.id === n)?.name || nodeName(st, n)).join(', ');
  const busy = store.ui.askBusy === a.id;
  // Paired, but asking for new keys: it lost its side of the pairing, or something else uses its address.
  const again = a.known === true && !a.held;
  const more = a.known === true && !!a.held; // allowed before, but not to type or point
  const taken = !again && nameTaken(st, a);
  const careful = taken || again || !!a.held;
  const title = a.held ? (more ? 'A device you know now wants to act as a ' + what + ': ' : 'A new device is connected: ')
    : again ? 'A paired device wants to pair again: ' : 'A device wants to connect: ';
  const held = more ? ' It couldn’t before. Until you allow it, it does nothing. Something else may be using its address.'
    : ' It wasn’t paired from a Blueteeth window. Until you allow it, it does nothing. Allow it only if it’s yours'
      + (a.kind === 'keyboard' || a.kind === 'mouse' ? ': a ' + what + ' controls the PC it plays on.' : '.');
  // Only the static part is an alert: the countdown changes every second and must not be read out each time.
  // A name clash, or a paired device's address, makes Refuse the main button.
  const allow = h('button', { type: 'button', class: careful ? 'act' : 'pri', disabled: busy, 'aria-label': 'Allow ' + name + (a.held ? '' : ' to pair'), onclick: () => answer(a, true) }, 'Allow');
  const refuse = h('button', { type: 'button', class: careful ? 'pri' : 'act', disabled: busy, 'aria-label': 'Refuse ' + name, onclick: () => answer(a, false) }, 'Refuse');
  return h('div', { class: 'notice ask ' + (careful ? 'warn' : 'info'), 'data-key': 'ask-' + a.id },
    h('span', { class: 'askbody' },
      h('span', { role: 'alert' },
        h('b', null, title), 'a ' + what + ' at ', h('span', { class: 'mono' }, a.address),
        a.name ? [' that calls itself “', a.name, '”'] : null, a.held ? ', on ' : ', near ', near, again || a.held ? '.' : '. It isn’t paired.',
        a.held ? h('b', { class: 'block clash' }, triIcon(14), held) : null,
        again ? h('b', { class: 'block clash' }, triIcon(14), ' Allow it only if you just put this device in pairing mode. Its name and settings stay.') : null,
        taken ? h('b', { class: 'block clash' }, triIcon(14), ' A device you’ve paired already uses this name — make sure it’s yours.') : null),
      h('span', { class: 'muted' }, ' ' + (a.held ? 'It waits until you answer' : a.seconds_left + ' s left') + (asks.length > 1 ? ' · ' + (asks.length - 1) + ' more waiting' : '')),
      store.ui.askError?.id === a.id ? h('span', { class: 'sm block bad', role: 'alert' }, store.ui.askError.text) : null),
    role() === 'read_only' ? h('span', { class: 'sm muted' }, 'An operator or an admin can answer this.')
      : h('span', { class: 'askbtns' }, careful ? [refuse, allow] : [allow, refuse]));
}
