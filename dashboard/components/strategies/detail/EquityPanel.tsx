/** Equity against the deposit, with the fall from its highest point below it. One value a minute, times in UTC. */
"use client";

import { useEffect, useMemo, useRef, useState } from "react";
import { BaselineSeries, LineSeries, type IChartApi, type UTCTimestamp } from "lightweight-charts";
import { COLORS } from "@/components/charts/chartTheme";
import { useStHistory, type HistoryQuery } from "@/lib/stApi";
import { ageS, money, signedMoney, uptime } from "@/lib/stFormat";
import type { StEquityPoint } from "@/types";
import { deepest, drawdown } from "./model";
import { Choice, Note, Panel } from "./parts";
import { sec, useChart } from "./useChart";

const MINUTE_MS = 60_000;
const DAY_MS = 1_440 * MINUTE_MS;
/** The host stores a value each minute: older than this means that it stopped. */
const OLD_S = 180;

const SPANS = [
  { v: "1", text: "1 day" },
  { v: "3", text: "3 days" },
  { v: "7", text: "7 days" },
] as const;
type Span = (typeof SPANS)[number]["v"];

function build(chart: IChartApi) {
  const priceFormat = { type: "price", precision: 2, minMove: 0.01 } as const;
  const equity = chart.addSeries(BaselineSeries, {
    topLineColor: COLORS.buy,
    topFillColor1: "rgba(61,220,132,0.25)",
    topFillColor2: "rgba(61,220,132,0.03)",
    bottomLineColor: COLORS.sell,
    bottomFillColor1: "rgba(255,92,92,0.03)",
    bottomFillColor2: "rgba(255,92,92,0.25)",
    lineWidth: 2,
    priceLineVisible: false,
    priceFormat,
  });
  const retail = chart.addSeries(LineSeries, { color: COLORS.warn, lineWidth: 1, priceLineVisible: false, lastValueVisible: false, priceFormat });
  const fall = chart.addSeries(
    BaselineSeries,
    {
      baseValue: { type: "price", price: 0 },
      topLineColor: COLORS.sell,
      topFillColor1: "transparent",
      topFillColor2: "transparent",
      bottomLineColor: COLORS.sell,
      bottomFillColor1: "rgba(255,92,92,0.08)",
      bottomFillColor2: "rgba(255,92,92,0.35)",
      lineWidth: 1,
      priceLineVisible: false,
      priceFormat,
    },
    1,
  );
  const [upper, lower] = chart.panes();
  upper?.setStretchFactor(3);
  lower?.setStretchFactor(1);
  return { equity, retail, fall };
}

type Point = { time: UTCTimestamp; value: number } | { time: UTCTimestamp };

/** Oldest first. Minutes without a value stay empty on the axis, so a pause of the host has its true length. */
function perMinute<T extends { ts: string }>(rows: T[], value: (r: T) => number | null): Point[] {
  const out: Point[] = [];
  let next: number | null = null;
  for (const r of rows) {
    const t = Math.floor(Date.parse(r.ts) / MINUTE_MS);
    if (!Number.isFinite(t) || (next !== null && t < next)) continue;
    for (let gap = next ?? t; gap < t; gap++) out.push({ time: sec(gap * MINUTE_MS) });
    const v = value(r);
    out.push(v === null ? { time: sec(t * MINUTE_MS) } : { time: sec(t * MINUTE_MS), value: v });
    next = t + 1;
  }
  return out;
}

export function EquityPanel({ id, deposit, hostNow, className }: { id: string; deposit: number; hostNow: string | null; className?: string }) {
  const [span, setSpan] = useState<Span>("1");
  const query = useMemo<HistoryQuery<StEquityPoint>>(
    () => ({ kind: "equity", spanMs: Number(span) * DAY_MS, fromNewest: true, pageSize: 1_440, maxPages: Number(span) + 1, everyMs: MINUTE_MS / 2, key: (p) => p.ts }),
    [span],
  );
  const { rows, loading, error } = useStHistory(id, query);
  const { box, made } = useChart(build);
  const fitted = useRef<unknown>(null);
  const points = useMemo(() => rows.slice().reverse(), [rows]);
  const falls = useMemo(() => drawdown(points), [points]);

  useEffect(() => {
    if (!made) return;
    const { equity, retail, fall } = made.series;
    equity.applyOptions({ baseValue: { type: "price", price: deposit } });
    equity.setData(perMinute(points, (p) => p.equity));
    retail.setData(perMinute(points, (p) => p.equity_retail));
    fall.setData(perMinute(falls, (p) => p.usd));
    // Later values must not undo the zoom of the owner.
    if (points.length > 0 && fitted.current !== query) {
      made.chart.timeScale().fitContent();
      fitted.current = query;
    }
  }, [made, points, falls, deposit, query]);

  const newest = rows[0];
  const age = newest && hostNow ? ageS(newest.ts, hostNow) : null;
  return (
    <Panel
      title="Equity and drawdown"
      className={className}
      bodyClass="relative min-h-[300px] !p-0"
      aside={<Choice label="Span of the equity chart" value={span} options={SPANS} onChange={setSpan} />}
      footer={
        <span className="flex flex-wrap gap-x-4 gap-y-0.5">
          <span>
            <span className="text-buy">Above</span> or <span className="text-sell">below</span> the deposit of {money(deposit, 0)}
          </span>
          <span className="text-warn">At retail fees</span>
          {newest && <span>Deepest fall in this span {signedMoney(deepest(falls))}</span>}
          {age !== null && age > OLD_S && <span className="text-warn">Last value {uptime(age)} ago</span>}
          {error && newest && <span className="text-warn">Not refreshed: {error}</span>}
        </span>
      }
    >
      <div ref={box} className="absolute inset-0" />
      {!newest && (
        <div className="absolute inset-0 z-10 flex items-center justify-center bg-bg-secondary">
          <Note tone={error ? "warn" : "neutral"}>{error ?? (loading ? "Loading the equity curve" : "No equity is stored yet. The host stores one value a minute.")}</Note>
        </div>
      )}
    </Panel>
  );
}
