/**
 * Open Interest + Long/Short ratio (perps context). Rising OI with rising price
 * = new money / trend conviction; falling OI = unwinding. The global long/short
 * account ratio shows crowd positioning (contrarian at extremes). Data: Binance
 * Futures openInterestHist + globalLongShortAccountRatio (5m series).
 */
"use client";

import { useEffect, useRef, useState } from "react";
import { LineSeries, createChart, type IChartApi, type ISeriesApi, type UTCTimestamp } from "lightweight-charts";
import { CHART_OPTIONS, COLORS } from "@/components/charts/chartTheme";
import { usePairStore } from "@/stores/pairStore";
import { fetchOpenInterestHist, fetchLongShortRatio } from "@/lib/binanceFutures";
import { fmtNum } from "@/lib/utils";

function fmtUsd(v: number): string {
  if (v >= 1e9) return `$${(v / 1e9).toFixed(2)}B`;
  if (v >= 1e6) return `$${(v / 1e6).toFixed(1)}M`;
  if (v >= 1e3) return `$${(v / 1e3).toFixed(0)}k`;
  return `$${v.toFixed(0)}`;
}

export function OpenInterest() {
  const symbol = usePairStore((s) => s.selected.symbol).replace("/", "");
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const oiRef = useRef<ISeriesApi<"Line"> | null>(null);
  const lsRef = useRef<ISeriesApi<"Line"> | null>(null);
  const [oi, setOi] = useState<number | null>(null);
  const [ls, setLs] = useState<number | null>(null);
  const [err, setErr] = useState<string | null>(null);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const chart = createChart(container, { ...CHART_OPTIONS, width: container.clientWidth, height: container.clientHeight });
    const oiSeries = chart.addSeries(LineSeries, { color: COLORS.info, lineWidth: 2, priceLineVisible: false, lastValueVisible: true, title: "OI" });
    const lsSeries = chart.addSeries(LineSeries, { color: COLORS.warn, lineWidth: 1, priceLineVisible: false, lastValueVisible: true, title: "L/S", priceScaleId: "ls" });
    chart.priceScale("ls").applyOptions({ scaleMargins: { top: 0.1, bottom: 0.1 } });
    chartRef.current = chart;
    oiRef.current = oiSeries;
    lsRef.current = lsSeries;
    const ro = new ResizeObserver(() => chart.applyOptions({ width: container.clientWidth, height: container.clientHeight }));
    ro.observe(container);
    return () => {
      ro.disconnect();
      chart.remove();
      chartRef.current = null;
      oiRef.current = null;
      lsRef.current = null;
    };
  }, []);

  useEffect(() => {
    let cancelled = false;
    const poll = async () => {
      try {
        const [oiHist, lsHist] = await Promise.all([fetchOpenInterestHist(symbol), fetchLongShortRatio(symbol)]);
        if (cancelled) return;
        setErr(null);
        oiRef.current?.setData(oiHist.map((p) => ({ time: p.time as UTCTimestamp, value: p.oiValue })));
        lsRef.current?.setData(lsHist.map((p) => ({ time: p.time as UTCTimestamp, value: p.longShortRatio })));
        chartRef.current?.timeScale().fitContent();
        if (oiHist.length) setOi(oiHist[oiHist.length - 1].oiValue);
        if (lsHist.length) setLs(lsHist[lsHist.length - 1].longShortRatio);
      } catch (e) {
        if (!cancelled) setErr(String(e));
      }
    };
    poll();
    const id = setInterval(poll, 30000);
    return () => {
      cancelled = true;
      clearInterval(id);
    };
  }, [symbol]);

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Open Interest</h3>
        <div className="flex items-center gap-3 font-data text-xs">
          <span><span className="text-text-muted">OI </span><span className="text-info font-semibold">{oi !== null ? fmtUsd(oi) : "—"}</span></span>
          <span><span className="text-text-muted">L/S </span><span className="text-warn font-semibold">{ls !== null ? fmtNum(ls, 2) : "—"}</span></span>
        </div>
      </div>
      <div className="panel-body p-0 relative">
        <div ref={containerRef} className="absolute inset-0" />
        {err && <div className="absolute inset-0 flex items-center justify-center text-text-muted font-ui text-xs">Futures API unavailable ({err})</div>}
      </div>
      <div className="panel-footer">OI notional (info) · global long/short account ratio (warn) · 5m</div>
    </div>
  );
}
