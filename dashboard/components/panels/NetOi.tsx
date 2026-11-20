/**
 * Net OI — open interest split into long vs short notional (OI × global long /
 * short account fractions). Diverging lines show which side is building or
 * unwinding leverage: long OI climbing into resistance = fuel for a long squeeze
 * (cascade of long liquidations). Data: Binance Futures openInterestHist +
 * globalLongShortAccountRatio (5m).
 */
"use client";

import { useEffect, useRef, useState } from "react";
import { LineSeries, createChart, type IChartApi, type ISeriesApi, type UTCTimestamp } from "lightweight-charts";
import { CHART_OPTIONS, COLORS } from "@/components/charts/chartTheme";
import { usePairStore } from "@/stores/pairStore";
import { fetchOpenInterestHist, fetchLongShortRatio } from "@/lib/binanceFutures";

function fmtUsd(v: number): string {
  if (v >= 1e9) return `$${(v / 1e9).toFixed(2)}B`;
  if (v >= 1e6) return `$${(v / 1e6).toFixed(1)}M`;
  if (v >= 1e3) return `$${(v / 1e3).toFixed(0)}k`;
  return `$${v.toFixed(0)}`;
}

export function NetOi() {
  const symbol = usePairStore((s) => s.selected.symbol).replace("/", "");
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const longRef = useRef<ISeriesApi<"Line"> | null>(null);
  const shortRef = useRef<ISeriesApi<"Line"> | null>(null);
  const [lng, setLng] = useState<number | null>(null);
  const [sht, setSht] = useState<number | null>(null);
  const [err, setErr] = useState<string | null>(null);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const chart = createChart(container, { ...CHART_OPTIONS, width: container.clientWidth, height: container.clientHeight });
    longRef.current = chart.addSeries(LineSeries, { color: COLORS.buy, lineWidth: 2, priceLineVisible: false, lastValueVisible: true, title: "long OI" });
    shortRef.current = chart.addSeries(LineSeries, { color: COLORS.sell, lineWidth: 2, priceLineVisible: false, lastValueVisible: true, title: "short OI" });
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
        const [oiHist, lsHist] = await Promise.all([fetchOpenInterestHist(symbol), fetchLongShortRatio(symbol)]);
        if (cancelled) return;
        setErr(null);
        const lsMap = new Map(lsHist.map((p) => [p.time, p]));
        const longData: { time: UTCTimestamp; value: number }[] = [];
        const shortData: { time: UTCTimestamp; value: number }[] = [];
        for (const p of oiHist) {
          const ls = lsMap.get(p.time);
          const lf = ls ? ls.longAccount : 0.5;
          const sf = ls ? ls.shortAccount : 0.5;
          longData.push({ time: p.time as UTCTimestamp, value: p.oiValue * lf });
          shortData.push({ time: p.time as UTCTimestamp, value: p.oiValue * sf });
        }
        longRef.current?.setData(longData);
        shortRef.current?.setData(shortData);
        chartRef.current?.timeScale().fitContent();
        if (longData.length) setLng(longData[longData.length - 1].value);
        if (shortData.length) setSht(shortData[shortData.length - 1].value);
      } catch (e) {
        if (!cancelled) setErr(String(e));
      }
    };
    poll();
    const id = setInterval(poll, 30000);
    return () => {
      cancelled = true;
      clearInterval(id);
    };
  }, [symbol]);

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Net OI (long / short)</h3>
        <div className="flex items-center gap-3 font-data text-xs">
          <span className="text-buy">L {lng !== null ? fmtUsd(lng) : "—"}</span>
          <span className="text-sell">S {sht !== null ? fmtUsd(sht) : "—"}</span>
        </div>
      </div>
      <div className="panel-body p-0 relative">
        <div ref={containerRef} className="absolute inset-0" />
        {err && <div className="absolute inset-0 flex items-center justify-center text-text-muted font-ui text-xs">Futures API unavailable ({err})</div>}
      </div>
      <div className="panel-footer">OI × long/short account share · long green / short red · 5m</div>
    </div>
  );
}
