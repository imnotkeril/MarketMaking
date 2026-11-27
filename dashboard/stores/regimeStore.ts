/**
 * regimeStore — current market regime classification (Panel 1.10).
 * Emitted on change — direct `set()` is fine. `history` is change events
 * (ascending), seeded from persisted signals on connect (mergeHistory).
 */
import { create } from "zustand";
import type { Regime, RegimeState } from "@/types";

interface RegimeStoreState {
  current: RegimeState | null;
  history: RegimeState[];
  pushRegime: (r: RegimeState) => void;
  /** Prepend backfilled regime-change events older than the first live one. */
  mergeHistory: (rows: RegimeState[]) => void;
}

const HISTORY_MAX = 500;

export const useRegimeStore = create<RegimeStoreState>((set, get) => ({
  current: null,
  history: [],
  pushRegime: (r) => {
    const history = [...get().history, r].slice(-HISTORY_MAX);
    set({ current: r, history });
  },
  mergeHistory: (rows) => {
    if (rows.length === 0) return;
    const live = get().history;
    const firstLive = live.length ? new Date(live[0].timestamp).getTime() : Infinity;
    const older = rows.filter((r) => new Date(r.timestamp).getTime() < firstLive);
    if (older.length === 0) return;
    const history = [...older, ...live].slice(-HISTORY_MAX);
    set({ history }); // never touch `current`: backfilled events carry no live multipliers
  },
}));

/** Collapse bucketed signal rows (with `regime`) into regime-change events. */
export function regimeChanges(rows: { regime?: Regime | null; regime_confidence: number; timestamp: string }[]): RegimeState[] {
  const out: RegimeState[] = [];
  let prev: Regime | null = null;
  for (const r of rows) {
    if (!r.regime || r.regime === prev) continue;
    prev = r.regime;
    out.push({
      regime: r.regime,
      confidence: r.regime_confidence,
      spread_mult: 1,
      size_mult: 1,
      ranging_prob: 0,
      trending_prob: 0,
      chaotic_prob: 0,
      interval_ms: 0,
      quote_mode: "",
      timestamp: r.timestamp,
    });
  }
  return out;
}
