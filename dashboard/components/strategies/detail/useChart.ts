/** A lightweight-charts chart that lives as long as its box and follows its size. */
"use client";

import { useEffect, useRef, useState } from "react";
import { createChart, type IChartApi, type UTCTimestamp } from "lightweight-charts";
import { CHART_OPTIONS } from "@/components/charts/chartTheme";

export const sec = (ms: number) => Math.floor(ms / 1000) as UTCTimestamp;

/** `build` adds the series. It must be a constant: another one makes a new chart. */
export function useChart<S>(build: (chart: IChartApi) => S) {
  const box = useRef<HTMLDivElement>(null);
  const [made, setMade] = useState<{ chart: IChartApi; series: S } | null>(null);

  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const chart = createChart(el, {
      ...CHART_OPTIONS,
      width: el.clientWidth,
      height: el.clientHeight,
      timeScale: { ...CHART_OPTIONS.timeScale, secondsVisible: false, rightOffset: 3 },
    });
    setMade({ chart, series: build(chart) });
    const ro = new ResizeObserver(() => chart.applyOptions({ width: el.clientWidth, height: el.clientHeight }));
    ro.observe(el);
    return () => {
      ro.disconnect();
      setMade(null);
      chart.remove();
    };
  }, [build]);

  return { box, made };
}
