// Terminal chart heatmap logic (TERM-02). Run: node dashboard/lib/heatmap.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  CAPACITY,
  MAX_BINS,
  SAMPLE_MS,
  STALE_MS,
  HeatRing,
  columnFrom,
  isFresh,
  levelOf,
  observe,
  paint,
  pixelColumns,
  quantileCuts,
  sampleSizes,
} from "./heatmap.ts";

/** Book side as the terminal keeps it: price -> [size, since]. */
const side = (rows) => new Map(rows.map(([p, q]) => [p, [q, 0]]));
const book = (bids, asks) => ({ bids: side(bids), asks: side(asks) });
const col = (t, lo = 0, sizes = [1], bucket = 1) => ({ t, lo, bucket, sizes: Float32Array.from(sizes) });

test("the collector has a fixed sample step and a bounded memory", () => {
  assert.equal(SAMPLE_MS, 1000);
  assert.equal(CAPACITY, 3600);
  assert.equal(MAX_BINS, 1024);
});

test("columnFrom puts each price into its bin and adds bid and ask of one bin", () => {
  const c = columnFrom(book([[99, 2], [97, 4]], [[99, 1], [101, 3]]), 1, 5000);
  assert.equal(c.t, 5000);
  assert.equal(c.lo, 97);
  assert.equal(c.bucket, 1);
  assert.deepEqual([...c.sizes], [4, 0, 3, 0, 3]);
});

test("columnFrom rounds float prices onto the bucket grid", () => {
  const c = columnFrom(book([[0.1 + 0.2, 5]], [[0.4, 7]]), 0.1, 1);
  assert.equal(c.lo, 3);
  assert.deepEqual([...c.sizes], [5, 7]);
});

test("columnFrom keeps at most MAX_BINS around the middle and drops the far rest", () => {
  const c = columnFrom(book([[10000, 1], [1, 9]], [[10001, 2], [30000, 9]]), 1, 1);
  assert.ok(c.sizes.length <= MAX_BINS);
  const at = (p) => c.sizes[p - c.lo];
  assert.equal(at(10000), 1);
  assert.equal(at(10001), 2);
  assert.equal([...c.sizes].reduce((a, b) => a + b, 0), 3);
});

test("columnFrom gives nothing for an empty book or a bad bucket", () => {
  assert.equal(columnFrom(book([], []), 1, 1), null);
  assert.equal(columnFrom(book([[1, 1]], []), 0, 1), null);
  assert.equal(columnFrom(book([[1, 1]], []), Number.NaN, 1), null);
});

test("columnFrom works with one side only", () => {
  const c = columnFrom(book([], [[5, 2]]), 1, 1);
  assert.equal(c.lo, 5);
  assert.deepEqual([...c.sizes], [2]);
});

test("HeatRing keeps the newest columns and tells since when it holds data", () => {
  const r = new HeatRing(3);
  assert.equal(r.since(), null);
  for (const t of [1000, 2000, 3000, 4000, 5000]) r.push(col(t));
  assert.equal(r.size(), 3);
  assert.equal(r.since(), 3000);
  assert.deepEqual(r.columns().map((c) => c.t), [3000, 4000, 5000]);
});

test("HeatRing refuses a column that is not newer than the last one", () => {
  const r = new HeatRing(3);
  r.push(col(2000));
  r.push(col(2000));
  r.push(col(1000));
  assert.deepEqual(r.columns().map((c) => c.t), [2000]);
});

test("HeatRing clear empties it and bumps the version", () => {
  const r = new HeatRing(3);
  r.push(col(1000));
  const v = r.version;
  r.clear();
  assert.equal(r.size(), 0);
  assert.equal(r.since(), null);
  assert.ok(r.version > v);
});

test("a book whose time does not advance is stale", () => {
  let f = observe(null, 500, 10_000);
  assert.equal(isFresh(f, 10_000), false, "one look cannot tell a live feed from a frozen one");
  f = observe(f, 1500, 11_000);
  assert.equal(isFresh(f, 11_000), true);
  f = observe(f, 1500, 11_000 + STALE_MS);
  assert.equal(isFresh(f, 11_000 + STALE_MS), true);
  f = observe(f, 1500, 11_001 + STALE_MS);
  assert.equal(isFresh(f, 11_001 + STALE_MS), false);
  f = observe(f, 2000, 20_000);
  assert.equal(isFresh(f, 20_000), true);
});

test("no book means no freshness, and the next book starts over", () => {
  let f = observe(observe(null, 1, 0), 2, 1000);
  f = observe(f, null, 2000);
  assert.equal(isFresh(f, 2000), false);
  f = observe(f, 3, 3000);
  assert.equal(isFresh(f, 3000), false);
});

test("quantile cuts rank the sizes, so one huge level does not flatten the rest", () => {
  const values = [];
  for (let i = 1; i <= 160; i++) values.push(i);
  values.push(1e9);
  const cuts = quantileCuts(values, 16);
  assert.equal(cuts.length, 15);
  assert.equal(levelOf(cuts, 1), 0);
  assert.ok(levelOf(cuts, 80) >= 7 && levelOf(cuts, 80) <= 8, "the median size sits in the middle of the scale");
  assert.equal(levelOf(cuts, 160), 15);
  assert.equal(levelOf(cuts, 1e9), 15);
});

test("quantile cuts of equal or no values", () => {
  assert.equal(levelOf(quantileCuts([5, 5, 5], 16), 5), 0);
  assert.equal(levelOf(quantileCuts([], 16), 5), 0);
});

test("sampleSizes takes non-zero sizes only and stays under the limit", () => {
  const cols = [col(1, 0, [0, 1, 2]), col(2, 0, [3, 0, 4])];
  assert.deepEqual(sampleSizes(cols, 100).sort(), [1, 2, 3, 4]);
  const many = Array.from({ length: 50 }, (_, i) => col(i, 0, Array(200).fill(1)));
  assert.ok(sampleSizes(many, 1000).length <= 1000);
  assert.ok(sampleSizes(many, 1000).length >= 500);
});

test("pixelColumns: the latest sample wins a pixel and a gap stays empty", () => {
  const cols = [col(0), col(1000), col(2000), col(8000)];
  // 2 px per second
  const at = pixelColumns(cols, 20, (t) => t / 500, 2);
  assert.deepEqual([...at.slice(0, 6)], [0, 0, 1, 1, 2, 2]);
  assert.deepEqual([...at.slice(6, 16)], Array(10).fill(-1), "5 s without a sample are not filled");
  assert.deepEqual([...at.slice(16, 18)], [3, 3]);
  // many samples in one pixel
  const dense = pixelColumns(cols.slice(0, 3), 4, (t) => t / 10_000, 0.1);
  assert.deepEqual([...dense], [2, -1, -1, -1]);
});

test("pixelColumns ignores samples without a place on the axis", () => {
  const at = pixelColumns([col(0), col(1000)], 4, (t) => (t === 0 ? null : 1), 1);
  assert.deepEqual([...at], [-1, 1, -1, -1]);
});

test("paint colours each pixel by the largest bin it covers and leaves the rest clear", () => {
  const cols = [col(0, 10, [1, 0, 9])];
  const colAt = Int32Array.from([0, -1]);
  // row borders top to bottom; a row holds the bins in (bottom, top]: above the data, bin 12, bin 11, bin 10
  const edges = Float64Array.from([14, 12, 11, 10, 9]);
  const out = new Uint32Array(2 * 4);
  paint(out, 2, 4, colAt, cols, edges, (size) => size);
  assert.deepEqual([...out], [0, 0, 9, 0, 0, 0, 1, 0]);
});

test("paint: a wall between two pixel rows is not lost when zoomed out", () => {
  const sizes = Array(100).fill(1);
  sizes[37] = 500;
  const out = new Uint32Array(2);
  paint(out, 1, 2, Int32Array.from([0]), [col(0, 0, sizes)], Float64Array.from([100, 50, 0]), (s) => s);
  assert.deepEqual([...out], [1, 500]);
});

test("paint reads each column with its own bucket and repeats equal pixel columns", () => {
  const cols = [col(0, 2, [7], 5), col(1, 10, [3], 1)];
  const edges = Float64Array.from([10.5, 9.5]);
  const out = new Uint32Array(3);
  paint(out, 3, 1, Int32Array.from([0, 0, 1]), cols, edges, (s) => s);
  assert.deepEqual([...out], [7, 7, 3]);
});
