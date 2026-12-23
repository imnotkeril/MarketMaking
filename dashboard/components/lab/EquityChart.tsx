/** Out-of-sample equity (cumulative net bps at the retail tier) and its drawdown, both thinned to 600 points on one time axis. */
"use client";

import { Area, AreaChart, CartesianGrid, Line, LineChart, ReferenceLine, ResponsiveContainer, Tooltip, XAxis, YAxis, type TooltipContentProps } from "recharts";
import { COLORS, RC_INIT } from "@/components/charts/chartTheme";
import { axisDate, drawdownPoints, equityPoints, thin, thinDeepest, utcShort } from "@/lib/labFormat";
import type { LabEquityPoint } from "@/types/lab";

const AXIS_TICK = { fill: "#7d8799", fontSize: 10, fontFamily: "var(--font-jetbrains-mono)" };
const MAX_POINTS = 600;

interface Pt {
  t: number;
  net_bps: number;
  fold?: number;
}

function Tip({ active, payload }: TooltipContentProps) {
  const p = active ? (payload?.[0]?.payload as Pt | undefined) : undefined;
  if (!p) return null;
  return (
    <div className="rounded-sm border border-bg-border bg-bg-primary px-2 py-1 font-data text-xs text-text-primary">
      <div>{utcShort(new Date(p.t).toISOString())} UTC</div>
      <div>
        {p.net_bps >= 0 ? "+" : ""}
        {p.net_bps.toFixed(2)} bps{p.fold !== undefined ? ` · fold ${p.fold}` : ""}
      </div>
    </div>
  );
}

function DrawdownTip({ active, payload }: TooltipContentProps) {
  const p = active ? (payload?.[0]?.payload as { t: number; dd: number } | undefined) : undefined;
  if (!p) return null;
  return (
    <div className="rounded-sm border border-bg-border bg-bg-primary px-2 py-1 font-data text-xs text-text-primary">
      <div>{utcShort(new Date(p.t).toISOString())} UTC</div>
      <div>{p.dd.toFixed(2)} bps below the best so far</div>
    </div>
  );
}

/** The x axis of both charts; `points` are sorted by time. */
function timeAxis(points: { t: number }[]) {
  const span = points.length > 0 ? points[points.length - 1].t - points[0].t : 0;
  return (
    <XAxis
      dataKey="t"
      type="number"
      tickCount={6}
      scale="time"
      domain={["dataMin", "dataMax"]}
      tick={AXIS_TICK}
      axisLine={{ stroke: "#1e2633" }}
      tickLine={false}
      tickFormatter={(t: number) => axisDate(t, span)}
    />
  );
}

export function DrawdownChart({ points }: { points: LabEquityPoint[] }) {
  const all = drawdownPoints(points);
  const worst = all.reduce((a, p) => Math.max(a, p.dd), 0);
  return (
    <div>
      <p className="pb-1 font-data text-xs text-text-secondary">
        Drawdown, bps below the running maximum (from 0): max <span className="text-sell">{worst.toFixed(1)}</span>
      </p>
      <div className="h-36 w-full" role="img" aria-label={`Out-of-sample drawdown, at most ${worst.toFixed(1)} bps`}>
        <ResponsiveContainer width="100%" height="100%" initialDimension={RC_INIT}>
          <AreaChart data={thinDeepest(all, MAX_POINTS)} margin={{ top: 4, right: 14, left: 0, bottom: 0 }}>
            <CartesianGrid stroke="#141b26" vertical={false} />
            {timeAxis(all)}
            <YAxis reversed domain={[0, "dataMax"]} tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} width={48} tickFormatter={(v: number) => v.toFixed(0)} />
            <Tooltip content={DrawdownTip} />
            <Area type="linear" dataKey="dd" stroke={COLORS.sell} fill={COLORS.sell} fillOpacity={0.2} strokeWidth={1} dot={false} isAnimationActive={false} />
          </AreaChart>
        </ResponsiveContainer>
      </div>
    </div>
  );
}

export function EquityChart({ points }: { points: LabEquityPoint[] }) {
  const data = thin(equityPoints(points), MAX_POINTS);
  const last = data[data.length - 1]?.net_bps ?? 0;
  const color = last >= 0 ? COLORS.buy : COLORS.sell;
  return (
    <div className="h-64 w-full" role="img" aria-label={`Out-of-sample equity, ${data.length} points, ending at ${last.toFixed(1)} bps`}>
      <ResponsiveContainer width="100%" height="100%" initialDimension={RC_INIT}>
        <LineChart data={data} margin={{ top: 8, right: 14, left: 0, bottom: 0 }}>
          <CartesianGrid stroke="#141b26" vertical={false} />
          {timeAxis(data)}
          <YAxis tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} width={48} />
          <ReferenceLine y={0} stroke={COLORS.muted} strokeDasharray="3 3" />
          <Tooltip content={Tip} />
          <Line type="monotone" dataKey="net_bps" stroke={color} strokeWidth={1.5} dot={false} isAnimationActive={false} />
        </LineChart>
      </ResponsiveContainer>
    </div>
  );
}
