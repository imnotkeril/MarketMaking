/**
 * P&L Attribution panels (§9 Page 4). Fee analysis, cumulative fees vs realized
 * P&L, per-fill spread-capture distribution, and a daily performance table —
 * all from the session fill + P&L stores.
 */
"use client";

import { useEffect, useMemo, useRef } from "react";
import { Bar, BarChart, CartesianGrid, Cell, ResponsiveContainer, Tooltip, XAxis, YAxis } from "recharts";
import { LineSeries, createChart, type IChartApi, type ISeriesApi, type UTCTimestamp } from "lightweight-charts";
import { CHART_OPTIONS, COLORS, RC_INIT } from "@/components/charts/chartTheme";
import { useFillStore } from "@/stores/fillStore";
import type { Fill, Venue } from "@/types";
import { cn, fmtNum, fmtUsd } from "@/lib/utils";

const AXIS_TICK = { fill: "#888888", fontSize: 10, fontFamily: "var(--font-jetbrains-mono)" };
const TOOLTIP = { contentStyle: { background: "#141b26", border: "1px solid #1e2633", fontSize: 11 }, labelStyle: { color: "#aaa" } };

// --- 4.2 Fee Analysis -------------------------------------------------------

export function FeeAnalysis() {
  const fills = useFillStore((s) => s.fills);
  const { kpis, byVenue } = useMemo(() => {
    const totalFees = fills.reduce((a, f) => a + f.fee, 0);
    const gross = fills.reduce((a, f) => a + Math.max(0, f.pnl ?? 0), 0);
    const avgFee = fills.length ? totalFees / fills.length : 0;
    const venues: Venue[] = ["Binance", "Coinbase", "Kraken"];
    const byVenue = venues.map((v) => ({ venue: v, fees: fills.filter((f) => f.venue === v).reduce((a, f) => a + f.fee, 0) }));
    return {
      kpis: [
        { label: "Total Fees", value: fmtUsd(totalFees) },
        { label: "Fees % Gross", value: gross > 0 ? `${fmtNum((totalFees / gross) * 100, 1)}%` : "—" },
        { label: "Avg Fee / Fill", value: fmtUsd(avgFee) },
        { label: "Fills", value: fills.length.toLocaleString() },
      ],
      byVenue,
    };
  }, [fills]);

  return (
    <div className="panel">
      <div className="panel-header"><h3 className="panel-title">Fee Analysis</h3></div>
      <div className="panel-body flex flex-col gap-2 p-2">
        <div className="grid grid-cols-4 gap-2">
          {kpis.map((k) => (
            <div key={k.label} className="flex flex-col gap-0.5 rounded-sm border border-bg-border bg-bg-tertiary/40 px-2 py-1">
              <span className="font-ui text-[10px] uppercase tracking-wide text-text-muted">{k.label}</span>
              <span className="font-data text-base font-semibold text-text-primary">{k.value}</span>
            </div>
          ))}
        </div>
        <div className="flex-1 min-h-0">
          <ResponsiveContainer width="100%" height="100%" initialDimension={RC_INIT}>
            <BarChart data={byVenue} margin={{ top: 6, right: 6, left: 0, bottom: 0 }}>
              <CartesianGrid strokeDasharray="2 2" stroke="#141b26" vertical={false} />
              <XAxis dataKey="venue" tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} />
              <YAxis tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} width={40} />
              <Tooltip {...TOOLTIP} />
              <Bar dataKey="fees" fill={COLORS.warn} radius={[2, 2, 0, 0]} />
            </BarChart>
          </ResponsiveContainer>
        </div>
      </div>
    </div>
  );
}

// --- 4.x Cumulative Fees vs Realized P&L ------------------------------------

export function CumulativeFees() {
  const fills = useFillStore((s) => s.fills);
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const feeRef = useRef<ISeriesApi<"Line"> | null>(null);
  const pnlRef = useRef<ISeriesApi<"Line"> | null>(null);

  useEffect(() => {
    const c = containerRef.current;
    if (!c) return;
    const chart = createChart(c, { ...CHART_OPTIONS, width: c.clientWidth, height: c.clientHeight });
    feeRef.current = chart.addSeries(LineSeries, { color: COLORS.warn, lineWidth: 2, priceLineVisible: false, lastValueVisible: true, title: "fees" });
    pnlRef.current = chart.addSeries(LineSeries, { color: COLORS.buy, lineWidth: 2, priceLineVisible: false, lastValueVisible: true, title: "realized" });
    chartRef.current = chart;
    const ro = new ResizeObserver(() => chart.applyOptions({ width: c.clientWidth, height: c.clientHeight }));
    ro.observe(c);
    return () => { ro.disconnect(); chart.remove(); };
  }, []);

  useEffect(() => {
    const ordered = [...fills].reverse();
    let cumFee = 0;
    let cumPnl = 0;
    const feeData: { time: UTCTimestamp; value: number }[] = [];
    const pnlData: { time: UTCTimestamp; value: number }[] = [];
    const seen = new Set<number>();
    for (const f of ordered) {
      cumFee += f.fee;
      cumPnl += f.pnl ?? 0;
      let t = Math.floor(new Date(f.timestamp).getTime() / 1000);
      while (seen.has(t)) t++; // keep strictly increasing
      seen.add(t);
      feeData.push({ time: t as UTCTimestamp, value: cumFee });
      pnlData.push({ time: t as UTCTimestamp, value: cumPnl });
    }
    feeRef.current?.setData(feeData);
    pnlRef.current?.setData(pnlData);
    chartRef.current?.timeScale().fitContent();
  }, [fills]);

  return (
    <div className="panel">
      <div className="panel-header"><h3 className="panel-title">Cumulative Fees vs P&amp;L</h3></div>
      <div className="panel-body p-0 relative"><div ref={containerRef} className="absolute inset-0" /></div>
      <div className="panel-footer"><span className="text-warn">fees</span> vs <span className="text-buy">realized P&amp;L</span> · cumulative</div>
    </div>
  );
}

// --- 4.3 Spread Capture Distribution ---------------------------------------

export function SpreadCaptureDist() {
  const fills = useFillStore((s) => s.fills);
  const { data, clipped, withPnl } = useMemo(() => {
    const vals = fills.filter((f) => f.pnl !== null).map((f) => f.pnl as number).sort((a, b) => a - b);
    if (vals.length === 0) return { data: [], clipped: 0, withPnl: 0 };
    // Per-fill P&L is heavy-tailed (a few large losses, median ~0): a min..max
    // range puts nearly every fill in one bin. Bin p1..p99 and fold the tails
    // into the edge bins.
    const q = (p: number) => vals[Math.min(vals.length - 1, Math.floor(p * vals.length))];
    let lo = q(0.01);
    let hi = q(0.99);
    if (hi <= lo) { lo = vals[0]; hi = vals[vals.length - 1]; }
    const N = 15;
    const range = hi - lo || 1;
    const counts = new Array(N).fill(0);
    let clipped = 0;
    for (const v of vals) {
      if (v < lo || v > hi) clipped++;
      const idx = Math.max(0, Math.min(N - 1, Math.floor(((v - lo) / range) * N)));
      counts[idx]++;
    }
    const dec = range < 0.01 ? 5 : range < 0.1 ? 4 : range < 1 ? 3 : 2;
    return {
      data: counts.map((c, i) => ({ bucket: fmtNum(lo + (range * (i + 0.5)) / N, dec), count: c, mid: lo + (range * (i + 0.5)) / N })),
      clipped,
      withPnl: vals.length,
    };
  }, [fills]);

  return (
    <div className="panel">
      <div className="panel-header"><h3 className="panel-title">Spread Capture Distribution</h3><span className="font-ui text-xs text-text-muted">per-fill P&amp;L</span></div>
      <div className="panel-body p-1 relative">
        <ResponsiveContainer width="100%" height="100%" initialDimension={RC_INIT}>
          <BarChart data={data} margin={{ top: 6, right: 6, left: 0, bottom: 0 }}>
            <CartesianGrid strokeDasharray="2 2" stroke="#141b26" vertical={false} />
            <XAxis dataKey="bucket" tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} />
            <YAxis tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} width={32} />
            <Tooltip {...TOOLTIP} />
            <Bar dataKey="count" radius={[2, 2, 0, 0]}>
              {data.map((d, i) => <Cell key={i} fill={d.mid >= 0 ? COLORS.buy : COLORS.sell} />)}
            </Bar>
          </BarChart>
        </ResponsiveContainer>
      </div>
      {withPnl > 0 && (
        <div className="panel-footer">{withPnl.toLocaleString()} of {fills.length.toLocaleString()} fills have realized P&amp;L · p1–p99 range, {clipped.toLocaleString()} outliers folded into edge bins</div>
      )}
    </div>
  );
}

// --- 4.4 Daily Performance Table -------------------------------------------

export function DailyPerformanceTable() {
  const fills = useFillStore((s) => s.fills);
  const rows = useMemo(() => {
    const byDay = new Map<string, Fill[]>();
    for (const f of fills) {
      const d = new Date(f.timestamp).toISOString().slice(0, 10);
      (byDay.get(d) ?? byDay.set(d, []).get(d)!).push(f);
    }
    return Array.from(byDay.entries())
      .sort((a, b) => (a[0] < b[0] ? 1 : -1))
      .map(([date, fs]) => {
        const wp = fs.filter((f) => f.pnl !== null);
        const wins = wp.filter((f) => (f.pnl ?? 0) > 0).length;
        const fees = fs.reduce((a, f) => a + f.fee, 0);
        const net = fs.reduce((a, f) => a + (f.pnl ?? 0), 0);
        return { date, fills: fs.length, win: wp.length ? (wins / wp.length) * 100 : 0, fees, net };
      });
  }, [fills]);

  return (
    <div className="panel">
      <div className="panel-header"><h3 className="panel-title">Daily Performance</h3></div>
      <div className="panel-body p-0 overflow-auto">
        <table className="w-full font-data text-xs">
          <thead className="sticky top-0 bg-bg-secondary">
            <tr className="text-text-muted">
              <th className="text-left px-2 py-1 font-normal">Date</th>
              <th className="text-right px-2 py-1 font-normal">Fills</th>
              <th className="text-right px-2 py-1 font-normal">Win%</th>
              <th className="text-right px-2 py-1 font-normal">Fees</th>
              <th className="text-right px-2 py-1 font-normal">Net</th>
            </tr>
          </thead>
          <tbody>
            {rows.length === 0 && <tr><td colSpan={5} className="text-center text-text-muted py-3">No fills yet</td></tr>}
            {rows.map((r) => (
              <tr key={r.date} className="border-t border-bg-border">
                <td className="px-2 py-1 text-text-secondary">{r.date}</td>
                <td className="px-2 py-1 text-right">{r.fills}</td>
                <td className="px-2 py-1 text-right">{fmtNum(r.win, 0)}%</td>
                <td className="px-2 py-1 text-right text-warn">{fmtUsd(r.fees)}</td>
                <td className={cn("px-2 py-1 text-right font-semibold", r.net >= 0 ? "text-buy" : "text-sell")}>{fmtUsd(r.net)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}
