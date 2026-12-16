/** Out-of-sample equity: cumulative net bps at the retail tier, thinned to 600 points. */
"use client";

import { CartesianGrid, Line, LineChart, ReferenceLine, ResponsiveContainer, Tooltip, XAxis, YAxis, type TooltipContentProps } from "recharts";
import { COLORS, RC_INIT } from "@/components/charts/chartTheme";
import { equityPoints, thin, utcShort } from "@/lib/labFormat";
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

export function EquityChart({ points }: { points: LabEquityPoint[] }) {
  const data = thin(equityPoints(points), MAX_POINTS);
  const last = data[data.length - 1]?.net_bps ?? 0;
  const color = last >= 0 ? COLORS.buy : COLORS.sell;
  return (
    <div className="h-64 w-full" role="img" aria-label={`Out-of-sample equity, ${data.length} points, ending at ${last.toFixed(1)} bps`}>
      <ResponsiveContainer width="100%" height="100%" initialDimension={RC_INIT}>
        <LineChart data={data} margin={{ top: 8, right: 14, left: 0, bottom: 0 }}>
          <CartesianGrid stroke="#141b26" vertical={false} />
          <XAxis
            dataKey="t"
            type="number"
            tickCount={6}
            scale="time"
            domain={["dataMin", "dataMax"]}
            tick={AXIS_TICK}
            axisLine={{ stroke: "#1e2633" }}
            tickLine={false}
            tickFormatter={(t: number) => new Date(t).toISOString().slice(5, 10)}
          />
          <YAxis tick={AXIS_TICK} axisLine={{ stroke: "#1e2633" }} tickLine={false} width={48} />
          <ReferenceLine y={0} stroke={COLORS.muted} strokeDasharray="3 3" />
          <Tooltip content={Tip} />
          <Line type="monotone" dataKey="net_bps" stroke={color} strokeWidth={1.5} dot={false} isAnimationActive={false} />
        </LineChart>
      </ResponsiveContainer>
    </div>
  );
}
