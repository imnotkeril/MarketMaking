/**
 * alertStore — Alert Log (Panel 1.15). Bounded to 50 entries per spec §9.
 * Immediate / rare — direct `set()`.
 */
import { create } from "zustand";
import type { AlertData, AlertSeverity } from "@/types";

const ALERTS_MAX = 50;

export type AlertFilter = "ALL" | "WARNING_PLUS" | "ERROR_PLUS";

interface AlertStoreState {
  alerts: AlertData[];
  filter: AlertFilter;
  setFilter: (f: AlertFilter) => void;
  pushAlert: (a: AlertData) => void;
}

const SEVERITY_RANK: Record<AlertSeverity, number> = {
  INFO: 0,
  WARNING: 1,
  ERROR: 2,
  CRITICAL: 3,
};

export function alertPassesFilter(a: AlertData, filter: AlertFilter): boolean {
  if (filter === "ALL") return true;
  if (filter === "WARNING_PLUS") return SEVERITY_RANK[a.severity] >= SEVERITY_RANK.WARNING;
  return SEVERITY_RANK[a.severity] >= SEVERITY_RANK.ERROR;
}

export const useAlertStore = create<AlertStoreState>((set, get) => ({
  alerts: [],
  filter: "ALL",
  setFilter: (f) => set({ filter: f }),
  pushAlert: (a) => {
    const alerts = [a, ...get().alerts].slice(0, ALERTS_MAX);
    set({ alerts });
  },
}));
