/**
 * healthStore — System Health page (Page 6), 5s cadence. Direct `set()`.
 */
import { create } from "zustand";
import type { HealthData } from "@/types";

interface HealthStoreState {
  current: HealthData | null;
  pushHealth: (h: HealthData) => void;
}

export const useHealthStore = create<HealthStoreState>((set) => ({
  current: null,
  pushHealth: (h) => set({ current: h }),
}));
