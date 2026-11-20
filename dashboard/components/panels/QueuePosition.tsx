/**
 * Queue Position proxy — resting volume sitting AHEAD of our quote at its price
 * (price-priority): for the bid, the aggregated size at prices ≥ our bid; for
 * the ask, size at prices ≤ our ask. It's a proxy (we can't see time-priority
 * within a level), but a big queue ahead = low fill probability / slow turnover;
 * a thin queue = we're near front and likely to get hit. Data: bot book + quotes.
 */
"use client";

import { useEffect, useRef, useState } from "react";
import { LineSeries, createChart, type IChartApi, type ISeriesApi, type UTCTimestamp } from "lightweight-charts";
import { CHART_OPTIONS, COLORS } from "@/components/charts/chartTheme";
import { useMarketStore } from "@/stores/marketStore";
import { fmtNum } from "@/lib/utils";

export function QueuePosition() {
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const bidRef = useRef<ISeriesApi<"Line"> | null>(null);
  const askRef = useRef<ISeriesApi<"Line"> | null>(null);
  const lastSecRef = useRef<number>(-1);
  const [qb, setQb] = useState<number | null>(null);
  const [qa, setQa] = useState<number | null>(null);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const chart = createChart(container, { ...CHART_OPTIONS, width: container.clientWidth, height: container.clientHeight });
    bidRef.current = chart.addSeries(LineSeries, { color: COLORS.buy, lineWidth: 2, priceLineVisible: false, lastValueVisible: true, title: "bid Q" });
    askRef.current = chart.addSeries(LineSeries, { color: COLORS.sell, lineWidth: 2, priceLineVisible: false, lastValueVisible: true, title: "ask Q" });
    chartRef.current = chart;
    const ro = new ResizeObserver(() => chart.applyOptions({ width: container.clientWidth, height: container.clientHeight }));
    ro.observe(container);
    return () => {
      ro.disconnect();
      chart.remove();
    };
  }, []);

  useEffect(() => {
    let raf: number;
    const loop = () => {
      const sec = Math.floor(Date.now() / 1000);
      if (sec !== lastSecRef.current) {
        const st = useMarketStore.getState();
        const ob = st.orderbook;
        const tick = st.lastTick;
        if (ob && tick && tick.bot_bid > 0 && tick.bot_ask > 0) {
          lastSecRef.current = sec;
          let queueBid = 0;
          for (const l of ob.bids) if (l.price >= tick.bot_bid) queueBid += l.total;
          let queueAsk = 0;
          for (const l of ob.asks) if (l.price <= tick.bot_ask) queueAsk += l.total;
          const t = sec as UTCTimestamp;
          bidRef.current?.update({ time: t, value: queueBid });
          askRef.current?.update({ time: t, value: queueAsk });
          setQb(queueBid);
          setQa(queueAsk);
        }
      }
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, []);

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Queue Position</h3>
        <div className="flex items-center gap-3 font-data text-xs">
          <span className="text-buy">bid {qb !== null ? fmtNum(qb, 2) : "—"}</span>
          <span className="text-sell">ask {qa !== null ? fmtNum(qa, 2) : "—"}</span>
        </div>
      </div>
      <div className="panel-body p-0 relative">
        <div ref={containerRef} className="absolute inset-0" />
      </div>
      <div className="panel-footer">Resting size ahead of our quote · less = nearer front / faster fill</div>
    </div>
  );
}
