/**
 * Strategies page (F3-23): the `strategy_host` backend (:8087, PAPER ONLY).
 * Paths, PIN rules and error codes: header of crates/dashboard_api/src/strategies.rs.
 * `useStFeed()` (mounted once by the page) keeps the msgpack WebSocket open for
 * the 1 Hz `st_state`; while it cannot connect, the state comes over REST, which
 * also tells why. Same JWT as the main API. A PIN is never kept here.
 */
"use client";

import { useEffect } from "react";
import { decode } from "@msgpack/msgpack";
import { create } from "zustand";
import { errorText } from "@/lib/stFormat";
import { useAuthStore } from "@/stores/authStore";
import type { StAction, StCommandResult, StState, StWsMessage } from "@/types";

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
