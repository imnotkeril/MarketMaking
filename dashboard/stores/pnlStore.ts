/**
 * pnlStore — P&L state + equity curve (Panel 1.6) + top bar net PnL.
 * 1s cadence — direct `set()`.
 */
import { create } from "zustand";
import type { PnLState } from "@/types";

interface PnlStoreState {
  current: PnLState | null;
  pushPnl: (p: PnLState) => void;
}

export const usePnlStore = create<PnlStoreState>((set) => ({
  current: null,
  pushPnl: (p) => set({ current: p }),
}));
