// Links from one thing to another, and the way back (docs/gui-plan.md §3.2): following one shows "← Back to …" at the
// top of the page it opens, until another page is opened.
import { h, icon } from './dom.js';
import { store } from './api.js';

let way = null; // { from: the address left, label: what was there, page: the page it leads to }

const pageOf = (href) => href.replace(/^#\/?/, '').split('/')[0] || 'home';

// Called as a link is followed: `label` is what is being left, such as the device's name.
export const leave = (href, label) => { way = { from: location.hash || '#/', label, page: pageOf(href) }; };

// A link to `href`. `label` names what the page it's on shows; `before` runs first, such as to open a form there.
export const linkTo = (href, text, label, { cls = 'link', before, ...more } = {}) => h('a', { class: cls, href, ...more,
  onclick: (e) => { if (before) before(e); leave(href, label); } }, text);

// Links that take no line of their own (docs/gui-plan.md §3.2): a button joined to a control that opens what is chosen in
// it, a readout that opens where it's from, and a way to the map beside a name.
const OPEN = 'M8 16 16 8M9.5 8H16v6.5', MAP = 'M9 4 3 6.5V20l6-2.5 6 2.5 6-2.5V4l-6 2.5zM9 4v13.5M15 6.5V20';
export const opens = (href, name, label, more) => linkTo(href, icon(OPEN, 18), label, { cls: 'opens', 'aria-label': 'Open ' + name, title: 'Open ' + name, ...more });
export const joined = (control, link) => (link ? h('div', { class: 'joined' }, control, link) : control);
export const tile = (href, label, kids, more) => linkTo(href, [...kids, icon(OPEN, 14, { class: 'tilego' })], label, { cls: 'tile', ...more });
export const onMap = (pick, label) => linkTo('#/map', icon(MAP, 20), label, { cls: 'act mapbtn', 'aria-label': 'Show it on the map', title: 'Show it on the map', before: () => { store.ui.mapPick = pick; } });

// The way back from `page`, or null.
export const cameFrom = (page) => (way && way.page === page && way.from !== location.hash ? way : null);

// Forgets it: once it's taken, or when a page opens that it doesn't lead to (`page`).
export function forgetWay(page) { if (way && way.page !== page) way = null; }

// Goes back by itself, as after saving what was opened from elsewhere; false when there's no way.
export function goBack() {
  if (!way) return false;
  const { from } = way;
  way = null;
  location.hash = from;
  return true;
}
