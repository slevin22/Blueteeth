// Shared wording for a node's Wi-Fi state (used by the Nodes and Network pages).
import { h, dbm, num } from './dom.js';

const TUNNEL = { idle: 'tunnel idle', connecting: 'tunnel connecting…', handshake: 'tunnel handshaking…', connected: 'tunnel connected' };

export function linkName(n) { return n.link === 'wifi' ? 'Wi-Fi' : isSoftware(n) ? 'software' : 'USB'; }

// A software node: a PC's own Bluetooth adapter run by Blueteeth (board `pc`); no Wi-Fi, no firmware to flash.
// An offline one known only from the cluster has no board: its last link says.
export function isSoftware(n) { return !!(n && ((n.board && (n.board.software || n.board.sdk === 'pc')) || (n.last_seen && n.last_seen.link === 'adapter'))); }

// A node that can't be reached, with the likely reason, from the link it had: "Offline: not plugged in" for USB,
// "Offline: can't reach it over Wi-Fi", "Offline: not running" for a PC's own adapter.
export function offlineText(n) { return 'Offline: ' + (n.link === 'wifi' ? "can't reach it over Wi-Fi" : isSoftware(n) ? 'not running' : 'not plugged in'); }

// ---------- when and where an offline node was last connected (state `last_seen`; null or missing: never known) ----------
const MIN = 60e3;

// "23 Dec, 14:05", with the year when it isn't this one.
function seenWhen(d) {
  const year = d.getFullYear() !== new Date().getFullYear() ? { year: 'numeric' } : {};
  return d.toLocaleString([], { day: 'numeric', month: 'short', ...year, hour: '2-digit', minute: '2-digit', hour12: false });
}

// "5 min ago", "2 h ago", "3 days ago".
function seenAgo(d) {
  const m = Math.max(0, Math.round((Date.now() - d.getTime()) / MIN));
  if (m < 1) return 'just now';
  if (m < 60) return m + ' min ago';
  if (m < 48 * 60) return Math.round(m / 60) + ' h ago';
  return Math.round(m / 1440) + ' days ago';
}

// A <time> that shows `text` and has the exact date, time and zone as its title.
function timeEl(ls, d, text) {
  const exact = d.toLocaleString([], { weekday: 'short', day: 'numeric', month: 'short', year: 'numeric', hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false, timeZoneName: 'short' });
  return h('time', { datetime: ls.at, title: exact }, text);
}

// "by SAM-PC over Wi-Fi, at 192.168.1.60:51234", "by this PC on COM9", "by SAM-PC over USB".
function seenHow(ls) {
  const by = ls.this ? 'this PC' : ls.server || 'a server that has left the cluster';
  const where = ls.where && ls.where !== 'USB' ? ls.where : null;
  if (ls.link === 'wifi') return 'by ' + by + ' over Wi-Fi' + (where ? ', at ' + where : '');
  if (ls.link === 'adapter') return 'by ' + by + ' through its own Bluetooth adapter';
  return 'by ' + by + (where ? ' on ' + where : ' over USB');
}

// The whole line, for an offline node: "Last seen 23 Dec, 14:05 by SAM-PC over Wi-Fi, at 192.168.1.60:51234".
// Nothing for a node connected now, or never seen since the service began to record it.
export function seenLine(n) {
  const ls = !n.plugged_in && n.last_seen;
  const d = ls && new Date(ls.at);
  if (!ls || isNaN(d)) return null;
  return h('span', { class: 'seen' }, 'Last seen ', timeEl(ls, d, seenWhen(d)), ' ' + seenHow(ls));
}

// The short form for a card: "Last seen 2 h ago" (the exact time is its title).
export function seenShort(n) {
  const ls = !n.plugged_in && n.last_seen;
  const d = ls && new Date(ls.at);
  if (!ls || isNaN(d)) return null;
  return h('span', { class: 'seen' }, 'Last seen ', timeEl(ls, d, seenAgo(d)));
}

// -> { kind: 'ok' | 'busy' | 'bad' | 'none', text, short }
export function wifiInfo(n) {
  const w = n.wifi;
  if (!w) return { kind: 'none', text: 'Wi-Fi: no report from this node (needs node firmware 0.8)', short: 'no report' };
  const net = w.ssid || 'the network';
  switch (w.state) {
    case 'not_set': return { kind: 'none', text: 'Wi-Fi: not set up', short: 'not set up' };
    case 'joining': return { kind: 'busy', text: 'Joining ' + net + '…', short: 'joining…' };
    case 'no_address': return { kind: 'busy', text: 'Joined ' + net + ', waiting for an address…', short: 'waiting for an address' };
    case 'connected': {
      const parts = ['Wi-Fi: connected to ' + net];
      if (w.ip) parts.push(w.ip);
      if (w.rssi != null) parts.push(dbm(w.rssi));
      if (TUNNEL[w.net]) parts.push(TUNNEL[w.net]);
      return { kind: 'ok', text: parts.join(' · '), short: 'connected' };
    }
    case 'failed': return { kind: 'bad', text: "Couldn't join " + net, short: "couldn't join" };
    case 'not_found': return { kind: 'bad', text: net + ' was not found', short: 'network not found' };
    case 'wrong_password': return { kind: 'bad', text: 'Wrong password for ' + net, short: 'wrong password' };
    case 'down': return { kind: 'bad', text: 'Wi-Fi is down' + (w.ssid ? ' (' + w.ssid + ')' : ''), short: 'down' };
    default: return { kind: 'none', text: 'Wi-Fi: ' + String(w.state), short: String(w.state) };
  }
}

// ---------- what a person feels: input delay and stutters (state `delay`, `stutter`; docs/wifi-latency.md) ----------
// A node held by an older server has neither field: the round trip is shown as before.

// The delay a node's inputs usually take, ms: the median of the last minute, else the round trip of older data.
export function typicalMs(n) { return n.delay ? n.delay.typical_ms : n.round_trip_ms; }

// "8 ms typical, 41 ms worst"; without the new fields, the round trip as before.
export function delayText(n) {
  if (n.delay) return num(n.delay.typical_ms, 'ms') + ' typical, ' + num(n.delay.worst_ms, 'ms') + ' worst';
  return num(n.round_trip_ms, 'ms');
}

// Where the figures come from, for a title: nothing came in lately, so pings were timed instead.
export function delayTitle(n) {
  if (!n.delay) return 'Round trip of the quickest recent check';
  return n.delay.from === 'checks' ? 'Last minute, from the checks the service sends (no input came in)' : 'Last minute, from every input that reached this PC';
}

// "just now", "40 s ago", "3 min ago", "2 h ago", "3 days ago".
export function agoText(sec) {
  if (sec < 10) return 'just now';
  if (sec < 60) return Math.round(sec) + ' s ago';
  const m = Math.round(sec / 60);
  if (m < 60) return m + ' min ago';
  if (m < 48 * 60) return Math.round(m / 60) + ' h ago';
  return Math.round(m / 1440) + ' days ago';
}

// The stutter of a node, only if it is going on or ended within `maxS` seconds.
export function recentStutter(n, maxS) {
  const t = n.stutter;
  return t && (t.ongoing || t.ago_s <= maxS) ? t : null;
}

// "Input stuttered 3 min ago", or "Input is stuttering".
export function stutterShort(t) { return t.ongoing ? 'Input is stuttering' : 'Input stuttered ' + agoText(t.ago_s); }

// The whole account for the Nodes page: when, how long, worst hold-up, and the cause only if known.
// `pc` names the PC that receives the node's input: this PC, or the server that holds the node.
export function stutterParagraphs(n) {
  const t = n.stutter;
  if (!t) return null;
  const pc = n.held_by ? n.held_by.name : 'This PC';
  const len = num(t.length_s, 's');
  const when = t.ongoing ? 'Input is stuttering now, for ' + len + ' so far.' : 'Input stuttered ' + agoText(t.ago_s) + ', for ' + len + '.';
  const what = ' Inputs were held up and then arrived all at once ' + t.stalls + (t.stalls === 1 ? ' time' : ' times') + '. The longest hold-up was ' + num(t.worst_ms, 'ms') + '.';
  const why = t.cause === 'wifi_scan'
    ? pc + ' was looking for other Wi-Fi networks, which holds up everything it receives. A network cable avoids it.'
    : 'Cause not known.';
  return [when + what, why];
}
