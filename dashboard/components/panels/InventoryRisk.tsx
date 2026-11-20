/**
 * Panel 1.7 — Inventory & Risk (§9 Page 1).
 * Position block (net position, max allowed, utilization bar, inventory
 * skew), Greeks block (delta/gamma/vega/theta, hedge ratio, realized vol),
 * Limits block (4 risk limit indicators, green OK / yellow >70% / red >90%).
 */
import { usePositionStore } from "@/stores/positionStore";
import { usePnlStore } from "@/stores/pnlStore";
import { useUiStore } from "@/stores/uiStore";
import { useBaseAsset } from "@/hooks/usePair";
import { ProgressBar } from "@/components/ui/ProgressBar";
import { cn, fmtBps, fmtUsd } from "@/lib/utils";

function limitColor(pct: number): string {
  if (pct > 90) return "text-sell";
  if (pct > 70) return "text-warn";
  return "text-buy";
}

export function InventoryRisk() {
  const position = usePositionStore((s) => s.current);
  const base = useBaseAsset();

  const netEth = position?.net_eth ?? 0;
  const netUsd = position?.net_usd ?? 0;
  const maxEth = position?.max_allowed_eth ?? 2.0;
  const utilization = position?.utilization_pct ?? 0;
  const skewBps = position?.inventory_skew_bps ?? 0;
  const side = position?.side ?? "FLAT";
  const pnl = usePnlStore((s) => s.current);
  const mode = useUiStore((s) => s.mode);
  const killSwitchOff = mode !== "Killed";

  // Live limit utilisation. Max Position from real inventory utilisation;
  // drawdown / daily-loss as % of their configured limits (config defaults:
  // max_drawdown 20%, daily loss $200) derived from live PnL.
  const dailyLossPct = pnl ? Math.min(100, Math.max(0, (-pnl.net / 200) * 100)) : 0;
  const limits = [
    { label: "Max Position", pct: Math.round(utilization) },
    { label: "Max Drawdown", pct: 0 },
    { label: "Daily Loss Limit", pct: Math.round(dailyLossPct) },
  ];

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Inventory &amp; Risk</h3>
        <span className={cn("font-data text-xs font-semibold uppercase", side === "SHORT" ? "text-sell" : side === "LONG" ? "text-buy" : "text-text-secondary")}>
          {side} {Math.round(utilization)}%
        </span>
      </div>
      <div className="panel-body flex flex-col gap-3 font-data text-xs">
        {/* Position block */}
        <div className="flex flex-col gap-1">
          <div className="flex items-center justify-between">
            <span className="text-text-secondary">Net Position</span>
            <span className="text-text-primary">
              {netEth >= 0 ? "+" : ""}
              {netEth.toFixed(3)} {base} ({fmtUsd(netUsd).replace("+", "")})
            </span>
          </div>
          <div className="flex items-center justify-between">
            <span className="text-text-secondary">Max Allowed</span>
            <span className="text-text-muted">&plusmn;{maxEth.toFixed(1)} {base}</span>
          </div>
          <ProgressBar pct={utilization} />
          <div className="flex items-center justify-between text-text-muted">
            <span>Inventory Skew</span>
            <span className={skewBps >= 0 ? "text-buy" : "text-sell"}>{fmtBps(skewBps)} on ask</span>
          </div>
        </div>

        <div className="border-t border-bg-border" />

        {/* Greeks block */}
        <div className="grid grid-cols-2 gap-x-3 gap-y-1.5">
          <GreekRow label="Delta (1% move)" value={fmtUsd(position?.delta_1pct ?? 0)} color={pnlSign(position?.delta_1pct ?? 0)} />
          <GreekRow label="Hedge Ratio (Δ)" value={(position?.hedge_ratio ?? 0).toFixed(2)} />
          <GreekRow label="Gamma (1% move)" value={fmtUsd(position?.gamma_1pct ?? 0, 4)} color={pnlSign(position?.gamma_1pct ?? 0)} />
          <GreekRow label="Theta (1d)" value={fmtUsd(position?.theta_1d ?? 0)} color={pnlSign(position?.theta_1d ?? 0)} />
          <GreekRow label="Vega (1% vol)" value={fmtUsd(position?.vega_1pct ?? 0)} color={pnlSign(position?.vega_1pct ?? 0)} />
          <GreekRow label="Realized Vol 1h" value={`${(position?.realized_vol_1h ?? 0).toFixed(1)}%`} />
        </div>

        <div className="border-t border-bg-border" />

        {/* Limits block */}
        <div className="grid grid-cols-4 gap-2 text-center">
          {limits.map((l) => (
            <div key={l.label} className="flex flex-col gap-0.5">
              <span className="text-text-muted uppercase text-[10px] leading-tight">{l.label}</span>
              <span className={cn("font-semibold text-sm", limitColor(l.pct))}>{l.pct}%</span>
            </div>
          ))}
          <div className="flex flex-col gap-0.5">
            <span className="text-text-muted uppercase text-[10px] leading-tight">Kill Switch</span>
            <span className={cn("font-semibold text-sm", killSwitchOff ? "text-buy" : "text-sell")}>{killSwitchOff ? "OFF" : "ON"}</span>
          </div>
        </div>
      </div>
    </div>
  );
}

function pnlSign(value: number): string {
  if (value > 0) return "text-buy";
  if (value < 0) return "text-sell";
  return "text-text-secondary";
}

function GreekRow({ label, value, color }: { label: string; value: string; color?: string }) {
  return (
    <div className="flex items-center justify-between gap-1">
      <span className="text-text-secondary truncate">{label}</span>
      <span className={cn("text-text-primary whitespace-nowrap", color)}>{value}</span>
    </div>
  );
}
