// Density screener of the terminal page (TERM-05). Run: node dashboard/lib/tmScan.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { ageText, DEFAULT_SCAN_FILTER, holdOrder, scanFilter, scanKey, scanRows, scanState, usdText } from "./tmScan.ts";

const row = (o) => ({ symbol: "AUSDT", bid: true, price: 1, dist_pct: 0.1, usd: 100_000, ratio: 10, age_s: 60, touches: 0, state: "stands", stale: false, book_age_s: 0, deep: false, ...o });
const any = { usd: 0, dist: 0, age: 0 };
const names = (v) => v.map((r) => r.symbol);

test("the filter cuts by size, distance and age; distance 0 means any", () => {
  const rows = [row({ symbol: "SMALL", usd: 10 }), row({ symbol: "FAR", dist_pct: 3 }), row({ symbol: "YOUNG", age_s: 1 }), row({ symbol: "OK" })];
  assert.deepEqual(names(scanRows(rows, { usd: 50_000, dist: 1, age: 10 }, "usd")), ["OK"]);
  assert.equal(scanRows(rows, any, "usd").length, 4);
});

test("stale rows come last whatever the order is, the nearest or the largest first", () => {
  const rows = [row({ symbol: "OLD", stale: true, usd: 9e9, dist_pct: 0 }), row({ symbol: "B", usd: 2, dist_pct: 0.5 }), row({ symbol: "A", usd: 3, dist_pct: 0.9 })];
  assert.deepEqual(names(scanRows(rows, any, "usd")), ["A", "B", "OLD"]);
  assert.deepEqual(names(scanRows(rows, any, "dist_pct")), ["B", "A", "OLD"]);
  assert.deepEqual(names(scanRows(rows, any, "symbol")), ["A", "B", "OLD"]);
});

test("rows keep their places under the mouse", () => {
  const [a, b, c] = ["A", "B", "C"].map((symbol) => row({ symbol }));
  assert.deepEqual(names(holdOrder([c, b, a], [a, b].map(scanKey))), ["A", "B", "C"]);
});

test("only a standing row of a fresh book is current", () => {
  assert.deepEqual(scanState(row(), true), { current: true, text: "stands" });
  assert.deepEqual(scanState(row({ stale: true, book_age_s: 75 }), true), { current: false, text: "stale 1m 15s" });
  assert.deepEqual(scanState(row({ state: "pulled" }), true), { current: false, text: "pulled" });
  assert.deepEqual(scanState(row(), false), { current: false, text: "no answer" });
});

test("texts and a broken stored filter", () => {
  assert.deepEqual([5, 65, 7805].map(ageText), ["5s", "1m 05s", "2h 10m"]);
  assert.deepEqual([950, 85_400, 1_250_000].map(usdText), ["950", "85k", "1.25M"]);
  assert.deepEqual(scanFilter(null), DEFAULT_SCAN_FILTER);
  assert.deepEqual(scanFilter({ usd: -1, dist: 0, age: "x" }), { ...DEFAULT_SCAN_FILTER, dist: 0 });
});
