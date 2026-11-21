/**
 * pairStore — active trading pair selection (multi-pair).
 *
 * Each pair maps to its own bot backend (api/ws). The selection is persisted to
 * localStorage; switching reloads the page so every panel store starts clean on
 * the new backend (avoids cross-pair data bleed without per-store reset wiring).
 *
 * Hydration: the server render and the first client render both use PAIRS[0]
 * (reading localStorage at module init made the client render a different pair
 * than the server -> React #418/#423/#425). `hydrate()` applies the saved pair
 * after mount; the WebSocket waits for `hydrated` so it never opens against the
 * wrong backend first.
 */
import { create } from "zustand";
import { PAIRS, type Pair } from "@/lib/pairs";

const STORAGE_KEY = "mm_bot_pair";

function savedPair(): Pair | null {
  try {
    const saved = window.localStorage.getItem(STORAGE_KEY);
    return PAIRS.find((p) => p.symbol === saved) ?? null;
  } catch {
    return null;
  }
}

interface PairStoreState {
  pairs: Pair[];
  selected: Pair;
  hydrated: boolean;
  hydrate: () => void;
  setSelected: (symbol: string) => void;
}

export const usePairStore = create<PairStoreState>((set, get) => ({
  pairs: PAIRS,
  selected: PAIRS[0],
  hydrated: false,
  hydrate: () => {
    if (get().hydrated) return;
    const saved = savedPair();
    set(saved ? { selected: saved, hydrated: true } : { hydrated: true });
  },
  setSelected: (symbol) => {
    const next = get().pairs.find((p) => p.symbol === symbol);
    if (!next || next.symbol === get().selected.symbol) return;
    try {
      window.localStorage.setItem(STORAGE_KEY, symbol);
    } catch {
      /* storage blocked: switch for this page only */
      set({ selected: next });
      return;
    }
    // Reload so all panel stores reset against the new backend.
    window.location.reload();
  },
}));
