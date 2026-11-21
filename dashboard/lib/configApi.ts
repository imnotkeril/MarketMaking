/**
 * Bot config client: `/api/config` (raw config.yaml text, JWT-protected) for the
 * SELECTED pair's bot, cached per backend, plus a tiny parser for the `risk:`
 * limits panels need (no YAML dependency: the section is flat `key: value`).
 * A 401 logs the user out, like every other REST client.
 */
"use client";

import { useEffect, useState } from "react";
import { usePairStore } from "@/stores/pairStore";
import { useAuthStore } from "@/stores/authStore";

export interface RiskLimits {
  maxPosition: number | null;
  dailyLossLimitUsd: number | null;
  maxDrawdownPct: number | null; // fraction, 0.2 = 20%
}

const cache = new Map<string, Promise<string>>();

export function fetchConfigYaml(apiBase: string, token: string): Promise<string> {
  const key = `${apiBase}|${token}`;
  let p = cache.get(key);
  if (!p) {
    p = fetch(`${apiBase}/api/config`, { headers: { Authorization: `Bearer ${token}` } }).then((r) => {
      if (r.status === 401) {
        useAuthStore.getState().logout();
        throw new Error("401");
      }
      if (!r.ok) throw new Error(String(r.status));
      return r.text();
    });
    p.catch(() => cache.delete(key)); // retry on next mount
    cache.set(key, p);
  }
  return p;
}

function num(v: string | undefined): number | null {
  if (v === undefined) return null;
  const n = Number(v.replace(/["']/g, "").trim());
  return Number.isFinite(n) ? n : null;
}

/** Reads the flat `risk:` block of config.yaml. */
export function parseRiskLimits(yaml: string): RiskLimits {
  const out: Record<string, string> = {};
  let inRisk = false;
  for (const line of yaml.split(/\r?\n/)) {
    if (/^\S/.test(line)) inRisk = /^risk:\s*$/.test(line);
    else if (inRisk) {
      const m = line.match(/^\s+([a-z0-9_]+):\s*([^#]+)/i);
      if (m) out[m[1]] = m[2];
    }
  }
  return {
    maxPosition: num(out.max_position_eth ?? out.max_position),
    dailyLossLimitUsd: num(out.daily_loss_limit_usd),
    maxDrawdownPct: num(out.max_drawdown_pct),
  };
}

/** Config text for the selected pair (null until loaded / on error). */
export function useBotConfigYaml(): { yaml: string | null; error: string | null } {
  const api = usePairStore((s) => s.selected.api);
  const ready = usePairStore((s) => s.hydrated);
  const token = useAuthStore((s) => s.token);
  const [state, setState] = useState<{ key: string; yaml: string | null; error: string | null }>({ key: "", yaml: null, error: null });
  const key = `${api}|${token ?? ""}`;

  useEffect(() => {
    if (!ready || !token) return;
    let cancelled = false;
    fetchConfigYaml(api, token)
      .then((yaml) => !cancelled && setState({ key, yaml, error: null }))
      .catch((e: unknown) => !cancelled && setState({ key, yaml: null, error: e instanceof Error ? e.message : String(e) }));
    return () => {
      cancelled = true;
    };
  }, [api, token, ready, key]);

  // never show another backend's config after a switch
  return state.key === key ? { yaml: state.yaml, error: state.error } : { yaml: null, error: null };
}

export function useRiskLimits(): RiskLimits | null {
  const { yaml } = useBotConfigYaml();
  return yaml ? parseRiskLimits(yaml) : null;
}
