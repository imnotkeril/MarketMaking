/**
 * S6 screener page data: the `screener` backend (:8084, public market data
 * only). REST polling (no WS): status every 5 s, ranking every 30 s, listings
 * every 5 min, the selected coin's windows on selection and every 60 s.
 * Same JWT as the main API. Filters and sort live in the store; rows are
 * filtered client-side so filter changes are instant.
 */
"use client";

import { useEffect } from "react";
import { create } from "zustand";
import { useAuthStore } from "@/stores/authStore";
import type { ScrCoin, ScrListing, ScrRanking, ScrRow, ScrStatus, ScrVenue, ScrWindow } from "@/types";

export const SCR_API = process.env.NEXT_PUBLIC_SCR_API_URL ?? "http://localhost:8084";

export type ScrSortKey =
  | "net5_bps"
  | "net30_bps"
  | "edge_bps"
  | "mk5_bps"
  | "mk30_bps"
  | "spread_med_bps"
  | "vol_24h_usd"
  | "n_fills"
  | "trades_per_h"
  | "depth10_usd"
  | "vol_1h_bps"
  | "est_day_usd"
  | "age_days";

export interface ScrFilters {
  venue: ScrVenue | "all";
  /** null = any age. */
  maxAgeDays: number | null;
  minVol24h: number;
  minFills: number;
}

interface ScrStore {
  status: ScrStatus | null;
  ranking: ScrRanking | null;
  listings: ScrListing[];
  coin: ScrCoin | null;
  window: ScrWindow;
  /** YYYY-MM-DD for window = day (null = today, UTC). */
  date: string | null;
  filters: ScrFilters;
  sort: { key: ScrSortKey; desc: boolean };
  selected: { venue: ScrVenue; symbol: string } | null;
  error: string | null;
  setWindow: (w: ScrWindow) => void;
  setDate: (d: string | null) => void;
  setFilters: (f: Partial<ScrFilters>) => void;
  sortBy: (k: ScrSortKey) => void;
  select: (venue: ScrVenue, symbol: string) => void;
}

export const useScrStore = create<ScrStore>((set) => ({
  status: null,
  ranking: null,
  listings: [],
  coin: null,
  window: "24h",
  date: null,
  filters: { venue: "all", maxAgeDays: null, minVol24h: 0, minFills: 20 },
  sort: { key: "net5_bps", desc: true },
  selected: null,
  error: null,
  setWindow: (window) => set({ window, ranking: null }),
  setDate: (date) => set({ date, ranking: null }),
  setFilters: (f) => set((s) => ({ filters: { ...s.filters, ...f } })),
  sortBy: (key) => set((s) => ({ sort: { key, desc: s.sort.key === key ? !s.sort.desc : true } })),
  select: (venue, symbol) => set({ selected: { venue, symbol }, coin: null }),
}));

async function getJson<T>(path: string, token: string): Promise<T | null> {
  try {
    const r = await fetch(`${SCR_API}${path}`, { headers: { Authorization: `Bearer ${token}` } });
    if (r.status === 401) {
      useAuthStore.getState().logout();
      return null;
    }
    if (!r.ok) {
      useScrStore.setState({ error: `${path.split("?")[0]}: HTTP ${r.status}` });
      return null;
    }
    useScrStore.setState({ error: null });
    return (await r.json()) as T;
  } catch {
    useScrStore.setState({ error: `screener unreachable (${SCR_API})` });
    return null;
  }
}

/** Polls the screener while the page is mounted. */
export function useScrFeed(): void {
  const token = useAuthStore((s) => s.token);
  const window_ = useScrStore((s) => s.window);
  const date = useScrStore((s) => s.date);
  const selected = useScrStore((s) => s.selected);

  useEffect(() => {
    if (!token) return;
    let alive = true;
    const status = async () => {
      const s = await getJson<ScrStatus>("/api/scr/status", token);
      if (alive && s) useScrStore.setState({ status: s });
    };
    const listings = async () => {
      const l = await getJson<ScrListing[]>("/api/scr/listings?days=30", token);
      if (alive && l) useScrStore.setState({ listings: l });
    };
    void status();
    void listings();
    const t1 = window.setInterval(() => void status(), 5_000);
    const t2 = window.setInterval(() => void listings(), 300_000);
    return () => {
      alive = false;
      window.clearInterval(t1);
      window.clearInterval(t2);
    };
  }, [token]);

  useEffect(() => {
    if (!token) return;
    let alive = true;
    const q = window_ === "day" ? `window=day${date ? `&date=${date}` : ""}` : `window=${window_}`;
    const load = async () => {
      const r = await getJson<ScrRanking>(`/api/scr/ranking?${q}`, token);
      if (!alive || !r) return;
      useScrStore.setState((s) => {
        // default selection: the best-ranked coin with enough fills
        if (s.selected || r.rows.length === 0) return { ranking: r };
        const best = [...r.rows].filter((x) => x.n_fills >= s.filters.minFills && x.net5_bps !== null).sort((a, b) => (b.net5_bps ?? 0) - (a.net5_bps ?? 0))[0] ?? r.rows[0];
        return { ranking: r, selected: { venue: best.venue, symbol: best.symbol } };
      });
    };
    void load();
    const t = window.setInterval(() => void load(), 30_000);
    return () => {
      alive = false;
      window.clearInterval(t);
    };
  }, [token, window_, date]);

  useEffect(() => {
    if (!token || !selected) return;
    let alive = true;
    const load = async () => {
      const q = `venue=${encodeURIComponent(selected.venue)}&symbol=${encodeURIComponent(selected.symbol)}&hours=168`;
      const c = await getJson<ScrCoin>(`/api/scr/coin?${q}`, token);
      if (alive && c) useScrStore.setState({ coin: c });
    };
    void load();
    const t = window.setInterval(() => void load(), 60_000);
    return () => {
      alive = false;
      window.clearInterval(t);
    };
  }, [token, selected]);
}

/** Ranking rows after the filters, sorted (nulls last). */
export function filterSort(rows: ScrRow[], f: ScrFilters, sort: { key: ScrSortKey; desc: boolean }): ScrRow[] {
  const out = rows.filter(
    (r) =>
      (f.venue === "all" || r.venue === f.venue) &&
      (f.maxAgeDays === null || (r.age_days !== null && r.age_days <= f.maxAgeDays)) &&
      (r.vol_24h_usd ?? 0) >= f.minVol24h &&
      r.n_fills >= f.minFills,
  );
  const k = sort.key;
  return out.sort((a, b) => {
    const va = a[k];
    const vb = b[k];
    if (va === null || va === undefined) return vb === null || vb === undefined ? 0 : 1;
    if (vb === null || vb === undefined) return -1;
    return sort.desc ? (vb as number) - (va as number) : (va as number) - (vb as number);
  });
}

/** Signed bps, "–" for null. */
export function bps(v: number | null | undefined, digits = 1): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return "–";
  return `${v > 0 ? "+" : ""}${v.toFixed(digits)}`;
}

/** Unsigned bps / plain number, "–" for null. */
export function num(v: number | null | undefined, digits = 1): string {
  return v === null || v === undefined || !Number.isFinite(v) ? "–" : v.toFixed(digits);
}

/** Compact USD: 1234 -> $1.2k, 3.4e6 -> $3.4M. */
export function usdK(v: number | null | undefined): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return "–";
  const a = Math.abs(v);
  const s = v < 0 ? "-" : "";
  if (a >= 1e9) return `${s}$${(a / 1e9).toFixed(1)}B`;
  if (a >= 1e6) return `${s}$${(a / 1e6).toFixed(1)}M`;
  if (a >= 1e3) return `${s}$${(a / 1e3).toFixed(1)}k`;
  return `${s}$${a.toFixed(0)}`;
}

/** Age in days as "3d" / "5h" / "2.1y". */
export function age(days: number | null | undefined): string {
  if (days === null || days === undefined) return "–";
  if (days < 1) return `${Math.max(0, Math.round(days * 24))}h`;
  if (days < 365) return `${Math.round(days)}d`;
  return `${(days / 365).toFixed(1)}y`;
}

export function netColor(v: number | null | undefined): string {
  if (v === null || v === undefined) return "text-text-muted";
  if (v > 0) return "text-buy";
  if (v < 0) return "text-sell";
  return "text-text-secondary";
}
