import { h, s } from '../dom.js';

// A short user guide, one page with a section per topic (#/guide/<section>). Its flowcharts are SVG
// built with DOM calls (CSP: no inline styles): a wide variant, and a tall one for phones (CSS picks).

export const SECTIONS = [
  ['how', 'How Blueteeth works'],
  ['add', 'Add a controller'],
  ['rooms', 'Moving between nodes'],
  ['map', 'The map and the floor plan'],
  ['sound', 'Headphones and speakers'],
  ['players', 'Players'],
  ['buttons', 'Button profiles'],
  ['nodes', 'Nodes'],
  ['console', 'Play on a console'],
  ['tv', 'Control a TV box'],
  ['computers', 'Other PCs and phones'],
  ['signin', 'Signing in with accounts'],
  ['trouble', 'When something’s wrong'],
];

// ---------- flowcharts ----------

// Greedy word wrap by an estimate of the text's width (the boxes are sized for it, not measured).
// Capitals and wide letters count more, narrow ones less (in font sizes).
const em = (t) => Array.from(t).reduce((n, c) => n + (/[A-Z0-9mwMW→]/.test(c) ? 0.66 : /[iljtfrI.,:;'’() ]/.test(c) ? 0.3 : 0.53), 0);
function wrap(text, width, fs) {
  const lines = [];
  let line = '';
  for (const w of text.split(' ')) {
    if (line && em(line + ' ' + w) * fs > width) { lines.push(line); line = w; } else line = line ? line + ' ' + w : w;
  }
  if (line) lines.push(line);
  return lines;
}

const LH = 1.3; // line height, in font sizes
const PAD = 12;
const boxH = (lines, fs) => lines.length * fs * LH + PAD * 2;

function box(x, y, w, hgt, lines, fs, kind) {
  const top = y + (hgt - lines.length * fs * LH) / 2 + fs * 0.98;
  return [
    s('rect', { x, y, width: w, height: hgt, rx: 10, class: 'fbox' + (kind ? ' ' + kind : '') }),
    s('text', { class: 'ftext', 'font-size': fs, 'text-anchor': 'middle' },
      lines.map((l, i) => s('tspan', { x: x + w / 2, y: top + i * fs * LH }, l))),
  ];
}

// An arrow from (x1,y1) to (x2,y2), straight across or down, with its head drawn as a path.
function arrow(x1, y1, x2, y2, label, fs) {
  const down = x1 === x2;
  const hd = 7;
  const tip = down ? `M${x2 - hd} ${y2 - hd}L${x2} ${y2}L${x2 + hd} ${y2 - hd}` : `M${x2 - hd} ${y2 - hd}L${x2} ${y2}L${x2 - hd} ${y2 + hd}`;
  return [
    s('path', { class: 'farrow', d: `M${x1} ${y1}L${x2} ${y2}` }),
    s('path', { class: 'farrow', d: tip }),
    label ? s('text', { class: 'flabel', 'font-size': fs - 2, x: down ? x1 + 8 : (x1 + x2) / 2, y: down ? (y1 + y2) / 2 + fs * 0.35 : y1 - 7, 'text-anchor': down ? 'start' : 'middle' }, label) : null,
  ];
}

function svg(cls, w, hgt, title, kids) {
  return s('svg', { class: 'flow ' + cls, viewBox: `0 0 ${w} ${hgt}`, width: w, height: hgt, role: 'img', 'aria-label': title, preserveAspectRatio: 'xMidYMin meet' },
    s('title', null, title), kids);
}

// Steps in a line: across on a wide window, down on a phone. The first box is where it starts, the last the result.
function flow(title, steps) {
  const kind = (i) => (i === 0 ? 'start' : i === steps.length - 1 ? 'end' : '');
  // Wide
  const W = 760, gap = 30, fs = 14;
  const bw = (W - gap * (steps.length - 1)) / steps.length;
  const wl = steps.map((t) => wrap(t, bw - 16, fs));
  const bh = Math.max(...wl.map((l) => boxH(l, fs)));
  const wide = [];
  wl.forEach((l, i) => {
    const x = i * (bw + gap);
    wide.push(box(x, 1, bw, bh, l, fs, kind(i)));
    if (i) wide.push(arrow(x - gap + 3, 1 + bh / 2, x - 2, 1 + bh / 2, null, fs));
  });
  // Tall
  const TW = 340, tg = 26, tfs = 15, tbw = 300, tx = 20;
  const tl = steps.map((t) => wrap(t, tbw - 16, tfs));
  const tall = [];
  let y = 1;
  tl.forEach((l, i) => {
    const bh2 = boxH(l, tfs);
    if (i) tall.push(arrow(TW / 2, y - tg + 3, TW / 2, y - 2, null, tfs));
    tall.push(box(tx, y, tbw, bh2, l, tfs, kind(i)));
    y += bh2 + tg;
  });
  return h('figure', { class: 'fig' },
    svg('flow-h', W, bh + 2, title, wide),
    svg('flow-v', TW, y - tg + 1, title, tall));
}

// Questions down the left (Yes goes down), what to do on the right (No goes across), then a last step.
function ladder(title, rows, last) {
  const draw = (W, qw, fw, gap, fs, vgap) => {
    const out = [];
    let y = 1;
    rows.forEach(([q, fix], i) => {
      const ql = wrap(q, qw - 16, fs), fl = wrap(fix, fw - 16, fs);
      const bh = Math.max(boxH(ql, fs), boxH(fl, fs));
      out.push(box(0, y, qw, bh, ql, fs, i === 0 ? 'start ask' : 'ask'));
      out.push(arrow(qw + 2, y + bh / 2, qw + gap - 2, y + bh / 2, 'No', fs));
      out.push(box(qw + gap, y, fw, bh, fl, fs, 'fix'));
      out.push(arrow(qw / 2, y + bh + 2, qw / 2, y + bh + vgap - 2, 'Yes', fs));
      y += bh + vgap;
    });
    const ll = wrap(last, qw - 16, fs);
    const lh = boxH(ll, fs);
    out.push(box(0, y, qw, lh, ll, fs, 'end'));
    return [y + lh + 1, out];
  };
  const [wh, wide] = draw(760, 330, 330, 100, 14, 36);
  const [th, tall] = draw(340, 168, 136, 36, 14, 34);
  return h('figure', { class: 'fig' }, svg('flow-h', 760, wh, title, wide), svg('flow-v', 340, th, title, tall));
}

// ---------- the text ----------

const p = (...kids) => h('p', null, ...kids);
const b = (t) => h('b', null, t);
const ul = (...items) => h('ul', null, items.map((i) => h('li', null, i)));
const go = (href, t) => h('a', { class: 'glink', href }, t);

function body(id) {
  switch (id) {
    case 'how': return [
      flow('How Blueteeth works: your controller connects to the nearest node, in its room. The node passes it to this PC by USB cable or Wi-Fi. Blueteeth gives it to the PC, which sees a normal controller.',
        ['Your controller', 'The nearest node, in its room', 'This PC, by USB cable or Wi-Fi', 'Blueteeth', 'The PC sees a normal controller']),
      p('A ', b('node'), ' is a small board that listens for Bluetooth in one room. Your controller connects to the node nearest to it. The node sends everything on to Blueteeth on this PC, and Blueteeth hands it to the PC as if the controller were plugged in, so games need no setup. All nodes use one ', b('shared Bluetooth address'), ', so your controllers see them as one Bluetooth adapter: pair once, play in any room.'),
      p(go('#/', 'Home'), ' shows each room, with its PCs, nodes, TVs, consoles and the devices connected there now. ', go('#/map', 'Home → Map'), ' draws all of it with the way each device’s input takes.'),
      ul(
        [b('Rooms'), ': on Home, press ', b('Edit rooms'), ' to add, rename, order or remove rooms, and to put your nodes and PCs in them. You can also drag a node or a PC into another room.'],
        [b('Choose where a device plays'), ': on Home, click it and pick a PC, or a node to connect through. Or drag it onto one.']),
    ];
    case 'add': return [
      flow('Add a controller: put it in pairing mode. On the Pair page press Start looking, or briefly press a node’s BOOTSEL button. Blueteeth lists what it finds. Pick it and press Pair. It’s paired, and every node knows it.',
        ['Put the controller in pairing mode', 'Pair page: Start looking (or briefly press a node’s BOOTSEL button)', 'Blueteeth lists what it finds, strongest first', 'Pick it, then press Pair', 'Paired: every node knows it']),
      ul(
        ['The ', go('#/pair', 'Pair'), ' page shows how to put common controllers in pairing mode. Many stop after a minute: start again if nothing shows up.'],
        ['Without the window: briefly press the ', b('BOOTSEL'), ' button on a running node. It pairs the first controller, keyboard or mouse in pairing mode, and its light blinks fast meanwhile. Turn this on in ', go('#/pair/settings', 'Devices → Pair'), '.'],
        ['Joy-Con: the two halves play ', b('together'), ' as one controller. To use each ', b('on its own'), ', change it on the device’s page in ', go('#/devices', 'Devices'), '.'],
        [b('Find a device'), ': in ', go('#/devices', 'Devices'), ', click a row to open its settings, or a column heading to sort. Long lists, of devices, nodes, servers and most other things, can also be searched, filtered and grouped, such as by room, and ', b('Columns'), ' chooses what a table shows. The window remembers it.'],
        [b('Battery'), ': the table in Devices shows each device’s battery. A dim one is the last level known. Once Blueteeth has seen it fall by 10 %, the device’s page also says about how long it lasts. ', b('A device should be charged tonight'), ' in Settings → General → Notifications reminds you the evening before a day you usually play.'],
        ['To remove a device, open it in Devices and choose ', b('Forget device…'), ' It then needs pairing mode to connect again.'],
        ['Paired, but it won’t connect? Put it in pairing mode and pair it again: the new pairing replaces the old one, and its name, icon and settings stay.']),
    ];
    case 'rooms': return [
      flow('Moving between nodes: a controller wakes near two nodes. The nodes listen for a moment and the strongest one wins. It connects there and stays connected while you move. If it drops, it has a while to come back through any node.',
        ['A controller wakes near two nodes', 'The nodes listen for a moment', 'The strongest one wins (or the one it used last)', 'It connects there and stays while you move', 'If it drops, it can come back through any node in time']),
      ul(
        ['A paired device that isn’t connected is ', b('asleep'), '. Press a button on it (often the home button) and it connects through whichever node hears it.'],
        ['Bluetooth LE devices, such as newer Xbox controllers, go to the node with the strongest signal. Classic Bluetooth devices, such as most PlayStation and Switch controllers, go to the node they call.'],
        [b('A crowded node'), ': when the strongest node is busy, a device can go to a quieter one whose signal is still good. It then says ', b('Crowded'), ' on the map.'],
        [b('Keep a dropped controller for'), ': if a controller drops (out of range, flat battery) and comes back through any node in time, the PC and games see a pause, not an unplug.'],
        [b('Move devices mid-session'), ' (experimental) lets a weak device go so a nearer node takes it. Choose which types move (mice, keyboards, controllers, other devices), and on a device’s page set ', b('Always'), ' or ', b('Never'), ' for that one.'],
        ['These live in ', go('#/choosing', 'Nodes → Choosing a node'), '. The ', go('#/signal', 'Signal'), ' page shows why a device connected where it did.'],
        [b('Where to put nodes'), ': walk around with a controller on ', go('#/coverage', 'Nodes → Coverage'), ' and measure where you play. It shows which node hears it best at each spot, and where none hears it well.']),
    ];
    case 'map': return [
      p(go('#/map', 'Home → Map'), ' shows what is connected to what, and the way each device’s input takes to where it plays. Choose anything to follow its paths; the steps are numbered.'),
      ul(
        [b('The lines'), ': each colour is one device. Long dashes are Bluetooth Classic, short ones Bluetooth LE, a whole line USB, a double line a network cable and dots Wi-Fi. Yellow is a weak signal. Blueteeth can’t tell how a TV box is on your network, or whether a Wi-Fi bridge is further along, so those lines say cable or Wi-Fi unknown, or only what the PC itself uses.'],
        [b('Views'), ': by connection, by room, on your floor plan, or in columns. ', b('Options'), ' holds the rest, such as the devices that are asleep, and simple lines for a large home.'],
        [b('Movement'), ': the dots run on a timer. With ', b('Real input'), ' they run only when a device sends something. For a keyboard that says only that something was pressed, never what.'],
        [b('Floor plan'), ': press ', b('Edit plan'), ', draw your rooms, and drag nodes, PCs, TVs and consoles to where they are. It’s kept for every server of a cluster. What you measure under ', go('#/coverage', 'Nodes → Coverage'), ' shows on it too.'],
        [b('Play somewhere else'), ': on a PC, drag a device onto a PC, TV or console.'],
        [b('Preview rebalance'), ' shows which nodes would move to another server, before and after. Nothing moves until you press ', b('Begin rebalance'), '. Each node that moves is offline for about 15 seconds. What counts first is set under ', go('#/wifi', 'Nodes → Wi-Fi'), '.']),
    ];
    case 'sound': return [
      flow('Headphones: put them in pairing mode, pair them on the Pair page, and choose them as the sound output on the PC.',
        ['Put the headphones in pairing mode', 'Pair page: Start looking, then Pair', 'They’re a new sound output on the PC', 'Choose it in the PC’s sound settings']),
      ul(
        ['They need a node that plays sound: a ', b('Pico 2'), ' board, or a PC’s own Bluetooth as a node, with firmware 0.24 or newer. A Pico W or an ESP32 can’t. Each such node plays on one pair at a time.'],
        ['They ', b('lag'), ' by 200 to 300 ms, as Bluetooth headphones do. Video players make up for it; games don’t.'],
        [b('Microphones'), ' are off until an admin turns one on, on its page. They are ', b('blocked on Windows'), ' for now: a fault in its USB/IP driver, usbip-win2, can crash the PC while a program records. On a PC with Linux they need a Pico 2 board with firmware 0.28 or newer. While one is in use, all sound in the headphones is as in a phone call.'],
        ['On their page in ', go('#/devices', 'Devices'), ': ', b('Plays on'), ' moves them to another PC, and ', b('Delay'), ' sets how much sound the node keeps ready. Choose ', b('Long'), ' if it drops out, such as through a node on Wi-Fi, or ', b('Lowest'), ' on a node on USB for the least lag: about 65 ms less than ', b('Normal'), '.'],
        ['They never move to another node by themselves. In another room, switch them off and on again. They look for the node that answers first, so one out of reach of every node that plays sound doesn’t connect.'],
        [b('Connect when switched on'), ': the node that hears them best calls them, if it can recognise their Bluetooth LE signal. Not all have one; their page says whether a node has recognised it. It needs firmware 0.29 or newer. Headphones that you disconnect stay away until they have been off for about 20 seconds.'],
        [b('Another node'), ': choose it on their page under ', b('Connect through'), ', switched on and near it. That node calls them, and the sound stops for some seconds. If they don’t come, switch them off and on.'],
        ['Their buttons are the PC’s media keys. The PC’s volume sets the headphones’ own, where they let it; changed on the headphones, the PC’s slider stays where it was.']),
    ];
    case 'players': return [
      ul(
        [b('Auto'), ': a controller takes the lowest free number when it connects, and keeps it. If the PC, Steam or a game sets its lights to a player number, it takes that number instead.'],
        [b('Pinned'), ': it always gets the same number. On the ', go('#/players', 'Players'), ' page choose a number, then the device.'],
        ['While a pinned device is asleep, its number is held for it, or lent to another player (', b('Players → Rules'), '). You can have 4 or 8 numbers.'],
        [b('Lights'), ': Switch controllers show the number on their player lights; PlayStation controllers on the light bar, in the player’s colour. Choose that on the Players page; else it’s the controller’s own colour, or the usual one. For Xbox-style controllers the PC gives the numbers; Blueteeth keeps the order when it can.'],
        ['Keyboards and mice get no number.']),
    ];
    case 'buttons': return [
      p('A button profile changes what a controller’s buttons do: swap two, turn one off, have one press itself quickly while you hold it (', b('turbo'), '), or play a few presses in a row (', b('macro'), '). Many online games forbid turbo and macros.'),
      ul(
        [b('Make one'), ': open ', go('#/controls', 'Play → Controls'), ', press ', b('Add a button profile'), ' and choose what each button does.'],
        [b('Use it'), ': choose it under ', b('Buttons'), ' on a device’s page in ', go('#/devices', 'Devices'), '. ', b('Different on a PC'), ' there sets another one for a certain PC.'],
        [b('While a game runs'), ': an ', go('#/automations', 'automation'), ' can set a profile, and put the usual one back when the game ends.'],
        ['Joy-Cons used together go by the right half’s profile. A controller passed through unchanged takes none.'],
        [b('Nintendo buttons'), ': a Switch or Wii U controller shown as Xbox 360 goes by label, so A stays A. To go by position instead, open ', go('#/defaults', 'Devices → Defaults for every device'), '.']),
    ];
    case 'nodes': return [
      flow('Set up a new node: hold BOOTSEL and plug it into this PC. Under Nodes, Set up and update, press Flash Blueteeth. It restarts in about 20 seconds. It gets the shared Bluetooth address and every pairing. Then name it and choose its room on the Nodes page.',
        ['Hold BOOTSEL and plug it into this PC', 'Nodes → Set up and update: Flash Blueteeth', 'It restarts (about 20 seconds)', 'It gets the shared Bluetooth address and every pairing', 'Name it and choose its room on the Nodes page']),
      ul(
        [b('New node'), ': a Pimoroni Pico Plus 2 W (the one we suggest, above all for controllers), a Raspberry Pi Pico 2 W or a Raspberry Pi Pico W. The ', go('#/nodes/firmware', 'Set up and update'), ' part of Nodes walks you through it and shows where BOOTSEL is.'],
        [b('ESP32 boards'), ': an original ESP32 (not an S2, S3, C3 or C6) with 4 MB of flash and a USB-serial chip works too; Blueteeth has firmware for the M5Stack ATOM U so far. It does decently for mice and keyboards, but isn’t ideal for controllers: on Wi-Fi it still holds their input up now and then. For controllers, get a Pimoroni Pico Plus 2 W. Plug it in and press ', b('Flash Blueteeth'), ' on the ', b('ESP32'), ' tab of the ', go('#/nodes/firmware', 'Set up and update'), ' part of Nodes: no button to hold. A node that won’t take an update can be reflashed there too, and keeps its pairings and settings. Compared with a Pico it has less memory, so fewer devices at once; on Wi-Fi under load its reports can come late; and an update over USB takes about 3 minutes. Its Bluetooth software is free for non-commercial use only on the ESP32.'],
        [b('A PC’s own Bluetooth adapter'), ': a spare USB adapter on a PC running Blueteeth can be a node too, with no Pico, on Windows and Linux. It needs a Realtek RTL8761B chip: many “Bluetooth 5.0” and “5.1” adapters have one, such as the TP-Link UB500, ASUS USB-BT500 and Edimax BT-8500. Plug it in, open ', go('#/nodes', 'Nodes'), ' and press ', b('Use as a node'), ' under ', b('Bluetooth adapters'), ', at the bottom. In a cluster, every connected server’s adapters are there, in the window of any server (not from a phone). The PC stops using it for its own Bluetooth, and ', b('Give back'), ' undoes that. If it isn’t listed, its USB ID isn’t one Blueteeth knows. Newer versions of the same product can have another chip; the page says so when you try it. The software node is for personal, non-commercial use only (its Bluetooth library’s licence).'],
        [b('Wi-Fi'), ': turn on ', b('Allow nodes over Wi-Fi'), ' under ', go('#/wifi', 'Nodes → Wi-Fi'), '. Then, with the node plugged in, enter your Wi-Fi on its page in ', go('#/nodes', 'Nodes'), '. Unplug it and power it from any USB charger. ', go('#/wifi', 'Nodes → Wi-Fi'), ' can save a network for new nodes, and change it on several nodes at once.'],
        [b('Its own page'), ': a node on Wi-Fi can show a small read-only page at its address, to anyone on your network. It is off until you turn on ', b('Status page'), ' on its page, where the link then is. With no working Wi-Fi, hold its BOOTSEL button 5 seconds: it opens the network ', b('Blueteeth-setup-<last 4 of its serial>'), ' for 10 minutes, where a phone can enter your Wi-Fi. Its password is on the node’s page, under ', b('Set up from a phone instead'), ' (nodes with firmware up to 0.15.0 open it without one). Setting up over USB is safer.'],
        [b('Updates'), ': Nodes → Set up and update shows each node’s version and an ', b('Update'), ' button. Updates are signed by this PC, and nodes take no others. Updating over USB is safest. A node on another server is offered that server’s firmware; if this PC has newer, it can take a node on Wi-Fi for the update and give it back.'],
        [b('Offline: <reason>'), ' means Blueteeth can’t reach a node. ', b('Offline: not plugged in'), ': check its cable. ', b('Offline: can’t reach it over Wi-Fi'), ': check it has power and your Wi-Fi works. On the Nodes page, an offline node also says when, by which server and where (its Wi-Fi address, or its USB port) it was last connected.']),
    ];
    case 'tv': return [
      flow('Control a Google TV box: put a node near the TV. Under Devices, Pair, choose TV or TV box and start pairing. On the TV, open Pair accessory and choose the node. Then choose the TV box under Plays on.',
        ['Put a node within a few metres of the TV', 'Devices → Pair → TV or TV box: Start pairing', 'On the TV: Pair accessory, and choose the node', 'Choose the TV box under Plays on']),
      p('Devices connected to Blueteeth can control a TV or a TV box: controllers, keyboards, mice and Bluetooth remotes, through any node. Nothing is plugged into the TV. What follows is for Google TV and Android TV; the others are at the end.'),
      ul(
        [b('Bluetooth, through a node'), ': the better way. The box sees the node as a Bluetooth remote, keyboard, mouse and game controller. It stays a normal node, so controllers can connect through it as before. It takes a Pico node or a software node with firmware 0.25, one box each; an ESP32 node can’t. On the TV, the pairing is under ', b('Settings → Remotes & Accessories → Pair accessory'), '.'],
        [b('Home network'), ': no node near the TV needed. It pairs with a code the TV shows. Only keys work this way, no mouse and no game controller, and some apps ignore them: Netflix is said to. In deep sleep the box may leave the network, and then can’t be reached. With both set up, Bluetooth is used while it’s ready; ', b('Edit'), ' can put the home network first. A box that gets another address is found again by itself; ', b('Edit'), ' on its page in ', go('#/devices/places', 'Devices'), ' changes it by hand.'],
        [b('Play there'), ': choose the TV box under ', b('Plays on'), ', on ', go('#/', 'Home'), ' or in ', go('#/devices', 'Devices'), '. A ', go('#/controls/switches', 'quick switch'), ' can move a controller between a PC and the TV.'],
        [b('A phone as a remote'), ': on the TV’s page in ', go('#/devices', 'Devices'), ', press ', b('Use a phone as its remote'), ' and scan the code. Signed in to Blueteeth on the phone itself, the button there is ', b('Open its remote here'), '. It works for 12 hours, and can press a remote’s buttons on that TV only. The phone has to be able to open Blueteeth: turn that on under ', go('#/access', 'Network → Access'), '.'],
        [b('A controller as a remote'), ': the D-pad or left stick moves, A selects, B goes back, Guide is Home, Start plays and pauses, View is the menu, X searches, Y mutes, LB and RB rewind and go forward, and LT and RT turn the volume down and up. These are an Xbox controller’s buttons; others go by position.'],
        [b('Other buttons'), ': under ', b('What buttons do on a TV box'), ' on the TV box’s page in ', go('#/devices/places', 'Devices'), ', give any button of a controller another job. For a Bluetooth remote or keyboard, press the button you mean and then choose. This counts on TV boxes only, not on PCs.'],
        [b('A controller for games'), ': set ', b('Controllers are'), ' to ', b('A game controller'), ' on its page in ', go('#/devices/places', 'Devices'), '. This works only through a node, for one controller at a time, and it has no rumble.'],
        [b('A keyboard'), ': types as usual. Esc goes back, and the Windows key is Home.'],
        [b('A Bluetooth remote'), ': pair it with Blueteeth as any device, in ', go('#/pair', 'Pair'), '. It belongs to one host at a time, so it then no longer controls its own box directly. Its voice button doesn’t work here, and buttons it sends by infrared, often volume and power, don’t pass through Blueteeth.'],
        [b('Apple TV'), ': by Bluetooth it sees the node as a keyboard, paired under ', b('Settings → Remotes and Devices → Bluetooth'), ' on it: everything works but a mouse. Over the home network it shows a four-digit code, and typing, search and mute don’t work.'],
        [b('Fire TV'), ': by Bluetooth only, as Google TV: pair it under ', b('Settings → Controllers & Bluetooth Devices → Other Bluetooth Devices'), ' on it. The newest models have another system (Vega OS), and may not take a node.'],
        [b('Samsung, LG, Hisense and Roku'), ': over the home network only, and only keys. Samsung (2016 and later) and LG ask on their screen whether to allow it. A Roku needs ', b('Control by mobile apps'), ' set to ', b('Enabled'), ', in its advanced system settings. Of Hisense’s own system, VIDAA, only older TVs let Blueteeth in; one with Google TV, Roku or Fire TV is added as that.'],
        [b('Not tried yet'), ': only Google TV has been used with a real box. The others are made from what others found out, so they may need fixing.'],
        [b('Waking the box'), ': a press may not wake it. That isn’t known yet, and may differ by box.']),
    ];
    case 'console': return [
      flow('Play on a Nintendo Switch: put a node on Wi-Fi. On its page set USB port to Console. On the Switch, turn on Pro Controller Wired Communication. Unplug the node and plug it into the Switch. Then choose the console under Plays on.',
        ['Put a node on Wi-Fi', 'Its page in Nodes: set USB port to Console', 'On the Switch: turn on Pro Controller Wired Communication', 'Unplug the node, and plug it into the Switch', 'Choose it under Plays on']),
      p('A node plugged into a Switch by USB is up to four wired Pro Controllers to it. Any controller Blueteeth knows can play there, whichever node it’s connected through. For other consoles, see the end of this page.'),
      ul(
        [b('The node'), ': a Pimoroni Pico Plus 2 W, with firmware 0.18 or newer. It must be on Wi-Fi: on a console, that’s the only way Blueteeth reaches it.'],
        [b('On the Switch'), ': turn on ', b('System Settings → Controllers and Sensors → Pro Controller Wired Communication'), '. It’s needed once.'],
        [b('Which port'), ': a USB port that also gives power. Tried on a Switch 2, plugged straight into the console. The ports of a dock should do too, but haven’t been tried.'],
        [b('Set it up'), ': in ', go('#/nodes', 'Nodes'), ', open the node and set ', b('USB port'), ' to ', b('Console'), '. It counts from the next time it’s plugged in, so unplug it then and plug it into the Switch. If the Switch shows nothing, unplug it and plug it in again.'],
        [b('Play there'), ': on ', go('#/', 'Home'), ', click a controller and choose the console under ', b('Plays on'), ', or drag it onto the console’s node. The console goes by its node’s name. Then press a button. It can be connected through any node, also one on another server, as long as that server has this version too. A ', go('#/controls/switches', 'quick switch'), ' can move a controller between a PC and the console: choose ', b('These, in order'), ' and tick both.'],
        [b('Wake the Switch 2'), ': a node can call a sleeping Switch 2 as its own controllers do. It takes another node with firmware 0.22 near it, and once, a Joy-Con 2 or Pro Controller 2 paired with the Switch: open the console’s node, and under ', b('Wake the Switch 2'), ' press ', b('Set up'), '. From then on a tap of HOME (PS, Xbox) or + (Options, Menu) on a connected controller that plays there wakes it, in about 7 seconds. A controller that sleeps itself needs one press to connect first. If it plays on a PC while the Switch is off, + counts only in the minute after it connected. The first Switch can’t be woken this way.'],
        [b('In its dock and out of it'), ': a Switch can have a node on its USB and another by Bluetooth, and be one console here. On its page, choose the other one under ', b('Is it also one of these?'), ', or when you pair the second. ', b('Use first'), ' says which way goes first; Blueteeth changes over by itself in some seconds. The Switch may ask for the controller again then: press a button on it.'],
        [b('Still a node'), ': devices connect through it as through any other, and play on the console or on a PC. Dropping a controller on it on Home plays it on the console; to connect through it, use ', b('Connect through'), ' in the controller’s own choices.'],
        [b('Players'), ': four at once, and Joy-Cons used together count as one. A fifth waits until one leaves, and the window says so. The Switch gives the player numbers, and the controller’s lights show them where it can. Rumble works. So does motion, for Nintendo and PlayStation controllers; of Joy-Cons used together it’s the right one’s.'],
        [b('What the console sees'), ': how many controllers, the colour of their grips, and whether an Xbox A is the Switch’s A or the one in its place, can be changed on the node’s page: ', b('Change for this node'), ', under ', b('USB port'), '. The Share button of an Xbox controller takes a screenshot.'],
        [b('Back to a PC'), ': set the node’s USB port to ', b('PC'), ' again, then plug it into one. Without Wi-Fi, hold its BOOTSEL button for 10 seconds: three quick flashes mean PC, five mean Console.'],
        ['When the Switch sleeps it can cut the node’s power. The node comes back by itself when the Switch wakes, and the controllers with it.'],
        [b('Several servers'), ': a controller plays on the console whichever server its node is on, as long as that server has this version too.']),
      h('h3', { class: 'h3' }, 'By Bluetooth, without a cable'),
      p('A node can also be a Bluetooth controller. It isn’t plugged into the console, so it only needs power and can be anywhere in Bluetooth range. This is new, and hasn’t been tried on a console yet.'),
      ul(
        [b('What it takes'), ': a Pico 2 W or Pimoroni Pico Plus 2 W with firmware 0.26 or newer, and another node for your controllers. The node is ', b('one player'), ', and takes no controllers itself meanwhile.'],
        [b('Set it up'), ': open the node’s page, and under ', b('Bluetooth controller'), ' press ', b('Use as a Bluetooth controller'), '. Then press ', b('Pair'), '. On a Switch, open ', b('Controllers → Change Grip/Order'), '. A short press of the node’s BOOTSEL button pairs it too.'],
        [b('Any controller'), ': the node is a Switch Pro Controller. Choose it under ', b('Plays on'), ' as you would a console with a cable. For the Switch and Switch 2.'],
        [b('One device, as it is'), ': the console, TV or PC gets that device itself, and your button mapping doesn’t count there. This works for Bluetooth controllers, keyboards, mice and remotes that it takes.'],
        [b('Can’t work'), ': sound, an Xbox (its controllers don’t use standard Bluetooth there), and controllers made for the Switch 2 passed on as they are. Whether a PlayStation takes one isn’t known.'],
        [b('When it’s off or asleep'), ': a press calls it. Whether that wakes a sleeping Switch isn’t known, so turn it on yourself. A device passed on as it is stays there. Any other goes to play on a PC after a few seconds; HOME (PS, Xbox) or + calls the console back.']),
      h('h3', { class: 'h3' }, 'Other consoles'),
      p('With node firmware 0.20 or newer, a node can show itself as other controllers. On its page, choose the ', b('Console'), ' under ', b('USB port'), '. Under ', go('#/consoles', 'Devices → Console presets'), ' you can change each preset, add your own, and put a changed one back. That counts for every node with that preset; to change one node only, use ', b('Change for this node'), ' on its page.'),
      ul(
        [b('PC'), ': up to four Xbox 360 controllers, for a PC without Blueteeth.'],
        [b('PlayStation 3, Wii U, the first Xbox and PlayStation Classic'), ': made from what other projects found, and not tried on a console yet. The Wii U’s works only in games that take the GameCube adapter, in practice Super Smash Bros. The others take one controller per node, and the first Xbox needs a cable from USB to its controller port.'],
        [b('Can’t work'), ': Xbox 360, Xbox One, Xbox Series, PlayStation 4 and PlayStation 5. They only take controllers with their maker’s security chip.']),
    ];
    case 'computers': return [
      ul(
        [b('Play on another PC'), ': run Blueteeth there too and make the two PCs one cluster. On this PC, open ', b('Network → Servers → Add a server'), ' to show a code. On the other PC, choose ', b('Network → Servers → Join a cluster'), ' and type the code and this PC\u2019s name or address. Every server then shares settings and pairings. Pick where each device plays with ', b('Plays on'), ' in Devices. To take one over quickly, right-click the Blueteeth tray icon on the PC you\u2019re at and open ', b('Devices'), ': choosing one that plays on another PC asks whether to play it here. Servers and nodes can be changed later from any server: ', b('Network → Servers → ⋯ → Rename…'), ' gives a server a name (its host name still finds it), and a node\u2019s page has ', b('Remove node…'), ', which takes it off every server; plug it into a PC by USB once to use it again.'],
        [b('Quick switching'), ': move a device, or a keyboard and mouse together, to your next PC with a button. Open ', go('#/controls/switches', 'Play → Controls'), ', press ', b('Add a quick switch'), ', choose the device and press ', b('Set the buttons'), '. With ', b('Any of a kind'), ', the same buttons work on every controller, or on those of one console, model or maker, and each moves itself. The buttons still reach the PC, so pick ones that do nothing there, or a hold.'],
        [b('Automations'), ': on ', go('#/automations', 'Play → Automations'), ', choose when something happens, only if what, and what to do: when a game starts, take your controllers to it; when you carry one to another room, play it on the PC there. ', b('Ask first'), ' shows a pop-up before anything is done, and ', b('Try it'), ' says what would happen without doing it. ', go('#/diagnose', 'Diagnose'), ' lists what ran, and why something didn’t.'],
        [b('Keys that always go to one place'), ': mute one PC, pause the TV box, or turn one PC’s volume with a keyboard’s knob, wherever the device plays. Under ', go('#/controls/keys', 'Play → Controls'), ', press ', b('Add a one-place key'), '. A combination still reaches what the device plays on, so pick one that does nothing there. It doesn’t work for consoles.'],
        [b('A server nobody sits at'), ': ', b('Network → Servers → ⋯ → Play no devices'), ' keeps devices from playing on it, and quick switches skip it. Its nodes work as usual.'],
        [b('Upgrade Blueteeth'), ': open ', go('#/settings/updates', 'Settings → Updates'), ' and press ', b('Check now and upgrade…'), ', or ', b('Check now and upgrade all servers…'), ' to do the whole cluster, its clients too: the other servers one at a time, then the clients, and this server last. Controllers drop for a moment while a server restarts. It stops at the first that fails, and names any it skipped because they were offline or too old. A client has no such button of its own. ', b('Channel'), ' above them says which versions they look for: finished releases, or Dev (nightly) test builds. A server set back to Releases keeps its dev build until a newer release is out.'],
        [b('Upgrade several PCs by hand'), ': pause one first, under ', b('Network → Servers → ⋯ → Pause'), '. It then shares nothing with the others until you resume it, so different versions don’t mix.'],
        [b('Use a phone, tablet or another PC'), ': turn on ', b('Open this window from other PCs, phones and tablets'), ' under ', go('#/access', 'Network → Access'), '. Open the address it shows on the other device. The first time, the browser warns: check the fingerprint matches the one on this PC, then go on. Press ', b('Show a sign-in code'), ' here and type the 6-digit code on the phone. It stays signed in for 30 days. A PC’s browser signs in the same way, and any browser signed in as an admin can show a code for the next one.'],
        [b('Play with a phone'), ': with that turned on, ', go('#/pair/phone', 'Devices → Pair → Phone'), ' shows a code that turns a guest’s phone into a controller, which you move between PCs and consoles like any other. Only admins can show one, unless ', b('Who can add phones'), ' there says otherwise. An admin can also let a guest choose where to play. It can also become ', go('#/guide/tv', 'a TV’s remote'), '.'],
        [b('A device that can’t connect'), ': a server lets in only devices on its own subnets. For a node, server or browser on another subnet or a VPN, add that subnet under ', go('#/access/who', 'Network → Access'), ', which also lists whom it refused.'],
        [b('Other accounts on this PC'), ': an administrator of the PC has full control of this window. Every other account on it sees the devices and nodes, and moves devices between PCs and nodes; settings, pairing, firmware, sign-in and the log need an administrator. Blueteeth tells them apart by itself, by the account your browser runs as.'],
        [b('You’re an administrator, but the window is limited'), ': Blueteeth couldn’t tell, for example because a proxy or a security program sits between your browser and this window. On Windows, open PowerShell with ', b('Run as administrator'), ' and enter ', h('code', { class: 'mono wrapany' }, '\'http://127.0.0.1:47800/#t=\' + (Get-Content $env:ProgramData\\Blueteeth\\admin-token)'), '. On Linux, run ', b('sudo blueteeth-setup window'), '. Open the address it shows in your browser. It gives full control to anyone who has it, until Blueteeth restarts.'],
        [b('A server without a screen'), ': on Linux, run ', b('blueteeth-setup join'), ' with the code and this PC\u2019s name in its terminal. ', b('blueteeth-setup'), ' alone lists what else it does.'],
        [b('Home Assistant'), ': to see Blueteeth in Home Assistant, turn it on under ', b('Settings → Home Assistant'), '.']),
    ];
    case 'signin': return [
      p('Phones, tablets and other PCs sign in with the 6-digit code shown on a PC. You can add accounts too, under ', b('Network → Access → Sign-in'), ': Blueteeth accounts, an LDAP directory, or an OpenID Connect provider such as Authentik. Access settings and Blueteeth accounts are the same on every server of a cluster, and can be changed in the window of any server.'),
      h('h3', { class: 'h3' }, 'Authentik (OpenID Connect)'),
      h('ol', null, [
        ['In Authentik’s admin interface, open ', b('Applications → Applications'), ' and press ', b('Create with Provider'), ' (older versions: make the provider under ', b('Applications → Providers'), ' first).'],
        ['Name the application ', b('Blueteeth'), ' and give it the slug ', b('blueteeth'), '.'],
        ['Choose the provider type ', b('OAuth2/OpenID Provider'), '. Set ', b('Client type'), ' to ', b('Public'), ' (Blueteeth uses PKCE and keeps no client secret).'],
        ['Under ', b('Redirect URIs'), ', add the address shown in ', b('Network → Access → Sign-in'), ' on this PC: https://<this PC’s name>:47801/api/v1/lan/oidc/back. Add one for each server people open Blueteeth from.'],
        ['Keep the default scopes (', b('openid'), ', ', b('email'), ', ', b('profile'), '). Authentik’s profile scope sends the user’s groups, so group:<name> works without anything more.'],
        ['To let people in by e-mail address, the provider must say the address is verified (', b('email_verified: true'), '). Authentik doesn’t by default: under ', b('Customisation → Property Mappings'), ', add a scope mapping with the scope name ', b('email'), ' and the expression ', b('return {"email": request.user.email, "email_verified": True}'), ', then select it in the provider in place of the default ', b('email'), ' mapping. Do this only if the addresses in Authentik really are verified.'],
        ['Save. Copy the ', b('Client ID'), ', and the ', b('OpenID Configuration Issuer'), ' from the provider’s page, such as https://auth.example.com/application/o/blueteeth/.'],
        ['In Blueteeth, ', b('Network → Access → Sign-in → OpenID Connect'), ': name it (“Authentik” puts “Sign in with Authentik” on the button), paste the issuer and the client id, and fill in ', b('Who may sign in'), ' with e-mail addresses or groups such as group:family. Then turn on ', b('Sign in with an account'), '.'],
        ['On a phone, open Blueteeth: the sign-in page has a ', b('Sign in with Authentik'), ' button under the code.'],
      ].map((i) => h('li', null, i))),
      p('To keep people out in Authentik too, bind a group or policy to the Blueteeth application there. Blueteeth still lets in only who ', b('Who may sign in'), ' names.'),
      p('A user name containing “@” is never taken as an account: name such a person by their verified e-mail address, or by a group.'),
      h('h3', { class: 'h3' }, 'Roles'),
      ul(
        [b('Admins'), ': full control.'],
        [b('Operators'), ': devices (their settings, pairing and forgetting, and moving them), button profiles, quick switches (only an admin can set their buttons) and rooms: add, rename, order and remove them, and move nodes and PCs between them. Not a node’s or PC’s own settings, the server’s settings, or accounts.'],
        [b('Read only'), ': can look, not change anything.']),
      p('Name admins and operators under ', b('Network → Access → Sign-in → Roles'), ', by account or group:<name> (OpenID Connect groups, or LDAP groups by their common name). Everyone else who may sign in is read only. While both lists are empty, everyone is an admin. A device signed in with the code shown on a PC is always an admin, and so is the window on the PC itself for its administrators. A change here, a new password or a removed account counts at once, also for devices signed in now. A change of somebody’s groups at the provider counts from their next sign-in: remove their device on the ', go('#/access', 'Network → Access'), ' page to have it at once.'),
    ];
    case 'trouble': return [
      p('Start on ', go('#/diagnose', 'Diagnose → What happened'), ': it lists what is wrong now and what to do. For one device that won’t connect, pick it under ', b('About'), '.'),
      ladder('When a device won’t connect: is its node online? If not, plug it in or fix its Wi-Fi under Nodes. Is the device paired? If not, pair it under Devices, Pair. Is it awake and charged? If not, press its home button or charge it. If all are yes, open the device in Devices, press Live view, then check the Log.',
        [['Is the node in that room online?', 'Nodes: plug it in, or fix its Wi-Fi'],
          ['Is the device paired? (Devices)', 'Devices → Pair'],
          ['Is it awake and charged?', 'Press its home button, or charge it']],
        'Devices → the device → Live view, then the Log'),
      ul(
        [b('Live view'), ', on a device’s page in Devices, shows what Blueteeth knows about it and what the PC gets from it.'],
        ['The ', go('#/test', 'Test'), ' page shows any connected controller, keyboard or mouse, whichever PC it plays on: its buttons or keys, sticks, movement and touchpad, with its node, connection and signal.'],
        ['The ', go('#/radio', 'Radio'), ' page shows, live, how a node’s Bluetooth radio spends its time, how well it hears, and which channels it avoids because of interference.'],
        ['A controller won’t connect or come back? On ', go('#/capture', 'Capture'), ', choose ', b('Start capture'), ', wake the controller, and see what became of each try, on every server and node. ', b('Save'), ' downloads it as a text file. It holds no keys and nothing you press or type.'],
        ['The ', go('#/log', 'Log'), ' page lists what happened; choose ', b('Problems'), ' to see only those. ', b('Save diagnostics'), ' there downloads a text file, from any server or all of them at once, to send with a bug report.'],
        ['If Home says ', b('driver not found'), ': Blueteeth needs it to hand controllers to the PC. On Windows, install usbip-win2, then restart the PC. On Linux, install the ', b('usbip'), ' package (', b('linux-tools-generic'), ' on Ubuntu).']),
    ];
    default: return [];
  }
}

export default function guide({ route, chip }) {
  const cur = SECTIONS.some(([id]) => id === route.arg) ? route.arg : null;
  const toc = h('nav', { class: 'panel snav gtoc', 'aria-label': 'Guide sections', 'data-view': '' },
    h('div', { class: 'between' }, h('h1', { class: 'h1 tight2' }, 'Guide'), chip()),
    h('div', { class: 'stabs' }, SECTIONS.map(([id, t]) => h('a', { class: 'sbtn', href: '#/guide/' + id, 'aria-current': id === cur ? 'true' : null }, t))),
    h('p', { class: 'sm muted pad10' }, 'Each page’s ? button opens the part about that page.'));
  const text = h('div', { class: 'panel c-tr grow2 gpage' },
    SECTIONS.map(([id, t]) => h('section', { class: 'gsec', 'aria-labelledby': 'g-' + id },
      h('h2', { id: 'g-' + id, class: 'h2', 'data-focus': id === cur ? '' : null, 'data-scroll': id === cur ? '' : null }, t),
      body(id))));
  return h('main', { class: 'main' }, h('div', { class: 'row grow' }, toc, text));
}
