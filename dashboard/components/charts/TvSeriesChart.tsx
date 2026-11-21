/**
 * TvSeriesChart — reusable single-metric TradingView-style chart (lightweight-
 * charts). Each indicator widget passes a `sample()` that returns the current
 * metric value; the component polls it once per second, appends to the series,
 * and shows the live value in the header. `signed` switches between a green/red
 * baseline (for [-1,1]-style signals) and a plain colored line.
 *
 * Keeps every derived-indicator panel to a thin wrapper instead of duplicating
 * chart boilerplate.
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
import { cn } from "@/lib/utils";

interface TvSeriesChartProps {
  title: string;
  /** Line color (ignored when `signed`, which uses green/red baseline). */
  color?: string;
  signed?: boolean;
  /** Returns the current metric value, or null to skip this tick. Polled ~1/s. */
  sample: () => number | null;
  format?: (v: number) => string;
  footer?: string;
}

export function TvSeriesChart({ title, color = COLORS.info, signed = false, sample, format = (v) => v.toFixed(2), footer }: TvSeriesChartProps) {
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const seriesRef = useRef<ISeriesApi<SeriesType> | null>(null);
  const lastSecRef = useRef<number>(-1);
  const [value, setValue] = useState<number | null>(null);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const chart = createChart(container, {
      ...CHART_OPTIONS,
      width: container.clientWidth,
      height: container.clientHeight,
    });

    const series = signed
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
      : chart.addSeries(LineSeries, { color, lineWidth: 2, priceLineVisible: false, lastValueVisible: true });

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
  }, [signed, color]);

  useEffect(() => {
    let raf: number;
    const loop = () => {
      const sec = Math.floor(Date.now() / 1000);
      if (sec !== lastSecRef.current) {
        const v = sample();
        if (v !== null && Number.isFinite(v) && seriesRef.current) {
          lastSecRef.current = sec;
          seriesRef.current.update({ time: sec as UTCTimestamp, value: v });
          setValue(v);
        }
      }
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, [sample]);

  const valueColor = signed ? (value !== null && value >= 0 ? "text-buy" : "text-sell") : "text-text-primary";

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">{title}</h3>
        {value !== null && <span className={cn("font-data text-sm font-semibold", valueColor)}>{format(value)}</span>}
      </div>
      <div className="panel-body p-0 relative">
        <div ref={containerRef} className="absolute inset-0" />
      </div>
      {footer && <div className="panel-footer">{footer}</div>}
    </div>
  );
}
