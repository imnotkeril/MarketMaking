/**
 * Panel 1.4 — Orderbook Heatmap (§9 Page 1).
 * X = time, Y = price, cell color = log-normalized aggregated volume (viridis).
 *
 * Rendered as a lightweight-charts custom series (see charts/heatmapSeries.ts),
 * so it shares the Print Chart's engine: native pan, zoom, price-scale drag, and
 * crosshair. Columns are aggregated to 1s buckets (the time axis is 1s-resolution)
 * — the latest snapshot within a second replaces that column. Our bid/ask render
 * as live dashed price lines.
 */
"use client";

import { useEffect, useRef, useState } from "react";
import {
  createChart,
  LineStyle,
  type IPriceLine,
  type UTCTimestamp,
} from "lightweight-charts";
import { CHART_OPTIONS, COLORS } from "@/components/charts/chartTheme";
import { HeatmapSeries, type HeatmapColumn } from "@/components/charts/heatmapSeries";
import { useMarketStore } from "@/stores/marketStore";
import { usePositionStore } from "@/stores/positionStore";
import { useUiStore } from "@/stores/uiStore";
import { WARMUP_WINDOW_S } from "@/lib/format";

export function OrderbookHeatmap() {
  const containerRef = useRef<HTMLDivElement>(null);
  /** seconds of columns collected; null once the window is full */
  const [warm, setWarm] = useState<number | null>(0);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;

    const chart = createChart(container, {
      ...CHART_OPTIONS,
      width: container.clientWidth,
      height: container.clientHeight,
      timeScale: { ...CHART_OPTIONS.timeScale, rightOffset: 3, barSpacing: 6 },
    });

    const series = chart.addCustomSeries(new HeatmapSeries(), { priceLineVisible: false, lastValueVisible: false });

    let bidLine: IPriceLine | null = null;
    let askLine: IPriceLine | null = null;
    let midLine: IPriceLine | null = null;
    let lastSec = -1;
    let firstSec = -1;
    let shownWarm = -1;

    const buildColumn = (sec: UTCTimestamp): HeatmapColumn | null => {
      const ob = useMarketStore.getState().orderbook;
      if (!ob) return null;
      const levels = [...ob.bids, ...ob.asks];
      if (levels.length === 0) return null;

      // Sort ascending by price — the renderer fills price lanes between
      // consecutive levels and assumes sorted input.
      const cells = levels.map((l) => ({ price: l.price, vol: l.total })).sort((a, b) => a.price - b.price);
      let low = Infinity;
      let high = -Infinity;
      for (const c of cells) {
        if (c.price < low) low = c.price;
        if (c.price > high) high = c.price;
      }
      const bestBid = Math.max(...ob.bids.map((l) => l.price));
      const bestAsk = Math.min(...ob.asks.map((l) => l.price));
      const mid =
        Number.isFinite(bestBid) && Number.isFinite(bestAsk) ? (bestBid + bestAsk) / 2 : (low + high) / 2;

      return { time: sec, cells, low, high, mid };
    };

    const updateOverlays = (mid: number) => {
      const ob = useMarketStore.getState().orderbook;
      if (!ob) return;

      // Current price — the "where is price" marker (white, like the Print Chart MID).
      const midOpts = { price: mid, color: "#ffffff", lineWidth: 1 as const, lineStyle: LineStyle.Dashed, axisLabelVisible: true, title: "MID" };
      if (midLine) midLine.applyOptions(midOpts);
      else midLine = series.createPriceLine(midOpts);

      const halted = usePositionStore.getState().current?.halted === true || useUiStore.getState().mode === "Killed";
      if (halted) {
        // no live quotes while halted: drop our BID/ASK lines instead of showing stale levels
        if (bidLine) series.removePriceLine(bidLine);
        if (askLine) series.removePriceLine(askLine);
        bidLine = null;
        askLine = null;
        return;
      }
      if (ob.our_bid !== undefined) {
        const opts = { price: ob.our_bid, color: COLORS.buy, lineWidth: 1 as const, lineStyle: LineStyle.Dashed, axisLabelVisible: true, title: "BID" };
        if (bidLine) bidLine.applyOptions(opts);
        else bidLine = series.createPriceLine(opts);
      }
      if (ob.our_ask !== undefined) {
        const opts = { price: ob.our_ask, color: COLORS.sell, lineWidth: 1 as const, lineStyle: LineStyle.Dashed, axisLabelVisible: true, title: "ASK" };
        if (askLine) askLine.applyOptions(opts);
        else askLine = series.createPriceLine(opts);
      }
    };

    // Poll the store at the orderbook cadence; bucket to 1s columns. Within the
    // same second we replace the column with the newest snapshot (series.update
    // with the same time overwrites); a new second appends.
    const tick = () => {
      const sec = Math.floor(Date.now() / 1000) as UTCTimestamp;
      const col = buildColumn(sec);
      if (col) {
        if (firstSec < 0) firstSec = sec;
        const collected = sec - firstSec;
        const key = collected >= WARMUP_WINDOW_S ? -2 : collected;
        if (key !== shownWarm) {
          shownWarm = key;
          setWarm(key === -2 ? null : collected);
        }
        series.update(col);
        if (sec !== lastSec) {
          lastSec = sec;
        }
        updateOverlays(col.mid);
      }
    };
    const interval = setInterval(tick, 100);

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

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Orderbook Heatmap</h3>
        <span className="font-ui text-xs text-text-muted">Volume at Price</span>
      </div>
      <div className="panel-body p-0 relative" ref={containerRef}>
        {warm !== null && (
          <div
            role="status"
            className="absolute top-1 left-2 z-10 font-data text-xs text-warn border border-warn/40 bg-bg-secondary/90 rounded-sm px-2 py-0.5 pointer-events-none"
          >
            collecting {warm}s / {WARMUP_WINDOW_S}s
          </div>
        )}
        <div className="absolute top-1 right-[84px] z-10 flex flex-col items-end gap-0.5 pointer-events-none text-xs font-data">
          <Legend />
        </div>
      </div>
      <div className="panel-footer flex items-center justify-between">
        <span>Our Orders</span>
        <span>Scroll = pan &nbsp; Wheel = zoom &nbsp; Brighter = More Volume</span>
        <span>Data: Aggregated L2 (All Venues)</span>
      </div>
    </div>
  );
}

function Legend() {
  const stops = ["MAX", "HIGH", "MED", "LOW", "MIN"];
  const colors = ["#fde725", "#5ec962", "#21918c", "#3b528b", "#440154"];
  return (
    <div className="flex flex-col items-end gap-px bg-bg-tertiary/90 border border-bg-border rounded-sm px-1 py-0.5">
      {stops.map((label, i) => (
        <div key={label} className="flex items-center gap-1">
          <span className="text-text-muted">{label}</span>
          <span className="inline-block w-3 h-2 rounded-[1px]" style={{ background: colors[i] }} />
        </div>
      ))}
    </div>
  );
}
