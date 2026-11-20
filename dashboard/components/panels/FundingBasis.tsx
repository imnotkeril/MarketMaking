/**
 * Funding + Basis (perps context). Funding rate tells you the carry cost/credit
 * of holding a perp; basis (mark − index) shows whether the perp trades rich or
 * cheap vs spot — a persistent positive basis + positive funding = crowded
 * longs (mean-reversion / squeeze risk). Data: Binance Futures premiumIndex.
 */
"use client";

import { useEffect, useRef, useState } from "react";
import { LineSeries, createChart, type IChartApi, type ISeriesApi, type UTCTimestamp } from "lightweight-charts";
import { CHART_OPTIONS, COLORS } from "@/components/charts/chartTheme";
import { usePairStore } from "@/stores/pairStore";
import { fetchPremiumIndex } from "@/lib/binanceFutures";
import { cn, fmtNum } from "@/lib/utils";

export function FundingBasis() {
  const symbol = usePairStore((s) => s.selected.symbol).replace("/", "");
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const seriesRef = useRef<ISeriesApi<"Line"> | null>(null);
  const [funding, setFunding] = useState<number | null>(null);
  const [basisBps, setBasisBps] = useState<number | null>(null);
  const [countdown, setCountdown] = useState("");
  const [err, setErr] = useState<string | null>(null);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const chart = createChart(container, { ...CHART_OPTIONS, width: container.clientWidth, height: container.clientHeight });
    const series = chart.addSeries(LineSeries, { color: COLORS.info, lineWidth: 2, priceLineVisible: false, lastValueVisible: true, title: "Basis bps" });
    chartRef.current = chart;
    seriesRef.current = series;
    const ro = new ResizeObserver(() => chart.applyOptions({ width: container.clientWidth, height: container.clientHeight }));
    ro.observe(container);
    return () => {
      ro.disconnect();
      chart.remove();
      chartRef.current = null;
      seriesRef.current = null;
    };
  }, []);

  useEffect(() => {
    let cancelled = false;
    const poll = async () => {
      try {
        const p = await fetchPremiumIndex(symbol);
        if (cancelled) return;
        setErr(null);
        setFunding(p.lastFundingRate);
        const bps = p.indexPrice > 0 ? ((p.markPrice - p.indexPrice) / p.indexPrice) * 1e4 : 0;
        setBasisBps(bps);
        const sec = Math.floor(Date.now() / 1000) as UTCTimestamp;
        seriesRef.current?.update({ time: sec, value: bps });
        const ms = p.nextFundingTime - Date.now();
        const m = Math.max(0, Math.floor(ms / 60000));
        const s = Math.max(0, Math.floor((ms % 60000) / 1000));
        setCountdown(`${m}m ${s.toString().padStart(2, "0")}s`);
      } catch (e) {
        if (!cancelled) setErr(String(e));
      }
    };
    poll();
    const id = setInterval(poll, 3000);
    return () => {
      cancelled = true;
      clearInterval(id);
    };
  }, [symbol]);

  const fundingPct = funding !== null ? funding * 100 : null;

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Funding + Basis</h3>
        <div className="flex items-center gap-3 font-data text-xs">
          <span>
            <span className="text-text-muted">funding </span>
            <span className={cn(fundingPct !== null && fundingPct >= 0 ? "text-buy" : "text-sell", "font-semibold")}>
              {fundingPct !== null ? `${fundingPct >= 0 ? "+" : ""}${fmtNum(fundingPct, 4)}%` : "—"}
            </span>
          </span>
          <span className="text-text-muted">next {countdown || "—"}</span>
        </div>
      </div>
      <div className="panel-body p-0 relative">
        <div ref={containerRef} className="absolute inset-0" />
        {err && <div className="absolute inset-0 flex items-center justify-center text-text-muted font-ui text-xs">Futures API unavailable ({err})</div>}
      </div>
      <div className="panel-footer">
        Basis (mark − index): <span className={cn(basisBps !== null && basisBps >= 0 ? "text-buy" : "text-sell")}>{basisBps !== null ? `${fmtNum(basisBps, 1)} bps` : "—"}</span> · funding per 8h
      </div>
    </div>
  );
}
