/**
 * regimeStore — current market regime classification (Panel 1.10).
 * Emitted on change — direct `set()` is fine.
 */
import { create } from "zustand";
import type { RegimeState } from "@/types";

interface RegimeStoreState {
  current: RegimeState | null;
  history: RegimeState[];
  pushRegime: (r: RegimeState) => void;
}

const HISTORY_MAX = 100;

export const useRegimeStore = create<RegimeStoreState>((set, get) => ({
  current: null,
  history: [],
  pushRegime: (r) => {
    const history = [...get().history, r].slice(-HISTORY_MAX);
    set({ current: r, history });
  },
}));
