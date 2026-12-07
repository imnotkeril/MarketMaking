/**
 * F2-13 position tool on a candle chart: draws the calculator's entry / stop /
 * target as price lines (size, loss and gain after fees, R:R from the same
 * `positionMath`), lets the lines be dragged, and in pick mode takes the next
 * clicks on the chart as entry, stop, target. Active on charts of the
 * calculator's symbol only.
 */
"use client";

import { useEffect, useRef, type RefObject } from "react";
import { LineStyle, type IPriceLine, type ISeriesApi } from "lightweight-charts";
import { COLORS } from "@/components/charts/chartTheme";
import { calcResult, usePosCalc, type Level } from "@/components/terminal/PositionCalc";
import { useTmStore } from "@/lib/tmApi";

const GRAB_PX = 5;

export function usePositionTool(symbol: string, box: RefObject<HTMLDivElement | null>, series: RefObject<ISeriesApi<"Candlestick"> | null>): void {
  const calc = usePosCalc();
  const equity = useTmStore((s) => s.account?.equity);
  const instruments = useTmStore((s) => s.instruments);
  const lines = useRef<IPriceLine[]>([]);
  const mine = calc.symbol === symbol;

  // Lines.
  useEffect(() => {
    const c = series.current;
    if (!c) return;
    lines.current.forEach((l) => c.removePriceLine(l));
    lines.current = [];
    if (!mine) return;
    const res = calcResult();
    const ok = res && typeof res.r !== "string" ? res.r : null;
    const add = (price: number | null, color: string, title: string) => {
      if (price === null) return;
      lines.current.push(c.createPriceLine({ price, color, lineWidth: 2, lineStyle: LineStyle.LargeDashed, axisLabelVisible: true, title }));
    };
    add(calc.entry, COLORS.info, ok ? `CALC ${ok.side === "BUY" ? "LONG" : "SHORT"} ${ok.qty}` : "CALC ENTRY");
    add(calc.sl, COLORS.sell, ok ? `SL −${ok.lossAtSl.toFixed(2)}` : "SL");
    add(calc.tp, COLORS.buy, ok && ok.gainAtTp !== null ? `TP +${ok.gainAtTp.toFixed(2)} · ${ok.rr?.toFixed(2)}R` : "TP");
  }, [series, mine, calc.entry, calc.sl, calc.tp, calc.riskPct, calc.feePct, calc.deposit, equity, instruments]);

  // Pick and drag.
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    let drag: Level | null = null;
    const tick = () => Number(useTmStore.getState().instruments.find((i) => i.symbol === symbol)?.tick ?? 0);
    const priceAt = (clientY: number): number | null => {
      const c = series.current;
      if (!c) return null;
      const p = c.coordinateToPrice(clientY - el.getBoundingClientRect().top);
      if (p === null) return null;
      const t = tick();
      return t > 0 ? Number((Math.round(p / t) * t).toFixed(12)) : p;
    };
    const near = (clientY: number): Level | null => {
      const s = usePosCalc.getState();
      const c = series.current;
      if (!c || s.symbol !== symbol) return null;
      const y = clientY - el.getBoundingClientRect().top;
      for (const l of ["sl", "tp", "entry"] as const) {
        const v = s[l];
        const cy = v === null ? null : c.priceToCoordinate(v);
        if (cy !== null && Math.abs(cy - y) <= GRAB_PX) return l;
      }
      return null;
    };
    const down = (e: MouseEvent) => {
      if (e.button !== 0) return;
      const s = usePosCalc.getState();
      if (s.picking.length > 0 && s.symbol === symbol) {
        const p = priceAt(e.clientY);
        if (p === null) return;
        e.stopPropagation();
        e.preventDefault();
        s.setLevel(symbol, s.picking[0], p);
        usePosCalc.setState({ picking: s.picking.slice(1) });
        return;
      }
      drag = near(e.clientY);
      if (drag) {
        e.stopPropagation();
        e.preventDefault();
      }
    };
    const move = (e: MouseEvent) => {
      if (drag) {
        const p = priceAt(e.clientY);
        if (p !== null) usePosCalc.getState().setLevel(symbol, drag, p);
        return;
      }
      const s = usePosCalc.getState();
      el.style.cursor = s.picking.length > 0 && s.symbol === symbol ? "crosshair" : near(e.clientY) ? "ns-resize" : "";
    };
    const up = () => {
      drag = null;
    };
    el.addEventListener("mousedown", down, true);
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
    return () => {
      el.removeEventListener("mousedown", down, true);
        window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
    };
  }, [box, series, symbol]);
}
