/**
 * F2-05 linked candle chart: lightweight-charts candles + volume for the
 * terminal's selected symbol. History comes from the venue's public klines
 * through the terminal API; the live bar is built from the `tm_trades` feed.
 * Overlays: own paper fills as markers, position entry and open orders
 * (limit, stop = SL, reduce-only limit = TP) as price lines.
 * TERM-02: liquidity heatmap behind the candles and drawings (ChartTools).
 * TERM-04: lines of the armed alerts and "+ Alert" (Alerts).
 */
"use client";

import { useEffect, useRef, useState } from "react";
import {
  CandlestickSeries,
  HistogramSeries,
  LineStyle,
  createChart,
  createSeriesMarkers,
  type IChartApi,
  type IPriceLine,
  type ISeriesApi,
  type ISeriesMarkersPluginApi,
  type SeriesMarker,
  type Time,
  type UTCTimestamp,
} from "lightweight-charts";
import { CHART_OPTIONS, COLORS } from "@/components/charts/chartTheme";
import { useAlertTool } from "@/components/terminal/Alerts";
import { useChartTools } from "@/components/terminal/ChartTools";
import { usePositionTool } from "@/components/terminal/PositionTool";
import { decimalsOf, loadKlines, onTrades, useTmStore } from "@/lib/tmApi";
import { isWaiting, levelOf } from "@/lib/tmTicket";
import type { TmKline } from "@/types";

export const CHART_INTERVALS = ["1m", "5m", "15m", "1h", "4h"] as const;
type Interval = (typeof CHART_INTERVALS)[number];
const INTERVAL_MS: Record<Interval, number> = { "1m": 60_000, "5m": 300_000, "15m": 900_000, "1h": 3_600_000, "4h": 14_400_000 };
const INTERVAL_KEY = "mm_tm_chart_interval";

const sec = (ms: number) => Math.floor(ms / 1000) as UTCTimestamp;

function volColor(k: TmKline): string {
  return k.c >= k.o ? "rgba(61,220,132,0.35)" : "rgba(255,92,92,0.35)";
}

/** Interval of a chart widget; unknown values fall back to M1. */
export function chartInterval(v: string | undefined): Interval {
  return CHART_INTERVALS.includes(v as Interval) ? (v as Interval) : "1m";
}

/** Polls the last klines of a symbol the feed does not stream (linked chart on another symbol). */
const POLL_MS = 5_000;

interface ChartProps {
  /** Default: the feed's trading symbol. */
  symbol?: string;
  /** Controlled interval (workspace widget); default: local state in localStorage. */
  interval?: string;
  onInterval?: (v: Interval) => void;
  /** Hide the built-in header (the workspace frame draws its own). */
  bare?: boolean;
}

export function CandleChart(props: ChartProps = {}) {
  const tradingSymbol = useTmStore((s) => s.symbol);
  const symbol = props.symbol ?? tradingSymbol;
  const live = symbol === tradingSymbol;
  const instruments = useTmStore((s) => s.instruments);
  const fills = useTmStore((s) => s.fills);
  const account = useTmStore((s) => s.account);
  const [ownInterval, setIntervalState] = useState<Interval>("1m");
  const interval = props.interval === undefined ? ownInterval : chartInterval(props.interval);
  const [status, setStatus] = useState<string>("loading");

  const box = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const candles = useRef<ISeriesApi<"Candlestick"> | null>(null);
  const volume = useRef<ISeriesApi<"Histogram"> | null>(null);
  const markers = useRef<ISeriesMarkersPluginApi<Time> | null>(null);
  const lines = useRef<IPriceLine[]>([]);
  /** Last bar (live); null until history is in. */
  const last = useRef<TmKline | null>(null);

  useEffect(() => {
    if (props.interval !== undefined) return;
    try {
      const v = window.localStorage.getItem(INTERVAL_KEY) as Interval | null;
      if (v && CHART_INTERVALS.includes(v)) setIntervalState(v);
    } catch {
      /* default */
    }
  }, [props.interval]);

  const setInterval = (v: Interval) => {
    if (props.onInterval) {
      props.onInterval(v);
      return;
    }
    try {
      window.localStorage.setItem(INTERVAL_KEY, v);
    } catch {
      /* ignore */
    }
    setIntervalState(v);
  };

  // Chart lifetime.
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const chart = createChart(el, {
      ...CHART_OPTIONS,
      width: el.clientWidth,
      height: el.clientHeight,
      timeScale: { ...CHART_OPTIONS.timeScale, timeVisible: true, secondsVisible: false, rightOffset: 4 },
    });
    const c = chart.addSeries(CandlestickSeries, {
      upColor: COLORS.buy,
      downColor: COLORS.sell,
      borderVisible: false,
      wickUpColor: COLORS.buy,
      wickDownColor: COLORS.sell,
    });
    const v = chart.addSeries(HistogramSeries, { priceScaleId: "vol", priceFormat: { type: "volume" }, lastValueVisible: false, priceLineVisible: false });
    chart.priceScale("vol").applyOptions({ scaleMargins: { top: 0.82, bottom: 0 } });
    chartRef.current = chart;
    candles.current = c;
    volume.current = v;
    markers.current = createSeriesMarkers(c, []);
    const ro = new ResizeObserver(() => chart.applyOptions({ width: el.clientWidth, height: el.clientHeight }));
    ro.observe(el);
    return () => {
      ro.disconnect();
      chart.remove();
      chartRef.current = null;
      candles.current = null;
      volume.current = null;
      markers.current = null;
      lines.current = [];
    };
  }, []);

  // After the chart-lifetime effect: its effects must see the created series (R-09).
  usePositionTool(symbol, box, candles);
  // After the position tool: its mouse handler goes first. The alert tool comes before the drawings for the same reason.
  const alertTool = useAlertTool(symbol, box, chartRef, candles);
  const tools = useChartTools({ symbol, live, box, chart: chartRef, candles, lastBar: last, stepMs: INTERVAL_MS[interval] });

  // Price format follows the instrument tick.
  useEffect(() => {
    const inst = instruments.find((i) => i.symbol === symbol);
    if (!inst || !candles.current) return;
    const precision = decimalsOf(inst.tick);
    candles.current.applyOptions({ priceFormat: { type: "price", precision, minMove: Number(inst.tick) } });
  }, [symbol, instruments]);

  // History for symbol x interval, then live updates from the tape.
  useEffect(() => {
    let alive = true;
    last.current = null;
    candles.current?.setData([]);
    volume.current?.setData([]);
    setStatus("loading");
    const step = INTERVAL_MS[interval];
    void loadKlines(symbol, interval, 500).then((ks) => {
      if (!alive || !candles.current || !volume.current) return;
      if (!ks || ks.length === 0) {
        setStatus("no history");
        return;
      }
      candles.current.setData(ks.map((k) => ({ time: sec(k.t), open: k.o, high: k.h, low: k.l, close: k.c })));
      volume.current.setData(ks.map((k) => ({ time: sec(k.t), value: k.v, color: volColor(k) })));
      last.current = { ...ks[ks.length - 1] };
      chartRef.current?.timeScale().scrollToRealTime();
      setStatus("");
    });
    const draw = () => {
      const k = last.current;
      if (!k || !candles.current || !volume.current) return;
      candles.current.update({ time: sec(k.t), open: k.o, high: k.h, low: k.l, close: k.c });
      volume.current.update({ time: sec(k.t), value: k.v, color: volColor(k) });
    };
    // Not the streamed symbol: refresh the last two bars from REST.
    const poll = live
      ? undefined
      : window.setInterval(() => {
          void loadKlines(symbol, interval, 2).then((ks) => {
            if (!alive || !ks || !last.current) return;
            for (const k of ks) {
              if (k.t < last.current.t) continue;
              last.current = { ...k };
              draw();
            }
          });
        }, POLL_MS);
    const off = onTrades((sym, trades) => {
      if (!live || sym !== symbol || !candles.current || !volume.current) return;
      for (const t of trades) {
        const bar = last.current;
        if (!bar || t.liq) continue;
        const open = Math.floor(t.ts / step) * step;
        if (open < bar.t) continue;
        if (open > bar.t) last.current = { t: open, o: t.price, h: t.price, l: t.price, c: t.price, v: t.qty };
        else last.current = { ...bar, h: Math.max(bar.h, t.price), l: Math.min(bar.l, t.price), c: t.price, v: bar.v + t.qty };
      }
      draw();
    });
    return () => {
      alive = false;
      off();
      if (poll !== undefined) window.clearInterval(poll);
    };
  }, [symbol, interval, live]);

  // Own fills as markers (at the bar they fell into).
  useEffect(() => {
    const step = INTERVAL_MS[interval];
    const list: SeriesMarker<Time>[] = fills
      .filter((f) => f.symbol === symbol)
      .sort((a, b) => a.ts - b.ts)
      .map((f) => {
        const buy = f.side === "BUY";
        return {
          time: sec(Math.floor(f.ts / step) * step),
          position: buy ? "belowBar" : "aboveBar",
          shape: buy ? "arrowUp" : "arrowDown",
          color: buy ? COLORS.buy : COLORS.sell,
          text: `${buy ? "B" : "S"} ${f.qty}`,
        } satisfies SeriesMarker<Time>;
      });
    markers.current?.setMarkers(list);
  }, [fills, symbol, interval, status]);

  // Entry / order lines.
  useEffect(() => {
    const c = candles.current;
    if (!c) return;
    lines.current.forEach((l) => c.removePriceLine(l));
    lines.current = [];
    if (!account) return;
    const pos = account.positions.find((p) => p.symbol === symbol && p.qty !== 0);
    if (pos) {
      lines.current.push(
        c.createPriceLine({ price: pos.avg_entry, color: COLORS.info, lineWidth: 2, lineStyle: LineStyle.Solid, axisLabelVisible: true, title: `${pos.qty > 0 ? "LONG" : "SHORT"} ${Math.abs(pos.qty)}` }),
      );
    }
    for (const o of account.open_orders) {
      if (o.symbol !== symbol) continue;
      const stop = isWaiting(o);
      const price = levelOf(o);
      if (price === null) continue;
      const title = o.kind === "stop_limit" && stop ? "STOP LMT" : stop ? (o.reduce_only || pos ? "SL" : "STOP") : o.reduce_only ? "TP" : o.side === "BUY" ? "BUY" : "SELL";
      lines.current.push(
        c.createPriceLine({
          price,
          color: stop ? COLORS.warn : o.side === "BUY" ? COLORS.buy : COLORS.sell,
          lineWidth: 1,
          lineStyle: LineStyle.Dashed,
          axisLabelVisible: true,
          title: `${title} ${o.qty - o.filled}`,
        }),
      );
    }
  }, [account, symbol]);

  return (
    <div className="relative flex h-full min-h-0 flex-col">
      {props.bare && status && <span className="absolute right-2 top-1 z-10 text-xs text-text-muted">{status}</span>}
      <div className={props.bare ? "hidden" : "flex items-center gap-1 border-b border-bg-border px-2 py-1 text-xs font-ui"}>
        <span className="uppercase tracking-wide text-text-muted">Chart · {symbol}</span>
        <span className="flex-1" />
        {status && <span className="text-text-muted">{status}</span>}
        {CHART_INTERVALS.map((iv) => (
          <button
            key={iv}
            type="button"
            onClick={() => setInterval(iv)}
            className={iv === interval ? "rounded px-1.5 text-text-primary bg-bg-secondary" : "rounded px-1.5 text-text-muted hover:text-text-primary"}
          >
            {iv}
          </button>
        ))}
      </div>
      <div className="relative flex min-h-0 flex-1 flex-col">
        <div ref={box} className="flex-1 min-h-0" />
        {tools}
        {alertTool}
      </div>
    </div>
  );
}
