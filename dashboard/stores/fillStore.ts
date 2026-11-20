/**
 * fillStore — our paper fills (Panel 1.14 Fills Feed) + top bar fill count.
 * Immediate / rare — direct `set()`, bounded ring buffer.
 */
import { create } from "zustand";
import type { Fill } from "@/types";

const FILLS_MAX = 200;

interface FillStoreState {
  fills: Fill[];
  totalToday: number;
  winCount: number;
  pushFill: (f: Fill) => void;
}

export const useFillStore = create<FillStoreState>((set, get) => ({
  fills: [],
  totalToday: 0,
  winCount: 0,
  pushFill: (f) => {
    const fills = [f, ...get().fills].slice(0, FILLS_MAX);
    const win = (f.pnl ?? 0) > 0 ? 1 : 0;
    set({
      fills,
      totalToday: get().totalToday + 1,
      winCount: get().winCount + win,
    });
  },
}));
