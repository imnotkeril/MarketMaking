// Tape helper tests (F2-10). Run: node dashboard/lib/tape.test.mjs (Node >= 22.6 strips the TS types).
import { test } from "node:test";
import assert from "node:assert/strict";
import { aggregate, filterRows, speed } from "./tape.ts";

const p = (ts, price, qty, side, liq = false) => ({ ts, price, qty, side, liq });

test("aggregates same-ms same-side runs only", () => {
  // newest first: a 3-level buy sweep at ms 5, a sell at ms 5, a liquidation at ms 4, a buy at ms 4
  const t = [p(5, 102, 1, "BUY"), p(5, 101, 2, "BUY"), p(5, 100, 3, "BUY"), p(5, 100, 1, "SELL"), p(4, 99, 1, "SELL", true), p(4, 99, 1, "SELL", true), p(4, 99, 2, "BUY")];
  const rows = aggregate(t, true);
  assert.deepEqual(
    rows.map((r) => [r.ts, r.side, r.qty, r.n, r.price, r.liq]),
    [
      [5, "BUY", 6, 3, 102, false],
      [5, "SELL", 1, 1, 100, false],
      [4, "SELL", 1, 1, 99, true],
      [4, "SELL", 1, 1, 99, true],
      [4, "BUY", 2, 1, 99, false],
    ],
  );
  assert.equal(rows[0].usd, 102 + 202 + 300);
  assert.equal(aggregate(t, false).length, t.length, "off = raw prints");
});

test("filters by coin or quote size and keeps liquidations", () => {
  const rows = aggregate([p(3, 100, 0.5, "BUY"), p(2, 100, 2, "SELL"), p(1, 100, 0.1, "SELL", true)], true);
  assert.deepEqual(filterRows(rows, 1, "coin").map((r) => r.qty), [2, 0.1]);
  assert.deepEqual(filterRows(rows, 100, "usdt", false).map((r) => r.qty), [2]);
  assert.equal(filterRows(rows, 0, "coin").length, 3);
});

test("measures tape speed over 10 s and per-second buckets", () => {
  const now = 100_000;
  const t = [p(99_500, 10, 1, "BUY"), p(95_000, 10, 2, "SELL"), p(85_000, 10, 5, "BUY"), p(30_000, 10, 9, "BUY")];
  const s = speed(t, now, 60);
  assert.equal(s.pps, 0.2);
  assert.equal(s.ups, 3);
  assert.equal(s.buckets.length, 60);
  assert.equal(s.buckets[59], 10);
  assert.equal(s.buckets[54], 20);
  assert.equal(s.buckets[44], 50);
  assert.equal(s.buckets.reduce((a, b) => a + b, 0), 80, "the 70 s old print is out");
});
