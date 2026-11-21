/**
 * Ref-counted shared public WebSocket connections (binance/bybit/okx feeds).
 * Panels `subscribeSocket()` and get a release function; the underlying socket
 * is keyed by url+subscribe message, opened once, reconnected with exponential
 * backoff, and closed only after a grace period with zero subscribers, so
 * remounts never open/close sockets in a storm.
 */
export interface SharedSocketOpts {
  url: string;
  /** message sent on every (re)open */
  subscribe?: string;
  /** keep-alive text frame */
  ping?: { msg: string; everyMs: number };
  onMessage: (data: string) => void;
}

interface Entry {
  key: string;
  opts: Omit<SharedSocketOpts, "onMessage">;
  ws: WebSocket | null;
  listeners: Set<(d: string) => void>;
  attempt: number;
  reconnectTimer: ReturnType<typeof setTimeout> | null;
  closeTimer: ReturnType<typeof setTimeout> | null;
  pingTimer: ReturnType<typeof setInterval> | null;
}

const entries = new Map<string, Entry>();
const GRACE_MS = 5000;
const BASE_MS = 1000;
const MAX_MS = 30000;

function open(e: Entry) {
  if (e.ws || e.reconnectTimer || e.listeners.size === 0 || typeof WebSocket === "undefined") return;
  const ws = new WebSocket(e.opts.url);
  e.ws = ws;
  ws.onopen = () => {
    e.attempt = 0;
    if (e.opts.subscribe) ws.send(e.opts.subscribe);
    if (e.opts.ping) {
      const { msg, everyMs } = e.opts.ping;
      e.pingTimer = setInterval(() => {
        if (ws.readyState === WebSocket.OPEN) ws.send(msg);
      }, everyMs);
    }
  };
  ws.onmessage = (ev) => {
    if (typeof ev.data !== "string") return;
    e.listeners.forEach((l) => l(ev.data));
  };
  ws.onclose = () => {
    if (e.pingTimer) clearInterval(e.pingTimer);
    e.pingTimer = null;
    if (e.ws === ws) e.ws = null;
    if (e.listeners.size === 0) return;
    const delay = Math.min(BASE_MS * 2 ** e.attempt, MAX_MS) * (0.8 + Math.random() * 0.4);
    e.attempt += 1;
    e.reconnectTimer = setTimeout(() => {
      e.reconnectTimer = null;
      open(e);
    }, delay);
  };
  ws.onerror = () => {
    // onclose follows
  };
}

function shutdown(e: Entry) {
  if (e.reconnectTimer) clearTimeout(e.reconnectTimer);
  if (e.pingTimer) clearInterval(e.pingTimer);
  e.reconnectTimer = null;
  e.pingTimer = null;
  const ws = e.ws;
  e.ws = null;
  entries.delete(e.key);
  if (!ws) return;
  ws.onclose = null;
  ws.onmessage = null;
  ws.onerror = null;
  // closing a CONNECTING socket logs a console warning; wait for open instead
  if (ws.readyState === WebSocket.CONNECTING) ws.onopen = () => ws.close();
  else ws.close();
}

export function subscribeSocket(o: SharedSocketOpts): () => void {
  const key = `${o.url}|${o.subscribe ?? ""}`;
  let e = entries.get(key);
  if (!e) {
    e = {
      key,
      opts: { url: o.url, subscribe: o.subscribe, ping: o.ping },
      ws: null,
      listeners: new Set(),
      attempt: 0,
      reconnectTimer: null,
      closeTimer: null,
      pingTimer: null,
    };
    entries.set(key, e);
  }
  if (e.closeTimer) {
    clearTimeout(e.closeTimer);
    e.closeTimer = null;
  }
  e.listeners.add(o.onMessage);
  open(e);
  const entry = e;
  return () => {
    entry.listeners.delete(o.onMessage);
    if (entry.listeners.size === 0 && !entry.closeTimer) {
      entry.closeTimer = setTimeout(() => {
        if (entry.listeners.size === 0) shutdown(entry);
      }, GRACE_MS);
    }
  };
}
