// Terminal chart drawings (TERM-02). Run: node dashboard/lib/drawings.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  MAX_PER_SYMBOL,
  STORE_VERSION,
  hitDrawing,
  moveDrawing,
  parseDrawings,
  serializeDrawings,
  timeToX,
  topHit,
  xToTime,
} from "./drawings.ts";

const hline = (id = "h", p = 100) => ({ id, kind: "hline", p });
const trend = (id = "t") => ({ id, kind: "trend", a: { t: 1000, p: 10 }, b: { t: 3000, p: 30 } });
const rect = (id = "r") => ({ id, kind: "rect", a: { t: 1000, p: 10 }, b: { t: 3000, p: 30 } });
const stored = (symbols, v = STORE_VERSION) => JSON.stringify({ v, symbols });

test("stored drawings come back per symbol", () => {
  const map = { BTCUSDT: [hline(), trend(), rect()], ETHUSDT: [hline("x", 2)] };
  assert.deepEqual(parseDrawings(serializeDrawings(map)), map);
});

test("nothing, broken JSON, another shape or another version give an empty store", () => {
  for (const raw of [null, "", "{", "[]", "1", "null", '"x"', stored({ BTCUSDT: [hline()] }, 2), JSON.stringify({ symbols: {} })]) {
    assert.deepEqual(parseDrawings(raw), {}, String(raw));
  }
});

test("a bad drawing is dropped and the good ones stay", () => {
  const bad = [
    null,
    5,
    {},
    { id: "", kind: "hline", p: 1 },
    { id: "a", kind: "circle", p: 1 },
    { id: "b", kind: "hline", p: "1" },
    { id: "c", kind: "hline", p: -1 },
    { id: "d", kind: "trend", a: { t: 1, p: 1 } },
    { id: "e", kind: "rect", a: { t: null, p: 1 }, b: { t: 2, p: 2 } },
    hline("ok"),
    hline("ok", 7),
  ];
  assert.deepEqual(parseDrawings(stored({ BTCUSDT: bad, ETHUSDT: "no", SOLUSDT: [] })), { BTCUSDT: [hline("ok")] });
});

test("extra fields are not kept", () => {
  const out = parseDrawings(stored({ BTCUSDT: [{ ...hline(), evil: 1 }] }));
  assert.deepEqual(out.BTCUSDT, [hline()]);
});

test("a symbol keeps at most MAX_PER_SYMBOL drawings, the newest", () => {
  const list = Array.from({ length: MAX_PER_SYMBOL + 5 }, (_, i) => hline(`h${i}`));
  const out = parseDrawings(stored({ BTCUSDT: list })).BTCUSDT;
  assert.equal(out.length, MAX_PER_SYMBOL);
  assert.equal(out.at(-1).id, `h${MAX_PER_SYMBOL + 4}`);
});

test("a symbol name cannot reach the object prototype", () => {
  const out = parseDrawings('{"v":1,"symbols":{"__proto__":[{"id":"a","kind":"hline","p":1}]}}');
  assert.deepEqual(Object.keys(out), []);
  assert.equal({}.length, undefined);
});

test("moveDrawing shifts every anchor; a horizontal line moves in price only", () => {
  assert.deepEqual(moveDrawing(hline(), 5000, 2), hline("h", 102));
  assert.deepEqual(moveDrawing(trend(), 500, -1), { id: "t", kind: "trend", a: { t: 1500, p: 9 }, b: { t: 3500, p: 29 } });
});

test("hit test: horizontal line across the whole width", () => {
  const s = { kind: "hline", x1: 0, y1: 50, x2: 0, y2: 50 };
  assert.equal(hitDrawing(s, 999, 54, 5), true);
  assert.equal(hitDrawing(s, 3, 56, 5), false);
});

test("hit test: trend line is the segment, not the infinite line", () => {
  const s = { kind: "trend", x1: 10, y1: 10, x2: 110, y2: 110 };
  assert.equal(hitDrawing(s, 60, 63, 5), true);
  assert.equal(hitDrawing(s, 60, 75, 5), false);
  assert.equal(hitDrawing(s, 130, 130, 5), false);
  assert.equal(hitDrawing({ kind: "trend", x1: 4, y1: 4, x2: 4, y2: 4 }, 6, 6, 5), true);
});

test("hit test: rectangle is grabbed by its edges, the inside stays free for panning", () => {
  const s = { kind: "rect", x1: 100, y1: 80, x2: 20, y2: 20 };
  assert.equal(hitDrawing(s, 20, 50, 5), true);
  assert.equal(hitDrawing(s, 60, 83, 5), true);
  assert.equal(hitDrawing(s, 60, 50, 5), false);
  assert.equal(hitDrawing(s, 130, 20, 5), false);
});

test("topHit takes the drawing painted last", () => {
  const list = [
    { id: "a", shape: { kind: "hline", x1: 0, y1: 10, x2: 0, y2: 10 } },
    { id: "b", shape: { kind: "hline", x1: 0, y1: 12, x2: 0, y2: 12 } },
  ];
  assert.equal(topHit(list, 5, 11, 5), "b");
  assert.equal(topHit(list, 5, 40, 5), null);
});

test("time and x map both ways from the last bar, also outside the loaded bars", () => {
  const axis = { t: 60_000, x: 300, step: 60_000, spacing: 6 };
  assert.equal(timeToX(axis, 90_000), 300, "the middle of the bar is its centre");
  assert.equal(timeToX(axis, 60_000), 297);
  assert.equal(timeToX(axis, 210_000), 312);
  assert.equal(timeToX(axis, -30_000), 288);
  for (const t of [-500_000, 60_000, 123_456, 10_000_000]) assert.ok(Math.abs(xToTime(axis, timeToX(axis, t)) - t) < 1e-6);
});
