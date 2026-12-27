/**
 * Drawings of the terminal candle chart (TERM-02): horizontal line, trend line
 * and rectangle per symbol, kept in the browser. Anchors are (time ms, price),
 * so a drawing keeps its place when the interval changes. Pure functions, no
 * imports: tested by `node dashboard/lib/drawings.test.mjs`.
 */

export const STORE_VERSION = 1;
export const MAX_PER_SYMBOL = 200;

export interface Anchor {
  t: number;
  p: number;
}

export type Drawing = { id: string; kind: "hline"; p: number } | { id: string; kind: "trend" | "rect"; a: Anchor; b: Anchor };
export type DrawingKind = Drawing["kind"];
export type DrawingMap = Record<string, Drawing[]>;

const isPrice = (v: unknown): v is number => typeof v === "number" && Number.isFinite(v) && v > 0;

function anchor(v: unknown): Anchor | null {
  if (!v || typeof v !== "object") return null;
  const { t, p } = v as { t?: unknown; p?: unknown };
  return typeof t === "number" && Number.isFinite(t) && isPrice(p) ? { t, p } : null;
}

function drawing(v: unknown): Drawing | null {
  if (!v || typeof v !== "object") return null;
  const o = v as { id?: unknown; kind?: unknown; p?: unknown; a?: unknown; b?: unknown };
  if (typeof o.id !== "string" || !o.id) return null;
  if (o.kind === "hline") return isPrice(o.p) ? { id: o.id, kind: o.kind, p: o.p } : null;
  if (o.kind !== "trend" && o.kind !== "rect") return null;
  const a = anchor(o.a);
  const b = anchor(o.b);
  return a && b ? { id: o.id, kind: o.kind, a, b } : null;
}

/** Stored text to drawings per symbol; anything that does not fit is dropped. */
export function parseDrawings(raw: string | null): DrawingMap {
  const out: DrawingMap = {};
  let data: unknown;
  try {
    data = JSON.parse(raw ?? "null");
  } catch {
    return out;
  }
  const d = data as { v?: unknown; symbols?: unknown } | null;
  if (!d || d.v !== STORE_VERSION || !d.symbols || typeof d.symbols !== "object") return out;
  for (const [symbol, list] of Object.entries(d.symbols)) {
    if (!/^[A-Z0-9_-]{1,32}$/.test(symbol) || symbol === "__PROTO__" || !Array.isArray(list)) continue;
    const ids = new Set<string>();
    const good: Drawing[] = [];
    for (const item of list) {
      const x = drawing(item);
      if (!x || ids.has(x.id)) continue;
      ids.add(x.id);
      good.push(x);
    }
    if (good.length > 0) out[symbol] = good.slice(-MAX_PER_SYMBOL);
  }
  return out;
}

export const serializeDrawings = (symbols: DrawingMap): string => JSON.stringify({ v: STORE_VERSION, symbols });

export function moveDrawing(d: Drawing, dt: number, dp: number): Drawing {
  if (d.kind === "hline") return { ...d, p: d.p + dp };
  return { ...d, a: { t: d.a.t + dt, p: d.a.p + dp }, b: { t: d.b.t + dt, p: d.b.p + dp } };
}

/** A drawing in pane pixels; a horizontal line uses `y1` only. */
export interface Shape {
  kind: DrawingKind;
  x1: number;
  y1: number;
  x2: number;
  y2: number;
}

function toSegment(x: number, y: number, x1: number, y1: number, x2: number, y2: number): number {
  const dx = x2 - x1;
  const dy = y2 - y1;
  const len = dx * dx + dy * dy;
  const k = len === 0 ? 0 : Math.max(0, Math.min(1, ((x - x1) * dx + (y - y1) * dy) / len));
  return Math.hypot(x - x1 - k * dx, y - y1 - k * dy);
}

/** Is the point within `tol` px of the drawing (a rectangle: of its edges)? */
export function hitDrawing(s: Shape, x: number, y: number, tol: number): boolean {
  if (s.kind === "hline") return Math.abs(y - s.y1) <= tol;
  if (s.kind === "trend") return toSegment(x, y, s.x1, s.y1, s.x2, s.y2) <= tol;
  return (
    Math.min(
      toSegment(x, y, s.x1, s.y1, s.x2, s.y1),
      toSegment(x, y, s.x1, s.y2, s.x2, s.y2),
      toSegment(x, y, s.x1, s.y1, s.x1, s.y2),
      toSegment(x, y, s.x2, s.y1, s.x2, s.y2),
    ) <= tol
  );
}

/** Id of the hit drawing painted last. */
export function topHit(list: readonly { id: string; shape: Shape }[], x: number, y: number, tol: number): string | null {
  for (let i = list.length - 1; i >= 0; i--) if (hitDrawing(list[i].shape, x, y, tol)) return list[i].id;
  return null;
}

/** The time axis from one bar: its open time, its centre x, the interval and the bar spacing. */
export interface TimeAxis {
  t: number;
  x: number;
  step: number;
  spacing: number;
}

/** A bar covers [open, open + step) and is centred on its x. */
export const timeToX = (a: TimeAxis, t: number): number => a.x + ((t - a.t) / a.step - 0.5) * a.spacing;
export const xToTime = (a: TimeAxis, x: number): number => a.t + ((x - a.x) / a.spacing + 0.5) * a.step;
