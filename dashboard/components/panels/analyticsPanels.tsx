/**
 * Strategy Analytics panels (§9 Page 2). Computed client-side from the live
 * fill + P&L stores (fillStore holds the session's fills, pnlStore the running
 * attribution). They populate as the paper session trades; with few fills the
 * charts are sparse by design. recharts for bar/scatter, lightweight-charts for
 * the rolling line, canvas for the activity heatmap.
 */
"use client";

import { useEffect, useMemo, useRef, useState } from "react";
import {
  Bar,
  BarChart,
  CartesianGrid,
  Cell,
  ComposedChart,
  Line,
  ResponsiveContainer,
  Scatter,
  ScatterChart,
  Tooltip,
  XAxis,
  YAxis,
  ZAxis,
} from "recharts";
import { LineSeries, createChart, type UTCTimestamp } from "lightweight-charts";
import { CHART_OPTIONS, COLORS, RC_INIT } from "@/components/charts/chartTheme";
import { FILLS_MAX, useFillStore } from "@/stores/fillStore";
import { usePnlStore } from "@/stores/pnlStore";
import type { Fill, Venue } from "@/types";
import { cn, fmtNum, fmtUsd } from "@/lib/utils";
import { EmptyState } from "@/components/ui/EmptyState";
import { MIN_FILLS_KPI, MIN_SHARPE_DAYS } from "@/lib/format";

const TOOLTIP = {
  contentStyle: { background: "#141b26", border: "1px solid #1e2633", fontSize: 11, fontFamily: "var(--font-jetbrains-mono)" },
  labelStyle: { color: "#aaaaaa" },
};
const AXIS_TICK = { fill: "#888888", fontSize: 10, fontFamily: "var(--font-jetbrains-mono)" };

function hourOf(ts: string): number {
  return new Date(ts).getHours();
}

/** EmptyState reason for charts built from realized per-fill P&L, or null when there is enough. */
function closedReason(fills: Fill[], min: number): string | null {
  const n = fills.reduce((a, f) => a + (f.pnl !== null ? 1 : 0), 0);
  if (n >= min) return null;
  return `No realized P&L yet: needs >= ${min} closed fills (${n} so far)`;
}

// --- 2.1 KPI Cards ----------------------------------------------------------

export function KpiCards() {
  const fills = useFillStore((s) => s.fills);
  const totalToday = useFillStore((s) => s.totalToday);
  const pnl = usePnlStore((s) => s.current);

  const k = useMemo(() => {
    const withPnl = fills.filter((f) => f.pnl !== null) as (Fill & { pnl: number })[];
    const n = withPnl.length;
    const wins = withPnl.filter((f) => f.pnl > 0);
    const grossWin = wins.reduce((a, f) => a + f.pnl, 0);
    const grossLoss = withPnl.filter((f) => f.pnl < 0).reduce((a, f) => a + f.pnl, 0);
    const avg = n ? withPnl.reduce((a, f) => a + f.pnl, 0) / n : 0;
    const mean = avg;
    const sd = n > 1 ? Math.sqrt(withPnl.reduce((a, f) => a + (f.pnl - mean) ** 2, 0) / (n - 1)) : 0;
    const sharpe = sd > 0 ? (mean / sd) * Math.sqrt(n) : 0;
    const maxFill = withPnl.reduce((m, f) => Math.max(m, Math.abs(f.pnl)), 0);
    return {
      total: fills.length,
      winRate: n ? (wins.length / n) * 100 : 0,
      avgPnl: avg,
      profitFactor: grossLoss < 0 ? grossWin / Math.abs(grossLoss) : grossWin > 0 ? Infinity : 0,
      sharpe,
      net: pnl?.net ?? 0,
      maxFill,
    };
  }, [fills, pnl]);

  // Realized per-fill P&L is null until the backend books it (S1-B05): null is "no data", never 0.
  const closed = useMemo(() => fills.filter((f) => f.pnl !== null).length, [fills]);
  const enough = closed >= MIN_FILLS_KPI;
  const need = `needs >= ${MIN_FILLS_KPI} closed fills (${closed} so far)`;
  const cards: { label: string; value: string; tone?: string; hint?: string }[] = [
    { label: "Fills Today", value: totalToday.toLocaleString(), hint: "UTC day, same as top bar" },
    enough
      ? { label: "Win Rate", value: `${fmtNum(k.winRate, 1)}%`, tone: k.winRate >= 50 ? "text-buy" : "text-sell" }
      : { label: "Win Rate", value: "-", hint: need },
    enough
      ? { label: "Avg P&L", value: fmtUsd(k.avgPnl), tone: k.avgPnl >= 0 ? "text-buy" : "text-sell" }
      : { label: "Avg P&L", value: "-", hint: need },
    enough
      ? { label: "Profit Factor", value: Number.isFinite(k.profitFactor) ? fmtNum(k.profitFactor, 2) : "∞", tone: k.profitFactor >= 1 ? "text-buy" : "text-sell" }
      : { label: "Profit Factor", value: "-", hint: need },
    { label: "Sharpe", value: "-", hint: `needs >= ${MIN_SHARPE_DAYS} days of daily P&L` },
    { label: "Net P&L", value: fmtUsd(k.net), tone: k.net > 0 ? "text-buy" : k.net < 0 ? "text-sell" : undefined },
    enough ? { label: "Max Fill P&L", value: fmtUsd(k.maxFill) } : { label: "Max Fill P&L", value: "-", hint: need },
    {
      label: "Fills In Buffer",
      value: k.total.toLocaleString(),
      hint: k.total >= FILLS_MAX ? `last 24h, capped at ${FILLS_MAX.toLocaleString()} (stats below use these)` : "last 24h (stats below use these)",
    },
  ];

  return (
    <div className="panel">
      <div className="panel-header"><h3 className="panel-title">KPI</h3></div>
      <div className="panel-body grid grid-cols-2 sm:grid-cols-4 gap-2 p-2 overflow-y-auto content-start">
        {cards.map((c) => (
          <div key={c.label} className="flex flex-col gap-0.5 rounded-sm border border-bg-border bg-bg-tertiary/40 px-2 py-1.5">
            <span className="font-ui text-[10px] uppercase tracking-wide text-text-muted">{c.label}</span>
            <span className={cn("font-data text-lg font-semibold", c.tone ?? "text-text-primary")}>{c.value}</span>
            {c.hint && <span className="font-data text-[10px] leading-tight text-text-muted">{c.hint}</span>}
          </div>
        ))}
      </div>
    </div>
  );
}

// --- 2.3 P&L by Hour --------------------------------------------------------

export function PnlByHour() {
  const fills = useFillStore((s) => s.fills);
  const data = useMemo(() => {
    const sum = new Array(24).fill(0);
    const cnt = new Array(24).fill(0);
    for (const f of fills) {
      if (f.pnl === null) continue;
      const h = hourOf(f.timestamp);
      sum[h] += f.pnl;
      cnt[h] += 1;
    }
    return sum.map((s, h) => ({ hour: `${h}`, avg: cnt[h] ? s / cnt[h] : 0, count: cnt[h] }));
  }, [fills]);

  return (
    <Frame title="P&L by Hour" empty={closedReason(fills, 1)}>
      <ResponsiveContainer width="100%" height="100%" initialDimension={RC_INIT}>
        <ComposedChart data={data} margin={{ top: 6, right: 6, left: 0, bottom: 0 }}>
          <CartesianGrid strokeDasharray="2 2" stroke="#141b26" vertical={false} />
          <XAxis dataKey="hour" tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} />
          <YAxis tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} width={36} />
          <Tooltip {...TOOLTIP} />
          <Bar dataKey="avg" radius={[2, 2, 0, 0]}>
            {data.map((d, i) => (
              <Cell key={i} fill={d.avg >= 0 ? COLORS.buy : COLORS.sell} />
            ))}
          </Bar>
          <Line dataKey="count" stroke={COLORS.info} dot={false} strokeWidth={1} yAxisId="r" />
          <YAxis yAxisId="r" orientation="right" tick={AXIS_TICK} axisLine={false} tickLine={false} width={28} />
        </ComposedChart>
      </ResponsiveContainer>
    </Frame>
  );
}

// --- 2.6 Win Rate by Fill Size ---------------------------------------------

const SIZE_BUCKETS = [
  { label: "0-0.1", lo: 0, hi: 0.1 },
  { label: "0.1-0.5", lo: 0.1, hi: 0.5 },
  { label: "0.5-1", lo: 0.5, hi: 1 },
  { label: "1-5", lo: 1, hi: 5 },
  { label: ">5", lo: 5, hi: Infinity },
];

export function WinRateBySize() {
  const fills = useFillStore((s) => s.fills);
  const data = useMemo(() => {
    return SIZE_BUCKETS.map((b) => {
      const inB = fills.filter((f) => f.pnl !== null && f.size >= b.lo && f.size < b.hi);
      const wins = inB.filter((f) => (f.pnl ?? 0) > 0).length;
      return { label: b.label, winRate: inB.length ? (wins / inB.length) * 100 : 0, count: inB.length };
    });
  }, [fills]);

  return (
    <Frame title="Win Rate by Fill Size" empty={closedReason(fills, MIN_FILLS_KPI)}>
      <ResponsiveContainer width="100%" height="100%" initialDimension={RC_INIT}>
        <BarChart data={data} margin={{ top: 6, right: 6, left: 0, bottom: 0 }}>
          <CartesianGrid strokeDasharray="2 2" stroke="#141b26" vertical={false} />
          <XAxis dataKey="label" tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} />
          <YAxis tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} width={36} domain={[0, 100]} />
          <Tooltip {...TOOLTIP} />
          <Bar dataKey="winRate" radius={[2, 2, 0, 0]}>
            {data.map((d, i) => (
              <Cell key={i} fill={d.winRate >= 50 ? COLORS.buy : COLORS.sell} />
            ))}
          </Bar>
        </BarChart>
      </ResponsiveContainer>
    </Frame>
  );
}

// --- 2.5 Venue Performance --------------------------------------------------

const VENUE_METRICS = ["Fills", "Avg P&L", "Fees", "Net P&L"] as const;
type VenueMetric = (typeof VENUE_METRICS)[number];

export function VenuePerformance() {
  const fills = useFillStore((s) => s.fills);
  const [metric, setMetric] = useState<VenueMetric>("Net P&L");
  const data = useMemo(() => {
    const venues: Venue[] = ["Binance", "Coinbase", "Kraken"];
    return venues.map((v) => {
      const vf = fills.filter((f) => f.venue === v);
      const net = vf.reduce((a, f) => a + (f.pnl ?? 0), 0);
      const fees = vf.reduce((a, f) => a + f.fee, 0);
      const val = metric === "Fills" ? vf.length : metric === "Fees" ? fees : metric === "Avg P&L" ? (vf.length ? net / vf.length : 0) : net;
      return { venue: v, value: val };
    });
  }, [fills, metric]);

  return (
    <Frame
      title="Venue Performance"
      header={
        <div className="flex gap-0.5">
          {VENUE_METRICS.map((m) => (
            <button key={m} onClick={() => setMetric(m)} className={cn("font-data text-[10px] px-1 py-0.5 rounded-sm border", metric === m ? "border-info text-info bg-info/10" : "border-bg-border text-text-muted")}>{m}</button>
          ))}
        </div>
      }
    >
      <ResponsiveContainer width="100%" height="100%" initialDimension={RC_INIT}>
        <BarChart data={data} margin={{ top: 6, right: 6, left: 0, bottom: 0 }}>
          <CartesianGrid strokeDasharray="2 2" stroke="#141b26" vertical={false} />
          <XAxis dataKey="venue" tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} />
          <YAxis tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} width={40} />
          <Tooltip {...TOOLTIP} />
          <Bar dataKey="value" radius={[2, 2, 0, 0]}>
            {data.map((d, i) => (
              <Cell key={i} fill={d.value >= 0 ? COLORS.info : COLORS.sell} />
            ))}
          </Bar>
        </BarChart>
      </ResponsiveContainer>
    </Frame>
  );
}

// --- 2.4 Fill Clustering Scatter -------------------------------------------

export function FillClustering() {
  const fills = useFillStore((s) => s.fills);
  const data = useMemo(
    () =>
      fills
        .filter((f) => f.pnl !== null)
        .map((f) => {
          const d = new Date(f.timestamp);
          return { hour: d.getHours() + d.getMinutes() / 60, size: f.size, pnl: f.pnl as number, mag: Math.abs(f.pnl as number) + 0.1 };
        }),
    [fills],
  );

  return (
    <Frame title="Fill Clustering" empty={closedReason(fills, 1)}>
      <ResponsiveContainer width="100%" height="100%" initialDimension={RC_INIT}>
        <ScatterChart margin={{ top: 6, right: 6, left: 0, bottom: 0 }}>
          <CartesianGrid strokeDasharray="2 2" stroke="#141b26" />
          <XAxis type="number" dataKey="hour" name="hour" domain={[0, 24]} tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} />
          <YAxis type="number" dataKey="size" name="size" tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} width={36} />
          <ZAxis type="number" dataKey="mag" range={[16, 120]} />
          <Tooltip {...TOOLTIP} cursor={{ strokeDasharray: "3 3" }} />
          <Scatter data={data}>
            {data.map((d, i) => (
              <Cell key={i} fill={d.pnl >= 0 ? COLORS.buy : COLORS.sell} fillOpacity={0.6} />
            ))}
          </Scatter>
        </ScatterChart>
      </ResponsiveContainer>
    </Frame>
  );
}

// --- 2.7 Rolling Sharpe -----------------------------------------------------

export function RollingSharpe() {
  const fills = useFillStore((s) => s.fills);
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<ReturnType<typeof createChart> | null>(null);
  const seriesRef = useRef<ReturnType<ReturnType<typeof createChart>["addSeries"]> | null>(null);

  useEffect(() => {
    const c = containerRef.current;
    if (!c) return;
    const chart = createChart(c, { ...CHART_OPTIONS, width: c.clientWidth, height: c.clientHeight });
    seriesRef.current = chart.addSeries(LineSeries, { color: "#ffffff", lineWidth: 2, priceLineVisible: false, lastValueVisible: true, title: "Sharpe" });
    chartRef.current = chart;
    const ro = new ResizeObserver(() => chart.applyOptions({ width: c.clientWidth, height: c.clientHeight }));
    ro.observe(c);
    return () => {
      ro.disconnect();
      chart.remove();
    };
  }, []);

  useEffect(() => {
    const ordered = [...fills].reverse().filter((f) => f.pnl !== null) as (Fill & { pnl: number })[];
    const win = 30;
    const pts: { time: UTCTimestamp; value: number }[] = [];
    for (let i = win; i <= ordered.length; i++) {
      const w = ordered.slice(i - win, i);
      const mean = w.reduce((a, f) => a + f.pnl, 0) / win;
      const sd = Math.sqrt(w.reduce((a, f) => a + (f.pnl - mean) ** 2, 0) / (win - 1)) || 1e-9;
      const sharpe = (mean / sd) * Math.sqrt(win);
      const t = Math.floor(new Date(ordered[i - 1].timestamp).getTime() / 1000) as UTCTimestamp;
      pts.push({ time: t, value: sharpe });
    }
    // dedupe times ascending
    const seen = new Map<number, number>();
    for (const p of pts) seen.set(p.time as number, p.value);
    const data = Array.from(seen.keys()).sort((a, b) => a - b).map((t) => ({ time: t as UTCTimestamp, value: seen.get(t)! }));
    seriesRef.current?.setData(data);
    chartRef.current?.timeScale().fitContent();
  }, [fills]);

  return (
    <Frame title="Rolling Sharpe (30 fills)" empty={closedReason(fills, 30)}>
      <div ref={containerRef} className="absolute inset-0" />
    </Frame>
  );
}

// --- 2.10 P&L Waterfall -----------------------------------------------------

export function PnlWaterfall() {
  const pnl = usePnlStore((s) => s.current);
  const fees = pnl?.fees_paid ?? 0;
  // Backend (risk/pnl.rs): every component is already SIGNED (negative = loss) and
  //   net = spread_capture + inventory_risk + adverse_selection,
  // because adverse_selection = realized - spread_capture - fees already contains the
  // fees. To show Fees as its own row without counting them twice, Adverse Sel. is
  // shown ex-fees (= realized - spread_capture). Then the four rows sum to Net.
  const rows = [
    { label: "Gross Spread", value: pnl?.spread_capture ?? 0 },
    { label: "Fees", value: -fees },
    { label: "Inventory", value: pnl?.inventory_risk ?? 0 },
    { label: "Adverse Sel.", value: (pnl?.adverse_selection ?? 0) + fees },
  ];
  const net = pnl?.net ?? 0;
  const maxAbs = Math.max(1e-9, ...rows.map((r) => Math.abs(r.value)), Math.abs(net));

  // Diverging bars from a centre zero line; right = profit, left = loss; 2px minimum when non-zero.
  const bar = (v: number, tone: string) => {
    const w = v === 0 ? 0 : Math.max(2, (Math.abs(v) / maxAbs) * 50);
    return (
      <div className="flex-1 h-4 relative">
        <div className="absolute top-0 bottom-0 left-1/2 w-px bg-bg-border" />
        {v !== 0 && (
          <div
            className={cn("absolute top-0 bottom-0 rounded-sm", tone)}
            style={v > 0 ? { left: "50%", width: `${w}%` } : { right: "50%", width: `${w}%` }}
          />
        )}
      </div>
    );
  };

  return (
    <div className="panel">
      <div className="panel-header"><h3 className="panel-title">P&amp;L Waterfall</h3></div>
      <div className="panel-body flex flex-col justify-center gap-2 p-3 font-data text-xs">
        {rows.map((r) => (
          <div key={r.label} className="flex items-center gap-2">
            <span className="w-28 text-text-secondary shrink-0">{r.label}</span>
            {bar(r.value, r.value >= 0 ? "bg-buy/60" : "bg-sell/60")}
            <span className={cn("w-20 text-right", r.value >= 0 ? "text-buy" : "text-sell")}>{fmtUsd(r.value)}</span>
          </div>
        ))}
        <div className="border-t border-bg-border mt-1 pt-2 flex items-center gap-2">
          <span className="w-28 text-text-primary font-semibold shrink-0">NET P&amp;L</span>
          {bar(net, "bg-info/60")}
          <span className={cn("w-20 text-right font-semibold", net >= 0 ? "text-buy" : "text-sell")}>{fmtUsd(net)}</span>
        </div>
      </div>
    </div>
  );
}

// --- 2.2 Fill Activity Heatmap (canvas) ------------------------------------

export function FillActivityHeatmap() {
  const fills = useFillStore((s) => s.fills);
  const containerRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    const container = containerRef.current;
    const canvas = canvasRef.current;
    if (!container || !canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const grid = Array.from({ length: 7 }, () => new Array(24).fill(0));
    let max = 1;
    for (const f of fills) {
      const d = new Date(f.timestamp);
      const day = (d.getDay() + 6) % 7; // Mon=0
      const h = d.getHours();
      grid[day][h] += 1;
      if (grid[day][h] > max) max = grid[day][h];
    }

    const dpr = window.devicePixelRatio || 1;
    const w = container.clientWidth;
    const h = container.clientHeight;
    canvas.width = w * dpr;
    canvas.height = h * dpr;
    canvas.style.width = `${w}px`;
    canvas.style.height = `${h}px`;
    ctx.save();
    ctx.scale(dpr, dpr);
    ctx.clearRect(0, 0, w, h);
    const padL = 30;
    const padB = 14;
    const cw = (w - padL) / 24;
    const ch = (h - padB) / 7;
    const days = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    ctx.font = "9px var(--font-jetbrains-mono), monospace";
    for (let d = 0; d < 7; d++) {
      ctx.fillStyle = "#888";
      ctx.textAlign = "left";
      ctx.fillText(days[d], 2, d * ch + ch / 2 + 3);
      for (let hr = 0; hr < 24; hr++) {
        const v = grid[d][hr] / max;
        ctx.fillStyle = v === 0 ? "#141414" : `rgba(240,166,172,${0.15 + v * 0.85})`;
        ctx.fillRect(padL + hr * cw + 0.5, d * ch + 0.5, cw - 1, ch - 1);
      }
    }
    ctx.fillStyle = "#666";
    for (let hr = 0; hr < 24; hr += 3) ctx.fillText(`${hr}`, padL + hr * cw, h - 3);
    ctx.restore();
  }, [fills]);

  return (
    <div className="panel">
      <div className="panel-header"><h3 className="panel-title">Fill Activity Heatmap</h3><span className="font-ui text-xs text-text-muted">hour × day</span></div>
      <div className="panel-body p-2 relative" ref={containerRef}>
        <canvas ref={canvasRef} className="absolute inset-2" />
      </div>
    </div>
  );
}

// shared frame for chart panels (absolute body for ResponsiveContainer/canvas)
function Frame({
  title,
  header,
  children,
  empty,
}: {
  title: string;
  header?: React.ReactNode;
  children: React.ReactNode;
  /** reason text: when set, the chart body is replaced by an EmptyState with this reason */
  empty?: string | null;
}) {
  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">{title}</h3>
        {header}
      </div>
      <div className="panel-body p-1 relative">
        {children}
        {empty && (
          <div className="absolute inset-0 z-10 bg-bg-secondary">
            <EmptyState label={empty} />
          </div>
        )}
      </div>
    </div>
  );
}
