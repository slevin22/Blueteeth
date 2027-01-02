// The software nodes' own logs: the text their programs write, with Bluetooth's status codes, from any server.
// `id` is the server a log is on ('' for this PC), `key` its adapter.
import { store, emit, failed, nodeLogList, nodeLogPart } from './api.js';

const FIRST_BYTES = 200 * 1024; // read when a log is first shown
const KEPT_LINES = 2000;
const SAVED_BYTES = 2 * 1024 * 1024; // of each log, in a diagnostics file

// A log's name: its node's, or its adapter's before the node has run.
export function nodeLogName(log) {
  const node = log.node && store.state.nodes.find((n) => n.serial === log.node);
  return node?.name || log.node || 'Bluetooth adapter ' + log.key;
}

// Every software node's log the servers are known to have. Outside a cluster `servers` is empty.
export function softwareNodeLogs(servers) {
  const all = servers.length ? servers : [{ name: 'This PC', this: true }];
  return all.flatMap((server) => {
    const id = server.this ? '' : server.id;
    const logs = store.nodeLogLists?.[id]?.logs || [];
    return logs.map((l) => ({ value: 'node:' + id + ':' + l.key, id, key: l.key, bytes: l.bytes, name: nodeLogName(l), server }));
  });
}

// Reads from byte `from` to the end, a part at a time: { text, end, restarted }. A log is set aside and begun again as
// its program starts, if it's long: then it's read from its start, and `restarted` says so.
export async function readToEnd(readPart, from) {
  let text = '', end = from, restarted = false;
  for (;;) {
    const part = await readPart(end);
    if (part.size < end) {
      text = '';
      end = 0;
      restarted = true;
      continue;
    }
    text += part.text;
    end = part.end;
    if (!part.more) return { text, end, restarted };
  }
}

// `log` with what was written since it was last read.
export async function readOn(log, readPart, bytes) {
  const first = log.end === null;
  const from = first ? Math.max(0, bytes - FIRST_BYTES) : log.end;
  const got = await readToEnd(readPart, from);
  const inMidLine = first && from > 0 && !got.restarted;
  const text = inMidLine ? got.text.slice(got.text.indexOf('\n') + 1) : got.text;
  const fresh = text.split(/\r?\n/).filter(Boolean).map((line, i) => ({ seq: log.seq + i + 1, text: line }));
  const kept = got.restarted ? [] : log.lines;
  return { ...log, lines: kept.concat(fresh).slice(-KEPT_LINES), seq: log.seq + fresh.length, end: got.end, error: null };
}

// Asks which software nodes a server has: store.nodeLogLists[id] = { logs, error }.
export async function fetchNodeLogList(id) {
  let next;
  try {
    next = { logs: await nodeLogList(id), error: null };
  } catch (e) {
    next = { logs: store.nodeLogLists?.[id]?.logs || [], error: failed(e) };
  }
  store.nodeLogLists = { ...store.nodeLogLists, [id]: next };
  emit();
}

// The log of `node` as read so far, or null: { value, lines: [{ seq, text }], seq, end, error }; `end` is null until it's read.
export const shownNodeLog = (node) => (store.nodeLog?.value === node.value ? store.nodeLog : null);

// Reads `node`'s log on, for the Log page. One that is slow isn't asked twice at once.
let reading = null;
export async function fetchNodeLog(node) {
  if (reading === node.value) return;
  reading = node.value;
  const had = shownNodeLog(node) || { value: node.value, lines: [], seq: 0, end: null, error: null };
  let next;
  try {
    next = await readOn(had, (from) => nodeLogPart(node.id, node.key, from, false), node.bytes);
  } catch (e) {
    next = { ...had, error: failed(e) };
  }
  if (reading !== node.value) return; // another is shown by now
  reading = null;
  store.nodeLog = next;
  emit();
}

// The newest bytes of one log and, where there is room, of the one set aside before it.
async function savedText(id, log) {
  const newest = async (bytes, most, old) => {
    if (!bytes || most <= 0) return '';
    return (await readToEnd((from) => nodeLogPart(id, log.key, from, old), Math.max(0, bytes - most))).text;
  };
  const before = await newest(log.old_bytes, SAVED_BYTES - log.bytes, true);
  const now = await newest(log.bytes, SAVED_BYTES, false);
  return (before && '(from the log before it)\n' + before + '(the log now)\n') + now;
}

// A server's software nodes' logs, for its diagnostics file. Throws what the server answers.
export async function savedNodeLogs(id) {
  const texts = [];
  for (const log of await nodeLogList(id)) {
    texts.push('-- ' + nodeLogName(log) + ' --\n' + (await savedText(id, log) || '(empty)\n'));
  }
  return texts.join('\n');
}
