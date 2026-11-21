/**
 * pnlStore — P&L state + equity curve (Panel 1.6) + top bar net PnL.
 * 1s cadence. The WS message only carries the trailing ~300 equity points, so
 * `equityHistory` accumulates them (merge by time) on top of the REST backfill.
 */
import { create } from "zustand";
import type { EquityPoint, PnLState } from "@/types";
import { appendByTime, mergeSeries } from "@/lib/series";

export const EQUITY_HISTORY_MAX = 20000;
const tOf = (p: EquityPoint) => p.time;

interface PnlStoreState {
  current: PnLState | null;
  equityHistory: EquityPoint[];
  pushPnl: (p: PnLState) => void;
  /** Merge backfilled equity points (ascending, unix seconds). */
  mergeEquity: (rows: EquityPoint[]) => void;
}

export const usePnlStore = create<PnlStoreState>((set, get) => ({
  current: null,
  equityHistory: [],
  pushPnl: (p) => {
    const equityHistory = appendByTime(get().equityHistory, p.equity_curve ?? [], tOf, EQUITY_HISTORY_MAX);
    set({ current: p, equityHistory });
  },
  mergeEquity: (rows) => {
    if (rows.length === 0) return;
    set({ equityHistory: mergeSeries(get().equityHistory, rows, tOf, tOf, EQUITY_HISTORY_MAX) });
  },
}));
