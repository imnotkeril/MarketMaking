/**
 * Bot config client: `/api/config` (raw config.yaml text plus a server-derived
 * `derived:` block, JWT-protected) for the SELECTED pair's bot, cached per
 * backend, plus a tiny parser for the capital-relative limits panels need (no
 * YAML dependency: the sections are flat `key: value`). A 401 logs the user out,
 * like every other REST client.
 *
 * Limits are fractions of `risk.capital_usd` (H-B11). The `derived:` block holds
 * the same limits in USD and, while a book is live, in base-asset units.
 */
"use client";

import { useEffect, useState } from "react";
import { usePairStore } from "@/stores/pairStore";
import { useAuthStore } from "@/stores/authStore";

export interface RiskLimits {
  capitalUsd: number | null;
  /** Fractions of capital (0.5 = 50%). */
  maxPositionPct: number | null;
  dailyLossPct: number | null;
  quoteNotionalPct: number | null;
  maxDrawdownPct: number | null; // fraction of peak equity, 0.2 = 20%
  /** USD limits (capital x fraction). */
  maxPositionUsd: number | null;
  dailyLossLimitUsd: number | null;
  quoteNotionalUsd: number | null;
  /** Base-asset units at the bot's live mid; null until a book is live. */
  maxPositionBase: number | null;
  quoteSizeBase: number | null;
  midPrice: number | null;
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

/** Flat `key: value` lines of one top-level section of the YAML text. */
function section(yaml: string, name: string): Record<string, string> {
  const out: Record<string, string> = {};
  let inSection = false;
  for (const line of yaml.split(/\r?\n/)) {
    if (/^\S/.test(line)) inSection = new RegExp(`^${name}:\\s*$`).test(line);
    else if (inSection) {
      const m = line.match(/^\s+([a-z0-9_]+):\s*([^#]+)/i);
      if (m) out[m[1]] = m[2];
    }
  }
  return out;
}

/** Reads the `risk:`, `quoting:` and `derived:` blocks of the config text. */
export function parseRiskLimits(yaml: string): RiskLimits {
  const risk = section(yaml, "risk");
  const quoting = section(yaml, "quoting");
  const derived = section(yaml, "derived");
  const capital = num(derived.capital_usd ?? risk.capital_usd);
  const maxPositionPct = num(risk.max_position_pct);
  const dailyLossPct = num(risk.daily_loss_pct);
  const quoteNotionalPct = num(quoting.quote_notional_pct);
  const usd = (derivedValue: string | undefined, pct: number | null) =>
    num(derivedValue) ?? (capital !== null && pct !== null ? capital * pct : null);
  return {
    capitalUsd: capital,
    maxPositionPct,
    dailyLossPct,
    quoteNotionalPct,
    maxDrawdownPct: num(risk.max_drawdown_pct),
    maxPositionUsd: usd(derived.max_position_usd, maxPositionPct),
    dailyLossLimitUsd: usd(derived.daily_loss_limit_usd, dailyLossPct),
    quoteNotionalUsd: usd(derived.quote_notional_usd, quoteNotionalPct),
    maxPositionBase: num(derived.max_position_base),
    quoteSizeBase: num(derived.quote_size_base),
    midPrice: num(derived.mid_price),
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
