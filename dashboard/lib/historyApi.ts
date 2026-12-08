/**
 * Historical backfill client. Pulls persisted series for the SELECTED pair's bot
 * (signals / fills / alerts / pnl) with the JWT, and MERGES them into the zustand
 * stores (deduped, never replacing live data) so panels open with context and
 * gaps after a reconnect are filled. Any 401 logs the user out.
 */
import { usePairStore } from "@/stores/pairStore";
import { useAuthStore } from "@/stores/authStore";
import { useSignalStore } from "@/stores/signalStore";
import { useFillStore } from "@/stores/fillStore";
import { useAlertStore } from "@/stores/alertStore";
import { usePnlStore } from "@/stores/pnlStore";
import { regimeChanges, useRegimeStore } from "@/stores/regimeStore";
import type { AlertData, EquityPoint, Fill, SignalState } from "@/types";

interface PnlHistoryRow {
  time: number; // unix seconds
  net: number;
}

/** GET a JSON array from the selected pair's bot with the JWT; [] on any failure, 401 => logout. */
export async function getJson<T>(path: string): Promise<T[]> {
  const { token } = useAuthStore.getState();
  if (!token) return [];
  try {
    const base = usePairStore.getState().selected.api;
    const r = await fetch(`${base}${path}`, { headers: { Authorization: `Bearer ${token}` } });
    if (r.status === 401) {
      useAuthStore.getState().logout();
      return [];
    }
    if (!r.ok) return [];
    const j = (await r.json()) as unknown;
    return Array.isArray(j) ? (j as T[]) : [];
  } catch {
    return [];
  }
}

interface FillsToday {
  count: number;
  wins: number;
  as_of: string;
}

/** GET today's true fill totals (null when the bot has no DB or the call fails). */
async function getFillsToday(): Promise<FillsToday | null> {
  const { token } = useAuthStore.getState();
  if (!token) return null;
  try {
    const base = usePairStore.getState().selected.api;
    const r = await fetch(`${base}/api/history/fills/today`, { headers: { Authorization: `Bearer ${token}` } });
    if (r.status === 401) {
      useAuthStore.getState().logout();
      return null;
    }
    if (!r.ok) return null;
    const j = (await r.json()) as FillsToday | null;
    return j && typeof j.count === "number" ? j : null;
  } catch {
    return null;
  }
}

let inFlight: Promise<void> | null = null;

export function backfillStores(hours = 24): Promise<void> {
  if (inFlight) return inFlight;
  inFlight = (async () => {
    const h = Math.max(1, Math.min(168, Math.ceil(hours)));
    const [signals, fills, alerts, pnl, today] = await Promise.all([
      getJson<SignalState>(`/api/history/signals?hours=${h}&max_points=3000`),
      getJson<Fill>(`/api/history/fills?hours=${h}`),
      getJson<AlertData>(`/api/history/alerts?hours=${h}`),
      getJson<PnlHistoryRow>(`/api/history/pnl?hours=${h}&max_points=3000`),
      getFillsToday(),
    ]);
    useSignalStore.getState().mergeHistory(signals);
    useRegimeStore.getState().mergeHistory(regimeChanges(signals));
    useFillStore.getState().mergeFills(fills);
    if (today) useFillStore.getState().setTodayTotals(today.count, today.wins, today.as_of);
    useAlertStore.getState().mergeAlerts(alerts);
    const equity: EquityPoint[] = pnl
      .filter((r) => typeof r.time === "number" && typeof r.net === "number")
      .map((r) => ({ time: r.time, value: r.net }));
    usePnlStore.getState().mergeEquity(equity);
  })().finally(() => {
    inFlight = null;
  });
  return inFlight;
}
