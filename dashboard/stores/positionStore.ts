/**
 * positionStore — inventory / risk state (Panel 1.7) + top bar position bar.
 * Emitted on change — direct `set()`.
 */
import { create } from "zustand";
import type { PositionState } from "@/types";

interface PositionStoreState {
  current: PositionState | null;
  pushPosition: (p: PositionState) => void;
}

export const usePositionStore = create<PositionStoreState>((set) => ({
  current: null,
  pushPosition: (p) => set({ current: p }),
}));
