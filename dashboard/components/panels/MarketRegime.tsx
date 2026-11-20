/**
 * Panel 1.10 — Market Regime (§9 Page 1).
 * Current regime + confidence, 3-way probability bars (Trending/Ranging/
 * Chaotic), active params (spread mult / size mult / interval / quote mode),
 * and a description footer per regime.
 */
import { useRegimeStore } from "@/stores/regimeStore";
import { cn } from "@/lib/utils";
import type { Regime } from "@/types";

const REGIME_LABEL_CLASS: Record<Regime, string> = {
  Trending: "text-regime-trending",
  Ranging: "text-regime-ranging",
  Chaotic: "text-regime-chaotic",
};

const REGIME_BAR_CLASS: Record<Regime, string> = {
  Trending: "bg-regime-trending",
  Ranging: "bg-regime-ranging",
  Chaotic: "bg-regime-chaotic",
};

const REGIME_DESCRIPTION: Record<Regime, string> = {
  Ranging: "RANGING: normal market conditions. Balanced inventory, standard spread.",
  Trending: "TRENDING: directional flow detected. Wider spread, reduced size to limit adverse selection.",
  Chaotic: "CHAOTIC: high volatility / unstable order flow. Defensive mode — max spread, minimum size.",
};

function ProbBar({ label, pct, colorClass }: { label: string; pct: number; colorClass: string }) {
  const blocks = 10;
  const filled = Math.round((pct / 100) * blocks);
  return (
    <div className="flex items-center gap-2 font-data text-xs">
      <span className="w-16 text-text-secondary uppercase">{label}</span>
      <span className="flex-1 flex gap-px" aria-hidden="true">
        {Array.from({ length: blocks }).map((_, i) => (
          <span key={i} className={cn("h-2.5 flex-1 rounded-[1px]", i < filled ? colorClass : "bg-bg-tertiary")} />
        ))}
      </span>
      <span className="w-10 text-right text-text-primary">{pct.toFixed(0)}%</span>
    </div>
  );
}

export function MarketRegime() {
  const regime = useRegimeStore((s) => s.current);

  const current = regime?.regime ?? "Ranging";
  const confidence = regime?.confidence ?? 0.64;
  const trendingPct = (regime?.trending_prob ?? 0.08) * 100;
  const rangingPct = (regime?.ranging_prob ?? 0.64) * 100;
  const chaoticPct = (regime?.chaotic_prob ?? 0.28) * 100;
  const spreadMult = regime?.spread_mult ?? 1.0;
  const sizeMult = regime?.size_mult ?? 1.0;
  const intervalMs = regime?.interval_ms ?? 500;
  const quoteMode = regime?.quote_mode ?? "NORMAL";

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Market Regime</h3>
      </div>
      <div className="panel-body flex flex-col gap-3 font-data text-xs">
        <div className="flex items-baseline gap-2">
          <span className="text-text-muted uppercase">Current:</span>
          <span className={cn("text-lg font-semibold uppercase", REGIME_LABEL_CLASS[current])}>{current}</span>
          <span className="text-text-secondary">{Math.round(confidence * 100)}%</span>
        </div>

        <div className="flex flex-col gap-1.5">
          <ProbBar label="Trending" pct={trendingPct} colorClass={REGIME_BAR_CLASS.Trending} />
          <ProbBar label="Ranging" pct={rangingPct} colorClass={REGIME_BAR_CLASS.Ranging} />
          <ProbBar label="Chaotic" pct={chaoticPct} colorClass={REGIME_BAR_CLASS.Chaotic} />
        </div>

        <div className="border-t border-bg-border pt-2">
          <div className="text-text-muted uppercase text-[10px] mb-1">Active Params</div>
          <div className="grid grid-cols-2 gap-y-1 gap-x-2">
            <span className="text-text-secondary">Spread Mult: <span className="text-text-primary">{spreadMult.toFixed(1)}x</span></span>
            <span className="text-text-secondary">Size Mult: <span className="text-text-primary">{sizeMult.toFixed(1)}x</span></span>
            <span className="text-text-secondary">Interval: <span className="text-text-primary">{intervalMs}ms</span></span>
            <span className="text-text-secondary">
              Mode: <span className={cn(quoteMode === "DEFENSIVE" ? "text-warn" : "text-buy")}>{quoteMode}</span>
            </span>
          </div>
        </div>
      </div>
      <div className="panel-footer font-ui">{REGIME_DESCRIPTION[current]}</div>
    </div>
  );
}
