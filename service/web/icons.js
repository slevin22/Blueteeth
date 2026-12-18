// Device icons and colours, chosen on a device's page (settings `icon`, `color`).
// The ids match DEVICE_ICONS in src/web/settings.rs, which gives Home Assistant the
// Material Design icon of each. These are Blueteeth's own line drawings, in the
// window's 24×24 stroke style; the controller makers' choices are shapes, not logos.
import { icon } from './dom.js';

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

// Colours that read on both the light and the dark theme.
export const DEVICE_COLORS = [
  ['#ef4444', 'Red'], ['#f97316', 'Orange'], ['#eab308', 'Yellow'], ['#84cc16', 'Lime'],
  ['#22c55e', 'Green'], ['#14b8a6', 'Teal'], ['#0ea5e9', 'Sky'], ['#3b82f6', 'Blue'],
  ['#6366f1', 'Indigo'], ['#a855f7', 'Purple'], ['#ec4899', 'Pink'], ['#a16207', 'Brown'],
];

// What a device is, as src/mqtt/snapshot.rs device_icon judges it: by USB vendor, else its name.
export function autoIcon(d) {
  if (d.kind === 'keyboard') return 'keyboard';
  if (d.kind === 'mouse') return 'mouse';
  if (d.kind === 'other') return 'bluetooth';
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

const pathOf = (id) => (DEVICE_ICONS.find(([i]) => i === id) || DEVICE_ICONS[0])[2];

// A device's icon in its colour (`settings`: its own, or a forgotten device's kept ones).
export function deviceIcon(d, size = 20, settings = d.settings || {}) {
  const id = settings.icon && settings.icon !== 'auto' ? settings.icon : autoIcon(d);
  const color = /^#[0-9a-f]{6}$/i.test(settings.color || '') ? settings.color : null;
  return iconById(id, size, color);
}

export function iconById(id, size = 20, color = null) {
  return icon(pathOf(id), size, { class: 'devicon', style: color ? { color } : null });
}
