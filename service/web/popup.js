// The one pop-up over the page (docs/gui-plan.md, "How values are shown"): for a short choice that is made and left, such
// as where a device plays or which icon it has. Not for what is watched or written at length.
import { store, emit } from './api.js';
import { h, icon } from './dom.js';

// { id, title, body, wide, typing, onClose }: `typing` is for one that is typed in, which a click outside doesn't close.
// title and body are functions, called each time the page is drawn, so that it shows
// the state as it is now. A body that has nothing to show any more (its device was forgotten) closes it.
export function openPopup(p) { store.ui.popup = p; emit(); }
export function closePopup() {
  const p = store.ui.popup;
  store.ui.popup = null;
  p?.onClose?.();
  emit();
}

export function popupBox() {
  const p = store.ui.popup;
  const body = p?.body();
  if (!body) { store.ui.popup = null; return null; }
  return h('div', { class: 'popwrap', 'data-key': 'popup-' + p.id, onpointerdown: (e) => { if (e.target === e.currentTarget && !p.typing) closePopup(); } },
    h('div', { class: 'popbox' + (p.wide ? ' wide' : ''), role: 'dialog', 'aria-modal': 'true', 'aria-labelledby': 'pop-h', tabindex: -1 },
      h('div', { class: 'between' }, h('h2', { id: 'pop-h', class: 'h2 wrapany' }, p.title()),
        h('button', { type: 'button', class: 'popclose', 'data-view': '', 'aria-label': 'Close', title: 'Close (Esc)', onclick: closePopup }, icon('M6 6l12 12M18 6 6 18', 18))),
      body));
}

// Esc closes it, and Tab stays in it. Before every other listener, or Esc would also close what is under it.
document.addEventListener('keydown', (e) => {
  const box = document.querySelector('.popbox');
  if (!box || e.defaultPrevented) return;
  if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); closePopup(); return; }
  if (e.key !== 'Tab') return;
  const all = [...box.querySelectorAll('button, a[href], input, select, textarea, summary')].filter((x) => !x.disabled && x.tabIndex >= 0 && x.offsetParent);
  if (!all.length) return;
  const first = all[0], last = all[all.length - 1], at = document.activeElement;
  if (!box.contains(at)) { e.preventDefault(); first.focus(); } else if (e.shiftKey && (at === first || at === box)) { e.preventDefault(); last.focus(); } else if (!e.shiftKey && at === last) { e.preventDefault(); first.focus(); }
}, true);
