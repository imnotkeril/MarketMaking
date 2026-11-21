/**
 * Canvas renderer for the Print Chart (Panel 1.1, ref-1 "Trade Flow").
 *
 * Pure drawing + hit-testing; no React. The component owns the data buffers
 * and calls `drawPrintChart` from a throttled rAF loop. Time is continuous
 * (millisecond x-axis, right edge = server "now"), so sub-second prints land at
 * their real position instead of being bucketed per second.
 */

export interface Sample {
  t: number; // ms
  mid: number;
  up: number; // +1σ
  lo: number; // -1σ
  bid: number; // our best bid (0 = none)
  ask: number; // our best ask (0 = none)
}

export interface Print {
  id: string;
  t: number;
  price: number;
  size: number;
  usd: number;
  buy: boolean; // aggressor side
  venue: string;
}

export interface FillMark {
  id: string;
  t: number;
  price: number;
  size: number;
  buy: boolean;
  venue: string;
  fee: number;
  pnl: number | null;
}

export interface YRange {
  min: number;
  max: number;
}

export interface RenderInput {
  width: number;
  height: number;
  font: string;
  now: number;
  windowMs: number;
  samples: Sample[];
  prints: Print[];
  fills: FillMark[];
  largeUsd: number;
  showBand: boolean;
  base: string;
  mouse: { x: number; y: number } | null;
  /** Smoothed y-range, mutated in place between frames. */
  yRange: YRange | null;
}

export const PRINT_COLORS = {
  grid: "rgba(148,163,184,0.08)",
  gridStrong: "rgba(148,163,184,0.14)",
  axis: "#7d8799",
  axisBright: "#c3cad6",
  buy: "#3ddc84",
  sell: "#ff5c5c",
  ourBuy: "#38bdf8",
  ourSell: "#f472b6",
  mid: "#e6e9ef",
  band: "rgba(148,163,184,0.10)",
  bandEdge: "rgba(148,163,184,0.30)",
  tooltipBg: "rgba(10,14,20,0.94)",
  tooltipBorder: "#2b3442",
  labelBg: "#0b1017",
};

/** Plot padding: left price axis, right BOT label column, bottom time axis. */
const PAD = { l: 64, r: 96, t: 10, b: 22 };
/** Quote lines older than this are drawn faded ("past quotes, 30s"). */
const QUOTE_FOCUS_MS = 30_000;
/** Prints further than this from mid are ignored for auto-range (bad ticks). */
const RANGE_OUTLIER = 0.004;

export function bubbleRadius(usd: number): number {
  const r = 1.5 + 2.4 * Math.log10(Math.max(1, usd / 100));
  return Math.min(18, Math.max(1.5, r));
}

function niceStep(raw: number): number {
  if (!(raw > 0)) return 1;
  const exp = Math.pow(10, Math.floor(Math.log10(raw)));
  const f = raw / exp;
  const nf = f <= 1 ? 1 : f <= 2 ? 2 : f <= 2.5 ? 2.5 : f <= 5 ? 5 : 10;
  return nf * exp;
}

const TIME_STEPS = [1_000, 2_000, 5_000, 10_000, 15_000, 30_000, 60_000, 120_000, 300_000];

const pad2 = (n: number) => (n < 10 ? `0${n}` : `${n}`);
export function fmtClock(ms: number, withMs = false): string {
  const d = new Date(ms);
  const base = `${pad2(d.getHours())}:${pad2(d.getMinutes())}:${pad2(d.getSeconds())}`;
  if (!withMs) return base;
  const m = d.getMilliseconds();
  return `${base}.${m < 10 ? "00" : m < 100 ? "0" : ""}${m}`;
}

function priceDecimals(ref: number): number {
  return ref >= 10_000 ? 1 : 2;
}

export function fmtPrice(v: number, decimals: number): string {
  return v.toLocaleString("en-US", { minimumFractionDigits: decimals, maximumFractionDigits: decimals });
}

function fmtUsdShort(v: number): string {
  if (v >= 1_000_000) return `$${(v / 1_000_000).toFixed(2)}M`;
  if (v >= 1_000) return `$${(v / 1_000).toFixed(1)}k`;
  return `$${v.toFixed(0)}`;
}

/** First index with samples[i].t >= t (samples sorted by t). */
export function lowerBound(samples: { t: number }[], t: number): number {
  let lo = 0;
  let hi = samples.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (samples[mid].t < t) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

function targetRange(inp: RenderInput, from: number): YRange | null {
  const { samples, prints, fills, showBand, now } = inp;
  let lo = Infinity;
  let hi = -Infinity;
  const add = (v: number) => {
    if (v > 0 && Number.isFinite(v)) {
      if (v < lo) lo = v;
      if (v > hi) hi = v;
    }
  };
  const i0 = lowerBound(samples, from);
  for (let i = i0; i < samples.length; i++) {
    const s = samples[i];
    add(s.mid);
    if (showBand) {
      add(s.up);
      add(s.lo);
    }
    add(s.bid);
    add(s.ask);
  }
  const ref = samples.length ? samples[samples.length - 1].mid : NaN;
  const near = (p: number) => !(ref > 0) || Math.abs(p - ref) / ref < RANGE_OUTLIER;
  for (const p of prints) if (p.t >= from && p.t <= now + 2_000 && near(p.price)) add(p.price);
  for (const f of fills) if (f.t >= from && near(f.price)) add(f.price);
  if (!Number.isFinite(lo) || !Number.isFinite(hi)) return null;
  const center = (lo + hi) / 2;
  const minSpan = center * 0.0004; // never zoom tighter than 4 bps
  let span = hi - lo;
  if (span < minSpan) {
    lo = center - minSpan / 2;
    hi = center + minSpan / 2;
    span = minSpan;
  }
  return { min: lo - span * 0.08, max: hi + span * 0.08 };
}

/** Expand instantly (nothing gets clipped), contract smoothly (no jitter). */
function smoothRange(cur: YRange | null, target: YRange): YRange {
  if (!cur || !Number.isFinite(cur.min) || !Number.isFinite(cur.max)) return { ...target };
  const k = 0.12;
  const min = target.min < cur.min ? target.min : cur.min + (target.min - cur.min) * k;
  const max = target.max > cur.max ? target.max : cur.max + (target.max - cur.max) * k;
  return { min, max };
}

interface Hit {
  x: number;
  y: number;
  r: number;
  print?: Print;
  fill?: FillMark;
}

/**
 * Draws one frame. Returns the y-range used (caller stores it for smoothing).
 */
export function drawPrintChart(ctx: CanvasRenderingContext2D, inp: RenderInput): YRange | null {
  const { width: w, height: h, font, now, windowMs, samples, prints, fills, largeUsd, showBand, mouse } = inp;
  ctx.clearRect(0, 0, w, h);

  const x0 = PAD.l;
  const x1 = w - PAD.r;
  const y0 = PAD.t;
  const y1 = h - PAD.b;
  const pw = x1 - x0;
  const ph = y1 - y0;
  if (pw < 40 || ph < 40) return inp.yRange;

  const from = now - windowMs;
  const target = targetRange(inp, from);
  ctx.font = `10px ${font}`;
  ctx.textBaseline = "middle";

  if (!target) {
    ctx.fillStyle = PRINT_COLORS.axis;
    ctx.textAlign = "center";
    ctx.fillText("waiting for ticks…", (x0 + x1) / 2, (y0 + y1) / 2);
    return inp.yRange;
  }
  const yr = smoothRange(inp.yRange, target);
  const span = yr.max - yr.min || 1;

  const tx = (t: number) => x1 - ((now - t) / windowMs) * pw;
  const py = (p: number) => y1 - ((p - yr.min) / span) * ph;

  const last = samples.length ? samples[samples.length - 1] : null;
  const dec = priceDecimals(last?.mid ?? yr.max);

  // ---- grid + axes -------------------------------------------------------
  const pStep = niceStep(span / Math.max(2, ph / 42));
  ctx.lineWidth = 1;
  ctx.strokeStyle = PRINT_COLORS.grid;
  ctx.fillStyle = PRINT_COLORS.axis;
  ctx.textAlign = "right";
  const gridDec = pStep >= 1 ? (dec === 1 ? 0 : 2) : 2;
  for (let p = Math.ceil(yr.min / pStep) * pStep; p <= yr.max; p += pStep) {
    const y = Math.round(py(p)) + 0.5;
    ctx.beginPath();
    ctx.moveTo(x0, y);
    ctx.lineTo(x1, y);
    ctx.stroke();
    ctx.fillText(fmtPrice(p, gridDec), x0 - 6, y);
  }

  let tStep = TIME_STEPS[TIME_STEPS.length - 1];
  for (const s of TIME_STEPS) {
    if ((s / windowMs) * pw >= 90) {
      tStep = s;
      break;
    }
  }
  ctx.textAlign = "center";
  ctx.textBaseline = "top";
  ctx.setLineDash([2, 4]);
  for (let t = Math.ceil(from / tStep) * tStep; t <= now; t += tStep) {
    const x = Math.round(tx(t)) + 0.5;
    ctx.strokeStyle = PRINT_COLORS.grid;
    ctx.beginPath();
    ctx.moveTo(x, y0);
    ctx.lineTo(x, y1);
    ctx.stroke();
    if (x < x1 - 44) ctx.fillText(fmtClock(t), x, y1 + 6);
  }
  ctx.setLineDash([]);
  ctx.fillStyle = PRINT_COLORS.axisBright;
  ctx.fillText("NOW", x1, y1 + 6);
  ctx.textBaseline = "middle";

  ctx.strokeStyle = PRINT_COLORS.gridStrong;
  ctx.beginPath();
  ctx.moveTo(x0 + 0.5, y0);
  ctx.lineTo(x0 + 0.5, y1 + 0.5);
  ctx.lineTo(x1, y1 + 0.5);
  ctx.moveTo(x1 + 0.5, y0);
  ctx.lineTo(x1 + 0.5, y1 + 0.5);
  ctx.stroke();

  // ---- clipped plot area ---------------------------------------------------
  ctx.save();
  ctx.beginPath();
  ctx.rect(x0, y0, pw, ph);
  ctx.clip();

  const i0 = Math.max(0, lowerBound(samples, from) - 1);

  // ±1σ vol band
  if (showBand && samples.length - i0 > 1) {
    ctx.beginPath();
    for (let i = i0; i < samples.length; i++) {
      const s = samples[i];
      const x = tx(s.t);
      if (i === i0) ctx.moveTo(x, py(s.up));
      else ctx.lineTo(x, py(s.up));
    }
    for (let i = samples.length - 1; i >= i0; i--) ctx.lineTo(tx(samples[i].t), py(samples[i].lo));
    ctx.closePath();
    ctx.fillStyle = PRINT_COLORS.band;
    ctx.fill();
    ctx.setLineDash([1, 3]);
    ctx.strokeStyle = PRINT_COLORS.bandEdge;
    for (const key of ["up", "lo"] as const) {
      ctx.beginPath();
      for (let i = i0; i < samples.length; i++) {
        const s = samples[i];
        if (i === i0) ctx.moveTo(tx(s.t), py(s[key]));
        else ctx.lineTo(tx(s.t), py(s[key]));
      }
      ctx.stroke();
    }
    ctx.setLineDash([]);
  }

  // past bid/ask quotes: step lines, faded before the last 30 s
  const quotePath = (key: "bid" | "ask") => {
    ctx.beginPath();
    let open = false;
    let prevT = 0;
    for (let i = i0; i < samples.length; i++) {
      const s = samples[i];
      const v = s[key];
      if (!(v > 0) || (open && s.t - prevT > 3_000)) {
        open = false;
        if (!(v > 0)) continue;
      }
      const x = tx(s.t);
      const y = py(v);
      if (!open) {
        ctx.moveTo(x, y);
        open = true;
      } else {
        ctx.lineTo(x, py(samples[i - 1][key]));
        ctx.lineTo(x, y);
      }
      prevT = s.t;
    }
    if (open && last && last[key] > 0) ctx.lineTo(tx(now), py(last[key]));
  };
  const focusX = tx(now - QUOTE_FOCUS_MS);
  ctx.lineWidth = 1.25;
  ctx.setLineDash([6, 4]);
  for (const [key, color] of [
    ["ask", PRINT_COLORS.sell],
    ["bid", PRINT_COLORS.buy],
  ] as const) {
    ctx.strokeStyle = color;
    ctx.save();
    ctx.beginPath();
    ctx.rect(x0, y0, Math.max(0, focusX - x0), ph);
    ctx.clip();
    ctx.globalAlpha = 0.4;
    quotePath(key);
    ctx.stroke();
    ctx.restore();
    ctx.save();
    ctx.beginPath();
    ctx.rect(focusX, y0, x1 - focusX, ph);
    ctx.clip();
    ctx.globalAlpha = 0.95;
    quotePath(key);
    ctx.stroke();
    ctx.restore();
  }
  ctx.setLineDash([]);

  // mid
  if (samples.length - i0 > 0) {
    ctx.beginPath();
    for (let i = i0; i < samples.length; i++) {
      const s = samples[i];
      if (i === i0) ctx.moveTo(tx(s.t), py(s.mid));
      else ctx.lineTo(tx(s.t), py(s.mid));
    }
    if (last) ctx.lineTo(tx(now), py(last.mid));
    ctx.strokeStyle = PRINT_COLORS.mid;
    ctx.globalAlpha = 0.85;
    ctx.lineWidth = 1.25;
    ctx.stroke();
    ctx.globalAlpha = 1;
  }

  // prints (oldest first so newest sit on top)
  const hits: Hit[] = [];
  ctx.lineWidth = 1;
  for (const p of prints) {
    if (p.t < from - 1_000 || p.t > now + 2_000) continue;
    const x = tx(p.t);
    const y = py(p.price);
    const r = bubbleRadius(p.usd);
    const color = p.buy ? PRINT_COLORS.buy : PRINT_COLORS.sell;
    ctx.beginPath();
    ctx.arc(x, y, r, 0, Math.PI * 2);
    ctx.globalAlpha = 0.22;
    ctx.fillStyle = color;
    ctx.fill();
    ctx.globalAlpha = 0.9;
    ctx.strokeStyle = color;
    ctx.stroke();
    if (r >= 4) {
      ctx.beginPath();
      ctx.arc(x, y, 1.2, 0, Math.PI * 2);
      ctx.fillStyle = color;
      ctx.fill();
    }
    if (p.usd >= largeUsd) {
      ctx.beginPath();
      ctx.arc(x, y, r + 3, 0, Math.PI * 2);
      ctx.globalAlpha = 0.55;
      ctx.lineWidth = 1.5;
      ctx.stroke();
      ctx.lineWidth = 1;
    }
    ctx.globalAlpha = 1;
    hits.push({ x, y, r, print: p });
  }

  // our fills: triangles (▲ buy, ▼ sell)
  for (const f of fills) {
    if (f.t < from - 1_000) continue;
    const x = tx(f.t);
    const y = py(f.price);
    const s = 7;
    ctx.beginPath();
    if (f.buy) {
      ctx.moveTo(x, y - s);
      ctx.lineTo(x + s, y + s * 0.75);
      ctx.lineTo(x - s, y + s * 0.75);
    } else {
      ctx.moveTo(x, y + s);
      ctx.lineTo(x + s, y - s * 0.75);
      ctx.lineTo(x - s, y - s * 0.75);
    }
    ctx.closePath();
    ctx.fillStyle = f.buy ? PRINT_COLORS.ourBuy : PRINT_COLORS.ourSell;
    ctx.fill();
    ctx.strokeStyle = "#05080c";
    ctx.stroke();
    hits.push({ x, y, r: s, fill: f });
  }
  ctx.restore();

  // ---- right column: BOT ASK / MID / BOT BID ---------------------------------
  if (last) {
    const boxW = PAD.r - 14;
    const bx = x1 + 8;
    const labels: { y: number; text: string; color: string; caption?: string; captionBelow?: boolean }[] = [];
    if (last.ask > 0) labels.push({ y: py(last.ask), text: fmtPrice(last.ask, 2), color: PRINT_COLORS.sell, caption: "ASK (BOT)" });
    labels.push({ y: py(last.mid), text: fmtPrice(last.mid, 2), color: PRINT_COLORS.mid });
    if (last.bid > 0) labels.push({ y: py(last.bid), text: fmtPrice(last.bid, 2), color: PRINT_COLORS.buy, caption: "BID (BOT)", captionBelow: true });
    labels.sort((a, b) => a.y - b.y);
    // resolve overlaps: walk down, then clamp into the plot and walk up
    for (let i = 1; i < labels.length; i++) labels[i].y = Math.max(labels[i].y, labels[i - 1].y + 19);
    for (let i = labels.length - 1; i >= 0; i--) {
      const maxY = i === labels.length - 1 ? y1 - 9 : labels[i + 1].y - 19;
      labels[i].y = Math.max(y0 + 9, Math.min(labels[i].y, maxY));
    }
    ctx.textAlign = "center";
    for (const l of labels) {
      ctx.fillStyle = PRINT_COLORS.labelBg;
      ctx.fillRect(bx, l.y - 8, boxW, 16);
      ctx.strokeStyle = l.color;
      ctx.strokeRect(bx + 0.5, l.y - 7.5, boxW - 1, 15);
      ctx.fillStyle = l.color;
      ctx.fillText(l.text, bx + boxW / 2, l.y + 0.5);
      if (l.caption) {
        const cy = l.captionBelow ? l.y + 17 : l.y - 17;
        if (cy > y0 && cy < y1 + 8) ctx.fillText(l.caption, bx + boxW / 2, cy);
      }
    }
  }

  // ---- crosshair + tooltip ---------------------------------------------------
  if (mouse && mouse.x >= x0 && mouse.x <= x1 && mouse.y >= y0 && mouse.y <= y1) {
    ctx.setLineDash([3, 3]);
    ctx.strokeStyle = "rgba(195,202,214,0.35)";
    ctx.beginPath();
    ctx.moveTo(Math.round(mouse.x) + 0.5, y0);
    ctx.lineTo(Math.round(mouse.x) + 0.5, y1);
    ctx.moveTo(x0, Math.round(mouse.y) + 0.5);
    ctx.lineTo(x1, Math.round(mouse.y) + 0.5);
    ctx.stroke();
    ctx.setLineDash([]);

    const price = yr.min + ((y1 - mouse.y) / ph) * span;
    const tAt = now - ((x1 - mouse.x) / pw) * windowMs;
    ctx.fillStyle = "#2b3442";
    ctx.fillRect(0, mouse.y - 8, x0 - 2, 16);
    ctx.fillStyle = PRINT_COLORS.axisBright;
    ctx.textAlign = "right";
    ctx.fillText(fmtPrice(price, 2), x0 - 6, mouse.y + 0.5);
    const tl = fmtClock(tAt);
    ctx.fillStyle = "#2b3442";
    ctx.fillRect(mouse.x - 30, y1 + 2, 60, 16);
    ctx.fillStyle = PRINT_COLORS.axisBright;
    ctx.textAlign = "center";
    ctx.fillText(tl, mouse.x, y1 + 10);

    let best: Hit | null = null;
    let bestD = Infinity;
    for (let i = hits.length - 1; i >= 0; i--) {
      const hh = hits[i];
      const d = Math.hypot(hh.x - mouse.x, hh.y - mouse.y);
      if (d <= hh.r + 4 && d < bestD) {
        best = hh;
        bestD = d;
        if (hh.fill) break; // fills sit on top; prefer them
      }
    }
    if (best) drawTooltip(ctx, best, inp, mouse, { x0, x1, y0, y1 });
  }

  return yr;
}

function drawTooltip(
  ctx: CanvasRenderingContext2D,
  hit: Hit,
  inp: RenderInput,
  mouse: { x: number; y: number },
  box: { x0: number; x1: number; y0: number; y1: number },
) {
  const lines: { text: string; color?: string }[] = [];
  if (hit.fill) {
    const f = hit.fill;
    lines.push({ text: `OUR ${f.buy ? "BUY" : "SELL"} FILL · ${f.venue}`, color: f.buy ? PRINT_COLORS.ourBuy : PRINT_COLORS.ourSell });
    lines.push({ text: `size   ${f.size.toFixed(4)} ${inp.base}` });
    lines.push({ text: `price  ${fmtPrice(f.price, 2)}` });
    lines.push({ text: `fee    $${f.fee.toFixed(4)}` });
    if (f.pnl !== null) lines.push({ text: `pnl    ${f.pnl >= 0 ? "+" : "-"}$${Math.abs(f.pnl).toFixed(2)}`, color: f.pnl >= 0 ? PRINT_COLORS.buy : PRINT_COLORS.sell });
    lines.push({ text: fmtClock(f.t, true) });
  } else if (hit.print) {
    const p = hit.print;
    const large = p.usd >= inp.largeUsd;
    lines.push({
      text: `${p.buy ? "BUY" : "SELL"} aggressor · ${p.venue}${large ? " · LARGE" : ""}`,
      color: p.buy ? PRINT_COLORS.buy : PRINT_COLORS.sell,
    });
    lines.push({ text: `size   ${p.size.toFixed(4)} ${inp.base}` });
    lines.push({ text: `price  ${fmtPrice(p.price, 2)}` });
    lines.push({ text: `value  ${fmtUsdShort(p.usd)}` });
    lines.push({ text: fmtClock(p.t, true) });
  }
  const lh = 14;
  let tw = 0;
  for (const l of lines) tw = Math.max(tw, ctx.measureText(l.text).width);
  const bw = tw + 16;
  const bh = lines.length * lh + 10;
  let bx = mouse.x + 14;
  let by = mouse.y + 14;
  if (bx + bw > box.x1) bx = mouse.x - 14 - bw;
  if (by + bh > box.y1) by = mouse.y - 14 - bh;
  bx = Math.max(box.x0, bx);
  by = Math.max(box.y0, by);
  ctx.fillStyle = PRINT_COLORS.tooltipBg;
  ctx.fillRect(bx, by, bw, bh);
  ctx.strokeStyle = PRINT_COLORS.tooltipBorder;
  ctx.strokeRect(bx + 0.5, by + 0.5, bw - 1, bh - 1);
  ctx.textAlign = "left";
  lines.forEach((l, i) => {
    ctx.fillStyle = l.color ?? PRINT_COLORS.axisBright;
    ctx.fillText(l.text, bx + 8, by + 5 + lh / 2 + i * lh);
  });
}
