/**
 * Strategies page (F3-23): the `strategy_host` backend (:8087, PAPER ONLY).
 * Paths, PIN rules and error codes: header of crates/dashboard_api/src/strategies.rs.
 * `useStFeed()` (mounted once by the page) keeps the msgpack WebSocket open for
 * the 1 Hz `st_state`; while it cannot connect, the state comes over REST, which
 * also tells why. Same JWT as the main API. A PIN is never kept here.
 * `useStRead` and `useStHistory` read the rest of the API for one instance (F3-24).
 */
"use client";

import { useEffect, useState } from "react";
import { decode } from "@msgpack/msgpack";
import { create } from "zustand";
import { errorText } from "@/lib/stFormat";
import { useAuthStore } from "@/stores/authStore";
import type { StAction, StCommandResult, StPage, StState, StWsMessage } from "@/types";

export const ST_API = process.env.NEXT_PUBLIC_ST_API_URL ?? "http://localhost:8087";
export const ST_WS = process.env.NEXT_PUBLIC_ST_WS_URL ?? "ws://localhost:8087/ws";

const RECONNECT_MS = 3_000;
/** A socket that is open but silent for so long is replaced. */
const SILENT_MS = 15_000;
const READ_TIMEOUT_MS = 5_000;
/** The host itself answers after 10 s at the latest. */
const COMMAND_TIMEOUT_MS = 15_000;

interface StStore {
  state: StState | null;
  /** Browser time of the last state. */
  lastMs: number | null;
  connected: boolean;
  /** The last attempt to reach the host did not work. */
  failed: boolean;
  /** The host answers, but has no `/api/st` (an older build). */
  noApi: boolean;
}

export const useStStore = create<StStore>(() => ({ state: null, lastMs: null, connected: false, failed: false, noApi: false }));

function received(state: StState): void {
  useStStore.setState({ state, lastMs: Date.now(), failed: false, noApi: false });
}

/** Reads the state once; also finds out why the socket does not open. */
async function probe(token: string, alive: () => boolean): Promise<void> {
  try {
    const r = await fetch(`${ST_API}/api/st/state`, {
      headers: { Authorization: `Bearer ${token}` },
      signal: AbortSignal.timeout(READ_TIMEOUT_MS),
    });
    if (!alive()) return;
    if (r.status === 401) {
      useAuthStore.getState().logout();
      return;
    }
    if (!r.ok) {
      useStStore.setState({ failed: true, noApi: r.status === 404 });
      return;
    }
    const state = (await r.json()) as StState;
    if (alive()) received(state);
  } catch {
    if (alive()) useStStore.setState({ failed: true, noApi: false });
  }
}

/** Opens the feed of the strategy host while the page is mounted. */
export function useStFeed(): void {
  const token = useAuthStore((s) => s.token);

  useEffect(() => {
    if (!token) return;
    let alive = true;
    let ws: WebSocket | null = null;
    let retry: number | undefined;
    let silent: number | undefined;

    const connect = () => {
      const socket = new WebSocket(`${ST_WS}?token=${encodeURIComponent(token)}`);
      ws = socket;
      socket.binaryType = "arraybuffer";
      let over = false;
      const end = () => {
        if (over) return;
        over = true;
        window.clearTimeout(silent);
        useStStore.setState({ connected: false });
        if (!alive) return;
        void probe(token, () => alive);
        retry = window.setTimeout(connect, RECONNECT_MS);
      };
      // The close event of a dead connection can take minutes: do not wait for it.
      const watch = () => {
        window.clearTimeout(silent);
        silent = window.setTimeout(() => {
          socket.close();
          end();
        }, SILENT_MS);
      };
      watch();
      socket.onopen = () => {
        if (!over && alive) useStStore.setState({ connected: true });
      };
      socket.onmessage = (e: MessageEvent<ArrayBuffer>) => {
        if (over || !alive) return;
        let msg: StWsMessage;
        try {
          msg = decode(new Uint8Array(e.data)) as StWsMessage;
        } catch {
          return;
        }
        if (msg.type !== "st_state") return;
        watch();
        received(msg.data);
      };
      socket.onclose = end;
    };
    connect();
    return () => {
      alive = false;
      window.clearTimeout(retry);
      window.clearTimeout(silent);
      ws?.close();
      useStStore.setState({ connected: false });
    };
  }, [token]);
}

export type StAnswer = { ok: true; result: StCommandResult } | { ok: false; message: string };

/** Sends one command. `id` is null for the two that mean every instance. */
export async function sendCommand(action: StAction, id: string | null, body: { pin?: string; reason?: string }): Promise<StAnswer> {
  const { token, logout } = useAuthStore.getState();
  const path = id === null ? `/api/st/${action}` : `/api/st/instances/${encodeURIComponent(id)}/${action}`;
  try {
    const r = await fetch(`${ST_API}${path}`, {
      method: "POST",
      headers: { "Content-Type": "application/json", Authorization: `Bearer ${token ?? ""}` },
      body: JSON.stringify(body),
      signal: AbortSignal.timeout(COMMAND_TIMEOUT_MS),
    });
    if (r.ok) return { ok: true, result: (await r.json()) as StCommandResult };
    if (r.status === 401) logout();
    return { ok: false, message: errorText(r.status, await r.json().catch(() => null)) };
  } catch {
    return { ok: false, message: "No answer from the strategy host. The command may or may not have arrived: look at the state before you repeat it." };
  }
}

// ---------------------------------------------------------------- reading one instance (F3-24)

export type StRead<T> = { ok: true; data: T } | { ok: false; status: number; message: string };

/** GET below `/api/st`. Status 0: no answer. */
export async function readSt<T>(path: string): Promise<StRead<T>> {
  const { token, logout } = useAuthStore.getState();
  try {
    const r = await fetch(`${ST_API}/api/st${path}`, {
      headers: { Authorization: `Bearer ${token ?? ""}` },
      signal: AbortSignal.timeout(READ_TIMEOUT_MS * 2),
    });
    if (r.ok) return { ok: true, data: (await r.json()) as T };
    if (r.status === 401) logout();
    return { ok: false, status: r.status, message: errorText(r.status, await r.json().catch(() => null)) };
  } catch {
    return { ok: false, status: 0, message: "No answer from the strategy host." };
  }
}

export const instancePath = (id: string) => `/instances/${encodeURIComponent(id)}`;

/** Runs `job` at once and then `everyMs` after each end of it; 0 = once. A late answer sees `alive() === false`. */
function repeat(job: (alive: () => boolean) => Promise<void>, everyMs: number): () => void {
  let on = true;
  let timer: number | undefined;
  const run = async () => {
    await job(() => on);
    if (on && everyMs > 0) timer = window.setTimeout(() => void run(), everyMs);
  };
  void run();
  return () => {
    on = false;
    window.clearTimeout(timer);
  };
}

export interface StReading<T> {
  /** The last good answer, also while a newer read fails. */
  data: T | null;
  error: string | null;
  status: number | null;
  loading: boolean;
}

/** Reads `path` again and again. Another path starts empty; null reads nothing. */
export function useStRead<T>(path: string | null, everyMs: number): StReading<T> {
  const token = useAuthStore((s) => s.token);
  const [got, setGot] = useState<{ path: string; data: T | null; error: string | null; status: number } | null>(null);

  useEffect(() => {
    if (!token || path === null) return;
    return repeat(async (alive) => {
      const r = await readSt<T>(path);
      if (!alive()) return;
      setGot((old) =>
        r.ok
          ? { path, data: r.data, error: null, status: 200 }
          : { path, data: old?.path === path ? old.data : null, error: r.message, status: r.status },
      );
    }, everyMs);
  }, [token, path, everyMs]);

  const mine = got !== null && got.path === path ? got : null;
  return { data: mine?.data ?? null, error: mine?.error ?? null, status: mine?.status ?? null, loading: mine === null && path !== null };
}

export interface HistoryQuery<T> {
  kind: "equity" | "fills";
  /** How far back, ms. */
  spanMs: number;
  /** Count the span from the newest row instead of from now: an instance that stopped long ago still has a curve. */
  fromNewest: boolean;
  pageSize: number;
  maxPages: number;
  everyMs: number;
  key: (row: T) => string | number;
}

export interface StHistory<T> {
  /** Newest first. */
  rows: T[];
  /** false: older rows of the span exist, but the page limit was reached. */
  complete: boolean;
  loading: boolean;
  error: string | null;
}

/**
 * Loads a span of history page by page, then keeps adding what is new. `q` must
 * be a constant or memoized. After a pause (a sleeping computer) it reads back
 * until it meets the rows it has, so no hole stays behind.
 */
export function useStHistory<T extends { ts: string }>(id: string, q: HistoryQuery<T>): StHistory<T> {
  const token = useAuthStore((s) => s.token);
  const [got, setGot] = useState<{ id: string; q: HistoryQuery<T>; rows: T[]; complete: boolean; error: string | null } | null>(null);

  useEffect(() => {
    if (!token) return;
    let rows: T[] = [];
    let complete = false;
    let first = true;
    return repeat(async (alive) => {
      const known = new Set(rows.map(q.key));
      let fresh: T[] = [];
      let cursor: string | null = null;
      let met = false;
      for (let page = 0; page < q.maxPages && !met; page++) {
        const limit = first || page > 0 ? q.pageSize : Math.min(q.pageSize, 200);
        const r: StRead<StPage<T>> = await readSt(`${instancePath(id)}/${q.kind}?limit=${limit}${cursor === null ? "" : `&cursor=${encodeURIComponent(cursor)}`}`);
        if (!alive()) return;
        if (!r.ok) {
          setGot({ id, q, rows, complete, error: r.message });
          return;
        }
        fresh = fresh.concat(r.data.items);
        cursor = r.data.next;
        const newest = Date.parse(fresh[0]?.ts ?? "");
        const oldest = Date.parse(fresh[fresh.length - 1]?.ts ?? "");
        const from = (q.fromNewest ? newest : Date.now()) - q.spanMs;
        const back = cursor === null || !(oldest > from);
        met = back || r.data.items.some((x) => known.has(q.key(x)));
        if (back) complete = true;
      }
      // Rows that do not meet the known ones would leave a hole between them.
      const read = new Set(fresh.map(q.key));
      const all = met ? fresh.concat(rows.filter((x) => !read.has(q.key(x)))) : fresh;
      if (!met) complete = false;
      const newest = Date.parse(all[0]?.ts ?? "");
      const from = (q.fromNewest ? newest : Date.now()) - q.spanMs;
      rows = all.filter((x) => !(Date.parse(x.ts) < from));
      first = false;
      setGot({ id, q, rows, complete, error: null });
    }, q.everyMs);
  }, [token, id, q]);

  const mine = got !== null && got.id === id && got.q === q ? got : null;
  return { rows: mine?.rows ?? [], complete: mine?.complete ?? false, loading: mine === null, error: mine?.error ?? null };
}
