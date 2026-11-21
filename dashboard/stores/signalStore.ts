/**
 * signalStore — microstructure signals (Panel 1.11) + phase space (Panel 1.9).
 * 1s cadence. `history` holds the backfilled + live series (ascending), capped
 * at SIGNAL_HISTORY_MAX; trimming is amortized (only when 10% over the cap).
 */
import { create } from "zustand";
import type { PhaseSpacePoint, SignalState } from "@/types";
import { mergeSeries } from "@/lib/series";

export const SIGNAL_HISTORY_MAX = 20000;
const PHASE_SPACE_TRAIL_MAX = 60; // 60s trail

const tMs = (s: SignalState) => new Date(s.timestamp).getTime();
const secOf = (s: SignalState) => Math.floor(tMs(s) / 1000);

interface SignalStoreState {
  current: SignalState | null;
  history: SignalState[];
  phaseSpaceTrail: PhaseSpacePoint[];
  pushSignal: (s: SignalState) => void;
  pushPhaseSpace: (p: PhaseSpacePoint) => void;
  /** Merge a backfilled (ascending) series into history, deduped per second. */
  mergeHistory: (rows: SignalState[]) => void;
}

export const useSignalStore = create<SignalStoreState>((set, get) => ({
  current: null,
  history: [],
  phaseSpaceTrail: [],
  pushSignal: (s) => {
    const h = get().history;
    const last = h[h.length - 1];
    let next: SignalState[];
    if (last && secOf(last) === secOf(s)) {
      next = h.slice();
      next[next.length - 1] = s;
    } else {
      next = h.length >= SIGNAL_HISTORY_MAX * 1.1 ? h.slice(-SIGNAL_HISTORY_MAX) : h.slice();
      next.push(s);
    }
    set({ current: s, history: next });
  },
  pushPhaseSpace: (p) => {
    const trail = [...get().phaseSpaceTrail, p].slice(-PHASE_SPACE_TRAIL_MAX);
    set({ phaseSpaceTrail: trail });
  },
  mergeHistory: (rows) => {
    if (rows.length === 0) return;
    const history = mergeSeries(get().history, rows, secOf, secOf, SIGNAL_HISTORY_MAX);
    set({ history, current: get().current ?? history[history.length - 1] });
  },
}));
