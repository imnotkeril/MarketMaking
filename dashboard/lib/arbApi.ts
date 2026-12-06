/**
 * S6-ARB arbitrage page data: the `arb_bot` backend (:8083, paper / public data).
 * `useArbFeed()` (mounted once by the page) loads would-trades and the funding /
 * basis history over REST and keeps a msgpack WebSocket open for the 1 Hz
 * `arb_state` plus live `arb_trade`. Same JWT as the main API.
 */
"use client";

import { useEffect } from "react";
import { decode } from "@msgpack/msgpack";
import { create } from "zustand";
import { useAuthStore } from "@/stores/authStore";
import type { ArbBasisPoint, ArbFundingPrint, ArbState, ArbTrade, ArbWsMessage } from "@/types";

export const ARB_API = process.env.NEXT_PUBLIC_ARB_API_URL ?? "http://localhost:8083";
export const ARB_WS = process.env.NEXT_PUBLIC_ARB_WS_URL ?? "ws://localhost:8083/ws";

const MAX_TRADES = 500;
const HISTORY_REFRESH_MS = 60_000;
const RECONNECT_MS = 3_000;

export type HeatMetric = "net" | "zero" | "pos" | "zero_pos";

interface ArbStore {
  state: ArbState | null;
  trades: ArbTrade[];
  fundingPrints: ArbFundingPrint[];
  basis: ArbBasisPoint[];
  connected: boolean;
  /** coin shown in the funding / basis chart */
  coin: string;
  heatMetric: HeatMetric;
  setCoin: (c: string) => void;
  setHeatMetric: (m: HeatMetric) => void;
}

export const useArbStore = create<ArbStore>((set) => ({
  state: null,
  trades: [],
  fundingPrints: [],
  basis: [],
  connected: false,
  coin: "BTC",
  heatMetric: "net",
  setCoin: (coin) => set({ coin }),
  setHeatMetric: (heatMetric) => set({ heatMetric }),
}));

async function getJson<T>(path: string, token: string): Promise<T | null> {
  try {
    const r = await fetch(`${ARB_API}${path}`, { headers: { Authorization: `Bearer ${token}` } });
    if (r.status === 401) {
      useAuthStore.getState().logout();
      return null;
    }
    return r.ok ? ((await r.json()) as T) : null;
  } catch {
    return null;
  }
}

/** Opens the arb_bot feed while the page is mounted. */
export function useArbFeed(): void {
  const token = useAuthStore((s) => s.token);
  useEffect(() => {
    if (!token) return;
    let alive = true;
    let ws: WebSocket | null = null;
    let retry: number | undefined;

    const loadHistory = async () => {
      const [trades, prints, basis, state] = await Promise.all([
        getJson<ArbTrade[]>(`/api/arb/trades?limit=${MAX_TRADES}`, token),
        getJson<ArbFundingPrint[]>("/api/arb/funding_history", token),
        getJson<ArbBasisPoint[]>("/api/arb/basis_history?hours=24", token),
        getJson<ArbState>("/api/arb/state", token),
      ]);
      if (!alive) return;
      useArbStore.setState((s) => ({
        trades: trades ?? s.trades,
        fundingPrints: prints ?? s.fundingPrints,
        basis: basis ?? s.basis,
        state: s.state ?? state,
      }));
    };

    const connect = () => {
      ws = new WebSocket(`${ARB_WS}?token=${encodeURIComponent(token)}`);
      ws.binaryType = "arraybuffer";
      ws.onopen = () => {
        useArbStore.setState({ connected: true });
        void loadHistory();
      };
      ws.onmessage = (e: MessageEvent<ArrayBuffer>) => {
        let msg: ArbWsMessage;
        try {
          msg = decode(new Uint8Array(e.data)) as ArbWsMessage;
        } catch {
          return;
        }
        if (msg.type === "arb_state") useArbStore.setState({ state: msg.data });
        else if (msg.type === "arb_trade") useArbStore.setState((s) => ({ trades: [msg.data, ...s.trades].slice(0, MAX_TRADES) }));
      };
      ws.onclose = () => {
        useArbStore.setState({ connected: false });
        if (alive) retry = window.setTimeout(connect, RECONNECT_MS);
      };
    };

    void loadHistory();
    connect();
    const t = window.setInterval(() => void loadHistory(), HISTORY_REFRESH_MS);
    return () => {
      alive = false;
      window.clearInterval(t);
      if (retry !== undefined) window.clearTimeout(retry);
      ws?.close();
    };
  }, [token]);
}

/** Signed bps with fixed decimals, "–" for null. */
export function bps(v: number | null | undefined, digits = 1): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return "–";
  return `${v > 0 ? "+" : ""}${v.toFixed(digits)}`;
}

/** Percent with fixed decimals, "–" for null. */
export function pct(v: number | null | undefined, digits = 1): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return "–";
  return `${v > 0 ? "+" : ""}${v.toFixed(digits)}%`;
}

/** Color for an edge: green > 0, red < 0. */
export function edgeColor(v: number | null | undefined): string {
  if (v === null || v === undefined) return "text-text-muted";
  return v > 0 ? "text-buy" : v < 0 ? "text-sell" : "text-text-secondary";
}
