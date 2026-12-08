/**
 * S4 REST client: latest research-tool result (`GET /api/research/{kind}`).
 * JWT protected; a 401 logs out. Failures resolve to null (EmptyState).
 * Results are not per pair, so the pair store only picks the API host.
 */
"use client";

import { useEffect, useState } from "react";
import { usePairStore } from "@/stores/pairStore";
import { useAuthStore } from "@/stores/authStore";
import type { ResearchResult } from "@/types";

const REFRESH_MS = 60_000;

/** Generic table a tool may publish: `{ tables: [{ title, columns, rows }] }`. */
export interface ResearchTable {
  title: string;
  note?: string;
  columns: string[];
  rows: (string | number | null)[][];
}

export interface ResearchPayload {
  title?: string;
  summary?: string[];
  tables?: ResearchTable[];
}

export function useResearch<P = ResearchPayload>(kind: string): { data: ResearchResult<P> | null; loading: boolean } {
  const token = useAuthStore((s) => s.token);
  const api = usePairStore((s) => s.selected.api);
  const [state, setState] = useState<{ data: ResearchResult<P> | null; loading: boolean }>({ data: null, loading: true });
  useEffect(() => {
    let alive = true;
    const load = async () => {
      let data: ResearchResult<P> | null = null;
      if (token) {
        try {
          const r = await fetch(`${api}/api/research/${kind}`, { headers: { Authorization: `Bearer ${token}` } });
          if (r.status === 401) useAuthStore.getState().logout();
          else if (r.ok) data = (await r.json()) as ResearchResult<P>;
        } catch {
          data = null;
        }
      }
      if (alive) setState({ data, loading: false });
    };
    void load();
    const t = window.setInterval(() => void load(), REFRESH_MS);
    return () => {
      alive = false;
      window.clearInterval(t);
    };
  }, [api, kind, token]);
  return state;
}
