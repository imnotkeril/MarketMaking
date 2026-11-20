/**
 * Price Chart — a plain candlestick chart of the active asset with a timeframe
 * switcher (1m/5m/15m/1h/4h), TradingView-style (lightweight-charts): pan, zoom,
 * crosshair. Candles come from Binance public klines (real history), and the
 * last candle is polled so it updates live. Distinct from the Print Chart, which
 * is the bot's microstructure tape view.
 */
"use client";

import { useEffect, useRef, useState } from "react";
import {
  CandlestickSeries,
  createChart,
  type CandlestickData,
  type IChartApi,
  type ISeriesApi,
  type UTCTimestamp,
} from "lightweight-charts";
import { CHART_OPTIONS, COLORS } from "@/components/charts/chartTheme";
import { usePairStore } from "@/stores/pairStore";

const TFS = ["1m", "5m", "15m", "1h", "4h"] as const;
type Tf = (typeof TFS)[number];

type RawKline = [number, string, string, string, string, ...unknown[]];

function toCandle(k: RawKline): CandlestickData {
  return {
    time: (k[0] / 1000) as UTCTimestamp,
    open: parseFloat(k[1]),
    high: parseFloat(k[2]),
    low: parseFloat(k[3]),
    close: parseFloat(k[4]),
  };
}

async function fetchKlines(symbol: string, interval: Tf, limit: number): Promise<CandlestickData[]> {
  const url = `https://api.binance.com/api/v3/klines?symbol=${symbol}&interval=${interval}&limit=${limit}`;
  const resp = await fetch(url);
  if (!resp.ok) throw new Error(`klines ${resp.status}`);
  const raw = (await resp.json()) as RawKline[];
  return raw.map(toCandle);
}

export function PriceChart() {
  const symbol = usePairStore((s) => s.selected.symbol).replace("/", "");
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const seriesRef = useRef<ISeriesApi<"Candlestick"> | null>(null);
  const [tf, setTf] = useState<Tf>("1m");
  const [err, setErr] = useState<string | null>(null);

  // create chart once
  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const chart = createChart(container, {
      ...CHART_OPTIONS,
      width: container.clientWidth,
      height: container.clientHeight,
    });
    const series = chart.addSeries(CandlestickSeries, {
      upColor: COLORS.buy,
      downColor: COLORS.sell,
      borderVisible: false,
      wickUpColor: COLORS.buy,
      wickDownColor: COLORS.sell,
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

  // load history + poll last candle on symbol/tf change
  useEffect(() => {
    let cancelled = false;
    const series = seriesRef.current;
    if (!series) return;

    fetchKlines(symbol, tf, 500)
      .then((candles) => {
        if (cancelled) return;
        series.setData(candles);
        chartRef.current?.timeScale().fitContent();
        setErr(null);
      })
      .catch((e) => {
        if (!cancelled) setErr(String(e));
      });

    // live-ish: refresh the last couple of candles every 5s
    const poll = setInterval(() => {
      fetchKlines(symbol, tf, 2)
        .then((candles) => {
          if (cancelled) return;
          for (const c of candles) series.update(c);
        })
        .catch(() => {});
    }, 5000);

    return () => {
      cancelled = true;
      clearInterval(poll);
    };
  }, [symbol, tf]);

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Price — {symbol}</h3>
        <div className="flex items-center gap-0.5">
          {TFS.map((t) => (
            <button
              key={t}
              onClick={() => setTf(t)}
              className={
                "font-data text-xs px-1.5 py-0.5 rounded-sm border " +
                (tf === t ? "border-info text-info bg-info/10" : "border-bg-border text-text-muted hover:text-text-secondary")
              }
            >
              {t}
            </button>
          ))}
        </div>
      </div>
      <div className="panel-body p-0 relative">
        <div ref={containerRef} className="absolute inset-0" />
        {err && (
          <div className="absolute inset-0 flex items-center justify-center text-text-muted font-ui text-xs">
            Binance klines unavailable ({err})
          </div>
        )}
      </div>
    </div>
  );
}
