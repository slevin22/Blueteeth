// Shared wording for a node's Wi-Fi state (used by the Nodes and Network pages).
import { dbm } from './dom.js';

const TUNNEL = { idle: 'tunnel idle', connecting: 'tunnel connecting…', handshake: 'tunnel handshaking…', connected: 'tunnel connected' };

export function linkName(n) { return n.link === 'wifi' ? 'Wi-Fi' : isSoftware(n) ? 'software' : 'USB'; }

// A software node: a PC's own Bluetooth adapter run by Blueteeth (board `pc`); no Wi-Fi, no firmware to flash.
export function isSoftware(n) { return !!(n && n.board && (n.board.software || n.board.sdk === 'pc')); }

// A node that can't be reached, with the likely reason: "Offline: not plugged in" or "Offline: no Wi-Fi".
export function offlineText(n) { return 'Offline: ' + (n.link === 'wifi' ? 'no Wi-Fi' : isSoftware(n) ? 'not running' : 'not plugged in'); }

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
