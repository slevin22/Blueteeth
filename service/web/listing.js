// One list for everything there can be many of (docs/gui-plan.md): a table, or cards, with search, filters, grouping,
// sorting by column and a choice of columns. What is chosen is kept in this browser for each list, but for the search:
// coming back to a list cut short by an old one would puzzle.
import { emit } from './api.js';
import { h, choose } from './dom.js';

// Fewer than this are seen at a glance: search and filters would only be in the way.
export const MANY = 8;
const KEPT = 'blueteeth-list-';
const views = {};
const orders = {}; // by list: the keys in the order last sorted

// The list's page is left: coming back sorts again.
let page = location.hash.split('/')[1] || '';
window.addEventListener('hashchange', () => {
  const now = location.hash.split('/')[1] || '';
  if (now !== page) for (const id of Object.keys(orders)) delete orders[id];
  page = now;
});

function viewOf(id, start) {
  if (!views[id]) {
    const v = views[id] = { filter: {}, sort: null, down: false, by: '', hidden: [], search: '', open: false, cols: false, ...start };
    try {
      const kept = JSON.parse(localStorage.getItem(KEPT + id) || '{}');
      for (const k of ['filter', 'sort', 'down', 'by', 'hidden']) if (k in kept && typeof kept[k] === typeof v[k]) v[k] = kept[k];
      if (!Array.isArray(v.hidden)) v.hidden = [];
    } catch (e) { /* storage may be blocked, or hold something else */ }
  }
  return views[id];
}
function change(id, what) {
  const v = Object.assign(views[id], what);
  delete orders[id];
  const { filter, sort, down, by, hidden } = v;
  try { localStorage.setItem(KEPT + id, JSON.stringify({ filter, sort, down, by, hidden })); } catch (e) { /* kept until the window closes */ }
  emit();
}
function clear(id) {
  const box = document.getElementById('find-' + id);
  if (box) box.value = ''; // a focused field keeps its text through a rebuild
  change(id, { filter: {}, search: '' });
}

const compare = (a, b) => (typeof a === 'number' && typeof b === 'number' ? a - b : String(a).localeCompare(String(b), undefined, { numeric: true, sensitivity: 'base' }));
const empty = (v) => v == null || v === '' || Number.isNaN(v);

// Rows keep their place while the page is open, so that none moves under the pointer as a value changes; choosing a
// column, a filter or a group sorts again.
function sorted(id, rows, key, of, down, name) {
  if (!orders[id]) {
    orders[id] = rows.slice().sort((a, b) => {
      const x = of(a), y = of(b);
      return empty(x) - empty(y) || (empty(x) ? 0 : compare(x, y) * (down ? -1 : 1)) || compare(name(a), name(b));
    }).map(key);
  }
  const order = orders[id];
  for (const r of rows) if (!order.includes(key(r))) order.push(key(r));
  const at = new Map(order.map((k, i) => [k, i]));
  return rows.slice().sort((a, b) => at.get(key(a)) - at.get(key(b)));
}

// The list `id` of `rows`, each with its own `key(row)`:
// - `columns`: [{ id, label, of: (row) => what it's sorted by, cell: (row) => what it shows, fixed: can't be hidden }];
//   or `card(row)` for a list of cards, which then are sorted by `name`, or by nothing with `asIs`.
// - `filters`: [{ id, label, all: 'Any room', options: [[value, text]], test: (row, value) => shown,
//   always: shown in a short list too, pick: ({ value, set }) => its own control }].
// - `groups`: [[id, 'Room', (row) => heading or null]]. `words(row)`: what search looks in. `noun`: 'devices'.
// - `below(row)`: what opens under a row, such as a question, or null.
// - `cur`: the key of the row whose details are open beside it; the table then keeps its first columns (`short`).
export function listing({ id, rows, key, columns = null, card = null, asIs = false, filters = [], groups = [], words, name = words, noun, find = 'Search', none = null, sort = null, cur = null, cls = '', listCls = 'qslist', start = {}, below = null }) {
  if (!rows.length) return none;
  const v = viewOf(id, start);
  // A choice that's gone since filters nothing.
  const on = filters.filter((f) => v.filter[f.id] != null && v.filter[f.id] !== '' && (f.pick || f.options.some(([x]) => x === v.filter[f.id])));
  const search = v.search.trim().toLowerCase();
  const wanted = search ? search.split(/\s+/) : [];
  const any = !!(on.length || search);
  const many = rows.length >= MANY || any;
  const cols = (columns || []).filter((c) => c.fixed || !v.hidden.includes(c.id));
  const byCol = (columns || []).find((c) => c.id === (v.sort || sort)) || (columns || [])[0];
  const order = asIs ? rows : sorted(id, rows, key, columns ? byCol.of : name, v.down, name);
  const shown = order.filter((r) => on.every((f) => f.test(r, v.filter[f.id])) && (!wanted.length || wanted.every((w) => words(r).toLowerCase().includes(w))));
  const by = groups.find(([g]) => g === v.by);
  const pick = (f) => {
    const value = v.filter[f.id] ?? '';
    const set = (x) => change(id, { filter: { ...v.filter, [f.id]: x } });
    return f.pick ? f.pick({ value, set }) : f.options.length > 1 || value ? choose({ label: f.label, view: true, value, onPick: set, options: [['', f.all], ...f.options] }) : null;
  };
  const always = filters.filter((f) => f.always).map(pick);
  const finer = many ? filters.filter((f) => !f.always).map(pick).filter(Boolean) : [];
  const fineOn = on.filter((f) => !f.always).length;
  const more = [
    ...finer,
    groups.length && rows.length > 1 ? choose({ label: 'Group by', view: true, value: by ? v.by : '', onPick: (x) => change(id, { by: x }), options: [['', 'No groups'], ...groups.map(([g, label]) => [g, 'Group by ' + label])] }) : null,
    columns && columns.length > 2 ? h('div', { class: 'colpick', 'data-view': '' },
      h('button', { type: 'button', class: 'act', 'aria-expanded': v.cols ? 'true' : 'false', onclick: () => { v.cols = !v.cols; emit(); } }, 'Columns' + (v.hidden.length ? ' (' + cols.length + ' of ' + columns.length + ')' : '')),
      v.cols ? h('div', { class: 'colbox', role: 'group', 'aria-label': 'Columns shown' }, columns.filter((c) => !c.fixed).map((c) => h('label', { class: 'check' },
        h('input', { type: 'checkbox', checked: !v.hidden.includes(c.id), onchange: () => change(id, { hidden: v.hidden.includes(c.id) ? v.hidden.filter((x) => x !== c.id) : v.hidden.concat(c.id) }) }), h('span', null, c.label)))) : null) : null,
    any ? h('button', { type: 'button', class: 'link', 'data-view': '', onclick: () => clear(id) }, 'Clear') : null,
  ].filter(Boolean);
  const tools = many || always.length || more.length ? h('div', { class: 'dtools', 'data-key': 'tools-' + id },
    many ? h('input', { id: 'find-' + id, type: 'search', class: 'fld', 'data-view': '', 'aria-label': 'Search ' + noun, placeholder: find, value: v.search, autocomplete: 'off', spellcheck: 'false', oninput: (e) => change(id, { search: e.target.value }) }) : null,
    always,
    more.length ? h('button', { type: 'button', class: 'act dmore', 'data-view': '', 'aria-expanded': v.open ? 'true' : 'false', onclick: () => { v.open = !v.open; emit(); } }, 'View' + (fineOn ? ' (' + fineOn + ')' : '')) : null,
    more.length ? h('div', { class: 'dfine' + (v.open ? ' open' : '') }, more) : null) : null;

  const split = [];
  if (by) {
    const at = new Map();
    for (const r of shown) { const g = by[2](r) || ''; if (!at.has(g)) at.set(g, []); at.get(g).push(r); }
    for (const g of [...at.keys()].sort((a, b) => !a - !b || compare(a, b))) split.push([g || 'None', at.get(g)]);
  } else split.push([null, shown]);

  const heading = (c) => {
    const here = byCol === c;
    return h('th', { scope: 'col', class: 'dc-' + c.id, 'aria-sort': here ? (v.down ? 'descending' : 'ascending') : null },
      h('button', { type: 'button', class: 'dsort', 'data-view': '', onclick: () => change(id, { sort: c.id, down: here ? !v.down : false }) },
        c.label, h('span', { class: 'darrow' + (here ? '' : ' off'), 'aria-hidden': 'true' }, here && v.down ? '↓' : '↑')));
  };
  const body = columns
    ? h('table', { class: 'tbl devtbl ' + cls + (cur ? ' short' : '') }, h('thead', null, h('tr', null, cols.map(heading))),
      split.map(([g, all]) => h('tbody', { 'data-key': 'g-' + g },
        g != null ? h('tr', { class: 'grow-h' }, h('th', { colspan: cols.length, scope: 'rowgroup' }, g + ' ', h('span', { class: 'muted' }, String(all.length)))) : null,
        all.map((r) => {
          const under = below && below(r);
          return [h('tr', { 'data-key': key(r), class: key(r) === cur ? 'sel' : null }, cols.map((c) => h('td', { class: 'dc-' + c.id, 'data-label': c.label }, c.cell(r)))),
            under ? h('tr', { 'data-key': 'under-' + key(r), class: 'under' }, h('td', { colspan: cols.length }, under)) : null];
        }))))
    : split.map(([g, all]) => [g != null ? h('h3', { class: 'h3 grouph', 'data-key': 'gh-' + g }, g + ' ', h('span', { class: 'muted' }, String(all.length))) : null, h('ul', { class: listCls, 'data-key': 'g-' + g }, all.map(card))]);
  return [tools,
    h('p', { class: 'sr', role: 'status' }, any ? shown.length + ' of ' + rows.length + ' ' + noun + ' shown' : ''),
    shown.length ? body : h('div', { class: 'dnone' }, h('p', null, 'Nothing matches.'), h('button', { type: 'button', class: 'act', 'data-view': '', onclick: () => clear(id) }, 'Show all ' + noun))];
}
