/**
 * Microstructure Analysis panels (§9 Page 3). Computed client-side from live
 * stores (signals, market tape, regime, fills) plus public spot tickers for the
 * cross-venue view. Some spec panels need server-side fill history (post-fill
 * price paths); those are approximated from session data and noted.
 */
"use client";

import { useEffect, useMemo, useRef, useState } from "react";
import { Bar, BarChart, CartesianGrid, Cell, ReferenceLine, ResponsiveContainer, Tooltip, XAxis, YAxis } from "recharts";
import { BaselineSeries, LineSeries, createChart, type IChartApi, type ISeriesApi, type UTCTimestamp } from "lightweight-charts";
import { CHART_OPTIONS, COLORS, RC_INIT } from "@/components/charts/chartTheme";
import { useSignalStore } from "@/stores/signalStore";
import { useMarketStore } from "@/stores/marketStore";
import { useRegimeStore } from "@/stores/regimeStore";
import { useFillStore } from "@/stores/fillStore";
import { usePairStore } from "@/stores/pairStore";
import type { Regime, SignalState, Venue } from "@/types";
import { fmtNum } from "@/lib/utils";

const AXIS_TICK = { fill: "#888888", fontSize: 10, fontFamily: "var(--font-jetbrains-mono)" };
const TOOLTIP = { contentStyle: { background: "#141b26", border: "1px solid #1e2633", fontSize: 11 }, labelStyle: { color: "#aaa" } };
const REGIMES: Regime[] = ["Ranging", "Trending", "Chaotic"];
const REGIME_COLOR: Record<string, string> = { Ranging: "#a78bfa", Trending: COLORS.buy, Chaotic: COLORS.sell };

function Frame({ title, header, children }: { title: string; header?: React.ReactNode; children: React.ReactNode }) {
  return (
    <div className="panel">
      <div className="panel-header"><h3 className="panel-title">{title}</h3>{header}</div>
      <div className="panel-body p-1 relative">{children}</div>
    </div>
  );
}

/**
 * Seed a chart from the backfilled signal history (same store Page 1/5 use,
 * filled by backfillStores on connect). Runs once, as soon as >1 row exists;
 * live updates then append after it.
 */
function useSignalSeed(apply: (rows: SignalState[]) => void) {
  useEffect(() => {
    let done = false;
    const seed = () => {
      if (done) return;
      const h = useSignalStore.getState().history;
      if (h.length > 1) {
        done = true;
        apply(h);
      }
    };
    seed();
    return useSignalStore.subscribe(seed);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
}

const secOf = (s: SignalState) => Math.floor(new Date(s.timestamp).getTime() / 1000);

// --- 3.2 OFI Analysis: OFI rolling + price overlay --------------------------

export function OfiAnalysis() {
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const ofiRef = useRef<ISeriesApi<"Baseline"> | null>(null);
  const priceRef = useRef<ISeriesApi<"Line"> | null>(null);
  const lastSec = useRef(-1);

  useEffect(() => {
    const c = containerRef.current;
    if (!c) return;
    const chart = createChart(c, { ...CHART_OPTIONS, width: c.clientWidth, height: c.clientHeight });
    ofiRef.current = chart.addSeries(BaselineSeries, { baseValue: { type: "price", price: 0 }, topLineColor: COLORS.buy, bottomLineColor: COLORS.sell, lineWidth: 2, priceLineVisible: false, lastValueVisible: false });
    priceRef.current = chart.addSeries(LineSeries, { color: "rgba(170,170,170,0.7)", lineWidth: 1, priceLineVisible: false, lastValueVisible: true, priceScaleId: "price", title: "mid" });
    chart.priceScale("price").applyOptions({ scaleMargins: { top: 0.1, bottom: 0.1 } });
    chartRef.current = chart;
    const ro = new ResizeObserver(() => chart.applyOptions({ width: c.clientWidth, height: c.clientHeight }));
    ro.observe(c);
    return () => { ro.disconnect(); chart.remove(); };
  }, []);

  // the signals table has no mid series, so only OFI is backfilled (mid is live)
  useSignalSeed((rows) => {
    ofiRef.current?.setData(rows.map((r) => ({ time: secOf(r) as UTCTimestamp, value: r.ofi })));
    chartRef.current?.timeScale().fitContent();
  });

  useEffect(() => {
    let raf: number;
    const loop = () => {
      const sec = Math.floor(Date.now() / 1000);
      if (sec !== lastSec.current) {
        lastSec.current = sec;
        const ofi = useSignalStore.getState().current?.ofi;
        const mid = useMarketStore.getState().lastTick?.mid;
        const t = sec as UTCTimestamp;
        if (typeof ofi === "number") ofiRef.current?.update({ time: t, value: ofi });
        if (typeof mid === "number" && mid > 0) priceRef.current?.update({ time: t, value: mid });
      }
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, []);

  return (
    <Frame title="OFI Analysis" header={<span className="font-data text-xs text-text-muted">OFI vs mid</span>}>
      <div ref={containerRef} className="absolute inset-0" />
    </Frame>
  );
}

// --- 3.3 Cumulative Delta Extended: delta + acceleration --------------------

export function CumDeltaExtended() {
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const deltaRef = useRef<ISeriesApi<"Baseline"> | null>(null);
  const accelRef = useRef<ISeriesApi<"Line"> | null>(null);
  const lastSec = useRef(-1);
  const prevDelta = useRef<number | null>(null);

  useEffect(() => {
    const c = containerRef.current;
    if (!c) return;
    const chart = createChart(c, { ...CHART_OPTIONS, width: c.clientWidth, height: c.clientHeight });
    deltaRef.current = chart.addSeries(BaselineSeries, { baseValue: { type: "price", price: 0 }, topLineColor: COLORS.buy, bottomLineColor: COLORS.sell, lineWidth: 2, priceLineVisible: false, lastValueVisible: false });
    accelRef.current = chart.addSeries(LineSeries, { color: COLORS.warn, lineWidth: 1, priceLineVisible: false, lastValueVisible: false, priceScaleId: "accel" });
    chart.priceScale("accel").applyOptions({ scaleMargins: { top: 0.2, bottom: 0.2 } });
    chartRef.current = chart;
    const ro = new ResizeObserver(() => chart.applyOptions({ width: c.clientWidth, height: c.clientHeight }));
    ro.observe(c);
    return () => { ro.disconnect(); chart.remove(); };
  }, []);

  useSignalSeed((rows) => {
    deltaRef.current?.setData(rows.map((r) => ({ time: secOf(r) as UTCTimestamp, value: r.cum_delta })));
    // acceleration per second (history rows are bucketed, so divide by the gap)
    const accel: { time: UTCTimestamp; value: number }[] = [];
    for (let i = 1; i < rows.length; i++) {
      const dt = secOf(rows[i]) - secOf(rows[i - 1]);
      if (dt > 0) accel.push({ time: secOf(rows[i]) as UTCTimestamp, value: (rows[i].cum_delta - rows[i - 1].cum_delta) / dt });
    }
    accelRef.current?.setData(accel);
    chartRef.current?.timeScale().fitContent();
  });

  useEffect(() => {
    let raf: number;
    const loop = () => {
      const sec = Math.floor(Date.now() / 1000);
      if (sec !== lastSec.current) {
        lastSec.current = sec;
        const cd = useMarketStore.getState().lastTick?.cum_delta;
        if (typeof cd === "number") {
          const t = sec as UTCTimestamp;
          deltaRef.current?.update({ time: t, value: cd });
          if (prevDelta.current !== null) accelRef.current?.update({ time: t, value: cd - prevDelta.current });
          prevDelta.current = cd;
        }
      }
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, []);

  return (
    <Frame title="Cumulative Delta Extended" header={<span className="font-data text-xs text-text-muted">delta + accel</span>}>
      <div ref={containerRef} className="absolute inset-0" />
    </Frame>
  );
}

// --- 3.4 Regime Transition Analysis: matrix + duration ----------------------

export function RegimeTransition() {
  const history = useRegimeStore((s) => s.history);
  const { matrix, durations } = useMemo(() => {
    const m: Record<string, Record<string, number>> = {};
    for (const a of REGIMES) m[a] = { Ranging: 0, Trending: 0, Chaotic: 0 };
    const dur: Record<string, number[]> = { Ranging: [], Trending: [], Chaotic: [] };
    // events may repeat the same regime (prob updates): a transition is a regime change,
    // a duration is the time from entering a regime to leaving it (seconds)
    let runStart = history.length ? new Date(history[0].timestamp).getTime() : 0;
    for (let i = 1; i < history.length; i++) {
      const prev = history[i - 1].regime;
      const cur = history[i].regime;
      if (prev !== cur) {
        const t = new Date(history[i].timestamp).getTime();
        m[prev][cur] = (m[prev][cur] ?? 0) + 1;
        dur[prev].push((t - runStart) / 1000);
        runStart = t;
      }
    }
    return { matrix: m, durations: dur };
  }, [history]);

  const rowTotal = (r: string) => REGIMES.reduce((a, c) => a + matrix[r][c], 0);

  return (
    <div className="panel">
      <div className="panel-header"><h3 className="panel-title">Regime Transitions</h3></div>
      <div className="panel-body flex flex-col gap-3 p-3 font-data text-xs">
        <div>
          <div className="text-text-muted mb-1 text-[10px] uppercase tracking-wide">Transition probability (from → to)</div>
          <table className="w-full border-collapse">
            <thead>
              <tr><th className="text-left text-text-muted font-normal"></th>{REGIMES.map((r) => <th key={r} className="text-center" style={{ color: REGIME_COLOR[r] }}>{r.slice(0, 4)}</th>)}</tr>
            </thead>
            <tbody>
              {REGIMES.map((from) => {
                const tot = rowTotal(from) || 1;
                return (
                  <tr key={from}>
                    <td style={{ color: REGIME_COLOR[from] }}>{from.slice(0, 4)}</td>
                    {REGIMES.map((to) => {
                      const p = matrix[from][to] / tot;
                      return <td key={to} className="text-center" style={{ background: `rgba(240,166,172,${p * 0.5})`, color: p > 0.4 ? "#fff" : "#888" }}>{(p * 100).toFixed(0)}%</td>;
                    })}
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
        <div>
          <div className="text-text-muted mb-1 text-[10px] uppercase tracking-wide">Avg duration (min)</div>
          <div className="flex gap-3">
            {REGIMES.map((r) => {
              const d = durations[r];
              const avg = d.length ? d.reduce((a, c) => a + c, 0) / d.length : 0;
              return <span key={r} style={{ color: REGIME_COLOR[r] }}>{r.slice(0, 4)}: {fmtNum(avg / 60, 1)}</span>;
            })}
          </div>
        </div>
      </div>
    </div>
  );
}

// --- 3.5 Trade Autocorrelation (ACF of trade signs) -------------------------

export function TradeAutocorrelation() {
  const tape = useMarketStore((s) => s.tape);
  const { data, ci } = useMemo(() => {
    const signs = [...tape].reverse().map((t) => (t.side === "Buy" ? 1 : -1));
    const n = signs.length;
    const mean = n ? signs.reduce((a, c) => a + c, 0) / n : 0;
    const denom = signs.reduce((a, c) => a + (c - mean) ** 2, 0) || 1;
    const acf: { lag: string; v: number }[] = [];
    for (let k = 1; k <= 20; k++) {
      let num = 0;
      for (let i = 0; i < n - k; i++) num += (signs[i] - mean) * (signs[i + k] - mean);
      acf.push({ lag: `${k}`, v: num / denom });
    }
    return { data: acf, ci: n > 0 ? 1.96 / Math.sqrt(n) : 0 };
  }, [tape]);

  return (
    <Frame title="Trade Autocorrelation" header={<span className="font-data text-xs text-text-muted">ACF lag 1-20</span>}>
      <ResponsiveContainer width="100%" height="100%" initialDimension={RC_INIT}>
        <BarChart data={data} margin={{ top: 6, right: 6, left: 0, bottom: 0 }}>
          <CartesianGrid strokeDasharray="2 2" stroke="#141b26" vertical={false} />
          <XAxis dataKey="lag" tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} />
          <YAxis tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} width={36} domain={[-1, 1]} />
          <Tooltip {...TOOLTIP} />
          <ReferenceLine y={ci} stroke={COLORS.warn} strokeDasharray="3 3" />
          <ReferenceLine y={-ci} stroke={COLORS.warn} strokeDasharray="3 3" />
          <Bar dataKey="v" radius={[2, 2, 0, 0]}>
            {data.map((d, i) => <Cell key={i} fill={Math.abs(d.v) > ci ? COLORS.info : "#445"} />)}
          </Bar>
        </BarChart>
      </ResponsiveContainer>
    </Frame>
  );
}

// --- 3.6 Cross-Venue Price Divergence (Binance vs Coinbase spot) ------------

export function CrossVenueDivergence() {
  const pair = usePairStore((s) => s.selected.symbol);
  const base = pair.split("/")[0];
  const binSymbol = pair.replace("/", "");
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const seriesRef = useRef<ISeriesApi<"Baseline"> | null>(null);
  const [err, setErr] = useState<string | null>(null);

  useEffect(() => {
    const c = containerRef.current;
    if (!c) return;
    const chart = createChart(c, { ...CHART_OPTIONS, width: c.clientWidth, height: c.clientHeight });
    seriesRef.current = chart.addSeries(BaselineSeries, { baseValue: { type: "price", price: 0 }, topLineColor: COLORS.buy, bottomLineColor: COLORS.sell, lineWidth: 2, priceLineVisible: false, lastValueVisible: true });
    chartRef.current = chart;
    const ro = new ResizeObserver(() => chart.applyOptions({ width: c.clientWidth, height: c.clientHeight }));
    ro.observe(c);
    return () => { ro.disconnect(); chart.remove(); };
  }, []);

  useEffect(() => {
    let cancelled = false;
    const poll = async () => {
      try {
        const [binR, cbR] = await Promise.all([
          fetch(`https://api.binance.com/api/v3/ticker/price?symbol=${binSymbol}`),
          fetch(`https://api.exchange.coinbase.com/products/${base}-USD/ticker`),
        ]);
        if (!binR.ok || !cbR.ok) throw new Error("ticker");
        const bin = parseFloat((await binR.json()).price);
        const cb = parseFloat((await cbR.json()).price);
        if (cancelled) return;
        setErr(null);
        const bps = cb > 0 ? ((bin - cb) / cb) * 1e4 : 0;
        seriesRef.current?.update({ time: Math.floor(Date.now() / 1000) as UTCTimestamp, value: bps });
      } catch (e) {
        if (!cancelled) setErr(String(e));
      }
    };
    poll();
    const id = setInterval(poll, 3000);
    return () => { cancelled = true; clearInterval(id); };
  }, [base, binSymbol]);

  return (
    <Frame title="Cross-Venue Divergence" header={<span className="font-data text-xs text-text-muted">Binance − Coinbase (bps)</span>}>
      <div ref={containerRef} className="absolute inset-0" />
      {err && <div className="absolute inset-0 flex items-center justify-center text-text-muted font-ui text-xs">Spot API unavailable ({err})</div>}
    </Frame>
  );
}

// --- 3.1 Adverse Selection (proxy by venue) ---------------------------------

export function AdverseSelection() {
  const fills = useFillStore((s) => s.fills);
  const data = useMemo(() => {
    const venues: Venue[] = ["Binance", "Coinbase", "Kraken"];
    return venues.map((v) => {
      const vf = fills.filter((f) => f.venue === v && f.pnl !== null);
      const adverse = vf.filter((f) => (f.pnl ?? 0) < 0).length;
      return { venue: v, pct: vf.length ? (adverse / vf.length) * 100 : 0 };
    });
  }, [fills]);

  return (
    <Frame title="Adverse Selection (by venue)" header={<span className="font-data text-xs text-text-muted">% losing fills</span>}>
      <ResponsiveContainer width="100%" height="100%" initialDimension={RC_INIT}>
        <BarChart data={data} margin={{ top: 6, right: 6, left: 0, bottom: 0 }}>
          <CartesianGrid strokeDasharray="2 2" stroke="#141b26" vertical={false} />
          <XAxis dataKey="venue" tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} />
          <YAxis tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} width={36} domain={[0, 100]} />
          <Tooltip {...TOOLTIP} />
          <Bar dataKey="pct" radius={[2, 2, 0, 0]}>
            {data.map((d, i) => <Cell key={i} fill={d.pct > 50 ? COLORS.sell : COLORS.warn} />)}
          </Bar>
        </BarChart>
      </ResponsiveContainer>
    </Frame>
  );
}
