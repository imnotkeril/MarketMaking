/**
 * S5 Polymarket page data: the `pm_bot` backend (:8082, paper only).
 * `usePmFeed()` (mounted once by the page) loads this run's fills / events /
 * per-minute totals over REST and keeps a msgpack WebSocket open for the 1 Hz
 * `pm_state` plus live `pm_fill` / `pm_event`. Same JWT as the main API.
 */
"use client";

import { useEffect } from "react";
import { decode } from "@msgpack/msgpack";
import { create } from "zustand";
import { useAuthStore } from "@/stores/authStore";
import type { PmEvent, PmFill, PmPnlPoint, PmState, PmWsMessage } from "@/types";

export const PM_API = process.env.NEXT_PUBLIC_PM_API_URL ?? "http://localhost:8082";
export const PM_WS = process.env.NEXT_PUBLIC_PM_WS_URL ?? "ws://localhost:8082/ws";

const MAX_ROWS = 500;
const PNL_REFRESH_MS = 60_000;
const RECONNECT_MS = 3_000;

interface PmStore {
  state: PmState | null;
  fills: PmFill[];
  events: PmEvent[];
  pnl: PmPnlPoint[];
  connected: boolean;
  /** condition id shown in the book panel (null = first market). */
  selected: string | null;
  select: (id: string) => void;
}

export const usePmStore = create<PmStore>((set) => ({
  state: null,
  fills: [],
  events: [],
  pnl: [],
  connected: false,
  selected: null,
  select: (id) => set({ selected: id }),
}));

async function getJson<T>(path: string, token: string): Promise<T | null> {
  try {
    const r = await fetch(`${PM_API}${path}`, { headers: { Authorization: `Bearer ${token}` } });
    if (r.status === 401) {
      useAuthStore.getState().logout();
      return null;
    }
    return r.ok ? ((await r.json()) as T) : null;
  } catch {
    return null;
  }
}

/** Opens the pm_bot feed while the page is mounted. */
export function usePmFeed(): void {
  const token = useAuthStore((s) => s.token);
  useEffect(() => {
    if (!token) return;
    let alive = true;
    let ws: WebSocket | null = null;
    let retry: number | undefined;

    const loadHistory = async () => {
      const [fills, events, pnl, state] = await Promise.all([
        getJson<PmFill[]>("/api/pm/fills?limit=500", token),
        getJson<PmEvent[]>("/api/pm/events?limit=500", token),
        getJson<PmPnlPoint[]>("/api/pm/pnl", token),
        getJson<PmState>("/api/pm/state", token),
      ]);
      if (!alive) return;
      usePmStore.setState((s) => ({
        fills: fills ?? s.fills,
        events: events ?? s.events,
        pnl: pnl ?? s.pnl,
        state: s.state ?? state,
      }));
    };
    const loadPnl = async () => {
      const pnl = await getJson<PmPnlPoint[]>("/api/pm/pnl", token);
      if (alive && pnl) usePmStore.setState({ pnl });
    };

    const connect = () => {
      ws = new WebSocket(`${PM_WS}?token=${encodeURIComponent(token)}`);
      ws.binaryType = "arraybuffer";
      ws.onopen = () => {
        usePmStore.setState({ connected: true });
        void loadHistory();
      };
      ws.onmessage = (e: MessageEvent<ArrayBuffer>) => {
        let msg: PmWsMessage;
        try {
          msg = decode(new Uint8Array(e.data)) as PmWsMessage;
        } catch {
          return;
        }
        if (msg.type === "pm_state") usePmStore.setState({ state: msg.data });
        else if (msg.type === "pm_fill") usePmStore.setState((s) => ({ fills: [msg.data, ...s.fills].slice(0, MAX_ROWS) }));
        else if (msg.type === "pm_event") usePmStore.setState((s) => ({ events: [msg.data, ...s.events].slice(0, MAX_ROWS) }));
      };
      ws.onclose = () => {
        usePmStore.setState({ connected: false });
        if (alive) retry = window.setTimeout(connect, RECONNECT_MS);
      };
    };

    void loadHistory();
    connect();
    const t = window.setInterval(() => void loadPnl(), PNL_REFRESH_MS);
    return () => {
      alive = false;
      window.clearInterval(t);
      if (retry !== undefined) window.clearTimeout(retry);
      ws?.close();
    };
  }, [token]);
}

/** Probability as cents, e.g. 0.284 -> "28.4¢". */
export function cents(p: number | null | undefined, digits = 1): string {
  return p === null || p === undefined || !Number.isFinite(p) ? "–" : `${(p * 100).toFixed(digits)}¢`;
}

/** Compact share count, e.g. 1234.5 -> "1,235". */
export function shares(v: number): string {
  return Math.round(v).toLocaleString("en-US");
}
