/**
 * uiStore — local UI state: run mode (Running/Paused/Killed) reflected by
 * the top bar status dot (§9.1). In mock mode, PAUSE/KILL just flip this
 * local state (no backend); in live mode it's updated optimistically and
 * then corrected by the next `tick`/`health` message if the server disagrees.
 */
import { create } from "zustand";
import type { RunMode } from "@/types";

interface UiState {
  mode: RunMode;
  setMode: (m: RunMode) => void;
}

export const useUiStore = create<UiState>((set) => ({
  mode: "Running",
  setMode: (m) => set({ mode: m }),
}));
