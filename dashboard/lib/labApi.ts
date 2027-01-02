/**
 * Lab page (F4-08): reads `GET /api/lab/*` of the bot API (F4-07, read only, JWT).
 * Types: `types/lab.ts`. A 401 logs out; any other refusal or a missing answer is
 * returned as status + text, so the page can tell "no lab API", "API down" and "empty".
 * The base URL is the selected pair's bot API, like every other REST page.
 */
"use client";

import { useEffect, useState } from "react";
import { errorText } from "@/lib/labFormat";
import { useAuthStore } from "@/stores/authStore";
import { usePairStore } from "@/stores/pairStore";
import type { LabBoardRow, LabHypothesis, LabHypothesisDetail, LabPage, LabScan, LabSignalRegistry } from "@/types/lab";
import type { ResearchResult } from "@/types";

const READ_TIMEOUT_MS = 8_000;
export const BOARD_REFRESH_MS = 30_000;
export const DETAIL_REFRESH_MS = 60_000;
/** The board shows the first page only; the API caps a page at 1000. */
export const BOARD_LIMIT = 200;
export const RUNS_LIMIT = 50;

export const boardPath = `/api/lab/leaderboard?limit=${BOARD_LIMIT}`;
export const detailPath = (id: string, version?: number) =>
  `/api/lab/hypotheses/${encodeURIComponent(id)}?limit=${RUNS_LIMIT}${version === undefined ? "" : `&version=${version}`}`;

export const SCAN_LIMIT = 100;
export const scanPath = (id: string, version: number, interval: string, offset: number) =>
  `/api/lab/scans/${encodeURIComponent(id)}?version=${version}&limit=${SCAN_LIMIT}&offset=${offset}${interval ? `&interval=${encodeURIComponent(interval)}` : ""}`;

export interface LabReading<T> {
  /** The last good answer, also while a newer read fails. */
  data: T | null;
  error: string | null;
  /** HTTP status of the last read; 0 = no answer; null = none yet. */
  status: number | null;
  loading: boolean;
  /** Browser time of the last good answer. */
  okMs: number | null;
}

interface Got<T> {
  key: string;
  data: T | null;
  error: string | null;
  status: number;
  okMs: number | null;
}

/** Reads `path` of the bot API again and again; null reads nothing. Another path starts empty. */
export function useLabRead<T>(path: string | null, everyMs: number): LabReading<T> {
  const token = useAuthStore((s) => s.token);
  const api = usePairStore((s) => s.selected.api);
  const [got, setGot] = useState<Got<T> | null>(null);
  const key = `${api}${path ?? ""}`;

  useEffect(() => {
    if (!token || path === null) return;
    let on = true;
    let timer: number | undefined;
    const run = async () => {
      let next: Omit<Got<T>, "key" | "data" | "okMs"> & { data?: T };
      try {
        const r = await fetch(`${api}${path}`, {
          headers: { Authorization: `Bearer ${token}` },
          signal: AbortSignal.timeout(READ_TIMEOUT_MS),
        });
        if (r.ok) next = { data: (await r.json()) as T, error: null, status: 200 };
        else {
          if (r.status === 401) useAuthStore.getState().logout();
          next = { error: errorText(r.status, await r.json().catch(() => null)), status: r.status };
        }
      } catch {
        next = { error: errorText(0, null), status: 0 };
      }
      if (!on) return;
      setGot((old) => {
        const same = old !== null && old.key === key ? old : null;
        return next.data !== undefined
          ? { key, data: next.data, error: null, status: 200, okMs: Date.now() }
          : { key, data: same?.data ?? null, error: next.error, status: next.status, okMs: same?.okMs ?? null };
      });
      timer = window.setTimeout(() => void run(), everyMs);
    };
    void run();
    return () => {
      on = false;
      window.clearTimeout(timer);
    };
  }, [token, api, path, key, everyMs]);

  const mine = got !== null && got.key === key ? got : null;
  return {
    data: mine?.data ?? null,
    error: mine?.error ?? null,
    status: mine?.status ?? null,
    loading: mine === null && path !== null,
    okMs: mine?.okMs ?? null,
  };
}

export const useLabBoard = () => useLabRead<LabPage<LabBoardRow>>(boardPath, BOARD_REFRESH_MS);
export const useLabDetail = (id: string, version?: number) => useLabRead<LabHypothesisDetail>(detailPath(id, version), DETAIL_REFRESH_MS);

export const useLatestScan = () => useLabRead<LabPage<LabHypothesis>>("/api/lab/scans?limit=1", DETAIL_REFRESH_MS);
export const useLabScan = (path: string | null) => useLabRead<LabScan>(path, DETAIL_REFRESH_MS);
/** 404 = nothing published yet. */
export const useSignalRegistry = () => useLabRead<ResearchResult<LabSignalRegistry>>("/api/research/signals", DETAIL_REFRESH_MS);
