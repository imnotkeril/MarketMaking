/**
 * Panel 1.1 — Print Chart (§9 Page 1).
 * lightweight-charts: mid-price line + vol-band (upper/lower lines) +
 * trade markers (buy/sell aggressor bubbles sized by trade size, our fills
 * as triangles) + BOT BID/ASK price lines (dashed, live-updating).
 *
 * Reads from marketStore (tick cadence 250ms) — chart updates imperatively
 * via refs, bypassing React re-render for the canvas itself (ARCHITECTURE §5.3).
 */
"use client";

import { useEffect, useRef, useState } from "react";
import {
  createChart,
  createSeriesMarkers,
  LineSeries,
  LineStyle,
  type IChartApi,
  type ISeriesApi,
  type ISeriesMarkersPluginApi,
  type SeriesMarker,
  type Time,
  type UTCTimestamp,
} from "lightweight-charts";
import { CHART_OPTIONS, COLORS } from "@/components/charts/chartTheme";
import { useMarketStore } from "@/stores/marketStore";
import { useBaseAsset } from "@/hooks/usePair";
import { Badge } from "@/components/ui/Badge";
import { cn } from "@/lib/utils";

const WINDOW_OPTIONS = ["1m", "3m", "5m", "10m"] as const;
type Window = (typeof WINDOW_OPTIONS)[number];
const WINDOW_SECONDS: Record<Window, number> = { "1m": 60, "3m": 180, "5m": 300, "10m": 600 };

const LARGE_PRINT_OPTIONS = [10, 25, 50, 100] as const;

export function PrintChart() {
  const base = useBaseAsset();
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const midSeriesRef = useRef<ISeriesApi<"Line"> | null>(null);
  const volUpperRef = useRef<ISeriesApi<"Line"> | null>(null);
  const volLowerRef = useRef<ISeriesApi<"Line"> | null>(null);
  const markersRef = useRef<ISeriesMarkersPluginApi<Time> | null>(null);
  const bidBandRef = useRef<ISeriesApi<"Line"> | null>(null);
  const askBandRef = useRef<ISeriesApi<"Line"> | null>(null);
  const seenTimesRef = useRef<Set<number>>(new Set());

  const [windowSize, setWindowSize] = useState<Window>("3m");
  const [largePrintThreshold, setLargePrintThreshold] = useState<number>(10);
  const [stale, setStale] = useState(false);
  const [largePrintTail, setLargePrintTail] = useState(false);

  const lastTickAtRef = useRef<number>(Date.now());
// True once the series has at least one point. `setVisibleRange` throws
// ("Value is null") on an empty timescale, which happens in live mode before
// the first tick arrives (mock mode seeds data instantly, hiding this).
const hasDataRef = useRef<boolean>(false);
  const largePrintTimestampsRef = useRef<number[]>([]);

  // chart setup (once)
  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;

    const chart = createChart(container, {
      ...CHART_OPTIONS,
      width: container.clientWidth,
      height: container.clientHeight,
    });

    const midSeries = chart.addSeries(LineSeries, {
      color: "#ffffff",
      lineWidth: 1,
      priceLineVisible: false,
      lastValueVisible: true,
      title: "MID",
    });

    const volUpper = chart.addSeries(LineSeries, {
      color: "rgba(136,136,136,0.35)",
      lineWidth: 1,
      lineStyle: 1, // dotted
      priceLineVisible: false,
      lastValueVisible: false,
    });
    const volLower = chart.addSeries(LineSeries, {
      color: "rgba(136,136,136,0.35)",
      lineWidth: 1,
      lineStyle: 1,
      priceLineVisible: false,
      lastValueVisible: false,
    });

    // Bot BID/ASK as historical envelope lines (like a Bollinger band) so you
    // see where our quotes sat over time, not just the latest values.
    const bidBand = chart.addSeries(LineSeries, {
      color: COLORS.buy,
      lineWidth: 1,
      lineStyle: LineStyle.Dashed,
      priceLineVisible: false,
      lastValueVisible: true,
      title: "BID",
    });
    const askBand = chart.addSeries(LineSeries, {
      color: COLORS.sell,
      lineWidth: 1,
      lineStyle: LineStyle.Dashed,
      priceLineVisible: false,
      lastValueVisible: true,
      title: "ASK",
    });

    const markers = createSeriesMarkers(midSeries, []);

    chart.timeScale().applyOptions({ rightOffset: 4 });

    chartRef.current = chart;
    midSeriesRef.current = midSeries;
    volUpperRef.current = volUpper;
    volLowerRef.current = volLower;
    bidBandRef.current = bidBand;
    askBandRef.current = askBand;
    markersRef.current = markers;

    const resizeObserver = new ResizeObserver(() => {
      if (!container) return;
      chart.applyOptions({ width: container.clientWidth, height: container.clientHeight });
    });
    resizeObserver.observe(container);

    return () => {
      resizeObserver.disconnect();
      chart.remove();
      chartRef.current = null;
      midSeriesRef.current = null;
      volUpperRef.current = null;
      volLowerRef.current = null;
      bidBandRef.current = null;
      askBandRef.current = null;
      markersRef.current = null;
    };
  }, []);

  // subscribe to marketStore via polling rAF-driven store (tick already batched upstream)
  useEffect(() => {
    let raf: number;
    let lastProcessedTime = -1;

    const tick = () => {
      const state = useMarketStore.getState();
      const data = state.lastTick;
      if (data && midSeriesRef.current) {
        const time = Math.floor(new Date(data.timestamp).getTime() / 1000) as UTCTimestamp;
        if (time !== lastProcessedTime) {
          lastProcessedTime = time;
          lastTickAtRef.current = Date.now();
          setStale(false);

          midSeriesRef.current.update({ time, value: data.mid });
          volUpperRef.current?.update({ time, value: data.vol_band_upper });
          volLowerRef.current?.update({ time, value: data.vol_band_lower });
          hasDataRef.current = true;

          bidBandRef.current?.update({ time, value: data.bot_bid });
          askBandRef.current?.update({ time, value: data.bot_ask });

          // build markers from new trades
          if (data.trades.length > 0 && markersRef.current) {
            const newMarkers: SeriesMarker<Time>[] = [];
            for (const trade of data.trades) {
              const tTime = Math.floor(new Date(trade.timestamp).getTime() / 1000);
              // dedupe by trade_id via seen set keyed on a synthetic unique value
              const key = tTime * 1000 + (trade.trade_id.charCodeAt(0) % 1000);
              if (seenTimesRef.current.has(key)) continue;
              seenTimesRef.current.add(key);

              const isLarge = trade.size > largePrintThreshold;
              if (isLarge) {
                largePrintTimestampsRef.current.push(Date.now());
              }

              if (trade.is_our_fill) {
                newMarkers.push({
                  time: tTime as UTCTimestamp,
                  position: trade.side === "Buy" ? "belowBar" : "aboveBar",
                  color: trade.side === "Buy" ? COLORS.info : "#ff6699",
                  shape: trade.side === "Buy" ? "arrowUp" : "arrowDown",
                  text: "OUR",
                  size: 1.2,
                });
              } else {
                const sizeScale = Math.min(2, 0.6 + Math.log10(1 + trade.size) * 0.8);
                newMarkers.push({
                  time: tTime as UTCTimestamp,
                  position: trade.side === "Buy" ? "aboveBar" : "belowBar",
                  color: trade.side === "Buy" ? COLORS.buy : COLORS.sell,
                  shape: "circle",
                  size: sizeScale,
                  text: isLarge ? `${trade.size.toFixed(1)}` : undefined,
                });
              }
            }
            if (newMarkers.length > 0) {
              const existing = markersRef.current.markers();
              const merged = [...existing, ...newMarkers].slice(-300);
              markersRef.current.setMarkers(merged);
            }
            if (seenTimesRef.current.size > 1000) {
              seenTimesRef.current = new Set(Array.from(seenTimesRef.current).slice(-500));
            }
          }

          // large print tail detection: >2 large prints in last 60s
          const now = Date.now();
          largePrintTimestampsRef.current = largePrintTimestampsRef.current.filter((t) => now - t < 60000);
          setLargePrintTail(largePrintTimestampsRef.current.length > 2);
        }
      }

      // stale detection: no tick in >500ms
      if (Date.now() - lastTickAtRef.current > 500) {
        setStale(true);
      }

      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, [largePrintThreshold]);

  // adjust visible range when window size changes
  useEffect(() => {
    const chart = chartRef.current;
    // Skip until the series has data — `setVisibleRange` throws on an empty
    // timescale. Wrapped defensively so a charting-lib edge case can never
    // bubble up as a page-level "Application error".
    if (!chart || !hasDataRef.current) return;
    const seconds = WINDOW_SECONDS[windowSize];
    const now = Math.floor(Date.now() / 1000) as UTCTimestamp;
    try {
      chart.timeScale().setVisibleRange({
        from: (now - seconds) as UTCTimestamp,
        to: now as UTCTimestamp,
      });
    } catch {
      // No data in range yet; the chart auto-fits once ticks arrive.
    }
  }, [windowSize]);

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Print Chart ({windowSize} window)</h3>
        <div className="flex items-center gap-2">
          {largePrintTail && <Badge variant="xlarge">!! Large Print Tail</Badge>}
          {stale && <Badge variant="stale">Stale Data</Badge>}
          <div className="flex items-center gap-0.5">
            <span className="font-ui text-xs text-text-muted mr-1">Zoom:</span>
            {WINDOW_OPTIONS.map((w) => (
              <button
                key={w}
                onClick={() => setWindowSize(w)}
                className={cn(
                  "font-data text-xs px-1.5 py-0.5 rounded-sm border",
                  windowSize === w
                    ? "border-info text-info bg-info/10"
                    : "border-bg-border text-text-muted hover:text-text-secondary",
                )}
              >
                {w}
              </button>
            ))}
          </div>
        </div>
      </div>
      <div className="panel-body p-0 relative">
        <div ref={containerRef} className="absolute inset-0" />
      </div>
      <div className="panel-footer flex items-center justify-between">
        <span>
          <span className="text-buy">● Buy Aggressor</span> &nbsp;
          <span className="text-sell">● Sell Aggressor</span> &nbsp;
          <span className="text-info">▲ Our Buy Fill</span> &nbsp;
          <span className="text-[#ff6699]">▼ Our Sell Fill</span>
        </span>
        <span className="flex items-center gap-1">
          Large Print Threshold:
          {LARGE_PRINT_OPTIONS.map((t) => (
            <button
              key={t}
              onClick={() => setLargePrintThreshold(t)}
              className={cn(
                "px-1 rounded-sm border",
                largePrintThreshold === t ? "border-info text-info" : "border-transparent text-text-muted hover:text-text-secondary",
              )}
            >
              {t}
            </button>
          ))}
          {base}
        </span>
      </div>
    </div>
  );
}
