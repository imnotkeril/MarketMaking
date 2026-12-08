/**
 * Panel 1.7 — Inventory & Risk (ref-2 block).
 * Position (net, max allowed, segmented utilisation bar, inventory skew),
 * exposure in USD vs the limit, greeks, and four limit tiles. Limits are
 * capital-relative (H-B11): they come from the bot's config (`/api/config`,
 * fractions of capital plus the server-derived USD / base-unit values), never
 * from hardcoded numbers, and are shown in both USD and base units. The
 * drawdown tile shows the live drawdown (fraction of peak equity, from the
 * position message) against the configured limit.
 */
"use client";

import { usePositionStore } from "@/stores/positionStore";
import { usePnlStore } from "@/stores/pnlStore";
import { useMarketStore } from "@/stores/marketStore";
import { useHalt } from "@/stores/uiStore";
import { useBaseAsset } from "@/hooks/usePair";
import { useThrottledStore } from "@/hooks/useThrottled";
import { useRiskLimits } from "@/lib/configApi";
import { SegBar, Tile, usageColor } from "@/components/ui/Tile";
import { cn, fmtBps, fmtUsd, pnlColor } from "@/lib/utils";

const usd0 = (v: number) => `$${Math.abs(v).toLocaleString("en-US", { maximumFractionDigits: 0 })}`;

/** Base-asset quantity with enough decimals for both BTC (0.00833) and ETH (0.167). */
const fmtBase = (v: number) => {
  const a = Math.abs(v);
  return v.toFixed(a >= 1 ? 3 : a >= 0.01 ? 4 : 5);
};

const fmtDrawdown = (frac: number) => `${(frac * 100).toFixed(frac > 0 && frac < 0.1 ? 2 : 1)}%`;

export function InventoryRisk() {
  const position = usePositionStore((s) => s.current);
  const pnl = usePnlStore((s) => s.current);
  const { halted: killed, reason: haltReason, at: haltAt } = useHalt();
  const base = useBaseAsset();
  const limits = useRiskLimits();
  const mid = useThrottledStore(() => useMarketStore.getState().lastTick?.mid ?? 0, 1000);

  if (!position) return null; // gated upstream

  const net = position.net_eth;
  // base-unit limit: live from the bot (recomputed from its mid each second), else the config's derived value
  const maxPos = position.max_allowed_eth > 0 ? position.max_allowed_eth : (limits?.maxPositionBase ?? 0);
  const util = position.utilization_pct;
  const side = position.side;
  const ddFrac = position.drawdown_pct ?? 0;
  const ddUsage = limits?.maxDrawdownPct ? (ddFrac / limits.maxDrawdownPct) * 100 : null;
  const ddColor = ddUsage === null ? "text-text-secondary" : usageColor(ddUsage).text;
  const exposure = Math.abs(net) * mid;
  // USD limit = capital x max_position_pct (config); fall back to base limit x mid
  const exposureLimit = limits?.maxPositionUsd ?? maxPos * mid;
  const exposurePct = exposureLimit > 0 ? (exposure / exposureLimit) * 100 : 0;
  const lossLimit = limits?.dailyLossLimitUsd ?? null;
  const pctLabel = (frac: number | null | undefined) => (frac == null ? "" : `${+(frac * 100).toFixed(2)}%`);
  const capitalLabel = limits?.capitalUsd != null ? ` of ${usd0(limits.capitalUsd)}` : "";
  // The risk manager's daily window (day-start equity), not the run P&L `net` (F1-00).
  const dailyPnl = pnl?.daily_pnl ?? null;
  const dailyLossPct = lossLimit && dailyPnl !== null ? Math.max(0, (-dailyPnl / lossLimit) * 100) : null;
  const sideColor = side === "SHORT" ? "text-sell" : side === "LONG" ? "text-buy" : "text-text-secondary";
  const utilC = usageColor(util);

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Inventory &amp; Risk</h3>
      </div>
      <div className="panel-body flex flex-col gap-2.5 font-data text-xs">
        {/* position */}
        <div className="grid grid-cols-[auto_1fr_auto] items-center gap-x-3 gap-y-1.5">
          <span className="text-text-secondary">Net Position</span>
          <span className="text-text-primary whitespace-nowrap">
            {net >= 0 ? "+" : ""}
            {fmtBase(net)} {base} {mid > 0 && <span className="text-text-muted">({usd0(exposure)})</span>}
          </span>
          <span className={cn("font-semibold uppercase text-right", sideColor)}>
            {side} {Math.round(util)}%
          </span>
          <span className="text-text-secondary">Max Allowed</span>
          <SegBar pct={util} color={utilC.bg} />
          <span
            className="text-text-muted text-right whitespace-nowrap"
            title={`max position = ${pctLabel(limits?.maxPositionPct)}${capitalLabel}, converted to ${base} at the live mid`}
          >
            ±{fmtBase(maxPos)} {base}
            {exposureLimit > 0 && ` (${usd0(exposureLimit)})`}
          </span>
          <span className="text-warn">Inventory Skew</span>
          <span className="text-warn col-span-2">{fmtBps(position.inventory_skew_bps)} on ask</span>
        </div>

        <div className="border-t border-bg-border" />

        {/* exposure */}
        <div className="flex flex-col gap-1">
          <div className="flex items-center justify-between">
            <span className="text-text-secondary">Exposure (USD)</span>
            <span className="text-text-primary">
              {usd0(exposure)} <span className="text-text-muted">/ {exposureLimit > 0 ? `${usd0(exposureLimit)} limit` : "—"}</span>
            </span>
          </div>
          <div className="flex items-center gap-2">
            <SegBar pct={exposurePct} blocks={20} color={usageColor(exposurePct).bg} className="flex-1" />
            <span className={cn("w-9 text-right", usageColor(exposurePct).text)}>{Math.round(exposurePct)}%</span>
          </div>
        </div>

        <div className="border-t border-bg-border" />

        {/* greeks */}
        <div className="grid grid-cols-2 gap-x-4 gap-y-1">
          <Greek label="Delta (1% move)" value={fmtUsd(position.delta_1pct)} cls={pnlColor(position.delta_1pct)} />
          <Greek label="Hedge Ratio (Δ)" value={position.hedge_ratio.toFixed(2)} />
          <Greek label="Gamma (1% move)" value={fmtUsd(position.gamma_1pct, 4)} cls={pnlColor(position.gamma_1pct)} />
          <Greek label="Theta (1d)" value={fmtUsd(position.theta_1d)} cls={pnlColor(position.theta_1d)} />
          <Greek label="Vega (1% vol)" value={fmtUsd(position.vega_1pct)} cls={pnlColor(position.vega_1pct)} />
          <Greek label="Realized Vol (1h)" value={`${position.realized_vol_1h.toFixed(1)}%`} />
        </div>

        {/* limits */}
        <div className="grid grid-cols-4 gap-1.5 mt-auto">
          <Tile label="Max Position">
            <span
              className={cn("text-sm font-semibold", utilC.text)}
              title={`${fmtBase(Math.abs(net))} / ${fmtBase(maxPos)} ${base}${exposureLimit > 0 ? ` (${usd0(exposure)} / ${usd0(exposureLimit)})` : ""}`}
            >
              {Math.round(util)}%
            </span>
          </Tile>
          <Tile label="Max Drawdown">
            <span className={cn("text-sm font-semibold", ddColor)} title="current drawdown from peak equity / configured limit">
              {fmtDrawdown(position.drawdown_pct)}
              {limits?.maxDrawdownPct != null ? ` / ${Math.round(limits.maxDrawdownPct * 100)}%` : ""}
            </span>
          </Tile>
          <Tile label="Daily Loss Limit">
            <span
              className={cn("text-sm font-semibold", dailyLossPct === null ? "text-text-secondary" : usageColor(dailyLossPct).text)}
              title={
                lossLimit !== null
                  ? `daily window P&L ${dailyPnl === null ? "n/a (bot predates daily_pnl)" : fmtUsd(dailyPnl, 0)} vs limit ${usd0(lossLimit)} = ${pctLabel(limits?.dailyLossPct)}${capitalLabel}`
                  : undefined
              }
            >
              {dailyLossPct === null ? "—" : `${Math.round(dailyLossPct)}%`}
              {lossLimit !== null && <span className="text-text-muted text-[10px] font-normal"> / {usd0(lossLimit)}</span>}
            </span>
          </Tile>
          <Tile label="Kill Switch">
            <span className={cn("text-sm font-semibold", killed ? "text-sell" : "text-buy")}>{killed ? "ON" : "OFF"}</span>
          </Tile>
        </div>
        {killed && (
          <div className="text-sell border border-sell/40 bg-sell/10 rounded-sm px-2 py-1" role="alert">
            <span className="font-semibold uppercase">Trading halted</span>
            {haltReason ? `: ${haltReason}` : ""}
            {haltAt ? ` (${haltAt.slice(11, 19)} UTC)` : ""}
          </div>
        )}
      </div>
    </div>
  );
}

function Greek({ label, value, cls }: { label: string; value: string; cls?: string }) {
  return (
    <div className="flex items-center justify-between gap-1 min-w-0">
      <span className="text-text-secondary truncate">{label}</span>
      <span className={cn("text-text-primary whitespace-nowrap", cls)}>{value}</span>
    </div>
  );
}
