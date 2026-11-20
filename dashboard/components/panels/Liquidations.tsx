/**
 * Liquidations (perps context). Forced liquidations are violent, one-sided flow:
 * a cluster of long liquidations (SELL side) cascades price down and hits your
 * bids; shorts (BUY) squeeze up into your asks. Seeing the cluster lets you pull
 * quotes / widen before adverse selection. Data: Binance Futures `@forceOrder`
 * WS stream, bucketed notional (long liq red down, short liq green up).
 */
"use client";

import { useEffect, useRef, useState } from "react";
import { HistogramSeries, createChart, type IChartApi, type ISeriesApi, type UTCTimestamp } from "lightweight-charts";
import { CHART_OPTIONS, COLORS } from "@/components/charts/chartTheme";
import { usePairStore } from "@/stores/pairStore";
import { FSTREAM, parseForceOrder } from "@/lib/binanceFutures";

const BUCKET_S = 5;
const WINDOW_S = 600;

function fmtUsd(v: number): string {
  const a = Math.abs(v);
  if (a >= 1e6) return `$${(v / 1e6).toFixed(1)}M`;
  if (a >= 1e3) return `$${(v / 1e3).toFixed(0)}k`;
  return `$${v.toFixed(0)}`;
}

export function Liquidations() {
  const symbol = usePairStore((s) => s.selected.symbol).replace("/", "");
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const longRef = useRef<ISeriesApi<"Histogram"> | null>(null);
  const shortRef = useRef<ISeriesApi<"Histogram"> | null>(null);
  const [last, setLast] = useState<{ side: string; notional: number } | null>(null);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const chart = createChart(container, { ...CHART_OPTIONS, width: container.clientWidth, height: container.clientHeight, timeScale: { ...CHART_OPTIONS.timeScale, barSpacing: 6 } });
    longRef.current = chart.addSeries(HistogramSeries, { color: COLORS.sell, priceLineVisible: false, lastValueVisible: false, priceFormat: { type: "volume" }, base: 0 });
    shortRef.current = chart.addSeries(HistogramSeries, { color: COLORS.buy, priceLineVisible: false, lastValueVisible: false, priceFormat: { type: "volume" }, base: 0 });
    chartRef.current = chart;
    const ro = new ResizeObserver(() => chart.applyOptions({ width: container.clientWidth, height: container.clientHeight }));
    ro.observe(container);
    return () => {
      ro.disconnect();
      chart.remove();
    };
  }, []);

  useEffect(() => {
    // long liq (SELL) -> negative red, short liq (BUY) -> positive green
    const longBuckets = new Map<number, number>();
    const shortBuckets = new Map<number, number>();
    let ws: WebSocket | null = null;
    let closed = false;

    const redraw = () => {
      const cutoff = Math.floor(Date.now() / 1000) - WINDOW_S;
      for (const m of [longBuckets, shortBuckets]) for (const k of Array.from(m.keys())) if (k < cutoff) m.delete(k);
      const longData = Array.from(longBuckets.keys()).sort((a, b) => a - b).map((k) => ({ time: k as UTCTimestamp, value: -longBuckets.get(k)! }));
      const shortData = Array.from(shortBuckets.keys()).sort((a, b) => a - b).map((k) => ({ time: k as UTCTimestamp, value: shortBuckets.get(k)! }));
      longRef.current?.setData(longData);
      shortRef.current?.setData(shortData);
    };

    const connect = () => {
      ws = new WebSocket(`${FSTREAM}/${symbol.toLowerCase()}@forceOrder`);
      ws.onmessage = (ev) => {
        try {
          const liq = parseForceOrder(JSON.parse(ev.data));
          if (!liq) return;
          const key = Math.floor(liq.time / BUCKET_S) * BUCKET_S;
          const map = liq.side === "SELL" ? longBuckets : shortBuckets;
          map.set(key, (map.get(key) ?? 0) + liq.notional);
          setLast({ side: liq.side === "SELL" ? "LONG LIQ" : "SHORT LIQ", notional: liq.notional });
          redraw();
        } catch {
          /* ignore */
        }
      };
      ws.onclose = () => {
        if (!closed) setTimeout(connect, 3000);
      };
    };
    connect();

    return () => {
      closed = true;
      ws?.close();
    };
  }, [symbol]);

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Liquidations</h3>
        {last && (
          <span className={"font-data text-xs font-semibold " + (last.side === "LONG LIQ" ? "text-sell" : "text-buy")}>
            {last.side} {fmtUsd(last.notional)}
          </span>
        )}
      </div>
      <div className="panel-body p-0 relative">
        <div ref={containerRef} className="absolute inset-0" />
      </div>
      <div className="panel-footer">
        <span className="text-sell">▼ Long liq</span> &nbsp; <span className="text-buy">▲ Short liq</span> &nbsp; {BUCKET_S}s buckets · notional
      </div>
    </div>
  );
}
