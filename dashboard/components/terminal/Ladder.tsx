/**
 * DOM ladder (F2-04): canvas rows at `tick x stepMult`, bid / ask sizes with
 * bars, best bid / ask, session volume at price per row, own orders and stops,
 * the position entry line with live P&L. Paper only.
 *
 * F2-07: densities from `tm_density` (server thresholds: auto k x median row,
 * k x traded per minute, or manual sizes) are colored big / huge with their
 * resting age and touch count; iceberg suspects (`tm_iceberg`, last 2 min)
 * get an ICE mark at their price. The volume column is the session
 * volume-at-price histogram (6 h profile + live prints, buy / sell split); a
 * label says when the older part of that profile is still loading (S-04c).
 *
 * Sizes come from the deep local book (`tm_depth`, F2-06: server-side rows at
 * the step, with the resting age of each row) when it is synced at the current
 * step, else from the top-20 `tm_book` aggregated here.
 *
 * Mouse: left click = buy limit at the row, right click = sell limit,
 * shift + click = stop market (buy above / sell below the last price),
 * click in the orders column = cancel the orders on that row; the protecting
 * stop of a position (SL) stays, the server says why (TERM-01).
 * Wheel scrolls; the ladder recenters when the mid leaves the middle half.
 */
"use client";

import { useEffect, useRef } from "react";
import { cancelOrder, decimalsOf, placeOrder, useTmStore } from "@/lib/tmApi";
import { isWaiting, levelOf } from "@/lib/tmTicket";
import type { TmOrder } from "@/types";

const ROW_H = 16;
const COL_ORDERS = 64;
const COL_PRICE = 84;
const COL_VOL = 72;

const C = {
  bg: "#070a0f",
  bidBg: "rgba(61,220,132,0.07)",
  askBg: "rgba(255,92,92,0.07)",
  bidBar: "rgba(61,220,132,0.35)",
  askBar: "rgba(255,92,92,0.35)",
  big: "rgba(251,191,36,0.55)",
  huge: "rgba(217,70,239,0.7)",
  ice: "#22d3ee",
  bestBid: "rgba(61,220,132,0.22)",
  bestAsk: "rgba(255,92,92,0.22)",
  grid: "#141b26",
  text: "#e6e9ef",
  muted: "#5d6878",
  buy: "#3ddc84",
  sell: "#ff5c5c",
  warn: "#fbbf24",
  info: "#5aa9ff",
  hover: "rgba(90,169,255,0.12)",
};

/** Ladder cursor, read by the `V` hotkey. */
export const ladderCursor: { price: number | null } = { price: null };

const ladderCmd = { recenter: false };

interface View {
  center: number | null;
  symbol: string;
  step: number;
}

function fmtSize(v: number): string {
  if (v >= 1e6) return `${(v / 1e6).toFixed(2)}M`;
  if (v >= 1e4) return `${(v / 1e3).toFixed(1)}k`;
  if (v >= 100) return v.toFixed(0);
  if (v >= 1) return v.toFixed(2);
  return v.toFixed(4).replace(/0+$/, "");
}

/** Resting age of a row: 12s, 4m, 2h. */
function fmtAge(sec: number): string {
  if (sec < 60) return `${Math.floor(sec)}s`;
  if (sec < 3600) return `${Math.floor(sec / 60)}m`;
  return `${Math.floor(sec / 3600)}h`;
}

export function Ladder() {
  const loading = useTmStore((s) => s.vap?.symbol === s.symbol && s.vap.history === "loading");
  const wrap = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const view = useRef<View>({ center: null, symbol: "", step: 0 });
  const hoverRow = useRef<number | null>(null);
  const frame = useRef<number | null>(null);

  useEffect(() => {
    const cv = canvas.current;
    const box = wrap.current;
    if (!cv || !box) return;

    const geometry = () => {
      const { instruments, symbol, stepMult } = useTmStore.getState();
      const inst = instruments.find((i) => i.symbol === symbol);
      const tick = inst ? Number(inst.tick) : 0;
      return { inst, step: tick * stepMult, rows: Math.max(1, Math.floor(box.clientHeight / ROW_H)), decimals: inst ? decimalsOf(inst.tick) : 2 };
    };

    const rowPrice = (row: number, rows: number, step: number) => {
      const c = view.current.center ?? 0;
      return c + (Math.floor(rows / 2) - row) * step;
    };

    const draw = () => {
      frame.current = null;
      const s = useTmStore.getState();
      const { inst, step, rows, decimals } = geometry();
      const dpr = window.devicePixelRatio || 1;
      const w = box.clientWidth;
      const h = box.clientHeight;
      if (cv.width !== Math.round(w * dpr) || cv.height !== Math.round(h * dpr)) {
        cv.width = Math.round(w * dpr);
        cv.height = Math.round(h * dpr);
        cv.style.width = `${w}px`;
        cv.style.height = `${h}px`;
      }
      const g = cv.getContext("2d");
      if (!g) return;
      g.setTransform(dpr, 0, 0, dpr, 0, 0);
      g.fillStyle = C.bg;
      g.fillRect(0, 0, w, h);
      g.font = "11px JetBrains Mono, monospace";
      g.textBaseline = "middle";

      const book = s.book;
      if (!inst || !(step > 0) || !book || (!book.bids.length && !book.asks.length)) {
        g.fillStyle = C.muted;
        g.fillText(inst ? "waiting for the book..." : "loading instruments...", 12, 20);
        return;
      }
      const bestBid = book.bids[0]?.[0] ?? null;
      const bestAsk = book.asks[0]?.[0] ?? null;
      const mid = bestBid !== null && bestAsk !== null ? (bestBid + bestAsk) / 2 : (bestBid ?? bestAsk ?? 0);
      const snap = (p: number) => Math.round(p / step) * step;
      const v = view.current;
      if (v.symbol !== s.symbol || v.step !== step || v.center === null || ladderCmd.recenter) {
        ladderCmd.recenter = false;
        v.symbol = s.symbol;
        v.step = step;
        v.center = snap(mid);
      }
      const half = Math.floor(rows / 2);
      const offRows = Math.abs(mid - (v.center ?? mid)) / step;
      if (offRows > half * 0.5) v.center = snap(mid);

      // Rows: deep book at this step, else aggregate tm_book (bids floor, asks ceil).
      const key = (p: number) => Math.round(p / step);
      const bids = new Map<number, number>();
      const asks = new Map<number, number>();
      const since = new Map<number, number>();
      const deep = s.depth;
      const useDeep = !!deep && deep.synced && deep.symbol === s.symbol && deep.step === s.stepMult;
      if (useDeep && deep) {
        deep.bids.forEach(([q, t], p) => {
          bids.set(key(p), q);
          since.set(key(p), t);
        });
        deep.asks.forEach(([q, t], p) => {
          asks.set(key(p), q);
          since.set(key(p), t);
        });
      } else {
        for (const [p, q] of book.bids) bids.set(key(Math.floor(p / step + 1e-9) * step), (bids.get(key(Math.floor(p / step + 1e-9) * step)) ?? 0) + q);
        for (const [p, q] of book.asks) asks.set(key(Math.ceil(p / step - 1e-9) * step), (asks.get(key(Math.ceil(p / step - 1e-9) * step)) ?? 0) + q);
      }
      // Bar scale and the big-size median over the visible rows only.
      const visible: number[] = [];
      for (let r = 0; r < rows; r++) {
        const k = key(rowPrice(r, rows, step));
        const q = asks.get(k) ?? bids.get(k);
        if (q !== undefined) visible.push(q);
      }
      const sizes = visible.sort((a, b) => a - b);
      const median = sizes.length ? sizes[Math.floor(sizes.length / 2)] : 0;
      const maxSize = sizes.length ? sizes[sizes.length - 1] : 1;

      // Session volume at price (row index = floor(price / step)), else the tape window.
      let vol = new Map<number, { b: number; s: number }>();
      if (s.vap && s.vap.symbol === s.symbol && Math.abs(s.vap.step - step) < step * 1e-6) {
        vol = s.vap.levels;
      } else {
        for (const t of s.tape) {
          if (t.liq) continue;
          const k = Math.floor(t.price / step + 1e-9);
          const e = vol.get(k) ?? { b: 0, s: 0 };
          if (t.side === "BUY") e.b += t.qty;
          else e.s += t.qty;
          vol.set(k, e);
        }
      }
      let maxVol = 1e-12;
      for (let r = 0; r < rows; r++) {
        const e = vol.get(key(rowPrice(r, rows, step)));
        if (e) maxVol = Math.max(maxVol, e.b + e.s);
      }

      // Densities (server, at this step) and iceberg suspects.
      const dens = new Map<number, { huge: boolean; touches: number }>();
      const densOn = !!s.density && s.density.symbol === s.symbol && s.density.step === s.stepMult;
      if (densOn && s.density) for (const l of s.density.levels) dens.set(key(l.p), { huge: l.huge, touches: l.touches });
      const ice = new Map<number, number>();
      for (const i of s.icebergs) ice.set(key(Math.floor(i.p / step + 1e-9) * step), i.traded);

      // Own orders by row.
      const mine = new Map<number, TmOrder[]>();
      for (const o of s.account?.open_orders ?? []) {
        if (o.symbol !== s.symbol) continue;
        const p = levelOf(o);
        if (p === null) continue;
        const k = key(Math.round(p / step) * step);
        mine.set(k, [...(mine.get(k) ?? []), o]);
      }
      const pos = s.account?.positions.find((p) => p.symbol === s.symbol) ?? null;

      const sizeX = COL_ORDERS;
      const sizeW = Math.max(40, w - COL_ORDERS - COL_PRICE - COL_VOL);
      const priceX = sizeX + sizeW;
      const volX = priceX + COL_PRICE;

      for (let r = 0; r < rows; r++) {
        const price = rowPrice(r, rows, step);
        const k = key(price);
        const y = r * ROW_H;
        const isAsk = bestAsk !== null && price >= bestAsk - step / 2;
        const isBid = bestBid !== null && price <= bestBid + step / 2;
        const b = bids.get(k);
        const a = asks.get(k);
        g.fillStyle = isAsk ? C.askBg : isBid ? C.bidBg : C.bg;
        g.fillRect(0, y, w, ROW_H);
        if (bestAsk !== null && k === key(Math.ceil(bestAsk / step - 1e-9) * step)) {
          g.fillStyle = C.bestAsk;
          g.fillRect(priceX, y, COL_PRICE, ROW_H);
        }
        if (bestBid !== null && k === key(Math.floor(bestBid / step + 1e-9) * step)) {
          g.fillStyle = C.bestBid;
          g.fillRect(priceX, y, COL_PRICE, ROW_H);
        }
        if (hoverRow.current === r) {
          g.fillStyle = C.hover;
          g.fillRect(0, y, w, ROW_H);
        }
        const size = a ?? b;
        if (size !== undefined) {
          const bw = Math.max(1, (size / maxSize) * (sizeW - 4));
          const dn = dens.get(k);
          const bigLocal = !densOn && median > 0 && size >= median * 4;
          g.fillStyle = dn ? (dn.huge ? C.huge : C.big) : bigLocal ? C.big : a !== undefined ? C.askBar : C.bidBar;
          g.fillRect(priceX - bw, y + 2, bw, ROW_H - 4);
          g.fillStyle = C.text;
          g.textAlign = "right";
          g.fillText(fmtSize(size), priceX - 4, y + ROW_H / 2);
          const t0 = since.get(k);
          const age = t0 && deep ? (deep.ts - t0) / 1000 : 0;
          if ((age >= 5 || dn) && sizeW > 90) {
            g.fillStyle = dn ? C.text : C.muted;
            g.textAlign = "left";
            const touch = dn && dn.touches > 0 ? ` T${dn.touches}` : "";
            g.fillText(`${age >= 1 ? fmtAge(age) : ""}${touch}`, sizeX + 4, y + ROW_H / 2);
          }
        }
        g.textAlign = "center";
        g.fillStyle = isAsk ? C.sell : isBid ? C.buy : C.muted;
        g.fillText(price.toFixed(decimals), priceX + COL_PRICE / 2, y + ROW_H / 2);
        if (ice.has(k)) {
          g.strokeStyle = C.ice;
          g.strokeRect(priceX + 1, y + 1, COL_PRICE - 2, ROW_H - 2);
          g.fillStyle = C.ice;
          g.textAlign = "left";
          g.font = "9px JetBrains Mono, monospace";
          g.fillText("ICE", priceX + 2, y + ROW_H / 2);
          g.font = "11px JetBrains Mono, monospace";
        }
        const tv = vol.get(k);
        if (tv) {
          const total = tv.b + tv.s;
          const vw = (total / maxVol) * (COL_VOL - 6);
          const bwv = total > 0 ? (tv.b / total) * vw : 0;
          g.fillStyle = C.bidBar;
          g.fillRect(volX + 2, y + 3, bwv, ROW_H - 6);
          g.fillStyle = C.askBar;
          g.fillRect(volX + 2 + bwv, y + 3, vw - bwv, ROW_H - 6);
          g.fillStyle = C.text;
          g.textAlign = "left";
          g.fillText(fmtSize(total), volX + 4, y + ROW_H / 2);
        }
        const os = mine.get(k);
        if (os) {
          const qty = os.reduce((acc, o) => acc + (o.qty - o.filled), 0);
          const stop = os.some(isWaiting);
          const guard = os.some((o) => o.protective);
          const buy = os[0].side === "BUY";
          g.fillStyle = stop ? C.warn : buy ? C.buy : C.sell;
          g.fillRect(2, y + 1, COL_ORDERS - 4, ROW_H - 2);
          g.fillStyle = C.bg;
          g.textAlign = "left";
          g.fillText(`${guard ? "SL" : stop ? "ST" : buy ? "B" : "S"} ${fmtSize(qty)}`, 5, y + ROW_H / 2);
        }
        g.strokeStyle = C.grid;
        g.beginPath();
        g.moveTo(0, y + ROW_H - 0.5);
        g.lineTo(w, y + ROW_H - 0.5);
        g.stroke();
      }

      // Position entry line.
      if (pos && pos.qty !== 0 && v.center !== null) {
        const r = half - (pos.avg_entry - v.center) / step;
        const y = r * ROW_H + ROW_H / 2;
        if (y > 0 && y < h) {
          g.strokeStyle = C.info;
          g.setLineDash([4, 3]);
          g.beginPath();
          g.moveTo(0, y);
          g.lineTo(w, y);
          g.stroke();
          g.setLineDash([]);
          g.fillStyle = pos.unrealized >= 0 ? C.buy : C.sell;
          g.textAlign = "left";
          const label = `${pos.qty > 0 ? "LONG" : "SHORT"} ${Math.abs(pos.qty)} @ ${pos.avg_entry.toFixed(decimals)}  ${pos.unrealized >= 0 ? "+" : ""}${pos.unrealized.toFixed(2)}`;
          g.fillText(label, COL_ORDERS + 4, y - 7);
        }
      }
    };

    const schedule = () => {
      if (frame.current === null) frame.current = window.requestAnimationFrame(draw);
    };
    const unsub = useTmStore.subscribe(schedule);
    const ro = new ResizeObserver(schedule);
    ro.observe(box);

    const rowAt = (e: MouseEvent) => Math.floor((e.clientY - cv.getBoundingClientRect().top) / ROW_H);
    const onMove = (e: MouseEvent) => {
      const { step, rows } = geometry();
      const r = rowAt(e);
      hoverRow.current = r;
      ladderCursor.price = view.current.center === null ? null : rowPrice(r, rows, step);
      schedule();
    };
    const onLeave = () => {
      hoverRow.current = null;
      ladderCursor.price = null;
      schedule();
    };
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const { step } = geometry();
      if (view.current.center !== null && step > 0) view.current.center += (e.deltaY < 0 ? 3 : -3) * step;
      schedule();
    };
    const onDown = (e: MouseEvent) => {
      if (e.button !== 0 && e.button !== 2) return;
      e.preventDefault();
      const { step, rows } = geometry();
      if (view.current.center === null || !(step > 0)) return;
      const price = rowPrice(rowAt(e), rows, step);
      const x = e.clientX - cv.getBoundingClientRect().left;
      const s = useTmStore.getState();
      if (x < COL_ORDERS) {
        const k = Math.round(price / step);
        for (const o of s.account?.open_orders ?? []) {
          const p = levelOf(o);
          if (o.symbol === s.symbol && p !== null && Math.round(p / step) === k) void cancelOrder(o.client_id);
        }
        return;
      }
      const side = e.button === 0 ? "BUY" : "SELL";
      if (e.shiftKey) void placeOrder({ side, kind: "stop_market", trigger: price });
      else void placeOrder({ side, kind: "limit", price });
    };
    const onMenu = (e: MouseEvent) => e.preventDefault();
    cv.addEventListener("mousemove", onMove);
    cv.addEventListener("mouseleave", onLeave);
    cv.addEventListener("wheel", onWheel, { passive: false });
    cv.addEventListener("mousedown", onDown);
    cv.addEventListener("contextmenu", onMenu);
    schedule();
    return () => {
      unsub();
      ro.disconnect();
      cv.removeEventListener("mousemove", onMove);
      cv.removeEventListener("mouseleave", onLeave);
      cv.removeEventListener("wheel", onWheel);
      cv.removeEventListener("mousedown", onDown);
      cv.removeEventListener("contextmenu", onMenu);
      if (frame.current !== null) window.cancelAnimationFrame(frame.current);
      // `schedule` waits for a frame that is set: left over, the next mount (next dev mounts twice) never draws.
      frame.current = null;
    };
  }, []);

  return (
    <div ref={wrap} className="relative h-full w-full overflow-hidden select-none" aria-label="DOM ladder">
      <canvas ref={canvas} className="absolute inset-0 cursor-crosshair" />
      {loading && (
        <span
          role="status"
          className="pointer-events-none absolute right-0 top-0 bg-bg-elevated px-1 text-[10px] font-mono text-warn"
        >
          vol loading...
        </span>
      )}
    </div>
  );
}

/** Recenters the ladder on the mid at the next frame. */
export function recenterLadder(): void {
  ladderCmd.recenter = true;
  useTmStore.setState({});
}
