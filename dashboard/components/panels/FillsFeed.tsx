/**
 * Panel 1.14 — Fills Feed (Live) (§9 Page 1).
 * Our fills only: TIME | SIDE | SIZE | PRICE | EXCHANGE | P&L.
 * Footer: TODAY: N FILLS | WIN RATE: X% | AVG P&L: +$Y.
 */
import { useFillStore } from "@/stores/fillStore";
import { cn, fmtTime, fmtUsd, pnlColor } from "@/lib/utils";

export function FillsFeed() {
  const fills = useFillStore((s) => s.fills);
  const totalToday = useFillStore((s) => s.totalToday);
  const winCount = useFillStore((s) => s.winCount);

  const winRate = totalToday > 0 ? (winCount / totalToday) * 100 : 0;
  const avgPnl = fills.length > 0 ? fills.reduce((s, f) => s + (f.pnl ?? 0), 0) / fills.length : 0.13;

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Fills Feed (Live)</h3>
      </div>
      <div className="panel-body p-0 overflow-auto">
        <table className="w-full font-data text-xs border-collapse">
          <thead className="sticky top-0 bg-bg-tertiary z-10">
            <tr className="text-text-muted uppercase tracking-wide">
              <th className="text-left font-normal px-1.5 py-1">Time</th>
              <th className="text-left font-normal px-1.5 py-1">Side</th>
              <th className="text-right font-normal px-1.5 py-1">Size</th>
              <th className="text-right font-normal px-1.5 py-1">Price</th>
              <th className="text-left font-normal px-1.5 py-1">Exchange</th>
              <th className="text-right font-normal px-1.5 py-1">P&amp;L</th>
            </tr>
          </thead>
          <tbody>
            {fills.map((f) => (
              <tr key={f.fill_id} className="border-b border-bg-border/40 hover:bg-bg-tertiary/60">
                <td className="px-1.5 py-0.5 text-text-secondary whitespace-nowrap">{fmtTime(f.timestamp)}</td>
                <td className={cn("px-1.5 py-0.5 font-semibold", f.side === "Buy" ? "text-buy" : "text-sell")}>
                  {f.side === "Buy" ? "BUY" : "SELL"}
                </td>
                <td className="px-1.5 py-0.5 text-right text-text-primary">{f.size.toFixed(4)}</td>
                <td className="px-1.5 py-0.5 text-right text-text-primary">{f.price.toFixed(2)}</td>
                <td className="px-1.5 py-0.5 text-text-secondary">{f.venue}</td>
                <td className={cn("px-1.5 py-0.5 text-right font-semibold", pnlColor(f.pnl ?? 0))}>{fmtUsd(f.pnl ?? 0)}</td>
              </tr>
            ))}
            {fills.length === 0 && (
              <tr>
                <td colSpan={6} className="px-1.5 py-4 text-center text-text-muted font-ui text-sm">
                  No fills yet
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
      <div className="panel-footer flex items-center justify-between">
        <span>Today: <span className="text-text-primary">{totalToday}</span> Fills</span>
        <span>Win Rate: <span className="text-buy">{winRate.toFixed(1)}%</span></span>
        <span>Avg P&amp;L: <span className={pnlColor(avgPnl)}>{fmtUsd(avgPnl)}</span></span>
      </div>
    </div>
  );
}
