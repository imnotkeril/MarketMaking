/**
 * CVD multi-exchange — cumulative volume delta (signed aggressor notional)
 * tracked per venue (Binance, Bybit, OKX) plus the aggregate. Cross-venue CVD is
 * harder to spoof than one book: when the total CVD trends but one venue
 * diverges, that venue is leading/lagging the flow. Direct public trade WS from
 * each exchange. Cumulative since the panel opened.
 */
"use client";

import { useEffect, useRef } from "react";
import { LineSeries, createChart, type IChartApi, type ISeriesApi, type UTCTimestamp } from "lightweight-charts";
import { CHART_OPTIONS, COLORS } from "@/components/charts/chartTheme";
import { usePairStore } from "@/stores/pairStore";

export function CvdMultiExchange() {
  const pair = usePairStore((s) => s.selected.symbol); // e.g. BTC/USDT
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<IChartApi | null>(null);
  const seriesRef = useRef<Record<string, ISeriesApi<"Line">>>({});

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const chart = createChart(container, { ...CHART_OPTIONS, width: container.clientWidth, height: container.clientHeight });
    seriesRef.current = {
      total: chart.addSeries(LineSeries, { color: "#ffffff", lineWidth: 2, priceLineVisible: false, lastValueVisible: true, title: "total" }),
      binance: chart.addSeries(LineSeries, { color: COLORS.info, lineWidth: 1, priceLineVisible: false, lastValueVisible: false, title: "BIN" }),
      bybit: chart.addSeries(LineSeries, { color: COLORS.warn, lineWidth: 1, priceLineVisible: false, lastValueVisible: false, title: "BYB" }),
      okx: chart.addSeries(LineSeries, { color: "#9966ff", lineWidth: 1, priceLineVisible: false, lastValueVisible: false, title: "OKX" }),
    };
    chartRef.current = chart;
    const ro = new ResizeObserver(() => chart.applyOptions({ width: container.clientWidth, height: container.clientHeight }));
    ro.observe(container);
    return () => {
      ro.disconnect();
      chart.remove();
      seriesRef.current = {};
    };
  }, []);

  useEffect(() => {
    const [base, quote] = pair.split("/");
    const cvd = { binance: 0, bybit: 0, okx: 0 };
    const sockets: WebSocket[] = [];
    let closed = false;
    let lastSec = -1;
    let raf: number;

    // --- Binance aggTrade ---
    const binance = new WebSocket(`wss://stream.binance.com:9443/ws/${(base + quote).toLowerCase()}@aggTrade`);
    binance.onmessage = (ev) => {
      try {
        const d = JSON.parse(ev.data);
        const n = parseFloat(d.p) * parseFloat(d.q);
        cvd.binance += d.m ? -n : n; // m=true → buyer is maker → sell aggressor
      } catch {
        /* ignore */
      }
    };
    sockets.push(binance);

    // --- Bybit publicTrade ---
    const bybit = new WebSocket("wss://stream.bybit.com/v5/public/spot");
    bybit.onopen = () => bybit.send(JSON.stringify({ op: "subscribe", args: [`publicTrade.${base}${quote}`] }));
    bybit.onmessage = (ev) => {
      try {
        const msg = JSON.parse(ev.data);
        if (!msg.data) return;
        for (const t of msg.data) {
          const n = parseFloat(t.p) * parseFloat(t.v);
          cvd.bybit += t.S === "Buy" ? n : -n;
        }
      } catch {
        /* ignore */
      }
    };
    sockets.push(bybit);

    // --- OKX trades ---
    const okx = new WebSocket("wss://ws.okx.com:8443/ws/v5/public");
    okx.onopen = () => okx.send(JSON.stringify({ op: "subscribe", args: [{ channel: "trades", instId: `${base}-${quote}` }] }));
    okx.onmessage = (ev) => {
      try {
        const msg = JSON.parse(ev.data);
        if (!msg.data) return;
        for (const t of msg.data) {
          const n = parseFloat(t.px) * parseFloat(t.sz);
          cvd.okx += t.side === "buy" ? n : -n;
        }
      } catch {
        /* ignore */
      }
    };
    sockets.push(okx);

    // OKX requires a ping every ~30s to stay alive
    const okxPing = setInterval(() => okx.readyState === WebSocket.OPEN && okx.send("ping"), 25000);

    const loop = () => {
      const sec = Math.floor(Date.now() / 1000);
      if (sec !== lastSec) {
        lastSec = sec;
        const s = seriesRef.current;
        const t = sec as UTCTimestamp;
        s.binance?.update({ time: t, value: cvd.binance });
        s.bybit?.update({ time: t, value: cvd.bybit });
        s.okx?.update({ time: t, value: cvd.okx });
        s.total?.update({ time: t, value: cvd.binance + cvd.bybit + cvd.okx });
      }
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);

    return () => {
      closed = true;
      void closed;
      cancelAnimationFrame(raf);
      clearInterval(okxPing);
      for (const ws of sockets) ws.close();
    };
  }, [pair]);

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">CVD Multi-Exchange</h3>
        <span className="font-data text-xs text-text-muted">Binance · Bybit · OKX</span>
      </div>
      <div className="panel-body p-0 relative">
        <div ref={containerRef} className="absolute inset-0" />
      </div>
      <div className="panel-footer">Cumulative signed notional · white = total · per-venue thin</div>
    </div>
  );
}
