import { DEVICE_ICONS, NODE_ICONS } from './icons.js';
// Demo backend: fake data mirroring the mockup. PATCHes change the in-memory data.
const A = '2307530000006681', B = '44F019C20B7E5D10', C = '9A0C0B7E5D100C7E', D = 'E66138935F2A4C27', E = '5B21C04D7A3E9F18', CONSOLE = '28CDC10000A17F20';
const SHARED = '28:CD:C1:00:00:A1';
const DESK = 'RC8A41F0C2D97E15'; // the other Blueteeth computer
const COUCH = 'RC1B77D2095EC3A8'; // a client of the cluster
// A node's Bluetooth identity (tunnel §15): its address, the board's own, and whether it's the shared one.
const ident = (address, factory, bonds, o) => Object.assign({ address, factory, shared: address === SHARED, own_address: address !== SHARED, imported: address !== factory, keys_ready: true, own_bonds: bonds, pushing: false, push: null }, o);

// The console presets as the service lists them (service/devices/src/console/presets.rs): `own` are changed or added ones.
const GRIPS = ['#0089eb', '#e63946', '#f6c945', '#2ecc71'];
const CONSOLES = [['switch2', 'Nintendo Switch 2 or Switch', 'pro', 4], ['pc', 'PC', 'xbox360', 4], ['ps3', 'PlayStation 3', 'dualshock3', 1],
  ['wiiu', 'Wii U', 'gamecube', 4], ['xbox', 'Xbox (the first one)', 'xbox', 1], ['psclassic', 'PlayStation Classic', 'psclassic', 1]];
const MOST = Object.fromEntries(CONSOLES.map(([, , shows_as, most]) => [shows_as, most]));
// A node's preset with its own changes (`own`), as console_shows.
function consoleShows(preset, own) {
  const { shows_as, controllers, colours, faces } = preset;
  const base = { shows_as, controllers, colours, faces };
  const kind = own?.shows_as || shows_as;
  const shows = { ...base, controllers: kind === shows_as ? controllers : MOST[kind], ...own };
  shows.controllers = Math.min(shows.controllers, MOST[kind]);
  return { ...shows, changed: Object.keys(base).some((k) => String(shows[k]) !== String(base[k])) };
}
function consolePresets(own) {
  const base = Object.fromEntries(CONSOLES.map(([id, name, shows_as, controllers]) => [id, { id, name, from: id, built_in: true, changed: false, shows_as, controllers, colours: GRIPS, faces: 'same' }]));
  const same = (p, b) => ['shows_as', 'controllers', 'faces'].every((k) => p[k] === b[k]) && String(p.colours) === String(b.colours);
  const made = own.map((o) => {
    const b = base[base[o.id] ? o.id : o.from];
    const p = { ...b, built_in: !!base[o.id], ...o };
    return { ...p, changed: !same(p, b) || (p.built_in && p.name !== b.name) };
  });
  return CONSOLES.map(([id]) => made.find((p) => p.id === id) || { ...base[id] })
    .concat(made.filter((p) => !base[p.id]).sort((a, b) => a.name.localeCompare(b.name)));
}

function dev(address, name, o) {
  // As service/core/src/traits.rs tells them.
  const vendor = { 0x054c: ['playstation', 'sony', 'Sony'], 0x045e: ['xbox', 'microsoft', 'Microsoft'], 0x057e: ['switch', 'nintendo', 'Nintendo'] }[o?.vendor_id] || [];
  const type = o?.kind || 'controller';
  const byName = /xbox/i.test(name) ? 'xbox' : /joy-con|pro controller/i.test(name) ? 'switch' : /dualsense/i.test(name) ? 'playstation' : null;
  const traits = { type, model: name, console: type === 'controller' ? byName || vendor[0] || null : null, maker: vendor[1] || null, maker_name: vendor[2] || null };
  return Object.assign({
    traits, address, name, label: name, family: name, connected: true, node: A, transport: 'classic', vendor_id: 0, product_id: 0,
    busid: null, pair_with: null, reports_per_s: 66, latency_ms: 0.6, rssi: null, battery: null, paired: { on: 1, of: 1 },
    reconnect_bluetooth: false, bluetooth_reconnect: null, identify: true,
    settings: { name: null, presentation: 'native', player: 'auto', joycon: 'pair', joycon_partner: '', handoff: 'default' },
    kind: 'controller',
  }, o);
}

// The Capture page's run: a controller whose first call comes to nothing and whose second works.
function demoCapture(seconds, node, address) {
  const started = Date.now(), at = (ms) => started + ms;
  const steps = [[1500, 'The device calls this node'], [1501, 'The node accepts, asking to be central'],
    [9800, 'The device calls this node'], [9801, 'The node accepts, staying peripheral'], [9990, 'Link up'], [10010, 'The adapter asks for its key'], [10011, 'The node gives its stored key'],
    [10060, 'Its key was accepted'], [10090, 'Encrypted'], [10140, 'The device opens the control channel'], [10160, 'The device opens the input channel']]
    .map(([ms, text], i) => ({ number: i + 1, at_ms: at(ms), node, address, text, bad: false, raw: '1:040a' }));
  return { started, until: at(seconds * 1000), steps, attempts: [
    { node, address, at_ms: at(1500), called: true, le: false, outcome: 'nothing came of it, and another followed', good: false },
    { node, address, at_ms: at(9800), called: true, le: false, outcome: 'connected', good: true }] };
}

const PHONE = '0E:50:48:00:00:01';

export function createBackend() {
  const started = new Date(Date.now() - 3 * 3600 * 1000).toISOString();
  const asked = new URLSearchParams(location.search);
  const fresh = asked.has('new');
  const state = {
    // ?demo&lan shows the window as in a browser signed in over the network;
    // with &operator as an Operator, &readonly as read-only (else an admin);
    // ?demo&limited as for an account of this PC that isn't an administrator's;
    // ?demo&client a client's window; ?demo&new one with nothing set up yet, ?demo&linux one on Linux.
    ...(asked.has('lan') ? { lan: { on: true, running: true, here: 'lan', urls: ['https://DESK-PC:47801', 'https://192.168.1.20:47801', 'https://10.0.0.4:47801'], session: 's1', account: 'ana via Authentik', role: asked.has('operator') ? 'operator' : asked.has('readonly') ? 'read_only' : 'admin', fingerprint: 'AB:CD:EF:01:23:45',
      ...(asked.has('operator') || asked.has('readonly') ? {} : { sessions: [{ id: 's1', agent: 'Safari on iPhone', ip: '192.168.1.31', signed_in: started, last_seen: started, role: 'admin' }] }) } } : {}),
    ...(asked.has('limited') ? { lan: { on: false, running: false, here: 'pc', role: 'limited', urls: [] } } : {}),
    service: { version: '0.1.0', usbip: !fresh, carries_sound: !asked.has('olddriver'), carries_microphone: asked.has('linux'), system: asked.has('linux') ? 'Linux' : 'Windows', started, role: asked.has('client') ? 'client' : 'server' },
    wifi_quiet: { state: 'off', error: null },
    features: { quiet_wifi: true, scan_clear: true, settings: true, pairing: true, forget: true, node_settings: true, signal: true, network: true, wifi_setup: true, wifi_scan: true, ota: true, flashing: true, node_bluetooth: true, identity: true, reconnect: true, computers: true, node_forget: true, server_names: true },
    // Several Blueteeth computers (docs/multi-computer.md): this PC is main for one other, the desk PC.
    computers: {
      this: { id: 'RC5D0E7A21C49B3F', name: 'GAMING-PC', host_name: 'GAMING-PC', role: 'main', slot: 0 },
      joined: [{ id: DESK, name: 'DESK-PC', host_name: 'DESK-PC', address: '192.168.1.23:47130', state: 'connected', since_s: 3600, round_trip_ms: 2.8, devices: 0, slot: 1 },
        { id: COUCH, name: 'COUCH-PC', host_name: 'COUCH-PC', client: true, address: '192.168.1.24:47130', state: 'connected', since_s: 1800, round_trip_ms: 3.4, devices: 0, slot: 2 }],
      disabled: [5],
      cluster: null,
      used_by: [],
      join: { open_s: null, locked_s: null, address: '192.168.1.20', port: 47130 },
    },
    // A keyboard and mouse that move together (docs/quick-switching.md).
    automations: fresh ? [] : [
      { id: '0c0c0c01', name: 'Follow the game', on: true, ask: true, wait_s: 30, on_time_out: 'nothing', undo: true, when: [{ kind: 'program_starts', program: 'eldenring.exe' }], only_if: [], do: [{ kind: 'play_on', devices: ['type:controller'], pc: 'here' }] },
      { id: '0c0c0c02', name: 'Couch mode', on: true, ask: false, wait_s: 30, on_time_out: 'nothing', undo: false, when: [{ kind: 'device_connects', devices: ['type:controller'], room: '0a0a0a01' }], only_if: [{ kind: 'time_between', value: '18:00-23:30' }], do: [{ kind: 'wake', pc: 'room:here' }, { kind: 'play_on', devices: ['it'], pc: 'room:here' }] },
      { id: '0c0c0c03', name: 'Time for bed', on: false, ask: false, wait_s: 30, on_time_out: 'nothing', undo: false, when: [{ kind: 'time', value: '22:30' }], only_if: [{ kind: 'weekday', value: '1,2,3,4,5' }], do: [{ kind: 'notify', value: 'School tomorrow' }] }],
    automation_asks: fresh ? [] : [{ id: '0d0d0d01', automation: '0c0c0c01', pc: DESK, title: 'Follow the game', text: 'Eldenring started on DESK-PC. Play DualSense on DESK-PC.', left_s: 30, does_it: false }],
    automation_runs: fresh ? [] : [
      { at: new Date(Date.now() - 9 * 60000).toISOString(), automation: '0c0c0c02', name: 'Couch mode', why: 'DualSense connected', outcome: 'done', text: 'Play DualSense on GAMING-PC.' },
      { at: new Date(Date.now() - 41 * 60000).toISOString(), automation: '0c0c0c02', name: 'Couch mode', why: 'Xbox Wireless Controller connected', outcome: 'conditions', text: 'Not done: it needs that it is between 18:00 and 23:30.' }],
    console_presets: consolePresets(fresh ? [] : [{ id: '0c0c0c01', name: 'Two on the TV', from: 'switch2', controllers: 2, faces: 'label' }]),
    // As service/src/web/looks.rs tells it.
    looks: fresh ? { nodes: {}, gradients: {} } : { nodes: { [A]: { icon: 'sofa', color: '#f97316' }, [B]: { icon: 'bed', color: '#a855f7' }, [C]: { icon: 'desk', color: '' } },
      gradients: { '4C:B9:9B:11:2A:01': { angle: 135, stops: [{ at: 0, color: '#3b82f6' }, { at: 50, color: '#a855f7' }, { at: 100, color: '#ec4899' }] },
        '04:03:D6:00:00:EC': { angle: 180, stops: [{ at: 0, color: '#0ea5e9' }, { at: 100, color: '#22c55e' }] } } },
    button_profiles: fresh ? [] : [{ id: '0b0b0b01', name: 'Swapped triggers', buttons: { LB: 'LT', LT: 'LB', RB: 'RT', RT: 'RB' }, turbo: {}, macros: {} }, { id: '0b0b0b02', name: 'Farming', buttons: {}, turbo: { A: 10 }, macros: { Y: [{ buttons: ['X'], hold: 50, wait: 100 }, { buttons: ['LB', 'A'], hold: 80, wait: 50 }] } }],
    rooms: fresh ? [] : [{ id: '0a0a0a01', name: 'Living room', inside: null, pc: null, pc_chosen: '' }, { id: '0a0a0a04', name: 'Upstairs', inside: null, pc: null, pc_chosen: '' }, { id: '0a0a0a02', name: 'Bedroom', inside: '0a0a0a04', pc: null, pc_chosen: '' }, { id: '0a0a0a03', name: 'Office', inside: '0a0a0a04', pc: null, pc_chosen: '' }],
    sent_keys: fresh ? [] : [{ id: '7be1d004', name: 'Pause the TV', device: '', device_match: 'type:controller', device_except: [], buttons: ['pad:Back', 'pad:RB'], hold_ms: 0, place: 'tv:5b0e77a1', keys: ['media:00CD'], also: false, complete: true },
      { id: '7be1d005', name: 'Volume knob', device: 'E4:17:D8:30:5B:02', device_match: '', device_except: [], buttons: ['media:00E9'], hold_ms: 0, place: DESK, keys: [], also: false, complete: true }],
    quick_switches: [{ id: '3f0c9a12', name: 'Desk set', device: 'E4:17:D8:30:5B:02', devices: ['E4:17:D8:30:5B:02', 'D3:55:6E:0A:C2:77'], buttons: ['key:E0', 'key:45'], hold_ms: 0, computers: [] },
      { id: '7be21d04', name: 'Any PlayStation pad', device: '', device_match: 'console:playstation', device_except: [], devices: [], buttons: ['pad:Guide', 'pad:Up'], hold_ms: 500, computers: [] }],
    // Upgrading Blueteeth from the window: ?demo&upgradefails shows it failing.
    update: { on: true, current: '0.7.0', available: null, checked: started, error: null, upgrade: { why_not: null, one: null, all: null } },
    shared_identity: SHARED,
    boot_boards: [],
    serial_boards: [{ port: 'COM9', node: null }],
    serial_flash: null,
    esp32_boards: [{ sdk: 'esp32_atom_u', name: 'M5Stack ATOM U (ESP32)', version: '0.11.26' }],
    firmware_available: '0.11.18',
    coverage: fresh ? [] : [
      { id: '0c0c0c01', name: 'Sofa', device: 'Xbox Wireless Controller', at: Date.now() / 1000 - 7200, all_nodes: true, readings: { [A]: -52, [B]: -71 }, place: { floor: '0f0f0f01', x: 240, y: 240 } },
      { id: '0c0c0c02', name: 'Kitchen table', device: 'Xbox Wireless Controller', at: Date.now() / 1000 - 7100, all_nodes: true, readings: { [A]: -74, [B]: -81 }, place: { floor: '0f0f0f01', x: 640, y: -40 } },
      { id: '0c0c0c03', name: 'Balcony', device: 'Xbox Wireless Controller', at: Date.now() / 1000 - 7000, all_nodes: true, readings: { [A]: -90 } },
    ],
    console_names: fresh ? [] : [{ id: '0e0e0e01', name: 'Living room Switch', kind: 'switch2', nodes: [CONSOLE] }],
    // Half metres are 40 (service/config/src/floor_plan.rs).
    floor_plan: fresh ? [] : [
      ['0f0f0f01', { name: 'Ground floor', parts: [{ room: '0a0a0a01', x: 0, y: 0, w: 480, h: 360 }, { room: '0a0a0a01', x: 480, y: 120, w: 160, h: 240 }, { room: '', x: 480, y: -120, w: 320, h: 240 }],
        at: { ['n:' + A]: [80, 60], ['n:' + CONSOLE]: [300, 40], 's:RC5D0E7A21C49B3F': [60, 300], 'p:tv:5b0e77a1': [220, 40], 'p:con:0e0e0e01': [380, 60], 'h:net': [600, 320], 'd:4C:B9:9B:11:2A:01': [240, 220] } }],
      ['0f0f0f02', { name: 'First floor', parts: [{ room: '0a0a0a02', x: 0, y: 0, w: 320, h: 280 }, { room: '0a0a0a03', x: 320, y: 0, w: 320, h: 280 }],
        at: { ['n:' + B]: [60, 60], ['n:' + C]: [560, 60], ['s:' + DESK]: [420, 200], ['s:' + COUCH]: [200, 220] } }]],
    guests: { on: true, can: !fresh, why: fresh ? 'This PC plays no devices, and there’s no other to play on now' : null, types: !fresh, may_add: !asked.has('operator') && !asked.has('readonly') && !asked.has('limited'), most: 4, open_s: null, playing: [] },
    reach: { local: ['192.168.1.0/24'], refused: fresh ? [] : [{ ip: '192.168.20.31', subnet: '192.168.20.0/24', window: false, blocked: false, times: 14, ago_s: 75 }] },
    rebalance: { moving: null, checking: false, last: null, too_old: [], on_wifi: fresh ? [] : ['COUCH-PC'] },
    node_wifi: { saved: { ssid: 'HomeNet', open: false }, client: false, change: null },
    pairing: { scan: null, pair: null },
    tvs: fresh ? [] : [{ id: '5b0e77a1', name: 'Living room TV', kind: 'google', game: false, node: A, bluetooth: 'ready', network: null, way: 'bluetooth', ready: true },
      { id: '91c3d20f', name: 'Bedroom TV', game: false, node: null, bluetooth: null, network: { host: '192.168.1.63', server: 'RC5D0E7A21C49B3F', server_name: 'GAMING-PC', ready: false, problem: 'it doesn’t answer' }, way: null, ready: false }],
    nodes: [
      { serial: A, tv: fresh ? { state: 'none' } : { state: 'ready' }, board: { sdk: 'pimoroni_pico_plus2_w_rp2350', name: 'Pimoroni Pico Plus 2 W', updates: true, sound: true, microphone: true, why: null }, any_console: true, name: 'TV shelf', radio: true, room_wanted: '0a0a0a01', plugged_in: true, link: 'usb', wifi: { configured: false, state: 'not_set', ssid: null, ip: null, rssi: null, net: 'idle' }, wifi_scan: null, firmware: '0.11.18', identity: ident(SHARED, SHARED, 6), bluetooth: { enabled: true, wanted: true, supported: true }, pairing: true, settings: { supported: true, keys: [1, 2, 14, 15, 16, 17], rest_after_s: 30, max_devices: 5, status_light: 'quiet', quiet_light: true, tx_power_dbm: null, light_fitted: { kind: 'ws2812', pins: [16], inverted: false, rgb_order: false }, light_level: 60 }, signal_offset_db: 0, protocol: 1, devices: 4, max_devices: 5, frames_per_s: 212, dropped: 0, round_trip_ms: 1.2, delay: { typical_ms: 1.4, worst_ms: 4.2, from: 'input' }, stutter: null },
      { serial: B, tv: null, any_console: true, name: 'Bedroom', room_wanted: '0a0a0a02', newer_here: { version: '0.11.18', why_not: null }, firmware_available: '0.9.2', held_by: { id: DESK, name: 'DESK-PC' }, plugged_in: true, link: 'wifi', wifi: { configured: true, state: 'connected', ssid: 'HomeNet', ip: '192.168.1.40', rssi: -52, channel: 11, net: 'connected' }, firmware: '0.9.2', bluetooth: { enabled: true, wanted: true, supported: true }, pairing: false, settings: { supported: false, keys: [] }, signal_offset_db: 0, protocol: 1, devices: 2, max_devices: 5, frames_per_s: 139, dropped: 2, round_trip_ms: 6.2, delay: { typical_ms: 8.7, worst_ms: 41.3, from: 'input' }, stutter: { ago_s: 180, length_s: 9.8, stalls: 41, worst_ms: 155.2, cause: 'wifi_scan', ongoing: false } },
      { serial: CONSOLE, tv: { state: 'none' }, pad: { link: null, device: null, known: null }, any_console: true, name: 'Switch', radio: true, room_wanted: '0a0a0a01', plugged_in: true, link: 'wifi', wifi: { configured: true, state: 'connected', ssid: 'HomeNet', ip: '192.168.1.41', rssi: -49, channel: 11, net: 'connected' }, wifi_scan: null, firmware: '0.21.1', identity: ident(SHARED, SHARED, 6), bluetooth: { enabled: true, wanted: true, supported: true }, pairing: true, settings: { supported: true, keys: [1, 2, 3, 17, 18, 19], max_devices: 5, status_light: 'on', quiet_light: true, tx_power_dbm: 3, rest_after_s: 30, usb_port: 'console' }, console_preset: 'switch2', console: { connected: true, on: true, playing: 0, waiting: 0, most: 4 }, signal_offset_db: 0, protocol: 1, devices: 0, max_devices: 5, frames_per_s: 0, dropped: 0, round_trip_ms: 5.1 },
      { serial: C, tv: null, any_console: true, name: 'Office', room_wanted: '0a0a0a03', plugged_in: false, link: 'wifi', last_seen: { at: new Date(Date.now() - 26 * 3600 * 1000).toISOString(), server: 'DESK-PC', this: false, link: 'wifi', where: '192.168.1.60:51234' }, wifi: null, firmware: '0.7.1', bluetooth: { enabled: null, wanted: true, supported: false }, pairing: false, settings: { supported: false, keys: [] }, signal_offset_db: 3, protocol: 1, devices: 0, max_devices: 5, frames_per_s: 0, dropped: 0, round_trip_ms: null, delay: null, stutter: null },
      { serial: E, tv: { state: 'none' }, pad: { link: null, device: null, known: null }, any_console: true, name: 'Garage', switch2_heard: { controller: '98:E2:55:00:00:21', product: 0x2066, model: 'Joy-Con 2 (R)', console: '98:E2:55:00:00:97', rssi: -52 }, radio: true, plugged_in: true, held_by: { id: DESK, name: 'DESK-PC' }, link: 'wifi', wifi: { configured: true, state: 'connected', ssid: 'HomeNet', ip: '192.168.1.43', rssi: -66, net: 'connected' }, wifi_scan: null, firmware: '0.22.0', identity: ident('2C:CF:67:04:B1:3D', '2C:CF:67:04:B1:3D', 2), bluetooth: { enabled: true, wanted: true, supported: true }, pairing: true, settings: { supported: true, keys: [1, 2, 18], max_devices: 8, status_light: 'on', quiet_light: false, tx_power_dbm: null }, signal_offset_db: 0, protocol: 1, devices: 0, max_devices: 8, frames_per_s: 40, dropped: 0, round_trip_ms: 1.1, delay: { typical_ms: 1.3, worst_ms: 3.6, from: 'checks' }, stutter: null },
    ],
    devices: [
      dev('4C:B9:9B:11:2A:01', 'DualSense', { family: 'DualSense Wireless Controller', vendor_id: 0x054c, product_id: 0x0ce6, busid: '1-2', rssi: -52, battery: 80, last_battery: { percent: 80, ago_s: 4, left_s: 29000 }, reports_per_s: 250, latency_ms: 0.8, settings: { name: null, presentation: 'native', player: '1', joycon: 'pair', color: '#3b82f6' } }),
      dev('04:03:D6:00:00:EC', 'Joy-Con (L)', { label: 'Joy-Con (L) + (R)', family: 'Switch Pro Controller, from Joy-Con', pair_with: '58:2F:40:00:00:D3', rssi: -63, battery: 55, settings: { name: null, presentation: 'native', player: 'auto', joycon: 'pair', joycon_partner: '', handoff: 'default', color: '#0ea5e9' } }),
      // The right half dropped and came back through the Bedroom node: still one pair.
      dev('58:2F:40:00:00:D3', 'Joy-Con (R)', { node: B, label: 'Joy-Con (L) + (R)', family: 'Switch Pro Controller, from Joy-Con', busid: '1-1', pair_with: '04:03:D6:00:00:EC', rssi: -66, battery: 60, settings: { name: null, presentation: 'native', player: 'auto', joycon: 'pair', joycon_partner: '', handoff: 'default', color: '#ef4444' } }),
      // Plays on the desk PC (several Blueteeth computers).
      dev('E4:17:D8:30:5B:02', 'TH80 keyboard', { family: 'Keyboard', kind: 'keyboard', identify: false, transport: 'le', rssi: -58, reports_per_s: 12, settings: { name: null, presentation: 'native', player: 'auto', joycon: 'pair', computer: DESK, handoff: 'never' } }),
      dev('7C:BB:8A:44:90:13', 'Xbox Wireless Controller', { node: B, held_by: { id: DESK, name: 'DESK-PC' }, family: 'Xbox controller', transport: 'le', rssi: -77, battery: 45, reports_per_s: 125, latency_ms: 1.1, busid: '2-1', settings: { name: null, presentation: 'native', player: '3', joycon: 'pair' },
        room: { node: B, node_name: 'Bedroom', why: 'the node it used last; TV shelf wasn\'t better by the margin', ago_s: 340, last: B, margin_db: 6, unheard: [],
          readings: [{ node: A, node_name: 'TV shelf', dbm: -74, corrected: -74, skipped: null }, { node: B, node_name: 'Bedroom', dbm: -77, corrected: -77, skipped: null }, { node: E, node_name: 'Garage', dbm: -90, corrected: -90, skipped: 'full' }] },
        room_events: [{ kind: 'connect_failed', node: E, node_name: 'Garage', rssi: null, seconds: null, status: 'the node is full', ago_s: 900 }] }),
      dev('D3:55:6E:0A:C2:77', 'MX Master 3S', { node: B, family: 'Mouse', kind: 'mouse', identify: false, transport: 'le', rssi: -61, reports_per_s: 90,
        room: { node: B, node_name: 'Bedroom', why: 'strongest signal', ago_s: 120, last: A, margin_db: 6, unheard: [{ node: E, node_name: 'Garage', why: "didn't hear it" }],
          readings: [{ node: A, node_name: 'TV shelf', dbm: -71, corrected: -71, skipped: null }, { node: B, node_name: 'Bedroom', dbm: -58, corrected: -58, skipped: null }] },
        room_events: [{ kind: 'handoff', node: A, node_name: 'TV shelf', rssi: -82, seconds: 30, status: null, ago_s: 125 }] }),
      dev('5C:FB:7C:10:42:9D', 'WH-1000XM4', { family: 'sound card', kind: 'audio', identify: false, busid: '1-5', rssi: -56, reports_per_s: 0, latency_ms: null, sound: { rate: 48000, stereo: true, kbit_s: 357, volume: 45, state: 'playing', waiting_ms: 82, missing: 2, late: 0, empty: 1, microphone: asked.has('linux') ? 'open' : 'closed', microphone_why: null },
        switched_on: { node: A, node_name: 'TV shelf', now: false, at: Math.round(Date.now() / 1000) - 5400 },
        settings: { name: null, presentation: 'native', player: 'auto', joycon: 'pair', sound: 'normal', microphone: asked.has('linux') } }),
      // Pinned to 4 and asleep: its slot is held for it.
      dev('B8:78:26:5F:11:90', 'Switch 2 Pro Controller', { connected: false, last_battery: { percent: 65, ago_s: 7800, left_s: 93600 }, node: null, family: 'Switch Pro Controller', latency_ms: null, reports_per_s: 0, settings: { name: null, presentation: 'native', player: '4', joycon: 'pair', joycon_partner: '' } }),
      dev('00:22:D7:7E:41:AA', 'Wii U Pro Controller', { connected: false, node: null, family: 'Wii U Pro Controller', reports_per_s: 0, latency_ms: null, settings: { name: null, presentation: 'xbox360', player: 'auto', joycon: 'pair' } }),
      dev('A4:11:62:09:3C:5D', 'DualShock 4', { connected: false, last_battery: { percent: 10, ago_s: 260000, left_s: 2700 }, charge: { day: 20819, weekday: new Date(Date.now() + 864e5).getDay() === 0 ? 6 : new Date(Date.now() + 864e5).getDay() - 1, usual_s: 7200 }, node: null, family: 'DualShock 4', reports_per_s: 0, latency_ms: null }),
      dev('98:B6:E9:3C:11:0F', 'Joy-Con (R)', { connected: false, node: null, family: 'Switch Pro Controller, from Joy-Con', reports_per_s: 0, latency_ms: null }),
    ],
    players: { slots: 4, on_leave: 'keep', pinned_away: 'hold', assigned: {}, names: {}, live: {}, unnumbered: [] },
  };
  if (fresh) Object.assign(state, { nodes: [], devices: [], quick_switches: [], shared_identity: null, serial_boards: [] });
  const accounts = [{ user: 'ana', created: 1797000000 }];
  // The software node's adapters page (GET /adapters): one adapter Windows still uses.
  const adapters = { supported: true, system: 'Windows', adapters: [{ key: '0a1b2c3d4e5f', description: 'Bluetooth Radio', ready: false, driver: 'BTHUSB', used: false, plugged_in: true }], job: null };
  // The other server's (GET /computers/<id>/adapters): one it runs as a node.
  const otherAdapters = { supported: true, system: 'Linux', adapters: [{ key: 'b1c2d3e4f5a6', description: 'TP-Link UB500 Adapter', ready: true, driver: 'btusb', used: true, stopped: false, node: null, status: 'running', plugged_in: true }], job: null };
  const settings = {
    general: { autostart: true, open_on_start: 'first_run', window: 'app', reuse_window: true, theme: 'dark', notifications: { on: false, connections: false, battery: false, charge: false, update_failed: false, service_stopped: false, sign_ins: false, new_version: false }, check_updates: true, update_channel: 'release' },
    controllers: { presentation: 'native', nintendo_layout: 'label', joycon: 'pair', deadzone: 0, rumble: 100, battery_warning: 20, idle_minutes: 15, player_colours: {}, touchpad: { computer: 'mouse', console: 'stick', sensitivity: { mouse: 50, stick: 50, swipes: 50 }, glide: 0, corners: { top_left: 'Back', top_right: 'Share', bottom_left: 'Back', bottom_right: 'Share' }, swipes: { up: 'Up', down: 'Down', left: 'Left', right: 'Right' } } },
    players: { slots: 4, on_leave: 'keep', pinned_away: 'hold' },
    quick_popup: { show_on: 'all', computers: [], corner: 'top' },
    pairing: { scan_seconds: 20, bootsel_pairing: true, unknown: 'refuse', search_node: '' },
    roaming: { by_signal: true, window_ms: 150, weak_wait_ms: 1500, weak_wait_dbm: -75, margin_db: 6, prefer_last: true, weak_dbm: -85, check_ms: 1500, deny_s: 10, handoff: false, handoff_dbm: -80, handoff_s: 3, handoff_cooldown_s: 30, handoff_mice: true, handoff_keyboards: true, handoff_controllers: true, handoff_other: true, less_busy: true, crowded_percent: 50, grace_s: 5, wired_controllers: false, wired_controllers_dbm: -75, wired_mice: false, wired_mice_dbm: -75, wired_keyboards: false, wired_keyboards_dbm: -75, wired_other: false, wired_other_dbm: -75 },
    computers: { default: 'this', when_away: 'fallback' },
    network: { wifi_nodes: false, discovery: 'mdns', port: 47130, keep_devices_s: 5, latency_warn_ms: 15, lan_window: false, only_local: true, allow_subnets: [], block_subnets: [], quiet_wifi: false, rebalance: false, rebalance_by: ['path', 'cable', 'play', 'online', 'even'], phone_controllers: true, operators_add_phones: false },
    advanced: { usbip_port: 3240, window_port: 47800, passthrough: ['054C:0CE6'], read_reports: true, log_detail: 'normal', keep_logs_days: 7, firmware_file: '', update_url: '', tray_only: true, window_files: '', developer: false, progress_url: '' },
    mqtt: { enabled: true, host: 'homeassistant.local', port: 1883, tls: false, ca_file: '', username: 'blueteeth', base_topic: 'blueteeth', discovery: true, discovery_prefix: 'homeassistant' },
    access: { local: { on: false }, oidc: { on: false, name: '', issuer: '', client_id: '', allowed: [] }, ldap: { on: false, name: '', url: '', user_dn: '', search_base: '', ca_file: '', allowed: [] }, roles: { admins: [], operators: [] } },
  };
  const ago = (min, s = 0) => new Date(Date.now() - (min * 60 + s) * 1000).toISOString();
  const log = [
    [3, 'info', 'Service', 'Blueteeth service started.'],
    [3, 'info', 'TV shelf', 'Node ready: firmware 0.7.1, shared Bluetooth address.'],
    [3, 'info', 'Bedroom', 'Node ready: firmware 0.5.1, shared Bluetooth address.'],
    [3, 'info', 'Service', 'usbip-win2 found. Listening on 127.0.0.1:3240 and :47800.'],
    [2, 'info', 'TV shelf', 'DualSense connected. Presented as DualSense, player 1 (pinned).'],
    [2, 'info', 'TV shelf', 'TH80 keyboard connected.'],
    [2, 'info', 'Bedroom', 'MX Master 3S connected (the node it used last; TV shelf within 6 dB).'],
    [1, 'error', 'Office', 'Node unplugged. Its devices: none connected.'],
    [1, 'info', 'TV shelf', 'DualSense battery 20 %, charging.'],
    [1, 'info', 'TV shelf', 'Joy-Con (L) connected.'],
    [1, 'info', 'TV shelf', 'Joy-Con (R) connected.'],
    [1, 'info', 'Bedroom', 'Joy-Con (R) connected again through Bedroom; together with Joy-Con (L) on TV shelf again.'],
    [0, 'info', 'Service', 'Joy-Con (L) and Joy-Con (R) merged as one Pro Controller, player 2.'],
    [0, 'warn', 'TV shelf', 'Xbox Wireless Controller: link -83 dBm for 1.5 s, let go. Refusing it here for 10 s.'],
    [0, 'info', 'Bedroom', 'Xbox Wireless Controller connected (−62 dBm; TV shelf −71). Presented as Xbox controller, player 3.'],
  ].map(([m, level, source, text], i) => ({ seq: i + 1, time: ago(m * 20 / 3 + 1, -i), level, source, text }));

  const isMouseKb = (d) => d.kind === 'audio' || /keyboard|mouse|master/i.test(d.family + ' ' + d.name);
  const joySide = (d) => { const m = /^Joy-Con (?:2 )?\((L|R)\)/.exec(d.name || ''); return m ? (m[1] === 'L' ? 'left' : 'right') : null; };
  // Joy-Con pairs as the service makes them (profile/switch/partners.rs), through any node: a chosen
  // partner first (a choice works both ways), then the last partner, then the most recently
  // connected waiting half (here: the later in the list).
  function pairJoycons() {
    const joys = state.devices.filter(joySide);
    const last = {};
    for (const d of joys) if (d.pair_with) last[d.address] = d.pair_with;
    for (const d of joys) d.pair_with = null;
    const live = joys.filter((d) => d.connected && d.settings.joycon === 'pair');
    const fits = (a, b) => joySide(a) !== joySide(b) && !a.pair_with && !b.pair_with;
    const join = (a, b) => { a.pair_with = b.address; b.pair_with = a.address; };
    for (const d of live) {
      const p = live.find((x) => x.address === d.settings.joycon_partner);
      if (p && fits(d, p) && (!p.settings.joycon_partner || p.settings.joycon_partner === d.address)) join(d, p);
    }
    for (const d of live) {
      if (d.pair_with || d.settings.joycon_partner || live.some((y) => y.settings.joycon_partner === d.address)) continue;
      const ok = live.filter((x) => fits(d, x) && !x.settings.joycon_partner && !live.some((y) => y !== d && y.settings.joycon_partner === x.address));
      const pick = ok.find((x) => x.address === last[d.address]) || ok[ok.length - 1];
      if (pick) join(d, pick);
    }
    let next = 30;
    for (const d of joys) {
      const mate = d.pair_with && state.devices.find((x) => x.address === d.pair_with);
      const right = mate && joySide(d) === 'left' ? mate : d, left = right === d ? mate : d;
      d.label = right.settings.name || left?.settings.name || (mate ? (/^Joy-Con 2/.test(d.name + mate.name) ? 'Joy-Con 2 (L) + (R)' : 'Joy-Con (L) + (R)') : d.name);
      if (d.connected && !d.busid) d.busid = '1-' + next++;
      if (mate && joySide(d) === 'left') d.busid = mate.busid;
      if (!d.connected) d.busid = null;
      d.joycon = { side: joySide(d), choices: joys.filter((x) => joySide(x) !== joySide(d)).map((x) => ({ address: x.address, name: x.settings.name || x.name, connected: x.connected })) };
    }
  }
  // Player slots as the service gives them (service/devices/src/players.rs): pinned devices own their
  // slot; Auto ones keep theirs, or take the lowest free one in connect order; `close` moves Auto
  // players down into gaps; `hold` keeps an away pinned device's slot empty, `lend` doesn't.
  // A Joy-Con pair (one bus ID) is one player; keyboards and mice are none.
  const tables = {};
  function settlePlayers() {
    state.players_on = {};
    for (const p of state.computers.joined) state.players_on[p.id] = settleOn(p.id);
    state.players = settleOn(null);
  }
  function settleOn(pc) {
    const table = (tables[pc] ||= { players: [], next: 0 });
    const me = pc || state.computers.this.id;
    const given = (d) => d?.settings.player_on?.[me] || d?.settings.player;
    const { slots, on_leave, pinned_away } = settings.players;
    const byAddr = (a) => state.devices.find((x) => x.address === a);
    const pinOf = (a) => { const n = Number(given(byAddr(a))); return n >= 1 && n <= slots ? n : null; };
    const groups = [], bus = {};
    for (const d of state.devices) {
      if (!d.connected || isMouseKb(d) || (d.plays_on || null) !== pc) continue;
      if (d.busid && bus[d.busid] != null) groups[bus[d.busid]].push(d.address);
      else { if (d.busid) bus[d.busid] = groups.length; groups.push([d.address]); }
    }
    const old = table.players, players = [];
    for (const g of groups) {
      const i = old.findIndex((p) => g.some((a) => p.members.includes(a)));
      let p;
      if (i >= 0) { p = old.splice(i, 1)[0]; p.members = p.members.filter((a) => g.includes(a)).concat(g.filter((a) => !p.members.includes(a))); }
      else p = { members: g.slice(), order: table.next++, slot: null };
      players.push(p);
    }
    players.sort((a, b) => a.order - b.order);
    table.players = players;
    const taken = [], pinned = new Set();
    for (const p of players) {
      const pins = p.members.map(pinOf).filter(Boolean);
      const n = pins.length ? Math.min(...pins) : null;
      if (n && !taken[n]) { taken[n] = true; p.slot = n; pinned.add(p); }
    }
    const live = new Set(players.flatMap((p) => p.members));
    const away = {};
    for (const d of state.devices) { const n = pinOf(d.address); if (n && !live.has(d.address)) away[n] = d.address; }
    if (pinned_away !== 'lend') for (const n of Object.keys(away)) taken[n] = true;
    const open = taken.slice();
    for (const p of players) {
      if (pinned.has(p)) continue;
      if (p.slot && p.slot <= slots && !taken[p.slot]) taken[p.slot] = true; else p.slot = null;
    }
    for (const p of players) {
      if (pinned.has(p) || p.slot) continue;
      for (let n = 1; n <= slots; n++) if (!taken[n]) { taken[n] = true; p.slot = n; break; }
    }
    if (on_leave === 'close') {
      const autos = players.filter((p) => !pinned.has(p) && p.slot).sort((a, b) => a.slot - b.slot);
      const free = [];
      for (let n = 1; n <= slots; n++) if (!open[n]) free.push(n);
      autos.forEach((p, i) => { p.slot = free[i]; });
    }
    const label = (a) => { const d = byAddr(a); return d ? d.label || d.settings.name || d.name : a; };
    const pl = { slots, on_leave, pinned_away, assigned: {}, names: {}, live: {}, unnumbered: [] };
    for (let n = 1; n <= slots; n++) {
      const pin = state.devices.find((d) => given(d) === String(n));
      pl.assigned[n] = pin ? pin.address : null;
      if (pin) pl.names[n] = pin.settings.name || pin.name;
      const p = players.find((x) => x.slot === n);
      if (p) {
        const isPinned = p.members.some((a) => pinOf(a) === n);
        pl.live[n] = { address: p.members[0], addresses: p.members.slice(), name: label(p.members[0]), connected: true, pinned: isPinned, held: false,
          lent_by: !isPinned && pinned_away === 'lend' && away[n] ? away[n] : null };
      } else if (away[n] && pinned_away !== 'lend') {
        pl.live[n] = { address: away[n], addresses: [away[n]], name: label(away[n]), connected: false, pinned: true, held: true, lent_by: null };
      } else pl.live[n] = null;
    }
    pl.unnumbered = players.filter((p) => !p.slot).map((p) => ({ address: p.members[0], name: label(p.members[0]), connected: true }));
    for (const d of state.devices) if ((d.plays_on || null) === pc) d.player_slot = players.find((p) => p.members.includes(d.address))?.slot || null;
    return pl;
  }
  const tvNames = { google: 'Google TV', apple: 'Apple TV', samsung: 'Samsung TV', lg: 'LG TV', hisense: 'Hisense TV', roku: 'Roku', firetv: 'Fire TV' };
  let demoTv = null; // the box being paired over the network
  // Where each connected device plays (service/cluster/src/computers): its own `computer` setting, else the default;
  // a computer that's away has its devices play here (fallback) or nowhere (wait).
  function routeDevices() {
    const c = state.computers;
    for (const d of state.devices) {
      if (!('computer' in d.settings)) d.settings.computer = 'default';
      const want = d.settings.computer === 'default' ? (d.phone ? 'this' : settings.computers.default) : d.settings.computer;
      const peer = want !== 'this' && c.joined.find((x) => x.id === want);
      d.plays_on = null; d.waiting = false; d.plays_on_name = null;
      const box = state.nodes.find((n) => want === 'node:' + n.serial && n.console?.connected && !d.held_by);
      const tv = state.tvs.find((t) => want === 'tv:' + t.id);
      if (d.connected && tv) { d.plays_on = want; d.plays_on_name = tv.name; d.waiting = !tv.ready; d.busid = null; }
      d.console_node = null;
      // A console reached both ways (service/src/web/console_ways.rs).
      const both = state.console_names.find((c) => c.usb?.length && c.nodes.some((s) => want === 'node:' + s));
      if (d.connected && both) {
        const own = want.slice(5), pad = state.nodes.find((n) => n.serial === own), dock = state.nodes.find((n) => both.usb.includes(n.serial) && n.console?.connected);
        Object.assign(d, { plays_on: want, plays_on_name: both.name, console_node: dock && !(both.bluetooth_first && pad?.pad?.link === 'connected') ? dock.serial : own });
      } else if (d.connected && box) { d.plays_on = want; d.plays_on_name = box.name; }
      if (!d.connected || !peer) continue;
      if (peer.state === 'connected') d.plays_on = peer.id;
      else if (settings.computers.when_away === 'wait') { d.plays_on = peer.id; d.waiting = true; }
      if (d.plays_on) { d.plays_on_name = peer.name; d.busid = null; }
    }
    for (const n of state.nodes) {
      const here = state.devices.filter((d) => (d.console_node || (d.plays_on || '').slice(5)) === n.serial);
      n.console_shows = consoleShows(state.console_presets.find((p) => p.id === n.console_preset) || state.console_presets[0], n.console_own);
      const most = n.console_shows.controllers;
      here.forEach((d, i) => { d.console_full = i >= most; });
      if (n.console) Object.assign(n.console, { most, playing: Math.min(most, here.length), waiting: Math.max(0, here.length - most) });
    }
    for (const p of c.joined) p.devices = state.devices.filter((d) => d.plays_on === p.id && !d.waiting).length;
    c.this.role = c.joined.length && c.used_by.length ? 'both' : c.joined.length ? 'main' : c.used_by.length ? 'joined' : 'alone';
  }
  const versions = {}; // by server id, once upgraded
  const away = {}; // what moved off a server that plays no devices, by its id
  // Which room everything is in, as service/src/web/places.rs tells it.
  const serverRooms = { RC5D0E7A21C49B3F: '0a0a0a01', [COUCH]: '0a0a0a02' };
  function inRooms() {
    const real = (id) => state.rooms.find((r) => r.id === id) || null;
    const put = (x, id) => { const r = real(id); x.room_id = r ? r.id : null; x.room_name = r ? r.name : null; };
    for (const m of state.computers.cluster?.members || []) { put(m, serverRooms[m.id]); m.can_wake = true; m.wifi = m.id === COUCH; m.sees_programs = m.id !== COUCH; }
    for (const n of state.nodes) put(n, n.room_wanted);
    for (const d of state.devices) put(d, d.connected ? state.nodes.find((n) => n.serial === d.node)?.room_id : d.settings.room);
    // Each before those in it, as rooms_in_order.
    const below = (id) => state.rooms.filter((r) => r.inside === id).flatMap((r) => [r, ...below(r.id)]);
    state.rooms = below(null);
    for (const r of state.rooms) {
      const there = Object.keys(serverRooms).filter((id) => serverRooms[id] === r.id);
      r.pc = there.includes(r.pc_chosen) ? r.pc_chosen : there.length === 1 ? there[0] : there.length ? null : real(r.inside)?.pc || null;
    }
  }
  // The cluster as the service shows it (service/cluster/src/computers/cluster.rs cluster_json).
  function ran(ask, outcome, text) {
    state.automation_asks = state.automation_asks.filter((x) => x !== ask);
    state.automation_runs.unshift({ at: new Date().toISOString(), automation: ask.automation, name: ask.title, why: 'Eldenring started on DESK-PC', outcome, text });
  }
  function clusterView() {
    const c = state.computers;
    const print = (n) => (n * 2654435761 >>> 0).toString(16).padStart(8, '0') + '5a3c91e0';
    const members = [{ id: c.this.id, name: c.this.name, host_name: c.this.host_name || c.this.name, this: true, role: 'server', slot: c.this.slot, state: 'this', address: null, round_trip_ms: null, version: versions[c.this.id] || '0.7.0', paused: !!c.this.paused, plays_devices: !c.this.idle, unfit: false, moved_away: c.this.moved_away }]
      .concat(c.joined.map((p) => ({ id: p.id, name: p.name, host_name: p.host_name || p.name, this: false, role: p.client ? 'client' : 'server', slot: p.slot ?? null, state: p.state, address: p.address, host: p.host ?? null, round_trip_ms: p.round_trip_ms, version: p.state === 'connected' ? versions[p.id] || '0.7.0' : null, paused: !!p.paused, plays_devices: !p.idle, unfit: false, moved_away: p.moved_away })));
    const slots = Array.from({ length: 8 }, (_, n) => {
      const servers = members.filter((m) => m.slot === n).map((m) => m.name);
      const state = servers.length || (n === 7 && c.joined.length) ? 'in_use' : c.disabled.includes(n) ? 'disabled' : 'empty';
      return { slot: n, state, fingerprint: state === 'empty' ? null : print(n + 1), servers };
    });
    const in_cluster = c.joined.length > 0;
    return { members, slots, shared_slot: in_cluster ? 7 : null, removed: false, in_cluster, per_server: in_cluster ? perServerView() : null };
  }
  // Clusters: settings that can differ per server (sharing.rs LOCAL): a cluster default, and each server's own.
  const PER_SERVER = ['general/autostart', 'general/open_on_start', 'general/window', 'general/reuse_window', 'general/theme', 'general/notifications/on', 'general/notifications/connections', 'general/notifications/battery', 'general/notifications/update_failed', 'general/notifications/service_stopped', 'general/notifications/sign_ins', 'general/notifications/new_version', 'general/check_updates', 'general/update_channel',
    'network/wifi_nodes', 'network/discovery', 'network/port', 'network/lan_window', 'network/only_local', 'network/allow_subnets', 'network/block_subnets', 'network/quiet_wifi', 'network/phone_controllers', 'network/operators_add_phones', 'advanced/usbip_port', 'advanced/window_port',
    'advanced/log_detail', 'advanced/keep_logs_days', 'advanced/update_url', 'advanced/tray_only'];
  const perServer = { defaults: {}, servers: { [DESK]: { 'general/theme': 'light', 'advanced/keep_logs_days': 30 } } };
  const at = (path) => path.split('/').reduce((o, k) => o?.[k], settings);
  const putAt = (path, v) => { const ks = path.split('/'); ks.slice(0, -1).reduce((o, k) => o[k], settings)[ks.at(-1)] = v; };
  function perServerView() {
    for (const f of PER_SERVER) if (!(f in perServer.defaults)) perServer.defaults[f] = at(f);
    return { fields: PER_SERVER, defaults: { ...perServer.defaults }, servers: JSON.parse(JSON.stringify(perServer.servers)) };
  }
  const freeSlot = () => { const used = [state.computers.this.slot, ...state.computers.joined.map((p) => p.slot)]; for (let n = 0; n < 8; n++) if (!used.includes(n) && !state.computers.disabled.includes(n)) return n; return null; };

  // As last_paths.rs: where each device was, for while it's asleep.
  const wasAt = { 'B8:78:26:5F:11:90': [A, 'RC5D0E7A21C49B3F', 7800], '00:22:D7:7E:41:AA': [B, DESK, 90000], 'A4:11:62:09:3C:5D': [A, 'tv:5b0e77a1', 260000] };
  function lastPaths() {
    const nodeOf = (s) => state.nodes.find((x) => x.serial === s);
    for (const d of state.devices) {
      const n = d.connected && nodeOf(d.via?.node || d.node);
      if (n) wasAt[d.address] = [n.serial, d.plays_on || d.held_by?.id || state.computers.this.id, 0];
      const [node, plays_on, ago_s] = wasAt[d.address] || [];
      d.last_path = !d.connected && node ? { node, server: nodeOf(node)?.held_by?.id || state.computers.this.id, plays_on, transport: d.transport, ago_s } : null;
    }
  }
  function recompute() {
    // Over Settings' latency warning (devtools.rs latency_warning).
    state.guests.on = settings.network.phone_controllers;
    state.guests.may_add = state.lan?.role === 'operator' ? settings.network.operators_add_phones : state.guests.may_add;
    if (!state.guests.on) { state.guests.playing = []; state.guests.open_s = null; state.devices = state.devices.filter((d) => !d.phone); }
    state.wifi_quiet = { state: settings.network.quiet_wifi ? 'holding' : 'off', error: null };
    for (const n of state.nodes) n.latency_warning = n.round_trip_ms != null && n.round_trip_ms > settings.network.latency_warn_ms;
    pairJoycons();
    routeDevices();
    settlePlayers();
    lastPaths();
    for (const n of state.nodes) n.devices = state.devices.filter((d) => d.connected && d.node === n.serial).length;
    // As busy.rs works it out.
    for (const n of state.nodes) {
      const on = n.plugged_in ? state.devices.filter((d) => d.connected && d.node === n.serial) : [];
      n.busy = Math.min(100, Math.round(on.reduce((ms, d) => ms + 20 + d.reports_per_s * (d.transport === 'le' ? 0.7 : 1.25) + (d.sound?.state === 'playing' ? 300 : 0), n.pad?.link === 'connected' ? 150 : 0) / 10));
    }
    // "Reconnect Bluetooth" needs the device's node on firmware 0.11.1 (DEV_DROP, tunnel §16).
    for (const d of state.devices) {
      const n = d.connected && state.nodes.find((x) => x.serial === d.node && x.plugged_in);
      const v = n ? (n.firmware || '0.0.0').split('.').map(Number) : [0, 0, 0];
      d.reconnect_bluetooth = v[0] * 1e6 + v[1] * 1e3 + v[2] >= 11001;
    }
    // Moving mid-session (rooms.rs decorate_rooms): the main switch, the device's own choice, then its kind's switch;
    // connected 0.11 nodes before 0.11.18 move every device whatever its kind.
    const r = settings.roaming;
    const kindOn = { mouse: r.handoff_mice, keyboard: r.handoff_keyboards, controller: r.handoff_controllers, other: r.handoff_other };
    const older = state.nodes.filter((n) => { const v = (n.firmware || '0.0.0').split('.').map(Number); const at = v[0] * 1e6 + v[1] * 1e3 + v[2]; return n.plugged_in && at >= 11000 && at < 11018; }).map((n) => n.name);
    for (const d of state.devices) {
      const choice = d.settings.handoff || 'default';
      const known = d.kind in kindOn;
      d.moving = { moves: !!r.handoff && known && choice !== 'never' && (choice === 'always' || kindOn[d.kind] !== false), older_nodes: older };
    }
  }
  recompute();

  // A new board turns up in boot mode a few seconds in, for the Firmware page's Flash Blueteeth.
  setTimeout(() => { state.boot_boards.push({ drive: 'E', board: 'RP2350', state: 'ready', error: null, serial: null, version: null }); }, 4000);

  // Signal readings (LINK_QUALITY): once a second for each connected device, only from nodes on 0.9.5 or later.
  // The Xbox controller was in the Living room until 5 minutes ago; it's now on the Bedroom node, which is
  // still on 0.9.2 and so sends none until it's updated under Nodes → Set up and update.
  const WINDOW = 10 * 60 * 1000;
  const sig = {}; // address -> [{ t, v, node }]
  const base = {}; // address -> the dBm its readings wander around
  const fwNum = (fw) => { const v = (fw || '0.0.0').split('.').map(Number); return v[0] * 1e6 + v[1] * 1e3 + v[2]; };
  const reports = (serial) => { const n = state.nodes.find((x) => x.serial === serial); return !!(n && n.plugged_in && fwNum(n.firmware) >= 9005); };
  function seedSignal() {
    const now = Date.now();
    for (const d of state.devices) {
      if (typeof d.rssi === 'number') base[d.address] = d.name === 'Xbox Wireless Controller' ? -64 : d.rssi;
      const a = (sig[d.address] = []);
      if (d.name === 'Xbox Wireless Controller') {
        for (let i = 600; i > 300; i--) a.push({ t: now - i * 1000, v: Math.round(-58 - ((600 - i) / 300) * 26 + Math.sin(i * 1.7) * 2), node: A });
      } else if (d.connected && reports(d.node) && base[d.address] != null) {
        for (let i = 600; i > 0; i--) a.push({ t: now - i * 1000, v: Math.round(base[d.address] + Math.sin(i / 40 + base[d.address]) * 4 + Math.sin(i * 1.3) * 1.5), node: d.node });
      }
    }
  }
  function readSignal() {
    const now = Date.now();
    for (const d of state.devices) {
      const a = (sig[d.address] ||= []);
      if (d.connected && reports(d.node) && base[d.address] != null) {
        const last = a.length && a[a.length - 1].node === d.node ? a[a.length - 1].v : base[d.address];
        const v = Math.max(-95, Math.min(-35, Math.round(last + (base[d.address] - last) * 0.1 + (Math.random() - 0.5) * 4)));
        a.push({ t: now, v, node: d.node });
        d.rssi = v;
      } else d.rssi = null;
      while (a.length && now - a[0].t > WINDOW) a.shift();
    }
  }
  seedSignal();
  readSignal();

  const clone = (x) => JSON.parse(JSON.stringify(x));
  const inputs = {};
  // What Rebalance would do (rebalance.rs planned).
  function rebalancePlan() {
    const plan = { moves: [], later: [], stays: [] }, me = state.computers.this.id;
    for (const n of state.nodes.filter((x) => x.plugged_in)) {
      const from = n.held_by?.id || me, to = from === DESK ? me : DESK;
      if (n.link !== 'wifi') plan.stays.push({ serial: n.serial, why: 'usb' });
      else if (n.home) plan.stays.push({ serial: n.serial, why: 'home' });
      else if (n.serial === E && from === DESK) plan.moves.push({ serial: n.serial, from, to, why: 'its devices play there most' });
      else if (n.serial === B && from === DESK) plan.later.push({ serial: n.serial, from, to, why: 'the way through there is more direct and stable' });
      else if (n.console?.playing) plan.later.push({ serial: n.serial, from, to, why: 'it has fewer nodes' });
      else plan.stays.push({ serial: n.serial, why: 'best' });
    }
    return plan;
  }
  // The state as the service gives it: a device playing here through another server's node has the link to that server
  // as its node, and `via` says which node it is (service/src/web/computers.rs merge_remote).
  function shownState() {
    const st = clone(state);
    for (const d of st.devices) {
      const holder = d.connected && !d.held_by && !d.plays_on && st.nodes.find((n) => n.serial === d.node)?.held_by;
      if (holder) { d.via = { node: d.node, server: holder.name }; d.node = holder.id; }
    }
    // As service/src/web/limited.rs, near enough.
    if (st.lan?.role === 'limited') {
      st.update = {}; st.pairing = { scan: null, pair: null, asks: [] };
      for (const k of ['forgotten', 'boot_boards', 'serial_boards', 'esp32_boards', 'automations', 'automation_asks', 'automation_runs']) st[k] = [];
      delete st.wifi_quiet; delete st.security;
      st.computers.join = {}; st.computers.cluster.slots = []; delete st.computers.cluster.per_server;
      for (const n of st.nodes) { n.settings = { usb_port: n.settings?.usb_port }; if (n.pad) n.pad = { link: n.pad.link }; n.pairing = false; delete n.wifi; delete n.wifi_scan; }
      delete st.node_wifi;
    }
    return st;
  }
  const subs = { state: [], log: [] };
  let timer = null;
  state.computers.cluster = clusterView();

  function tick() {
    for (const a of state.automation_asks) a.left_s -= 1;
    for (const a of state.automation_asks.filter((x) => x.left_s <= 0)) ran(a, 'unanswered', 'Nobody answered. Play DualSense on DESK-PC.');
    readSignal();
    scanTick();
    for (const n of state.nodes) if (n.plugged_in) n.frames_per_s = Math.round((n.frames_per_s + (Math.random() - 0.5) * 8) * 10) / 10;
    const join = state.computers.join;
    if (join.open_s) join.open_s -= 1;
    if (state.guests.open_s) state.guests.open_s -= 1;
    if (join.open_s === 0) join.open_s = null;
    if (join.locked_s) join.locked_s = join.locked_s > 1 ? join.locked_s - 1 : null;
    state.computers.cluster = clusterView();
    for (const p of state.computers.joined) {
      p.since_s += 1;
      if (p.state === 'connecting' && p.since_s >= 2) { p.state = 'connected'; p.since_s = 0; recompute(); }
      if (p.state === 'connected') p.round_trip_ms = Math.round((2.8 + (Math.random() - 0.5)) * 10) / 10;
    }
    inRooms();
    subs.state.forEach((f) => f(shownState()));
  }

  // ---------- pairing (tunnel §12) ----------
  // Devices "in pairing mode" nearby: each is heard `at` seconds into a scan, with a signal wandering around `base`
  // (weaker on nodes further away). The keyboard asks for a passkey to be typed on it, the remote for a number to
  // be confirmed.
  const FAKE = [
    { address: '98:B6:E9:3C:51:7C', name: 'Pro Controller', transport: 'classic', kind: 'gamepad', cod: 0x002508, app: 0, base: -52, at: 1, nameAt: 3 },
    { address: 'A0:AB:51:62:0E:13', name: 'DualSense Wireless Controller', transport: 'classic', kind: 'gamepad', cod: 0x002508, app: 0, base: -66, at: 2 },
    { address: 'F4:0E:22:7A:90:C1', name: 'Keychron K3', transport: 'le', kind: 'keyboard', cod: 0, app: 0x03C1, base: -58, at: 3, prompt: 'display' },
    { address: 'C8:3F:26:11:4D:E2', name: 'MX Anywhere 3', transport: 'le', kind: 'mouse', cod: 0, app: 0x03C2, base: -71, at: 4 },
    { address: '2C:54:91:6B:E7:30', name: 'TV remote', transport: 'le', kind: 'other', cod: 0, app: 0x0180, base: -62, at: 5, prompt: 'confirm' },
    { address: '5C:FB:7C:88:21:0A', name: 'JBL Flip 5', transport: 'classic', kind: 'audio', cod: 0x240414, app: 0, base: -64, at: 6, noRssi: true },
    { address: '7A:31:C2:9E:04:5B', name: '', transport: 'le', kind: 'other', cod: 0, app: 0, base: -88, at: 7 },
  ];
  let scanAt = 0;
  const nodeOf = (s) => state.nodes.find((x) => x.serial === s);
  const listening = {};
  const err = (status, msg) => Object.assign(new Error(msg), { status });
  const syncing = () => state.nodes.filter((n) => n.pairing);
  function joinBondSync() {
    const of = syncing().length;
    for (const d of state.devices) if (d.paired) d.paired = { on: Math.min(of, d.paired.on + 1), of };
    if (state.pairing.pair) state.pairing.pair.nodes_total = of;
  }
  function scanTick() {
    const sc = state.pairing.scan;
    if (!sc) return;
    const el = (Date.now() - scanAt) / 1000;
    if (!sc.running && !state.pairing.pair && el > sc.seconds + 60) { state.pairing.scan = null; return; } // as the service (RESULTS_KEPT)
    sc.elapsed_s = Math.floor(el);
    if (sc.running) {
      for (const f of FAKE) {
        if (el < f.at) continue;
        let r = sc.results.find((x) => x.address === f.address);
        if (!r) {
          r = { address: f.address, name: f.nameAt ? '' : f.name, transport: f.transport, kind: f.nameAt ? 'gamepad' : f.kind, controller: f.kind === 'gamepad', class_of_device: f.cod, appearance: f.app, pairing_mode: true, known: false, best: null, signals: [] };
          sc.results.push(r);
        }
        if (f.nameAt && el >= f.nameAt) r.name = f.name;
        r.known = state.devices.some((d) => d.address === f.address);
        r.signals = sc.nodes.filter((n) => n.state === 'scanning').map((n, i) => {
          const old = (r.signals.find((x) => x.node === n.node) || {}).rssi;
          const target = f.base - i * 11 + (nodeOf(n.node)?.signal_offset_db || 0) * 0;
          const v = Math.max(-98, Math.min(-35, Math.round((old ?? target) + (target - (old ?? target)) * 0.3 + (Math.random() - 0.5) * 6)));
          return { node: n.node, rssi: f.noRssi ? null : v, age_s: 0, paired_here: r.known };
        }).concat(r.signals.filter((x) => !sc.nodes.some((n) => n.node === x.node && n.state === 'scanning')));
        let best = null, bv = -999;
        for (const g of r.signals) { const v = g.rssi == null ? -998 : g.rssi + (nodeOf(g.node)?.signal_offset_db || 0); if (v > bv) { bv = v; best = g.node; } }
        r.best = best;
      }
      const strongest = (r) => Math.max(-999, ...r.signals.map((g) => g.rssi == null ? -999 : g.rssi + (nodeOf(g.node)?.signal_offset_db || 0)));
      sc.results.sort((a, b) => strongest(b) - strongest(a));
      if (el >= sc.seconds) { sc.running = false; for (const n of sc.nodes) if (n.state === 'scanning') n.state = 'done'; }
    }
  }
  function startScan(body) {
    const isPad = (n) => n?.settings?.usb_port === 'bluetooth';
    const able = state.nodes.filter((n) => n.plugged_in && n.pairing && !isPad(n));
    const wanted = body && body.nodes ? body.nodes : state.nodes.filter((n) => n.plugged_in && !isPad(n)).map((n) => n.serial);
    const sent = wanted.filter((s) => able.some((n) => n.serial === s));
    const skipped = wanted.filter((s) => !sent.includes(s)).map((s) => ({ node: s, why: nodeOf(s)?.plugged_in ? 'Needs node firmware 0.10 — update it under Nodes → Set up and update' : "The node isn't connected" }));
    if (!sent.length) throw err(409, 'Needs node firmware 0.10 — update it under Nodes → Set up and update');
    const seconds = Math.min(60, settings.pairing.scan_seconds);
    scanAt = Date.now();
    state.pairing.scan = { running: true, seconds, elapsed_s: 0, nodes: sent.map((s) => ({ node: s, state: 'scanning' })), results: [] };
    return { scanning: true, seconds, nodes: sent, skipped };
  }
  let pairTimers = [];
  const later = (ms, fn) => pairTimers.push(setTimeout(fn, ms));
  function finishPair(job, result) {
    pairTimers.forEach(clearTimeout); pairTimers = [];
    job.prompt = null;
    job.result = result;
    if (result !== 'paired') return;
    job.step = 4;
    const f = FAKE.find((x) => x.address === job.address) || {};
    const total = syncing().length;
    const d = dev(job.address, job.name, { node: job.node, family: { gamepad: 'Switch Pro Controller', keyboard: 'Keyboard', mouse: 'Mouse', audio: 'sound card' }[job.kind] || 'Generic HID', ...(job.kind === 'audio' ? { kind: 'audio', identify: false, sound: { rate: 48000, stereo: true, kbit_s: 357, volume: null, state: 'stopped', waiting_ms: 0, missing: 0, late: 0, empty: 0 }, settings: { name: null, presentation: 'native', player: 'auto', joycon: 'pair', sound: 'normal' } } : {}), transport: f.transport || 'classic', busid: '1-' + (state.devices.length + 1), rssi: f.base || -60, reports_per_s: job.kind === 'gamepad' ? 120 : 10, paired: { on: 1, of: total } });
    state.devices = state.devices.filter((x) => x.address !== job.address);
    state.devices.push(d);
    base[d.address] = f.base || -60;
    recompute();
    job.stored = true;
    job.copying = total > 1;
    if (total > 1) later(1500, () => { job.copying = false; job.copied_to = total - 1; d.paired = { on: total, of: total }; });
  }
  function continuePair(job) {
    later(900, () => { job.step = 3; });
    later(1900, () => finishPair(job, 'paired'));
  }
  function startPair(body) {
    const sc = state.pairing.scan;
    const job0 = state.pairing.pair;
    if (job0 && !job0.result) throw err(409, 'Already pairing ' + job0.name + '; wait for it to finish');
    const r = sc && sc.results.find((x) => x.address === String(body.address || '').toUpperCase());
    if (!r) throw err(409, 'No node has heard this device. Start looking again');
    const node = body.node || r.best;
    if (!node || !nodeOf(node)?.pairing) throw err(409, "That node can't pair now. Pick another, or All nodes");
    const f = FAKE.find((x) => x.address === r.address) || {};
    if (sc.running) { sc.running = false; for (const n of sc.nodes) if (n.state === 'scanning') n.state = 'stopped'; }
    const job = { address: r.address, device: r.address, no_bond: false, name: r.name || r.address, kind: r.kind, node, step: 1, prompt: null, result: null, elapsed_s: 0, stored: false, copied_to: 0, copying: false, full_on: [], nodes_total: syncing().length };
    state.pairing.pair = job;
    const t0 = Date.now();
    pairTimers.push(setInterval(() => { job.elapsed_s = Math.floor((Date.now() - t0) / 1000); }, 1000));
    later(1200, () => { job.step = 2; });
    if (f.fail) later(3000, () => finishPair(job, f.fail));
    else if (f.prompt === 'display') {
      later(2000, () => { job.prompt = { kind: 'display', passkey: 100000 + Math.floor(Math.random() * 900000) }; });
      later(8000, () => { job.prompt = null; continuePair(job); }); // as if it was typed on the keyboard
    } else if (f.prompt === 'confirm') later(2000, () => { job.prompt = { kind: 'confirm', passkey: 100000 + Math.floor(Math.random() * 900000) }; });
    else continuePair(job);
    return { pairing: true, node };
  }
  function pairAnswer(body) {
    const job = state.pairing.pair;
    if (!job || job.result) throw err(409, 'No pairing is waiting for an answer');
    if (body.answer === 'reject') { finishPair(job, job.prompt ? 'refused' : 'cancelled'); return { sent: true }; }
    if (!job.prompt) throw err(409, "The device isn't asking for anything now");
    if (body.answer === 'accept' && job.prompt.kind !== 'enter') { pairTimers.forEach(clearTimeout); pairTimers = []; job.prompt = null; continuePair(job); return { sent: true }; }
    throw err(400, 'Answer accept, reject, or passkey with the number');
  }
  function nodeSettings(nd, body) {
    const keys = Object.keys(body);
    if (!keys.length) throw err(400, 'nothing to change');
    if ('room' in body) { nd.room_wanted = body.room; inRooms(); if (keys.length === 1) return { applies: 'now' }; }
    if ('console_preset' in body) { if (!state.console_presets.some((p) => p.id === body.console_preset)) throw err(404, "There's no such console preset"); if (nd.console_preset !== body.console_preset) nd.console_own = null; nd.console_preset = body.console_preset; if (keys.length === 1) return { applies: 'now' }; }
    if ('console_own' in body) { nd.console_own = body.console_own; if (keys.length === 1) return { applies: 'now' }; }
    if ('console_wake' in body) { nd.console_wake = body.console_wake; if (keys.length === 1) return { applies: 'now' }; }
    const known = ['console_wake', 'console_own', 'console_preset', 'name', 'room', 'signal_offset_db', 'max_devices', 'status_light', 'tx_power_dbm', 'status_page', 'home', 'light_fitted', 'light_level', 'rest_after_s', 'usb_port'];
    if (keys.some((k) => !known.includes(k))) throw err(400, 'not a valid change: unknown field');
    if ('signal_offset_db' in body && !(body.signal_offset_db >= -20 && body.signal_offset_db <= 20)) throw err(400, 'Signal correction is -20 to 20 dB');
    if ('max_devices' in body && !(body.max_devices >= 1 && body.max_devices <= 8)) throw err(400, 'Most devices at once is 1 to 8');
    const own = { max_devices: 1, status_light: 2, tx_power_dbm: 3, status_page: 12, light_fitted: 15, light_level: 16, rest_after_s: 17, usb_port: 18 };
    if ('light_fitted' in body) {
      const f = body.light_fitted, need = { board: 0, pin: 1, rgb_pins: 3, ws2812: 1 }[f && f.kind];
      if (need === undefined) throw err(400, 'not a valid change: light_fitted');
      const pins = f.pins || [];
      if (pins.length !== need) throw err(400, need === 3 ? 'Red, green and blue need a pin each' : need ? 'This light needs one pin' : "The board's own light has no pins");
      if (pins.some((p) => [0, 1, 23, 24, 25, 29, 47].includes(p))) throw err(400, 'GPIO 0, 1, 23, 24, 25, 29 and 47 are the board’s own (console, radio chip, memory)');
      if (pins.some((p) => !(p >= 0 && p <= 47))) throw err(400, 'Pins are GPIO 0 to 47 (0 to 28 on a Pico W or Pico 2 W)');
      if (new Set(pins).size !== pins.length) throw err(400, 'Each colour needs its own pin');
      body.light_fitted = { kind: f.kind, pins, inverted: !!f.inverted && (f.kind === 'pin' || f.kind === 'rgb_pins'), rgb_order: !!f.rgb_order && f.kind === 'ws2812' };
    }
    if ('rest_after_s' in body && body.rest_after_s !== 0 && !(body.rest_after_s >= 5 && body.rest_after_s <= 3600)) throw err(400, 'Bluetooth goes off after 5 to 3600 seconds, or 0 for never');
    if ('light_level' in body && !(body.light_level >= 5 && body.light_level <= 100)) throw err(400, 'Brightness is 5 to 100 %');
    if ('status_light' in body && !['on', 'quiet', 'off', true, false].includes(body.status_light)) throw err(400, 'The status light is on, quiet or off');
    if (body.status_light === true || body.status_light === false) body.status_light = body.status_light ? 'on' : 'off';
    const toNode = keys.filter((k) => k in own);
    if (toNode.length) {
      if (!nd.plugged_in) throw err(409, "The node isn't connected");
      if (!nd.settings || !nd.settings.supported) throw err(409, 'Needs node firmware 0.10 — update it under Nodes → Set up and update');
      if (toNode.some((k) => !nd.settings.keys.includes(own[k]))) throw err(409, "This node doesn't have that setting");
      if (body.status_light === 'quiet' && !nd.settings.quiet_light) throw err(409, 'Quiet needs node firmware 0.11.18 — update it under Nodes → Set up and update');
    }
    if ('name' in body) nd.name = body.name && body.name.trim() ? body.name.trim() : 'Node ' + nd.serial.slice(-4);
    if ('signal_offset_db' in body) nd.signal_offset_db = body.signal_offset_db;
    if ('home' in body) nd.home = body.home;
    for (const k of toNode) nd.settings[k] = body[k];
    if ('max_devices' in body) nd.max_devices = body.max_devices;
    return { applies: 'tx_power_dbm' in body ? 'restart' : 'now' };
  }

  // The service's defaults (settings.rs), for Reset settings to defaults.
  const defaults = () => ({
    general: { autostart: true, open_on_start: 'first_run', window: 'app', reuse_window: true, theme: 'dark', notifications: { on: false, connections: false, battery: false, charge: false, update_failed: false, service_stopped: false, sign_ins: false, new_version: false }, check_updates: true, update_channel: 'release' },
    controllers: { presentation: 'native', nintendo_layout: 'label', joycon: 'pair', deadzone: 0, rumble: 100, battery_warning: 20, idle_minutes: 15, player_colours: {}, touchpad: { computer: 'mouse', console: 'stick', sensitivity: { mouse: 50, stick: 50, swipes: 50 }, glide: 0, corners: { top_left: 'Back', top_right: 'Share', bottom_left: 'Back', bottom_right: 'Share' }, swipes: { up: 'Up', down: 'Down', left: 'Left', right: 'Right' } } },
    players: { slots: 4, on_leave: 'keep', pinned_away: 'hold' },
    pairing: { scan_seconds: 20, bootsel_pairing: true, unknown: 'refuse', search_node: '' },
    roaming: { by_signal: true, window_ms: 150, weak_wait_ms: 1500, weak_wait_dbm: -75, margin_db: 6, prefer_last: true, weak_dbm: -85, check_ms: 1500, deny_s: 10, handoff: false, handoff_dbm: -80, handoff_s: 3, handoff_cooldown_s: 30, handoff_mice: true, handoff_keyboards: true, handoff_controllers: true, handoff_other: true, less_busy: true, crowded_percent: 50, grace_s: 5, wired_controllers: false, wired_controllers_dbm: -75, wired_mice: false, wired_mice_dbm: -75, wired_keyboards: false, wired_keyboards_dbm: -75, wired_other: false, wired_other_dbm: -75 },
    network: { wifi_nodes: false, discovery: 'mdns', port: 47130, keep_devices_s: 5, latency_warn_ms: 15, lan_window: false, only_local: true, allow_subnets: [], block_subnets: [], quiet_wifi: false, rebalance: false, rebalance_by: ['path', 'cable', 'play', 'online', 'even'], phone_controllers: true, operators_add_phones: false },
    advanced: { usbip_port: 3240, window_port: 47800, passthrough: [], read_reports: false, log_detail: 'normal', keep_logs_days: 7, firmware_file: '', update_url: '', tray_only: true, window_files: '', developer: false, progress_url: '' },
    mqtt: { enabled: false, host: '', port: 1883, tls: false, ca_file: '', username: '', base_topic: 'blueteeth', discovery: true, discovery_prefix: 'homeassistant' },
  });
  const files = { pairings: 0 };

  // Settings → Home Assistant: connected while on with a broker; the password is only ever said to be set.
  let mqttPassword = 'homeassistant.local:1883:blueteeth';
  const mqttView = () => {
    const m = settings.mqtt;
    const broker = m.host ? m.host + ':' + m.port : null;
    const state = !m.enabled ? 'off' : !m.host ? 'no_broker' : m.host === 'homeassistant.local' ? 'connected' : 'waiting';
    const password = !mqttPassword ? 'none' : mqttPassword === m.host + ':' + m.port + ':' + m.username ? 'set' : 'other_broker';
    return { state, broker, connected_since: state === 'connected' ? started : null, retry_s: state === 'waiting' ? 8 : null,
      error: state === 'waiting' ? 'Can’t reach the broker: connection refused' : null, error_at: state === 'waiting' ? new Date().toISOString() : null, password };
  };

  // ---------- upgrading Blueteeth (service/src/upgrade): made-up steps, about as the real ones look ----------
  const NEWER = '0.8.0';
  // `show(state, more)` for each step; `end` after the last.
  function upgradeSteps(has, fails, show, end) {
    const steps = [[0, 'checking', {}]];
    if (has === NEWER) steps.push([1200, 'up_to_date', { version: has }]);
    else {
      for (let p = 0; p <= 100; p += 20) steps.push([1200 + p * 20, 'downloading', { version: NEWER, percent: p }]);
      if (fails) steps.push([3600, 'failed', { version: NEWER, error: 'GitHub says there is nothing there (404). Blueteeth\u2019s releases may not be public now, or there is none yet: until then, install new versions by hand' }]);
      else steps.push([3600, 'installing', { version: NEWER }], [6600, 'done', { version: NEWER }]);
    }
    steps.forEach(([ms, s, more], i) => setTimeout(() => {
      show(s, { percent: null, error: null, version: null, ...more });
      if (i === steps.length - 1) end(s !== 'failed');
    }, ms));
  }
  const upgradeBusy = () => { const u = state.update.upgrade; return !!u.all?.running || (!!u.one && !['up_to_date', 'done', 'failed'].includes(u.one.state)); };
  const nowS = () => Math.floor(Date.now() / 1000);
  function upgradeThis(end) {
    const from = state.update.current;
    const u = state.update.upgrade;
    upgradeSteps(from, asked.has('upgradefails'), (s, more) => {
      u.one = { id: 'demo', from, state: s, at: nowS(), ...more };
      if (s === 'done') { state.update.current = NEWER; state.update.available = null; versions[state.computers.this.id] = NEWER;
        if (state.service.window_files) state.service.window_files.upgraded = { version: NEWER, moved: ['Changed before ' + NEWER + '/looks.js', 'Changed before ' + NEWER + '/pages/home.js'] }; }
    }, end);
  }
  function upgradeAll() {
    const c = state.computers;
    const servers = c.joined.map((p) => ({ id: p.id, name: p.name, this: false, client: !!p.client, state: p.state === 'connected' ? 'waiting' : 'skipped', version: null, percent: null, why: p.state === 'connected' ? null : 'It is offline' }))
      .sort((a, b) => a.client - b.client || a.name.localeCompare(b.name)).concat([{ id: c.this.id, name: c.this.name, this: true, client: false, state: 'waiting', version: null, percent: null, why: null }]);
    const all = state.update.upgrade.all = { running: true, servers, at: nowS() };
    const turn = () => {
      const s = servers.find((x) => x.state === 'waiting');
      if (!s) { all.running = false; all.at = nowS(); return; }
      const next = (ok) => { if (ok) turn(); else { all.running = false; all.at = nowS(); } };
      const show = (st, more) => { Object.assign(s, { state: st, version: more.version, percent: more.percent, why: more.error }); if (st === 'done') versions[s.id] = NEWER; };
      if (!s.this) { upgradeSteps(versions[s.id] || '0.7.0', asked.has('upgradefails'), show, next); return; }
      const follow = setInterval(() => { const o = state.update.upgrade.one; if (o) show(o.state, o); }, 100);
      s.state = 'checking';
      upgradeThis((ok) => { clearInterval(follow); show(state.update.upgrade.one.state, state.update.upgrade.one); next(ok); });
    };
    turn();
  }

  const route = (path) => {
    const [p, q] = path.split('?');
    return { p, q: new URLSearchParams(q || '') };
  };

  let capture = { started: null, until: 0, steps: [], attempts: [] };
  const radioStart = Math.floor(Date.now() / 1000) - 300; // the demo's adapter has reported for five minutes
  return {
    seedHistory() {
      const out = {};
      for (const [k, a] of Object.entries(sig)) out[k] = a.map((p) => ({ ...p }));
      return out;
    },
    async get(path) {
      const { p, q } = route(path);
      if (p === '/state') { inRooms(); return shownState(); }
      if (p === '/accounts') return { accounts: clone(accounts) };
      // Somebody plays: controllers mostly, in bursts.
      if (p === '/inputs') {
        for (const d of state.devices) if (d.connected && d.kind !== 'audio') inputs[d.address] = (inputs[d.address] || 0) + (Math.random() < (d.kind === 'controller' ? 0.5 : 0.2) ? 1 + Math.floor(Math.random() * 6) : 0);
        return { inputs: { ...inputs } };
      }
      if (p === '/rebalance') return rebalancePlan();
      const role = state.lan?.role || 'admin';
      if (p === '/settings') { const s = clone(settings); if (role !== 'admin') for (const k of ['access', 'mqtt', 'network', 'advanced']) delete s[k]; return s; }
      if (role !== 'admin' && /^\/logs?(\/|$)/.test(p)) throw err(403, 'Only an admin can see the log.');
      if (p === '/mqtt') return mqttView();
      if (p === '/adapters') return clone(adapters);
      if (/^\/computers\/[^/]+\/adapters$/.test(p)) return clone(otherAdapters);
      if (p === '/radio') {
        const after = Number(q.get('after') || 0), last = Math.floor(Date.now() / 1000) - radioStart;
        const its = state.devices.filter((d) => d.connected && d.node === q.get('node'));
        const points = [];
        for (let i = Math.max(after + 1, last - 299, 1); i <= last; i++) {
          const wave = (n) => Math.sin(i / n) + Math.sin(i / 3.7) * 0.4;
          const adverts = Math.round(38 + wave(29) * 9 - its.length * 3);
          const links = its.map((d, k) => {
            const le = d.transport !== 'classic', much = Math.round((k === 0 ? 118 : 60) + wave(17 + k) * 22);
            return { address: d.address, interval_ms: le ? [7.5, 15, 30][k % 3] : null, packets_in: much, packets_out: Math.round(much / 9), bytes_in: much * (le ? 27 : 62), bytes_out: Math.round(much / 9) * 40,
              avoided: le ? [11, 12, 13, 14, 15, 16, 17, 18, 19].slice(0, k === 1 ? 5 : 9) : [...Array(20).keys()].map((c) => c + 25) };
          });
          points.push({ number: i, ago_ms: (last - i) * 1000 + Date.now() % 1000, period_ms: 1000, listening: true, scan_interval_ms: 60, scan_window_ms: 30, adverts, senders: 9 + (i % 5), silence_ms: Math.round(90 + Math.abs(wave(11)) * 120), events: adverts + 140, events_behind: Math.round(8 + wave(7) * 4), links });
        }
        return { last, points };
      }
      if (p === '/signal') {
        const a = sig[(q.get('device') || '').toUpperCase()] || [];
        const nodes = [];
        for (const pt of a) {
          let n = nodes.find((x) => x.node === pt.node);
          if (!n) nodes.push((n = { node: pt.node, points: [] }));
          n.points.push([pt.t, pt.v]);
        }
        return { device: q.get('device'), window_s: 600, nodes };
      }
      if (p === '/log' && q.get('server') && q.get('server') !== state.computers.this.id) {
        const its = [{ seq: 1, time: ago(12), level: 'info', source: 'Service', text: 'Blueteeth service started.' }, { seq: 2, time: ago(11), level: 'info', source: 'Service', text: 'computers: linked to the other servers' }];
        return { lines: its.filter((l) => l.seq > Number(q.get('after') || 0)), last: 2 };
      }
      if (p === '/capture') {
        const now = Date.now(), run = capture, here = !q.get('server');
        const steps = here ? run.steps.filter((x) => x.at_ms <= now) : [];
        return { started_ms: run.started, until_ms: run.until, running: now < run.until, left_ms: Math.max(0, run.until - now), last: steps.length, lost: 0,
          steps: steps.filter((x) => x.number > Number(q.get('after') || 0)), attempts: here ? run.attempts.filter((a) => a.at_ms <= now) : [],
          nodes: here ? state.nodes.filter((n) => !n.computer).map((n, i) => ({ serial: n.serial, connected: n.plugged_in, takes_part: i !== 1 })) : [],
          log: here && run.started && !Number(q.get('log')) ? [{ seq: 9001, time: new Date(run.started).toISOString(), level: 'info', source: 'Service', text: 'capture: connections are captured for 600 s' }] : [], log_last: run.started ? 9001 : 0 };
      }
      if (p === '/logs/nodes') return { logs: q.get('server') && q.get('server') !== state.computers.this.id ? [{ key: 'b1c2d3e4f5a6', node: null, bytes: 180, old_bytes: 0 }] : [] };
      if (p.startsWith('/logs/nodes/')) {
        const text = '[pc] log opened 2026-12-31 20:14:02\n[scan] looking for 20 s\n[pair] connecting to 02:00:00:00:00:01\n[audio] 02:00:00:00:00:01: no sound connection (status 0x0c)\n';
        const rest = text.slice(Number(q.get('from') || 0));
        return { text: rest, end: text.length, more: false, size: text.length };
      }
      if (p === '/logs') return { days: [{ date: new Date().toISOString().slice(0, 10), bytes: 60 }] };
      if (p.startsWith('/logs/')) return { text: 'a line of the day’s log file (demo)\n', next: null };
      if (p === '/log') { const a = Number(q.get('after') || 0); return { lines: log.filter((l) => l.seq > a) }; }
      const dg = p.match(/^\/devices\/([^/]+)\/diagnose$/);
      if (dg) {
        const d = state.devices.find((x) => x.address === dg[1]);
        if (!d || !d.connected) throw Object.assign(new Error("That device isn't connected"), { status: 404 });
        const n = state.nodes.find((x) => x.serial === d.node);
        // A pad being played: the left stick circles, buttons take turns. A keyboard types, a mouse moves.
        const t = Date.now() / 1000;
        const pad = d.identify;
        const held = Math.sin(t * 3) > 0.3;
        const wave = (speed, size) => Math.sin(t * speed) * size;
        const sony = /dualsense/i.test(d.name), nintendo = /joy-con|switch/i.test(d.name);
        const step = Math.floor(t * 3);
        const typed = ['0B', '08', '0F', '0F', '12', '2C', '1A', '12', '15', '0F', '07'];
        const face = ['A', 'B', 'X', 'Y', 'Up', 'Right', 'LB', 'RB'][step % 8];
        return Object.assign(clone(d), {
          node_name: n ? n.name : null, link: n ? n.link : null, round_trip_ms: n ? n.round_trip_ms : null,
          last_input_s: pad ? (held ? 0 : 0.4) : 0,
          controls: pad ? { buttons: held ? [face] : [], left_x: Math.round(Math.cos(t) * 24000), left_y: Math.round(Math.sin(t) * 24000), right_x: 0, right_y: Math.round(wave(1.3, 16000)),
            left_trigger: 0, right_trigger: Math.round((Math.sin(t * 2) + 1) * 127) } : null,
          motion: pad && (sony || nintendo) ? { gyro: [wave(1.1, 140), wave(0.7, 90), wave(1.6, 200)], accel: [Math.sin(wave(0.8, 0.5)), Math.cos(wave(0.8, 0.5)), wave(0.6, 0.4)] } : null,
          motion_right: pad && d.pair_with ? { gyro: [wave(0.9, 110), wave(1.3, 160), wave(0.6, 70)], accel: [Math.sin(wave(0.6, 0.4)), Math.cos(wave(0.6, 0.4)), wave(0.9, 0.3)] } : null,
          sticks: pad ? checkupSticks(t) : null,
          touches: sony && Math.sin(t) > 0 ? [{ x: 0.5 + wave(1.4, 0.4), y: 0.5 + wave(2.1, 0.35) }] : [],
          held: d.kind === 'keyboard' ? (step % 2 ? ['key:' + typed[(step >> 1) % typed.length]] : []) : d.kind === 'mouse' ? (step % 4 === 1 ? ['button:' + (1 + (step >> 2) % 5)] : []) : null,
          moved: d.kind === 'mouse' ? { x: wave(1.7, 30), y: wave(2.3, 22), wheel: step % 7 === 3 ? 1 : step % 7 === 5 ? -1 : 0 } : null,
        });
      }
      throw Object.assign(new Error('Not found'), { status: 404 });
    },
    async send(method, path, body) {
      await new Promise((r) => setTimeout(r, 120));
      // What an Operator may change (service/src/web/lan.rs role_allows).
      if (state.lan?.role === 'operator' && !(/^\/(devices\/|forgotten\/|quick-switches|sent-keys|rooms|button-profiles)/.test(path) && !/^\/devices\/.*\/buttons$/.test(path))
        && !/^\/(pair|pair\/input|scan|scan\/results|lan\/sign-out|diagnostics)$/.test(path)) throw err(403, 'Your account changes devices and pairing only. An admin can change the rest.');
      // What a limited window may (role_allows, limited.rs allows).
      if (state.lan?.role === 'limited' && !(method === 'PATCH' ? /^\/devices\/[^/]+$/.test(path) && Object.keys(body).join() === 'computer'
        : /^\/(devices\/[^/]+\/(reconnect|reconnect-bluetooth|identify|node|play-here|give-back)|(quick-switches|sent-keys)\/[^/]+\/run)$/.test(path))) throw err(403, 'Your account on this PC sees and moves devices only. Ask an administrator of this PC.');
      const ad = path.match(/^(?:\/computers\/[^/]+)?\/adapters\/([0-9a-f]{12})\/(use|remove|start|stop|restart)$/);
      if (ad && method === 'POST') {
        const its = path.startsWith('/computers/') ? otherAdapters : adapters;
        const a = its.adapters.find((x) => x.key === ad[1]);
        if (!a) throw err(409, 'that adapter isn’t plugged in');
        if (ad[2] === 'start' || ad[2] === 'stop') { a.stopped = ad[2] === 'stop'; a.status = a.stopped ? 'stopped' : 'running'; return { working: true }; }
        if (ad[2] === 'restart') { a.status = 'starting'; setTimeout(() => { a.status = 'running'; }, 2500); return { working: true }; }
        its.job = { key: a.key, doing: ad[2], done: false, ok: false, message: '' };
        setTimeout(() => {
          if (ad[2] === 'use') { a.ready = true; a.driver = its.system === 'Windows' ? 'WinUSB' : 'btusb'; a.used = true; a.stopped = false; a.status = 'running'; }
          else { a.used = false; if (body && body.give_back) { a.ready = its.system !== 'Windows'; a.driver = its.system === 'Windows' ? 'BTHUSB' : 'btusb'; } }
          its.job = { ...its.job, done: true, ok: true, message: 'done' };
        }, 2500);
        return { working: true };
      }
      if (path === '/accounts' && method === 'POST') {
        const user = String(body.user || '').trim().toLowerCase();
        if (!/^[a-z0-9._@-]{1,64}$/.test(user)) throw err(400, 'A user name is 1 to 64 letters, digits, dots, dashes, underscores or @.');
        if (String(body.password || '').length < 8) throw err(400, 'A password needs at least 8 characters.');
        const known = accounts.some((a) => a.user === user);
        if (!known) accounts.push({ user, created: Math.floor(Date.now() / 1000) });
        accounts.sort((a, b) => a.user.localeCompare(b.user));
        return { user, added: !known };
      }
      const acc = path.match(/^\/accounts\/(.+)$/);
      if (acc && method === 'DELETE') {
        const user = decodeURIComponent(acc[1]);
        const i = accounts.findIndex((a) => a.user === user);
        if (i < 0) throw err(404, 'No such account');
        accounts.splice(i, 1);
        return { accounts: clone(accounts) };
      }
      const m = path.match(/^\/devices\/(.+)$/);
      if (method === 'PATCH' && m) {
        const d = state.devices.find((x) => x.address === m[1]);
        if (!d) throw Object.assign(new Error('No such device'), { status: 404 });
        const tune = { battery_warning: 50, deadzone: 30, rumble: 100, idle_minutes: 120 };
        for (const [k, v] of Object.entries(body)) {
          if (k === 'touchpad_own') { const put = (dst, src) => { for (const [a, b] of Object.entries(src)) { if (b === null || b === '') delete dst[a]; else if (typeof b === 'object') put(dst[a] = dst[a] || {}, b); else dst[a] = b; } }; put(d.settings[k] = d.settings[k] || {}, v); continue; }
          if (k === 'touchpad' || k === 'touchpad_console' || k === 'nintendo_layout') { if (v === null) delete d.settings[k]; else d.settings[k] = v; continue; }
          if (k in tune) {
            // Per-device tuning: unset (null) follows Settings, as the service leaves it out.
            if (v !== null && !(Number.isInteger(v) && v >= 0 && v <= tune[k])) throw Object.assign(new Error(k + ': must be 0 to ' + tune[k]), { status: 400 });
            if (v === null) delete d.settings[k]; else d.settings[k] = v;
            continue;
          }
          // Icon and colour (settings.rs DEVICE_ICONS; '' or #rrggbb).
          if (k === 'icon') {
            if (v !== 'auto' && !DEVICE_ICONS.some(([i]) => i === v)) throw Object.assign(new Error('icon: must be auto or one of the icons the window offers'), { status: 400 });
            d.settings.icon = v;
            continue;
          }
          // Its first colour is the device's; a colour without it ends it (looks.rs).
          if (k === 'gradient') {
            if (v) { state.looks.gradients[d.address] = clone(v); d.settings.color = v.stops[0].color; } else delete state.looks.gradients[d.address];
            continue;
          }
          if (k === 'color') {
            delete state.looks.gradients[d.address];
            if (v !== '' && !/^#[0-9a-f]{6}$/i.test(v)) throw Object.assign(new Error('color: must be empty or a colour such as #3b82f6'), { status: 400 });
            d.settings.color = v.toLowerCase();
            continue;
          }
          if (k === 'handoff' && !['default', 'always', 'never'].includes(v)) throw Object.assign(new Error('handoff: must be one of default, always, never'), { status: 400 });
          // A choice per PC: '' takes that PC's away, the others stay (settings.rs).
          if (k === 'player_on' || k === 'buttons_on' || k === 'tv_keys') { d.settings[k] = Object.fromEntries(Object.entries({ ...d.settings[k], ...v }).filter(([, x]) => x)); continue; }
          if (!(k in d.settings) && !['handoff', 'buttons', 'room'].includes(k)) throw Object.assign(new Error('Unknown setting ' + k), { status: 400 });
          d.settings[k] = v;
        }
        // A player number taken by another device moves to this one (settings.rs).
        if (body.player && body.player !== 'auto') for (const x of state.devices) if (x !== d && x.settings.player === body.player) x.settings.player = 'auto';
        if (body.joycon_partner && (!/^([0-9A-F]{2}:){5}[0-9A-F]{2}$/i.test(body.joycon_partner) || body.joycon_partner.toUpperCase() === d.address)) {
          throw Object.assign(new Error('joycon_partner: must be empty (automatic) or the address of another Joy-Con'), { status: 400 });
        }
        if (!joySide(d)) d.label = d.settings.name || d.name;
        // A Joy-Con's mode or partner applies at once: the pairs are made again.
        if ('joycon' in body || 'joycon_partner' in body) { const was = d.pair_with; d.pair_with = null; const m = was && state.devices.find((x) => x.address === was); if (m) { m.pair_with = null; m.busid = null; } d.busid = null; }
        recompute();
        return { device: clone(d), applies: 'now' };
      }
      if (path === '/mqtt/password' && (method === 'POST' || method === 'DELETE')) {
        if (method === 'POST' && !settings.mqtt.host) throw Object.assign(new Error('Set the broker’s address first'), { status: 400 });
        mqttPassword = method === 'POST' && body && body.password ? settings.mqtt.host + ':' + settings.mqtt.port + ':' + settings.mqtt.username : null;
        return mqttView();
      }
      // window_files.rs
      if (method === 'POST' && path === '/window-files') {
        if (body.seen) { state.service.window_files.upgraded = null; return {}; }
        if (body.open) throw err(409, 'The Blueteeth tray icon isn’t running. Open ' + settings.advanced.window_files + ' yourself');
        settings.advanced.window_files = body.on ? 'C:\\ProgramData\\Blueteeth Window' : '';
        state.service.window_files = body.on ? { paused: false, problem: null, made: true, upgraded: null } : null;
        return {};
      }
      if (method === 'PATCH' && path === '/settings') {
        const walk = (dst, src) => { for (const [k, v] of Object.entries(src)) { if (!(k in dst) && dst !== settings.controllers.player_colours) throw Object.assign(new Error('Unknown setting ' + k), { status: 400 }); if (v && typeof v === 'object' && !Array.isArray(v)) walk(dst[k], v); else dst[k] = v; } };
        walk(settings, body);
        if (body.players || body.network || body.computers || body.roaming) recompute();
        const adv = body.advanced && ('usbip_port' in body.advanced || 'window_port' in body.advanced);
        return { settings: clone(settings), applies: adv ? 'service_restart' : body.roaming ? 'conn' : 'now' };
      }
      // Quick switching (service/src/web/quick.rs).
      const qb = path.match(/^\/devices\/([^/]+)\/buttons$/);
      if (qb && method === 'POST') {
        const d = state.devices.find((x) => x.address === qb[1]);
        if (!d || !d.connected) throw err(404, "That device isn't connected now. Wake it first.");
        // Pressed for you: the second button joins the first, then both are let go.
        const pressed = d.kind === 'keyboard' ? ['key:E0', 'key:45'] : d.kind === 'mouse' ? ['button:4', 'button:5'] : d.kind === 'other' ? ['media:0221'] : ['pad:LB', 'pad:RB'];
        if (body && body.start) listening[qb[1]] = Date.now();
        const t = Date.now() - (listening[qb[1]] || 0);
        return { listening: t < 3200, held: t < 1600 || t > 3000 ? [] : t < 2200 ? pressed.slice(0, 1) : pressed, pressed: t < 1600 ? [] : t < 2200 ? pressed.slice(0, 1) : pressed };
      }
      const ask = path.match(/^\/automations\/asks\/([0-9a-f]{8})$/);
      if (ask) {
        const a = state.automation_asks.find((x) => x.id === ask[1]);
        if (!a) throw err(404, 'It isn’t asked any more');
        if (body.yes) { state.devices.find((d) => d.name === 'DualSense').settings.computer = DESK; recompute(); }
        ran(a, body.yes ? 'done' : 'refused', (body.yes ? '' : 'Refused. ') + 'Play DualSense on DESK-PC.');
        return {};
      }
      if (path === '/automations/try') return { why: 'Eldenring started on DESK-PC', conditions: [], do: body.do.map((a) => (a.kind === 'play_on' ? 'Play DualSense and Xbox Wireless Controller on DESK-PC' : a.kind === 'notify' ? 'Say “' + a.value + '”' : a.kind === 'wake' ? 'Wake COUCH-PC' : 'Do the rest')), not: [] };
      const au = path.match(/^\/automations(?:\/([0-9a-f]{8}))?$/);
      if (au) {
        const a = state.automations.find((x) => x.id === au[1]);
        if (!au[1]) state.automations.push({ id: Math.floor(Math.random() * 2 ** 32).toString(16).padStart(8, '0'), ...clone(body) });
        else if (method === 'DELETE') state.automations = state.automations.filter((x) => x !== a);
        else Object.assign(a, clone(body));
        return {};
      }
      if (/^\/programs\/./.test(path)) return { tray: true, programs: [{ name: 'eldenring.exe', title: 'ELDEN RING' }, { name: 'rocketleague.exe', title: 'Rocket League' }, { name: 'steam.exe', title: 'Steam' }, { name: 'firefox.exe', title: 'Firefox' }] };
      const bp = path.match(/^\/button-profiles(?:\/([0-9a-f]{8}))?$/);
      if (bp) {
        const all = state.button_profiles, p = all.find((x) => x.id === bp[1]);
        if (body && all.some((x) => x !== p && x.name.toLowerCase() === String(body.name).toLowerCase())) throw err(400, 'name: another button profile has that name');
        if (!bp[1]) all.push({ id: Math.floor(Math.random() * 2 ** 32).toString(16).padStart(8, '0'), ...body });
        else if (method === 'DELETE') {
          state.button_profiles = all.filter((x) => x !== p);
          for (const d of state.devices) { if (d.settings.buttons === p.id) d.settings.buttons = ''; for (const k of Object.keys(d.settings.buttons_on || {})) if (d.settings.buttons_on[k] === p.id) delete d.settings.buttons_on[k]; }
        } else Object.assign(p, body);
        return {};
      }
      const tvNode = path.match(/^\/nodes\/([^/]+)\/tv$/);
      if (tvNode) {
        const nd = nodeOf(decodeURIComponent(tvNode[1]));
        if (!nd?.tv) throw err(409, 'This node can’t be a TV box’s remote');
        if (body.action !== 'pair') { if (nd.tv.state === 'pairing') nd.tv.state = 'none'; return {}; }
        nd.tv.state = 'pairing';
        setTimeout(() => {
          if (nd.tv.state !== 'pairing') return;
          nd.tv.state = 'ready';
          let t = state.tvs.find((x) => x.id === body.tv);
          if (!t) state.tvs.push(t = { id: 'c0ffee01', name: tvNames[body.kind] || 'Google TV', kind: body.kind || 'google', game: false, network: null });
          Object.assign(t, { node: nd.serial, bluetooth: 'ready', way: 'bluetooth', ready: true });
          recompute();
        }, 5000);
        return {};
      }
      if (path === '/tvs/search') { await new Promise((r) => setTimeout(r, 1200)); if (body.kind && body.kind !== 'google') return { tvs: [{ host: '192.168.1.80', name: 'Den ' + tvNames[body.kind], tv: null }] }; return { tvs: [{ host: '192.168.1.63', name: 'Bedroom TV', tv: state.tvs.some((t) => t.id === '91c3d20f') ? '91c3d20f' : null }, { host: '192.168.1.71', name: 'Google TV Streamer', tv: null }] }; }
      if (path === '/tvs/pair') {
        if (body.stop) return {};
        if (body.host !== undefined) { if (!/^\d+\.\d+\.\d+\.\d+$/.test(body.host)) throw err(400, 'host: an IP address, as 192.168.1.20'); demoTv = { host: body.host, kind: state.tvs.find((x) => x.id === body.tv)?.kind || body.kind || 'google' }; if (!['samsung', 'lg', 'roku'].includes(demoTv.kind)) return { code: true }; if (demoTv.kind !== 'roku') await new Promise((r) => setTimeout(r, 3000)); }
        else
        if (!(demoTv?.kind === 'google' ? /^[0-9a-f]{6}$/i : /^\d{4}$/).test(body.code || '')) throw err(409, 'That code isn’t right: look at the TV again');
        const network = { host: demoTv.host, server: 'RC5D0E7A21C49B3F', server_name: 'GAMING-PC', ready: true, problem: null };
        let t = state.tvs.find((x) => x.id === body.tv);
        if (!t) state.tvs.push(t = { id: 'c0ffee02', name: body.name || tvNames[demoTv.kind], kind: demoTv.kind, game: false, node: null, bluetooth: null });
        Object.assign(t, { network, way: t.way || 'network', ready: true });
        recompute();
        return { id: t.id };
      }
      const tvOne = path.match(/^\/tvs\/([0-9a-f]{8})$/);
      if (tvOne) {
        const t = state.tvs.find((x) => x.id === tvOne[1]);
        if (!t) throw err(404, 'There’s no such TV box');
        if (method !== 'DELETE') {
          const { host, ...rest } = body;
          if (host !== undefined && !/^\d+\.\d+\.\d+\.\d+$/.test(host)) throw err(400, 'host: must be an IP address');
          Object.assign(t, rest, host ? { network: { ...t.network, host } } : {});
          if (t.ready) t.way = t.bluetooth === 'ready' && !(t.network_first && t.network?.ready) ? 'bluetooth' : t.network?.ready ? 'network' : t.way;
          return {};
        }
        state.tvs = state.tvs.filter((x) => x !== t);
        const nd = state.nodes.find((n) => n.serial === t.node);
        if (nd?.tv) nd.tv.state = 'none';
        for (const d of state.devices) if (d.settings.computer === 'tv:' + t.id) d.settings.computer = 'default';
        recompute();
        return { told: !nd || nd.plugged_in };
      }
      if (path === '/switch2-wake') { if (!nodeOf(body.node)?.console_wake) throw err(409, 'Waking this Switch isn’t set up'); return { nodes: 2, servers: 0 }; }
      const cp = path.match(/^\/console-presets(?:\/(\w+)(\/reset)?)?$/);
      if (cp) {
        const own = state.console_presets.filter((x) => !x.built_in || x.changed);
        const at = own.find((x) => x.id === cp[1]) || state.console_presets.find((x) => x.id === cp[1]);
        if (cp[1] && !at) throw err(404, "There's no such console preset");
        if (body?.name && state.console_presets.some((x) => x !== at && x.name.toLowerCase() === body.name.toLowerCase())) throw err(400, 'name: another console preset has that name');
        let rest = own.filter((x) => x !== at);
        if (method === 'DELETE') { for (const n of state.nodes) if (n.console_preset === at.id) n.console_preset = at.from; }
        else if (cp[2]) { if (!at.built_in) rest = [...rest, { id: at.id, name: at.name, from: at.from }]; }
        else rest = [...rest, { ...(at || { id: Math.floor(Math.random() * 2 ** 32).toString(16).padStart(8, '0') }), ...body }];
        state.console_presets = consolePresets(rest);
        recompute();
        return {};
      }
      const rp = path.match(/^\/rooms(?:\/(order|place|[0-9a-f]{8}))?$/);
      if (rp) {
        const r = state.rooms.find((x) => x.id === rp[1]);
        if (rp[1] === 'order') state.rooms.sort((a, b) => body.rooms.indexOf(a.id) - body.rooms.indexOf(b.id));
        else if (rp[1] === 'place' && body.node) {
          const nd = state.nodes.find((x) => x.serial === body.node);
          if (!nd) throw err(404, "There's no such node");
          nd.room_wanted = body.room;
        } else if (rp[1] === 'place') { if (body.room) serverRooms[body.server] = body.room; else delete serverRooms[body.server]; }
        else if (!rp[1]) {
          const name = String(body.name || '').trim();
          if (!name) throw err(400, 'A room’s name has 1 to 64 characters');
          if (state.rooms.some((x) => x.name.toLowerCase() === name.toLowerCase())) throw err(409, 'There’s already a room called ' + name);
          state.rooms.push({ id: Math.floor(Math.random() * 2 ** 32).toString(16).padStart(8, '0'), name, inside: null, pc: null, pc_chosen: '' });
        } else if (!r) throw err(404, "There's no such room");
        else if (method === 'DELETE') {
          for (const x of state.rooms) if (x.inside === r.id) x.inside = r.inside;
          for (const n of state.nodes) if (n.room_wanted === r.id) n.room_wanted = r.inside;
          for (const d of state.devices) if (d.settings.room === r.id) d.settings.room = r.inside;
          for (const id of Object.keys(serverRooms)) if (serverRooms[id] === r.id) { if (r.inside) serverRooms[id] = r.inside; else delete serverRooms[id]; }
          state.rooms = state.rooms.filter((x) => x !== r);
        } else { if (body.name) r.name = body.name; if ('inside' in body) r.inside = body.inside || null; if ('pc' in body) r.pc_chosen = body.pc; }
        inRooms();
        return {};
      }
      const cnm = path.match(/^\/console-names(?:\/([0-9a-f]{8}))?$/);
      if (cnm) {
        const all = state.console_names, one = all.find((x) => x.id === cnm[1]);
        if (cnm[1] && !one) throw err(404, 'There’s no such console');
        if (method === 'DELETE') { all.splice(all.indexOf(one), 1); return {}; }
        const deal = (c) => {
          for (const d of state.devices) if ((c.usb || []).some((s) => d.settings.computer === 'node:' + s)) d.settings.computer = 'node:' + c.nodes[0];
          state.console_names = state.console_names.filter((x) => x === c || !x.nodes.some((s) => c.nodes.includes(s) || c.usb?.includes(s)));
          recompute();
        };
        if (one) { Object.assign(one, body); deal(one); return { id: one.id }; }
        const id = Math.floor(Math.random() * 2 ** 32).toString(16).padStart(8, '0');
        all.push({ id, kind: 'other', nodes: [], ...body });
        deal(all.at(-1));
        return { id };
      }
      if (path === '/floor-plan' && method === 'POST') {
        if (body.from && JSON.stringify(body.from) !== JSON.stringify(state.floor_plan)) throw err(409, 'Somebody else changed the floor plan. This is the plan now; make your change again.');
        state.floor_plan = clone(body.floors);
        return { floors: clone(body.floors) };
      }
      const sk = path.match(/^\/sent-keys(?:\/([0-9a-f]{8})(\/run)?)?$/);
      if (sk) {
        const q = state.sent_keys.find((x) => x.id === sk[1]);
        if (sk[1] && !q) throw err(404, "There's no such button");
        if (sk[2]) { if (q.place.startsWith('tv:') && !state.tvs.find((t) => 'tv:' + t.id === q.place)?.ready) throw err(409, 'That PC or TV box isn’t there now'); return {}; }
        if (method === 'DELETE') { state.sent_keys = state.sent_keys.filter((x) => x !== q); return {}; }
        if (q) { Object.assign(q, body); return { id: q.id }; }
        const id = Math.floor(Math.random() * 0xffffffff).toString(16).padStart(8, '0');
        state.sent_keys.push({ id, complete: true, ...body });
        return { id };
      }
      const qr = path.match(/^\/quick-switches(?:\/([0-9a-f]{8})(\/run)?)?$/);
      if (qr) {
        const q = state.quick_switches.find((x) => x.id === qr[1]);
        if (qr[1] && !q) throw err(404, "There's no such quick switch");
        if (qr[2]) {
          const all = clusterView().members.filter((m) => m.plays_devices && (m.state === 'this' || m.state === 'connected'));
          const room = q.room === 'here' ? state.devices.find((x) => x.address === (q.device || q.devices[0]))?.room_id : q.room;
          const order = (q.computers.length ? q.computers : all.filter((m) => !q.room || m.room_id === room).map((m) => m.id)).filter((x) => all.some((m) => m.id === x));
          const moved = q.devices_match ? state.devices.filter((d) => { const [k, v] = q.devices_match.split(':'); return d.traits[k] === v && !q.devices_except.includes(d.address); }).map((d) => d.address) : q.devices;
          if (!moved.length) throw err(409, 'It moves the device its buttons are pressed on. Press them there.');
          const setting = state.devices.find((x) => x.address === (q.device || moved[0]))?.settings.computer || 'default';
          const from = setting === 'default' || setting === 'this' ? state.computers.this.id : setting;
          const to = order[(order.indexOf(from) + 1) % order.length];
          if (!to || to === from) throw err(409, 'No other PC it goes to is online');
          for (const a of moved) { const d = state.devices.find((x) => x.address === a); if (d) d.settings.computer = to === state.computers.this.id ? 'this' : to; }
          recompute();
          return { to: all.find((m) => m.id === to).name };
        }
        if (method === 'DELETE') { state.quick_switches = state.quick_switches.filter((x) => x !== q); return {}; }
        if (method === 'PATCH') { Object.assign(q, clone(body)); return { id: q.id }; }
        const made = { id: Math.floor(Math.random() * 2 ** 32).toString(16).padStart(8, '0'), ...clone(body) };
        state.quick_switches.push(made);
        return { id: made.id };
      }
      const loan = path.match(/^\/devices\/([^/]+)\/(borrow|borrow\/keep|give-back)$/);
      if (loan && method === 'POST') {
        const d = state.devices.find((x) => x.address === loan[1]);
        if (!d) throw err(404, "That device isn't connected now");
        if (loan[2] === 'borrow') { d.lent = { computer: d.settings.computer, held_by: d.held_by }; d.settings.computer = 'this'; d.held_by = null; d.busid = d.busid || '1-9'; }
        else if (!d.lent) throw err(404, "It isn't borrowed any more");
        else if (loan[2] === 'give-back') { d.settings.computer = d.lent.computer; d.held_by = d.lent.held_by; d.lent = null; }
        recompute();
        return { name: d.name };
      }
      const id = path.match(/^\/devices\/([^/]+)\/identify$/);
      if (id && method === 'POST') {
        const d = state.devices.find((x) => x.address === id[1]);
        if (!d || !d.connected) throw Object.assign(new Error("That device isn't connected"), { status: 404 });
        if (!d.identify) throw Object.assign(new Error("This device can't rumble through Blueteeth"), { status: 409 });
        return { identifying: true, ms: 300 };
      }
      const dc = path.match(/^\/devices\/([^/]+)\/disconnect-bluetooth$/);
      if (dc && method === 'POST') {
        const d = state.devices.find((x) => x.address === dc[1]);
        if (!d || !d.connected) throw Object.assign(new Error("That device isn't connected"), { status: 404 });
        if (!d.reconnect_bluetooth) throw Object.assign(new Error('Update the node first: this needs node firmware 0.11.1'), { status: 409 });
        setTimeout(() => { Object.assign(d, { connected: false, node: null, reports_per_s: 0, last_battery: d.battery == null ? d.last_battery : { percent: d.battery, ago_s: 0 } }); recompute(); }, 700);
        return { disconnecting: true };
      }
      const cn = path.match(/^\/devices\/([^/]+)\/node$/);
      if (cn && method === 'POST') {
        const d = state.devices.find((x) => x.address === cn[1]);
        const n = state.nodes.find((x) => x.serial === body.node);
        if (!d || !n) throw err(404, "There's no such device or node");
        if (d.kind === 'audio' && !n.board?.sound) throw err(409, n.name + ' can’t play sound');
        const both = [d].concat(state.devices.filter((x) => x.address === d.pair_with && x.pair_with));
        const wish = { node: n.serial, node_name: n.name, state: 'waiting' };
        const awake = d.connected;
        for (const x of both) x.wish = wish;
        // Asleep, it waits for a press of its home button, which a demo has none of.
        if (awake) {
          setTimeout(() => { for (const x of both) Object.assign(x, { connected: false, node: null, reports_per_s: 0 }); recompute(); }, 700);
          setTimeout(() => { for (const x of both) Object.assign(x, { connected: true, node: n.serial, wish: null, reports_per_s: 66 }); recompute(); }, 3500);
        } else setTimeout(() => { for (const x of both) x.wish = { ...wish, state: 'missed' }; recompute(); }, 12000);
        return { through: n.name, dropped: awake };
      }
      const rc = path.match(/^\/devices\/([^/]+)\/(reconnect|reconnect-bluetooth)$/);
      if (rc && method === 'POST') {
        const d = state.devices.find((x) => x.address === rc[1]);
        if (!d || !d.connected) throw Object.assign(new Error("That device isn't connected"), { status: 404 });
        const mates = [d].concat(state.devices.filter((x) => x.address === d.pair_with));
        if (rc[2] === 'reconnect') {
          // A fresh virtual device: a new bus ID, for the pair too.
          const busid = (d.busid || '1-1').split('-')[0] + '-' + (10 + Math.floor(Math.random() * 80));
          for (const x of mates) if (x.busid) x.busid = busid;
          return { reconnecting: true };
        }
        if (!d.reconnect_bluetooth) throw Object.assign(new Error('Update the node first: this needs node firmware 0.11.1'), { status: 409 });
        d.bluetooth_reconnect = 'asked';
        const node = d.node;
        setTimeout(() => { d.bluetooth_reconnect = 'dropped'; Object.assign(d, { connected: false, node: null, reports_per_s: 0, last_battery: d.battery == null ? d.last_battery : { percent: d.battery, ago_s: 0 } }); recompute(); }, 700);
        setTimeout(() => { d.bluetooth_reconnect = 'back'; Object.assign(d, { connected: true, node, reports_per_s: 66 }); d.room = d.room ? { ...d.room, ago_s: 0 } : { ...state.devices.find((x) => x.room).room, ago_s: 0 }; recompute(); }, 3500);
        setTimeout(() => { d.bluetooth_reconnect = null; }, 60000);
        return { reconnecting: true };
      }
      const up = path.match(/^\/nodes\/([^/]+)\/update$/);
      if (up && method === 'POST') {
        const nd = state.nodes.find((x) => x.serial === decodeURIComponent(up[1]));
        if (!nd) throw Object.assign(new Error('No such node'), { status: 404 });
        if (!nd.plugged_in) throw Object.assign(new Error("The node isn't connected"), { status: 409 });
        if (nd.update && ['sending', 'verifying', 'restarting', 'confirming'].includes(nd.update.state)) throw Object.assign(new Error('An update is already running for this node'), { status: 409 });
        const version = state.firmware_available;
        nd.update = { state: 'sending', percent: 0, error: null, version };
        const step = setInterval(() => {
          if (nd.update.state !== 'sending') return;
          nd.update.percent = Math.min(100, nd.update.percent + 9);
          if (nd.update.percent < 100) return;
          clearInterval(step);
          nd.update.state = 'verifying';
          setTimeout(() => { nd.update.state = 'restarting'; nd.plugged_in = false; }, 1000);
          setTimeout(() => {
            nd.plugged_in = true; nd.firmware = version; nd.update.state = 'confirming';
            if (nd.settings && nd.settings.supported) { nd.settings.quiet_light = true; if (!nd.settings.keys.includes(14)) nd.settings.keys.push(14); }
            // From 0.9.2 the node says whether its Bluetooth is on; it was on before the update.
            if (nd.bluetooth && !nd.bluetooth.supported) nd.bluetooth = { enabled: true, wanted: nd.bluetooth.wanted, supported: true };
            if (nd.bluetooth && nd.bluetooth.enabled !== nd.bluetooth.wanted) setTimeout(() => { nd.bluetooth.enabled = nd.bluetooth.wanted; }, 800);
            // From 0.10 it pairs, syncs bonds (every device is copied to it) and has its own settings.
            if (!nd.pairing) { nd.pairing = true; nd.settings = { supported: true, keys: [1, 2], max_devices: 5, status_light: 'on', quiet_light: false, tx_power_dbm: null }; joinBondSync(); }
          }, 5000);
          setTimeout(() => { nd.update.state = 'done'; }, 12000);
        }, 500);
        return { updating: true, version };
      }
      const bn = path.match(/^\/nodes\/([^/]+)\/borrow$/);
      if (bn && method === 'POST') {
        const nd = state.nodes.find((x) => x.serial === decodeURIComponent(bn[1]));
        if (!nd?.newer_here) throw err(409, 'This PC has no newer firmware for that node');
        const { version } = nd.newer_here;
        const step = (after, change) => setTimeout(() => { change(); recompute(); }, after);
        nd.borrow = { state: 'coming', server: nd.held_by.name, version, error: null, stayed: false };
        nd.newer_here = undefined;
        step(3000, () => { nd.borrow.state = 'updating'; nd.update = { state: 'sending', percent: 40, error: null, version }; });
        step(7000, () => { nd.update.state = 'confirming'; nd.firmware = version; });
        step(10000, () => { nd.borrow.state = 'returning'; nd.update.state = 'done'; });
        step(13000, () => { nd.borrow.state = 'done'; });
        return { borrowing: true, version, from: nd.held_by.name };
      }
      const fl = path.match(/^\/boards\/([^/]+)\/flash$/);
      if (fl && method === 'POST') {
        const drive = decodeURIComponent(fl[1]).toUpperCase();
        if (state.boot_boards.some((b) => ['flashing_table', 'flashing_firmware', 'waiting_for_node'].includes(b.state))) throw Object.assign(new Error('A board is already being flashed; wait for it to finish'), { status: 409 });
        const b = state.boot_boards.find((x) => x.drive === drive && x.state === 'ready');
        if (!b) throw Object.assign(new Error("There's no board in boot mode on drive " + drive + ': any more. Plug it in again with BOOTSEL held'), { status: 409 });
        const version = state.firmware_available;
        Object.assign(b, { state: 'flashing_table', error: null, version });
        setTimeout(() => { b.state = 'flashing_firmware'; }, 2500);
        setTimeout(() => { b.state = 'waiting_for_node'; }, 6000);
        setTimeout(() => {
          const own = '2C:CF:67:11:6A:05';
          const fresh = ident(own, own, 0, { pushing: true });
          setTimeout(() => { Object.assign(fresh, { address: SHARED, shared: true, own_address: false, imported: true, pushing: false, push: { status: 'applied', text: 'now uses the shared Bluetooth address' } }); }, 2500);
          state.nodes.push({ serial: D, name: 'Node 4C27', plugged_in: true, link: 'usb', wifi: { configured: false, state: 'not_set', ssid: null, ip: null, rssi: null, net: 'idle' }, wifi_scan: null, firmware: version, identity: fresh, bluetooth: { enabled: true, wanted: true, supported: true }, pairing: true, settings: { supported: true, keys: [1, 2], max_devices: 5, status_light: 'on', quiet_light: false, tx_power_dbm: null }, signal_offset_db: 0, protocol: 1, devices: 0, max_devices: 5, frames_per_s: 40, dropped: 0, round_trip_ms: 1.0, delay: { typical_ms: 1.2, worst_ms: 3.1, from: 'checks' }, stutter: null });
          joinBondSync();
          Object.assign(b, { state: 'done', serial: D });
        }, 9500);
        return { flashing: true, drive, version };
      }
      if (path === '/serial/flash' && method === 'POST') {
        // An ESP32 board on a USB-serial port (docs/esp32.md): writing takes about 2 minutes; here, 8 s.
        if (state.serial_flash && ['connecting', 'writing', 'waiting_for_node'].includes(state.serial_flash.state)) throw Object.assign(new Error('Another board is being flashed'), { status: 409 });
        const p = state.serial_boards.find((x) => x.port === body.port);
        if (!p) throw Object.assign(new Error((body.port || 'That port') + " isn't a USB-serial port Blueteeth can flash"), { status: 409 });
        if (p.node && body.replace !== p.node) throw Object.assign(new Error(p.port + ' runs node ' + p.node + ". Say that it's to be flashed again"), { status: 409 });
        const again = p.node;
        if (again) { state.nodes = state.nodes.filter((n) => n.serial !== again); p.node = null; recompute(); }
        const total = 1047472;
        const job = { port: p.port, board: 'esp32_atom_u', board_name: 'M5Stack ATOM U (ESP32)', version: '0.11.26', state: 'connecting', done: 0, total, error: null, serial: null };
        state.serial_flash = job;
        let step = 0;
        const tick = setInterval(() => {
          step += 1;
          Object.assign(job, { state: 'writing', done: Math.min(total, Math.round((total * step) / 8)) });
          if (step < 8) return;
          clearInterval(tick);
          job.state = 'waiting_for_node';
          setTimeout(() => {
            const E = 'E53264B708000190';
            state.nodes.push({ serial: E, any_console: true, name: 'Node 0190', plugged_in: true, link: 'usb', board: { sdk: 'esp32_atom_u', name: 'M5Stack ATOM U (ESP32)', updates: true, why: null }, wifi: { configured: false, state: 'not_set', ssid: null, ip: null, rssi: null, net: 'idle' }, wifi_scan: null, firmware: '0.11.26', identity: ident(SHARED, '64:B7:08:00:01:92', 0), bluetooth: { enabled: true, wanted: true, supported: true }, pairing: true, settings: { supported: true, keys: [1, 2], max_devices: 5, status_light: 'on', quiet_light: false, tx_power_dbm: null }, signal_offset_db: 0, protocol: 1, devices: 0, max_devices: 5, frames_per_s: 40, dropped: 0, round_trip_ms: 4.0, delay: { typical_ms: 4.4, worst_ms: 9.8, from: 'checks' }, stutter: null });
            p.node = E;
            Object.assign(job, { state: 'done', serial: E });
          }, 2500);
        }, 1000);
        return { flashing: true, port: p.port, version: job.version };
      }
      // As the service: what is wanted is the node soloing, or each node's own setting.
      const soloDemo = (serial) => {
        for (const x of state.nodes) {
          x.solo = x.serial === serial;
          if (!x.bluetooth) continue;
          x.bluetooth.wanted = serial ? x.solo : x.bluetooth_set !== false;
          if (!x.plugged_in || !x.bluetooth.supported) continue;
          x.bluetooth.enabled = x.bluetooth.wanted;
          if (!x.bluetooth.enabled) for (const d of state.devices) if (d.node === x.serial) Object.assign(d, { connected: false, node: null, busid: null, reports_per_s: 0, latency_ms: null });
        }
        recompute();
      };
      const so = path.match(/^\/nodes\/([^/]+)\/solo$/);
      if (so && method === 'POST') { soloDemo(body.on ? decodeURIComponent(so[1]) : null); return { solo: !!body.on }; }
      const bt = path.match(/^\/nodes\/([^/]+)\/bluetooth$/);
      if (bt && method === 'POST') {
        const nd = state.nodes.find((x) => x.serial === decodeURIComponent(bt[1]));
        if (!nd) throw Object.assign(new Error('No such node'), { status: 404 });
        if (typeof body.enabled !== 'boolean') throw Object.assign(new Error('send {"enabled": true} or {"enabled": false}'), { status: 400 });
        if (!body.enabled && !nd.bluetooth.supported) throw Object.assign(new Error('Needs node firmware 0.9.2 — update it under Nodes → Set up and update'), { status: 409 });
        const was = state.nodes.find((x) => x.solo);
        nd.bluetooth_set = body.enabled;
        if (was) soloDemo(null); else nd.bluetooth.wanted = body.enabled;
        const now = nd.plugged_in && nd.bluetooth.supported;
        if (now) {
          setTimeout(() => {
            nd.bluetooth.enabled = nd.bluetooth.wanted;
            // Off: everything connected through the node drops.
            if (!nd.bluetooth.enabled) for (const d of state.devices) if (d.node === nd.serial) Object.assign(d, { connected: false, node: null, busid: null, reports_per_s: 0, latency_ms: null });
            recompute();
          }, 900);
        }
        return { bluetooth: clone(nd.bluetooth), applies: now ? 'now' : 'conn' };
      }
      if (/^\/nodes\/[^/]+\/wifi\/phone$/.test(path) && method === 'POST') return { ssid: 'Blueteeth-setup-1A2B', password: 'abcd-efgh-jkmn' };
      const sc = path.match(/^\/nodes\/([^/]+)\/wifi\/scan$/);
      if (sc && method === 'POST') {
        const nd = state.nodes.find((x) => x.serial === decodeURIComponent(sc[1]));
        if (!nd) throw Object.assign(new Error('No such node'), { status: 404 });
        const fw = ((v) => v[0] * 1e6 + v[1] * 1e3 + v[2])((nd.firmware || '0.0.0').split('.').map(Number));
        if (!nd.plugged_in) throw Object.assign(new Error('The node isn\'t connected'), { status: 409 });
        if (nd.link === 'wifi' && fw < 21001) throw Object.assign(new Error('Update the node to firmware 0.21.1 to scan over Wi-Fi, or plug it in by USB'), { status: 409 });
        if (fw < 8003) throw Object.assign(new Error('Update the node to firmware 0.8.3 to scan'), { status: 409 });
        const last = nd.wifi_scan ? nd.wifi_scan.networks : [];
        nd.wifi_scan = { scanning: true, networks: last, at: nd.wifi_scan ? nd.wifi_scan.at : null };
        setTimeout(() => {
          nd.wifi_scan = {
            scanning: false, ok: true, at: new Date().toISOString(),
            networks: [
              { ssid: 'HomeNet', rssi: -48, secured: true, channel: 6 },
              { ssid: 'Neighbour 2G', rssi: -67, secured: true, channel: 1 },
              { ssid: 'Guest Cafe', rssi: -74, secured: false, channel: 11 },
              { ssid: 'PrinterSetup', rssi: -86, secured: true, channel: 3 },
            ],
          };
        }, 2000);
        return { scanning: true };
      }
      if (path === '/wifi/saved') {
        state.node_wifi.saved = method === 'DELETE' ? null : { ssid: body.ssid, open: !body.password };
        return {};
      }
      if (path === '/coverage' && method === 'POST') {
        const old = state.coverage.findIndex((x) => x.name.toLowerCase() === body.name.trim().toLowerCase());
        const spot = { ...body, name: body.name.trim(), id: old < 0 ? Math.floor(Math.random() * 2 ** 32).toString(16).padStart(8, '0') : state.coverage[old].id, at: Date.now() / 1000 };
        if (old < 0) state.coverage.push(spot); else state.coverage[old] = spot;
        return { id: spot.id };
      }
      if (path.startsWith('/coverage/') && method === 'PATCH') { const s = state.coverage.find((x) => x.id === path.slice(10)); if (!s) throw err(404, 'No such spot'); s.place = body.place; return {}; }
      if (path.startsWith('/coverage') && method === 'DELETE') { state.coverage = path === '/coverage' ? [] : state.coverage.filter((x) => x.id !== path.slice(10)); return {}; }
      // Phones that play: one joins a few seconds after the code is shown.
      if (path === '/guests/invite') {
        state.guests.open_s = method === 'POST' ? 600 : null;
        if (method !== 'POST') return {};
        if (body.remote) setTimeout(() => { if (state.guests.open_s && !state.guests.playing.some((g) => g.remote)) state.guests.playing.push({ id: 'g2', name: 'Guest', agent: 'Chrome on Android', player: null, choose: !!body.choose, remote: body.remote, device: null, silent: true }); }, 4000);
        else setTimeout(() => { if (state.guests.open_s && !state.guests.playing.length) state.guests.playing.push({ id: 'g1', name: 'Ana', agent: 'Safari on iPhone', player: 3, choose: !!body.choose, device: PHONE, silent: false });
          if (state.guests.playing.length && !state.devices.some((d) => d.address === PHONE)) state.devices.push(dev(PHONE, 'Ana’s phone', { phone: true, node: state.computers.this.id, family: 'Xbox', vendor_id: 0x045e, product_id: 0x0b13, transport: 'le', busid: '1-7', xbox360: 'native', paired: null, settings: { name: null, presentation: 'native', player: 'auto', joycon: 'pair', computer: 'default' } })); }, 4000);
        const box = (x, y) => '<path d="M' + x + ' ' + y + 'h7v7h-7zM' + (x + 1) + ' ' + (y + 1) + 'v5h5v-5zM' + (x + 2) + ' ' + (y + 2) + 'h3v3h-3z" fill-rule="evenodd"/>';
        const qr = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 25 25">' + box(0, 0) + box(18, 0) + box(0, 18) + '</svg>';
        return { id: state.guests.invite = 'i' + Date.now(), links: (state.lan?.urls || []).map((u) => ({ url: u + '/play.html#' + (body.remote ? 'tv.' : '') + 'demo', qr })) };
      }
      if (path.startsWith('/guests/') && method === 'DELETE') { state.guests.playing = state.guests.playing.filter((g) => g.id !== path.slice(8)); if (path.endsWith('g1')) state.devices = state.devices.filter((d) => !d.phone); return {}; }
      if (path === '/rebalance' && method === 'POST') {
        const r = state.rebalance, moved = [];
        r.checking = true;
        const next = () => {
          const m = rebalancePlan().moves[0];
          if (!m) { Object.assign(r, { moving: null, checking: false, last: { at: new Date().toISOString(), by_hand: true, moved } }); return; }
          r.moving = { serial: m.serial, to: m.to };
          setTimeout(() => {
            const pc = state.computers.cluster.members.find((x) => x.id === m.to);
            state.nodes.find((x) => x.serial === m.serial).held_by = pc.this ? undefined : { id: pc.id, name: pc.name };
            moved.push({ serial: m.serial, to: m.to, ok: true });
            next();
          }, 2500);
        };
        setTimeout(next, 400);
        return { asked: true };
      }
      if (path === '/wifi/change' && method === 'POST') {
        const ssid = body.saved ? state.node_wifi.saved.ssid : body.ssid;
        const bad = /wrong/i.test(body.password || '');
        const change = { id: Date.now(), ssid, test: body.test, running: true, nodes: body.nodes.map((serial) => ({ serial, state: 'trying', why: null })) };
        state.node_wifi.change = change;
        setTimeout(() => {
          change.running = false;
          for (const x of change.nodes) {
            const nd = state.nodes.find((y) => y.serial === x.serial);
            if (bad) { x.state = 'went_back'; x.why = 'Wrong password'; continue; }
            x.state = 'kept';
            nd.wifi = { configured: true, state: 'connected', ssid, ip: '192.168.1.41', rssi: -55, net: 'connected' };
          }
        }, 4000);
        return { id: change.id };
      }
      const w = path.match(/^\/nodes\/([^/]+)\/wifi$/);
      if (w) {
        const nd = state.nodes.find((x) => x.serial === decodeURIComponent(w[1]));
        if (!nd) throw Object.assign(new Error('No such node'), { status: 404 });
        if (!nd.wifi) throw Object.assign(new Error('This node\'s firmware is too old for Wi-Fi.'), { status: 409 });
        if (nd.link === 'wifi' || !nd.plugged_in) throw Object.assign(new Error('Plug the node in by USB first.'), { status: 409 });
        if (method === 'DELETE') { nd.wifi = { configured: false, state: 'not_set', ssid: null, ip: null, rssi: null, net: 'idle' }; return {}; }
        if (method === 'POST') {
          if (!body.ssid) throw Object.assign(new Error('The network name is empty.'), { status: 409 });
          const bad = /wrong/i.test(body.password || '');
          nd.wifi = { configured: true, state: 'joining', ssid: body.ssid, ip: null, rssi: null, net: 'idle' };
          setTimeout(() => { nd.wifi = bad ? { configured: true, state: 'wrong_password', ssid: body.ssid, ip: null, rssi: null, net: 'idle' } : { configured: true, state: 'connected', ssid: body.ssid, ip: '192.168.1.41', rssi: -58, net: 'connected' }; }, 2500);
          return { sent: true };
        }
      }
      if (path === '/scan' && method === 'POST') return startScan(body);
      if (path === '/scan' && method === 'DELETE') {
        const sc = state.pairing.scan;
        if (sc && sc.running) { sc.running = false; for (const n of sc.nodes) if (n.state === 'scanning') n.state = 'stopped'; }
        return { stopping: sc ? sc.nodes.length : 0 };
      }
      if (path === '/scan/results' && method === 'DELETE') { state.pairing.scan = null; return { cleared: true }; }
      if (path === '/pair' && method === 'POST') return startPair(body || {});
      if (path === '/pair/input' && method === 'POST') return pairAnswer(body || {});
      if (path === '/pair' && method === 'DELETE') {
        const job = state.pairing.pair;
        if (job && !job.result) { finishPair(job, job.prompt ? 'refused' : 'cancelled'); return { rejected: true }; }
        state.pairing.pair = null;
        return { cleared: true };
      }
      const fg = path.match(/^\/devices\/([^/]+)\/forget$/);
      if (fg && method === 'POST') {
        const addr = decodeURIComponent(fg[1]).toUpperCase();
        const d = state.devices.find((x) => x.address === addr);
        const now = syncing().filter((n) => n.plugged_in).length;
        state.devices = state.devices.filter((x) => x.address !== addr);
        // Its settings are kept unless forgotten completely (settings.rs forget_device).
        state.forgotten = (state.forgotten || []).filter((f) => f.address !== addr);
        if (d && !(body && body.completely)) state.forgotten.push({ address: addr, name: d.settings.name || d.name || null, icon: d.settings.icon || 'auto', color: d.settings.color || '' });
        if (d && d.pair_with) { const mate = state.devices.find((x) => x.address === d.pair_with); if (mate) { mate.pair_with = null; mate.label = mate.settings.name || mate.name; } }
        recompute();
        return { forgotten: true, nodes_now: now, nodes_later: syncing().length - now };
      }
      const lk = path.match(/^\/nodes\/([^/]+)\/look$/);
      if (lk && method === 'PATCH') {
        const serial = decodeURIComponent(lk[1]);
        if (body.icon && !NODE_ICONS.some(([, icons]) => icons.some(([i]) => i === body.icon))) throw err(400, 'icon: must be one of the icons the window offers');
        Object.assign(state.looks.nodes[serial] ||= {}, body);
        return { applies: 'now' };
      }
      // Removing a node (service: node_removal.rs): refused on USB, otherwise its session ends and it leaves the lists.
      const rm = path.match(/^\/nodes\/([^/]+)\/forget$/);
      if (rm && method === 'POST') {
        const nd = nodeOf(decodeURIComponent(rm[1]));
        if (!nd) throw err(404, 'No such node');
        if (nd.plugged_in && nd.link === 'usb') throw err(409, 'Unplug the node from its PC first: while it\u2019s plugged in by USB it stays connected, and would just show up again. Then remove it here.');
        for (const d of state.devices) if (d.node === nd.serial) Object.assign(d, { connected: false, node: null, busid: null, reports_per_s: 0, latency_ms: null });
        state.nodes = state.nodes.filter((x) => x !== nd);
        delete state.looks.nodes[nd.serial];
        recompute();
        return { removed: nd.serial };
      }
      const kept = path.match(/^\/forgotten\/([^/]+)$/);
      if (kept && method === 'DELETE') {
        const addr = decodeURIComponent(kept[1]).toUpperCase();
        if (!(state.forgotten || []).some((f) => f.address === addr)) throw err(404, 'nothing is kept for that device');
        state.forgotten = state.forgotten.filter((f) => f.address !== addr);
        return { removed: true };
      }
      const idm = path.match(/^\/nodes\/([^/]+)\/identity$/);
      if (idm && method === 'POST') {
        const nd = nodeOf(decodeURIComponent(idm[1]));
        if (!nd) throw err(404, 'No such node');
        if (!nd.plugged_in) throw err(409, "The node isn't connected");
        if (!nd.identity) throw err(409, 'Needs node firmware 0.10.1 — update it under Nodes → Set up and update');
        if (nd.identity.shared) throw err(409, 'This node already uses the shared Bluetooth address');
        nd.identity.pushing = true;
        setTimeout(() => { Object.assign(nd.identity, { address: SHARED, shared: true, own_address: false, imported: true, pushing: false, push: { status: 'applied', text: 'now uses the shared Bluetooth address' } }); }, 2500);
        return { sent: true };
      }
      // A node as a Bluetooth controller (service: web/pads.rs).
      const pad = path.match(/^\/nodes\/([^/]+)\/pad$/);
      if (pad && method === 'POST') {
        const nd = nodeOf(decodeURIComponent(pad[1]));
        if (!nd) throw err(404, 'No such node');
        const link = (v) => { nd.pad.link = v; nd.console = { connected: v === 'connected', on: v === 'connected', playing: 0, waiting: 0, most: 1 }; recompute(); };
        if (body.action === 'be') {
          const d = body.device && state.devices.find((x) => x.address === body.device);
          if (body.device && !d) throw err(404, 'There is no such device');
          if (d) d.settings.computer = 'node:' + nd.serial;
          Object.assign(nd.pad, { device: body.device, known: d ? !!d.connected : null });
          link('none');
        } else if (body.action === 'pair') {
          link('pairing');
          setTimeout(() => { if (nd.pad?.link === 'pairing') link('connected'); }, 5000);
        } else link('none');
        return {};
      }
      const nsm = path.match(/^\/nodes\/([^/]+)\/(settings|identify|restart)$/);
      if (nsm && method === 'POST') {
        const nd = nodeOf(decodeURIComponent(nsm[1]));
        if (!nd) throw err(404, 'No such node');
        // On a console from the next time it's plugged in; back to a PC at once.
        if (nsm[2] === 'settings' && body?.usb_port === 'computer') nd.console = null;
        if (nsm[2] === 'settings' && body?.usb_port === 'bluetooth') {
          Object.assign(nd, { pad: { link: 'starting', device: null, known: null }, console: { connected: false, on: false, playing: 0, waiting: 0, most: 1 } });
          setTimeout(() => { if (nd.pad.link === 'starting') nd.pad.link = 'none'; }, 2500);
        }
        if (nsm[2] === 'settings') { const said = nodeSettings(nd, body || {}); recompute(); return said; }
        if (!nd.plugged_in) throw err(409, "The node isn't connected");
        if (!nd.settings || !nd.settings.supported) throw err(409, 'Needs node firmware 0.10 — update it under Nodes → Set up and update');
        if (nsm[2] === 'restart') {
          const on = state.devices.filter((x) => x.connected && x.node === nd.serial);
          nd.plugged_in = false;
          for (const x of on) Object.assign(x, { connected: false, reports_per_s: 0 });
          recompute();
          setTimeout(() => { nd.plugged_in = true; for (const x of on) Object.assign(x, { connected: true, reports_per_s: 66 }); recompute(); }, 4000);
        }
        return { sent: true };
      }
      // The file tools (gui-plan §9): nothing is written in the demo; paths are what the service would use.
      if (path === '/pairings/export' && method === 'POST') {
        if (!body || [...(body.passphrase || '')].length < 8) throw err(400, 'The passphrase needs at least 8 characters');
        const n = ++files.pairings;
        return { path: 'C:\\ProgramData\\Blueteeth\\exports\\Blueteeth pairings ' + new Date().toISOString().slice(0, 10) + (n > 1 ? ' (' + n + ')' : '') + '.blueteeth',
          count: state.devices.filter((d) => d.paired).length, identity: true };
      }
      if (path === '/pairings/import' && method === 'POST') {
        if (!body || !body.file_base64) throw err(400, "That file couldn't be read; choose it again");
        // Any passphrase with "wrong" in it acts as a wrong one.
        if (/wrong/i.test(body.passphrase || '')) throw err(400, 'Wrong passphrase, or not a Blueteeth pairings file');
        return { added: 1, replaced: 2, unchanged: 5, identity: 'kept' };
      }
      if (path.split('?')[0] === '/capture') {
        const d = state.devices.find((x) => x.transport === 'classic') || state.devices[0];
        if (!path.includes('server=')) capture = body.seconds ? demoCapture(body.seconds, d.node || state.nodes[0].serial, d.address) : { ...capture, until: Date.now() };
        return {};
      }
      if (path.split('?')[0] === '/diagnostics' && method === 'POST') {
        const t = new Date().toISOString();
        return { name: 'Blueteeth diagnostics ' + t.slice(0, 10) + ' ' + t.slice(11, 13) + t.slice(14, 16) + '.txt', text: 'Blueteeth diagnostics (demo)\n' + state.nodes.length + ' nodes, ' + state.devices.length + ' devices\n' };
      }
      if (path === '/settings/reset' && method === 'POST') {
        const fresh = defaults();
        const restart = [['usbip_port', 'USB/IP port'], ['window_port', 'Window port']]
          .filter(([k]) => settings.advanced[k] !== fresh.advanced[k])
          .map(([k, label]) => ({ setting: 'advanced.' + k, label, from: settings.advanced[k], to: fresh.advanced[k] }));
        for (const k of Object.keys(settings)) settings[k] = fresh[k];
        for (const d of state.devices) d.settings = { name: null, presentation: 'native', player: 'auto', joycon: 'pair', joycon_partner: '' };
        for (const nd of state.nodes) {
          nd.name = 'Node ' + nd.serial.slice(-4);
          nd.signal_offset_db = 0;
          if (nd.bluetooth) nd.bluetooth.wanted = true;
        }
        recompute();
        return { settings: clone(settings), restart };
      }
      if (path === '/computers' && method === 'POST') {
        // Any well-formed code joins (the demo has no other PC to ask); "WRONG…" codes are refused as wrong.
        const code = String(body.code || '').toUpperCase().replace(/[\s-]/g, '');
        if (!/^[0-9A-HJKMNP-TV-Z]{20}$/.test(code)) throw err(400, 'A join code is 20 letters and digits, such as KQ7M-2XPA-9RTV-HC4D-W8NB');
        const typed = String(body.address || '').trim();
        const isIp = /^\d{1,3}(\.\d{1,3}){3}(:\d+)?$/.test(typed);
        if (!isIp && !/^[A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?(\.[A-Za-z0-9-]+)*(:\d+)?$/.test(typed)) throw err(400, "Type the other server's name or address, such as DESK-PC or 192.168.1.50");
        if (!isIp && /^nowhere/i.test(typed)) throw err(409, 'No server called ' + typed + ' answers on this network. Type its address instead, as its Network page shows it');
        if (code.startsWith('WR0NG')) throw err(409, 'That code is wrong, or has expired: check it on the other computer');
        if (state.computers.joined.length) throw err(409, 'This PC is in a cluster already. Leave it first');
        const id = 'RC' + Array.from({ length: 14 }, () => '0123456789ABCDEF'[Math.floor(Math.random() * 16)]).join('');
        const address = isIp ? typed : '192.168.1.' + (20 + Math.floor(Math.random() * 200));
        const name = isIp ? 'LAPTOP-' + id.slice(-3) : typed.split(':')[0].split('.')[0].toUpperCase();
        state.computers.joined.push({ id, name, host_name: name, address: address.includes(':') ? address : address + ':' + settings.network.port, state: 'connecting', since_s: 0, round_trip_ms: null, devices: 0, slot: 0 });
        state.computers.this.slot = 1;
        state.computers.cluster = clusterView();
        recompute();
        return { id, name };
      }
      if (path === '/computers/settings' && method === 'POST') {
        const { server, path: f, value } = body || {};
        if (!PER_SERVER.includes(f)) throw err(409, f + " isn't a setting that can differ per server");
        const me = state.computers.this.id;
        const id = server === 'this' ? me : server;
        if (id === 'default') { if (value == null) throw err(409, "The cluster default can't be cleared"); perServer.defaults[f] = value; }
        else if (value == null) delete (perServer.servers[id] || {})[f];
        else (perServer.servers[id] ||= {})[f] = value;
        const mine = perServer.servers[me]?.[f];
        putAt(f, mine !== undefined ? mine : perServer.defaults[f]);
        state.computers.cluster = clusterView();
        recompute();
        return { set: true };
      }
      if ((path === '/upgrade' || path === '/upgrade/all') && method === 'POST') {
        if (upgradeBusy()) throw err(409, 'This server is being upgraded already');
        if (path === '/upgrade') { upgradeThis(() => {}); return { upgrade: 'demo' }; }
        upgradeAll();
        return { started: true };
      }
      const back = path.match(/^\/computers\/([^/]+)\/bring-back$/);
      if (back && method === 'POST') {
        const c = state.computers, who = [c.this, ...c.joined].find((p) => p.id === decodeURIComponent(back[1]));
        for (const d of state.devices) if (body.yes && (away[who.id] || []).includes(d.address)) d.settings.computer = who === c.this ? 'this' : who.id;
        delete away[who.id]; delete who.moved_away;
        recompute();
        state.computers.cluster = clusterView();
        return {};
      }
      const plays = path.match(/^\/computers\/([^/]+)\/plays$/);
      if (plays && method === 'POST') {
        const c = state.computers, id = decodeURIComponent(plays[1]);
        const all = [c.this, ...c.joined], who = all.find((p) => p.id === id);
        if (!who) throw err(409, "That server isn't in the cluster");
        const other = all.find((p) => p !== who && !p.idle);
        if (!body.on && !other) throw err(409, 'No other server plays devices, so this one has to');
        who.idle = !body.on;
        if (body.on && away[who.id]) who.moved_away = away[who.id].map((a) => state.devices.find((d) => d.address === a)?.label || a);
        if (!body.on) {
          const name = (p) => (p === c.this ? 'this' : p.id);
          if (settings.computers.default === name(who)) settings.computers.default = name(other);
          away[who.id] = state.devices.filter((d) => d.settings.computer === name(who)).map((d) => d.address);
          if (!away[who.id].length) delete away[who.id];
          for (const d of state.devices) if (d.settings.computer === name(who)) d.settings.computer = 'default';
        }
        recompute();
        state.computers.cluster = clusterView();
        return { plays_devices: !!body.on };
      }
      const pause = path.match(/^\/computers\/([^/]+)\/pause$/);
      if (pause && method === 'POST') {
        const c = state.computers, id = decodeURIComponent(pause[1]);
        const who = id === c.this.id ? c.this : c.joined.find((p) => p.id === id);
        if (!who) throw err(409, "That server isn't in the cluster");
        who.paused = !!body.on;
        return { paused: who.paused };
      }
      if (path === '/computers/leave' && method === 'POST') {
        const c = state.computers;
        c.disabled.push(c.this.slot);
        c.joined = [];
        c.this.slot = freeSlot();
        for (const d of state.devices) if (d.settings.computer && d.settings.computer !== 'this' && d.settings.computer !== 'default') d.settings.computer = 'default';
        settings.computers.default = 'this';
        c.cluster = clusterView();
        recompute();
        return { left: true };
      }
      const at = path.match(/^\/computers\/(RC[0-9A-F]{14})\/address$/);
      if (at && method === 'POST') {
        const p = state.computers.joined.find((x) => x.id === at[1]);
        if (!p) throw err(404, 'No such server');
        const text = String(body?.address ?? '').trim();
        if (text && !/^[A-Za-z0-9.\-\[\]:]+$/.test(text)) throw err(400, JSON.stringify(text) + ' isn’t an IP address or a host name');
        p.host = text || null;
        state.computers.cluster = clusterView();
        return { address: text };
      }
      // A server's name (service: computers/names.rs): shown everywhere; its host name stays what others find it by.
      const nm = path.match(/^\/computers\/(RC[0-9A-F]{14})\/name$/);
      if (nm && method === 'POST') {
        const c = state.computers;
        const p = nm[1] === c.this.id ? c.this : c.joined.find((x) => x.id === nm[1]);
        if (!p) throw err(404, 'No such server');
        const text = String(body?.name ?? '').trim();
        if ([...text].length > 64) throw err(400, 'A server\u2019s name is at most 64 characters');
        if (/[\p{Cc}\p{Cf}\u2028\u2029\u00A0\u2000-\u200A\u3000]/u.test(text)) throw err(400, 'A server\u2019s name can\u2019t have control or invisible characters');
        const host = p.host_name || p.name;
        const shown = text || host;
        if ([c.this, ...c.joined].some((o) => o !== p && o.name.toLowerCase() === shown.toLowerCase())) throw err(409, 'Another server is called ' + shown + ' already');
        const old = p.name;
        p.host_name = host;
        p.name = shown;
        for (const x of [...state.nodes, ...state.devices]) if (x.held_by?.id === p.id) x.held_by.name = shown;
        for (const n of state.nodes) if (n.last_seen?.server === old) n.last_seen.server = shown;
        c.cluster = clusterView();
        recompute();
        return { id: p.id, name: shown };
      }
      const act = path.match(/^\/computers\/(RC[0-9A-F]{14})\/(lost|new-keys)$/);
      if (act && method === 'POST') {
        const c = state.computers;
        const id = act[1];
        if (act[2] === 'new-keys') {
          const p = id === c.this.id ? c.this : c.joined.find((x) => x.id === id);
          if (!p) throw err(404, 'No such server');
          c.disabled.push(p.slot);
          p.slot = freeSlot();
          c.cluster = clusterView();
          return { asked: id };
        }
        const p = c.joined.find((x) => x.id === id);
        if (!p) throw err(404, 'No such computer');
        c.disabled.push(p.slot);
        c.joined = c.joined.filter((x) => x.id !== id);
        for (const o of [c.this, ...c.joined]) { c.disabled.push(o.slot); o.slot = freeSlot(); }
        if (settings.computers.default === id) settings.computers.default = 'this';
        c.cluster = clusterView();
        recompute();
        return { removed: id };
      }
      if (path === '/computers/join-code' && method === 'POST') {
        const join = state.computers.join;
        if (join.locked_s) throw err(409, 'Joining is locked for ' + Math.ceil(join.locked_s / 60) + ' more minute(s) after too many wrong codes');
        const A32 = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';
        const raw = Array.from({ length: 20 }, () => A32[Math.floor(Math.random() * 32)]).join('');
        join.open_s = 600;
        return { code: raw.match(/.{4}/g).join('-'), address: join.address, port: settings.network.port, expires_s: 600 };
      }
      if (path === '/computers/join-code' && method === 'DELETE') { state.computers.join.open_s = null; return {}; }
      const cm = path.match(/^\/computers\/(RC[0-9A-F]{14})$/);
      if (cm && method === 'DELETE') {
        const c = state.computers;
        const id = cm[1];
        if (!c.joined.some((x) => x.id === id) && !c.used_by.some((x) => x.id === id)) throw err(404, 'No such computer');
        const gone = c.joined.find((x) => x.id === id);
        if (gone && gone.slot != null) c.disabled.push(gone.slot);
        c.joined = c.joined.filter((x) => x.id !== id);
        c.used_by = c.used_by.filter((x) => x.id !== id);
        // The devices that played there follow the default again (settings.rs forget_computer).
        for (const d of state.devices) if (d.settings.computer === id) d.settings.computer = 'default';
        if (settings.computers.default === id) settings.computers.default = 'this';
        c.cluster = clusterView();
        recompute();
        return { removed: id };
      }
      throw Object.assign(new Error('Not available in demo'), { status: 501 });
    },
    events(onState, onLog, onStatus) {
      subs.state.push(onState); subs.log.push(onLog);
      onStatus(true);
      timer = setInterval(tick, 1000);
      return () => clearInterval(timer);
    },
  };
}

// Sticks for the stick check-up: 5 s let go, then 4 s round the edge; the left one drifts.
function checkupSticks(t) {
  const at = t % 9, turn = at > 5 ? [Math.cos(at * 2.2) * 0.98, Math.sin(at * 2.2) * 0.98] : null;
  return turn ? [...turn, ...turn] : [0.07 + Math.sin(t * 5) * 0.01, -0.05, 0.01, 0.005];
}
