/**
 * signalStore — microstructure signals (Panel 1.11) + phase space (Panel 1.9).
 * 1s cadence — safe to `set()` directly on arrival.
 */
import { create } from "zustand";
import type { PhaseSpacePoint, SignalState } from "@/types";

const SIGNAL_HISTORY_MAX = 300; // 5min at 1s cadence
const PHASE_SPACE_TRAIL_MAX = 60; // 60s trail

interface SignalStoreState {
  current: SignalState | null;
  history: SignalState[];
  phaseSpaceTrail: PhaseSpacePoint[];
  pushSignal: (s: SignalState) => void;
  pushPhaseSpace: (p: PhaseSpacePoint) => void;
}

export const useSignalStore = create<SignalStoreState>((set, get) => ({
  current: null,
  history: [],
  phaseSpaceTrail: [],
  pushSignal: (s) => {
    const history = [...get().history, s].slice(-SIGNAL_HISTORY_MAX);
    set({ current: s, history });
  },
  pushPhaseSpace: (p) => {
    const trail = [...get().phaseSpaceTrail, p].slice(-PHASE_SPACE_TRAIL_MAX);
    set({ phaseSpaceTrail: trail });
  },
}));
