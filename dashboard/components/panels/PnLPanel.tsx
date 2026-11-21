/**
 * Panel 1.6 — P&L (§9 Page 1, left mid row).
 * Left column: Realized / Unrealized / Fees / Net PnL, then Spread Capture /
 * Inventory Risk / Adverse Selection. Right: equity curve (lightweight-charts
 * line, green up / red down via baseline series, zero baseline).
 * Range: TODAY (since 00:00 UTC, the bot's daily-PnL reset) or 24H — both
 * from the backfilled + live equity history (backfill covers 24h).
 */
"use client";

import { useEffect, useMemo, useRef, useState } from "react";
import {
  BaselineSeries,
  createChart,
  type IChartApi,
  type ISeriesApi,
  type UTCTimestamp,
} from "lightweight-charts";
import { CHART_OPTIONS, COLORS } from "@/components/charts/chartTheme";
import { EmptyState } from "@/components/ui/EmptyState";
import { usePnlStore } from "@/stores/pnlStore";
import { cn, fmtUsd, pnlColor } from "@/lib/utils";

const RANGES = ["TODAY", "24H"] as const;
type Range = (typeof RANGES)[number];

export function PnLPanel() {
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const seriesRef = useRef<ISeriesApi<"Baseline"> | null>(null);
  const fittedRef = useRef(false);
  const [range, setRange] = useState<Range>("TODAY");

  const pnl = usePnlStore((s) => s.current);
  const equity = usePnlStore((s) => s.equityHistory);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;

    const chart = createChart(container, {
      ...CHART_OPTIONS,
      width: container.clientWidth,
      height: container.clientHeight,
    });

    const series = chart.addSeries(BaselineSeries, {
      baseValue: { type: "price", price: 0 },
      topLineColor: COLORS.buy,
      topFillColor1: "rgba(61,220,132,0.28)",
      topFillColor2: "rgba(61,220,132,0.05)",
      bottomLineColor: COLORS.sell,
      bottomFillColor1: "rgba(255,92,92,0.05)",
      bottomFillColor2: "rgba(255,92,92,0.28)",
      lineWidth: 2,
      priceLineVisible: false,
      lastValueVisible: true,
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

  const shown = useMemo(() => {
    const d = new Date();
    const from = range === "TODAY" ? Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate()) / 1000 : Date.now() / 1000 - 86_400;
    let i = 0;
    while (i < equity.length && equity[i].time < from) i++;
    return i === 0 ? equity : equity.slice(i);
  }, [equity, range]);

  useEffect(() => {
    fittedRef.current = false;
  }, [range]);

  useEffect(() => {
    if (!seriesRef.current) return;
    seriesRef.current.setData(shown.map((p) => ({ time: p.time as UTCTimestamp, value: p.value })));
    if (!fittedRef.current && shown.length > 0) {
      chartRef.current?.timeScale().fitContent();
      fittedRef.current = true;
    }
  }, [shown]);

  const realized = pnl?.realized ?? 0;
  const unrealized = pnl?.unrealized_mid ?? 0;
  const fees = pnl?.fees_paid ?? 0;
  const net = pnl?.net ?? 0;
  const spreadCapture = pnl?.spread_capture ?? 0;
  const inventoryRisk = pnl?.inventory_risk ?? 0;
  const adverseSelection = pnl?.adverse_selection ?? 0;

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">P&amp;L</h3>
        <div className="flex items-center gap-0.5">
          {RANGES.map((r) => (
            <button
              key={r}
              onClick={() => setRange(r)}
              className={cn(
                "font-data text-xs px-1.5 py-0.5 rounded-sm border",
                range === r ? "border-info text-info bg-info/10" : "border-bg-border text-text-muted hover:text-text-secondary",
              )}
            >
              {r}
            </button>
          ))}
        </div>
      </div>
      <div className="panel-body flex gap-3 p-2">
        <div className="flex flex-col gap-1 font-data text-xs w-40 shrink-0">
          <Row label="Realized PnL" value={realized} />
          <Row label="Unrealized (Mid)" value={unrealized} />
          <Row label="Fees Paid" value={fees} />
          <div className="border-t border-bg-border my-1" />
          <Row label="Net PnL" value={net} bold large />
          <div className="h-2" />
          <Row label="Spread Capture" value={spreadCapture} />
          <Row label="Inventory Risk" value={inventoryRisk} />
          <Row label="Adverse Selection" value={adverseSelection} />
        </div>
        <div className="flex-1 min-w-0 relative">
          <div ref={containerRef} className="absolute inset-0" />
          <span className={cn("absolute right-1 top-0 z-10 font-data text-xl font-semibold", pnlColor(net))}>{fmtUsd(net)}</span>
          {shown.length === 0 && <EmptyState overlay />}
        </div>
      </div>
      <div className="panel-footer">Equity curve ({range === "TODAY" ? "today, UTC" : "last 24h"}) &mdash; net PnL, zero baseline</div>
    </div>
  );
}

function Row({ label, value, bold, large }: { label: string; value: number; bold?: boolean; large?: boolean }) {
  return (
    <div className="flex items-center justify-between gap-2">
      <span className={cn("text-text-secondary", bold && "font-semibold text-text-primary")}>{label}</span>
      <span className={cn(pnlColor(value), bold && "font-semibold", large && "text-base")}>{fmtUsd(value)}</span>
    </div>
  );
}
