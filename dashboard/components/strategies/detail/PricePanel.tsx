/**
 * Candles with the fills of the instance, its entry price, its resting orders
 * and the prices its strategy watches. The API of the host has no prices: the
 * candles are public klines of Binance, read by the browser. Times in UTC.
 */
"use client";

import { useEffect, useMemo, useState } from "react";
import {
  CandlestickSeries,
  LineStyle,
  createSeriesMarkers,
  type CandlestickData,
  type IChartApi,
  type IPriceLine,
  type SeriesMarker,
  type Time,
  type UTCTimestamp,
} from "lightweight-charts";
import { COLORS } from "@/components/charts/chartTheme";
import { useStHistory, type HistoryQuery } from "@/lib/stApi";
import { instrumentShort, openPositions, quantity, uptime, utcShort } from "@/lib/stFormat";
import type { StFill, StInstance, StOrder } from "@/types";
import { candleSources, fillMarks, type PriceLevel } from "./model";
import { Choice, Note, Panel } from "./parts";
import { sec, useChart } from "./useChart";

const INTERVALS = [
  { v: "1m", text: "1m" },
  { v: "5m", text: "5m" },
  { v: "15m", text: "15m" },
  { v: "1h", text: "1h" },
] as const;
type Interval = (typeof INTERVALS)[number]["v"];
const STEP_MS: Record<Interval, number> = { "1m": 60_000, "5m": 300_000, "15m": 900_000, "1h": 3_600_000 };

const CANDLES = 500;
/** Candles in sight at first. */
const IN_SIGHT = 160;
const POLL_MS = 5_000;
/** More order lines than that hide the candles. */
const MAX_LINES = 24;
/** More order lines than that carry no text: the table below has them all. */
const MAX_TITLES = 4;
/** With more marks than that they are small and carry no text. */
const MAX_TEXTS = 80;

type RawKline = [number, string, string, string, string, ...unknown[]];

async function klines(url: string, interval: Interval, limit: number): Promise<CandlestickData<UTCTimestamp>[]> {
  const r = await fetch(`${url}&interval=${interval}&limit=${limit}`, { signal: AbortSignal.timeout(10_000) });
  if (!r.ok) throw new Error(`Binance answered ${r.status}`);
  const rows = (await r.json()) as RawKline[];
  return rows.map((k) => ({ time: sec(k[0]), open: Number(k[1]), high: Number(k[2]), low: Number(k[3]), close: Number(k[4]) }));
}

function build(chart: IChartApi) {
  const candles = chart.addSeries(CandlestickSeries, {
    upColor: COLORS.buy,
    downColor: COLORS.sell,
    borderVisible: false,
    wickUpColor: COLORS.buy,
    wickDownColor: COLORS.sell,
  });
  return { candles, marks: createSeriesMarkers(candles, []) };
}

const venueOf = (instrument: string) => instrument.split(":")[0];

interface PricePanelProps {
  i: StInstance;
  /** The open ones. */
  orders: StOrder[];
  /** Prices the strategy watches; only strategies with one instrument have them. */
  levels: PriceLevel[];
  className?: string;
}

export function PricePanel({ i, orders, levels, className }: PricePanelProps) {
  const names = i.instruments.join(",");
  const sources = useMemo(() => candleSources(names.split(",")), [names]);
  const [chosen, setChosen] = useState<string | null>(null);
  const source = sources.find((s) => s.key === chosen) ?? sources[0] ?? null;
  const url = source?.url ?? null;
  const [interval, setIntervalOf] = useState<Interval>("5m");
  const step = STEP_MS[interval];
  const { box, made } = useChart(build);
  const [loaded, setLoaded] = useState<{ of: string; ready: boolean; error: string | null } | null>(null);

  const query = useMemo<HistoryQuery<StFill>>(
    () => ({ kind: "fills", spanMs: step * CANDLES, fromNewest: false, pageSize: 1_000, maxPages: 5, everyMs: POLL_MS, key: (f) => f.id }),
    [step],
  );
  const { rows: fills, complete, loading, error } = useStHistory(i.id, query);

  // The candles of the whole span once, then those since the last one.
  useEffect(() => {
    if (!made || url === null) return;
    const of = `${url}${interval}`;
    const series = made.series.candles;
    let alive = true;
    let timer: number | undefined;
    let last: number | null = null;
    series.setData([]);
    const run = async () => {
      try {
        const missed = last === null ? CANDLES : Math.ceil((Date.now() - last * 1000) / STEP_MS[interval]) + 1;
        const bars = await klines(url, interval, Math.min(CANDLES, Math.max(2, missed)));
        if (!alive) return;
        if (last === null || missed >= CANDLES) {
          const close = bars[bars.length - 1]?.close ?? 0;
          const precision = close >= 10 ? 2 : close >= 1 ? 4 : 6;
          series.applyOptions({ priceFormat: { type: "price", precision, minMove: 10 ** -precision } });
          series.setData(bars);
          made.chart.timeScale().setVisibleLogicalRange({ from: bars.length - IN_SIGHT, to: bars.length + 3 });
        } else {
          for (const b of bars) if (b.time >= last) series.update(b);
        }
        last = bars[bars.length - 1]?.time ?? last;
        setLoaded({ of, ready: last !== null, error: last === null ? "Binance has no candles for it" : null });
      } catch (e) {
        if (alive) setLoaded({ of, ready: last !== null, error: e instanceof Error ? e.message : "no answer" });
      }
      if (alive) timer = window.setTimeout(() => void run(), POLL_MS);
    };
    void run();
    return () => {
      alive = false;
      window.clearTimeout(timer);
    };
  }, [made, url, interval]);

  const state = loaded !== null && loaded.of === `${url}${interval}` ? loaded : null;
  const ready = state?.ready ?? false;
  const own = useMemo(() => (source ? fills.filter((f) => source.instruments.includes(f.instrument)) : []), [fills, source]);

  useEffect(() => {
    if (!made) return;
    const marks = ready ? fillMarks(own, step) : [];
    const dense = marks.length > MAX_TEXTS;
    made.series.marks.setMarkers(
      marks.map((m): SeriesMarker<Time> => {
        const buy = m.side === "BUY";
        return {
          time: sec(m.t),
          position: buy ? "belowBar" : "aboveBar",
          shape: buy ? "arrowUp" : "arrowDown",
          color: buy ? COLORS.buy : COLORS.sell,
          size: dense ? 0.4 : 1,
          text: dense ? undefined : m.fills > 1 ? `${m.fills}x` : quantity(m.qty),
        };
      }),
    );
  }, [made, own, step, ready]);

  const positions = i.positions;
  useEffect(() => {
    if (!made || !source || !ready) return;
    const series = made.series.candles;
    const lines: IPriceLine[] = [];
    const add = (price: number | null, title: string, color: string, lineStyle: LineStyle) => {
      if (price !== null && price > 0) lines.push(series.createPriceLine({ price, title, color, lineStyle, lineWidth: 1, axisLabelVisible: true }));
    };
    const here = (x: { instrument: string }) => source.instruments.includes(x.instrument);
    for (const p of openPositions(positions).filter(here)) {
      const venue = source.instruments.length > 1 ? ` ${venueOf(p.instrument)}` : "";
      add(p.avg_entry, `${p.qty > 0 ? "long" : "short"} ${quantity(Math.abs(p.qty))}${venue}`, COLORS.info, LineStyle.Solid);
    }
    const resting = orders.filter(here).slice(0, MAX_LINES);
    // A stop or target that already rests is drawn as its order.
    for (const l of levels) if (!resting.some((o) => (o.trigger ?? o.price) === l.price)) add(l.price, l.label, COLORS[l.tone], LineStyle.Dotted);
    for (const o of resting) {
      const stop = o.trigger !== null;
      const title = resting.length > MAX_TITLES ? "" : `${stop ? "stop " : ""}${o.side.toLowerCase()} ${quantity(o.qty - o.filled)}`;
      add(o.trigger ?? o.price, title, stop ? COLORS.warn : o.side === "BUY" ? COLORS.buy : COLORS.sell, LineStyle.Dashed);
    }
    return () => {
      try {
        lines.forEach((l) => series.removePriceLine(l));
      } catch {
        /* the chart went first, with all its lines */
      }
    };
  }, [made, source, ready, positions, orders, levels]);

  const oldest = fills[fills.length - 1];
  const several = source !== null && source.instruments.length > 1;
  return (
    <Panel
      title="Price and fills"
      className={className}
      bodyClass="relative min-h-[340px] !p-0"
      aside={
        <div className="flex flex-wrap items-center gap-2">
          {sources.length > 1 && source ? (
            <Choice label="Instrument" value={source.key} options={sources.map((s) => ({ v: s.key, text: s.label }))} onChange={setChosen} />
          ) : (
            <span className="font-data text-xs text-text-secondary">{source?.label}</span>
          )}
          <Choice label="Length of a candle" value={interval} options={INTERVALS} onChange={setIntervalOf} />
        </div>
      }
      footer={
        <span className="flex flex-wrap gap-x-4 gap-y-0.5">
          {!loading && (
            <span>
              {own.length.toLocaleString("en-US")} fills in the last {uptime((step * CANDLES) / 1000)}
            </span>
          )}
          {several && source && <span>Candles of Binance, fills of {source.instruments.map(venueOf).join(", ")}</span>}
          {!loading && !complete && !error && oldest && <span className="text-warn">Fills before {utcShort(oldest.ts)} are not drawn</span>}
          {error && <span className="text-warn">Fills not refreshed: {error}</span>}
          {state?.error && ready && <span className="text-warn">Candles not refreshed: {state.error}</span>}
        </span>
      }
    >
      <div ref={box} className="absolute inset-0" />
      {!ready && (
        <div className="absolute inset-0 z-10 flex items-center justify-center bg-bg-secondary">
          <Note tone={state?.error ? "warn" : "neutral"}>
            {!source
              ? `No candles for ${i.instruments.map(instrumentShort).join(", ") || "this instance"}.`
              : state?.error
                ? `No candles: ${state.error}. Trying again every 5 seconds.`
                : "Loading the candles"}
          </Note>
        </div>
      )}
    </Panel>
  );
}
