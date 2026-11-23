/**
 * F-05 microstructure panels: markout curve (mean bps vs horizon, per venue)
 * and the adverse-share KPI vs the 10 % goal.
 */
"use client";

import { useMemo, useState } from "react";
import { CartesianGrid, Legend, Line, LineChart, ReferenceLine, ResponsiveContainer, Tooltip, XAxis, YAxis, type TooltipContentProps } from "recharts";
import { COLORS, RC_INIT } from "@/components/charts/chartTheme";
import { EmptyState } from "@/components/ui/EmptyState";
import { Segmented, WINDOW_OPTIONS } from "@/components/pnl/EdgeWaterfall";
import { useAttribution, useMarkouts, type Window } from "@/lib/markoutApi";
import { cn, fmtBps } from "@/lib/utils";
import type { MarkoutPoint } from "@/types";

const AXIS_TICK = { fill: "#888888", fontSize: 10, fontFamily: "var(--font-jetbrains-mono)" };
const HORIZONS = [1, 5, 30, 60] as const;
type Side = "all" | "Buy" | "Sell";
type SeriesKey = "all" | "Binance" | "Coinbase" | "Kraken";
const SERIES: { key: SeriesKey; color: string; width: number }[] = [
  { key: "all", color: "#e8eaf0", width: 2.5 },
  { key: "Binance", color: COLORS.warn, width: 1.5 },
  { key: "Coinbase", color: COLORS.info, width: 1.5 },
  { key: "Kraken", color: "#a78bfa", width: 1.5 },
];
const SIDE_OPTIONS: { v: Side; text: string }[] = [
  { v: "all", text: "All" },
  { v: "Buy", text: "Buy" },
  { v: "Sell", text: "Sell" },
];

type Row = { h: string } & Partial<Record<SeriesKey, number>> & Partial<Record<`n_${SeriesKey}`, number>>;

function buildRows(points: MarkoutPoint[] | null | undefined, side: Side): Row[] {
  const pts = points ?? []; // a venue with no fills has no slice; the whole curve may have none
  return HORIZONS.map((h) => {
    const row: Row = { h: `${h}s` };
    for (const s of SERIES) {
      const p = pts.find((x) => x.horizon_s === h && x.venue === s.key && x.side === side);
      if (p) {
        row[s.key] = p.mean_bps;
        row[`n_${s.key}`] = p.count;
      }
    }
    return row;
  });
}

function CurveTooltip({ active, payload, label }: TooltipContentProps) {
  if (!active || !payload?.length) return null;
  const row = payload[0].payload as Row;
  return (
    <div className="rounded-sm border border-bg-border bg-bg-tertiary px-2 py-1 font-data text-[11px]">
      <div className="mb-0.5 text-text-secondary">horizon {label}</div>
      {SERIES.filter((s) => row[s.key] !== undefined).map((s) => (
        <div key={s.key} className="flex justify-between gap-3">
          <span style={{ color: s.color }}>{s.key === "all" ? "All venues" : s.key}</span>
          <span className="text-text-primary">
            {fmtBps(row[s.key] as number, 2)} <span className="text-text-muted">n={row[`n_${s.key}`]}</span>
          </span>
        </div>
      ))}
    </div>
  );
}

export function MarkoutCurve() {
  const [win, setWin] = useState<Window>("24h");
  const [side, setSide] = useState<Side>("all");
  const { data, loading } = useMarkouts(win);
  const rows = useMemo(() => buildRows(data?.points, side), [data, side]);
  const present = SERIES.filter((s) => rows.some((r) => r[s.key] !== undefined));

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Markout Curve</h3>
        <div className="flex items-center gap-2">
          <Segmented label="Side" value={side} onChange={setSide} options={SIDE_OPTIONS} />
          <Segmented label="Window" value={win} onChange={setWin} options={WINDOW_OPTIONS} />
        </div>
      </div>
      <div className="panel-body relative flex flex-col p-1">
        {!data || present.length === 0 ? (
          <EmptyState
            label={
              !data
                ? loading
                  ? "Loading markouts…"
                  : "Markouts unavailable (no history DB or request failed)"
                : `No ${side === "all" ? "" : `${side} `}markouts in the last ${win} (they appear 1-60 s after a fill)`
            }
          />
        ) : (
          <>
            <div className="min-h-0 flex-1">
              <ResponsiveContainer width="100%" height="100%" initialDimension={RC_INIT}>
                <LineChart data={rows} margin={{ top: 8, right: 14, left: 0, bottom: 0 }}>
                  <CartesianGrid strokeDasharray="2 2" stroke="#141b26" vertical={false} />
                  <XAxis dataKey="h" tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} />
                  <YAxis tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} width={44} domain={["auto", "auto"]} />
                  <ReferenceLine y={0} stroke="#5d6878" strokeDasharray="4 3" />
                  <Tooltip content={CurveTooltip} />
                  <Legend iconType="plainline" wrapperStyle={{ fontSize: 10, fontFamily: "var(--font-jetbrains-mono)" }} />
                  {present.map((s) => (
                    <Line
                      key={s.key}
                      type="monotone"
                      dataKey={s.key}
                      name={s.key === "all" ? "All" : s.key}
                      stroke={s.color}
                      strokeWidth={s.width}
                      dot={{ r: 2.5 }}
                      connectNulls
                      isAnimationActive={false}
                    />
                  ))}
                </LineChart>
              </ResponsiveContainer>
            </div>
            <div className="px-2 pb-1 font-data text-[11px] text-text-muted">
              mean markout, bps (positive = good for us) · {data.fills.toLocaleString()} fills · hover for counts
            </div>
          </>
        )}
      </div>
    </div>
  );
}

export function AdverseShareKpi() {
  const [win, setWin] = useState<Window>("24h");
  const { data: a, loading } = useAttribution(win);

  let body: React.ReactNode;
  if (!a) {
    body = <EmptyState label={loading ? "Loading…" : "Attribution unavailable"} />;
  } else {
    const share = a.adverse_share;
    const goal = a.adverse_share_goal;
    const over = share !== null && share > goal;
    const reason =
      a.fills === 0
        ? `no fills in the last ${win}`
        : a.fills_with_edge === 0
          ? "no fill has a reference mid yet"
          : "edge is not positive, so the share is undefined";
    // Bar scale: 0 .. 2x goal, marker at the goal (50 %).
    const fillPct = share === null ? 0 : Math.min(100, (share / (goal * 2)) * 100);
    body = (
      <div className="flex flex-col gap-3 p-3 font-data">
        <div className="flex flex-col gap-0.5">
          <span className="font-ui text-xs uppercase tracking-wide text-text-muted">Adverse / edge (5 s markout)</span>
          <span className={cn("text-3xl leading-tight", share === null ? "text-text-muted" : over ? "text-sell" : "text-buy")}>
            {share === null ? "-" : `${(share * 100).toFixed(1)}%`}
          </span>
          <span className="text-xs text-text-secondary">
            goal: below {(goal * 100).toFixed(0)}%
            {share === null ? ` · ${reason}` : over ? " · above goal" : " · within goal"}
          </span>
        </div>
        <div className="relative h-2 rounded-sm bg-bg-tertiary" role="img" aria-label="Adverse share against goal">
          <div className={cn("absolute inset-y-0 left-0 rounded-sm", over ? "bg-sell/70" : "bg-buy/60")} style={{ width: `${fillPct}%` }} />
          <div className="absolute -bottom-1 -top-1 w-px bg-text-primary" style={{ left: "50%" }} title="goal" />
        </div>
        <div className="grid grid-cols-2 gap-2 text-xs">
          <span className="text-text-muted">Edge <span className="text-text-primary">{a.edge_bps === null ? "-" : fmtBps(a.edge_bps, 2)}</span></span>
          <span className="text-text-muted">Adverse <span className="text-text-primary">{a.adverse_bps === null ? "-" : fmtBps(a.adverse_bps, 2)}</span></span>
        </div>
        <span className="text-[11px] text-text-muted">
          adverse known for {a.fills_with_markout.toLocaleString()} of {a.fills.toLocaleString()} fills · edge for {a.fills_with_edge.toLocaleString()}
        </span>
      </div>
    );
  }

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Adverse Share vs Goal</h3>
        <Segmented label="Window" value={win} onChange={setWin} options={WINDOW_OPTIONS} />
      </div>
      <div className="panel-body overflow-auto">{body}</div>
    </div>
  );
}
