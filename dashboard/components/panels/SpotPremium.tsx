/**
 * Spot Premium — perp last vs Coinbase spot, in bps. A rich perp (positive
 * premium) means derivatives demand is leading spot (often unsustainable, fades
 * back); a discount means spot-led / deleveraging. Useful for an MM to bias skew
 * toward the side spot is pulling. Data: Binance Futures last + Coinbase spot
 * ticker.
 */
"use client";

import { useEffect, useRef, useState } from "react";
import { LineSeries, createChart, type IChartApi, type ISeriesApi, type UTCTimestamp } from "lightweight-charts";
import { CHART_OPTIONS, COLORS } from "@/components/charts/chartTheme";
import { usePairStore } from "@/stores/pairStore";
import { fetchFuturesLast } from "@/lib/binanceFutures";
import { cn, fmtNum } from "@/lib/utils";

async function fetchCoinbaseSpot(product: string): Promise<number> {
  const resp = await fetch(`https://api.exchange.coinbase.com/products/${product}/ticker`);
  if (!resp.ok) throw new Error(`coinbase ${resp.status}`);
  const j = await resp.json();
  return parseFloat(j.price);
}

export function SpotPremium() {
  const pair = usePairStore((s) => s.selected.symbol);
  const base = pair.split("/")[0];
  const futSymbol = pair.replace("/", "");
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const seriesRef = useRef<ISeriesApi<"Line"> | null>(null);
  const [premium, setPremium] = useState<number | null>(null);
  const [err, setErr] = useState<string | null>(null);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const chart = createChart(container, { ...CHART_OPTIONS, width: container.clientWidth, height: container.clientHeight });
    seriesRef.current = chart.addSeries(LineSeries, { color: COLORS.info, lineWidth: 2, priceLineVisible: false, lastValueVisible: true, title: "premium bps" });
    chartRef.current = chart;
    const ro = new ResizeObserver(() => chart.applyOptions({ width: container.clientWidth, height: container.clientHeight }));
    ro.observe(container);
    return () => {
      ro.disconnect();
      chart.remove();
    };
  }, []);

  useEffect(() => {
    let cancelled = false;
    const poll = async () => {
      try {
        const [perp, spot] = await Promise.all([fetchFuturesLast(futSymbol), fetchCoinbaseSpot(`${base}-USD`)]);
        if (cancelled) return;
        setErr(null);
        const bps = spot > 0 ? ((perp - spot) / spot) * 1e4 : 0;
        setPremium(bps);
        seriesRef.current?.update({ time: Math.floor(Date.now() / 1000) as UTCTimestamp, value: bps });
      } catch (e) {
        if (!cancelled) setErr(String(e));
      }
    };
    poll();
    const id = setInterval(poll, 3000);
    return () => {
      cancelled = true;
      clearInterval(id);
    };
  }, [base, futSymbol]);

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Spot Premium</h3>
        <span className={cn("font-data text-sm font-semibold", premium !== null && premium >= 0 ? "text-buy" : "text-sell")}>
          {premium !== null ? `${premium >= 0 ? "+" : ""}${fmtNum(premium, 1)} bps` : "—"}
        </span>
      </div>
      <div className="panel-body p-0 relative">
        <div ref={containerRef} className="absolute inset-0" />
        {err && <div className="absolute inset-0 flex items-center justify-center text-text-muted font-ui text-xs">Spot/futures API unavailable ({err})</div>}
      </div>
      <div className="panel-footer">(perp last − Coinbase spot)/spot · &gt;0 perp rich</div>
    </div>
  );
}
