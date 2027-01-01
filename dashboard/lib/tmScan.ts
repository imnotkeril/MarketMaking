/**
 * Density screener of the terminal page (TERM-05): filter, order and texts.
 * Pure functions, no imports with code: tested by `node dashboard/lib/tmScan.test.mjs`.
 */
import type { TmScanRow } from "@/types";

/** What the page shows of the server's table; the server's own limits come first. */
export interface ScanFilter {
  /** Smallest size, USD. */
  usd: number;
  /** Largest distance to the mid, %; 0 = any. */
  dist: number;
  /** Seconds it stands at least. */
  age: number;
}
export const DEFAULT_SCAN_FILTER: ScanFilter = { usd: 50_000, dist: 1, age: 10 };

export type ScanSort = "symbol" | "usd" | "dist_pct" | "ratio" | "age_s" | "touches";

/** A stored filter; anything that is not a number >= 0 takes the default. */
export function scanFilter(raw: unknown): ScanFilter {
  const o = (raw && typeof raw === "object" ? raw : {}) as Record<string, unknown>;
  const n = (k: keyof ScanFilter) => {
    const v = o[k];
    return typeof v === "number" && Number.isFinite(v) && v >= 0 ? v : DEFAULT_SCAN_FILTER[k];
  };
  return { usd: n("usd"), dist: n("dist"), age: n("age") };
}

export const scanKey = (r: TmScanRow): string => `${r.symbol}|${r.bid ? "b" : "a"}|${r.price}`;

/** Rows that pass the filter: current ones first, each part by `sort` (nearest first, else largest first). */
export function scanRows(rows: readonly TmScanRow[], f: ScanFilter, sort: ScanSort): TmScanRow[] {
  const by = (a: TmScanRow, b: TmScanRow) => (sort === "symbol" ? a.symbol.localeCompare(b.symbol) : sort === "dist_pct" ? a.dist_pct - b.dist_pct : b[sort] - a[sort]);
  return rows
    .filter((r) => r.usd >= f.usd && (f.dist === 0 || r.dist_pct <= f.dist) && r.age_s >= f.age)
    .sort((a, b) => Number(a.stale) - Number(b.stale) || by(a, b) || b.usd - a.usd);
}

/** Under the mouse the rows keep their places, so that a click opens the symbol it was aimed at; new rows go to the end. */
export function holdOrder(rows: readonly TmScanRow[], before: readonly string[]): TmScanRow[] {
  const at = new Map(before.map((k, i) => [k, i]));
  const place = (r: TmScanRow) => at.get(scanKey(r)) ?? before.length;
  return [...rows].sort((a, b) => place(a) - place(b));
}

/** `42s`, `3m 05s`, `2h 10m`. */
export function ageText(s: number): string {
  const two = (v: number) => String(v).padStart(2, "0");
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${two(s % 60)}s`;
  return `${Math.floor(s / 3600)}h ${two(Math.floor((s % 3600) / 60))}m`;
}

/** `85k`, `1.25M`. */
export function usdText(v: number): string {
  return v >= 1e6 ? `${(v / 1e6).toFixed(2)}M` : v >= 1e3 ? `${(v / 1e3).toFixed(0)}k` : v.toFixed(0);
}

/** Whether the row may be read as the state of the market now, and what to say when not. */
export function scanState(r: TmScanRow, answering: boolean): { current: boolean; text: string } {
  if (!answering) return { current: false, text: "no answer" };
  if (r.stale) return { current: false, text: `stale ${ageText(r.book_age_s)}` };
  return { current: r.state === "stands", text: r.state };
}
