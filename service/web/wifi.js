// Shared wording for a node's Wi-Fi state (used by the Nodes and Network pages).
import { h, dbm } from './dom.js';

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
