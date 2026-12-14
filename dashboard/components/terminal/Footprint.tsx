/**
 * Footprint chart (F2-09), canvas. Bars from `GET /api/tm/footprint` (shared
 * indicators, F2-08) for the ladder symbol: per price cell bid x ask, delta or
 * volume; POC box and value-area line per bar; diagonal imbalances in bold
 * (stacked runs get an edge stripe); delta + volume rows under the bars; CVD
 * and open-interest panes; the window's volume profile on the right; bars
 * found by the cluster search (F2-11, same bar size) get a cyan mark.
 *
 * Time bars refresh incrementally every 2 s (from the last bar's open), tick
 * and range bars reload the window every 5 s. A history that came back partial
 * is asked again by `HistoryPacer` until it is complete (S-04c).
 *
 * Wheel pans price, shift + wheel scrolls bars, ctrl + wheel zooms rows, double
 * click returns to the live edge and the auto fit (the visible bars' price
 * range fills the price pane). The price area is clipped: cells, wicks and POC
 * boxes never draw over the delta / volume rows or the CVD and OI panes.
 */
"use client";

import { useEffect, useRef, useState } from "react";
import { HistoryPacer, sourceName, type HistoryState } from "@/lib/history";
import { decimalsOf, loadFootprint, loadProfile, useTmStore } from "@/lib/tmApi";
import type { TmFpBar, TmFpCell, TmProfile } from "@/types";

type Mode = "bidask" | "delta" | "volume";

const BARS = ["1m", "5m", "15m", "t500", "t2000", "r50", "r200"];
const WINDOWS = [30, 60, 120, 240];
/** Column width: `fit` shows every bar of the window (a heat map when narrow), else px per bar (bid x ask; other modes 0.6x). */
const COLS = { fit: 0, s: 48, m: 96, l: 140 } as const;
type Cols = keyof typeof COLS;
const FIT_MIN_COL = 2;
/** Price row height: auto-fit picks one in [ROW_MIN, ROW_MAX]; ctrl + wheel zooms. */
const ROW_DEF = 14;
const ROW_MIN = 4;
const ROW_MAX = 18;
const AXIS_W = 62;
const PROF_W = 96;
const ROWS_H = 28;
const CVD_H = 64;
const OI_H = 46;
const TIME_H = 14;
/** Window of live prints alone; a longer one asks the server for history. */
const LIVE_MS = 55_000;

const C = {
  bg: "#070a0f",
  grid: "#141b26",
  text: "#e6e9ef",
  muted: "#5d6878",
  buy: "#3ddc84",
  sell: "#ff5c5c",
  buyBg: "61,220,132",
  sellBg: "255,92,92",
  neutralBg: "120,140,170",
  poc: "#fbbf24",
  va: "rgba(251,191,36,0.55)",
  cvd: "#60a5fa",
  oi: "#c084fc",
  cluster: "#22d3ee",
};

function fmtV(v: number): string {
  const a = Math.abs(v);
  if (a >= 10_000) return `${(v / 1000).toFixed(0)}k`;
  if (a >= 1000) return `${(v / 1000).toFixed(1)}k`;
  if (a >= 10) return v.toFixed(0);
  if (a >= 1) return v.toFixed(1);
  if (a === 0) return "0";
  return v.toFixed(3).replace(/0+$/, "");
}

function hhmm(t: number): string {
  const d = new Date(t);
  return `${String(d.getUTCHours()).padStart(2, "0")}:${String(d.getUTCMinutes()).padStart(2, "0")}`;
}

/** Smallest readable row in auto fit: below it cells are merged into bigger price buckets. */
const ROW_READ = 12;

/** Merges price cells into buckets of `k` steps (auto fit on a fine step); imbalance marks are dropped. */
function mergeCells(cells: TmFpCell[], step: number, k: number): TmFpCell[] {
  if (k <= 1) return cells;
  const out = new Map<number, TmFpCell>();
  for (const c of cells) {
    const i = Math.floor(Math.round(c.p / step) / k);
    const o = out.get(i);
    if (o) {
      o.a += c.a;
      o.b += c.b;
    } else out.set(i, { p: i * k * step, a: c.a, b: c.b, imb: 0 });
  }
  return Array.from(out.values());
}

/** Lower edge of the `k`-step bucket holding price `p`. */
const bucketOf = (p: number, step: number, k: number) => Math.floor(Math.round(p / step) / k) * k * step;

/** Merges a fresh tail into loaded bars (bars from `tail[0].t` on are replaced). */
function merge(bars: TmFpBar[], tail: TmFpBar[]): TmFpBar[] {
  if (!tail.length) return bars;
  const t0 = tail[0].t;
  return [...bars.filter((b) => b.t < t0), ...tail];
}

export function Footprint() {
  const symbol = useTmStore((s) => s.symbol);
  const inst = useTmStore((s) => s.instruments.find((i) => i.symbol === s.symbol));
  const [bar, setBar] = useState("1m");
  const [mode, setMode] = useState<Mode>("bidask");
  const [cols, setCols] = useState<Cols>("fit");
  const colsRef = useRef(cols);
  colsRef.current = cols;
  const [minutes, setMinutes] = useState(60);
  const [stepTicks, setStepTicks] = useState(0);
  const [info, setInfo] = useState("");
  const [history, setHistory] = useState<HistoryState>("complete");
  const data = useRef<{ bars: TmFpBar[]; step: number; profile: TmProfile | null; key: string }>({ bars: [], step: 0, profile: null, key: "" });
  /** center / rowH null: auto fit; `fit` is what the last frame drew (wheel starts from it). */
  const view = useRef<{ center: number | null; rowH: number | null; k: number | null; off: number; fit: { center: number; rowH: number; k: number } | null }>({
    center: null,
    rowH: null,
    k: null,
    off: 0,
    fit: null,
  });
  const cv = useRef<HTMLCanvasElement>(null);
  const wrap = useRef<HTMLDivElement>(null);
  const redraw = useRef<() => void>(() => {});
  const modeRef = useRef(mode);
  modeRef.current = mode;
  const barRef = useRef(bar);
  barRef.current = bar;
  const stepTicksRef = useRef(stepTicks);
  stepTicksRef.current = stepTicks;
  const clusters = useTmStore((s) => s.clusters);

  // Data: full load on a change, then incremental (time bars) or full reloads.
  useEffect(() => {
    const key = `${symbol}|${bar}|${minutes}|${stepTicks}`;
    data.current = { bars: [], step: 0, profile: null, key };
    view.current = { center: null, rowH: null, k: null, off: 0, fit: null };
    let alive = true;
    let busy = false;
    const timeBars = /^\d+[mh]$/.test(bar);
    const tick = inst ? Number(inst.tick) : 0;
    const pacer = new HistoryPacer();
    setHistory("complete");
    const full = async () => {
      // A manual zoom counts in steps: keep the step while the history grows.
      const held = view.current.k !== null && tick > 0 ? Math.max(1, Math.round(data.current.step / tick)) : stepTicks;
      const fp = await loadFootprint(symbol, bar, held, { minutes });
      if (!alive || data.current.key !== key) return;
      pacer.answer(fp?.source ?? null, fp?.bars.length ? -fp.bars[0].t : -Infinity, Date.now());
      setHistory(pacer.state);
      if (!fp) return;
      data.current.bars = fp.bars;
      data.current.step = fp.step;
      setInfo(`${fp.prints.toLocaleString()} prints · ${sourceName(fp.source)} · step ${fp.step}`);
      redraw.current();
    };
    const tail = async () => {
      const d = data.current;
      const last = d.bars[d.bars.length - 1];
      // No bars while the history is on hold: show the live prints of the last minute meanwhile.
      if (!last && pacer.state === "complete") return full();
      const st = last && tick > 0 ? Math.max(1, Math.round(d.step / tick)) : stepTicks;
      const fp = await loadFootprint(symbol, bar, st, { from: last ? last.t : Date.now() - LIVE_MS });
      if (!alive || !fp || data.current.key !== key) return;
      if (!last) d.step = fp.step;
      const cut = Date.now() - minutes * 60_000;
      d.bars = merge(d.bars, fp.bars).filter((b) => b.t >= cut);
      redraw.current();
    };
    const profile = async () => {
      const d = data.current;
      if (!(d.step > 0) || !(tick > 0)) return;
      const pf = await loadProfile(symbol, Math.max(1, Math.round(d.step / tick)), minutes);
      if (!alive || !pf || data.current.key !== key) return;
      d.profile = pf;
      redraw.current();
    };
    const reload = async () => {
      await full();
      await profile();
    };
    // While the rest of the history is missing, the window is asked for it at the pacer's pace and not by a hidden tab.
    const bars = () => {
      if (pacer.due(Date.now(), document.hidden)) return reload();
      if (timeBars) return tail();
      return pacer.state === "loading" && document.hidden ? Promise.resolve() : full();
    };
    const refreshProfile = () => (pacer.state === "loading" ? Promise.resolve() : profile());
    const run = async (fn: () => Promise<void>) => {
      if (busy) return;
      busy = true;
      try {
        await fn();
      } finally {
        busy = false;
      }
    };
    void run(reload);
    const t1 = window.setInterval(() => void run(bars), timeBars ? 2_000 : 5_000);
    const t2 = window.setInterval(() => void run(refreshProfile), 10_000);
    return () => {
      alive = false;
      window.clearInterval(t1);
      window.clearInterval(t2);
    };
  }, [symbol, bar, minutes, stepTicks, inst]);

  // Canvas.
  useEffect(() => {
    const canvas = cv.current;
    const box = wrap.current;
    if (!canvas || !box) return;
    let frame: number | null = null;
    const draw = () => {
      frame = null;
      const dpr = window.devicePixelRatio || 1;
      const w = box.clientWidth;
      const h = box.clientHeight;
      if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) {
        canvas.width = Math.round(w * dpr);
        canvas.height = Math.round(h * dpr);
        canvas.style.width = `${w}px`;
        canvas.style.height = `${h}px`;
      }
      const g = canvas.getContext("2d");
      if (!g) return;
      g.setTransform(dpr, 0, 0, dpr, 0, 0);
      g.fillStyle = C.bg;
      g.fillRect(0, 0, w, h);
      g.font = "10px JetBrains Mono, monospace";
      g.textBaseline = "middle";
      const { bars, step: rawStep, profile: rawProfile } = data.current;
      if (!bars.length || !(rawStep > 0)) {
        g.fillStyle = C.muted;
        g.fillText("loading footprint...", 12, 20);
        return;
      }
      const m = modeRef.current;
      const decimals = inst ? decimalsOf(inst.tick) : 2;
      // Sub-panes shrink on a short widget so the price area keeps most of the height.
      const sub = h < 420 ? 0.6 : 1;
      const cvdH = Math.round(CVD_H * sub);
      const oiH = Math.round(OI_H * sub);
      const mainW = Math.max(40, w - AXIS_W - PROF_W);
      const mainH = Math.max(ROW_MIN * 4, h - ROWS_H - cvdH - oiH - TIME_H);
      const baseW = m === "bidask" ? 96 : 56;
      const fit = colsRef.current === "fit";
      const want = Math.round(COLS[colsRef.current] * (m === "bidask" ? 1 : 0.6));
      const nBars = fit ? Math.max(1, Math.min(bars.length, Math.floor(mainW / FIT_MIN_COL))) : Math.max(1, Math.floor(mainW / want));
      const v = view.current;
      v.off = Math.max(0, Math.min(v.off, bars.length - 1));
      const end = bars.length - v.off;
      const vis = bars.slice(Math.max(0, end - nBars), end);
      // Fit: the window's bars share the pane; fixed: few bars get wider columns (up to 1.6x).
      const colW = fit ? Math.max(1, Math.min(Math.floor(baseW * 1.6), Math.floor(mainW / vis.length))) : Math.min(Math.floor(want * 1.6), Math.max(want, Math.floor(mainW / vis.length)));
      const wide = colW >= 24;
      const pad = wide ? 4 : 0;
      const cellW = wide ? colW - 10 : Math.max(1, colW - 1);
      const lastClose = vis[vis.length - 1].c;
      // Auto fit: every visible bar's range in the pane (cells merged into k-step buckets
      // when the server step is too fine to read, auto step only); manual (wheel) keeps
      // the user's center, zoom and bucket.
      let lo = Infinity;
      let hi = -Infinity;
      for (const b of vis) {
        lo = Math.min(lo, b.l);
        hi = Math.max(hi, b.h);
      }
      const rawRows = Math.round(hi / rawStep) - Math.round(lo / rawStep) + 3;
      let k = v.k ?? 1;
      if (v.k === null && stepTicksRef.current === 0 && rawRows * ROW_READ > mainH) k = Math.ceil((rawRows * ROW_READ) / mainH);
      const step = rawStep * k;
      let rowH = v.rowH ?? ROW_DEF;
      let center = v.center;
      if (center === null) {
        const rows = Math.ceil(rawRows / k) + 1;
        if (v.rowH === null) rowH = Math.max(ROW_MIN, Math.min(ROW_MAX, Math.floor(mainH / rows)));
        center = rows * rowH <= mainH ? bucketOf((lo + hi) / 2, rawStep, k) : bucketOf(lastClose, rawStep, k);
      }
      v.fit = { center, rowH, k };
      const cellsOf = (b: TmFpBar) => mergeCells(b.cells, rawStep, k);
      const at = (p: number) => bucketOf(p, rawStep, k);
      const profile = rawProfile && Math.abs(rawProfile.step - rawStep) < rawStep * 1e-6 ? { ...rawProfile, step, poc: at(rawProfile.poc), va_lo: at(rawProfile.va_lo), va_hi: at(rawProfile.va_hi), levels: mergeCells(rawProfile.levels, rawStep, k) } : null;
      const top = center + Math.floor(mainH / rowH / 2) * step;
      const y = (p: number) => ((top - p) / step) * rowH;
      const x0 = (i: number) => mainW - (vis.length - i) * colW;
      const fs = Math.max(8, Math.min(11, rowH - 3));
      const font = (bold: boolean) => `${bold ? "bold " : ""}${fs}px JetBrains Mono, monospace`;
      const showText = rowH >= 10 && colW >= (m === "bidask" ? 64 : 34);

      const cl = useTmStore.getState().clusters;
      const marks = new Set(cl && cl.symbol === useTmStore.getState().symbol && cl.bar === barRef.current ? cl.hits.map((x) => x.t) : []);
      let maxCell = 1e-12;
      const visCells = vis.map(cellsOf);
      for (const cs of visCells) for (const c of cs) maxCell = Math.max(maxCell, c.a + c.b);

      // Price area: everything is clipped to it (no cells, wicks or POC boxes over the sub-panes).
      g.save();
      g.beginPath();
      g.rect(0, 0, mainW, mainH);
      g.clip();
      vis.forEach((b, i) => {
        const x = x0(i);
        for (const c of visCells[i]) {
          const yy = y(c.p + step);
          if (yy > mainH || yy + rowH < 0) continue;
          const vol = c.a + c.b;
          const d = c.a - c.b;
          const rgb = m === "bidask" ? C.neutralBg : d >= 0 ? C.buyBg : C.sellBg;
          g.fillStyle = `rgba(${rgb},${0.06 + 0.5 * (vol / maxCell)})`;
          g.fillRect(x + pad, yy, cellW, rowH - 1);
          if (wide && Math.abs(c.imb) === 2) {
            g.fillStyle = c.imb > 0 ? C.buy : C.sell;
            g.fillRect(c.imb > 0 ? x + colW - 8 : x + 4, yy, 2, rowH - 1);
          }
          if (!showText) continue;
          if (m === "bidask") {
            const mid = x + 4 + (colW - 10) / 2;
            g.textAlign = "right";
            g.font = font(c.imb < 0);
            g.fillStyle = c.imb < 0 ? C.sell : C.text;
            g.fillText(fmtV(c.b), mid - 4, yy + rowH / 2);
            g.fillStyle = C.muted;
            g.textAlign = "center";
            g.font = font(false);
            g.fillText("x", mid, yy + rowH / 2);
            g.textAlign = "left";
            g.font = font(c.imb > 0);
            g.fillStyle = c.imb > 0 ? C.buy : C.text;
            g.fillText(fmtV(c.a), mid + 4, yy + rowH / 2);
            g.font = font(false);
          } else {
            g.textAlign = "center";
            g.font = font(false);
            g.fillStyle = m === "delta" ? (d >= 0 ? C.buy : C.sell) : C.text;
            g.fillText(fmtV(m === "delta" ? d : vol), x + colW / 2, yy + rowH / 2);
          }
        }
        // Value area + POC (wide columns only: on a heat map they read as candles).
        if (wide && b.va_hi > 0) {
          g.fillStyle = C.va;
          g.fillRect(x + 1, y(at(b.va_hi) + step), 2, y(at(b.va_lo)) - y(at(b.va_hi) + step));
          g.strokeStyle = C.poc;
          g.strokeRect(x + pad + 0.5, y(at(b.poc) + step) + 0.5, Math.max(1, cellW - 1), rowH - 2);
        }
        // Cluster-search hit.
        if (marks.has(b.t)) {
          g.strokeStyle = C.cluster;
          g.strokeRect(x + 2.5, 0.5, colW - 5, mainH - 1);
          g.fillStyle = C.cluster;
          g.beginPath();
          g.moveTo(x + colW / 2 - 5, 2);
          g.lineTo(x + colW / 2 + 5, 2);
          g.lineTo(x + colW / 2, 10);
          g.fill();
        }
        // Candle (wick + body) on the right edge.
        const up = b.c >= b.o;
        g.fillStyle = up ? C.buy : C.sell;
        const cx = wide ? x + colW - 4 : x + Math.floor(colW / 2);
        g.fillRect(cx, y(b.h), 1, Math.max(1, y(b.l) - y(b.h)));
        if (wide || colW >= 3) g.fillRect(cx - 1, Math.min(y(b.o), y(b.c)), 3, Math.max(1, Math.abs(y(b.o) - y(b.c))));
      });
      g.restore();
      g.font = "10px JetBrains Mono, monospace";

      // Price axis.
      g.fillStyle = C.bg;
      g.fillRect(mainW, 0, AXIS_W, mainH);
      g.textAlign = "left";
      const every = Math.max(1, Math.ceil(20 / rowH));
      for (let r = Math.ceil(6 / rowH); r * rowH < mainH - 6; r += every) {
        const p = top - r * step;
        g.fillStyle = C.muted;
        g.fillText(p.toFixed(decimals), mainW + 4, r * rowH + rowH / 2);
      }
      if (k > 1) {
        g.fillStyle = C.bg;
        g.fillRect(mainW, mainH - 14, AXIS_W, 14);
        g.fillStyle = C.muted;
        g.fillText(`row ${+step.toFixed(10)}`, mainW + 4, mainH - 7);
      }
      const lb = vis[vis.length - 1];
      const ly = y(lastClose);
      if (ly >= 0 && ly <= mainH) {
        g.fillStyle = lb.c >= lb.o ? C.buy : C.sell;
        g.fillRect(mainW, ly - 1, AXIS_W, 2);
      }

      // Profile.
      const px = mainW + AXIS_W;
      if (profile) {
        g.save();
        g.beginPath();
        g.rect(px, 0, PROF_W, mainH);
        g.clip();
        let maxP = 1e-12;
        for (const l of profile.levels) maxP = Math.max(maxP, l.a + l.b);
        if (profile.va_hi > 0) {
          g.fillStyle = "rgba(251,191,36,0.06)";
          g.fillRect(px, y(profile.va_hi + step), PROF_W, y(profile.va_lo) - y(profile.va_hi + step));
        }
        for (const l of profile.levels) {
          const yy = y(l.p + step);
          if (yy > mainH || yy + rowH < 0) continue;
          const tw = ((l.a + l.b) / maxP) * (PROF_W - 4);
          const bw = l.a + l.b > 0 ? (l.a / (l.a + l.b)) * tw : 0;
          g.fillStyle = l.p === profile.poc ? C.poc : `rgba(${C.buyBg},0.45)`;
          g.fillRect(px + 2, yy + Math.min(1, rowH / 8), bw, Math.max(1, rowH - 2));
          g.fillStyle = l.p === profile.poc ? C.poc : `rgba(${C.sellBg},0.45)`;
          g.fillRect(px + 2 + bw, yy + Math.min(1, rowH / 8), tw - bw, Math.max(1, rowH - 2));
        }
        g.restore();
      }

      // Delta + volume rows.
      let yb = mainH;
      g.fillStyle = C.grid;
      g.fillRect(0, yb, w, 1);
      g.textAlign = "center";
      if (colW >= 34) {
        vis.forEach((b, i) => {
          const x = x0(i) + colW / 2;
          g.fillStyle = b.d >= 0 ? C.buy : C.sell;
          g.fillText(fmtV(b.d), x, yb + 7);
          g.fillStyle = C.text;
          g.fillText(fmtV(b.v), x, yb + 21);
        });
      } else {
        // narrow columns: delta as up / down ticks, volume as bars
        let maxD = 1e-12;
        let maxV = 1e-12;
        for (const b of vis) {
          maxD = Math.max(maxD, Math.abs(b.d));
          maxV = Math.max(maxV, b.v);
        }
        vis.forEach((b, i) => {
          const x = x0(i);
          const hd = Math.max(1, (Math.abs(b.d) / maxD) * 6);
          g.fillStyle = b.d >= 0 ? C.buy : C.sell;
          g.fillRect(x, b.d >= 0 ? yb + 7 - hd : yb + 7, Math.max(1, colW - 1), hd);
          const hv = Math.max(1, (b.v / maxV) * 12);
          g.fillStyle = C.muted;
          g.fillRect(x, yb + 27 - hv, Math.max(1, colW - 1), hv);
        });
      }
      g.textAlign = "left";
      g.fillStyle = C.muted;
      g.fillText("delta", mainW + 4, yb + 7);
      g.fillText("volume", mainW + 4, yb + 21);
      yb += ROWS_H;

      // CVD (cumulative over the loaded bars) and OI panes.
      let cum = 0;
      const cvdAll = bars.map((b) => (cum += b.d));
      const cvdVis = cvdAll.slice(Math.max(0, end - nBars), end);
      const pane = (vals: (number | null)[], y0: number, ph: number, color: string, label: string) => {
        g.fillStyle = C.grid;
        g.fillRect(0, y0, w, 1);
        const nums = vals.filter((x): x is number => x !== null);
        g.fillStyle = C.muted;
        g.textAlign = "left";
        if (!nums.length) {
          g.fillText(`${label}: n/a`, mainW + 4, y0 + 10);
          return;
        }
        const lo = Math.min(...nums);
        const hi = Math.max(...nums);
        const sy = (x: number) => y0 + 4 + (ph - 8) * (hi === lo ? 0.5 : 1 - (x - lo) / (hi - lo));
        g.strokeStyle = color;
        g.lineWidth = 1.5;
        g.beginPath();
        let started = false;
        vals.forEach((x, i) => {
          if (x === null) return;
          const xx = x0(i) + colW / 2;
          if (started) g.lineTo(xx, sy(x));
          else g.moveTo(xx, sy(x));
          started = true;
        });
        g.stroke();
        g.lineWidth = 1;
        g.fillText(label, mainW + 4, y0 + 10);
        g.fillStyle = color;
        g.fillText(fmtV(nums[nums.length - 1]), mainW + 4, y0 + 24);
      };
      pane(cvdVis, yb, cvdH, C.cvd, "CVD");
      yb += cvdH;
      pane(
        vis.map((b) => b.oi),
        yb,
        oiH,
        C.oi,
        "OI",
      );
      yb += oiH;

      // Time axis.
      g.fillStyle = C.grid;
      g.fillRect(0, yb, w, 1);
      g.fillStyle = C.muted;
      g.textAlign = "center";
      const lab = Math.max(1, Math.ceil(60 / colW));
      vis.forEach((b, i) => {
        if ((vis.length - 1 - i) % lab === 0) g.fillText(hhmm(b.t), x0(i) + colW / 2, yb + 7);
      });
    };
    const schedule = () => {
      if (frame === null) frame = window.requestAnimationFrame(draw);
    };
    redraw.current = schedule;
    const ro = new ResizeObserver(schedule);
    ro.observe(box);
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const st = data.current.step;
      const v = view.current;
      if (e.shiftKey) v.off = Math.max(0, v.off + (e.deltaY > 0 ? -1 : 1));
      else if (e.ctrlKey && v.fit) {
        v.center = v.fit.center;
        v.k = v.fit.k;
        v.rowH = Math.max(ROW_MIN, Math.min(ROW_MAX + 6, v.fit.rowH + (e.deltaY > 0 ? -1 : 1)));
      } else if (st > 0 && v.fit) {
        v.k = v.fit.k;
        v.center = (v.center ?? v.fit.center) + (e.deltaY > 0 ? -3 : 3) * st * v.k;
        v.rowH = v.rowH ?? v.fit.rowH;
      }
      schedule();
    };
    const onDbl = () => {
      view.current = { center: null, rowH: null, k: null, off: 0, fit: null };
      schedule();
    };
    canvas.addEventListener("wheel", onWheel, { passive: false });
    canvas.addEventListener("dblclick", onDbl);
    schedule();
    return () => {
      ro.disconnect();
      canvas.removeEventListener("wheel", onWheel);
      canvas.removeEventListener("dblclick", onDbl);
      if (frame !== null) window.cancelAnimationFrame(frame);
    };
  }, [inst]);

  useEffect(() => redraw.current(), [mode, cols, clusters]);

  const sel = "bg-bg-elevated border border-bg-border px-1 text-[11px] font-mono";
  return (
    <div className="flex h-full flex-col">
      <div className="flex items-center gap-2 border-b border-bg-border px-2 py-1 text-[11px] font-mono text-text-muted">
        <select aria-label="Bar" className={sel} value={bar} onChange={(e) => setBar(e.target.value)}>
          {BARS.map((b) => (
            <option key={b} value={b}>
              {b}
            </option>
          ))}
        </select>
        <select aria-label="Cells" className={sel} value={mode} onChange={(e) => setMode(e.target.value as Mode)}>
          <option value="bidask">bid x ask</option>
          <option value="delta">delta</option>
          <option value="volume">volume</option>
        </select>
        <select aria-label="Step" className={sel} value={stepTicks} onChange={(e) => setStepTicks(Number(e.target.value))}>
          {[0, 1, 5, 10, 25, 50, 100, 250].map((t) => (
            <option key={t} value={t}>
              {t === 0 ? "auto" : `${t} tick`}
            </option>
          ))}
        </select>
        <select aria-label="Window" className={sel} value={minutes} onChange={(e) => setMinutes(Number(e.target.value))}>
          {WINDOWS.map((m) => (
            <option key={m} value={m}>
              {m < 60 ? `${m}m` : `${m / 60}h`}
            </option>
          ))}
        </select>
        <select aria-label="Column width" title="Column width: fit = every bar of the window" className={sel} value={cols} onChange={(e) => setCols(e.target.value as Cols)}>
          <option value="fit">fit</option>
          <option value="s">narrow</option>
          <option value="m">medium</option>
          <option value="l">wide</option>
        </select>
        {history !== "complete" && (
          <span
            role="status"
            className={`ml-auto shrink-0 ${history === "loading" ? "text-warn" : ""}`}
            title={
              history === "loading"
                ? "Older trades are still loading: the venue's request budget lets them in part by part"
                : "Older trades of this window are missing: the venue gives no more of them"
            }
          >
            {history === "loading" ? "history loading..." : "history incomplete"}
          </span>
        )}
        <span className={`${history === "complete" ? "ml-auto " : ""}min-w-0 truncate`} title={`${info} · wheel: pan, shift+wheel: bars, ctrl+wheel: zoom, double click: fit`}>
          {info}
        </span>
      </div>
      <div ref={wrap} className="relative flex-1 min-h-0">
        <canvas ref={cv} className="absolute inset-0" aria-label="Footprint chart" />
      </div>
    </div>
  );
}
