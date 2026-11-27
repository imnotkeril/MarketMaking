/**
 * fillStore — our paper fills (Panel 1.14 Fills Feed) + top bar fill count.
 * Newest-first, capped at FILLS_MAX, deduped by fill_id (backfill + live).
 */
import { create } from "zustand";
import type { Fill } from "@/types";

export const FILLS_MAX = 5000;

function utcDayStart(): number {
  const d = new Date();
  return Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate());
}
/** REST history returns lowercase venues (`binance`); the WS and all panels use `Binance`. */
const normVenue = (f: Fill): Fill => {
  const v = f.venue.charAt(0).toUpperCase() + f.venue.slice(1).toLowerCase();
  return v === f.venue ? f : { ...f, venue: v as Fill["venue"] };
};
const isToday = (f: Fill) => new Date(f.timestamp).getTime() >= utcDayStart();

interface FillStoreState {
  fills: Fill[];
  totalToday: number;
  winCount: number;
  pushFill: (f: Fill) => void;
  /** Merge backfilled fills (any order); dedupes by fill_id, keeps newest-first. */
  mergeFills: (rows: Fill[]) => void;
  /**
   * Set today's totals from the DB (`/api/history/fills/today`), which is not
   * capped at FILLS_MAX. Fills newer than `asOf` (the DB clock at query time) that
   * are already in the store are added on top; later live fills increment as usual.
   */
  setTodayTotals: (count: number, wins: number, asOf: string) => void;
}

export const useFillStore = create<FillStoreState>((set, get) => ({
  fills: [],
  totalToday: 0,
  winCount: 0,
  pushFill: (f) => {
    const { fills } = get();
    // a live fill is normally at/near the head; a short scan is enough to dedupe
    for (let i = 0; i < Math.min(fills.length, 100); i++) if (fills[i].fill_id === f.fill_id) return;
    const next = [f, ...fills];
    if (next.length > FILLS_MAX * 1.1) next.length = FILLS_MAX;
    const today = isToday(f);
    set({
      fills: next,
      totalToday: get().totalToday + (today ? 1 : 0),
      winCount: get().winCount + (today && (f.pnl ?? 0) > 0 ? 1 : 0),
    });
  },
  mergeFills: (rows) => {
    if (rows.length === 0) return;
    const seen = new Set(get().fills.map((f) => f.fill_id));
    const add = rows.filter((f) => !seen.has(f.fill_id)).map(normVenue);
    if (add.length === 0) return;
    const all = [...get().fills, ...add].sort(
      (a, b) => new Date(b.timestamp).getTime() - new Date(a.timestamp).getTime(),
    );
    const fills = all.length > FILLS_MAX ? all.slice(0, FILLS_MAX) : all;
    // today's counters derive from the merged list (bounded by FILLS_MAX)
    const dayStart = utcDayStart();
    let total = 0;
    let wins = 0;
    for (const f of fills) {
      if (new Date(f.timestamp).getTime() < dayStart) break; // sorted newest-first
      total++;
      if ((f.pnl ?? 0) > 0) wins++;
    }
    set({ fills, totalToday: Math.max(total, get().totalToday), winCount: Math.max(wins, get().winCount) });
  },
  setTodayTotals: (count, wins, asOf) => {
    const cutoff = new Date(asOf).getTime();
    let newer = 0;
    let newerWins = 0;
    if (Number.isFinite(cutoff)) {
      for (const f of get().fills) {
        if (new Date(f.timestamp).getTime() <= cutoff) break; // newest-first
        newer++;
        if ((f.pnl ?? 0) > 0) newerWins++;
      }
    }
    set({ totalToday: count + newer, winCount: wins + newerWins });
  },
}));
