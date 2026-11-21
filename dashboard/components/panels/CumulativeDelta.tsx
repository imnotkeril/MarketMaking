/**
 * Panel 1.2 — Cumulative Delta (§9 Page 1).
 * lightweight-charts BaselineSeries: green area above zero (buyers dominant),
 * red area below zero (sellers dominant). Current value large text top-right,
 * colored. Vertical lines mark our fills (blue=buy, pink=sell) via markers.
 */
"use client";

import { useEffect, useRef, useState } from "react";
import {
  BaselineSeries,
  createChart,
  createSeriesMarkers,
  type IChartApi,
  type ISeriesApi,
  type ISeriesMarkersPluginApi,
  type SeriesMarker,
  type Time,
  type UTCTimestamp,
} from "lightweight-charts";
import { CHART_OPTIONS, COLORS } from "@/components/charts/chartTheme";
import { useMarketStore } from "@/stores/marketStore";
import { useSignalStore } from "@/stores/signalStore";
import { useBaseAsset } from "@/hooks/usePair";
import { cn, fmtNum } from "@/lib/utils";

export function CumulativeDelta() {
  const base = useBaseAsset();
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const seriesRef = useRef<ISeriesApi<"Baseline"> | null>(null);
  const markersRef = useRef<ISeriesMarkersPluginApi<Time> | null>(null);
  const [current, setCurrent] = useState(0);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;

    const chart = createChart(container, {
      ...CHART_OPTIONS,
      width: container.clientWidth,
      height: container.clientHeight,
    });

    const series = chart.addSeries(BaselineSeries, {
      baseValue: { type: "price", price: 0 },
      topLineColor: COLORS.buy,
      topFillColor1: "rgba(61,220,132,0.28)",
      topFillColor2: "rgba(61,220,132,0.05)",
      bottomLineColor: COLORS.sell,
      bottomFillColor1: "rgba(255,92,92,0.05)",
      bottomFillColor2: "rgba(255,92,92,0.28)",
      lineWidth: 2,
      priceLineVisible: false,
      lastValueVisible: false,
    });

    const markers = createSeriesMarkers(series, []);

    chartRef.current = chart;
    seriesRef.current = series;
    markersRef.current = markers;

    const resizeObserver = new ResizeObserver(() => {
      chart.applyOptions({ width: container.clientWidth, height: container.clientHeight });
    });
    resizeObserver.observe(container);

    return () => {
      resizeObserver.disconnect();
      chart.remove();
      chartRef.current = null;
      seriesRef.current = null;
      markersRef.current = null;
    };
  }, []);

  // Backfill cum_delta from seeded signal history (24h) for scroll/zoom.
  useEffect(() => {
    let done = false;
    const tryBackfill = () => {
      if (done || !seriesRef.current) return;
      const h = useSignalStore.getState().history;
      const bySec = new Map<number, number>();
      for (const s of h) if (typeof s.cum_delta === "number") bySec.set(Math.floor(new Date(s.timestamp).getTime() / 1000), s.cum_delta);
      const data = Array.from(bySec.keys()).sort((a, b) => a - b).map((t) => ({ time: t as UTCTimestamp, value: bySec.get(t)! }));
      if (data.length > 1) {
        seriesRef.current.setData(data);
        chartRef.current?.timeScale().fitContent();
        done = true;
      }
    };
    tryBackfill();
    return useSignalStore.subscribe(tryBackfill);
  }, []);

  useEffect(() => {
    let raf: number;
    let lastTime = -1;

    const loop = () => {
      const data = useMarketStore.getState().lastTick;
      if (data && seriesRef.current) {
        const time = Math.floor(new Date(data.timestamp).getTime() / 1000) as UTCTimestamp;
        if (time !== lastTime) {
          lastTime = time;
          seriesRef.current.update({ time, value: data.cum_delta });
          setCurrent(data.cum_delta);

          // mark our fills as vertical lines
          if (data.trades.some((t) => t.is_our_fill) && markersRef.current) {
            const newMarkers: SeriesMarker<Time>[] = data.trades
              .filter((t) => t.is_our_fill)
              .map((t) => ({
                time,
                position: "inBar" as const,
                color: t.side === "Buy" ? COLORS.info : "#f472b6",
                shape: "circle" as const,
              }));
            const merged = [...markersRef.current.markers(), ...newMarkers].slice(-50);
            markersRef.current.setMarkers(merged);
          }
        }
      }
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, []);

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Cumulative Delta (3m window)</h3>
        <span className={cn("font-data text-lg font-semibold", current >= 0 ? "text-buy" : "text-sell")}>
          Current: {current >= 0 ? "+" : ""}
          {Math.abs(current) >= 1000 ? `${fmtNum(current / 1000, 2)}k` : fmtNum(current, 2)} {base} (3m)
        </span>
      </div>
      <div className="panel-body p-0 relative">
        <div ref={containerRef} className="absolute inset-0" />
      </div>
      <div className="panel-footer">
        <span className="text-buy">■ &gt; 0 Buyers Dominant</span> &nbsp;
        <span className="text-sell">■ &lt; 0 Sellers Dominant</span> &nbsp;
        Vertical line = our fill
      </div>
    </div>
  );
}
