// Position sizing tests (F2-13), hand-computed. Run: node dashboard/lib/positionMath.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { floorTo, sizePosition } from "./positionMath.ts";

const close = (a, b, eps = 1e-6) => assert.ok(Math.abs(a - b) < eps, `${a} != ${b}`);

test("long BTC: 1 % of 10 000, 5 bps taker, lot 0.001", () => {
  // loss per coin = 500 + 0.0005 x (50 000 + 49 500) = 549.75; 100 / 549.75 = 0.18190 -> 0.181
  const r = sizePosition({ deposit: 10_000, riskPct: 1, entry: 50_000, sl: 49_500, tp: 51_000, takerFee: 0.0005, lot: "0.001", contractSize: 1, maxLeverage: 20 });
  assert.equal(r.side, "BUY");
  assert.equal(r.qty, "0.181");
  close(r.lossAtSl, 0.181 * 549.75); // 99.50475 <= 100 budget
  close(r.gainAtTp, 0.181 * (1000 - 0.0005 * 101_000)); // 171.8595
  close(r.rr, 949.5 / 549.75);
  close(r.notional, 9050);
  close(r.leverage, 0.905);
  assert.equal(r.leverageOk, true);
  assert.ok(r.lossAtSl <= r.risk);
});

test("short with whole lots and a contract size", () => {
  // per coin = 2 + 0.0005 x 202 = 2.101; 20 / 2.101 = 9.519 coins = 0.9519 contracts of 10 -> lot 0.1 -> 0.9
  const r = sizePosition({ deposit: 1000, riskPct: 2, entry: 100, sl: 102, tp: 95, takerFee: 0.0005, lot: "0.1", contractSize: 10, maxLeverage: 5 });
  assert.equal(r.side, "SELL");
  assert.equal(r.qty, "0.9");
  close(r.coin, 9);
  close(r.lossAtSl, 9 * 2.101);
  close(r.gainAtTp, 9 * (5 - 0.0005 * 195));
  close(r.leverage, 0.9);
});

test("tight stop needs leverage above the cap", () => {
  // per coin = 10 + 0.0004 x 99 990 = 49.996 -> 10 000 x 1 % / 49.996 = 2.0001 -> lot 0.001 -> 2.000; notional 100 000 = 10x > 5x
  const r = sizePosition({ deposit: 10_000, riskPct: 1, entry: 50_000, sl: 49_990, takerFee: 0.0004, lot: "0.001", contractSize: 1, maxLeverage: 5 });
  assert.equal(r.qty, "2.000");
  close(r.leverage, 10);
  assert.equal(r.leverageOk, false);
  assert.equal(r.gainAtTp, null);
  assert.equal(r.rr, null);
});

test("rejects bad inputs", () => {
  const base = { deposit: 1000, riskPct: 1, entry: 100, sl: 99, takerFee: 0.0005, lot: "1", contractSize: 1, maxLeverage: 20 };
  assert.equal(sizePosition({ ...base, sl: 100 }), "stop");
  assert.equal(sizePosition({ ...base, tp: 99.5 }), "target"); // long target below entry
  assert.equal(sizePosition({ ...base, deposit: 0 }), "inputs");
  assert.equal(sizePosition({ ...base, riskPct: 0.01 }), "size"); // 0.1 USDT buys < 1 lot
  assert.equal(floorTo(0.18190, "0.001"), "0.181");
  assert.equal(floorTo(3, "0.1"), "3.0");
});
