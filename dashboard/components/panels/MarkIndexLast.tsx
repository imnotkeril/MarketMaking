/**
 * Mark / Index / Last delta (perps). Two fair-value gaps in bps:
 *   - mark − index: the funding-driven gap; persistent + extreme → mean-reverts.
 *   - last − mark: momentary trade pressure vs fair mark; spikes show aggressive
 *     takers running ahead of fair value (likely to revert).
 * Data: Binance Futures premiumIndex (mark/index) + ticker (last).
 */
"use client";

import { useEffect, useRef, useState } from "react";
import { LineSeries, createChart, type IChartApi, type ISeriesApi, type UTCTimestamp } from "lightweight-charts";
import { CHART_OPTIONS, COLORS } from "@/components/charts/chartTheme";
import { usePairStore } from "@/stores/pairStore";
import { fetchPremiumIndex, fetchFuturesLast } from "@/lib/binanceFutures";
import { cn, fmtNum } from "@/lib/utils";

export function MarkIndexLast() {
  const symbol = usePairStore((s) => s.selected.symbol).replace("/", "");
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const miRef = useRef<ISeriesApi<"Line"> | null>(null);
  const lmRef = useRef<ISeriesApi<"Line"> | null>(null);
  const [mi, setMi] = useState<number | null>(null);
  const [lm, setLm] = useState<number | null>(null);
  const [err, setErr] = useState<string | null>(null);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const chart = createChart(container, { ...CHART_OPTIONS, width: container.clientWidth, height: container.clientHeight });
    miRef.current = chart.addSeries(LineSeries, { color: COLORS.info, lineWidth: 2, priceLineVisible: false, lastValueVisible: true, title: "mark−idx" });
    lmRef.current = chart.addSeries(LineSeries, { color: COLORS.warn, lineWidth: 1, priceLineVisible: false, lastValueVisible: true, title: "last−mark" });
    chartRef.current = chart;
    const ro = new ResizeObserver(() => chart.applyOptions({ width: container.clientWidth, height: container.clientHeight }));
    ro.observe(container);
    return () => {
      ro.disconnect();
      chart.remove();
    };
  }, []);

  useEffect(() => {
    let cancelled = false;
    const poll = async () => {
      try {
        const [p, last] = await Promise.all([fetchPremiumIndex(symbol), fetchFuturesLast(symbol)]);
        if (cancelled) return;
        setErr(null);
        const miBps = p.indexPrice > 0 ? ((p.markPrice - p.indexPrice) / p.indexPrice) * 1e4 : 0;
        const lmBps = p.markPrice > 0 ? ((last - p.markPrice) / p.markPrice) * 1e4 : 0;
        const sec = Math.floor(Date.now() / 1000) as UTCTimestamp;
        miRef.current?.update({ time: sec, value: miBps });
        lmRef.current?.update({ time: sec, value: lmBps });
        setMi(miBps);
        setLm(lmBps);
      } catch (e) {
        if (!cancelled) setErr(String(e));
      }
    };
    poll();
    const id = setInterval(poll, 2000);
    return () => {
      cancelled = true;
      clearInterval(id);
    };
  }, [symbol]);

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Mark / Index / Last</h3>
        <div className="flex items-center gap-3 font-data text-xs">
          <span><span className="text-text-muted">m−i </span><span className={cn(mi !== null && mi >= 0 ? "text-info" : "text-sell")}>{mi !== null ? `${fmtNum(mi, 1)}b` : "—"}</span></span>
          <span><span className="text-text-muted">l−m </span><span className={cn(lm !== null && lm >= 0 ? "text-buy" : "text-sell")}>{lm !== null ? `${fmtNum(lm, 1)}b` : "—"}</span></span>
        </div>
      </div>
      <div className="panel-body p-0 relative">
        <div ref={containerRef} className="absolute inset-0" />
        {err && <div className="absolute inset-0 flex items-center justify-center text-text-muted font-ui text-xs">Futures API unavailable ({err})</div>}
      </div>
      <div className="panel-footer">mark−index (info) · last−mark (warn), bps · fair-value gaps revert</div>
    </div>
  );
}
