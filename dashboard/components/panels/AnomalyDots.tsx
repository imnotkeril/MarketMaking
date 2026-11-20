/**
 * Anomaly Dots — a multi-metric anomaly tape. Each tracked metric owns a lane
 * (fixed Y, fixed color). Nothing is drawn while a metric is normal; when it
 * spikes past a robust threshold a dot appears in its lane, sized by how extreme
 * the spike is. So a quiet market is a blank panel and a regime break lights up
 * several lanes at once.
 *
 * Anomaly test = robust MAD z-score over a rolling window:
 *   score = (x − median) / (1.4826 · MAD),  anomaly when score > THRESHOLD.
 * Cooldown: a lane must fall back below ~0.6·THRESHOLD ("re-arm") before it can
 * fire again, so one sustained spike doesn't smear into a wall of dots.
 *
 * Metrics from existing live stores (OI / liquidations can be added later):
 *   trade volume/s · print speed/s · trade count·size (print vol) · realized
 *   1s volatility · |OFI| spike.
 */
"use client";

import { useEffect, useRef } from "react";
import { useMarketStore } from "@/stores/marketStore";
import { useSignalStore } from "@/stores/signalStore";

const WINDOW_S = 120;
const BUFFER = 120;
const THRESHOLD = 3;
const REARM = 0.6 * THRESHOLD;

interface MetricDef {
  key: string;
  label: string;
  color: string;
  sample: (ctx: SampleCtx) => number;
}

interface SampleCtx {
  now: number;
  lastMid: number | null;
}

function tapeWindow(now: number, ms: number) {
  const tape = useMarketStore.getState().tape;
  let count = 0;
  let notional = 0;
  for (const t of tape) {
    if (now - new Date(t.timestamp).getTime() <= ms) {
      count++;
      notional += t.size * t.price;
    }
  }
  return { count, notional };
}

const METRICS: MetricDef[] = [
  { key: "tradevol", label: "TRADE VOL", color: "#4488ff", sample: ({ now }) => tapeWindow(now, 1000).notional },
  { key: "printspeed", label: "PRINT SPEED", color: "#ffcc00", sample: ({ now }) => tapeWindow(now, 1000).count },
  { key: "printvol", label: "PRINT VOL 5s", color: "#9966ff", sample: ({ now }) => tapeWindow(now, 5000).notional },
  {
    key: "vol",
    label: "VOLATILITY",
    color: "#ff7744",
    sample: ({ lastMid }) => {
      const mid = useMarketStore.getState().lastTick?.mid ?? null;
      if (!mid || !lastMid) return 0;
      return Math.abs(Math.log(mid / lastMid)) * 1e4; // bps move
    },
  },
  { key: "ofi", label: "OFI SPIKE", color: "#00ddaa", sample: () => Math.abs(useSignalStore.getState().current?.ofi ?? 0) },
];

function median(sorted: number[]): number {
  if (sorted.length === 0) return 0;
  const m = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[m] : (sorted[m - 1] + sorted[m]) / 2;
}

interface Dot {
  t: number; // ms
  lane: number;
  score: number;
  color: string;
}

export function AnomalyDots() {
  const containerRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    const container = containerRef.current;
    const canvas = canvasRef.current;
    if (!container || !canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const buffers: number[][] = METRICS.map(() => []);
    const armed: boolean[] = METRICS.map(() => true);
    const dots: Dot[] = [];
    let lastSec = -1;
    let lastMid: number | null = null;
    let raf: number;

    const draw = () => {
      const now = Date.now();
      const sec = Math.floor(now / 1000);

      // sample once per second
      if (sec !== lastSec) {
        lastSec = sec;
        const sctx: SampleCtx = { now, lastMid };
        METRICS.forEach((m, i) => {
          const x = m.sample(sctx);
          const buf = buffers[i];
          buf.push(x);
          if (buf.length > BUFFER) buf.shift();
          if (buf.length >= 15) {
            const sorted = [...buf].sort((a, b) => a - b);
            const med = median(sorted);
            const mad = median(sorted.map((v) => Math.abs(v - med))) || 1e-9;
            const score = (x - med) / (1.4826 * mad);
            if (score > THRESHOLD && armed[i]) {
              dots.push({ t: now, lane: i, score, color: m.color });
              armed[i] = false;
            } else if (score < REARM) {
              armed[i] = true;
            }
          }
        });
        lastMid = useMarketStore.getState().lastTick?.mid ?? lastMid;
      }

      // prune
      const cutoff = now - WINDOW_S * 1000;
      while (dots.length && dots[0].t < cutoff) dots.shift();

      // render
      const dpr = window.devicePixelRatio || 1;
      const w = container.clientWidth;
      const h = container.clientHeight;
      if (canvas.width !== w * dpr || canvas.height !== h * dpr) {
        canvas.width = w * dpr;
        canvas.height = h * dpr;
        canvas.style.width = `${w}px`;
        canvas.style.height = `${h}px`;
      }
      ctx.save();
      ctx.scale(dpr, dpr);
      ctx.clearRect(0, 0, w, h);
      ctx.fillStyle = "#0d0d0f";
      ctx.fillRect(0, 0, w, h);

      const padL = 78;
      const padR = 8;
      const plotW = w - padL - padR;
      const laneGap = h / (METRICS.length + 1);
      const laneY = (i: number) => laneGap * (i + 1);

      // lanes + labels
      ctx.font = "10px var(--font-jetbrains-mono), monospace";
      ctx.textBaseline = "middle";
      METRICS.forEach((m, i) => {
        const y = laneY(i);
        ctx.strokeStyle = "rgba(255,255,255,0.04)";
        ctx.beginPath();
        ctx.moveTo(padL, y);
        ctx.lineTo(w - padR, y);
        ctx.stroke();
        ctx.fillStyle = m.color;
        ctx.textAlign = "left";
        ctx.fillText(m.label, 6, y);
      });

      // dots
      for (const d of dots) {
        const age = (now - d.t) / (WINDOW_S * 1000); // 0 new -> 1 old
        const x = padL + (1 - age) * plotW;
        const y = laneY(d.lane);
        const r = Math.max(3, Math.min(14, 3 + (d.score - THRESHOLD) * 1.6));
        ctx.globalAlpha = Math.max(0.15, 1 - age);
        ctx.fillStyle = d.color;
        ctx.beginPath();
        ctx.arc(x, y, r, 0, Math.PI * 2);
        ctx.fill();
        ctx.globalAlpha = 1;
      }
      ctx.restore();
      raf = requestAnimationFrame(draw);
    };
    raf = requestAnimationFrame(draw);
    return () => cancelAnimationFrame(raf);
  }, []);

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Anomaly Dots</h3>
        <span className="font-data text-xs text-text-muted">MAD z &gt; {THRESHOLD} · {WINDOW_S}s</span>
      </div>
      <div className="panel-body p-0 relative" ref={containerRef}>
        <canvas ref={canvasRef} className="absolute inset-0 w-full h-full" />
      </div>
      <div className="panel-footer">Dot = metric spike · size ∝ z-score · cooldown until re-armed</div>
    </div>
  );
}
