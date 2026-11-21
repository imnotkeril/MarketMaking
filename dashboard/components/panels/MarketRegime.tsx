/**
 * Panel 1.10 — Market Regime (ref-2 block).
 * Left: current regime + confidence and the 3-way probability bars. Right:
 * active quoting params. Bottom: a tinted description card for the regime.
 * All values come from the regime stream (panel is gated until the first one).
 */
"use client";

import { useRegimeStore } from "@/stores/regimeStore";
import { SegBar } from "@/components/ui/Tile";
import { cn } from "@/lib/utils";
import type { Regime } from "@/types";

const TEXT: Record<Regime, string> = {
  Trending: "text-regime-trending",
  Ranging: "text-regime-ranging",
  Chaotic: "text-regime-chaotic",
};
const BG: Record<Regime, string> = {
  Trending: "bg-regime-trending",
  Ranging: "bg-regime-ranging",
  Chaotic: "bg-regime-chaotic",
};
const CARD: Record<Regime, string> = {
  Trending: "bg-regime-trending/15 border-regime-trending/40",
  Ranging: "bg-regime-ranging/15 border-regime-ranging/40",
  Chaotic: "bg-regime-chaotic/15 border-regime-chaotic/40",
};
const DESCRIPTION: Record<Regime, string> = {
  Ranging: "Normal market conditions. Balanced inventory, standard spread.",
  Trending: "Directional flow. Wider spread, smaller size to limit adverse selection.",
  Chaotic: "Unstable flow / high vol. Defensive: max spread, minimum size.",
};

export function MarketRegime() {
  const r = useRegimeStore((s) => s.current);
  if (!r) return null; // gated upstream

  const rows: { label: Regime; pct: number }[] = [
    { label: "Trending", pct: r.trending_prob * 100 },
    { label: "Ranging", pct: r.ranging_prob * 100 },
    { label: "Chaotic", pct: r.chaotic_prob * 100 },
  ];

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Market Regime</h3>
      </div>
      <div className="panel-body flex flex-col gap-2.5 font-data text-xs">
        <div className="grid grid-cols-[1fr_auto] gap-3">
          <div className="flex flex-col gap-1.5 min-w-0">
            <div className="flex items-baseline justify-between gap-2">
              <span className="text-text-muted">Current:</span>
              <span className={cn("text-base font-semibold uppercase tracking-wide", TEXT[r.regime])}>{r.regime}</span>
              <span className="text-text-secondary">{Math.round(r.confidence * 100)}%</span>
            </div>
            {rows.map((row) => (
              <div key={row.label} className="grid grid-cols-[64px_1fr_34px] items-center gap-2">
                <span className="text-text-secondary">{row.label}</span>
                <SegBar pct={row.pct} blocks={10} color={BG[row.label]} />
                <span className="text-right text-text-primary">{row.pct.toFixed(0)}%</span>
              </div>
            ))}
          </div>
          <div className="flex flex-col gap-1 border-l border-bg-border pl-3 whitespace-nowrap">
            <span className="text-[10px] uppercase tracking-wider text-text-muted mb-0.5">Active Params</span>
            <Param label="Spread Mult" value={`${r.spread_mult.toFixed(1)}x`} />
            <Param label="Size Mult" value={`${r.size_mult.toFixed(1)}x`} />
            <Param label="Interval" value={`${r.interval_ms}ms`} />
            <Param
              label="Quote Mode"
              value={r.quote_mode}
              cls={r.quote_mode === "NORMAL" ? "text-text-primary" : "text-warn"}
            />
          </div>
        </div>
        <div className={cn("mt-auto rounded-sm border px-2.5 py-2 text-text-primary", CARD[r.regime])}>
          <span className={cn("font-semibold uppercase", TEXT[r.regime])}>{r.regime}:</span> {DESCRIPTION[r.regime]}
        </div>
      </div>
    </div>
  );
}

function Param({ label, value, cls }: { label: string; value: string; cls?: string }) {
  return (
    <div className="flex items-center justify-between gap-3">
      <span className="text-text-secondary">{label}:</span>
      <span className={cn("text-text-primary", cls)}>{value}</span>
    </div>
  );
}
