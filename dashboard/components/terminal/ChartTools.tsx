/**
 * TERM-02 tools of a candle chart: the liquidity heatmap switch and the drawings
 * (horizontal line, trend line, rectangle). A hook, not a component: its effects
 * must run after the chart's own (the series has to exist, and the position
 * tool's mouse handler has to come first).
 *
 * Nothing here sends an order. Keys: Escape (cancel / deselect) and Delete or
 * Backspace (delete the selected drawing). Every trading hotkey is one printable
 * character (lib/workspace `bindableKey`), so none of these three can be one.
 */
"use client";

import { useEffect, useRef, useState, type MutableRefObject, type ReactNode, type RefObject } from "react";
import type { IChartApi, ISeriesApi } from "lightweight-charts";
import { create } from "zustand";
import { chartAxis } from "@/components/terminal/chartAxis";
import { DrawingLayer, type PaintedShape } from "@/components/terminal/drawingLayer";
import { loadDrawings, useDrawingStore } from "@/components/terminal/drawingStore";
import { HeatmapLayer, acquireHeat, useHeatStatus } from "@/components/terminal/heatmapLayer";
import { moveDrawing, timeToX, topHit, xToTime, type Anchor, type Drawing, type DrawingKind } from "@/lib/drawings";
import { decimalsOf, useTmStore } from "@/lib/tmApi";
import { cn } from "@/lib/utils";

const HEAT_KEY = "mm_tm_heat";
/** Distance that still grabs a drawing, and that turns a press into a drag. */
const GRAB_PX = 5;
const TOOLS: [DrawingKind, string, string][] = [
  ["hline", "―", "Horizontal line"],
  ["trend", "╱", "Trend line"],
  ["rect", "▭", "Rectangle"],
];

/** The heatmap switch is one for all charts; off until turned on. */
const useHeatPref = create<{ on: boolean; set: (on: boolean) => void }>((set) => ({
  on: false,
  set: (on) => {
    try {
      window.localStorage.setItem(HEAT_KEY, on ? "1" : "0");
    } catch {
      /* this session only */
    }
    set({ on });
  },
}));

interface Args {
  symbol: string;
  /** The chart shows the trading symbol, whose book the page receives. */
  live: boolean;
  box: RefObject<HTMLDivElement | null>;
  chart: MutableRefObject<IChartApi | null>;
  candles: MutableRefObject<ISeriesApi<"Candlestick"> | null>;
  lastBar: MutableRefObject<{ t: number } | null>;
  stepMs: number;
}

interface Draft {
  kind: "trend" | "rect";
  a: Anchor;
  b: Anchor;
  /** Where the press started, px. */
  x: number;
  y: number;
}

function typing(target: EventTarget | null): boolean {
  const el = target as HTMLElement | null;
  if (!el) return false;
  return el.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(el.tagName) || el.closest("[role=dialog]") !== null;
}

const newId = () => `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

export function useChartTools(args: Args): ReactNode {
  const { symbol, live, box, chart, candles } = args;
  const heatOn = useHeatPref((s) => s.on);
  const heatSince = useHeatStatus((s) => s.since);
  const heatLive = useHeatStatus((s) => s.live);
  const count = useDrawingStore((s) => s.map[symbol]?.length ?? 0);
  const selected = useDrawingStore((s) => (s.selected?.symbol === symbol ? s.selected.id : null));
  const [tool, setToolState] = useState<DrawingKind | null>(null);
  /** Read by the event handlers and the painters, which outlive a render. */
  const now = useRef(args);
  now.current = args;
  const toolRef = useRef<DrawingKind | null>(null);
  const draft = useRef<Draft | null>(null);
  const layer = useRef<DrawingLayer | null>(null);

  const setTool = (t: DrawingKind | null) => {
    toolRef.current = t;
    draft.current = null;
    setToolState(t);
    if (box.current) {
      box.current.style.cursor = t ? "crosshair" : "";
      // the labels of the alerts let the clicks of a drawing through
      box.current.toggleAttribute("data-drawing", t !== null);
    }
    layer.current?.redraw();
  };

  const axis = () => chartAxis(now.current.chart.current, now.current.lastBar.current?.t ?? null, now.current.stepMs);

  const shapes = (): PaintedShape[] => {
    const ax = axis();
    const series = now.current.candles.current;
    if (!ax || !series) return [];
    const st = useDrawingStore.getState();
    const sym = now.current.symbol;
    const list: Drawing[] = st.map[sym] ?? [];
    const d = draft.current;
    const all: Drawing[] = d ? [...list, { id: "", kind: d.kind, a: d.a, b: d.b }] : list;
    const out: PaintedShape[] = [];
    for (const x of all) {
      const y1 = series.priceToCoordinate(x.kind === "hline" ? x.p : x.a.p);
      const y2 = series.priceToCoordinate(x.kind === "hline" ? x.p : x.b.p);
      if (y1 === null || y2 === null) continue;
      const x1 = x.kind === "hline" ? 0 : timeToX(ax, x.a.t);
      const x2 = x.kind === "hline" ? 0 : timeToX(ax, x.b.t);
      out.push({ id: x.id, shape: { kind: x.kind, x1, y1, x2, y2 }, selected: x.id === "" || (st.selected?.symbol === sym && st.selected.id === x.id) });
    }
    return out;
  };

  useEffect(() => {
    loadDrawings();
    try {
      if (window.localStorage.getItem(HEAT_KEY) === "1") useHeatPref.setState({ on: true });
    } catch {
      /* off */
    }
  }, []);

  // Heatmap: only while switched on, and only on a chart of the trading symbol.
  useEffect(() => {
    const series = candles.current;
    if (!heatOn || !live || !series) return;
    const heat = new HeatmapLayer(axis);
    series.attachPrimitive(heat);
    const release = acquireHeat(heat.redraw);
    return () => {
      release();
      // the latest value on purpose: on unmount the chart is already gone, and its series with it
      // eslint-disable-next-line react-hooks/exhaustive-deps
      if (chart.current) series.detachPrimitive(heat);
    };
  }, [heatOn, live, symbol]); // eslint-disable-line react-hooks/exhaustive-deps -- refs only

  // Drawing layer.
  useEffect(() => {
    const series = candles.current;
    if (!series) return;
    const painted = new DrawingLayer(shapes);
    series.attachPrimitive(painted);
    layer.current = painted;
    const off = useDrawingStore.subscribe(painted.redraw);
    return () => {
      off();
      layer.current = null;
      // eslint-disable-next-line react-hooks/exhaustive-deps -- as above
      if (chart.current) series.detachPrimitive(painted);
    };
  }, []); // eslint-disable-line react-hooks/exhaustive-deps -- refs only

  // Mouse and keys.
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    let drag: { id: string; orig: Drawing; from: Anchor; moved: boolean } | null = null;

    const point = (e: MouseEvent) => {
      const c = chart.current;
      if (!c) return null;
      const r = el.getBoundingClientRect();
      const x = e.clientX - r.left;
      const y = e.clientY - r.top;
      // the price and time scales keep their own mouse behaviour
      const inside = x >= 0 && y >= 0 && x < c.timeScale().width() && y < r.height - c.timeScale().height();
      return { x, y, inside };
    };
    const snap = (p: number) => {
      const tick = useTmStore.getState().instruments.find((i) => i.symbol === symbol)?.tick;
      return tick && Number(tick) > 0 ? Number((Math.round(p / Number(tick)) * Number(tick)).toFixed(decimalsOf(tick))) : p;
    };
    const anchorAt = (x: number, y: number): Anchor | null => {
      const ax = axis();
      const price = candles.current?.coordinateToPrice(y) ?? null;
      if (!ax || price === null) return null;
      const p = snap(price);
      return p > 0 ? { t: Math.round(xToTime(ax, x)), p } : null;
    };
    const add = (d: Drawing) => {
      useDrawingStore.getState().put(symbol, d, true);
      useDrawingStore.getState().select(symbol, d.id);
      setTool(null);
    };
    const finish = (b: Anchor) => {
      const d = draft.current;
      if (d) add({ id: newId(), kind: d.kind, a: d.a, b });
    };

    const down = (e: MouseEvent) => {
      // the position tool is asked first (same element): what it took is not ours
      if (e.button !== 0 || e.defaultPrevented) return;
      const pt = point(e);
      if (!pt?.inside) return;
      const take = () => {
        e.stopPropagation();
        e.preventDefault();
      };
      const kind = toolRef.current;
      const store = useDrawingStore.getState();
      if (kind) {
        take();
        const at = anchorAt(pt.x, pt.y);
        if (!at) return;
        if (kind === "hline") add({ id: newId(), kind, p: at.p });
        else if (draft.current) finish(at);
        else {
          draft.current = { kind, a: at, b: at, x: pt.x, y: pt.y };
          layer.current?.redraw();
        }
        return;
      }
      const id = topHit(shapes(), pt.x, pt.y, GRAB_PX);
      store.select(symbol, id);
      const orig = store.map[symbol]?.find((d) => d.id === id);
      const from = orig ? anchorAt(pt.x, pt.y) : null;
      if (orig && from) {
        take();
        drag = { id: orig.id, orig, from, moved: false };
      }
    };
    const move = (e: MouseEvent) => {
      const pt = point(e);
      if (!pt) return;
      if (drag || draft.current) {
        const at = anchorAt(pt.x, pt.y);
        if (!at) return;
        if (drag) {
          const d = moveDrawing(drag.orig, at.t - drag.from.t, at.p - drag.from.p);
          const snapped: Drawing = d.kind === "hline" ? { ...d, p: snap(d.p) } : { ...d, a: { t: d.a.t, p: snap(d.a.p) }, b: { t: d.b.t, p: snap(d.b.p) } };
          drag.moved = true;
          useDrawingStore.getState().put(symbol, snapped, false);
        } else if (draft.current) {
          draft.current.b = at;
          layer.current?.redraw();
        }
        return;
      }
      if (!pt.inside) return;
      if (toolRef.current) el.style.cursor = "crosshair";
      else if (el.style.cursor !== "ns-resize" && topHit(shapes(), pt.x, pt.y, GRAB_PX)) el.style.cursor = "move";
      else if (el.style.cursor === "move") el.style.cursor = "";
    };
    const up = (e: MouseEvent) => {
      if (drag) {
        if (drag.moved) useDrawingStore.getState().save();
        drag = null;
        return;
      }
      const d = draft.current;
      const pt = d ? point(e) : null;
      if (!d || !pt || Math.hypot(pt.x - d.x, pt.y - d.y) <= GRAB_PX) return;
      const at = anchorAt(pt.x, pt.y);
      if (at) finish(at);
    };
    const key = (e: KeyboardEvent) => {
      if (e.ctrlKey || e.metaKey || e.altKey || typing(e.target)) return;
      const store = useDrawingStore.getState();
      if (e.key === "Escape") {
        if (toolRef.current) setTool(null);
        else store.select(symbol, null);
      } else if ((e.key === "Delete" || e.key === "Backspace") && store.selected?.symbol === symbol) {
        e.preventDefault();
        drag = null;
        store.remove(symbol, store.selected.id);
      }
    };

    el.addEventListener("mousedown", down, true);
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
    window.addEventListener("keydown", key);
    return () => {
      el.removeEventListener("mousedown", down, true);
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
      window.removeEventListener("keydown", key);
      draft.current = null;
    };
  }, [box, chart, candles, symbol]); // eslint-disable-line react-hooks/exhaustive-deps -- the rest is read through refs

  const btn = "rounded px-1.5 leading-5 text-text-muted hover:bg-bg-tertiary hover:text-text-primary disabled:opacity-40";
  const on = "bg-bg-tertiary text-text-primary";
  return (
    // the buttons never take the focus: Space and the letters stay trading hotkeys
    <div
      // one line at any width: a narrow chart clips the status first, then scrolls
      className="absolute left-1 top-1 z-10 flex max-w-[calc(100%-5rem)] items-center gap-0.5 overflow-x-auto whitespace-nowrap rounded bg-bg-secondary/80 px-0.5 text-[11px] font-ui [scrollbar-width:none]"
      onMouseDown={(e) => e.preventDefault()}
    >
      <button
        type="button"
        aria-pressed={heatOn}
        disabled={!live}
        title={live ? "Liquidity heatmap: resting size of the book, colour by quantile" : "No book: the page receives the trading symbol's book only"}
        className={cn(btn, heatOn && live && on)}
        onClick={() => useHeatPref.getState().set(!heatOn)}
      >
        Heat
      </button>
      {TOOLS.map(([kind, glyph, label]) => (
        <button
          key={kind}
          type="button"
          aria-label={label}
          aria-pressed={tool === kind}
          title={`${label} (Esc: cancel)`}
          className={cn(btn, tool === kind && on)}
          onClick={() => setTool(tool === kind ? null : kind)}
        >
          {glyph}
        </button>
      ))}
      {selected && (
        <button type="button" title="Delete the selected drawing (Del)" className={btn} onClick={() => useDrawingStore.getState().remove(symbol, selected)}>
          Del
        </button>
      )}
      {count > 0 && (
        <button
          type="button"
          title={`Delete all drawings of ${symbol}`}
          className={btn}
          onClick={() => {
            if (window.confirm(`Delete all ${count} drawings of ${symbol}?`)) useDrawingStore.getState().clear(symbol);
          }}
        >
          Clear
        </button>
      )}
      {heatOn && live && (
        <span data-testid="heat-status" className="px-1 font-data text-text-muted">
          {/* UTC, like the chart's time axis */}
          {heatSince === null ? "collecting…" : `since ${new Date(heatSince).toISOString().slice(11, 16)}`}
          {heatSince !== null && !heatLive && <span className="text-warn"> · gap</span>}
        </span>
      )}
    </div>
  );
}
