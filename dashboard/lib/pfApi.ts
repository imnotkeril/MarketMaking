/**
 * F1 data page: the `platform` backend (:8085, public market data only).
 * `usePfFeed()` (mounted once by the page) keeps a msgpack WebSocket open for
 * the 1 Hz `pf_state` and reloads the catalog (on filter change and every
 * minute) and the fee tiers over REST. Same JWT as the main API.
 */
"use client";

import { useEffect } from "react";
import { decode } from "@msgpack/msgpack";
import { create } from "zustand";
import { useAuthStore } from "@/stores/authStore";
import type { PfCatalog, PfClass, PfFee, PfRecordMode, PfState, PfWsMessage } from "@/types";

export const PF_API = process.env.NEXT_PUBLIC_PF_API_URL ?? "http://localhost:8085";
export const PF_WS = process.env.NEXT_PUBLIC_PF_WS_URL ?? "ws://localhost:8085/ws";

const CATALOG_REFRESH_MS = 60_000;
const RECONNECT_MS = 3_000;

export interface PfFilters {
  venue: string;
  kind: "all" | "perp" | "spot";
  cls: PfClass | "all";
  mode: PfRecordMode | "recorded" | "all";
  q: string;
}

interface PfStore {
  state: PfState | null;
  catalog: PfCatalog | null;
  fees: PfFee[];
  connected: boolean;
  filters: PfFilters;
  setFilters: (f: Partial<PfFilters>) => void;
}

export const usePfStore = create<PfStore>((set) => ({
  state: null,
  catalog: null,
  fees: [],
  connected: false,
  filters: { venue: "all", kind: "all", cls: "all", mode: "recorded", q: "" },
  setFilters: (f) => set((s) => ({ filters: { ...s.filters, ...f } })),
}));

async function getJson<T>(path: string, token: string): Promise<T | null> {
  try {
    const r = await fetch(`${PF_API}${path}`, { headers: { Authorization: `Bearer ${token}` } });
    if (r.status === 401) {
      useAuthStore.getState().logout();
      return null;
    }
    return r.ok ? ((await r.json()) as T) : null;
  } catch {
    return null;
  }
}

function catalogQuery(f: PfFilters): string {
  const p = new URLSearchParams({ limit: "500" });
  if (f.venue !== "all") p.set("venue", f.venue);
  if (f.kind !== "all") p.set("kind", f.kind);
  if (f.cls !== "all") p.set("class", f.cls);
  if (f.mode !== "all") p.set("mode", f.mode);
  if (f.q.trim()) p.set("q", f.q.trim());
  return `/api/pf/catalog?${p.toString()}`;
}

/** Opens the platform feed while the page is mounted. */
export function usePfFeed(): void {
  const token = useAuthStore((s) => s.token);
  const filters = usePfStore((s) => s.filters);

  useEffect(() => {
    if (!token) return;
    let alive = true;
    let ws: WebSocket | null = null;
    let retry: number | undefined;
    const connect = () => {
      ws = new WebSocket(`${PF_WS}?token=${encodeURIComponent(token)}`);
      ws.binaryType = "arraybuffer";
      ws.onopen = () => usePfStore.setState({ connected: true });
      ws.onmessage = (e: MessageEvent<ArrayBuffer>) => {
        let msg: PfWsMessage;
        try {
          msg = decode(new Uint8Array(e.data)) as PfWsMessage;
        } catch {
          return;
        }
        if (msg.type === "pf_state") usePfStore.setState({ state: msg.data });
      };
      ws.onclose = () => {
        usePfStore.setState({ connected: false });
        if (alive) retry = window.setTimeout(connect, RECONNECT_MS);
      };
    };
    connect();
    void getJson<PfFee[]>("/api/pf/fees", token).then((fees) => alive && fees && usePfStore.setState({ fees }));
    return () => {
      alive = false;
      if (retry !== undefined) window.clearTimeout(retry);
      ws?.close();
    };
  }, [token]);

  useEffect(() => {
    if (!token) return;
    let alive = true;
    const load = async () => {
      const c = await getJson<PfCatalog>(catalogQuery(filters), token);
      if (alive && c) usePfStore.setState({ catalog: c });
    };
    void load();
    const t = window.setInterval(() => void load(), CATALOG_REFRESH_MS);
    return () => {
      alive = false;
      window.clearInterval(t);
    };
  }, [token, filters]);
}

/** Compact USD: $1.2B / $340M / $12k, "–" for null. */
export function usd(v: number | null | undefined): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return "–";
  const a = Math.abs(v);
  if (a >= 1e9) return `$${(v / 1e9).toFixed(1)}B`;
  if (a >= 1e6) return `$${(v / 1e6).toFixed(1)}M`;
  if (a >= 1e3) return `$${(v / 1e3).toFixed(0)}k`;
  return `$${v.toFixed(0)}`;
}

/** Number with fixed decimals, "–" for null. */
export function num(v: number | null | undefined, digits = 2): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return "–";
  return v.toFixed(digits);
}

export const VENUE_SHORT: Record<string, string> = {
  binance_usdm: "BIN-F",
  bybit_linear: "BYB",
  okx_swap: "OKX",
  gate: "GATE",
  mexc: "MEXC",
};
