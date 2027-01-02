// The file tools (gui-plan §9, "Pairings file, diagnostics and reset"): export and import pairings,
// save a diagnostics file, reset settings. The service writes and reads the files; the page only ever
// sends a passphrase (and, to import, the encrypted file) and shows a path and counts. No key reaches it.
// Diagnostics come back as text, which the browser downloads.
import { store, emit, post, refreshSettings, savedLogs, LAN, ONLY_HERE } from './api.js';
import { savedNodeLogs } from './node-logs.js';
import { clusterServers } from './scope.js';
import { h, row, notice, refusal, confirmBox } from './dom.js';

const MIN_PASS = 8;
const MAX_FILE = 1024 * 1024;

// Passphrases live here only while a form is open, and are cleared when it closes or is sent.
const ui = {
  pair: null,      // null | 'export' | 'import'
  pass1: '', pass2: '',
  file: null,      // { name, size, data: base64 } for import
  busy: false,
  pairMsg: null,   // { kind: 'ok' | 'bad', text }
  diag: null,      // { kind, text } shared by the Settings and Log pages
  diagBusy: false,
  resetAsk: false,
  resetBusy: false,
  resetMsg: null,
};

function closePairForm(msg) {
  ui.pair = null; ui.pass1 = ''; ui.pass2 = ''; ui.file = null; ui.busy = false;
  if (msg !== undefined) ui.pairMsg = msg;
  emit();
}

function failure(key) {
  const st = store.saved[key];
  return refusal(st && st.msg);
}

const plural = (n, one, many) => n + ' ' + (n === 1 ? one : many);

// Copies an address or a path (to paste into a message to the phone, say). Without clipboard access (an unfocused window,
// say) it tries the older copy command, and failing that selects the address so Ctrl+C copies it.
const copied = {};
function copyOld(text) {
  const t = document.createElement('textarea');
  t.value = text;
  t.setAttribute('readonly', '');
  t.className = 'sr';
  document.body.appendChild(t);
  t.select();
  let ok = false;
  try { ok = document.execCommand('copy'); } catch (e) { ok = false; }
  t.remove();
  return ok;
}
export function copyButton(text, id) {
  const st = copied[text];
  const done = (v) => {
    copied[text] = v;
    emit();
    if (v === 'sel') requestAnimationFrame(() => requestAnimationFrame(() => { const el = document.getElementById(id); if (el) window.getSelection().selectAllChildren(el); }));
    setTimeout(() => { if (copied[text] === v) { copied[text] = null; emit(); } }, 4000);
  };
  const fallback = () => done(copyOld(text) ? 'ok' : 'sel');
  return h('span', { class: 'wrap gap8' },
    h('button', { type: 'button', class: 'act', 'data-view': '', 'aria-label': 'Copy ' + text, onclick: () => {
      if (navigator.clipboard && window.isSecureContext) navigator.clipboard.writeText(text).then(() => done('ok'), fallback);
      else fallback();
    } }, 'Copy'),
    st ? h('span', { class: 'sm ' + (st === 'ok' ? 'okline' : 'muted'), role: 'status' }, st === 'ok' ? 'Copied' : 'Selected: press Ctrl+C to copy it') : null);
}

// ---------- pairings ----------
async function doExport() {
  ui.busy = true; ui.pairMsg = null; emit();
  const r = await post('/pairings/export', { passphrase: ui.pass1 }, 'tools:export');
  if (!r) { ui.busy = false; ui.pairMsg = { kind: 'bad', text: failure('tools:export') }; emit(); return; }
  const what = plural(r.count, 'pairing', 'pairings') + (r.identity ? ' and the shared Bluetooth address' : '');
  closePairForm({ kind: 'ok', text: 'Saved ' + what + ' on the PC running Blueteeth, in a folder only an administrator can open. Keep the passphrase: Blueteeth can’t recover it.', path: r.path });
}

async function doImport() {
  ui.busy = true; ui.pairMsg = null; emit();
  const r = await post('/pairings/import', { passphrase: ui.pass1, file_base64: ui.file.data }, 'tools:import');
  if (!r) { ui.busy = false; ui.pairMsg = { kind: 'bad', text: failure('tools:import') }; emit(); return; }
  const parts = [];
  if (r.added) parts.push(plural(r.added, 'pairing', 'pairings') + ' added');
  if (r.replaced) parts.push(plural(r.replaced, 'pairing', 'pairings') + ' replaced by the file’s');
  if (r.unchanged) parts.push(plural(r.unchanged, 'was', 'were') + ' already here');
  const id = { adopted: 'Took the shared Bluetooth address from the file.', kept: 'Kept this PC’s shared Bluetooth address.', none: '' }[r.identity] || '';
  const text = (parts.length ? parts.join(', ') + '.' : 'The file had no pairings.') + (id ? ' ' + id : '') +
    (r.added || r.replaced ? ' Connected nodes get them now, the others when they next connect.' : '');
  closePairForm({ kind: 'ok', text: 'Imported: ' + text });
}

function toBase64(buf) {
  const bytes = new Uint8Array(buf);
  let bin = '';
  for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
  return btoa(bin);
}

function pickFile(e) {
  const f = e.target.files && e.target.files[0];
  ui.pairMsg = null;
  if (!f) { ui.file = null; emit(); return; }
  if (f.size > MAX_FILE) { ui.file = null; ui.pairMsg = { kind: 'bad', text: 'That file is too big to be a Blueteeth pairings file.' }; emit(); return; }
  f.arrayBuffer().then((buf) => { ui.file = { name: f.name, size: f.size, data: toBase64(buf) }; emit(); })
    .catch(() => { ui.file = null; ui.pairMsg = { kind: 'bad', text: 'That file couldn’t be read.' }; emit(); });
}

const passField = (id, label, key, auto) => h('div', { class: 'toolfld' },
  h('label', { for: id, class: 'lbl block' }, label),
  h('input', { id, class: 'fld', type: 'password', autocomplete: auto, value: ui[key], maxlength: 1024,
    oninput: (e) => { ui[key] = e.target.value; emit(); } }));

function exportForm() {
  const short = ui.pass1.length > 0 && [...ui.pass1].length < MIN_PASS;
  const differ = ui.pass2.length > 0 && !ui.pass1.startsWith(ui.pass2); // not while still typing it
  const ok = [...ui.pass1].length >= MIN_PASS && ui.pass1 === ui.pass2;
  const name = 'Blueteeth pairings ' + new Date().toISOString().slice(0, 10) + '.blueteeth';
  return h('form', { class: 'toolbox', 'aria-label': 'Export pairings', onsubmit: (e) => { e.preventDefault(); if (ok && !ui.busy) doExport(); } },
    h('p', { class: 'sm nomar' }, 'Saves every pairing and the shared Bluetooth address to ', h('b', null, name),
      ' on the PC running Blueteeth, in a folder only an administrator can open, encrypted with a passphrase. Import it on another PC running Blueteeth, or here after a reinstall.'),
    h('div', { class: 'wrap gap12' },
      passField('tp-1', 'Passphrase', 'pass1', 'new-password'),
      passField('tp-2', 'Passphrase again', 'pass2', 'new-password')),
    short ? h('p', { class: 'sm bad nomar', role: 'status' }, 'At least 8 characters.') : null,
    differ ? h('p', { class: 'sm bad nomar', role: 'status' }, 'The two passphrases are different.') : null,
    h('p', { class: 'sm muted nomar' }, 'Blueteeth can’t recover a forgotten passphrase. The file holds the keys that let your devices connect: keep it private.'),
    h('div', { class: 'wrap gap8' },
      h('button', { type: 'submit', class: 'act solid', disabled: !ok || ui.busy }, ui.busy ? 'Saving…' : 'Save the file'),
      h('button', { type: 'button', class: 'act', disabled: ui.busy, onclick: () => closePairForm() }, 'Cancel')));
}

function importForm() {
  const ok = ui.file && ui.pass1.length > 0;
  return h('form', { class: 'toolbox', 'aria-label': 'Import pairings', onsubmit: (e) => { e.preventDefault(); if (ok && !ui.busy) doImport(); } },
    h('p', { class: 'sm nomar' }, 'Adds the pairings in a Blueteeth pairings file (.blueteeth, or .roambt or .roamba from before it was renamed) to this PC. A device already paired here takes the file’s pairing.'),
    h('div', { class: 'toolfld' },
      h('label', { for: 'tp-f', class: 'lbl block' }, 'Pairings file'),
      h('input', { id: 'tp-f', class: 'fld filefld', type: 'file', accept: '.blueteeth,.roambt,.roamba' /* .roamba: saved before the rename to Blueteeth */, 'data-keep': '', onchange: pickFile })),
    passField('tp-1', 'Passphrase', 'pass1', 'off'),
    h('div', { class: 'wrap gap8' },
      h('button', { type: 'submit', class: 'act solid', disabled: !ok || ui.busy }, ui.busy ? 'Importing…' : 'Import'),
      h('button', { type: 'button', class: 'act', disabled: ui.busy, onclick: () => closePairForm() }, 'Cancel')));
}

function message(m) {
  if (!m) return null;
  if (m.kind !== 'ok') return notice(m.text);
  const said = h('p', { class: 'sm okline nomar wrapany', role: 'status' }, m.text);
  return m.path ? [said, h('p', { class: 'sm mono nomar wrapany', id: 'tp-path' }, m.path), copyButton(m.path, 'tp-path')] : said;
}

// Over the network (docs/lan-window.md) pairings files and reset stay on this PC.
const lanOnly = (label, hint) => row({ label, control: h('div', { class: 'toolcol' }, h('button', { type: 'button', class: 'act', disabled: true }, ONLY_HERE)), hint });

export function pairingsRow() {
  if (LAN) return lanOnly('Pairings', ONLY_HERE + ': export and import pairings files from Blueteeth on the PC.');
  const open = (which) => () => { ui.pair = which; ui.pass1 = ''; ui.pass2 = ''; ui.file = null; ui.pairMsg = null; emit(); };
  const control = h('div', { class: 'toolcol' },
    ui.pair ? (ui.pair === 'export' ? exportForm() : importForm())
      : h('div', { class: 'wrap gap8' },
        h('button', { type: 'button', class: 'act', onclick: open('export') }, 'Export…'),
        h('button', { type: 'button', class: 'act', onclick: open('import') }, 'Import…')),
    message(ui.pairMsg));
  return row({ label: 'Pairings', control, hint: ui.pair ? null : 'A file encrypted with a passphrase, to move your pairings to another PC or keep a backup.' });
}

// ---------- diagnostics ----------
const MAX_LOGS = 4 * 1024 * 1024; // of saved log files, for each server

// One server's diagnostics and its saved log files (m null: this PC, outside a cluster): { name, text } or { error }.
async function collect(m) {
  const id = m && !m.this ? m.id : '';
  const r = await post('/diagnostics' + (id ? '?server=' + encodeURIComponent(id) : ''), {}, 'tools:diag' + id);
  if (!r) return { error: failure('tools:diag' + id) };
  let logs;
  try { logs = await savedLogs(id, MAX_LOGS); } catch (e) { logs = '(couldn’t read them: ' + (e.message || e) + ')\n'; }
  let nodes;
  try { nodes = await savedNodeLogs(id); } catch (e) { nodes = '(couldn’t read them: ' + (e.message || e) + ')\n'; }
  return { name: r.name, text: r.text + '\n== Software nodes’ own logs ==\n' + (nodes || '(none)\n') + '\n== Saved log files (UTC days) ==\n' + (logs || '(none)\n') };
}

// Saves one server's file, or with 'all' every server's in one. Servers that can't be asked are named in it.
async function saveDiagnostics(which) {
  if (ui.diagBusy) return;
  ui.diagBusy = true; ui.diag = null; emit();
  const servers = clusterServers();
  if (which === 'all') {
    const got = await Promise.all(servers.map(async (m) => ({ m, ...(m.state === 'away' ? { error: 'it is offline' } : await collect(m)) })));
    const good = got.filter((g) => !g.error), bad = got.filter((g) => g.error);
    if (good.length) {
      const name = good[0].name.replace('diagnostics', 'diagnostics, all servers,');
      const rule = '#'.repeat(72);
      download(name, got.map((g) => rule + '\n# ' + g.m.name + '\n' + rule + '\n\n' + (g.error ? 'Not included: ' + g.error + '\n' : g.text)).join('\n'));
      ui.diag = { kind: bad.length ? 'bad' : 'ok', text: 'Downloaded ' + name + (bad.length ? '. Not included: ' + bad.map((g) => g.m.name + ' (' + g.error + ')').join(', ') : '') };
    } else ui.diag = { kind: 'bad', text: 'Couldn’t save diagnostics: ' + bad.map((g) => g.m.name + ' (' + g.error + ')').join(', ') };
  } else {
    const m = servers.find((x) => x.id === which) || null;
    const r = await collect(m);
    const name = r.error ? '' : m ? r.name.replace('diagnostics', 'diagnostics ' + m.name.replace(/[^\w .-]+/g, '_')) : r.name;
    if (!r.error) download(name, r.text);
    ui.diag = r.error ? { kind: 'bad', text: 'Couldn’t save diagnostics: ' + r.error } : { kind: 'ok', text: 'Downloaded ' + name };
  }
  ui.diagBusy = false;
  emit();
}

// Hands a text to the browser as a file to download.
export function download(name, text) {
  const url = URL.createObjectURL(new Blob([text], { type: 'text/plain' }));
  const a = h('a', { href: url, download: name });
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10000);
}

// which: a server's id, 'all', or nothing for this PC.
export function diagnosticsButton(label, which) {
  return h('button', { type: 'button', class: 'act', disabled: ui.diagBusy, onclick: () => saveDiagnostics(which) }, ui.diagBusy ? 'Saving…' : label);
}

// The "Downloaded …" line (null until a file is saved).
export function diagnosticsLine() { return message(ui.diag); }

export function diagnosticsRow() {
  return row({ label: 'Diagnostics', control: h('div', { class: 'toolcol' }, h('div', null, diagnosticsButton('Save diagnostics')), diagnosticsLine()),
    hint: 'Downloads a text file for a bug report: nodes, devices, settings, the log, the saved log files and the software nodes’ own logs. No keys or passwords.' + (clusterServers().length > 1 ? ' The Log page saves any server’s, or all of them.' : '') });
}

// ---------- reset ----------
async function doReset() {
  ui.resetAsk = false; ui.resetMsg = null; ui.resetBusy = true; emit();
  const r = await post('/settings/reset', {}, 'tools:reset');
  ui.resetBusy = false;
  if (!r) { ui.resetMsg = { kind: 'bad', text: 'Couldn’t reset: ' + failure('tools:reset') }; emit(); return; }
  await refreshSettings();
  const restart = (r.restart || []).map((x) => x.label + ' (' + x.from + ' → ' + x.to + ')');
  ui.resetMsg = { kind: 'ok', text: 'Settings are back to their defaults.' + (restart.length ? ' Restart the Blueteeth service for these to apply: ' + restart.join(', ') + '.' : '') };
  emit();
}

// A question left open isn't there on the next visit.
export const closeResetAsk = () => { ui.resetAsk = false; };

export function resetRow() {
  if (LAN) return lanOnly('Start over', ONLY_HERE + ': reset settings from Blueteeth on the PC.');
  const control = h('div', { class: 'toolcol' },
    ui.resetAsk
      ? confirmBox({ id: 'rs', title: 'Reset all settings to defaults?', why: 'Pairings, Wi-Fi setups and node keys are kept. Room names, player slots and device settings go back to defaults.',
        yes: 'Reset settings', onYes: doReset, onNo: () => { ui.resetAsk = false; emit(); } })
      : h('div', null, h('button', { type: 'button', class: 'act danger', disabled: ui.resetBusy, onclick: () => { ui.resetAsk = true; ui.resetMsg = null; emit(); } }, ui.resetBusy ? 'Resetting…' : 'Reset settings to defaults…')),
    message(ui.resetMsg));
  return row({ label: 'Start over', control, hint: ui.resetAsk ? null : 'Pairings, Wi-Fi setups and node keys are kept.' });
}
