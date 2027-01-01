// Links from one thing to another, and the way back (docs/gui-plan.md §3.2): following one shows "← Back to …" at the
// top of the page it opens, until another page is opened.
import { h } from './dom.js';

let way = null; // { from: the address left, label: what was there, page: the page it leads to }

const pageOf = (href) => href.replace(/^#\/?/, '').split('/')[0] || 'home';

// Called as a link is followed: `label` is what is being left, such as the device's name.
export const leave = (href, label) => { way = { from: location.hash || '#/', label, page: pageOf(href) }; };

// A link to `href`. `label` names what the page it's on shows; `before` runs first, such as to open a form there.
export const linkTo = (href, text, label, { cls = 'link', before, ...more } = {}) => h('a', { class: cls, href, ...more,
  onclick: (e) => { if (before) before(e); leave(href, label); } }, text);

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
