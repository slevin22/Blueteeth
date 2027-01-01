// Icons and colours of devices and nodes, chosen on their pages (looks.js).
// The ids match DEVICE_ICONS in src/web/settings.rs, which gives Home Assistant the
// Material Design icon of each. These are Blueteeth's own line drawings, in the
// window's 24×24 stroke style; the controller makers' choices are shapes, not logos.
import { store } from './api.js';
import { h, halves, icon, s } from './dom.js';

const PAD = 'M7 7h10a5 5 0 0 1 4.8 6.4l-.6 2.2a2.6 2.6 0 0 1-4.5 1L15 15H9l-1.7 1.6a2.6 2.6 0 0 1-4.5-1l-.6-2.2A5 5 0 0 1 7 7z';
const ring = (x, y, r) => `M${x + r} ${y}a${r} ${r} 0 1 1-${2 * r} 0a${r} ${r} 0 1 1 ${2 * r} 0z`;
const dot = (x, y) => `M${x} ${y}h.01`;

// [id, label, path]
export const DEVICE_ICONS = [
  ['gamepad', 'Gamepad', PAD + 'M7 10v4M5 12h4' + dot(16, 11) + dot(18, 13)],
  ['xbox', 'Xbox style', PAD + ring(7, 11, 1.3) + 'M9.5 13.5v1.5M8.8 14.2h1.5' + dot(17, 10) + dot(18.5, 11.5) + dot(15.5, 11.5)],
  ['playstation', 'PlayStation style', PAD + ring(9.2, 13, 1.1) + ring(14.8, 13, 1.1) + 'M5.5 10.5h2M6.5 9.5v2' + dot(17, 9.5) + dot(18.5, 11)],
  ['switch', 'Switch style', 'M10 3H7.5A3.5 3.5 0 0 0 4 6.5v11A3.5 3.5 0 0 0 7.5 21H10zM14 3h2.5A3.5 3.5 0 0 1 20 6.5v11a3.5 3.5 0 0 1-3.5 3.5H14z' + ring(7, 8.5, 1) + ring(17, 14.5, 1)],
  ['steam', 'Steam style', PAD + ring(7, 11.2, 1.8) + ring(17, 11.2, 1.8)],
  ['classic', 'Classic', 'M7 8h10a4 4 0 0 1 0 8H7a4 4 0 0 1 0-8zM5 12h4M7 10v4' + dot(15.5, 11) + dot(17.5, 13)],
  ['joystick', 'Arcade stick', ring(12, 5.5, 2) + 'M12 7.5V15M4 15h16v4H4z' + dot(8, 17)],
  ['wheel', 'Wheel', ring(12, 12, 9) + ring(12, 12, 2) + 'M3.5 10.5H10M14 10.5h6.5M12 14v7'],
  ['keyboard', 'Keyboard', 'M3 7h18v10H3z' + dot(6.5, 10) + dot(9.5, 10) + dot(12.5, 10) + dot(15.5, 10) + dot(18, 10) + 'M8 14h8'],
  ['mouse', 'Mouse', 'M12 3a5 5 0 0 1 5 5v8a5 5 0 0 1-10 0V8a5 5 0 0 1 5-5zM12 7v3'],
  ['headset', 'Headset', 'M4 15v-3a8 8 0 0 1 16 0v3M4 15h3v5H4zM17 15h3v5h-3z'],
  ['headphones', 'Headphones', 'M4 17v-5a8 8 0 0 1 16 0v5M4 14h3v6H5a1 1 0 0 1-1-1zM20 14h-3v6h2a1 1 0 0 0 1-1z'],
  ['speaker', 'Speaker', 'M7 3h10a1 1 0 0 1 1 1v16a1 1 0 0 1-1 1H7a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1z' + ring(12, 15, 3) + dot(12, 7)],
  ['microphone', 'Microphone', 'M9 6a3 3 0 0 1 6 0v5a3 3 0 0 1-6 0zM5.5 11a6.5 6.5 0 0 0 13 0M12 17.5V21M9 21h6'],
  ['remote', 'Remote', 'M9 3h6a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H9a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zM10 11h4M12 9v4' + dot(12, 6) + dot(10, 16.5) + dot(14, 16.5)],
  ['clicker', 'Presenter', 'M8 3h8a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zM11 9.5v4l3-2z' + dot(12, 17)],
  ['pen', 'Pen', 'M16 3l5 5L9 20l-6 1 1-6zM14 5l5 5'],
  ['trackpad', 'Trackpad', 'M4 4h16v13H4zM4 17v3h16v-3M12 17v3'],
  ['numpad', 'Number pad', 'M6 3h12v18H6z' + dot(9, 7) + dot(12, 7) + dot(15, 7) + dot(9, 11) + dot(12, 11) + dot(15, 11) + dot(9, 15) + dot(12, 15) + dot(15, 15) + dot(12, 18.5)],
  ['phone', 'Phone', 'M8 2h8a2 2 0 0 1 2 2v16a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2zM11 18h2'],
  ['tablet', 'Tablet', 'M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zM11 18h2'],
  ['laptop', 'Laptop', 'M5 5h14v10H5zM2 19h20l-2-4H4z'],
  ['watch', 'Watch', ring(12, 12, 5) + 'M9 7.5 9.5 3h5l.5 4.5M9 16.5l.5 4.5h5l.5-4.5M12 10v2l1.5 1'],
  ['tv', 'TV', 'M3 6h18v12H3zM8 21h8M10 3l2 3 2-3'],
  ['camera', 'Camera', 'M3 8h4l2-3h6l2 3h4v12H3z' + ring(12, 13.5, 3.5)],
  ['light', 'Light', 'M9 18h6M10 21h4M12 3a6 6 0 0 0-3.5 10.9c.6.5 1 1.2 1 2V16h5v-.1c0-.8.4-1.5 1-2A6 6 0 0 0 12 3z'],
  ['fitness', 'Fitness', 'M12 20s-7-4.4-9-8.5C1.6 8.4 3.6 5 7 5c2 0 3.5 1.2 5 3 1.5-1.8 3-3 5-3 3.4 0 5.4 3.4 4 6.5M3 13h4l2-3 3 6 2-3h3'],
  ['bluetooth', 'Bluetooth', 'M7 7l10 10-5 4V3l5 4L7 17'],
  ['person', 'Person', ring(12, 8, 4) + 'M4 21a8 8 0 0 1 16 0'],
  ['baby', 'Little one', ring(12, 12.5, 8.5) + dot(9, 11) + dot(15, 11) + 'M9.5 15a3.5 3.5 0 0 0 5 0M12 4c-1.2 1.6.2 3 1.6 2.2'],
  ['star', 'Star', 'M12 3l2.8 5.7 6.2.9-4.5 4.4 1.1 6.2L12 17.3l-5.6 2.9 1.1-6.2L3 9.6l6.2-.9z'],
  ['heart', 'Heart', 'M12 20s-7-4.4-9-8.5C1.6 8.4 3.6 5 7 5c2 0 3.5 1.2 5 3 1.5-1.8 3-3 5-3 3.4 0 5.4 3.4 4 6.5-2 4.1-9 8.5-9 8.5z'],
  ['crown', 'Crown', 'M3 8l4.5 4L12 5l4.5 7L21 8l-2 10H5zM5 21h14'],
  ['trophy', 'Trophy', 'M7 4h10v5a5 5 0 0 1-10 0zM7 6H4a3 3 0 0 0 3.2 4M17 6h3a3 3 0 0 1-3.2 4M12 14v3M8 21h8v-4H8z'],
  ['bolt', 'Lightning', 'M13 2 4 14h7l-1 8 9-12h-7z'],
  ['fire', 'Fire', 'M12 22a7 7 0 0 0 7-7c0-4-3-6-4-10-2 2-3 4-3 6-1-1-2-2-2-4-3 2-5 5-5 8a7 7 0 0 0 7 7z'],
  ['rocket', 'Rocket', 'M12 15l-3-3c1-5 4-8 11-9-1 7-4 10-8 12zM9 12H5l3-4h4M12 15v4l4-3v-4M6.5 15.5C4.5 16.5 4 20 4 20s3.5-.5 4.5-2.5'],
  ['ghost', 'Ghost', 'M5 21V10a7 7 0 0 1 14 0v11l-2.3-2-2.3 2-2.4-2-2.4 2-2.3-2z' + dot(9.5, 10) + dot(14.5, 10)],
  ['alien', 'Alien', 'M12 3c5 0 8 3 8 7 0 5-5 11-8 11s-8-6-8-11c0-4 3-7 8-7zM7 11l3 2M17 11l-3 2'],
  ['robot', 'Robot', 'M5 8h14v11H5zM12 4v4M9 16h6M2 12v3M22 12v3' + dot(9, 12.5) + dot(15, 12.5) + dot(12, 4)],
  ['skull', 'Skull', 'M12 3a8 8 0 0 0-5 14.2V21h10v-3.8A8 8 0 0 0 12 3zM10.5 21v-2M13.5 21v-2' + ring(9, 11.5, 1.2) + ring(15, 11.5, 1.2)],
  ['sword', 'Sword', 'M14.5 3H21v6.5L10.5 20 4 13.5zM7 16l-3 3 1 1 3-3M8.5 11.5l4 4'],
  ['cat', 'Cat', 'M4 20V9l3-5 3 4h4l3-4 3 5v11zM11 16h2' + dot(9, 13) + dot(15, 13)],
  ['dog', 'Dog', 'M5 7l3-3 2 2h4l2-2 3 3v4c0 5-3 9-7 9s-7-4-7-9zM11 16l1 1 1-1' + dot(9, 12) + dot(15, 12)],
  ['flower', 'Flower', ring(12, 6.5, 2.5) + ring(17.5, 12, 2.5) + ring(12, 17.5, 2.5) + ring(6.5, 12, 2.5) + ring(12, 12, 1.2)],
  ['music', 'Music', 'M9 18V5l11-2v13' + ring(6, 18, 3) + ring(17, 16, 3)],
];

// What a Joy-Con half is unless another icon was chosen; not offered to others. Used together, the two are drawn side
// by side, each in its own colours.
export const JOYCON_ICONS = [
  ['joycon-left', 'Left Joy-Con', 'M16 2.5h-3.5A4.5 4.5 0 0 0 8 7v10a4.5 4.5 0 0 0 4.5 4.5H16z' + ring(12, 8, 1.5) + dot(12, 13.4) + dot(12, 17) + dot(10.4, 15.2) + dot(13.6, 15.2)],
  ['joycon-right', 'Right Joy-Con', 'M8 2.5h3.5A4.5 4.5 0 0 1 16 7v10a4.5 4.5 0 0 1-4.5 4.5H8z' + dot(12, 7) + dot(12, 10.6) + dot(10.4, 8.8) + dot(13.6, 8.8) + ring(12, 16, 1.5)],
];
// Half their width and height: a gradient goes from edge to edge of the drawing.
const JOYCON_BOX = [4, 9.5];

// The icon of a Joy-Con half, or null for anything else.
function joyconIcon(d) {
  const named = /^Joy-Con (?:2 )?\((L|R)\)/.exec(d.name || '');
  const side = d.joycon?.side || (named ? (named[1] === 'L' ? 'left' : 'right') : null);
  return side && 'joycon-' + side;
}

// All but white and black read on both the light and the dark theme.
export const DEVICE_COLORS = [
  ['#ef4444', 'Red'], ['#f97316', 'Orange'], ['#eab308', 'Yellow'], ['#84cc16', 'Lime'],
  ['#22c55e', 'Green'], ['#14b8a6', 'Teal'], ['#0ea5e9', 'Sky'], ['#3b82f6', 'Blue'],
  ['#6366f1', 'Indigo'], ['#a855f7', 'Purple'], ['#ec4899', 'Pink'], ['#a16207', 'Brown'],
  ['#ffffff', 'White'], ['#000000', 'Black'],
];

// What a device is, as src/mqtt/snapshot.rs device_icon judges it: by USB vendor, else its name. (Home Assistant has no
// icon for one Joy-Con: it gets the Switch's.)
export function autoIcon(d) {
  if (d.phone) return 'phone';
  if (d.kind === 'keyboard') return 'keyboard';
  if (d.kind === 'mouse') return 'mouse';
  if (d.kind === 'audio') return /speaker|soundbar|\b(flip|charge|boom|soundlink|soundcore motion)\b/i.test(d.name || '') ? 'speaker' : 'headphones';
  if (d.kind === 'other') return 'bluetooth';
  const half = joyconIcon(d);
  if (half) return half;
  const byVendor = { 0x045e: 'xbox', 0x054c: 'playstation', 0x057e: 'switch', 0x28de: 'steam' }[d.vendor_id];
  if (byVendor) return byVendor;
  const n = String(d.name || '').toLowerCase();
  if (n.includes('xbox')) return 'xbox';
  if (n.includes('dualsense') || n.includes('dualshock') || n === 'wireless controller') return 'playstation';
  if (n.includes('joy-con') || n.includes('pro controller')) return 'switch';
  if (n.includes('steam')) return 'steam';
  if (n.includes('keyboard')) return 'keyboard';
  if (n.includes('mouse')) return 'mouse';
  return 'gamepad';
}

// What a node can have besides the devices' that suit one. The consoles are shapes too, and the raspberry isn't anyone's logo.
const BOARD_ICONS = [
  ['node', 'Node', 'M7 3h10v18H7zM10 7h4' + dot(12, 17)],
  ['node-case', 'Node in its case', 'M9 2.5h6a3 3 0 0 1 3 3v13a3 3 0 0 1-3 3H9a3 3 0 0 1-3-3v-13a3 3 0 0 1 3-3zM10 21.5v-2h4v2M12 11.2v1.6' + ring(12, 8.2, 3) + dot(12, 8.2) + dot(9.8, 16) + dot(14.2, 16)],
  ['pimoroni', 'Pimoroni board', 'M7 4h10v17H7zM10 4V2.5h4V4M4.5 8H7M4.5 12H7M4.5 16H7M17 8h2.5M17 12h2.5M17 16h2.5M10 8.5h4v4.5h-4z' + dot(10.5, 17.2) + dot(13.5, 17.2)],
  ['raspberry', 'Raspberry', 'M12 7.5C10.8 4.4 8.3 2.8 5.5 3c.2 2.8 2.6 4.7 6.5 4.5zM12 7.5C13.2 4.4 15.7 2.8 18.5 3c-.2 2.8-2.6 4.7-6.5 4.5zM7.5 8C4.7 9.6 4.5 13 6 16c1.3 2.5 3.6 4.8 6 5.5 2.4-.7 4.7-3 6-5.5 1.5-3 1.3-6.4-1.5-8M12 11v2.5M8.7 13.5l1.8 2M15.3 13.5l-1.8 2M12 17.5v.5'],
  ['usb', 'USB stick', 'M7.5 9h9v10.5a2 2 0 0 1-2 2h-5a2 2 0 0 1-2-2zM9 9V2.5h6V9M12 13v3' + dot(11, 5.8) + dot(13, 5.8)],
  ['usb-antenna', 'USB adapter with antenna', 'M3.5 7.5h8V17h-8zM5.2 17v4.5h4.6V17M11.5 12h3M14.5 14.5V4a1.6 1.6 0 0 1 3.2 0v10.5zM20.7 3.5a5 5 0 0 1 0 5' + dot(7.5, 10.5)],
  ['chip', 'Chip', 'M7 7h10v10H7zM10 7V3M14 7V3M10 21v-4M14 21v-4M7 10H3M7 14H3M21 10h-4M21 14h-4'],
  ['router', 'Router', 'M4 14h16v6H4zM8 14V6M16 14V6' + dot(8, 17) + dot(11, 17) + 'M5.5 4a4 4 0 0 1 5 0M13.5 4a4 4 0 0 1 5 0'],
];
const COMPUTER_ICONS = [
  ['desktop', 'Desktop', 'M2 5h12v9H2zM5 18h6M8 14v4M17 4h5v15h-5zM19 15.5h1' + dot(19.5, 7.5)],
  ['tower', 'Tower PC', 'M6.5 2.5h11v19h-11zM9.5 6h5M9.5 9h5' + ring(12, 16, 1.6)],
  ['monitor', 'Monitor', 'M2.5 4h19v12.5h-19zM12 16.5v4M8 20.5h8'],
  ['all-in-one', 'All-in-one PC', 'M2.5 3.5h19v13h-19zM2.5 13h19M10 16.5l-1 4h6l-1-4'],
  ['mini-pc', 'Mini PC', 'M5 8h14a2.5 2.5 0 0 1 2.5 2.5v4A2.5 2.5 0 0 1 19 17H5a2.5 2.5 0 0 1-2.5-2.5v-4A2.5 2.5 0 0 1 5 8zM6.5 17v2M17.5 17v2M6.5 12.5h4' + dot(17.5, 12.5)],
  ['two-in-one', 'Tablet with keyboard', 'M6 3.5h12v11H6zM3.5 20.5 6 14.5h12l2.5 6zM9.5 17.5h5'],
  ['server', 'Server', 'M4 3h16v6H4zM4 9h16v6H4zM4 15h16v6H4zM12 6h4.5M12 12h4.5M12 18h4.5' + dot(7.5, 6) + dot(7.5, 12) + dot(7.5, 18)],
  ['nas', 'Network storage', 'M4 4h16v15H4zM9.3 4v11M14.7 4v11M4 15h16M6.5 19v2M17.5 19v2' + dot(6.7, 7.5) + dot(12, 7.5) + dot(17.3, 7.5)],
];
const CONSOLE_ICONS = [
  ['console', 'Console', 'M2.5 9h19v7.5h-19zM5.5 12.7h6M5 16.5v2M19 16.5v2' + dot(18, 12.7)],
  ['console-upright', 'Console, upright', 'M8 2.5h8V18H8zM12 18v3.5M5 21.5h14M11 6v5' + dot(13.5, 14.5)],
  ['console-pad', 'Console and controller', 'M3 3.5h18v6H3zM6 6.5h5M8 13h8a4 4 0 0 1 3.9 5l-.4 1.5a2 2 0 0 1-3.5.8L14.8 19H9.2l-1.2 1.3a2 2 0 0 1-3.5-.8L4.1 18A4 4 0 0 1 8 13z' + dot(17.5, 6.5) + dot(9, 16) + dot(15, 16)],
  ['switch-console', 'Switch', 'M7 6H5a3 3 0 0 0-3 3v6a3 3 0 0 0 3 3h2zM17 6h2a3 3 0 0 1 3 3v6a3 3 0 0 1-3 3h-2zM7 6h10v12H7z' + dot(4.5, 10) + dot(19.5, 14)],
  ['switch-two', 'Switch 2', 'M6 5.5H4.5A2.5 2.5 0 0 0 2 8v8a2.5 2.5 0 0 0 2.5 2.5H6zM18 5.5h1.5A2.5 2.5 0 0 1 22 8v8a2.5 2.5 0 0 1-2.5 2.5H18zM6 5.5h12v13H6zM10.2 10.3a1.8 1.8 0 1 1 3.3 1L10.2 15h3.7'],
  ['wii', 'Wii', 'M8.5 2.5h6V17h-6zM11.5 5.5v5M6.5 21.5h11L15.5 17h-7z'],
  ['wii-pad', 'Wii U', 'M4 5.5h16a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-9a2 2 0 0 1 2-2zM7.5 8.5h9v6.5h-9zM12 18.5' + dot(4.7, 9.5) + dot(19.3, 9.5) + dot(19.3, 13)],
  ['cube', 'GameCube', 'M4 8h16v13H4zM7.5 8V3h9v5M4 13.5h16' + dot(7.5, 17.3) + dot(10.5, 17.3) + dot(13.5, 17.3) + dot(16.5, 17.3)],
  ['ps-three', 'PlayStation 3', 'M2.5 17.5V12c0-3 4-5 9.5-5s9.5 2 9.5 5v5.5zM2.5 13h19M6 15.3h5' + dot(17.5, 15.3)],
  ['ps-four', 'PlayStation 4', 'M5 7.5h17l-3 9H2zM3.5 12h17M14.5 7.5 13 12'],
  ['ps-five', 'PlayStation 5', 'M6 2.5c2.8 1 3.5 2.8 3.5 5V20L6 18zM18 2.5c-2.8 1-3.5 2.8-3.5 5V20l3.5-2zM9.5 7h5M8 21.5h8'],
  ['xbox-old', 'Xbox 360', 'M7.5 2.5h9c-1 3-1.4 6-1.4 9.5s.4 6.5 1.4 9.5h-9c1-3 1.4-6 1.4-9.5S8.5 5.5 7.5 2.5zM12 6v5' + ring(12, 16.5, 1.2)],
  ['xbox-one', 'Xbox One', 'M2 7.5h20v9H2zM12 7.5v9M4.8 12H9' + dot(18.8, 12)],
  ['xbox-tower', 'Xbox Series X', 'M6.5 2.5h11v19h-11zM9.7 13v5.5' + dot(9.7, 6) + dot(12, 6) + dot(14.3, 6) + dot(14.3, 18.5)],
  ['xbox-small', 'Xbox Series S', 'M2 6.5h20v11H2zM16 14.5h3' + ring(8, 12, 2.8) + dot(18.9, 9.7)],
  ['retro', 'Retro console', 'M2 7h20v10.5H2zM2 11.5h20M9.5 7v4.5M5 14.5h4' + dot(15.5, 14.5) + dot(18.5, 14.5)],
  ['cartridge', 'Game cartridge', 'M5 3h14v14.5h-2V21H7v-3.5H5zM8 6.5h8v6H8zM10 21v-2M14 21v-2'],
  ['arcade', 'Arcade cabinet', 'M6 2.5h12v5l-1.5 5L19 15v6.5H5V15l2.5-2.5L6 7.5zM8.5 5.5h7M7.5 12.5h9M10 18.5h4'],
];
const HANDHELD_ICONS = [
  ['handheld', 'Handheld', 'M6 2.5h12v16a3 3 0 0 1-3 3H6zM9 5.5h6v6H9zM8.7 16.5h3M10.2 15v3' + dot(15, 15.5) + dot(14, 18)],
  ['handheld-wide', 'Wide handheld', 'M6 6.5h12a4 4 0 0 1 4 4v3a4 4 0 0 1-4 4H6a4 4 0 0 1-4-4v-3a4 4 0 0 1 4-4zM8.5 9.5h7v5h-7zM4.5 12H6' + dot(18.5, 10.8) + dot(18.5, 13.5)],
  ['handheld-fold', 'Folding handheld', 'M5 2.5h14v9H5zM5 12.5h14v9H5zM8.5 5h7v4h-7zM9.5 15h5v4h-5z' + dot(7, 17) + dot(17, 17)],
  ['handheld-slim', 'Slim handheld', 'M4 8h16a2 2 0 0 1 2 2v4a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-4a2 2 0 0 1 2-2zM7 8v8M17 8v8' + dot(4.5, 12) + dot(19.5, 12)],
  ['deck', 'Steam Deck', 'M4.5 6.5h15A2.5 2.5 0 0 1 22 9v6a2.5 2.5 0 0 1-2.5 2.5h-15A2.5 2.5 0 0 1 2 15V9a2.5 2.5 0 0 1 2.5-2.5zM7.5 6.5v11M16.5 6.5v11M4 14h1.5M18.5 14H20' + dot(4.7, 10) + dot(19.3, 10)],
];
const PHONE_ICONS = [
  ['smartphone', 'Smartphone', 'M8.5 2h7A2.5 2.5 0 0 1 18 4.5v15a2.5 2.5 0 0 1-2.5 2.5h-7A2.5 2.5 0 0 1 6 19.5v-15A2.5 2.5 0 0 1 8.5 2zM10.5 19h3' + dot(12, 5)],
  ['phone-back', 'Smartphone, back', 'M8.5 2h7A2.5 2.5 0 0 1 18 4.5v15a2.5 2.5 0 0 1-2.5 2.5h-7A2.5 2.5 0 0 1 6 19.5v-15A2.5 2.5 0 0 1 8.5 2z' + ring(9.7, 6, 1.1) + ring(9.7, 10, 1.1) + dot(13.5, 8)],
  ['phone-fold', 'Folding phone', 'M3 3.5h9v17H3zM12 3.5l8.5-1.5v20L12 20.5M16.5 18.5v.01' + dot(7.5, 6.5)],
  ['phone-old', 'Phone with keys', 'M7 2h10v20H7zM9.7 5h4.6v5H9.7z' + dot(9.7, 13.5) + dot(12, 13.5) + dot(14.3, 13.5) + dot(9.7, 16) + dot(12, 16) + dot(14.3, 16) + dot(9.7, 18.5) + dot(12, 18.5) + dot(14.3, 18.5)],
];
const ROOM_ICONS = [
  ['home', 'House', 'M3 11l9-8 9 8M5.5 9v11h13V9M10 20v-6h4v6'],
  ['sofa', 'Sofa', 'M5 11V7a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2v4M3 11a2 2 0 0 1 4 0v3h10v-3a2 2 0 0 1 4 0v7H3zM6 18v2M18 18v2'],
  ['bed', 'Bed', 'M3 5v15M3 17h18M21 20v-6a3 3 0 0 0-3-3h-8v6' + ring(6.5, 12.5, 1.6)],
  ['desk', 'Desk', 'M2 9h20M4 9v11M20 9v11M13 9v6h7M16 12h1'],
  ['kitchen', 'Kitchen', 'M7 3v18M4 3v5a3 3 0 0 0 6 0V3M17 21V3c-3 1.5-4 5-4 9h4'],
  ['bath', 'Bathroom', 'M3 12h18v2a5 5 0 0 1-5 5H8a5 5 0 0 1-5-5zM6 12V5.5a2.5 2.5 0 0 1 5 0M7 19l-1 2M17 19l1 2'],
  ['stairs', 'Stairs', 'M3 20h5v-5h5v-5h5V5h3'],
  ['garage', 'Garage', 'M3 21V9l9-5 9 5v12M7 21v-9h10v9M7 15h10M7 18h10'],
  ['tree', 'Outside', 'M12 3l5 7h-3l4 6H6l4-6H7zM12 16v5'],
  ['book', 'Books', 'M12 6c-2-1.5-5-2-9-2v14c4 0 7 .5 9 2 2-1.5 5-2 9-2V4c-4 0-7 .5-9 2zM12 6v14'],
];
const fromDevices = (...ids) => DEVICE_ICONS.filter(([id]) => ids.includes(id));
// [heading, icons]
export const NODE_ICONS = [
  ['Boards and adapters', BOARD_ICONS],
  ['Computers', fromDevices('laptop').concat(COMPUTER_ICONS)],
  ['Consoles', CONSOLE_ICONS],
  ['Handhelds', HANDHELD_ICONS],
  ['Phones and tablets', PHONE_ICONS.concat(fromDevices('tablet'))],
  ['Rooms', ROOM_ICONS.concat(fromDevices('tv', 'light'))],
  ['Other', fromDevices('gamepad', 'joystick', 'wheel', 'speaker', 'headphones', 'fitness', 'music', 'bluetooth', 'person', 'baby', 'star', 'heart', 'crown', 'bolt', 'fire', 'rocket', 'ghost', 'robot', 'cat', 'dog', 'flower')],
];

const ALL = new Map(DEVICE_ICONS.concat(JOYCON_ICONS, ...NODE_ICONS.map(([, icons]) => icons)).map(([id, , path]) => [id, path]));
const isColor = (c) => /^#[0-9a-f]{6}$/i.test(c || '');

// ---------- gradients (service: src/web/looks.rs) ----------
// A device's, or null: only while it still has the first of its colours.
export function gradientOf(address, color) {
  const g = store.state?.looks?.gradients?.[address];
  return g && g.stops?.length > 1 && g.stops[0].color === color ? g : null;
}
export const gradientCss = (g) => 'linear-gradient(' + g.angle + 'deg, ' + g.stops.map((s) => s.color + ' ' + s.at + '%').join(', ') + ')';

// Each drawing has its own, as one in a hidden part of the page isn't drawn elsewhere. Numbered from the start for every
// drawing of the page, so that an unchanged page stays unchanged.
let drawn = 0;
function gradientStroke(g, [wide, high]) {
  if (!drawn) queueMicrotask(() => { drawn = 0; });
  const id = 'grad-' + ++drawn + '-' + g.angle + '-' + g.stops.map((s) => s.color.slice(1) + s.at).join('-');
  // As CSS draws it in a box: through the middle, long enough for the corners.
  const a = (g.angle * Math.PI) / 180, x = Math.sin(a), y = -Math.cos(a);
  const half = wide * Math.abs(x) + high * Math.abs(y);
  const n = (v) => v.toFixed(2);
  return [id, s('linearGradient', { id, gradientUnits: 'userSpaceOnUse', x1: n(12 - x * half), y1: n(12 - y * half), x2: n(12 + x * half), y2: n(12 + y * half) },
    g.stops.map((stop) => s('stop', { offset: stop.at + '%', 'stop-color': stop.color })))];
}

// ---------- drawing ----------
// A device's icon in its colour or gradient (`settings`: its own, or a forgotten device's kept ones).
// Joy-Cons used together: both halves.
export function deviceIcon(d, size = 20, settings = d.settings || {}) {
  const both = d.address && store.state ? halves(store.state, d) : [d];
  if (both.length === 2) return pairIcon(both, size);
  return iconById(chosenIcon(settings) || autoIcon(d), size, colorOf(d, settings));
}

const chosenIcon = (settings) => (settings?.icon && settings.icon !== 'auto' ? settings.icon : null);
const colorOf = (d, settings = d.settings || {}) => gradientOf(d.address || settings.address, settings.color) || settings.color;

// The left and the right half as one drawing, or, if another icon was chosen for one of them, as two. The Switch's icon
// is both halves already.
function pairIcon(both, size) {
  const own = both.map((d) => { const id = chosenIcon(d.settings); return id === 'switch' ? null : id; });
  if (own.some(Boolean)) return h('span', { class: 'duoicon' }, both.map((d, i) => iconById(own[i] || autoIcon(d), Math.round(size * 0.8), colorOf(d))));
  const out = icon('', size, { class: 'devicon' });
  out.replaceChildren(...both.map((d, i) => {
    const color = colorOf(d);
    const [stroke, gradient] = color?.stops ? gradientStroke(color, JOYCON_BOX) : [];
    return s('g', { transform: 'translate(' + (i ? 5.5 : -5.5) + ' 0)', stroke: stroke ? 'url(#' + stroke + ')' : isColor(color) ? color : null },
      gradient, s('path', { d: JOYCON_ICONS[i][2] }));
  }));
  return out;
}

// `color`: #rrggbb, a gradient, or nothing.
export function iconById(id, size = 20, color = null) {
  const path = ALL.get(id) || ALL.get('gamepad');
  if (!color?.stops) return icon(path, size, { class: 'devicon', style: { color: isColor(color) ? color : '' } });
  const [stroke, gradient] = gradientStroke(color, id.startsWith('joycon-') ? JOYCON_BOX : [10, 10]);
  const out = icon(path, size, { class: 'devicon', stroke: 'url(#' + stroke + ')' });
  out.prepend(gradient);
  return out;
}

// How a node looks: { icon, color }, each empty when not chosen (or not known here).
export function nodeLook(serial) {
  const look = store.state?.looks?.nodes?.[serial] || {};
  return { icon: ALL.has(look.icon) ? look.icon : '', color: isColor(look.color) ? look.color : '' };
}
export function nodeIcon(serial, size = 20) {
  const { icon: id, color } = nodeLook(serial);
  return h('span', { class: 'nodeic', 'aria-hidden': 'true', style: { color, background: color ? color + '2e' : '' } }, icon(ALL.get(id || 'node'), size));
}
