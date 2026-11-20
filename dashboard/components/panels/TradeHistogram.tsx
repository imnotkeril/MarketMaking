/**
 * Panel 1.3 — Aggressor Flow (§9 Page 1).
 *
 * Buy vs sell AGGRESSOR notional, bucketed over time as diverging bars
 * (buy = green up, sell = red down, zero baseline). Answers "who is pressing
 * the market right now?" — sustained green = buyers lifting offers, sustained
 * red = sellers hitting bids. Unlike the Cumulative Delta panel (which shows the
 * running total), this shows the per-interval flow so bursts stand out.
 *
 * lightweight-charts (two histogram series sharing a 0 baseline) → native
 * pan/zoom/crosshair, consistent with the Print Chart.
 */
"use client";

import { useEffect, useRef, useState } from "react";
import {
  createChart,
  HistogramSeries,
  type ISeriesApi,
  type UTCTimestamp,
} from "lightweight-charts";
import { CHART_OPTIONS, COLORS } from "@/components/charts/chartTheme";
import { useMarketStore } from "@/stores/marketStore";

const BUCKET_S = 3; // seconds per bar
const WINDOW_S = 180; // 3m visible history

export function TradeHistogram() {
  const containerRef = useRef<HTMLDivElement>(null);
  const [netBuy, setNetBuy] = useState(0);
  const [netSell, setNetSell] = useState(0);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;

    const chart = createChart(container, {
      ...CHART_OPTIONS,
      width: container.clientWidth,
      height: container.clientHeight,
      timeScale: { ...CHART_OPTIONS.timeScale, rightOffset: 3, barSpacing: 6 },
    });

    const buySeries: ISeriesApi<"Histogram"> = chart.addSeries(HistogramSeries, {
      color: COLORS.buy,
      priceLineVisible: false,
      lastValueVisible: false,
      priceFormat: { type: "volume" },
      base: 0,
    });
    const sellSeries: ISeriesApi<"Histogram"> = chart.addSeries(HistogramSeries, {
      color: COLORS.sell,
      priceLineVisible: false,
      lastValueVisible: false,
      priceFormat: { type: "volume" },
      base: 0,
    });

    // Persistent bucket history keyed by bucket-start second. The tape only
    // holds the last ~200 trades, so recomputing from it dropped older bars;
    // instead we ACCUMULATE: fold each new (deduped) trade into its bucket and
    // keep the bucket around for the whole window even after the trade leaves
    // the tape. That's what makes the bars stay put so you can actually read the
    // recent flow instead of watching it vanish.
    const buckets = new Map<number, { buy: number; sell: number }>();
    const seen = new Set<string>();

    const recompute = () => {
      const tape = useMarketStore.getState().tape;
      const nowSec = Math.floor(Date.now() / 1000);
      const cutoff = nowSec - WINDOW_S;

      for (const t of tape) {
        if (seen.has(t.trade_id)) continue;
        seen.add(t.trade_id);
        const ts = Math.floor(new Date(t.timestamp).getTime() / 1000);
        const key = Math.floor(ts / BUCKET_S) * BUCKET_S;
        const b = buckets.get(key) ?? { buy: 0, sell: 0 };
        const notional = t.size * t.price;
        if (t.side === "Buy") b.buy += notional;
        else b.sell += notional;
        buckets.set(key, b);
      }

      // prune buckets + seen-ids outside the window
      for (const k of Array.from(buckets.keys())) if (k < cutoff) buckets.delete(k);
      if (seen.size > 2000) seen.clear(); // bounded; dup risk negligible vs window

      const keys = Array.from(buckets.keys()).sort((a, b) => a - b);
      const buyData = keys.map((k) => ({ time: k as UTCTimestamp, value: buckets.get(k)!.buy }));
      const sellData = keys.map((k) => ({ time: k as UTCTimestamp, value: -buckets.get(k)!.sell }));
      buySeries.setData(buyData);
      sellSeries.setData(sellData);

      const lastKey = keys[keys.length - 1];
      const last = lastKey !== undefined ? buckets.get(lastKey)! : { buy: 0, sell: 0 };
      setNetBuy(last.buy);
      setNetSell(last.sell);
    };

    recompute();
    const interval = setInterval(recompute, 1000);

    const resizeObserver = new ResizeObserver(() => {
      chart.applyOptions({ width: container.clientWidth, height: container.clientHeight });
    });
    resizeObserver.observe(container);

    return () => {
      clearInterval(interval);
      resizeObserver.disconnect();
      chart.remove();
    };
  }, []);

  const delta = netBuy - netSell;

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Aggressor Flow (3m)</h3>
        <span className="font-data text-xs">
          <span className="text-text-muted">Δ </span>
          <span className={delta >= 0 ? "text-buy" : "text-sell"}>
            {delta >= 0 ? "+" : ""}
            {fmtUsd(delta)}
          </span>
        </span>
      </div>
      <div className="panel-body p-0 relative">
        <div ref={containerRef} className="absolute inset-0" />
      </div>
      <div className="panel-footer flex items-center justify-between">
        <span>
          <span className="text-buy">▲ Buy aggressor</span> &nbsp;
          <span className="text-sell">▼ Sell aggressor</span>
        </span>
        <span className="text-text-muted">{BUCKET_S}s buckets &nbsp; net delta per bar</span>
      </div>
    </div>
  );
}

/** Compact USD: $5, $530, $66k, $1.2M. */
function fmtUsd(v: number): string {
  const a = Math.abs(v);
  if (a >= 1_000_000) return `$${(v / 1_000_000).toFixed(1)}M`;
  if (a >= 1_000) return `$${(v / 1_000).toFixed(a >= 10_000 ? 0 : 1)}k`;
  return `$${v.toFixed(0)}`;
}
