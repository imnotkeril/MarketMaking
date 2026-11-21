/**
 * alertStore — Alert Log (Panel 1.15). Bounded to 50 entries per spec §9.
 * Immediate / rare — direct `set()`.
 */
import { create } from "zustand";
import type { AlertData, AlertSeverity } from "@/types";

export const ALERTS_MAX = 500;

export type AlertFilter = "ALL" | "WARNING_PLUS" | "ERROR_PLUS";

interface AlertStoreState {
  alerts: AlertData[];
  filter: AlertFilter;
  setFilter: (f: AlertFilter) => void;
  pushAlert: (a: AlertData) => void;
  /** Merge backfilled alerts (any order), dedupe by id, keep newest-first. */
  mergeAlerts: (rows: AlertData[]) => void;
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
    const cur = get().alerts;
    if (cur.some((x) => x.id === a.id)) return;
    set({ alerts: [a, ...cur].slice(0, ALERTS_MAX) });
  },
  mergeAlerts: (rows) => {
    const cur = get().alerts;
    const seen = new Set(cur.map((x) => x.id));
    const add = rows.filter((x) => !seen.has(x.id));
    if (add.length === 0) return;
    const all = [...cur, ...add].sort((x, y) => new Date(y.timestamp).getTime() - new Date(x.timestamp).getTime());
    set({ alerts: all.slice(0, ALERTS_MAX) });
  },
}));
