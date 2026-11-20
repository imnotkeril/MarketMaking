/**
 * Panel 1.13 — Per-Exchange Stats (§9 Page 1).
 * Columns: EXCHANGE | LATENCY | FILL RATE | CANCEL RATE | FEES TODAY | STATUS
 * Footer: WEIGHTED AVG LATENCY | TOTAL FEES TODAY.
 */
import { useQuoteStore } from "@/stores/quoteStore";
import { cn, fmtNum, fmtUsd } from "@/lib/utils";
import type { ComponentStatus } from "@/types";

const STATUS_ICON: Record<ComponentStatus, { icon: string; color: string }> = {
  OK: { icon: "✓", color: "text-buy" },
  DEGRADED: { icon: "!", color: "text-warn" },
  DOWN: { icon: "✕", color: "text-sell" },
};

export function PerExchangeStats() {
  const stats = useQuoteStore((s) => s.perExchange);

  const totalFees = stats.reduce((s, r) => s + r.fees_today, 0);
  const totalLatencyWeight = stats.reduce((s, r) => s + r.latency_ms, 0);
  const weightedAvgLatency = stats.length > 0 ? totalLatencyWeight / stats.length : 0;

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Per-Exchange Stats</h3>
      </div>
      <div className="panel-body p-0 overflow-auto">
        <table className="w-full font-data text-xs border-collapse">
          <thead className="sticky top-0 bg-bg-tertiary z-10">
            <tr className="text-text-muted uppercase tracking-wide">
              <th className="text-left font-normal px-1.5 py-1">Exchange</th>
              <th className="text-right font-normal px-1.5 py-1">Latency</th>
              <th className="text-right font-normal px-1.5 py-1">Fill Rate</th>
              <th className="text-right font-normal px-1.5 py-1">Cancel Rate</th>
              <th className="text-right font-normal px-1.5 py-1">Fees Today</th>
              <th className="text-center font-normal px-1.5 py-1">Status</th>
            </tr>
          </thead>
          <tbody>
            {stats.map((r) => {
              const st = STATUS_ICON[r.status];
              return (
                <tr key={r.venue} className="border-b border-bg-border/40">
                  <td className="px-1.5 py-1 text-text-primary">{r.venue}</td>
                  <td className="px-1.5 py-1 text-right text-text-secondary">{fmtNum(r.latency_ms, 0)}ms</td>
                  <td className="px-1.5 py-1 text-right text-text-secondary">{fmtNum(r.fill_rate_pct, 0)}%</td>
                  <td className="px-1.5 py-1 text-right text-text-secondary">{fmtNum(r.cancel_rate_pct, 1)}%</td>
                  <td className="px-1.5 py-1 text-right text-text-primary">{fmtUsd(r.fees_today).replace("+", "")}</td>
                  <td className={cn("px-1.5 py-1 text-center font-semibold", st.color)}>{st.icon}</td>
                </tr>
              );
            })}
            {stats.length === 0 && (
              <tr>
                <td colSpan={6} className="px-1.5 py-4 text-center text-text-muted font-ui text-sm">
                  Waiting for stats...
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
      <div className="panel-footer flex items-center justify-between">
        <span>
          Weighted Avg Latency: <span className="text-text-primary">{fmtNum(weightedAvgLatency, 0)}ms</span>
        </span>
        <span>
          Total Fees Today: <span className="text-text-primary">{fmtUsd(totalFees).replace("+", "")}</span>
        </span>
      </div>
    </div>
  );
}
