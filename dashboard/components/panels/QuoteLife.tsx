/**
 * Quote Life / Fill Rate — how long our quotes rest before they're filled or
 * pulled, and how often we trade. Short quote life = we're being picked off
 * (adverse selection / sniping); healthy life means we sit in normal flow. We
 * detect a quote's "death" when its resting age resets, recording the prior age
 * as one life sample (EMA-smoothed). Fill rate = our fills in the last minute.
 * Data: bot quotes (bid/ask age) + fills.
 */
"use client";

import { useEffect, useRef, useState } from "react";
import { LineSeries, createChart, type IChartApi, type ISeriesApi, type UTCTimestamp } from "lightweight-charts";
import { CHART_OPTIONS, COLORS } from "@/components/charts/chartTheme";
import { useQuoteStore } from "@/stores/quoteStore";
import { useFillStore } from "@/stores/fillStore";

const EMA_A = 0.2;

export function QuoteLife() {
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const seriesRef = useRef<ISeriesApi<"Line"> | null>(null);
  const [life, setLife] = useState<number | null>(null);
  const [fillRate, setFillRate] = useState(0);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const chart = createChart(container, { ...CHART_OPTIONS, width: container.clientWidth, height: container.clientHeight });
    seriesRef.current = chart.addSeries(LineSeries, { color: COLORS.info, lineWidth: 2, priceLineVisible: false, lastValueVisible: true, title: "life ms" });
    chartRef.current = chart;
    const ro = new ResizeObserver(() => chart.applyOptions({ width: container.clientWidth, height: container.clientHeight }));
    ro.observe(container);
    return () => {
      ro.disconnect();
      chart.remove();
    };
  }, []);

  useEffect(() => {
    const prevAge: Record<string, number> = {};
    let emaLife: number | null = null;
    let lastSec = -1;
    let raf: number;

    const loop = () => {
      const quotes = useQuoteStore.getState().quotes;
      for (const [venue, q] of Object.entries(quotes)) {
        if (!q) continue;
        for (const side of ["bid", "ask"] as const) {
          const age = side === "bid" ? q.bid_age_ms : q.ask_age_ms;
          const key = `${venue}-${side}`;
          const prev = prevAge[key];
          // age reset (dropped) → previous age was the quote's life
          if (prev !== undefined && age < prev - 300 && prev > 0) {
            emaLife = emaLife === null ? prev : EMA_A * prev + (1 - EMA_A) * emaLife;
          }
          prevAge[key] = age;
        }
      }

      const sec = Math.floor(Date.now() / 1000);
      if (sec !== lastSec) {
        lastSec = sec;
        if (emaLife !== null) {
          seriesRef.current?.update({ time: sec as UTCTimestamp, value: emaLife });
          setLife(emaLife);
        }
        // fills in the last 60s
        const now = Date.now();
        const fills = useFillStore.getState().fills;
        let n = 0;
        for (const f of fills) if (now - new Date(f.timestamp).getTime() <= 60000) n++;
        setFillRate(n);
      }
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, []);

  const sniped = life !== null && life < 200;

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Quote Life / Fill Rate</h3>
        <div className="flex items-center gap-3 font-data text-xs">
          <span className={sniped ? "text-sell font-semibold" : "text-text-secondary"}>
            life {life !== null ? `${life.toFixed(0)}ms` : "—"}
          </span>
          <span className="text-info">{fillRate}/min</span>
        </div>
      </div>
      <div className="panel-body p-0 relative">
        <div ref={containerRef} className="absolute inset-0" />
      </div>
      <div className="panel-footer">EMA quote life · &lt;200ms = likely sniped (adverse selection)</div>
    </div>
  );
}
