/**
 * Volatility — realized & expected volatility, which drives MM spread sizing.
 *
 * Computes realized vol from the mid-price stream (1s sampling) over 1m/5m/15m
 * lookbacks, plus a short-term EWMA forecast (RiskMetrics λ=0.94) as the
 * "expected next-minute" vol. Values are shown as per-minute basis points (the
 * expected move over the next minute) — the unit a market maker reasons about
 * when widening or tightening quotes. The chart tracks the rolling 1m realized
 * vol over time so you can see vol regimes building or fading.
 */
"use client";

import { useEffect, useRef, useState } from "react";
import {
  LineSeries,
  createChart,
  type IChartApi,
  type ISeriesApi,
  type UTCTimestamp,
} from "lightweight-charts";
import { CHART_OPTIONS, COLORS } from "@/components/charts/chartTheme";
import { useMarketStore } from "@/stores/marketStore";
import { cn, fmtNum } from "@/lib/utils";

const EWMA_LAMBDA = 0.94;
const SQRT_60 = Math.sqrt(60);
const BUFFER_MAX = 1000; // ~16m of 1s mids

/** Per-minute realized vol (bps) from the last `window` 1s log-returns. */
function realizedBps(returns: number[], window: number): number | null {
  const slice = returns.slice(-window);
  if (slice.length < 5) return null;
  const meanSq = slice.reduce((a, r) => a + r * r, 0) / slice.length;
  return Math.sqrt(meanSq) * SQRT_60 * 1e4;
}

export function Volatility() {
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const seriesRef = useRef<ISeriesApi<"Line"> | null>(null);
  const midsRef = useRef<{ sec: number; mid: number }[]>([]);
  const ewmaVarRef = useRef<number | null>(null);
  const lastSecRef = useRef<number>(-1);
  const [stats, setStats] = useState({ rv1: 0, rv5: 0, rv15: 0, fc: 0 });

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const chart = createChart(container, {
      ...CHART_OPTIONS,
      width: container.clientWidth,
      height: container.clientHeight,
    });
    const series = chart.addSeries(LineSeries, {
      color: COLORS.warn,
      lineWidth: 2,
      priceLineVisible: false,
      lastValueVisible: true,
      title: "RV 1m",
    });
    chartRef.current = chart;
    seriesRef.current = series;

    const resizeObserver = new ResizeObserver(() => {
      chart.applyOptions({ width: container.clientWidth, height: container.clientHeight });
    });
    resizeObserver.observe(container);
    return () => {
      resizeObserver.disconnect();
      chart.remove();
      chartRef.current = null;
      seriesRef.current = null;
    };
  }, []);

  useEffect(() => {
    let raf: number;
    const loop = () => {
      const tick = useMarketStore.getState().lastTick;
      if (tick && tick.mid > 0) {
        const sec = Math.floor(new Date(tick.timestamp).getTime() / 1000);
        if (sec !== lastSecRef.current) {
          lastSecRef.current = sec;
          const mids = midsRef.current;
          mids.push({ sec, mid: tick.mid });
          if (mids.length > BUFFER_MAX) mids.shift();

          // log returns from consecutive mids
          const returns: number[] = [];
          for (let i = 1; i < mids.length; i++) {
            const r = Math.log(mids[i].mid / mids[i - 1].mid);
            if (Number.isFinite(r)) returns.push(r);
          }

          if (returns.length >= 1) {
            const last = returns[returns.length - 1];
            const prevVar = ewmaVarRef.current ?? last * last;
            const ewmaVar = EWMA_LAMBDA * prevVar + (1 - EWMA_LAMBDA) * last * last;
            ewmaVarRef.current = ewmaVar;
            const fc = Math.sqrt(ewmaVar) * SQRT_60 * 1e4;

            const rv1 = realizedBps(returns, 60) ?? 0;
            const rv5 = realizedBps(returns, 300) ?? 0;
            const rv15 = realizedBps(returns, 900) ?? 0;
            setStats({ rv1, rv5, rv15, fc });

            seriesRef.current?.update({ time: sec as UTCTimestamp, value: rv1 });
          }
        }
      }
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, []);

  // forecast vs realized: rising expected vol → widen quotes
  const rising = stats.fc > stats.rv1 * 1.1;

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Volatility</h3>
        <span className={cn("font-data text-xs px-1.5 py-0.5 rounded-sm border", rising ? "text-warn border-warn/40 bg-warn/10" : "text-buy border-buy/40 bg-buy/10")}>
          {rising ? "VOL RISING → WIDEN" : "VOL STABLE"}
        </span>
      </div>
      <div className="panel-body p-0 flex flex-col">
        <div className="flex-1 min-h-0 relative">
          <div ref={containerRef} className="absolute inset-0" />
        </div>
        <div className="grid grid-cols-4 gap-2 border-t border-bg-border px-2 py-1.5 font-data text-xs shrink-0">
          <Stat label="RV 1m" value={stats.rv1} tone="text-warn" />
          <Stat label="RV 5m" value={stats.rv5} tone="text-text-secondary" />
          <Stat label="RV 15m" value={stats.rv15} tone="text-text-secondary" />
          <Stat label="EWMA fcast" value={stats.fc} tone="text-info" />
        </div>
      </div>
      <div className="panel-footer">Per-minute realized vol (bps) · EWMA λ=0.94 forecast = expected next-minute move</div>
    </div>
  );
}

function Stat({ label, value, tone }: { label: string; value: number; tone: string }) {
  return (
    <div className="flex flex-col items-center gap-0.5">
      <span className="text-[10px] uppercase tracking-wide text-text-muted">{label}</span>
      <span className={cn("font-semibold", tone)}>{fmtNum(value, 1)}b</span>
    </div>
  );
}
