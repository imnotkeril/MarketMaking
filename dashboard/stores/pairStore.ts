/**
 * pairStore — active trading pair selection (multi-pair).
 *
 * Each pair maps to its own bot backend (api/ws). The selection is persisted to
 * localStorage; switching reloads the page so every panel store starts clean on
 * the new backend (avoids cross-pair data bleed without per-store reset wiring).
 */
import { create } from "zustand";
import { PAIRS, type Pair } from "@/lib/pairs";

const STORAGE_KEY = "mm_bot_pair";

function initialPair(): Pair {
  if (typeof window !== "undefined") {
    const saved = window.localStorage.getItem(STORAGE_KEY);
    const match = PAIRS.find((p) => p.symbol === saved);
    if (match) return match;
  }
  return PAIRS[0];
}

interface PairStoreState {
  pairs: Pair[];
  selected: Pair;
  setSelected: (symbol: string) => void;
}

export const usePairStore = create<PairStoreState>((set, get) => ({
  pairs: PAIRS,
  selected: initialPair(),
  setSelected: (symbol) => {
    const next = get().pairs.find((p) => p.symbol === symbol);
    if (!next || next.symbol === get().selected.symbol) return;
    if (typeof window !== "undefined") {
      window.localStorage.setItem(STORAGE_KEY, symbol);
      // Reload so all panel stores reset against the new backend.
      window.location.reload();
    }
    set({ selected: next });
  },
}));
