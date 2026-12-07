/**
 * Footprint chart (F2-09), canvas. Bars from `GET /api/tm/footprint` (shared
 * indicators, F2-08) for the ladder symbol: per price cell bid x ask, delta or
 * volume; POC box and value-area line per bar; diagonal imbalances in bold
 * (stacked runs get an edge stripe); delta + volume rows under the bars; CVD
 * and open-interest panes; the window's volume profile on the right; bars
 * found by the cluster search (F2-11, same bar size) get a cyan mark.
 *
 * Time bars refresh incrementally every 2 s (from the last bar's open), tick
 * and range bars reload the window every 5 s. Wheel pans price, shift + wheel
 * scrolls bars, double click returns to the live edge.
 */
"use client";

import { useEffect, useRef, useState } from "react";
import { decimalsOf, loadFootprint, loadProfile, useTmStore } from "@/lib/tmApi";
import type { TmFpBar, TmProfile } from "@/types";

type Mode = "bidask" | "delta" | "volume";

const BARS = ["1m", "5m", "15m", "t500", "t2000", "r50", "r200"];
const WINDOWS = [30, 60, 120, 240];
const ROW_H = 14;
const AXIS_W = 62;
const PROF_W = 96;
const ROWS_H = 28;
const CVD_H = 64;
const OI_H = 46;
const TIME_H = 14;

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
  const [minutes, setMinutes] = useState(60);
  const [stepTicks, setStepTicks] = useState(0);
  const [info, setInfo] = useState("");
  const data = useRef<{ bars: TmFpBar[]; step: number; profile: TmProfile | null; key: string }>({ bars: [], step: 0, profile: null, key: "" });
  const view = useRef<{ center: number | null; off: number }>({ center: null, off: 0 });
  const cv = useRef<HTMLCanvasElement>(null);
  const wrap = useRef<HTMLDivElement>(null);
  const redraw = useRef<() => void>(() => {});
  const modeRef = useRef(mode);
  modeRef.current = mode;
  const barRef = useRef(bar);
  barRef.current = bar;
  const clusters = useTmStore((s) => s.clusters);

  // Data: full load on a change, then incremental (time bars) or full reloads.
  useEffect(() => {
    const key = `${symbol}|${bar}|${minutes}|${stepTicks}`;
    data.current = { bars: [], step: 0, profile: null, key };
    view.current = { center: null, off: 0 };
    let alive = true;
    let busy = false;
    const timeBars = /^\d+[mh]$/.test(bar);
    const tick = inst ? Number(inst.tick) : 0;
    const full = async () => {
      const fp = await loadFootprint(symbol, bar, stepTicks, { minutes });
      if (!alive || !fp || data.current.key !== key) return;
      data.current.bars = fp.bars;
      data.current.step = fp.step;
      setInfo(`${fp.prints.toLocaleString()} prints · ${fp.source} · step ${fp.step}`);
      redraw.current();
    };
    const tail = async () => {
      const d = data.current;
      const last = d.bars[d.bars.length - 1];
      if (!last) return full();
      const st = tick > 0 ? Math.max(1, Math.round(d.step / tick)) : stepTicks;
      const fp = await loadFootprint(symbol, bar, st, { from: last.t });
      if (!alive || !fp || data.current.key !== key) return;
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
    const run = async (fn: () => Promise<void>) => {
      if (busy) return;
      busy = true;
      try {
        await fn();
      } finally {
        busy = false;
      }
    };
    void run(async () => {
      await full();
      await profile();
    });
    const t1 = window.setInterval(() => void run(timeBars ? tail : full), timeBars ? 2_000 : 5_000);
    const t2 = window.setInterval(() => void run(profile), 10_000);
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
      const { bars, step, profile } = data.current;
      if (!bars.length || !(step > 0)) {
        g.fillStyle = C.muted;
        g.fillText("loading footprint...", 12, 20);
        return;
      }
      const m = modeRef.current;
      const decimals = inst ? decimalsOf(inst.tick) : 2;
      const colW = m === "bidask" ? 96 : 56;
      const mainW = Math.max(colW, w - AXIS_W - PROF_W);
      const mainH = Math.max(ROW_H * 4, h - ROWS_H - CVD_H - OI_H - TIME_H);
      const nBars = Math.max(1, Math.floor(mainW / colW));
      const v = view.current;
      v.off = Math.max(0, Math.min(v.off, bars.length - 1));
      const end = bars.length - v.off;
      const vis = bars.slice(Math.max(0, end - nBars), end);
      const lastClose = vis[vis.length - 1].c;
      if (v.center === null) v.center = Math.floor(lastClose / step) * step;
      const top = v.center + Math.floor(mainH / ROW_H / 2) * step;
      const y = (p: number) => ((top - p) / step) * ROW_H;
      const x0 = (i: number) => mainW - (vis.length - i) * colW;

      const cl = useTmStore.getState().clusters;
      const marks = new Set(cl && cl.symbol === useTmStore.getState().symbol && cl.bar === barRef.current ? cl.hits.map((x) => x.t) : []);
      let maxCell = 1e-12;
      for (const b of vis) for (const c of b.cells) maxCell = Math.max(maxCell, c.a + c.b);

      // Cells.
      vis.forEach((b, i) => {
        const x = x0(i);
        for (const c of b.cells) {
          const yy = y(c.p + step);
          if (yy > mainH || yy + ROW_H < 0) continue;
          const vol = c.a + c.b;
          const d = c.a - c.b;
          const rgb = m === "bidask" ? C.neutralBg : d >= 0 ? C.buyBg : C.sellBg;
          g.fillStyle = `rgba(${rgb},${0.06 + 0.5 * (vol / maxCell)})`;
          g.fillRect(x + 4, yy, colW - 10, ROW_H - 1);
          if (Math.abs(c.imb) === 2) {
            g.fillStyle = c.imb > 0 ? C.buy : C.sell;
            g.fillRect(c.imb > 0 ? x + colW - 8 : x + 4, yy, 2, ROW_H - 1);
          }
          if (m === "bidask") {
            const mid = x + 4 + (colW - 10) / 2;
            g.textAlign = "right";
            g.font = c.imb < 0 ? "bold 10px JetBrains Mono, monospace" : "10px JetBrains Mono, monospace";
            g.fillStyle = c.imb < 0 ? C.sell : C.text;
            g.fillText(fmtV(c.b), mid - 4, yy + ROW_H / 2);
            g.fillStyle = C.muted;
            g.textAlign = "center";
            g.font = "10px JetBrains Mono, monospace";
            g.fillText("x", mid, yy + ROW_H / 2);
            g.textAlign = "left";
            g.font = c.imb > 0 ? "bold 10px JetBrains Mono, monospace" : "10px JetBrains Mono, monospace";
            g.fillStyle = c.imb > 0 ? C.buy : C.text;
            g.fillText(fmtV(c.a), mid + 4, yy + ROW_H / 2);
            g.font = "10px JetBrains Mono, monospace";
          } else {
            g.textAlign = "center";
            g.fillStyle = m === "delta" ? (d >= 0 ? C.buy : C.sell) : C.text;
            g.fillText(fmtV(m === "delta" ? d : vol), x + colW / 2, yy + ROW_H / 2);
          }
        }
        // Value area + POC.
        if (b.va_hi > 0) {
          g.fillStyle = C.va;
          g.fillRect(x + 1, y(b.va_hi + step), 2, y(b.va_lo) - y(b.va_hi + step));
          g.strokeStyle = C.poc;
          g.strokeRect(x + 4.5, y(b.poc + step) + 0.5, colW - 11, ROW_H - 2);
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
        g.fillRect(x + colW - 4, y(b.h), 1, Math.max(1, y(b.l) - y(b.h)));
        g.fillRect(x + colW - 5, Math.min(y(b.o), y(b.c)), 3, Math.max(1, Math.abs(y(b.o) - y(b.c))));
      });

      // Price axis.
      g.fillStyle = C.bg;
      g.fillRect(mainW, 0, AXIS_W, mainH);
      g.textAlign = "left";
      const every = Math.max(1, Math.ceil(28 / ROW_H));
      for (let r = 0; r * ROW_H < mainH; r += every) {
        const p = top - r * step;
        g.fillStyle = C.muted;
        g.fillText(p.toFixed(decimals), mainW + 4, r * ROW_H + ROW_H / 2);
      }
      const lb = vis[vis.length - 1];
      g.fillStyle = lb.c >= lb.o ? C.buy : C.sell;
      g.fillRect(mainW, y(lastClose) - 1, AXIS_W, 2);

      // Profile.
      const px = mainW + AXIS_W;
      if (profile && Math.abs(profile.step - step) < step * 1e-6) {
        let maxP = 1e-12;
        for (const l of profile.levels) maxP = Math.max(maxP, l.a + l.b);
        if (profile.va_hi > 0) {
          g.fillStyle = "rgba(251,191,36,0.06)";
          g.fillRect(px, y(profile.va_hi + step), PROF_W, y(profile.va_lo) - y(profile.va_hi + step));
        }
        for (const l of profile.levels) {
          const yy = y(l.p + step);
          if (yy > mainH || yy + ROW_H < 0) continue;
          const tw = ((l.a + l.b) / maxP) * (PROF_W - 4);
          const bw = l.a + l.b > 0 ? (l.a / (l.a + l.b)) * tw : 0;
          g.fillStyle = l.p === profile.poc ? C.poc : `rgba(${C.buyBg},0.45)`;
          g.fillRect(px + 2, yy + 1, bw, ROW_H - 3);
          g.fillStyle = l.p === profile.poc ? C.poc : `rgba(${C.sellBg},0.45)`;
          g.fillRect(px + 2 + bw, yy + 1, tw - bw, ROW_H - 3);
        }
      }

      // Delta + volume rows.
      let yb = mainH;
      g.fillStyle = C.grid;
      g.fillRect(0, yb, w, 1);
      g.textAlign = "center";
      vis.forEach((b, i) => {
        const x = x0(i) + colW / 2;
        g.fillStyle = b.d >= 0 ? C.buy : C.sell;
        g.fillText(fmtV(b.d), x, yb + 7);
        g.fillStyle = C.text;
        g.fillText(fmtV(b.v), x, yb + 21);
      });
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
      pane(cvdVis, yb, CVD_H, C.cvd, "CVD");
      yb += CVD_H;
      pane(
        vis.map((b) => b.oi),
        yb,
        OI_H,
        C.oi,
        "OI",
      );
      yb += OI_H;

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
      if (e.shiftKey) view.current.off = Math.max(0, view.current.off + (e.deltaY > 0 ? -1 : 1));
      else if (st > 0 && view.current.center !== null) view.current.center += (e.deltaY > 0 ? -3 : 3) * st;
      schedule();
    };
    const onDbl = () => {
      view.current = { center: null, off: 0 };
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

  useEffect(() => redraw.current(), [mode, clusters]);

  const sel = "bg-bg-elevated border border-bg-border px-1 text-[11px] font-mono";
  return (
    <div className="flex h-full flex-col">
      <div className="flex items-center gap-2 border-b border-bg-border px-2 py-1 text-[11px] font-mono text-text-muted">
        <span className="font-ui uppercase tracking-wide">Footprint</span>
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
        <span className="ml-auto truncate">{info}</span>
      </div>
      <div ref={wrap} className="relative flex-1 min-h-0">
        <canvas ref={cv} className="absolute inset-0" aria-label="Footprint chart" />
      </div>
    </div>
  );
}
