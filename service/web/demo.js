// Demo backend: fake data mirroring the mockup. PATCHes change the in-memory data.
const A = '2307530000006681', B = '44F019C20B7E5D10', C = '9A0C0B7E5D100C7E', D = 'E66138935F2A4C27';

function dev(address, name, o) {
  return Object.assign({
    address, name, label: name, family: name, connected: true, node: A, transport: 'classic', vendor_id: 0, product_id: 0,
    busid: null, pair_with: null, reports_per_s: 66, latency_ms: 0.6, rssi: null, battery: null,
    settings: { name: null, presentation: 'native', player: 'auto', joycon: 'pair' },
  }, o);
}

export function createBackend() {
  const started = new Date(Date.now() - 3 * 3600 * 1000).toISOString();
  const state = {
    service: { version: '0.1.0', usbip: true, started },
    features: { settings: true, pairing: false, forget: false, signal: true, network: true, wifi_setup: true, wifi_scan: true, ota: true, flashing: true, node_bluetooth: true },
    boot_boards: [],
    firmware_available: '0.9.5',
    nodes: [
      { serial: A, name: 'Living room', plugged_in: true, link: 'usb', wifi: { configured: false, state: 'not_set', ssid: null, ip: null, rssi: null, net: 'idle' }, wifi_scan: null, firmware: '0.9.5', bluetooth: { enabled: true, wanted: true, supported: true }, protocol: 1, devices: 4, max_devices: 5, frames_per_s: 212, dropped: 0, round_trip_ms: 1.2 },
      { serial: B, name: 'Bedroom', plugged_in: true, link: 'wifi', wifi: { configured: true, state: 'connected', ssid: 'HomeNet', ip: '192.168.1.40', rssi: -52, net: 'connected' }, firmware: '0.9.2', bluetooth: { enabled: true, wanted: true, supported: true }, protocol: 1, devices: 2, max_devices: 5, frames_per_s: 139, dropped: 2, round_trip_ms: 4.8 },
      { serial: C, name: 'Office', plugged_in: false, link: 'usb', wifi: null, firmware: '0.7.1', bluetooth: { enabled: null, wanted: true, supported: false }, protocol: 1, devices: 0, max_devices: 5, frames_per_s: 0, dropped: 0, round_trip_ms: null },
    ],
    devices: [
      dev('4C:B9:9B:11:2A:01', 'DualSense', { family: 'DualSense Wireless Controller', vendor_id: 0x054c, product_id: 0x0ce6, busid: '1-2', rssi: -52, battery: 80, reports_per_s: 250, latency_ms: 0.8, settings: { name: null, presentation: 'native', player: '1', joycon: 'pair' } }),
      dev('04:03:D6:00:00:EC', 'Joy-Con (L)', { label: 'Joy-Con (L) + (R)', family: 'Switch Pro Controller, from Joy-Con', pair_with: '58:2F:40:00:00:D3', rssi: -63, battery: 55 }),
      dev('58:2F:40:00:00:D3', 'Joy-Con (R)', { label: 'Joy-Con (L) + (R)', family: 'Switch Pro Controller, from Joy-Con', busid: '1-1', pair_with: '04:03:D6:00:00:EC', rssi: -63, battery: 60 }),
      dev('E4:17:D8:30:5B:02', 'TH80 keyboard', { family: 'Keyboard', transport: 'le', rssi: -58, reports_per_s: 12, settings: { name: null, presentation: 'native', player: 'auto', joycon: 'pair' } }),
      dev('7C:BB:8A:44:90:13', 'Xbox Wireless Controller', { node: B, family: 'Xbox controller', transport: 'le', rssi: -77, battery: 45, reports_per_s: 125, latency_ms: 1.1, busid: '2-1', settings: { name: null, presentation: 'native', player: '3', joycon: 'pair' } }),
      dev('D3:55:6E:0A:C2:77', 'MX Master 3S', { node: B, family: 'Mouse', transport: 'le', rssi: -61, reports_per_s: 90 }),
      dev('B8:78:26:5F:11:90', 'Switch 2 Pro Controller', { connected: false, node: null, family: 'Switch Pro Controller', latency_ms: null, reports_per_s: 0 }),
      dev('00:22:D7:7E:41:AA', 'Wii U Pro Controller', { connected: false, node: null, family: 'Wii U Pro Controller', reports_per_s: 0, latency_ms: null, settings: { name: null, presentation: 'xbox360', player: 'auto', joycon: 'pair' } }),
      dev('A4:11:62:09:3C:5D', 'DualShock 4', { connected: false, node: null, family: 'DualShock 4', reports_per_s: 0, latency_ms: null }),
    ],
    players: { slots: 4, assigned: { 1: null, 2: null, 3: null, 4: null } },
  };
  const settings = {
    general: { autostart: true, open_on_start: 'first_run', window: 'app', theme: 'dark', notifications: 'problems', check_updates: true },
    controllers: { presentation: 'native', nintendo_layout: 'position', joycon: 'pair', deadzone: 0, rumble: 100, battery_warning: 20, idle_minutes: 15 },
    players: { slots: 4, on_leave: 'keep', pinned_away: 'hold' },
    pairing: { scan_seconds: 20, bootsel_pairing: true, unknown: 'refuse' },
    roaming: { by_signal: true, window_ms: 150, margin_db: 6, prefer_last: true, weak_dbm: -80, check_ms: 1500, deny_s: 10, handoff: false },
    network: { wifi_nodes: false, discovery: 'mdns', port: 47130, keep_devices_s: 5, latency_warn_ms: 15, lan_window: false },
    advanced: { usbip_port: 3240, window_port: 47800, passthrough: ['054C:0CE6'], read_reports: true, log_detail: 'normal', keep_logs_days: 7, firmware_file: '' },
  };
  const ago = (min, s = 0) => new Date(Date.now() - (min * 60 + s) * 1000).toISOString();
  const log = [
    [3, 'info', 'Service', 'Roamba service started.'],
    [3, 'info', 'Living room', 'Node ready: firmware 0.7.1, shared identity.'],
    [3, 'info', 'Bedroom', 'Node ready: firmware 0.5.1, shared identity.'],
    [3, 'info', 'Service', 'usbip-win2 found. Listening on 127.0.0.1:3240 and :47800.'],
    [2, 'info', 'Living room', 'DualSense connected. Presented as DualSense, player 1 (pinned).'],
    [2, 'info', 'Living room', 'TH80 keyboard connected.'],
    [2, 'info', 'Bedroom', 'MX Master 3S connected (the room it used last; Living room within 6 dB).'],
    [1, 'error', 'Office', 'Node unplugged. Its devices: none connected.'],
    [1, 'info', 'Living room', 'DualSense battery 20 %, charging.'],
    [1, 'info', 'Living room', 'Joy-Con (L) connected.'],
    [1, 'info', 'Living room', 'Joy-Con (R) connected.'],
    [0, 'info', 'Service', 'Joy-Con (L) and Joy-Con (R) merged as one Pro Controller, player 2.'],
    [0, 'warn', 'Living room', 'Xbox Wireless Controller: link -83 dBm for 1.5 s, let go. Refusing it here for 10 s.'],
    [0, 'info', 'Bedroom', 'Xbox Wireless Controller connected (-62 dBm; Living room -71). Presented as Xbox controller, player 3.'],
  ].map(([m, level, source, text], i) => ({ seq: i + 1, time: ago(m * 20 / 3 + 1, i), level, source, text }));

  const isMouseKb = (d) => /keyboard|mouse|master/i.test(d.family + ' ' + d.name);
  function recompute() {
    const slots = settings.players.slots;
    state.players.slots = slots;
    const as = {};
    for (let i = 1; i <= slots; i++) as[i] = null;
    const shown = state.devices.filter((d) => !(d.name === 'Joy-Con (L)' && d.settings.joycon === 'pair'));
    for (const d of shown) {
      const p = Number(d.settings.player);
      if (p >= 1 && p <= slots && !as[p]) as[p] = d.address;
    }
    for (const d of shown) {
      if (d.settings.player !== 'auto' || !d.connected || isMouseKb(d)) continue;
      const free = Object.keys(as).find((k) => !as[k]);
      if (free) as[free] = d.address;
    }
    state.players.assigned = as;
    for (const n of state.nodes) n.devices = state.devices.filter((d) => d.connected && d.node === n.serial).length;
  }
  recompute();

  // A new board turns up in boot mode a few seconds in, for the Firmware page's Flash Roamba.
  setTimeout(() => { state.boot_boards.push({ drive: 'E', board: 'RP2350', state: 'ready', error: null, serial: null, version: null }); }, 4000);

  // Signal readings (LINK_QUALITY): once a second for each connected device, only from nodes on 0.9.5 or later.
  // The Xbox controller was in the Living room until 5 minutes ago; it's now on the Bedroom node, which is
  // still on 0.9.2 and so sends none until it's updated from the Firmware page.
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
  const subs = { state: [], log: [] };
  let timer = null;

  function tick() {
    readSignal();
    for (const n of state.nodes) if (n.plugged_in) n.frames_per_s = Math.round((n.frames_per_s + (Math.random() - 0.5) * 8) * 10) / 10;
    subs.state.forEach((f) => f(clone(state)));
  }

  const route = (path) => {
    const [p, q] = path.split('?');
    return { p, q: new URLSearchParams(q || '') };
  };

  return {
    seedHistory() {
      const out = {};
      for (const [k, a] of Object.entries(sig)) out[k] = a.map((p) => ({ ...p }));
      return out;
    },
    async get(path) {
      const { p, q } = route(path);
      if (p === '/state') return clone(state);
      if (p === '/settings') return clone(settings);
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
      if (p === '/log') { const a = Number(q.get('after') || 0); return { lines: log.filter((l) => l.seq > a) }; }
      throw Object.assign(new Error('Not found'), { status: 404 });
    },
    async send(method, path, body) {
      await new Promise((r) => setTimeout(r, 120));
      const m = path.match(/^\/devices\/(.+)$/);
      if (method === 'PATCH' && m) {
        const d = state.devices.find((x) => x.address === m[1]);
        if (!d) throw Object.assign(new Error('No such device'), { status: 404 });
        for (const [k, v] of Object.entries(body)) {
          if (!(k in d.settings)) throw Object.assign(new Error('Unknown setting ' + k), { status: 400 });
          d.settings[k] = v;
        }
        d.label = d.settings.name || (d.name.startsWith('Joy-Con') && d.settings.joycon === 'pair' ? 'Joy-Con (L) + (R)' : d.name);
        const mate = d.pair_with && state.devices.find((x) => x.address === d.pair_with);
        if (mate && 'joycon' in body) { mate.settings.joycon = body.joycon; mate.label = mate.settings.name || (body.joycon === 'pair' ? 'Joy-Con (L) + (R)' : mate.name); d.label = d.settings.name || (body.joycon === 'pair' ? 'Joy-Con (L) + (R)' : d.name); }
        recompute();
        return { device: clone(d), applies: 'now' };
      }
      if (method === 'PATCH' && path === '/settings') {
        const walk = (dst, src) => { for (const [k, v] of Object.entries(src)) { if (!(k in dst)) throw Object.assign(new Error('Unknown setting ' + k), { status: 400 }); if (v && typeof v === 'object' && !Array.isArray(v)) walk(dst[k], v); else dst[k] = v; } };
        walk(settings, body);
        if (body.players) recompute();
        const adv = body.advanced && ('usbip_port' in body.advanced || 'window_port' in body.advanced);
        return { settings: clone(settings), applies: adv ? 'restart' : body.roaming ? 'conn' : 'now' };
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
            // From 0.9.2 the node says whether its Bluetooth is on; it was on before the update.
            if (nd.bluetooth && !nd.bluetooth.supported) nd.bluetooth = { enabled: true, wanted: nd.bluetooth.wanted, supported: true };
            if (nd.bluetooth && nd.bluetooth.enabled !== nd.bluetooth.wanted) setTimeout(() => { nd.bluetooth.enabled = nd.bluetooth.wanted; }, 800);
          }, 5000);
          setTimeout(() => { nd.update.state = 'done'; }, 12000);
        }, 500);
        return { updating: true, version };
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
          state.nodes.push({ serial: D, name: 'Node 4C27', plugged_in: true, link: 'usb', wifi: { configured: false, state: 'not_set', ssid: null, ip: null, rssi: null, net: 'idle' }, wifi_scan: null, firmware: version, bluetooth: { enabled: true, wanted: true, supported: true }, protocol: 1, devices: 0, max_devices: 5, frames_per_s: 40, dropped: 0, round_trip_ms: 1.0 });
          Object.assign(b, { state: 'done', serial: D });
        }, 9500);
        return { flashing: true, drive, version };
      }
      const bt = path.match(/^\/nodes\/([^/]+)\/bluetooth$/);
      if (bt && method === 'POST') {
        const nd = state.nodes.find((x) => x.serial === decodeURIComponent(bt[1]));
        if (!nd) throw Object.assign(new Error('No such node'), { status: 404 });
        if (typeof body.enabled !== 'boolean') throw Object.assign(new Error('send {"enabled": true} or {"enabled": false}'), { status: 400 });
        if (!body.enabled && !nd.bluetooth.supported) throw Object.assign(new Error('Needs node firmware 0.9.2 — update it from the Firmware box'), { status: 409 });
        nd.bluetooth.wanted = body.enabled;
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
      const sc = path.match(/^\/nodes\/([^/]+)\/wifi\/scan$/);
      if (sc && method === 'POST') {
        const nd = state.nodes.find((x) => x.serial === decodeURIComponent(sc[1]));
        if (!nd) throw Object.assign(new Error('No such node'), { status: 404 });
        if (nd.link === 'wifi' || !nd.plugged_in) throw Object.assign(new Error('Plug the node into this PC by USB to set up Wi-Fi'), { status: 409 });
        if (!nd.firmware || ((v) => v[0] * 1e6 + v[1] * 1e3 + v[2])(nd.firmware.split('.').map(Number)) < 8003) throw Object.assign(new Error('Update the node to firmware 0.8.3 to scan'), { status: 409 });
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
