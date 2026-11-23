/**
 * F-05 REST client: markout curve + edge/adverse attribution for the SELECTED pair.
 * Both endpoints are JWT protected; a 401 logs the user out. Failures resolve to
 * null (panels show an EmptyState), never throw.
 */
"use client";

import { useEffect, useState } from "react";
import { usePairStore } from "@/stores/pairStore";
import { useAuthStore } from "@/stores/authStore";
import type { Attribution, MarkoutCurve } from "@/types";

export type Window = "1h" | "24h" | "7d";
export const WINDOWS: Window[] = ["1h", "24h", "7d"];
const REFRESH_MS = 30_000;

async function fetchJson<T>(path: string, query: Record<string, string>): Promise<T | null> {
  const { token } = useAuthStore.getState();
  if (!token) return null;
  const { api, symbol } = usePairStore.getState().selected;
  const qs = new URLSearchParams({ symbol, ...query }).toString();
  try {
    const r = await fetch(`${api}${path}?${qs}`, { headers: { Authorization: `Bearer ${token}` } });
    if (r.status === 401) {
      useAuthStore.getState().logout();
      return null;
    }
    if (!r.ok) return null;
    return (await r.json()) as T;
  } catch {
    return null;
  }
}

interface Loaded<T> {
  data: T | null;
  /** true until the first response (or failure) for the current window. */
  loading: boolean;
}

function usePolled<T>(path: string, since: Window): Loaded<T> {
  const token = useAuthStore((s) => s.token);
  const symbol = usePairStore((s) => s.selected.symbol);
  const [state, setState] = useState<Loaded<T>>({ data: null, loading: true });
  useEffect(() => {
    let alive = true;
    setState((s) => ({ data: s.data, loading: true }));
    const load = async () => {
      const d = await fetchJson<T>(path, { since });
      if (alive) setState({ data: d, loading: false });
    };
    void load();
    const t = window.setInterval(() => void load(), REFRESH_MS);
    return () => {
      alive = false;
      window.clearInterval(t);
    };
  }, [path, since, token, symbol]);
  return state;
}

export const useAttribution = (since: Window): Loaded<Attribution> => usePolled<Attribution>("/api/history/attribution", since);
export const useMarkouts = (since: Window): Loaded<MarkoutCurve> => usePolled<MarkoutCurve>("/api/history/markouts", since);
