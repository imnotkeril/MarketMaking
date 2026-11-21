/**
 * Large Prints — per-second tape histogram where bar height = the largest trade
 * notional that second and color = aggressor side. Anomalously large prints
 * (robust MAD threshold over recent prints) are drawn bright; ordinary prints
 * are dimmed. Big bright bars = a whale hit the tape — likely adverse flow for a
 * resting quote on that side. Data: bot tape.
 */
"use client";

import { useEffect, useRef, useState } from "react";
import { HistogramSeries, createChart, type IChartApi, type ISeriesApi, type UTCTimestamp } from "lightweight-charts";
import { CHART_OPTIONS } from "@/components/charts/chartTheme";
import { useMarketStore } from "@/stores/marketStore";

const WINDOW_S = 180;
const MAD_BUFFER = 500;
const MAD_K = 3; // |x − median| > K·1.4826·MAD ⇒ anomaly

function median(sorted: number[]): number {
  if (sorted.length === 0) return 0;
  const m = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[m] : (sorted[m - 1] + sorted[m]) / 2;
}

const COL = {
  buyDim: "rgba(61,220,132,0.35)",
  sellDim: "rgba(255,92,92,0.35)",
  buyHot: "#3ddc84",
  sellHot: "#ff5c5c",
};

export function PrintHistogram() {
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const seriesRef = useRef<ISeriesApi<"Histogram"> | null>(null);
  const [anomalies, setAnomalies] = useState(0);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const chart = createChart(container, { ...CHART_OPTIONS, width: container.clientWidth, height: container.clientHeight, timeScale: { ...CHART_OPTIONS.timeScale, barSpacing: 6 } });
    seriesRef.current = chart.addSeries(HistogramSeries, { priceLineVisible: false, lastValueVisible: false, priceFormat: { type: "volume" }, base: 0 });
    chartRef.current = chart;
    const ro = new ResizeObserver(() => chart.applyOptions({ width: container.clientWidth, height: container.clientHeight }));
    ro.observe(container);
    return () => {
      ro.disconnect();
      chart.remove();
    };
  }, []);

  useEffect(() => {
    // per-second: keep the largest print + its side + anomaly flag
    const buckets = new Map<number, { notional: number; side: string; hot: boolean }>();
    const seen = new Set<string>();
    const notionals: number[] = [];
    let raf: number;

    const loop = () => {
      const tape = useMarketStore.getState().tape;
      for (const t of tape) {
        if (seen.has(t.trade_id)) continue;
        seen.add(t.trade_id);
        const notional = t.size * t.price;
        notionals.push(notional);
        if (notionals.length > MAD_BUFFER) notionals.shift();

        // robust anomaly via MAD
        const sorted = [...notionals].sort((a, b) => a - b);
        const med = median(sorted);
        const mad = median(sorted.map((x) => Math.abs(x - med))) || 1;
        const hot = notional - med > MAD_K * 1.4826 * mad;

        const sec = Math.floor(new Date(t.timestamp).getTime() / 1000);
        const key = Math.floor(sec);
        const cur = buckets.get(key);
        if (!cur || notional > cur.notional) buckets.set(key, { notional, side: t.side, hot });
      }
      if (seen.size > 3000) seen.clear();

      const cutoff = Math.floor(Date.now() / 1000) - WINDOW_S;
      for (const k of Array.from(buckets.keys())) if (k < cutoff) buckets.delete(k);

      let hotCount = 0;
      const data = Array.from(buckets.keys())
        .sort((a, b) => a - b)
        .map((k) => {
          const b = buckets.get(k)!;
          if (b.hot) hotCount++;
          const color = b.hot ? (b.side === "Buy" ? COL.buyHot : COL.sellHot) : b.side === "Buy" ? COL.buyDim : COL.sellDim;
          return { time: k as UTCTimestamp, value: b.notional, color };
        });
      seriesRef.current?.setData(data);
      setAnomalies(hotCount);

      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, []);

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Large Prints</h3>
        <span className="font-data text-xs text-text-muted">{anomalies} anomalies / {WINDOW_S}s</span>
      </div>
      <div className="panel-body p-0 relative">
        <div ref={containerRef} className="absolute inset-0" />
      </div>
      <div className="panel-footer">Bar = largest print/sec · bright = MAD anomaly · green buy / red sell</div>
    </div>
  );
}
