/**
 * Liquidity heatmap behind the terminal candle chart (TERM-02): samples of the
 * deep book at a fixed step, price bins, a bounded ring of columns, quantile
 * colour levels and the pixel raster. Pure functions, no imports: tested by
 * `node dashboard/lib/heatmap.test.mjs`.
 *
 * Memory: at most CAPACITY columns x MAX_BINS x 4 bytes = 14.7 MB.
 */

export const SAMPLE_MS = 1000;
/** One hour of samples. */
export const CAPACITY = 3600;
/** Price bins of one column, centred on the middle of the book. */
export const MAX_BINS = 1024;
/** A book whose time has not advanced for this long is a gap, not data. */
export const STALE_MS = 5000;

export interface HeatColumn {
  /** Sample time, ms. */
  t: number;
  /** Bin index of `sizes[0]`: price = (lo + i) * bucket. */
  lo: number;
  bucket: number;
  sizes: Float32Array;
}

type Side = Map<number, [number, number]>;

/** One sample of the book; null when there is nothing to show. */
export function columnFrom(book: { bids: Side; asks: Side }, bucket: number, t: number): HeatColumn | null {
  if (!(bucket > 0) || !Number.isFinite(bucket)) return null;
  let bestBid = -Infinity;
  let bestAsk = Infinity;
  let min = Infinity;
  let max = -Infinity;
  // forEach: the app's TS target does not iterate maps with for-of
  book.bids.forEach((_, p) => {
    if (p > bestBid) bestBid = p;
    if (p < min) min = p;
    if (p > max) max = p;
  });
  book.asks.forEach((_, p) => {
    if (p < bestAsk) bestAsk = p;
    if (p < min) min = p;
    if (p > max) max = p;
  });
  if (min === Infinity) return null;
  const mid = bestBid === -Infinity ? bestAsk : bestAsk === Infinity ? bestBid : (bestBid + bestAsk) / 2;
  const half = MAX_BINS / 2;
  const centre = Math.round(mid / bucket);
  const lo = Math.max(Math.round(min / bucket), centre - half);
  const hi = Math.min(Math.round(max / bucket), centre + half - 1);
  if (hi < lo) return null;
  const sizes = new Float32Array(hi - lo + 1);
  const add = ([q]: [number, number], p: number) => {
    const i = Math.round(p / bucket) - lo;
    if (i >= 0 && i < sizes.length) sizes[i] += q;
  };
  book.bids.forEach(add);
  book.asks.forEach(add);
  return { t, lo, bucket, sizes };
}

/** Bounded ring of columns, oldest dropped first. */
export class HeatRing {
  /** Grows with every change; caches compare it. */
  version = 0;
  private buf: HeatColumn[] = [];
  private head = 0;
  readonly capacity: number;

  constructor(capacity: number = CAPACITY) {
    this.capacity = capacity;
  }

  size(): number {
    return this.buf.length;
  }

  /** Time of the oldest sample still held. */
  since(): number | null {
    return this.buf.length === 0 ? null : this.buf[this.head].t;
  }

  /** Adds a column that is newer than the last one. */
  push(col: HeatColumn): void {
    const n = this.buf.length;
    if (n > 0 && col.t <= this.buf[(this.head + n - 1) % n].t) return;
    if (n < this.capacity) this.buf.push(col);
    else {
      this.buf[this.head] = col;
      this.head = (this.head + 1) % this.capacity;
    }
    this.version++;
  }

  clear(): void {
    this.buf = [];
    this.head = 0;
    this.version++;
  }

  /** Oldest first. */
  columns(): HeatColumn[] {
    return this.buf.slice(this.head).concat(this.buf.slice(0, this.head));
  }
}

export interface Freshness {
  /** Book time seen last. */
  ts: number;
  /** Local time when the book time last advanced; null until it did once. */
  advancedAt: number | null;
}

/** One look at the book's time; `ts` null = no book. Uses no clock comparison with the venue. */
export function observe(prev: Freshness | null, ts: number | null, now: number): Freshness | null {
  if (ts === null) return null;
  if (!prev) return { ts, advancedAt: null };
  return ts === prev.ts ? prev : { ts, advancedAt: now };
}

export function isFresh(f: Freshness | null, now: number): boolean {
  return f !== null && f.advancedAt !== null && now - f.advancedAt <= STALE_MS;
}

/** `n - 1` ascending cut values that split `values` into `n` groups of equal count. */
export function quantileCuts(values: ArrayLike<number>, n: number): number[] {
  const sorted = Float64Array.from(values).sort();
  if (sorted.length === 0) return [];
  const cuts: number[] = [];
  for (let i = 1; i < n; i++) cuts.push(sorted[Math.floor((i * sorted.length) / n)]);
  return cuts;
}

/** Colour level of a size: the number of cuts below it (0 .. cuts.length). */
export function levelOf(cuts: readonly number[], v: number): number {
  let lo = 0;
  let hi = cuts.length;
  while (lo < hi) {
    const m = (lo + hi) >> 1;
    if (cuts[m] < v) lo = m + 1;
    else hi = m;
  }
  return lo;
}

/** Non-zero sizes spread over the columns, at most `limit` of them. */
export function sampleSizes(cols: readonly HeatColumn[], limit: number): number[] {
  let total = 0;
  for (const c of cols) total += c.sizes.length;
  const stride = Math.max(1, Math.ceil(total / limit));
  const out: number[] = [];
  let skip = 0;
  for (const c of cols) {
    for (let i = skip; i < c.sizes.length; i += stride) if (c.sizes[i] > 0) out.push(c.sizes[i]);
    skip = (((skip - c.sizes.length) % stride) + stride) % stride;
  }
  return out;
}

/**
 * Which column each of `width` pixel columns shows (-1 = none). `xOf` gives the
 * left edge of a sample, `wPx` its width; a later sample wins a shared pixel.
 */
export function pixelColumns(cols: readonly HeatColumn[], width: number, xOf: (t: number) => number | null, wPx: number): Int32Array {
  const out = new Int32Array(width).fill(-1);
  for (let c = 0; c < cols.length; c++) {
    const x = xOf(cols[c].t);
    if (x === null || x >= width) continue;
    const from = Math.max(0, Math.round(x));
    const to = Math.min(width, Math.max(Math.round(x) + 1, Math.round(x + wPx)));
    for (let i = from; i < to; i++) out[i] = c;
  }
  return out;
}

/**
 * Writes the heatmap into `out` (width x height, one word per pixel; untouched
 * pixels stay 0). `edges` holds the prices of the pixel row borders, top to
 * bottom (height + 1 values). A row takes the largest bin it covers, so a wall
 * between two rows does not vanish when zoomed out.
 */
export function paint(
  out: Uint32Array,
  width: number,
  height: number,
  colAt: Int32Array,
  cols: readonly HeatColumn[],
  edges: Float64Array,
  colour: (size: number) => number,
): void {
  // bin range of every pixel row, per bucket size
  const ranges = new Map<number, { from: Float64Array; to: Float64Array }>();
  const rangesFor = (bucket: number) => {
    let r = ranges.get(bucket);
    if (!r) {
      r = { from: new Float64Array(height), to: new Float64Array(height) };
      for (let y = 0; y < height; y++) {
        // bins whose centre lies in (bottom, top]; a row thinner than a bin takes the bin under its middle
        let from = Math.floor(edges[y + 1] / bucket + 1e-9) + 1;
        let to = Math.floor(edges[y] / bucket + 1e-9);
        if (from > to) from = to = Math.round((edges[y] + edges[y + 1]) / 2 / bucket);
        r.from[y] = from;
        r.to[y] = to;
      }
      ranges.set(bucket, r);
    }
    return r;
  };
  for (let x = 0; x < width; x++) {
    const c = colAt[x];
    if (c < 0) continue;
    if (x > 0 && colAt[x - 1] === c) {
      for (let y = 0, i = x; y < height; y++, i += width) out[i] = out[i - 1];
      continue;
    }
    const col = cols[c];
    const r = rangesFor(col.bucket);
    const n = col.sizes.length;
    for (let y = 0, i = x; y < height; y++, i += width) {
      const a = Math.max(0, r.from[y] - col.lo);
      const b = Math.min(n - 1, r.to[y] - col.lo);
      let size = 0;
      for (let k = a; k <= b; k++) if (col.sizes[k] > size) size = col.sizes[k];
      if (size > 0) out[i] = colour(size);
    }
  }
}
