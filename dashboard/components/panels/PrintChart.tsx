/**
 * Panel 1.1 — Print Chart (ref-1 "Trade Flow").
 *
 * Canvas bubble chart on a continuous millisecond time axis:
 * - every market print is a bubble at its trade price (radius ∝ log USD
 *   notional, green = buy aggressor / hit ask, red = sell aggressor / hit bid),
 *   large prints (>= shared USD threshold) get an outer ring;
 * - our paper fills are triangles (▲ buy, ▼ sell) from fillStore;
 * - our past bid/ask quotes are dashed step lines (last 30 s bright);
 * - mid line + ±1σ vol band; BOT ASK / MID / BOT BID boxes on the right axis;
 * - crosshair + hover tooltip, 1m/3m/5m/10m zoom.
 *
 * Data lives in refs (not React state) and the canvas redraws from a throttled
 * rAF loop, so 250 ms ticks never re-render React (ARCHITECTURE §5.3).
 */
"use client";

import { useEffect, useRef, useState } from "react";
import {
  drawPrintChart,
  lowerBound,
  PRINT_COLORS,
  type FillMark,
  type Print,
  type Sample,
  type YRange,
} from "@/components/charts/printChartRender";
import { useMarketStore } from "@/stores/marketStore";
import { useFillStore } from "@/stores/fillStore";
import { usePositionStore } from "@/stores/positionStore";
import { LARGE_PRINT_USD_OPTIONS, fmtUsdCompact, useUiStore } from "@/stores/uiStore";
import { useBaseAsset } from "@/hooks/usePair";
import { Badge } from "@/components/ui/Badge";
import { cn } from "@/lib/utils";
import { WARMUP_WINDOW_S } from "@/lib/format";
import type { Fill, TickData, Trade } from "@/types";

const WINDOW_OPTIONS = ["1m", "3m", "5m", "10m"] as const;
type WindowKey = (typeof WINDOW_OPTIONS)[number];
const WINDOW_MS: Record<WindowKey, number> = { "1m": 60_000, "3m": 180_000, "5m": 300_000, "10m": 600_000 };

/** Keep a bit more than the widest zoom so switching 3m→10m shows history. */
const KEEP_MS = 610_000;
const PRINT_CAP = 20_000;
const SEEN_CAP = 30_000;
const FRAME_MS = 1000 / 30;
const STALE_MS = 1_500;
const TAIL_WINDOW_MS = 60_000;
const TAIL_COUNT = 3;

interface Buffers {
  samples: Sample[];
  prints: Print[];
  seen: Set<string>;
  seenOrder: string[];
  /** server_now - client_now, smoothed (ms) */
  offset: number | null;
  lastTickAt: number;
  largeTimes: number[];
  fillCache: Map<string, FillMark>;
}

function toFillMark(f: Fill, cache: Map<string, FillMark>): FillMark {
  let m = cache.get(f.fill_id);
  if (!m) {
    m = {
      id: f.fill_id,
      t: Date.parse(f.timestamp),
      price: f.price,
      size: f.size,
      buy: f.side === "Buy",
      venue: f.venue,
      fee: f.fee,
      pnl: f.pnl,
    };
    cache.set(f.fill_id, m);
    if (cache.size > 4000) {
      const first = cache.keys().next().value;
      if (first !== undefined) cache.delete(first);
    }
  }
  return m;
}

/** Resolve the next/font CSS variable so canvas text uses JetBrains Mono. */
function monoFont(el: Element): string {
  const v = getComputedStyle(el).getPropertyValue("--font-jetbrains-mono").trim();
  return v ? `${v}, monospace` : "monospace";
}

export function PrintChart() {
  const base = useBaseAsset();
  const wrapRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);

  const [windowKey, setWindowKey] = useState<WindowKey>("3m");
  const [showBand, setShowBand] = useState(true);
  const largeUsd = useUiStore((s) => s.largePrintUsd);
  const setLargeUsd = useUiStore((s) => s.setLargePrintUsd);
  const [stale, setStale] = useState(false);
  /** seconds of history collected since mount/restart; null once the window is full */
  const [warm, setWarm] = useState<number | null>(0);
  const [tail, setTail] = useState(false);
  /** panel narrower than the full legend -> drop legend from the header */
  const [wide, setWide] = useState(false);

  const buf = useRef<Buffers>({
    samples: [],
    prints: [],
    seen: new Set(),
    seenOrder: [],
    offset: null,
    lastTickAt: 0,
    largeTimes: [],
    fillCache: new Map(),
  });
  const settings = useRef({ windowMs: WINDOW_MS["3m"], showBand: true, largeUsd, base });
  settings.current = { windowMs: WINDOW_MS[windowKey], showBand, largeUsd, base };
  const mouseRef = useRef<{ x: number; y: number } | null>(null);
  const yRangeRef = useRef<YRange | null>(null);
  const flags = useRef({ stale: false, tail: false, warm: -1 });

  // ---- ingest: marketStore ticks -> sample + print buffers ------------------
  useEffect(() => {
    const b = buf.current;

    const ingestTrades = (trades: Trade[]) => {
      const large = settings.current.largeUsd;
      for (const tr of trades) {
        const key = `${tr.venue}:${tr.trade_id}`;
        if (b.seen.has(key)) continue;
        b.seen.add(key);
        b.seenOrder.push(key);
        const t = Date.parse(tr.timestamp);
        if (!Number.isFinite(t) || !(tr.price > 0)) continue;
        const usd = tr.size * tr.price;
        b.prints.push({ id: tr.trade_id, t, price: tr.price, size: tr.size, usd, buy: tr.side === "Buy", venue: tr.venue });
        if (usd >= large) b.largeTimes.push(t);
      }
      if (b.seenOrder.length > SEEN_CAP) {
        const drop = b.seenOrder.splice(0, b.seenOrder.length - SEEN_CAP * 0.8);
        for (const k of drop) b.seen.delete(k);
      }
    };

    const trim = (now: number) => {
      const cut = now - KEEP_MS;
      const si = lowerBound(b.samples, cut);
      if (si > 200) b.samples.splice(0, si);
      // prints are near-sorted (venue clocks differ slightly); trim by count of old ones at the head
      let pi = 0;
      while (pi < b.prints.length && b.prints[pi].t < cut) pi++;
      if (pi > 500) b.prints.splice(0, pi);
      if (b.prints.length > PRINT_CAP) b.prints.splice(0, b.prints.length - PRINT_CAP);
      const li = b.largeTimes.findIndex((t) => t >= now - TAIL_WINDOW_MS);
      if (li > 0) b.largeTimes.splice(0, li);
      else if (li === -1) b.largeTimes.length = 0;
    };

    const ingestTick = (tick: TickData) => {
      const clientNow = Date.now();
      let t = Date.parse(tick.timestamp);
      if (!Number.isFinite(t)) t = clientNow;
      const off = t - clientNow;
      b.offset = b.offset === null ? off : b.offset * 0.9 + off * 0.1;
      b.lastTickAt = clientNow;
      // trades arrive newest tick first; push oldest first to keep near-order
      if (tick.trades.length) ingestTrades([...tick.trades].reverse());
      // Halted or paused = no live quotes: record "no quote" (0) instead of the stale levels.
      const uiMode = useUiStore.getState().mode;
      const halted = usePositionStore.getState().current?.halted === true || uiMode === "Killed" || uiMode === "Paused";
      const lastS = b.samples[b.samples.length - 1];
      if (tick.mid > 0 && (!lastS || t > lastS.t)) {
        b.samples.push({
          t,
          mid: tick.mid,
          up: tick.vol_band_upper,
          lo: tick.vol_band_lower,
          bid: halted ? 0 : tick.bot_bid,
          ask: halted ? 0 : tick.bot_ask,
        });
      }
      trim(t);
    };

    // seed from what is already in the store (page revisit / layout re-mount)
    const st = useMarketStore.getState();
    if (st.tape.length) ingestTrades([...st.tape].reverse());
    if (st.lastTick) ingestTick({ ...st.lastTick, trades: [] });

    return useMarketStore.subscribe((s, prev) => {
      if (s.lastTick && s.lastTick !== prev.lastTick) ingestTick(s.lastTick);
    });
  }, []);

  // ---- render loop -----------------------------------------------------------
  useEffect(() => {
    const canvas = canvasRef.current;
    const wrap = wrapRef.current;
    if (!canvas || !wrap) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    let w = 0;
    let h = 0;
    let font = monoFont(wrap);
    const resize = () => {
      const dpr = window.devicePixelRatio || 1;
      w = wrap.clientWidth;
      h = wrap.clientHeight;
      canvas.width = Math.max(1, Math.round(w * dpr));
      canvas.height = Math.max(1, Math.round(h * dpr));
      canvas.style.width = `${w}px`;
      canvas.style.height = `${h}px`;
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      font = monoFont(wrap);
      setWide(w >= 980);
    };
    resize();
    const ro = new ResizeObserver(resize);
    ro.observe(wrap);

    let raf = 0;
    let lastFrame = 0;
    const loop = (ts: number) => {
      raf = requestAnimationFrame(loop);
      if (ts - lastFrame < FRAME_MS || document.hidden) return;
      lastFrame = ts;
      const b = buf.current;
      const s = settings.current;
      const clientNow = Date.now();
      const now = clientNow + (b.offset ?? 0);

      const fills: FillMark[] = [];
      const from = now - s.windowMs - 1_000;
      for (const f of useFillStore.getState().fills) {
        const m = toFillMark(f, b.fillCache);
        if (m.t < from) break; // newest-first
        fills.push(m);
      }

      yRangeRef.current = drawPrintChart(ctx, {
        width: w,
        height: h,
        font,
        now,
        windowMs: s.windowMs,
        samples: b.samples,
        prints: b.prints,
        fills,
        largeUsd: s.largeUsd,
        showBand: s.showBand,
        base: s.base,
        mouse: mouseRef.current,
        yRange: yRangeRef.current,
      });

      const isStale = b.lastTickAt > 0 && clientNow - b.lastTickAt > STALE_MS;
      if (isStale !== flags.current.stale) {
        flags.current.stale = isStale;
        setStale(isStale);
      }
      const first = b.samples.length ? b.samples[0].t : now;
      const collected = Math.max(0, Math.floor((now - first) / 1000));
      const wantS = Math.min(WARMUP_WINDOW_S, Math.round(s.windowMs / 1000));
      const warmVal = collected >= wantS ? null : collected;
      const warmKey = warmVal === null ? -2 : warmVal;
      if (warmKey !== flags.current.warm) {
        flags.current.warm = warmKey;
        setWarm(warmVal);
      }
      const isTail = b.largeTimes.filter((t) => t >= now - TAIL_WINDOW_MS).length >= TAIL_COUNT;
      if (isTail !== flags.current.tail) {
        flags.current.tail = isTail;
        setTail(isTail);
      }
    };
    raf = requestAnimationFrame(loop);

    return () => {
      cancelAnimationFrame(raf);
      ro.disconnect();
    };
  }, []);

  const onMove = (e: React.MouseEvent<HTMLCanvasElement>) => {
    const r = e.currentTarget.getBoundingClientRect();
    mouseRef.current = { x: e.clientX - r.left, y: e.clientY - r.top };
  };

  return (
    <div className="panel">
      <div className="panel-header gap-3">
        <div className="flex items-baseline gap-2 min-w-0 whitespace-nowrap">
          <h3 className="panel-title">Print Chart</h3>
          <span className="font-data text-xs text-text-muted">({windowKey} window)</span>
        </div>
        <div className={cn("items-center gap-3 font-data text-xs text-text-secondary min-w-0", wide ? "flex" : "hidden")}>
          <span className="flex items-center gap-1">
            <i className="inline-block w-2 h-2 rounded-full" style={{ background: PRINT_COLORS.buy }} />
            Buy Aggressor (Hit Ask)
          </span>
          <span className="flex items-center gap-1">
            <i className="inline-block w-2 h-2 rounded-full" style={{ background: PRINT_COLORS.sell }} />
            Sell Aggressor (Hit Bid)
          </span>
          <span style={{ color: PRINT_COLORS.ourBuy }}>▲ Our Buy Fill</span>
          <span style={{ color: PRINT_COLORS.ourSell }}>▼ Our Sell Fill</span>
        </div>
        <div className="flex items-center gap-2 shrink-0">
          {tail && <Badge variant="xlarge">!! Large Print Tail</Badge>}
          {stale && <Badge variant="stale">Stale</Badge>}
          <span className="font-ui text-xs text-text-muted">Zoom:</span>
          <div className="flex items-center gap-0.5">
            {WINDOW_OPTIONS.map((wk) => (
              <button
                key={wk}
                onClick={() => setWindowKey(wk)}
                className={cn(
                  "font-data text-xs px-1.5 py-0.5 rounded-sm border",
                  windowKey === wk
                    ? "border-info text-info bg-info/10"
                    : "border-bg-border text-text-muted hover:text-text-secondary",
                )}
              >
                {wk}
              </button>
            ))}
          </div>
        </div>
      </div>
      <div ref={wrapRef} className="panel-body p-0 relative overflow-hidden">
        <canvas
          ref={canvasRef}
          className="absolute inset-0 cursor-crosshair"
          onMouseMove={onMove}
          onMouseLeave={() => {
            mouseRef.current = null;
          }}
        />
        {warm !== null && (
          <div
            role="status"
            className="absolute left-[70px] top-2 z-10 font-data text-xs text-warn border border-warn/40 bg-bg-secondary/90 rounded-sm px-2 py-0.5 pointer-events-none"
          >
            collecting {warm}s / {Math.min(WARMUP_WINDOW_S, Math.round(WINDOW_MS[windowKey] / 1000))}s
          </div>
        )}
        <div className="absolute left-[70px] bottom-[26px] flex items-center gap-3 font-data text-xs pointer-events-none">
          <button
            type="button"
            onClick={() => setShowBand((v) => !v)}
            className="pointer-events-auto flex items-center gap-1 text-text-secondary hover:text-text-primary"
          >
            <span className={cn("inline-block w-2.5 h-2.5 border border-text-muted", showBand && "bg-text-muted/60")} />
            VOL BAND (±1σ)
          </button>
          <span style={{ color: PRINT_COLORS.sell }}>- - Past Ask Quotes (30s)</span>
          <span style={{ color: PRINT_COLORS.buy }}>- - Past Bid Quotes (30s)</span>
        </div>
      </div>
      <div className="panel-footer flex items-center justify-between gap-2">
        <span className="truncate">Bubble size = trade notional (USD, log scale)</span>
        <span className="flex items-center gap-1 shrink-0">
          Large print ≥
          {LARGE_PRINT_USD_OPTIONS.map((t) => (
            <button
              key={t}
              onClick={() => setLargeUsd(t)}
              className={cn(
                "px-1 rounded-sm border",
                largeUsd === t ? "border-info text-info" : "border-transparent text-text-muted hover:text-text-secondary",
              )}
            >
              {fmtUsdCompact(t)}
            </button>
          ))}
        </span>
      </div>
    </div>
  );
}
