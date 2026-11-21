/**
 * Panel 1.11b — Signal Charts (§9 Page 1).
 * The raw microstructure signals as a TradingView-style chart (lightweight-
 * charts), like the Cumulative Delta panel — pan / zoom / crosshair. A selector
 * switches which signal is plotted. Signed signals (OFI / Momentum / Vol Accel)
 * use a green/red baseline around zero; spread and regime confidence use a plain
 * line. Complements the MM Decision panel, which synthesizes these into a call.
 */
"use client";

import { useEffect, useRef, useState } from "react";
import {
  BaselineSeries,
  LineSeries,
  createChart,
  type IChartApi,
  type ISeriesApi,
  type SeriesType,
  type UTCTimestamp,
} from "lightweight-charts";
import { CHART_OPTIONS, COLORS } from "@/components/charts/chartTheme";
import { useSignalStore } from "@/stores/signalStore";
import type { SignalState } from "@/types";
import { cn, fmtNum } from "@/lib/utils";

type SignalKey = "ofi" | "momentum" | "spread_bps" | "vol_accel" | "regime_confidence";

interface SignalDef {
  key: SignalKey;
  label: string;
  signed: boolean;
  color: string;
  format: (v: number) => string;
}

const SIGNALS: SignalDef[] = [
  { key: "ofi", label: "OFI", signed: true, color: COLORS.buy, format: (v) => fmtNum(v, 2) },
  { key: "momentum", label: "MOM", signed: true, color: COLORS.buy, format: (v) => fmtNum(v, 2) },
  { key: "spread_bps", label: "SPREAD", signed: false, color: COLORS.warn, format: (v) => `${fmtNum(v, 1)}b` },
  { key: "vol_accel", label: "VOL ACC", signed: true, color: COLORS.info, format: (v) => fmtNum(v, 3) },
  { key: "regime_confidence", label: "REGIME", signed: false, color: "#ffffff", format: (v) => fmtNum(v, 2) },
];

/** Map signal history to {time, value}, deduped to one (last) point per second. */
function buildData(history: SignalState[], key: SignalKey): { time: UTCTimestamp; value: number }[] {
  const bySec = new Map<number, number>();
  for (const s of history) {
    const sec = Math.floor(new Date(s.timestamp).getTime() / 1000);
    bySec.set(sec, s[key]);
  }
  return Array.from(bySec.keys())
    .sort((a, b) => a - b)
    .map((t) => ({ time: t as UTCTimestamp, value: bySec.get(t)! }));
}

export function SignalCharts() {
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const seriesRef = useRef<ISeriesApi<SeriesType> | null>(null);
  const lastSecRef = useRef<number>(-1);
  const [active, setActive] = useState<SignalKey>("ofi");
  const [value, setValue] = useState(0);

  const def = SIGNALS.find((s) => s.key === active)!;

  // create chart once
  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const chart = createChart(container, {
      ...CHART_OPTIONS,
      width: container.clientWidth,
      height: container.clientHeight,
    });
    chartRef.current = chart;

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

  // (re)build the series whenever the active signal changes
  useEffect(() => {
    const chart = chartRef.current;
    if (!chart) return;

    if (seriesRef.current) {
      chart.removeSeries(seriesRef.current);
      seriesRef.current = null;
    }

    const series = def.signed
      ? chart.addSeries(BaselineSeries, {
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
        })
      : chart.addSeries(LineSeries, {
          color: def.color,
          lineWidth: 2,
          priceLineVisible: false,
          lastValueVisible: true,
        });

    const data = buildData(useSignalStore.getState().history, active);
    series.setData(data);
    chart.timeScale().fitContent();
    seriesRef.current = series;
    lastSecRef.current = data.length > 0 ? (data[data.length - 1].time as number) : -1;

    const cur = useSignalStore.getState().current;
    if (cur) setValue(cur[active]);
  }, [active, def.signed, def.color]);

  // live append
  useEffect(() => {
    let raf: number;
    const loop = () => {
      const cur = useSignalStore.getState().current;
      const series = seriesRef.current;
      if (cur && series) {
        const sec = Math.floor(new Date(cur.timestamp).getTime() / 1000);
        if (sec >= lastSecRef.current) {
          lastSecRef.current = sec;
          series.update({ time: sec as UTCTimestamp, value: cur[active] });
          setValue(cur[active]);
        }
      }
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, [active]);

  const valueColor = def.signed ? (value >= 0 ? "text-buy" : "text-sell") : "text-text-primary";

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Signal Charts</h3>
        <div className="flex items-center gap-2">
          <span className={cn("font-data text-sm font-semibold", valueColor)}>{def.format(value)}</span>
          <div className="flex items-center gap-0.5">
            {SIGNALS.map((s) => (
              <button
                key={s.key}
                onClick={() => setActive(s.key)}
                className={cn(
                  "font-data text-xs px-1.5 py-0.5 rounded-sm border",
                  active === s.key ? "border-info text-info bg-info/10" : "border-bg-border text-text-muted hover:text-text-secondary",
                )}
              >
                {s.label}
              </button>
            ))}
          </div>
        </div>
      </div>
      <div className="panel-body p-0 relative">
        <div ref={containerRef} className="absolute inset-0" />
      </div>
    </div>
  );
}
