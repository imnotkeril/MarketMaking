/**
 * Historical backfill client. On load we pull the last N hours of persisted
 * series from the bot (signals / fills / alerts) and seed the zustand stores so
 * panels open with context instead of empty — charts reading store history can
 * then be scrolled/zoomed. Orderbook-derived series aren't persisted server-side
 * and stay forward-only. The Price Chart already backfills from Binance klines.
 */
import { usePairStore } from "@/stores/pairStore";
import { useSignalStore } from "@/stores/signalStore";
import { useFillStore } from "@/stores/fillStore";
import { useAlertStore } from "@/stores/alertStore";
import type { AlertData, Fill, SignalState } from "@/types";

function apiBase(): string {
  return usePairStore.getState().selected.api;
}

async function getJson<T>(path: string): Promise<T[]> {
  try {
    const r = await fetch(`${apiBase()}${path}`);
    if (!r.ok) return [];
    return (await r.json()) as T[];
  } catch {
    return [];
  }
}

export async function backfillStores(hours = 24): Promise<void> {
  const [signals, fills, alerts] = await Promise.all([
    getJson<SignalState>(`/api/history/signals?hours=${hours}`),
    getJson<Fill>(`/api/history/fills?hours=${hours}`),
    getJson<AlertData>(`/api/history/alerts?hours=${hours}`),
  ]);

  if (signals.length > 0) {
    // keep memory bounded; charts slice what they need
    const hist = signals.slice(-20000);
    useSignalStore.setState({ history: hist, current: hist[hist.length - 1] });
  }

  if (fills.length > 0) {
    const newestFirst = [...fills].reverse(); // store is newest-first
    const wins = fills.filter((f) => (f.pnl ?? 0) > 0).length;
    useFillStore.setState({ fills: newestFirst.slice(0, 2000), totalToday: fills.length, winCount: wins });
  }

  if (alerts.length > 0) {
    useAlertStore.setState({ alerts: alerts.slice(0, 200) });
  }
}
