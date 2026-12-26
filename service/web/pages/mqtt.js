// Settings → Home Assistant: MQTT control with Home Assistant discovery (docs/mqtt.md).
// The settings are the `mqtt` section (PATCH /settings); the password goes to /mqtt/password and is kept in the
// service's secrets folder, never in the settings; the service only says whether one is set. The connection state and
// last error come from GET /mqtt, asked every few seconds while this section is open. Only on this PC: phones and
// tablets can't reach /mqtt.
import { store, patchSettings, emit, LAN, ONLY_HERE, mqttGet, mqttSend } from '../api.js';
import { h, group, field, row, hhmm, notice, numberField } from '../dom.js';
import { ON_OFF } from '../rooms.js';

const POLL_MS = 3000;
let asked = 0;

function ui() { return (store.ui.mqtt ||= { view: null, error: null, busy: false, pwMsg: null }); }

// Asks the service for the connection state, at most every few seconds (this is drawn on every state update).
function poll() {
  if (LAN || Date.now() - asked < POLL_MS) return;
  asked = Date.now();
  mqttGet()
    .then((v) => { ui().view = v; ui().error = null; emit(); })
    .catch((e) => { ui().error = e.message || String(e); emit(); });
}

async function savePassword(remove) {
  const input = document.getElementById('mq-pw');
  const password = remove ? '' : (input ? input.value : '');
  if (!remove && !password) { ui().pwMsg = 'Type the password first.'; emit(); return; }
  ui().busy = true; ui().pwMsg = null; emit();
  try {
    ui().view = remove ? await mqttSend('DELETE', '/mqtt/password') : await mqttSend('POST', '/mqtt/password', { password });
    ui().pwMsg = remove ? 'Password removed.' : 'Password saved.';
    if (input) input.value = '';
    asked = 0;
  } catch (e) {
    ui().pwMsg = 'Couldn’t save: ' + (e.message || String(e));
  } finally {
    ui().busy = false; emit();
  }
}

// "Connected to 192.168.1.10:1883 since 14:02", "Trying again in 8 s", …
function statusLine(m, v) {
  if (LAN) return null;
  if (!v) return h('p', { class: 'note nomar' }, ui().error ? 'Couldn’t ask the service: ' + ui().error : 'Asking the service…');
  const broker = v.broker || (m.host ? m.host + ':' + m.port : '');
  const text = {
    off: 'Off. Turn on “Connect to an MQTT broker” to start.',
    no_broker: 'Set the broker’s address.',
    connecting: 'Connecting to ' + broker + '…',
    connected: 'Connected to ' + broker + (v.connected_since ? ' since ' + hhmm(v.connected_since) : '') + '.',
    waiting: 'Not connected to ' + broker + '.',
    standby: (v.by || 'Another server') + ' connects to ' + broker + ' for the cluster. This PC takes over if it goes offline.',
  }[v.state] || v.state;
  const lines = [h('p', { class: 'nomar' }, h('span', { role: 'status' }, h('b', null, 'Connection: '), text),
    v.state === 'waiting' && v.retry_s != null ? ' Trying again in ' + v.retry_s + ' s.' : null)];
  if (v.error && v.state !== 'connected' && v.state !== 'off' && v.state !== 'standby') {
    lines.push(h('p', { class: 'note nomar' }, h('b', null, 'Last error' + (v.error_at ? ' (' + hhmm(v.error_at) + ')' : '') + ': '), v.error));
  }
  return h('div', { class: 'mqstatus' }, lines);
}

function passwordRow(v) {
  if (LAN) return row({ label: 'Password', control: h('span', { class: 'muted' }, ONLY_HERE), hint: 'Set on this PC.' });
  const has = v && v.password;
  const now = has === 'set' ? 'A password is saved for this broker.'
    : has === 'other_broker' ? 'The saved password was for another broker, user name or port, or for TLS, so it isn’t sent. Enter it again.'
      : 'None saved.';
  const u = ui();
  return row({ label: 'Password', forId: 'mq-pw',
    control: h('div', { class: 'row wrap gap6' },
      h('input', { id: 'mq-pw', class: 'fld', type: 'password', autocomplete: 'new-password', 'aria-label': 'Password', 'data-keep': '1', maxlength: 256, style: { width: '180px', maxWidth: '100%' } }),
      h('button', { type: 'button', class: 'act', disabled: u.busy, onclick: () => savePassword(false) }, 'Save password'),
      has === 'set' || has === 'other_broker' ? h('button', { type: 'button', class: 'act', disabled: u.busy, onclick: () => savePassword(true) }, 'Remove') : null),
    hint: (u.pwMsg ? u.pwMsg + ' ' : '') + now + (store.state?.computers?.cluster?.in_cluster
      ? ' Kept in Blueteeth’s secrets folder on each server of the cluster (passed between them only over their encrypted links), never in the settings file or the log, and sent only to this broker.'
      : ' Kept in Blueteeth’s secrets folder on this PC, never in the settings file or the log, and sent only to this broker.') });
}

export function mqttRows(set) {
  poll();
  const m = set.mqtt || {};
  const p = (o) => patchSettings({ mqtt: o });
  const v = ui().view;
  return [
    statusLine(m, v),
    row({ label: 'Connect to an MQTT broker', control: group({ label: 'Connect to an MQTT broker', value: !!m.enabled, onPick: (x) => p({ enabled: x }), options: ON_OFF }),
      hint: 'Shows each node and device in Home Assistant (or anything that speaks MQTT), and takes commands back: Bluetooth on or off, restart, pairing a controller, reconnect and forget. Anyone who can send to the broker can give these.' }),
    row({ label: 'Broker address', forId: 'mq-host', hint: 'Its host name or IP address, such as homeassistant.local or 192.168.1.10.',
      control: field({ id: 'mq-host', mono: true, value: m.host, label: 'Broker address', width: 220, placeholder: 'homeassistant.local', onCommit: (x) => p({ host: x.trim() }) }) }),
    row({ label: 'Port', forId: 'mq-port', hint: '1883, or 8883 with TLS.',
      control: h('div', null, numberField(store.ui.portErr, 'mqtt', 1, 65535, (port) => p({ port }), { id: 'mq-port', value: m.port, label: 'Port', width: 100, redraw: emit })) }),
    row({ label: 'TLS', control: group({ label: 'TLS', value: !!m.tls, onPick: (x) => p(Object.assign({ tls: x }, x && m.port === 1883 ? { port: 8883 } : !x && m.port === 8883 ? { port: 1883 } : {})), options: ON_OFF }),
      hint: 'Encrypts the connection and checks the broker’s certificate against the ones this PC trusts, or a CA file you give.' }),
    m.tls ? row({ label: 'CA file', forId: 'mq-ca', hint: 'Only for a broker with its own certificate authority: its PEM file on this PC. Empty trusts the certificates this PC trusts.' + (store.state?.computers?.cluster?.in_cluster ? ' Each server keeps its own: set it on each.' : ''),
      control: field({ id: 'mq-ca', mono: true, value: m.ca_file, label: 'CA file', width: 260, placeholder: store.state?.service?.system === 'Linux' ? '/etc/ssl/broker-ca.pem' : 'C:\\certs\\broker-ca.pem', onCommit: (x) => p({ ca_file: x.trim() }) }) }) : null,
    row({ label: 'User name', forId: 'mq-user', hint: 'If the broker wants one. In Home Assistant’s Mosquitto add-on, a Home Assistant user.',
      control: field({ id: 'mq-user', value: m.username, label: 'User name', width: 180, onCommit: (x) => p({ username: x }) }) }),
    passwordRow(v),
    // Only said: turning it on by itself would cut off a broker without it.
    !m.tls && (m.username || v?.password === 'set') ? notice('TLS is off, so the password travels unencrypted: anyone on the network between this PC and the broker can read it. Turn TLS on if the broker offers it.') : null,
    row({ label: 'Base topic', forId: 'mq-base', hint: 'Every Blueteeth topic starts with this, such as blueteeth/node/…/state.' + (store.state?.computers?.cluster?.in_cluster ? ' One for the whole cluster.' : ''),
      control: field({ id: 'mq-base', mono: true, value: m.base_topic, label: 'Base topic', width: 160, onCommit: (x) => p({ base_topic: x.trim() }) }) }),
    row({ label: 'Home Assistant discovery', control: group({ label: 'Home Assistant discovery', value: !!m.discovery, onPick: (x) => p({ discovery: x }), options: ON_OFF }),
      hint: 'Each node and paired device appears in Home Assistant by itself, with its sensors and buttons. Off removes them from Home Assistant.' }),
    m.discovery ? row({ label: 'Discovery prefix', forId: 'mq-prefix', hint: 'Home Assistant’s, homeassistant unless you changed it.',
      control: field({ id: 'mq-prefix', mono: true, value: m.discovery_prefix, label: 'Discovery prefix', width: 160, onCommit: (x) => p({ discovery_prefix: x.trim() }) }) }) : null,
    m.enabled && !m.host ? notice('Set the broker’s address to connect.') : null,
    h('p', { class: 'note' }, h('b', null, 'Never sent: '), 'keys, Wi-Fi passwords and network names, the window’s token, join codes or the broker password. Devices are named in topics by an id made on this PC, not their Bluetooth address.'),
  ];
}
